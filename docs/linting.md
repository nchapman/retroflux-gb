# Linting an emulator core

Use complexity to find code that is hard to change safely, not to count how many instructions a CPU implements. Start with the [workspace lints](../Cargo.toml), [required thresholds](../clippy.toml), [advisory thresholds](../tools/complexity/clippy.toml) and [mise tasks](../mise.toml). Keep the Rust toolchain pinned: Clippy's scoring and lint groups can change between releases.

## What runs

| Command | Scope | Policy |
| --- | --- | --- |
| `mise run lint` | Every workspace target with all features | Required by `mise run check`. Warnings fail the build. |
| `mise run lint:complexity` | Same targets, plus Rust source sizes | Advisory. Look for growing functions, deep nesting, boolean arguments and large files. |
| `mise run lint:strict` | Library builds with all features, plus a listing of tracked lint exceptions | Advisory. Inspect panic paths, stack arrays, missing panic documentation and suppressions. |

The advisory tasks still require a buildable workspace. Run `check` for the actual verdict: it also verifies formatting, public documentation, the build and tests. Don't enable whole `pedantic`, `nursery` or `restriction` groups: casts that deliberately select register bytes, hardware latches and measured inlining need different treatment from unchecked conversion of host inputs.

| Signal | Review | Required maximum |
| --- | ---: | ---: |
| Clippy cognitive complexity | >20 | 25 |
| Function lines as counted by Clippy | >100 | 120 |
| Arguments | | 7 |
| Clippy type complexity | | 250 |
| Nested blocks | >6 | |
| Boolean parameters | >3 | |
| Physical lines per Rust file | >1,000; review module boundaries above 2,000 | |

These measurements are independent. A short decision tree can be harder to audit than a long, flat register map. A large file containing an upstream data table does not need splitting. Clippy's nesting threshold defaults to zero (disabled); keep it in the advisory configuration only. `CLIPPY_CONF_DIR` selects a replacement configuration, not an overlay.

## When a function crosses a limit

1. Identify the observer that constrains the code: a register read, interrupt, sample boundary, frame presentation or snapshot. Preserve the order of side effects, including partial progress when the budget runs out.
2. Extract a named operation with explicit inputs. For example, the [LCD scheduler](../src/ppu/timing.rs) decides how far to advance; the batch output helper mixes already fetched pixels. Avoid hiding ordering in callbacks or passing a bag of unrelated state just to reduce the argument count.
3. If splitting would make the behavior harder to audit, use a local `#[expect(..., reason = "...")]`. The [CPU decoder](../src/cpu/decode.rs) keeps its exhaustive opcode map together. An obsolete expectation fails the build. Use `allow` only when a diagnostic legitimately varies by build, and explain why. Never exempt a whole subsystem to clear a warning.
4. Run the affected differential tests and [verification gates](../PLAN.md#regression-gates). For a hot path, compare release builds on the same inputs, alternate trial order, check digests and rerun the [frozen routes](../suites/gameplay/README.md). A smaller function is not evidence of correct timing or unchanged throughput.

## Applying this to another port

Inherit `[workspace.lints]` with `[lints] workspace = true` in each package. Keep `#![forbid(unsafe_code)]` at the native library root. The workspace denies unsafe code by default so a loader test can narrowly justify opening its own export; it must also document the safety conditions. Do not move that boundary into the machine.

At review time check what these lints cannot prove: no filesystem, network, uncontrolled randomness or implicit host clock in deterministic execution; no unnecessary allocation in the frame loop; no loss of pending work across save/load. Keep host access in adapters, and verify clock inputs separately from persistent bytes. Record exceptions and measurements in the [port handoff](templates/PLAN.md), not as global increases to the limits.
