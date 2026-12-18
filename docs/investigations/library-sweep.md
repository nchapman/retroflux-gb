# Library boot sweep and Gambatte source audit

## Follow-up after emulator fixes

**1,972 of 1,974** supported images matched for all 600 steps using the same reference, options and channels. Two complete runs gave identical statuses and reports. All 1,753 baseline matches held. Video, audio and AV metadata matched on all 1,974. The two remaining WRAM differences are MBC3 seconds reads, one per model. They count as differences, not exemptions.

- The release export for this run had SHA-256 `fa7b7f824e81863318e78ad157b9e52aca5ad18f5fc0cf099136789b19d7602c`. The [baseline](#baseline) below retains the original breakdown.
- Traces led to LCD sampling across speed switches, window and sprite fetch timing, interrupt arbitration, DMA, serial shifts, startup state, prolonged LCD restarts and noise-channel clocks. An audio mismatch sometimes followed a different STAT poll, not a mixer error.
- All 25 four-step system probes, including the [original reductions](#source-audit-reduced-probes) and controls, now match. This checks KEY0 readback, not complete palette switching. A separate DMG-only KEY0 write still produced a video difference. Other HDMA phases, including normal-speed request timing, need more probes.

### Native liveness tradeoff

The separate fixed-dot smoke test now passes **1,972 of 1,974** supported images, down from 1,974. These are **not** the two RTC cases. Two DMG MBC2 images still retired instructions but showed no nonuniform frame in the last 300 steps. Both previously drew pictures. Independent video callback checks also found no late picture on pinned Gambatte or the export. The MBC2 decoder now follows Gambatte's `P & 0x6100` register selection and explicit bank-zero mapping. Matching these two boots is not evidence that they are playable.

### Remaining clock differences

At GB `5ff0b06`, the first differences occurred at steps 60 and 61. Both guests selected register `$08` and read seconds through `$A000`. In a separate diagnostic, pausing the host for two seconds before step 58 changed the reference observation from 0 to 2. The port returned 1 with or without the pause. Gambatte's `mem/rtc.cpp` samples `std::time(0)`; the port then counted emulated dots. No button sequence, save or comparison setting changed for the sweep. Playback now defaults to [real time](../save-states.md#cartridge-clocks). Both probes now read 0 without the pause and 2 after it on the port too. Two new strict live sweeps matched 1,973/1,974 (one MBC3 WRAM difference at step 547) and 1,974/1,974. Independent live runs can still cross a second boundary at different steps. A deterministic parity claim needs a common, controlled clock.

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
- **Serial without a peer.** On both models write `SB=3C`, `SC=81`, then `LD B,$90; DEC B; JR NZ,-3`. Read SB: `$CF` vs `$3C`. Instead overwrite SB with zero after the loop and wait another `$FF` iterations: `$0F` vs `$FF`. `gambatte-memory.cpp:253–300` shifts in ones progressively; [serial.rs](../../src/serial.rs) sets `$FF` at completion. This doesn't require link play.
- **HuC3 status.** Type `$FE`, RAM size code 2, write `$0D` to `$0000` and read `$A000`: `$01` vs `$FF`. Compare `mem/huc3.cpp:119–178` with [huc3.rs](../../src/cartridge/huc3.rs). The port's mailbox handshake is deliberate. Check real boot and clock sequences before changing it; all six HuC3 images matched this short boot window.
- **CGB mode.** Write `$04` to `$FF4C` and read it back: `$04` vs `$FF`. Compare `gambatte-memory.cpp:1103–1118` with [bus.rs](../../src/bus.rs). Separately, header `$143=$81` differed at power-on, while `$00`, `$80` and `$C0` matched. `mem/cartridge.cpp:954` tests bit 7; [model.rs](../../src/model.rs) accepts only the two standard CGB flags.

The baseline audit changed no emulator behavior, frozen inputs or release criteria. The follow-up above changes emulator behavior only.
