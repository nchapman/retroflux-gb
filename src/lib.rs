//! Retroflux GB: a Game Boy / Game Boy Color core, a Rust port of Gambatte.
//!
//! The machine is a CPU plus a bus; the bus owns the clock, so an instruction
//! takes exactly as many M-cycles as its memory accesses. See [`GameBoy`] for
//! the `retroflux_sdk::Emulator` implementation and the test-facing hooks.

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
pub mod timer;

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
pub struct GameBoy {
    cpu: Cpu,
    bus: Bus,
    model: Model,
    dots_into_frame: usize,
    audio_remainder: usize,
}

impl GameBoy {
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
        if let Some(rtc) = self.bus.cartridge.rtc_mut() {
            let bytes: Vec<u8> = frame.rtc().iter().map(|cell| cell.get()).collect();
            rtc.from_bytes(&bytes);
        }
    }

    fn push_persistence(&self, frame: &FrameContext<'_>) {
        for (cell, byte) in frame.save_ram().iter().zip(self.bus.cartridge.ram.iter()) {
            cell.set(*byte);
        }
        if let Some(rtc) = self.bus.cartridge.rtc() {
            for (cell, byte) in frame.rtc().iter().zip(rtc.to_bytes()) {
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
                aspect_ratio: None,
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
        if self.bus.cartridge.has_rtc() { 16 } else { 0 }
    }

    fn init_save_ram(&self, bytes: &mut [u8]) {
        bytes.fill(0xFF);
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

/// Audio is silence until the APU is ported; the fractional sample count per
/// frame still has to be paced correctly.
impl GameBoy {
    fn write_audio(&mut self, frame: &mut FrameContext<'_>) -> Result<(), CoreError> {
        static SILENCE: [StereoSample; DOTS_PER_FRAME.div_ceil(DOTS_PER_SAMPLE) + 1] =
            [StereoSample { left: 0, right: 0 }; DOTS_PER_FRAME.div_ceil(DOTS_PER_SAMPLE) + 1];
        // The frame may overshoot by up to one instruction; carry the fraction.
        let dots = DOTS_PER_FRAME + self.audio_remainder;
        let samples = dots / DOTS_PER_SAMPLE;
        frame.write_audio(&SILENCE[..samples])?;
        self.audio_remainder = dots % DOTS_PER_SAMPLE;
        Ok(())
    }
}
