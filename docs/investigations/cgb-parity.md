# Correctness vs performance: Color replay

This is a chronological investigation, not a list of open failures. Results
belong to the builds described in each section. See the [final gameplay result](#pokémon-pinball-stat-polls),
[restore contract](#tetris-dx-what-does-restore-include) and [current release gates](../../ROADMAP.md).
Run commands from the repository root.

**Decision: keep LCD batching, bus deadlines and APU event stepping.** None of the three slower builds changed any of the six observed channels on the five frozen Color routes. These experiments do not establish hardware accuracy. No experimental switch is retained in the core.

## What changed

Start from `128ab81` on macOS ARM64. Build each variant independently with `cargo build --locked --release -p retroflux-gb-libretro`. Copy `target/release/libretroflux_gb_libretro.dylib` to a distinct ignored path after each build. The production rebuild compared byte-for-byte equal to the original library.

- **Base:** unchanged production code.
- **Dot:** in `Ppu::advance` after the LCD-enabled check, call `self.tick(interrupts)` once per requested dot and return before any batching. Keep bus deadlines unchanged.
- **Cycle:** instead of the dot change, cap `dots` at `self.m_cycle_dots().0` in the final expression of `Bus::next_deadline`. Leave the existing OAM DMA path intact. This also shortens HALT spans and limits opportunities to batch LCD work; it does not replace the APU's own scheduler.

- **APU:** expose the test-only [two-dot clock](../../src/apu/differential.rs) to its parent and call `reference_tick` once per tick in `Apu::tick` after collecting pending ticks, instead of the optimized loop. Leave deferred synchronization, the mixer and filter shared.

The sibling source checkout was dirty at `88ade7d`; the existing release Lab binary's SHA-256 was `1d4ae2e020cfe0916c610071a295a211cf9dd53a994f1c8ab5fced33852147d0`. Use the [pinned oracle](../../PLAN.md#pin-the-experiment) and [private inputs](../../suites/gameplay/setup.md). Lab reported these candidate BLAKE3 hashes:

```text
base  da0aedeada915e4986b41b032b05be1d087d10dd1de437d549c99a6d81647e8a
dot   61cab5a52c815441feb914bfca502f70cb95817a5a5749372dc3f0aa9b9021ca
apu   bbc029445cbbddfea987b976c5748a1f3149e60cd94a01cc7eea5b0d7dcf72d5
cycle a1e274d6c82ce4aa76e177b09387f8ff770449d38687b00bbc9590095d44c3ab
```

## Same output, different cost

For each route, Lab `diff` compared each variant with base from power-on through the end of the movie. All three comparisons matched **18,944/18,944 frames** for `video,audio,av,system,vram,save`. These are port-to-port comparisons, not snapshot or bus trace comparisons. The strict cycle vs Gambatte run still failed all five cases at the [same first differences](../../suites/gameplay/history.md#cgb-baseline).

Separate `suite bench` runs paired each build with Gambatte for three trials (56,832 frames per core per run). Values are pooled µs/frame. The ratios are descriptive, not a controlled estimate of tiny differences; baseline and experiments were timed in separate runs.

| Build | Mean | p95 | Paired Gambatte mean | Time vs base |
| --- | ---: | ---: | ---: | ---: |
| Base | 67.68 | 140.38 | 69.65 | 1.00× |
| APU | 184.89 | 262.33 | 64.20 | 2.73× |
| Dot | 408.57 | 482.00 | 69.95 | 6.04× |
| Cycle | 598.46 | 875.58 | 68.18 | 8.84× |

## Tetris DX: what does restore include?

Both base and dot failed the **state-only** test at frame 1,794 (video) after restoring the 106,540-byte checkpoint at 1,792. Both passed all 60 replay steps with `--full-context` (114,732 bytes). The extra 8,192 bytes are battery RAM; this cartridge has no RTC. Reset and cold RAM transfer passed in both runs. Lab's strict state-only playback test still exits 1.

**One changed byte is sufficient.** In a disposable worker, capture the RAM at serialization and compare it with the first host RAM pulled after restore, before execution. There were 41 changed bytes. The first read of a changed location was `$AC06` on step 1,793. To distinguish an early read from a visible cause, restore all checkpoint bytes except one, once, before that first resumed step:

| Newer data retained | First video mismatch |
| --- | --- |
| None (control) | None in 60 steps |
| `$AC06` only (`6D` → `A9`) | 1,795 |
| `$AF80` only (`05` → `03`) | 1,794 |
| `$AF82`, `$AF85` or `$AF89` individually | 1,794 |

These are sufficient causes for a difference at the same step, not proof of identical pixels or a unique cause. The [synthetic MBC1 test](../../tests/headless.rs) changes one banked byte feeding a tile. State-only restore preserves that byte and produces different video; supplying checkpoint RAM before restoring the same state reproduces the expected frame. This is separate from the upstream audio difference at frame 899.

**Resolution: test two different promises.** The SDK leaves persistent memory
with the host. Loading machine state at 1,792 must preserve newer saves;
it cannot promise the old picture with different inputs from RAM. The GB
transition task uses Lab's `--host-owned-saves` contract (Retroflux
`7cfdf34`). In one worker it checks the live bytes immediately before and
after state load. In another it supplies checkpoint RAM and RTC before
loading state, then compares all 60 steps of video, audio and AV metadata.
Neither experiment touches a user's files. The command below retains the
original mixed-context comparison for diagnosis.

With Lab `7025ff9`, targeting `--checkpoint 1792 --replay-length 300`
with `--full-context --replay-memory system,vram,save` exposes the
state-only WRAM difference at step 1,793, one step before video diverges.
The independent full-context replay matches through 2,092. Replacing
`--full-context` with `--host-owned-saves` also verifies that state load
keeps the newer bytes.

## Reproduce

From the repository root, after preparing the three builds above:

```sh
lab=tools/lab.sh
ref=../retroflux/target/compatibility/gambatte/gambatte_libretro.dylib
dir=.retroflux/gameplay/cgb-v1
shasum -a 256 -c suites/gameplay/acceptance/cgb.sha256
# Run once for each variant. The state-only failure makes transitions exit 1.
for v in base dot; do
  "$lab" suite transitions "$dir/lock.json" --reference "$ref" \
    --candidate "target/spike/$v.dylib" --case tetris-dx --full-context
done
# Use each case's content and movie paths, not a newly recorded playthrough.
jq -r '.plan.cases[] | [.content,.movie] | @tsv' "$dir/lock.json" |
while IFS="$(printf '\t')" read -r zip movie; do
  for v in dot cycle apu; do
    "$lab" diff --reference target/spike/base.dylib --candidate "target/spike/$v.dylib" \
      --replay-input "$dir/$movie" --compare video,audio,av,system,vram,save \
      --first-per-channel "$dir/$zip"
  done
done
for v in base dot cycle apu; do
  "$lab" suite bench "$dir/lock.json" --reference "$ref" \
    --candidate "target/spike/$v.dylib" --trials 3
done
```

## Zelda DX: why frame 2 has one fewer sample

**The first divergence is a speed switch, not a filter calculation.** To reproduce, use the [movie trace procedure](../../PLAN.md#narrow-a-mismatch) with the unpacked `zelda-dx` cartridge, its frozen movie, `--model cgb` and `--instructions 25000`. Repeat with `--bus-events 95000`. Compare movie step labels at instruction boundaries and reads of LY (`$FF44`) before the LCDC (`$FF40`) write. The numbers below are CPU ticks from power-on, not LCD dots.

| Event | Gambatte | Port |
| --- | ---: | ---: |
| Arm KEY1; clear interrupt enable | 100; 116 | 100; 116 |
| Fetch STOP at `$0165` | 120 | 120 |
| Fetch `$0167` (instruction 15) | 131,200 | 16,528 |
| First fetch of step 2 | 140,000 | 139,992 |
| Poll observes LY = 145 | 140,924 | 140,908 |
| Write `$11` to LCDC | 140,972 | 140,956 |
| First fetch of step 3 | 285,068 | 285,052 |

At tick 128 the CPU switches to double speed. The pinned `Memory::stop` (`libgambatte/src/gambatte-memory.cpp`, `c29be25`) schedules wakeup 131,072 CPU ticks later; interrupts are disabled here. The port waits 8,200 dots, or 16,400 new-speed ticks. The guest polls LY every 32 ticks. That loop absorbs most of the difference but leaves the LCD-off write and the next step boundary 16 ticks (eight dots) apart.

Convert these boundaries to dots with `128 + (ticks - 128) / 2`. Both first steps emit 548 stereo pairs. After step 2 the cumulative counts are `ceil(142598 / 128) = 1115` and `ceil(142590 / 128) = 1114`. The boundary at dot 142,592 falls between them: **567 vs 566** pairs for step 2. Both reach 1,663 cumulatively after step 3. Padding a buffer would introduce an extra sample.

**Causal check, not a proposed fix:** in a disposable `3105811` build change only the normal-to-double `Bus::speed_switch_requested` stall to 65,536 dots. All 25,000 instruction fetches then matched. Strict first differences moved from step 2 to 15 for Zelda DX (left sample 72, −2115 vs −2116) and 9 to 98 for Mario Deluxe. Mario Golf still failed at step 3, now with 769 vs 1,007 pairs. Tetris DX and Pokémon Pinball still failed at 899 and 194. Result: **0/5**, not a parity fix.

## Which STOP behavior should we trust?

**Match the pinned Gambatte implementation.** Its `Memory::stop` schedules an interruptible wait. Check `intevent_unhalt`, interrupt dispatch and the blit event in `libgambatte/src/gambatte-memory.cpp` against the traces below. The existing fixed delay is a compatibility gap. No hardware adjudication is needed.

### Mario Golf crosses a presentation boundary

Trace the first 150,000 bus events of `mario-golf`. LCDC is off; IE is cleared at tick 205,972. Gambatte fetches STOP at 205,996 on step 3 and the next opcode at 337,076 on **step 4**. That's the full timeout, not an early interrupt. The old fixed-delay experiment ran past presentation before returning to the host. That explains why matching the duration alone made step 3 worse.

In a disposable build from `94e6375`, arm a deadline after STOP (65,536 dots into double speed; 131,084 into normal speed), refresh the bus event prediction at the new rate, and enter HALT. Cap each wait by the deadline, next device event and caller horizon. Preserve the wait across presentations. Wake on a pending enabled request or expiry; charge the extra CGB wake cycle only for a request. Leave DIV and timer behavior unchanged. **Not state-safe:** the experimental deadline was not serialized. No production change or save format change was retained.

| First mismatch vs pinned Gambatte | Before fix | Frame-aware experiment |
| --- | ---: | ---: |
| Mario Golf audio / WRAM | 3 / 3 | 5 / 5 |
| Mario Golf video | 40 | 3,916 |
| Mario Deluxe audio | 9 | 98 |
| Zelda DX audio | 2 | 15 |

All other first channel outcomes stayed as in the [frozen baseline](../../suites/gameplay/history.md#cgb-baseline), including exact Zelda DX video and WRAM across 5,120 steps. Use **all four** `reference_options` from the [Color acceptance plan](../../suites/gameplay/acceptance/cgb.json) for `diff --first-per-channel`; default color correction changes the first pixel. Strict result still **0/5**. Three paired Color trials measured 52.48 vs 63.16 µs/frame (control rerun 61.68 vs 62.98). Different guest execution means this is not a speedup claim. Experimental BLAKE3: `46c3d44d4801810dfeb40d9cc2661e1a24ab398f7905c32911779cea177e7075`.

### Reproduce without a game

With the [trace writers](../../PLAN.md#narrow-a-mismatch) and release Lab built, run from the repository root:

```sh
cargo build --locked --release --features trace --example rft
python3 tools/speed-switch.py
```

The synthetic guest keeps IME clear, resets DIV, starts TIMA at `$FE` with TAC=4, sets IE/IF, arms KEY1 and executes `STOP 00` twice. It samples KEY1, DIV, TIMA, LY, STAT and IF sequentially, not simultaneously. Times are CPU ticks from STOP fetch to next opcode fetch, **normal→double / double→normal**. The probe describes emulator behavior; it is not a bootable hardware test or an assertion that the reference is right.

| Timer IE / IF at setup | Gambatte | Before fix | Frame-aware experiment |
| --- | ---: | ---: | ---: |
| 0 / 0 (masked) | 131080 / 131092 | 16408 / 8208 | 131080 / 131092 |
| 4 / 0 (overflow during wait) | 1232 / 1844 | 16408 / 8208 | 1948 / 1948 |
| 4 / 4 (already pending) | 12 / 16 | 16408 / 8208 | 16 / 16 |

Even matching the masked duration doesn't settle timer phase: the second masked TIMA read was `$7F` upstream vs `$7E` experimentally. Reusing the old-speed event prediction also caused a spurious 3,884-tick first armed wait before the deadline refresh. The experiment did not serialize the wait.

## Resumable switch results

The implemented wait survives presentation and restore, and reset clears it.
DIV writes now move only the displayed counter's origin. TIMA stays on
Gambatte's CPU clock grid, starting at the model-specific boot phase. All
three rows above now match the oracle in both directions, including all six
register reads. With IE=1 and IF=0 the first wait times out at 131080; the
second wakes on VBlank at 4272. This tests wakeup independently of TIMA.

First differences on the unchanged Color lock (`—` means matched throughout):

| Route | Audio | System | Video |
| --- | ---: | ---: | ---: |
| Mario Deluxe | 98 | 194 | 450 |
| Tetris DX | — | — | — |
| Zelda DX | 15 | — | — |
| Mario Golf | 6 | 8 | 3917 |
| Pokémon Pinball | 404 | 194 | 416 |

AV metadata matches on every route. Tetris DX matches all 3,584 steps,
but its [state-only replay](#tetris-dx-what-does-restore-include) still
diverges at 1794. Zelda DX is now an audio-only investigation: step 15
starts at CPU tick 1,996,976 in both traces, and the first differing pair
is 72 (left −2115 vs −2116). Compare pulse retriggers and raw mixer output
before attributing that difference to the resampler.

## Pulse trigger phase

The first Zelda DX raw mixer difference was **before** resampling. The
transition from −26624 to −17408 occurred at dot 1,007,408 in Gambatte and
1,007,410 in the port. `DutyUnit::nr4Change` counts the trigger delay from
the preceding even APU tick. Double-speed writes can land on odd ticks.

Aligning that delay on both pulse channels matched the first 56 mixer
transitions through step 16 and all four gameplay channels for 5,120 steps.
Zelda DX also passes reset, state and battery probes. The other four routes
retain their previous first strict results. In Mario Golf the first fetch
difference on steps 5–6 is a timer vector at tick 745,336 vs 745,332,
immediately after a 2,048-byte general VRAM DMA.

## VRAM DMA completion

Gambatte adds four CPU ticks after each VRAM DMA request, not after each
block. A generated program writing 0, 1 and 127 to HDMA5 measured 40, 72
and 4,104 CPU ticks from write to next fetch at normal speed; double speed
gave 72, 136 and 8,200. The port was four ticks short in all six cases.

With the completion cycle, Mario Golf matches all 4,096 steps. Mario Deluxe
matches audio, AV and system RAM across 3,072 steps; video first differs at
step 450, pixel (40, 113), #108a00 vs #de0000. Pokémon Pinball still differs
first in system RAM at 194 (offset $1FEF), then audio at 404 and video at 416.
Tetris DX and Zelda DX remain exact on full playback.

## Mario Deluxe rendering

Two independent boundaries explained the video-only mismatch:

- At step 450, HDMA5 starts a 128-byte general transfer to bank 1, $8000,
  9,224 CPU ticks after the first fetch. The transfer overlaps drawing.
  Gambatte's DMA writes through `nontrivial_write`, which checks VRAM access
  after each two-dot byte. A generated transfer starting five M-cycles
  after LCD enable (SCX=0) left bytes 27–111 unchanged at normal speed and
  33–118 at double speed. The port had copied every byte. Checking byte
  arrival times and advancing between blocks moved the mismatch to 544.
- At step 544, the first differing pixel was (0, 7). A double-speed SCY
  write landed at dot 86, halfway through the first tile-map fetch. With
  blank and solid tiles in adjacent map rows, writing SCY=8 on line one
  at dots 84, 86, 92 and 94 moved the first solid pixel to x=0, 8, 8 and
  16 respectively in Gambatte. The CGB map entry must be latched on the
  first dot, not the second. Save-state tag 5 distinguishes this latched
  half-step from older v8 snapshots that still need a map read.

Mario Deluxe now matches all four channels across 3,072 steps. This tests
the observed access boundaries, not every combination of sprites, windows,
LCD restarts and speed changes.

## Pokémon Pinball STAT polls

A different return address in the stack at $DFEF was the first visible
effect, not the cause. Compare fetches and reads of $FF41 in movie bus
traces from steps 193, 891, 898 and 2947. Each correction moved the first
difference to the next row:

| Step | CPU tick | Gambatte vs port | Cause |
| ---: | ---: | --- | --- |
| 194 | 13641688 | $80 vs $83 | STAT already reads HBlank while the pixel pipeline drains |
| 892 | 62621264 | $C3 vs $C0 | CGB sprite fetches still cost time with OBJ display disabled |
| 898 | 63042632 | $C3 vs $C0 | Window and sprite delays combine before rounding to a CPU poll |
| 2947 | 206885248 | $C0 vs $C1 | The last normal-speed M-cycle on line 153 reads as HBlank |

On a generated second line with WX=7, a window and six hidden objects
at X=112, 120, 124, 132, 143 and 151, the first normal-speed HBlank poll
is at dot 304, not 300. With no window or sprites, it is at 252. A
separate probe switches speed without restarting the LCD: STAT goes
directly from mode 1 to 2 instead of reporting a cycle of mode 0.

All 3,072 Pinball steps now match. Together the two acceptance locks
cover 37,792 steps on all four channels. Candidate BLAKE3 on macOS ARM64:
`22c374c3003c2cd3a4f1c1c49372367ad65782ff632ef2b755bba8aa8e01a0a3`.
The separate [Tetris DX state-only replay](#tetris-dx-what-does-restore-include)
still fails at 1,794 on this build; restoring the checkpoint's battery
RAM with `--full-context` matches all 60 replay steps.

## Twelve shared-route differences

The 200 shared routes added in `4232916` first matched 188 to the end: 94
on each model. The other 12 predate that commit. Several had small visible or
audible symptoms far from the cause. Each rule below comes from the
[pinned source](../../PLAN.md#upstream-gambatte) and was confirmed by replay:

| Behavior in Gambatte | Found with |
| --- | --- |
| WY is compared for later lines at the end of a line, with this line and then the next. A match in the middle is forgotten. | Ghosts 'n Goblins |
| The DMG WX comparator leads pixel output by two columns | Final Fantasy Legend II |
| A KEY1 switch without an LCD restart moves the first map read | Rampart |
| An early SCX write to a fine scroll already passed costs another eight-dot pass | Super R.C. Pro-Am |
| At normal speed OAM entry zero is read before the line starts | Bust-A-Move 2, Super Off Road |
| A window at the left edge realigns the first sprite waits | Battle Unit Zeoth |
| Mode 2 requests lead by four CPU ticks at normal speed too, and line 144 has none | Pinball Dreams |
| A DMG STAT write sees HBlank one dot later than a read | Pinball Dreams |
| After a KEY1 switch, LCD requests can precede TIMA within a normal-speed cycle | Ready 2 Rumble Boxing |
| A STAT read settles due LCD requests before an overdue TIMA | Mortal Kombat 4 |

Duke Nukem and NHL 2000 also match with these rules in place. This record
doesn't attribute them to a particular rule.

The line-144 rule is a deliberate departure from DMG hardware, where
Mooneye `vblank_stat_intr-GS` and `intr_1_2_timing-GS` expect a request.
[Gambatte decides](../../PLAN.md) guest-visible behavior here.
