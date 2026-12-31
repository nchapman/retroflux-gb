# Gameplay parity history

These measurements describe the builds named below, not current failures.
Both acceptance locks [later matched](../../ROADMAP.md#what-weve-demonstrated).
See [current results](results.md) and [replay instructions](README.md).

## CGB baseline

At `780b833` (sibling checkout `171b8ff`), DMG matched 6/6 and CGB differed
on 5/5. Neither suite was blocked. Both used the same macOS ARM64 export
(BLAKE3 `2bd13b890c6b4acfad6cd18a423bb67dbc3d5f5e316942330780d3cedecb563a`).

The `qwen4-35b-a3b` decision player chose all inputs from power-on on
pinned Gambatte, 128 decisions per case. The [presets](presets/cgb.json)
include Top Gear Pocket 2, excluded from the lock because it stayed in menus.
The five retained movies cover 18,944 frames (6,656 fast). Goals describe
intent; milestones describe what the player actually reached. All five
passed double replay at inspection and again at freeze.

At `7e94f26` with Retroflux `76af24e`, strict comparison reported **0 matched,
5 differed, 0 blocked**. First differing steps from `diff --first-per-channel`
using the same options and movies follow. AV metadata matched throughout.

| Case | Frames | Video | Audio | WRAM | Reviewed event |
| --- | ---: | ---: | ---: | ---: | --- |
| `mario-deluxe` | 3,072 | 450 | 9 | 194 | Lost lives and restarted World 1-1 |
| `tetris-dx` | 3,584 | 917 | 899 | 917 | Marathon stack near the top at 192 points |
| `zelda-dx` | 5,120 | match | 2 | match | Talked to Marin and examined a pot |
| `mario-golf` | 4,096 | 40 | 3 | 3 | Character creation and Director’s Office, no tee shot |
| `pokemon-pinball` | 3,072 | 416 | 404 | 194 | Ball saved and end-of-ball bonus |

The combined rerun at `780b833` stopped at the same earliest step in
each row. These are reference → port values, not new full per-channel runs:

- **Zelda DX, 2:** 567 → 566 stereo pairs. Start with the step boundary.
- **Mario Golf, 3:** left sample 575, −109 → −108; WRAM offset `$04C0`, `00` → `80`.
- **Mario Deluxe, 9:** left sample 274, 3 → 2.
- **Pokémon Pinball, 194:** WRAM offset `$1FEF`, `42` → `3A`.
- **Tetris DX, 899:** left sample 116, 1 → 0.

[Transition probes](https://github.com/nchapman/retroflux-sdk/blob/89f5a67b81629aa1133f30fd260a24df1c7f2566/docs/suites.md#check-lifecycle-transitions)
run separately. The rerun at `780b833` reproduced the original outcomes.
All five changed battery RAM and passed cold transfer. Four
passed same-core state replay; Tetris DX video differed at step 1,794 after
restoring at 1,792. Tetris DX and Pinball passed reset. The other three
differed in audio **before** reset, so their post-reset behavior is untested.
These are not disk persistence or cross-core state compatibility checks.

The original three paired release `suite bench` trials averaged 160.95 µs/frame for the
port vs 67.76 for Gambatte on macOS ARM64. This measures different output,
not equivalent work. Candidate BLAKE3:
`a95a6c98bb9d576ed068688f6c9ed33352f7cc3cc058f63a70f9de6b435aad52`.
See [Color results](../../docs/timing.md#color-results) for timings after optimization.

## DMG first measurement

At `f0d6e1a` with Retroflux `2ee30d8`, **1 matched, 5 differed, 0 blocked**.
Fast: 4,224 input frames available. Full: 18,848. Each comparison stops at
its first mismatch. The table gives the first differing step **per channel**
from separate `diff` runs; `match` means through the end of the movie. AV
metadata matched throughout all six. A channel match doesn't waive another
channel's failure.

| Case | Frames | Video | Audio | WRAM | Reviewed event |
| --- | ---: | ---: | ---: | ---: | --- |
| `tetris` | 3,072 | match | 1,046 | 1,045 | Game over, second game |
| `super-mario-land` | 1,152 | 128 | 87 | 89 | Jump, collision and respawn |
| `pac-man` | 2,048 | match | match | match | 640 points after losing a life |
| `kirbys-dream-land` | 2,816 | match | 533 | match | Flight and scrolling, stalled below a star |
| `pokemon-red` | 7,680 | 2,534 | match | match | SNES dialogue, downstairs room |
| `catrap` | 2,080 | 570 | match | match | Round 2 clear, PLAY 3 menu |

The first audio difference was Super Mario Land sample 464 left at frame 87
(−12 on Gambatte vs −11 on the port). Catrap first differed at pixel (24, 5)
at frame 570. See the [trace workflow](../../PLAN.md#comparing-with-gambatte).

## Matching baseline

With Retroflux `65629f9` and the same v1 lock, **6 matched, 0 differed,
0 blocked**. Both the combined comparison and 24 separate channel replays
matched through every frame count above: 18,848 frames each for video,
stereo audio, physical WRAM and AV metadata. The tested macOS ARM64 export's
BLAKE3 was `6be9105d57eab6cc809451ed943742bd7f88590a7241ae88450b3d9fcb73da43`.

The first differing output wasn't always the first timing error:

- **Super Mario Land and Kirby's Dream Land:** timer interrupt entry was
  four CPU ticks late at frames 83 and 533 respectively, shifting sound
  register writes. Correcting timer access and reload timing fixed the
  audio without changing the mixer or resampler.
- **Tetris:** a STAT poll changed the return address pushed to WRAM at
  frame 1,045. A later difference at 2,044 exposed the line 153 wrap.
  A separate STAT probe with all eight fine-scroll offsets also caught a
  transient Super Mario Land trace difference at frame 129. After the fix,
  the first 500,000 Super Mario Land instruction fetches matched.
- **Catrap and Super Mario Land:** mid-line SCX writes change future tile
  lookups, not pixels already queued. **Pokémon Red** exposed a window moved
  behind the beam at frame 2,534 and a palette write at 6,541.

These are [timing regressions](../../docs/timing.md), not title-specific rules.
The movies establish agreement on these DMG routes, not hardware accuracy
or CGB gameplay parity. Keep the lock and all four comparisons intact.

## Selection of the 50 recordings

The decision player started from power-on. Goals and available buttons
varied between attempts; the selected recordings are not one unattended
batch. Milestones describe observed play, not success at the goal. Some
routes include long introductions, pauses or deaths. Crystal's selected
inputs were rechecked without model delays after a live timing divergence.
Gold and Crystal changed between Gambatte inspection and freeze.
Their inputs are pinned for [live diagnostics](diagnostics/rtc.json), not frozen as deterministic observations.

## Save discovery on the acceptance locks

Pokémon Red first changed persistent bytes at step 503; the five Color routes
changed within 23 steps. Discovery therefore cannot replace midpoint replay.
See [lifecycle coverage](README.md#lifecycle-coverage) for the separate checks.
