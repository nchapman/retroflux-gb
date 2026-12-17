#!/bin/sh
# Pass only reviewed v1 paths to the native benchmark. No reference or tracing.
set -eu
cd "$(dirname "$0")/.."
dir=.retroflux/gameplay/v1
shasum -a 256 -c suites/gameplay/v1.sha256 >&2
routes=$(jq -er '.expected as $e | .plan.cases[] |
    [.id, .content, .movie, $e[.id].movie_checksum] | @tsv' "$dir/lock.json")
set -- --replay
while IFS="$(printf '\t')" read -r id zip movie checksum; do
    set -- "$@" "$id" "$dir/$zip" "$dir/$movie" "$checksum"
done <<EOF
$routes
EOF
exec cargo run --locked --release --example bench -- "$@"
