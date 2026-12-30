//! Presentation-only RGB565 transforms from Gambatte's video_libretro.cpp
//! (c29be25df4e65241cb91830f138e2ef93a4cbdbd, GPL-2.0-only).
//! Copyright (C) 2007 Sindre Aamås.

use retroflux_sdk::{CoreOption, OptionMetadata};

/// Whether to correct GBC colors, all colors, or neither.
pub const COLOR_CORRECTION_OPTION: &str = "retroflux_gb_color_correction";
/// Accurate LCD simulation or fast integer color mixing.
pub const CORRECTION_MODE_OPTION: &str = "retroflux_gb_correction_mode";
/// Simulated frontlight position for accurate color correction.
pub const FRONTLIGHT_OPTION: &str = "retroflux_gb_frontlight";
/// Luminosity-based darkening percentage, independent of color correction.
pub const DARK_FILTER_OPTION: &str = "retroflux_gb_dark_filter";

const LEVELS: &[&str] = &[
    "0", "5", "10", "15", "20", "25", "30", "35", "40", "45", "50",
];

pub(crate) const OPTIONS: [CoreOption; 4] = [
    CoreOption {
        key: COLOR_CORRECTION_OPTION,
        description: "Color correction",
        default: "GBC only",
        values: &["GBC only", "Always", "Disabled"],
    },
    CoreOption {
        key: CORRECTION_MODE_OPTION,
        description: "Color correction mode",
        default: "Accurate",
        values: &["Accurate", "Fast"],
    },
    CoreOption {
        key: FRONTLIGHT_OPTION,
        description: "Frontlight position",
        default: "Central",
        values: &["Central", "Above Screen", "Below Screen"],
    },
    CoreOption {
        key: DARK_FILTER_OPTION,
        description: "Dark filter level (%)",
        default: "0",
        values: LEVELS,
    },
];

pub(crate) const METADATA: [OptionMetadata; 4] = [
    OptionMetadata {
        key: COLOR_CORRECTION_OPTION,
        info: "GBC only corrects Game Boy Color games and Game Boy games using a GBC palette. Always corrects every palette.",
        category: "",
        labels: &[],
    },
    OptionMetadata {
        key: CORRECTION_MODE_OPTION,
        info: "Accurate simulates the Game Boy Color LCD. Fast uses simpler color mixing.",
        category: "",
        labels: &[],
    },
    OptionMetadata {
        key: FRONTLIGHT_OPTION,
        info: "In Accurate mode, lighting from above brightens colors and lighting from below darkens them.",
        category: "",
        labels: &[],
    },
    OptionMetadata {
        key: DARK_FILTER_OPTION,
        info: "Reduces glare by darkening bright colors more than dark ones, even with color correction disabled.",
        category: "",
        labels: &[],
    },
];

#[derive(Clone, Debug)]
enum Correction {
    Disabled,
    GbcOnly,
    Always,
}

#[derive(Clone, Debug)]
pub(crate) struct ColorSettings {
    correction: Correction,
    fast: bool,
    brightness: f32,
    dark_filter: u8,
}

impl Default for ColorSettings {
    fn default() -> Self {
        Self {
            correction: Correction::GbcOnly,
            fast: false,
            brightness: 0.5,
            dark_filter: 0,
        }
    }
}

impl ColorSettings {
    pub(crate) fn set(&mut self, key: &str, value: &str) -> bool {
        match (key, value) {
            (COLOR_CORRECTION_OPTION, "Disabled") => self.correction = Correction::Disabled,
            (COLOR_CORRECTION_OPTION, "GBC only") => self.correction = Correction::GbcOnly,
            (COLOR_CORRECTION_OPTION, "Always") => self.correction = Correction::Always,
            (CORRECTION_MODE_OPTION, "Accurate") => self.fast = false,
            (CORRECTION_MODE_OPTION, "Fast") => self.fast = true,
            (FRONTLIGHT_OPTION, "Central") => self.brightness = 0.5,
            (FRONTLIGHT_OPTION, "Above Screen") => self.brightness = 1.0,
            (FRONTLIGHT_OPTION, "Below Screen") => self.brightness = 0.0,
            (DARK_FILTER_OPTION, level) if LEVELS.contains(&level) => {
                self.dark_filter = level.parse().expect("numeric dark filter level");
            }
            _ => return false,
        }
        true
    }

    /// `gbc` includes DMG games whose resolved palette is a GBC palette.
    pub(crate) fn table(&self, gbc: bool) -> Option<Box<[u16]>> {
        let correct = match self.correction {
            Correction::Disabled => false,
            Correction::GbcOnly => gbc,
            Correction::Always => true,
        };
        if !correct && self.dark_filter == 0 {
            return None;
        }

        // The PPU leaves green's low bit clear. Fill both aliases so raw
        // RGB565 pixels can index the table without masking or shifting.
        let mut table = vec![0; 1 << 16];
        for (row, chunk) in table.as_chunks_mut::<64>().0.iter_mut().enumerate() {
            let (colors, aliases) = chunk.split_at_mut(32);
            for (blue, color) in colors.iter_mut().enumerate() {
                *color = self.convert(correct, (row >> 5) as u16, (row & 31) as u16, blue as u16);
            }
            aliases.copy_from_slice(colors);
        }
        Some(table.into_boxed_slice())
    }

    fn convert(&self, correct: bool, r: u16, g: u16, b: u16) -> u16 {
        const SCALE: f32 = 1.0 / 31.0;
        // Match the pinned ARM64 build's fused multiply-add order. A few
        // colors otherwise land on the opposite side of a rounding boundary.
        let mix = |[r, g, b]: [f32; 3], cr, cg: f32, cb| b.mul_add(cb, r.mul_add(cr, g * cg));
        let mut rgb = if correct && !self.fast {
            // Pokefan531's GBC LCD transform. Keep full precision until
            // after darkening; Fast instead truncates to five bits first.
            let linear = [r, g, b].map(|c| (f32::from(c) * SCALE).powf(2.2 - self.brightness));
            [
                mix(linear, 0.82, 0.24, -0.06),
                mix(linear, 0.125, 0.665, 0.21),
                mix(linear, 0.195, 0.075, 0.73),
            ]
            .map(|c| (0.94 * c).max(0.0).powf(1.0 / 2.2).min(1.0))
        } else {
            let channels = if correct {
                [
                    (13 * r + 2 * g + b) >> 4,
                    (3 * g + b) >> 2,
                    (3 * r + 2 * g + 11 * b) >> 4,
                ]
            } else {
                [r, g, b]
            };
            channels.map(|c| f32::from(c) * SCALE)
        };
        if self.dark_filter != 0 {
            let luma = mix(rgb, 0.2126, 0.7152, 0.0722);
            let factor = (-0.01 * f32::from(self.dark_filter)).mul_add(luma, 1.0);
            rgb = rgb.map(|c| c * factor);
        }
        let [r, g, b] = rgb.map(|c| (c * 31.0).round() as u16);
        r << 11 | g << 6 | b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advertised_values_are_valid_and_defaults_correct_only_gbc_colors() {
        let mut settings = ColorSettings::default();
        let corrected = settings.table(true).unwrap();
        assert!(settings.table(false).is_none());
        for (option, metadata) in OPTIONS.iter().zip(METADATA) {
            assert_eq!(option.key, metadata.key);
            for value in option.values {
                assert!(settings.set(option.key, value));
            }
            assert!(settings.set(option.key, option.default));
            assert!(!settings.set(option.key, ""));
        }
        for invalid in ["1", "05", "55", "-5", "20%"] {
            assert!(!settings.set(DARK_FILTER_OPTION, invalid));
        }
        assert!(!settings.set("unknown", "Always"));
        assert!(settings.table(false).is_none());
        assert!(settings.table(true).unwrap() == corrected);
    }

    #[test]
    fn correction_scope_does_not_gate_dark_filter() {
        let mut settings = ColorSettings::default();
        assert!(settings.set(COLOR_CORRECTION_OPTION, "Disabled"));
        assert!(settings.set(CORRECTION_MODE_OPTION, "Fast"));
        assert!(settings.set(FRONTLIGHT_OPTION, "Above Screen"));
        assert!(settings.table(true).is_none());
        assert!(settings.set(COLOR_CORRECTION_OPTION, "GBC only"));
        assert!(settings.table(false).is_none());
        assert_eq!(settings.table(true).unwrap()[0x4d58], 0x5d54);
        assert!(settings.set(DARK_FILTER_OPTION, "25"));
        assert_eq!(settings.table(false).unwrap()[0x4d58], 0x4494);
        assert_eq!(settings.table(true).unwrap()[0x4d58], 0x4c91);
        assert!(settings.set(COLOR_CORRECTION_OPTION, "Disabled"));
        assert_eq!(settings.table(true).unwrap()[0x4d58], 0x4494);
    }

    #[test]
    fn accurate_rgb565_matches_gambatte_before_and_after_darkening() {
        // LCD::gbcToRgb32 with VIDEO_RGB565, including clipped red for blue.
        let mut settings = ColorSettings::default();
        assert!(settings.set(COLOR_CORRECTION_OPTION, "Always"));
        let table = settings.table(false).unwrap();
        assert_eq!(table.len(), 65536);
        assert_eq!(
            [0, 0xf800, 0x07c0, 0x001f, 0xffdf, 0xffff].map(|i| table[i]),
            [0, 0xe30e, 0x8649, 0x03da, 0xf79e, 0xf79e]
        );
        for (position, normal, dark) in [
            ("Central", 0x7597, 0x4bcf),
            ("Above Screen", 0x8e18, 0x5bd0),
            ("Below Screen", 0x6515, 0x438f),
        ] {
            assert!(settings.set(FRONTLIGHT_OPTION, position));
            assert!(settings.set(DARK_FILTER_OPTION, "0"));
            assert_eq!(settings.table(false).unwrap()[0x4d58], normal);
            assert!(settings.set(DARK_FILTER_OPTION, "50"));
            assert_eq!(settings.table(false).unwrap()[0x4d58], dark);
        }
    }
}
