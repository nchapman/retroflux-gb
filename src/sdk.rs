//! Retroflux adapter: metadata, input, host persistence and presentation.
//!
//! The host can replace save RAM or clock cells between calls. Import both
//! before executing a frame, then publish the guest's updates on success.
//! Loading a snapshot changes the machine, never those host cells. This is
//! why a restored mapper clock can be replaced on the very next frame.
//!
//! System and video RAM are read-only observations of physical banks, not
//! save storage. Their lengths are pinned together on first observation so
//! a live model change cannot resize a view already exposed to the host.

use crate::{
    Buttons, DOTS_PER_FRAME, DOTS_PER_SECOND, GameBoy, HEIGHT, ModelPreference, SAMPLE_RATE, WIDTH,
    cartridge, joypad, ppu::palette,
};
use retroflux_sdk::{
    AvInfo, Button, Content, CoreError, CoreInfo, Emulator, FrameContext, Geometry,
    InputDescriptor, Joypad, Step,
};

mod color;
mod input;
mod rtc;
mod rumble;
pub use rumble::RUMBLE_OPTION;
pub(crate) use rumble::Rumble;
mod video;

pub use color::{
    COLOR_CORRECTION_OPTION, CORRECTION_MODE_OPTION, DARK_FILTER_OPTION, FRONTLIGHT_OPTION,
};
pub(crate) use input::Input;
pub use input::{OPPOSING_DIRECTIONS_OPTION, TURBO_PERIOD_OPTION};
pub use video::BLENDING_OPTION;
pub(crate) use video::Video;

/// Cartridge clock policy for SDK playback: "Real time" (default) or "Emulated".
pub const RTC_OPTION: &str = "retroflux_gb_rtc";
const REAL_TIME: &str = "Real time";
const EMULATED: &str = "Emulated";

/// Choose a manual or title-specific palette for DMG games.
pub const COLORIZATION_OPTION: &str = "retroflux_gb_colorization";
/// Manual palette and fallback for unrecognized titles in Auto mode.
pub const PALETTE_OPTION: &str = "retroflux_gb_palette";
/// Console selection key. See [`ModelPreference::CHOICES`] for accepted values.
/// Changing the resolved model rebuilds the machine at cartridge entry.
pub const MODEL_OPTION: &str = "retroflux_gb_model";
const MODEL_OPTION_DEFAULT: &str = ModelPreference::AUTO_KEY;
const MODEL_INFO: &str = "Auto follows the header. DMG and CGB force a model. GBA enables Advance extras in supported Color games, not GBA cartridges.";

impl GameBoy {
    fn update_palette(&mut self) {
        let colors = self
            .colorization
            .resolve(self.bus.cartridge.internal_title(), self.manual_palette);
        self.bus.ppu.set_dmg_palette(colors);
        self.update_colors();
    }

    pub(crate) fn update_colors(&mut self) {
        self.video.update_colors(
            self.model().is_cgb()
                || (!matches!(self.colorization, palette::Colorization::Disabled)
                    && palette::is_gbc(&self.bus.ppu.dmg_palette())),
        );
    }

    /// Import the host's current bytes, including changes since a restore.
    fn pull_persistence(&mut self, frame: &FrameContext<'_>, now: Option<u64>) {
        for (cell, byte) in frame
            .save_ram()
            .iter()
            .zip(self.bus.cartridge.ram.iter_mut())
        {
            *byte = cell.get();
        }
        let mut clock: Vec<u8> = frame.rtc().iter().map(|cell| cell.get()).collect();
        rtc::restore(&mut self.bus.cartridge, &mut clock, now);
    }

    fn push_persistence(&self, frame: &FrameContext<'_>, now: Option<u64>) {
        for (cell, byte) in frame.save_ram().iter().zip(self.bus.cartridge.ram.iter()) {
            cell.set(*byte);
        }
        if let Some(mut clock) = self.bus.cartridge.clock_bytes() {
            if let Some(seconds) = now {
                rtc::stamp(&mut clock, seconds);
            }
            for (cell, byte) in frame.rtc().iter().zip(clock) {
                cell.set(byte);
            }
        }
    }
}

impl Emulator for GameBoy {
    const INFO: CoreInfo = CoreInfo {
        name: "Retroflux GB",
        version: env!("CARGO_PKG_VERSION"),
        extensions: &["gb", "gbc", "dmg"],
        supports_no_content: false,
    };

    const OPTIONS: &'static [retroflux_sdk::CoreOption] = &[
        retroflux_sdk::CoreOption {
            key: MODEL_OPTION,
            description: "Console model",
            default: MODEL_OPTION_DEFAULT,
            values: ModelPreference::CHOICES,
        },
        retroflux_sdk::CoreOption {
            key: COLORIZATION_OPTION,
            description: "Game Boy colorization",
            default: palette::Colorization::CHOICES[0],
            values: palette::Colorization::CHOICES,
        },
        retroflux_sdk::CoreOption {
            key: PALETTE_OPTION,
            description: "Game Boy palette",
            default: palette::NAMES[0],
            values: &palette::NAMES,
        },
        retroflux_sdk::CoreOption {
            key: RTC_OPTION,
            description: "Cartridge clock",
            default: REAL_TIME,
            values: &[REAL_TIME, EMULATED],
        },
        color::OPTIONS[0],
        color::OPTIONS[1],
        color::OPTIONS[2],
        color::OPTIONS[3],
        video::OPTION,
        input::OPTIONS[0],
        input::OPTIONS[1],
        rumble::OPTION,
    ];

    const OPTION_METADATA: &'static [retroflux_sdk::OptionMetadata] = &[
        retroflux_sdk::OptionMetadata {
            key: MODEL_OPTION,
            info: MODEL_INFO,
            category: "",
            labels: &[],
        },
        retroflux_sdk::OptionMetadata {
            key: COLORIZATION_OPTION,
            info: "Disabled uses grayscale. Auto chooses a GBC or SGB palette by cartridge title. GBC and SGB use only that system's table. Does not affect CGB mode.",
            category: "",
            labels: &[],
        },
        retroflux_sdk::OptionMetadata {
            key: PALETTE_OPTION,
            info: "Palette for Manual mode and for games without a title match in Auto mode.",
            category: "",
            labels: &[],
        },
        retroflux_sdk::OptionMetadata {
            key: RTC_OPTION,
            info: "Real time includes pauses and time away. Emulated follows game speed and is reproducible for replays.",
            category: "",
            labels: &[],
        },
        color::METADATA[0],
        color::METADATA[1],
        color::METADATA[2],
        color::METADATA[3],
        video::METADATA,
        input::METADATA[0],
        input::METADATA[1],
        rumble::METADATA,
    ];

    const INPUT_DESCRIPTORS: &'static [InputDescriptor] = &[
        InputDescriptor {
            port: 0,
            control: Button::B.control(),
            description: "B",
        },
        InputDescriptor {
            port: 0,
            control: Button::A.control(),
            description: "A",
        },
        InputDescriptor {
            port: 0,
            control: Button::Select.control(),
            description: "Select",
        },
        InputDescriptor {
            port: 0,
            control: Button::Start.control(),
            description: "Start",
        },
        InputDescriptor {
            port: 0,
            control: Button::Up.control(),
            description: "Up",
        },
        InputDescriptor {
            port: 0,
            control: Button::Down.control(),
            description: "Down",
        },
        InputDescriptor {
            port: 0,
            control: Button::Left.control(),
            description: "Left",
        },
        InputDescriptor {
            port: 0,
            control: Button::Right.control(),
            description: "Right",
        },
        InputDescriptor {
            port: 0,
            control: Button::X.control(),
            description: "Turbo A",
        },
        InputDescriptor {
            port: 0,
            control: Button::Y.control(),
            description: "Turbo B",
        },
    ];

    fn load(content: Content<'_>) -> Result<Self, CoreError> {
        let Content::Bytes(bytes) = content else {
            return Err("expected a Game Boy cartridge image".into());
        };
        Self::new(bytes, ModelPreference::Auto).map_err(|error| error.into())
    }

    fn av_info(&self) -> AvInfo {
        AvInfo {
            geometry: Geometry {
                width: WIDTH as u32,
                height: HEIGHT as u32,
                aspect_ratio: Some(WIDTH as f32 / HEIGHT as f32),
            },
            frames_per_second: DOTS_PER_SECOND as f64 / DOTS_PER_FRAME as f64,
            sample_rate_hz: SAMPLE_RATE as f64,
        }
    }

    fn run_frame(&mut self, frame: &mut FrameContext<'_>) -> Result<Step, CoreError> {
        // One sample for both ends of the frame. Only SDK playback
        // substitutes host seconds for the cartridge's dot clock.
        let now = if !self.emulated_rtc && self.bus.cartridge.has_clock() {
            Some(rtc::unix_seconds()?)
        } else {
            None
        };
        self.pull_persistence(frame, now);
        self.bus.external_rtc = now.is_some();
        let buttons = self.bus.joypad.input.map(frame.joypad(0));
        // Discard writes from raw run_cycles calls outside SDK playback.
        self.bus.cartridge.take_motor_samples();
        let before = self.dots();
        let prefix = self.advance_frame(buttons);
        self.bus.external_rtc = false;
        // Redraw even for a duplicate: the host's last image may belong
        // to a different timeline after restoring a snapshot.
        let duplicate = before == self.dots();
        let pixels = self
            .video
            .render(self.bus.ppu.frame().as_flattened(), duplicate);
        let output = frame
            .present_rgb565(pixels, WIDTH as u32, HEIGHT as u32, WIDTH)
            .and_then(|()| {
                let (head, tail) = self.bus.flush_audio_slices();
                [prefix.as_slice(), head, tail]
                    .into_iter()
                    .filter(|samples| !samples.is_empty())
                    .try_for_each(|samples| frame.write_audio_pairs(samples))
            });
        self.bus.clear_audio_samples();
        if let Err(error) = output {
            self.rumble.present(frame, (0, 0), false);
            return Err(error);
        }
        self.push_persistence(frame, now);
        self.rumble
            .present(frame, self.bus.cartridge.take_motor_samples(), duplicate);
        Ok(Step::Continue)
    }

    fn state_bytes(&self) -> usize {
        Self::SAVE_STATE_BYTES
    }

    fn serialize(&self, bytes: &mut [u8]) -> Result<(), CoreError> {
        self.save_state(bytes).map_err(Into::into)
    }

    // restore_state validates on an owned clone and commits only on success,
    // including for fields outside the image (video history, rumble and RAM).
    const ATOMIC_RESTORE: bool = true;

    fn unserialize(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
        self.restore_state(bytes).map_err(Into::into)
    }

    fn reset(&mut self) {
        self.reset_machine();
    }

    fn system_ram(&self) -> &[u8] {
        self.bus.work_ram(self.ram_layout())
    }

    fn video_ram(&self) -> &[u8] {
        let vram = &self.bus.ppu.vram;
        if self.ram_layout().is_cgb() {
            &vram[..]
        } else {
            &vram[..0x2000]
        }
    }

    fn save_ram_bytes(&self) -> usize {
        self.bus.cartridge.ram.len()
    }

    fn rtc_bytes(&self) -> usize {
        self.bus
            .cartridge
            .clock_bytes()
            .map_or(0, |clock| clock.len())
    }

    fn init_save_ram(&self, bytes: &mut [u8]) {
        bytes.fill(cartridge::POWER_ON_RAM);
    }

    fn set_option(&mut self, key: &str, value: &str) -> Result<(), CoreError> {
        let invalid = || format!("{value:?} is not a {key} choice");
        match key {
            MODEL_OPTION => {
                let previous = self.model();
                self.select_model(ModelPreference::parse(value).ok_or_else(invalid)?);
                if previous != self.model() {
                    self.update_colors();
                }
            }
            RUMBLE_OPTION => {
                if !self.rumble.set(value) {
                    return Err(invalid().into());
                }
            }
            BLENDING_OPTION => {
                if !self.video.set_blending(value) {
                    return Err(invalid().into());
                }
            }
            COLOR_CORRECTION_OPTION
            | CORRECTION_MODE_OPTION
            | FRONTLIGHT_OPTION
            | DARK_FILTER_OPTION => {
                if !self.video.colors.set(key, value) {
                    return Err(invalid().into());
                }
                self.update_colors();
            }
            OPPOSING_DIRECTIONS_OPTION | TURBO_PERIOD_OPTION => {
                if !self.bus.joypad.input.set(key, value) {
                    return Err(invalid().into());
                }
            }
            RTC_OPTION => {
                self.emulated_rtc = match value {
                    REAL_TIME => false,
                    EMULATED => true,
                    _ => return Err(invalid().into()),
                };
            }
            COLORIZATION_OPTION => {
                self.colorization = palette::Colorization::parse(value).ok_or_else(invalid)?;
                self.update_palette();
            }
            PALETTE_OPTION => {
                self.manual_palette = palette::find(value).ok_or_else(invalid)?;
                self.update_palette();
            }
            _ => return Err(format!("unknown option {key}").into()),
        }
        Ok(())
    }
}

// Raw eight-button conversion. SDK playback and movie traces apply Input policy on top.
impl From<Joypad> for Buttons {
    fn from(pad: Joypad) -> Self {
        Self {
            actions: button(pad, Button::A, joypad::A)
                | button(pad, Button::B, joypad::B)
                | button(pad, Button::Select, joypad::SELECT)
                | button(pad, Button::Start, joypad::START),
            directions: button(pad, Button::Right, joypad::RIGHT)
                | button(pad, Button::Left, joypad::LEFT)
                | button(pad, Button::Up, joypad::UP)
                | button(pad, Button::Down, joypad::DOWN),
        }
    }
}

fn button(pad: Joypad, button: Button, bit: u8) -> u8 {
    if pad.pressed(button) { bit } else { 0 }
}
