# Native SDK benchmarks

Compare a **trusted local commit** (A) with the current worktree, including uncommitted code (B). From the repository root:

```sh
mise run bench:compare -- HEAD
mise run bench:compare -- HEAD~1 --pairs 6 --windows
mise run lab:workload -- --case tetris | mise run bench:compare -- HEAD --workload
```

The task runs `python3 tools/bench_compare.py <git-ref>` (Python 3, Git, tar and the project Rust toolchain). By default it uses four generated cartridges and no game files.

For [frozen suite timings](../suites/gameplay/README.md), use
`mise run lab -- suite bench --suite v1`. Lab owns selection, pins and
verification. It measures the libretro export, **not** the native SDK.

For native timings, pipe a [verified Lab workload](https://github.com/nchapman/retroflux/blob/e80aacb/docs/projects.md#export-inputs-for-a-native-benchmark) directly to the harness.
The JSON contains **private absolute paths**. Don't log or commit it.

```sh
mise run lab:workload | mise run bench -- --workload
mise run lab:workload -- --group compatibility --fast | mise run bench -- --workload
```

Lab selects frozen cases (default: acceptance) and verifies the pins, lock,
recordings and cartridge bytes without loading cores. Live RTC cases are
ineligible. Each trial reopens the selected ZIP member or raw cartridge and
recording, rechecks identities and frame count, and runs the default SDK
configuration. Non-default candidate options are rejected. Paired runs reuse
the same JSON bytes. Both revisions must provide the harness dependencies,
including Serde, serde_json and `retroflux_trace::recording`.

The runner exports the commit with `git archive`, uses **today's `examples/bench.rs` on both sides**, and builds both with `cargo build --locked --release` in separate temporary target directories. It doesn't switch branches, add worktrees, stage files or patch the checkout. Use revisions compatible with the current harness; each uses its own manifest and lockfile. Cargo may fetch missing dependencies and execute build scripts. Keep the machine idle and sources unchanged during a run. Record the printed base hash, worktree changes, toolchain, hardware, suite and options when sharing results.

## Reading the comparison

- Four pairs by default, alternating AB, BA, AB, BA. Each process measures each workload once. Synthetic runs warm up for 12 frames and time 120. Gameplay measures every recorded frame from power-on. SDK frame execution includes host audio/video recording, not loading, input preparation or hashing.
- The runner fails without a timing report if workload IDs, frame counts or full BLAKE3 digests differ **anywhere** across builds or repeats. The digest covers final captured state, the last video frame and all recorded stereo samples. This is not frame-by-frame parity verification.
- Base and current are median microseconds per frame. Delta is the median of each pair's `(current / base - 1)` as a percentage, so **negative is faster**. It need not equal the change between the two displayed medians. The weighted total sums elapsed times within each run and divides by total timed frames, not the number of games. Repeat noisy findings before drawing conclusions.
- `--windows` also shows the median across trials of each run's slowest complete, non-overlapping 30-frame block, in microseconds per frame. A partial final block counts only toward throughput. Window timing adds clock reads and splits SDK calls; compare like modes. This measures sustained slowdowns, not worst single-frame latency.

For a standalone median of five runs, use `mise run bench` (synthetic), `mise run bench -- game.gb game.gbc` (uncompressed, no input) or the `--workload` pipeline above. Run benchmark tests with `python3 -B tools/test_bench_compare.py`.
