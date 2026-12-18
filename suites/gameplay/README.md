# Game Boy gameplay parity

Both v1 suites [now match](../../ROADMAP.md#what-weve-demonstrated).
The baseline sections below preserve the original failures for diagnosis.
For another system, see [how to choose and verify routes](../../docs/porting.md#start-before-the-port-can-boot).

[Install the private corpus](#install-the-private-corpus), then run from the
`retroflux-gb` root with `GB_SUITE` unset for DMG:

```sh
mise run suite:fast                    # Tetris and Super Mario Land
mise run suite:case -- super-mario-land # one case, same lock
mise run suite:full                    # all six cases
mise run suite:full -- --json > target/gameplay.json
```

Each replay task builds the release export under `target/aarch64-apple-darwin/`
(regardless of `CARGO_TARGET_DIR`) and invokes the sibling `retroflux-lab` CLI.
No player, network, firmware, user saves or checkpoints are needed to replay.
Exit **0** means the selected cases matched, **1** means a difference, **2**
means blocked or invalid. Only `full` measures the whole suite. Both full locks must match pinned
Gambatte for acceptance. `verify` includes shorter generated oracle probes;
`check` needs neither external games nor the oracle.

## 50-game recording suites (v2)

The [DMG plan](v2.json) covers 19 titles and the [Color plan](cgb-v2.json)
covers 29 more, plus two [live RTC diagnostics](cgb-rtc.json). They are additional diagnostics, not replacements for the
11 v1 release cases. Use sibling Retroflux Lab `2c936b8` with `.rfr` support
or a compatible build. The port itself needs no recording reader for these
tasks: Lab feeds identical inputs to the two libretro workers.

```sh
mise run suite:recordings                         # 48 frozen + 2 live (requires jq)
mise run suite:rtc                                # just Gold and Crystal
GB_SUITE=v2 mise run suite:fast                   # Tetris and Kirby
GB_SUITE=cgb-v2 mise run suite:case -- mario-golf
GB_SUITE=cgb-v2 mise run suite:full -- --json > target/cgb-v2.json
```

For a fresh setup, follow the [private corpus steps](#install-the-private-corpus)
with `GB_SUITE=v2` or `GB_SUITE=cgb-v2`. Install that plan's exact `.rfr`
files under `.retroflux/gameplay/$GB_SUITE/recordings/` instead of `movies/`.
Use the named archives under `roms/` (Game Boy for v2, Game Boy Color for
cgb-v2). Color also needs `dmg-roms/` for Pokémon Yellow. `suite:inspect`
can link both collections under `RETROFLUX_GB_ROMS` automatically. Review
its report before `suite:freeze`. The [DMG pins](v2.sha256) and
[Color pins](cgb-v2.sha256) cover the plan and local lock, including content
and recording identities. Never regenerate a reviewed route in place.

The decision player started from power-on. Goals and available buttons
varied between attempts; the selected recordings are not one unattended
batch. Milestones describe observed play, not success at the goal. Some
routes include long introductions, pauses or deaths. Crystal's selected
inputs were rechecked without model delays after a live timing divergence.
Gold and Crystal changed between Gambatte inspection and freeze. Install
both under `cgb-v2/recordings/` alongside the 29 frozen Color cases. Their
[checksums](cgb-rtc.sha256) pin inputs directly, not oracle observations.
`suite:rtc` compares the two cores live with the same four channels. A
match or difference is diagnostic only: deterministic verification is
blocked until both clocks are controlled. `suite:recordings` tries all
three groups and returns nonzero on any difference or execution error.

Like v1, compare video, audio, AV metadata and system RAM with the port's
normal settings. `suite:transitions` requires reset and full-context replay
on all 19 or 29 frozen routes. `suite:saves` coverage thresholds and the native
`.rfm` benchmark remain v1-only.

## CGB baseline

At `780b833` (sibling checkout `171b8ff`), DMG matched 6/6 and CGB differed
on 5/5. Neither suite was blocked. Both used the same macOS ARM64 export
(BLAKE3 `2bd13b890c6b4acfad6cd18a423bb67dbc3d5f5e316942330780d3cedecb563a`).

Set `GB_SUITE=cgb-v1` for the separate [Color plan](cgb-v1.json):

```sh
(
  export GB_SUITE=cgb-v1
  mise run suite:fast                       # Mario Deluxe + Tetris DX
  mise run suite:full                       # all five, strict comparison
  mise run suite:transitions                # independent lifecycle probes
  mise run suite:transitions -- tetris-dx --json
  mise run bench:gameplay                   # native SDK timing, not parity
)
```

## Lifecycle coverage

Build sibling Lab at `7025ff9` (`cargo build --locked --bin retroflux-lab`).
Run both checks for each reviewed lock, in addition to `suite:full`:

```sh
for suite in v1 cgb-v1; do
    GB_SUITE=$suite mise run suite:transitions || exit 1
    GB_SUITE=$suite mise run suite:saves || exit 1
done
```

- **Transitions** requires reset and full-context replay on all six DMG
  and five CGB routes. Check WRAM and VRAM immediately after restore and
  after each of 60 steps from the midpoint. Single-case and fast runs
  omit the whole-suite minimums.
- **Saves** finds the first change to persistent bytes, then replays up to
  60 steps **ending** there, including save RAM in the memory comparison.
  Require ownership, cold battery transfer and full-context replay on at
  least one DMG and five CGB cases. Five DMG games without saves skip.
  Pokémon Red first changed at step 503; the five Color routes changed
  within 23 steps. Discovery therefore cannot replace midpoint replay.

Both use `--host-owned-saves`: state-only load must preserve current save
RAM and RTC, while exact playback uses checkpoint storage in a separate
worker. Append `-- --json` to inspect `transition_coverage`. A skip isn't
evidence; an unmet minimum exits 2 even if every case says pass.

See [Tetris DX](../../docs/investigations/cgb-parity.md#tetris-dx-what-does-restore-include) for the
original state-only playback comparison and why it still differs.

The `qwen4-35b-a3b` decision player chose all inputs from power-on on
pinned Gambatte, 128 decisions per case. The [presets](cgb-presets.json)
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

[Transition probes](https://github.com/nchapman/retroflux/blob/main/docs/suites.md#check-lifecycle-transitions)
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

## Install the private corpus

The instructions below default to DMG. For Color, export `GB_SUITE=cgb-v1`,
substitute `cgb-v1` for `v1` in all paths, use the **five** reviewed CGB
movies and the `Nintendo - Game Boy Color` folder. [cgb-v1.sha256](cgb-v1.sha256)
pins the Color plan and private lock. Do not generate replacements in either
reviewed suite.

1. Build the CLI and provision the [pinned Gambatte library](../../PLAN.md#pin-the-experiment):
   `(cd ../retroflux && mise run build && mise run gambatte:fetch)`. Use a
   trusted Lab CLI with `suite` support (default `../retroflux/target/debug/retroflux-lab`,
   override `RETROFLUX_LAB`). Workers use Auto, no firmware, the internal
   GB - DMG palette, disabled CGB correction and sinc audio. Port defaults.
2. Obtain the six reviewed `.rfm` files from the local corpus owner. Put
   them in `.retroflux/gameplay/v1/movies/` using the IDs in [v1.json](v1.json),
   e.g. `tetris.rfm`. New playthroughs **cannot** replace these exact inputs.
3. Supply the named game ZIPs in `.retroflux/gameplay/v1/roms/` (a directory
   symlink is fine). On first inspection the task can link the `Nintendo - Game Boy`
   folder under `RETROFLUX_GB_ROMS` instead, using the same default as the
   smoke tests. Use only lawfully available content.
4. Restore the approved `lock.json` beside `movies/`, or recreate it from
   the original movies with `mise run suite:inspect`, review the results,
   then `mise run suite:freeze`. Inspection replays the reference twice and
   writes `review.json`. Freeze checks the reviewed observations with two more
   replays and won't replace a lock. [v1.sha256](v1.sha256) pins the plan and
   complete lock. If the check fails, verify the inputs and build; don't
   update the pin to accept a different recording. Move the rejected local
   `lock.json` aside before repeating inspection and freeze.

Keep private files in ignored `.retroflux/` or `target/`. The lock pins game
content, input checksums, effective options and observations including WRAM.
The controls, not those observations, are the replay data.

## Record CGB gameplay with the decision player

Use a fresh `cgb-` suite name. This selects [CGB presets](cgb-presets.json)
and the `Nintendo - Game Boy Color` collection under `RETROFLUX_GB_ROMS`
(default `~/Desktop`). Generation requires the model player; there is no
fallback to novelty or scripted inputs. Set `DECISION_URL` to the full
trusted decision endpoint as described in the [playtester guide](https://github.com/nchapman/retroflux/blob/main/docs/playtest.md).
Only goals, recent actions and screen previews go to the player, not ROMs
or save states.

```sh
(
  export GB_SUITE=cgb-trial-01 GB_PLAYER=model
  mise run suite:generate
  mise run suite:inspect
)
```

Each route starts from power-on on pinned Gambatte. A verified movie proves
repeatability, not progress. Review the gameplay before adding milestones,
tags and a lock. For a single pilot, append `-- mario-deluxe` to generation.
Use individual IDs for the remaining cases; generation won't overwrite movies.

## Prepare new routes separately

[Presets](presets.json) are generation recipes, **not** the v1 inputs or
milestones. Use a new name (lowercase ASCII letters, digits, hyphens or
underscores); generation is forbidden in v1, cgb-v1 and frozen suites. The `cgb-` prefix
is reserved for model-driven Color runs.

```sh
# Use a subshell so later acceptance runs still default to v1.
(
  export GB_SUITE=trial-01
  mise run suite:generate   # offline novelty player; all presets
  mise run suite:inspect
  # Review before proceeding. Edit the local plan, not v1.json.
)
```

For a single route use `GB_SUITE=trial-02 mise run suite:generate -- tetris`.
Remove unrecorded cases from that local plan before inspection. Only an
explicit `GB_PLAYER=model` uses `DECISION_URL` and sends goals and previews
to the trusted decision server. Each case uses a fresh power-on session.

Watch the recordings with the same options and empty system directory as
[the suite](https://github.com/nchapman/retroflux/blob/main/docs/suites.md#review-then-freeze). In
`.retroflux/gameplay/<name>/plan.json`, retain useful cases, label actual
milestones with one-based frame numbers, and add coverage tags and required
tags. A failed attempt can still exercise a useful transition. With the same
`GB_SUITE` set, run `mise run suite:freeze` then `mise run suite:full`.
Review scope changes and new pins separately before adopting another version.
