#!/bin/sh
# Local verification only. Never publish, tag, modify saves or regenerate movies.
set -eu
cd "$(dirname "$0")/.."
sh tools/doctor.sh --release || exit 2
revision=$(git rev-parse HEAD)
changes=$(git status --porcelain)
printf 'Checking %s\n' "$revision"
if [ -n "$changes" ]; then echo 'Working tree has changes: rehearsal only.'; fi
rustc -Vv
mise run audit
mise run verify
mise run coverage
for suite in v1 cgb-v1; do
    for gate in full transitions saves; do
        GB_SUITE=$suite mise run "suite:$gate"
    done
done
shasum -a 256 Cargo.lock target/release/libretroflux_gb_libretro.dylib \
    target/aarch64-apple-darwin/release/libretroflux_gb_libretro.dylib
if [ -n "$changes" ] || [ "$(git rev-parse HEAD)" != "$revision" ] || [ -n "$(git status --porcelain)" ]; then
    echo 'Rehearsal passed. Repeat from a clean, unchanged checkout for release evidence.'
else
    echo "Automated gates passed at $revision. Review ROADMAP.md before release."
fi
