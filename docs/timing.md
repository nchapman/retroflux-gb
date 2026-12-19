# How the Game Boy advances time

A component can defer work until another component could observe its result.
The observable result includes **when** it happened. A fast path must leave the
same state as detailed execution, even in the middle of a line or a transfer.
There is no accuracy switch. Playback runs [CPU instructions](../src/cpu/mod.rs)
in a loop; [movie tracing](../src/machine.rs) advances one unit at a time so it
can record each event. Both must agree on guest time and presentation.
See the [retrospective](porting.md) for how to apply this rule to another port.

## One timeline, two kinds of deadline

[`Bus::dots`](../src/bus.rs) counts base-clock dots (4,194,304 per second).
An SM83 machine cycle is four CPU T-cycles: four dots normally or two in
CGB double speed. The bus settles pending work at the old rate before STOP
changes it. CPU-side devices keep their own sub-cycle phases; e.g. a timer
edge can fall between dots in double speed. We round **up** only to find the
first CPU observation, not to update the timer itself.

- **Machine deadlines** bound how far the CPU can run without synchronizing.
  [`Window`](../src/bus/timing.rs) caches just the earliest possible interaction:
  timer reload, serial completion, LCD edge, DMA step or presentation. There
  are few sources, so recompute the minimum from the devices instead of
  maintaining a queue of callbacks. A prediction may be early, never late.
  Reaching it doesn't imply an interrupt: the device decides what happened.
- **Device deadlines** need not stop the CPU. A sound channel changing phase
  affects the mix, not instruction execution. A background tile fetch matters
  to the pixel pipeline, not the timer. Each device advances through those
  transitions locally when given a span of unobserved time.

The timer predicts overflow from the free-running CPU phase, selected bit and current
count, then adds four CPU ticks for reload. ROM fetches can proceed without
ticking TIMA. For DIV through TAC the bus settles **before** the access, then
charges its M-cycle. A read can sample zero and end with IF set. A TAC write can
cause a falling edge. As in Gambatte, a DIV write changes only the origin
of the displayed counter; it does not reset the TIMA clock.

A TIMA write during the zero interval cancels the reload. At the reload
boundary the write is lost; a TMA write there updates both registers. The
low half of the v8 timer word encodes idle as 0 and a pending reload as 1–4 ticks.
Code 5 records the collision boundary. The high half records the DIV origin;
old images have zero there, preserving their shared counter phase.

### LCD edges on DMG

Keep the renderer, the interrupt source and CPU readback separate. On a
regular unscrolled line without sprites or a window, the last OAM entry is
scanned at dot 80 and pixel zero reaches the mixer at dot 92. The HBlank
request is at dot 246. Mode 0 follows three dots later, so a CPU sampling
every four dots first sees the request at 248 and mode 0 at 252. Add fine
scroll and sprite stalls in **dots** before sampling. For example, SCX 0–2
still allow dispatch at 248, but a STAT poll at 252 sees mode 0 for SCX 0–3
and mode 3 for 4–7. An object at OAM X=167 delays the last pixel but not
the request, which Gambatte predicts at X=166.
The next OAM request is at dot 452, before mode 2 at the line boundary.
Keep the request and the readable mode distinct when comparing bus traces.

On DMG the window restart costs six dots. WX below seven starts the window
before visible pixel zero, during the first fetch or fine-scroll discard.
Clipping the hidden pixels does not add another delay. With WX 0–8 and
SCX 0–7, the first four-dot poll returning mode 0 falls at 256, 256, 260,
260, 260, 260, 264 and 264 respectively (one value per SCX). A vertical
scroll write on a tile push cannot redirect the already sampled map entry,
but it can still change the row used for subsequent tile data reads.

Normal-speed CGB polls also first see mode 0 at dot 252 for SCX 0–3,
even though the interrupt schedule is different. Gambatte samples STAT
using the VRAM access boundary. Include unrounded sprite stalls when
combining that boundary with window and fine-scroll delays. CGB still
fetches sprites when LCDC hides them. On line 153 only normal speed
reports one last M-cycle of mode 0 before the next scan.

The line clock starts at the **beginning** of the LCDC write. Renderer dots
start at the end of that write. For a CPU read, add the original write's
length and subtract the current M-cycle to sample the line clock. A KEY1
switch without an LCD restart can therefore move a STAT poll across a line
boundary. A clipped CGB window, like a DMG one, uses the hidden pixels as
part of the initial fetch rather than extending drawing by the clip width.

After a double-speed LCD enable, an unscrolled CGB line requests mode 0 at dot 250 and
HDMA at 251. A sprite starting at the last pixel delays the transfer but
not the mode-0 request. The next visible line's OAM request normally
arrives at dot 452, two dots before the coincidence interrupt. The
[CGB edge tests](../src/ppu/tests/cgb.rs) cover these distinctions.
Palette RAM has a separate access gate: a blocked write still advances
an auto-incrementing index.

[Bus-edge tests](../src/ppu/tests/timing.rs) also pin the distinct VRAM and OAM
read/write permissions around LCD enable. [Raster tests](../src/ppu/tests/raster.rs)
exercise writes between tile fetches: a change to SCX cannot retroactively
replace a latched map address or restart the left-edge discard, and a window
moved behind the output column misses the line.

## Names, units and ownership

An absolute timestamp such as `write_dot` or `Window::deadline` is a `u64`
on the base-dot timeline. A duration handed to a device is [`Dots` or
`CpuTicks`](../src/clock.rs). In particular, four CPU ticks are one M-cycle,
**not** always four dots. Only the divider/timer, serial port and CPU trace
receive CPU ticks from the bus. LCD and audio receive dots. Cartridge clocks also receive dots in raw execution and Emulated mode. By default, [SDK playback](save-states.md#cartridge-clocks) advances them from host seconds instead.
One APU tick is two dots at either CPU speed. `GameBoy::run_cycles` takes a
budget in dots despite its historical name.

Name a quantity for its hardware meaning and unit, not for a coincidental
value. For example, the window's WX offset, the fine-scroll mask and the
last pixel of a tile can all be seven. Changing one must not change the others.
Use register names for control bits and shared addresses. Literal addresses
in the memory map and independently measured expected values in tests are
useful; don't derive an expected edge from the prediction being tested.

The CPU requests an access, the [bus](../src/bus.rs) decides when it can happen,
and the device supplies the value. `Access::needs_barrier` answers only the
timing question. It doesn't grant access to locked memory.

| Observer | Clock and restrictions |
| --- | --- |
| CPU read/write | Charge one M-cycle, apply contention and device rules. |
| `GameBoy::peek` | Same CPU view at the current boundary, no clock advance. |
| `GameBoy::peek_raw` and OAM DMA source | Bypass CPU DMA contention, retain device locks, masks and bank selection. DMA also excludes CGB pages `$E0–FF` and DMG `$FE–FF`; DMG `$FF` supplies zero instead of `$FF`. |
| CGB VRAM DMA source | Further restrict source ranges; excluded addresses read as $FF. |
| Physical RAM export | Use backing storage, not a sweep of mapped CPU addresses. |

## Where ordering matters

1. [`GameBoy::advance_frame`](../src/machine.rs) delegates to `Cpu::run_until`
   until HALT, the blit deadline or the step limit. HALT
   advances to the earlier of the next interaction and the caller's limit,
   sampling requests after at least one M-cycle. DMA stalls run to completion.
   When a timer reload and an LCD edge become visible in one M-cycle,
   distinguish their order. At double speed, a mode-0 request on the
   penultimate dot precedes TIMA; one on the last dot follows it.
   A second request during DMA can remain
   pending after dispatch, even though both requests used the same IF bit.
   STOP waits up to 32,768 M-cycles (32,770 when entered at double
   speed), even without an armed speed switch. With KEY1 armed the wait
   uses the new speed. Only CGB adds a wake cycle on an enabled interrupt,
   including one already pending at entry. The reserved v8 header word
   holds the remaining M-cycles across presentations and restores.
2. Each CPU access charges an M-cycle. Plain ROM fetches, work/high RAM and
   internal cycles can run ahead inside the window. VRAM and OAM accesses
   synchronize; mapper writes and external RAM need a barrier for clocked
   cartridges. Joypad, audio and selected passive register accesses can avoid
   a global catch-up. STAT and LY polls can do so only if the read stays
   constant over **all** dots since the last synchronization.
   At the deadline the LCD, timer, serial and cartridge clocks catch up before
   OAM DMA copies a byte. During an instruction an armed HBlank DMA request
   waits until the last access completes, before interrupt arbitration. An
   overlapping HDMA5 read still sees the active transfer. Outside instruction
   execution the bus services the request immediately. Pending OAM
   DMA limits the window to one M-cycle. Active HDMA instead switches the LCD
   prediction from `dots_to_interrupt` to `dots_to_event`: even a masked
   HBlank can start a transfer. Don't merge those deadlines.
3. The [APU](../src/apu.rs) also applies a register access
   **before** charging that M-cycle to audio. It catches up on register access
   and sample drain. Between channel, sequencer, sweep and output edges it
   skips repeated equal inputs to the sinc filter, not output samples.
   The [SDK adapter](../src/sdk.rs) normally submits two borrowed slices.
   Repeated LCD restarts can delay presentation for over 20 nominal frames.
   Bound the step at 32 frames plus instruction overrun, draining audio
   into a temporary prefix every four frames to preserve the v8 queue size.
   Submit that prefix first and clear the queue even on a write error.
4. Interrupt arbitration, including EI deferral and CGB wake time, precedes
   presentation. The [blit clock](../src/bus/blit.rs) is not the VBlank flag.
   A deadline inside an instruction doesn't split it into two host steps.
5. `run_cycles` and frame execution settle the bus before returning. Immutable
   audio inspection and snapshots materialize pending audio on a copy when
   necessary. Version 8 stores device phases and the next blit, **not** the
   scheduler cache. Reset and restore start with a closed window.

## What survives a restore

Save the information needed to reproduce future behavior. This includes a
partially consumed pixel FIFO, the LCD interrupt lead latched at enable, the
resampler history and the next presentation time. Pending audio is real work:
materialize it before encoding, not just by dropping the pending count.

A prediction, by contrast, is disposable. Close the bus window on restore,
reset and I/O writes that can move an event. A new cache must identify its
authoritative inputs, every write that invalidates it, and how it rebuilds
after load. Test that dropping it at a settled boundary changes neither the
next observation nor the next snapshot. Host palette choices, diagnostics
and the separate persistent save regions aren't scheduler state.

| Derived data | Source of truth and recovery |
| --- | --- |
| RGB565 lookup | Palette RAM words. Refresh on byte writes and rebuild on load. |
| OAM line masks | Sprite Y bytes and height. CPU and DMA Y writes dirty the masks; a height change or restore also forces a rebuild before reuse. |
| CGB background rows | Cache unblended RGB565 and priority per line. Match scroll, source row, map, tile addressing and palette colors. Changed CPU or DMA VRAM bytes and restore invalidate all rows. |
| CGB object pixels | Already fetched FIFO entries and their OAM indices. Reset the count on a new line or restore; reconstruct missing entries from the FIFO, **not** current VRAM. |
| Sinc buffer position | Only the next 32 contributions per side matter. The [double-length buffer](../src/apu/sinc.rs) keeps them contiguous and compacts once per 32 outputs; save the live window, not the head. |

## Proving a fast path

The [LCD scheduler](../src/ppu/timing.rs) chooses the largest safe span:

- **Whole line:** start at dot zero with a full line left in the budget.
  The visible-line shortcut excludes LCD startup, the last visible line and
  enabled HBlank STAT. DMG also excludes WX=166 and a carried window start.
  All paths sample LY and the WY match at dot 4, even on skipped VBlank
  lines: the window latch is serialized until frame wrap. Never redraw an
  observed prefix from end-of-line registers.
- **Drawing only:** render a long CGB background prefix directly if the
  window cannot start. At double speed, include object stalls only when
  the prefix passes every selected object. Rebuild both FIFO halves and
  the partial fetch so a read or snapshot can interrupt the line.
  Once STAT is high at the mode 0 edge, the next deadline can include
  the following line's object stalls. An OAM write closes that prediction.
- **Tile run:** an empty FIFO emits only on the last fetch dot. In steady
  state seven pixels are queued; the last two tiles determine the saved
  backing slots. Stop before a new sprite fetch or window transition. DMG
  waits until fetched objects have passed; CGB can mix cached pixels, with
  lower OAM index winning even when fetched later.
- **Partial fetch or dot:** finish only the reads still due. Preserve the
  order of pops before and after a push. Fall back to dots when a boundary
  intervenes. Mode 0 alone doesn't mean a late sprite fetch has drained.

The [cartridge](../src/cartridge/mod.rs) resolves both ROM windows on mapper
writes, reset and restore. The ROM fast path still charges the fetch cycle. When DMA
is already blocking, `Bus::fetch` delegates to `Bus::read`, which checks
contention after advancing the cycle.

The [APU](../src/apu.rs) can span multiple duty advances, wave fetches or
noise shifts when they cannot change either terminal's mix. A stopped
pulse can still advance its duty position, and a powered DAC still
contributes its constant level. Count reloads from the current countdown
(not necessarily the current period), retain the final duty latch and
wave byte, and timestamp the last fetch for DMG wave RAM access. Still
clock the noise shifter when enabled. For wide noise, derive a mask of
output changes from the feedback bits; narrow noise still updates bit 6
on every shift. Audible noise edges strictly inside a
sample span update the incremental stereo mix without advancing every other
channel. Leave an edge at the endpoint to normal event ordering. When the
shifter is unclocked, fold the free-running divider once at the end instead.

When changing a deadline or adding a peripheral:

- Identify who can observe it and at which phase. Include writes, DMA, clock
  switches, interrupts, host inspection and restore, not only CPU reads.
- Test both sides of the predicted edge and compare **state**, not just the
  final picture. See the [LCD dot tests](../src/ppu/tests/timing.rs), [two-dot
  audio oracle](../src/apu/differential.rs), [timer circuit](../src/timer.rs) and
  [execution horizon test](../src/machine/tests.rs). A large run must agree with
  repeated short runs stopping at the same instruction boundary.
- Check that deadlines aren't late. The [bus tests](../src/bus/tests/timing.rs)
  synchronize a reference machine every M-cycle. They compare interrupt flags
  **before** settling the batched machine, then compare snapshots at the
  same boundary.
- Run `mise run verify` and the [separate upstream diagnostic](../PLAN.md).
  Matching the old implementation isn't proof of agreement with Gambatte.
- Run `mise run bench` or `mise run bench -- game.gb game.gbc` (raw local
  files, no input). Compare the same machine, profile and digests. The native
  benchmark times SDK frame execution and A/V recording, not loading or
  hashing. Its digest covers final state, last picture and recorded audio;
  it does not replace a frame-by-frame differential or measure host pacing.
- For a [frozen suite](../suites/gameplay/setup.md), verify the release export
  with `mise run lab -- suite run --suite v1`, then time it with
  `mise run lab -- suite bench --suite v1`. For SDK timings with the same
  frozen recordings, use the [native harness](benchmarks.md). These are different
  workloads: the latter queues player one's inputs before timing.

### First v1 performance comparison

On an Apple M4 Max, the six-route release **libretro** comparison measured
271 µs/frame at `f21fd54`, 174 µs/frame with tile output, ROM windows and
silent noise batching, and 60 µs/frame for pinned Gambatte. This was a
separate local headless host timing `retro_run`, not the SDK benchmark
above. It rotated core order for five trials per route, weighted route
medians by frame count and checked A/V outside the timed trials. The
export also matched the full DMG lock on all 18,848 frames. These are local
throughput measurements, not thresholds or handheld pacing results.

### Measuring the v1 exports with Retroflux

Use a release Retroflux Lab CLI with `suite bench`. After `mise run lab -- suite run --suite v1`
builds and verifies the export, time those same libraries separately:

```sh
bench() {
    tools/lab.sh suite bench .retroflux/gameplay/v1/lock.json \
        --reference ../retroflux/target/compatibility/gambatte/gambatte_libretro.dylib \
        --candidate target/aarch64-apple-darwin/release/libretroflux_gb_libretro.dylib "$@"
}
bench --trials 5 --json > target/gameplay-bench.json
bench --case pac-man --from-frame 1989 --frames 60 --trials 7
```

To choose a profiling target, weigh the per-frame gap by route length as
well as checking the slowest 60-frame windows. Profile **one** core at a
time, widening the interval for enough samples. For example:

```sh
tools/lab.sh suite bench .retroflux/gameplay/v1/lock.json \
    --candidate target/aarch64-apple-darwin/release/libretroflux_gb_libretro.dylib \
    --case pokemon-red --wait-for-profiler
```

Attach to the printed worker PID before pressing Enter. Repeat with
`--reference` and the pinned Gambatte library instead of `--candidate`
and the export. Never use the profiled run for timing or parity.

On the M4 Max, the Pac-Man interval exposed a stopped pulse advancing
every two APU ticks. Batching inaudible edges reduced mix spans per frame
from 18,262 to 643 with the same 13 mix changes per frame (rounded,
measured separately with `stats`). To control for drift, alternate the
old (`8d3d0c1`) and new builds over four rounds, each against Gambatte.
With two trials per interval per round, the mean fell from 339 to 195
µs/frame there, versus about 60 for Gambatte. Across all six routes (one full trial per round), the pooled mean fell
from 176.4 to 172.9 µs/frame, versus about 63 for Gambatte.

Profiling Pokémon Red then showed most of the remaining gap in the PPU
and bus synchronization:

- `Ppu::dots_to_interrupt` only wakes the bus for enabled STAT sources
  and VBlank (when HDMA is inactive), instead of six deadlines per
  scanline.
- `Ppu::advance` batches multi-tile DMG runs directly from VRAM and
  renders unobserved 456-dot DMG scanlines (including sprites and
  window) and quiet VBlank lines without stepping dot by dot.
- `Bus` skips device barriers for Joypad, APU (which tracks its own
  deferred dot cursor `apu_through`) and clockless cartridge accesses,
  and fast-paths WRAM/HRAM reads and writes.
- `GameBoy::advance_frame` keeps non-halted CPU execution in a tight
  loop inside the active scheduling window.

Across three paired trials of the six frozen routes (56,544 frames), the
pooled mean fell to **55.78 µs/frame** (median 53.79) versus **63.28
µs/frame** (median 61.92) for pinned Gambatte (**0.881×**, faster on all
six routes) with exact parity on all 18,848 frames. Unlike the earlier
local host, these means include every measured frame of every trial;
pre-roll is untimed.

### Color results

For Color, run `mise run lab -- suite run --suite cgb-v1` and use
`.retroflux/gameplay/cgb-v1/lock.json` in the Lab command above. Check the
candidate hash in both reports. A comparison failure is still a failure;
`suite bench` times the complete inputs even when the cores diverge.

At `780b833`, three paired release trials on macOS ARM64 used the
[same export as the strict rerun](../suites/gameplay/history.md#cgb-baseline). Times below
are pooled µs/frame over 56,832 steps per core, not averages of route means.

| Route | Port | Gambatte |
| --- | ---: | ---: |
| Mario Deluxe | 41.63 | 60.72 |
| Tetris DX | 35.14 | 56.77 |
| Zelda DX | 45.94 | 60.93 |
| Mario Golf | 116.45 | 72.76 |
| Pokémon Pinball | 83.64 | 85.06 |
| **Frame-weighted mean** | **64.56** | **66.58** |

The port took less time on average but more at p95 (132.71 vs 101.62 µs).
Mario Golf is the largest remaining cost. The [five Color differences at the time](../suites/gameplay/history.md#cgb-baseline)
mean this historical run did not compare identical output. Separately, native SDK
five-replay medians weighted by route length gave 61.72 µs/frame for Color
and 41.95 for DMG. Don't compare those numbers directly with libretro trials.

### Paired release results after real-time clocks

On Apple M4 Max (macOS arm64, rustc 1.99.0), the release export at
`e3cf77d` used **16.2% less time per frame** than pinned Gambatte overall,
but had a higher p95 and p99. Lab measured all 11 frozen acceptance routes
(`v1` and `cgb-v1`) with six alternating pairs per route, 226,752 frames per
core. Playback parity passed separately. Each cell is **port / Gambatte**
in µs/frame; means weight frames, percentiles pool individual steps.

| Routes | Mean | p95 | p99 |
| --- | ---: | ---: | ---: |
| DMG | 46.80 / 63.13 | 70.96 / 84.17 | 97.29 / 108.33 |
| Color | 63.06 / 67.94 | 122.58 / 105.00 | 146.00 / 138.21 |
| Combined | 54.95 / 65.54 | 109.92 / 92.50 | 137.50 / 132.75 |

**Mario Golf** was the biggest gap: 95.90 / 74.38 mean and 140.77 / 94.97
for each core's slowest 60 consecutive frames, ranked by median window
time across trials. Ten more pairs reproduced the gap (94.60 / 72.82 mean,
138.55 / 93.97 slowest window). The port's slowest interval started at
frame 214 both times. Profile frames 214–273 first. These are unpaced
host steps without a display or audio device, not handheld pacing results.

To reproduce, run the [two-core Lab benchmark](https://github.com/nchapman/retroflux/blob/e80aacb/docs/suites.md#benchmark-a-frozen-route)
on each acceptance lock with `--trials 6 --per-frame --json`. For the
separate [native SDK comparison](benchmarks.md), use `5ff0b06` as the
base with `--workload --pairs 6 --windows`. Full digests matched; the
weighted median was 56.94 → 55.64 µs/frame (median paired change −1.58%).
Eight synthetic pairs changed by +0.39%. Neither set exercises live RTC.
In separate no-input probes on the two clock-sensitive boots, real vs
emulated means differed by less than 0.5% (median of six alternating
trials, 120 warm-up and 3,000 measured frames each). Those probes measure
cost only: independent clocks do not guarantee identical output.

## Counting work separately from wall time

`mise run stats` uses the pinned local [game sample](../tests/smoke-games.txt)
and the same ROM directory as `verify`. It prints tab-separated totals for
480 presentation steps after 120 warm-up steps with no input. The optional
[`stats` feature](../src/stats.rs) instruments the normal frame path, not a
timed benchmark. No counters or hooks are compiled into default builds.

- Divide `halted_dots` by `dots` for time asleep. `syncs` counts nonempty
  catch-ups. Explicit stalls are counted separately, including nested HDMA
  transfers. DMA steps, closed windows and reached predictions take precedence
  over early CPU access barriers. The total also includes host returns and
  catch-ups after an already-due presentation, not counted as invalidations. `early_lcd_reads` is the STAT/LY subset of
  early barriers, not all reads of those registers.
- Divide `batched_pixels` by the sum of batched and detailed pixels. Don't
  assume every step produced a full screen. `after_sprite_start` is a subset
  of detailed pixels; it doesn't establish that a sprite caused the fallback.
- Compare `mix_changes` to `mix_spans` on the live APU. Temporary copies for
  immutable inspection don't contribute. An unchanged mixer input doesn't
  mean an internal channel edge or an output sample can be omitted.
