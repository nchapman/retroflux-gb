#!/bin/sh
# Regression gates. The strict upstream libretro differential is separate:
# run mise run compare to investigate known differences.
# Sample ROMs come from the host's No-Intro set under $RETROFLUX_GB_ROMS
# (default ~/Desktop); nothing is committed.
set -eu
cd "$(dirname "$0")/.."

step() {
    printf '\n==> %s\n' "$1"
}

step "1/5 code quality: mise run check"
mise run check

step "2/5 hardware tests: Mooneye and Blargg on both machines"
mise run reference:build
mise run mooneye:fetch
mise run blargg:fetch
cargo test --locked --release --test mooneye --test blargg -- --ignored --nocapture

step "3/5 settled images: DMG and CGB acid2 on both machines"
mise run acid2:fetch
cargo test --locked --release --test acid2 -- --ignored --nocapture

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
cli=${RETROFLUX_CLI:-../retroflux/target/debug/retroflux}
if [ ! -x "$cli" ] && [ -z "${RETROFLUX_CLI:-}" ]; then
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
