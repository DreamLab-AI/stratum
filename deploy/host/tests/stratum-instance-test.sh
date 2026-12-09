#!/bin/bash
# Tests for deploy/host/stratum-instance (docs/expectations/forum-tier-instance.md,
# FT47-FT54). Self-contained: no root, no Docker daemon, no real user. Stub
# `getent` and `runuser` go first on PATH, and a stub stratum-host.sh sits in
# a throwaway release directory, so every command line the wrapper would run
# is recorded instead of run.
#
#   deploy/host/tests/stratum-instance-test.sh
#
# With STRATUM_INSTANCE_TEST_COMPOSE=1 (CI sets it) it also resolves the
# example instance file with the real `docker compose config` (FT47), which
# needs the Compose plugin but no daemon, and runs the wrapper's loopback
# check on Compose's real output.

set -Euo pipefail
export LC_ALL=C

HERE=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
DEPLOY=$(cd -- "$HERE/../.." && pwd)
WRAPPER=$DEPLOY/host/stratum-instance
EXAMPLE=$DEPLOY/examples/instance.env.example

T=$(mktemp -d "${TMPDIR:-/tmp}/stratum-instance-test.XXXXXX")
trap 'rm -rf -- "$T"' EXIT

PASSED=0
FAILED=0
pass() { PASSED=$((PASSED + 1)); printf 'ok    %s\n' "$1"; }
fail() { FAILED=$((FAILED + 1)); printf 'FAIL  %s\n' "$1"; shift; local l; for l in "$@"; do printf '      %s\n' "$l"; done; }

# ---------------------------------------------------------------------------
# Fixtures.

REL=$T/release
# The first node's tenant project runs from an older release, as on a host
# whose node predates the wrapper.
REL2=$T/release-tenant
INST=$T/instances
STUBS=$T/stubs
LOG=$T/calls.log
mkdir -p "$REL/deploy/host" "$REL2/deploy" "$INST" "$STUBS" "$T/home"
chmod 0755 "$INST"
cp "$DEPLOY"/*.yml "$REL/deploy/"
cp "$DEPLOY"/tenant-compose*.yml "$REL2/deploy/"

# stratum-host.sh stand-in: records its arguments and the STRATUM_* environment,
# then exits with $STRATUM_TEST_EXIT (default 0).
cat >"$REL/deploy/host/stratum-host.sh" <<'EOF'
#!/bin/bash
{ printf 'HOST'; printf ' %s' "$@"; printf '\n'; env | grep '^STRATUM_' | grep -v '^STRATUM_TEST_' | sort | sed 's/^/ENV /'; } >>"$STRATUM_TEST_LOG"
exit "${STRATUM_TEST_EXIT:-0}"
EOF
chmod 0755 "$REL/deploy/host/stratum-host.sh"

cat >"$STUBS/getent" <<EOF
#!/bin/bash
case "\$2" in
    stratum-node) echo "stratum-node:x:991:991::$T/home/node:/bin/bash" ;;
    stratum-jobs) echo "stratum-jobs:x:992:992::$T/home/jobs:/bin/bash" ;;
    stratum-jobs-forum) echo "stratum-jobs-forum:x:990:990::$T/home/jobs-forum:/bin/bash" ;;
    *) exit 2 ;;
esac
EOF
# runuser stand-in: records the call. For `docker compose ... config` it
# prints $STRATUM_TEST_CONFIG, or with STRATUM_TEST_REAL_CONFIG=1 runs the
# real command (everything after `--`). Any other command exits with
# $STRATUM_TEST_EXIT (default 0), as the passed-through command would.
cat >"$STUBS/runuser" <<'EOF'
#!/bin/bash
{ printf 'RUNUSER'; printf ' %s' "$@"; printf '\n'; } >>"$STRATUM_TEST_LOG"
last=${!#}
if [[ $last == config ]]; then
    if [[ ${STRATUM_TEST_REAL_CONFIG:-0} == 1 ]]; then
        while [[ $1 != -- ]]; do shift; done
        shift
        exec "$@"
    fi
    cat -- "$STRATUM_TEST_CONFIG"
    exit 0
fi
exit "${STRATUM_TEST_EXIT:-0}"
EOF
chmod 0755 "$STUBS/getent" "$STUBS/runuser"

export PATH="$STUBS:$PATH"
export STRATUM_INSTANCE_DIR=$INST
export STRATUM_TEST_LOG=$LOG
export STRATUM_TEST_CONFIG=$T/config.yaml

# Compose's resolved configuration as `docker compose config` prints it.
config_with_host_ip() { # HOST_IP (empty: no host_ip line)
    {
        printf 'name: stratum-forum\nservices:\n  gate:\n    image: stratum-gate:test\n    ports:\n      - mode: ingress\n'
        [[ -z $1 ]] || printf '        host_ip: %s\n' "$1"
        printf '        target: 7461\n        published: "7471"\n        protocol: tcp\n    restart: unless-stopped\n'
        printf '  node:\n    ports:\n      - mode: ingress\n        host_ip: 127.0.0.1\n        target: 7460\n        published: "7470"\n        protocol: tcp\n'
        printf 'networks:\n  gate-edge:\n    name: stratum-forum_gate-edge\n'
    } >"$STRATUM_TEST_CONFIG"
}

# The first node, described as it runs: it predates the wrapper, so its
# host-script project (stratum, which names its bridges) is not its Compose
# project, and its tenant project runs from another release directory.
write_unified() {
    cat >"$INST/unified.env" <<EOF
STRATUM_INSTANCE=unified
STRATUM_PROJECT=stratum-unified
STRATUM_HOST_PROJECT=stratum
STRATUM_TENANT_PROJECT=stratum-tenant
STRATUM_NODE_PORT=7460
STRATUM_GATE_PORT=7461
STRATUM_RELEASE_DIR=$REL
STRATUM_TENANT_RELEASE_DIR=$REL2
STRATUM_NODE_OVERRIDES=
STRATUM_TENANT_OVERRIDES=tenant-compose.workspace.yml:tenant-compose.defaults.yml
STRATUM_NODE_USER=stratum-node
STRATUM_TENANT_USER=stratum-jobs
STRATUM_BRIDGE_PARENT=/var/lib/stratum-bridges
STRATUM_RUNNER_BRIDGE=/var/lib/stratum-bridges/stratum/runner
STRATUM_LEASE_BRIDGE=/var/lib/stratum-bridges/stratum/lease
STRATUM_STATE_DIR=/var/lib/stratum-host-state/unified
STRATUM_SLOT_DIR=/var/lib/stratum-slots/unified
STRATUM_WORKSPACE_ROOT=/var/lib/stratum-workspaces/unified
STRATUM_SLOT_COUNT=1
STRATUM_USABLE_SIZE=10GiB
STRATUM_SLOTS=slot0
STRATUM_PUBLIC_ORIGIN=https://pods.first.example
EOF
    chmod 0644 "$INST/unified.env"
}

# The second node: the example file, pointed at the test release.
write_forum() {
    sed "s|^STRATUM_RELEASE_DIR=.*|STRATUM_RELEASE_DIR=$REL|" "$EXAMPLE" >"$INST/forum.env"
    chmod 0644 "$INST/forum.env"
}

reset() {
    rm -f -- "$INST"/* "$LOG"
    : >"$LOG"
    write_unified
    write_forum
    config_with_host_ip 127.0.0.1
}

# set_key FILE KEY VALUE: replace (or append) one line.
set_key() {
    if grep -q "^$2=" "$1"; then sed -i "s|^$2=.*|$2=$3|" "$1"; else printf '%s=%s\n' "$2" "$3" >>"$1"; fi
}

OUT='' ERR='' RC=0
run_wrapper() {
    RC=0
    "$WRAPPER" "$@" >"$T/out" 2>"$T/err" || RC=$?
    OUT=$(cat "$T/out"); ERR=$(cat "$T/err")
}

expect_rc() { # NAME RC
    if [[ $RC == "$2" ]]; then return 0; fi
    fail "$1" "exit $RC, expected $2" "stdout: $OUT" "stderr: $ERR"
    return 1
}

expect_err_has() { # NAME TEXT...
    local name=$1 t
    shift
    for t in "$@"; do
        if [[ $ERR != *"$t"* ]]; then fail "$name" "stderr lacks: $t" "stderr: $ERR"; return 1; fi
    done
    return 0
}

log_has() { grep -qF -- "$1" "$LOG"; }

# A refusal: exit 1, both files named, the shared value named, nothing run.
expect_clash() { # NAME VALUE
    run_wrapper check
    expect_rc "$1" 1 && expect_err_has "$1" "$INST/forum.env" "$INST/unified.env" "$2" && pass "$1"
}

# ---------------------------------------------------------------------------
# FT47 (offline part), FT48: the example file and a distinct first node.

reset
rm -f "$INST/unified.env"
run_wrapper check
expect_rc "FT47 example instance file passes check on its own" 0 && pass "FT47 example instance file passes check on its own"

missing=()
for k in STRATUM_INSTANCE STRATUM_PROJECT STRATUM_TENANT_PROJECT STRATUM_NODE_PORT STRATUM_GATE_PORT STRATUM_RELEASE_DIR \
    STRATUM_NODE_OVERRIDES STRATUM_TENANT_OVERRIDES STRATUM_NODE_USER STRATUM_TENANT_USER STRATUM_BRIDGE_PARENT \
    STRATUM_RUNNER_BRIDGE STRATUM_LEASE_BRIDGE STRATUM_STATE_DIR STRATUM_SLOT_DIR STRATUM_WORKSPACE_ROOT \
    STRATUM_SLOT_COUNT STRATUM_USABLE_SIZE STRATUM_SLOTS STRATUM_NODE_DID STRATUM_TENANT_DOCKER_SOCKET \
    STRATUM_TENANT_CGROUP_SLICE STRATUM_PUBLIC_ORIGIN; do
    grep -q "^$k=" "$EXAMPLE" || missing+=("$k")
done
if ((${#missing[@]} == 0)); then pass "FT47 example lists every variable of the design's table"
else fail "FT47 example lists every variable of the design's table" "missing: ${missing[*]}"; fi

reset
run_wrapper check
expect_rc "FT48 two instance files differing in every value pass" 0 &&
    [[ $OUT == *"2 instance file(s)"* ]] && pass "FT48 two instance files differing in every value pass"

reset
printf 'not an instance file\n' >"$INST/README"
cp "$INST/forum.env" "$INST/forum.env.bak"
run_wrapper check
expect_rc "check reads only *.env files" 0 && pass "check reads only *.env files"

# ---------------------------------------------------------------------------
# FT49: each shared value is refused, naming both files and the value.

reset; set_key "$INST/forum.env" STRATUM_GATE_PORT 7461
expect_clash "FT49 shared gate port" "port 7461"
reset; set_key "$INST/forum.env" STRATUM_NODE_PORT 7460
expect_clash "FT49 shared node port" "port 7460"
reset; set_key "$INST/forum.env" STRATUM_NODE_PORT 7461
expect_clash "FT49 one file's node port is the other's gate port" "port 7461"
reset; set_key "$INST/forum.env" STRATUM_PROJECT stratum-unified
expect_clash "FT49 shared project" "stratum-unified"
reset; set_key "$INST/forum.env" STRATUM_TENANT_PROJECT stratum-tenant
expect_clash "FT49 shared tenant project" "stratum-tenant"
reset; set_key "$INST/forum.env" STRATUM_RUNNER_BRIDGE /var/lib/stratum-bridges/stratum/runner
expect_clash "FT49 shared bridge directory" "/var/lib/stratum-bridges/stratum/runner"
reset; set_key "$INST/forum.env" STRATUM_STATE_DIR /var/lib/stratum-host-state/unified
expect_clash "FT49 shared state directory" "/var/lib/stratum-host-state/unified"
reset; set_key "$INST/forum.env" STRATUM_SLOT_DIR /var/lib/stratum-slots/unified
expect_clash "FT49 shared slot directory" "/var/lib/stratum-slots/unified"
reset; set_key "$INST/forum.env" STRATUM_WORKSPACE_ROOT /var/lib/stratum-workspaces/unified
expect_clash "FT49 shared workspace root" "/var/lib/stratum-workspaces/unified"
reset; set_key "$INST/forum.env" STRATUM_PUBLIC_ORIGIN https://pods.first.example
expect_clash "FT49 shared public origin" "https://pods.first.example"
reset; set_key "$INST/unified.env" STRATUM_WORKSPACE_ROOT /var/lib/stratum-workspaces
expect_clash "nested workspace root (one inside the other) is refused" "lie one inside the other"
reset; set_key "$INST/unified.env" STRATUM_STATE_DIR /var/lib/stratum-host-state
expect_clash "nested state directory is refused" "lie one inside the other"

# ---------------------------------------------------------------------------
# FT50: a shared tenant user only with STRATUM_SHARE_TENANT_DAEMON=yes in both.

reset; set_key "$INST/forum.env" STRATUM_TENANT_USER stratum-jobs
expect_clash "FT50 shared tenant user refused" "stratum-jobs"
reset; set_key "$INST/forum.env" STRATUM_TENANT_USER stratum-jobs; set_key "$INST/forum.env" STRATUM_SHARE_TENANT_DAEMON yes
expect_clash "FT50 shared tenant user refused when only one file says yes" "STRATUM_SHARE_TENANT_DAEMON=yes in both"
reset; set_key "$INST/forum.env" STRATUM_TENANT_USER stratum-jobs; set_key "$INST/forum.env" STRATUM_SHARE_TENANT_DAEMON yes
set_key "$INST/unified.env" STRATUM_SHARE_TENANT_DAEMON yes
run_wrapper check
expect_rc "FT50 shared tenant user allowed when both say yes" 0 && pass "FT50 shared tenant user allowed when both say yes"
reset; set_key "$INST/forum.env" STRATUM_TENANT_USER stratum-node
run_wrapper check
expect_rc "a tenant user that is another file's node user is refused" 1 &&
    expect_err_has "a tenant user that is another file's node user is refused" "STRATUM_NODE_USER and STRATUM_TENANT_USER must differ" "node user in the second" &&
    pass "a tenant user that is another file's node user is refused"

# ---------------------------------------------------------------------------
# FT51: ports outside 1024-65535 or not numeric.

for p in 80 1023 65536 70000 abc 07470 0.0.0.0:7471 ''; do
    reset; set_key "$INST/forum.env" STRATUM_GATE_PORT "$p"
    run_wrapper check
    name="FT51 gate port '$p' refused"
    expect_rc "$name" 1 && expect_err_has "$name" "$INST/forum.env" && pass "$name"
done
reset; set_key "$INST/forum.env" STRATUM_NODE_PORT 7471
run_wrapper check
expect_rc "node and gate port equal within one file refused" 1 && pass "node and gate port equal within one file refused"

# ---------------------------------------------------------------------------
# Malformed files.

refused_with() { # NAME TEXT
    run_wrapper check
    expect_rc "$1" 1 && expect_err_has "$1" "$2" && pass "$1"
}
reset; set_key "$INST/forum.env" STRATUM_INSTANCE other
refused_with "STRATUM_INSTANCE must match the file name" "does not match the file name"
reset; printf 'STRATUM_GATE_PROT=7471\n' >>"$INST/forum.env"
refused_with "a misspelt key is refused" "unknown key STRATUM_GATE_PROT"
reset; printf 'COMPOSE_PROJECT_NAME=stratum\n' >>"$INST/forum.env"
refused_with "COMPOSE_PROJECT_NAME is refused (the wrapper passes -p)" "unknown key COMPOSE_PROJECT_NAME"
reset; printf 'STRATUM_MEMORY_ADMIN_PASSWORD=x\n' >>"$INST/forum.env"
refused_with "a secret-looking key is refused even when Compose reads it" "looks like a secret"
reset; printf 'STRATUM_WORKSPACE_CPUS=2\n' >>"$INST/forum.env"
run_wrapper check
expect_rc "a variable the release's Compose files read is accepted" 0 && pass "a variable the release's Compose files read is accepted"
reset
# shellcheck disable=SC2016 # a literal Compose reference
printf 'services:\n  node:\n    environment:\n      X: ${STRATUM_SITE_EXTRA:?}\n' >"$T/site.yml"
printf 'STRATUM_SITE_EXTRA=1\n' >>"$INST/forum.env"
refused_with "a key only an unlisted override reads is refused" "unknown key STRATUM_SITE_EXTRA"
set_key "$INST/forum.env" STRATUM_NODE_OVERRIDES "$T/site.yml"
run_wrapper check
expect_rc "a key read by one of the instance's override files is accepted" 0 && pass "a key read by one of the instance's override files is accepted"
reset; set_key "$INST/forum.env" STRATUM_LEASE_BRIDGE /var/lib/stratum-bridges/elsewhere/lease
refused_with "a bridge not at <parent>/<project>/lease is refused" "where stratum-host.sh makes it"
reset; sed -i 's|^STRATUM_PUBLIC_ORIGIN=.*|STRATUM_PUBLIC_ORIGIN="https://pods.forum.example"|' "$INST/forum.env"
refused_with "a quoted value is refused" "no quotes"
reset; printf 'STRATUM_NODE_PORT=7480\n' >>"$INST/forum.env"
refused_with "a key set twice is refused" "sets STRATUM_NODE_PORT again"
reset; chmod 0664 "$INST/forum.env"
refused_with "a group-writable instance file is refused" "not writable by group or others"
reset; set_key "$INST/forum.env" STRATUM_SLOT_COUNT slot0,slot1
refused_with "a slot list in STRATUM_SLOT_COUNT is refused" "is not a count"
reset; set_key "$INST/forum.env" STRATUM_SLOTS slot0,slot1,slot2
refused_with "more slot names than STRATUM_SLOT_COUNT is refused" "more than STRATUM_SLOT_COUNT"
reset; set_key "$INST/forum.env" STRATUM_NODE_OVERRIDES compose.missing.yml
refused_with "a missing override file is refused" "compose.missing.yml does not exist"
reset; set_key "$INST/forum.env" STRATUM_STATE_DIR /var/lib/stratum-host-state/forum/
refused_with "a non-canonical directory is refused" "absolute and canonical"

# ---------------------------------------------------------------------------
# FT52: node commands run as the node user, after check, and not at all if
# check fails.

reset
run_wrapper forum node up -d
want="RUNUSER -u stratum-node -- env -i HOME=$T/home/node USER=stratum-node LOGNAME=stratum-node PATH=$T/home/node/bin:/usr/local/bin:/usr/bin:/bin XDG_RUNTIME_DIR=/run/user/991 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/991/bus DOCKER_HOST=unix:///run/user/991/docker.sock docker compose -p stratum-forum -f $REL/deploy/compose.yml --env-file $INST/forum.env"
if expect_rc "FT52 node up" 0; then
    if [[ $(sed -n 1p "$LOG") == "$want config" && $(sed -n 2p "$LOG") == "$want up -d" && $(wc -l <"$LOG") == 2 ]]; then
        pass "FT52 node up: config check, then up -d, as the node user with -p and --env-file"
    else fail "FT52 node up: config check, then up -d, as the node user with -p and --env-file" "want: $want config|up -d" "log: $(cat "$LOG")"; fi
fi

reset; printf 'services: {}\n' >"$T/extra.yml"; set_key "$INST/forum.env" STRATUM_NODE_OVERRIDES "compose.federation.yml:$T/extra.yml"
run_wrapper forum node up -d
if expect_rc "FT52 node overrides" 0 && log_has "-f $REL/deploy/compose.yml -f $REL/deploy/compose.federation.yml -f $T/extra.yml --env-file $INST/forum.env up -d"; then
    pass "FT52 each override follows compose.yml, in order (relative and absolute)"
else fail "FT52 each override follows compose.yml, in order (relative and absolute)" "log: $(cat "$LOG")"; fi

reset; set_key "$INST/forum.env" STRATUM_GATE_PORT 7461
run_wrapper forum node up -d
if expect_rc "FT52 node up after a failing check" 1 && [[ ! -s $LOG ]]; then
    pass "FT52 a failing check runs nothing"
else fail "FT52 a failing check runs nothing" "log: $(cat "$LOG")"; fi

reset
run_wrapper forum node ps
if expect_rc "node ps" 0 && [[ $(wc -l <"$LOG") == 1 ]] && log_has "--env-file $INST/forum.env ps"; then
    pass "a command that starts nothing runs without the config check"
else fail "a command that starts nothing runs without the config check" "log: $(cat "$LOG")"; fi

reset
run_wrapper nosuch node ps
expect_rc "an unknown instance is refused" 2 && expect_err_has "an unknown instance is refused" "no instance file" && pass "an unknown instance is refused"

# FT54, the wrapper's side: a resolved configuration off loopback starts nothing.
for case in 0.0.0.0 '' '"::"'; do
    reset; config_with_host_ip "$case"
    run_wrapper forum node up -d
    name="FT54 a port published on '${case:-every address}' is refused before up"
    if expect_rc "$name" 1 && expect_err_has "$name" "beyond loopback" && ! log_has " up -d"; then pass "$name"
    elif [[ $RC == 1 ]]; then fail "$name" "log: $(cat "$LOG")"; fi
done
reset; printf '    network_mode: host\n' >>"$STRATUM_TEST_CONFIG"
sed -i 's/^networks:.*//; s/^  gate-edge:.*//; s/^    name: stratum-forum_gate-edge//' "$STRATUM_TEST_CONFIG"
run_wrapper forum node up -d
expect_rc "FT54 network_mode host is refused before up" 1 && expect_err_has "FT54 network_mode host is refused before up" "network_mode host" &&
    pass "FT54 network_mode host is refused before up"

# ---------------------------------------------------------------------------
# FT53: the tenant project as the tenant user; host commands with the
# instance's options and none of the caller's leftovers.

reset
run_wrapper forum tenant up -d
want="RUNUSER -u stratum-jobs-forum -- env -i HOME=$T/home/jobs-forum USER=stratum-jobs-forum LOGNAME=stratum-jobs-forum PATH=$T/home/jobs-forum/bin:/usr/local/bin:/usr/bin:/bin XDG_RUNTIME_DIR=/run/user/990 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/990/bus DOCKER_HOST=unix:///run/user/990/docker.sock docker compose -p stratum-forum-tenant -f $REL/deploy/tenant-compose.yml -f $REL/deploy/tenant-compose.workspace.yml -f $REL/deploy/tenant-compose.defaults.yml --env-file $INST/forum.env up -d"
if expect_rc "FT53 tenant up" 0 && [[ $(sed -n 2p "$LOG") == "$want" ]]; then
    pass "FT53 tenant up: as the tenant user, -p the tenant project, its overrides in order"
else fail "FT53 tenant up: as the tenant user, -p the tenant project, its overrides in order" "want: $want" "log: $(cat "$LOG")"; fi

reset
STRATUM_SLOTS=slot0,slot1 STRATUM_STATE_DIR=/elsewhere STRATUM_ROOTLESS_EXTRAS=/root/x.tgz run_wrapper forum host add-slots --dry-run
want="HOST add-slots --tenant-user stratum-jobs-forum --node-user stratum-node --bridge-parent /var/lib/stratum-bridges --project stratum-forum --state-dir /var/lib/stratum-host-state/forum --slot-dir /var/lib/stratum-slots/forum --workspace-root /var/lib/stratum-workspaces/forum --slots 2 --usable-size 10GiB --dry-run"
if expect_rc "FT53 host add-slots" 0 && [[ $(sed -n 1p "$LOG") == "$want" ]]; then
    pass "FT53 host add-slots passes --slots <count>, --project and --state-dir from the instance"
else fail "FT53 host add-slots passes --slots <count>, --project and --state-dir from the instance" "want: $want" "log: $(cat "$LOG")"; fi
if grep -q '^ENV STRATUM_SLOTS=\|^ENV STRATUM_STATE_DIR=' "$LOG"; then
    fail "the caller's STRATUM_SLOTS and STRATUM_STATE_DIR do not reach stratum-host.sh" "log: $(cat "$LOG")"
elif log_has "ENV STRATUM_ROOTLESS_EXTRAS=/root/x.tgz"; then
    pass "the caller's STRATUM_SLOTS and STRATUM_STATE_DIR do not reach stratum-host.sh; host-wide inputs do"
else fail "host-wide inputs reach stratum-host.sh" "log: $(cat "$LOG")"; fi

reset
run_wrapper forum host prepare --dry-run
want="HOST prepare --tenant-user stratum-jobs-forum --node-user stratum-node --bridge-parent /var/lib/stratum-bridges --project stratum-forum --state-dir /var/lib/stratum-host-state/forum --tenant-home /var/lib/stratum-jobs-forum --slot-dir /var/lib/stratum-slots/forum --workspace-root /var/lib/stratum-workspaces/forum --dry-run"
if expect_rc "host prepare" 0 && [[ $(sed -n 1p "$LOG") == "$want" ]]; then
    pass "host prepare passes --tenant-home and no slot count"
else fail "host prepare passes --tenant-home and no slot count" "want: $want" "log: $(cat "$LOG")"; fi

reset
run_wrapper forum host undo --state-dir /var/lib/stratum-host-state/unified
if expect_rc "host option from the instance refused" 2 && [[ ! -s $LOG ]]; then
    pass "host refuses an option the instance file sets (--state-dir)"
else fail "host refuses an option the instance file sets (--state-dir)" "log: $(cat "$LOG")"; fi

reset; set_key "$INST/forum.env" STRATUM_TENANT_USER stratum-jobs; set_key "$INST/forum.env" STRATUM_SHARE_TENANT_DAEMON yes
set_key "$INST/unified.env" STRATUM_SHARE_TENANT_DAEMON yes
run_wrapper forum host undo --host --dry-run
if expect_rc "undo --host with a shared tenant daemon" 1 && expect_err_has "undo --host with a shared tenant daemon" "$INST/unified.env" && [[ ! -s $LOG ]]; then
    pass "host undo --host is refused while another instance shares the tenant user"
fi

# FT54: the loopback check cannot be skipped. The subcommand must come
# first, and the caller can supply no -f, -p, --env-file or --profile, which
# would change the files or project; run --publish only on 127.0.0.1.

guard_refuses() { # WRAPPER_ARGS...
    local name="guard refuses: ${*:3}"
    reset
    run_wrapper "$@"
    if expect_rc "$name" 2 && [[ ! -s $LOG ]]; then pass "$name"
    elif [[ $RC == 2 ]]; then fail "$name" "ran: $(cat "$LOG")"; fi
}
guard_refuses forum node --profile x up -d
guard_refuses forum node -f "$T/open.yml" up -d
guard_refuses forum node --dry-run up -d
guard_refuses forum node up -d --file "$T/open.yml"
guard_refuses forum node up -d --file="$T/open.yml"
guard_refuses forum node up -d -f "$T/open.yml"
guard_refuses forum node up -d -p other
guard_refuses forum node up -dp other
guard_refuses forum node up -d --project-name=other
guard_refuses forum node up -d --env-file "$T/other.env"
guard_refuses forum node up -d --profile x
guard_refuses forum node ps --project-directory /tmp
guard_refuses forum tenant up -d --profile x
guard_refuses forum node run -p 0.0.0.0:7999:7460 node
guard_refuses forum node run --publish=7999:7460 node
guard_refuses forum node run -dp 7999:7460 node
guard_refuses forum node run --some-new-option x node
guard_refuses forum node exec -Tx node stratum status

guard_allows() { # WRAPPER_ARGS... (the last compose call ends with these arguments)
    local name="guard allows: ${*:3}"
    reset
    run_wrapper "$@"
    if expect_rc "$name" 0 && [[ $(tail -n1 "$LOG") == *" --env-file $INST/forum.env ${*:3}" ]]; then pass "$name"
    elif [[ $RC == 0 ]]; then fail "$name" "log: $(cat "$LOG")"; fi
}
guard_allows forum node logs -f node
guard_allows forum node rm -f -s node
guard_allows forum node exec -T node stratum status --file x -p y
guard_allows forum node exec -it -e A=1 --user 0 node sh
guard_allows forum node run --rm -p 127.0.0.1:7999:7460 node stratum --profile z
guard_allows forum node cp node:/var/lib/stratum/state/bootstrap-token -
guard_allows forum node up -d --wait

# ---------------------------------------------------------------------------
# A passed-through command's exit status comes back unchanged, with no
# "unexpected failure" message (that is for the wrapper's own faults).

passthrough() { # NAME EXPECTED_RC WRAPPER_ARGS...
    local name=$1 want=$2
    shift 2
    reset
    STRATUM_TEST_EXIT=$want run_wrapper "$@"
    if expect_rc "$name" "$want"; then
        if [[ $ERR == *"unexpected failure"* ]]; then fail "$name" "stderr: $ERR"; else pass "$name"; fi
    fi
}
passthrough "node exec exiting 3 (stratum status on an unclaimed node) returns 3, silently" 3 forum node exec -T node stratum status
passthrough "node up whose compose fails returns compose's status" 1 forum node up -d
passthrough "tenant command exiting 17 returns 17" 17 forum tenant ps
passthrough "host command exiting 3 returns 3" 3 forum host check
reset
STRATUM_TEST_EXIT=3 "$WRAPPER" forum node exec -T node stratum status 2>"$T/err" | cat >/dev/null
rcs=("${PIPESTATUS[@]}")
if [[ ${rcs[0]} == 3 ]]; then pass "the status survives a pipe (PIPESTATUS[0] is 3)"
else fail "the status survives a pipe (PIPESTATUS[0] is 3)" "PIPESTATUS: ${rcs[*]}" "stderr: $(cat "$T/err")"; fi

# ---------------------------------------------------------------------------
# A node that predates the wrapper: STRATUM_HOST_PROJECT and
# STRATUM_TENANT_RELEASE_DIR describe it truthfully (the fixture's unified.env).

reset
run_wrapper unified host add-slots --dry-run
if expect_rc "adopted node: host add-slots" 0 && [[ $(sed -n 1p "$LOG") == "HOST add-slots "*"--project stratum --state-dir /var/lib/stratum-host-state/unified "* ]]; then
    pass "adopted node: host commands pass --project STRATUM_HOST_PROJECT, not the Compose project"
else fail "adopted node: host commands pass --project STRATUM_HOST_PROJECT, not the Compose project" "log: $(cat "$LOG")"; fi

reset
run_wrapper unified tenant up -d
if expect_rc "adopted node: tenant up" 0 &&
    [[ $(sed -n 2p "$LOG") == *" docker compose -p stratum-tenant -f $REL2/deploy/tenant-compose.yml -f $REL2/deploy/tenant-compose.workspace.yml -f $REL2/deploy/tenant-compose.defaults.yml --env-file $INST/unified.env up -d" ]]; then
    pass "adopted node: the tenant project and its overrides come from STRATUM_TENANT_RELEASE_DIR"
else fail "adopted node: the tenant project and its overrides come from STRATUM_TENANT_RELEASE_DIR" "log: $(cat "$LOG")"; fi

reset
run_wrapper unified node ps
if expect_rc "adopted node: node ps" 0 && log_has "docker compose -p stratum-unified -f $REL/deploy/compose.yml --env-file $INST/unified.env ps"; then
    pass "adopted node: the node project still runs from STRATUM_RELEASE_DIR"
else fail "adopted node: the node project still runs from STRATUM_RELEASE_DIR" "log: $(cat "$LOG")"; fi

reset; set_key "$INST/unified.env" STRATUM_RUNNER_BRIDGE /var/lib/stratum-bridges/stratum-unified/runner
refused_with "adopted node: the bridge rule follows the host project, not the Compose project" "where stratum-host.sh makes it"

reset; set_key "$INST/forum.env" STRATUM_HOST_PROJECT stratum
expect_clash "a shared host-script project is refused" "host-script project stratum"

reset; set_key "$INST/forum.env" STRATUM_PROJECT stratum
set_key "$INST/forum.env" STRATUM_RUNNER_BRIDGE /var/lib/stratum-bridges/stratum-x/runner
expect_clash "a Compose project equal to another node's host-script project is refused" "host-script project stratum"

reset; rm -f "$REL2/deploy/tenant-compose.yml"
refused_with "a tenant release without tenant-compose.yml is refused" "STRATUM_TENANT_RELEASE_DIR=$REL2 has no deploy/tenant-compose.yml"
cp "$DEPLOY/tenant-compose.yml" "$REL2/deploy/"

reset; set_key "$INST/unified.env" STRATUM_HOST_PROJECT ''
refused_with "an empty STRATUM_HOST_PROJECT is refused" "STRATUM_HOST_PROJECT is empty"

reset; set_key "$INST/unified.env" STRATUM_HOST_PROJECT Stratum
refused_with "an invalid STRATUM_HOST_PROJECT is refused" "STRATUM_HOST_PROJECT=Stratum is not a valid"

# ---------------------------------------------------------------------------
# FT54, the repository's side: the only published ports are the two
# loopback ones in compose.yml.

ports=$(grep -h -A3 '^[[:space:]]*ports:' "$DEPLOY"/*.yml | grep -E '^[[:space:]]*- ' || true)
want_ports=$'      - "127.0.0.1:${STRATUM_NODE_PORT:-7460}:7460"\n      - "127.0.0.1:${STRATUM_GATE_PORT:-7461}:7461"'
if [[ $ports == "$want_ports" ]]; then pass "FT54 deploy/*.yml publish exactly the two 127.0.0.1 ports"
else fail "FT54 deploy/*.yml publish exactly the two 127.0.0.1 ports" "found: $ports"; fi

# ---------------------------------------------------------------------------
# FT47 with the real Compose (opt-in; needs the plugin, not a daemon).

if [[ ${STRATUM_INSTANCE_TEST_COMPOSE:-0} == 1 ]]; then
    reset
    if docker compose -p stratum-forum -f "$DEPLOY/compose.yml" --env-file "$INST/forum.env" config -q >"$T/c.out" 2>&1; then
        pass "FT47 docker compose config resolves compose.yml with the example"
    else fail "FT47 docker compose config resolves compose.yml with the example" "$(cat "$T/c.out")"; fi
    if docker compose -p stratum-forum-tenant -f "$DEPLOY/tenant-compose.yml" -f "$DEPLOY/tenant-compose.workspace.yml" \
        -f "$DEPLOY/tenant-compose.defaults.yml" --env-file "$INST/forum.env" config -q >"$T/c.out" 2>&1; then
        pass "FT47 docker compose config resolves the tenant files with the example"
    else fail "FT47 docker compose config resolves the tenant files with the example" "$(cat "$T/c.out")"; fi
    STRATUM_TEST_REAL_CONFIG=1 run_wrapper forum node up -d
    if expect_rc "FT54 loopback check passes Compose's real output" 0 && log_has " up -d"; then
        pass "FT54 loopback check passes Compose's real output"
    fi
    printf 'services:\n  gate:\n    ports:\n      - "7471:7461"\n' >"$T/open.yml"
    set_key "$INST/forum.env" STRATUM_NODE_OVERRIDES "$T/open.yml"
    : >"$LOG"
    STRATUM_TEST_REAL_CONFIG=1 run_wrapper forum node up -d
    if expect_rc "FT54 an override publishing on every address is refused (real Compose)" 1 && ! log_has " up -d"; then
        pass "FT54 an override publishing on every address is refused (real Compose)"
    fi
else
    printf 'skip  FT47 docker compose config (set STRATUM_INSTANCE_TEST_COMPOSE=1)\n'
fi

printf '\n%d passed, %d failed\n' "$PASSED" "$FAILED"
((FAILED == 0))
