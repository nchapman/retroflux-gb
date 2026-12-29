# Retroflux GB changelog

## 0.3.0 — 2026-12-29

- Use shared audio rounding and stereo buffering, and route native profiling through Lab.
- Link the Android ARM64 library for 16 KB memory pages.

## 0.2.1 — 2026-12-22

- Add a Linux ARM 32-bit (ARMv7 hard-float) libretro build for devices
  such as the Miyoo Mini. Emulator code and SDK pin are unchanged.

## 0.2.0 — 2026-12-21

- Correct MBC3 day rollover and identify unsupported mapper hardware.
- Reject incompatible machine states without ending native or exported
  sessions. Back up RAM and RTC together; see [save compatibility](docs/save-states.md).

## 0.1.0 — 2026-12-19

- Native Game Boy / Color core and libretro export, with battery saves
  and [machine snapshots](src/state.rs) (format v8).
- Frozen acceptance and lifecycle checks, original `.gb` export probe
  and RetroArch metadata generation.

See [release preparation](RELEASE.md) for qualification and distribution
requirements. Desktop binaries and corresponding source are available on the release page.
