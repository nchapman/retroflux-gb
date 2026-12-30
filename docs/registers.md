# Which registers do frozen routes touch?

Use the [frozen gameplay inputs](../suites/gameplay/setup.md) and pinned Lab.
Run from the port root, with all suites of the selected group available. This replays
**only the native Rust candidate**. No reference core, decision server,
trace files or new gameplay are involved.

```sh
umask 077
mkdir -p target
mise run coverage:registers > target/registers.json
mise run coverage:registers -- --group compatibility > target/compatibility-registers.json
jq '.routes[] | {suite, id, model, frames, rows: (.registers | length)}' target/registers.json
# All routes that wrote to the OAM DMA control register ($FF46).
jq '.routes[] | select(any(.registers[]; .address == 65350 and .writes.count > 0)) | .id' target/registers.json
jq '.io.registers[] | select(.reads.count > 0)' target/registers.json
```

Equivalent pipeline (use a shell with `pipefail`):

```sh
set -o pipefail
mise run lab:workload | cargo run --locked --release --features trace --example registers
```

The workload contains **private absolute paths**. Pipe it directly from
Lab; don't log or commit it. Lab verifies the private locks. The example
trusts Lab for those pins; it can't authenticate arbitrary JSON. It requires
all 211 routes in the public [DMG](../suites/gameplay/acceptance/dmg.json),
[CGB](../suites/gameplay/acceptance/cgb.json),
[shared GB](../suites/gameplay/acceptance/shared-gb.json) and
[shared GBC](../suites/gameplay/acceptance/shared-gbc.json) plans for acceptance, or both
[DMG](../suites/gameplay/compatibility/dmg.json) and [CGB](../suites/gameplay/compatibility/cgb.json) compatibility plans, exactly once. Don't filter
the export with `--fast`, `--case` or `--suite`.

Each route starts post-boot with fresh RAM and SDK defaults. The example
reopens the raw ROM or named ZIP, 7z or `.zst` member and recording, checks their logical
identities, encoding, step count and model, and consumes the complete movie
from step one. Native replay requires the default controller layout. It rejects
v2 single-pad pins and v3 controller overrides before the first step.
Headless replay uses the native input mapper (including turbo
and opposing directions) and presentation pacing, not a fixed cycle budget.
Duplicate presentations still consume input. It discards A/V, keeps battery
RAM in the machine and rejects RTC cartridges and non-default overrides.

## Read the report

`retroflux-gb.register-coverage.v1` records `source: "candidate-only"`,
the selected `group`, SDK `defaults` and `routes` in workload order with resolved `model`, option
overrides, recording checksum, content ID and frontend step count (`frames`).
`routes[].registers` covers one route. `io.registers` sums counts and ORs
masks across **all routes and both models**. Check individual routes before
interpreting a model-specific address. The report omits private paths but
includes content and recording identities; keep it local.

Rows are sorted by logical CPU address, in decimal. Only `$FF00–$FF7F` and
`$FFFF` are in scope. The SM83 bus probe folds reads and writes as they
happen, excluding opcode fetches (including CB extensions). Immediate
operand reads follow the existing SM83 trace classification. It doesn't
count internal device events or DMA transfers. Each direction has `count`
(including repeats), `seen_zero` and `seen_one` (byte masks). For reads of
`$81` then `$01` with no writes:

```json
{"address":65280,"reads":{"count":2,"seen_zero":254,"seen_one":129},"writes":{"count":0,"seen_zero":0,"seen_one":0}}
```

A bit in both masks was seen both ways. Unobserved directions have zero
counts and masks; untouched addresses are omitted. Missing observations
are **unknown**. Writes report the driven byte even if ignored. A DMA
control write doesn't show completion. Counts and masks lose ordering,
timing and value combinations. This is **not parity**: use it to guide new
routes, not to drop cases or replace exact replay checks.

## Bounds and failures

Limits: 512 KiB workload JSON, 1,000,000 acceptance or 300,000 compatibility steps, regular files
up to 16 MiB each and 8 MiB per extracted or raw ROM. The recording reader's
format and checksum checks also apply. No trace history is stored; there are
at most 129 register rows per route. Malformed, incomplete or unsupported
inputs fail with a nonzero exit status and no JSON report. Discard output on
any failure, including a broken output stream. For public synthetic tests:

```sh
cargo test --locked --features trace --example registers
cargo test --locked --features trace --lib trace::
```

## Who last changed a physical WRAM byte?

For **one** verified frozen route, give the zero-based physical WRAM offset
(decimal or `0x` hex) and an inclusive, one-based SDK step. For example:

```sh
set -o pipefail
mise run lab:workload -- --suite v1 --case tetris | \
  cargo run --locked --release --features trace --example watch -- 0x105 60
```

`watch` replays from power-on, with default options and no external saves.
It rejects RTC cartridges, out-of-range steps and invalid offsets. The
`watch` object reports `last_store` (including no-ops) and `last_change`
with `frame`, target-relative store `index`, logical CPU `address`, writer
`pc`, `before` and `after`. A null store means no matching committed CPU
store in this prefix. Interrupt-entry pushes have no instruction PC. The
outer object includes the current byte and public route and input identities,
not paths. This is candidate evidence, not reference attribution.

`InspectMemory` maps `cpu` addresses `$C000–$FDFF` to `wram` (8 KiB DMG,
32 KiB CGB). Echo addresses alias the same bytes; `$D000` uses the selected
4 KiB bank at the store, with bank zero selecting bank one. Physical peeks
read storage without cycles or I/O effects. Stores redirected by OAM DMA,
HRAM, cartridge RAM, initialization and restores are not CPU WRAM writes.
Keep each watch to one uninterrupted observed run on one machine and model.
Neither hooks nor the observer are compiled into default playback.

The native workload tools use the shared verifier: 512 KiB JSON,
16 MiB per file, 8 MiB expanded cartridge, 1,000,000 steps total (300,000
for the complete compatibility register report). Archive selection requires the
exact Lab member name and matching cartridge identity. Other files can have
identical bytes. ZIPs with unsafe or duplicate names are rejected.
Keep workload JSON private. Test without private inputs using
`cargo test --locked --features trace --example watch --example registers`.
