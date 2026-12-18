# Game Boy gameplay parity

Replay recorded inputs on the Rust export and pinned Gambatte. Each step must
match on video, stereo audio, audio/video metadata and system RAM. **Gameplay acceptance requires
all 11 original routes to match.** The 50 additional recordings broaden
coverage without changing that baseline. See [measured results](results.md).

## Run a comparison

On Apple silicon macOS, [set up Lab, the oracle and private inputs](setup.md).
From the repository root with `GB_SUITE` unset:

```sh
mise run suite:list                 # public inventory and pin status
mise run suite:doctor               # check local paths and inputs without loading cores
mise run suite:fast                 # four acceptance routes, two per model
mise run suite:case -- mario-golf   # one Color acceptance route
mise run suite:acceptance           # both full acceptance locks
```

| Task | What runs |
| --- | --- |
| `suite:acceptance` | 6 Game Boy (DMG) and 5 Game Boy Color (CGB) movies |
| `suite:compatibility` | 19 DMG and 29 CGB recordings with frozen reference observations |
| `suite:rtc` | Pokémon Gold and Crystal, compared live without clock control |
| `suite:all` | All three groups above, not the separate lifecycle checks |

These groups are defined in [retroflux.toml](../../retroflux.toml). Group
tasks ignore `GB_SUITE`. Append `-- --json` for Lab's `suites[].report`
batch output; single-lock replay and lifecycle tasks return the inner report.
Neither a match nor a difference on a live real-time clock (RTC) route establishes
parity. Deterministic verification is blocked until both clocks are controlled.

Replay builds the release export under `target/aarch64-apple-darwin/`. Exit
**0** means the selected comparisons matched, **1** a difference, **2** blocked
or invalid. Without private games, use [the ordinary checks](../../docs/quality.md#without-game-files).

## Select one lock

Use `GB_SUITE=v1` or `cgb-v1` for acceptance, `v2` or `cgb-v2` for compatibility.
An explicit selection limits `suite:fast` to that lock and overrides the default
`suite:case` choice of acceptance for a shared ID. `suite:full` defaults to `v1`.

```sh
GB_SUITE=v2 mise run suite:fast
GB_SUITE=cgb-v2 mise run suite:case -- mario-golf
GB_SUITE=cgb-v1 mise run suite:full -- --json > target/gameplay.json
```

## Investigate and benchmark

```sh
GB_SUITE=v2 mise run suite:investigate -- prehistorik-man
GB_SUITE=cgb-v2 mise run suite:bench -- mario-golf --trials 3
```

Investigation returns JSON with the first differing frame and channel details
or the matched endpoint. For automatic bus captures on a difference, explicitly
authorize both trusted adapters in an ignored `retroflux.local.toml` and invoke
Lab directly after building the export. See [project paths](https://github.com/nchapman/retroflux/blob/main/docs/projects.md)
and the [GB capture bridge](https://github.com/nchapman/retroflux/blob/main/tools/gb-investigate/README.md).
The bench task times the candidate export only. It is not a parity test.

## Lifecycle coverage

Run both checks separately from gameplay for each acceptance lock:

```sh
for suite in v1 cgb-v1; do
    GB_SUITE=$suite mise run suite:transitions || exit 1
    GB_SUITE=$suite mise run suite:saves || exit 1
done
```

- `suite:transitions` requires reset and full-context replay on every route
  of the selected lock, including compatibility locks. Check WRAM and VRAM at
  restore and after each of 60 steps from the midpoint. A single case or fast
  subset omits the whole-lock minimums.
- `suite:saves` is acceptance-only. Replay up to 60 steps **ending** at the
  first persistent change, comparing save RAM too. Require ownership, cold
  battery transfer and full-context replay on one DMG and five Color routes.
  The other five DMG games have no saves.

Both use `--host-owned-saves`: state-only load must preserve current save RAM
and RTC. Exact replay restores checkpoint storage in a separate worker
([Tetris DX example](../../docs/investigations/cgb-parity.md#tetris-dx-what-does-restore-include)).
Append `-- --json` to inspect `transition_coverage`. A skip is not evidence;
an unmet minimum exits 2 even if every case says pass.

See [original differences](history.md), [native benchmarks](../../docs/benchmarks.md),
[preparing new routes](setup.md#prepare-new-routes-separately) or
[choosing routes for another port](../../docs/porting.md#start-before-the-port-can-boot).
