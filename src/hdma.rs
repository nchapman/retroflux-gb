//! CGB VRAM DMA (HDMA1-HDMA5, `$FF51-$FF55`).
//!
//! General-purpose DMA copies everything at once while the CPU waits. HBlank
//! DMA copies one 16-byte block at the start of each HBlank on a visible
//! line, resuming between blocks. A block takes eight M-cycles of the base
//! clock in either CPU speed.

use crate::bus::Bus;
use crate::state::{Reader, StateError, StateValue, Writer};

const BLOCK: usize = 16;
/// Base-clock T-cycles one block takes.
const BLOCK_DOTS: u32 = 32;
/// HDMA5 value once nothing is pending: length $7F, bit 7 set.
const IDLE: u8 = 0xFF;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hdma {
    /// Source in ROM, cartridge RAM or work RAM; the low nibble is ignored.
    source: u16,
    /// Destination offset into VRAM; the low nibble is ignored.
    destination: u16,
    /// Blocks still to copy, less one; `$7F` when nothing is pending.
    remaining: u8,
    /// An HBlank transfer is in progress.
    active: bool,
}

impl Default for Hdma {
    fn default() -> Self {
        Self {
            source: 0,
            destination: 0,
            remaining: IDLE & 0x7F,
            active: false,
        }
    }
}

impl Hdma {
    pub fn active(&self) -> bool {
        self.active
    }

    pub fn write_source_high(&mut self, value: u8) {
        self.source = self.source & 0x00F0 | (value as u16) << 8;
    }

    pub fn write_source_low(&mut self, value: u8) {
        self.source = self.source & 0xFF00 | value as u16 & 0xF0;
    }

    pub fn write_destination_high(&mut self, value: u8) {
        // The upper three bits are ignored: the destination is always VRAM.
        self.destination = self.destination & 0x00F0 | (value as u16 & 0x1F) << 8;
    }

    pub fn write_destination_low(&mut self, value: u8) {
        self.destination = self.destination & 0xFF00 | value as u16 & 0xF0;
    }

    /// HDMA5: blocks remaining less one; bit 7 is clear while a transfer is
    /// active.
    pub fn read_status(&self) -> u8 {
        self.remaining | if self.active { 0 } else { 0x80 }
    }

    /// HDMA5 write: start a transfer, or stop or re-arm a running HBlank one.
    pub fn write_control(&mut self, bus: &mut Bus, value: u8) {
        self.remaining = value & 0x7F;
        if self.active {
            if value & 0x80 == 0 {
                self.active = false;
            }
            return;
        }
        if value & 0x80 == 0 {
            self.copy(bus, self.remaining as usize + 1);
            self.finish();
        } else if bus.ppu.lcd_enabled() {
            self.active = true;
        } else {
            // With the LCD off there is no HBlank to wait for: one block goes
            // out now and the transfer is done.
            self.copy(bus, 1);
            self.finish();
        }
    }

    /// The LCD entered HBlank on a visible line.
    pub fn hblank(&mut self, bus: &mut Bus) {
        if !self.active {
            return;
        }
        self.copy(bus, 1);
        if self.remaining == 0 {
            self.finish();
        } else {
            self.remaining -= 1;
        }
    }

    /// The LCD was turned off: a running HBlank transfer sends one more block.
    pub fn lcd_disabled(&mut self, bus: &mut Bus) {
        if !self.active {
            return;
        }
        self.copy(bus, 1);
        self.finish();
    }

    fn finish(&mut self) {
        *self = Self::default();
    }

    /// Copy `blocks` blocks, spending the time the hardware takes. The
    /// transfer stops if the destination runs past the end of VRAM.
    fn copy(&mut self, bus: &mut Bus, blocks: usize) {
        let mut copied = 0;
        'blocks: for _ in 0..blocks {
            for _ in 0..BLOCK {
                let data = bus.hdma_source(self.source);
                bus.ppu.dma_write_vram(self.destination, data);
                self.source = self.source.wrapping_add(1);
                self.destination = self.destination.wrapping_add(1);
                if self.destination & 0x1FFF == 0 {
                    copied += 1;
                    break 'blocks;
                }
            }
            copied += 1;
        }
        // Gambatte charges one final CPU cycle per DMA request: once for
        // a whole general transfer, or once per requested HBlank block.
        bus.pass_dots(BLOCK_DOTS * copied as u32 + bus.m_cycle_dots().0);
    }
}

impl Hdma {
    pub const STATE_BYTES: usize = 2 * u16::SIZE + u8::SIZE + bool::SIZE;

    pub fn save(&self, writer: &mut Writer<'_>) {
        writer.put(self.source);
        writer.put(self.destination);
        writer.put(self.remaining);
        writer.put(self.active);
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.source = reader.get()?;
        self.destination = reader.get()?;
        self.remaining = reader.get()?;
        self.active = reader.get()?;
        if (self.source | self.destination) & 0x0F != 0 || self.remaining > 0x7F {
            return Err(StateError::Corrupt);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_require_aligned_addresses_and_seven_bit_length() {
        for bytes in [[1, 0, 0, 0, 0, 0], [0, 0, 1, 0, 0, 0], [0, 0, 0, 0, 128, 1]] {
            assert_eq!(
                Hdma::default().load(&mut Reader::new(&bytes)),
                Err(StateError::Corrupt)
            );
        }
    }

    #[test]
    fn idle_status_reads_as_a_finished_transfer() {
        assert_eq!(crate::hdma::Hdma::default().read_status(), IDLE);
    }
}
