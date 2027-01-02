# Auditing dependencies

Run `mise run audit` from the repository root with [cargo-deny](https://github.com/EmbarkStudios/cargo-deny) on `PATH` (tested with 0.22.3). The task requires Python 3.11+ for the release-graph check and runs:

```sh
cargo deny --locked --workspace --all-features check
python3 -B tools/audit.py
```

To install locally without changing the project manifests or global tools:

```sh
cargo install --locked --root target/quality cargo-deny --version 0.22.3
export PATH="$PWD/target/quality/bin:$PATH"
```

The [policy](../deny.toml) covers both packages, including `trace`, development dependencies and platform-specific crates. Run it after dependency changes and before release. It needs network access to refresh [RustSec](https://github.com/RustSec/advisory-db); a fetch failure is not a clean audit. Vulnerabilities and yanked releases fail the check. Inspect informational advisories too, including unmaintained transitive crates. There are no advisory ignores. Use `cargo tree --locked --workspace --all-features --target all -i NAME@VERSION` to find the dependency to update.

## Sources and licenses

Besides local workspace paths, only crates.io and the MIT-licensed [Retroflux SDK repository](https://github.com/nchapman/retroflux-sdk) are allowed. Git dependencies must specify `rev`. When updating Retroflux, check that all entries in [Cargo.toml](../Cargo.toml) use the same full commit and that [Cargo.lock](../Cargo.lock) resolves it. The policy checks the repository and revision requirement, not equality across entries.

Both workspace packages are [GPL-2.0-only](../LICENSE), not GPL-2.0-or-later. For dependencies offering alternatives, the policy accepts MIT rather than requiring Apache-2.0, CC0-1.0 for `blake3` and `constant_time_eq`. `unicode-ident` requires Unicode-3.0 **in addition to** an alternative such as MIT. The optional `trace` feature and development tools now read compressed recordings through `zstd` and `zstd-safe` (BSD-3-Clause) and `zstd-sys` (BSD-3-Clause AND BSD-2-Clause). Retain their copyright notices, conditions and disclaimers when distributing those builds. The development graph also uses ISC (`libloading`) and Zlib (`zlib-rs`, `slotmap`).

**Check the distribution graph separately.** Apache-2.0 is [incompatible with GPLv2-only](https://www.gnu.org/licenses/license-list.html#apache2). The [release graph check](../tools/audit.py) rejects every development-only exception by crate name, regardless of version, in the normal and build dependencies of either workspace member.

`triple_buffer` (MPL-2.0) comes through `retroflux-video`. The other exceptions cover only the locked archive readers used by `zip`, `retroflux-archive` and `retroflux-libretro` development dependencies:

- `libbz2-rs-sys@0.2.8` (bzip2-1.0.6) through `bzip2` for ZIP and 7z.
- `lzma-rust2@0.25.0` through `zip`, plus `sevenz-rust2@0.30.0` and its `lzma-rust2@0.27.0` dependency (all Apache-2.0 only).

These exceptions permit local development, not linking the readers into distributed cores. Recheck the license files and paths on upgrades. Preserve licenses and applicable notices in vendored sources. To inspect the paths:

```sh
cargo tree --locked --workspace --all-features --target all -e normal,build
```

If one appears, resolve its use and license obligations before distribution. A passing audit does not establish compatibility or supply required notices. Check separately before distributing test tools or examples.

## Duplicate and unused dependencies

Multiple versions warn rather than fail. The locked development graph has multiple versions of `libloading`, `lzma-rust2` and `syn`. Inspect changes with:

```sh
cargo tree --locked --workspace --all-features --target all -d
cargo tree --locked --workspace --all-features --target all -e normal,build -d
```

The second command excludes development dependencies. Prefer updating the parent dependency over forcing incompatible versions together.

Optionally run `cargo machete` from the root with [cargo-machete](https://github.com/bnjbvr/cargo-machete) installed. This is a separate heuristic, not part of the audit. Check reported uses in macros, examples, tests and feature-gated code before removing anything, then run `mise run check`.
