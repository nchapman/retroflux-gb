#!/bin/sh
# Fast oracle probes plus integration gates. Run both frozen suites separately.
# Sample ROMs come from the host's No-Intro set under $RETROFLUX_GB_ROMS
# (default ~/Code/ROMs); nothing is committed.
set -eu
cd "$(dirname "$0")/.."

step() {
    printf '\n==> %s\n' "$1"
}

step "1/4 code quality: mise run check"
mise run check

step "2/4 oracle: generated cartridges against pinned Gambatte"
mise run compare

step "3/4 playability: the sample runs 600 frames through the native core"
cargo test --locked --release --test smoke -- --ignored --nocapture

step "4/4 end-to-end: export parity, persistence and CLI playback"
cargo test --locked --release --test headless
cargo test --locked --release -p retroflux-gb-libretro --test parity -- \
    --ignored --nocapture

core=target/release/libretroflux_gb_libretro.dylib
cargo build --locked --release --target-dir target --lib -p retroflux-gb-libretro
test -f "$core"
cli=${RETROFLUX_CLI:-../retroflux/target/release/retroflux}
roms=${RETROFLUX_GB_ROMS:-"$HOME/Code/ROMs"}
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
printf '\nverify: all four gates passed; run both frozen gameplay suites for acceptance\n'
