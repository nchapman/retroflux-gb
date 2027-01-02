# Set up gameplay replay

Use Apple silicon macOS and the [project toolchain](../../docs/quality.md#without-game-files).
Run commands from the `retroflux-gb` root unless noted. Keep private files in
ignored `.retroflux/` or `target/`. Use only lawfully available game content.

## Choose a Lab build

Provision the [pinned Gambatte library](../../PLAN.md#pin-the-experiment) with
`(cd ../retroflux && mise run gambatte:fetch)`. Run `mise run doctor:public`
(equivalently `mise run lab -- doctor --public`) to validate public plans and
pins without private files or a candidate build. [The launcher](../../tools/lab.sh)
installs Lab at the [launcher pin](../../tools/lab.sh) on first use and
reuses it under `$XDG_CACHE_HOME` (default `~/.cache`). Set `RETROFLUX_LAB`
only to override it with a trusted executable. This revision supports both
legacy `.rfm` and compressed `.rfr` inputs.

The [project manifest](../../retroflux.toml) names the oracle digest, modes,
plans, pins and lifecycle requirements. Review [the macOS paths](macos-arm64.toml)
and binaries before trusting private tasks. `mise run lab -- …` builds the export
and passes that file explicitly with `--local` for private project checks.
`mise run lab -- suite list` needs neither an export nor local configuration.

For the original suites, Lab feeds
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
| [Shared DMG](acceptance/shared-gb.json) | [SHA-256](acceptance/shared-gb.sha256) | `shared-gb/` | 100 `recordings/*.rfr` |
| [Shared Color](acceptance/shared-gbc.json) | [SHA-256](acceptance/shared-gbc.sha256) | `shared-gbc/` | 100 `recordings/*.rfr` |
| [Compatibility DMG](compatibility/dmg.json) | [SHA-256](compatibility/dmg.sha256) | `v2/` | 19 `recordings/*.rfr` |
| [Compatibility Color](compatibility/cgb.json) | [SHA-256](compatibility/cgb.sha256) | `cgb-v2/` | 29 `recordings/*.rfr` |
| [Live RTC](diagnostics/rtc.json) | [SHA-256](diagnostics/rtc.sha256) | `cgb-v2/` | 2 more `recordings/*.rfr` |

The four optional [TAS suites](diagnostics/tas.md) add nine recordings.
Each uses its suite ID as the private directory name, with the game ZIPs
and `.rfr` files directly beside `lock.json`. They have separate input and
hardware profiles. The `roms/` layout below applies only to the table above.

1. Obtain the exact reviewed inputs from the corpus owner, for example
   `.retroflux/gameplay/v1/movies/tetris.rfm`. Never regenerate them in place.
2. Supply the exact named games under each directory’s `roms/` (a symlink is fine).
   For `cgb-v2`, also link `dmg-roms/` to the DMG collection for Pokémon Yellow.
3. Restore the approved `lock.json` in each frozen suite directory. **RTC has
   no lock**: Gold and Crystal share the Color directory but their checksums
   pin the inputs directly, not oracle observations. No `jq` is needed for RTC.
4. Check paths and pins with `mise run lab -- doctor --group acceptance` (omit `--group acceptance` for all suites), then [run the selected checks](README.md). The frozen pins cover the plan and
   private lock, including content, inputs, effective options and observations
   such as WRAM. The controls, not the observations, are the replay data.

### Restore the shared suites

If `mise run lab -- doctor --group acceptance` reports pins OK, replay directly.
For a new workspace, use [Retroflux SDK at d8d51d9](https://github.com/nchapman/retroflux-sdk/tree/d8d51d9d1b6ef8e4c197e51a0093dd13b701de80/regressions)
in the sibling checkout and set `LIBRARY` to your absolute library root:

```sh
(
  set -eu
  umask 077
  mkdir -p .retroflux/gameplay
  for id in gb gbc; do
    src=../retroflux-sdk/regressions/$id
    dir=.retroflux/gameplay/shared-$id
    mkdir "$dir"
    cp -R "$src/recordings" "$dir/"
    cp "$src/baseline.json" "$dir/review.json"
    case "$id" in gb) games="Game Boy";; gbc) games="Game Boy Color";; esac
    ln -s "${LIBRARY:?}/$games" "$dir/roms"
    mise run lab -- suite freeze --suite "shared-$id"
  done
)
```

Use the **port** plans: the first pilot in each is marked fast. This doesn't
change the approved inputs, channels or expected observations. Freeze replays
the reference and refuses any lock that doesn't reproduce the published pin.

### Recreate a missing lock

Only with the original inputs, select a frozen suite, for example:

```sh
mise run lab -- suite inspect --suite cgb-v2
# Review .retroflux/gameplay/cgb-v2/review.json and the recordings before freezing.
mise run lab -- suite freeze --suite cgb-v2
```

If the original review exists, check it and skip inspection. Lab will not
overwrite an existing review or lock. Freeze publishes a restored lock only
if its bytes match the approved digest, including legacy movie layouts.
If restoration fails, recover the original artifacts. Do not change the pin.

## December 19 oracle update

The macOS ARM64 playback reference moved from `c29be25` to `c0d68b5`
after the older nightly became unavailable. The [upstream change](https://github.com/libretro/gambatte-libretro/commit/c0d68b5558324305da54bd5d1a31af66c4b0bf5a)
updates translations. Lab inspected and froze all eight suites against the
new build using the same 68 recordings (532,990 steps). All reviewed case
fingerprints matched. Comparing the old and new locks, only the reference
digest, lock checksums and the legacy `movie` / `movie_checksum` field names
changed. Plans, inputs, options and every observation stayed the same.

If upgrading an existing corpus, keep the old locks and review reports as
backups outside the active suite directories. Install the new approved locks
or follow [Recreate a missing lock](#recreate-a-missing-lock) with the new
binary and fresh inspection reports. The old reviews identify a different
binary. Use the published SHA-256 pins; do not replace them with local hashes.

## Prepare new routes separately

Lab writes new trials under `.retroflux/trials/<name>/`. Use a fresh name
each time. The [DMG](presets/dmg.json) and [CGB](presets/cgb.json) presets
are generation recipes, not the approved recordings.

To link private game collections, copy [macos-arm64.toml](macos-arm64.toml)
to an ignored `retroflux.local.toml` in the repository root. Add
`content = "/absolute/path/to/collections"` under `[paths]`, pointing
to the parent of `Game Boy` and `Game Boy Color`.
Use Lab directly with this reviewed file. For new gameplay, authorize a
[trusted model endpoint](https://github.com/nchapman/retroflux-sdk/blob/d8d51d9d1b6ef8e4c197e51a0093dd13b701de80/docs/playtest.md)
to receive goals, actions and screen previews. Set `DECISION_URL` to that
endpoint. If unavailable, stop rather than using the offline default.

```sh
lab=tools/lab.sh
"$lab" --local retroflux.local.toml suite generate --mode dmg --trial pilot --case tetris \
    --player model --endpoint "$DECISION_URL"
# Watch the recording and update the trial plan's milestones before inspection.
"$lab" --local retroflux.local.toml suite inspect --trial pilot
# Review .retroflux/trials/pilot/review.json before freezing.
"$lab" --local retroflux.local.toml suite freeze --trial pilot
```

CGB also enforces the model requirement in the project manifest.
For a single Color pilot:

```sh
"$lab" --local retroflux.local.toml suite generate --mode cgb --trial color-pilot \
    --case mario-deluxe --player model --endpoint "$DECISION_URL"
```

Watch with the same settings and empty system directory as
[the suite](https://github.com/nchapman/retroflux-sdk/blob/d8d51d9d1b6ef8e4c197e51a0093dd13b701de80/docs/suites.md#review-then-freeze).
Record one-based milestones and coverage tags in the private trial plan.
A verified recording proves repeatability, not progress. Replay a frozen
trial via Lab's explicit lock command. Freezing does not promote the trial;
review scope and new pins separately.
