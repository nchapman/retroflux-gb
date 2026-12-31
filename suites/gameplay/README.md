# Game Boy gameplay parity

Lab replays identical inputs on pinned Gambatte and the Rust export.
**Acceptance requires all 211 routes to match.** All compare video, stereo
audio and AV metadata at each step; the original 11 also compare system RAM.
The 200 additional routes are separate recordings, not 200 unique new games. The 48 compatibility
routes, two live clock probes and nine [TASVideos replays](diagnostics/tas.md)
are separate. See [measured results](results.md).

## Run a comparison

On Apple silicon macOS, [set up Lab, the oracle and private inputs](setup.md).
From the repository root, private project checks build the release export, select
[the macOS core paths](macos-arm64.toml) and forward the rest to Lab.

```sh
mise run lab -- suite list           # inventory and pin status; no export needed
mise run verify                      # code, probes, integration and all acceptance replays
mise run verify:full                 # acceptance preflight, replay, transitions and saves
mise run lab -- doctor               # check paths and inputs without loading cores
mise run lab -- doctor --group acceptance # release inputs only
mise run lab -- suite run --fast     # six routes, three per model
mise run lab -- suite run --suite shared-gb --case pinball-dreams
mise run lab -- suite run --suite shared-gbc --case ghosts-n-goblins
mise run lab -- verify               # all four acceptance locks, not the whole release checklist
```

[retroflux.toml](../../retroflux.toml) defines the groups. Use `mise run lab -- suite run` with:

| Selector | What runs |
| --- | --- |
| None | 106 Game Boy (DMG) and 105 Game Boy Color (CGB) acceptance routes |
| `--group compatibility` | 19 DMG and 29 CGB additional frozen recordings |
| `--group diagnostics` | Nine frozen TAS replays plus live Pokémon Gold and Crystal |
| `--suite rtc` | Just the two live clock probes |
| `--all` | All three groups, not lifecycle checks |

For TAS only, `mise run verify:tas` selects the [matching candidate profiles](diagnostics/tas.md#match-the-reference-profiles).

Exit **0** means matched, **1** a difference, **2** blocked or invalid.
A live RTC result is an observation only, not deterministic evidence. With
`--json`, read Lab's `suites[].report` and `suites[].exit_code` even when
selecting just one lock. Without private games, use [the ordinary checks](../../docs/quality.md#without-game-files).

## Select one lock

Use `--suite shared-gb` or `--suite shared-gbc` for the 100-route sets,
`--suite v1` or `--suite cgb-v1` for the originals and `--suite v2` or
`--suite cgb-v2` for compatibility. Always specify the suite with a case:
the same ID can appear in multiple acceptance locks.

```sh
mise run lab -- suite run --suite v2 --fast
mise run lab -- suite run --suite cgb-v2 --case mario-golf
mise run lab -- suite run --suite cgb-v1 --json > target/gameplay.json
```

## Investigate and benchmark

```sh
mise run lab -- investigate --suite v2 --case prehistorik-man
mise run lab -- suite bench --suite cgb-v2 --case mario-golf --trials 3
```

Investigation returns JSON with the first differing frame and channels or the
matched endpoint. For automatic bus captures, explicitly authorize both trusted
adapters in an ignored `retroflux.local.toml` and invoke Lab directly. See
[project paths](https://github.com/nchapman/retroflux-sdk/blob/89f5a67b81629aa1133f30fd260a24df1c7f2566/docs/projects.md)
and the [GB capture bridge](https://github.com/nchapman/retroflux-sdk/blob/89f5a67b81629aa1133f30fd260a24df1c7f2566/tools/gb-investigate/README.md).
For native SDK timings, pipe verified private inputs with
`mise run lab:workload -- --suite v1 | mise run bench -- --workload`.
After verifying parity, use
`mise run bench:suite -- --suite v1 --trials 3` to time the candidate export.
The pinned Lab times the candidate by default. Append `--paired --verify-first`
to require a match before timing both cores.

## Lifecycle coverage

Both commands default to all configured acceptance targets. Use `--suite`
to narrow the selection.

```sh
mise run lab -- suite transitions
mise run lab -- suite saves
```

- `suite transitions` requires reset and full-context replay on every route
  of each selected lock, including explicitly selected compatibility locks.
  Check WRAM and VRAM at restore and after each of 60 steps from the midpoint.
  A single case or fast subset omits the whole-lock minimums.
- `suite saves` targets the original two locks with configured save minimums. Replay up to 60 steps **ending** at the
  first persistent change, comparing save RAM too. Require ownership, cold
  battery transfer and full-context replay on one DMG and five Color routes.
  The other five DMG games have no saves.

Both use host-owned saves: state-only load must preserve current save RAM
and RTC. Exact replay restores checkpoint storage in a separate worker
([Tetris DX example](../../docs/investigations/cgb-parity.md#tetris-dx-what-does-restore-include)).
Append `--json` to inspect `suites[].report.transition_coverage`. A skip is
not evidence; an unmet minimum exits 2 even if every case says pass.

See [original differences](history.md), [native benchmarks](../../docs/benchmarks.md),
[preparing new routes](setup.md#prepare-new-routes-separately) or
[choosing routes for another port](../../docs/porting.md#start-before-the-port-can-boot).
