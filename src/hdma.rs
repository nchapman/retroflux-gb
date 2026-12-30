//! CGB VRAM DMA (HDMA1-HDMA5, `$FF51-$FF55`).
//!
//! General-purpose DMA copies everything at once while the CPU waits. HBlank
//! DMA copies one 16-byte block at the start of each HBlank on a visible
//! line, resuming between blocks. Each block costs 32 base dots. Add one
//! CPU M-cycle per request: once for the entire general-purpose copy or
//! once per HBlank block. Only that final cycle depends on CPU speed.

use crate::bus::Bus;
use crate::clock::Dots;
use crate::state::{Reader, StateError, StateValue, Writer};

const BLOCK: usize = 16;
const DOTS_PER_BYTE: u32 = 2;
/// HDMA5 value once nothing is pending: length $7F, bit 7 set.
const IDLE: u8 = 0xFF;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hdma {
    /// Source in ROM, cartridge RAM or work RAM; the low nibble is ignored.
    source: u16,
    /// Full destination counter. Only the VRAM write masks it to 13 bits.
    destination: u16,
    /// Blocks still to copy, less one; `$7F` when nothing is pending.
    remaining: u8,
    /// An HBlank transfer is in progress.
    active: bool,
}

/// The bytes one block puts on the bus. An OAM DMA running at the same time
/// copies these instead of its own source, to the OAM address given by the
/// low byte of the VRAM DMA source (Gambatte's intevent_dma).
#[derive(Clone, Debug)]
pub(crate) struct VramDmaBlock {
    source: u16,
    data: [u8; BLOCK],
    elapsed: u32,
}

impl VramDmaBlock {
    /// Base dots per block, excluding the request's completion cycle.
    pub const DOTS: u32 = BLOCK as u32 * DOTS_PER_BYTE;

    /// OAM address and value of the last byte moved in the next M-cycle.
    fn next(&mut self, m_cycle: Dots) -> Option<(usize, u8)> {
        self.elapsed += m_cycle.0;
        let byte = (self.elapsed / DOTS_PER_BYTE) as usize - 1;
        let data = *self.data.get(byte)?;
        Some((usize::from(self.source as u8) + byte, data))
    }
}

/// OAM DMA first finishes the ordinary byte due when the request is
/// dispatched, so each byte of a block reaches it one M-cycle late.
#[derive(Clone, Debug, Default)]
pub(crate) struct VramDmaBus {
    pub block: Option<VramDmaBlock>,
    pub late_byte: Option<(usize, u8)>,
}

impl VramDmaBus {
    pub fn next(&mut self, m_cycle: Dots) -> Option<(usize, u8)> {
        let arriving = self.block.as_mut().and_then(|block| block.next(m_cycle));
        core::mem::replace(&mut self.late_byte, arriving)
    }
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
        self.destination = self.destination & 0x00F0 | (value as u16) << 8;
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
        } else if bus.ppu.lcd_enabled() {
            self.active = true;
            if bus.ppu.hdma_restart_overlap() {
                // Arming across the first draw transition dispatches twice.
                // VRAM rejects both blocks, but the counters still advance,
                // even underflowing FF55 to $FE for a one-block request.
                let single = self.remaining == 0;
                self.copy(bus, 1);
                self.copy(bus, 1);
                if single {
                    self.active = false;
                }
            } else if bus.ppu.in_hdma_period(bus.m_cycle_dots().0 as u16) {
                self.hblank(bus);
            }
        } else {
            // With the LCD off there is no HBlank to wait for: one block goes
            // out now and the transfer is done.
            self.copy(bus, 1);
        }
    }

    /// The LCD entered HBlank on a visible line.
    pub fn hblank(&mut self, bus: &mut Bus) {
        if !self.active {
            return;
        }
        self.copy(bus, 1);
    }

    /// The LCD was turned off: a running HBlank transfer sends one more block.
    pub fn lcd_disabled(&mut self, bus: &mut Bus) {
        if !self.active {
            return;
        }
        self.copy(bus, 1);
    }

    /// A request can wrap VRAM, but stops on carry out of the 16-bit counter.
    fn copy(&mut self, bus: &mut Bus, blocks: usize) {
        for block in 1..=blocks {
            #[cfg(feature = "stats")]
            {
                bus.work.vram_dma_blocks += 1;
            }
            let mut moved = VramDmaBlock {
                source: self.source,
                data: [0; BLOCK],
                elapsed: 0,
            };
            for byte in 1..=BLOCK {
                let data = bus.hdma_source(self.source);
                moved.data[byte - 1] = data;
                bus.ppu
                    .dma_write_vram(self.destination, data, byte as u16 * 2);
                self.source = self.source.wrapping_add(1);
                self.destination = self.destination.wrapping_add(1);
            }
            // Re-evaluate LCD access each block. Gambatte charges one
            // completion cycle per request, not per block.
            if block == blocks || self.destination == 0 {
                // LCD-off requests discard any outstanding blocks. Otherwise
                // FF55 retains the untransferred length even on overflow.
                let left = if bus.ppu.lcd_enabled() {
                    self.remaining + 1 - block as u8
                } else {
                    0
                };
                self.remaining = left.wrapping_sub(1) & 0x7F;
                self.active = left != 0 && self.destination != 0;
                bus.pass_vram_dma_block(moved, bus.m_cycle_dots());
                break;
            }
            bus.pass_vram_dma_block(moved, Dots(0));
        }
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
