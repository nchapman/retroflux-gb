#!/bin/sh
set -eu

release=mts-20260714-0944-31510e1
sha256=5f0694e4e9e58441db23ff057a5ab681870d4cfaed91267e99885936db8e6f1d
mkdir -p target
cd target
archive="$release.tar.gz"
tmp=$(mktemp -d ./mooneye.XXXXXXXX)
trap 'rm -rf "$tmp"' EXIT

verify() {
    printf '%s  %s\n' "$sha256" "$1" | shasum -a 256 -c -
}

if [ ! -f "$archive" ]; then
    curl -fLSs --connect-timeout 10 --max-time 120 \
        "https://gekkio.fi/files/mooneye-test-suite/$release/$archive" -o "$tmp/$archive"
    verify "$tmp/$archive"
    mv "$tmp/$archive" "$archive"
else
    verify "$archive"
fi

# Always regenerate test inputs from the verified archive, including its
# notice: the acceptance suite and the emulator-only mapper tests.
tar -xzf "$archive" -C "$tmp" "$release/LICENSE" "$release/acceptance" "$release/emulator-only"
rm -rf mooneye
mv "$tmp/$release" mooneye
