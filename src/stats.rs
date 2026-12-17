//! Per-machine work counts, not wall time. Only built with `--features stats`.
//! Counters never participate in scheduling, emulation or serialization.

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
}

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecutionStats {
    pub elapsed_dots: u64,
    pub instructions: u64,
    pub bus: BusWork,
    pub lcd: LcdWork,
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
    pub fn measure_frames(&mut self, frames: u32, buttons: Buttons) -> ExecutionStats {
        let start_dot = self.dots();
        let instructions_before = self.cpu.instructions;
        self.bus.work = BusWork::default();
        self.bus.ppu.work = LcdWork::default();
        self.bus.apu.work = Some(AudioWork::default());
        for _ in 0..frames {
            self.advance_frame(buttons);
            self.frame_audio();
        }
        ExecutionStats {
            elapsed_dots: self.dots() - start_dot,
            instructions: self.cpu.instructions - instructions_before,
            bus: self.bus.work,
            lcd: self.bus.ppu.work,
            audio: self.bus.apu.work.take().expect("measurement active"),
        }
    }
}
