# Retroflux GB — port handoff

Build a Game Boy / Game Boy Color emulator in safe Rust. Make it useful as a
native Retroflux core first; export the same machine through libretro. This is
also our first real SDK trial. Choose the machine design and first milestone.
If an SDK constraint gets in the way, bring back a small example and a suggested
change rather than hiding the problem in the wrapper.

## Start here

Keep `retroflux-gb` and `retroflux` side by side. This workspace uses path
dependencies, tested with Retroflux `b860921fa4b86e56b764c7def10c3a67bc43bec1`.
See `../retroflux/CORE_SDK.md` and `../retroflux/docs/gambatte.md`.

```sh
mise trust       # after reviewing mise.toml
mise install
mise run check   # fmt, Clippy, build both crates, ordinary tests; no ROMs or devices
```

`src/lib.rs` owns a 32 KiB ROM-only image (type and both size codes zero). It
checks that subset, not the logo or checksum. It emits **white frames and
silence, not emulation**. The 160×144 RGB565 frame, 4,194,304 / 70,224 Hz cadence
and fractional 32,768 Hz audio exercise the SDK. Replace placeholder assertions
as meaningful guest output becomes available. No CPU, mappers, input handling,
firmware, saves or snapshots yet. `libretro/src/lib.rs` is only the exporter.

## Mooneye: make accuracy measurable

[Gekkio's Mooneye Test Suite](https://github.com/Gekkio/mooneye-test-suite/tree/31510e12eea6286d36eea060a6adde755e1067aa)
is an independent source of hardware tests. MIT, © 2014–2022 Joonas Javanainen.
The opt-in tasks fetch the [pinned prebuilt release](https://gekkio.fi/files/mooneye-test-suite/mts-20260714-0944-31510e1/)
with `curl`, verify its SHA-256 with `shasum`, and extract `acceptance/` and
`LICENSE` under `target/mooneye/`. The verified archive is cached locally.
Never commit ROMs, firmware, builds, saves or raw captures.

```sh
mise run mooneye:load       # Rust SDK loader only: 65 accepted; sources-GS needs MBC5
mise run mooneye:reference  # optional C++ comparison; see requirements below
```

The selection in `tests/gambatte-dmg.txt` covers 66 DMG A/B/C acceptance cases:
unsuffixed, `-GS`, `-dmgABC` and `-dmgABCmgb`. It excludes DMG0-only, Pocket-only
and SGB cases. Don't assume the same expectations on CGB. Add a separate model
selection for CGB and consider `emulator-only/` for mapper coverage later.

**Reference, not a pass list for Rust.** With `../gambatte-libretro` at the
revision below, POSIX tools and a C++17 compiler, the reference task builds a
standalone executable from a Git archive. No local edits, installed core or
RetroArch checkout are used. `HAVE_NETWORK` enables `SerialIO`; there's no
socket or peer. Each ROM gets a fresh forced-DMG machine without firmware,
240 bounded `runFor` calls and a process watchdog. On macOS ARM64 this gave
**40 passes, 26 explicit failures** including `push_timing`, `oam_dma_start`
and `timer/tima_reload`. A green reference task means all observations matched,
not that Gambatte passed all tests. Missing reports and crashes are errors.

For a first native accuracy test, try `bits/reg_f` or `instr/daa`. Run a fresh
machine under an emulated cycle budget, independent of LCD progress. Reuse the
serial decoder in `tests/mooneye.rs` or inspect B/C/D/E/H/L at Mooneye's
`LD B,B` breakpoint in test code before serial works. The pass sequence is
`3, 5, 8, 13, 21, 34` (decimal); six `0x42` bytes mean failure. Neither an
arbitrary breakpoint nor a timeout is a pass. See the upstream
[protocol](https://github.com/Gekkio/mooneye-test-suite/blob/31510e12eea6286d36eea060a6adde755e1067aa/README.markdown#passfail-reporting).
Promote actual native passes into regression tests. Keep missing features and
wrong-model tests separate from failures; aim to beat the reference, not copy
its errors. Keep fast, synthetic Rust tests alongside these opt-in ROM checks.

## Gambatte source notes

Reviewed [libretro/gambatte-libretro](https://github.com/libretro/gambatte-libretro/tree/c29be25df4e65241cb91830f138e2ef93a4cbdbd)
at `c29be25df4e65241cb91830f138e2ef93a4cbdbd`. The checkout's `test/link/`
exercises link scenarios, not a general CPU, timer or PPU regression suite.
The README credits Sindre Aamås (2007) and specifies GPL version 2; see
`COPYING` and each file's notices, including other contributors. No emulator
implementation is vendored here. The local reference binary links GPL code;
don't distribute it. Before translating or adapting upstream code, decide the
port's licensing and compatibility, preserve applicable notices and attribution,
and meet source and license obligations. A rewrite in Rust doesn't waive them.
Keep frontend work within `../retroflux/docs/clean-room.md`.

Useful landmarks under `libgambatte/`:

- `include/gambatte.h`, `src/gambatte.cpp` and `src/initstate.cpp`: the machine
  API, boot vs post-boot state and reset. `runFor` stops on video or an audio
  budget and can overshoot. Its internal samples aren't the host sample rate.
- `src/cpu.cpp`, `src/gambatte-memory.cpp`, `src/tima.cpp`, `src/video/` and
  `src/sound/`: follow an instruction through bus access and timed events.
  `libretro/libretro.cpp` separately deals with pacing, options and host I/O.
- `src/mem/cartridge.cpp`, `cartridge_libretro.cpp` in the same directory and
  `src/statesaver.cpp`: mapper choice, battery storage and snapshots. The SDK
  owns RAM/RTC buffers separately from snapshots. Preserve newer saves across
  reset and state restore; don't inherit the binary's rollback behavior.

## Beyond the first passing ROM

Use the generated MBC3 probe in `../retroflux/apps/retroflux/tests/compatibility.rs`
for an end-to-end target: guest execution, input, visible output, fresh-load
battery and clock persistence. Check native vs exported behavior under identical
inputs as in `../retroflux/apps/retroflux/tests/pulse.rs`. The frontend's
`mise run compatibility` probes existing external binaries, not this crate.
For a macOS wrapper smoke test after `check`, `mooneye:load` and building the
sibling CLI:

```sh
../retroflux/target/debug/retroflux run --headless --frames 8 --no-save-ram \
  --core target/debug/libretroflux_gb_libretro.dylib --compatibility-report \
  target/mooneye/acceptance/instr/daa.gb
```

This checks transport, not the DAA instruction. Keep the native core independent
of C, the window, audio devices and the reference executable.
