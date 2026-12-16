#!/bin/sh
# Matt Currie's acid2 PPU acceptance ROMs (MIT), from the release assets of
# the pinned upstream commits. The hashes match the inventory in
# c-sp/game-boy-test-roms. Fetched for testing only, never committed.
set -eu

dmg_commit=8a98ce731f96dde032ffb22ec36dc985d78fdb18
cgb_commit=04c6ca40cf75b6a93513fe596de4ab797efaff97
# shellcheck disable=SC2034 # the commits pin the URLs' provenance
mkdir -p target
cd target
dir=acid2
mkdir -p "$dir"
tmp=$(mktemp -d ./acid2.XXXXXXXX)
trap 'rm -rf "$tmp"' EXIT

fetch() {
    sha256=$1
    url=$2
    name=$3
    if [ -f "$dir/$name" ] &&
        printf '%s  %s\n' "$sha256" "$dir/$name" | shasum -a 256 -c - >/dev/null 2>&1; then
        return
    fi
    curl -fLSs --connect-timeout 10 --max-time 60 "$url" -o "$tmp/$name"
    printf '%s  %s\n' "$sha256" "$tmp/$name" | shasum -a 256 -c -
    mv "$tmp/$name" "$dir/$name"
}

fetch 464e14b7d42e7feea0b7ede42be7071dc88913f75b9ffa444299424b63d1dff1 \
    "https://github.com/mattcurrie/dmg-acid2/releases/download/v1.0/dmg-acid2.gb" \
    "dmg-acid2.gb"
fetch 197fb0bcec544f0400527fc707e0a94f55435974986e6986b424ace5de81720e \
    "https://github.com/mattcurrie/cgb-acid2/releases/download/v1.1/cgb-acid2.gbc" \
    "cgb-acid2.gbc"

echo "acid2: $(ls "$dir" | wc -l | tr -d ' ') verified ROMs under target/$dir"
