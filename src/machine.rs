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
// even when no blit is reachable. Cartridge startup can delay a blit
// by more than 20 nominal frames. Keep v8's smaller audio queue unchanged.
const MAX_STEP_DOTS: u64 = 32 * DOTS_PER_FRAME as u64;
const AUDIO_CHUNK_DOTS: u64 = 4 * DOTS_PER_FRAME as u64;
/// Allow the last instruction to finish, including a DMA stall.
const OVERRUN: u64 = 16_384;
pub(crate) const AUDIO_CHUNK_WITH_OVERRUN: u64 = AUDIO_CHUNK_DOTS + OVERRUN;

/// CPU registers and execution status at an instruction boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuState {
    /// Accumulator.
    pub a: u8,
    /// Zero, subtract, half-carry and carry in bits 7 through 4. Low bits are zero.
    pub f: u8,
    /// Register pair with B in the high byte and C in the low byte.
    pub bc: u16,
    /// Register pair with D in the high byte and E in the low byte.
    pub de: u16,
    /// Register pair used by indirect loads and stores through `(HL)`.
    pub hl: u16,
    /// Stack pointer. Pushes grow toward lower addresses.
    pub sp: u16,
    /// Program counter at this boundary, not the last opcode address.
    pub pc: u16,
    /// Interrupt master enable. EI sets this before dispatch is allowed.
    pub ime: bool,
    /// Waiting in HALT or a timed STOP. Devices still advance.
    pub halted: bool,
    /// Instructions retired since reset. A snapshot restore rewinds this count.
    pub instructions: u64,
}

/// A cartridge and its running console, including pending audio and LCD state.
///
/// Construct with [`Self::new`] for headless use. For host-managed frames
/// the same machine implements [`retroflux_sdk::Emulator`].
#[derive(Clone, Debug)]
pub struct GameBoy {
    pub(crate) cpu: Cpu,
    pub(crate) bus: Bus,
    // Host choices, not snapshot state. The PPU holds the resolved colors.
    pub(crate) video: crate::sdk::Video,
    pub(crate) rumble: crate::sdk::Rumble,
    pub(crate) emulated_rtc: bool,
    pub(crate) colorization: Colorization,
    pub(crate) manual_palette: palette::Palette,
    model: Model,
    gba_signature: bool,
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

    /// Write a fixed-size snapshot, including pending device work and frame pacing.
    ///
    /// The mapper includes its working clock, but cartridge RAM is not copied.
    /// The SDK keeps persistent RAM and clock data in separate host storage.
    ///
    /// # Errors
    ///
    /// Returns [`StateError::WrongSize`] without writing if the slice length
    /// is not exactly [`Self::SAVE_STATE_BYTES`].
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
        // The formerly reserved v8 word is zero for every untimed state.
        writer.put(self.cpu.switch_wait);
        self.cpu.save(&mut writer);
        self.bus.save(&mut writer);
        writer.put(self.frame_lead);
        writer.finish()
    }

    /// Restore a snapshot written by [`Self::save_state`]. The image is
    /// checked and decoded on a copy, so a rejected state leaves the
    /// machine exactly as it was.
    ///
    /// This restores the mapper clock for headless execution, not cartridge RAM.
    /// In SDK playback the next frame imports the host's current RAM and clock
    /// before running the guest. Restore those separately to replay an old save.
    ///
    /// # Errors
    ///
    /// Returns [`StateError`] for a wrong size, format, ROM identity or model,
    /// or if decoding detects invalid device state.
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
        let switch_wait = reader.get::<u16>()?;

        let mut restored = self.clone();
        restored.cpu.load(&mut reader)?;
        restored.bus.load(&mut reader)?;
        if switch_wait != 0
            && (!restored.cpu.halted
                || restored.cpu.halt_bug
                || !restored.bus.valid_switch_wait(switch_wait))
        {
            return Err(StateError::Corrupt);
        }
        restored.cpu.switch_wait = switch_wait;
        restored.frame_lead = reader.get()?;
        if !(-i64::MAX / 2..=(MAX_STEP_DOTS + OVERRUN) as i64).contains(&restored.frame_lead) {
            return Err(StateError::Corrupt);
        }
        reader.finish()?;
        restored.video.reset();
        restored.rumble.invalidate();
        *self = restored;
        Ok(())
    }

    /// Load an uncompressed cartridge image and start at the post-boot entry point.
    ///
    /// The machine owns a copy of the ROM. The model is chosen by `preference`,
    /// independently of the filename.
    ///
    /// # Errors
    ///
    /// Returns [`HeaderError`] for incomplete banks, a malformed header or
    /// an unsupported cartridge type or size code.
    pub fn new(bytes: &[u8], preference: ModelPreference) -> Result<Self, HeaderError> {
        let cartridge = Cartridge::parse(bytes)?;
        let model = preference.resolve(cartridge.header.cgb_flag);
        let gba_signature = model.is_cgb() && preference == ModelPreference::Gba;
        Ok(Self {
            gba_signature,
            cpu: Self::startup_cpu(model, gba_signature),
            bus: Bus::new(cartridge, model),
            video: crate::sdk::Video::default(),
            rumble: crate::sdk::Rumble::default(),
            emulated_rtc: false,
            colorization: Colorization::Manual,
            manual_palette: palette::DEFAULT,
            model,
            ram_layout: OnceLock::new(),
            frame_lead: 0,
        })
    }

    /// The active console model after resolving the cartridge and host preference.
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

    /// Position on the base-clock timeline, in dots. A soft reset keeps
    /// this counter; restoring a snapshot restores its saved position.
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

    /// Up to 64 recent internal-clock transfer starts, oldest first, without draining.
    /// Each entry is the data byte at the start, even if the transfer was
    /// subsequently cancelled. This diagnostic history is not rewound by
    /// a snapshot restore.
    pub fn serial_output(&self) -> Vec<u8> {
        self.bus.serial.transmitted().collect()
    }

    /// Advance at least `dots` base-clock dots, finishing the current
    /// instruction. Double speed changes CPU throughput, not the dot rate.
    /// This does not present frames or synchronize host persistence.
    /// Use the difference in [`Self::dots`] to measure elapsed time: an
    /// instruction, interrupt entry or DMA stall can overrun the budget.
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
            if self.cpu.switch_wait == 0 {
                self.bus.halt_until(limit);
            } else {
                self.bus.wait_for_switch(limit, &mut self.cpu.switch_wait);
                if self.cpu.switch_wait == 0 {
                    self.cpu.halted = false;
                }
            }
            // HALT wakes on any pending interrupt, even with IME clear.
            if self.bus.interrupts().pending() != 0 {
                self.cpu.wake(&mut self.bus);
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
            && let Some(vector) = self.bus.acknowledge_interrupt()
        {
            self.cpu.service_interrupt(&mut self.bus, vector);
        }
    }

    /// Replace both joypad rows until the next input update. This does not
    /// advance time. Pass [`Buttons::EMPTY`] to release all buttons.
    pub fn set_buttons(&mut self, buttons: Buttons) {
        self.bus.set_buttons(buttons);
    }

    // Without firmware, Gambatte's GBA mode only changes B on CGB startup.
    fn startup_cpu(model: Model, gba_signature: bool) -> Cpu {
        let mut cpu = Cpu::post_boot(model);
        cpu.b = u8::from(gba_signature);
        cpu
    }

    /// Rebuild the machine for a different model, keeping the cartridge.
    fn rebuild(&mut self, model: Model) {
        let mut cartridge = self.bus.cartridge.clone();
        cartridge.reset_mapper();
        self.model = model;
        self.cpu = Self::startup_cpu(model, self.gba_signature);
        let palette = self.bus.ppu.dmg_palette();
        let mut input = self.bus.joypad.input.clone();
        input.reset();
        self.bus = Bus::new(cartridge, model);
        self.bus.joypad.input = input;
        self.rumble.invalidate();
        self.video.reset();
        self.bus.ppu.set_dmg_palette(palette);
        self.frame_lead = 0;
    }

    pub(crate) fn select_model(&mut self, preference: ModelPreference) {
        let model = preference.resolve(self.bus.cartridge.header.cgb_flag);
        let gba_signature = model.is_cgb() && preference == ModelPreference::Gba;
        if model != self.model || self.gba_signature != gba_signature {
            self.gba_signature = gba_signature;
            self.rebuild(model);
        }
    }

    pub(crate) fn reset_machine(&mut self) {
        self.cpu = Self::startup_cpu(self.model, self.gba_signature);
        self.bus.reset();
        self.rumble.invalidate();
        self.video.reset();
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

    /// Run a single unit for movie tracing. Match the presentation test and
    /// pacing update in `advance_frame`, but yield after each instruction or
    /// wait so the trace can associate bus events with their input step.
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

    /// Run to presentation, not a fixed cycle count. A long step borrows
    /// time from future steps; [`Self::begin_frame`] repays whole frames
    /// without advancing the guest twice.
    /// Return any audio preceding the final queued chunk. Ordinary steps
    /// leave the vector empty and still deliver directly from the APU.
    pub(crate) fn advance_frame(&mut self, buttons: Buttons) -> Vec<[i16; 2]> {
        let mut prefix = Vec::new();
        let Some(start) = self.begin_frame(buttons) else {
            return prefix;
        };
        let mut limit = start + AUDIO_CHUNK_DOTS;
        loop {
            if self.cpu.halted {
                self.execute(limit);
            } else {
                self.cpu.run_until(&mut self.bus, limit);
            }
            let presented = self.bus.take_blit();
            let elapsed = self.dots() - start;
            if presented || elapsed >= MAX_STEP_DOTS {
                self.bus.synchronize();
                self.bus.sync_apu_to(self.bus.dots());
                self.frame_lead += elapsed as i64 - DOTS_PER_FRAME as i64;
                return prefix;
            }
            if self.dots() >= limit {
                self.bus.synchronize();
                self.bus.sync_apu_to(self.bus.dots());
                let (head, tail) = self.bus.flush_audio_slices();
                prefix.extend_from_slice(head);
                prefix.extend_from_slice(tail);
                self.bus.clear_audio_samples();
                limit = (self.dots() + AUDIO_CHUNK_DOTS).min(start + MAX_STEP_DOTS);
            }
        }
    }

    /// The APU carries fractional samples. A duplicate produces none.
    #[cfg(any(test, feature = "stats"))]
    pub(crate) fn frame_audio(&mut self) -> Vec<[i16; 2]> {
        self.bus.drain_audio_samples(usize::MAX)
    }
}
