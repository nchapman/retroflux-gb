# Retroflux GB roadmap

**L3 — integrated, working toward L4.** The native Rust core and libretro export are playable. DMG matches the frozen gameplay suite. Color does not. The next milestone is reproducible correctness, not another desktop speed record.

**v1.0 means a trustworthy replacement for the pinned Gambatte configuration within a reviewed scope.** It does not mean perfect hardware simulation. `v1` and `cgb-v1` are input suite versions, not releases. See [the handoff](PLAN.md) for setup and pins, [gameplay](suites/gameplay/README.md) for first differences, [timing](TIMING.md) for measurement methods and [the retrospective](retro.md) for lessons to carry into other ports.

## Milestones for this and future ports

| Level | Exit evidence | GB status |
| --- | --- | --- |
| L0 · Reference | Pin source, binary, options, storage and recorded inputs; prove deterministic replay. | Done for the selected configuration |
| L1 · Booting | Execute synthetic programs and boot representative software. | Done |
| L2 · Playable | Real games respond to input with video and audio. | Done |
| L3 · Integrated | Automate oracle probes, persistence and native/export comparisons. | Done; coverage is bounded |
| L4 · Equivalent | Match both full frozen gameplay suites on all agreed channels. | DMG matches; Color open |
| L5 · Production-ready | Close lifecycle, compatibility, target-device and release review gates below. | v1.0 finish line |

**Gambatte defines correctness; L5 is done.** Match the pinned emulator's deterministic guest-visible behavior, quirks included. When in doubt, read the pinned implementation and confirm with a trace. Choose our own architecture and optimizations. Host safety, save integrity and the SDK contract remain our responsibility. A faster run or a different hardware interpretation never waives a mismatch. Missing evidence is **blocked**, not passed.

## What we've demonstrated

Baseline: core `780b833`, sibling checkout `171b8ff`, macOS ARM64. These are measured results, not promises about other games or devices.

- **One machine:** safe Rust, no C++ runtime dependency, SDK and libretro export, deterministic input replay, instruction and bus traces, and versioned snapshots with separate persistent storage. No title-specific execution shortcuts.
- **Integration:** `mise run verify` now runs four gates: project checks, three generated 300-step comparisons against Gambatte, the 15-game smoke sample and end-to-end export/persistence checks. The two full gameplay runs remain separate and required for L4.
- **Gameplay:** DMG 6/6 exact over 18,848 frames. Color 0/5 exact on routes totaling 18,944 inputs. Combined comparisons stop at the first difference; they do not establish agreement on the remainder.
- **Lifecycle:** Color cold battery transfer 5/5, state replay 4/5, reset 2/5 demonstrated. Three prefixes differed before reset, so their post-reset behavior is unknown.
- **Throughput:** paired release means (port vs reference, µs/frame) were 55.78 vs 63.28 on an earlier DMG build and 64.56 vs 66.58 on Color at `780b833`. Color p95 was worse (132.71 vs 101.62), and output differed. Neither result measures handheld pacing.

## Release checklist, in priority order

### P0 · Establish equivalence and protect saves

- [x] [Reproduce Tetris DX's restore divergence](SPIKE.md). State-only replay fails at step 1,794 after restoring at 1,792; restoring checkpoint battery RAM too matches 60 steps. Neither smaller bus windows nor dot-by-dot LCD execution changed the frozen gameplay outputs.
- [x] Isolate the first changed battery read (`$AC06`) and reproduce the frame 1,794 difference with only `$AF80` newer. Cover host-owned RAM and replay with a [synthetic guest](tests/headless.rs).
- [x] Check that state-only restore preserves newer saves and that [full checkpoint replay](SPIKE.md#tetris-dx-what-does-restore-include) reproduces the original output.
- [x] [Trace Zelda DX's missing sample](SPIKE.md#zelda-dx-why-frame-2-has-one-fewer-sample) to STOP wake timing and the guest's LCD-off write. A longer fixed stall did not achieve parity.
- [x] [Trace Gambatte's STOP wake and Mario Golf's frame boundary](SPIKE.md#which-stop-behavior-should-we-trust).
- [ ] Match the oracle's interruptible wait, timer phase and wake timing in both directions. Resume across presentation and save/load, clear on reset, and rerun the probes and full suites.
- [ ] Resolve the Color first differences: Zelda DX (2, audio count), Mario Golf (3, audio and WRAM), Mario Deluxe (9, audio), Pokémon Pinball (194, WRAM), Tetris DX (899, audio). Reduce each cause to a failing test before fixing it; replay beyond the first failure.
- [ ] From clean builds, rerun self-replays and both full locks from load through their endpoints. Require exact video, stereo samples and counts, AV metadata and physical WRAM. No tolerances, trimmed prefixes or dropped channels. Preserve all six DMG matches.
- [ ] Reduce each remaining difference to a Gambatte-backed regression test and preserve the last matching revision, inputs and channels.

### P1 · Exercise real sessions and broaden coverage

- [ ] Test reset, repeated capture/restore and long sessions on both models. Check native/export cross-restore, rejection without mutation, and preservation of newer battery data. Test fresh-process disk saves, RTC progression and in-game resume separately from cold RAM transfer.
- [ ] Keep four fast routes (two per model) for iteration and all eleven frozen routes for acceptance. Add a separate reviewed set targeting 25–50 games across engines, mappers, model selection, speed changes, raster effects, sound and saves. Record reached events, not just player goals.
- [ ] Smoke-test the available lawful collection for loading, hangs, crashes and blank output. Publish counts by model and mapper, including unsupported and blocked cases. Run longer sessions on 5–10 representative games. Resolve critical in-scope failures; classify the rest. Keep ROMs, saves, movies and reports private.

### P2 · Qualify the release

- [ ] Repeat paired release benchmarks after correctness fixes. Report frame-weighted means, tail latency and slow windows, especially Mario Golf. Agree on the weakest supported device and pacing, audio and power budgets **before** testing. Demonstrate sustained full-speed playback there without host-induced slowdown. A desktop average alone cannot pass this gate.
- [ ] Review the supported model, mapper, peripheral, firmware and option inventory. Independently review architecture, correctness, exclusions, licenses and notices. Reproduce gates from a clean checkout, record hashes and results, then tag `v1.0.0` and retain the acceptance locks for maintenance.

## Scope boundary

Proposed exclusions for review: link play, printer, infrared, Super Game Boy hardware, boot firmware execution, obscure unsupported mappers, every hardware revision, analog quirks, every optional Gambatte configuration and Gambatte binary state compatibility. Revisit an exclusion if it blocks an agreed use case. Winning every benchmark is not required.

Other ports can start now. Reuse the [handoff template](retro.md#handoff-template), not the Game Boy's clock assumptions or its specific exclusions.
