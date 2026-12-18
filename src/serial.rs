//! Serial port ($FF01 SB, $FF02 SC). There is no link peer: a transfer with
//! the internal clock shifts out `SB` and leaves `0xFF` in its place, which is
//! what a cable with nothing on the other end reads.
//!
//! The bit clock is divided from the main clock, so its edges stay aligned to
//! reset time rather than to the moment a transfer starts. CGB transfers
//! align to half-bit boundaries, DMG transfers to full bits.
//!
//! The diagnostic history samples SB when an internal transfer *starts*,
//! not on completion. Some test ROMs write `SC=$83` and move on after a
//! short timeout, so on a DMG, where one byte takes up to 4096 dots, the byte
//! in flight would otherwise be overwritten by the next before it completed.
//! Writing `SC` without both the start and internal-clock bits abandons the
//! transfer, as Gambatte does.

use crate::clock::CpuTicks;
use crate::interrupt::{Interrupts, SERIAL};
use crate::state::{Reader, StateError, StateValue, Writer};
use std::collections::VecDeque;

/// T-cycles per bit at the default 8192 Hz shift clock.
pub const TICKS_PER_BIT: u32 = 512;
/// T-cycles per bit at the CGB's 262144 Hz shift clock.
pub const FAST_TICKS_PER_BIT: u32 = 16;
/// CPU T-cycles from reset to the first slow-clock edge, pinned by the DMG boot ROM's
/// duration: Mooneye's `boot_sclk_align` sees a transfer started at dot 104
/// complete at dot 4147, the eighth edge after that. Each edge lands one
/// M-cycle before DIV increments.
const CLOCK_PHASE_TICKS: u64 = 51;
// initstate.cpp starts the CGB cycle counter here. SC writes schedule
// completion eight bits after the preceding half-bit boundary.
const CGB_BOOT_TICKS: u64 = 0x102a0;
const TRANSFER_BITS: u8 = u8::BITS as u8;
const SC_START: u8 = 1 << 7;
const SC_FAST: u8 = 1 << 1;
const SC_INTERNAL: u8 = 1;
const INTERNAL_TRANSFER: u8 = SC_START | SC_INTERNAL;
/// How many transmitted bytes are retained for observers.
const HISTORY: usize = 64;

#[derive(Clone, Debug)]
pub struct Serial {
    pub sb: u8,
    sc: u8,
    /// Whether the model has the CGB fast clock (SC bit 1 is readable).
    cgb: bool,
    /// T-cycles since reset, for aligning the bit clock.
    clock: u64,
    /// Clock edges still to come before the running transfer completes.
    remaining_edges: u8,
    /// T-cycles per edge (half bits on CGB, full bits on DMG).
    period: u32,
    /// Transfer starts, oldest first. Unlike the shift state, this bounded
    /// history belongs to the observer and is not serialized.
    transmitted: VecDeque<u8>,
}

impl Serial {
    pub fn new(cgb: bool) -> Self {
        Self {
            sb: 0x00,
            sc: 0x7E,
            cgb,
            clock: 0,
            remaining_edges: 0,
            period: TICKS_PER_BIT,
            transmitted: VecDeque::new(),
        }
    }

    pub fn read_sc(&self) -> u8 {
        // Unused bits read as 1; bit 1 is only real on the CGB.
        // v8 uses $7E for the untouched post-boot register. Guest writes
        // store only the three writable bits, so this marker is unambiguous.
        let control = if self.sc == 0x7e { 0 } else { self.sc };
        control | if self.cgb { 0x7C } else { 0x7E }
    }

    pub fn write_sb(&mut self, value: u8) {
        self.sb = value;
    }

    pub fn write_sc(&mut self, value: u8) {
        self.sc = value & (INTERNAL_TRANSFER | SC_FAST);
        self.remaining_edges = 0;
        if value & INTERNAL_TRANSFER == INTERNAL_TRANSFER {
            self.record(self.sb);
            self.remaining_edges = if self.cgb {
                2 * TRANSFER_BITS
            } else {
                TRANSFER_BITS
            };
            self.period = match (self.cgb, value & SC_FAST != 0) {
                (true, true) => FAST_TICKS_PER_BIT / 2,
                (true, false) => TICKS_PER_BIT / 2,
                (false, _) => TICKS_PER_BIT,
            };
        }
    }

    /// Whether a transfer is in progress (SC bit 7).
    #[cfg(test)]
    fn is_transferring(&self) -> bool {
        self.remaining_edges != 0
    }

    // Older v8 CGB transfers counted full bits with the DMG phase.
    fn half_bits(&self) -> bool {
        self.period == TICKS_PER_BIT / 2 || self.period == FAST_TICKS_PER_BIT / 2
    }

    /// Only the final bit raises an interrupt.
    pub fn ticks_to_interrupt(&self) -> CpuTicks {
        if self.remaining_edges == 0 {
            return CpuTicks(u32::MAX);
        }
        let period = u64::from(self.period);
        if self.half_bits() {
            let phase = (self.clock + CGB_BOOT_TICKS) % period;
            return CpuTicks((u64::from(self.remaining_edges) * period - phase) as u32);
        }
        let last = edges_before(self.clock, period) + u64::from(self.remaining_edges) - 1;
        CpuTicks((last * period + CLOCK_PHASE_TICKS % period + 1 - self.clock) as u32)
    }

    pub fn advance(&mut self, CpuTicks(ticks): CpuTicks, interrupts: &mut Interrupts) {
        let before = self.clock;
        self.clock += u64::from(ticks);
        if self.remaining_edges == 0 {
            return;
        }
        let period = u64::from(self.period);
        let mut edges = if self.half_bits() {
            (self.clock + CGB_BOOT_TICKS) / period - (before + CGB_BOOT_TICKS) / period
        } else {
            edges_before(self.clock, period) - edges_before(before, period)
        };
        while edges > 0 && self.remaining_edges > 0 {
            edges -= 1;
            self.remaining_edges -= 1;
        }
        if self.remaining_edges == 0 {
            self.sc &= !SC_START;
            self.sb = 0xFF;
            interrupts.request(SERIAL);
        }
    }

    fn record(&mut self, byte: u8) {
        if self.transmitted.len() == HISTORY {
            self.transmitted.pop_front();
        }
        self.transmitted.push_back(byte);
    }

    /// Recent transfer starts, oldest first.
    pub fn transmitted(&self) -> impl Iterator<Item = u8> + '_ {
        self.transmitted.iter().copied()
    }
}

/// Clock edges that fall before `time`, the first being [`CLOCK_PHASE_TICKS`].
fn edges_before(time: u64, period: u64) -> u64 {
    let phase = CLOCK_PHASE_TICKS % period;
    time.saturating_sub(phase).div_ceil(period)
}

impl Serial {
    /// Transfer state; the bytes already shifted out are not machine state.
    pub const STATE_BYTES: usize = 3 * u8::SIZE + bool::SIZE + u64::SIZE + u32::SIZE;

    pub fn save(&self, writer: &mut Writer<'_>) {
        writer.put(self.sb);
        writer.put(self.sc);
        writer.put(self.cgb);
        writer.put(self.clock);
        writer.put(self.remaining_edges);
        writer.put(self.period);
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.sb = reader.get()?;
        self.sc = reader.get()?;
        if reader.get::<bool>()? != self.cgb {
            return Err(StateError::DifferentModel);
        }
        self.clock = reader.get()?;
        self.remaining_edges = reader.get()?;
        self.period = reader.get()?;
        let valid = if self.half_bits() {
            self.cgb && self.remaining_edges <= 2 * TRANSFER_BITS
        } else {
            self.remaining_edges <= TRANSFER_BITS
                && (self.period == TICKS_PER_BIT || (self.cgb && self.period == FAST_TICKS_PER_BIT))
        };
        if !valid || self.clock > u64::MAX / 2 {
            return Err(StateError::Corrupt);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_boot_fast_clock_bit_is_clear_only_on_cgb() {
        assert_eq!(Serial::new(true).read_sc(), 0x7c);
        assert_eq!(Serial::new(false).read_sc(), 0x7e);
    }

    #[test]
    fn completion_deadline_tracks_bit_phase_and_restarts() {
        for control in [0x81, 0x83] {
            for phase in 0..TICKS_PER_BIT {
                let mut port = Serial::new(true);
                let mut irq = Interrupts::default();
                port.advance(CpuTicks(phase), &mut irq);
                port.write_sc(control);
                port.advance(CpuTicks(31), &mut irq);
                port.write_sc(control);
                let remaining = port.ticks_to_interrupt().0;
                port.advance(CpuTicks(remaining - 1), &mut irq);
                assert_eq!(irq.flagged, 0);
                assert_eq!(port.ticks_to_interrupt().0, 1);
                port.advance(CpuTicks(1), &mut irq);
                assert_eq!(irq.flagged, SERIAL);
                assert_eq!(port.ticks_to_interrupt().0, u32::MAX);
            }
        }
    }

    #[test]
    fn cgb_serial_restores_mid_transfer_without_realignment() {
        for control in [0x81, 0x83] {
            let mut port = Serial::new(true);
            let mut irq = Interrupts::default();
            port.advance(CpuTicks(92), &mut irq);
            port.write_sc(control);
            port.advance(CpuTicks(17), &mut irq);
            let ticks = port.ticks_to_interrupt().0;
            let mut bytes = [0; Serial::STATE_BYTES];
            port.save(&mut Writer::new(&mut bytes));
            let mut restored = Serial::new(true);
            restored.load(&mut Reader::new(&bytes)).unwrap();
            restored.advance(CpuTicks(ticks - 1), &mut irq);
            assert_eq!(irq.flagged, 0);
            restored.advance(CpuTicks(1), &mut irq);
            assert_eq!(irq.flagged, SERIAL);
        }
    }

    #[test]
    fn reject_invalid_snapshot_clock_and_transfer_state() {
        let mut port = Serial::new(false);
        port.write_sc(0x81);
        let mut bytes = [0; Serial::STATE_BYTES];
        port.save(&mut Writer::new(&mut bytes));
        for (offset, value) in [(2, 1), (11, 9), (13, 0)] {
            let mut malformed = bytes;
            malformed[offset] = value;
            assert!(port.clone().load(&mut Reader::new(&malformed)).is_err());
        }
    }

    #[test]
    fn internal_clock_transfer_completes_after_eight_bits() {
        let mut serial = Serial::new(false);
        let mut interrupts = Interrupts::default();
        serial.write_sb(0x3C);
        serial.write_sc(0x81);
        assert!(serial.is_transferring());
        // Started at reset: the eight edges are at 51 + k * 512 dots, and an
        // edge is processed by the M-cycle that contains it.
        serial.advance(
            CpuTicks((CLOCK_PHASE_TICKS + 7 * u64::from(TICKS_PER_BIT)) as u32),
            &mut interrupts,
        );
        assert_eq!(serial.read_sc() & 0x80, 0x80, "still transferring");
        serial.advance(CpuTicks(1), &mut interrupts);
        assert_eq!(serial.read_sc() & 0x80, 0, "transfer bit clears");
        assert_eq!(serial.sb, 0xFF, "no peer on the cable");
        assert_eq!(interrupts.flagged & SERIAL, SERIAL);
        assert_eq!(serial.transmitted().collect::<Vec<_>>(), [0x3C]);
    }

    #[test]
    fn the_bit_clock_stays_aligned_to_reset_time() {
        // Mooneye boot_sclk_align: SC is written at dot 104 and the transfer
        // completes during dots 4144..4148, the eighth edge after the write.
        let mut serial = Serial::new(false);
        let mut interrupts = Interrupts::default();
        serial.advance(CpuTicks(104), &mut interrupts);
        serial.write_sc(0x81);
        serial.advance(CpuTicks(4043), &mut interrupts);
        assert_eq!(serial.read_sc() & 0x80, 0x80, "still transferring at 4147");
        serial.advance(CpuTicks(1), &mut interrupts);
        assert_eq!(serial.read_sc() & 0x80, 0, "complete by 4148");
        assert_eq!(interrupts.flagged & SERIAL, SERIAL);
    }

    #[test]
    fn the_cgb_fast_clock_runs_at_262144_hz() {
        let mut serial = Serial::new(true);
        let mut interrupts = Interrupts::default();
        serial.write_sc(0x83);
        serial.advance(CpuTicks(8 * FAST_TICKS_PER_BIT - 1), &mut interrupts);
        assert_eq!(serial.read_sc() & 0x80, 0x80);
        serial.advance(CpuTicks(1), &mut interrupts);
        assert_eq!(serial.read_sc() & 0x80, 0, "eight 16-tick periods");
        assert_eq!(interrupts.flagged & SERIAL, SERIAL);
    }

    #[test]
    fn bytes_are_observed_when_the_transfer_starts() {
        let mut serial = Serial::new(false);
        let interrupts = &mut Interrupts::default();
        // Mooneye's output routine: six SC=$83 writes ~1150 dots apart.
        for byte in [0x03, 0x05, 0x08, 0x0D, 0x15, 0x22] {
            serial.write_sb(byte);
            serial.write_sc(0x83);
            serial.advance(CpuTicks(1152), interrupts);
        }
        assert_eq!(
            serial.transmitted().collect::<Vec<_>>(),
            [0x03, 0x05, 0x08, 0x0D, 0x15, 0x22]
        );
        assert!(
            serial.is_transferring(),
            "the last transfer is still in flight"
        );
    }

    #[test]
    fn writing_sc_without_a_start_abandons_the_transfer() {
        let mut serial = Serial::new(false);
        let interrupts = &mut Interrupts::default();
        serial.write_sc(0x81);
        serial.write_sc(0x00);
        serial.advance(CpuTicks(8 * TICKS_PER_BIT), interrupts);
        assert_eq!(serial.read_sc() & 0x80, 0);
        assert_eq!(interrupts.flagged & SERIAL, 0, "no completion interrupt");
    }

    #[test]
    fn unused_bits_read_as_one_and_the_fast_clock_bit_only_on_cgb() {
        let mut dmg = Serial::new(false);
        dmg.write_sc(0x80);
        assert_eq!(dmg.read_sc(), 0xFE);
        assert_eq!(
            dmg.transmitted().count(),
            0,
            "external clock without a peer never starts"
        );
        let mut cgb = Serial::new(true);
        cgb.write_sc(0x80);
        assert_eq!(cgb.read_sc(), 0xFC);
    }
}
