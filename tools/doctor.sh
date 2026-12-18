#!/bin/sh
# Read-only preflight. Do not download tools, contact a player or print private paths.
set -eu
cd "$(dirname "$0")/.."
case ${1:-} in ''|--release) ;; *) echo 'usage: doctor [--release]' >&2; exit 2 ;; esac

failed=0
required=yes
check() {
    label=$1
    shift
    if "$@" >/dev/null 2>&1; then
        printf '  OK       %s\n' "$label"
    elif [ "$required" = yes ]; then
        printf '  MISSING  %s\n' "$label"
        failed=1
    else
        printf '  optional %s\n' "$label"
    fi
}

echo 'Local check (run mise install for the pinned toolchain)'
check Cargo cargo --version
check Rust rustc --version
check Clippy cargo clippy --version
check rustfmt cargo fmt --version
check 'Python 3.11+ (project TOML)' python3 -c 'import tomllib'
if [ "$(uname -s)" = Linux ]; then
    check 'ALSA and udev development packages' pkg-config --exists alsa libudev
fi

if [ "${1:-}" != --release ]; then required=no; fi
echo 'Release verification (see docs/quality.md)'
check 'macOS ARM64' test "$(uname -s)-$(uname -m)" = Darwin-arm64
check cargo-deny cargo deny --version
check cargo-llvm-cov cargo llvm-cov --version
check llvm-tools test -x "$(rustc --print target-libdir 2>/dev/null)/../bin/llvm-cov"
for cmd in git shasum unzip; do check "$cmd" command -v "$cmd"; done
check 'Retroflux CLI' test -x "${RETROFLUX_CLI:-../retroflux/target/debug/retroflux}"
check 'Retroflux Lab project support' "${RETROFLUX_LAB:-../retroflux/target/debug/retroflux-lab}" suite list --help
check 'Gambatte reference' test -f ../retroflux/target/compatibility/gambatte/gambatte_libretro.dylib
sample() {
    while read -r hash zip; do
        case $hash in ''|'#'*) continue ;; esac
        test -f "${RETROFLUX_GB_ROMS:-$HOME/Desktop}/$zip" || return 1
    done < tests/smoke-games.txt
}
check 'Smoke sample archives' sample
for model in dmg cgb; do
    check "$model acceptance hashes" shasum -a 256 -c "suites/gameplay/acceptance/$model.sha256"
done
required=no
echo 'Other developer tools'
for group in compatibility/dmg compatibility/cgb diagnostics/rtc; do
    check "$group hashes" shasum -a 256 -c "suites/gameplay/$group.sha256"
done
check 'tar (bench:compare)' command -v tar
check 'actionlint (CI workflow)' command -v actionlint
exit "$failed"
