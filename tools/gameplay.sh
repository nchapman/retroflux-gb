#!/bin/sh
# Local, opt-in macOS ARM64 diagnostics. Only generate may contact a player.
set -eu
cd "$(dirname "$0")/.."

fail() { echo "$*" >&2; exit 2; }
action=${1:?expected generate, inspect, freeze, fast, case or full}
shift
name=${GB_SUITE:-v1}
# Do not let alternate spellings of v1 bypass the pin on case-insensitive volumes.
case $name in *[!abcdefghijklmnopqrstuvwxyz0123456789_-]*) fail 'Use lowercase ASCII suite names' ;; esac
dir=.retroflux/gameplay/$name
echo "Gameplay suite: $name" >&2
plan=$dir/plan.json
lock=$dir/lock.json
rf=${RETROFLUX_CLI:-../retroflux/target/debug/retroflux}
ref=../retroflux/target/compatibility/gambatte/gambatte_libretro.dylib
triple=aarch64-apple-darwin
port=target/$triple/release/libretroflux_gb_libretro.dylib
pin=89cb74e747d7e6a13aaa4fe5e08af46227a3543348282358449b1e58de0bd1b7
[ -x "$rf" ] || fail 'Build the sibling Retroflux CLI first (mise run build)'
printf '%s  %s\n' "$pin" "$ref" | shasum -a 256 -c - >&2 || fail 'Run mise run gambatte:fetch in ../retroflux'

# Keep new runs separate from the reviewed movies and their labels. A local
# roms directory or symlink takes precedence over the smoke-test collection.
prepare() {
    mkdir -p "$dir/movies" || exit 2
    if [ ! -d "$dir/roms" ]; then
        roms="${RETROFLUX_GB_ROMS:-$HOME/Desktop}/Nintendo - Game Boy"
        [ -d "$roms" ] || fail "Provide $dir/roms or set RETROFLUX_GB_ROMS (see suites/gameplay)"
        ln -s "$(cd "$roms" && pwd -P)" "$dir/roms" || exit 2
    fi
    if [ ! -f "$plan" ]; then
        cp -n "$1" "$plan" || exit 2
    fi
    if [ "$name" = v1 ]; then
        cmp -s "$plan" suites/gameplay/v1.json || fail 'v1 plan differs from the reviewed version'
    fi
}

case $action in
    generate)
        [ "$name" != v1 ] || fail 'Use a new name, e.g. GB_SUITE=trial mise run suite:generate'
        [ ! -e "$lock" ] || fail 'Use a new suite name; this one is frozen'
        [ "$#" -le 1 ] || fail 'Expected at most one preset ID'
        if [ "$#" = 1 ]; then set -- --case "$1"; fi
        prepare suites/gameplay/presets.json
        player=${GB_PLAYER:-novelty}
        if [ "$player" = model ]; then
            set -- "$@" --endpoint "${DECISION_URL:?Set the trusted decision endpoint}"
        fi
        exec "$rf" suite generate "$plan" --reference "$ref" --player "$player" "$@"
        ;;
    inspect)
        [ "$#" = 0 ] || fail 'inspect takes no arguments'
        [ "$name" = v1 ] || [ -f "$plan" ] || fail "Missing $plan; generate or import recordings first"
        prepare suites/gameplay/v1.json
        tmp=$(mktemp "$dir/inspection.XXXXXXXX") || exit 2
        trap 'rm -f "$tmp"' EXIT
        if ! "$rf" suite inspect "$plan" --reference "$ref" --json > "$tmp"; then
            cat "$tmp" >&2
            exit 2
        fi
        mv "$tmp" "$dir/review.json" || exit 2
        echo "Review $dir/review.json and the movies before freezing" >&2
        cat "$dir/review.json"
        ;;
    freeze)
        [ "$#" = 0 ] || fail 'freeze takes no arguments'
        [ -f "$dir/review.json" ] || fail 'Inspect and review the recordings first'
        if [ "$name" = v1 ]; then prepare suites/gameplay/v1.json; fi
        "$rf" suite freeze "$plan" --reference "$ref" --review "$dir/review.json" --output "$lock" || exit 2
        if [ "$name" = v1 ]; then shasum -a 256 -c suites/gameplay/v1.sha256 >&2 || exit 2; fi
        ;;
    fast|full|case)
        if [ "$action" = case ]; then
            [ "$#" -ge 1 ] || fail 'Expected a case ID'
            id=$1
            shift
        fi
        case $# in
            0) ;;
            1) [ "$1" = --json ] || fail 'Only --json is supported' ;;
            *) fail 'Only --json is supported' ;;
        esac
        [ -f "$lock" ] || fail "Missing $lock; see suites/gameplay/README.md"
        if [ "$name" = v1 ]; then shasum -a 256 -c suites/gameplay/v1.sha256 >&2 || exit 2; fi
        if [ "$action" = fast ]; then set -- --fast "$@"; fi
        if [ "$action" = case ]; then set -- "--case=$id" "$@"; fi
        # Cargo configuration must not redirect the build away from $port.
        cargo build --locked --release --target-dir target --target "$triple" -p retroflux-gb-libretro || exit 2
        exec "$rf" suite run "$lock" --reference "$ref" --candidate "$port" "$@"
        ;;
    *) fail "Unknown suite action: $action" ;;
esac
