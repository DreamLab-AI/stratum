#!/usr/bin/env bash
# Run reviewed local transformations. Never evaluate commands from the workflow.
set -euo pipefail
umask 077
here=$(cd "$(dirname "$0")" && pwd)
state=${1:?supply a private checkpoint path}
if [[ $# == 2 ]]; then
    stratum-chain start "$here/availability.json" "$2" "$state" >/dev/null
fi
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
while true; do
    status=$(stratum-chain status "$state")
    jq -e '.workflow=="availability" and .worker==null' <<<"$status" >/dev/null || {
        echo "Check the workflow and reconcile the reserved step before continuing." >&2
        exit 1
    }
    step=$(jq -r '.next // empty' <<<"$status")
    [[ -n $step ]] || break
    stratum-chain take "$state" --checkpoint "$(jq -r .checkpoint <<<"$status")" --worker jq >"$scratch/packet"
    case $step in
        extract) filter='.skills | select(type=="array" and all(.[]; (.name|type)=="string" and (.available|type)=="boolean")) | map({name,available})' ;;
        split) filter='{count:length,ready:map(select(.available).name),missing:map(select(.available|not).name)}' ;;
        verify) filter='select(.count == ([.ready[],.missing[]]|unique|length)) | {total:.count,available:(.ready|length),unavailable:(.missing|sort)}' ;;
        *) echo "Unexpected step" >&2; exit 1 ;;
    esac
    jq -ej '.input' "$scratch/packet" | jq -es "select(length==1) | .[0] | $filter" >"$scratch/result"
    stratum-chain finish "$state" --ticket "$(jq -r .ticket "$scratch/packet")" "$scratch/result" >/dev/null
done
stratum-chain read "$state"
