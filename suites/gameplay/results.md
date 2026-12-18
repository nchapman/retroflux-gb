# Recording results

**All 48 frozen compatibility recordings matched pinned Gambatte end to end.**
Lab compared video, stereo audio, AV metadata and system RAM at every step.
No comparison tolerances, inputs or reference options changed.

| Lock | Matched | Steps compared | Failed | Blocked |
| --- | ---: | ---: | ---: | ---: |
| DMG (`v2`) | 19/19 | 64,226 | 0 | 0 |
| Color (`cgb-v2`) | 29/29 | 187,645 | 0 | 0 |
| **Total** | **48/48** | **251,871** | **0** | **0** |

These recordings are separate from the 11 [acceptance routes](README.md).
No recording was promoted or substituted. A match covers the recorded path,
not the entire game.

To reproduce, [install the private inputs](setup.md) and run
`mise run lab -- suite run --group compatibility`. For details use
`mise run lab -- suite run --suite v2 --case gradius --json` or substitute the
Color lock `cgb-v2` and a Color route ID. Select the lock explicitly for
titles that also have acceptance movies.

## What changed

The initial build (`4f41a88`) matched 11 recordings. Clipped window timing
and joypad selection brought that to 13 at `a668834`. The remaining 35
differences disappeared after correcting device timing. Examples:

- **Wave Race:** the LCD samples the tile map, tile planes and fine scroll
  at different times. A later register write must not replace an earlier
  sample. Sprite fetches can stall pixel output while tile reads continue.
- **Donkey Kong Country:** the first symptom was audio. An HBlank DMA
  block had interrupted an HDMA5 read. Deferring the block to instruction
  retirement moved the first difference to system RAM. Subsequent blocks
  also need a fresh CPU deadline after an immediate transfer.
- **Top Gear Pocket 2:** at double speed, STAT and TIMA can both become
  visible in one CPU machine cycle. Which one fired first determines
  which interrupt the CPU handles.

See [timing](../../docs/timing.md) for the tested boundaries and
[save states](../../docs/save-states.md) for changes to mid-frame snapshots.

## Reading the route tables

Every route below now matches for all listed steps. The last two columns
preserve the **historical** first differing step (one-based) and channels
at `a668834`: 6/19 DMG and 7/29 Color already matched that build.

## DMG (`v2`)

| Route | Matched steps | First difference at `a668834` | Channels then |
| --- | ---: | ---: | --- |
| tetris | 2560 | 1018 | audio |
| super-mario-land | 1920 | match | — |
| super-mario-land-2 | 2304 | 334 | audio |
| zelda | 5376 | 89 | video |
| pokemon-red | 5376 | 3715 | audio |
| kirbys-dream-land | 3072 | match | — |
| kirbys-dream-land-2 | 3150 | match | — |
| wario-land | 3588 | 3135 | audio |
| donkey-kong | 3072 | 2363 | audio |
| metroid-2 | 3072 | 1262 | audio |
| dr-mario | 2048 | match | — |
| castlevania-2 | 3072 | 1298 | video |
| contra | 2560 | 1319 | audio |
| gradius | 2560 | match | — |
| f1-race | 3584 | 1018 | video, system |
| wave-race | 3584 | 1251 | video |
| final-fantasy-adventure | 5376 | match | — |
| sword-of-hope | 5376 | 2774 | video |
| prehistorik-man | 2576 | 1222 | system |

## Color (`cgb-v2`)

| Route | Matched steps | First difference at `a668834` | Channels then |
| --- | ---: | ---: | --- |
| pokemon-yellow | 7424 | 531 | system |
| tetris-dx | 2560 | match | — |
| zelda-dx | 5376 | match | — |
| pokemon-pinball | 3328 | match | — |
| wario-land-2 | 9180 | match | — |
| game-and-watch-gallery-2 | 5376 | 1963 | video |
| dragon-warrior-monsters | 5376 | match | — |
| r-type-dx | 2560 | 339 | video |
| pokemon-trading-card-game | 12711 | 2112 | audio |
| bomberman-quest | 7920 | 605 | audio |
| oracle-of-ages | 5376 | 1281 | video |
| oracle-of-seasons | 5376 | 1406 | video |
| mario-deluxe | 3072 | 1082 | video |
| wario-land-3 | 13080 | 11042 | video |
| shantae | 8112 | 1140 | system |
| metal-gear-solid | 10080 | 9122 | system |
| mario-tennis | 5148 | 4533 | system |
| mario-golf | 11640 | match | — |
| pokemon-puzzle-challenge | 3924 | 245 | system |
| pokemon-card-gb-2 | 18170 | 502 | system |
| donkey-kong-country | 3584 | 770 | system |
| wendy | 3072 | 300 | system |
| river-king-2 | 5376 | match | — |
| warlocked | 2560 | 1086 | audio |
| cannon-fodder | 5376 | 553 | video |
| perfect-dark | 5376 | 177 | system |
| top-gear-pocket-2 | 4224 | 678 | system |
| alone-in-the-dark | 6912 | 1696 | audio |
| fish-files | 5376 | 409 | video, audio, system |

## Live RTC diagnostics

At `4f41a88` Gold differed in audio and system RAM at step 14; Crystal
differed in system RAM at step 14. Neither is a frozen result. Clock control
is missing; do not infer that the clock caused every difference.

## Build identities

BLAKE3 reported by Lab for both frozen comparisons:

- Gambatte: `c8d8064c4ffd70f4b17527c4e672a39ffa5de45ec99bb569a1156de60692dd9e`
- Matching Rust export: `99556e3bef2b14c9909579a7b91e679e8072f474729fa2c14736d2abab4341fe`
- Rust export at `a668834`: `2ecbef08bb2804f933b7885d0c9c91d3840fdd1f72333cf957885bd3bda6636b`
- Original Rust export: `979262bf1a591bc871ee5b0a32edb8073c446551b83a93cf57911d2b4c40adc9`
