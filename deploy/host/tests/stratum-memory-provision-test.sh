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
if [[ " $* " == *" -i "* ]]; then
  # Act like psql: read the script a line at a time and record each line. A line
  # naming $STUB_FAIL_STDIN is refused; psql stops there only with ON_ERROR_STOP=1
  # in its arguments, and otherwise carries on to the next line, as the real one does.
  stop=0; [[ "$*" == *"ON_ERROR_STOP=1"* ]] && stop=1
  rc=0
  while IFS= read -r line; do
    if ((rc != 0 && stop)); then continue; fi
    if [[ -n ${STUB_FAIL_STDIN:-} && "$line" == *"$STUB_FAIL_STDIN"* ]]; then echo "ERROR: stub refused: $line" >&2; rc=3; continue; fi
    printf '%s\n' "$line" >>"$STUB_STDIN"
  done
  ((rc == 0)) || exit "$rc"
fi
if [[ -n ${STUB_FAIL_ON:-} && "$*" == *"$STUB_FAIL_ON"* ]]; then echo "ERROR: stub failure" >&2; exit 1; fi
if [[ "$*" == *"FROM pg_database"* ]]; then echo 1; fi
exit 0
STUB
chmod 0755 "$T/bin/docker"

HEX=$(printf 'a%.0s' {1..64})
OUT='' ERR='' RC=0
provision() { # runs the script with the stub; STUB_FAIL_ON from the environment
    : >"$T/calls.log"; : >"$T/stdin.log"
    rm -rf -- "$T/secrets"
    RC=0
    STUB_LOG=$T/calls.log STUB_STDIN=$T/stdin.log PATH="$T/bin:$PATH" bash "$SCRIPT" pgbox "$HEX" "$T/secrets" </dev/null >"$T/out" 2>"$T/err" || RC=$?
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

# Issue #110: the password statement is never sent with statement logging on.
STUB_FAIL_ON='' provision
PWSTMT=$(grep -n 'PASSWORD' "$T/stdin.log" | head -1 | cut -d: -f1)
ok=1
for setting in "log_transaction_sample_rate = 0" "pg_stat_statements.track = 'none'" "track_activities = off" "log_statement = 'none'" "log_min_error_statement = 'panic'" "log_min_duration_statement = -1" "log_min_duration_sample = -1" "log_error_verbosity = 'terse'"; do
    n=$(grep -n -F -- "SET $setting;" "$T/stdin.log" | head -1 | cut -d: -f1)
    [[ -n $n && -n $PWSTMT && $n -lt $PWSTMT ]] || ok=0
done
for v in 'ECHO none' 'VERBOSITY terse' 'SHOW_CONTEXT never'; do
    n=$(grep -n -F -- "\\set $v" "$T/stdin.log" | head -1 | cut -d: -f1)
    [[ -n $n && -n $PWSTMT && $n -lt $PWSTMT ]] || ok=0
done
if ((ok)) && grep -q -- 'psql -X ' "$T/calls.log" && ! grep -qE -- ' -(e|a|b)( |$)|--echo' "$T/calls.log"; then
    pass "every_log_setting_precedes_the_password_statement_in_the_same_psql_session"
else fail "every_log_setting_precedes_the_password_statement_in_the_same_psql_session" "pwline=$PWSTMT" "$(cat "$T/stdin.log")"; fi

if [[ $(grep -c 'PASSWORD' "$T/stdin.log") -ge 1 && $(grep -c 'PASSWORD' "$T/calls.log") == 0 ]]; then
    pass "the_password_is_on_standard_input_and_in_no_argument"
else fail "the_password_is_on_standard_input_and_in_no_argument"; fi

for bad in "log_statement" "log_min_error_statement" "log_min_duration_statement" "log_min_duration_sample" "log_error_verbosity" "log_transaction_sample_rate" "pg_stat_statements.track" "track_activities"; do
    STUB_FAIL_STDIN="SET $bad" provision
    if [[ $RC != 0 && $OUT != *provisioned* ]] && ! grep -q 'PASSWORD' "$T/stdin.log" && ! grep -q 'CREATE DATABASE\|REVOKE ALL' "$T/calls.log"; then
        pass "a_refused_${bad}_sends_no_password_statement_and_stops_the_script"
    else fail "a_refused_${bad}_sends_no_password_statement_and_stops_the_script" "rc=$RC out=$OUT" "$(cat "$T/stdin.log")"; fi
done

# The guard matters: without ON_ERROR_STOP the same refused SET lets the password line through.
sed 's/ -v ON_ERROR_STOP=1 << SQL/ << SQL/' "$SCRIPT" >"$T/no-stop.sh"
: >"$T/calls.log"; : >"$T/stdin.log"; rm -rf -- "$T/secrets"
STUB_FAIL_STDIN="SET log_statement" STUB_LOG=$T/calls.log STUB_STDIN=$T/stdin.log PATH="$T/bin:$PATH" bash "$T/no-stop.sh" pgbox "$HEX" "$T/secrets" </dev/null >/dev/null 2>&1 || true
if ! grep -q 'ON_ERROR_STOP=1 << SQL' "$T/no-stop.sh" && grep -q 'PASSWORD' "$T/stdin.log"; then pass "without_on_error_stop_the_stub_lets_the_password_line_through"
else fail "without_on_error_stop_the_stub_lets_the_password_line_through" "$(cat "$T/stdin.log")"; fi

printf '\n%d passed, %d failed\n' "$PASSED" "$FAILED"
((FAILED == 0))
