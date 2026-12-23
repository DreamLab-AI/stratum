#!/bin/bash
# Tests for deploy/host/stratum-host.sh: undo and remove-slots (bridge
# directories in service, per-slot directories), the per-slot and member
# directories, and host-addresses. Self-contained: no root, no Docker daemon,
# no real user, nothing outside a throwaway directory.
#
#   deploy/host/tests/stratum-host-test.sh
#
# The script under test hard-sets PATH, so PATH shims could not reach it.
# Instead each case sources it in a subshell (it runs main only when executed)
# and replaces the few functions that touch the host: need_root, root_owned,
# the user lookups, install, findmnt, systemctl, umount, ip, and the three
# per-daemon container listers. Everything else, including every rm, rmdir and
# state-file write, runs for real on files under the temporary directory.

set -Euo pipefail
export LC_ALL=C
umask 022

HERE=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
SCRIPT=$(cd -- "$HERE/.." && pwd)/stratum-host.sh
SAVED_PATH=$PATH

# Nothing the caller exported may stand in for a test's own arguments.
while IFS= read -r v; do unset "$v"; done < <(compgen -e | grep '^STRATUM_' || true)

T=$(mktemp -d "${TMPDIR:-/tmp}/stratum-host-test.XXXXXX")
T=$(cd -- "$T" && pwd -P)
trap 'rm -rf -- "$T"' EXIT

PASSED=0
FAILED=0
pass() { PASSED=$((PASSED + 1)); printf 'ok    %s\n' "$1"; }
fail() { FAILED=$((FAILED + 1)); printf 'FAIL  %s\n' "$1"; shift; local l; for l in "$@"; do printf '      %s\n' "$l"; done; }

# ---------------------------------------------------------------------------
# Fixture: a project "proj" whose state file records what prepare and
# add-slots would have made, laid out under $T/case.

CASE=$T/case
PARENT=$CASE/bridges
PROJ=$PARENT/proj
LEASE=$PROJ/lease
RUNNER=$PROJ/runner
SLOTDIR=$CASE/slots
WSROOT=$CASE/ws
MARKERS=$WSROOT/markers
AUTH=$CASE/auth
CACHE=$CASE/cache
SKILLS=$CASE/skills
STATE=$CASE/state
MEMDIR=$CASE/memory
LOG=$CASE/calls.log
HEX1=$(printf 'a%.0s' {1..64})
HEX2=$(printf 'b%.0s' {1..64})

# new_case SLOTS...: a fresh tree; each named slot gets an image, a mount
# point, a unit record and, under each of the three roots, a directory.
new_case() {
    rm -rf -- "$CASE"
    mkdir -p -- "$PROJ" "$LEASE" "$RUNNER" "$SLOTDIR" "$MARKERS" "$AUTH" "$CACHE" "$SKILLS" "$MEMDIR" "$STATE"
    chmod 0700 "$STATE"
    : >"$LOG"
    {
        printf 'dir host bridge-parent %s\n' "$PARENT"
        printf 'dir proj project-dir %s\n' "$PROJ"
        printf 'dir proj lease %s\n' "$LEASE"
        printf 'dir proj runner %s\n' "$RUNNER"
        printf 'dir proj slot-dir %s\n' "$SLOTDIR"
        printf 'dir proj workspace-root %s\n' "$WSROOT"
        printf 'dir proj markers %s\n' "$MARKERS"
        printf 'dir proj auth-root %s\n' "$AUTH"
        printf 'dir proj cache-root %s\n' "$CACHE"
        printf 'dir proj member-skills-root %s\n' "$SKILLS"
    } >"$STATE/stratum-host.state"
    local n
    for n in "$@"; do
        : >"$SLOTDIR/$n.img"
        mkdir -p -- "$WSROOT/$n"
        mkdir -m 0700 -- "$AUTH/$n" "$CACHE/$n" "$SKILLS/$n"
        printf 'dir proj mountpoint %s\n' "$WSROOT/$n" >>"$STATE/stratum-host.state"
        printf 'slot proj %s %s %s stratum-test-%s.mount\n' "$n" "$SLOTDIR/$n.img" "$WSROOT/$n" "$n" >>"$STATE/stratum-host.state"
        printf 'dir proj slot-auth %s\n' "$AUTH/$n" >>"$STATE/stratum-host.state"
        printf 'dir proj slot-cache %s\n' "$CACHE/$n" >>"$STATE/stratum-host.state"
        printf 'dir proj slot-member-skills %s\n' "$SKILLS/$n" >>"$STATE/stratum-host.state"
    done
    rm -f -- "$CASE"/daemon-*
}

# The container listers read files: daemon-<name>.mounts holds one host path
# per line (one container with those mounts), daemon-<name>.down makes the
# daemon unreachable.
fake_daemon() { # NAME ARGS...
    local name=$1
    shift
    printf 'daemon %s %s\n' "$name" "$*" >>"$LOG"
    [[ ! -e $CASE/daemon-$name.down ]] || return 1
    case $1 in
        ps) [[ -s $CASE/daemon-$name.mounts ]] && printf 'c0ffee%s\n' "$name"; return 0 ;;
        inspect) cat -- "$CASE/daemon-$name.mounts" 2>/dev/null; return 0 ;;
    esac
    return 1
}

mounts() { printf '%s\n' "${@:2}" >"$CASE/daemon-$1.mounts"; } # NAME PATH...

# The replacements, defined after the script is sourced. The variables the
# stubs set are the script's own, read by the functions under test.
# shellcheck disable=SC2034
define_stubs() {
    TMU=165535 TMG=165535
    need_root() { :; }
    need_cmds() { :; }
    subid_files_only() { return 0; }
    root_owned() { return 0; }
    load_tenant() { TU=990 TG=990 TH=$CASE/home/tenant; }
    load_node() { NU=991 NG=991 NH=$CASE/home/node; }
    load_subids() { TMU=165535 TMG=165535 NMU=265535 NMG=265535; }
    slot_unit() { printf 'stratum-test-%s.mount\n' "$1"; }
    daemon_tenant() { fake_daemon tenant "$@"; }
    daemon_node() { fake_daemon node "$@"; }
    daemon_rootful() { fake_daemon rootful "$@"; }
    findmnt() { [[ -d ${!#} ]]; }
    systemctl() { printf 'systemctl %s\n' "$*" >>"$LOG"; }
    umount() { printf 'umount %s\n' "$*" >>"$LOG"; }
    # install -d -o OWNER -g GROUP -m MODE [--] PATH: make the directory with
    # the mode, record the call (the owner needs root).
    install() {
        local mode='' path=''
        printf 'install %s\n' "$*" >>"$LOG"
        while [[ $# -gt 0 ]]; do
            case $1 in
                -d) shift ;;
                -o|-g) shift 2 ;;
                -m) mode=$2; shift 2 ;;
                --) shift ;;
                *) path=$1; shift ;;
            esac
        done
        mkdir -m "$mode" -- "$path"
    }
    # A root reads 0:0, a per-slot directory the tenant-mapped ids, a member
    # directory the memory user and group; the mode is the real one.
    dir_facts() {
        local mode
        mode=$(stat -c %a -- "$1")
        case $1 in
            "$AUTH"|"$CACHE"|"$SKILLS"|"$MEMDIR") printf '0:0 %s\n' "$mode" ;;
            "$MEMDIR"/*) printf '4242:165535 %s\n' "$mode" ;;
            *) printf '165535:165535 %s\n' "$mode" ;;
        esac
    }
    id() { if [[ ${1:-} == -u && ${!#} == memuser ]]; then echo 4242; else command id "$@"; fi; }
    getent() { if [[ ${2:-} == memuser ]]; then echo 'memuser:x:4242:4242::/nonexistent:/bin/false'; else command getent "$@"; fi; }
    ip() { cat -- "$CASE/ip.out"; }
    # The tenant user's commands: logged, then run as the test's own user.
    # The absolute tool paths the script names are run by base name (the host
    # running the tests may not have them at those paths).
    as_tenant() {
        local c=$1 a argv=()
        shift
        printf 'as_tenant %s %s\n' "$c" "$*" >>"$LOG"
        # An absolute tool path (also one nested after `timeout N`) that is missing here is run by base name.
        for a in "$@"; do if [[ $a == /usr/bin/* || $a == /bin/* ]] && [[ ! -x $a ]]; then argv+=("${a##*/}"); else argv+=("$a"); fi; done
        command "${c##*/}" "${argv[@]}"
    }
}

OUT='' RC=0
# host_run ARGS...: stratum-host.sh's main, as if run with these arguments.
host_run() {
    RC=0
    (
        # shellcheck source=/dev/null
        source "$SCRIPT"
        PATH=$SAVED_PATH
        define_stubs
        # shellcheck disable=SC2034
        UNIT_DIR=$CASE/units
        main "$@"
    ) >"$T/out" 2>&1 || RC=$?
    OUT=$(cat -- "$T/out")
}

# host_eval SNIPPET: run shell code with the script's functions and the stubs.
host_eval() {
    RC=0
    (
        # shellcheck source=/dev/null
        source "$SCRIPT"
        PATH=$SAVED_PATH
        define_stubs
        # shellcheck disable=SC2034
        UNIT_DIR=$CASE/units
        eval "$1"
    ) >"$T/out" 2>&1 || RC=$?
    OUT=$(cat -- "$T/out")
}

# The arguments undo and remove-slots are given.
PROJ_ARGS=(--project proj --state-dir "$STATE" --bridge-parent "$PARENT" --slot-dir "$SLOTDIR" --workspace-root "$WSROOT"
    --auth-root "$AUTH" --cache-root "$CACHE" --member-skills-root "$SKILLS" --rootful-socket "$CASE/no-such.sock")
BRIDGE_ARGS=(--tenant-user tenantu --node-user nodeu)

expect() { # NAME CONDITION-RESULT...: pass if every following word is "0"
    local name=$1 w
    shift
    for w in "$@"; do [[ $w == 0 ]] || { fail "$name" "output: $OUT"; return 1; }; done
    pass "$name"
}
# t CMD ARGS...: print 0 if the command succeeds, 1 if not (expect takes 0s).
t() { if "$@"; then printf 0; else printf 1; fi; }
eq() { [[ $1 == "$2" ]]; }
contains() { [[ $1 == *"$2"* ]]; }
lacks() { [[ $1 != *"$2"* ]]; }
has() { t contains "$OUT" "$1"; }
exists() { t test -e "$1"; }
gone() { t test ! -e "$1"; }
rc_is() { t eq "$RC" "$1"; }
state_has_rec() { t grep -qF -- "$1" "$STATE/stratum-host.state"; }
state_lacks_rec() { if grep -qF -- "$1" "$STATE/stratum-host.state"; then printf 1; else printf 0; fi; }
log_has() { t grep -qF -- "$1" "$LOG"; }
log_lacks() { if grep -qF -- "$1" "$LOG"; then printf 1; else printf 0; fi; }

# ---------------------------------------------------------------------------
# undo --project keeps the bridges unless --with-bridges.

new_case
host_run undo "${PROJ_ARGS[@]}"
expect "undo_project_keeps_bridges_without_flag" "$(rc_is 0)" "$(exists "$LEASE")" "$(exists "$RUNNER")" "$(exists "$PROJ")" \
    "$(has "kept (in service): $LEASE; pass --with-bridges to remove")" "$(has "kept (in service): $RUNNER")" \
    "$(state_has_rec "dir proj lease $LEASE")" "$(state_has_rec "dir proj runner $RUNNER")" "$(state_has_rec "dir proj project-dir $PROJ")" \
    "$(gone "$MARKERS")" "$(gone "$SLOTDIR")" "$(gone "$AUTH")" "$(log_lacks 'daemon ')"

new_case
host_run undo "${PROJ_ARGS[@]}"
expect "kept_items_exit_zero" "$(rc_is 0)" "$(has 'undo: done.')" "$(t lacks "$OUT" FAILED)"

# ---------------------------------------------------------------------------
# undo --with-bridges refuses a bridge any container mounts, and fails closed.

new_case
mounts node "$LEASE"
mounts tenant "$RUNNER/runner.sock"
host_run undo "${PROJ_ARGS[@]}" "${BRIDGE_ARGS[@]}" --with-bridges
expect "undo_with_bridges_refuses_mounted_bridge" "$(rc_is 1)" "$(exists "$LEASE")" "$(exists "$RUNNER")" "$(exists "$PROJ")" \
    "$(has "FAILED: $LEASE left in place: a container on the node daemon mounts $LEASE")" \
    "$(has "FAILED: $RUNNER left in place: a container on the tenant daemon mounts $RUNNER/runner.sock")" \
    "$(has "FAILED: $PROJ left in place: a container on the")" "$(state_has_rec "dir proj lease $LEASE")"

new_case
mounts node "$PARENT"
host_run undo "${PROJ_ARGS[@]}" "${BRIDGE_ARGS[@]}" --with-bridges
expect "undo_with_bridges_refuses_a_bridge_whose_parent_is_mounted" "$(rc_is 1)" "$(exists "$LEASE")" "$(exists "$RUNNER")"

new_case
: >"$CASE/daemon-tenant.down"
host_run undo "${PROJ_ARGS[@]}" "${BRIDGE_ARGS[@]}" --with-bridges
expect "undo_with_bridges_fails_closed_when_the_tenant_daemon_cannot_be_listed" "$(rc_is 1)" "$(exists "$LEASE")" "$(exists "$RUNNER")" "$(exists "$PROJ")" \
    "$(has "the tenant daemon's containers cannot be listed")"

new_case
: >"$CASE/daemon-node.down"
host_run undo "${PROJ_ARGS[@]}" "${BRIDGE_ARGS[@]}" --with-bridges
expect "undo_with_bridges_fails_closed_when_the_node_daemon_cannot_be_listed" "$(rc_is 1)" "$(exists "$LEASE")" "$(exists "$RUNNER")" \
    "$(has "the node daemon's containers cannot be listed")"

new_case
host_run undo "${PROJ_ARGS[@]}" --tenant-user tenantu --with-bridges
expect "undo_with_bridges_needs_both_users" "$(rc_is 2)" "$(has '--with-bridges needs --tenant-user and --node-user')" "$(exists "$LEASE")"

new_case
host_run undo "${PROJ_ARGS[@]}" "${BRIDGE_ARGS[@]}" --with-bridges
expect "undo_with_bridges_removes_unmounted_bridges" "$(rc_is 0)" "$(gone "$LEASE")" "$(gone "$RUNNER")" "$(gone "$PROJ")" \
    "$(state_lacks_rec "dir proj lease")" "$(exists "$PARENT")" "$(log_has 'daemon tenant ps -aq')" "$(log_has 'daemon node ps -aq')"

# A rootful daemon is listed too when its socket exists (python3 makes the socket file).
if command -v python3 >/dev/null 2>&1; then
    new_case
    python3 -c 'import socket, sys; socket.socket(socket.AF_UNIX).bind(sys.argv[1])' "$CASE/rootful.sock"
    mounts rootful "$LEASE"
    host_run undo "${PROJ_ARGS[@]}" "${BRIDGE_ARGS[@]}" --with-bridges --rootful-socket "$CASE/rootful.sock"
    expect "undo_with_bridges_lists_the_rootful_daemon_when_its_socket_exists" "$(rc_is 1)" "$(exists "$LEASE")" \
        "$(has "a container on the rootful daemon mounts $LEASE")"
else
    printf 'skip  rootful daemon listing (python3 not found)\n'
fi

# ---------------------------------------------------------------------------
# The dry run.

new_case slot0
host_run undo --dry-run "${PROJ_ARGS[@]}" "${BRIDGE_ARGS[@]}" --with-bridges
summary=$(grep '^would remove directories: ' <<<"$OUT" || true)
listed=" ${summary#would remove directories: } "
all=0
for d in "$LEASE" "$RUNNER" "$PROJ" "$MARKERS" "$WSROOT" "$SLOTDIR" "$AUTH" "$CACHE" "$SKILLS" "$AUTH/slot0" "$CACHE/slot0" "$SKILLS/slot0" "$WSROOT/slot0"; do
    [[ $listed == *" $d "* ]] || { all=1; printf '      not listed: %s\n' "$d"; }
done
expect "dry_run_prints_summary_line" "$(rc_is 0)" "$all" "$(t contains "$(tail -n2 <<<"$OUT" | head -n1)" 'would remove directories: ')" \
    "$(exists "$LEASE")" "$(exists "$SLOTDIR/slot0.img")" "$(state_has_rec "dir proj lease $LEASE")" "$(log_lacks 'umount')" "$(log_lacks 'install')"

new_case
host_run undo --dry-run "${PROJ_ARGS[@]}"
listed=" ${OUT##*would remove directories: } "
expect "dry_run_summary_leaves_kept_bridges_out" "$(rc_is 0)" "$(has 'would remove directories: ')" "$(t lacks "$listed" " $LEASE ")" "$(t lacks "$listed" " $RUNNER ")" "$(t lacks "$listed" " $PROJ ")" \
    "$(has "kept (in service): $LEASE")" "$(exists "$MARKERS")"

new_case
mounts node "$LEASE"
host_run undo --dry-run "${PROJ_ARGS[@]}" "${BRIDGE_ARGS[@]}" --with-bridges
listed=" ${OUT##*would remove directories: } "
expect "dry_run_reports_a_mounted_bridge_as_refused" "$(rc_is 1)" "$(t lacks "$listed" " $LEASE ")" \
    "$(has "FAILED: $LEASE left in place")" "$(exists "$LEASE")"

new_case
rm -f -- "$STATE/stratum-host.state"
host_run undo --dry-run "${PROJ_ARGS[@]}"
expect "dry_run_with_nothing_recorded_says_none" "$(rc_is 0)" "$(has 'would remove directories: none')"

# ---------------------------------------------------------------------------
# remove-slots touches only the named slot.

new_case slot0 slot1
host_run remove-slots "${PROJ_ARGS[@]}" --slot slot1
expect "remove_slots_touches_only_named_slot" "$(rc_is 0)" \
    "$(gone "$SLOTDIR/slot1.img")" "$(gone "$WSROOT/slot1")" "$(gone "$AUTH/slot1")" "$(gone "$CACHE/slot1")" "$(gone "$SKILLS/slot1")" \
    "$(exists "$SLOTDIR/slot0.img")" "$(exists "$WSROOT/slot0")" "$(exists "$AUTH/slot0")" "$(exists "$CACHE/slot0")" "$(exists "$SKILLS/slot0")" \
    "$(exists "$LEASE")" "$(exists "$RUNNER")" "$(exists "$PROJ")" "$(exists "$MARKERS")" "$(exists "$SLOTDIR")" "$(exists "$AUTH")" \
    "$(state_lacks_rec "slot proj slot1 ")" "$(state_has_rec "slot proj slot0 ")" "$(state_lacks_rec "slot-auth $AUTH/slot1")" "$(state_has_rec "slot-auth $AUTH/slot0")" \
    "$(state_has_rec "dir proj lease $LEASE")" "$(log_lacks 'daemon ')" \
    "$(has 'Take slot1 out of STRATUM_SLOTS')"

new_case slot0 slot1
printf 'marker\n' >"$MARKERS/slot1"
host_run remove-slots "${PROJ_ARGS[@]}" --slot slot1
expect "remove_slots_keeps_a_slot_that_holds_a_marker" "$(rc_is 1)" "$(exists "$SLOTDIR/slot1.img")" "$(exists "$AUTH/slot1")" "$(exists "$MARKERS/slot1")" \
    "$(has 'slot1 holds tenant data or a marker')" "$(state_has_rec "slot proj slot1 ")"

new_case slot0 slot1
printf 'x\n' >"$AUTH/slot1/credentials"
host_run remove-slots "${PROJ_ARGS[@]}" --slot slot1
expect "remove_slots_never_deletes_the_contents_of_a_per_slot_directory" "$(rc_is 1)" "$(gone "$SLOTDIR/slot1.img")" "$(exists "$AUTH/slot1/credentials")" \
    "$(gone "$CACHE/slot1")" "$(has "$AUTH/slot1 holds a member's files")" "$(state_has_rec "slot-auth $AUTH/slot1")"
# Once the files are gone, the same command finishes the job.
rm -f -- "$AUTH/slot1/credentials"
host_run remove-slots "${PROJ_ARGS[@]}" --slot slot1
expect "remove_slots_finishes_an_interrupted_removal" "$(rc_is 0)" "$(gone "$AUTH/slot1")" "$(state_lacks_rec "slot-auth $AUTH/slot1")"

new_case slot0
host_run remove-slots "${PROJ_ARGS[@]}" --slot slot7
expect "remove_slots_names_a_slot_it_does_not_know_as_already_gone" "$(rc_is 0)" "$(has 'slot7: already gone')" "$(exists "$SLOTDIR/slot0.img")"

new_case slot0
: >"$SLOTDIR/slot7.img"
host_run remove-slots "${PROJ_ARGS[@]}" --slot slot7
expect "remove_slots_refuses_an_unrecorded_slot_image" "$(rc_is 1)" "$(exists "$SLOTDIR/slot7.img")" "$(has 'slot7 is not recorded for project proj')"

# A live slot the state file does not record (hand-made, adopted) keeps its per-slot directories,
# for remove-slots and for undo --project alike (review finding 1).
new_case slot0 slot7
sed -i '/^slot proj slot7 /d' "$STATE/stratum-host.state"
host_run remove-slots "${PROJ_ARGS[@]}" --slot slot7
expect "remove_slots_keeps_the_directories_of_an_unrecorded_live_slot" "$(rc_is 1)" "$(exists "$SLOTDIR/slot7.img")" "$(exists "$AUTH/slot7")" "$(exists "$CACHE/slot7")" "$(exists "$SKILLS/slot7")"
host_run undo "${PROJ_ARGS[@]}"
expect "undo_project_keeps_the_directories_of_an_unrecorded_live_slot" "$(rc_is 1)" "$(exists "$SLOTDIR/slot7.img")" "$(exists "$AUTH/slot7")" "$(exists "$CACHE/slot7")" "$(exists "$SKILLS/slot7")"

# The --slot-dir record is not a per-slot directory: a non-empty one is left with a plain "not empty".
new_case slot0
: >"$SLOTDIR/stray"
host_run undo "${PROJ_ARGS[@]}"
expect "undo_slot_dir_record_is_not_treated_as_member_data" "$(rc_is 1)" "$(exists "$SLOTDIR/stray")" "$(t lacks "$OUT" "wipe-workspace")"

# A dry run exits as the real run will when a per-slot directory holds files.
new_case slot0
: >"$AUTH/slot0/credentials"
host_run undo --dry-run "${PROJ_ARGS[@]}"
expect "dry_run_fails_where_a_per_slot_directory_holds_files" "$(rc_is 1)" "$(has "FAILED: $AUTH/slot0 holds a member's files")" "$(exists "$AUTH/slot0/credentials")"

# Runner scratch in markers/ is counted as removed in the dry run.
new_case
mkdir -p -- "$MARKERS/reports"
: >"$MARKERS/reports/r.json"; : >"$MARKERS/.tmp-x"
host_run undo --dry-run "${PROJ_ARGS[@]}" "${BRIDGE_ARGS[@]}" --with-bridges
summary=$(grep '^would remove directories: ' <<<"$OUT" || true)
listed=" ${summary#would remove directories: } "
expect "dry_run_counts_runner_scratch_as_removed" "$(rc_is 0)" "$(t contains "$summary" 'would remove directories: ')" "$(t contains "$listed" " $MARKERS ")" "$(exists "$MARKERS/.tmp-x")"

# undo --project --host --dry-run stops where the real run stops: a kept bridge record remains.
new_case
host_run undo --dry-run "${PROJ_ARGS[@]}" --host --tenant-user tenantu
expect "dry_run_with_host_stops_while_bridge_records_remain" "$(rc_is 1)" "$(has 'stopped before host-wide items')" "$(t lacks "$OUT" 'would uninstall')"

new_case slot0 slot1
host_run remove-slots --dry-run "${PROJ_ARGS[@]}" --slot slot0
summary=$(grep '^would remove directories: ' <<<"$OUT" || true)
listed=" ${summary#would remove directories: } "
expect "remove_slots_dry_run_changes_nothing" "$(rc_is 0)" "$(exists "$SLOTDIR/slot0.img")" "$(exists "$AUTH/slot0")" "$(state_has_rec "slot proj slot0 ")" \
    "$(t contains "$listed" " $WSROOT/slot0 ")" "$(t contains "$listed" " $AUTH/slot0 ")" "$(t contains "$listed" " $CACHE/slot0 ")" "$(t contains "$listed" " $SKILLS/slot0 ")" "$(t lacks "$listed" " $WSROOT/slot1 ")"

new_case slot0
host_run remove-slots "${PROJ_ARGS[@]}"
expect "remove_slots_needs_a_slot" "$(rc_is 2)" "$(has 'remove-slots needs at least one --slot')"
host_run undo "${PROJ_ARGS[@]}" --slot slot0
expect "slot_applies_only_to_remove_slots" "$(rc_is 2)" "$(has '--slot applies only to remove-slots')"
host_run remove-slots "${PROJ_ARGS[@]}" --slot slot0 --with-bridges
expect "with_bridges_applies_only_to_undo" "$(rc_is 2)" "$(has '--with-bridges applies only to undo')"
host_run remove-slots "${PROJ_ARGS[@]}" --slot 'slot0/../x'
expect "remove_slots_refuses_a_bad_slot_name" "$(rc_is 2)" "$(has 'invalid --slot')"

# undo of the whole project removes the per-slot directories with the slots.
new_case slot0 slot1
host_run undo "${PROJ_ARGS[@]}"
expect "undo_removes_per_slot_directories_with_their_slots_and_the_roots_it_made" "$(rc_is 0)" \
    "$(gone "$AUTH")" "$(gone "$CACHE")" "$(gone "$SKILLS")" "$(gone "$SLOTDIR")" "$(gone "$WSROOT")" "$(exists "$LEASE")"

new_case slot0
printf 'x\n' >"$SKILLS/slot0/skill"
host_run undo "${PROJ_ARGS[@]}"
expect "undo_keeps_a_per_slot_directory_that_holds_files" "$(rc_is 1)" "$(exists "$SKILLS/slot0/skill")" "$(exists "$SKILLS")" "$(has "$SKILLS/slot0 holds a member's files")"

# ---------------------------------------------------------------------------
# Option validation.

new_case
host_run check --tenant-user tenantu --auth-root "$AUTH" --cache-root "$AUTH"
expect "the same directory for two per-slot roots is refused" "$(rc_is 2)" "$(has 'overlaps')"
host_run check --tenant-user tenantu --auth-root "$AUTH" --cache-root "$AUTH/inner"
expect "a per-slot root inside another is refused" "$(rc_is 2)" "$(has 'overlaps')"
host_run check --tenant-user tenantu --workspace-root "$WSROOT" --auth-root "$WSROOT/inner"
expect "a per-slot root inside the workspace root is refused" "$(rc_is 2)" "$(has 'overlaps')"
host_run check --tenant-user tenantu --slot-dir "$SLOTDIR" --member-skills-root "$SLOTDIR"
expect "a per-slot root equal to the slot directory is refused" "$(rc_is 2)" "$(has 'overlaps')"
host_run check --tenant-user tenantu --bridge-parent "$PARENT" --cache-root "$PARENT/x"
expect "a per-slot root inside the bridge parent is refused" "$(rc_is 2)" "$(has 'overlaps')"
host_run check --tenant-user tenantu --member nothex --memory-dir "$MEMDIR"
expect "an invalid --member is refused" "$(rc_is 2)" "$(has 'invalid --member')"
host_run add-slots --memory-dir "$MEMDIR"
expect "--memory-dir applies only to check and member-dirs" "$(rc_is 2)" "$(has 'apply only to check and member-dirs')"
host_run prepare --auth-root "$AUTH"
expect "--auth-root does not apply to prepare" "$(rc_is 2)" "$(has 'apply only to check, add-slots, remove-slots and undo')"

# ---------------------------------------------------------------------------
# Per-slot directories: add-slots makes them, check reports them.

new_case
rmdir -- "$AUTH" "$CACHE" "$SKILLS"
rm -f -- "$STATE/stratum-host.state"
host_eval '
    DRY_RUN=0 PROJECT=proj STATE_DIR=$STATE CMD=add-slots
    AUTH_ROOT=$AUTH CACHE_ROOT=$CACHE SKILLS_ROOT=$SKILLS
    existing_slots() { printf "slot0\nslot1\n"; }
    state_init_rw
    ensure_slot_roots
    ensure_slot_dirs
'
modes=$(for r in "$AUTH" "$CACHE" "$SKILLS"; do for n in slot0 slot1; do printf '%s ' "$(stat -c %a -- "$r/$n")"; done; done)
rmodes=$(for r in "$AUTH" "$CACHE" "$SKILLS"; do printf '%s ' "$(stat -c %a -- "$r")"; done)
expect "add_slots_creates_per_slot_dirs_0700" "$(rc_is 0)" "$(t eq "$modes" '700 700 700 700 700 700 ')" \
    "$(t eq "$rmodes" '755 755 755 ')" \
    "$(log_has "install -d -o 165535 -g 165535 -m 0700 -- $AUTH/slot0")" "$(log_has "install -d -o 165535 -g 165535 -m 0700 -- $SKILLS/slot1")" \
    "$(log_has "install -d -o root -g root -m 0755 $AUTH")" \
    "$(state_has_rec "dir proj slot-auth $AUTH/slot0")" "$(state_has_rec "dir proj slot-cache $CACHE/slot1")" "$(state_has_rec "dir proj slot-member-skills $SKILLS/slot0")" \
    "$(state_has_rec "dir proj auth-root $AUTH")" "$(state_has_rec "dir proj member-skills-root $SKILLS")" "$(has 'created auth directory')"

# A second run changes nothing and records nothing more.
before=$(wc -l <"$STATE/stratum-host.state")
: >"$LOG"
host_eval '
    DRY_RUN=0 PROJECT=proj STATE_DIR=$STATE CMD=add-slots
    AUTH_ROOT=$AUTH CACHE_ROOT=$CACHE SKILLS_ROOT=$SKILLS
    existing_slots() { printf "slot0\nslot1\n"; }
    state_init_rw
    STATE_FILE=$STATE/stratum-host.state
    ensure_slot_roots
    ensure_slot_dirs
'
expect "add_slots_per_slot_dirs_are_idempotent" "$(rc_is 0)" "$(log_lacks 'install')" "$(t eq "$(wc -l <"$STATE/stratum-host.state")" "$before")" \
    "$(has 'already present: auth directory')"

# A directory that existed before is never recorded (undo must not remove it).
new_case
rm -f -- "$STATE/stratum-host.state"
mkdir -m 0700 -- "$CACHE/slot0"
host_eval '
    DRY_RUN=0 PROJECT=proj STATE_DIR=$STATE CMD=add-slots
    CACHE_ROOT=$CACHE
    existing_slots() { printf "slot0\nslot1\n"; }
    state_init_rw
    ensure_slot_roots
    ensure_slot_dirs
'
expect "add_slots_never_records_a_per_slot_dir_that_existed" "$(rc_is 0)" "$(state_lacks_rec "slot-cache $CACHE/slot0")" "$(state_has_rec "slot-cache $CACHE/slot1")" "$(log_lacks "$CACHE/slot0")"

# A symlink on the path, a wrong-mode directory and a root that is not root's are refused.
new_case
rm -f -- "$STATE/stratum-host.state"
mkdir -p -- "$CASE/elsewhere"
ln -s -- "$CASE/elsewhere" "$AUTH/slot0"
host_eval '
    DRY_RUN=0 PROJECT=proj STATE_DIR=$STATE CMD=add-slots
    AUTH_ROOT=$AUTH
    existing_slots() { printf "slot0\n"; }
    state_init_rw
    ensure_slot_roots
    ensure_slot_dirs
'
expect "add_slots_refuses_a_symlink_as_a_per_slot_dir" "$(rc_is 1)" "$(has "$AUTH/slot0 is a symlink")" "$(log_lacks 'install')"

new_case
rm -f -- "$STATE/stratum-host.state"
mkdir -m 0755 -- "$CACHE/slot0"
host_eval '
    DRY_RUN=0 PROJECT=proj STATE_DIR=$STATE CMD=add-slots
    CACHE_ROOT=$CACHE
    existing_slots() { printf "slot0\n"; }
    state_init_rw
    ensure_slot_roots
    ensure_slot_dirs
'
expect "add_slots_refuses_a_per_slot_dir_with_the_wrong_mode" "$(rc_is 1)" "$(has "expected 165535:165535 700")" "$(log_lacks 'install')"

new_case
rm -f -- "$STATE/stratum-host.state"
host_eval '
    DRY_RUN=0 PROJECT=proj STATE_DIR=$STATE CMD=add-slots
    AUTH_ROOT=$AUTH
    dir_facts() { printf "%s\n" "1000:1000 755"; }
    existing_slots() { printf "slot0\n"; }
    state_init_rw
    ensure_slot_roots
'
expect "add_slots_refuses_a_root_that_is_not_roots" "$(rc_is 1)" "$(has 'must be 0:0 755')"

new_case
rm -f -- "$STATE/stratum-host.state"
ln -s -- "$CASE/elsewhere" "$CASE/linkroot"
host_eval '
    DRY_RUN=0 PROJECT=proj STATE_DIR=$STATE CMD=add-slots
    AUTH_ROOT=$CASE/linkroot
    state_init_rw
    ensure_slot_roots
'
expect "add_slots_refuses_a_root_that_is_a_symlink" "$(rc_is 1)" "$(has 'is a symlink')"

# The dry run reports what it would do and does it nowhere.
new_case
rmdir -- "$AUTH"
rm -f -- "$STATE/stratum-host.state"
host_eval '
    DRY_RUN=1 PROJECT=proj STATE_DIR=$STATE CMD=add-slots
    AUTH_ROOT=$AUTH
    DRY_NEW_SLOTS=(slot2)
    existing_slots() { printf "slot0\n"; }
    state_init_rw
    ensure_slot_roots
    ensure_slot_dirs
'
expect "add_slots_dry_run_names_every_per_slot_dir_and_makes_none" "$(rc_is 0)" "$(gone "$AUTH")" "$(has "would create auth directory $AUTH/slot0")" \
    "$(has "would create auth directory $AUTH/slot2")" "$(has "would create the auth root $AUTH")" "$(log_lacks 'install')"

# check: one PASS or FAIL per slot per root.
new_case slot0 slot1
rmdir -- "$CACHE/slot1"
chmod 0755 "$SKILLS/slot0"
host_eval '
    CMD=check AUTH_ROOT=$AUTH CACHE_ROOT=$CACHE SKILLS_ROOT=$SKILLS
    TMU=165535 TMG=165535
    existing_slots() { printf "slot0\nslot1\n"; }
    check_slot_dirs
    printf "fails=%s\n" "$SLOTDIR_FAILS"
'
expect "check_reports_missing_per_slot_dir" "$(rc_is 0)" "$(has "PASS  item 7 slot auth directory slot0: $AUTH/slot0, 165535:165535 0700")" \
    "$(has "FAIL  item 7 slot cache directory slot1: $CACHE/slot1 does not exist")" "$(has "FAIL  item 7 slot member-skills directory slot0: $SKILLS/slot0 is 165535:165535 755")" \
    "$(has 'fails=2')" "$(has "PASS  item 7 slot member-skills directory slot1")"

# ---------------------------------------------------------------------------
# member-dirs and check --memory-dir.

new_case
host_run member-dirs --tenant-user tenantu --memory-dir "$MEMDIR" --memory-user memuser --member "$HEX1" --member "$HEX2" --gateway-dir "$CASE/gw"
expect "member_dirs_creates_owner_group_mode" "$(rc_is 0)" "$(t eq "$(stat -c %a -- "$MEMDIR/$HEX1")" 750)" "$(t eq "$(stat -c %a -- "$MEMDIR/$HEX2")" 750)" \
    "$(log_has "install -d -o 4242 -g 165535 -m 0750 -- $MEMDIR/$HEX1")" "$(log_has "install -d -o 4242 -g 165535 -m 0750 -- $MEMDIR/$HEX2")" \
    "$(has "created $MEMDIR/$HEX1 (owner memuser, group 165535, 0750)")" "$(has "gateway directory not present yet: $CASE/gw/$HEX1")" \
    "$(t lacks "$(cat -- "$STATE/stratum-host.state")" "$MEMDIR")"

# Run again: nothing is changed.
: >"$LOG"
host_run member-dirs --tenant-user tenantu --memory-dir "$MEMDIR" --memory-user memuser --member "$HEX1"
expect "member_dirs_is_idempotent" "$(rc_is 0)" "$(log_lacks 'install')" "$(has "already present: $MEMDIR/$HEX1, owner uid 4242, group 165535, 0750")"

# An existing directory with another mode is reported, not changed.
new_case
mkdir -m 0755 -- "$MEMDIR/$HEX1"
host_run member-dirs --tenant-user tenantu --memory-dir "$MEMDIR" --memory-user memuser --member "$HEX1"
expect "member_dirs_does_not_change_an_existing_directory" "$(rc_is 1)" "$(has 'is group:mode 165535 755, expected 165535 750')" "$(t eq "$(stat -c %a -- "$MEMDIR/$HEX1")" 755)"

host_run member-dirs --tenant-user tenantu --memory-dir "$CASE/no-such" --memory-user memuser --member "$HEX1"
expect "member_dirs_refuses_a_missing_memory_dir" "$(rc_is 2)" "$(has 'does not exist or is a symlink')"

new_case
chmod 0775 -- "$MEMDIR"
host_run member-dirs --tenant-user tenantu --memory-dir "$MEMDIR" --memory-user memuser --member "$HEX1"
expect "member_dirs_refuses_a_group_writable_memory_dir" "$(rc_is 2)" "$(has 'not writable by group or others')" "$(gone "$MEMDIR/$HEX1")"

new_case
host_run member-dirs --tenant-user tenantu --memory-dir "$MEMDIR" --memory-user memuser
expect "member_dirs_needs_a_member" "$(rc_is 2)" "$(has 'needs at least one --member')"

new_case
host_run member-dirs --dry-run --tenant-user tenantu --memory-dir "$MEMDIR" --memory-user memuser --member "$HEX1"
expect "member_dirs_dry_run_makes_nothing" "$(rc_is 0)" "$(gone "$MEMDIR/$HEX1")" "$(has "would create $MEMDIR/$HEX1")" "$(log_lacks 'install')"

new_case
mkdir -m 0750 -- "$MEMDIR/$HEX1"
host_eval '
    MEMORY_DIR=$MEMDIR MEMORY_USER=memuser TMG=165535 GATEWAY_DIR=
    MEMBERS=("$HEX1" "$HEX2")
    check_member_dirs
    printf "fails=%s\n" "$MEMBERDIR_FAILS"
'
expect "check_reports_missing_member_dir" "$(rc_is 0)" "$(has "PASS  item 9 member directory $HEX1: $MEMDIR/$HEX1, owner uid 4242, group 165535, 0750")" \
    "$(has "FAIL  item 9 member directory $HEX2: $MEMDIR/$HEX2 does not exist (member-dirs makes it)")" "$(has 'fails=1')"

# ---------------------------------------------------------------------------
# undo --with-bridges compares resolved paths (a mount through a symlink alias).

new_case
ln -s -- "$PARENT" "$CASE/alias"
mounts node "$CASE/alias/proj/lease"
host_run undo "${PROJ_ARGS[@]}" "${BRIDGE_ARGS[@]}" --with-bridges
expect "undo_with_bridges_refuses_a_bridge_mounted_through_a_symlinked_parent" "$(rc_is 1)" "$(exists "$LEASE")" "$(gone "$RUNNER")" \
    "$(has "FAILED: $LEASE left in place: a container on the node daemon mounts $CASE/alias/proj/lease")"

new_case
ln -s -- "$RUNNER" "$CASE/runner-link"
mounts tenant "$CASE/runner-link/runner.sock"
host_run undo "${PROJ_ARGS[@]}" "${BRIDGE_ARGS[@]}" --with-bridges
expect "undo_with_bridges_refuses_a_bridge_mounted_through_a_symlink_to_it" "$(rc_is 1)" "$(exists "$RUNNER")" \
    "$(has "FAILED: $RUNNER left in place: a container on the tenant daemon mounts $CASE/runner-link/runner.sock")"

new_case
mkdir -p -- "$CASE/elsewhere"
ln -s -- "$CASE/elsewhere" "$CASE/other-link"
mounts node "$CASE/other-link"
host_run undo "${PROJ_ARGS[@]}" "${BRIDGE_ARGS[@]}" --with-bridges
expect "undo_with_bridges_ignores_a_mount_that_resolves_elsewhere" "$(rc_is 0)" "$(gone "$LEASE")" "$(gone "$RUNNER")"

# ---------------------------------------------------------------------------
# prepare item 5 never lets root write or read inside the tenant-owned home.

new_case
mkdir -p -- "$CASE/home/tenant"
tar -czf "$CASE/extras.tgz" -C "$CASE" --files-from=/dev/null
host_eval '
    EXTRAS=$CASE/extras.tgz DOCKER_CLI=/usr/bin/true DRY_RUN=0
    load_tenant
    dry_skip() { return 1; }
    tenant_writes_rootful() { return 1; }
    check_rootless() { U5_MSG="incomplete"; return 1; }
    verify_inputs() { return 0; }
    extras_members() { :; }
    install_tenant_file() { :; }
    state_add() { :; }
    note_created() { :; }
    stop() { printf "stopped: %s\n" "$*"; exit 1; }
    prep_item5
'
expect "prepare_makes_tenant_bin_as_the_tenant_not_as_root" "$(log_has "as_tenant /bin/mkdir -m 0755 -- $CASE/home/tenant/bin")" \
    "$(log_lacks "install -d")" "$(t test -d "$CASE/home/tenant/bin")"

new_case
mkdir -p -- "$CASE/home/tenant/bin"
printf 'payload\n' >"$CASE/src"
cp -- "$CASE/src" "$CASE/home/tenant/bin/tool"
host_eval 'load_tenant; DRY_RUN=0; stop() { printf "stopped: %s\n" "$*"; exit 1; }; install_tenant_file "$CASE/src" tool'
expect "installed_tenant_file_is_hashed_as_the_tenant" "$(rc_is 0)" "$(log_has "as_tenant /usr/bin/timeout 60 /usr/bin/sha256sum -- $CASE/home/tenant/bin/tool")"
printf 'other\n' >"$CASE/home/tenant/bin/tool"
host_eval 'load_tenant; DRY_RUN=0; stop() { printf "stopped: %s\n" "$*"; exit 1; }; install_tenant_file "$CASE/src" tool'
expect "a_differing_tenant_file_is_refused" "$(rc_is 1)" "$(has 'exists and differs; refusing to overwrite it')"

new_case
mkdir -p -- "$CASE/home/tenant"
head -c 20000 /dev/zero | tr '\0' 'x' >"$CASE/home/tenant/big"
host_eval 'load_tenant
    as_tenant() { printf "as_tenant %s\n" "$*" >>"$LOG"; shift 3; command head "$@"; }
    tenant_read_text "$TH/big" | wc -c'
expect "tenant_files_are_read_bounded_and_as_the_tenant" "$(rc_is 0)" "$(t eq "$OUT" 4096)" \
    "$(log_has "as_tenant /usr/bin/timeout 10 /usr/bin/head -c 4096 -- $CASE/home/tenant/big")"

# No root-side write or read under the tenant or node home may come back: any
# mutating or reading verb, or a redirect, naming $TH or $NH must go through
# as_tenant or as_node (tests with [[ ]] and stat open nothing and are not matched).
leaks=$(grep -nE '^[^#]*\b(install -d|chown|chmod|mkdir|cp|ln|mv|touch|tee|rm|rmdir|sha256sum|head|tail|cat|dd)\b[^|;]*\$\{?(TH|NH)\b' "$SCRIPT" | grep -vE 'as_tenant|as_node' || true)
leaks+=$(grep -nE '^[^#]*>>?[^|;&]*\$\{?(TH|NH)\b' "$SCRIPT" | grep -vE 'as_tenant|as_node|>&2|>/dev/null' || true)
leaks+=$(grep -nE '^[^#]*\$\(cat -- [^)]*\$\{?(TH|NH)\b' "$SCRIPT" || true)
if [[ -z $leaks ]]; then pass "no_root_write_or_read_under_a_daemon_user_home"; else fail "no_root_write_or_read_under_a_daemon_user_home" "$leaks"; fi

# ---------------------------------------------------------------------------
# Slot directory and image creation (Astra finding 2): a writable slot
# directory or ancestor is refused, and the image is made without following a
# symlink raced into its place.

new_case
chmod 0700 "$SLOTDIR"
host_eval 'SLOT_DIR=$SLOTDIR; WS_ROOT=$WSROOT; slot_dir_chain_safe'
expect "slot_dir_in_a_private_chain_is_accepted" "$(rc_is 0)"
chmod 0770 "$SLOTDIR"
host_eval 'SLOT_DIR=$SLOTDIR; slot_dir_chain_safe || { printf "%s\n" "$U7_MSG"; exit 1; }'
expect "group_writable_slot_dir_is_refused" "$(rc_is 1)" "$(has 'is writable by group or others')"
chmod 0702 "$SLOTDIR"
host_eval 'SLOT_DIR=$SLOTDIR; slot_dir_chain_safe || { printf "%s\n" "$U7_MSG"; exit 1; }'
expect "other_writable_slot_dir_is_refused" "$(rc_is 1)" "$(has 'is writable by group or others')"
chmod 0700 "$SLOTDIR"
host_eval 'SLOT_DIR=$SLOTDIR; root_owned() { [[ $1 != "$SLOTDIR" ]]; }; slot_dir_chain_safe || { printf "%s\n" "$U7_MSG"; exit 1; }'
expect "slot_dir_not_owned_by_root_is_refused" "$(rc_is 1)" "$(has 'is not owned by root')"

# An unsafe ancestor: writable by group, no sticky bit; the same with the sticky bit is allowed.
mkdir -p -- "$CASE/up/mid/slots"
chmod 0700 "$CASE/up/mid/slots"
chmod 0755 "$CASE/up"
chmod 0775 "$CASE/up/mid"
host_eval 'SLOT_DIR=$CASE/up/mid/slots; slot_dir_chain_safe || { printf "%s\n" "$U7_MSG"; exit 1; }'
expect "writable_ancestor_without_sticky_is_refused" "$(rc_is 1)" "$(has "$CASE/up/mid, above the slot directory, is writable by group or others without the sticky bit")"
chmod 1777 "$CASE/up/mid"
host_eval 'SLOT_DIR=$CASE/up/mid/slots; slot_dir_chain_safe'
expect "writable_sticky_ancestor_is_allowed" "$(rc_is 0)"
chmod 0755 "$CASE/up/mid"
host_eval 'SLOT_DIR=$CASE/up/mid/slots; root_owned() { [[ $1 != "$CASE/up" ]]; }; slot_dir_chain_safe || { printf "%s\n" "$U7_MSG"; exit 1; }'
expect "non_root_owned_writable_ancestor_is_refused" "$(rc_is 1)" "$(has "$CASE/up, above the slot directory, is owned by a non-root user")"
# A named ACL entry that lets another user write raises the ACL mask, which stat shows as the group bits: refused by the mode check.
if command -v setfacl >/dev/null 2>&1 && setfacl -m u:nobody:rwx "$CASE/up/mid/slots" 2>/dev/null; then
    host_eval 'SLOT_DIR=$CASE/up/mid/slots; slot_dir_chain_safe || { printf "%s\n" "$U7_MSG"; exit 1; }'
    expect "slot_dir_with_a_named_write_acl_is_refused" "$(rc_is 1)" "$(has 'is writable by group or others')"
else
    printf 'skip  slot_dir_with_a_named_write_acl_is_refused (no setfacl or ACLs here)\n'
fi

# Image creation. The stubs stand in for the privileged tools; the race is a
# symlink to a victim file planted just after the "does not exist" checks (the
# script's next call is mkdir of the mount point).
slot_stubs='SLOT_DIR=$SLOTDIR; WS_ROOT=$WSROOT; USABLE=4194304; SLOT_ATTEMPTS=3; DRY_RUN=0; PROJECT=proj
    state_add() { :; }; note_created() { :; }; write_unit() { :; }; slot_status() { S_MSG=ok; return 0; }
    slot_mount() { printf "%s/%s\n" "$WSROOT" "$1"; }; slot_image() { printf "%s/%s.img\n" "$SLOTDIR" "$1"; }
    usable_bytes() { echo 99999999; }; mount() { :; }; chown() { :; }
    mkfs.ext4() { printf "mkfs %s\n" "$*" >>"$LOG"; }
    fallocate() { printf "fallocate %s\n" "$*" >>"$LOG"; command fallocate "$@"; }
    stop() { printf "stopped: %s\n" "$*"; exit 1; }'
new_case
mkdir -p -- "$WSROOT"
printf 'victim\n' >"$CASE/victim"
host_eval "$slot_stubs"'
    mkdir() { command mkdir "$@"; ln -s "$CASE/victim" "$SLOTDIR/slot9.img"; }
    create_slot slot9'
expect "a_symlink_raced_into_the_image_path_is_not_followed" "$(rc_is 1)" "$(has 'appeared while it was being made')" \
    "$(t eq "$(cat -- "$CASE/victim")" victim)" "$(log_lacks "fallocate")" "$(log_lacks "mkfs")"
expect "the_temporary_image_is_removed_after_a_lost_race" "$(t eq "$(find "$SLOTDIR" -name '.slot9.*' | wc -l)" 0)"

new_case
mkdir -p -- "$WSROOT"
host_eval "$slot_stubs"'
    create_slot slot9'
expect "a_slot_image_is_made_exclusively_with_one_link_and_mode_0600" "$(rc_is 0)" "$(log_has "fallocate -l 4194304 -- $SLOTDIR/slot9.img")" \
    "$(log_has "mkfs -q -F")" "$(t eq "$(stat -c '%a %h' -- "$SLOTDIR/slot9.img")" '600 1')" "$(t eq "$(find "$SLOTDIR" -name '.slot9.*' | wc -l)" 0)"

new_case
mkdir -p -- "$WSROOT"
printf 'victim\n' >"$CASE/victim"
host_eval "$slot_stubs"'
    usable_bytes() { rm -f -- "$SLOTDIR/slot9.img"; ln -s "$CASE/victim" "$SLOTDIR/slot9.img"; echo 1; }
    create_slot slot9'
expect "an_image_swapped_for_a_symlink_between_attempts_is_not_formatted_again" "$(rc_is 1)" "$(has 'was replaced while it was being made')" \
    "$(t eq "$(cat -- "$CASE/victim")" victim)"

# ---------------------------------------------------------------------------
# Installer inputs (Astra finding 3): copied once into a root-private staging
# directory, verified there, and only the copies used afterwards.

new_case
mkdir -p -- "$CASE/home/tenant/bin" "$CASE/in" "$CASE/pack/docker-rootless-extras"
printf 'rootlesskit\n' >"$CASE/pack/docker-rootless-extras/rootlesskit"
tar -czf "$CASE/in/docker-rootless-extras-27.0.0.tgz" -C "$CASE/pack" docker-rootless-extras
printf 'genuine slirp\n' >"$CASE/in/slirp4netns"
printf 'ROOT ONLY SECRET\n' >"$CASE/secret"
EX_SHA=$(sha256sum "$CASE/in/docker-rootless-extras-27.0.0.tgz" | awk '{print $1}')
SL_SHA=$(sha256sum "$CASE/in/slirp4netns" | awk '{print $1}')
inputs='load_tenant; DRY_RUN=0; EXTRAS=$CASE/in/docker-rootless-extras-27.0.0.tgz SLIRP=$CASE/in/slirp4netns EXTRAS_SHA='$EX_SHA' SLIRP_SHA='$SL_SHA'
    engine_version() { echo 27.0.0; }; state_add() { :; }; stop() { printf "stopped: %s\n" "$*"; exit 1; }'
host_eval "$inputs"'
    verify_inputs || { echo "U5: $U5_MSG"; exit 1; }
    [[ $STAGE_DIR == */* && $(stat -c %a -- "$STAGE_DIR") == 700 ]] || { echo "bad stage dir"; exit 1; }
    [[ $SLIRP == "$STAGE_DIR"/* && $EXTRAS == "$STAGE_DIR"/* ]] || { echo "not staged"; exit 1; }
    # The attacker now swaps the given path for a symlink to a root-only file.
    rm -f -- "$CASE/in/slirp4netns"; ln -s "$CASE/secret" "$CASE/in/slirp4netns"
    install_tenant_file "$SLIRP" slirp4netns
    cat -- "$TH/bin/slirp4netns"
    cleanup'
expect "installer_inputs_are_staged_and_a_later_swap_is_never_read" "$(rc_is 0)" "$(has 'genuine slirp')" "$(t lacks "$OUT" SECRET)"

host_eval "$inputs"'
    verify_inputs; s=$STAGE_DIR; cleanup; [[ ! -e $s ]] && echo removed'
expect "the_staging_directory_is_removed_on_exit" "$(rc_is 0)" "$(has removed)"

# A swap that lands before the copy is caught by the checksum of the copy.
new_case
mkdir -p -- "$CASE/home/tenant/bin" "$CASE/in"
printf 'genuine slirp\n' >"$CASE/in/slirp4netns"
printf 'ROOT ONLY SECRET\n' >"$CASE/secret"
tar -czf "$CASE/in/docker-rootless-extras-27.0.0.tgz" -C "$CASE" --files-from=/dev/null
EX_SHA=$(sha256sum "$CASE/in/docker-rootless-extras-27.0.0.tgz" | awk '{print $1}')
SL_SHA=$(sha256sum "$CASE/in/slirp4netns" | awk '{print $1}')
rm -f -- "$CASE/in/slirp4netns"; ln -s "$CASE/secret" "$CASE/in/slirp4netns"
host_eval "$inputs"'
    verify_inputs && echo "accepted"; echo "$U5_MSG"; ls -- "$TH/bin"'
expect "a_symlinked_input_is_refused_and_nothing_is_installed" "$(has 'cannot copy')" "$(t lacks "$OUT" accepted)" "$(t lacks "$OUT" slirp4netns$'\n')"
# Same bytes at the checksum, different bytes copied: the staged copy decides.
rm -f -- "$CASE/in/slirp4netns"; printf 'tampered\n' >"$CASE/in/slirp4netns"
host_eval "$inputs"'
    verify_inputs && echo "accepted"; echo "$U5_MSG"'
expect "a_replaced_input_with_a_different_checksum_is_refused" "$(has 'SHA-256 of')" "$(t lacks "$OUT" accepted)"

# ---------------------------------------------------------------------------
# host-addresses.

new_case
cat >"$CASE/ip.out" <<'EOF'
1: lo    inet 127.0.0.1/8 scope host lo\       valid_lft forever preferred_lft forever
1: lo    inet6 ::1/128 scope host noprefixroute \       valid_lft forever preferred_lft forever
2: eth0    inet 192.0.2.10/24 brd 192.0.2.255 scope global dynamic eth0\       valid_lft 3600sec preferred_lft 3600sec
2: eth0    inet6 2001:db8::10/64 scope global dynamic mngtmpaddr \       valid_lft 86400sec preferred_lft 14400sec
2: eth0    inet6 fe80::1/64 scope link \       valid_lft forever preferred_lft forever
3: docker0    inet 198.51.100.1/24 brd 198.51.100.255 scope global docker0\       valid_lft forever preferred_lft forever
3: docker0    inet 198.51.100.1/24 brd 198.51.100.255 scope global secondary docker0\       valid_lft forever preferred_lft forever
4: tun0    inet 203.0.113.7 peer 203.0.113.8/32 scope global tun0\       valid_lft forever preferred_lft forever
EOF
host_run host-addresses
expect "host_addresses_lists_every_global_address_once" "$(rc_is 0)" \
    "$(t eq "$OUT" '192.0.2.10/32,198.51.100.1/32,2001:db8::10/128,203.0.113.7/32')"
: >"$CASE/ip.out"
host_run host-addresses
expect "host_addresses_with_none_is_an_error" "$(rc_is 2)" "$(has 'no global-scope host address found')"
host_run host-addresses --dry-run
expect "host_addresses_takes_no_dry_run" "$(rc_is 2)" "$(has '--dry-run does not apply to host-addresses')"

# ---------------------------------------------------------------------------
# Item 10: the installed federation relay (check_relay).

RELAYDIR=$CASE/relay
RELAYBIN=$RELAYDIR/stratum-relay
# fake_relay BODY: a relay stand-in that runs BODY; 0755, like an install.
fake_relay() {
    rm -rf -- "$RELAYDIR"
    mkdir -p -- "$RELAYDIR"
    printf '#!/bin/sh\n%s\n' "$1" >"$RELAYBIN"
    chmod 0755 "$RELAYBIN"
}
# relay_check VERSION [SETUP]: run check_relay as the script would; RC is its status.
relay_check() {
    host_eval 'TU=990; RELAY_BIN='"$RELAYBIN"'; RELEASE_VERSION='"$1"'; VERSION_FILE='"$CASE"'/none; '"${2:-}"'
        check_relay; rc=$?; echo "$R_MSG"; exit "$rc"'
}

new_case
fake_relay 'if [ "$1" = --version ]; then echo "stratum-relay 0.1.0-alpha.24"; exit 0; fi; exit 2'
relay_check 0.1.0-alpha.24
expect "relay_matching_version_passes" "$(rc_is 0)" "$(has 'reports 0.1.0-alpha.24, the release')"
relay_check ''
expect "relay_without_a_release_version_is_not_a_pass" "$(rc_is 3)" "$(has 'not compared with the release')" "$(has 'beside the script')"
# The default comes from the RELEASE_VERSION file beside the script.
printf '0.1.0-alpha.24\n' >"$CASE/rv"; chmod 0644 "$CASE/rv"
relay_check '' 'VERSION_FILE='"$CASE"'/rv'
expect "bare_check_uses_the_release_version_file_and_passes_on_a_match" "$(rc_is 0)" "$(has 'the release')"
printf '0.1.0-alpha.25\n' >"$CASE/rv"
relay_check '' 'VERSION_FILE='"$CASE"'/rv'
expect "bare_check_fails_a_relay_older_than_the_version_file" "$(rc_is 1)" "$(has 'the release is 0.1.0-alpha.25')"
relay_check 0.1.0-alpha.24 'VERSION_FILE='"$CASE"'/rv'
expect "release_version_flag_overrides_the_file" "$(rc_is 0)"
printf 'not a version; touch %s/pwned2\n' "$CASE" >"$CASE/rv"
relay_check '' 'VERSION_FILE='"$CASE"'/rv'
expect "a_malformed_version_file_gives_info_and_is_data" "$(rc_is 3)" "$(has 'does not hold a version')" "$(gone "$CASE/pwned2")"
printf '0.1.0-alpha.24\n' >"$CASE/rv"; chmod 0666 "$CASE/rv"
relay_check '' 'VERSION_FILE='"$CASE"'/rv'
expect "a_world_writable_version_file_gives_info" "$(rc_is 3)" "$(has 'writable by group or others')"
chmod 0644 "$CASE/rv"
relay_check '' 'VERSION_FILE='"$CASE"'/rv; root_owned() { [[ $1 != '"$CASE"'/rv ]]; }'
expect "a_version_file_not_owned_by_root_gives_info" "$(rc_is 3)" "$(has 'not root-owned')"
ln -sf "$CASE/rv" "$CASE/rvlink"
relay_check '' 'VERSION_FILE='"$CASE"'/rvlink'
expect "a_symlinked_version_file_gives_info" "$(rc_is 3)" "$(has 'not a regular file')"

# The real location logic: VERSION_FILE is NOT set; the script finds its own
# directory (realpath of BASH_SOURCE) and reads RELEASE_VERSION beside it. The
# script is copied with a RELEASE_VERSION into a layout like a host's, and run
# from another working directory, once by absolute and once by relative path.
# The seam for root ownership is the same as everywhere here: define_stubs
# makes root_owned succeed (an unprivileged CI user cannot own a file as root).
# located_check SOURCE-PATH [CWD]: source SOURCE-PATH, stub, call check_relay.
located_check() {
    RC=0
    (
        cd -- "${2:-$CASE}" || exit 99
        # shellcheck source=/dev/null
        source "$1"
        PATH=$SAVED_PATH
        define_stubs
        # shellcheck disable=SC2034
        TU=990 RELAY_BIN=$RELAYBIN
        check_relay; rc=$?; echo "$R_MSG"; exit "$rc"
    ) >"$T/out" 2>&1 || RC=$?
    OUT=$(cat -- "$T/out")
}
if command -v realpath >/dev/null 2>&1 && command -v dirname >/dev/null 2>&1; then
    HOSTDIR=$CASE/hostdir
    mkdir -p -- "$HOSTDIR" "$CASE/elsewhere"
    cp -- "$SCRIPT" "$HOSTDIR/stratum-host.sh"
    fake_relay 'echo "stratum-relay 0.1.0-alpha.24"'
    printf '0.1.0-alpha.24\n' >"$HOSTDIR/RELEASE_VERSION"; chmod 0644 "$HOSTDIR/RELEASE_VERSION"
    located_check "$HOSTDIR/stratum-host.sh" "$CASE/elsewhere"
    expect "located_release_version_file_matches_by_absolute_path" "$(rc_is 0)" "$(has 'the release')"
    located_check ../hostdir/stratum-host.sh "$CASE/elsewhere"
    expect "located_release_version_file_matches_by_relative_path" "$(rc_is 0)" "$(has 'the release')"
    printf '0.1.0-alpha.25\n' >"$HOSTDIR/RELEASE_VERSION"
    located_check ../hostdir/stratum-host.sh "$CASE/elsewhere"
    expect "located_release_version_file_mismatch_fails" "$(rc_is 1)" "$(has 'the release is 0.1.0-alpha.25')"
    rm -f -- "$HOSTDIR/RELEASE_VERSION"
    located_check "$HOSTDIR/stratum-host.sh" "$CASE/elsewhere"
    expect "located_absent_release_version_file_gives_info" "$(rc_is 3)" "$(has "$HOSTDIR/RELEASE_VERSION")"
    # The file shipped in this tree, through the real script.
    fake_relay "echo \"stratum-relay $(cat -- "$HERE/../RELEASE_VERSION")\""
    located_check "$SCRIPT" "$CASE/elsewhere"
    expect "located_shipped_release_version_file_is_read" "$(rc_is 0)" "$(has 'the release')"
else
    printf 'skip  located_release_version_file (no realpath or dirname here)\n'
fi

# CI guard: the shipped file equals the workspace version (run from a checkout).
ROOT_TOML=$(cd -- "$HERE/../../.." && pwd)/Cargo.toml
if [[ -f $ROOT_TOML ]]; then
    WS_VERSION=$(sed -n '/^\[workspace\.package\]/,/^\[/{s/^version *= *"\(.*\)"$/\1/p}' "$ROOT_TOML" | sed -n 1p)
    FILE_VERSION=$(cat -- "$HERE/../RELEASE_VERSION")
    expect "release_version_file_equals_the_workspace_version" "$(t test -n "$WS_VERSION")" "$(t eq "$FILE_VERSION" "$WS_VERSION")"
fi
fake_relay 'if [ "$1" = --version ]; then echo "stratum-relay 0.1.0-alpha.24"; exit 0; fi; exit 2'
relay_check 0.1.0-alpha.25
expect "relay_older_than_the_release_fails_and_says_rebuild" "$(rc_is 1)" "$(has 'is version 0.1.0-alpha.24, the release is 0.1.0-alpha.25')" "$(has 'rebuild the relay')"

fake_relay 'echo "error: unexpected argument --version found" >&2; exit 2'
relay_check 0.1.0-alpha.24
expect "relay_that_rejects_version_fails_and_says_rebuild" "$(rc_is 1)" "$(has 'did not answer --version')" "$(has 'rebuild it from the release')"

fake_relay 'echo "some other program 1.0"; exit 0'
relay_check 0.1.0-alpha.24
expect "relay_with_unexpected_output_fails" "$(rc_is 1)" "$(has "did not answer --version with 'stratum-relay <version>'")"

fake_relay 'echo "stratum-relay 0.1.0-alpha.24; touch '"$CASE"'/pwned"; exit 0'
relay_check 0.1.0-alpha.24
expect "relay_output_is_data_never_executed" "$(rc_is 1)" "$(gone "$CASE/pwned")"

fake_relay 'sleep 30'
t0=$SECONDS
relay_check 0.1.0-alpha.24
expect "relay_that_hangs_is_cut_off_and_fails" "$(rc_is 1)" "$(has 'did not answer --version')" "$(t test $((SECONDS - t0)) -lt 15)"

rm -rf -- "$RELAYDIR"
relay_check 0.1.0-alpha.24
expect "no_relay_installed_is_not_applicable_not_a_failure" "$(rc_is 2)" "$(has 'no relay installed')" "$(has 'without federation')"

fake_relay 'echo "stratum-relay 0.1.0-alpha.24"'
mv -- "$RELAYBIN" "$RELAYDIR/real"
ln -s "$RELAYDIR/real" "$RELAYBIN"
relay_check 0.1.0-alpha.24
expect "relay_that_is_a_symlink_fails_and_is_not_run" "$(rc_is 1)" "$(has 'symbolic link')"

fake_relay 'echo "stratum-relay 0.1.0-alpha.24"'
relay_check 0.1.0-alpha.24 'root_owned() { return 1; }'
expect "relay_not_owned_by_root_fails_and_is_not_run" "$(rc_is 1)" "$(has 'not root')"

fake_relay 'echo "stratum-relay 0.1.0-alpha.24"'
chmod 0775 "$RELAYBIN"
relay_check 0.1.0-alpha.24
expect "relay_writable_by_group_fails" "$(rc_is 1)" "$(has 'writable by group or others')"

fake_relay 'echo "stratum-relay 0.1.0-alpha.24"'
host_eval 'TU=; RELAY_BIN='"$RELAYBIN"'; check_relay; rc=$?; echo "$R_MSG"; exit "$rc"'
expect "relay_is_not_run_as_root_when_no_unprivileged_user_exists" "$(rc_is 1)" "$(has 'tenant user')"

host_run check --tenant-user t --node-user n --bridge-parent "$PARENT" --project proj --release-version v1
expect "a_malformed_release_version_is_refused" "$(rc_is 2)" "$(has 'invalid --release-version')"
host_run check --tenant-user t --node-user n --bridge-parent "$PARENT" --project proj --relay-bin relative/stratum-relay
expect "a_relative_relay_path_is_refused" "$(rc_is 2)" "$(has 'invalid --relay-bin')"
host_run prepare --tenant-user t --node-user n --bridge-parent "$PARENT" --project proj --release-version 0.1.0-alpha.24
expect "release_version_applies_only_to_check" "$(rc_is 2)" "$(has 'apply only to check')"
mkdir -p -- "$CASE/realdir"; ln -sfn "$CASE/realdir" "$CASE/linkdir"
printf '#!/bin/sh\necho "stratum-relay 0.1.0-alpha.24"\n' >"$CASE/realdir/stratum-relay"; chmod 0755 "$CASE/realdir/stratum-relay"
host_eval 'TU=990; RELAY_BIN='"$CASE"'/linkdir/stratum-relay; RELEASE_VERSION=0.1.0-alpha.24; check_relay; rc=$?; echo "$R_MSG"; exit "$rc"'
expect "relay_through_a_symlinked_directory_fails_and_is_not_run" "$(rc_is 1)" "$(has 'passes through a symbolic link')"

# ---------------------------------------------------------------------------
# Item 11: D22's rule on node-shared hub credentials (check_hub). The rule
# itself is the hub's (crates/stratum-hub, Config::check_tenancy); these cases
# check how the script calls the hub and reports its answer. With
# HOST_TEST_HUB_BIN set to a built stratum-hub, the five ruling cases also run
# against the real binary.

HUBDIR=$CASE/hub
HUBBIN=$HUBDIR/stratum-hub
HUBCONF=$HUBDIR/hub.toml
# fake_hub BODY: a hub stand-in that runs BODY; 0755, like an install.
fake_hub() {
    rm -rf -- "$HUBDIR"
    mkdir -p -- "$HUBDIR"
    printf '#!/bin/sh\n%s\n' "$1" >"$HUBBIN"
    chmod 0755 "$HUBBIN"
    : >"$HUBCONF"
}
# hub_check MAX [SETUP]: run check_hub as the script would; RC is its status.
hub_check() {
    host_eval 'HUB_BIN='"$HUBBIN"'; HUB_CONFIG='"$HUBCONF"'; MAX_TENANTS='"$1"'; '"${2:-}"'
        check_hub; rc=$?; echo "$H_MSG"; for n in "${H_NOTES[@]}"; do echo "note: $n"; done; exit "$rc"'
}

new_case
fake_hub 'echo "$*" >'"$CASE"'/hub.args; echo /sockets/stratum-hub-9720.sock'
hub_check 2
expect "hub_check_passes_when_the_hub_accepts" "$(rc_is 0)" "$(has 'membership.max_tenants = 2')" \
    "$(t grep -qxF -- "--config $HUBCONF --check --max-tenants 2" "$CASE/hub.args")"

fake_hub 'echo "warning: server consultant holds a credential file (env_file) and declares no scope" >&2; exit 0'
hub_check 1
expect "hub_check_passes_on_warnings_from_the_hub" "$(rc_is 0)" "$(has 'note: warning: server consultant')"

fake_hub 'printf "Error: configuration\n\nCaused by:\n    refused by D22: node-shared hub server consultant (scope = \"node\") holds a credential file\n" >&2; exit 1'
hub_check 2
expect "hub_check_fails_with_the_hubs_reason" "$(rc_is 1)" "$(has 'refused by D22')" "$(has 'consultant')" \
    "$(has 'membership.max_tenants = 2')"

# Without --hub-config, item 11 is not applicable only on a host with no hub:
# neither the hub's configuration nor its unit is installed.
mkdir -p -- "$CASE/nohub/units"
host_eval 'HUB_CONFIG=; HUB_DEFAULT_CONFIG='"$CASE"'/nohub/hub.toml; UNIT_DIR='"$CASE"'/nohub/units; check_hub; rc=$?; echo "$H_MSG"; exit "$rc"'
expect "hub_check_without_a_hub_config_or_a_hub_is_not_applicable" "$(rc_is 2)" "$(has 'no hub on this host')"
: >"$CASE/nohub/hub.toml"
host_eval 'HUB_CONFIG=; HUB_DEFAULT_CONFIG='"$CASE"'/nohub/hub.toml; UNIT_DIR='"$CASE"'/nohub/units; check_hub; rc=$?; echo "$H_MSG"; exit "$rc"'
expect "hub_check_fails_when_a_hub_config_exists_and_none_was_given" "$(rc_is 1)" \
    "$(has "$CASE/nohub/hub.toml")" "$(has "--hub-config $CASE/nohub/hub.toml --max-tenants")"
rm -f -- "$CASE/nohub/hub.toml"
: >"$CASE/nohub/units/stratum-hub.service"
host_eval 'HUB_CONFIG=; HUB_DEFAULT_CONFIG='"$CASE"'/nohub/hub.toml; UNIT_DIR='"$CASE"'/nohub/units; check_hub; rc=$?; echo "$H_MSG"; exit "$rc"'
expect "hub_check_fails_when_the_hub_unit_is_installed_and_no_config_was_given" "$(rc_is 1)" \
    "$(has 'stratum-hub.service')" "$(has '--hub-config')"

fake_hub 'exit 0'
hub_check ''
expect "hub_check_needs_max_tenants" "$(rc_is 1)" "$(has 'needs --max-tenants')"

fake_hub 'exit 0'
chmod 0775 "$HUBBIN"
hub_check 2
expect "hub_writable_by_group_fails_and_is_not_run" "$(rc_is 1)" "$(has 'writable by group or others')"

fake_hub 'exit 0'
hub_check 2 'root_owned() { return 1; }'
expect "hub_not_owned_by_root_fails_and_is_not_run" "$(rc_is 1)" "$(has 'not root')"

host_run check --tenant-user t --node-user n --bridge-parent "$PARENT" --project proj --max-tenants 0
expect "max_tenants_below_one_is_refused" "$(rc_is 2)" "$(has 'invalid --max-tenants')"
host_run check --tenant-user t --node-user n --bridge-parent "$PARENT" --project proj --hub-config relative/hub.toml
expect "a_relative_hub_config_is_refused" "$(rc_is 2)" "$(has 'invalid --hub-config')"
host_run prepare --tenant-user t --node-user n --bridge-parent "$PARENT" --project proj --max-tenants 2
expect "hub_options_apply_only_to_check" "$(rc_is 2)" "$(has 'apply only to check')"

if [[ -n ${HOST_TEST_HUB_BIN:-} ]]; then
    # real_hub SCOPE-LINE CREDENTIALS(0 none|1 env_file|2 inline env|3 credential arg|4 plain args) MAX:
    # write hub.toml for one server `consultant` and run check_hub with the
    # real binary.
    real_hub() {
        rm -rf -- "$HUBDIR"
        mkdir -p -- "$HUBDIR"
        install -m 0755 -- "$HOST_TEST_HUB_BIN" "$HUBBIN" 2>/dev/null || { cp -- "$HOST_TEST_HUB_BIN" "$HUBBIN"; chmod 0755 "$HUBBIN"; }
        {
            printf 'socket_dir = "%s/sockets"\n[[server]]\nname = "consultant"\nkind = "resident"\ncommand = "/bin/true"\n' "$HUBDIR"
            [[ -z $1 ]] || printf '%s\n' "$1"
            if [[ $2 == 1 ]]; then
                printf 'API_KEY=never-printed\n' >"$HUBDIR/consultant.env"
                chmod 0600 "$HUBDIR/consultant.env"
                printf 'env_file = "%s/consultant.env"\n' "$HUBDIR"
            fi
            [[ $2 != 2 ]] || printf 'env = { API_KEY = "never-printed" }\n'
            [[ $2 != 3 ]] || printf 'args = ["--api-key=sk-never-printed"]\n'
            [[ $2 != 4 ]] || printf 'args = ["-y", "/data-never-printed"]\n'
        } >"$HUBCONF"
        hub_check "$3"
    }
    real_hub 'scope = "node"' 1 1
    expect "real_hub_node_scope_credentials_one_tenant_passes" "$(rc_is 0)"
    real_hub 'scope = "node"' 1 2
    expect "real_hub_node_scope_credentials_two_tenants_fails" "$(rc_is 1)" "$(has 'D22')" "$(has 'consultant')" \
        "$(has 'membership.max_tenants')" "$(t lacks "$OUT" never-printed)"
    real_hub 'scope = "member"' 1 2
    expect "real_hub_member_scope_credentials_two_tenants_passes" "$(rc_is 0)"
    real_hub 'scope = "node"' 0 2
    expect "real_hub_node_scope_without_credentials_two_tenants_passes" "$(rc_is 0)"
    real_hub '' 1 2
    expect "real_hub_missing_scope_with_credentials_is_node" "$(rc_is 1)" "$(has 'declares no scope')"
    real_hub '' 1 1
    expect "real_hub_missing_scope_is_named_in_a_note" "$(rc_is 0)" "$(has 'note: warning: server consultant')"
    real_hub 'scope = "node"' 2 2
    expect "real_hub_node_scope_inline_env_two_tenants_fails" "$(rc_is 1)" "$(has 'D22')" "$(has 'consultant')" \
        "$(t lacks "$OUT" never-printed)" "$(t lacks "$OUT" API_KEY)"
    real_hub 'scope = "member"' 2 2
    expect "real_hub_member_scope_inline_env_two_tenants_passes" "$(rc_is 0)"
    real_hub 'scope = "node"' 3 2
    expect "real_hub_node_scope_credential_arg_two_tenants_fails" "$(rc_is 1)" "$(has 'D22')" "$(has 'consultant')" \
        "$(t lacks "$OUT" never-printed)"
    real_hub 'scope = "node"' 3 1
    expect "real_hub_node_scope_credential_arg_one_tenant_passes" "$(rc_is 0)"
    real_hub 'scope = "member"' 3 2
    expect "real_hub_member_scope_credential_arg_two_tenants_passes" "$(rc_is 0)"
    real_hub 'scope = "node"' 4 2
    expect "real_hub_node_scope_plain_args_two_tenants_warn_and_pass" "$(rc_is 0)" "$(has 'every member')" \
        "$(t lacks "$OUT" never-printed)"
    real_hub 'scope = "node"' 4 1
    expect "real_hub_node_scope_plain_args_one_tenant_passes_quietly" "$(rc_is 0)" "$(t lacks "$OUT" 'every member')"
    real_hub 'scope = "tenant"' 0 1
    expect "real_hub_unknown_scope_fails" "$(rc_is 1)" "$(has 'tenant')"
fi

printf '\n%d passed, %d failed\n' "$PASSED" "$FAILED"
((FAILED == 0))
