#!/bin/bash
# Tests for deploy/stratum-memory-provision.sh. Self-contained: a fake `docker`
# on PATH records each call and fails the one a case names, so nothing touches
# a real daemon.
#
#   deploy/host/tests/stratum-memory-provision-test.sh

set -Euo pipefail
export LC_ALL=C

HERE=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
SCRIPT=$(cd -- "$HERE/../.." && pwd)/stratum-memory-provision.sh
T=$(mktemp -d "${TMPDIR:-/tmp}/stratum-provision-test.XXXXXX")
trap 'rm -rf -- "$T"' EXIT

PASSED=0
FAILED=0
pass() { PASSED=$((PASSED + 1)); printf 'ok    %s\n' "$1"; }
fail() { FAILED=$((FAILED + 1)); printf 'FAIL  %s\n' "$1"; shift; local l; for l in "$@"; do printf '      %s\n' "$l"; done; }

mkdir -p "$T/bin"
# Fake docker: logs its arguments, drains stdin when given -i, says the database exists, and
# fails any call whose arguments contain $STUB_FAIL_ON.
cat >"$T/bin/docker" <<'STUB'
#!/bin/bash
printf '%s\n' "$*" >>"$STUB_LOG"
[[ " $* " != *" -i "* ]] || cat >/dev/null
if [[ -n ${STUB_FAIL_ON:-} && "$*" == *"$STUB_FAIL_ON"* ]]; then echo "ERROR: stub failure" >&2; exit 1; fi
if [[ "$*" == *"FROM pg_database"* ]]; then echo 1; fi
exit 0
STUB
chmod 0755 "$T/bin/docker"

HEX=$(printf 'a%.0s' {1..64})
OUT='' ERR='' RC=0
provision() { # runs the script with the stub; STUB_FAIL_ON from the environment
    : >"$T/calls.log"
    rm -rf -- "$T/secrets"
    RC=0
    STUB_LOG=$T/calls.log PATH="$T/bin:$PATH" bash "$SCRIPT" pgbox "$HEX" "$T/secrets" </dev/null >"$T/out" 2>"$T/err" || RC=$?
    OUT=$(cat -- "$T/out"); ERR=$(cat -- "$T/err")
}

STUB_FAIL_ON='' provision
if [[ $RC == 0 && $OUT == "provisioned db=stratum_t_aaaaaaaaaaaaaaaa"* && -z $ERR ]] && grep -q 'REVOKE ALL' "$T/calls.log" && grep -q 'CREATE EXTENSION' "$T/calls.log"; then
    pass "provision_succeeds_when_every_call_succeeds"
else fail "provision_succeeds_when_every_call_succeeds" "rc=$RC out=$OUT err=$ERR"; fi

STUB_FAIL_ON='REVOKE ALL' provision
if [[ $RC != 0 && $OUT != *provisioned* ]] && ! grep -q 'CREATE EXTENSION' "$T/calls.log"; then
    pass "a_failed_revoke_stops_the_script_and_is_not_reported_as_provisioned"
else fail "a_failed_revoke_stops_the_script_and_is_not_reported_as_provisioned" "rc=$RC out=$OUT"; fi

STUB_FAIL_ON='GRANT ALL' provision
if [[ $RC != 0 && $OUT != *provisioned* ]]; then pass "a_failed_grant_stops_the_script"
else fail "a_failed_grant_stops_the_script" "rc=$RC out=$OUT"; fi

STUB_FAIL_ON='CREATE EXTENSION' provision
if [[ $RC == 0 && $OUT == provisioned* && $ERR == *"CREATE EXTENSION ruvector failed"* ]] && grep -q 'REVOKE ALL' "$T/calls.log"; then
    pass "a_missing_extension_is_reported_on_stderr_and_does_not_fail_the_isolation"
else fail "a_missing_extension_is_reported_on_stderr_and_does_not_fail_the_isolation" "rc=$RC out=$OUT err=$ERR"; fi

printf '\n%d passed, %d failed\n' "$PASSED" "$FAILED"
((FAILED == 0))
