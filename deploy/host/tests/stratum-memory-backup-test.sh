#!/bin/bash
# Tests for deploy/stratum-memory-backup.sh. Self-contained: a fake `docker` and
# a fake `age` on PATH record each call, so nothing touches a daemon, a database
# or a real key. The fake `age` only base64-encodes, which is enough to show
# where the plaintext goes and that it never reaches a file.
#
#   deploy/host/tests/stratum-memory-backup-test.sh

set -Euo pipefail
export LC_ALL=C

HERE=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
SCRIPT=$(cd -- "$HERE/../.." && pwd)/stratum-memory-backup.sh
T=$(mktemp -d "${TMPDIR:-/tmp}/stratum-membackup-test.XXXXXX")
trap 'rm -rf -- "$T"' EXIT

PASSED=0
FAILED=0
pass() { PASSED=$((PASSED + 1)); printf 'ok    %s\n' "$1"; }
fail() { FAILED=$((FAILED + 1)); printf 'FAIL  %s\n' "$1"; shift; local l; for l in "$@"; do printf '      %s\n' "$l"; done; }

mkdir -p "$T/bin"
# Fake docker: logs its arguments; lists two member databases; answers the row
# count with $STUB_ROWS; pg_dump prints a marker; pg_restore stores what it is
# given on standard input; any call whose arguments contain $STUB_FAIL_ON fails.
cat >"$T/bin/docker" <<'STUB'
#!/bin/bash
printf '%s\n' "$*" >>"$STUB_LOG"
if [[ -n ${STUB_FAIL_ON:-} && "$*" == *"$STUB_FAIL_ON"* ]]; then echo "ERROR: stub failure" >&2; exit 1; fi
case "$*" in
  *" pg_restore "*) cat >"$STUB_RESTORED"; exit 0 ;;
  *" pg_dump "*) printf 'PLAINTEXT-MARKER'; exit 0 ;;
esac
[[ " $* " != *" -i "* ]] || cat >/dev/null
case "$*" in
  *"datname ~"*) printf 'stratum_t_aaaaaaaaaaaaaaaa\nstratum_t_bbbbbbbbbbbbbbbb\n' ;;
  *"FROM pg_database WHERE datname="*) echo 1 ;;
  *"FROM public.memory_entries"*)
    # As Postgres does: a statement that names a table which does not exist
    # fails as a whole, whatever else it tests for.
    if [[ ${STUB_ROWS:-0} == unavailable ]]; then echo 'ERROR:  relation "public.memory_entries" does not exist' >&2; exit 1; fi
    echo "${STUB_ROWS:-0}" ;;
  *to_regclass*) if [[ ${STUB_ROWS:-0} == unavailable ]]; then echo f; else echo t; fi ;;
esac
exit 0
STUB
# Fake age: encrypt reads standard input and writes it base64 encoded; decrypt
# reads the last argument (the file) and decodes it.
cat >"$T/bin/age" <<'STUB'
#!/bin/bash
printf '%s\n' "$*" >>"$STUB_LOG"
[[ -z ${STUB_AGE_FAIL:-} ]] || { echo "age: stub failure" >&2; exit 1; }
if [[ " $* " == *" --decrypt "* ]]; then
  base64 -d -- "${@: -1}"
else
  base64
fi
STUB
chmod 0755 "$T/bin/docker" "$T/bin/age"

HEX_A=$(printf 'a%.0s' {1..64})
mkdir -p "$T/dest"
printf '# a comment\nage1examplerecipientpublickey\n' >"$T/recipients"
printf 'AGE-SECRET-KEY-PQ-1FAKEIDENTITYCONTENT\n' >"$T/identity"
chmod 0600 "$T/identity"
OUT='' ERR='' RC=0
run() { # args to the script; STUB_* from the environment
    : >"$T/calls.log"
    RC=0
    STUB_LOG=$T/calls.log STUB_RESTORED=$T/restored PATH="$T/bin:$PATH" bash "$SCRIPT" "$@" </dev/null >"$T/out" 2>"$T/err" || RC=$?
    OUT=$(cat -- "$T/out"); ERR=$(cat -- "$T/err")
}

rm -f "$T"/dest/*
STUB_FAIL_ON='' STUB_ROWS=7 run dump pgbox "$T/recipients" "$T/dest"
modes=$(stat -c '%a' "$T"/dest/*.age | sort -u | tr '\n' ' ')
if [[ $RC == 0 && $(ls "$T/dest" | wc -l) == 2 && $modes == "600 " && $OUT == *"rows_after_dump=7"* ]] \
    && [[ $(base64 -d <"$T/dest/memory-stratum_t_aaaaaaaaaaaaaaaa.dump.age") == PLAINTEXT-MARKER ]]; then
    pass "dump_writes_one_0600_file_per_member_database"
else fail "dump_writes_one_0600_file_per_member_database" "rc=$RC modes=$modes out=$OUT err=$ERR"; fi

if ! grep -rq 'PLAINTEXT-MARKER' "$T/dest" && ! compgen -G "$T/dest/*.partial" >/dev/null; then
    pass "the_plaintext_dump_reaches_no_file_and_no_partial_is_left"
else fail "the_plaintext_dump_reaches_no_file_and_no_partial_is_left"; fi

if grep -q -- '--format=custom' "$T/calls.log" && grep -q -- '--recipients-file' "$T/calls.log" \
    && ! grep -q 'docker exec -t\|docker exec -it\| -t \| -it ' "$T/calls.log"; then
    pass "dump_uses_custom_format_a_recipients_file_and_no_tty"
else fail "dump_uses_custom_format_a_recipients_file_and_no_tty"; fi

rm -f "$T"/dest/*
STUB_FAIL_ON='pg_dump' run dump pgbox "$T/recipients" "$T/dest"
if [[ $RC != 0 && -z $(ls -A "$T/dest") ]]; then pass "a_failed_pg_dump_stops_the_script_and_keeps_no_file"
else fail "a_failed_pg_dump_stops_the_script_and_keeps_no_file" "rc=$RC files=$(ls -A "$T/dest")"; fi

rm -f "$T"/dest/*
STUB_FAIL_ON='' STUB_AGE_FAIL=1 run dump pgbox "$T/recipients" "$T/dest"
if [[ $RC != 0 && -z $(ls -A "$T/dest") ]]; then pass "a_failed_age_stops_the_script_and_keeps_no_file"
else fail "a_failed_age_stops_the_script_and_keeps_no_file" "rc=$RC files=$(ls -A "$T/dest")"; fi

: >"$T/empty-recipients"
run dump pgbox "$T/empty-recipients" "$T/dest"
if [[ $RC != 0 && $ERR == *"holds no recipient"* ]] && ! grep -q pg_dump "$T/calls.log"; then pass "an_empty_recipients_file_is_refused_before_any_dump"
else fail "an_empty_recipients_file_is_refused_before_any_dump" "rc=$RC err=$ERR"; fi

# Restore.
printf 'PLAINTEXT-MARKER' | base64 >"$T/one.dump.age"
mkdir -p "$T/secrets"
STUB_ROWS=unavailable run restore pgbox "$T/identity" "$T/secrets" "$HEX_A" "$T/one.dump.age"
if [[ $RC == 0 && $(cat "$T/restored") == PLAINTEXT-MARKER ]] \
    && grep -q -- '--dbname=stratum_t_aaaaaaaaaaaaaaaa --single-transaction' "$T/calls.log" \
    && grep -q 'REVOKE ALL' "$T/calls.log" \
    && grep -q -- '--identity' "$T/calls.log" \
    && [[ $(stat -c '%a' "$T/secrets/${HEX_A}.pgpass") == 600 ]]; then
    pass "restore_provisions_then_loads_the_decrypted_stream_in_one_transaction"
else fail "restore_provisions_then_loads_the_decrypted_stream_in_one_transaction" "rc=$RC out=$OUT err=$ERR"; fi

if ! grep -q 'FAKEIDENTITYCONTENT' "$T/calls.log" "$T/out" "$T/err" \
    && ! grep -q "$(cat "$T/secrets/${HEX_A}.pgpass")" "$T/calls.log" "$T/out" "$T/err"; then
    pass "no_identity_or_password_value_reaches_an_argument_or_the_output"
else fail "no_identity_or_password_value_reaches_an_argument_or_the_output"; fi

cp "$T/identity" "$T/identity-open"; chmod 0644 "$T/identity-open"
run restore pgbox "$T/identity-open" "$T/secrets" "$HEX_A" "$T/one.dump.age"
if [[ $RC != 0 && $ERR == *"mode 0600 or 0400"* ]] && ! grep -q pg_restore "$T/calls.log"; then pass "an_identity_readable_by_others_is_refused"
else fail "an_identity_readable_by_others_is_refused" "rc=$RC err=$ERR"; fi

for rows in 0 3; do
    STUB_ROWS=$rows run restore pgbox "$T/identity" "$T/secrets" "$HEX_A" "$T/one.dump.age"
    if [[ $RC != 0 && $ERR == *"fresh memory volume"* ]] && ! grep -q pg_restore "$T/calls.log"; then pass "a_database_with_a_table_of_${rows}_rows_is_not_restored_into"
    else fail "a_database_with_a_table_of_${rows}_rows_is_not_restored_into" "rc=$RC err=$ERR"; fi
done

STUB_ROWS=unavailable STUB_AGE_FAIL=1 run restore pgbox "$T/identity" "$T/secrets" "$HEX_A" "$T/one.dump.age"
if [[ $RC != 0 && $ERR == *"could not decrypt"* ]] && ! grep -q pg_restore "$T/calls.log"; then pass "a_file_that_does_not_decrypt_is_refused_before_pg_restore_runs"
else fail "a_file_that_does_not_decrypt_is_refused_before_pg_restore_runs" "rc=$RC err=$ERR"; fi

STUB_ROWS=unavailable STUB_FAIL_ON='pg_restore' run restore pgbox "$T/identity" "$T/secrets" "$HEX_A" "$T/one.dump.age"
if [[ $RC != 0 && $OUT != *restored* ]]; then pass "a_failed_pg_restore_is_not_reported_as_restored"
else fail "a_failed_pg_restore_is_not_reported_as_restored" "rc=$RC out=$OUT"; fi

run restore pgbox "$T/identity" "$T/secrets" "NOTHEX" "$T/one.dump.age"
if [[ $RC != 0 && $ERR == *"64 lowercase hex"* ]]; then pass "a_bad_owner_key_is_refused"
else fail "a_bad_owner_key_is_refused" "rc=$RC err=$ERR"; fi

STUB_ROWS=4 run count pgbox "$HEX_A"
if [[ $RC == 0 && $OUT == "db=stratum_t_aaaaaaaaaaaaaaaa rows=4" ]]; then pass "count_prints_a_number_and_no_value"
else fail "count_prints_a_number_and_no_value" "rc=$RC out=$OUT"; fi

# A member whose memory server never started has no table. The count must say
# so and succeed: this is the state `restore` requires, so a count that errors
# here makes every restore fail.
STUB_ROWS=unavailable run count pgbox "$HEX_A"
if [[ $RC == 0 && $OUT == "db=stratum_t_aaaaaaaaaaaaaaaa rows=unavailable" && -z $ERR ]]; then pass "count_of_a_database_with_no_table_says_unavailable_and_succeeds"
else fail "count_of_a_database_with_no_table_says_unavailable_and_succeeds" "rc=$RC out=$OUT err=$ERR"; fi

rm -f "$T/dest"/*
STUB_ROWS=unavailable run dump pgbox "$T/recipients" "$T/dest"
if [[ $RC == 0 && $OUT == *"rows_after_dump=unavailable"* && $ERR != *"does not exist"* ]]; then pass "dump_of_a_database_with_no_table_reports_unavailable_without_an_error"
else fail "dump_of_a_database_with_no_table_reports_unavailable_without_an_error" "rc=$RC out=$OUT err=$ERR"; fi

STUB_FAIL_ON='to_regclass' run count pgbox "$HEX_A"
if [[ $RC != 0 && $ERR == *"could not read"* && $OUT != *"rows="* ]]; then pass "a_count_that_cannot_be_read_fails_and_prints_no_row_count"
else fail "a_count_that_cannot_be_read_fails_and_prints_no_row_count" "rc=$RC out=$OUT err=$ERR"; fi

printf '\n%d passed, %d failed\n' "$PASSED" "$FAILED"
((FAILED == 0))
