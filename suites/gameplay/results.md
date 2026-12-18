# Recording baseline

At `4f41a88`, **11 of 48 frozen compatibility recordings matched** pinned
Gambatte: 4/19 DMG and 7/29 Color. The other 37 differed; none were blocked.
These are additional inputs, **not** the 11 [acceptance routes](README.md).
A shared title does not imply the same path through the game. No recording
was promoted or substituted.

Lab `2c936b8` compared video, audio, AV metadata and system RAM at every
step up to the first difference. The two plans contain 251,871 steps, not
all reached. Frame numbers are one-based. A match means the entire recording
matched, not that a game is fully compatible. Differences list all channels
reported at the first differing step, not a diagnosis.

To reproduce, [install the private inputs](setup.md) and run
`mise run suite:compatibility`. For details use
`GB_SUITE=v2 mise run suite:case -- gradius --json` or substitute the
Color lock `cgb-v2` and a Color route ID. Select the lock explicitly for
titles that also have acceptance movies.

## Where to start

- **System RAM:** Gradius (step 8) and Final Fantasy Adventure (12) are
  short reproductions. Check the first differing write before tracing a
  later visible symptom.
- **Audio:** distinguish a different sample count from different values.
  Super Mario Land 2, Bomberman Quest and Alone in the Dark have different
  counts. Several other recordings differ by one sample unit; no tolerance
  was applied.
- **Video:** Wave Race (48) and Zelda (89) provide early pixel differences.
  F1 Race and Fish Files also differ in other channels on the same step.

## DMG (`v2`)

| Route | Planned steps | First difference | Channels |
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
| gradius | 2560 | 8 | system |
| f1-race | 3584 | 1018 | video, system |
| wave-race | 3584 | 48 | video |
| final-fantasy-adventure | 5376 | 12 | system |
| sword-of-hope | 5376 | 2774 | video |
| prehistorik-man | 2576 | 1222 | system |

## Color (`cgb-v2`)

| Route | Planned steps | First difference | Channels |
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
| donkey-kong-country | 3584 | 60 | audio |
| wendy | 3072 | 300 | system |
| river-king-2 | 5376 | match | — |
| warlocked | 2560 | 1086 | audio |
| cannon-fodder | 5376 | 553 | video |
| perfect-dark | 5376 | 177 | system |
| top-gear-pocket-2 | 4224 | 678 | system |
| alone-in-the-dark | 6912 | 1696 | audio |
| fish-files | 5376 | 409 | video, audio, system |

## Live RTC diagnostics

On this run Gold differed in audio and system RAM at step 14; Crystal
differed in system RAM at step 14. Neither is a frozen result. Clock control
is missing; do not infer that the clock caused every difference.

## Build identities

BLAKE3 reported by Lab for both frozen comparisons:

- Gambatte: `c8d8064c4ffd70f4b17527c4e672a39ffa5de45ec99bb569a1156de60692dd9e`
- Rust export: `979262bf1a591bc871ee5b0a32edb8073c446551b83a93cf57911d2b4c40adc9`
