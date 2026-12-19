#!/bin/sh
set -eu

# Public checks and explicit CLI configurations never authorize the project paths.
for arg do
    case "$arg" in
        --public|--help|-h|--local|--local=*|--project|--project=*) exec sh tools/lab.sh "$@" ;;
    esac
done
case "${1:-} ${2:-}" in
    'suite list'|'suite workload') ;;
    'doctor '*|'suite '*|'verify '*|'investigate '*|'minimize '*)
        mise run build:export >&2
        exec sh tools/lab.sh --local suites/gameplay/macos-arm64.toml "$@" ;;
esac
exec sh tools/lab.sh "$@"
