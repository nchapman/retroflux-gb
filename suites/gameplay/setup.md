# Set up gameplay replay

Use Apple silicon macOS and the [project toolchain](../../docs/quality.md#without-game-files).
Run commands from the `retroflux-gb` root unless noted. Keep private files in
ignored `.retroflux/` or `target/`. Use only lawfully available game content.

## Choose a Lab build

Provision the [pinned Gambatte library](../../PLAN.md#pin-the-experiment) with
`(cd ../retroflux && mise run gambatte:fetch)`. Build `cargo build --locked --bin retroflux-lab`
in a Retroflux checkout at the [Cargo pin](../../Cargo.toml), `4ae5e8e`.
One build handles both legacy `.rfm` and compressed `.rfr` inputs. Set
`RETROFLUX_LAB` to override `../retroflux/target/debug/retroflux-lab`.

The [project manifest](../../retroflux.toml) names the oracle digest, modes,
plans, pins and lifecycle requirements. The mise tasks explicitly authorize
the usual oracle and freshly built export via a temporary paths file.
They never load a local file or trace adapter from the checkout implicitly.

Lab feeds
identical inputs to two libretro workers. Use Auto, no firmware, the internal
GB - DMG palette, disabled CGB correction and sinc audio on Gambatte, and
port defaults. Replay needs no player, network, user saves or checkpoints.

## Install the private corpus

The public plan names describe purpose and model. **Keep the private directory
names below** under `.retroflux/gameplay/`. Each plan lists the exact relative
paths for its archives and inputs.

| Public plan | Pins | Private directory | Inputs |
| --- | --- | --- | --- |
| [Acceptance DMG](acceptance/dmg.json) | [SHA-256](acceptance/dmg.sha256) | `v1/` | 6 `movies/*.rfm` |
| [Acceptance Color](acceptance/cgb.json) | [SHA-256](acceptance/cgb.sha256) | `cgb-v1/` | 5 `movies/*.rfm` |
| [Compatibility DMG](compatibility/dmg.json) | [SHA-256](compatibility/dmg.sha256) | `v2/` | 19 `recordings/*.rfr` |
| [Compatibility Color](compatibility/cgb.json) | [SHA-256](compatibility/cgb.sha256) | `cgb-v2/` | 29 `recordings/*.rfr` |
| [Live RTC](diagnostics/rtc.json) | [SHA-256](diagnostics/rtc.sha256) | `cgb-v2/` | 2 more `recordings/*.rfr` |

1. Obtain the exact reviewed inputs from the corpus owner, for example
   `.retroflux/gameplay/v1/movies/tetris.rfm`. Never regenerate them in place.
2. Supply the named ZIPs under each directory’s `roms/` (a symlink is fine).
   For `cgb-v2`, manually link `dmg-roms/` for Pokémon Yellow. `suite:inspect`
   can link the `Nintendo - Game Boy` and `Nintendo - Game Boy Color` folders
   under `RETROFLUX_GB_ROMS` (default `~/Desktop`) if those links are missing.
3. Restore the approved `lock.json` in each frozen suite directory. **RTC has
   no lock**: Gold and Crystal share the Color directory but their checksums
   pin the inputs directly, not oracle observations. No `jq` is needed for RTC.
4. Check paths and pins with `mise run suite:doctor`, then [run the selected checks](README.md). The frozen pins cover the plan and
   private lock, including content, inputs, effective options and observations
   such as WRAM. The controls, not the observations, are the replay data.

### Recreate a missing lock

Only with the original inputs, select one of the four frozen suites, for example:

```sh
GB_SUITE=cgb-v2 mise run suite:inspect
# Review .retroflux/gameplay/cgb-v2/review.json and the recordings before freezing.
GB_SUITE=cgb-v2 mise run suite:freeze
```

If the original review exists, check it and skip inspection. Lab will not
overwrite an existing review or lock. Freeze publishes a restored lock only
if its bytes match the approved digest, including legacy movie layouts.
If restoration fails, recover the original artifacts. Do not change the pin.

## Record CGB gameplay with the decision player

Use a fresh `cgb-` suite name. This selects [CGB presets](presets/cgb.json)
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
Use a fresh trial name for each attempt; generation won't replace an existing plan.

## Prepare new routes separately

[Presets](presets/dmg.json) are generation recipes, **not** the v1 inputs or
milestones. Use a new name (lowercase ASCII letters, digits, hyphens or
underscores); generation is forbidden in reviewed or frozen suites. The `cgb-` prefix
is reserved for model-driven Color runs.

```sh
# Use a subshell so later acceptance runs do not inherit the trial name.
(
  export GB_SUITE=trial-01
  mise run suite:generate   # offline novelty player; all presets
  mise run suite:inspect
  # Review before proceeding. Edit the local plan, not the public plan.
)
```

For a single route use `GB_SUITE=trial-02 mise run suite:generate -- tetris`.
Lab copies only the selected route into that trial’s plan. Only an
explicit `GB_PLAYER=model` uses `DECISION_URL` and sends goals and previews
to the trusted decision server. Each case uses a fresh power-on session.

Watch the recordings with the same options and empty system directory as
[the suite](https://github.com/nchapman/retroflux/blob/main/docs/suites.md#review-then-freeze). In
`.retroflux/trials/<name>/plan.json`, retain useful cases, label actual
milestones with one-based frame numbers, and add coverage tags and required
tags. A failed attempt can still exercise a useful transition. With the same
`GB_SUITE` set, run `mise run suite:freeze`. Replay the resulting private lock
with Lab’s [explicit suite command](https://github.com/nchapman/retroflux/blob/main/docs/suites.md), not `suite:full` (reviewed suites only).
Review scope changes and new pins separately before adopting another version.
