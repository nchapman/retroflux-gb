# Retroflux GB — port handoff

Port [Gambatte](https://github.com/libretro/gambatte-libretro) to safe Rust as a
Game Boy / Game Boy Color core. Make it useful as a native Retroflux core first;
export the same machine through libretro. This is also our first real SDK trial
and our first emulator port, so it sets the pattern for the ports that follow.
If an SDK constraint gets in the way, bring back a small example and a suggested
change rather than hiding the problem in the wrapper.

## What a port is

Retroflux, the frontend, is a clean-room libretro-compatible host, and
[`../retroflux/docs/clean-room.md`](../retroflux/docs/clean-room.md) governs
frontend work only. **The emulators are not clean-room.** Each is a port of an
existing open-source emulator, released under that project's license with its
notices preserved. This crate is `GPL-2.0-only` because Gambatte is; see
`LICENSE` and [Upstream](#upstream-gambatte).

Port the **functionality, not the layout**. Everything Gambatte does — accuracy,
timing, mapper behaviour, save formats, options and the quirks games rely on —
is the specification, and its test ROMs and observable behaviour are the
oracles. Its C++ class structure, file layout, templates and memory layout are
not the specification. Re-express the machine the way a Rust programmer would,
and make this the port that others copy:

- **Idiomatic and safe.** `unsafe_code = "forbid"`. Plain owned data, enums for
  states, newtypes for registers and addresses where they earn their keep.
- **Well factored.** Small single-purpose modules with explicit inputs and
  outputs. The bus is a struct, not a class hierarchy. No deep nesting.
- **Tested.** Synthetic tests beside each module, Mooneye as the accuracy gate,
  native-vs-exported parity for the wrapper.
- **Readable.** Someone who knows the Game Boy should find code without a map
  of the C++. Comment intent, not translation.

Robustness, performance and maintainability are the reasons to port. Measure
before optimizing, and don't carry over micro-optimizations that only made
sense in 2007 C++. When Gambatte's design and a natural Rust design disagree,
prefer the Rust design unless it changes behaviour. Keep behaviour changes
deliberate, documented and tested.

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

## Upstream: Gambatte

The specification is
[libretro/gambatte-libretro](https://github.com/libretro/gambatte-libretro/tree/c29be25df4e65241cb91830f138e2ef93a4cbdbd)
at `c29be25df4e65241cb91830f138e2ef93a4cbdbd`. Keep the pin until a deliberate
update, and record the move in the commit that makes it. The checkout's
`test/link/` exercises link scenarios, not a general CPU, timer or PPU
regression suite, so Mooneye and the suites below are the oracles.

**License.** Every upstream header says "GNU General Public License version 2"
with no "or later" clause, so this port is `GPL-2.0-only`. `LICENSE` is
upstream's `COPYING` verbatim (SHA-256
`ab15fd526bd8dd18a9e77ebc139656bf4d33e97fc7238cd11bf60e2b9b8666c6`). Reading,
translating and adapting the source is expected and permitted under those terms.
In return: keep the GPL on this crate and on anything that links it, keep
upstream's copyright notices and attribution wherever code is translated, and
say so in the file when it derives from one.

**Attribution.** `libgambatte` is Copyright (C) 2007–2010 Sindre Aamås
(sinamas). The libretro integration and bundled `common/` code carry notices
from The RetroArch team (2010–2024), Hans-Kristian Arntzen, Bouhlel Ali,
Alexander Chemeris and Ryan McClelland. The upstream headers are the complete
list; consult them when porting a file. The reference binary from
`tools/build-reference.sh` is a GPL test aid: keep it out of the tree like any
build product, and never link it into either Rust crate.

Landmarks under `libgambatte/`, as a reading order rather than a module map:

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
