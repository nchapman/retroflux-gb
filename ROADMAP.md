# Retroflux GB roadmap

**L4 is met for the expanded acceptance group.** All 200 routes in `shared-gb` and `shared-gbc` match on all four channels, after fixing [12 differences](docs/investigations/cgb-parity.md#twelve-shared-route-differences). The original 11 routes match Gambatte across 37,792 steps. The next milestone is L5: show that the core holds up across more games, longer sessions and the weakest supported handheld.

**v1.0 means a trustworthy replacement for the pinned Gambatte configuration within a reviewed scope.** It does not mean perfect hardware simulation. `v1`, `cgb-v1`, `v2` and `cgb-v2` are private suite names, not releases. See [the handoff](PLAN.md) for setup and pins, [gameplay history](suites/gameplay/history.md) for first differences, [timing](docs/timing.md) for measurement methods and [the retrospective](docs/porting.md) for lessons to carry into other ports.

## Next steps when accuracy work resumes

**Paused at L4.** [Register coverage](docs/registers.md) is available for
all 11 acceptance and 48 compatibility routes. The five CGB acceptance
routes wrote HDMA control (`$FF55`) 8,979 times without reading it. The
compatibility routes read it over 1.7 million times.

- Start with an original CGB probe that reads `$FF55` during and after a
  transfer. Check the destination bytes separately against pinned Gambatte:
  control writes alone don't establish completion.
- Keep the [two live-clock differences](docs/investigations/library-sweep.md#remaining-clock-differences)
  separate until both cores can share a controlled time source.

## Milestones for this and future ports

| Level | Exit evidence | GB status |
| --- | --- | --- |
| L0 · Reference | Pin source, binary, options, storage and recorded inputs; prove deterministic replay. | Done for the selected configuration |
| L1 · Booting | Execute synthetic programs and boot representative software. | Done |
| L2 · Playable | Real games respond to input with video and audio. | Done |
| L3 · Integrated | Automate oracle probes, persistence and native/export comparisons. | Done; coverage is bounded |
| L4 · Equivalent | Match video, audio and AV metadata on all four acceptance suites, plus WRAM on the original two. | Done for the original 11; 200 more required |
| L5 · Production-ready | Close lifecycle, compatibility, target-device and release review gates below. | v1.0 finish line |

**Gambatte defines guest-visible correctness.** Match the pinned emulator's deterministic guest-visible behavior, quirks included. When in doubt, read the pinned implementation and confirm with a trace. Choose our own architecture and optimizations. Host safety, save integrity and the SDK contract remain our responsibility. A faster run or a different hardware interpretation never waives a mismatch. Missing evidence is **blocked**, not passed.

## What we've demonstrated

The [acceptance results](PLAN.md#where-it-stands) are from macOS ARM64. They establish agreement on these inputs, not compatibility with every game or device.

| Check | Result | What it establishes |
| --- | --- | --- |
| DMG gameplay (`v1`) | 6/6 routes | 18,848 steps match on video, stereo samples and counts, AV metadata and physical WRAM |
| Color gameplay (`cgb-v1`) | 5/5 routes | 18,944 steps match on the same four channels |
| Reset | 11/11 routes | Both cores match for 60 steps after reset |
| Full checkpoint replay | 11/11 routes | The port reproduces 60 steps of video, audio, AV metadata, WRAM and VRAM with checkpoint storage restored |
| Cold battery transfer | 6 passed, 5 skipped | All six games with battery RAM transferred changed bytes to a fresh worker |
| Save ownership | 6 passed, 5 skipped | All battery-backed routes preserved newer saves across state-only restore |

Five routes have no persistent storage. Four of the six battery-backed routes left saves unchanged around the midpoint. [Save-change discovery](suites/gameplay/README.md#lifecycle-coverage) exercises them separately. [Tetris DX](docs/investigations/cgb-parity.md#tetris-dx-what-does-restore-include) still produces different video at step 1,794 if the host supplies newer battery data. Reproducing the old output requires the old data; loading machine state must not silently rewind saves.

The original frozen runs used GB `0f7e039` and Retroflux Lab `7cfdf34`. Memory comparisons and save discovery first used Lab `7025ff9`; the [project suites](retroflux.toml) now use the [Lab launcher](tools/lab.sh) at the [workspace SDK revision](Cargo.toml). After the [Git dependency switch](Cargo.toml) at `f364178`, the standalone build and all four `mise run verify` gates passed: project checks, generated Gambatte comparisons, the 15-game smoke sample and native/export integration. `verify` now also requires frozen gameplay. Transitions still run separately.

## Release checklist, in priority order

### P0 · Preserve the matching baseline

- [x] Match [CGB speed-switch timing](docs/investigations/cgb-parity.md#resumable-switch-results), including waits that cross presentation and save/load boundaries.
- [x] Resolve all five [original Color differences](suites/gameplay/history.md#cgb-baseline) and replay both acceptance suites to their endpoints without relaxing comparisons.
- [x] Separate save ownership from deterministic checkpoint replay. Cover the difference with a [synthetic guest](tests/headless.rs) and frozen gameplay.
- [ ] Reproduce the baseline from a clean checkout with Git-pinned dependencies. Run `mise run release:check` for project verification and Lab acceptance, transition and save gates. Record revisions, hashes, results and skips.
- [x] Automate the ROM-free `mise run check` in [Linux CI](.github/workflows/ci.yml). Keep private inputs out of CI and the repository.

### P1 · Broaden compatibility and exercise real sessions

- [x] [Smoke-test the collection](docs/investigations/library-sweep.md): 1,974 native passes at baseline, five unsupported images and no blocked inputs. Matching Gambatte now leaves [two MBC2 images blank](docs/investigations/library-sweep.md#native-liveness-tradeoff). Keep ROMs, saves, movies and individual reports private.
- [x] Reduce the [221 no-input boot differences](docs/investigations/library-sweep.md#follow-up-after-emulator-fixes) to two MBC3 seconds reads. All 1,974 supported images match video, audio and AV metadata; 1,972 also match WRAM.
- [x] Use [real time](docs/save-states.md#cartridge-clocks) by default for MBC3 and HuC3 playback. Keep dot-based time for explicit deterministic replay and raw execution.
- [ ] Recheck the [two historical clock differences](docs/investigations/library-sweep.md#remaining-clock-differences) when the reference and port can share a controlled time source. Keep strict comparisons and deterministic emulated clocks.
- [x] Acquire and review [50 recordings](suites/gameplay/history.md#selection-of-the-50-recordings). Freeze 19 DMG and 29 Color routes for compatibility checks. Keep Gold and Crystal as live RTC diagnostics because the reference observations changed.
- [ ] Triage the [compatibility results](suites/gameplay/results.md) and review coverage across engines, mappers, model selection, speed changes, raster effects, sound and saves before considering promotion. Keep the original v1 locks intact.
- [x] Resolve the [reduced source-audit differences](docs/investigations/library-sweep.md#source-audit-reduced-probes) in DMA, serial, HuC3 and CGB mode handling.
- [ ] Probe DMG palette behavior after KEY0 writes and continue [HDMA edge-case checks](docs/architecture.md#step-boundaries-and-interrupts) against pinned Gambatte. For each confirmed mismatch, preserve the last matching inputs and revision, add a failing regression test, then rerun the affected cases and all acceptance locks after the fix.
- [ ] Run longer sessions on 5–10 representative games across both models. Exercise repeated reset and capture/restore at multiple checkpoints, native/export cross-restore, rejection without mutation and preservation of newer saves.
- [x] Verify emulated MBC3 minute rollover, RTC ownership and checkpoint continuation in the native core and export with a [generated guest](libretro/tests/parity.rs).
- [ ] Test fresh-process disk saves, interrupted writes and in-game resume with GB content. Verify clock-sensitive routes only with documented clock control on both sides.

### P2 · Qualify the release

- [x] Repeat [paired release benchmarks](docs/timing.md#paired-release-results-after-real-time-clocks) on matching outputs. Report frame-weighted means, tail latency and slow windows, especially Mario Golf. Desktop timings do not establish handheld performance.
- [ ] Choose the weakest supported device and set pacing, audio and power budgets **before** testing. Demonstrate sustained full-speed playback there without host-induced slowdown.
- [ ] Finalize the supported models, mappers, peripherals, firmware and options. Independently review architecture, correctness, exclusions, licenses and notices.
- [ ] Reproduce the release gates from a clean checkout, record hashes and results, retain the acceptance locks and tag `v1.0.0`.

## Scope boundary

Proposed exclusions for review: link play, printer, infrared, Super Game Boy hardware, boot firmware execution, obscure unsupported mappers, every hardware revision, analog quirks, every optional Gambatte configuration and Gambatte binary state compatibility. Revisit an exclusion if it blocks an agreed use case. Winning every benchmark is not required.

Other ports can start now. Reuse the [handoff template](docs/templates/PLAN.md), not the Game Boy's clock assumptions or its specific exclusions.
