//! Frontend input policy, applied once per poll before driving the Game Boy rows.

use crate::{Buttons, joypad};
use retroflux_sdk::{Button, CoreOption, Joypad, OptionMetadata};

/// Repeat interval for X (Turbo A) and Y (Turbo B), in frames from 4 to 120, or Disabled.
pub const TURBO_PERIOD_OPTION: &str = "retroflux_gb_turbo_period";
/// Allow simultaneous left/right and up/down instead of cancelling each pair.
pub const OPPOSING_DIRECTIONS_OPTION: &str = "retroflux_gb_opposing_directions";

const MIN_PERIOD: u8 = 4;
const PERIODS: &[&str] = &[
    "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16", "17", "18", "19", "20",
    "21", "22", "23", "24", "25", "26", "27", "28", "29", "30", "31", "32", "33", "34", "35", "36",
    "37", "38", "39", "40", "41", "42", "43", "44", "45", "46", "47", "48", "49", "50", "51", "52",
    "53", "54", "55", "56", "57", "58", "59", "60", "61", "62", "63", "64", "65", "66", "67", "68",
    "69", "70", "71", "72", "73", "74", "75", "76", "77", "78", "79", "80", "81", "82", "83", "84",
    "85", "86", "87", "88", "89", "90", "91", "92", "93", "94", "95", "96", "97", "98", "99",
    "100", "101", "102", "103", "104", "105", "106", "107", "108", "109", "110", "111", "112",
    "113", "114", "115", "116", "117", "118", "119", "120", "Disabled",
];
const DISABLED: &str = "Disabled";
const ENABLED: &str = "Enabled";

pub(crate) const OPTIONS: [CoreOption; 2] = [
    CoreOption {
        key: TURBO_PERIOD_OPTION,
        description: "Turbo button period",
        default: PERIODS[0],
        values: PERIODS,
    },
    CoreOption {
        key: OPPOSING_DIRECTIONS_OPTION,
        description: "Allow opposing directions",
        default: DISABLED,
        values: &[DISABLED, ENABLED],
    },
];

pub(crate) const METADATA: [OptionMetadata; 2] = [
    OptionMetadata {
        key: TURBO_PERIOD_OPTION,
        info: "Frames between presses while holding X (Turbo A) or Y (Turbo B).",
        category: "",
        labels: &[],
    },
    OptionMetadata {
        key: OPPOSING_DIRECTIONS_OPTION,
        info: "Allow left and right or up and down together. Some games may glitch.",
        category: "",
        labels: &[],
    },
];

#[derive(Clone, Debug)]
pub(crate) struct Input {
    allow_opposites: bool,
    period: u8,
    turbo_a: u8,
    turbo_b: u8,
}

impl Default for Input {
    fn default() -> Self {
        Self {
            allow_opposites: false,
            period: MIN_PERIOD,
            turbo_a: 0,
            turbo_b: 0,
        }
    }
}

impl Input {
    pub(crate) fn set(&mut self, key: &str, value: &str) -> bool {
        match (key, value) {
            (TURBO_PERIOD_OPTION, value) => {
                let Some(index) = PERIODS.iter().position(|&choice| choice == value) else {
                    return false;
                };
                self.period = if value == DISABLED {
                    0
                } else {
                    MIN_PERIOD + index as u8
                };
            }
            (OPPOSING_DIRECTIONS_OPTION, ENABLED) => self.allow_opposites = true,
            (OPPOSING_DIRECTIONS_OPTION, DISABLED) => self.allow_opposites = false,
            _ => return false,
        }
        // Gambatte reloads the turbo period and restarts both trains on option updates.
        self.reset();
        true
    }

    pub(crate) fn phases(&self) -> [u8; 2] {
        [self.turbo_a, self.turbo_b]
    }

    pub(crate) fn restore_phases(&mut self, a: u8, b: u8) -> Result<(), crate::StateError> {
        if a >= 120 || b >= 120 {
            return Err(crate::StateError::Corrupt);
        }
        // The host can select a different repeat interval before loading.
        self.turbo_a = a % self.period.max(1);
        self.turbo_b = b % self.period.max(1);
        Ok(())
    }

    pub(crate) fn reset(&mut self) {
        self.turbo_a = 0;
        self.turbo_b = 0;
    }

    pub(crate) fn map(&mut self, pad: Joypad) -> Buttons {
        let mut buttons = Buttons::from(pad);
        if !self.allow_opposites {
            for pair in [joypad::LEFT | joypad::RIGHT, joypad::UP | joypad::DOWN] {
                if buttons.directions & pair == pair {
                    buttons.directions &= !pair;
                }
            }
        }
        for (button, action, phase) in [
            (Button::X, joypad::A, &mut self.turbo_a),
            (Button::Y, joypad::B, &mut self.turbo_b),
        ] {
            if self.period != 0 && pad.pressed(button) {
                if *phase < (self.period / 2).min(15) {
                    buttons.actions |= action;
                }
                *phase = (*phase + 1) % self.period;
            } else {
                *phase = 0;
            }
        }
        buttons
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Button::*;

    fn pad(buttons: &[Button]) -> Joypad {
        Joypad(
            buttons
                .iter()
                .fold(0, |bits, &button| bits | (1 << button as u8)),
        )
    }

    #[test]
    fn opposite_pairs_cancel_independently() {
        let mut input = Input::default();
        for (pressed, kept) in [
            (&[Left, Right, Up, Start][..], &[Up, Start][..]),
            (&[Down, Up, Left], &[Left]),
            (&[Down, Up, Left, Right], &[]),
            (&[Right, Down], &[Right, Down]),
        ] {
            assert_eq!(input.map(pad(pressed)), Buttons::from(pad(kept)));
        }
    }

    #[test]
    fn turbo_buttons_start_on_press_and_restart_independently_after_release() {
        let mut input = Input::default();
        for (pressed, expected) in [
            (&[X][..], joypad::A),
            (&[X, Y], joypad::A | joypad::B),
            (&[X, Y], joypad::B),
            (&[X, Y], 0),
            (&[X, Y], joypad::A),
            (&[Y], joypad::B),
            (&[X, Y], joypad::A | joypad::B),
            (&[X, Y, B], joypad::A | joypad::B),
            (&[X, A], joypad::A),
        ] {
            assert_eq!(input.map(pad(pressed)).actions, expected);
        }
    }

    #[test]
    fn period_controls_repeat_and_caps_the_pulse_at_fifteen_frames() {
        let mut input = Input::default();
        for (period, width) in [(4, 2), (5, 2), (8, 4), (120, 15)] {
            assert!(input.set(TURBO_PERIOD_OPTION, &period.to_string()));
            for frame in 0..=period {
                let on = frame < width || frame == period;
                assert_eq!(
                    input.map(pad(&[X])).actions != 0,
                    on,
                    "period {period}, frame {frame}"
                );
            }
        }
    }

    #[test]
    fn reset_restarts_both_buttons_without_changing_settings() {
        let mut input = Input::default();
        assert!(input.set(TURBO_PERIOD_OPTION, "6"));
        assert!(input.set(OPPOSING_DIRECTIONS_OPTION, "Enabled"));
        let held = pad(&[X, Y, Left, Right, Up, Down]);
        for _ in 0..3 {
            input.map(held);
        }
        assert_eq!(input.map(held).actions, 0);
        input.reset();
        for _ in 0..3 {
            assert_eq!(
                input.map(held),
                Buttons {
                    actions: joypad::A | joypad::B,
                    directions: 0xf
                }
            );
        }
        assert!(input.set(OPPOSING_DIRECTIONS_OPTION, "Disabled"));
        assert_eq!(input.map(held), Buttons::from(pad(&[A, B])));
    }

    #[test]
    fn legacy_mapping_ignores_turbo_and_passes_opposites() {
        let mut input = Input::default();
        assert!(input.set(TURBO_PERIOD_OPTION, DISABLED));
        assert!(input.set(OPPOSING_DIRECTIONS_OPTION, ENABLED));
        let chord = pad(&[Up, Down, Left, Right, X, Y]);
        assert_eq!(input.map(chord), Buttons::from(chord));
    }

    #[test]
    fn only_declared_choices_are_valid_and_rejection_preserves_phase() {
        let mut input = Input::default();
        assert!(
            PERIODS
                .strip_suffix(&[DISABLED])
                .unwrap()
                .iter()
                .copied()
                .eq((4..=120).map(|n| n.to_string()))
        );
        for (option, metadata) in OPTIONS.iter().zip(METADATA) {
            assert_eq!(option.key, metadata.key);
            for value in option.values {
                assert!(input.set(option.key, value));
            }
            assert!(input.set(option.key, option.default));
        }
        let held = pad(&[X, Left, Right]);
        input.map(held);
        input.map(held);
        for value in ["3", "121", "04", "+5", "fast"] {
            assert!(!input.set(TURBO_PERIOD_OPTION, value));
        }
        assert!(!input.set(OPPOSING_DIRECTIONS_OPTION, "sometimes"));
        assert!(!input.set("unknown", "4"));
        assert_eq!(input.map(held), Buttons::EMPTY);
    }
}
