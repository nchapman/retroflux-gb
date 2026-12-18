#!/bin/sh
# Local, opt-in macOS ARM64 diagnostics. Only generate may contact a player.
set -eu
cd "$(dirname "$0")/.."

fail() { echo "$*" >&2; exit 2; }
action=${1:?expected generate, inspect, freeze, fast, case, full, transitions or saves}
shift
name=${GB_SUITE:-v1}
# Do not let alternate spellings bypass the pins on case-insensitive volumes.
case $name in *[!abcdefghijklmnopqrstuvwxyz0123456789_-]*) fail 'Use lowercase ASCII suite names' ;; esac
presets=suites/gameplay/presets.json
collection='Nintendo - Game Boy'
case $name in
    cgb-*) collection='Nintendo - Game Boy Color'; presets=suites/gameplay/cgb-presets.json ;;
esac
reviewed=
case $name in
    v1|cgb-v1|v2|cgb-v2) reviewed=suites/gameplay/$name ;;
esac
dir=.retroflux/gameplay/$name
echo "Gameplay suite: $name" >&2
plan=$dir/plan.json
lock=$dir/lock.json
lab=${RETROFLUX_LAB:-../retroflux/target/debug/retroflux-lab}
ref=../retroflux/target/compatibility/gambatte/gambatte_libretro.dylib
triple=aarch64-apple-darwin
port=target/$triple/release/libretroflux_gb_libretro.dylib
pin=89cb74e747d7e6a13aaa4fe5e08af46227a3543348282358449b1e58de0bd1b7
[ -x "$lab" ] || fail 'Build the sibling Retroflux Lab CLI first (mise run build)'
printf '%s  %s\n' "$pin" "$ref" | shasum -a 256 -c - >&2 || fail 'Run mise run gambatte:fetch in ../retroflux'

# Keep new runs separate from the reviewed movies and their labels. A local
# roms directory or symlink takes precedence over the smoke-test collection.
link_collection() {
    [ ! -d "$dir/$1" ] || return 0
    roms="${RETROFLUX_GB_ROMS:-$HOME/Desktop}/$2"
    [ -d "$roms" ] || fail "Provide $dir/$1 or set RETROFLUX_GB_ROMS (see suites/gameplay)"
    ln -s "$(cd "$roms" && pwd -P)" "$dir/$1" || exit 2
}

prepare() {
    case $name in
        v2|cgb-v2) mkdir -p "$dir/recordings" || exit 2 ;;
        *) mkdir -p "$dir/movies" || exit 2 ;;
    esac
    link_collection roms "$collection"
    # Pokémon Yellow is a dual-mode cartridge in the monochrome collection.
    if [ "$name" = cgb-v2 ]; then link_collection dmg-roms 'Nintendo - Game Boy'; fi
    if [ ! -f "$plan" ]; then
        cp -n "$1" "$plan" || exit 2
    fi
    if [ -n "$reviewed" ]; then
        cmp -s "$plan" "$reviewed.json" || fail "$name plan differs from the reviewed version"
    fi
}

case $action in
    generate)
        [ -z "$reviewed" ] || fail 'Use a new name, e.g. GB_SUITE=trial mise run suite:generate'
        [ ! -e "$lock" ] || fail 'Use a new suite name; this one is frozen'
        [ "$#" -le 1 ] || fail 'Expected at most one preset ID'
        if [ "$#" = 1 ]; then set -- --case "$1"; fi
        player=${GB_PLAYER:-novelty}
        case $name in cgb-*) [ "$player" = model ] || fail 'CGB recordings require GB_PLAYER=model' ;; esac
        if [ "$player" = model ]; then
            set -- "$@" --endpoint "${DECISION_URL:?Set the trusted decision endpoint}"
        fi
        prepare "$presets"
        exec "$lab" suite generate "$plan" --reference "$ref" --player "$player" "$@"
        ;;
    inspect)
        [ "$#" = 0 ] || fail 'inspect takes no arguments'
        [ -n "$reviewed" ] || [ -f "$plan" ] || fail "Missing $plan; generate or import recordings first"
        prepare "$reviewed.json"
        tmp=$(mktemp "$dir/inspection.XXXXXXXX") || exit 2
        trap 'rm -f "$tmp"' EXIT
        if ! "$lab" suite inspect "$plan" --reference "$ref" --json > "$tmp"; then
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
        if [ -n "$reviewed" ]; then prepare "$reviewed.json"; fi
        "$lab" suite freeze "$plan" --reference "$ref" --review "$dir/review.json" --output "$lock" || exit 2
        if [ -n "$reviewed" ]; then shasum -a 256 -c "$reviewed.sha256" >&2 || exit 2; fi
        ;;
    rtc)
        [ "$name" = cgb-v2 ] && [ "$#" = 0 ] || fail 'Use mise run suite:rtc without arguments'
        shasum -a 256 -c suites/gameplay/cgb-rtc.sha256 >&2 || exit 2
        cargo build --locked --release --target-dir target --target "$triple" -p retroflux-gb-libretro || exit 2
        # The oracle did not produce stable locks for these clock-sensitive games.
        # Keep the same channels and settings, but report live differences only.
        routes=$(jq -er '.cases[] | [.id, .content, .recording, .compare] | @tsv' suites/gameplay/cgb-rtc.json) || exit 2
        options=$(jq -er '.reference_options[]' suites/gameplay/cgb-rtc.json) || exit 2
        while IFS= read -r option; do
            set -- "$@" --reference-option "$option"
        done <<EOF
$options
EOF
        status=0
        while IFS="$(printf '\t')" read -r id content recording channels; do
            echo "$id: uncontrolled RTC; deterministic verification blocked" >&2
            "$lab" diff --reference "$ref" --candidate "$port" --compare "$channels" \
                "$@" \
                --replay-input "$dir/$recording" "$dir/$content" </dev/null || {
                result=$?
                if [ "$result" -gt "$status" ]; then status=$result; fi
            }
        done <<EOF
$routes
EOF
        exit "$status"
        ;;
    fast|full|case|transitions|saves)
        command=run
        if [ "$action" = transitions ]; then
            command=transitions
            case ${1:-} in
                --fast) action=fast; shift ;;
                --json|'') ;;
                *) action=case ;;
            esac
        fi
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
        if [ -n "$reviewed" ]; then shasum -a 256 -c "$reviewed.sha256" >&2 || exit 2; fi
        # Keep midpoint replay even for routes without a save change.
        # Full-suite minima must not apply to fast subsets or single cases.
        if [ "$action" = saves ]; then
            case $name in
                v1) batteries=1 ;;
                cgb-v1) batteries=5 ;;
                *) fail 'Save coverage targets require v1 or cgb-v1' ;;
            esac
            command=transitions
            set -- --host-owned-saves --discover-save-change --replay-memory system,vram,save \
                --min-exercised "save-ownership=$batteries" --min-exercised "battery=$batteries" \
                --min-exercised "full-context=$batteries" "$@"
        elif [ "$command" = transitions ]; then
            set -- --host-owned-saves --replay-memory system,vram "$@"
            case $action:$name in
                transitions:v1) routes=6 ;;
                transitions:cgb-v1) routes=5 ;;
                transitions:v2) routes=19 ;;
                transitions:cgb-v2) routes=29 ;;
                *) routes= ;;
            esac
            if [ -n "$routes" ]; then
                set -- --min-exercised "reset=$routes" --min-exercised "full-context=$routes" "$@"
            fi
        fi
        if [ "$action" = fast ]; then set -- --fast "$@"; fi
        if [ "$action" = case ]; then set -- "--case=$id" "$@"; fi
        # Cargo configuration must not redirect the build away from $port.
        cargo build --locked --release --target-dir target --target "$triple" -p retroflux-gb-libretro || exit 2
        exec "$lab" suite "$command" "$lock" --reference "$ref" --candidate "$port" "$@"
        ;;
    *) fail "Unknown suite action: $action" ;;
esac
