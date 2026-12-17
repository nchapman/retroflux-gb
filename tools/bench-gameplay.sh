#!/bin/sh
# Pass only reviewed paths to the native benchmark. No reference or tracing.
set -eu
cd "$(dirname "$0")/.."
name=${GB_SUITE:-v1}
case $name in v1|cgb-v1) ;; *) echo 'Expected GB_SUITE=v1 or cgb-v1' >&2; exit 2 ;; esac
dir=.retroflux/gameplay/$name
shasum -a 256 -c "suites/gameplay/$name.sha256" >&2
routes=$(jq -er '.expected as $e | .plan.cases[] |
    [.id, .content, .movie, $e[.id].movie_checksum] | @tsv' "$dir/lock.json")
set -- --replay
while IFS="$(printf '\t')" read -r id zip movie checksum; do
    set -- "$@" "$id" "$dir/$zip" "$dir/$movie" "$checksum"
done <<EOF
$routes
EOF
exec cargo run --locked --release --example bench -- "$@"
