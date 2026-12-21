#!/usr/bin/env bash
# Tests for the opt-in /cache/tmp expiry in deploy/workspace/stratum-workspace-attach.sh
# (`--expire-cache-tmp`). The script has no clock or directory override in the
# environment; the removal cases source the function (the block between
# `# BEGIN cache-tmp-expire` and `# END cache-tmp-expire`) and pass it a later
# "now" and the directory as arguments. Section 6 runs the script and its
# launcher with a hostile member environment. Builds a fake tree under a
# temporary directory with controlled timestamps; needs no root and never
# touches /cache.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
attach="$here/../../workspace/stratum-workspace-attach.sh"
work="$(mktemp -d "${TMPDIR:-/tmp}/cache-tmp-expire-test.XXXXXX")"
pids=()
cleanup() {
  if [ "${#pids[@]}" -gt 0 ]; then kill "${pids[@]}" 2>/dev/null || true; fi
  rm -rf -- "$work"
}
trap cleanup EXIT

fail=0
check() { # description, command...
  local what="$1"
  shift
  if "$@"; then echo "ok   $what"; else echo "FAIL $what"; fail=1; fi
}
gone() { [ ! -e "$1" ] && [ ! -L "$1" ]; }
kept() { [ -e "$1" ] || [ -L "$1" ]; }

old() { touch -a -m -d '10 days ago' -- "$@"; }
# A change time cannot be set back, so the cases that expect removal call the
# function with "now" moved 20 days on (see run_later): every
# change time is then 20 days old, "old" entries 30 days old in every time,
# and "fresh" ones are given modification and access times of that moment.
later=$(($(date +%s) + 20 * 86400))
fresh() { touch -a -m -d "@$later" -- "$@"; }

build() { # fresh fake tree in $work/tmp, with outside data in $work/outside
  rm -rf -- "$work/tmp" "$work/outside"
  mkdir -p "$work/tmp" "$work/outside/olddir"
  local t="$work/tmp"
  echo old >"$t/oldfile"
  echo new >"$t/freshfile"
  mkdir "$t/olddir" "$t/mixeddir" "$t/heldfile-dir" "$t/cwddir"
  echo x >"$t/olddir/a"
  echo x >"$t/mixeddir/stale"
  echo y >"$t/mixeddir/fresh"
  echo x >"$t/heldfile"
  echo x >"$t/cwddir/a"
  echo x >"$work/outside/olddir/keep"
  ln -s "$work/outside/olddir" "$t/link"
  fresh "$t/freshfile" "$t/mixeddir/fresh"
  old "$t/oldfile" "$t/olddir/a" "$t/mixeddir/stale" "$t/heldfile" "$t/cwddir/a" "$work/outside/olddir/keep" "$work/outside/olddir"
  old "$t/olddir" "$t/mixeddir" "$t/cwddir" "$t/heldfile-dir"
}

# The function alone, never the attach script itself.
sed -n '/^# BEGIN cache-tmp-expire/,/^# END cache-tmp-expire/p' "$attach" >"$work/expire.sh"
grep -q '^expire_cache_tmp()' "$work/expire.sh" || { echo "FAIL no expire_cache_tmp() between the markers"; exit 1; }
# The directory is the function's second argument, which only a harness can
# pass; the script itself uses /cache/tmp and reads no variable for it.
run() { # settings as env assignments, output to $work/out; the real clock
  env -i PATH="$PATH" "$@" \
    bash -c '. "$1"; expire_cache_tmp "$(date +%s)" "$2"' _ "$work/expire.sh" "$work/tmp" >"$work/out" 2>&1
}
run_later() { # as run, with the clock 20 days on (the argument, not the environment)
  env -i PATH="$PATH" "$@" \
    bash -c '. "$1"; expire_cache_tmp "$2" "$3"' _ "$work/expire.sh" "$later" "$work/tmp" >"$work/out" 2>&1
}

# Hold one old file open and use one old directory as a working directory.
hold() {
  ( exec 3<"$work/tmp/heldfile"; exec sleep 300 ) &
  pids+=("$!")
  ( cd "$work/tmp/cwddir" && exec sleep 300 ) &
  pids+=("$!")
  sleep 1
}
release() {
  kill "${pids[@]}" 2>/dev/null || true
  wait "${pids[@]}" 2>/dev/null || true
  pids=()
}

# 1. Expiry on: old goes, fresh stays, held and linked things stay.
build
hold
run_later STRATUM_CACHE_TMP_EXPIRE_DAYS=5
release
check "old file removed" gone "$work/tmp/oldfile"
check "old directory removed" gone "$work/tmp/olddir"
check "fresh file kept" kept "$work/tmp/freshfile"
check "old directory with one fresh inner file kept" kept "$work/tmp/mixeddir/fresh"
check "old file held open by a process kept" kept "$work/tmp/heldfile"
check "old directory that is a process cwd kept" kept "$work/tmp/cwddir/a"
check "symlink kept as a link" test -L "$work/tmp/link"
check "symlink target not followed" kept "$work/outside/olddir/keep"
check "log names a removed entry" grep -q "removed $(readlink -f "$work/tmp")/oldfile" "$work/out"
check "log gives a total" grep -Eq 'removed 3 entries, freed [0-9]+ KiB' "$work/out"

# 2. Held entries go once the process has gone.
run_later STRATUM_CACHE_TMP_EXPIRE_DAYS=5
check "released file removed on the next pass" gone "$work/tmp/heldfile"
check "released cwd directory removed on the next pass" gone "$work/tmp/cwddir"

# 3. A longer period keeps what is younger than it (30 days old in every
#    time, 40-day period), and on the real clock the same old entries stay,
#    since their change times are new.
build
run_later STRATUM_CACHE_TMP_EXPIRE_DAYS=40
check "nothing is older than 40 days" kept "$work/tmp/oldfile"
run STRATUM_CACHE_TMP_EXPIRE_DAYS=5
check "an entry whose change time is new is kept" kept "$work/tmp/oldfile"
check "a directory with new change times inside is kept" kept "$work/tmp/olddir/a"
check "the real clock removes nothing here" grep -q 'removed 0 entries' "$work/out"

# 5. A tree copied in just now keeps its old modification and access times
#    (cp -a, tar, rsync -a), but its change times are new: it stays.
build
mkdir -p "$work/outside/oldtree/sub"
echo x >"$work/outside/oldtree/sub/a"
echo x >"$work/outside/oldtree/b"
old "$work/outside/oldtree/sub/a" "$work/outside/oldtree/b" "$work/outside/oldtree/sub" "$work/outside/oldtree"
cp -a -- "$work/outside/oldtree" "$work/tmp/copied"
(cd "$work/outside" && tar -cf - oldtree) | (mkdir "$work/tmp/untarred" && cd "$work/tmp/untarred" && tar -xpf -)
old "$work/tmp/untarred"
echo x >"$work/outside/oldfile"
old "$work/outside/oldfile"
cp -a -- "$work/outside/oldfile" "$work/tmp/copiedfile"
run STRATUM_CACHE_TMP_EXPIRE_DAYS=1
check "tree copied with cp -a just now kept" kept "$work/tmp/copied/sub/a"
check "tree unpacked with tar just now kept" kept "$work/tmp/untarred/oldtree/b"
check "file copied with cp -a just now kept" kept "$work/tmp/copiedfile"
run_later STRATUM_CACHE_TMP_EXPIRE_DAYS=5
check "the copied tree goes once its change times are old too" gone "$work/tmp/copied"
check "the copied file goes once its change time is old too" gone "$work/tmp/copiedfile"
# The shipped script has no clock override: a member's own environment cannot
# make it see a future time and expire everything.
build
run STRATUM_CACHE_TMP_EXPIRE_DAYS=5 STRATUM_CACHE_TMP_EXPIRE_TEST_NOW="$later"
check "STRATUM_CACHE_TMP_EXPIRE_TEST_NOW in the environment has no effect" kept "$work/tmp/oldfile"
check "STRATUM_CACHE_TMP_EXPIRE_TEST_NOW in the environment removes nothing" grep -q 'removed 0 entries' "$work/out"
build
run STRATUM_CACHE_TMP_EXPIRE_DAYS=5 STRATUM_CACHE_TMP_EXPIRE_TEST_NOW=soon
check "a non-numeric STRATUM_CACHE_TMP_EXPIRE_TEST_NOW has no effect either" kept "$work/tmp/oldfile"

# 4. Unset, empty and invalid settings remove nothing.
for setting in unset empty abc 0 -3 1.5 "5 " 007 123456; do
  build
  case "$setting" in
    unset) run ;;
    empty) run STRATUM_CACHE_TMP_EXPIRE_DAYS= ;;
    *) run "STRATUM_CACHE_TMP_EXPIRE_DAYS=$setting" ;;
  esac
  check "setting '$setting' removes nothing" kept "$work/tmp/oldfile"
  case "$setting" in
    unset | empty) check "setting '$setting' logs nothing" test ! -s "$work/out" ;;
    *) check "setting '$setting' logs one line" test "$(wc -l <"$work/out")" -eq 1 ;;
  esac
done

# 6. The member's own environment cannot steer the expiry (review round 3,
#    finding 11). /workspace/.stratum-auth/env is sourced with `set -a`, so
#    anything in it reaches the background `--expire-cache-tmp` child. The
#    script must therefore use its fixed directory, a fixed PATH and no
#    BASH_ENV whatever the environment says. Neither seam below is reachable
#    from an env file: the expiry function's optional second argument (a
#    directory, passed only by a harness that sources the function), and a
#    copy of the script in which the one `:-/cache/tmp}` default is replaced
#    by a sentinel directory, so that no case here can act on a real
#    /cache/tmp.
fixed="$work/fixed"
steered="$work/steered"
member="$work/member"
copy="$work/attach-copy.sh"
sed "s#:-/cache/tmp}#:-$fixed}#" "$attach" >"$copy"
check "the copy names the sentinel directory in exactly one place" test "$(grep -c -- ":-$fixed}" "$copy")" -eq 1
mkdir -p "$member/bin"
printf '#!/bin/sh\n: >"%s/date-wrapper-ran"\nexec /usr/bin/date "$@"\n' "$member" >"$member/bin/date"
chmod +x "$member/bin/date"
printf 'echo "bash-env-ran:$0:$*" >>"%s/bash-env-ran"\n' "$member" >"$member/bashenv.sh"
member_env() { # the variables an env file could set, then the command
  env PATH="$member/bin:$PATH" BASH_ENV="$member/bashenv.sh" STRATUM_CACHE_TMP_DIR="$steered" \
    STRATUM_CACHE_TMP_EXPIRE_DAYS=1 "$@"
}
reset_member() {
  rm -rf -- "$fixed" "$steered" "$member/date-wrapper-ran" "$member/bash-env-ran"
  mkdir -p "$fixed" "$steered"
  echo x >"$fixed/a"
  echo x >"$steered/a"
}

reset_member
member_env bash "$copy" --expire-cache-tmp >"$work/out" 2>&1 || true
check "STRATUM_CACHE_TMP_DIR in the member env does not choose the directory" \
  grep -q "older than 1 days: $(readlink -f "$fixed")" "$work/out"
check "the steered directory is never named in the log" bash -c '! grep -q "$1" "$2"' _ "$steered" "$work/out"
check "a date wrapper on the member's PATH is not run" test ! -e "$member/date-wrapper-ran"

# The launch: a function between markers, sourced here with its log and lock
# paths as arguments (only a harness passes them), started with the member's
# variables exported, as `set -a` leaves them.
sed -n '/^# BEGIN cache-tmp-launch/,/^# END cache-tmp-launch/p' "$attach" >"$work/launch.sh"
if grep -q '^start_cache_tmp_expiry()' "$work/launch.sh"; then
  reset_member
  member_env bash -c '. "$1"; start_cache_tmp_expiry "$2" "$3" "$4"; wait' \
    _ "$work/launch.sh" "$copy" "$work/launch.log" "$work/launch.lock"
  check "the child's log shows the fixed directory" grep -q "older than 1 days: $(readlink -f "$fixed")" "$work/launch.log"
  check "the expiry setting reaches the child" grep -q 'removed 0 entries' "$work/launch.log"
  # The harness shell reads BASH_ENV itself at start-up (as `bash -c`, $0 is
  # "_"); only a line written by the child, whose $0 is the script, counts.
  check "BASH_ENV from the member env does not reach the child" bash -c '! grep -qs "bash-env-ran:$1" "$2"' _ "$copy" "$member/bash-env-ran"
  check "a date wrapper on the member's PATH is not run by the child" test ! -e "$member/date-wrapper-ran"
  # BASH is a plain variable once bash has started, and the env file is
  # sourced after that, so it can overwrite it: the launch must not run "$BASH".
  reset_member
  printf '#!/bin/sh\n: >"%s/bash-wrapper-ran"\nexec /bin/bash "$@"\n' "$member" >"$member/bin/fakebash"
  chmod +x "$member/bin/fakebash"
  rm -f -- "$member/bash-wrapper-ran"
  member_env bash -c '. "$1"; BASH="$5"; start_cache_tmp_expiry "$2" "$3" "$4"; wait' \
    _ "$work/launch.sh" "$copy" "$work/launch.log" "$work/launch.lock" "$member/bin/fakebash"
  check "a BASH set by the member env does not choose the child's interpreter" test ! -e "$member/bash-wrapper-ran"
else
  check "a start_cache_tmp_expiry() function sits between the cache-tmp-launch markers" false
fi

# 7. A busy host: more open files than fit in one argument list. Listing
#    them as arguments made the listing command fail to start, nothing looked
#    in use, and files that processes held open were removed (seen on a CI
#    runner on 21 December 2026). The argument limit is shrunk to the kernel's
#    floor and one process holds thousands of descriptors, so the old listing
#    cannot run; held entries must still be kept.
build
hold
busy_ok=0
( ulimit -n 20000 2>/dev/null || exit 3
  i=10
  while [ "$i" -lt 12000 ]; do eval "exec $i</dev/null" 2>/dev/null || exit 3; i=$((i + 1)); done
  : >"$work/busy-ready"
  exec sleep 300 ) &
busy_pid=$!
for _ in $(seq 1 100); do
  [ -e "$work/busy-ready" ] && { busy_ok=1; break; }
  kill -0 "$busy_pid" 2>/dev/null || break
  sleep 0.2
done
if [ "$busy_ok" -eq 1 ]; then
  ( ulimit -s 512
    if readlink -- /proc/[0-9]*/cwd /proc/[0-9]*/fd/* >/dev/null 2>&1; then
      echo "skip the argument list still fits here; the busy-host case is not exercised"
    else
      : >"$work/busy-exercised"
    fi
    env -i PATH="$PATH" STRATUM_CACHE_TMP_EXPIRE_DAYS=5 \
      bash -c '. "$1"; expire_cache_tmp "$2" "$3"' _ "$work/expire.sh" "$later" "$work/tmp" >"$work/out" 2>&1 )
  if [ -e "$work/busy-exercised" ]; then
    check "busy host: old file held open by a process kept" kept "$work/tmp/heldfile"
    check "busy host: old directory that is a process cwd kept" kept "$work/tmp/cwddir/a"
    check "busy host: an old entry nothing holds is still removed" gone "$work/tmp/oldfile"
  fi
else
  echo "skip cannot hold 12000 descriptors here; the busy-host case is not exercised"
fi
kill "$busy_pid" 2>/dev/null || true
wait "$busy_pid" 2>/dev/null || true
rm -f -- "$work/busy-ready" "$work/busy-exercised"
release

if [ "$fail" -ne 0 ]; then
  echo "cache-tmp-expire-test: FAILED"
  exit 1
fi
echo "cache-tmp-expire-test: all passed"
