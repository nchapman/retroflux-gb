//! OAM DMA (`$FF46`). Writing a source page schedules a 160-byte copy into

//! OAM at one byte per M-cycle. The copy begins two M-cycles after the write,
//! leaving one intervening M-cycle before the first byte contends with
//! CPU accesses. Contention lasts through the cycle copying the final byte.
//!
//! Writing again during a transfer ends it at once: OAM is accessible for the
//! M-cycle before the new copy begins (Gambatte's endOamDma). The register
//! reads back the last value written.
//!
//! The CPU is not halted: it keeps fetching and executing, and OAM reads
//! return `$FF` while the copy runs. A VRAM source contends only VRAM;
//! DMG shares a bus between the cartridge and WRAM, while CGB separates
//! them. A conflicting read sees the current OAM byte. A conflicting
//! write replaces that byte instead of reaching its addressed destination.

use crate::Model;
use crate::state::{Reader, StateError, StateValue, Writer};

pub const LENGTH: u8 = 0xA0;
/// M-cycles between the register write and the first copied byte.
const START_DELAY: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OamDma {
    register: u8,
    /// Source page of the running copy, fixed when it began.
    source_page: u8,
    /// Bytes of `LENGTH` copied so far; `LENGTH` once the copy is done but
    /// the CPU is still locked out for that cycle.
    index: u8,
    running: bool,
    /// M-cycles left before the scheduled start takes effect.
    start_delay: u8,
}

impl Default for OamDma {
    /// DMG register value before the first transfer.
    fn default() -> Self {
        Self {
            register: 0xFF,
            source_page: 0,
            index: 0,
            running: false,
            start_delay: 0,
        }
    }
}

impl OamDma {
    pub(crate) fn post_boot(model: Model) -> Self {
        Self {
            register: if model.is_cgb() { 0 } else { 0xff },
            ..Self::default()
        }
    }

    /// Whether the bus must check OAM restrictions and [`Self::conflicts_with`].
    pub fn is_blocking(&self) -> bool {
        self.running
    }

    /// A scheduled start is already a timing barrier, before contention.
    pub fn pending(&self) -> bool {
        self.running || self.start_delay != 0
    }

    pub fn read_register(&self) -> u8 {
        self.register
    }

    pub fn start(&mut self, page: u8) {
        self.register = page;
        self.running = false;
        self.start_delay = START_DELAY;
    }

    /// Whether a CPU access to `address` contends with the running transfer.
    pub fn conflicts_with(&self, address: u16, model: Model) -> bool {
        let in_vram = (0x8000..=0x9FFF).contains(&address);
        match self.source_page {
            0x80..=0x9F => in_vram,
            0xC0..=0xDF if model.is_cgb() => (0xC000..0xFE00).contains(&address),
            // Invalid pages contend the same bus as cartridge sources.
            _ => {
                let end = if model.is_cgb() { 0xC000 } else { 0xFE00 };
                address < end && !in_vram
            }
        }
    }

    /// OAM index of the byte copied in the current M-cycle, if any.
    pub fn current_index(&self) -> Option<usize> {
        self.running.then(|| usize::from(self.index) - 1)
    }

    /// Advance one M-cycle: the source address and OAM index of the byte to
    /// copy now, or None when this cycle copies nothing.
    pub fn step(&mut self) -> Option<(u16, usize)> {
        if self.running && self.index == LENGTH {
            self.running = false;
        }
        if self.start_delay != 0 {
            self.start_delay -= 1;
            if self.start_delay == 0 {
                self.source_page = self.register;
                self.index = 0;
                self.running = true;
            }
        }
        if !self.running || self.index == LENGTH {
            return None;
        }
        let source = (self.source_page as u16) << 8 | self.index as u16;
        let index = self.index as usize;
        self.index += 1;
        Some((source, index))
    }

    #[cfg(test)]
    fn cancel(&mut self) {
        self.running = false;
        self.start_delay = 0;
    }
}

impl OamDma {
    pub const STATE_BYTES: usize = 4 * u8::SIZE + bool::SIZE;

    pub fn save(&self, writer: &mut Writer<'_>) {
        writer.put(self.register);
        writer.put(self.source_page);
        writer.put(self.index);
        writer.put(self.running);
        writer.put(self.start_delay);
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.register = reader.get()?;
        self.source_page = reader.get()?;
        self.index = reader.get()?;
        self.running = reader.get()?;
        self.start_delay = reader.get()?;
        if self.index > LENGTH
            || (self.running && self.index == 0)
            || self.start_delay > START_DELAY
        {
            return Err(StateError::Corrupt);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_impossible_dma_progress() {
        for bytes in [
            [0xC0, 0xC0, LENGTH + 1, 1, 0],
            [0, 0, 0, 0, START_DELAY + 1],
            [0, 0, 0, 1, 0],
        ] {
            assert_eq!(
                OamDma::default().load(&mut Reader::new(&bytes)),
                Err(StateError::Corrupt)
            );
        }
    }

    #[test]
    fn inactive_transfer_has_no_current_byte() {
        assert_eq!(OamDma::default().current_index(), None);
    }

    #[test]
    fn copy_starts_two_cycles_after_the_write_and_locks_oam_for_160() {
        let mut dma = OamDma::default();
        // The write cycle has already passed; the next M-cycle is the one
        // after it (OAM still accessible), then the copy begins.
        dma.start(0xC0);
        assert!(!dma.is_blocking());
        assert_eq!(dma.step(), None, "the cycle after the write copies nothing");
        assert!(!dma.is_blocking());
        for index in 0..LENGTH {
            assert_eq!(dma.step(), Some((0xC000 + index as u16, index as usize)));
            assert!(
                dma.is_blocking(),
                "locked from the first byte through byte {index}"
            );
        }
        assert!(
            dma.is_blocking(),
            "the cycle after the last byte is still locked"
        );
        assert_eq!(dma.step(), None);
        assert!(!dma.is_blocking(), "then OAM is back");
    }

    #[test]
    fn a_restart_ends_the_running_copy_and_frees_oam_for_a_cycle() {
        let mut dma = OamDma::default();
        dma.start(0xC0);
        dma.step();
        assert_eq!(dma.step(), Some((0xC000, 0)));
        dma.start(0x80);
        assert_eq!(dma.step(), None);
        assert!(!dma.is_blocking(), "OAM is accessible between the copies");
        assert_eq!(
            dma.step(),
            Some((0x8000, 0)),
            "the new one restarts from its page"
        );
        assert_eq!(dma.read_register(), 0x80);
    }

    #[test]
    fn only_the_source_area_is_contended() {
        let mut dma = OamDma::default();
        dma.start(0x80);
        dma.step();
        dma.step();
        assert!(dma.conflicts_with(0x8000, Model::Dmg), "VRAM-sourced copy");
        assert!(!dma.conflicts_with(0xFDFF, Model::Dmg), "WRAM is free");
        assert!(!dma.conflicts_with(0x0000, Model::Dmg));
        assert_eq!(dma.current_index(), Some(0));

        dma.cancel();
        dma.start(0xC0);
        dma.step();
        dma.step();
        assert!(dma.is_blocking());
        assert!(
            dma.conflicts_with(0xFDFF, Model::Dmg),
            "WRAM-sourced copy contends WRAM"
        );
        assert!(dma.conflicts_with(0x0150, Model::Dmg), "and ROM");
        assert!(!dma.conflicts_with(0x8000, Model::Dmg), "but not VRAM");
        assert!(!dma.conflicts_with(0xFF80, Model::Dmg), "nor HRAM");
    }

    #[test]
    fn register_reads_back_the_last_written_value() {
        let mut dma = OamDma::default();
        dma.start(0x80);
        assert_eq!(dma.read_register(), 0x80);
        dma.cancel();
        assert_eq!(dma.read_register(), 0x80);
    }
}
