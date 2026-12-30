# Native SDK benchmarks

Compare a **trusted local commit** (A) with the current worktree, including uncommitted code (B). From the repository root:

```sh
mise run bench:compare -- HEAD
mise run bench:compare -- HEAD~1 --pairs 6 --windows
mise run lab:workload -- --suite v1 --case tetris | mise run bench:compare -- HEAD --workload
```

The task runs the pinned Lab’s `bench-compare` with `--source examples/support/workload.rs --weighted` (Python 3.9+, Git, tar and the project Rust toolchain). By default it uses five generated cartridges and no game files. Only the default JSON run includes `DMG CPU CB arithmetic`, which rotates and swaps register values between arithmetic operations and writes the results to WRAM. The optional synthetic modes retain the original four probes.

For [frozen suite timings](../suites/gameplay/README.md), use
`mise run lab -- suite bench --suite v1`. Lab owns selection, pins and
verification. It measures the libretro export, **not** the native SDK.

For native timings, pipe a [verified Lab workload](https://github.com/nchapman/retroflux/blob/b6e28c7e5c8a34e2c0f70a4aa0071c7bad9da032/docs/projects.md#export-inputs-for-a-native-benchmark) directly to the harness.
The JSON contains **private absolute paths**. Don't log or commit it.

```sh
mise run lab:workload | mise run bench -- --workload
mise run lab:workload -- --group compatibility --fast | mise run bench -- --workload
```

Lab selects frozen cases (default: acceptance) and verifies the pins, lock,
recordings and cartridge bytes without loading cores. Live RTC cases are
ineligible. Each trial reopens the named ZIP, 7z or `.zst` member or raw cartridge and
recording, rechecks identities and frame count, and runs the default SDK
configuration. The suites' two raw-color options are ignored because they only recolor finished frames; other candidate options are rejected. Paired runs reuse
the same JSON bytes. Both revisions must provide the harness dependencies,
including the shared `retroflux_test_host::bench` and `workload` APIs. Use a
base whose root package has a direct `retroflux-archive` dev-dependency for `read_archive_member_exact`. The loader used by the
separate libretro parity tests doesn't make that crate available to the
benchmark or profiler. Older loader-only manifests cannot build these harnesses.

The runner exports the commit with `git archive`, uses **today's `examples/bench.rs` and `examples/support/workload.rs` on both sides**, and builds both with `cargo build --locked --release` in separate temporary target directories. It doesn't switch branches, add worktrees, stage files or patch the checkout. Use revisions compatible with the current harness; each uses its own manifest and lockfile. Cargo may fetch missing dependencies and execute build scripts. Keep the machine idle and sources unchanged during a run. Record the printed base hash, worktree changes, toolchain, hardware, suite and options when sharing results.

## Reading the comparison

- Four pairs by default, alternating AB, BA, AB, BA. Each process measures each workload once. Synthetic runs warm up for 12 frames and time 120. Gameplay measures every recorded frame from power-on. The shared harness times each SDK step including A/V counting sinks, not loading, input preparation or hashing. It reports p50/p95/p99 and the slowest overlapping 60-step window (or the full shorter run), with a one-based start.
- The runner fails without a timing report if workload IDs, frame counts or full BLAKE3 digests differ **anywhere** across builds or repeats. A second fresh replay hashes every visible video submission, repeat and audio batch, AV settings, final state and persistent bytes. This is not frame-by-frame parity verification.
- Base and current are median microseconds per frame. Delta is the median of each pair's `(current / base - 1)` as a percentage, so **negative is faster**. It need not equal the change between the two displayed medians. The weighted total sums elapsed times within each run and divides by total timed frames, not the number of games. Repeat noisy findings before drawing conclusions.
- `--windows` also shows the median across trials of each run's slowest complete, non-overlapping 30-frame block, in microseconds per frame. A partial final block counts only toward throughput. These legacy blocks use a separate fresh session, outside the shared SDK measurement. This measures sustained slowdowns, not worst single-frame latency.

`mise run bench` emits one JSON line per synthetic probe. Use `mise run bench -- game.gb game.gbc` for raw local files (neutral input, numbered labels). Put `--median` first for five trials with checked digests, or `--trial` / `--trial-windows` for legacy TSV consumers. The comparison driver also supports `--base REV`, `--json`, `--timeout SECONDS` and `--workload FILE` or `--workload -` (stdin). Its `weighted` totals sum each trial before computing medians. Run benchmark tests with `cargo test --locked --example bench`.
