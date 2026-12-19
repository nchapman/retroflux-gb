#!/usr/bin/env bash
# Never persist the workload: it contains private absolute paths.
set -euo pipefail
usage="Usage: mise run coverage:registers [-- --group acceptance|compatibility]"
if [[ $# == 1 && ( $1 == -h || $1 == --help ) ]]; then
    echo "$usage"
    exit 0
fi
if [[ $# != 0 && ( $# != 2 || $1 != --group || ( $2 != acceptance && $2 != compatibility ) ) ]]; then
    echo "$usage" >&2
    exit 2
fi
sh tools/lab.sh suite workload --json "$@" |
    cargo run --locked --release --features trace --example registers --
