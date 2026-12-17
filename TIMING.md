# How the Game Boy advances time

A component can defer work until another component could observe its result.
The observable result includes **when** it happened. A fast path must leave the
same state as detailed execution, even in the middle of a line or a transfer.
There is no accuracy switch and tracing uses the same execution path.

## One timeline, two kinds of deadline

[`Bus::dots`](src/bus.rs) counts base-clock dots (4,194,304 per second).
An SM83 machine cycle is four CPU T-cycles: four dots normally or two in
CGB double speed. The bus settles pending work at the old rate before STOP
changes it. CPU-side devices keep their own sub-cycle phases; e.g. a timer
edge can fall between dots in double speed. We round **up** only to find the
first CPU observation, not to update the timer itself.

- **Machine deadlines** bound how far the CPU can run without synchronizing.
  [`Window`](src/bus/timing.rs) caches just the earliest possible interaction:
  timer reload, serial completion, LCD edge, DMA step or presentation. There
  are few sources, so recompute the minimum from the devices instead of
  maintaining a queue of callbacks. A prediction may be early, never late.
  Reaching it doesn't imply an interrupt: the device decides what happened.
- **Device deadlines** need not stop the CPU. A sound channel changing phase
  affects the mix, not instruction execution. A background tile fetch matters
  to the pixel pipeline, not the timer. Each device advances through those
  transitions locally when given a span of unobserved time.

For example, after a TIMA write the bus discards its old prediction. On the
next cycle the timer computes the distance to overflow from the divider phase,
selected bit and current count, then adds the four-cycle reload delay. ROM
fetches can proceed without ticking TIMA. A read of TIMA before that deadline
forces catch-up first, so software can still observe zero during the reload
window. A DIV or TAC write can itself cause a falling edge and move the deadline.

## Where ordering matters

1. [`GameBoy`](src/machine.rs) executes an instruction or waits in HALT. HALT
   advances to the earlier of the next interaction and the caller's limit,
   sampling requests after at least one M-cycle. A DMA or STOP stall, unlike
   HALT, runs to completion even when an interrupt becomes pending.
2. Each CPU access charges an M-cycle. Plain ROM fetches, work/high RAM and
   internal cycles can run ahead inside the window. VRAM, OAM, I/O and external
   RAM accesses, mapper writes and reaching the deadline force synchronization.
   The LCD, timer, serial and cartridge clocks catch up before OAM DMA copies
   a byte and HBlank DMA consumes the LCD request. Pending OAM DMA and active
   HBlank DMA restrict the window to one M-cycle to preserve contention and
   stalls. I/O writes invalidate predictions before the next cycle.
3. Audio registers are special: the [APU](src/apu.rs) applies the access
   **before** charging that M-cycle to audio. It catches up on register access
   and sample drain. Between channel, sequencer, sweep and output edges it
   skips repeated equal inputs to the sinc filter, not output samples.
4. Interrupt arbitration, including EI deferral and CGB wake time, precedes
   presentation. The [blit clock](src/bus/blit.rs) is not the VBlank flag.
   A deadline inside an instruction doesn't split it into two host steps.
5. `run_cycles` and frame execution settle the bus before returning. Immutable
   audio inspection and snapshots materialize pending audio on a copy when
   necessary. Version 8 stores device phases and the next blit, **not** the
   scheduler cache. Reset and restore start with a closed window.

## Proving a fast path

The [LCD](src/ppu/timing.rs) can skip quiet dots, scan pairs of dots or draw
an eight-dot tile. The tile case requires seven queued pixels and a new map
fetch, room before the next observation, and no intervening sprite, clipping,
window or mode transition. Moving the push ahead of seven pops fits the FIFO
and preserves its head and backing slots. Otherwise the same pipeline advances
one dot at a time. Never substitute a scanline rendered from final registers.

When changing a deadline or adding a peripheral:

- Identify who can observe it and at which phase. Include writes, DMA, clock
  switches, interrupts, host inspection and restore, not only CPU reads.
- Test both sides of the predicted edge and compare **state**, not just the
  final picture. See the [LCD dot tests](src/ppu/tests/timing.rs), [two-dot
  audio oracle](src/apu/differential.rs), [timer circuit](src/timer.rs) and
  [execution horizon test](src/machine/tests.rs). A large run must agree with
  repeated short runs stopping at the same instruction boundary.
- Run `mise run verify` and the [separate upstream diagnostic](PLAN.md).
  Matching the old implementation isn't proof of hardware accuracy.
- Run `mise run bench` or `mise run bench -- game.gb game.gbc` (raw local
  files, no input). Compare the same machine, profile and digests. The native
  benchmark times SDK frame execution and A/V recording, not loading or
  hashing. Its digest covers final state, last picture and recorded audio;
  it does not replace a frame-by-frame differential or measure host pacing.
