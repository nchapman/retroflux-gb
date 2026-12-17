# Game Boy gameplay parity

Run from the `retroflux-gb` root on macOS ARM64. With the local corpus installed:

```sh
mise run suite:fast                    # Tetris and Super Mario Land
mise run suite:case -- super-mario-land # one case, same lock
mise run suite:full                    # all six cases
mise run suite:full -- --json > target/gameplay.json
```

Each replay task builds the release export under `target/aarch64-apple-darwin/`
(regardless of `CARGO_TARGET_DIR`) and invokes the sibling Retroflux CLI.
No player, network, firmware, user saves or checkpoints are needed to replay.
Exit **0** means the selected cases matched, **1** means a difference, **2**
means blocked or invalid. Only `full` measures the whole suite. These are
strict diagnostics, separate from `check`, `verify` and hardware conformance.

## First measurement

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

These are [timing regressions](../../TIMING.md), not title-specific rules.
The movies establish agreement on these DMG routes, not hardware accuracy
or CGB gameplay parity. Keep the lock and all four comparisons intact.

## Install the private corpus

1. Build the CLI and provision the [pinned Gambatte library](../../PLAN.md#pin-the-experiment):
   `(cd ../retroflux && mise run build && mise run gambatte:fetch)`. Use a
   trusted CLI with `suite` support (default `../retroflux/target/debug/retroflux`,
   override `RETROFLUX_CLI`). Workers use Auto, no firmware, the internal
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

## Prepare new routes separately

[Presets](presets.json) are generation recipes, **not** the v1 inputs or
milestones. Use a new name (lowercase ASCII letters, digits, hyphens or
underscores); generation is forbidden in v1 and frozen suites.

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
[the suite](../../../retroflux/docs/suites.md#review-then-freeze). In
`.retroflux/gameplay/<name>/plan.json`, retain useful cases, label actual
milestones with one-based frame numbers, and add coverage tags and required
tags. A failed attempt can still exercise a useful transition. With the same
`GB_SUITE` set, run `mise run suite:freeze` then `mise run suite:full`.
Review scope changes and new pins separately before adopting another version.
