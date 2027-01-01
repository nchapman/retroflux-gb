# Starting a Retroflux emulator port

Start a new repository with the [blank handoff](templates/PLAN.md) as its
`PLAN.md`. Use this repository as a worked example, not a source tree to
rename. The reusable parts are the boundaries between crates, the questions
the tests answer and the way results are recorded. The machine, pins and
results belong to one system.

## Repository layout

| Location | Responsibility | What changes for a new port |
| --- | --- | --- |
| [Root crate](../Cargo.toml) and [src/](../src/) | One native machine, usable without a frontend | Choose the new package name and machine type. Pin a public Retroflux revision once per dependency in the workspace. Keep only the dependencies the port uses. |
| [src/sdk.rs](../src/sdk.rs) | Bridge the machine to the host | Define media, options, controllers, pixel format, audio and persistence for this system. |
| [libretro/](../libretro/) | Thin shared-library export with a local dependency on the root crate | Export the same machine. Test parity in [libretro/tests/](../libretro/tests/), not in a second implementation. |
| [tests/](../tests/) | Integration tests against the public native API | Start with a generated fixture. Keep device-level tests beside the device they exercise. |
| [examples/](../examples/) | Runnable Rust diagnostics and benchmarks | Replace cartridge generators, CPU tracing and workloads. Keep optional instrumentation out of normal playback. |
| [mise.toml](../mise.toml) and [tools/](../tools/) | Task names and orchestration | Keep `check` free of private assets. Adapt `compare` and `verify` to the new platform. Declare gameplay suites in [retroflux.toml](../retroflux.toml) and pass selectors directly to Lab. |
| [suites/gameplay/](../suites/gameplay/) | Reviewed plans, expected hashes and setup instructions | Create new presets and locks. Never reuse GB reference hashes or treat a player goal as a reached event. |
| [Lint policy](linting.md) | Required and advisory checks | Carry over the workspace lints, both Clippy configurations and mise tasks. Review exceptions for this machine instead of copying them. |
| [Design notes](architecture.md) | Design, timing and investigations | Describe the new machine's ownership and deadlines. Put dated or revision-specific experiments under `investigations/`. |

Keep the root README for users, PLAN for reproducible verification and
[ROADMAP](../ROADMAP.md#milestones-for-this-and-future-ports) for release
criteria. Start the new port at L0, not GB's current level. Choose the
license from the upstream and any code you reuse, retaining required notices.
Keep local recordings, locks and saves under `.retroflux/` and generated
outputs under `target/`. Adapt [ignore rules](../.gitignore) to the new media.

## What to prove first

The most useful thing we built on the Game Boy port was a way to ask **when did the two machines first disagree?** A screenshot told us Catrap had a bad pixel. A movie let us reproduce it. A trace and a small test told us which tile a scroll write was allowed to change. Only the last two gave us a rule we could safely apply to every game.

If you're starting another port, use the [Retroflux verification guide](https://github.com/nchapman/retroflux-sdk/blob/d8d51d9d1b6ef8e4c197e51a0093dd13b701de80/docs/port-verification.md) to set up the experiment. The [GB handoff](../PLAN.md) has the pins and scope; the [gameplay log](../suites/gameplay/results.md) has the measurements and [history](../suites/gameplay/history.md) preserves the original differences.

## Start before the port can boot

1. **Choose one reference configuration.** Record the source revision, binary hash, platform, build flags, effective options, firmware or no-firmware entry state, controller mapping, clocks and initial storage. Check the license and file-level notices before translating code. A patched test runner and an unmodified frontend core answer different questions; label their results separately.
2. **Record the reference playing now.** Pick routes by behavior: a scroll across a seam, a life lost and restarted, a save that the next boot reads. Include each materially different machine mode. Replay twice from isolated storage and watch the result. Our player could repeat Top Gear Pocket 2 perfectly without leaving the menus. We left it out. Mario Golf covered character creation, not a tee shot.
3. **Freeze controls and expectations separately.** Pin the input bytes, content identity, options, observed channels and reached milestones. Keep private inputs and reports out of Git. Give new experiments new names. An improved player shouldn't silently move the finish line for an old bug. For example, GB keeps [compatibility recordings](../suites/gameplay/README.md) separate from release acceptance. Gold and Crystal have pinned inputs but no stable reference observations; run them live until both clocks can be controlled.
4. **Build one thin path end to end.** Start with a tiny generated cartridge or equivalent fixture that reads mapped input, writes a recognizable RAM value and produces output. Exercise the native SDK, exported library and a fresh reload. A blank screen is much easier to debug when you already know the host delivered the button and read the right bank.

Before implementing the second device, agree on the clock unit, who owns time, what ends a host step and what happens to overshoot. Sketch one instruction that crosses a presentation deadline. Mark the input sample, bus accesses, interrupt decision, video delivery and audio drain. If two people draw different step boundaries, write that test next.

## Separate correctness, integration and speed

| Question | Evidence to keep | What it misses |
| --- | --- | --- |
| Does the wrapper preserve the machine? | Native vs export, identical inputs, memory views and cross-restore | A bug shared by both paths |
| Does it reproduce the selected upstream build? | Self-replays, then strict comparisons from load through every step | Behavior outside those inputs and channels |
| Can it sustain playback? | Release trials on the same inputs, slow windows and target-device pacing | Correctness, even when the port wins |

Our neutral comparisons passed before five of six DMG gameplay routes failed. Later, the Color port took less time overall than Gambatte in a paired run while the two still produced different output. Neither result was contradictory. Report the denominator, the first mismatch and anything blocked. An unavailable memory view is not a pass.

**Port behavior, not structure.** Treat the pinned emulator as the specification. We spent time reconciling conflicting hardware accounts of CGB speed switching. Reading Gambatte's `Memory::stop` and tracing Mario Golf answered the porting question directly: the guest can still be waiting when the frontend presents a frame. Model that wait in Rust; don't copy a class hierarchy or force the whole delay through one instruction. Preserve deterministic quirks, not unsafe host behavior or save corruption.

## Debug backward from the first bad observation

First replay each side against itself with fresh storage. Then run the combined comparison. Use individual channels to investigate, not to waive a failure. Replay the prefix from power-on; start *collecting* the trace near the mismatch. Keep the last few matching events as well as the first different one.

| Symptom here | Check first on the next port |
| --- | --- |
| WRAM differed before the first instruction | Compare physical banks at load, boot revision, fill patterns and reset. A CPU address sweep can return mirrors or locked bytes. |
| Both machines wrote `$CFFB` at the same tick but reported it in different steps | Compare the presentation boundary and interrupt entry before rewriting the mapper. |
| Super Mario Land audio differed at frame 87 | Check sample counts, then timestamped register writes, then the pre-filter mix. Timer interrupt entry was already four CPU ticks late at frame 83. |
| Catrap showed a stale pixel after a scroll write | Identify what the fetcher had already latched. Apply new register values to future reads, not the whole line. |
| Instruction traces agreed but bus traces did not | Check which accesses the reference actually performs. Gambatte can skip reading an untaken branch operand. Keep the event in the port's trace. |

When an extra operand read shifts every later event, use [filtered bus comparisons](https://github.com/nchapman/retroflux-sdk/blob/d8d51d9d1b6ef8e4c197e51a0093dd13b701de80/docs/traces.md#compare-selected-bus-events) such as `diff-trace --kind read --address 0xff41` with the two recordings. Keep the original event indices and ticks. Equal raw budgets can end on different instructions; extend the capture before diagnosing a missing final event.

Reduce the divergence to a synthetic test at the hardware boundary, confirm it fails, fix one cause, then rerun the original route and the other channels. Record the next mismatch if the first one was hiding another. The [trace recipe](../PLAN.md#narrow-a-mismatch) shows both levels of observation.

## Make time and state test each other

Keep a simple clock in tests. Give the optimized machine one long budget and the simple one many short budgets ending at the same instruction boundary. Compare pending interrupts **before** a forced synchronization can hide a late request. Then compare serialized state, resume both and compare their next outputs. See the [bus](../src/bus/tests/timing.rs), [audio](../src/apu/differential.rs) and [LCD](../src/ppu/tests/timing.rs) tests.

- **Batch only until the next observer.** A predicted deadline may be early, never late. A CPU interrupt, a DMA read and a display register poll can observe different edges. A silent oscillator can still determine the phase heard after the next write.
- **Treat a snapshot as a demanding observer.** A direct scanline renderer gave us the right picture but the wrong intermediate state. We had to reconstruct the FIFO slots and partial fetch, not just advance X. For every cache, name the source of truth, invalidating writes and restore path. Compare state bytes within one format, never across unrelated emulators.
- **Separate rewind from persistence.** Test reset, same-core save/restore, fresh-instance battery transfer and actual disk persistence independently. Save a state, change battery data, restore the old state and check the intended ownership policy. Reject wrong-content or corrupt states without mutating the live machine. If the prefix already differs before reset, you haven't tested reset yet.

For [lifecycle coverage](../suites/gameplay/README.md#lifecycle-coverage), require exercised cases per probe, not just green case verdicts. Compare physical memory immediately after restore and after each step. Keep the midpoint for every route and add a window ending at the first save change. Choose minimums from the reviewed corpus, never from the latest passing count.

For clocked cartridges, distinguish [clock inputs](https://github.com/nchapman/retroflux-sdk/blob/d8d51d9d1b6ef8e4c197e51a0093dd13b701de80/docs/rtc-verification.md) from persisted bytes. Have a generated guest report a rollover in RAM. Record whether time advances during pauses, reset and offline intervals. If either side reads uncontrolled wall time, report deterministic clock parity as blocked even when the bytes happen to match.

## Spend complexity where the time goes

Time the same frozen inputs in release builds without tracing. Alternate core order. Rank routes by **frame count × time gap**, then inspect slow windows separately. Count work in an untimed run and profile each core alone. On Pac-Man we cut roughly 18,262 mix spans per frame to 643 while retaining 13 mix changes. The six-route mean only moved from 176.4 to 172.9 µs/frame. That was the signal to look at LCD and bus work, not keep tuning the mixer.

Keep the fast path's eligibility check next to its fallback. Comment why no observer can intervene, which state survives and where execution resumes. Recheck the release build after refactoring. A digest catches drift cheaply; it cannot tell you that every intermediate frame agreed. See [timing and measurement](timing.md#proving-a-fast-path).

## Handoff template

Use the [copyable Markdown template](templates/PLAN.md) for the next port.
Compare it with the [GB handoff](../PLAN.md) and a [worked investigation](investigations/cgb-parity.md)
to see how much evidence to preserve. A good handoff lets someone else run
the first failing case without a private conversation or an unrecorded setting.
