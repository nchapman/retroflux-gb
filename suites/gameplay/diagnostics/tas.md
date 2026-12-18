# Optional TASVideos diagnostics

These 9 power-on replays (243327 frames) are **not acceptance gates**.
They compare video, audio and AV timing against the pinned reference.
The Donkey Kong Country case uses the full movie and ends on the ship. All other cases are
reviewed excerpts, not claims of full synchronization with the original emulator.

With the private assets installed and a trusted candidate already built:

```sh
mise run verify:tas
mise run lab -- suite run --suite tas-gb --case tas-catrap
```

Only the listed suites run. Reference options are frozen per plan;
the candidate uses the project mode settings. The pad and AGB profiles allow opposing directions; AGB also selects GBA hardware in Gambatte.

## Sources and cut points

Shift adds (+) or removes (−) leading neutral frames only. The length
includes this adjustment. The plan labels observed milestones.

| Suite | Case | TASVideos publication and authors | Shift | Frames |
| --- | --- | --- | ---: | ---: |
| tas-gb | tas-catrap | [4461M](https://tasvideos.org/4461M) GB Catrap by MattyXB & Alyosha | 0 | 5400 |
| tas-gb | tas-kirby-2 | [2841M](https://tasvideos.org/2841M) GB Kirby's Dream Land 2 "100%" by 0xwas | 0 | 8000 |
| tas-gb | tas-joker | [4322M](https://tasvideos.org/4322M) GB Batman: Return of the Joker by adelikat & Alyosha | 0 | 3000 |
| tas-gb-pad | tas-batman | [4507M](https://tasvideos.org/4507M) GB Batman: The Animated Series by Exonym | -334 | 8400 |
| tas-gb-pad | tas-wario | [2746M](https://tasvideos.org/2746M) GB Wario Land: Super Mario Land 3 by McHazard | 0 | 2949 |
| tas-gb-pad | tas-legends | [4286M](https://tasvideos.org/4286M) GB Castlevania Legends "100%" by strizer86 | -331 | 4200 |
| tas-gbc | tas-dkc | [4809M](https://tasvideos.org/4809M) GBC Donkey Kong Country by DeathKontrol | 0 | 149778 |
| tas-gbc-agb | tas-ages | [3127M](https://tasvideos.org/3127M) GBC The Legend of Zelda: Oracle of Ages by scorpianman42 | 0 | 55000 |
| tas-gbc-agb | tas-shantae | [5040M](https://tasvideos.org/5040M) GBC Shantae by arandomgameTASer | -185 | 6600 |

Each private `.retroflux/gameplay/<suite>/` contains the original
publication ZIPs under `sources/`, the game and recording files named in
the plan, and the approved `lock.json`. From the repository root,
`shasum -a 256 -c suites/gameplay/diagnostics/tas*.sha256` checks the
archives, public plans and private locks. Lab verifies replay assets.
Keep all private assets out of Git.
