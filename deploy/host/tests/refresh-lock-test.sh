#!/bin/bash
# Tests for the stale-version guard of deploy/refresh-lock.sh. Self-contained:
# the script runs in a throwaway copy of the files that name the version, with
# registry-workspace.sh replaced by a stub that exits 7, so a run that gets
# past the guard stops there (exit 7) and nothing touches the network or cargo.
#
#   deploy/host/tests/refresh-lock-test.sh

set -Euo pipefail
export LC_ALL=C

HERE=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
REPO=$(cd -- "$HERE/../../.." && pwd)
T=$(mktemp -d "${TMPDIR:-/tmp}/refresh-lock-test.XXXXXX")
trap 'rm -rf -- "$T"' EXIT

PASSED=0
FAILED=0
pass() { PASSED=$((PASSED + 1)); printf 'ok    %s\n' "$1"; }
fail() { FAILED=$((FAILED + 1)); printf 'FAIL  %s\n' "$1"; shift; local l; for l in "$@"; do printf '      %s\n' "$l"; done; }

W=$T/repo
# fixture: a fresh copy of the version-bearing files.
fixture() {
    rm -rf -- "$W"
    mkdir -p "$W/deploy/examples" "$W/deploy/host" "$W/docs/guides" "$W/sidecars/stratum-rvf" "$W/crates/stratum-node-cli"
    cp -- "$REPO/Cargo.toml" "$W/"
    cp -- "$REPO"/deploy/Dockerfile "$REPO"/deploy/README.md "$REPO"/deploy/refresh-lock.sh "$REPO"/deploy/compose*.yml "$REPO"/deploy/tenant-compose*.yml "$W/deploy/"
    cp -- "$REPO/deploy/examples/instance.env.example" "$W/deploy/examples/"
    cp -- "$REPO/deploy/host/README.md" "$W/deploy/host/"
    cp -- "$REPO/crates/stratum-node-cli/README.md" "$W/crates/stratum-node-cli/"
    cp -- "$REPO/docs/guides/quick-start.md" "$W/docs/guides/"
    cp -- "$REPO/sidecars/stratum-rvf/Cargo.toml" "$W/sidecars/stratum-rvf/"
    printf '#!/bin/sh\nexit 7\n' >"$W/deploy/registry-workspace.sh"
}
VERSION=$(sed -n 's/^ARG STRATUM_VERSION=\(.*\)$/\1/p' "$REPO/deploy/Dockerfile" | sort -u)

RC=0 ERR=''
guard() { RC=0; sh "$W/deploy/refresh-lock.sh" >"$T/out" 2>"$T/err" </dev/null || RC=$?; ERR=$(cat -- "$T/err"); }

# stale CASE FILE SED-EXPRESSION: the guard must stop, naming FILE.
stale() {
    fixture
    sed -i "$3" "$W/$2"
    guard
    if [[ $RC == 1 && $ERR == *"do not name $VERSION"* && $ERR == *"$2"* ]]; then pass "$1"
    else fail "$1" "rc=$RC err=$ERR"; fi
}

fixture
guard
if [[ $RC == 7 ]]; then pass "guard_lets_a_tree_that_names_the_version_through"
else fail "guard_lets_a_tree_that_names_the_version_through" "rc=$RC err=$ERR"; fi

stale guard_refuses_a_stale_compose_egress_image deploy/compose.egress.yml 's|\(image: stratum-egress-jobs:\).*|\10.0.0-old|'
stale guard_refuses_a_stale_tenant_compose_image deploy/tenant-compose.yml 's|\(image: stratum-runner:\).*|\10.0.0-old|'
stale guard_refuses_a_stale_quick_start_build docs/guides/quick-start.md '0,/stratum-report:[0-9][0-9A-Za-z.+-]*/s//stratum-report:0.0.0-old/'
stale guard_refuses_a_stale_instance_release_dir deploy/examples/instance.env.example 's|^\(STRATUM_RELEASE_DIR=.*/v\).*|\10.0.0-old|'
stale guard_refuses_a_stale_cli_readme_install_line crates/stratum-node-cli/README.md 's|\(stratum-node-cli --version \)[^ ]*|\10.0.0-old|'
stale guard_refuses_a_stale_host_readme_release_dir deploy/host/README.md '0,/^STRATUM_RELEASE_DIR=.*/s||STRATUM_RELEASE_DIR=/opt/stratum-releases/v0.0.0-old|'
stale guard_refuses_a_stale_sidecar_version sidecars/stratum-rvf/Cargo.toml '0,/^version = .*/s//version = "0.0.0-old"/'

printf '\n%d passed, %d failed\n' "$PASSED" "$FAILED"
((FAILED == 0))
