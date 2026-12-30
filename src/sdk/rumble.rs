//! MBC5 feedback follows the pinned libretro frontend's per-step write ratio.
//! The motor is host output, never a snapshot or battery-backed device.

use retroflux_sdk::{CoreOption, FrameContext, MotorState, RumbleMotor};

/// Controller rumble strength, from 0 (off) through 10 (full).
pub const RUMBLE_OPTION: &str = "retroflux_gb_rumble_level";
pub(super) const OPTION: CoreOption = CoreOption::new(
    RUMBLE_OPTION,
    "Controller rumble strength",
    "10",
    &["10", "9", "8", "7", "6", "5", "4", "3", "2", "1", "0"],
)
.info("Motor strength for rumble cartridges on supported controllers. Set to 0 to disable.");

#[derive(Clone, Debug)]
pub(crate) struct Rumble {
    maximum: u16,
    intended: u16,
    last: [MotorState; 2],
}

impl Default for Rumble {
    fn default() -> Self {
        Self {
            maximum: u16::MAX,
            intended: 0,
            last: Default::default(),
        }
    }
}

impl Rumble {
    // The export may already have stopped active motors. Native hosts
    // receive the newly requested state on the next frame.
    pub(crate) fn invalidate(&mut self) {
        self.intended = 0;
        for last in &mut self.last {
            if last.acknowledged() != Some(0) {
                last.invalidate();
            }
        }
    }

    pub(super) fn set(&mut self, value: &str) -> bool {
        if !OPTION.values.contains(&value) {
            return false;
        }
        let level = value.parse::<u16>().expect("numeric rumble choice");
        self.maximum = if level == 0 { 0 } else { 0x1999 * level + 5 };
        true
    }

    fn strength(&self, (on, writes): (u32, u32)) -> u16 {
        if writes == 0 {
            return 0;
        }
        (u64::from(self.maximum) * u64::from(on) / u64::from(writes)) as u16
    }

    pub(super) fn present(
        &mut self,
        frame: &mut FrameContext<'_>,
        samples: (u32, u32),
        duplicate: bool,
    ) {
        // A repeated video step doesn't sample the cartridge. Disabling
        // feedback is still immediate, even if the next step is a repeat.
        if !duplicate || self.maximum == 0 {
            self.intended = self.strength(samples);
        }
        for (last, motor) in self
            .last
            .iter_mut()
            .zip([RumbleMotor::Weak, RumbleMotor::Strong])
        {
            last.submit(frame, 0, motor, self.intended);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_scales_the_fraction_of_active_writes_without_overflow() {
        let mut rumble = Rumble::default();
        assert_eq!(rumble.strength((0, 0)), 0);
        assert_eq!(rumble.strength((2, 3)), 43690);
        assert_eq!(rumble.strength((u32::MAX, u32::MAX)), u16::MAX);
        assert!(rumble.set("5"));
        assert_eq!(rumble.strength((1, 1)), 32770);
        for invalid in ["11", "-1", "01", ""] {
            assert!(!rumble.set(invalid));
            assert_eq!(rumble.strength((1, 2)), 16385);
        }
        assert!(rumble.set("0"));
        assert_eq!(rumble.strength((1, 1)), 0);
    }
}
