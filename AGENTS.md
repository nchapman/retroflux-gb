# Retroflux GB

Read [PLAN.md](PLAN.md) and the pinned Gambatte source for the behavior
you’re changing. See [ROADMAP.md](ROADMAP.md) for remaining parity work.

## Commands

- `mise run check` runs the ROM-free checks. `mise run verify` also runs
  generated probes, smoke, integration and **all** frozen acceptance routes.
- `mise run lab -- suite list` lists suites and pin status. On trusted macOS
  ARM64 setups, private Lab tasks build the export and select the local paths.
- `mise run lab -- verify` runs the acceptance replays. Use both IDs for
  a single failure; the original and shared suites can reuse case names:

```sh
mise run lab -- suite run --suite shared-gb --case pinball-dreams
mise run lab -- suite run --suite shared-gbc --case ghosts-n-goblins
```

## Conventions

Reproduce the first differing frame and channel. Add a failing behavior
test, fix the machine, then replay the case and the full gate. Exit 1 is
a difference; exit 2 is blocked, not parity. Report both separately.
Run [lifecycle checks](suites/gameplay/README.md#lifecycle-coverage) for release.

## Boundaries

Reuse [reviewed inputs](suites/gameplay/setup.md#restore-the-shared-suites).
Never regenerate them, relax comparisons, change pins or special-case a game
to pass. Keep games, recordings, locks, saves and private paths out of Git.
