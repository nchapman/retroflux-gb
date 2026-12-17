//! DIV, TIMA, TMA and TAC ($FF04-$FF07).
//!
//! DIV is the upper byte of a free-running 16-bit counter that advances once
//! per T-cycle. TIMA increments on the falling edge of one counter bit chosen
//! by TAC, gated by the TAC enable bit — so writing DIV or toggling TAC can
//! tick TIMA. On overflow TIMA reads as zero for four T-cycles, then reloads
//! from TMA and requests a timer interrupt.

use crate::clock::CpuTicks;
use crate::interrupt::{Interrupts, TIMER};
use crate::state::{Reader, StateError, StateValue, Writer};

/// Counter bit selected by TAC bits 1-0, in T-cycles between TIMA ticks:
/// 4096 Hz, 262144 Hz, 65536 Hz and 16384 Hz respectively.
const COUNTER_BITS: [u16; 4] = [9, 3, 5, 7];
/// TIMA stays at zero this many T-cycles before reloading from TMA.
const RELOAD_DELAY_TICKS: u32 = CpuTicks::M_CYCLE.0;
const TIMA_MODULUS: u32 = 1 << u8::BITS;
const TAC_ENABLE: u8 = 1 << 2;
const TAC_CLOCK_SELECT: u8 = 0b11;
const TAC_MASK: u8 = TAC_ENABLE | TAC_CLOCK_SELECT;

/// CPU writes distinguish the overflow cycle from the following reload.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Reload {
    #[default]
    Idle,
    Pending(u32),
    Reloading,
}

#[derive(Clone, Debug, Default)]
pub struct Timer {
    counter: u16,
    pub tima: u8,
    pub tma: u8,
    pub tac: u8,
    /// Falling-edge detector state: was the selected, enabled bit high?
    edge_was_high: bool,
    reload: Reload,
}

/// Value of the free-running counter when the DMG boot ROM hands over to
/// the cartridge. With register accesses at M-cycle start, Mooneye's
/// boot_div-dmgABCmgb sees the old DIV at T=48 and the new one at T=52
/// (modulo 256). Use the M-cycle-aligned edge, as in Gambatte.
const DMG_BOOT_COUNTER: u16 = 0xabcc;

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
        self.tac | !TAC_MASK
    }

    /// Distance in CPU T-cycles, not LCD dots. A write can move the
    /// deadline, including starting a reload while disabling the clock.
    pub fn ticks_to_interrupt(&self) -> CpuTicks {
        CpuTicks(if let Reload::Pending(ticks) = self.reload {
            ticks
        } else if self.tac & TAC_ENABLE != 0 {
            self.ticks_to_overflow() + RELOAD_DELAY_TICKS
        } else {
            u32::MAX
        })
    }

    fn period(&self) -> u32 {
        // A falling edge comes once per complete high/low period.
        let bit = COUNTER_BITS[(self.tac & TAC_CLOCK_SELECT) as usize];
        1 << (bit + 1)
    }

    fn ticks_to_overflow(&self) -> u32 {
        let period = self.period();
        (TIMA_MODULUS - u32::from(self.tima)) * period - (u32::from(self.counter) & (period - 1))
    }

    /// Count falling edges arithmetically between overflows. Keep the
    /// four-cycle reload window literal: a DIV/TAC write can put another
    /// falling edge inside it, even on the reload cycle itself.
    pub fn advance(&mut self, CpuTicks(mut ticks): CpuTicks, interrupts: &mut Interrupts) {
        while ticks != 0 {
            if self.reload != Reload::Idle {
                self.counter = self.counter.wrapping_add(1);
                self.reload = match self.reload {
                    Reload::Pending(1) => {
                        self.tima = self.tma;
                        interrupts.request(TIMER);
                        Reload::Reloading
                    }
                    Reload::Pending(remaining) => Reload::Pending(remaining - 1),
                    Reload::Reloading | Reload::Idle => Reload::Idle,
                };
                self.detect_edge(interrupts);
                ticks -= 1;
            } else if self.tac & TAC_ENABLE == 0 {
                self.counter = self.counter.wrapping_add(ticks as u16);
                return;
            } else {
                let period = self.period();
                let phase = u32::from(self.counter) & (period - 1);
                let span = ticks.min(self.ticks_to_overflow());
                let edges = (phase + span) / period;
                self.counter = self.counter.wrapping_add(span as u16);
                self.edge_was_high = self.input_high();
                let tima = u32::from(self.tima) + edges;
                self.tima = tima as u8;
                if tima == TIMA_MODULUS {
                    self.reload = Reload::Pending(RELOAD_DELAY_TICKS);
                }
                ticks -= span;
            }
        }
    }

    pub fn write_div(&mut self, interrupts: &mut Interrupts) {
        self.counter = 0;
        self.detect_edge(interrupts);
    }

    pub fn write_tima(&mut self, value: u8) {
        if self.reload != Reload::Reloading {
            self.reload = Reload::Idle;
            self.tima = value;
        }
    }

    pub fn write_tma(&mut self, value: u8) {
        self.tma = value;
        if self.reload == Reload::Reloading {
            self.tima = value;
        }
    }

    pub fn write_tac(&mut self, value: u8, interrupts: &mut Interrupts) {
        self.tac = value & TAC_MASK;
        self.detect_edge(interrupts);
    }

    fn input_high(&self) -> bool {
        self.tac & TAC_ENABLE != 0 && u32::from(self.counter) & (self.period() / 2) != 0
    }

    /// TIMA ticks when the selected bit of the counter, gated by the enable
    /// flag, goes from high to low.
    fn detect_edge(&mut self, _interrupts: &mut Interrupts) {
        let high = self.input_high();
        if self.edge_was_high && !high {
            self.increment_tima();
        }
        self.edge_was_high = high;
    }

    fn increment_tima(&mut self) {
        match self.tima {
            0xFF => {
                self.tima = 0;
                self.reload = Reload::Pending(RELOAD_DELAY_TICKS);
            }
            value => self.tima = value + 1,
        }
    }
}

impl Timer {
    // Keep the v8 countdown word: 0 is idle, 1..=4 are pending. The
    // next unused code marks the boundary where writes still collide.
    const RELOADING: u32 = RELOAD_DELAY_TICKS + 1;
    pub const STATE_BYTES: usize = u16::SIZE + 3 * u8::SIZE + bool::SIZE + u32::SIZE;

    pub fn save(&self, writer: &mut Writer<'_>) {
        writer.put(self.counter);
        writer.put(self.tima);
        writer.put(self.tma);
        writer.put(self.tac);
        writer.put(self.edge_was_high);
        writer.put(match self.reload {
            Reload::Idle => 0,
            Reload::Pending(ticks) => ticks,
            Reload::Reloading => Self::RELOADING,
        });
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.counter = reader.get()?;
        self.tima = reader.get()?;
        self.tma = reader.get()?;
        self.tac = reader.get()?;
        self.edge_was_high = reader.get()?;
        self.reload = match reader.get::<u32>()? {
            0 => Reload::Idle,
            ticks @ 1..=RELOAD_DELAY_TICKS => Reload::Pending(ticks),
            Self::RELOADING => Reload::Reloading,
            _ => return Err(StateError::Corrupt),
        };
        if self.tac > TAC_MASK || self.edge_was_high != self.input_high() {
            return Err(StateError::Corrupt);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupt_prediction_includes_reload_even_when_tac_stops_the_clock() {
        for tac in 4..8 {
            let mut irq = Interrupts::default();
            let mut timer = Timer::post_boot();
            timer.write_tac(tac, &mut irq);
            let deadline = timer.ticks_to_interrupt().0;
            timer.advance(CpuTicks(deadline - 1), &mut irq);
            assert_eq!(irq.flagged, 0);
            assert_eq!(timer.ticks_to_interrupt().0, 1);
            timer.write_tac(0, &mut irq);
            assert_eq!(timer.ticks_to_interrupt().0, 1);
            timer.advance(CpuTicks(1), &mut irq);
            assert_eq!(irq.flagged, TIMER);
            assert_eq!(timer.ticks_to_interrupt().0, u32::MAX);
        }
    }

    #[test]
    fn arbitrary_spans_and_register_writes_match_the_t_cycle_circuit() {
        let mut timer = Timer::post_boot();
        let mut reference = timer.clone();
        let mut seed = 123456789_u32;
        for i in 0..2048 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let value = (seed >> 24) as u8;
            let mut irq = Interrupts::default();
            let mut expected_irq = irq.clone();
            for t in [&mut timer, &mut reference] {
                match seed >> 16 & 3 {
                    0 => t.write_div(&mut Interrupts::default()),
                    1 => t.write_tima(value),
                    2 => t.write_tma(value),
                    _ => t.write_tac(value, &mut Interrupts::default()),
                }
            }
            let span = if i % 2 == 0 { seed % 17 } else { seed % 8192 };
            timer.advance(CpuTicks(span), &mut irq);
            for _ in 0..span {
                reference.counter = reference.counter.wrapping_add(1);
                if let Reload::Pending(ticks) = reference.reload {
                    if ticks == 1 {
                        reference.tima = reference.tma;
                        expected_irq.request(TIMER);
                        reference.reload = Reload::Reloading;
                    } else {
                        reference.reload = Reload::Pending(ticks - 1);
                    }
                } else {
                    reference.reload = Reload::Idle;
                }
                reference.detect_edge(&mut expected_irq);
            }
            assert_eq!(irq, expected_irq);
            let bytes = |t: &Timer| {
                let mut bytes = [0; Timer::STATE_BYTES];
                t.save(&mut Writer::new(&mut bytes));
                bytes
            };
            assert_eq!(bytes(&timer), bytes(&reference), "span {i}");
        }
    }

    #[test]
    fn snapshots_reject_impossible_reload_delays_tac_and_edge_latches() {
        for offset in [4, 5, 6] {
            let mut bytes = [0; Timer::STATE_BYTES];
            bytes[offset] = if offset == 5 { 1 } else { 0xff };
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
        timer.advance(CpuTicks(256), &mut interrupts);
        assert_eq!(timer.read_div(), 1);
        timer.advance(CpuTicks(255), &mut interrupts);
        assert_eq!(timer.read_div(), 1);
        timer.advance(CpuTicks(1), &mut interrupts);
        assert_eq!(timer.read_div(), 2);
    }

    #[test]
    fn tima_ticks_at_4096_hz_when_enabled() {
        let mut timer = Timer {
            tac: 0x04, // enabled, 4096 Hz
            ..Timer::default()
        };
        let mut interrupts = Interrupts::default();
        timer.advance(CpuTicks(1024), &mut interrupts);
        assert_eq!(timer.tima, 1, "first falling edge of bit 9 at 1024");
        timer.advance(CpuTicks(1024), &mut interrupts);
        assert_eq!(timer.tima, 2);
    }

    #[test]
    fn disabled_timer_does_not_tick() {
        let mut timer = Timer::default();
        let mut interrupts = Interrupts::default();
        timer.advance(CpuTicks(8192), &mut interrupts);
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
        timer.advance(CpuTicks(16), &mut interrupts);
        assert_eq!(timer.tima, 0, "overflow reads as zero during the window");
        assert_eq!(interrupts.flagged & TIMER, 0);
        timer.advance(CpuTicks(3), &mut interrupts);
        assert_eq!(timer.tima, 0);
        timer.advance(CpuTicks(1), &mut interrupts);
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
        timer.advance(CpuTicks(1), &mut interrupts); // bit 9 high: 0x0200 set
        timer.write_div(&mut interrupts);
        assert_eq!(timer.read_div(), 0);
        assert_eq!(timer.tima, 1, "falling edge from the reset ticks TIMA");
    }

    #[test]
    fn tima_write_on_overflow_cancels_the_reload_and_interrupt() {
        let mut timer = overflowing_timer();
        let mut irq = Interrupts::default();
        timer.write_tima(0x99);
        timer.advance(CpuTicks::M_CYCLE, &mut irq);
        assert_eq!(timer.read_tima(), 0x99);
        assert_eq!(irq.flagged, 0);
    }

    fn overflowing_timer() -> Timer {
        let mut timer = Timer {
            tac: 0x05,
            tima: 0xff,
            tma: 0x10,
            ..Timer::default()
        };
        timer.advance(CpuTicks(16), &mut Interrupts::default());
        timer
    }

    #[test]
    fn restoring_the_reload_boundary_preserves_write_collisions() {
        let mut timer = overflowing_timer();
        timer.advance(CpuTicks::M_CYCLE, &mut Interrupts::default());
        let mut bytes = [0; Timer::STATE_BYTES];
        timer.save(&mut Writer::new(&mut bytes));
        let mut restored = Timer::default();
        restored.load(&mut Reader::new(&bytes)).unwrap();
        restored.write_tima(0x99);
        assert_eq!(restored.read_tima(), 0x10);
    }

    #[test]
    fn on_reload_tima_writes_are_lost_and_tma_writes_reach_both_registers() {
        let mut timer = overflowing_timer();
        let mut irq = Interrupts::default();
        timer.advance(CpuTicks::M_CYCLE, &mut irq);
        assert_eq!(irq.flagged, TIMER);
        timer.write_tima(0x99);
        assert_eq!(timer.read_tima(), 0x10);
        timer.write_tma(0x42);
        assert_eq!(timer.read_tima(), 0x42);
        timer.advance(CpuTicks::M_CYCLE, &mut irq);
        timer.write_tma(0x11);
        assert_eq!(timer.read_tima(), 0x42);
        timer.write_tima(0x99);
        assert_eq!(timer.read_tima(), 0x99);
    }
}
