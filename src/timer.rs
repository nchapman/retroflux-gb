//! DIV, TIMA, TMA and TAC ($FF04-$FF07).
//!
//! DIV is the upper byte of a free-running 16-bit counter that advances once
//! per T-cycle. TIMA increments on the falling edge of one counter bit chosen
//! by TAC, gated by the TAC enable bit — so writing DIV or toggling TAC can
//! tick TIMA. On overflow TIMA reads as zero for four T-cycles, then reloads
//! from TMA and requests a timer interrupt.

use crate::interrupt::{Interrupts, TIMER};
use crate::state::{Reader, StateError, StateValue, Writer};

/// Counter bit selected by TAC bits 1-0, in T-cycles between TIMA ticks:
/// 4096 Hz, 262144 Hz, 65536 Hz and 16384 Hz respectively.
const COUNTER_BITS: [u16; 4] = [9, 3, 5, 7];
/// TIMA stays at zero this many T-cycles before reloading from TMA.
const RELOAD_DELAY: u32 = 4;

#[derive(Clone, Debug, Default)]
pub struct Timer {
    counter: u16,
    pub tima: u8,
    pub tma: u8,
    pub tac: u8,
    /// Falling-edge detector state: was the selected, enabled bit high?
    edge_was_high: bool,
    /// T-cycles left before an overflowed TIMA reloads; zero when not reloading.
    reload_in: u32,
}

/// Value of the free-running counter when the DMG boot ROM hands over to
/// the cartridge. Mooneye's `boot_div` pins DIV to $AB with its next
/// increment 53 to 56 dots after the handoff; the bits above DIV are
/// arbitrary.
pub const DMG_BOOT_COUNTER: u16 = 0xABC9;

impl Timer {
    /// The counter as the boot ROM leaves it, so DIV and its phase match a
    /// console that has just run the boot ROM.
    pub fn post_boot() -> Self {
        Self {
            counter: DMG_BOOT_COUNTER,
            ..Self::default()
        }
    }

    pub fn read_div(&self) -> u8 {
        (self.counter >> 8) as u8
    }

    pub fn read_tima(&self) -> u8 {
        self.tima
    }

    pub fn read_tac(&self) -> u8 {
        self.tac | 0xF8
    }

    /// Advance by `dots` T-cycles, requesting the timer interrupt as needed.
    pub fn tick(&mut self, dots: u32, interrupts: &mut Interrupts) {
        for _ in 0..dots {
            self.counter = self.counter.wrapping_add(1);
            if self.reload_in > 0 {
                self.reload_in -= 1;
                if self.reload_in == 0 {
                    self.tima = self.tma;
                    interrupts.request(TIMER);
                }
            }
            self.detect_edge(interrupts);
        }
    }

    pub fn write_div(&mut self, interrupts: &mut Interrupts) {
        self.counter = 0;
        self.detect_edge(interrupts);
    }

    pub fn write_tima(&mut self, value: u8) {
        // A write during the reload window is lost; the reload wins.
        if self.reload_in == 0 {
            self.tima = value;
        }
    }

    pub fn write_tma(&mut self, value: u8) {
        // A pending reload reads TMA when it fires, so it picks up this value.
        self.tma = value;
    }

    pub fn write_tac(&mut self, value: u8, interrupts: &mut Interrupts) {
        self.tac = value & 0x07;
        self.detect_edge(interrupts);
    }

    /// TIMA ticks when the selected bit of the counter, gated by the enable
    /// flag, goes from high to low.
    fn detect_edge(&mut self, _interrupts: &mut Interrupts) {
        let bit = (self.counter >> COUNTER_BITS[(self.tac & 3) as usize]) & 1;
        let high = self.tac & 4 != 0 && bit == 1;
        if self.edge_was_high && !high {
            self.increment_tima();
        }
        self.edge_was_high = high;
    }

    fn increment_tima(&mut self) {
        match self.tima {
            0xFF => {
                self.tima = 0;
                self.reload_in = RELOAD_DELAY;
            }
            value => self.tima = value + 1,
        }
    }
}

impl Timer {
    pub const STATE_BYTES: usize = u16::SIZE + 3 * u8::SIZE + bool::SIZE + u32::SIZE;

    pub fn save(&self, writer: &mut Writer<'_>) {
        writer.put(self.counter);
        writer.put(self.tima);
        writer.put(self.tma);
        writer.put(self.tac);
        writer.put(self.edge_was_high);
        writer.put(self.reload_in);
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.counter = reader.get()?;
        self.tima = reader.get()?;
        self.tma = reader.get()?;
        self.tac = reader.get()?;
        self.edge_was_high = reader.get()?;
        self.reload_in = reader.get()?;
        if self.tac > 7 || self.reload_in > RELOAD_DELAY {
            return Err(StateError::Corrupt);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_reject_impossible_reload_delays_and_tac_flags() {
        for offset in [4, 6] {
            let mut bytes = [0; Timer::STATE_BYTES];
            bytes[offset] = 0xFF;
            assert_eq!(
                Timer::default().load(&mut Reader::new(&bytes)),
                Err(StateError::Corrupt)
            );
        }
    }

    fn timer_with_div(div: u16) -> Timer {
        Timer {
            counter: div << 8,
            ..Timer::default()
        }
    }

    #[test]
    fn div_is_the_upper_counter_byte_and_runs_at_4_mhz() {
        let mut timer = Timer::default();
        let mut interrupts = Interrupts::default();
        timer.tick(256, &mut interrupts);
        assert_eq!(timer.read_div(), 1);
        timer.tick(255, &mut interrupts);
        assert_eq!(timer.read_div(), 1);
        timer.tick(1, &mut interrupts);
        assert_eq!(timer.read_div(), 2);
    }

    #[test]
    fn tima_ticks_at_4096_hz_when_enabled() {
        let mut timer = Timer {
            tac: 0x04, // enabled, 4096 Hz
            ..Timer::default()
        };
        let mut interrupts = Interrupts::default();
        timer.tick(1024, &mut interrupts);
        assert_eq!(timer.tima, 1, "first falling edge of bit 9 at 1024");
        timer.tick(1024, &mut interrupts);
        assert_eq!(timer.tima, 2);
    }

    #[test]
    fn disabled_timer_does_not_tick() {
        let mut timer = Timer::default();
        let mut interrupts = Interrupts::default();
        timer.tick(8192, &mut interrupts);
        assert_eq!(timer.tima, 0);
    }

    #[test]
    fn overflow_reloads_from_tma_after_four_cycles_and_requests_interrupt() {
        let mut timer = Timer {
            tac: 0x05, // enabled, 262144 Hz: bit 3
            tima: 0xFF,
            tma: 0x42,
            ..Timer::default()
        };
        let mut interrupts = Interrupts::default();
        timer.tick(16, &mut interrupts);
        assert_eq!(timer.tima, 0, "overflow reads as zero during the window");
        assert_eq!(interrupts.flagged & TIMER, 0);
        timer.tick(3, &mut interrupts);
        assert_eq!(timer.tima, 0);
        timer.tick(1, &mut interrupts);
        assert_eq!(timer.tima, 0x42);
        assert_eq!(interrupts.flagged & TIMER, TIMER);
    }

    #[test]
    fn writing_div_resets_the_counter_and_can_tick_tima() {
        let mut timer = Timer {
            tac: 0x04,
            ..timer_with_div(0x02)
        };
        let mut interrupts = Interrupts::default();
        timer.tick(1, &mut interrupts); // bit 9 high: 0x0200 set
        timer.write_div(&mut interrupts);
        assert_eq!(timer.read_div(), 0);
        assert_eq!(timer.tima, 1, "falling edge from the reset ticks TIMA");
    }

    #[test]
    fn tima_write_during_reload_is_lost() {
        let mut timer = Timer {
            tac: 0x05,
            tima: 0xFF,
            tma: 0x10,
            ..Timer::default()
        };
        let mut interrupts = Interrupts::default();
        timer.tick(16, &mut interrupts);
        timer.write_tima(0x99);
        timer.tick(4, &mut interrupts);
        assert_eq!(timer.tima, 0x10);
    }
}
