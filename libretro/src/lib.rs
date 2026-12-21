//! The only libretro entry points. The native crate knows nothing about C.

retroflux_libretro_export::export_core!(retroflux_gb::GameBoy, Rgb565);

#[cfg(test)]
mod restore;
