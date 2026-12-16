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

## Where it stands

```sh
mise trust
mise install
mise run check     # fmt, Clippy, build both crates, ordinary tests; no ROMs
mise run verify    # the five gates below; needs the sample ROMs, see "Playability"
```

The native core (`src/`) is a complete DMG/CGB machine: SM83 CPU with
Gambatte's instruction timings, the tick-on-access bus, LCD controller with
STAT interrupts, window and CGB palettes/VRAM banks/HDMA, the four-channel
APU with its frame sequencer, timer, serial, OAM DMA, joypad, KEY1 double
speed, and the mappers ROM-only, MBC1, MBC2, MBC3 (+RTC), MBC5, HuC1 and
HuC3. Battery RAM, RTC and save states go through
the SDK (`tests/headless.rs`). `libretro/` is only the exporter, and
`libretro/tests/parity.rs` proves it behaves exactly like the native core.

| Area | State |
| --- | --- |
| CPU | Every Mooneye DMG case the reference passes, plus 16 more |
| Timer, serial, LCD, STAT, window, DMA | Same gate; the 9 remaining DMG failures are listed below |
| CGB | Palette RAM, VRAM banking, HDMA/GDMA, double speed; boots CGB games, no Mooneye CGB selection yet |
| Mappers | ROM-only, MBC1, MBC2, MBC3+RTC, MBC5, HuC1, HuC3 |
| Persistence | Battery RAM, MBC3 RTC and HuC3 clock, fixed-layout save states |
| Sound | Every Blargg dmg_sound ROM the reference passes (12/12); two pulses, wave and noise with Gambatte's trigger, length and wave RAM quirks, mixed to 32.768 kHz stereo for the host |
| Not ported | Serial cable, printer, infrared link, SGB, `emulator-only/` mapper tests |

### Decisions worth knowing

- **Model handoff.** Both models start from Gambatte's post-boot registers
  (`initstate.cpp`), which match Pandocs' power-up sequence; CGB keeps the
  boot ROM's grey ramp in palette 0 so its logo stays visible.
- **Double speed.** The PPU and HDMA stay on the base clock (the bus steps in
  4-dot units) while the CPU, timer, serial and OAM DMA run at the CPU rate.
- **HDMA.** 32 dots per block; HBlank DMA runs one block per visible line's
  HBlank through a PPU request flag; turning the LCD off finishes after one
  block, as in Gambatte.
- **HuC3.** Modelled from MAME's mailbox protocol (also in Pandocs), including
  the handshake Robopon waits for at boot; Gambatte's HuC3 lacks it.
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
  speed. One stereo sample is the mean of 64 two-dot mixes, every 128 dots;
  the host takes a whole number per frame and the fraction carries over. A
  DAC's 1/15 offset at digital zero is DC, which the console's coupled output
  removes, so it is not sampled; the high-pass itself is not modelled.
  Post-boot, channel 1 is still enabled at volume 0, as in `initstate.cpp`.
- **Save states.** A fixed-size, versioned image tagged with the cartridge
  identity and model; battery RAM is excluded because the SDK owns it as a
  separate channel. A rejected image never touches the machine.
- **Sample.** 15 commercial games pinned by BLAKE3 in `tests/smoke-games.txt`,
  covering both models and every implemented mapper; ROMs are never committed.

### The five gates

1. **Code quality:** `mise run check`.
2. **Capability:** `cargo test --test mooneye -- --ignored --exact native_dmg`
   prints the native-vs-reference table over `tests/gambatte-dmg.txt`.
   Native: 56 passed, 9 failed, 1 no verdict; reference: 40. The test fails on
   any `Pass -> Fail`. `mise run mooneye:reference` re-derives the pinned
   Gambatte numbers from source.
3. **Audio accuracy:** `cargo test --release --test sound -- --ignored --exact
   native_dmg_sound` runs Blargg's twelve dmg_sound ROMs, each on a fresh
   DMG, and requires a pass for every ROM in `tests/gambatte-dmg-sound.txt`.
   Native: 12 passed; reference: 12. `mise run sound:reference` re-derives
   the pinned Gambatte numbers from source.
4. **Playability:** `cargo test --test smoke -- --ignored` runs each sample
   game 600 frames through the native core and requires drawn content and
   retiring instructions late in the run. ROMs are read from zips under
   `$RETROFLUX_GB_ROMS` (default `~/Desktop`).
5. **End-to-end:** `libretro/tests/parity.rs` steps the cdylib beside a native
   machine (identical frames, identical state images, cross-restore, battery,
   reset) for a purpose-built cartridge and for every sample game; `tools/verify.sh`
   finally runs each sample game through the release cdylib with the Retroflux CLI.

### What remains

- The 9 DMG cases still failing, every one of them a Gambatte failure too:
  `interrupts/ie_push`, `ppu/hblank_ly_scx_timing-GS`, `ppu/intr_2_mode0_timing_sprites`,
  `ppu/lcdon_timing-GS`, `ppu/lcdon_write_timing-GS`, `ppu/stat_lyc_onoff`,
  `timer/rapid_toggle`, `timer/tima_write_reloading`, `timer/tma_write_reloading`
  (and `oam_dma/sources-GS` reaches no verdict). Beat the reference deliberately,
  with a test for each fix.
- APU beyond dmg_sound: the DAC's high-pass response is not modelled, and
  CGB sound needs its own selection (Blargg's `cgb_sound` builds) before
  claiming CGB audio accuracy.
- A CGB selection for Mooneye (`dmgABCcgb` cases) before claiming CGB accuracy.
- Serial link, printer, infrared and SGB are out of the first pass.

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

The native run uses a fresh forced-DMG machine per ROM, the same 240 bounded
frame budgets and the serial decoder in `tests/mooneye.rs`; the breakpoint at
`LD B,B` (B = C = 3, 5, 8, 13, 21, 34) and six `0x42` bytes mean failure. A
timeout or an arbitrary breakpoint is not a pass. Promote actual native passes
into regression tests. Keep missing features and wrong-model tests separate
from failures; aim to beat the reference, not copy its errors. Keep fast,
synthetic Rust tests alongside these opt-in ROM checks.

## Blargg dmg_sound: make audio accuracy measurable

[Blargg's Game Boy hardware test ROMs](https://github.com/retrio/gb-test-roms/tree/c240dd7d700e5c0b00a7bbba52b53e4ee67b5f15),
mirrored by retrio, are public domain. `mise run sound:fetch` downloads the
twelve `dmg_sound/rom_singles` ROMs from that pinned revision into
`target/blargg/`, checking each against the SHA-256 recorded in
`tools/fetch-blargg.sh`: a changed upstream copy is refused and a verified
file is not downloaded again. Never commit ROMs.

Each ROM tests one subject with hardware-timed code: register masks and
power-off behaviour (`01`, `08`, `11`), length counters (`02`), triggers
(`03`, `06`, `10`), the sweep unit (`04`, `05`, `07`) and wave RAM access
while playing (`09`, `12`). A ROM writes its verdict to cartridge RAM and
loops, so the runners poll `$A000` once `$A001-$A003` hold `DE B0 61`:
`$80` is still running, `0` is a pass and anything else is the failing
test's number, with its text from `$A004`.

```sh
mise run sound:native     # the native DMG: 12 passed
mise run sound:reference  # the pinned Gambatte: 12 passed
```

The native run (`tests/sound.rs`) uses a fresh forced-DMG machine per ROM
and forty emulated seconds; `03-trigger` needs sixteen. The reference run
uses the Mooneye executable with a larger frame budget and reads its
`blargg-status:` line from stderr. The test fails on any ROM the reference
passes and the native core does not, and on reference drift. Both sides
reached 12/12 on macOS ARM64. The published sources do not match the ROMs
(the shell relocates and retriggers in closed loops), so read behaviour from
the ROMs and from Gambatte's `sound/`, not from the `.s` files.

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
The MBC3 probe and the pulse parity pattern are now covered by
`tests/headless.rs` and `libretro/tests/parity.rs`; `mise run verify` runs
them with the sample. To watch a game through the exporter by hand:

```sh
cargo build --release
../retroflux/target/debug/retroflux run --headless --frames 600 --no-save-ram \
  --core target/release/libretroflux_gb_libretro.dylib <rom>
```

This checks transport, not the DAA instruction. Keep the native core independent
of C, the window, audio devices and the reference executable.
