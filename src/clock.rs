//! Durations crossing the scheduler boundary. Absolute time stays in u64
//! base dots. KEY1 changes how many CPU ticks fit in a dot: the timer,
//! serial port and OAM DMA follow the CPU, while LCD and cartridge clocks
//! keep their base-dot rate.

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Dots(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct CpuTicks(pub u32);

impl CpuTicks {
    pub const M_CYCLE: Self = Self(4);

    /// First whole dot by which this many T-cycles will have elapsed.
    /// Round only the observation deadline, never a device's own clock.
    pub const fn dots_ceil(self, double_speed: bool) -> Dots {
        Dots(self.0.div_ceil(ticks_per_dot(double_speed)))
    }
}

impl Dots {
    pub const PER_SECOND: u32 = crate::DOTS_PER_SECOND as u32;

    pub const fn cpu_ticks(self, double_speed: bool) -> CpuTicks {
        CpuTicks(self.0 * ticks_per_dot(double_speed))
    }
}

const fn ticks_per_dot(double_speed: bool) -> u32 {
    if double_speed { 2 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadlines_round_up_but_machine_cycles_convert_exactly() {
        for (double_speed, dots_per_m_cycle) in [(false, Dots(4)), (true, Dots(2))] {
            assert_eq!(CpuTicks::M_CYCLE.dots_ceil(double_speed), dots_per_m_cycle);
            assert_eq!(dots_per_m_cycle.cpu_ticks(double_speed), CpuTicks::M_CYCLE);
            for ticks in [1, 2, 3, 4, 5, u32::MAX] {
                let deadline = CpuTicks(ticks).dots_ceil(double_speed);
                assert!(Dots(deadline.0 - 1).cpu_ticks(double_speed) < CpuTicks(ticks));
                assert!(
                    u64::from(deadline.0) * u64::from(ticks_per_dot(double_speed))
                        >= u64::from(ticks)
                );
            }
        }
    }
}
