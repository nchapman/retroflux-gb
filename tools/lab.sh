#!/bin/sh
set -eu

# The read-only preflight must not install tools. The probe gate hashes the
# same executable it runs, including when a trusted override is selected.
run_lab() {
    case "${1:-}" in
        --cached-path|--path) printf '%s\n' "$lab"; exit 0 ;;
    esac
    exec "$lab" "$@"
}

# Only an explicit override may bypass the project's pinned toolchain.
if [ -n "${RETROFLUX_LAB:-}" ]; then
    lab=$RETROFLUX_LAB
    run_lab "$@"
fi

rev=d8d51d9d1b6ef8e4c197e51a0093dd13b701de80
cache="${XDG_CACHE_HOME:-${HOME:+$HOME/.cache}}"
case "$cache" in
    /*) ;;
    *) echo "Lab needs an absolute, private XDG_CACHE_HOME or HOME" >&2; exit 2 ;;
esac
root="$cache/retroflux/lab/$rev"
lab="$root/bin/retroflux-lab"
if [ "${1:-}" != --cached-path ] && [ ! -x "$lab" ]; then
    (umask 077; cargo install --locked --root "$root" --git https://github.com/nchapman/retroflux-sdk.git \
        --rev "$rev" retroflux-lab)
fi
run_lab "$@"
