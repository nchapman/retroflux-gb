//! Execution, frame pacing, inspection and transactional snapshots.

#[cfg(test)]
mod tests;

use std::sync::OnceLock;

use crate::bus::Bus;
use crate::cartridge::Cartridge;
use crate::cpu::Cpu;
use crate::ppu::palette::{self, Colorization};
use crate::state::{self, Reader, StateValue, Writer};
use crate::{
    Buttons, DOTS_PER_FRAME, HEIGHT, HeaderError, MapperKind, Model, ModelPreference, StateError,
    WIDTH,
};

// A guest can keep rescheduling the LCD forever. Bound a frontend call
// even when no blit is reachable. Normal off/on sequences can exceed two frames.
const MAX_STEP_DOTS: u64 = 4 * DOTS_PER_FRAME as u64;
/// Allow the last instruction to finish, including a speed switch or DMA stall.
pub(crate) const MAX_STEP_WITH_OVERRUN: u64 = MAX_STEP_DOTS + 16_384;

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
    // Host choices, not snapshot state. The PPU holds the resolved colors.
    pub(crate) colorization: Colorization,
    pub(crate) manual_palette: palette::Palette,
    model: Model,
    // Host observation metadata, not emulated state. Keep both view sizes
    // fixed across reset, restore and live model changes.
    ram_layout: OnceLock<Model>,
    /// Emulated base dots minus nominal time for all frontend steps.
    frame_lead: i64,
}

impl GameBoy {
    /// Bytes of a save state; the layout is fixed so hosts allocate once.
    pub const SAVE_STATE_BYTES: usize =
        state::HEADER_BYTES + Cpu::STATE_BYTES + Bus::STATE_BYTES + i64::SIZE;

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
        writer.put(self.frame_lead);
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
        restored.frame_lead = reader.get()?;
        if !(-i64::MAX / 2..=MAX_STEP_WITH_OVERRUN as i64).contains(&restored.frame_lead) {
            return Err(StateError::Corrupt);
        }
        if reader.position() != bytes.len() {
            return Err(StateError::Corrupt);
        }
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
            colorization: Colorization::Manual,
            manual_palette: palette::DEFAULT,
            model,
            ram_layout: OnceLock::new(),
            frame_lead: 0,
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

    /// Inspect the mapped device without advancing time or applying OAM DMA
    /// contention. Bank selection, LCD access locks and register masks still
    /// apply. This is not direct access to physical RAM.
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
        let limit = self.bus.dots() + u64::from(dots);
        while self.bus.dots() < limit {
            self.run_one(limit);
        }
        self.bus.synchronize();
        self.bus.sync_apu_to(self.bus.dots());
    }

    /// One instruction or a halted span through the next event, including
    /// any interrupt dispatch before the next fetch.
    pub(crate) fn run_one(&mut self, limit: u64) -> bool {
        self.execute(limit);
        self.bus.take_blit()
    }

    fn execute(&mut self, limit: u64) {
        if self.cpu.halted {
            // HALT wakes on any pending interrupt, even with IME clear.
            self.bus.halt_until(limit);
            if self.bus.interrupts().pending() != 0 {
                // Gambatte charges one more CPU M-cycle to wake the CGB.
                if self.model.is_cgb() {
                    self.bus.idle();
                }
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
        let palette = self.bus.ppu.dmg_palette();
        self.bus = Bus::new(cartridge, model);
        self.bus.ppu.set_dmg_palette(palette);
        self.frame_lead = 0;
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
        self.frame_lead = 0;
    }

    /// Like retro_run, consume a controller snapshot on every step. A
    /// duplicate has no guest cycles, not even a joypad interrupt edge.
    pub(crate) fn begin_frame(&mut self, buttons: Buttons) -> Option<u64> {
        if self.frame_lead >= DOTS_PER_FRAME as i64 {
            self.frame_lead -= DOTS_PER_FRAME as i64;
            return None;
        }
        self.set_buttons(buttons);
        Some(self.dots())
    }

    /// Run a single unit for movie tracing.
    #[cfg(feature = "trace")]
    pub(crate) fn run_frame_unit(&mut self, start: u64) -> bool {
        let presented = self.run_one(start + MAX_STEP_DOTS);
        let elapsed = self.dots() - start;
        if !presented && elapsed < MAX_STEP_DOTS {
            return false;
        }
        self.bus.synchronize();
        self.bus.sync_apu_to(self.bus.dots());
        self.frame_lead += elapsed as i64 - DOTS_PER_FRAME as i64;
        true
    }

    pub(crate) fn advance_frame(&mut self, buttons: Buttons) {
        let Some(start) = self.begin_frame(buttons) else {
            return;
        };
        let limit = start + MAX_STEP_DOTS;
        loop {
            if self.cpu.halted {
                self.bus.halt_until(limit);
                if self.bus.interrupts().pending() != 0 {
                    // Gambatte charges one more CPU M-cycle to wake the CGB.
                    if self.model.is_cgb() {
                        self.bus.idle();
                    }
                    self.cpu.halted = false;
                    if self.cpu.ime
                        && let Some(vector) = self.bus.interrupts_mut().acknowledge()
                    {
                        self.cpu.service_interrupt(&mut self.bus, vector);
                    }
                }
            } else {
                loop {
                    self.cpu.step(&mut self.bus);
                    if !core::mem::take(&mut self.cpu.ei_defer)
                        && !self.cpu.halted
                        && self.cpu.ime
                        && let Some(vector) = self.bus.interrupts_mut().acknowledge()
                    {
                        self.cpu.service_interrupt(&mut self.bus, vector);
                    }
                    if self.cpu.halted || self.bus.dots() >= limit.min(self.bus.blit_next()) {
                        break;
                    }
                }
            }
            let presented = self.bus.take_blit();
            let elapsed = self.dots() - start;
            if presented || elapsed >= MAX_STEP_DOTS {
                self.bus.synchronize();
                self.bus.sync_apu_to(self.bus.dots());
                self.frame_lead += elapsed as i64 - DOTS_PER_FRAME as i64;
                return;
            }
        }
    }

    /// The APU carries fractional samples. A duplicate produces none.
    #[cfg(any(test, feature = "stats"))]
    pub(crate) fn frame_audio(&mut self) -> Vec<[i16; 2]> {
        self.bus.drain_audio_samples(usize::MAX)
    }
}
