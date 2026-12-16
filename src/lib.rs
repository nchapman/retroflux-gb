//! Retroflux GB: a Game Boy / Game Boy Color core, a Rust port of Gambatte.
//!
//! The machine is a CPU plus a bus; the bus owns the clock, so an instruction
//! takes exactly as many M-cycles as its memory accesses. See [`GameBoy`] for
//! the `retroflux_sdk::Emulator` implementation and the test-facing hooks.

pub mod apu;
pub mod bus;
pub mod cartridge;
pub mod cpu;
pub mod dma;
pub mod hdma;
pub mod interrupt;
pub mod joypad;
pub mod model;
pub mod ppu;
pub mod serial;
pub mod state;
pub mod timer;
#[cfg(feature = "trace")]
pub mod trace;

use crate::state::{Reader, StateError, StateValue, Writer};
use std::fmt;

use bus::Bus;
use cpu::Cpu;
use joypad::Buttons;
use model::{Model, ModelPreference};
use retroflux_sdk::{
    AvInfo, Button, Content, CoreError, CoreInfo, Emulator, FrameContext, Geometry,
    InputDescriptor, Pixels, Step, StereoSample,
};

pub const WIDTH: usize = ppu::WIDTH;
pub const HEIGHT: usize = ppu::HEIGHT;
/// The DMG clock in T-cycles per second; CGB doubles it through KEY1.
pub const DOTS_PER_SECOND: usize = 4_194_304;
pub const DOTS_PER_FRAME: usize = ppu::DOTS_PER_LINE as usize * ppu::LINE_COUNT as usize;
pub const SAMPLE_RATE: usize = 32_768;
const DOTS_PER_SAMPLE: usize = DOTS_PER_SECOND / SAMPLE_RATE;

pub const MODEL_OPTION: &str = "retroflux_gb_model";
const MODEL_OPTION_DEFAULT: &str = ModelPreference::AUTO_KEY;
const MODEL_INFO: &str = "Auto follows the cartridge header; DMG and CGB force a console model.";

/// Why a cartridge was refused.
#[derive(Debug)]
pub enum LoadError {
    Header(cartridge::HeaderError),
    Model(String),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Header(error) => write!(f, "{error}"),
            Self::Model(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for LoadError {}

/// One loaded machine.
#[derive(Clone, Debug)]
pub struct GameBoy {
    cpu: Cpu,
    bus: Bus,
    model: Model,
    dots_into_frame: usize,
    audio_remainder: usize,
}

impl GameBoy {
    /// Bytes of a save state; the layout is fixed so hosts allocate once.
    pub const SAVE_STATE_BYTES: usize =
        state::HEADER_BYTES + Cpu::STATE_BYTES + Bus::STATE_BYTES + 2 * u64::SIZE;

    /// Write the machine snapshot: header, CPU, bus, then the frame pacing.
    pub fn save_state(&self, bytes: &mut [u8]) -> Result<(), StateError> {
        if bytes.len() != Self::SAVE_STATE_BYTES {
            return Err(StateError::WrongSize {
                expected: Self::SAVE_STATE_BYTES,
                actual: bytes.len(),
            });
        }
        let mut writer = Writer::new(bytes);
        writer.put_slice(&state::MAGIC);
        writer.put(state::VERSION);
        writer.put_slice(&self.bus.cartridge.identity());
        writer.put_slice(&[0; 2]);
        self.cpu.save(&mut writer);
        self.bus.save(&mut writer);
        writer.put(self.dots_into_frame as u64);
        writer.put(self.audio_remainder as u64);
        debug_assert_eq!(writer.position(), Self::SAVE_STATE_BYTES);
        Ok(())
    }

    /// Restore a snapshot written by [`Self::save_state`]. The image is
    /// checked and decoded on a copy, so a rejected state leaves the
    /// machine exactly as it was.
    pub fn restore_state(&mut self, bytes: &[u8]) -> Result<(), StateError> {
        if bytes.len() != Self::SAVE_STATE_BYTES {
            return Err(StateError::WrongSize {
                expected: Self::SAVE_STATE_BYTES,
                actual: bytes.len(),
            });
        }
        let mut reader = Reader::new(bytes);
        if reader.get_slice(4)? != state::MAGIC {
            return Err(StateError::BadMagic);
        }
        let version = reader.get::<u16>()?;
        if version != state::VERSION {
            return Err(StateError::UnsupportedVersion(version));
        }
        if reader.get_slice(blake3::OUT_LEN)? != self.bus.cartridge.identity() {
            return Err(StateError::DifferentCartridge);
        }
        if reader.get_slice(2)? != [0; 2] {
            return Err(StateError::Corrupt);
        }

        let mut restored = self.clone();
        restored.cpu.load(&mut reader)?;
        restored.bus.load(&mut reader)?;
        let dots_into_frame =
            usize::try_from(reader.get::<u64>()?).map_err(|_| StateError::Corrupt)?;
        let audio_remainder =
            usize::try_from(reader.get::<u64>()?).map_err(|_| StateError::Corrupt)?;
        if dots_into_frame >= DOTS_PER_FRAME || audio_remainder >= DOTS_PER_SAMPLE {
            return Err(StateError::Corrupt);
        }
        if reader.position() != bytes.len() {
            return Err(StateError::Corrupt);
        }
        restored.dots_into_frame = dots_into_frame;
        restored.audio_remainder = audio_remainder;
        *self = restored;
        Ok(())
    }

    /// Load a cartridge image and resolve the console model.
    pub fn new(bytes: &[u8], preference: ModelPreference) -> Result<Self, LoadError> {
        let cartridge = cartridge::Cartridge::parse(bytes).map_err(LoadError::Header)?;
        let model = preference.resolve(cartridge.header.cgb_flag);
        Ok(Self {
            cpu: Cpu::post_boot(model),
            bus: Bus::new(cartridge, model),
            model,
            dots_into_frame: 0,
            audio_remainder: 0,
        })
    }

    pub fn model(&self) -> Model {
        self.model
    }

    pub fn cpu(&self) -> &Cpu {
        &self.cpu
    }

    pub fn bus(&self) -> &Bus {
        &self.bus
    }

    /// Bytes shifted out of the serial port, oldest first. Mooneye tests
    /// report their verdict through this channel.
    pub fn serial_output(&self) -> Vec<u8> {
        self.bus.serial.transmitted().collect()
    }

    /// Run the machine for roughly `cycles` T-cycles, finishing the
    /// instruction in progress. Test-facing: frames are not presented.
    pub fn run_cycles(&mut self, cycles: u32) {
        let start = self.bus.dots();
        while self.bus.dots() - start < cycles as u64 {
            self.run_one();
        }
    }

    /// One instruction, one halted M-cycle, or one interrupt dispatch.
    fn run_one(&mut self) {
        if self.cpu.halted {
            // HALT wakes on any pending interrupt, even with IME clear.
            self.bus.idle();
            if self.bus.interrupts().pending() != 0 {
                self.cpu.halted = false;
            }
        } else {
            self.cpu.step(&mut self.bus);
            if core::mem::take(&mut self.cpu.ei_defer) {
                // EI takes effect after the instruction that follows it, so
                // no dispatch happens between the two.
                return;
            }
        }
        if !self.cpu.halted
            && self.cpu.ime
            && let Some(vector) = self.bus.interrupts_mut().acknowledge()
        {
            self.cpu.service_interrupt(&mut self.bus, vector);
        }
    }

    /// Present buttons to the joypad port.
    pub fn set_buttons(&mut self, buttons: Buttons) {
        self.bus.set_buttons(buttons);
    }

    /// Rebuild the machine for a different model, keeping the cartridge.
    fn rebuild(&mut self, model: Model) {
        let cartridge = self.bus.cartridge.clone();
        self.model = model;
        self.cpu = Cpu::post_boot(model);
        self.bus = Bus::new(cartridge, model);
        self.dots_into_frame = 0;
        self.audio_remainder = 0;
    }

    fn model_for(&self, preference: ModelPreference) -> Model {
        preference.resolve(self.bus.cartridge.header.cgb_flag)
    }

    /// Copy battery RAM and clock between the cartridge and the host's cells.
    fn pull_persistence(&mut self, frame: &FrameContext<'_>) {
        for (cell, byte) in frame
            .save_ram()
            .iter()
            .zip(self.bus.cartridge.ram.iter_mut())
        {
            *byte = cell.get();
        }
        let clock: Vec<u8> = frame.rtc().iter().map(|cell| cell.get()).collect();
        self.bus.cartridge.restore_clock(&clock);
    }

    fn push_persistence(&self, frame: &FrameContext<'_>) {
        for (cell, byte) in frame.save_ram().iter().zip(self.bus.cartridge.ram.iter()) {
            cell.set(*byte);
        }
        if let Some(clock) = self.bus.cartridge.clock_bytes() {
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
        extensions: &["gb", "gbc"],
        supports_no_content: false,
    };

    const OPTIONS: &'static [retroflux_sdk::CoreOption] = &[retroflux_sdk::CoreOption {
        key: MODEL_OPTION,
        description: "Console model",
        default: MODEL_OPTION_DEFAULT,
        values: ModelPreference::CHOICES,
    }];

    const OPTION_METADATA: &'static [retroflux_sdk::OptionMetadata] =
        &[retroflux_sdk::OptionMetadata {
            key: MODEL_OPTION,
            info: MODEL_INFO,
            category: "",
            labels: &[],
        }];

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
        self.pull_persistence(frame);
        let pad = frame.joypad(0);
        self.set_buttons(Buttons {
            actions: button(pad, Button::A, joypad::A)
                | button(pad, Button::B, joypad::B)
                | button(pad, Button::Select, joypad::SELECT)
                | button(pad, Button::Start, joypad::START),
            directions: button(pad, Button::Right, joypad::RIGHT)
                | button(pad, Button::Left, joypad::LEFT)
                | button(pad, Button::Up, joypad::UP)
                | button(pad, Button::Down, joypad::DOWN),
        });

        let start = self.bus.dots();
        self.run_cycles(DOTS_PER_FRAME as u32 - self.dots_into_frame as u32);
        self.dots_into_frame =
            (self.bus.dots() - start) as usize + self.dots_into_frame - DOTS_PER_FRAME;

        frame.present(Pixels::Rgb565(self.bus.ppu.frame()));
        self.write_audio(frame)?;
        self.push_persistence(frame);
        Ok(Step::Continue)
    }

    fn state_bytes(&self) -> usize {
        Self::SAVE_STATE_BYTES
    }

    fn serialize(&self, bytes: &mut [u8]) -> Result<(), CoreError> {
        self.save_state(bytes).map_err(Into::into)
    }

    fn unserialize(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
        self.restore_state(bytes).map_err(Into::into)
    }

    fn reset(&mut self) {
        self.cpu = Cpu::post_boot(self.model);
        self.bus.reset();
        self.dots_into_frame = 0;
        self.audio_remainder = 0;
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
        if key != MODEL_OPTION {
            return Err(format!("unknown option {key}").into());
        }
        let preference = ModelPreference::parse(value)
            .ok_or_else(|| format!("{value:?} is not a {key} choice"))?;
        let model = self.model_for(preference);
        if model != self.model {
            self.rebuild(model);
        }
        Ok(())
    }
}

fn button(pad: retroflux_sdk::Joypad, button: Button, bit: u8) -> u8 {
    if pad.pressed(button) { bit } else { 0 }
}

/// One frame holds a whole number of samples; the frame may overshoot by up
/// to one instruction, so the fraction carries into the next frame.
impl GameBoy {
    fn write_audio(&mut self, frame: &mut FrameContext<'_>) -> Result<(), CoreError> {
        let dots = DOTS_PER_FRAME + self.audio_remainder;
        let count = dots / DOTS_PER_SAMPLE;
        self.audio_remainder = dots % DOTS_PER_SAMPLE;
        let mut samples = self.bus.apu.drain_samples(count);
        let last = samples.last().copied().unwrap_or([0, 0]);
        samples.resize(count, last);
        let stereo: Vec<StereoSample> = samples
            .iter()
            .map(|[left, right]| StereoSample {
                left: *left,
                right: *right,
            })
            .collect();
        frame.write_audio(&stereo)
    }
}
