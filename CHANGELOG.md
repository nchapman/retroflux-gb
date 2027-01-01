# Retroflux GB changelog

## 0.4.0 — 2027-01-01

- **The default picture now matches Gambatte's:** gray for Game Boy games and
  corrected colors for Game Boy Color games. For the old look, set Game Boy
  colorization to Manual and Color correction to Disabled. A palette you chose
  earlier needs Manual too.
- Match Gambatte in more timing edge cases: LCD interrupts, timer and serial
  rewrites, DMA overlaps and mid-line display changes.
- Load hacks and homebrew with a stale checksum, size code or file length, the
  plain RAM and `$EA` boards, and `.dmg` files.
- Fix HuC1 banking and write protection, and MBC3 bank wrapping.
- Continue cartridge clocks from Gambatte's `.rtc` files.
- List [every known difference from Gambatte](docs/gambatte-differences.md).
- Add a Linux ARM64 libretro build for glibc 2.28 or newer.
- Update the SDK, Lab and release workflow to `d8d51d9`.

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
