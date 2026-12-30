//! A Game Boy and Game Boy Color emulator for Retroflux.
//!
//! [`GameBoy`] starts at cartridge entry without boot firmware. Use
//! [`GameBoy::run_cycles`] for headless execution and [`GameBoy::cpu`],
//! [`GameBoy::peek`] or [`GameBoy::frame`] to inspect the result. For playback,
//! [`retroflux_sdk::Emulator`] handles input, presentation, audio and saves.
//!
//! # Run a generated cartridge
//!
//! This 32 KiB ROM loops at the entry point. The rest of the header is zero:
//! ROM only, no external RAM, original Game Boy.
//!
//! ```
//! use retroflux_gb::{GameBoy, ModelPreference};
//!
//! let mut rom = vec![0_u8; 32 * 1024];
//! rom[0x100..0x102].copy_from_slice(&[0x18, 0xfe]); // JR -2
//! rom[0x14d] = 0xe7; // Header checksum for 25 zero bytes.
//! let mut gb = GameBoy::new(&rom, ModelPreference::Auto)?;
//!
//! gb.run_cycles(1); // Even a one-dot budget finishes the instruction.
//! assert_eq!(gb.dots(), 12);
//! assert_eq!(gb.cpu().pc, 0x100);
//!
//! let mut state = vec![0; GameBoy::SAVE_STATE_BYTES];
//! gb.save_state(&mut state)?;
//! let checkpoint = gb.cpu();
//! gb.run_cycles(100);
//! gb.restore_state(&state)?;
//! assert_eq!(gb.cpu(), checkpoint);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Playback and diagnostics
//!
//! A nominal frame is [`DOTS_PER_FRAME`] base-clock dots. Running that budget
//! is **not** a frontend step: presentation follows LCD events and carries
//! timing differences across steps. For exact replay, set [`RTC_OPTION`] to
//! `Emulated` from the start and pair the machine snapshot with the host's
//! save RAM and clock data from the same step.
//!
//! To exercise the SDK boundary in a test, use the workspace's
//! `retroflux-test-host` development dependency:
//!
//! ```
//! use retroflux_gb::{GameBoy, RTC_OPTION};
//! use retroflux_sdk::{Content, Load};
//! use retroflux_test_host::TestHost;
//!
//! let mut rom = vec![0_u8; 32 * 1024];
//! rom[0x100] = 0x76; // HALT: the LCD and sound hardware keep running.
//! rom[0x14d] = 0xe7;
//! let load = Load::content(Content::Bytes(&rom)).options(&[(RTC_OPTION, "Emulated")]);
//! let mut host = TestHost::<GameBoy>::load(load)?;
//! host.run_frames(2)?;
//! assert_eq!(host.video.presentations(), 2);
//! assert!(!host.audio.samples().is_empty());
//! # Ok::<(), retroflux_sdk::CoreError>(())
//! ```
//!
//! Enable `trace` for SM83 instruction and CPU bus recordings, or `stats`
//! for per-machine work counters. `profile` exposes those counters on observed
//! native SDK steps. None of these features are needed for playback.

#![forbid(unsafe_code)]

/// Build large fixed buffers on the heap without first materializing an
/// entire frame or RAM bank array on the caller's stack in debug builds.
fn boxed_fill<T: Clone + std::fmt::Debug, const N: usize>(value: T) -> Box<[T; N]> {
    vec![value; N]
        .try_into()
        .expect("allocated exactly N entries")
}

mod apu;
mod bus;
mod cartridge;
mod clock;
mod cpu;
mod dma;
mod hdma;
mod interrupt;
mod joypad;
mod machine;
mod model;
mod post_boot;
mod ppu;
mod sdk;
mod serial;
mod state;
#[cfg(feature = "stats")]
pub mod stats;
mod timer;
#[cfg(feature = "trace")]
pub mod trace;

pub use cartridge::{HeaderError, MapperKind};
pub use joypad::Buttons;
pub use machine::{CpuState, GameBoy};
pub use model::{Model, ModelPreference};
pub use ppu::{DMG_SHADES, HEIGHT, WIDTH};
pub use sdk::{
    BLENDING_OPTION, COLOR_CORRECTION_OPTION, COLORIZATION_OPTION, CORRECTION_MODE_OPTION,
    DARK_FILTER_OPTION, FRONTLIGHT_OPTION, MODEL_OPTION, OPPOSING_DIRECTIONS_OPTION,
    PALETTE_OPTION, RTC_OPTION, RUMBLE_OPTION, TURBO_PERIOD_OPTION,
};
pub use state::StateError;

/// Base-clock dots per second, independent of CGB CPU speed.
pub const DOTS_PER_SECOND: usize = 4_194_304;
/// Nominal frame duration in base-clock dots, including vertical blanking.
pub const DOTS_PER_FRAME: usize = ppu::DOTS_PER_LINE as usize * ppu::LINE_COUNT as usize;
/// Stereo sample pairs per second at the SDK output.
pub const SAMPLE_RATE: usize = 32_768;
