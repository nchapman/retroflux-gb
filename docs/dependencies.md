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

Besides local workspace paths, only crates.io and the MIT-licensed [Retroflux repository](https://github.com/nchapman/retroflux) are allowed. Git dependencies must specify `rev`. When updating Retroflux, check that all entries in [Cargo.toml](../Cargo.toml) use the same full commit and that [Cargo.lock](../Cargo.lock) resolves it. The policy checks the repository and revision requirement, not equality across entries.

Both workspace packages are [GPL-2.0-only](../LICENSE), not GPL-2.0-or-later. For dependencies offering alternatives, the policy accepts MIT rather than requiring Apache-2.0, CC0-1.0 for `blake3` and `constant_time_eq`, and 0BSD for `audio-codec-algorithms`. `unicode-ident` requires Unicode-3.0 **in addition to** an alternative such as MIT. The optional `trace` feature and development tools now read compressed recordings through `zstd` and `zstd-safe` (BSD-3-Clause) and `zstd-sys` (BSD-3-Clause AND BSD-2-Clause). Retain their copyright notices, conditions and disclaimers when distributing those builds. The development graph also uses ISC (`libloading`) and Zlib (`zlib-rs`, `foldhash`, `slotmap`).

**Check the distribution graph separately.** Apache-2.0 is [incompatible with GPLv2-only](https://www.gnu.org/licenses/license-list.html#apache2). The Apache-only crates `cpal`, `codespan-reporting`, `gl_generator`, `glutin_wgl_sys`, `khronos_api` and `spirv` currently enter through development audio or graphics dependencies. `triple_buffer` (MPL-2.0) enters through `retroflux-video`. The policy accepts these by crate name, not by dependency path. The [release graph check](../tools/audit.py) rejects any dependency with a license exception in the normal or build graph, except the two workspace members. To inspect the paths:

```sh
cargo tree --locked --workspace --all-features --target all -e normal,build
```

If one appears, resolve its use and license obligations before distribution. A passing audit does not establish compatibility or supply required notices. Check separately before distributing test tools or examples.

## Duplicate and unused dependencies

Multiple versions warn rather than fail. The locked development graph has eight pairs: `hashbrown` (graphics and indexing), `libloading` (graphics and libretro), `mach2` (`audio_thread_priority` and `cpal`), `jni-sys` (Android), `windows-link` (JNI and Windows bindings), `syn` (proc macros), and `thiserror` with `thiserror-impl` (Android NDK versus newer consumers). Inspect changes with:

```sh
cargo tree --locked --workspace --all-features --target all -d
cargo tree --locked --workspace --all-features --target all -e normal,build -d
```

The second command currently shows no duplicates. Prefer updating the parent dependency over forcing incompatible versions together.

Optionally run `cargo machete` from the root with [cargo-machete](https://github.com/bnjbvr/cargo-machete) installed. This is a separate heuristic, not part of the audit. Check reported uses in macros, examples, tests and feature-gated code before removing anything, then run `mise run check`.
