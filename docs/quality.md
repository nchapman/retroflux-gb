# Checking a port

Start with the cheapest check that can disprove your change. A green build, matching output on a recorded route and acceptable speed on a handheld answer different questions.

## Audio qualification

- **Hardware fidelity.** APU writes run on the two-dot clock. Compare the deferred path against single ticks in `src/apu/differential.rs`; this is not a measurement of a physical DAC. Independent hardware captures are still needed.
- **Signal integrity.** `src/apu/tests.rs` checks routing, cadence and the next stereo pairs after a mid-phase restore. `src/apu/sinc.rs` also checks feedback at clipping. Keep the pending sinc tail and the fractional clock.
- **Playback quality.** Capture the 32,768 Hz guest output before host conversion. Check queue depth, underruns, drops and latency separately on desktop and handheld. Level-matched listening during pause, resume and rate changes is still needed.

For an output-preserving change require identical sample counts, PCM digests
and restored output, and no new steady-state allocations. The historical
[paired calibration](https://github.com/nchapman/retroflux/blob/c3f47c0b7dec7b9ec516ce0c4f8c6b4bda75ba4e/docs/dsp.md#post-review-calibration)
measured 58,729 ns p95 per synthetic frame on `CGB busy 2x`.
Use that result as a reference, not a portable time limit. Recalibrate with
identical builds on the test host, then alternate base and candidate.
Investigate repeatable slowdowns outside the same-build noise on each
workload. Record intentional sound changes against a separate audio baseline.

## Without game files

From the repository root, review [mise.toml](../mise.toml), then run `mise trust`, `mise install` and `mise run doctor`. The ordinary check needs the pinned Rust toolchain with Clippy and rustfmt, Python 3.11+ for the tool tests and access to the locked Cargo dependencies on first build. On Ubuntu install `pkg-config libasound2-dev libudev-dev` for host dependencies.

| Command | Evidence |
| --- | --- |
| `mise run doctor:public` | Install the pinned Lab on first use and validate public plans and pins without core paths, private inputs or a candidate build. |
| `mise run check` | Formatting, [required lints](linting.md), public Rustdoc, workspace build and tests, tool tests and feature-enabled native tests. Ignored integration tests do **not** run. |
| `mise run coverage` | Require at least 90% total native line coverage from library and integration tests with all features. Install `cargo-llvm-cov` and `rustup component add llvm-tools-preview` first. Inline test code contributes to totals; inspect uncovered branches rather than using the percentage as a parity score. |
| `mise run audit` | [Dependency review](dependencies.md), including license exceptions. Needs Python 3.11+, cargo-deny and advisory data. |
| `mise run bench:compare -- HEAD` | [Paired timings](benchmarks.md) against a trusted revision, with full digest checks. Use an idle machine. |

[Linux CI](../.github/workflows/ci.yml) installs Lab at the Cargo pin and runs `doctor --public` (public plans and pin structure), the ordinary check, [export conformance](../RELEASE.md#check-the-actual-export), a release build and coverage on pushes and pull requests. It needs neither a sibling checkout nor private files. A workflow change can be linted locally with `actionlint`. The generated [snapshot tests](save-states.md) and device differential tests run without a reference binary; they are not independent hardware validation.

## Inspect existing gameplay

With private suites installed, [register coverage](registers.md) reports which
CPU register values the native candidate encountered. It does not contribute
to the Rust line coverage gate or replace reference replay.

## Historical SM83 toolkit comparison

At GB `5c29383` with SDK and Lab `a13f4ae`, both stock and toolkit
exports matched all 59 frozen routes (289,663 frames), acceptance transitions
and saves. The toolkit also matched three 300-frame Gambatte probes.

On Apple M4 Max, Rust 1.99.0, six alternating release `bench --workload`
pairs per route gave a median elapsed-time change of −0.54% on 11 acceptance
routes and −0.75% on 48 compatibility routes. Take the median of toolkit
versus stock percentage changes for each route first. All digests matched;
55 routes were faster and the slowest change was +1.22%. This is not a fresh
holdout. Over 40 synthetic pairs the DMG and double-speed CGB busy loops
still cost +2.15% and +2.93% respectively. The single-path migration supersedes this pilot.

## Local release rehearsal

1. On Apple silicon, provision the [pinned oracle and Retroflux tools](../PLAN.md#pin-the-experiment), the [15-game sample](../PLAN.md#regression-gates) and [both private acceptance locks](../suites/gameplay/setup.md). Build the release CLI at the Cargo pin (`b6e28c7`) and run `mise run doctor:public` to provision Lab. Use `RETROFLUX_CLI` and `RETROFLUX_LAB` only for trusted executables at that revision.
2. Run `mise run doctor -- --release`. The preflight checks tool availability, public plans and sample paths. It does not establish binary provenance, verify every movie or run the emulator. Ordinary `doctor` treats release prerequisites as optional.
3. Run `mise run release:check`. This builds the candidate export for `doctor --group acceptance`, then runs the audit, `verify` (including `check`, generated probes, smoke and export/CLI checks), coverage, then full playback, transitions and save ownership for each acceptance lock. It stops on failure. It never tags or publishes. Keep the console log private: it can include local paths and game names.
4. For release evidence use a fresh, clean checkout. Record the revision, toolchain, binary and lock hashes, results, first differences and skips. A dirty run is a rehearsal. Independently review [remaining release criteria](../ROADMAP.md#release-checklist-in-priority-order), including device measurements, scope, license notices and [state compatibility](save-states.md). Passing the script does not qualify a release on its own.

Use a private, trusted `XDG_CACHE_HOME` or home directory. Like Cargo, the launcher trusts executables already installed there. Never restore its cache from an untrusted source.

`mise run verify:full` runs just the acceptance doctor, verification, transition and save checks, not the other release gates.

The [compatibility, TAS and RTC runs](../suites/gameplay/README.md) are separate diagnostics, not release prerequisites. They use the same Lab executable. `mise run lab -- doctor` checks all project paths and pins without loading cores.

For another port, keep the public checks runnable from a clone, replace the guest programs and device invariants, and pin the reference configuration and private inputs separately. Never regenerate a failing lock to make a comparison pass.
