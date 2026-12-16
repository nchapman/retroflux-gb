#!/bin/sh
# The whole goal in one command, in gate order:
#   1. code quality        mise run check
#   2. capability          every Mooneye DMG case the pinned Gambatte passes
#   3. audio accuracy      every Blargg dmg_sound ROM the reference passes
#   4. playability         the tracked sample boots and runs 600 frames
#   5. end-to-end          export parity, battery/clock/save-state round-trips,
#                          and the retroflux CLI running the sample cdylib
# Sample ROMs come from the host's No-Intro set under $RETROFLUX_GB_ROMS
# (default ~/Desktop); nothing is committed.
set -eu
cd "$(dirname "$0")/.."

step() {
    printf '\n==> %s\n' "$1"
}

step "1/5 code quality: mise run check"
mise run check

step "2/5 capability: Mooneye DMG against the pinned Gambatte"
mise run mooneye:fetch
mise run mooneye:reference
cargo test --locked --release --test mooneye -- \
    --ignored --exact native_dmg --nocapture

step "3/5 audio accuracy: Blargg dmg_sound against the pinned Gambatte"
mise run sound:fetch
mise run sound:reference
cargo test --locked --release --test sound -- \
    --ignored --exact native_dmg_sound --nocapture

step "4/5 playability: the sample runs 600 frames through the native core"
cargo test --locked --release --test smoke -- --ignored --nocapture

step "5/5 end-to-end: export parity and persistence"
cargo test --locked --release --test headless
cargo test --locked --release -p retroflux-gb-libretro --test parity -- \
    --ignored --nocapture

step "5/5 end-to-end: the retroflux CLI runs the sample through the cdylib"
core=target/release/libretroflux_gb_libretro.dylib
cargo build --locked --release --lib -p retroflux-gb-libretro
test -f "$core"
cli=../retroflux/target/debug/retroflux
if [ ! -x "$cli" ]; then
    (cd ../retroflux && cargo build --locked -p retroflux)
fi
roms=${RETROFLUX_GB_ROMS:-"$HOME/Desktop"}
tmp=$(mktemp -d "${TMPDIR:-/tmp}/retroflux-gb-verify.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
grep -v '^#' tests/smoke-games.txt | grep -v '^[[:space:]]*$' \
    | sed 's/^[0-9a-f]*  //' > "$tmp/sample.txt"
ran=0
while IFS= read -r zip; do
    rm -rf "$tmp/game"
    mkdir -p "$tmp/game"
    unzip -q -o "$roms/$zip" -d "$tmp/game"
    for rom in "$tmp"/game/*.gb "$tmp"/game/*.gbc "$tmp"/game/*/*.gb "$tmp"/game/*/*.gbc; do
        [ -f "$rom" ] || continue
        "$cli" run --headless --frames 600 --no-save-ram \
            --save-dir "$tmp/saves" --core "$core" "$rom"
        ran=$((ran + 1))
        echo "cli: $zip ran 600 frames"
    done
done < "$tmp/sample.txt"
test "$ran" -ge 15 || {
    echo "expected the CLI to run the whole sample, got $ran" >&2
    exit 1
}
printf '\nverify: all five gates passed\n'
