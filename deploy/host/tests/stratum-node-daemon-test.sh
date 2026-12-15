#!/bin/bash
# Tests for `stratum-host.sh node-daemon` (check, prepare, load-image) and for
# the `node-daemon` word of stratum-instance's `host` passthrough.
# Self-contained: no root, no Docker, no systemd, nothing outside a throwaway
# directory.
#
#   deploy/host/tests/stratum-node-daemon-test.sh
#
# As in stratum-host-test.sh, each case sources the script in a subshell and
# replaces the functions that touch the host. What is replaced, and what each
# stand-in stands for (none of it observed on a host; see the "what the stubs
# stand for" notes at each):
#
#   as_node             runuser + env -i: here, the test's own user, HOME set, the call logged
#   nd_node_test        /usr/bin/test as the node user, on files under the throwaway home
#   nd_systemctl        `systemctl --user` as the node user: answers from marker files
#   daemon_node         the docker CLI against the node daemon: a fake that records what it is given
#   loginctl, systemctl root's own calls; the user manager is a marker file
#
# Everything else runs for real: the argument parser, the state file helpers,
# verify_inputs (a real tarball and real SHA-256s), the directory-chain walk (its
# control flow, the mode refusal and, through two markers, its refusals for an
# owner that is not root: root_owned and nd_is_root_uid answer from files the
# case writes, because the test cannot chown to root), the single open, the copy
# into a root-private staged file, the hash of that copy and the pipe of it into
# the fake daemon. What no case can show is a file system that reports false
# owners or changing bytes: the staged copy is what makes that harmless, and the
# case load_image_loads_the_verified_copy_even_if_the_original_changes_while_loading
# changes the original under the load to show it.

set -Euo pipefail
export LC_ALL=C
umask 022

HERE=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
SCRIPT=$(cd -- "$HERE/.." && pwd)/stratum-host.sh
WRAPPER=$(cd -- "$HERE/.." && pwd)/stratum-instance
SAVED_PATH=$PATH

while IFS= read -r v; do unset "$v"; done < <(compgen -e | grep '^STRATUM_' || true)

T=$(mktemp -d "${TMPDIR:-/tmp}/stratum-node-daemon-test.XXXXXX")
T=$(cd -- "$T" && pwd -P)
trap 'rm -rf -- "$T"' EXIT

PASSED=0
FAILED=0
pass() { PASSED=$((PASSED + 1)); printf 'ok    %s\n' "$1"; }
fail() { FAILED=$((FAILED + 1)); printf 'FAIL  %s\n' "$1"; shift; local l; for l in "$@"; do printf '      %s\n' "$l"; done; }

CASE=$T/case
NH=$CASE/home/node
STATE=$CASE/state
LOG=$CASE/calls.log
export CASE NH

# ---------------------------------------------------------------------------
# The fake extras archive and slirp4netns. The setup tool inside the archive is
# a script that makes what the real one makes (a user unit, a data root, a
# socket) as marker files under $CASE, so the checks have something to read.

FIXT=$T/fixture
mkdir -p "$FIXT/docker-rootless-extras" "$FIXT/in"
cat >"$FIXT/docker-rootless-extras/dockerd-rootless-setuptool.sh" <<'EOS'
#!/bin/sh
# Stands for dockerd-rootless-setuptool.sh install, as upstream's script (moby/moby,
# contrib/dockerd-rootless-setuptool.sh) was read, never run here: the prerequisite
# checks come first and fail with nothing written (setuptool-fails); then the unit
# file is written unless it already exists ("File already exists, skipping"); then
# the service is started, which is where a real failure usually is, and leaves the
# unit file behind (setuptool-fails-late); then the service is enabled, last.
[ "${1:-}" = install ] || exit 2
echo run >>"$CASE/setuptool-runs"
[ -e "$CASE/setuptool-fails" ] && { echo "setup tool: failed on purpose" >&2; exit 1; }
mkdir -p "$HOME/.config/systemd/user" "$HOME/.local/share/docker"
[ -f "$HOME/.config/systemd/user/docker.service" ] || printf '[Service]\nExecStart=%s/bin/dockerd-rootless.sh\n' "$HOME" >"$HOME/.config/systemd/user/docker.service"
[ -e "$CASE/tool-no-socket" ] && { echo "[INFO] Installed docker.service successfully."; exit 0; }
mkdir -p "$CASE/run"
[ -f "$HOME/.config/systemd/user/docker.service" ] || printf '[Service]\nExecStart=%s/bin/dockerd-rootless.sh\n' "$HOME" >"$HOME/.config/systemd/user/docker.service"
[ -e "$CASE/setuptool-fails-late" ] && { echo "Job for docker.service failed" >&2; exit 1; }
: >"$CASE/run/docker.sock"
: >"$CASE/daemon-up"
[ -e "$CASE/tool-flood" ] && yes xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx | head -c 600000
[ -e "$CASE/tool-escape" ] && printf 'tool says \033]0;owned\007 hello\n'
echo "[INFO] Installed docker.service successfully."
EOS
printf '#!/bin/sh\nexit 0\n' >"$FIXT/docker-rootless-extras/dockerd-rootless.sh"
printf 'rootlesskit-binary\n' >"$FIXT/docker-rootless-extras/rootlesskit"
chmod 0755 "$FIXT"/docker-rootless-extras/*
EXTRAS=$FIXT/in/docker-rootless-extras-29.9.2.tgz
tar -czf "$EXTRAS" -C "$FIXT" docker-rootless-extras
printf 'slirp4netns-binary\n' >"$FIXT/in/slirp4netns"
EXTRAS_SHA=$(sha256sum "$EXTRAS" | awk '{print $1}')
SLIRP_SHA=$(sha256sum "$FIXT/in/slirp4netns" | awk '{print $1}')
SLIRP=$FIXT/in/slirp4netns

# ---------------------------------------------------------------------------

# new_case: a fresh world with a node home and no daemon.
new_case() {
    rm -rf -- "$CASE"
    mkdir -p -- "$NH" "$STATE" "$CASE/linger" "$CASE/images" "$CASE/downloads" "$CASE/loaded"
    chmod 0700 "$STATE"
    : >"$LOG"
    echo 'cpuset cpu io memory pids' >"$CASE/cgroup.controllers"
    EXTRA_STUBS=''
}

# The replacements, defined after the script is sourced.
# shellcheck disable=SC2034
define_stubs() {
    need_root() { :; }
    need_cmds() { :; }
    # Owners: root_owned answers from the paths a case lists in not-root-owned.
    root_owned() { ! grep -qxF -- "$1" "$CASE/not-root-owned" 2>/dev/null; }
    sleep() { :; }
    engine_version() { echo 29.9.2; }
    load_node() { NU=$(id -u) NG=$(id -g) NH=$CASE/home/node; }
    nd_sock() { printf '%s\n' "$CASE/run/docker.sock"; }
    nd_is_root_uid() { [[ ! -e $CASE/file-not-root && $1 == "$(id -u)" ]]; }
    # Also the one call made between the fstat and the copy, so a case can make the original grow there.
    nd_avail_kib() {
        if [[ -e $CASE/grow-original ]]; then printf 'appended-after-the-fstat' >>"$(cat "$CASE/grow-original")"; fi
        if [[ -e $CASE/disk-full ]]; then echo 1; else echo 99999999; fi
    }
    nd_uid_of() { id -u; }
    nd_is_socket() { [[ -f $1 && ! -L $1 ]]; }
    # A directory is "closed to group and others" unless the case says otherwise.
    nd_mode_of() { if grep -qxF -- "$1" "$CASE/open-dirs" 2>/dev/null; then echo 777; else echo 755; fi; }
    nd_linger_on() { [[ -e $CASE/linger/$NODE_USER ]]; }
    nd_manager_up() { [[ -e $CASE/manager-up ]]; }
    # The real nd_controllers runs, on a file the case writes and a cgroup test it sets.
    cgroup_unified() { [[ ! -e $CASE/cgroup-v1 ]]; }
    nd_controllers_file() { printf '%s\n' "$CASE/cgroup.controllers"; }
    systemctl() { [[ $1 == is-active && -e $CASE/manager-up ]]; }
    loginctl() {
        printf 'loginctl %s\n' "$*" >>"$LOG"
        : >"$CASE/linger/$2"
        : >"$CASE/manager-up"
    }
    # What the stubs stand for: `as_user` runs the command as the node user with a
    # clean environment. Here it runs it as the test's own user with HOME set, and
    # logs it, so the cases can say which calls were made.
    as_node() {
        local a argv=()
        printf 'as_node %s\n' "$*" >>"$LOG"
        for a in "$@"; do if [[ $a == /usr/bin/* || $a == /bin/* ]] && [[ ! -x $a ]]; then argv+=("${a##*/}"); else argv+=("$a"); fi; done
        HOME=$NH command env HOME="$NH" "${argv[@]}"
    }
    # `test` as the node user. The socket is a marker file here.
    nd_node_test() {
        local args=() a
        for a in "$@"; do if [[ $a == -S ]]; then args+=(-f); else args+=("$a"); fi; done
        if [[ ${args[0]} == -w && -e $CASE/node-writes-rootful ]]; then return 0; fi
        if [[ ${args[0]} == -w ]]; then return 1; fi
        test "${args[@]}"
    }
    nd_sha_of() { sha256sum -- "$1" | awk '{print $1}'; }
    # `systemctl --user` as the node user: the user unit is "enabled" and "active" while the marker exists.
    nd_systemctl() {
        printf 'systemctl-user %s\n' "$*" >>"$LOG"
        case $1 in
            show-environment) [[ ! -e $CASE/no-user-manager ]] ;;
            is-enabled) if [[ -e $CASE/daemon-up && ! -e $CASE/unit-disabled ]]; then echo enabled; else echo disabled; return 1; fi ;;
            is-active) if [[ -e $CASE/daemon-up ]]; then echo active; else echo inactive; return 3; fi ;;
        esac
    }
    # The docker CLI against the node daemon. `image ls` prints the lines of
    # $CASE/imagelist ("repo:tag sha256:ID"), or the raw text of $CASE/image-ls-raw.
    # `load` reads all of stdin, keeps it, names one image by the SHA-256 of what it was
    # given (a real daemon names it by its config digest; only the shape, a new ID
    # appears and a repeat adds none, is stood in for), and tags it with each line of
    # $CASE/next-tags (default stratum-node:1), moving a tag that exists. It lists the
    # descriptors it holds beyond 0 to 2 that point into the case (a leaked archive
    # descriptor) in $CASE/load-fds, and with $CASE/mutate-original names a file to
    # append to while loading (the original changing under the load).
    daemon_node() {
        printf 'daemon_node %s\n' "$*" >>"$LOG"
        case $1 in
            info) cat "$CASE/docker-info" 2>/dev/null || printf '29.9.2|2|systemd|false|%s|overlay2|name=seccomp,profile=builtin;name=rootless;\n' "$NH/.local/share/docker" ;;
            image)
                if [[ -e $CASE/image-ls-raw ]]; then cat "$CASE/image-ls-raw"; else cat "$CASE/imagelist" 2>/dev/null || true; fi ;;
            load)
                local n id ref f t
                for f in /proc/$BASHPID/fd/*; do
                    t=$(readlink "$f" 2>/dev/null || true)
                    case ${f##*/} in 0|1|2) ;; *) [[ $t == "$CASE"/* ]] && printf '%s\n' "$t" >>"$CASE/load-fds" ;; esac
                done
                n=$(find "$CASE/loaded" -type f | wc -l)
                if [[ -e $CASE/mutate-original ]]; then printf 'changed' >>"$(cat "$CASE/mutate-original")"; fi
                cat >"$CASE/loaded/load.$n"
                if [[ -e $CASE/load-fails-clean ]]; then
                    echo 'Cannot connect to the Docker daemon' >&2
                    return 1
                fi
                if [[ -e $CASE/load-fails-midway ]]; then
                    id="sha256:$(command sha256sum <"$CASE/loaded/load.$n" | cut -d' ' -f1)"
                    printf '%s %s\n' "$(cat "$CASE/load-fails-tag" 2>/dev/null || echo half:1)" "$id" >>"$CASE/imagelist"
                    cat "$CASE/load-err" >&2 2>/dev/null || echo 'error during load: unexpected EOF' >&2
                    return 1
                fi
                id="sha256:$(command sha256sum <"$CASE/loaded/load.$n" | cut -d' ' -f1)"
                while IFS= read -r ref; do
                    [[ -n $ref ]] || continue
                    { grep -v -F -- "$ref " "$CASE/imagelist" 2>/dev/null || true; printf '%s %s\n' "$ref" "$id"; } >"$CASE/imagelist.new"
                    mv -- "$CASE/imagelist.new" "$CASE/imagelist"
                done < <(cat "$CASE/next-tags" 2>/dev/null || echo stratum-node:1)
                ;;
        esac
    }
}

OUT='' RC=0 EXTRA_STUBS=''
# A watchdog kills a run that hangs (exit 137), so a hang fails a case and does not stall the suite.
nd_run() { # ARGS...: stratum-host.sh node-daemon ARGS
    RC=0
    (
        # shellcheck source=/dev/null
        source "$SCRIPT"
        PATH=$SAVED_PATH
        define_stubs
        eval "$EXTRA_STUBS"
        main node-daemon "$@"
    ) >"$T/out" 2>&1 &
    local pid=$! wd
    ( sleep 60; kill -9 "$pid" 2>/dev/null ) >/dev/null 2>&1 &
    wd=$!
    wait "$pid" || RC=$?
    kill "$wd" 2>/dev/null || true
    wait "$wd" 2>/dev/null || true
    OUT=$(cat -- "$T/out")
}

ARGS=(--node-user nodeu --state-dir "$STATE" --rootless-extras "$EXTRAS" --rootless-extras-sha256 "$EXTRAS_SHA"
    --slirp4netns "$SLIRP" --slirp4netns-sha256 "$SLIRP_SHA")

expect() { local name=$1 w; shift; for w in "$@"; do [[ $w == 0 ]] || { fail "$name" "exit $RC, output: $OUT"; return 1; }; done; pass "$name"; }
t() { if "$@"; then printf 0; else printf 1; fi; }
eq() { [[ $1 == "$2" ]]; }
contains() { [[ $1 == *"$2"* ]]; }
has() { t contains "$OUT" "$1"; }
lacks() { if [[ $OUT == *"$1"* ]]; then printf 1; else printf 0; fi; }
rc_is() { t eq "$RC" "$1"; }
exists() { t test -e "$1"; }
gone() { if [[ -e $1 ]]; then printf 1; else printf 0; fi; }
log_has() { t grep -qF -- "$1" "$LOG"; }
log_lacks() { if grep -qF -- "$1" "$LOG"; then printf 1; else printf 0; fi; }
# A call that would change the node account or the host.
no_changes_logged() {
    if grep -qE '^(loginctl|as_node (/bin/mkdir|/bin/sh|/bin/ln|.*setuptool))|^daemon_node load' "$LOG"; then printf 1; else printf 0; fi
}
no_esc() { if printf '%s' "$OUT" | LC_ALL=C grep -q $'\033'; then printf 1; else printf 0; fi; }
state_has_rec() { t grep -qF -- "$1" "$STATE/stratum-node-daemon.state"; }

# A daemon made by hand: the unit, the data root and the socket exist, and the
# five files are in bin (the same bytes as the archive's), with no state record.
make_hand_made() {
    mkdir -p -- "$NH/bin" "$NH/.config/systemd/user" "$NH/.local/share/docker" "$CASE/run"
    tar -xzf "$EXTRAS" -C "$T" --strip-components=1 -O docker-rootless-extras/rootlesskit >"$NH/bin/rootlesskit"
    tar -xzf "$EXTRAS" -O docker-rootless-extras/dockerd-rootless.sh >"$NH/bin/dockerd-rootless.sh"
    tar -xzf "$EXTRAS" -O docker-rootless-extras/dockerd-rootless-setuptool.sh >"$NH/bin/dockerd-rootless-setuptool.sh"
    cp -- "$SLIRP" "$NH/bin/slirp4netns"
    : >"$NH/bin/docker"
    printf '[Service]\nExecStart=%s/bin/dockerd-rootless.sh\n' "$NH" >"$NH/.config/systemd/user/docker.service"
    : >"$CASE/run/docker.sock"
    : >"$CASE/daemon-up"
    : >"$CASE/linger/nodeu"
    : >"$CASE/manager-up"
}

# ---------------------------------------------------------------------------
# check

new_case
nd_run check "${ARGS[@]}"
expect "check_on_a_node_with_no_daemon_fails_and_changes_nothing" "$(rc_is 1)" "$(has 'FAIL  node-daemon linger')" "$(has 'FAIL  node-daemon files')" \
    "$(has 'FAIL  node-daemon daemon')" "$(no_changes_logged)" "$(gone "$STATE/stratum-node-daemon.state")" "$(gone "$NH/bin")"

new_case
make_hand_made
nd_run check "${ARGS[@]}"
expect "check_passes_a_healthy_daemon_made_by_hand_and_says_it_is_not_recorded" "$(rc_is 0)" "$(has 'PASS  node-daemon daemon')" \
    "$(has 'not recorded by node-daemon prepare')" "$(no_changes_logged)"

new_case
make_hand_made
printf '29.9.2|2|systemd|true|%s|overlay2|name=seccomp,profile=builtin;name=rootless;\n' "$NH/.local/share/docker" >"$CASE/docker-info"
nd_run check "${ARGS[@]}"
expect "check_warns_about_live_restore_on_and_does_not_fail_it" "$(rc_is 0)" "$(has 'WARN  node-daemon daemon: live-restore is true')" "$(has 'PASS  node-daemon daemon')"

new_case
make_hand_made
printf '28.0.1|2|systemd|false|%s|overlay2|name=seccomp,profile=builtin;name=rootless;\n' "$NH/.local/share/docker" >"$CASE/docker-info"
nd_run check "${ARGS[@]}"
expect "check_warns_about_a_daemon_older_than_the_engine_and_does_not_fail_it" "$(rc_is 0)" "$(has 'runs version 28.0.1')"

new_case
make_hand_made
printf '29.9.2|2|cgroupfs|false|%s|overlay2|name=seccomp,profile=builtin;name=rootless;\n' "$NH/.local/share/docker" >"$CASE/docker-info"
nd_run check "${ARGS[@]}"
expect "check_fails_a_daemon_whose_cgroup_driver_is_not_systemd" "$(rc_is 1)" "$(has 'cgroup driver is cgroupfs')"

new_case
make_hand_made
rm -f -- "$CASE/linger/nodeu" "$CASE/manager-up"
nd_run check "${ARGS[@]}"
expect "check_reports_missing_lingering_on_a_daemon_made_by_hand_as_a_warning_only" "$(rc_is 0)" "$(has 'WARN  node-daemon linger')" "$(has 'PASS  node-daemon linger: reported only')"

new_case
make_hand_made
rm -rf -- "${NH:?}/bin"
nd_run check "${ARGS[@]}"
expect "check_reports_a_daemon_from_the_engine_packages_with_no_files_in_bin_as_a_warning_only" "$(rc_is 0)" "$(has 'WARN  node-daemon files')" "$(has 'PASS  node-daemon files: reported only')"

new_case
make_hand_made
printf 'other\n' >"$NH/bin/rootlesskit"
nd_run check "${ARGS[@]}"
expect "check_reports_but_does_not_fail_files_that_differ_on_a_daemon_made_by_hand" "$(rc_is 0)" "$(has 'WARN  node-daemon files')" "$(has 'nothing is changed')"

new_case
make_hand_made
: >"$CASE/no-delegation"
nd_run check "${ARGS[@]}"
echo 'memory pids' >"$CASE/cgroup.controllers"
nd_run check "${ARGS[@]}"
expect "check_reports_controllers_that_are_not_delegated_and_does_not_fail_them" "$(rc_is 0)" "$(has 'PASS  node-daemon cgroups')" "$(has 'not delegated: cpu')"

new_case
make_hand_made
: >"$CASE/cgroup-v1"
nd_run check "${ARGS[@]}"
expect "check_fails_when_cgroup_v2_is_not_mounted" "$(rc_is 1)" "$(has 'FAIL  node-daemon cgroups')" "$(has 'cgroup v2 unified hierarchy not mounted')"

new_case
make_hand_made
rm -f -- "$CASE/cgroup.controllers"
nd_run check "${ARGS[@]}"
expect "check_fails_when_the_user_managers_cgroup_cannot_be_read" "$(rc_is 1)" "$(has 'cannot read the node user')"

new_case
nd_run check --node-user nodeu --state-dir "$STATE" --rootless-extras "$EXTRAS" --rootless-extras-sha256 "$(printf 'a%.0s' {1..64})" --slirp4netns "$SLIRP" --slirp4netns-sha256 "$SLIRP_SHA"
expect "check_with_a_wrong_extras_digest_fails_and_says_which_input" "$(rc_is 1)" "$(has 'FAIL  node-daemon inputs')" "$(has 'does not match')"

nd_run check --node-user nodeu --dry-run
expect "check_refuses_dry_run" "$(rc_is 2)" "$(has '--dry-run does not apply')"

# ---------------------------------------------------------------------------
# prepare, dry run

new_case
nd_run prepare --dry-run "${ARGS[@]}"
expect "prepare_dry_run_shows_every_step_and_changes_nothing" "$(rc_is 0)" "$(has 'would run: loginctl enable-linger nodeu')" \
    "$(has 'mkdir -m 0755')" "$(has 'dockerd-rootless-setuptool.sh install')" "$(no_changes_logged)" \
    "$(gone "$NH/bin")" "$(gone "$STATE/stratum-node-daemon.state")" "$(gone "$CASE/linger/nodeu")"

new_case
make_hand_made
nd_run prepare --dry-run "${ARGS[@]}"
expect "prepare_dry_run_on_a_daemon_made_by_hand_says_nothing_would_change" "$(rc_is 0)" "$(has 'already present, nothing changed')" "$(no_changes_logged)"

# ---------------------------------------------------------------------------
# prepare, for real

new_case
nd_run prepare "${ARGS[@]}"
expect "prepare_makes_the_daemon_and_records_what_it_made_before_making_it" "$(rc_is 0)" "$(has 'node-daemon prepare: done')" \
    "$(exists "$CASE/linger/nodeu")" "$(exists "$NH/bin/rootlesskit")" "$(exists "$NH/bin/slirp4netns")" "$(exists "$NH/.config/systemd/user/docker.service")" \
    "$(state_has_rec 'nd-linger nodeu')" "$(state_has_rec "nd-dir $NH/bin")" "$(state_has_rec "nd-file $NH/bin/rootlesskit")" "$(state_has_rec 'nd-rootless nodeu')" \
    "$(log_has 'loginctl enable-linger nodeu')" "$(t eq "$(stat -c %a "$STATE/stratum-node-daemon.state")" 600)" "$(gone "$STATE/stratum-host.state")"
# The records come in the order of the changes: lingering, then the files, then the rootless
# marker, then (after the tool ran) the unit it wrote, and last the completion.
rec_line() { grep -n "^$1" "$STATE/stratum-node-daemon.state" | head -1 | cut -d: -f1; }
expect "prepare_writes_each_record_before_the_thing_it_names" "$(t eq "$(rec_line nd-linger)" 1)" \
    "$(t test "$(rec_line nd-rootless)" -lt "$(rec_line nd-unit-written)")" "$(t test "$(rec_line nd-unit-written)" -lt "$(rec_line nd-done)")"

: >"$LOG"
nd_run prepare "${ARGS[@]}"
expect "prepare_again_changes_nothing_and_says_so" "$(rc_is 0)" "$(has 'already present, nothing changed')" "$(has 'recorded in stratum-node-daemon.state')" "$(no_changes_logged)"

nd_run check "${ARGS[@]}"
expect "check_passes_after_prepare" "$(rc_is 0)" "$(has 'node-daemon check: ready')"

# ---------------------------------------------------------------------------
# prepare must not touch a daemon it did not make

new_case
make_hand_made
nd_run prepare "${ARGS[@]}"
expect "a_healthy_daemon_made_by_hand_is_reported_already_present_and_nothing_is_changed" "$(rc_is 0)" "$(has 'already present, nothing changed')" \
    "$(has 'not recorded by node-daemon prepare')" "$(no_changes_logged)" "$(gone "$STATE/stratum-node-daemon.state")"

new_case
make_hand_made
printf '29.9.2|2|cgroupfs|false|%s|overlay2|name=seccomp,profile=builtin;name=rootless;\n' "$NH/.local/share/docker" >"$CASE/docker-info"
nd_run prepare "${ARGS[@]}"
expect "an_unhealthy_daemon_made_by_hand_is_refused_never_reinstalled" "$(rc_is 1)" "$(has 'REFUSED')" "$(has 'never reinstalls, reconfigures or restarts')" \
    "$(no_changes_logged)" "$(gone "$STATE/stratum-node-daemon.state")"

new_case
make_hand_made
: >"$CASE/unit-disabled"
nd_run prepare "${ARGS[@]}"
expect "a_daemon_made_by_hand_whose_unit_is_not_enabled_is_reported_and_never_enabled" "$(rc_is 0)" "$(has 'WARN  node-daemon daemon: the user unit docker.service is not enabled')" \
    "$(has 'already present, nothing changed')" "$(no_changes_logged)" "$(log_lacks 'systemctl-user enable')"

new_case
make_hand_made
rm -f -- "$CASE/run/docker.sock" "$CASE/daemon-up"
nd_run prepare "${ARGS[@]}"
expect "a_unit_by_hand_with_no_socket_is_a_daemon_that_does_not_work_and_is_refused_not_reinstalled" "$(rc_is 1)" "$(has 'REFUSED')" "$(no_changes_logged)" "$(gone "$CASE/setuptool-runs")"

new_case
: >"$CASE/daemon-up"
nd_run prepare "${ARGS[@]}"
expect "a_running_unit_with_no_files_is_a_daemon_and_is_refused" "$(rc_is 1)" "$(has 'already exists')" "$(has 'REFUSED')" "$(no_changes_logged)"

new_case
mkdir -p "$NH/bin"
printf 'not the archive\n' >"$NH/bin/rootlesskit"
nd_run prepare "${ARGS[@]}"
expect "a_file_in_bin_that_differs_is_never_overwritten" "$(rc_is 1)" "$(has 'exists and differs; refusing to overwrite')" \
    "$(t eq "$(cat "$NH/bin/rootlesskit")" 'not the archive')" "$(log_lacks 'setuptool')"

new_case
: >"$CASE/node-writes-rootful"
: >"$CASE/rootful.sock"
nd_run prepare "${ARGS[@]}" --rootful-socket "$CASE/rootful.sock"
expect "a_node_user_that_can_write_the_rootful_socket_is_refused_before_anything" "$(rc_is 1)" "$(has 'can write the rootful Docker socket')" "$(no_changes_logged)"

new_case
rm -f -- "$CASE/cgroup.controllers"
nd_run prepare "${ARGS[@]}"
expect "an_unreadable_user_manager_cgroup_stops_before_any_file_is_installed" "$(rc_is 1)" "$(has 'FAIL  node-daemon cgroups')" "$(gone "$NH/bin")" "$(log_lacks 'setuptool')"

new_case
echo 'memory pids' >"$CASE/cgroup.controllers"
nd_run prepare "${ARGS[@]}"
expect "controllers_that_are_not_delegated_do_not_stop_prepare" "$(rc_is 0)" "$(has 'not delegated: cpu')" "$(has 'node-daemon prepare: done')"

new_case
nd_run prepare --node-user nodeu --state-dir "$STATE"
expect "prepare_without_the_inputs_says_what_is_missing" "$(rc_is 1)" "$(has 'without --rootless-extras and --slirp4netns')" "$(no_changes_logged)"

new_case
: >"$CASE/setuptool-fails"
nd_run prepare "${ARGS[@]}"
expect "a_failing_setup_tool_fails_the_run_and_the_record_stays_honest" "$(rc_is 1)" "$(has 'the setup tool failed')" "$(state_has_rec 'nd-rootless nodeu')"
rm -f "$CASE/setuptool-fails"
nd_run prepare "${ARGS[@]}"
expect "after_a_failed_setup_tool_with_no_unit_a_rerun_completes" "$(rc_is 0)" "$(has 'node-daemon prepare: done')"

# The failure the real tool most likely has (the service does not start) leaves the
# unit file behind. What this command made is finished; what it did not make is not.
new_case
: >"$CASE/setuptool-fails-late"
nd_run prepare "${ARGS[@]}"
expect "a_setup_tool_that_fails_after_writing_the_unit_leaves_it_and_the_record" "$(rc_is 1)" "$(has 'the setup tool failed')" \
    "$(exists "$NH/.config/systemd/user/docker.service")" "$(state_has_rec 'nd-rootless nodeu')"
rm -f -- "$CASE/setuptool-fails-late"
nd_run prepare "${ARGS[@]}"
expect "our_own_unfinished_install_is_finished_by_running_the_tool_again_and_not_refused" "$(rc_is 0)" "$(has 'unfinished install made by this command')" \
    "$(has 'node-daemon prepare: done')" "$(t eq "$(wc -l <"$CASE/setuptool-runs" | tr -d ' ')" 2)" "$(exists "$CASE/daemon-up")"

# A unit someone else wrote while debugging: recorded runs and records are not enough, the
# unit must be the one this command wrote and must start the daemon from the node user's bin.
new_case
: >"$CASE/setuptool-fails-late"
nd_run prepare "${ARGS[@]}"
printf '[Service]\nExecStart=/usr/bin/dockerd-rootless.sh\n' >"$NH/.config/systemd/user/docker.service"
rm -f -- "$CASE/setuptool-fails-late"
nd_run prepare "${ARGS[@]}"
expect "a_recorded_install_whose_unit_starts_something_else_is_refused_not_finished" "$(rc_is 1)" "$(has 'REFUSED')" "$(t eq "$(wc -l <"$CASE/setuptool-runs" | tr -d ' ')" 1)"

new_case
: >"$CASE/setuptool-fails-late"
nd_run prepare "${ARGS[@]}"
grep -v '^nd-unit' "$STATE/stratum-node-daemon.state" >"$STATE/x" || true
mv -- "$STATE/x" "$STATE/stratum-node-daemon.state"
chmod 0600 "$STATE/stratum-node-daemon.state"
rm -f -- "$CASE/setuptool-fails-late"
nd_run prepare "${ARGS[@]}"
expect "a_unit_the_records_do_not_say_this_command_wrote_is_refused_not_finished" "$(rc_is 1)" "$(has 'REFUSED')" "$(t eq "$(wc -l <"$CASE/setuptool-runs" | tr -d ' ')" 1)"

new_case
: >"$CASE/no-user-manager"
nd_run prepare "${ARGS[@]}"
expect "a_user_manager_that_cannot_be_reached_stops_before_the_setup_tool_which_would_install_nothing" "$(rc_is 1)" "$(has 'cannot be reached')" "$(gone "$CASE/setuptool-runs")"

new_case
: >"$CASE/setuptool-fails-late"
nd_run prepare "${ARGS[@]}"
rm -f -- "$CASE/setuptool-fails-late" "$STATE/stratum-node-daemon.state"
nd_run prepare "${ARGS[@]}"
expect "the_same_unit_with_no_record_is_someone_elses_and_is_refused_not_finished" "$(rc_is 1)" "$(has 'REFUSED')" "$(t eq "$(wc -l <"$CASE/setuptool-runs" | tr -d ' ')" 1)"

new_case
make_hand_made
printf '29.9.2|2|cgroupfs|false|%s|overlay2|name=seccomp,profile=builtin;name=rootless;\n' "$NH/.local/share/docker" >"$CASE/docker-info"
printf 'nd-rootless nodeu\n' >"$STATE/stratum-node-daemon.state"
chmod 0600 "$STATE/stratum-node-daemon.state"
nd_run prepare "${ARGS[@]}"
expect "a_recorded_daemon_that_is_enabled_and_running_is_never_re_run_even_when_it_fails_the_checks" "$(rc_is 1)" "$(has 'REFUSED')" "$(no_changes_logged)" "$(gone "$CASE/setuptool-runs")"

# M2: the record that lets a run finish an unfinished install is written only after the
# setup tool ran and left the unit, and a finished install is never resumed.
new_case
: >"$CASE/no-user-manager"
nd_run prepare "${ARGS[@]}"
expect "a_run_that_stopped_before_the_tool_records_no_unit_as_written" "$(rc_is 1)" "$(state_has_rec 'nd-unit ')" "$(t grep -qv '^nd-unit-written' "$STATE/stratum-node-daemon.state")" \
    "$(if grep -q '^nd-unit-written' "$STATE/stratum-node-daemon.state"; then printf 1; else printf 0; fi)"
rm -f -- "$CASE/no-user-manager"
# The operator follows the remedy: the tool is run by hand, and fails late, leaving a unit that is not ours.
mkdir -p "$NH/.config/systemd/user"
printf '[Service]\nExecStart=%s/bin/dockerd-rootless.sh\n' "$NH" >"$NH/.config/systemd/user/docker.service"
nd_run prepare "${ARGS[@]}"
expect "a_hand_made_unit_after_a_run_that_never_reached_the_tool_is_refused_and_never_started" "$(rc_is 1)" "$(has 'REFUSED')" "$(gone "$CASE/setuptool-runs")" "$(gone "$CASE/daemon-up")"

# A hand removal that left the record file behind: with nothing of the daemon left, a fresh
# install starts from a clean slate, so a late failure is finishable and not locked out by a stale nd-done.
new_case
printf 'nd-rootless nodeu\nnd-done nodeu\nnd-unit-written %s/.config/systemd/user/docker.service\n' "$NH" >"$STATE/stratum-node-daemon.state"
chmod 0600 "$STATE/stratum-node-daemon.state"
: >"$CASE/setuptool-fails-late"
nd_run prepare "${ARGS[@]}"
rm -f -- "$CASE/setuptool-fails-late"
nd_run prepare "${ARGS[@]}"
expect "a_stale_done_record_from_a_hand_removal_does_not_lock_out_a_fresh_installs_own_resume" "$(rc_is 0)" "$(has 'unfinished install made by this command')" "$(state_has_rec 'nd-done nodeu')"

# L5: the setup tool's own output is the node user's text.
new_case
: >"$CASE/tool-escape"
nd_run prepare "${ARGS[@]}"
expect "the_setup_tools_output_reaches_the_terminal_without_control_characters" "$(rc_is 0)" "$(has 'tool says')" "$(no_esc)"

new_case
: >"$CASE/setuptool-fails-late"
nd_run prepare "${ARGS[@]}"
expect "a_tool_that_leaves_its_unit_records_it_as_written_after_the_tool_and_not_as_done" "$(rc_is 1)" "$(state_has_rec "nd-unit-written $NH/.config/systemd/user/docker.service")" \
    "$(if grep -q '^nd-done' "$STATE/stratum-node-daemon.state"; then printf 1; else printf 0; fi)"

new_case
nd_run prepare "${ARGS[@]}"
expect "a_finished_install_is_recorded_as_done" "$(rc_is 0)" "$(state_has_rec 'nd-done nodeu')" "$(state_has_rec 'nd-unit-written')"
# Someone disables and stops it on purpose: it stays that way.
rm -f -- "$CASE/daemon-up" "$CASE/run/docker.sock"
nd_run prepare "${ARGS[@]}"
expect "a_finished_daemon_that_was_stopped_on_purpose_is_refused_and_stays_stopped" "$(rc_is 1)" "$(has 'REFUSED')" "$(t eq "$(wc -l <"$CASE/setuptool-runs" | tr -d ' ')" 1)" "$(gone "$CASE/daemon-up")"

# N1: the tool ran to the end but the socket never appeared (the run stops there): the install is
# finished as far as this command goes, so once the daemon works and someone disables it on purpose,
# nothing starts it again.
new_case
: >"$CASE/tool-no-socket"
nd_run prepare "${ARGS[@]}"
expect "a_tool_that_finished_is_recorded_as_done_even_if_the_run_stops_after_it" "$(rc_is 1)" "$(has 'did not appear')" "$(state_has_rec 'nd-done nodeu')"
rm -f -- "$CASE/tool-no-socket"
mkdir -p "$CASE/run"; : >"$CASE/run/docker.sock"; : >"$CASE/daemon-up"
nd_run prepare "${ARGS[@]}"
expect "that_daemon_once_it_works_is_already_present" "$(rc_is 0)" "$(has 'already present, nothing changed')"
rm -f -- "$CASE/daemon-up"
nd_run prepare "${ARGS[@]}"
expect "and_when_it_is_then_disabled_on_purpose_it_is_refused_and_not_started" "$(rc_is 1)" "$(has 'REFUSED')" "$(t eq "$(wc -l <"$CASE/setuptool-runs" | tr -d ' ')" 1)" "$(gone "$CASE/daemon-up")"

# N1 (the other route): an older record file with no nd-done, found complete on a later run. and was later found complete is recorded as done,
# so a daemon someone then disables on purpose is not started again.
new_case
nd_run prepare "${ARGS[@]}"
grep -v '^nd-done' "$STATE/stratum-node-daemon.state" >"$STATE/x"; mv -- "$STATE/x" "$STATE/stratum-node-daemon.state"; chmod 0600 "$STATE/stratum-node-daemon.state"
nd_run prepare "${ARGS[@]}"
expect "a_recorded_install_found_complete_on_a_later_run_is_recorded_as_done" "$(rc_is 0)" "$(has 'already present, nothing changed')" "$(state_has_rec 'nd-done nodeu')"
rm -f -- "$CASE/daemon-up"
nd_run prepare "${ARGS[@]}"
expect "such_a_daemon_that_is_then_disabled_on_purpose_is_refused_and_not_started" "$(rc_is 1)" "$(has 'REFUSED')" "$(t eq "$(wc -l <"$CASE/setuptool-runs" | tr -d ' ')" 1)" "$(gone "$CASE/daemon-up")"
# A daemon someone else made is not marked done.
new_case
make_hand_made
nd_run prepare "${ARGS[@]}"
expect "a_daemon_made_by_hand_is_never_recorded_as_done" "$(rc_is 0)" "$(gone "$STATE/stratum-node-daemon.state")"

# N4: the setup tool cannot fill root's disk with output.
new_case
: >"$CASE/tool-flood"
nd_run prepare "${ARGS[@]}"
expect "the_setup_tools_output_is_bounded" "$(t test "${#OUT}" -lt 300000)" "$(rc_is 1)" "$(has 'exceeded the limit')"
# The tool's own exit status still reaches the run through the bounding pipe.
new_case
: >"$CASE/setuptool-fails"
nd_run prepare "${ARGS[@]}"
expect "the_setup_tools_own_exit_status_survives_the_bounding_pipe" "$(rc_is 1)" "$(has 'the setup tool failed')" "$(has 'failed on purpose')"

# ---------------------------------------------------------------------------
# load-image

IMG=$CASE/downloads/img.tar
make_image() { # CONTENT
    printf '%s\n' "$1" >"$IMG"
    chmod 0644 "$IMG"
    IMG_SHA=$(sha256sum "$IMG" | awk '{print $1}')
}

new_case
make_hand_made
make_image 'archive one'
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "load_image_pipes_exactly_the_verified_bytes_to_docker_load_and_records_the_image" "$(rc_is 0)" "$(has 'created: loaded img.tar')" \
    "$(t eq "$(sha256sum <"$CASE/loaded/load.0" | awk '{print $1}')" "$IMG_SHA")" "$(state_has_rec 'nd-image sha256:')" \
    "$(log_lacks "$IMG")"

: >"$LOG"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "loading_the_same_archive_again_adds_nothing_and_says_so" "$(rc_is 0)" "$(has 'already present')"

new_case
make_image 'archive two a'
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "load_image_with_no_daemon_socket_loads_nothing_and_says_so" "$(rc_is 1)" "$(has 'socket')" "$(log_lacks 'daemon_node load')"

new_case
make_hand_made
make_image 'archive two'
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$(printf 'c%.0s' {1..64})" "$IMG"
expect "load_image_refuses_a_digest_mismatch_and_loads_nothing" "$(rc_is 1)" "$(has 'nothing was loaded')" "$(log_lacks 'daemon_node load')" \
    "$(gone "$STATE/stratum-node-daemon.state")"

nd_run load-image --dry-run --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "load_image_dry_run_verifies_the_digest_and_loads_nothing" "$(rc_is 0)" "$(has 'would be loaded')" "$(log_lacks 'daemon_node load')" "$(gone "$STATE/stratum-node-daemon.state")"

# M1: the copy is what is verified and what is loaded. The original changes while the
# daemon is reading (a file system that lies about its owner, or a writer that kept a
# descriptor): the daemon still gets the bytes whose digest was checked.
new_case
make_hand_made
make_image 'archive three'
printf '%s\n' "$IMG" >"$CASE/mutate-original"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "load_image_loads_the_verified_copy_even_if_the_original_changes_while_loading" "$(rc_is 0)" \
    "$(t eq "$(sha256sum <"$CASE/loaded/load.0" | awk '{print $1}')" "$IMG_SHA")" "$(has 'created: loaded img.tar')"
expect "load_image_leaves_no_staged_copy_behind_and_hands_the_daemon_no_extra_descriptor" \
    "$(t eq "$(find "$STATE" -mindepth 1 | wc -l | tr -d ' ')" 1)" "$(gone "$CASE/load-fds")"

# A file that changed after the flow's own digest check: nothing reaches the daemon.
new_case
make_hand_made
make_image 'archive three c'
printf 'more' >>"$IMG"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "load_image_with_a_changed_file_loads_nothing_and_does_not_print_the_real_digest" "$(rc_is 1)" "$(has 'nothing was loaded')" \
    "$(log_lacks 'daemon_node load')" "$(lacks "$(sha256sum <"$IMG" | awk '{print $1}')")" "$(t eq "$(find "$STATE" -mindepth 1 | wc -l | tr -d ' ')" 0)"

# The copy needs the archive's size free on the state directory's disk.
new_case
make_hand_made
make_image 'archive three d'
: >"$CASE/disk-full"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "load_image_refuses_when_the_copy_would_not_fit_and_says_how_much_is_needed" "$(rc_is 1)" "$(has 'needs')" "$(has 'free')" "$(log_lacks 'daemon_node load')" \
    "$(t eq "$(find "$STATE" -mindepth 1 | wc -l | tr -d ' ')" 0)"

# L1: a load that moves tags is not "nothing changed".
new_case
make_hand_made
make_image 'archive tags a'
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
OLD_ID=$(awk '{print $2}' "$CASE/imagelist")
make_image 'archive tags b'
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "load_image_reports_a_tag_it_moved_and_does_not_say_nothing_changed" "$(rc_is 0)" "$(has 'MOVED stratum-node:1')" "$(has "$OLD_ID")" "$(lacks 'nothing changed')"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "load_image_again_with_nothing_moved_says_already_present" "$(rc_is 0)" "$(has 'already present')" "$(has 'moved no tag')"

new_case
make_hand_made
make_image 'archive tags c'
printf 'stratum-node:1\nbusybox:latest\n' >"$CASE/next-tags"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG" --expect-image stratum-node:1
expect "load_image_fails_on_a_tag_outside_the_expected_images_and_records_the_image_it_loaded" "$(rc_is 1)" "$(has 'busybox:latest')" "$(has 'outside')" \
    "$(state_has_rec 'nd-image sha256:')"
# The run that failed must not be passed by running it again: the images are still there.
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG" --expect-image stratum-node:1
expect "load_image_does_not_pass_on_a_rerun_an_archive_that_already_added_a_tag_outside_the_profile" "$(rc_is 1)" "$(has 'added tags outside')" "$(has 'nd-refused')" \
    "$(state_has_rec "nd-refused $IMG_SHA")"
nd_run load-image --dry-run --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG" --expect-image stratum-node:1
expect "load_image_dry_run_says_the_same_about_a_refused_archive" "$(rc_is 1)" "$(has 'added tags outside')"
new_case
make_hand_made
make_image 'archive tags c'
printf 'stratum-node:1\nbusybox:latest\n' >"$CASE/next-tags"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG" --expect-image stratum-node:1 --expect-image busybox:latest
expect "load_image_accepts_the_tags_it_was_told_to_expect" "$(rc_is 0)"

# A docker load that fails part-way: images may be there, and the run says so.
new_case
make_hand_made
make_image 'archive half'
: >"$CASE/load-fails-midway"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "load_image_that_fails_part_way_says_images_may_be_loaded_and_records_what_appeared" "$(rc_is 1)" "$(has 'docker load of')" "$(has 'may already')" \
    "$(state_has_rec 'nd-image sha256:')"

# N3: a load that failed part-way cannot be passed by running it again when the profile's tags were expected.
new_case
make_hand_made
make_image 'archive half b'
: >"$CASE/load-fails-midway"
printf 'stratum-node:1\n' >"$CASE/load-fails-tag"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG" --expect-image stratum-node:1
expect "a_load_that_failed_part_way_is_recorded_as_loading_before_it_starts" "$(rc_is 1)" "$(state_has_rec "nd-loading $IMG_SHA")"
rm -f -- "$CASE/load-fails-midway"
: >"$LOG"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG" --expect-image stratum-node:1
expect "a_rerun_after_a_load_that_did_not_finish_its_tag_check_is_refused" "$(rc_is 1)" "$(has 'did not finish')" "$(log_lacks 'daemon_node load')"
new_case
make_hand_made
make_image 'archive half c'
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG" --expect-image stratum-node:1
expect "a_load_that_passes_its_tag_check_clears_the_loading_record" "$(rc_is 0)" "$(if grep -q '^nd-loading' "$STATE/stratum-node-daemon.state"; then printf 1; else printf 0; fi)"
new_case
make_hand_made
make_image 'archive half d'
: >"$CASE/load-fails-midway"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "a_load_with_no_expected_tags_leaves_no_loading_record_so_a_rerun_is_not_blocked" "$(rc_is 1)" "$(if grep -q '^nd-loading' "$STATE/stratum-node-daemon.state" 2>/dev/null; then printf 1; else printf 0; fi)"

# A failed load whose listing shows nothing new leaves no nd-loading record: nothing to look at.
new_case
make_hand_made
make_image 'archive half e'
: >"$CASE/load-fails-clean"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG" --expect-image stratum-node:1
expect "a_load_that_failed_with_nothing_appearing_drops_the_loading_record" "$(rc_is 1)" "$(has 'docker load of')" \
    "$(if grep -q '^nd-loading' "$STATE/stratum-node-daemon.state" 2>/dev/null; then printf 1; else printf 0; fi)"
rm -f -- "$CASE/load-fails-clean"
: >"$LOG"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG" --expect-image stratum-node:1
expect "and_that_transient_failure_is_then_run_again_with_no_hand_edit" "$(rc_is 0)" "$(log_has 'daemon_node load')"
# A failed load that added a tag outside the list is refused by name, and the loading record goes.
new_case
make_hand_made
make_image 'archive half f'
: >"$CASE/load-fails-midway"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG" --expect-image stratum-node:1
expect "a_failed_load_that_added_a_tag_outside_the_list_is_refused_by_name" "$(rc_is 1)" "$(has 'half:1')" "$(has 'outside')" \
    "$(state_has_rec "nd-refused $IMG_SHA")" "$(if grep -q '^nd-loading' "$STATE/stratum-node-daemon.state"; then printf 1; else printf 0; fi)"

# N2: the copy is exactly the size that was checked.
new_case
make_hand_made
make_image 'archive grows'
printf '%s\n' "$IMG" >"$CASE/grow-original"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "load_image_copies_no_more_than_the_size_it_checked_when_the_original_grows" "$(rc_is 0)" "$(t eq "$(sha256sum <"$CASE/loaded/load.0" | awk '{print $1}')" "$IMG_SHA")"
new_case
make_hand_made
make_image 'archive short'
EXTRA_STUBS='nd_copy_fd() { head -c $(($2 - 1)) <&"$1" >"$3"; }'
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "load_image_refuses_a_copy_that_is_shorter_than_the_file_was" "$(rc_is 1)" "$(has 'bytes, not')" "$(log_lacks 'daemon_node load')" "$(t eq "$(find "$STATE" -mindepth 1 | wc -l | tr -d ' ')" 0)"

# Stale staging directories from a killed run are removed; a young one (a load in progress) is not.
new_case
make_hand_made
make_image 'archive sweep'
mkdir -m 0700 "$STATE/.load.OLD111" "$STATE/.load.NEW222" "$STATE/other.dir"
touch -d '5 hours ago' "$STATE/.load.OLD111"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "load_image_removes_a_stale_staging_directory_and_leaves_a_young_one_and_other_files" "$(rc_is 0)" "$(gone "$STATE/.load.OLD111")" "$(exists "$STATE/.load.NEW222")" "$(exists "$STATE/other.dir")"

new_case
make_hand_made
make_image 'archive glob'
printf '*\n' >"$CASE/image-ls-raw"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "load_image_refuses_an_image_listing_that_is_not_in_the_shape_it_asked_for" "$(rc_is 1)" "$(has 'will not trust')" "$(log_lacks 'daemon_node load')" \
    "$(gone "$STATE/stratum-node-daemon.state")"
new_case
make_hand_made
make_image 'archive glob b'
printf 'x:1 sha256:aaaa\n' >"$CASE/image-ls-raw"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "load_image_refuses_an_image_id_that_is_not_a_full_sha256" "$(rc_is 1)" "$(has 'will not trust')" "$(log_lacks 'daemon_node load')"

# L5: control characters the daemon controls do not reach the terminal.
new_case
make_hand_made
printf '29.9.2|2|sys\033]0;owned\007temd|false|%s|overlay2|name=seccomp,profile=builtin;name=rootless;\n' "$NH/.local/share/docker" >"$CASE/docker-info"
nd_run check "${ARGS[@]}"
expect "check_does_not_print_control_characters_from_docker_info" "$(rc_is 1)" "$(no_esc)" "$(has 'cgroup driver is sys')"
new_case
make_hand_made
make_image 'archive esc'
: >"$CASE/load-fails-midway"
printf 'bad\033[2Jthing\n' >"$CASE/load-err"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "load_image_does_not_print_control_characters_from_the_daemons_error" "$(rc_is 1)" "$(has 'bad')" "$(no_esc)"

# L4: the refusals for an owner that is not root run (through the owner markers).
new_case
make_hand_made
make_image 'archive owner a'
printf '%s\n' "$CASE/downloads" >"$CASE/not-root-owned"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "load_image_refuses_a_directory_in_the_chain_that_root_does_not_own" "$(rc_is 1)" "$(has 'is not owned by root')" "$(log_lacks 'daemon_node load')"
new_case
make_hand_made
make_image 'archive owner b'
: >"$CASE/file-not-root"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "load_image_refuses_a_file_that_root_does_not_own" "$(rc_is 1)" "$(has "$IMG is not owned by root")" "$(log_lacks 'daemon_node load')"

new_case
make_hand_made
make_image 'archive four'
printf '%s\n' "$CASE/downloads" >"$CASE/open-dirs"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "load_image_refuses_an_archive_in_a_directory_others_can_write" "$(rc_is 1)" "$(has 'writable by group or others')" "$(log_lacks 'daemon_node load')"

new_case
make_hand_made
make_image 'archive five'
chmod 0664 "$IMG"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "load_image_refuses_an_archive_that_group_can_write" "$(rc_is 1)" "$(has 'is writable by group or others')" "$(log_lacks 'daemon_node load')"

new_case
make_hand_made
make_image 'archive six'
ln -s "$IMG" "$CASE/downloads/link.tar"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$CASE/downloads/link.tar"
expect "load_image_refuses_a_symbolic_link" "$(rc_is 1)" "$(has 'not a regular file, or is a link')" "$(log_lacks 'daemon_node load')"

new_case
make_hand_made
make_image 'archive seven'
ln "$IMG" "$CASE/downloads/second-name.tar"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" "$IMG"
expect "load_image_refuses_an_archive_with_another_hard_link" "$(rc_is 1)" "$(has 'hard links')" "$(log_lacks 'daemon_node load')"

new_case
make_hand_made
mkfifo "$CASE/downloads/pipe.tar"
nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$(printf 'a%.0s' {1..64})" "$CASE/downloads/pipe.tar"
expect "load_image_refuses_a_fifo_without_opening_it" "$(rc_is 1)" "$(has 'not a regular file')" "$(log_lacks 'daemon_node load')"

nd_run load-image --node-user nodeu --state-dir "$STATE" "$IMG"
expect "load_image_needs_a_digest" "$(rc_is 2)" "$(has 'needs --image-sha256')"

nd_run load-image --node-user nodeu --state-dir "$STATE" --image-sha256 "$IMG_SHA" relative.tar
expect "load_image_needs_an_absolute_path" "$(rc_is 2)" "$(has 'must be absolute')"

new_case
nd_run frobnicate --node-user nodeu
expect "an_unknown_subcommand_is_refused" "$(rc_is 2)" "$(has "unknown node-daemon command 'frobnicate'")"

# ---------------------------------------------------------------------------
# The other commands do not see node-daemon.

RC=0
# shellcheck source=/dev/null
( source "$SCRIPT"; PATH=$SAVED_PATH; main bogus ) >"$T/out" 2>&1 || RC=$?
OUT=$(cat -- "$T/out")
expect "the_existing_command_parser_is_untouched_by_the_new_word" "$(rc_is 2)" "$(has "unknown command 'bogus'")"
RC=0
# shellcheck source=/dev/null
( source "$SCRIPT"; PATH=$SAVED_PATH; main prepare --node-user x --state-dir /x --image-sha256 abc ) >"$T/out" 2>&1 || RC=$?
OUT=$(cat -- "$T/out")
expect "node_daemon_options_are_not_accepted_by_the_existing_commands" "$(rc_is 2)" "$(has "unknown option '--image-sha256'")"

# ---------------------------------------------------------------------------
# stratum-instance: the host passthrough.

new_case
INST=$CASE/instances
mkdir -p "$INST" "$CASE/release/deploy/host" "$CASE/bridges"
: >"$CASE/release/deploy/compose.yml"
: >"$CASE/release/deploy/tenant-compose.yml"
cat >"$CASE/release/deploy/host/stratum-host.sh" <<'EOS'
#!/bin/bash
# Records its arguments and the environment names that must be unset.
printf '%s\n' "$@" >"$CASE/host-args"
env | grep -c '^STRATUM_NODE_USER=' >"$CASE/host-env" || true
env | grep -c '^STRATUM_ROOTFUL_SOCKET=' >"$CASE/host-env2" || true
EOS
chmod 0755 "$CASE/release/deploy/host/stratum-host.sh"
cat >"$INST/forum.env" <<EOF
STRATUM_INSTANCE=forum
STRATUM_PROJECT=stratum-forum
STRATUM_TENANT_PROJECT=stratum-forum-t
STRATUM_NODE_PORT=7470
STRATUM_GATE_PORT=7471
STRATUM_RELEASE_DIR=$CASE/release
STRATUM_NODE_USER=nodeu
STRATUM_TENANT_USER=tenantu
STRATUM_BRIDGE_PARENT=$CASE/bridges
STRATUM_RUNNER_BRIDGE=$CASE/bridges/stratum-forum/runner
STRATUM_LEASE_BRIDGE=$CASE/bridges/stratum-forum/lease
STRATUM_STATE_DIR=$STATE
EOF
chmod 0644 "$INST/forum.env"
RC=0
STRATUM_INSTANCE_DIR=$INST STRATUM_NODE_USER=exported-by-the-caller "$WRAPPER" forum host node-daemon check --rootless-extras /x/e.tgz >"$T/out" 2>&1 || RC=$?
OUT=$(cat -- "$T/out")
expect "stratum_instance_passes_node_daemon_only_the_nodes_own_options" "$(rc_is 0)" \
    "$(t eq "$(paste -sd ' ' "$CASE/host-args")" "node-daemon --node-user nodeu --state-dir $STATE check --rootless-extras /x/e.tgz")" \
    "$(t eq "$(cat "$CASE/host-env")" 0)"
RC=0
STRATUM_INSTANCE_DIR=$INST "$WRAPPER" forum host node-daemon check --node-user other >"$T/out" 2>&1 || RC=$?
OUT=$(cat -- "$T/out")
expect "stratum_instance_still_refuses_an_option_the_instance_file_owns" "$(rc_is 2)" "$(has 'comes from')"

RC=0
STRATUM_INSTANCE_DIR=$INST STRATUM_ROOTFUL_SOCKET=/nowhere "$WRAPPER" forum host node-daemon load-image >"$T/out" 2>&1 || RC=$?
OUT=$(cat -- "$T/out")
expect "stratum_instance_does_not_pass_the_callers_rootful_socket_environment_to_node_daemon" "$(rc_is 0)" "$(t eq "$(cat "$CASE/host-env2")" 0)"
RC=0
STRATUM_INSTANCE_DIR=$INST "$WRAPPER" forum host node-daemon check --rootful-socket /nowhere >"$T/out" 2>&1 || RC=$?
OUT=$(cat -- "$T/out")
expect "stratum_instance_refuses_a_caller_chosen_rootful_socket_for_node_daemon" "$(rc_is 2)" "$(has '--rootful-socket')"

printf '\n%d passed, %d failed\n' "$PASSED" "$FAILED"
((FAILED == 0))
