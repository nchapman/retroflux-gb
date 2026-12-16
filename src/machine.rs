//! Execution, frame pacing, inspection and transactional snapshots.

use std::sync::OnceLock;

use crate::bus::Bus;
use crate::cartridge::Cartridge;
use crate::cpu::Cpu;
use crate::state::{self, Reader, StateValue, Writer};
use crate::{
    Buttons, DOTS_PER_FRAME, DOTS_PER_SAMPLE, HEIGHT, HeaderError, MapperKind, Model,
    ModelPreference, StateError, WIDTH,
};

/// CPU registers and execution status at an instruction boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuState {
    pub a: u8,
    pub f: u8,
    pub bc: u16,
    pub de: u16,
    pub hl: u16,
    pub sp: u16,
    pub pc: u16,
    pub ime: bool,
    pub halted: bool,
    pub instructions: u64,
}

/// One loaded machine.
#[derive(Clone, Debug)]
pub struct GameBoy {
    pub(crate) cpu: Cpu,
    pub(crate) bus: Bus,
    model: Model,
    // Host observation metadata, not emulated state. Keep both view sizes
    // fixed across reset, restore and live model changes.
    ram_layout: OnceLock<Model>,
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
    pub fn new(bytes: &[u8], preference: ModelPreference) -> Result<Self, HeaderError> {
        let cartridge = Cartridge::parse(bytes)?;
        let model = preference.resolve(cartridge.header.cgb_flag);
        Ok(Self {
            cpu: Cpu::post_boot(model),
            bus: Bus::new(cartridge, model),
            model,
            ram_layout: OnceLock::new(),
            dots_into_frame: 0,
            audio_remainder: 0,
        })
    }

    pub fn model(&self) -> Model {
        self.model
    }

    /// Startup options are applied after construction, before the export
    /// first asks for memory sizes. Both views share that first selection.
    pub(crate) fn ram_layout(&self) -> Model {
        *self.ram_layout.get_or_init(|| self.model)
    }

    /// Inspect registers without exposing the live CPU.
    pub fn cpu(&self) -> CpuState {
        let cpu = &self.cpu;
        CpuState {
            a: cpu.a,
            f: cpu.f,
            bc: cpu.bc(),
            de: cpu.de(),
            hl: cpu.hl(),
            sp: cpu.sp,
            pc: cpu.pc,
            ime: cpu.ime,
            halted: cpu.halted,
            instructions: cpu.instructions,
        }
    }

    /// Base-clock dots since reset.
    pub fn dots(&self) -> u64 {
        self.bus.dots()
    }

    /// Read the CPU's view of memory without advancing time.
    pub fn peek(&self, address: u16) -> u8 {
        self.bus.peek(address)
    }

    /// Inspect memory without CPU access restrictions or clock advancement.
    pub fn peek_raw(&self, address: u16) -> u8 {
        self.bus.peek_raw(address)
    }

    /// Current LCD contents, including any partially drawn line, in RGB565.
    pub fn frame(&self) -> &[[u16; WIDTH]; HEIGHT] {
        self.bus.ppu.frame()
    }

    /// Cartridge bank controller selected by the header.
    pub fn mapper(&self) -> MapperKind {
        self.bus.cartridge.mapper()
    }

    /// Bytes shifted out of the serial port, oldest first. Mooneye tests
    /// report their verdict through this channel.
    pub fn serial_output(&self) -> Vec<u8> {
        self.bus.serial.transmitted().collect()
    }

    /// Advance at least `dots` base-clock dots, finishing the current
    /// instruction. Double speed changes CPU throughput, not the dot rate.
    /// This does not present frames or synchronize host persistence.
    pub fn run_cycles(&mut self, dots: u32) {
        let start = self.bus.dots();
        while self.bus.dots() - start < u64::from(dots) {
            self.run_one();
        }
    }

    /// One instruction, one halted M-cycle, or one interrupt dispatch.
    pub(crate) fn run_one(&mut self) {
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

    pub(crate) fn select_model(&mut self, preference: ModelPreference) {
        let model = preference.resolve(self.bus.cartridge.header.cgb_flag);
        if model != self.model {
            self.rebuild(model);
        }
    }

    pub(crate) fn reset_machine(&mut self) {
        self.cpu = Cpu::post_boot(self.model);
        self.bus.reset();
        self.dots_into_frame = 0;
        self.audio_remainder = 0;
    }

    /// Carry instruction overshoot into the next frame.
    pub(crate) fn advance_frame(&mut self) {
        let start = self.bus.dots();
        self.run_cycles(DOTS_PER_FRAME as u32 - self.dots_into_frame as u32);
        self.dots_into_frame =
            (self.bus.dots() - start) as usize + self.dots_into_frame - DOTS_PER_FRAME;
    }

    /// Carry fractional sample time across frame boundaries.
    pub(crate) fn frame_audio(&mut self) -> Vec<[i16; 2]> {
        let dots = DOTS_PER_FRAME + self.audio_remainder;
        let count = dots / DOTS_PER_SAMPLE;
        self.audio_remainder = dots % DOTS_PER_SAMPLE;
        let mut samples = self.bus.apu.drain_samples(count);
        let last = samples.last().copied().unwrap_or([0, 0]);
        samples.resize(count, last);
        samples
    }
}
