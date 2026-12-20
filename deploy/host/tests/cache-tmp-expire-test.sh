#!/usr/bin/env bash
# Tests for the opt-in /cache/tmp expiry in deploy/workspace/stratum-workspace-attach.sh
# (`--expire-cache-tmp`). Builds a fake tree under a temporary directory with
# controlled timestamps; needs no root and never touches /cache.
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
  old "$t/oldfile" "$t/olddir/a" "$t/mixeddir/stale" "$t/heldfile" "$t/cwddir/a" "$work/outside/olddir/keep" "$work/outside/olddir"
  old "$t/olddir" "$t/mixeddir" "$t/cwddir" "$t/heldfile-dir"
}

run() { # settings as env assignments, output to $work/out
  env -i PATH="$PATH" STRATUM_CACHE_TMP_DIR="$work/tmp" "$@" \
    bash "$attach" --expire-cache-tmp >"$work/out" 2>&1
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
run STRATUM_CACHE_TMP_EXPIRE_DAYS=5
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
run STRATUM_CACHE_TMP_EXPIRE_DAYS=5
check "released file removed on the next pass" gone "$work/tmp/heldfile"
check "released cwd directory removed on the next pass" gone "$work/tmp/cwddir"

# 3. A longer period keeps what is younger than it.
build
run STRATUM_CACHE_TMP_EXPIRE_DAYS=30
check "nothing is older than 30 days" kept "$work/tmp/oldfile"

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

if [ "$fail" -ne 0 ]; then
  echo "cache-tmp-expire-test: FAILED"
  exit 1
fi
echo "cache-tmp-expire-test: all passed"
