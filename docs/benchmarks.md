# Native SDK benchmarks

Compare a **trusted local commit** (A) with the current worktree, including uncommitted code (B). From the repository root:

```sh
mise run bench:compare -- HEAD
mise run bench:compare -- HEAD~1 --pairs 6 --windows
mise run bench:compare -- HEAD --replay tetris "$zip" "$recording" "$checksum"
```

The task runs `python3 tools/bench_compare.py <git-ref>` (Python 3, Git, tar and the project Rust toolchain). By default it uses four generated cartridges and no game files.

For [frozen suite timings](../suites/gameplay/README.md), use
`mise run lab -- suite bench --suite v1`. Lab owns selection, pins and
verification. It measures the libretro export, **not** the native SDK.

For an explicit native workload, supply an ID, cartridge ZIP, recording
(`.rfm` or `.rfr`) and the expected logical BLAKE3 checksum from the trusted
input. Repeat `--replay` for additional routes. The Rust harness checks
cartridge identity and checksum, but does **not** check a suite lock.
Lab doesn't yet [export verified native workloads](https://github.com/nchapman/retroflux/issues/14).
Both builds need the `retroflux_trace::recording` API.

The runner exports the commit with `git archive`, uses **today's `examples/bench.rs` on both sides**, and builds both with `cargo build --locked --release` in separate temporary target directories. It doesn't switch branches, add worktrees, stage files or patch the checkout. Use revisions compatible with the current harness; each uses its own manifest and lockfile. Cargo may fetch missing dependencies and execute build scripts. Keep the machine idle and sources unchanged during a run. Record the printed base hash, worktree changes, toolchain, hardware, suite and options when sharing results.

## Reading the comparison

- Four pairs by default, alternating AB, BA, AB, BA. Each process measures each workload once. Synthetic runs warm up for 12 frames and time 120. Gameplay measures every recorded frame from power-on. SDK frame execution includes host audio/video recording, not loading, input preparation or hashing.
- The runner fails without a timing report if workload IDs, frame counts or full BLAKE3 digests differ **anywhere** across builds or repeats. The digest covers final captured state, the last video frame and all recorded stereo samples. This is not frame-by-frame parity verification.
- Base and current are median microseconds per frame. Delta is the median of each pair's `(current / base - 1)` as a percentage, so **negative is faster**. It need not equal the change between the two displayed medians. The weighted total sums elapsed times within each run and divides by total timed frames, not the number of games. Repeat noisy findings before drawing conclusions.
- `--windows` also shows the median across trials of each run's slowest complete, non-overlapping 30-frame block, in microseconds per frame. A partial final block counts only toward throughput. Window timing adds clock reads and splits SDK calls; compare like modes. This measures sustained slowdowns, not worst single-frame latency.

For a standalone median of five runs, use `mise run bench` (synthetic), `mise run bench -- game.gb game.gbc` (uncompressed, no input) or `mise run bench -- --replay tetris "$zip" "$recording" "$checksum"`. Run benchmark tests with `python3 -B tools/test_bench_compare.py`.
