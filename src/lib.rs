//! A Game Boy and Game Boy Color emulator for Retroflux.
//!
//! [`GameBoy`] owns the whole machine. Use [`GameBoy::run_cycles`] for
//! headless execution or [`retroflux_sdk::Emulator`] for host-managed frames,
//! audio, input and persistent saves. Neither path requires boot firmware.
//!
//! Snapshots are fixed-size and tied to the model and full cartridge image.
//! Keep battery-backed RAM separately; restoring a snapshot won't rewind it.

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
pub use sdk::{COLORIZATION_OPTION, MODEL_OPTION, PALETTE_OPTION};
pub use state::StateError;

/// Base-clock dots per second, independent of CGB CPU speed.
pub const DOTS_PER_SECOND: usize = 4_194_304;
pub const DOTS_PER_FRAME: usize = ppu::DOTS_PER_LINE as usize * ppu::LINE_COUNT as usize;
pub const SAMPLE_RATE: usize = 32_768;
