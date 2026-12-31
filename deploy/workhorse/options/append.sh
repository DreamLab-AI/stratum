#!/usr/bin/env bash
# Append to a bundled Workhorse Dockerfile before sealing the context.
set -euo pipefail
file=${1:?expected bundled Dockerfile}
shift
dir=$(dirname "$0")
[[ -f $file ]] || { echo "no such Dockerfile: $file" >&2; exit 66; }
declare -A selected=()
for option in "$@"; do
    case "$option" in
        cuda|nsight|android|xvfb|cargo-deny|musl|build-tools) selected[$option]=1 ;;
        *) echo "Unknown Workhorse option: $option" >&2; exit 64 ;;
    esac
    [[ -f $dir/$option ]] || { echo "missing part: $dir/$option" >&2; exit 66; }
    if grep -Fxq "# Workhorse option: $option" "$file"; then
        echo "already added: $option" >&2
        exit 64
    fi
done
if [[ -v selected[nsight] && ! -v selected[cuda] ]]; then
    echo "nsight requires cuda" >&2
    exit 64
fi
for option in cuda nsight xvfb android cargo-deny musl build-tools; do
    if [[ -v selected[$option] ]]; then
        printf '\n# Workhorse option: %s\n' "$option" >> "$file"
        cat "$dir/$option" >> "$file"
    fi
done
