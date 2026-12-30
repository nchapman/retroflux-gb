# Retroflux GB

A Game Boy and Game Boy Color emulator core for [Retroflux](https://github.com/nchapman/retroflux) and libretro frontends such as RetroArch.

[Releases](https://github.com/nchapman/retroflux-gb/releases) · [Installation](RELEASE.md) · [Core options](docs/architecture.md#sdk-and-libretro-options) · [Save compatibility](docs/save-states.md)

## Quick start

1. Download the [v0.3.0 ZIP](https://github.com/nchapman/retroflux-gb/releases/tag/v0.3.0) for your platform. Verify it against `SHA256SUMS` and extract it. The core is a library, not a standalone player or Android APK.
2. In RetroArch, put the library in the cores directory and the `.info` file in the core info directory. Choose **Load Core → Nintendo - Game Boy / Color (Retroflux GB)**.
3. Choose **Load Content** and open your own `.gb`, `.gbc` or `.dmg` cartridge image. No boot ROM is needed. Leave **Console model** on **Auto** to follow the cartridge header.

The **GBA** option unlocks Advance extras in some Color games; it doesn't run `.gba` files. Link play, Super Game Boy hardware and some [cartridge types](docs/architecture.md#sdk-and-libretro-options), including Pocket Camera and MBC7, aren't supported.

## Use the core

Use the D-pad, A, B, Start and Select. X and Y are turbo A and B. See [core options](docs/architecture.md#sdk-and-libretro-options) for palettes, display filters, turbo speed and rumble.

**Cartridge clocks follow real time by default.** MBC3 and HuC3 clocks keep time across pauses and closed sessions when the frontend saves RTC data. Fast-forward doesn't accelerate them. For deterministic recordings, choose **Cartridge clock → Emulated** for both recording and replay (`--set-option retroflux_gb_rtc=Emulated` in Retroflux). [Clock modes and existing saves](docs/save-states.md#cartridge-clocks).

**Upgrading from v0.1.0?** Back up battery RAM and RTC together before play. See [migration and model compatibility](docs/save-states.md#upgrading-from-v010) for tested saves and the MBC3 rollover change.

**Save states and battery saves are separate.** Loading an older snapshot preserves the host’s current battery RAM and real-time clock data. For [exact checkpoint replay](docs/save-states.md#checkpoint-versus-persistent-save), keep the same core build, cartridge and model, use emulated time from the start and restore persistent data before loading machine state. [Tetris DX shows why this matters](docs/investigations/cgb-parity.md#tetris-dx-what-does-restore-include).

## Build and test

The safe Rust port of [Gambatte](https://github.com/libretro/gambatte-libretro) runs natively in Retroflux and exports the same machine through libretro. Unlike v0.2.1, v0.3.0 uses a newer SDK with shared [audio rounding and stereo buffering](docs/architecture.md#audio-and-snapshots). For the exact release sources, see [rebuild instructions](RELEASE.md).

### Run without a game ROM

From the repository root, use [mise](https://mise.jdx.dev/) and Python 3.11+. On Ubuntu install `pkg-config`, `libasound2-dev` and `libudev-dev`. Review [mise.toml](mise.toml) before trusting it. Cargo fetches the [pinned SDK](Cargo.toml) on first build; no sibling checkout is needed.

```sh
mise trust
mise install       # Rust 1.99.0, rustfmt and Clippy
mise run check     # formatting, lints, docs, builds and public Rust/Python tests
mise run bench     # generated cartridges, no game files
```

The [benchmark](docs/benchmarks.md) prints five JSON rows of SDK frame timings and digests, including a double-speed Color workload and a CB-prefixed arithmetic loop. Use `mise run bench -- --median` for five runs of the four original workloads. Neither mode compares against Gambatte.

### Build the libretro core

- **Host platform:** `cargo build --locked --release -p retroflux-gb-libretro` writes the library under `target/release/` (on macOS, `libretroflux_gb_libretro.dylib`).
- **Apple silicon verification build:** `mise run build:export` explicitly targets `aarch64-apple-darwin` and writes `target/aarch64-apple-darwin/release/libretroflux_gb_libretro.dylib`.

## What’s verified

**Public checks** use generated cartridges. `mise run check` skips ignored integration tests. The separate [`mise run conformance`](RELEASE.md#check-the-actual-export) task loads the host library and tests video, audio, saves, reset and reload without game files.

**Private gameplay comparisons** target [one pinned Gambatte build](PLAN.md#upstream-gambatte), including its quirks. Run `mise run verify` for the normal gates or `mise run lab -- verify` for all 211 acceptance recordings. To investigate one, run `mise run lab -- suite run --suite shared-gb --case pinball-dreams`. See [setup](suites/gameplay/setup.md#restore-the-shared-suites) for missing inputs.

On macOS ARM64, the original 11 acceptance routes matched the pinned reference on every step for video, stereo audio, audio/video metadata and system RAM.

| Model | Matching routes | Steps compared |
| --- | ---: | ---: |
| Game Boy (DMG) | 6/6 | 18,848 |
| Game Boy Color (CGB) | 5/5 | 18,944 |

Reset and full-checkpoint replay passed on all 11 routes, including WRAM and VRAM comparisons during replay. [Targeted save checks](suites/gameplay/README.md#lifecycle-coverage) confirmed that loading state preserved newer saves on all six battery-backed routes. The other five games have no battery RAM.

In a separate [TASVideos comparison](suites/gameplay/diagnostics/tas.md#match-the-reference-profiles),
all nine routes matched video, stereo audio and AV metadata across 243,327
frames with matching hardware and input settings. That includes the full
149,778-frame Donkey Kong Country recording. These optional diagnostics
don't compare RAM or change the acceptance criteria.

Another [48 compatibility recordings](suites/gameplay/results.md) matched on all four acceptance channels. These results cover the recorded inputs, not every game, hardware revision or peripheral. For example, [two MBC2 images showed blank screens](docs/investigations/library-sweep.md#native-liveness-tradeoff) on both cores.

The [gameplay suites](suites/gameplay/README.md) use private ROMs and recordings. See the [verification guide](PLAN.md#where-it-stands) for prerequisites and commands.

## Working on the core

- **Embedding the native core?** [`GameBoy::run_cycles`](src/lib.rs) supports headless execution. See the [SDK adapter](src/sdk.rs) and [headless tests](tests/headless.rs) for input, output and persistence.
- **Starting another emulator?** Follow the [porting guide](docs/porting.md) and copy the [blank handoff](docs/templates/PLAN.md) into the new repository.
- **Changing GB behavior?** Start with the [source and test map](docs/architecture.md), [timing model](docs/timing.md) and [trace workflow](PLAN.md#narrow-a-mismatch).
- **Planning a release?** See the [roadmap](ROADMAP.md), [quality guide](docs/quality.md) and [release checks](RELEASE.md#qualification-gates).

### SM83 execution

See the [instruction decoder](docs/architecture.md#sm83-execution) and run `mise run test:cpu` for release CPU tests with tracing. Leave tracing off when measuring performance. For diagnostics see [frame profiling](docs/profiling.md) and [register coverage and physical WRAM writers](docs/registers.md).

## License

[GPL-2.0-only](LICENSE), following Gambatte. See the [upstream notes](PLAN.md#upstream-gambatte) for provenance and attribution.
