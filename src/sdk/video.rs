//! Host-only display effects. Never feed a filtered pixel back to the PPU.

use super::color::ColorSettings;
use crate::{HEIGHT, WIDTH};

/// SDK interframe blending mode. Disabled by default.
pub const BLENDING_OPTION: &str = "retroflux_gb_mix_frames";
const MODES: &[&str] = &["Disabled", "Simple", "LCD Ghosting", "LCD Ghosting (Fast)"];
pub(super) const OPTION: retroflux_sdk::CoreOption = retroflux_sdk::CoreOption {
    key: BLENDING_OPTION,
    description: "Interframe blending",
    default: MODES[0],
    values: MODES,
};
pub(super) const METADATA: retroflux_sdk::OptionMetadata = retroflux_sdk::OptionMetadata {
    key: BLENDING_OPTION,
    info: "Simple averages adjacent frames for games that flicker to simulate transparency. LCD Ghosting simulates a slower display.",
    category: "",
    labels: &[],
};

#[derive(Clone, Debug, Default)]
pub(crate) struct Video {
    pub(super) colors: ColorSettings,
    table: Option<Box<[u16]>>,
    history: History,
    output: Vec<u16>,
}

#[derive(Clone, Debug, Default)]
enum History {
    #[default]
    Disabled,
    Simple(Vec<u16>),
    Lcd(Vec<[u16; 4]>),
    Fast(Vec<[f32; 3]>),
}

const SIZE: usize = WIDTH * HEIGHT;

impl Video {
    pub(super) fn set_blending(&mut self, value: &str) -> bool {
        match (&self.history, value) {
            (History::Disabled, "Disabled")
            | (History::Simple(_), "Simple")
            | (History::Lcd(_), "LCD Ghosting")
            | (History::Fast(_), "LCD Ghosting (Fast)") => return true,
            (_, "Disabled") => self.history = History::Disabled,
            (_, "Simple") => self.history = History::Simple(vec![0; SIZE]),
            (_, "LCD Ghosting") => self.history = History::Lcd(vec![[0; 4]; SIZE]),
            (_, "LCD Ghosting (Fast)") => self.history = History::Fast(vec![[0.; 3]; SIZE]),
            _ => return false,
        }
        self.output.clear();
        true
    }

    pub(super) fn update_colors(&mut self, gbc: bool) {
        self.table = self.colors.table(gbc);
        self.output.clear();
    }

    // A restore must not blend with pixels from a future timeline.
    pub(crate) fn reset(&mut self) {
        self.output.clear();
        match &mut self.history {
            History::Disabled => (),
            History::Simple(prev) => prev.fill(0),
            History::Lcd(prev) => prev.fill([0; 4]),
            History::Fast(prev) => prev.fill([0.; 3]),
        }
    }

    pub(super) fn render<'a>(&'a mut self, raw: &'a [u16], duplicate: bool) -> &'a [u16] {
        if self.table.is_none() && matches!(self.history, History::Disabled) {
            return raw;
        }
        if duplicate && !self.output.is_empty() {
            return &self.output;
        }
        self.output.resize(SIZE, 0);
        if let Some(table) = &self.table {
            for (dst, &pixel) in self.output.iter_mut().zip(raw) {
                *dst = table[usize::from(pixel)];
            }
        } else {
            self.output.copy_from_slice(raw);
        }
        match &mut self.history {
            History::Disabled => (),
            History::Simple(prev) => {
                for (dst, old) in self.output.iter_mut().zip(prev) {
                    let current = *dst;
                    // Rounded-up per-channel average, without overflowing RGB565.
                    *dst = (current | *old) - (((current ^ *old) & !0x0821) >> 1);
                    *old = current;
                }
            }
            History::Lcd(prev) => {
                for (dst, old) in self.output.iter_mut().zip(prev) {
                    let current = *dst;
                    *dst = lcd_pixel(current, old);
                    old.rotate_right(1);
                    old[0] = current;
                }
            }
            History::Fast(prev) => {
                for (dst, old) in self.output.iter_mut().zip(prev) {
                    let mut mixed = 0;
                    for (channel, shift) in old.iter_mut().zip([11, 6, 0]) {
                        *channel = (*channel + component(*dst, shift)) * 0.5;
                        mixed |= ((*channel + 0.5) as u16) << shift;
                    }
                    *dst = mixed;
                }
            }
        }
        &self.output
    }
}

// Gambatte uses five bits even for green in both ghosting modes.
fn component(pixel: u16, shift: u32) -> f32 {
    f32::from((pixel >> shift) & 31)
}

fn lcd_pixel(current: u16, old: &[u16; 4]) -> u16 {
    const R: f32 = 0.333;
    let mut mixed = 0;
    for shift in [11, 6, 0] {
        let mut level = component(current, shift);
        // c29be25 decrements lcd_ghost_oldest rather than incrementing it.
        // Its prev_1..4 therefore read ages 3, 2, 1, 4, in that order.
        for (pixel, weight) in
            [old[2], old[1], old[0], old[3]]
                .into_iter()
                .zip([R, R * R, R * R * R, R * R * R * R])
        {
            level += (component(pixel, shift) - level) * weight;
        }
        mixed |= ((level + 0.5) as u16) << shift;
    }
    mixed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_mixes_original_frames_once_and_rounds_each_component_up() {
        let mut video = Video::default();
        let red = vec![0xf800; SIZE];
        let cyan = vec![0x07ff; SIZE];
        assert!(video.set_blending("Simple"));
        assert_eq!(video.render(&red, false)[0], 0x8000);
        assert_eq!(video.render(&cyan, false)[0], 0x8410);
        assert_eq!(video.render(&cyan, true)[0], 0x8410);
        assert_eq!(video.render(&cyan, false)[0], 0x07ff);
        assert!(video.set_blending("Disabled"));
        assert_eq!(video.render(&red, false), red);
    }

    #[test]
    fn accurate_ghosting_matches_pinned_ring_rotation() {
        let mut video = Video::default();
        assert!(video.set_blending("LCD Ghosting"));
        let white = vec![0xffdf; SIZE];
        video.render(&white, false);
        assert_eq!(video.render(&white, false)[0], (19 << 11) | (19 << 6) | 19);
    }

    #[test]
    fn ghosting_fades_after_a_flash_and_reset_clears_history() {
        for mode in &MODES[2..] {
            let mut video = Video::default();
            assert!(video.set_blending(mode));
            let dark = vec![0; SIZE];
            let flash = video.render(&vec![31; SIZE], false)[0];
            let fade = video.render(&dark, false)[0];
            assert!(0 < fade && fade < flash && flash < 31);
            video.reset();
            assert_eq!(video.render(&dark, false), dark);
        }
    }
}
