# Retroflux GB — port handoff

Port [Gambatte](https://github.com/libretro/gambatte-libretro) to safe Rust as a
Game Boy / Game Boy Color core. Make it useful as a native Retroflux core first;
export the same machine through libretro. This is also our first real SDK trial
and our first emulator port, so it sets the pattern for the ports that follow.
If an SDK constraint gets in the way, bring back a small example and a suggested
change rather than hiding the problem in the wrapper.

Starting another system? Read [the port retrospective](retro.md) for the
first experiments to run and a handoff template. For this core, start with the
[release roadmap](ROADMAP.md), [current results](#where-it-stands) and
[open investigations](#oracle-first-backlog).

## What a port is

Retroflux, the frontend, is a clean-room libretro-compatible host, and
[`../retroflux/docs/clean-room.md`](../retroflux/docs/clean-room.md) governs
frontend work only. **The emulators are not clean-room.** Each is a port of an
existing open-source emulator, released under that project's license with its
notices preserved. This crate is `GPL-2.0-only` because Gambatte is; see
`LICENSE` and [Upstream](#upstream-gambatte).

Follow the [Retroflux design principles](../retroflux/docs/design.md) and
[Gambatte handoff](../retroflux/docs/gambatte.md). **Match one pinned upstream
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

- **Idiomatic and safe.** `unsafe_code = "forbid"`. Plain owned data, enums for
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

Cargo fetches the Retroflux crates from the Git revision pinned in the
[workspace](Cargo.toml). Neither `check` nor `bench` needs a sibling checkout.
For `verify`, use `../retroflux` to provision the [oracle and CLIs](#pin-the-experiment)
and the [local sample](#regression-gates). The [gameplay
setup](suites/gameplay/README.md#install-the-private-corpus) is separate.

```sh
mise trust
mise install
mise run check     # fmt, Clippy, build both crates, ordinary tests; no ROMs
mise run bench     # release SDK timing and digests; synthetic workloads, no ROMs
mise run bench:gameplay # release SDK with the six pinned v1 movies; needs jq
mise run stats     # untimed hardware work counts; needs local 15-game sample
mise run verify    # check, oracle probes, local sample and native/export parity
mise run compare   # generated DMG, CGB and battery probes; no private games
mise run suite:fast # two reviewed gameplay movies; requires private corpus
mise run suite:full # all six DMG routes by default
GB_SUITE=cgb-v1 mise run suite:full        # five Color gameplay routes
GB_SUITE=cgb-v1 mise run suite:transitions # reset, restore and battery probes
```

The native machine in `src/` runs DMG and CGB software. `libretro/` exports the
same Rust implementation. Neither depends on C++ or a frontend device.
See [How the Game Boy advances time](TIMING.md) for the scheduler, clock
domains, synchronization rules and differential tests.
After the [Pokémon Pinball STAT fixes](SPIKE.md#pokémon-pinball-stat-polls) on macOS ARM64:

| Diagnostic | Result | Scope |
| --- | --- | --- |
| `suite:full` (DMG) | 6/6 match | 18,848 steps, all four channels |
| `suite:full` (CGB) | 5/5 match | 18,944 steps, all four channels |
| `suite:transitions` (DMG + CGB) | 11/11 cases pass | All resets and full-context replays match; Tetris DX and Pokémon Red exercise save ownership |

Lab `7cfdf34` or later is required for the [host-owned save checks](SPIKE.md#tetris-dx-what-does-restore-include).
Five routes lack persistent storage and four leave it unchanged during the
60-step window. Those nine ownership probes skip; they do not prove rollback
protection. The original state-only playback comparison still differs at
step 1,794 in Tetris DX with newer saves.

The [integration gates](#regression-gates) include short oracle comparisons,
not the private gameplay suites. Both full locks must match for acceptance.
The [Color benchmark](TIMING.md#color-results) measures throughput, not
equivalent output. Keep [first differences](suites/gameplay/README.md#cgb-baseline)
visible even when a performance change preserves every native digest.

### Regression gates

1. `mise run check`: format, Clippy and Rustdoc including optional tracing,
   build, ordinary tests and synthetic trace tests. No external cartridges or
   C++ build. For native coverage, install `cargo-llvm-cov` and the toolchain's
   `llvm-tools-preview` component, then run `mise run coverage`. This includes
   inline tests and the trace feature, not the export or ignored ROM workloads.
2. `mise run compare`: strict self-replays and cross-core comparisons on
   [generated cartridges](examples/oracle-probes.rs). No downloaded test ROMs.
3. Run the 15 BLAKE3-pinned games in `tests/smoke-games.txt` for 600 native
   steps each, checking drawn content and continued execution. Supply local
   ZIPs under `$RETROFLUX_GB_ROMS` (default `~/Desktop`).
4. Check SDK persistence and native/export agreement, including frames, audio,
   physical WRAM and VRAM at load and every step, all eight buttons as read
   by the guest, state and cross-restore
   (`tests/headless.rs`, `libretro/tests/parity.rs`).
   Run the sample through the release cdylib and Retroflux CLI on macOS.

The generated probes exercise a narrow path. They don't replace the timing,
mapper or rendering coverage of the retired hardware suites. Keep focused
Rust regressions; for new coverage, reduce a Gambatte difference or add a
reviewed route. A missing oracle blocks `verify`; use `check` for local work
without it. Keep ROMs, saves, traces, movies, private locks, reports and
binaries out of Git.

### Decisions worth knowing

- **Model handoff.** No firmware. We model the LCD phase at cartridge entry
  from `initstate.cpp`, accounting for the bus advancing before an access.
  Use Gambatte's no-firmware CPU registers, not another CGB boot revision.
  Initialize WRAM, VRAM, OAM, HRAM, wave RAM and CGB palettes from the pinned
  `initstate.cpp` on load and soft reset. No boot firmware is required.
- **Game Boy palette.** The live SDK/libretro option `retroflux_gb_palette`
  defaults to `GB - DMG`. For example, pass
  `--set-option 'retroflux_gb_palette=GBC - Blue'` to `retroflux run`.
  Choose from Gambatte's 3 GB, 12 GBC, 32 SGB and 4 Special presets.
  These colorize DMG games only; they don't change the model, emulate
  Super Game Boy hardware or override native CGB colors. Background and
  both sprite palettes are distinct. Reset and restore keep the selection.
- **Game-specific colors.** `retroflux_gb_colorization` defaults to `Manual`
  (the palette above). Pass `--set-option retroflux_gb_colorization=Auto`
  to use Gambatte's title preferences, falling back to your manual palette.
  For example, Auto picks GBC Orange for `TETRIS` and SGB 1E for `ZELDA`.
  `GBC` and `SGB` restrict lookup to one table and fall back to GBC Dark
  Green and SGB 1A respectively. Matching uses the original cartridge
  title, not the filename: up to 16 bytes from `$0134`, stopping at NUL,
  with case and spaces preserved. The 38 additional GBC palettes are
  title-only; the manual menu still has 51 choices.
- **Frontend steps.** Playback and movie tracing stop at the first instruction
  boundary at or after a blit. The initial deadlines are T=65724 (DMG) and
  T=70060 (CGB). After four lines off, the next scan is blank; a quicker
  off/on skips a scan instead. Advance from the scheduled dot, not the
  instruction's end. A CGB speed switch replaces the deadline with the
  next mode-1 edge, or a frame of old-speed CPU ticks if the LCD is off.
  Carry elapsed base dots against 70,224 per step.
  A full frame ahead means consume the next controller snapshot but repeat
  the picture without guest execution or audio. Raw `run_cycles` still
  advances an explicit budget. A guest that prevents all blits by constantly
  toggling LCDC gets a bounded return after four frame budgets rather than
  hanging the host; this is a safety limit, not an observed Gambatte match.
- **Interrupt entry at presentation.** The LCDC write cycle separates
  VBlank entry and exit interrupts from the readable mode changes. Keep
  the line-144 OAM pulse with the VBlank and mode-1 STAT requests. Regular OAM requests also
  lead the readable mode on both models, but only CGB adds an M-cycle
  of HALT wake time. A VBlank dispatch due at presentation must
  push the return address in this step, before the next handler fetch.
- **Double speed.** The PPU and HDMA stay on the base clock (the bus steps in
  4-dot units normally, 2 at double speed) while the CPU, timer, serial and
  OAM DMA run at the CPU rate.
- **HDMA.** 32 dots per block plus one CPU M-cycle per request.
  HBlank DMA runs one block per visible line
  through a PPU request flag. Audit the remainder on LCD-off and wrap.
- **HuC3.** Modelled from MAME's mailbox protocol (also in Pandocs), including
  the handshake Robopon waits for at boot; Gambatte's HuC3 lacks it. This is a
  known gap, not proof of parity. Reduce it against the oracle before changing it.
- **MBC1.** The two-bit register feeds ROM bits 5–6 in both modes; RAM and
  `$0000-$3FFF` follow the mode and re-evaluate immediately.
- **Audio.** The APU translates Gambatte's `src/sound/` onto a register file
  in two-dot ticks: the eight-step frame sequencer, the DMG's length-counter
  and trigger quirks (a length write during the channel's length clock, the
  envelope clock skipped after a trigger in step 6, the sequencer phase after
  power-on), the sweep's shadow register and overflow disable, and the wave
  RAM read/write rules while playing. A register access reaches the APU at
  the start of its M-cycle and the APU ticks after it, Gambatte's convention,
  so its hardware-measured delays carry over unchanged. Reads return each
  register with its mask, and `$FF` where hardware has nothing. The APU
  ticks on the base clock like the LCD, so it keeps its pitch at double
  speed. A powered DAC contributes a signed level even at digital zero
  (−7680 per terminal at handoff). Mix before clocking each two-dot tick.
  Apply changes through the pinned 64-phase, 32-tap integer Blipper sinc
  bank and leaky integrator. The host drains newly available stereo samples
  at each blit: ceil(total ticks / 64) cumulatively, not per step. No
  padding or trimming. Phase, DAC history and filter tail cross steps.
- **Save states.** Version 8 stores the DMG palette source and shade of each
  pixel, not the selected display colors. It retains the resampler and noise
  divider alongside the next blit, blanking flag, signed pacing carry,
  CGB memory at `$FEA0–$FEFF` and pending stereo samples. It identifies the
  cartridge by the BLAKE3 digest of the entire ROM. The fixed-size image
  must match the console model; older snapshots are incompatible.
  Battery RAM is excluded because the SDK owns it as a separate channel.
  A rejected image never touches the machine.
  This is deliberate: unlike Gambatte, loading a snapshot must not roll back
  newer battery saves. Test with fresh, isolated storage.

## Comparing with Gambatte

### Pin the experiment

For [frame comparison](../retroflux/docs/diff.md) use the macOS ARM64
**libretro** oracle at the revision below, SHA-256
`89cb74e747d7e6a13aaa4fe5e08af46227a3543348282358449b1e58de0bd1b7`.
Set `RETROFLUX_CLI` to select an isolated playback executable for `compare` and
`verify` (default `../retroflux/target/debug/retroflux`), and `RETROFLUX_LAB`
for Lab `diff` and `suite` commands (default `../retroflux/target/debug/retroflux-lab`).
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
(cd ../retroflux && mise run build && mise run gambatte:fetch && mise run gambatte:trace)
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
`mise run suite:fast` during development, `mise run suite:full` for the
whole lock or `mise run suite:case -- super-mario-land` for one route.
The first run caught five mismatches despite the shorter probes matching.
The [v1 results](suites/gameplay/README.md#matching-baseline) cover 18,848
recorded frames with exact video, stereo audio, WRAM and AV metadata. These
comparisons run separately from `check` and `verify`. Both full locks are
required for acceptance.

For additional interactive coverage, record a [movie](../retroflux/docs/movies.md)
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
two-dot mixes before filtering. See the [Zelda DX investigation](SPIKE.md#zelda-dx-why-frame-2-has-one-fewer-sample).

### Narrow a mismatch

Use the directory printed by `compare` and fresh output paths. The example
writes binary [SM83 traces](../retroflux/docs/traces.md); `examples/trace.rs`
is a different, text-only diagnostic.

```sh
cargo build --locked --release --features trace --example rft
lab=../retroflux/target/debug/retroflux-lab
dir=target/comparison.XXXXXXXX  # replace with this run's directory
rom="$dir/dmg.gb"
set -- --model dmg --instructions 50000 --replay-input "$rom.rfm" "$rom"
"$lab" trace --adapter ../retroflux/target/gambatte-trace --output "$dir/ref.rft" "$@"
target/release/examples/rft --output "$dir/port.rft" "$@"
"$lab" diff-trace --reference "$dir/ref.rft" --candidate "$dir/port.rft" --history 3
```

Repeat with `--bus-events` instead of `--instructions`. For CGB change the model,
ROM and movie together. Pass `--from-frame N` to both writers to trace a
window after replaying the prefix. The adapter doesn't inherit core options;
the selected colour settings don't affect CPU execution. The native writer uses
`Movie::open_with_mapper` and the export's direct eight-button mapping, even
in the prefix. The reference still applies Gambatte's turbo and opposite
direction rules. X/Y and opposing directions are useful for testing that
difference, not for isolating unrelated CPU or rendering errors.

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

## Oracle-first backlog

- [x] Pin the oracle and options, check self-replays and measure the neutral
  baseline independently by channel. Guard native/export RAM and input.
- [x] Replay the six frozen DMG movies and record matching durations for
  every channel. Retain the original first differences for diagnosis.
- [x] Add [CGB routes and battery RAM transitions](suites/gameplay/README.md#cgb-baseline)
  in a separate suite. Track hashes, inputs, reached checkpoints and agreement **per channel**.
- [x] Match all five frozen Color routes on video, audio, AV and system RAM.
- [x] Resolve the [Tetris DX state-only replay mismatch](SPIKE.md#tetris-dx-what-does-restore-include) without rewinding host saves.
  The 15-game smoke gate and neutral movies do not establish gameplay parity.
- [x] Match initial physical WRAM and localize its next differences to step boundaries.
- [x] Match Gambatte's [CGB STOP wake and presentation](SPIKE.md#which-stop-behavior-should-we-trust)
  with a resumable wait. Test save/load and reset during a switch.
- [ ] Re-run affected cases, both full locks and integration gates after each
  isolated fix. Never drop a failing channel or change a lock to hide a mismatch.

### Deferred investigations

1. Broaden audio comparisons to more gameplay, rapid retriggers, sweep
   and double-speed transitions. Preserve per-channel matching revisions.
2. Check cartridge types `08/09/EA`, header checksums and model selection,
   RAM sizing, bank folding and reset. Probe HDMA when the LCD stops,
   serial shifting and interrupt entry. Keep SDK persistence independent.

## Upstream: Gambatte

The specification is
[libretro/gambatte-libretro](https://github.com/libretro/gambatte-libretro/tree/c29be25df4e65241cb91830f138e2ef93a4cbdbd)
at `c29be25df4e65241cb91830f138e2ef93a4cbdbd`. Keep the pin until a deliberate
update, and record the move in the commit that makes it. The checkout's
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
../retroflux/target/debug/retroflux run --headless --frames 600 --no-save-ram \
  --core target/release/libretroflux_gb_libretro.dylib "$ROM"
```

This checks transport, not the DAA instruction. Keep the native core independent
of C, the window, audio devices and the reference executable.
