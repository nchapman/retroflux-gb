# Optional TASVideos diagnostics

These 9 power-on replays (243,327 frames) are **not acceptance gates**.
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

## Match the reference profiles

On Apple Silicon, the Rust export at `0d4d4e1` matched pinned Gambatte
on all nine cases (243,327 frames) with the options below. This measures
video, audio and AV metadata, not RAM or hardware accuracy. Only the
input recording is complete for Donkey Kong Country; no credits post-roll
is included.

The project task above compares the candidate with its defaults. It
doesn't translate Gambatte options into Rust options. In particular,
`Auto` isn't the `GBA` startup signature requested by Oracle of Ages and
Shantae in these routes. To reproduce the matched run with the
[private inputs and pinned core](../setup.md), run from the repository root:

```sh
cargo build --locked --release -p retroflux-gb-libretro
lab=${RETROFLUX_LAB:-../retroflux/target/release/retroflux-lab}
compare_tas() {
    suite=$1
    shift
    "$lab" suite run ".retroflux/gameplay/$suite/lock.json" \
        --reference ../retroflux/target/compatibility/gambatte/gambatte_libretro.dylib \
        --candidate target/release/libretroflux_gb_libretro.dylib "$@"
}
compare_tas tas-gb
compare_tas tas-gb-pad --candidate-option retroflux_gb_opposing_directions=Enabled
compare_tas tas-gbc
compare_tas tas-gbc-agb --candidate-option retroflux_gb_opposing_directions=Enabled \
    --candidate-option retroflux_gb_model=GBA
```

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
