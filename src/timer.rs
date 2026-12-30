//! DIV, TIMA, TMA and TAC ($FF04-$FF07).
//!
//! Gambatte's Memory tracks the last DIV write separately from Tima's
//! free-running CPU clock. TAC selects an edge on that clock, not on the
//! visible DIV value. Overflow reloads TIMA and requests an interrupt four
//! T-cycles later.

use crate::Model;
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
    div_origin: u16,
    pub tima: u8,
    pub tma: u8,
    pub tac: u8,
    /// Falling-edge detector state: was the selected, enabled bit high?
    edge_was_high: bool,
    reload: Reload,
}

impl Timer {
    pub fn post_boot(model: Model) -> Self {
        // initstate.cpp: DIV starts at $1C with divLastUpdate = 0.
        // Adding $1C00 to cycleCounter preserves all four TAC phases.
        Self {
            counter: if model.is_cgb() { 0x1ea0 } else { 0xabcc },
            ..Self::default()
        }
    }

    pub fn read_div(&self) -> u8 {
        (self.counter.wrapping_sub(self.div_origin) >> 8) as u8
    }

    pub fn read_tima(&self) -> u8 {
        self.tima
    }

    pub fn read_tac(&self) -> u8 {
        self.tac | !TAC_MASK
    }

    /// Distance in CPU T-cycles, not LCD dots. A write can move the deadline.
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
    /// four-cycle reload window literal: a TAC write can put another
    /// falling edge inside it, even on the reload cycle itself.
    pub fn advance(&mut self, CpuTicks(mut ticks): CpuTicks, interrupts: &mut Interrupts) {
        while ticks != 0 {
            if self.reload != Reload::Idle {
                self.counter = self.counter.wrapping_add(1);
                self.reload = match self.reload {
                    Reload::Pending(1) => {
                        self.reload_now(interrupts);
                        Reload::Reloading
                    }
                    Reload::Pending(remaining) => Reload::Pending(remaining - 1),
                    Reload::Reloading | Reload::Idle => Reload::Idle,
                };
                self.detect_edge();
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

    pub fn write_div(&mut self) {
        self.div_origin = self.counter;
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
        let value = value & TAC_MASK;
        if value == self.tac {
            return;
        }
        // Tima::setTac rewinds the running clock by half a period plus three
        // cycles before stopping or reselecting it. That completes a pending
        // reload, or a tick whose selected bit was high, whatever the new
        // value selects. An overflow from that tick has no reload delay.
        if matches!(self.reload, Reload::Pending(_)) {
            self.reload_now(interrupts);
        }
        if self.edge_was_high {
            self.tima = self.tima.wrapping_add(1);
            if self.tima == 0 {
                self.reload_now(interrupts);
            }
        }
        self.reload = Reload::Idle;
        self.tac = value;
        self.edge_was_high = self.input_high();
    }

    fn reload_now(&mut self, interrupts: &mut Interrupts) {
        self.tima = self.tma;
        interrupts.request(TIMER);
    }

    fn input_high(&self) -> bool {
        self.tac & TAC_ENABLE != 0 && u32::from(self.counter) & (self.period() / 2) != 0
    }

    /// TIMA ticks when the selected bit of the counter, gated by the enable
    /// flag, goes from high to low.
    fn detect_edge(&mut self) {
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
    // v8 used a u32 for reload values 0..=5. Its upper half was zero,
    // exactly the origin needed to resume the old shared DIV/TIMA phase.
    const RELOADING: u16 = RELOAD_DELAY_TICKS as u16 + 1;
    pub const STATE_BYTES: usize = 3 * u16::SIZE + 3 * u8::SIZE + bool::SIZE;

    pub fn save(&self, writer: &mut Writer<'_>) {
        writer.put(self.counter);
        writer.put(self.tima);
        writer.put(self.tma);
        writer.put(self.tac);
        writer.put(self.edge_was_high);
        writer.put(match self.reload {
            Reload::Idle => 0,
            Reload::Pending(ticks) => ticks as u16,
            Reload::Reloading => Self::RELOADING,
        });
        writer.put(self.div_origin);
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.counter = reader.get()?;
        self.tima = reader.get()?;
        self.tma = reader.get()?;
        self.tac = reader.get()?;
        self.edge_was_high = reader.get()?;
        self.reload = match reader.get::<u16>()? {
            0 => Reload::Idle,
            ticks if u32::from(ticks) <= RELOAD_DELAY_TICKS => Reload::Pending(u32::from(ticks)),
            Self::RELOADING => Reload::Reloading,
            _ => return Err(StateError::Corrupt),
        };
        self.div_origin = reader.get()?;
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
    fn a_tac_write_completes_a_pending_reload_at_once() {
        for tac in 4..8 {
            let mut irq = Interrupts::default();
            let mut timer = Timer::post_boot(Model::Dmg);
            timer.write_tac(tac, &mut irq);
            let deadline = timer.ticks_to_interrupt().0;
            timer.advance(CpuTicks(deadline - 1), &mut irq);
            assert_eq!(irq.flagged, 0);
            assert_eq!(timer.ticks_to_interrupt().0, 1);
            timer.write_tac(0, &mut irq);
            assert_eq!(irq.flagged, TIMER);
            assert_eq!(timer.ticks_to_interrupt().0, u32::MAX);
        }
    }

    #[test]
    fn rewriting_the_same_tac_leaves_a_pending_reload_alone() {
        let mut irq = Interrupts::default();
        let mut timer = Timer::post_boot(Model::Dmg);
        timer.write_tac(5, &mut irq);
        timer.advance(CpuTicks(timer.ticks_to_interrupt().0 - 1), &mut irq);
        timer.write_tac(5, &mut irq);
        assert_eq!(irq.flagged, 0);
        assert_eq!(timer.ticks_to_interrupt().0, 1);
    }

    #[test]
    fn a_tac_write_ticks_tima_when_the_old_bit_was_high() {
        // The tick follows the old selection, even when the new one is
        // also high. An overflow reloads without the usual delay.
        for (tima, expected, request) in [(7, 8, 0), (0xff, 0x42, TIMER)] {
            let mut irq = Interrupts::default();
            let mut timer = Timer::post_boot(Model::Dmg);
            timer.counter = 0x0208; // bits 3 and 9 are both high
            timer.write_tac(5, &mut irq);
            timer.tima = tima;
            timer.tma = 0x42;
            timer.write_tac(4, &mut irq);
            assert_eq!(timer.tima, expected);
            assert_eq!(irq.flagged, request);
        }
    }

    fn reference_ticks(reference: &mut Timer, span: u32, expected_irq: &mut Interrupts) {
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
            reference.detect_edge();
        }
    }

    fn bytes(t: &Timer) -> [u8; Timer::STATE_BYTES] {
        let mut bytes = [0; Timer::STATE_BYTES];
        t.save(&mut Writer::new(&mut bytes));
        bytes
    }

    #[test]
    fn v8_timer_layout_preserves_legacy_reload_and_separate_div_origin() {
        for tag in 0..=5 {
            // Old little-endian u32 reload tags decode with DIV origin zero.
            for origin in [0u16, 0x5678] {
                let [lo, hi] = origin.to_le_bytes();
                let image = [0x38, 0x12, 0, 0xab, 5, 1, tag, 0, lo, hi];
                let mut timer = Timer::default();
                let mut reader = Reader::new(&image);
                timer.load(&mut reader).unwrap();
                reader.finish().unwrap();
                assert_eq!(timer.counter, 0x1238);
                assert_eq!(timer.div_origin, origin);
                assert_eq!(
                    timer.reload,
                    match tag {
                        0 => Reload::Idle,
                        5 => Reload::Reloading,
                        _ => Reload::Pending(tag.into()),
                    }
                );
                assert_eq!(bytes(&timer), image);
            }
        }
    }

    #[test]
    fn batched_reload_deadlines_match_single_ticks_across_counter_wraps() {
        for tac in 4..8 {
            for tma in [0, 0xfe, 0xff] {
                let mut fast = Timer {
                    counter: 0xfffd,
                    tima: 0xff,
                    tma,
                    ..Timer::default()
                };
                fast.write_tac(tac, &mut Interrupts::default());
                let mut slow = fast.clone();
                // Three ticks to wrap, then each pending phase and the IRQ;
                // finish with a single batch spanning two counter wraps.
                for span in [2, 1, 1, 1, 1, 1, 1, 131_073] {
                    let (mut irq, mut expected) = (Interrupts::default(), Interrupts::default());
                    fast.advance(CpuTicks(span), &mut irq);
                    reference_ticks(&mut slow, span, &mut expected);
                    assert_eq!(irq, expected, "TAC {tac}, TMA {tma}, span {span}");
                    assert_eq!(
                        bytes(&fast),
                        bytes(&slow),
                        "TAC {tac}, TMA {tma}, span {span}"
                    );
                }
            }
        }
    }

    #[test]
    fn arbitrary_spans_and_register_writes_match_the_t_cycle_circuit() {
        let mut timer = Timer::post_boot(Model::Dmg);
        let mut reference = timer.clone();
        let mut seed = 123456789_u32;
        for i in 0..2048 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let value = (seed >> 24) as u8;
            let mut irq = Interrupts::default();
            let mut expected_irq = irq.clone();
            for t in [&mut timer, &mut reference] {
                match seed >> 16 & 3 {
                    0 => t.write_div(),
                    1 => t.write_tima(value),
                    2 => t.write_tma(value),
                    _ => t.write_tac(value, &mut Interrupts::default()),
                }
            }
            let span = if i % 2 == 0 { seed % 17 } else { seed % 8192 };
            timer.advance(CpuTicks(span), &mut irq);
            reference_ticks(&mut reference, span, &mut expected_irq);
            assert_eq!(irq, expected_irq);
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
    fn writing_div_does_not_rephase_gambattes_tima() {
        let mut timer = Timer {
            tac: 0x04,
            ..timer_with_div(0x02)
        };
        let mut interrupts = Interrupts::default();
        timer.advance(CpuTicks(1), &mut interrupts); // bit 9 high: 0x0200 set
        timer.write_div();
        assert_eq!(timer.read_div(), 0);
        assert_eq!(timer.tima, 0);
        timer.advance(CpuTicks(511), &mut interrupts);
        assert_eq!(timer.tima, 1);
        assert_eq!(timer.read_div(), 1);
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
