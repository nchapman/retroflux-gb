//! Per-machine work counts, not wall time. Only built with `--features stats`.
//! Counters never participate in scheduling, emulation or serialization.
//!
//! Use [`GameBoy::measure_frames`] on the same workload before and after a
//! scheduling change. For example, compare [`LcdWork::batched_pixels`] with
//! [`LcdWork::detailed_pixels`] to see which path rendered the image. Measure
//! throughput in a separate build without counters.

use crate::{Buttons, GameBoy};

/// Nonempty catch-up spans, counted once even if several reasons coincide.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BusWork {
    /// Base dots spent sleeping in HALT or a speed switch, excluding wake and DMA stalls.
    pub halted_dots: u64,
    /// All catch-ups, including explicit host and speed-switch boundaries.
    pub synchronizations: u64,
    /// Explicit VRAM DMA stall intervals, including nested stalls.
    pub stall_spans: u64,
    /// Non-stall M-cycle steps with OAM DMA pending or HBlank DMA active.
    pub dma_steps: u64,
    /// First steps after invalidation, excluding DMA.
    pub closed_windows: u64,
    /// Reached an open window's prediction (not necessarily an interrupt).
    pub deadlines: u64,
    /// CPU memory accesses that forced settlement before the prediction.
    pub early_barriers: u64,
    /// Early barriers caused by reads of STAT or LY.
    pub early_lcd_reads: u64,
    /// Bytes copied by OAM DMA, excluding CPU writes to OAM.
    pub oam_dma_bytes: u64,
    /// 16-byte CGB DMA blocks processed, including writes blocked by the PPU.
    pub vram_dma_blocks: u64,
    /// Device catch-up spans that raised a TIMA request (not individual reloads).
    pub timer_request_spans: u64,
}

/// LCD work split between whole tiles and the dot-by-dot pipeline.
/// Tile and pixel counts measure rendering; dot counts also include stalls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LcdWork {
    /// Tiles emitted by the whole-tile path.
    pub fast_tiles: u64,
    /// Individual dot steps, including non-visible transitions and stalls.
    pub detailed_dots: u64,
    /// Pixels emitted individually, not including the whole-tile path.
    pub detailed_pixels: u64,
    /// Subset emitted after the first sprite fetch started on the line.
    /// This describes the pipeline state, not necessarily the cause of fallback.
    pub pixels_after_sprite_start: u64,
}

/// Work performed by the live APU. Temporary copies used for immutable
/// reads and snapshot encoding are excluded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioWork {
    /// Nonempty catch-ups of deferred APU time.
    pub flushes: u64,
    /// Constant-input intervals processed by the mixer.
    pub spans: u64,
    /// Spans whose stereo input differed from the prior resampler input.
    pub mix_changes: u64,
}

/// Work performed by one call to [`GameBoy::measure_frames`], or one observed
/// SDK step when built with `profile`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecutionStats {
    /// Actual emulated time in base dots, not the nominal frame budget.
    pub elapsed_dots: u64,
    /// Retired instructions, excluding time spent waiting in HALT or STOP.
    pub instructions: u64,
    /// Device synchronization, stalls and deadline predictions.
    pub bus: BusWork,
    /// Rendering and LCD timing work.
    pub lcd: LcdWork,
    /// Mixer and resampler input work.
    pub audio: AudioWork,
}

impl LcdWork {
    /// Pixels emitted through whole-tile fetches.
    pub fn batched_pixels(self) -> u64 {
        self.fast_tiles * crate::ppu::TILE_PIXELS as u64
    }
}

impl GameBoy {
    /// Advance the live machine through `frames` presentation steps with fixed
    /// input, draining audio as in SDK playback. Excludes host persistence and
    /// A/V recording. Each call reports only its own interval.
    ///
    /// # Panics
    ///
    /// Panics if the machine unexpectedly deactivates audio measurement
    /// during playback. Returning zero work would hide a broken counter.
    pub fn measure_frames(&mut self, frames: u32, buttons: Buttons) -> ExecutionStats {
        let (start_dot, instructions_before) = self.begin_measurement();
        for _ in 0..frames {
            self.advance_frame(buttons);
            self.frame_audio();
        }
        self.end_measurement(start_dot, instructions_before)
    }

    fn begin_measurement(&mut self) -> (u64, u64) {
        self.bus.work = BusWork::default();
        self.bus.ppu.work = LcdWork::default();
        self.bus.apu.work = Some(AudioWork::default());
        (self.dots(), self.cpu.instructions)
    }

    fn end_measurement(&mut self, start_dot: u64, instructions_before: u64) -> ExecutionStats {
        ExecutionStats {
            elapsed_dots: self.dots() - start_dot,
            instructions: self.cpu.instructions - instructions_before,
            bus: self.bus.work,
            lcd: self.bus.ppu.work,
            audio: self.bus.apu.work.take().expect("measurement active"),
        }
    }
}

#[cfg(feature = "profile")]
impl retroflux_sdk::ObservedEmulator<ExecutionStats> for GameBoy {
    fn run_observed(
        &mut self,
        frame: &mut retroflux_sdk::FrameContext<'_>,
        observer: &mut ExecutionStats,
    ) -> Result<retroflux_sdk::Step, retroflux_sdk::CoreError> {
        use retroflux_sdk::Emulator;
        let (start_dot, instructions_before) = self.begin_measurement();
        let result = self.run_frame(frame);
        *observer = self.end_measurement(start_dot, instructions_before);
        result
    }
}
