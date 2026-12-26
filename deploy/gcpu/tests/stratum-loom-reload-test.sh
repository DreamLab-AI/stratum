#!/bin/bash
# Tests for the copy made by deploy/gcpu/stratum-loom-reload.sh. No root and no
# daemon: a copy of the script runs on throwaway directories, with its absolute
# commands pointed at stubs. `stat` reports the destinations as root's, `runuser`
# records the user it was asked for and runs the command as the test user, and
# the Loom's reload binary only records its arguments. rsync and find are real.
#
#   deploy/gcpu/tests/stratum-loom-reload-test.sh

set -Euo pipefail
export LC_ALL=C

HERE=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
SCRIPT=${SCRIPT:-$HERE/../stratum-loom-reload.sh}
T=$(mktemp -d "${TMPDIR:-/tmp}/loom-reload-test.XXXXXX")
T=$(realpath -e -- "$T")
trap 'rm -rf -- "$T"' EXIT

PASSED=0
FAILED=0
pass() { PASSED=$((PASSED + 1)); printf 'ok    %s\n' "$1"; }
fail() { FAILED=$((FAILED + 1)); printf 'FAIL  %s\n' "$1"; shift; local l; for l in "$@"; do printf '      %s\n' "$l"; done; }
# check NAME COMMAND...: pass when the command succeeds.
check() { local name=$1; shift; if "$@"; then pass "$name"; else fail "$name"; fi; }

mkdir "$T/bin"
cat >"$T/bin/stat" <<'STUB'
#!/bin/bash
case "$*" in
    "-c %u -- "*) echo "${STUB_DEST_UID:-0}" ;;
    "-c %a -- "*) echo 755 ;;
    # The version before LOOM_SOURCE_USER asked for the owner: another user's, through a link.
    "-L -c %U -- "*) [ -L "${*: -1}" ] && echo victim || echo publisher ;;
    *) exec "$REAL_STAT" "$@" ;;
esac
STUB
cat >"$T/bin/id" <<'STUB'
#!/bin/sh
case "$*" in
    "-u -- root") echo 0 ;;
    "-u -- nobody-here") exit 1 ;;
    *) echo 1234 ;;
esac
STUB
cat >"$T/bin/runuser" <<'STUB'
#!/bin/sh
echo "$*" >>"$LOG/runuser"
shift 3
# The source changing under the copy: a file becomes a link just before the data
# is sent, or the sender reports a file that vanished (rsync's exit 24).
case "$*" in
    "rsync --server --sender "*)
        [ -z "${STUB_SWAP:-}" ] || ln -sfn "$OUT/file" "$STUB_SWAP"
        if [ -n "${STUB_VANISH:-}" ]; then exit 24; fi ;;
esac
exec "$@"
STUB
cat >"$T/bin/loom-reload-published-generation" <<'STUB'
#!/bin/sh
echo "$*" >>"$LOG/loom"
STUB
chmod +x "$T/bin"/*
sed -e "s|/usr/local/bin/|$T/bin/|g" -e "s|/usr/sbin/runuser|$T/bin/runuser|g" \
    "$SCRIPT" >"$T/script.sh"
REAL_STAT=$(command -v stat)
S="$T/a source" D=$T/sidecar OUT=$T/outside
export REAL_STAT OUT LOG=$T/log
# fixture: published data and bundles holding ordinary files, links that lead out
# of the tree, a FIFO and a pair of hard links.
fixture() {
    rm -rf -- "$S" "$D" "$OUT" "$LOG"
    mkdir -p "$S/data/graph" "$S/bundles/abc/data" "$D/data" "$D/bundles" "$OUT/dir" "$LOG"
    echo outside >"$OUT/file"
    echo outside >"$OUT/dir/inner"
    echo index >"$S/data/index.json"
    echo graph >"$S/data/graph/full.bin"
    echo bundle >"$S/bundles/abc/data/index.json"
    chmod 4700 "$S/data/index.json"
    ln -- "$S/data/index.json" "$S/data/index-again.json"
    local tree
    for tree in "$S/data" "$S/bundles/abc/data"; do
        ln -s -- "$OUT/file" "$tree/file-link"
        ln -s -- "$OUT/dir" "$tree/dir-link"
        ln -s -- index.json "$tree/near-link"
        mkfifo "$tree/pipe"
    done
}
RC=0
run() {
    RC=0
    env PATH="$T/bin:$PATH" LOOM_SOURCE_DATA="$S/data" LOOM_SOURCE_BUNDLES="$S/bundles" \
        LOOM_SOURCE_USER="${SOURCE_USER-publisher}" \
        LOOM_SIDECAR_ROOT="$D" LOOM_SIDECAR_USER=node LOOM_SIDECAR_COMPOSE="$T/compose.yml" \
        timeout 60 bash "$T/script.sh" >"$T/out" 2>&1 </dev/null || RC=$?
}
others() { find "$D" ! -type f ! -type d; }

fixture
run
check run_succeeds test "$RC" = 0
check only_files_and_directories_arrive test -z "$(others)"
check published_files_arrive cmp -s "$S/data/graph/full.bin" "$D/data/graph/full.bin"
check retained_bundles_arrive cmp -s "$S/bundles/abc/data/index.json" "$D/bundles/abc/data/index.json"
check modes_are_set_outright test "$("$REAL_STAT" -c %a "$D/data/index.json" "$D/data/graph" | tr '\n' ' ')" = "644 755 "
check hard_links_arrive_as_separate_files test "$("$REAL_STAT" -c %h "$D/data/index.json" "$D/data/index-again.json" | tr '\n' ' ')" = "1 1 "
# Every command that opens the source runs as the user that the settings name.
check source_is_verified_as_its_user grep -q "^-u publisher -- $T/bin/loom-reload-published-generation verify " "$LOG/runuser"
check source_is_sent_as_its_user test "$(grep -c '^-u publisher -- rsync --server --sender ' "$LOG/runuser")" = 2

# What an earlier run left: links and a FIFO under names the source still has, or
# no longer has, and a plain file under a name that is now a link in the source.
fixture
ln -s -- "$OUT/file" "$D/data/file-link"
ln -s -- "$OUT/dir" "$D/data/graph"
ln -s -- "$OUT/file" "$D/data/gone"
mkfifo "$D/data/pipe"
echo stale >"$D/data/near-link"
mkdir "$D/data/dir-link"
echo stale >"$D/data/dir-link/old"
run
check rerun_succeeds test "$RC" = 0
check leftover_links_and_specials_are_removed test -z "$(others)"
check leftover_under_a_source_link_is_removed test ! -e "$D/data/near-link" -a ! -e "$D/data/dir-link"
check nothing_is_written_through_a_leftover_link test "$(cat "$OUT/file" "$OUT/dir/inner" | tr '\n' ' ')" = "outside outside "
check leftover_directory_link_is_replaced cmp -s "$S/data/graph/full.bin" "$D/data/graph/full.bin"

fixture
STUB_SWAP=$S/data/graph/full.bin run
check a_link_made_during_the_copy_does_not_arrive test -z "$(others)" -a ! -e "$D/data/graph/full.bin"

fixture
STUB_VANISH=1 run
check a_failed_copy_does_not_reload test "$RC" != 0 -a ! -s "$D/data/index.json" -a "$(grep -cv '^verify ' "$LOG/loom")" = 0

# A source replaced by a link to another user's directory does not choose the reader.
fixture
mv -T -- "$S/bundles" "$T/victims" && ln -s -- "$T/victims" "$S/bundles"
run
rm -rf -- "$T/victims"
check a_linked_source_does_not_choose_the_reader test "$(grep -av '^-u node ' "$LOG/runuser" | cut -d' ' -f2 | sort -u)" = publisher

for user in root nobody-here ""; do
    fixture
    SOURCE_USER=$user run
    check "source_user_'$user'_is_refused" test "$RC" = 1 -a -z "$(find "$D" -type f)" -a ! -e "$LOG/loom"
done

fixture
STUB_DEST_UID=1000 run
check destination_not_owned_by_root_is_refused test "$RC" = 1 -a -z "$(find "$D" -type f)" -a ! -e "$LOG/loom"

printf '\n%d passed, %d failed\n' "$PASSED" "$FAILED"
((FAILED == 0))
