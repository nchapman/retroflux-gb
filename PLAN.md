# Retroflux GB — port handoff

Port [Gambatte](https://github.com/libretro/gambatte-libretro) to safe Rust as a
Game Boy / Game Boy Color core. Make it useful as a native Retroflux core first;
export the same machine through libretro. This is also our first real SDK trial
and our first emulator port, so it sets the pattern for the ports that follow.
If an SDK constraint gets in the way, bring back a small example and a suggested
change rather than hiding the problem in the wrapper.

Starting another system? Read [the porting guide](docs/porting.md) for the
first experiments to run and a handoff template. For this core, start with the
[release roadmap](ROADMAP.md), [current results](#where-it-stands) and
[open investigations](#deferred-investigations).

## What a port is

Retroflux, the frontend, is a clean-room libretro-compatible host, and
[Retroflux’s clean-room policy](https://github.com/nchapman/retroflux-sdk/blob/89f5a67b81629aa1133f30fd260a24df1c7f2566/docs/clean-room.md) governs
frontend work only. **The emulators are not clean-room.** Each is a port of an
existing open-source emulator, released under that project's license with its
notices preserved. This crate is `GPL-2.0-only` because Gambatte is; see
`LICENSE` and [Upstream](#upstream-gambatte).

Follow the [Retroflux design principles](https://github.com/nchapman/retroflux-sdk/blob/89f5a67b81629aa1133f30fd260a24df1c7f2566/docs/design.md) and
[Gambatte handoff](https://github.com/nchapman/retroflux-sdk/blob/89f5a67b81629aa1133f30fd260a24df1c7f2566/docs/gambatte.md). **Match one pinned upstream
configuration first.** The specification is its observable behaviour, including
quirks, not every option, implementation detail or C++ class. Ship one
implementation per job, not an accuracy toggle. Keep instrumentation and
alternate implementations in diagnostics, outside normal playback.

**Gambatte decides guest-visible correctness.** Given identical content,
configuration, initial state and inputs, match every agreed observation at
every step. If a spec disagrees, inspect the [pinned source](#upstream-gambatte)
and reproduce the behavior in a small test. A hardware score cannot override a
mismatch. Don't reproduce unsafe host behavior or compromise save integrity.
Improve the Rust architecture freely; use replay to prove the change.

- **Idiomatic and safe.** The native library forbids unsafe code. Plain owned data, enums for
  states, newtypes for registers and addresses where they earn their keep.
- **Well factored.** Small single-purpose modules with explicit inputs and
  outputs. The bus is a struct, not a class hierarchy. No deep nesting.
- **Tested.** Keep two checks separate:
  - Does the export preserve the native machine? SDK and cross-restore tests
    can catch wrapper and persistence errors, not a bug shared by both paths.
  - Do we match the configured Gambatte build? Compare actual observations at
    every step; use traces to investigate the first difference.
- **Readable.** Someone who knows the Game Boy should find code without a map
  of the C++. Comment intent, not translation.

Use the same movies to measure release builds **without tracing**. Check
sustained headroom, frame pacing, latency, audio gaps and power on low-end ARM
handhelds as well as desktops. Profile the whole playback path before adding
complexity. Preserve guest slowdown; don't introduce host slowdown.

## Where it stands

Start with the [quality guide](docs/quality.md) for setup, CI, coverage, dependency checks and local release rehearsals. See [snapshot compatibility](docs/save-states.md) before changing the state format.

Cargo fetches the Retroflux crates from the Git revision pinned in the
[workspace](Cargo.toml). Neither `check` nor `bench` needs a sibling checkout.
For `verify`, use `../retroflux` to provision the [oracle and CLIs](#pin-the-experiment), the [local sample](#regression-gates) and the [gameplay
inputs](suites/gameplay/setup.md).

```sh
mise trust
mise install
mise run doctor    # check tool availability; release inputs optional
mise run doctor:public # install pinned Lab on first use and check public plans
mise run check     # Rust and Python checks; no ROMs
mise run bench     # release SDK timing and digests; synthetic workloads, no ROMs
mise run lab -- suite bench --suite v1 # release export on six pinned DMG routes
mise run stats     # untimed hardware work counts; needs local 15-game sample
mise run verify    # check, oracle probes, sample, export parity and frozen gameplay
mise run compare   # generated DMG, CGB and battery probes; no private games
mise run lab -- suite run --fast  # six acceptance routes
mise run verify:full              # acceptance doctor, all four locks, transitions and saves
mise run verify:tas               # optional profile-matched diagnostics
```

For broader coverage, `mise run lab -- suite run --group compatibility` runs
48 frozen recordings. `--group diagnostics` runs nine [frozen TAS cases](suites/gameplay/diagnostics/tas.md)
and two live clock probes. Select `--suite rtc` for Gold and Crystal alone. Use `--all` for all three groups. These
[additional results](suites/gameplay/results.md) don't change the release gates.

The native machine in `src/` runs DMG and CGB software. `libretro/` exports the
same Rust implementation. Neither depends on C++ or a frontend device.
See [How the Game Boy advances time](docs/timing.md) for the scheduler, clock
domains, synchronization rules and differential tests.
After the [Pokémon Pinball STAT fixes](docs/investigations/cgb-parity.md#pokémon-pinball-stat-polls) on macOS ARM64:

| Diagnostic | Result | Scope |
| --- | --- | --- |
| `suite run --suite v1` | 6/6 match | 18,848 steps, all four channels |
| `suite run --suite cgb-v1` | 5/5 match | 18,944 steps, all four channels |
| `suite transitions` (DMG + CGB) | 11/11 cases pass | Reset and midpoint replay including WRAM and VRAM |
| `suite saves` (DMG + CGB) | 6/6 battery routes exercised | Ownership, cold transfer and complete replay including save RAM |

Use the pinned Lab for the [two lifecycle gates](suites/gameplay/README.md#lifecycle-coverage).
Midpoints catch gameplay drift but miss four early save changes. Five other
games have no battery RAM. With newer saves, the diagnostic state-only
[Tetris DX replay](docs/investigations/cgb-parity.md#tetris-dx-what-does-restore-include)
differs in WRAM at step 1,793 and video at 1,794.

The [integration gates](#regression-gates) include short oracle comparisons,
not the private gameplay suites. Both v1 locks must match in full.
The [Color benchmark](docs/timing.md#color-results) measures throughput, not
equivalent output. Keep [first differences](suites/gameplay/history.md#cgb-baseline)
visible even when a performance change preserves every native digest.

### Regression gates

1. `mise run check`: format, [required lints](docs/linting.md), all-feature Rustdoc with public documentation
   required, build, ordinary tests, doctests and synthetic trace tests. No external
   cartridges or C++ build. To browse the implementation notes as well as the
   public API, run `cargo doc --locked --all-features --no-deps --document-private-items --open`.
   For native coverage, install `cargo-llvm-cov` and the toolchain's
   `llvm-tools-preview` component, then run `mise run coverage`. This includes
   inline tests and the trace feature, not the export or ignored ROM workloads.
2. `mise run compare`: strict self-replays and cross-core comparisons on
   [generated cartridges](examples/oracle-probes.rs). No downloaded test ROMs.
3. Run the 15 BLAKE3-pinned games in `tests/smoke-games.txt` for 600 native
   steps each, checking drawn content and continued execution. Supply local
   ZIPs under `$RETROFLUX_GB_ROMS` (default `~/Code/ROMs`).
4. Check SDK persistence and native/export agreement, including frames, audio,
   physical WRAM and VRAM at load and every step, all eight buttons as read
   by the guest, state and cross-restore
   (`tests/headless.rs`, `libretro/tests/parity.rs`).
   Run the sample through the release cdylib and Retroflux CLI on macOS.

The generated `mbc3_rollover_and_replay` guest latches 00:00:59, waits for
00:01:00 and reports through WRAM. Native and exported playback compare
each step, retain newer RTC bytes on state load and replay from the saved
clock phase. This test explicitly selects Emulated. The default is now
[Real time](docs/save-states.md#cartridge-clocks); a second test imports
a backdated RTC on both hosts and checks elapsed seconds independently.
This is not [clock parity](https://github.com/nchapman/retroflux-sdk/blob/89f5a67b81629aa1133f30fd260a24df1c7f2566/docs/rtc-verification.md)
with an uncontrolled reference. In the sibling checkout, `mise run saves:check`
tests frontend disk recovery with diagnostic cores, not in-game GB resume.

The generated probes exercise a narrow path. They don't replace the timing,
mapper or rendering coverage of the retired hardware suites. Keep focused
Rust regressions; for new coverage, reduce a Gambatte difference or add a
reviewed route. A missing oracle blocks `verify`; use `check` for local work
without it. Keep ROMs, saves, traces, movies, private locks, reports and
binaries out of Git.

### Decisions worth knowing

See [Game Boy architecture](docs/architecture.md) for the source and test map,
startup model, palette options, step boundaries, device clocks, cartridge
behavior and snapshot format. [Timing](docs/timing.md) explains how device
deadlines and batching preserve observable behavior.

## Comparing with Gambatte

### Pin the experiment

For [frame comparison](https://github.com/nchapman/retroflux-sdk/blob/89f5a67b81629aa1133f30fd260a24df1c7f2566/docs/diff.md) use the macOS ARM64
**libretro** oracle at [c0d68b5](https://github.com/libretro/gambatte-libretro/commit/c0d68b5558324305da54bd5d1a31af66c4b0bf5a), SHA-256
`fd398a8f88e35a5bc6a0e1067c4650e69dfbeeb0baf7a7b08ae0de07bb14cdb1`.
Set `RETROFLUX_CLI` to select an isolated playback executable for `compare` and
`verify` (default `../retroflux/target/release/retroflux`). The launcher pins
Lab `diff` and all [project suites](retroflux.toml) to the [workspace SDK revision](Cargo.toml) unless
`RETROFLUX_LAB` explicitly overrides it. See [setup](suites/gameplay/setup.md#choose-a-lab-build).
Model Auto, no firmware,
`gambatte_gb_colorization=internal`, `gambatte_gb_internal_palette=GB - DMG`,
`gambatte_gbc_color_correction=disabled`, `gambatte_audio_resampler=sinc`,
other options at pinned defaults. Use the Rust core's defaults. For non-default
palettes, pair `gambatte_gb_internal_palette` with the same value of
`retroflux_gb_palette`. For title comparisons
pair Gambatte's `auto`, `GBC` and `SGB` with `Auto`, `GBC` and `SGB`
respectively. The stripe probe from `tests/palettes.rs` matches in all three
modes for all 146 distinct reachable header titles (five steps each,
manual fallback `GB - Pocket`). One additional upstream alias for Balloon
Kid is 17 bytes, longer than the title field.
Keep core/CLI hashes, revisions, platform, ROM and movie hashes, options and
first mismatches with each run. Reproduce on a clean build before marking a
matching revision.

```sh
# Use a trusted Retroflux checkout at b6e28c7.
(cd ../retroflux && mise exec -- cargo build --locked --release --target-dir target -p retroflux && mise run gambatte:fetch)
# For trace capture only: (cd ../retroflux-sdk && mise run gambatte:trace)
mise run compare
```

`tools/compare.sh` verifies the binary pin, builds the release export and
generates DMG, CGB and battery-backed MBC1 cartridges. Each scrolls a stripe,
plays a pulse and updates a WRAM counter. The battery guest mirrors the
counter to save RAM. The script records 300 neutral steps per input and checks
each build against itself, then both together. Exit 1 means differences; setup errors
are not differences. A channel-specific replay can reveal a later mismatch
but never turns a failed combined comparison green. Compare raw video, audio,
AV metadata and system RAM, plus save RAM on the battery workload. Memory is
checked at load (frame 0) and after each step.

For the [reviewed gameplay suite](suites/gameplay/README.md), use
`mise run lab -- suite run --fast` during development, `mise run lab -- verify` for
all acceptance locks or `mise run lab -- suite run --suite v1 --case super-mario-land` for one route.
The first run caught five mismatches despite the shorter probes matching.
The [DMG v1 results](suites/gameplay/history.md#matching-baseline) cover 18,848
recorded frames with exact video, stereo audio, WRAM and AV metadata. These
comparisons are part of `verify`, not `check`. A fast or single-case
run cannot substitute for either full v1 lock.

For additional interactive coverage, [record inputs](https://github.com/nchapman/retroflux-sdk/blob/89f5a67b81629aa1133f30fd260a24df1c7f2566/docs/recordings.md)
without `--headless` on a game you can use. Replay the same file on both sides
with the same per-side options. Movies don't store those options. Include
presses, holds and releases across gameplay transitions. Keep temporary saves
isolated, compare deterministic memory where available, and don't compare
wall-clock values or opaque state blobs across cores.

### Measured agreement (Gambatte vs Rust)

The three generated probes match for 300 steps each, including six
self-replays. They are a quick reproducible baseline, not gameplay.
Check WRAM at load, then check guest write timestamps: the same write at
the same CPU tick can still land on opposite sides of a presentation.

**Scripted input probes, not gameplay acceptance:** on the pinned Tetris
and Tetris DX cartridges from `tests/smoke-games.txt`, stereo audio, video,
WRAM and AV metadata matched for 600 steps on each. Save RAM also matched
on DX. Before aligning interrupt entry, Tetris first differed at step 13
(WRAM offset `$0FFD`, `ED` vs `CD`) and Tetris DX at step 33 (`$1FFD`, `83`
vs `7E`). In both cases this was the low byte of the return address pushed
at VBlank.
Reference self-replays matched. To reproduce,
use the same per-side options and uncompressed content, comparing
`audio,video,system,av` (add `,save` for DX) with these `diff` arguments:

```text
--frames 600 --press 160-164:start --press 230-234:start --press 310-314:start \
  --press 390-394:start --press 470-480:right --press 495-498:a --press 515-545:down
```

**Localizing audio differences.** Check counts before waveform. Trace the
presentation boundary and the writes that set it, then compare signed
two-dot mixes before filtering. See the [Zelda DX investigation](docs/investigations/cgb-parity.md#zelda-dx-why-frame-2-has-one-fewer-sample).

### Narrow a mismatch

For frozen cases, start with [Lab investigation](suites/gameplay/README.md#investigate-and-benchmark).
For generated probes, use the directory printed by `compare` and fresh output paths. The example
writes binary [SM83 traces](https://github.com/nchapman/retroflux-sdk/blob/89f5a67b81629aa1133f30fd260a24df1c7f2566/docs/traces.md); `examples/trace.rs`
is a different, text-only diagnostic.

```sh
cargo build --locked --release --features trace --example rft
lab=tools/lab.sh
dir=target/comparison.XXXXXXXX  # replace with this run's directory
rom="$dir/dmg.gb"
set -- --model dmg --instructions 50000 --replay-input "$rom.rfr" "$rom"
"$lab" trace --adapter ../retroflux-sdk/target/gambatte-trace --output "$dir/ref.rft" "$@"
target/release/examples/rft --output "$dir/port.rft" "$@"
"$lab" diff-trace --reference "$dir/ref.rft" --candidate "$dir/port.rft" --history 3
```

Repeat with `--bus-events` instead of `--instructions`. For CGB change the model,
ROM and movie together. Pass `--from-frame N` to both writers to trace a
window after replaying the prefix. The adapter doesn't inherit core options;
the selected colour settings don't affect CPU execution. Both writers apply the
default input rules in the prefix and the selected window: X/Y pulse A/B
for two steps on and two off, and opposing directions cancel. Use the
default input options when comparing traces.

An untaken conditional branch can produce a different bus stream even
when the next instruction matches: Gambatte may skip the displacement read.
Investigate observable effects rather than suppressing events in the writer.

### Observation boundaries

Retroflux [#1](https://github.com/nchapman/retroflux/issues/1),
[#2](https://github.com/nchapman/retroflux/issues/2) and
[#3](https://github.com/nchapman/retroflux/issues/3) are implemented. The SDK
views expose physical banks in ascending order without echo copies: DMG
8 KiB WRAM / 8 KiB VRAM, CGB 32 KiB / 16 KiB. First observation pins both
lengths after startup options; reload rather than changing models mid-run
to inspect a different layout. They are independent of battery storage.
The pinned Gambatte libretro build lacks VRAM: `--compare vram` reports
unavailable on the reference (exit 2), not a match. Check VRAM against our
own export, not as part of the upstream comparison.

## Regression policy

After each isolated fix, rerun the affected cases, all four acceptance locks and
integration gates. Never drop a failing channel or change a lock to hide a
mismatch. Track release work in the [roadmap](ROADMAP.md) and record
diagnoses with their [reproduction steps](docs/investigations/cgb-parity.md).

### Deferred investigations

1. Broaden audio comparisons to more gameplay, rapid retriggers, sweep
   and double-speed transitions. Preserve per-channel matching revisions.
2. Check cartridge types `08/09/EA`, header checksums and model selection,
   RAM sizing, bank folding and reset. Probe HDMA when the LCD stops,
   serial shifting and interrupt entry. Keep SDK persistence independent.

## Upstream: Gambatte

The source baseline for the port and the trace adapter is
[libretro/gambatte-libretro](https://github.com/libretro/gambatte-libretro/tree/c29be25df4e65241cb91830f138e2ef93a4cbdbd)
at `c29be25df4e65241cb91830f138e2ef93a4cbdbd`. The playback oracle moved to its
translation-only successor `c0d68b5`; see [the pin migration](suites/gameplay/setup.md#december-19-oracle-update).
Keep source attributions and the playback binary identity separate. The checkout's
`test/link/` exercises link scenarios, not a general CPU, timer or PPU
regression suite.

**License.** The emulator specifies GNU General Public License version 2
with no "or later" clause, so this port is `GPL-2.0-only`. The Blipper
translation in `src/apu/sinc.rs` retains its MIT notice. `LICENSE` is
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
list; consult them when porting a file. Keep the oracle binary and trace adapter out of Git and
never link them into either Rust crate.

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
The MBC3 probe and the pulse parity pattern are now covered by
`tests/headless.rs` and `libretro/tests/parity.rs`; `mise run verify` runs
them with the sample. To run the exporter headlessly on macOS with `ROM` set to a local cartridge path:

```sh
cargo build --locked --release -p retroflux-gb-libretro
../retroflux/target/release/retroflux run --headless --frames 600 --no-save-ram \
  --core target/release/libretroflux_gb_libretro.dylib "$ROM"
```

This checks transport, not the DAA instruction. Keep the native core independent
of C, the window, audio devices and the reference executable.
