#!/bin/bash
# Tests for deploy/host/stratum-instance (docs/expectations/forum-tier-instance.md,
# FT47-FT54). Self-contained: no root, no Docker daemon, no real user. Stub
# `getent`, `runuser`, `ip` and `systemctl` go first on PATH, and a stub stratum-host.sh sits in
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
mkdir -p "$REL/deploy/host" "$REL2/deploy" "$INST" "$STUBS" "$T/home" "$T/units"
chmod 0755 "$INST"
cp "$DEPLOY"/*.yml "$REL/deploy/"
cp "$DEPLOY/host/stratum-egress-proxy@.service" "$REL/deploy/host/"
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
if [[ \$1 == group ]]; then [[ -e $T/egress-group ]] || exit 2; echo "stratum-egress:x:993:"; exit 0; fi
case "\$2" in
    stratum-node) echo "stratum-node:x:991:991::$T/home/node:/bin/bash" ;;
    stratum-jobs) echo "stratum-jobs:x:992:992::$T/home/jobs:/bin/bash" ;;
    stratum-jobs-forum) echo "stratum-jobs-forum:x:990:990::$T/home/jobs-forum:/bin/bash" ;;
    stratum-egress) [[ -e $T/egress-user ]] || exit 2; echo "stratum-egress:x:\${STRATUM_TEST_EGRESS_UID:-993}:993::/nonexistent:/usr/sbin/nologin" ;;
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
# `ip -o addr show` stand-in: documentation addresses only; counts its calls;
# STRATUM_TEST_IP_FAIL=1 makes it fail.
cat >"$STUBS/ip" <<'EOF'
#!/bin/bash
echo ip >>"$STRATUM_TEST_IPLOG"
[[ ${STRATUM_TEST_IP_FAIL:-0} != 1 ]] || exit 1
cat -- "$STRATUM_TEST_IPOUT"
EOF
# `systemctl` stand-in: records the call; is-enabled and is-active succeed
# unless STRATUM_TEST_NOT_ENABLED / STRATUM_TEST_NOT_ACTIVE is 1.
cat >"$STUBS/systemctl" <<'EOF'
#!/bin/bash
printf 'systemctl %s\n' "$*" >>"$STRATUM_TEST_SYSTEMCTL"
case $1 in
    is-enabled) [[ ${STRATUM_TEST_NOT_ENABLED:-0} != 1 ]] ;;
    is-active) [[ ${STRATUM_TEST_NOT_ACTIVE:-0} != 1 ]] ;;
    show) echo "${STRATUM_TEST_MAINPID:-4242}" ;;
    *) exit 0 ;;
esac
EOF
# `useradd` stand-in: records the call and makes the account exist for getent.
cat >"$STUBS/useradd" <<'EOF'
#!/bin/bash
printf 'useradd %s\n' "$*" >>"$STRATUM_TEST_USERADD"
: >"$STRATUM_TEST_EGRESS_USER_FILE"
EOF
# `stat` stand-in: /proc/<pid> reports $STRATUM_TEST_PROC_USER as the owner; anything else is the real stat.
cat >"$STUBS/stat" <<EOF
#!/bin/bash
if [[ \${!#} == /proc/* ]]; then echo "\${STRATUM_TEST_PROC_USER:-stratum-egress}"; exit 0; fi
exec $(command -v stat) "\$@"
EOF
chmod 0755 "$STUBS/stat" "$STUBS/useradd" "$STUBS/getent" "$STUBS/runuser" "$STUBS/ip" "$STUBS/systemctl"

export PATH="$STUBS:$PATH"
export STRATUM_INSTANCE_DIR=$INST
export STRATUM_TEST_LOG=$LOG
export STRATUM_TEST_CONFIG=$T/config.yaml
export STRATUM_TEST_IPOUT=$T/ip.out STRATUM_TEST_IPLOG=$T/ip.log STRATUM_TEST_SYSTEMCTL=$T/systemctl.log
export STRATUM_UNIT_DIR=$T/units
export STRATUM_TEST_USERADD=$T/useradd.log STRATUM_TEST_EGRESS_USER_FILE=$T/egress-user
ADDRS=192.0.2.10/32,198.51.100.1/32,2001:db8::10/128
write_ip() {
    cat >"$STRATUM_TEST_IPOUT" <<'EOF'
1: lo    inet 127.0.0.1/8 scope host lo\       valid_lft forever preferred_lft forever
2: eth0    inet 192.0.2.10/24 brd 192.0.2.255 scope global eth0\       valid_lft forever preferred_lft forever
2: eth0    inet6 2001:db8::10/64 scope global \       valid_lft forever preferred_lft forever
2: eth0    inet6 fe80::1/64 scope link \       valid_lft forever preferred_lft forever
3: docker0    inet 198.51.100.1/24 brd 198.51.100.255 scope global docker0\       valid_lft forever preferred_lft forever
EOF
}

# Compose's resolved configuration as `docker compose config` prints it.
config_with_host_ip() { # HOST_IP (empty: no host_ip line)
    {
        printf 'name: stratum-forum\nservices:\n  gate:\n    image: stratum-gate:test\n    ports:\n      - mode: ingress\n'
        [[ -z $1 ]] || printf '        host_ip: %s\n' "$1"
        printf '        target: 7461\n        published: "7471"\n        protocol: tcp\n    restart: unless-stopped\n'
        printf '  node:\n    command:\n      - serve\n      - --listen\n      - node-admin-listener:7460\n    networks:\n      node-edge:\n        aliases:\n          - node-admin-listener\n      node-pod: null\n    ports:\n      - mode: ingress\n        host_ip: 127.0.0.1\n        target: 7460\n        published: "7470"\n        protocol: tcp\n'
        printf '  pod:\n    networks:\n      node-pod: null\n'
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
    rm -f -- "${INST:?}"/* "$LOG" "$STRATUM_TEST_IPLOG" "$STRATUM_TEST_SYSTEMCTL" "${STRATUM_UNIT_DIR:?}"/*
    : >"$LOG"; : >"$STRATUM_TEST_IPLOG"; : >"$STRATUM_TEST_SYSTEMCTL"; : >"$STRATUM_TEST_USERADD"
    rm -f -- "$STRATUM_TEST_EGRESS_USER_FILE" "$T/egress-group"
    unset STRATUM_TEST_PROC_USER STRATUM_TEST_EGRESS_UID STRATUM_TEST_IP_FAIL STRATUM_TEST_NOT_ENABLED STRATUM_TEST_NOT_ACTIVE
    write_ip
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
want="RUNUSER -u stratum-node -- env -i HOME=$T/home/node USER=stratum-node LOGNAME=stratum-node PATH=$T/home/node/bin:/usr/local/bin:/usr/bin:/bin XDG_RUNTIME_DIR=/run/user/991 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/991/bus DOCKER_HOST=unix:///run/user/991/docker.sock STRATUM_EGRESS_HOST_ADDRESSES=$ADDRS docker compose -p stratum-forum -f $REL/deploy/compose.yml --env-file $INST/forum.env"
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

# Issue 123: a resolved node that does not bind its administrator listener
# through the alias is refused when it is the node service being started (a
# definite exposure or a certain start failure), warned about otherwise, and
# never checked against a release that has no alias of its own.
admin_config() { # NODE-SECTIONS-YAML [EXTRA-SERVICES-YAML]
    {
        printf 'name: stratum-forum\nservices:\n  node:\n%b' "$1"
        printf '    ports:\n      - mode: ingress\n        host_ip: 127.0.0.1\n        target: 7460\n        published: "7470"\n        protocol: tcp\n'
        printf '  pod:\n    networks:\n      node-pod: null\n%b' "${2:-}"
        printf 'networks:\n  node-edge:\n    name: stratum-forum_node-edge\n'
    } >"$STRATUM_TEST_CONFIG"
}
good_cmd='    command:\n      - serve\n      - --listen\n      - node-admin-listener:7460\n'
good_nets='    networks:\n      node-edge:\n        aliases:\n          - node-admin-listener\n      node-pod: null\n'
alias_on() { # NETWORK...: a networks section with the alias on each
    local n out='    networks:\n'
    for n in "$@"; do out+="      $n:\n        aliases:\n          - node-admin-listener\n"; done
    printf '%s' "$out"
}
# label|node sections|extra services|expected: ok, WARN text or REFUSE text
for case in \
    "ok|$good_cmd$good_nets||ok" \
    "all|    command:\n      - serve\n      - --listen\n      - 0.0.0.0:7460\n$good_nets||REFUSE every network" \
    "ipv6 all|    command:\n      - --listen=[::]:7460\n$good_nets||REFUSE every network" \
    "long ipv6 all|    command:\n      - --listen\n      - '[0:0:0:0:0:0:0:0]:7460'\n$good_nets||REFUSE every network" \
    "no command|$good_nets||REFUSE image default" \
    "entrypoint|    entrypoint:\n      - stratumd\n      - --listen\n      - 0.0.0.0:7460\n$good_nets||REFUSE every network" \
    "command without listen|    command:\n      - serve\n$good_nets||WARN has no --listen" \
    "port|    command:\n      - --listen\n      - node-admin-listener:9999\n$good_nets||WARN not node-admin-listener:7460" \
    "another name|    command:\n      - --listen\n      - edge.example:7460\n$good_nets||WARN not node-admin-listener:7460" \
    "two|$good_cmd$(alias_on node-edge federation)||WARN on 2 networks" \
    "none|$good_cmd    networks:\n      node-edge: null\n||REFUSE on no network" \
    "pod|$good_cmd$(alias_on node-pod)||REFUSE shared with pod" \
    "shared custom|$good_cmd$(alias_on shared)|  gate:\n    networks:\n      shared: null\n|REFUSE shared with gate" \
    "federation left on node-edge|$good_cmd$(alias_on node-edge)    networks:\n      federation: null\n||WARN federation"; do
    IFS="|" read -r label cmd extra want <<<"$case"
    kind=${want%% *}; text=${want#* }
    reset; admin_config "$cmd" "$extra"
    if [[ $label == "federation left on node-edge" ]]; then
        admin_config "$good_cmd$(alias_on node-edge)      federation: null\n"
    fi
    run_wrapper forum node up -d
    name="I123 wrapper: node listener case '$label'"
    case $kind in
        ok) if expect_rc "$name" 0 && [[ $ERR != *WARNING* && $ERR != *REFUSED* ]] && log_has " up -d"; then pass "$name is silent"; else fail "$name is silent" "stderr: $ERR"; fi ;;
        WARN) if expect_rc "$name" 0 && expect_err_has "$name" "WARNING" "$text" && log_has " up -d"; then pass "$name warns and still starts"; fi ;;
        REFUSE) if expect_rc "$name" 1 && expect_err_has "$name" "REFUSED" "$text" "nothing was started" && ! log_has " up -d"; then pass "$name is refused before up"; fi ;;
    esac
done

# The escape key, the other subcommands and an older release.
all_cmd='    command:\n      - serve\n      - --listen\n      - 0.0.0.0:7460\n'
reset; admin_config "$all_cmd$good_nets"; set_key "$INST/forum.env" STRATUM_ALLOW_ADMIN_LISTEN 1
run_wrapper forum node up -d
if expect_rc "I123 escape key" 0 && expect_err_has "I123 escape key" "WARNING" "every network" && log_has " up -d"; then
    pass "I123 wrapper: STRATUM_ALLOW_ADMIN_LISTEN=1 turns the refusal into a warning"; fi
for args in "up -d gate" "run --rm restore" "ps"; do
    reset; admin_config "$all_cmd$good_nets"
    # shellcheck disable=SC2086
    run_wrapper forum node $args
    if expect_rc "I123 not the node: $args" 0 && [[ $ERR != *REFUSED* ]]; then pass "I123 wrapper: '$args' does not start the node service, so it is not refused"
    else fail "I123 wrapper: '$args' does not start the node service, so it is not refused" "stderr: $ERR"; fi
done
for args in "up -d node" "restart" "create" "start node"; do
    reset; admin_config "$all_cmd$good_nets"
    # shellcheck disable=SC2086
    run_wrapper forum node $args
    if expect_rc "I123 the node: $args" 1 && expect_err_has "I123 the node: $args" "REFUSED"; then pass "I123 wrapper: '$args' starts the node service, so it is refused"; fi
done
reset; admin_config "$all_cmd$good_nets"; cp "$REL/deploy/compose.yml" "$T/compose.keep"; grep -v 'node-admin-listener' "$T/compose.keep" >"$REL/deploy/compose.yml"
run_wrapper forum node up -d
if expect_rc "I123 older release" 0 && [[ -z $ERR ]] && log_has " up -d"; then pass "I123 wrapper: a release without the alias is not checked (rollback still starts)"
else fail "I123 wrapper: a release without the alias is not checked (rollback still starts)" "stderr: $ERR"; fi
cp "$T/compose.keep" "$REL/deploy/compose.yml"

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
guard_allows forum node restart node
guard_allows forum node run --rm -T signer-recipients recipients --keys /keys show
guard_allows forum node run --rm -T signer-recipients recipients --keys /keys set age1pq1abc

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
# STRATUM_EGRESS_HOST_ADDRESSES: the node project is started with the host's
# own global-scope addresses unless the instance file decides.

ip_calls() { wc -l <"$STRATUM_TEST_IPLOG"; }

reset
run_wrapper forum node up -d
if expect_rc "host_addresses_computed_and_exported" 0 && [[ $(grep -c "STRATUM_EGRESS_HOST_ADDRESSES=$ADDRS docker compose" "$LOG") == 2 ]]; then
    pass "host_addresses_computed_and_exported: IPv4 as /32, IPv6 as /128, loopback and link-local left out, on the config check and on up"
else fail "host_addresses_computed_and_exported" "log: $(cat "$LOG")"; fi

reset
run_wrapper forum node ps
if expect_rc "node ps" 0 && ! log_has STRATUM_EGRESS_HOST_ADDRESSES && [[ $(ip_calls) == 0 ]]; then
    pass "a node command that starts nothing does not read the host's addresses"
else fail "a node command that starts nothing does not read the host's addresses" "log: $(cat "$LOG")"; fi

reset
run_wrapper forum tenant up -d
if expect_rc "tenant up" 0 && ! log_has STRATUM_EGRESS_HOST_ADDRESSES && [[ $(ip_calls) == 0 ]]; then
    pass "the tenant project is not given the host addresses"
else fail "the tenant project is not given the host addresses" "log: $(cat "$LOG")"; fi

reset; set_key "$INST/forum.env" STRATUM_EGRESS_HOST_ADDRESSES 203.0.113.9/32,2001:db8::9/128
run_wrapper forum node up -d
if expect_rc "instance file sets the addresses" 0 && ! log_has STRATUM_EGRESS_HOST_ADDRESSES= && [[ $(ip_calls) == 0 ]]; then
    pass "an instance file that sets STRATUM_EGRESS_HOST_ADDRESSES is not overridden and the host is not read"
else fail "an instance file that sets STRATUM_EGRESS_HOST_ADDRESSES is not overridden and the host is not read" "log: $(cat "$LOG")"; fi

reset; set_key "$INST/forum.env" STRATUM_EGRESS_HOST_ADDRESSES ''
run_wrapper forum node up -d
if expect_rc "instance file sets the addresses empty" 0 && ! log_has STRATUM_EGRESS_HOST_ADDRESSES= && [[ $(ip_calls) == 0 ]]; then
    pass "an empty STRATUM_EGRESS_HOST_ADDRESSES line is the operator's decision, not computed over"
else fail "an empty STRATUM_EGRESS_HOST_ADDRESSES line is the operator's decision, not computed over" "log: $(cat "$LOG")"; fi

reset
STRATUM_TEST_IP_FAIL=1 run_wrapper forum node up -d
if expect_rc "ip fails" 2 && expect_err_has "ip fails" "cannot read the host's global-scope addresses" "set STRATUM_EGRESS_HOST_ADDRESSES" && [[ ! -s $LOG ]]; then
    pass "when the host's addresses cannot be read the node is not started"
else fail "when the host's addresses cannot be read the node is not started" "log: $(cat "$LOG")"; fi

reset; printf '1: lo    inet 127.0.0.1/8 scope host lo\\\n' >"$STRATUM_TEST_IPOUT"
run_wrapper forum node up -d
if expect_rc "no global address" 2 && [[ ! -s $LOG ]]; then pass "a host with no global-scope address does not start the node on an empty list"
else fail "a host with no global-scope address does not start the node on an empty list" "log: $(cat "$LOG")"; fi

reset; set_key "$INST/forum.env" STRATUM_EGRESS_HOST_ADDRESSES 192.0.2.1
refused_with "an address without its prefix length is refused" "must be comma-separated canonical CIDRs"

# The wrapper accepts what stratum_node_core::parse_host_addresses accepts:
# canonical text, a prefix within the family's width, no bit set below it.
for bad in 192.0.2.7/24 192.0.2.7/33 192.0.2.07/32 2001:DB8::7/128 2001:db8:0:0:0:0:0:7/128 2001:db8::7/129 2001:db8::7/32 ::ffff:c000:201/128 1:0:0:2:0:0:0:3/128; do
    reset; set_key "$INST/forum.env" STRATUM_EGRESS_HOST_ADDRESSES "$bad"
    refused_with "a host address the node would refuse is refused here: $bad" "must be comma-separated canonical CIDRs"
done
for good in 192.0.2.0/24 '2001:db8::7/128,192.0.2.7/32,' 2001:db8::/32 ::ffff:192.0.2.1/128 1:0:0:2::3/128; do
    reset; set_key "$INST/forum.env" STRATUM_EGRESS_HOST_ADDRESSES "$good"
    run_wrapper forum node ps
    if expect_rc "accepted host address $good" 0; then pass "a host address the node accepts is accepted here: $good"
    else fail "a host address the node accepts is accepted here: $good" "log: $(cat "$LOG")"; fi
done

# ---------------------------------------------------------------------------
# The per-slot roots, the memory directory and the new host commands.

set_roots() {
    set_key "$INST/forum.env" STRATUM_WORKSPACE_AUTH_ROOT /var/lib/stratum-auth/forum
    set_key "$INST/forum.env" STRATUM_WORKSPACE_CACHE_ROOT /var/lib/stratum-cache/forum
    set_key "$INST/forum.env" STRATUM_WORKSPACE_MEMBER_SKILLS_ROOT /var/lib/stratum-skills/forum
    set_key "$INST/forum.env" STRATUM_WORKSPACE_MEMORY_DIR /var/lib/stratum-memory/forum
    set_key "$INST/forum.env" STRATUM_WORKSPACE_GATEWAY_DIR /var/lib/stratum-gateway/forum
    set_key "$INST/forum.env" STRATUM_NODE_DOCKER_SOCKET /run/user/991/docker.sock
}
BASE="--tenant-user stratum-jobs-forum --node-user stratum-node --bridge-parent /var/lib/stratum-bridges --project stratum-forum --state-dir /var/lib/stratum-host-state/forum"
SLOTS_OPTS="--slot-dir /var/lib/stratum-slots/forum --workspace-root /var/lib/stratum-workspaces/forum"
ROOTS_OPTS="--auth-root /var/lib/stratum-auth/forum --cache-root /var/lib/stratum-cache/forum --member-skills-root /var/lib/stratum-skills/forum"

host_line_is() { # NAME WANT WRAPPER_ARGS...
    local name=$1 want=$2
    shift 2
    run_wrapper "$@"
    if expect_rc "$name" 0 && [[ $(sed -n 1p "$LOG") == "$want" ]]; then pass "$name"
    else fail "$name" "want: $want" "log: $(cat "$LOG")"; fi
}

reset; set_roots
host_line_is "add_slots passes the three per-slot roots" "HOST add-slots $BASE $SLOTS_OPTS --slots 2 --usable-size 10GiB $ROOTS_OPTS --dry-run" forum host add-slots --dry-run
reset; set_roots
host_line_is "check passes the per-slot roots and the memory and gateway directories" "HOST check $BASE $SLOTS_OPTS --slots 2 --usable-size 10GiB $ROOTS_OPTS --memory-dir /var/lib/stratum-memory/forum --gateway-dir /var/lib/stratum-gateway/forum" forum host check
reset; set_roots
host_line_is "remove-slots passes the roots and the slot, not a slot count" "HOST remove-slots $BASE $SLOTS_OPTS $ROOTS_OPTS --slot slot1" forum host remove-slots --slot slot1
reset; set_roots
host_line_is "undo passes the roots and the node daemon's socket" "HOST undo $BASE $SLOTS_OPTS $ROOTS_OPTS --node-socket /run/user/991/docker.sock --with-bridges" forum host undo --with-bridges
reset; set_roots
HEX=$(printf 'c%.0s' {1..64})
host_line_is "member-dirs passes the memory and gateway directories, not the roots" "HOST member-dirs $BASE $SLOTS_OPTS --memory-dir /var/lib/stratum-memory/forum --gateway-dir /var/lib/stratum-gateway/forum --member $HEX --memory-user stratum-memory" forum host member-dirs --member "$HEX" --memory-user stratum-memory
reset; set_roots
host_line_is "prepare passes none of them" "HOST prepare $BASE --tenant-home /var/lib/stratum-jobs-forum $SLOTS_OPTS" forum host prepare
reset; set_roots
host_line_is "host-addresses is a host command" "HOST host-addresses $BASE $SLOTS_OPTS" forum host host-addresses

reset; set_roots
for opt in --auth-root --cache-root --member-skills-root --memory-dir --gateway-dir --node-socket; do
    : >"$LOG"
    run_wrapper forum host check "$opt" /x
    if expect_rc "host refuses $opt" 2 && [[ ! -s $LOG ]]; then pass "host refuses $opt (the instance file sets it)"
    else fail "host refuses $opt (the instance file sets it)" "log: $(cat "$LOG")"; fi
done

reset; set_roots
STRATUM_WORKSPACE_AUTH_ROOT=/evil STRATUM_WORKSPACE_MEMORY_DIR=/evil STRATUM_NODE_DOCKER_SOCKET=/evil run_wrapper unified host check
if expect_rc "caller's roots" 0 && ! grep -q '^ENV STRATUM_WORKSPACE_\(AUTH_ROOT\|MEMORY_DIR\)=\|^ENV STRATUM_NODE_DOCKER_SOCKET=' "$LOG" && ! log_has /evil; then
    pass "the caller's STRATUM_WORKSPACE_* and node-socket variables do not reach stratum-host.sh"
else fail "the caller's STRATUM_WORKSPACE_* and node-socket variables do not reach stratum-host.sh" "log: $(cat "$LOG")"; fi

reset; set_key "$INST/forum.env" STRATUM_WORKSPACE_AUTH_ROOT /var/lib/stratum-auth; set_key "$INST/unified.env" STRATUM_WORKSPACE_AUTH_ROOT /var/lib/stratum-auth
expect_clash "a shared auth root is refused" "/var/lib/stratum-auth"
reset; set_key "$INST/forum.env" STRATUM_WORKSPACE_CACHE_ROOT /var/lib/stratum-cache; set_key "$INST/unified.env" STRATUM_WORKSPACE_MEMBER_SKILLS_ROOT /var/lib/stratum-cache/inner
expect_clash "a per-slot root inside another node's is refused" "lie one inside the other"
reset; set_key "$INST/forum.env" STRATUM_WORKSPACE_MEMORY_DIR /var/lib/stratum-memory/../x
refused_with "a non-canonical memory directory is refused" "absolute and canonical"

# ---------------------------------------------------------------------------
# The egress proxy's unit.

UNIT=$REL/deploy/host/stratum-egress-proxy@.service
EGRESS_SOCK=/var/lib/stratum-egress-forum/egress.sock

reset; set_key "$INST/forum.env" STRATUM_WORKSPACE_EGRESS_SOCKET "$EGRESS_SOCK"
run_wrapper forum egress install --dry-run
if expect_rc "egress_unit_install_dry_run" 0 && [[ $OUT == *"would install $UNIT as $T/units/stratum-egress-proxy@.service"* ]] &&
    [[ $OUT == *"would run: systemctl daemon-reload"* && $OUT == *"would run: systemctl enable --now stratum-egress-proxy@forum"* ]] &&
    [[ $OUT == *"would run: useradd --system --user-group --no-create-home"*"-- stratum-egress"* ]] && [[ ! -s $STRATUM_TEST_USERADD ]] &&
    [[ ! -e $T/units/stratum-egress-proxy@.service && ! -s $STRATUM_TEST_SYSTEMCTL ]]; then
    pass "egress_unit_install_dry_run: says what it would do and does none of it"
else fail "egress_unit_install_dry_run" "out: $OUT" "err: $ERR" "systemctl: $(cat "$STRATUM_TEST_SYSTEMCTL")"; fi

run_wrapper forum egress install
if expect_rc "egress install" 0 && [[ $(sha256sum <"$UNIT") == "$(sha256sum <"$T/units/stratum-egress-proxy@.service")" ]] &&
    [[ $(cat "$STRATUM_TEST_SYSTEMCTL") == $'systemctl daemon-reload\nsystemctl enable --now stratum-egress-proxy@forum' ]] &&
    [[ $OUT == *"created the system user stratum-egress"* && $(wc -l <"$STRATUM_TEST_USERADD") == 1 ]] &&
    grep -q -- '^useradd --system --user-group --no-create-home --home-dir /nonexistent --shell .* -- stratum-egress$' "$STRATUM_TEST_USERADD"; then
    pass "egress install copies the unit, reloads systemd and enables stratum-egress-proxy@forum"
else fail "egress install copies the unit, reloads systemd and enables stratum-egress-proxy@forum" "out: $OUT" "err: $ERR" "systemctl: $(cat "$STRATUM_TEST_SYSTEMCTL")"; fi

: >"$STRATUM_TEST_SYSTEMCTL"
run_wrapper forum egress install
if expect_rc "egress install again" 0 && [[ $OUT == *"already installed"* ]] && [[ $(wc -l <"$STRATUM_TEST_USERADD") == 1 ]]; then pass "a second egress install finds the unit installed and still enables it"
else fail "a second egress install finds the unit installed and still enables it" "out: $OUT" "err: $ERR"; fi

run_wrapper forum egress check
if expect_rc "egress check" 0 && [[ $OUT == *"PASS  egress socket"* && $OUT == *"PASS  egress unit"* && $OUT == *"is enabled"* && $OUT == *"is running"* && $OUT == *"PASS  egress user: stratum-egress exists"* ]]; then
    pass "egress check passes for the installed unit and the matching socket"
else fail "egress check passes for the installed unit and the matching socket" "out: $OUT" "err: $ERR"; fi

STRATUM_TEST_NOT_ACTIVE=1 run_wrapper forum egress check
if expect_rc "egress check, not running" 1 && [[ $OUT == *"FAIL  egress service: stratum-egress-proxy@forum is not running"* ]]; then pass "egress check fails while the service is not running"
else fail "egress check fails while the service is not running" "out: $OUT"; fi

set_key "$INST/forum.env" STRATUM_WORKSPACE_EGRESS_SOCKET /run/elsewhere/egress.sock
run_wrapper forum egress check
if expect_rc "egress check, wrong socket" 1 && [[ $OUT == *"FAIL  egress socket: STRATUM_WORKSPACE_EGRESS_SOCKET is /run/elsewhere/egress.sock, the unit serves $EGRESS_SOCK"* ]]; then
    pass "egress check fails when the instance's socket is not the one the unit serves"
else fail "egress check fails when the instance's socket is not the one the unit serves" "out: $OUT"; fi

rm -f -- "$T/units/stratum-egress-proxy@.service"; set_key "$INST/forum.env" STRATUM_WORKSPACE_EGRESS_SOCKET "$EGRESS_SOCK"
run_wrapper forum egress check
if expect_rc "egress check, unit missing" 1 && [[ $OUT == *"FAIL  egress unit"* ]]; then pass "egress check fails when the unit is not installed"
else fail "egress check fails when the unit is not installed" "out: $OUT"; fi

reset; set_key "$INST/forum.env" STRATUM_WORKSPACE_EGRESS_SOCKET /run/elsewhere/egress.sock
run_wrapper forum egress install
if expect_rc "egress install, wrong socket" 2 && expect_err_has "egress install, wrong socket" "$EGRESS_SOCK" && [[ ! -e $T/units/stratum-egress-proxy@.service && ! -s $STRATUM_TEST_SYSTEMCTL ]]; then
    pass "egress install refuses an instance whose socket is not the one the unit serves"
else fail "egress install refuses an instance whose socket is not the one the unit serves" "err: $ERR"; fi

reset; set_key "$INST/forum.env" STRATUM_WORKSPACE_EGRESS_SOCKET "$EGRESS_SOCK"
printf '# written by hand\n' >"$T/units/stratum-egress-proxy@.service"
run_wrapper forum egress install
if expect_rc "egress install over a foreign unit" 2 && expect_err_has "egress install over a foreign unit" "was not made by this script" &&
    [[ $(cat "$T/units/stratum-egress-proxy@.service") == '# written by hand' && ! -s $STRATUM_TEST_SYSTEMCTL ]]; then
    pass "egress install does not replace a unit it did not make"
else fail "egress install does not replace a unit it did not make" "err: $ERR"; fi

printf '%s\n[Service]\nExecStart=/old\n' "$(head -n1 "$UNIT")" >"$T/units/stratum-egress-proxy@.service"
run_wrapper forum egress install
if expect_rc "egress install over an older copy" 0 && [[ $OUT == *"replacing"* ]] && [[ $(sha256sum <"$UNIT") == "$(sha256sum <"$T/units/stratum-egress-proxy@.service")" ]]; then
    pass "egress install replaces an older copy of its own unit"
else fail "egress install replaces an older copy of its own unit" "out: $OUT" "err: $ERR"; fi

reset
run_wrapper forum egress install
expect_rc "egress install without the socket setting" 2 && expect_err_has "egress install without the socket setting" "STRATUM_WORKSPACE_EGRESS_SOCKET" && pass "egress install needs the instance's socket setting"

# The account: an existing one is used as it is, uid 0 is refused, a missing one
# fails the check.
reset; set_key "$INST/forum.env" STRATUM_WORKSPACE_EGRESS_SOCKET "$EGRESS_SOCK"; : >"$STRATUM_TEST_EGRESS_USER_FILE"
run_wrapper forum egress install
if expect_rc "egress install with the user present" 0 && [[ ! -s $STRATUM_TEST_USERADD && $OUT != *"created the system user"* ]]; then pass "egress install leaves an existing stratum-egress account alone"
else fail "egress install leaves an existing stratum-egress account alone" "out: $OUT" "err: $ERR"; fi

reset; set_key "$INST/forum.env" STRATUM_WORKSPACE_EGRESS_SOCKET "$EGRESS_SOCK"; : >"$STRATUM_TEST_EGRESS_USER_FILE"
STRATUM_TEST_EGRESS_UID=0 run_wrapper forum egress install
if expect_rc "egress install, user is uid 0" 2 && expect_err_has "egress install, user is uid 0" "must not run as root" && [[ ! -e $T/units/stratum-egress-proxy@.service && ! -s $STRATUM_TEST_SYSTEMCTL ]]; then
    pass "egress install refuses a stratum-egress account that is uid 0"
else fail "egress install refuses a stratum-egress account that is uid 0" "err: $ERR"; fi

reset; set_key "$INST/forum.env" STRATUM_WORKSPACE_EGRESS_SOCKET "$EGRESS_SOCK"
run_wrapper forum egress install
rm -f -- "$STRATUM_TEST_EGRESS_USER_FILE"
run_wrapper forum egress check
if expect_rc "egress check, user missing" 1 && [[ $OUT == *"FAIL  egress user: stratum-egress does not exist"* ]]; then pass "egress check fails when the stratum-egress account is missing"
else fail "egress check fails when the stratum-egress account is missing" "out: $OUT"; fi

# The process: a running proxy that still has the old account fails the check
# even when the unit file on disk is the release's.
reset; set_key "$INST/forum.env" STRATUM_WORKSPACE_EGRESS_SOCKET "$EGRESS_SOCK"
run_wrapper forum egress install
STRATUM_TEST_PROC_USER=nobody run_wrapper forum egress check
if expect_rc "egress check, process runs as nobody" 1 && [[ $OUT == *"FAIL  egress process: stratum-egress-proxy@forum runs as nobody, not stratum-egress"* ]]; then
    pass "egress check fails when the running proxy is not the stratum-egress user"
else fail "egress check fails when the running proxy is not the stratum-egress user" "out: $OUT"; fi

# A group named stratum-egress without the account: it is reused, not duplicated.
reset; set_key "$INST/forum.env" STRATUM_WORKSPACE_EGRESS_SOCKET "$EGRESS_SOCK"; : >"$T/egress-group"
run_wrapper forum egress install --dry-run
dry_ok=0; [[ $OUT == *"would run: useradd --system -g stratum-egress --no-create-home"* ]] && dry_ok=1
run_wrapper forum egress install
if expect_rc "egress install, group exists" 0 && ((dry_ok)) && grep -q -- '^useradd --system -g stratum-egress --no-create-home' "$STRATUM_TEST_USERADD" && ! grep -q -- '--user-group' "$STRATUM_TEST_USERADD"; then
    pass "egress install reuses an existing stratum-egress group instead of --user-group"
else fail "egress install reuses an existing stratum-egress group instead of --user-group" "out: $OUT" "err: $ERR" "useradd: $(cat "$STRATUM_TEST_USERADD")"; fi
rm -f -- "$T/egress-group"

# The unit itself: a fixed user (a dynamic user's state directory is under the
# root-only /var/lib/private), the socket where the template says, and the
# allowlist only when its environment file names one.
unit_ok=1
for want in 'User=stratum-egress' 'StateDirectory=stratum-egress-%i' 'StateDirectoryMode=0755' 'EnvironmentFile=-/etc/stratum/egress-%i.env' \
    'ExecStart=/usr/local/bin/stratum-egress-proxy --socket /var/lib/stratum-egress-%i/egress.sock --mode 666 $STRATUM_EGRESS_PROXY_ARGS' \
    'NoNewPrivileges=yes' 'ProtectSystem=strict' 'CapabilityBoundingSet=' 'WantedBy=multi-user.target'; do
    grep -qxF -- "$want" "$UNIT" || { unit_ok=0; printf '      unit lacks: %s\n' "$want"; }
done
if grep -q '^User=nobody' "$UNIT"; then unit_ok=0; printf '      unit runs as the shared nobody account\n'; fi
if grep -q '^DynamicUser' "$UNIT"; then unit_ok=0; printf '      unit uses DynamicUser\n'; fi
if [[ $unit_ok == 1 ]]; then pass "the egress unit serves the template socket as a fixed user with hardening"; else fail "the egress unit serves the template socket as a fixed user with hardening"; fi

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
    # The pods-only overlay (GD20), resolved by the real Compose, which also
    # proves the installed version understands its `!override` tags: the
    # project has node, signer, gate and pod and nothing of the work plane.
    reset
    pods=(docker compose -p stratum-forum -f "$DEPLOY/compose.yml" -f "$DEPLOY/compose.pods-only.yml" --env-file "$INST/forum.env")
    if "${pods[@]}" config --services >"$T/c.out" 2>"$T/c.err" && [[ $(sort "$T/c.out" | paste -sd ' ' -) == "gate node pod signer" ]]; then
        pass "GD20 the pods-only overlay leaves node, signer, gate and pod and no proxy"
    else fail "GD20 the pods-only overlay leaves node, signer, gate and pod and no proxy" "$(cat "$T/c.out" "$T/c.err")"; fi
    if "${pods[@]}" config >"$T/c.out" 2>"$T/c.err" &&
        ! grep -qE -- '--runner-socket|--proxy-socket-dir|--proxy-listen|/run/runner|/run/proxy|gate-proxy-listener' "$T/c.out"; then
        pass "GD20 the resolved pods-only project has no work flag, work mount or proxy network"
    else fail "GD20 the resolved pods-only project has no work flag, work mount or proxy network" "$(cat "$T/c.err"; grep -nE -- '--runner-socket|--proxy-socket-dir|--proxy-listen|/run/runner|/run/proxy|gate-proxy-listener' "$T/c.out")"; fi
    # The resolved configuration as JSON, which the guided flow parses (S5):
    # the format is accepted, and the work plane's pieces are where it looks.
    if "${pods[@]}" config --format json >"$T/c.json" 2>"$T/c.err" && grep -q '"services"' "$T/c.json" &&
        ! grep -qE -- '"--runner-socket"|"--proxy-socket-dir"|"--proxy-listen"|STRATUM_EGRESS_SOCKET_DIR' "$T/c.json"; then
        pass "GD20 config --format json resolves the pods-only project without the work plane"
    else fail "GD20 config --format json resolves the pods-only project without the work plane" "$(cat "$T/c.err")"; fi
    # The argv the flow's version read expands to (S5 runs it as the node
    # account): Compose answers `version --short` with the project flags first,
    # and the answer reads the overlay's tags.
    if "${pods[@]}" version --short >"$T/c.out" 2>"$T/c.err" && ver=$(tr -d 'v\n' <"$T/c.out") &&
        [[ $ver =~ ^([0-9]+)\.([0-9]+)\.([0-9]+) ]] &&
        (( BASH_REMATCH[1] > 2 || (BASH_REMATCH[1] == 2 && (BASH_REMATCH[2] > 24 || (BASH_REMATCH[2] == 24 && BASH_REMATCH[3] >= 4))) )); then
        pass "GD20 docker compose version --short answers with the project flags first (2.24.4 or later)"
    else fail "GD20 docker compose version --short answers with the project flags first (2.24.4 or later)" "$(cat "$T/c.out" "$T/c.err")"; fi
    # Why preflight refuses these two overlays with pods-only: what the real
    # Compose resolves for each order, which S5's check would also catch.
    export STRATUM_FEDERATION_CA_FILE=/etc/ssl/stratum-test-ca.pem STRATUM_EGRESS_BRIDGE=/srv/bridge/stratum-forum/egress
    both=(docker compose -p stratum-forum -f "$DEPLOY/compose.yml")
    if "${both[@]}" -f "$DEPLOY/compose.pods-only.yml" -f "$DEPLOY/compose.federation.yml" --env-file "$INST/forum.env" config --format json >"$T/c.json" 2>"$T/c.err" &&
        grep -q '"--runner-socket"' "$T/c.json"; then
        pass "GD20 federation after pods-only brings the work flags back (refused with pods-only)"
    else fail "GD20 federation after pods-only brings the work flags back (refused with pods-only)" "$(cat "$T/c.err")"; fi
    if "${both[@]}" -f "$DEPLOY/compose.federation.yml" -f "$DEPLOY/compose.pods-only.yml" --env-file "$INST/forum.env" config --format json >"$T/c.json" 2>"$T/c.err" &&
        ! grep -q -- '--federation-ca-file' "$T/c.json"; then
        pass "GD20 federation before pods-only loses the federation flag (refused with pods-only)"
    else fail "GD20 federation before pods-only loses the federation flag (refused with pods-only)" "$(cat "$T/c.err")"; fi
    if "${both[@]}" -f "$DEPLOY/compose.pods-only.yml" -f "$DEPLOY/compose.egress.yml" --env-file "$INST/forum.env" config --format json >"$T/c.json" 2>"$T/c.err" &&
        grep -q 'STRATUM_EGRESS_SOCKET_DIR' "$T/c.json" && grep -q '"egress-jobs"' "$T/c.json"; then
        pass "GD20 egress with pods-only sets the egress directory and adds the egress service (refused with pods-only)"
    else fail "GD20 egress with pods-only sets the egress directory and adds the egress service (refused with pods-only)" "$(cat "$T/c.err")"; fi
    # Issue 123: the node's administrator listener is bound through an alias
    # on one network. Where the alias lands is what Compose's merge decides,
    # so it is read from the real resolved configuration: on node-edge for
    # the base file and for pods-only, on federation alone (not on node-edge
    # as well) with the federation overlay, whose `networks: !override` is
    # what keeps the base file's entry from being merged in.
    alias_networks() {
        awk '
            /^[^ ]/ { svc = ""; innet = 0 }
            /^  [A-Za-z0-9_-]+:$/ { svc = $1; innet = 0 }
            svc == "node:" && /^    networks:$/ { innet = 1; next }
            svc == "node:" && innet && /^    [A-Za-z]/ { innet = 0 }
            svc == "node:" && innet && /^      [A-Za-z0-9_-]+:/ { net = $1; sub(/:$/, "", net) }
            svc == "node:" && innet && /- node-admin-listener$/ { print net }
        ' "$1" | paste -sd ' ' -
    }
    # The value after --listen in the merged node command, not a match
    # anywhere in the file.
    node_listen() {
        awk '
            /^  [^ ]/ { svc = $1; sect = ""; next }
            svc == "node:" && /^    [^ ]/ { sect = $1; next }
            svc == "node:" && sect == "command:" && /^      - / {
                v = substr($0, 9); gsub(/["\047]/, "", v)
                if (want) { print v; want = 0 } else if (v == "--listen") want = 1
            }
        ' "$1" | paste -sd ' ' -
    }
    admin=(docker compose -p stratum-forum -f "$DEPLOY/compose.yml")
    for case in "base::node-edge" "pods-only:compose.pods-only.yml:node-edge" "federation:compose.federation.yml:federation" "federation+egress:compose.federation.yml,compose.egress.yml:federation"; do
        IFS=: read -r label overlays want <<<"$case"
        files=("${admin[@]}")
        IFS=, read -ra ov <<<"$overlays"
        for o in "${ov[@]}"; do [[ -z $o ]] || files+=(-f "$DEPLOY/$o"); done
        if "${files[@]}" --env-file "$INST/forum.env" config >"$T/c.out" 2>"$T/c.err" &&
            [[ $(alias_networks "$T/c.out") == "$want" ]] &&
            [[ $(node_listen "$T/c.out") == "node-admin-listener:7460" ]]; then
            pass "I123 $label: --listen is node-admin-listener:7460 and the alias is on $want only"
        else fail "I123 $label: --listen is node-admin-listener:7460 and the alias is on $want only" "$(cat "$T/c.err"; echo "listen: $(node_listen "$T/c.out")"; echo "alias on: $(alias_networks "$T/c.out")")"; fi
    done
    # The documented post-upgrade read: the node service alone, so that the
    # gate's and the pod's own --listen flags are not in it.
    for case in "base:" "federation:compose.federation.yml"; do
        IFS=: read -r label overlays <<<"$case"
        files=("${admin[@]}")
        [[ -z $overlays ]] || files+=(-f "$DEPLOY/$overlays")
        got=$("${files[@]}" --env-file "$INST/forum.env" config node 2>"$T/c.err" | grep -A1 -- '- --listen$' | paste -sd ' ' - | tr -s ' ' | sed 's/^ //') || true
        if [[ $got == "- --listen - node-admin-listener:7460" ]]; then
            pass "I123 $label: 'config node | grep -A1' shows the node's --listen alone"
        else fail "I123 $label: 'config node | grep -A1' shows the node's --listen alone" "got: $got $(cat "$T/c.err")"; fi
    done
    # The wrapper's own check (admin_listener_problems), on real Compose
    # output: the four supported shapes are silent, and an override that
    # copies the node command with 0.0.0.0 is refused, alone and layered
    # after the federation overlay (the override a memory-grant node carries).
    reset
    set_key "$INST/forum.env" STRATUM_FEDERATION_CA_FILE /etc/ssl/stratum-test-ca.pem
    set_key "$INST/forum.env" STRATUM_EGRESS_BRIDGE /srv/bridge/stratum-forum/egress
    printf 'services:\n  node:\n    command:\n      - serve\n      - --listen\n      - 0.0.0.0:7460\n      - --bind-private-network\n' >"$T/bad.yml"
    for case in "base:|ok" "pods-only:compose.pods-only.yml|ok" "federation:compose.federation.yml|ok" \
        "federation+egress:compose.federation.yml:compose.egress.yml|ok" \
        "bad override:$T/bad.yml|refused" "federation+bad override:compose.federation.yml:$T/bad.yml|refused"; do
        IFS='|' read -r head want <<<"$case"
        label=${head%%:*}; overs=${head#*:}; [[ $head == *:* ]] || overs=''
        [[ $label == base ]] && overs=''
        : >"$LOG"
        set_key "$INST/forum.env" STRATUM_NODE_OVERRIDES "$overs"
        STRATUM_TEST_REAL_CONFIG=1 run_wrapper forum node up -d
        name="I123 wrapper on real Compose output, $label"
        if [[ $want == ok ]]; then
            if expect_rc "$name" 0 && [[ $ERR != *WARNING* && $ERR != *REFUSED* ]] && log_has " up -d"; then pass "$name: silent"
            else fail "$name: silent" "stderr: $ERR"; fi
        else
            if expect_rc "$name" 1 && expect_err_has "$name" "REFUSED" "every network" && ! log_has " up -d"; then pass "$name: refused"; fi
        fi
    done
    unset STRATUM_FEDERATION_CA_FILE STRATUM_EGRESS_BRIDGE
else
    printf 'skip  FT47 docker compose config (set STRATUM_INSTANCE_TEST_COMPOSE=1)\n'
fi

printf '\n%d passed, %d failed\n' "$PASSED" "$FAILED"
((FAILED == 0))
