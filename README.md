# Retroflux GB

[Download v0.1.0](https://github.com/nchapman/retroflux-gb/releases/tag/v0.1.0) · [Core installation](RELEASE.md)

A Game Boy and Game Boy Color emulator core written in safe Rust. It runs natively in [Retroflux](https://github.com/nchapman/retroflux) and exports the same machine as a libretro core. It’s a port of [Gambatte](https://github.com/libretro/gambatte-libretro), not a standalone player.

The compatibility target is the observable behavior of [one pinned Gambatte build](PLAN.md#upstream-gambatte), including its quirks. The core starts after boot and needs no boot ROM.

## CPU toolkit pilot

Stock execution remains the default. The opt-in `cpu-toolkit` feature
uses [checked instruction families](src/cpu/toolkit.rs) for the entire
SM83 instead of the [handwritten decoder](src/cpu/decode.rs). There is
no fallback. A compile-time check covers 245 defined base bytes (including
the CB prefix) and all 256 CB bytes. The other 11 base bytes take one
machine cycle, as in the pinned Gambatte build.

Both interpreters use the same CPU registers, timed bus, interrupt logic
and state format. The CB prefix fetches its second byte at execution time,
reads the operand once and skips writeback only for BIT. The accumulator
ALU and RLC also work on recorded `Word` inputs in tests. Recording is
not part of frame execution.

The toolkit specializes a whole step, including instruction retirement,
so register selectors are constants and retirement stays inside the
dispatch arms. For example, `IncDec("00 dst:b3 10 dec:bool")` supplies
a byte and a boolean directly to the handler. The stock build generates
its own exhaustive match without a toolkit dependency.

The [differential tests](src/cpu/toolkit/tests.rs) compare both paths on
DMG and CGB, including ordered bus events, clocks and serialized state.
They also check every ALU byte pair and carry, decimal adjustment, the
HALT bug, interrupt return and CGB speed switching.

```sh
mise run test:cpu
cargo build --locked --release -p retroflux-gb-libretro --features cpu-toolkit --target-dir target/pilot
```

Keep `trace` enabled for the bus-order differential, not for timings. To replay
this build, point a private local config at the pilot export and pass it
explicitly to `mise run lab -- --local CONFIG verify`. The ordinary verification
tasks rebuild the stock export.

## Run without a game ROM

Use Rust with Cargo (the [project toolchain](mise.toml) pins Rust 1.99.0). This experimental branch pins the SDK and Lab to the unpublished Retroflux revision `a13f4ae`. Cargo must have the revision cached or be configured to fetch it from the trusted local Retroflux checkout.

From this repository’s root, run the tests and try the native core with generated cartridges:

```sh
cargo test --locked --workspace
cargo run --locked --release --example bench
```

The [benchmark](docs/benchmarks.md) prints four JSON rows of SDK frame timings and verification digests, including a double-speed Color workload. Add `-- --median` to check five runs for repeatability. Neither mode compares against Gambatte. For native diagnostics see [frame profiling](docs/profiling.md) and [register coverage and physical WRAM writers](docs/registers.md).

## Use the core

- **Native Rust:** [`GameBoy`](src/lib.rs) supports headless execution with `run_cycles`. Its [Retroflux SDK implementation](src/sdk.rs) handles frame stepping, input, audio, video and persistent storage. See the [headless tests](tests/headless.rs) for working examples.
- **Libretro:** build the shared library below, then load it in a libretro frontend with your own `.gb` or `.gbc` cartridge image. On macOS the library is `target/release/libretroflux_gb_libretro.dylib`.

```sh
cargo build --locked --release -p retroflux-gb-libretro
```

**Cartridge clocks follow real time by default.** MBC3 and HuC3 clocks keep time across pauses and closed sessions when the frontend saves RTC data. Fast-forward doesn't accelerate them. For deterministic recordings, set `--set-option retroflux_gb_rtc=Emulated` on **both** recording and replay. [Clock modes and existing saves](docs/save-states.md#cartridge-clocks).

**Save states and battery saves are separate.** Loading an older snapshot preserves the host’s current battery RAM and real-time clock data. For exact checkpoint replay, use emulated time from the start and restore persistent data before loading machine state. [Tetris DX shows why this matters](docs/investigations/cgb-parity.md#tetris-dx-what-does-restore-include).

## What’s verified

On macOS ARM64, all 11 acceptance routes matched the pinned reference on every step for video, stereo audio, audio/video metadata and system RAM.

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

These results cover the recorded inputs, not every game, hardware revision or peripheral. The [gameplay suites](suites/gameplay/README.md) use private ROMs and recordings. See the [verification guide](PLAN.md#where-it-stands) for prerequisites and commands.

## Working on the core

- **Starting another emulator?** Follow the [porting guide](docs/porting.md) and copy the [blank handoff](docs/templates/PLAN.md) into the new repository.
- **Changing GB behavior?** Start with the [source and test map](docs/architecture.md), [timing model](docs/timing.md) and [trace workflow](PLAN.md#narrow-a-mismatch).
- **Planning a release?** The [roadmap](ROADMAP.md) separates demonstrated results from remaining checks.

See [v0.1 release preparation](RELEASE.md) for the original test cartridge,
export checks, RetroArch metadata and remaining distribution gates.

## License

[GPL-2.0-only](LICENSE), following Gambatte. See the [upstream notes](PLAN.md#upstream-gambatte) for provenance and attribution.
