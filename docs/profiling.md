# Native frame profiling

Profile an existing frozen route from a trusted checkout. This measures the
native SDK, not libretro or Gambatte. It neither records inputs nor replaces
[parity verification](../suites/gameplay/README.md) or the [release benchmark](benchmarks.md).

```sh
mise run profile -- --suite v1 --case tetris --first 300 --frames 120 --output target/profiles/tetris
mise run profile -- --suite cgb-v1 --output target/profiles/color
```

The task runs the pinned Lab’s `profile capture` with the GB positional
protocol and the same verified workload and model checks as `mise run bench`.
Without a selector, it captures the acceptance group. `--first` is
one-based and `--frames` defaults to the rest of each recording. It starts each
pass at power-on and steps the earlier inputs outside the measured window.
Use `--trials` to change the number of timing trials (default three). If a
capture exceeds Lab's 32 MiB limit, select fewer routes, frames or trials.

Timing measures SDK steps with counting audio/video sinks in a normal release
build. A separate release build uses `--features profile`, which enables the
existing `stats` instrumentation and observes per-step work. No profiling
storage or updates are compiled into normal builds; the existing CPU instruction
count and dot clock are unchanged. The task checks the SDK benchmark's full
replay digest across passes, including A/V, final state and persistent bytes.
The capture uses the benchmark runner for this digest and discards its internal
timings. Only the separate window timings from the uninstrumented build enter
the capture.

## Read the capture offline

Use a new, private `--output` **directory**. Lab writes `capture.json`,
`report.json`, `report.md` and `index.html` there. Open the HTML locally or
query the capture offline. Even without local paths, reports identify routes.
For paired timings, add `--base HEAD` (or another trusted compatible commit;
both revisions execute native code). For stacks on one `--case`, add `--sample`
with macOS `sample` or Linux `perf`; increase `--repeat` for short windows.

```sh
mise run lab -- profile breakdown --input target/profiles/tetris/capture.json --counter dist.bus.early_barrier.lcd_poll
```

## What is counted

| Series | Meaning |
| --- | --- |
| `machine.dots`, `cpu.instructions`, `cpu.halted_dots` | Actual base dots, executed instructions (including HALT/STOP instructions, not their waits or interrupt entry), and base dots spent in HALT or speed-switch waits. |
| `bus.synchronizations`, `bus.dma_steps`, `bus.stall_spans` | Nonempty catch-ups; non-stall steps with DMA pending/active; explicit VRAM DMA stall spans. |
| `bus.closed_windows`, `bus.deadlines` | Catch-ups after invalidation or at a prediction. |
| `dist.bus.early_barrier.lcd_poll`, `dist.bus.early_barrier.other` | Each CPU access barrier before the predicted deadline belongs to one bucket: STAT/LY reads or all other accesses. Excludes deadline catch-ups and host-forced settlement. Zero buckets are retained. |
| `dma.oam_bytes`, `dma.vram_blocks`, `timer.request_spans` | OAM DMA bytes, 16-byte CGB DMA blocks processed (even if VRAM rejects the writes), and catch-up spans with a timer request, not a count of reloads or serviced interrupts. |
| `ppu.fast_tiles`, `ppu.detailed_pixels` | Existing LCD work estimates: batched tile operations and pixels counted on detailed paths (including the trailing partial tile of a reconstructed line). A tile operation can emit fewer than eight pixels, so do not sum these as a pixel census. |
| `ppu.detailed_dots`, `ppu.pixels_after_sprite_start` | Dots stepped individually, including stalls and non-visible transitions; counted detailed pixels emitted after the first sprite fetch started on the line. |
| `apu.flushes`, `apu.spans`, `apu.mix_changes` | Nonempty live APU catch-ups, constant-input mixer spans, and spans with a changed stereo resampler input. |

These are work counts, not time shares. A duplicated presentation may have no
new guest work, and one SDK step can cover more or less than a full LCD scan.
See the [SDK profiling guide](https://github.com/nchapman/retroflux/blob/b6e28c7e5c8a34e2c0f70a4aa0071c7bad9da032/docs/profiling.md)
for interpretation and Lab's capture format.
