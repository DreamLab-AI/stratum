#!/usr/bin/env bash
# Append to a bundled Workhorse Dockerfile before sealing the context.
set -euo pipefail
file=${1:?expected bundled Dockerfile}
shift
dir=$(dirname "$0")
declare -A selected=()
for option in "$@"; do
    case "$option" in
        cuda|nsight|android|xvfb|cargo-deny) selected[$option]=1 ;;
        *) echo "Unknown Workhorse option: $option" >&2; exit 64 ;;
    esac
done
if [[ -v selected[nsight] && ! -v selected[cuda] ]]; then
    echo "nsight requires cuda" >&2
    exit 64
fi
for option in cuda nsight xvfb android cargo-deny; do
    if [[ -v selected[$option] ]]; then
        printf '\n' >> "$file"
        cat "$dir/$option" >> "$file"
    fi
done
