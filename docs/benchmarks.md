# Native SDK benchmarks

Compare a **trusted local commit** (A) with the current worktree, including uncommitted code (B). From the repository root:

```sh
mise run bench:compare -- HEAD
mise run bench:compare -- HEAD~1 --pairs 6 --windows
GB_SUITE=v1 mise run bench:compare -- HEAD
GB_SUITE=cgb-v2 mise run bench:compare -- HEAD --windows
```

The task runs `python3 tools/bench_compare.py <git-ref>` (Python 3, Git, tar and the project Rust toolchain). The default uses four generated cartridges, no game files. For [reviewed private gameplay](../suites/gameplay/README.md), set `GB_SUITE` to `v1` or `cgb-v1` (acceptance), or `v2` or `cgb-v2` (compatibility). Both benchmark commands use `.retroflux/gameplay/$GB_SUITE` and check the public plan and private lock with `shasum` before replay. No reference emulator is needed.

The pinned Rust harness reads v1 `.rfm` movies directly. For v2, the [recording Lab](../suites/gameplay/setup.md#choose-a-lab-build) only converts **to** `.rfr`. The runner uses `recording verify` and `recording inspect --json` to reconstruct temporary `.rfm` copies before timing, preserving all four controllers and analog axes. The harness checks each input against the locked logical checksum and cartridge. The runner removes the copies on exit without changing the private suite.

The runner exports the commit with `git archive`, uses **today's `examples/bench.rs` on both sides**, and builds both with `cargo build --locked --release` in separate temporary target directories. It doesn't switch branches, add worktrees, stage files or patch the checkout. Use revisions compatible with the current harness; each uses its own manifest and lockfile. Cargo may fetch missing dependencies and execute build scripts. Keep the machine idle and sources unchanged during a run. Record the printed base hash, worktree changes, toolchain, hardware, suite and options when sharing results.

## Reading the comparison

- Four pairs by default, alternating AB, BA, AB, BA. Each process measures each workload once. Synthetic runs warm up for 12 frames and time 120. Gameplay measures every recorded frame from power-on. SDK frame execution includes host audio/video recording, not loading, input preparation or hashing.
- The runner fails without a timing report if workload IDs, frame counts or full BLAKE3 digests differ **anywhere** across builds or repeats. The digest covers final captured state, the last video frame and all recorded stereo samples. This is not frame-by-frame parity verification.
- Base and current are median microseconds per frame. Delta is the median of each pair's `(current / base - 1)` as a percentage, so **negative is faster**. It need not equal the change between the two displayed medians. The weighted total sums elapsed times within each run and divides by total timed frames, not the number of games. Repeat noisy findings before drawing conclusions.
- `--windows` also shows the median across trials of each run's slowest complete, non-overlapping 30-frame block, in microseconds per frame. A partial final block counts only toward throughput. Window timing adds clock reads and splits SDK calls; compare like modes. This measures sustained slowdowns, not worst single-frame latency.

For a standalone median of five runs, use `mise run bench` (synthetic), `mise run bench -- game.gb game.gbc` (uncompressed, no input) or `GB_SUITE=v2 mise run bench:gameplay` (defaults to `v1` when unset). Run benchmark tests with `python3 -B tools/test_bench_compare.py`.
