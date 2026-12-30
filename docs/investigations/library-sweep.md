# Library boot sweep and Gambatte source audit

## Follow-up after emulator fixes

**1,972 of 1,974** supported images matched for all 600 steps using the same reference, options and channels. Two complete runs gave identical statuses and reports. All 1,753 baseline matches held. Video, audio and AV metadata matched on all 1,974. The two remaining WRAM differences are MBC3 seconds reads, one per model. They count as differences, not exemptions.

- The release export for this run had SHA-256 `fa7b7f824e81863318e78ad157b9e52aca5ad18f5fc0cf099136789b19d7602c`. The [baseline](#baseline) below retains the original breakdown.
- Traces led to LCD sampling across speed switches, window and sprite fetch timing, interrupt arbitration, DMA, serial shifts, startup state, prolonged LCD restarts and noise-channel clocks. An audio mismatch sometimes followed a different STAT poll, not a mixer error.
- All 25 four-step system probes, including the [original reductions](#source-audit-reduced-probes) and controls, now match. These checked KEY0 readback, not palette switching. See the [separate synthetic follow-up](#key0-and-normal-speed-hdma) for the DMG video difference and normal-speed HDMA phases.

### Native liveness tradeoff

The separate fixed-dot smoke test now passes **1,972 of 1,974** supported images, down from 1,974. These are **not** the two RTC cases. Two DMG MBC2 images still retired instructions but showed no nonuniform frame in the last 300 steps. Both previously drew pictures. Independent video callback checks also found no late picture on pinned Gambatte or the export. The MBC2 decoder now follows Gambatte's `P & 0x6100` register selection and explicit bank-zero mapping. Matching these two boots is not evidence that they are playable.

### Remaining clock differences

At GB `5ff0b06`, the first differences occurred at steps 60 and 61. Both guests selected register `$08` and read seconds through `$A000`. In a separate diagnostic, pausing the host for two seconds before step 58 changed the reference observation from 0 to 2. The port returned 1 with or without the pause. Gambatte's `mem/rtc.cpp` samples `std::time(0)`; the port then counted emulated dots. No button sequence, save or comparison setting changed for the sweep. Playback now defaults to [real time](../save-states.md#cartridge-clocks). Both probes now read 0 without the pause and 2 after it on the port too. Two new strict live sweeps matched 1,973/1,974 (one MBC3 WRAM difference at step 547) and 1,974/1,974. Independent live runs can still cross a second boundary at different steps. A deterministic parity claim needs a common, controlled clock.

#### Synthetic MBC3 follow-up (GB `6b77cd2` plus readback fix)

These are new 32 KiB type `$10` guests, **not** reruns of the two library
images. The macOS ARM64 probe checked the [pinned `c0d68b5` binary SHA-256](../../PLAN.md#pin-the-experiment)
before loading Gambatte. Auto model, no firmware, preset options, no input, fresh
storage. The two experiments answer different questions.

**Running clock (uncontrolled).** Enable the RTC, select `$08`, then loop:
write 0 and 1 to `$6000`, copy `$A000` to `$C000`, repeat. Sample that
byte after each indicated libretro step in fresh processes. The pause was a
two-second wait between calls, not a clock override. Values below are decimal
seconds at steps **57 / 58 / 60 / 61**; they are observations, not assertions.

| Core and model | Continuous | Pause before 58 |
| --- | --- | --- |
| Gambatte DMG, twice | 0 / 0 / 0 / 0 both | 1 / 3 / 3 / 3 then 0 / 2 / 2 / 2 |
| Gambatte CGB, twice | 0 / 0 / 0 / 0 both | 0 / 2 / 2 / 2 both |
| GB Real time, each model | 0 / 0 / 0 / 0 | 0 / 2 / 2 / 2 |
| GB Emulated, each model | 0 / 0 / 1 / 1 | 0 / 0 / 1 / 1 |

The first paused DMG reference run crossed a Unix second boundary between
steps 1 and 57, before the wait. Even reference vs reference can differ.
This supports the clock-source explanation but does not establish identical
sampling times, resolve either historical difference or change the sweep counts.

**Halted clock (register readback).** The [generated readback guest](../../tests/headless.rs)
`mbc3_readback_rom` halts the RTC, latches 17 seconds, writes registers
`$08–$0C` and reads each immediately. It then latches again and rereads all
five. At step 1 on both reference models, `$C000–$C00A` held decimal
`17 | 37 42 13 200 65 | 37 42 13 200 65`. Before the fix the native test
failed on DMG with `17 | 17 0 0 0 64 | 37 42 13 200 65`. Only the immediate
reads differed. A write now updates the selected readable byte as well as
live time. In a separate **live** control on each reference model, latching
17, waiting two seconds and writing minutes gave 42 minutes and still 17
seconds; relatching gave 19 seconds. A write isn't a full latch.

After the fix, Lab `5d6e7f2` matched all 61 frames on both models for the
halted guest (`diff --frames 61 --compare video,audio,av,system --first-per-channel`).
Reference self-comparison, debug export self-comparison and cross-comparison
all passed. This did not compare persistent formats.

Run `cargo test --locked --offline --lib --test headless mbc3` for the native
readback, [explicit timestamp rollover and restart](../../src/sdk/rtc.rs),
and state-only restore with newer RAM and RTC.
These tests require neither sleeps nor a reference clock; they do not exercise
disk recovery.

## Baseline

At GB `3f533d3` on macOS ARM64, **1,974 of 1,979** distinct cartridge images passed the native smoke test. **1,753 of those 1,974** also matched Gambatte for 600 frontend steps on all four channels. The other **221** had reproducible differences. These are no-input boot runs, not a gameplay compatibility percentage. They do not replace the [frozen routes](../../suites/gameplay/results.md).

## Method and limits

- Local GB and GBC ZIP collections: one `.gb` or `.gbc` member per archive, distinct by SHA-256 of the member. Auto model, no firmware, no buttons or user saves. Count images, not titles. Keep names, paths, hashes and individual reports private.
- Native: locked release library, fresh process per image, 12-second process timeout. Apply the [sample gate](../../tests/smoke.rs) to every image: 600 calls of 70,224 dots; require a nonuniform frame in the last 300 and instructions retired in the last 100. No blocked inputs, crashes, timeouts or failed liveness checks among supported images. A busy loop can still pass. Of 336 images with no picture changes in the second half, 313 matched all four channels; don't flag static screens alone.
- Differential: release Lab `e80aacb`, [pinned Gambatte binary and options](../../PLAN.md#pin-the-experiment) at `c29be25`, release export SHA-256 `ce254586f68a8809e4bdc5a5265d17eb9a7c27c76538fa1b9a309c424a39a170`. Use the reference and candidate arguments in [compare.sh](../../tools/compare.sh) with `diff --frames 600 --compare video,audio,av,system --first-per-channel` and each supported ZIP instead of a movie. Lab compares power-on and presentation boundaries, not fixed dot intervals. All reached 600. Two complete runs gave identical statuses and comparison reports per image. Gambatte vs itself with the same overrides matched on all 221 flagged images.
- No frozen clock, save comparisons, input coverage or long-session claims. Self-comparison is a repeatability check, not proof that clock effects are impossible.

## Results by Auto model and mapper

| Model | Mapper | Native pass | Four-channel match | Different |
| --- | --- | ---: | ---: | ---: |
| DMG | ROM only | 54 | 51 | 3 |
| DMG | MBC1 | 910 | 851 | 59 |
| DMG | MBC2 | 62 | 56 | 6 |
| DMG | MBC3 | 8 | 7 | 1 |
| DMG | MBC5 | 7 | 7 | 0 |
| DMG | HuC1 | 6 | 6 | 0 |
| DMG | HuC3 | 1 | 1 | 0 |
| CGB | MBC1 | 2 | 2 | 0 |
| CGB | MBC2 | 1 | 1 | 0 |
| CGB | MBC3 | 14 | 12 | 2 |
| CGB | MBC5 | 903 | 753 | 150 |
| CGB | HuC1 | 1 | 1 | 0 |
| CGB | HuC3 | 5 | 5 | 0 |
| **Total** | | **1,974** | **1,753** | **221** |

Five unsupported headers: DMG Pocket Camera (`$FC`) and TAMA5 (`$FD`), one each; CGB MBC6 (`$20`) once and MBC7 (`$22`) twice. The port rejected them at load. Gambatte's `libgambatte/src/mem/cartridge.cpp:909–913` explicitly rejects these types too. They are not passes.

## Where to investigate first

| Channels that differed at any point | Images |
| --- | ---: |
| WRAM + audio | 56 |
| WRAM only | 55 |
| Audio only | 43 |
| WRAM + audio + video | 31 |
| Video only | 20 |
| WRAM + video | 14 |
| Audio + video | 2 |

AV metadata always matched. The first differing boundary implicated WRAM alone in 132 cases (105 CGB), audio alone in 55, video alone in 22 and multiple channels in 12. Start by tracing the first different WRAM write in the CGB group against the preceding matching boundary. MBC5 dominates the CGB sample; this is not evidence of a mapper bug.

Of 132 audio differences, the first audio mismatch was a count difference in 65 (56 by one stereo pair) and a value difference in 67 (63 by one sample unit). Check presentation boundaries before blaming mixing. Preserve exact comparisons. Later differences need not be independent causes.

## Source audit: reduced probes

These are separate **observed** differences, not yet explanations for the collection results. Source references below use Gambatte's `libgambatte/src/` at `c29be25`. Local generated 32 KiB cartridges jumped to `$0150`, disabled interrupts, stored the observation at `$C000` and looped. Compare `system` for four steps with the same options. Except for model selection, differences appeared at step 1. Preserve these cases as failing regressions before changing behavior.

- **General DMA wrap.** With LCD off, clear `$8000`, put `$57` at `$C110` and request two blocks from `$C100` to `$9FF0` (`FF55=01`). Read `$8000`: Gambatte `$57`, port `$00`. `gambatte-memory.cpp:377–423,1148` retains the full destination counter and masks each VRAM write. [hdma.rs](../../src/hdma.rs) masks early and stops a multiblock copy at the VRAM boundary. Controls `$9EF0` and `$FFF0` matched. Separate three-block HBlank requests with LCD already off or switched off immediately after starting matched on the first two block heads and `FF55`; other disable phases remain open.
- **OAM DMA source.** LCD off, run the `$FF46` write and wait loop in HRAM. CGB page `$E0` with `$51` at `$C000`: OAM byte 0 was `$FF` vs `$51`. DMG page `$FF` with `$51` at `$FF80`: OAM byte `$80` was `$00` vs `$51`. Page `$C0` matched on both. Compare `gambatte-memory.cpp:580–609` with the raw source read in [bus/timing.rs](../../src/bus/timing.rs).
- **Serial without a peer.** On both models write `SB=3C`, `SC=81`, then `LD B,$90; DEC B; JR NZ,-3`. Read SB: `$CF` vs `$3C`. Instead overwrite SB with zero after the loop and wait another `$FF` iterations: `$0F` vs `$FF`. `gambatte-memory.cpp:253–300` shifts in ones progressively; [serial.rs](../../src/serial.rs) set `$FF` at completion. This doesn't require link play. **Fixed:** the port now shifts bit by bit, and rewriting SC mid-transfer matches too.
- **HuC3 status.** Type `$FE`, RAM size code 2, write `$0D` to `$0000` and read `$A000`: `$01` vs `$FF`. Compare `mem/huc3.cpp:119–178` with [huc3.rs](../../src/cartridge/huc3.rs). The port's mailbox handshake is deliberate. Check real boot and clock sequences before changing it; all six HuC3 images matched this short boot window.
- **CGB mode.** Write `$04` to `$FF4C` and read it back: `$04` vs `$FF`. Compare `gambatte-memory.cpp:1103–1118` with [bus.rs](../../src/bus.rs). Separately, header `$143=$81` differed at power-on, while `$00`, `$80` and `$C0` matched. `mem/cartridge.cpp:954` tests bit 7; [model.rs](../../src/model.rs) accepts only the two standard CGB flags.

The baseline audit changed no emulator behavior, frozen inputs or release criteria. The follow-up above changes emulator behavior only.

## KEY0 and normal-speed HDMA

Black-box comparison on macOS ARM64, GB `8446a06` before the fixes, Lab `5d6e7f2`,
[Gambatte `c0d68b5` and pinned overrides](../../PLAN.md#pin-the-experiment).
No collection inputs. Generate the 35 [test cartridges](../../tests/lcd_edges.rs)
with `cargo test --locked --test lcd_edges export -- --ignored`. Build the release
export as in [compare.sh](../../tools/compare.sh). For each `target/lcd-edges/*`
use its reference, candidate and four reference options with `diff --frames 4`
(no movie or buttons). Run `--compare video`, `--compare system` and
`--compare video,audio,av,system --first-per-channel` separately.

First differences at step 1, reference vs port:

| Probe | Observation | Independent control |
| --- | --- | --- |
| `key-04-0.gb` | Pixel (0,0) `#000000` vs `#5a8200` | System matched all four steps |
| `key-04-0.gbc` | Pixel (0,0) `#0000ff` vs `#fffbff` | System matched all four steps |
| `key-04-27.gbc` | Also WRAM offset 1 (BGPD) `$1B` vs `$FF` | KEY0 `$00` and `$80` matched video and system on both models |
| `Arm-0.gbc` | WRAM `$004B` (HDMA5), `$00` vs `$02` | Video matched all four steps |
| `Read-0.gbc` | WRAM `$00FD` (second block), `$52` vs `$00` | Video matched all four steps |
| `Stop-0.gbc` | WRAM `$00DE` (second block), `$52` vs `$00` | Video matched all four steps |

KEY0 `$04` produced black DMG shades. On CGB the initial shade selectors
came from the first background byte and first two object bytes, not prior
FF47–49 writes. Subsequent BGP/OBP writes changed those readbacks and
remapped the original colors. Two adjacent sprites with opposing selectors
picked OBP by attribute bit 4. A changed BGPD byte replaced just its own
displayed color. These observations do not establish a full model switch.

Each DMA guest sweeps 0–114 NOPs at one SCX value (0–7), delaying HDMA5
arming, reading status or stopping the LCD. The guest copies three known
block heads back from VRAM after LCD stop; Lab does not expose reference
VRAM. On SCX 0, 56 versus 57 NOPs separated pending and retired requests
before a status read. For LCD stop it took 54 versus 55: `LD A,0` accounts
for two M-cycles. Stopping still sent one final block. Separately, arming
at 15 or 16 NOPs after LCD enable consumed two block addresses during
blocked drawing; the third head appeared on stop. One through four blocks
read back `$FE/$FF/$00/$01` immediately after arming at 15 NOPs. These
are instruction-level observations, not sub-dot measurements.

After the fixes **35/35 matched four steps each in all three runs**
(release export SHA-256 `d11e3e6c62d093a7cb804f76fa6c73241f9ea271d91c36095a53e6ccc2024c97`).
This covers 2,760 normal-speed delay/scroll cases plus the length and
palette guests. It does not certify sprite/window stalls during HDMA,
speed transitions, arbitrary mid-scanline palette writes or gameplay.
