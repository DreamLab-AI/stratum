#!/bin/bash
# stratum-host.sh: Step 3b host preparation (docs/expectations/step-3b.md,
# "Host preparation"). Commands: check (read-only), prepare, add-slots,
# remove-slots, member-dirs, host-addresses (read-only), undo.
#
# Bash, not POSIX sh: it relies on arrays, [[ ]] and pipefail.
# It names no user, UID, address or path of any host: everything host-specific
# is an argument or an environment variable. See deploy/host/README.md.

set -Eeuo pipefail
trap 'printf "%s: unexpected failure at line %s (exit %s); see the lines above\n" "${0##*/}" "$LINENO" "$?" >&2' ERR
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH
export LC_ALL=C
umask 022

PROG=${0##*/}
STATE_NAME=stratum-host.state
UNIT_DIR=/etc/systemd/system
MIN_SLOT_BYTES=$((64 * 1024 * 1024))
MAX_SLOT_BYTES=$((16 * 1024 * 1024 * 1024 * 1024))
MAX_SLOTS=256
SLOT_ATTEMPTS=3

# ---------------------------------------------------------------------------
# Arguments (each also readable from the environment variable shown).

CMD=''
TENANT_USER=${STRATUM_TENANT_USER:-}
TENANT_HOME=${STRATUM_TENANT_HOME:-}
TENANT_SHELL=${STRATUM_TENANT_SHELL:-/bin/bash}
NODE_USER=${STRATUM_NODE_USER:-}
BRIDGE_PARENT=${STRATUM_BRIDGE_PARENT:-}
PROJECT=${STRATUM_PROJECT:-}
STATE_DIR=${STRATUM_STATE_DIR:-}
EXTRAS=${STRATUM_ROOTLESS_EXTRAS:-}
EXTRAS_SHA=${STRATUM_ROOTLESS_EXTRAS_SHA256:-}
SLIRP=${STRATUM_SLIRP4NETNS:-}
SLIRP_SHA=${STRATUM_SLIRP4NETNS_SHA256:-}
ROOTFUL_SOCKET=${STRATUM_ROOTFUL_SOCKET:-/var/run/docker.sock}
SLOT_DIR=${STRATUM_SLOT_DIR:-}
WS_ROOT=${STRATUM_WORKSPACE_ROOT:-}
SLOTS=${STRATUM_SLOTS:-}
USABLE_SIZE_ARG=${STRATUM_USABLE_SIZE:-}
IMAGES=()
if [[ -n ${STRATUM_IMAGES:-} ]]; then
    IFS=: read -r -a IMAGES <<<"$STRATUM_IMAGES"
fi
# Per-slot directory roots (item 7): one <root>/<slot> directory each, for the
# runner's --workspace-auth-root, --workspace-cache-root and
# --workspace-member-skills-root (tenant-compose.defaults.yml).
AUTH_ROOT=${STRATUM_WORKSPACE_AUTH_ROOT:-}
CACHE_ROOT=${STRATUM_WORKSPACE_CACHE_ROOT:-}
SKILLS_ROOT=${STRATUM_WORKSPACE_MEMBER_SKILLS_ROOT:-}
# Member directories (member-dirs, check): the shared memory directory, the
# user that runs each member's stratum-memory, and the gateway's directory.
MEMORY_DIR=${STRATUM_WORKSPACE_MEMORY_DIR:-}
MEMORY_USER=${STRATUM_MEMORY_USER:-}
GATEWAY_DIR=${STRATUM_WORKSPACE_GATEWAY_DIR:-}
# The federation relay binary (check, item 10) and the release version it must
# report. The version is read from the release, never guessed: without it the
# check reports the installed version and compares nothing.
RELAY_BIN=${STRATUM_RELAY_BIN:-/usr/local/bin/stratum-relay}
RELEASE_VERSION=${STRATUM_RELEASE_VERSION:-}
# Default release version: the one-line RELEASE_VERSION file shipped beside this
# script (the release step bumps it; CI checks it equals the workspace version).
SCRIPT_SOURCE=${BASH_SOURCE[0]}
VERSION_FILE=
VERSION_RE='^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$'
# The hub (check, item 11): its configuration, its installed binary and the
# node's membership.max_tenants, which stratum-hub --check compares under D22.
# The script does not read stratum.toml, so the setting is an argument.
HUB_CONFIG=${STRATUM_HUB_CONFIG:-}
HUB_BIN=${STRATUM_HUB_BIN:-/usr/local/bin/stratum-hub}
MAX_TENANTS=${STRATUM_MAX_TENANTS:-}
# Where the shipped unit reads the hub's configuration: when it, or the unit
# itself ($UNIT_DIR/stratum-hub.service), exists, a hub is configured on this
# host and item 11 fails without --hub-config rather than skipping.
HUB_DEFAULT_CONFIG=/etc/stratum/hub.toml
# The node daemon's socket (undo --with-bridges); default /run/user/<uid>/docker.sock.
NODE_SOCKET=${STRATUM_NODE_DOCKER_SOCKET:-}
MEMBERS=()
SLOT_NAMES=()
DRY_RUN=0
UNDO_HOST=0
DELETE_SLOT_DATA=0
WITH_BRIDGES=0
ROOT_KINDS=(auth cache member-skills)

usage() {
    cat <<EOF
Usage: $PROG <command> [options]

Commands:
  check       Report every item read-only, one PASS/FAIL line each; exit 1 if any fails.
  prepare     Items 1-6 and 8: check each, create only what is missing.
  add-slots   Item 7: make the project's workspace slots up to --slots in total.
  remove-slots  Remove only the named slots (--slot, repeatable) of --project, and their per-slot directories.
  member-dirs   Make <memory dir>/<member hex> for each --member, for that member's stratum-memory.
  host-addresses  Print every global-scope host address as a comma-separated CIDR list (read-only).
  undo        Reverse what prepare/add-slots recorded, in reverse order. Bridges are kept unless --with-bridges.

Options (environment variable in brackets):
  --tenant-user NAME        tenant daemon user [STRATUM_TENANT_USER]
  --tenant-home PATH        home for the tenant user, used only when creating it [STRATUM_TENANT_HOME]
  --tenant-shell PATH       login shell when creating it (default /bin/bash) [STRATUM_TENANT_SHELL]
  --node-user NAME          node daemon user, never changed [STRATUM_NODE_USER]
  --bridge-parent PATH      root-owned 0755 directory holding <project>/lease and <project>/runner [STRATUM_BRIDGE_PARENT]
  --project NAME            Compose project name [STRATUM_PROJECT]
  --state-dir PATH          root-owned directory for the state file [STRATUM_STATE_DIR]
  --rootless-extras FILE    docker-rootless-extras-<engine version>.tgz [STRATUM_ROOTLESS_EXTRAS]
  --rootless-extras-sha256 HEX                                         [STRATUM_ROOTLESS_EXTRAS_SHA256]
  --slirp4netns FILE        static slirp4netns binary [STRATUM_SLIRP4NETNS]
  --slirp4netns-sha256 HEX                                             [STRATUM_SLIRP4NETNS_SHA256]
  --image FILE              image archive to load (repeatable) [STRATUM_IMAGES, colon-separated]
  --rootful-socket PATH     the host's rootful Docker socket (default /var/run/docker.sock) [STRATUM_ROOTFUL_SOCKET]
  --slot-dir PATH           directory for slot image files [STRATUM_SLOT_DIR]
  --workspace-root PATH     directory for slot mount points and markers/ [STRATUM_WORKSPACE_ROOT]
  --slots N                 total slots the project should have (1-$MAX_SLOTS) [STRATUM_SLOTS]
  --usable-size SIZE        usable bytes per slot, e.g. 10GiB, 1024MiB [STRATUM_USABLE_SIZE]
  --auth-root PATH          per-slot credential directories <PATH>/<slot> [STRATUM_WORKSPACE_AUTH_ROOT]
  --cache-root PATH         per-slot cache directories <PATH>/<slot> [STRATUM_WORKSPACE_CACHE_ROOT]
  --member-skills-root PATH per-slot member skill stores <PATH>/<slot> [STRATUM_WORKSPACE_MEMBER_SKILLS_ROOT]
  --memory-dir PATH         shared memory directory holding <member hex>/ [STRATUM_WORKSPACE_MEMORY_DIR]
  --memory-user NAME        user that runs each member's stratum-memory [STRATUM_MEMORY_USER]
  --gateway-dir PATH        the model gateway's per-member directory; reported only [STRATUM_WORKSPACE_GATEWAY_DIR]
  --member HEX              member key (64 hex digits): member-dirs, check (repeatable)
  --slot NAME               remove-slots: a slot to remove, such as slot3 (repeatable)
  --node-socket PATH        the node daemon's socket, undo --with-bridges [STRATUM_NODE_DOCKER_SOCKET]
  --relay-bin PATH          check: the installed federation relay (default /usr/local/bin/stratum-relay) [STRATUM_RELAY_BIN]
  --release-version VER     check: override the version in RELEASE_VERSION beside this script that the relay must report [STRATUM_RELEASE_VERSION]
  --hub-config PATH         check: the hub's configuration (hub.toml) to test under D22 [STRATUM_HUB_CONFIG]
  --hub-bin PATH            check: the installed hub (default /usr/local/bin/stratum-hub) [STRATUM_HUB_BIN]
  --max-tenants N           check: membership.max_tenants from the node's stratum.toml (1-10000) [STRATUM_MAX_TENANTS]
  --dry-run                 prepare, add-slots, remove-slots, member-dirs, undo: print what would be done
  --host                    undo: also reverse host-wide items (8, 5, 4, 3, 2, the bridge parent)
  --with-bridges            undo: also remove the lease and runner bridge directories, unless a container mounts them
  --delete-slots-with-tenant-data
                            undo, remove-slots: also delete slots that hold data or a marker (NOT reversible)
  -h, --help
EOF
}

die() { printf '%s: %s\n' "$PROG" "$*" >&2; exit 2; }

need_val() { [[ $# -ge 2 && -n $2 ]] || die "option $1 needs a value"; }

parse_args() {
    [[ $# -ge 1 ]] || { usage >&2; exit 2; }
    case $1 in
        check|prepare|add-slots|remove-slots|member-dirs|host-addresses|undo) CMD=$1 ;;
        -h|--help) usage; exit 0 ;;
        *) die "unknown command '$1' (see --help)" ;;
    esac
    shift
    while [[ $# -gt 0 ]]; do
        case $1 in
            --tenant-user) need_val "$@"; TENANT_USER=$2; shift 2 ;;
            --tenant-home) need_val "$@"; TENANT_HOME=$2; shift 2 ;;
            --tenant-shell) need_val "$@"; TENANT_SHELL=$2; shift 2 ;;
            --node-user) need_val "$@"; NODE_USER=$2; shift 2 ;;
            --bridge-parent) need_val "$@"; BRIDGE_PARENT=$2; shift 2 ;;
            --project) need_val "$@"; PROJECT=$2; shift 2 ;;
            --state-dir) need_val "$@"; STATE_DIR=$2; shift 2 ;;
            --rootless-extras) need_val "$@"; EXTRAS=$2; shift 2 ;;
            --rootless-extras-sha256) need_val "$@"; EXTRAS_SHA=$2; shift 2 ;;
            --slirp4netns) need_val "$@"; SLIRP=$2; shift 2 ;;
            --slirp4netns-sha256) need_val "$@"; SLIRP_SHA=$2; shift 2 ;;
            --image) need_val "$@"; IMAGES+=("$2"); shift 2 ;;
            --rootful-socket) need_val "$@"; ROOTFUL_SOCKET=$2; shift 2 ;;
            --slot-dir) need_val "$@"; SLOT_DIR=$2; shift 2 ;;
            --workspace-root) need_val "$@"; WS_ROOT=$2; shift 2 ;;
            --slots) need_val "$@"; SLOTS=$2; shift 2 ;;
            --usable-size) need_val "$@"; USABLE_SIZE_ARG=$2; shift 2 ;;
            --auth-root) need_val "$@"; AUTH_ROOT=$2; shift 2 ;;
            --cache-root) need_val "$@"; CACHE_ROOT=$2; shift 2 ;;
            --member-skills-root) need_val "$@"; SKILLS_ROOT=$2; shift 2 ;;
            --memory-dir) need_val "$@"; MEMORY_DIR=$2; shift 2 ;;
            --memory-user) need_val "$@"; MEMORY_USER=$2; shift 2 ;;
            --gateway-dir) need_val "$@"; GATEWAY_DIR=$2; shift 2 ;;
            --member) need_val "$@"; MEMBERS+=("$2"); shift 2 ;;
            --slot) need_val "$@"; SLOT_NAMES+=("$2"); shift 2 ;;
            --node-socket) need_val "$@"; NODE_SOCKET=$2; shift 2 ;;
            --relay-bin) need_val "$@"; RELAY_BIN=$2; shift 2 ;;
            --release-version) need_val "$@"; RELEASE_VERSION=$2; shift 2 ;;
            --hub-config) need_val "$@"; HUB_CONFIG=$2; shift 2 ;;
            --hub-bin) need_val "$@"; HUB_BIN=$2; shift 2 ;;
            --max-tenants) need_val "$@"; MAX_TENANTS=$2; shift 2 ;;
            --dry-run) DRY_RUN=1; shift ;;
            --host) UNDO_HOST=1; shift ;;
            --with-bridges) WITH_BRIDGES=1; shift ;;
            --delete-slots-with-tenant-data) DELETE_SLOT_DATA=1; shift ;;
            -h|--help) usage; exit 0 ;;
            *) die "unknown option '$1' (see --help)" ;;
        esac
    done
}

# ---------------------------------------------------------------------------
# Validation.

valid_user() { [[ $1 =~ ^[a-z_][a-z0-9_-]{0,31}$ ]]; }
valid_project() { [[ $1 =~ ^[a-z0-9][a-z0-9_-]{0,62}$ ]]; }
valid_sha() { [[ $1 =~ ^[0-9a-f]{64}$ ]]; }
valid_member() { [[ $1 =~ ^[0-9a-f]{64}$ ]]; }
valid_slot() { [[ $1 =~ ^slot[0-9]{1,3}$ ]]; }
# Equal, or one inside the other.
overlaps() { [[ $1 == "$2" || $1 == "$2"/* || $2 == "$1"/* ]]; }

# An absolute, canonical path (no symlinks, no '..', no trailing slash) with
# only characters safe in the state file and in systemd unit paths.
# An absolute path with safe characters and no '.' or '..' components; for
# input files, the shell and the rootful socket, which may sit behind symlinks.
valid_abs() {
    [[ $1 =~ ^/[A-Za-z0-9._/@+-]*$ && $1 != */ ]] || return 1
    [[ /$1/ != */./* && /$1/ != */../* ]]
}

valid_path() {
    local p=$1 c
    [[ $p =~ ^/[A-Za-z0-9._/@+-]*$ ]] || return 1
    [[ $p != / ]] || return 1
    c=$(realpath -m -- "$p") || return 1
    [[ $c == "$p" ]]
}

# SIZE: bytes, or a number with K/KiB, M/MiB, G/GiB, T/TiB (all binary).
parse_size() {
    local s=$1 n u m
    [[ $s =~ ^([0-9]{1,15})(B|K|KiB|M|MiB|G|GiB|T|TiB)?$ ]] || return 1
    n=${BASH_REMATCH[1]}
    u=${BASH_REMATCH[2]}
    case $u in
        ''|B) m=1 ;;
        K|KiB) m=1024 ;;
        M|MiB) m=$((1024 * 1024)) ;;
        G|GiB) m=$((1024 * 1024 * 1024)) ;;
        T|TiB) m=$((1024 * 1024 * 1024 * 1024)) ;;
    esac
    printf '%s\n' $((10#$n * m))
}

req() { [[ -n $2 ]] || die "$CMD needs $1"; }

validate_common() {
    if [[ -n $TENANT_USER ]]; then valid_user "$TENANT_USER" || die "invalid --tenant-user"; fi
    if [[ -n $NODE_USER ]]; then valid_user "$NODE_USER" || die "invalid --node-user"; fi
    if [[ -n $TENANT_USER && -n $NODE_USER && $TENANT_USER == "$NODE_USER" ]]; then
        die "--tenant-user and --node-user must differ"
    fi
    if [[ -n $PROJECT ]]; then valid_project "$PROJECT" || die "invalid --project (lower-case letters, digits, '-', '_')"; fi
    local v
    local -A flag=([TENANT_HOME]=--tenant-home [BRIDGE_PARENT]=--bridge-parent [STATE_DIR]=--state-dir
        [SLOT_DIR]=--slot-dir [WS_ROOT]=--workspace-root [TENANT_SHELL]=--tenant-shell
        [ROOTFUL_SOCKET]=--rootful-socket [EXTRAS]=--rootless-extras [SLIRP]=--slirp4netns
        [AUTH_ROOT]=--auth-root [CACHE_ROOT]=--cache-root [SKILLS_ROOT]=--member-skills-root
        [MEMORY_DIR]=--memory-dir [GATEWAY_DIR]=--gateway-dir [NODE_SOCKET]=--node-socket)
    # Directories the script creates or compares: canonical (no symlink in the path).
    for v in TENANT_HOME BRIDGE_PARENT STATE_DIR SLOT_DIR WS_ROOT AUTH_ROOT CACHE_ROOT SKILLS_ROOT MEMORY_DIR GATEWAY_DIR; do
        if [[ -n ${!v} ]]; then valid_path "${!v}" || die "invalid ${flag[$v]}: must be absolute and canonical (no symlinks, '..' or trailing '/')"; fi
    done
    for v in TENANT_SHELL ROOTFUL_SOCKET EXTRAS SLIRP NODE_SOCKET; do
        if [[ -n ${!v} ]]; then valid_abs "${!v}" || die "invalid ${flag[$v]}: must be an absolute path"; fi
    done
    for v in "${IMAGES[@]}"; do valid_abs "$v" || die "invalid image path '$v'"; done
    if [[ -n $EXTRAS_SHA ]]; then valid_sha "$EXTRAS_SHA" || die "invalid --rootless-extras-sha256"; fi
    if [[ -n $SLIRP_SHA ]]; then valid_sha "$SLIRP_SHA" || die "invalid --slirp4netns-sha256"; fi
    [[ $RELAY_BIN =~ ^/[A-Za-z0-9._/@+-]*$ && $RELAY_BIN != */ ]] && valid_abs "$RELAY_BIN" || die "invalid --relay-bin: must be an absolute path to a file"
    if [[ $CMD != check ]] && [[ -n ${STRATUM_RELAY_BIN:-} || -n $RELEASE_VERSION || $RELAY_BIN != /usr/local/bin/stratum-relay ]]; then
        die "--relay-bin and --release-version apply only to check"
    fi
    [[ $HUB_BIN =~ ^/[A-Za-z0-9._/@+-]*$ && $HUB_BIN != */ ]] && valid_abs "$HUB_BIN" || die "invalid --hub-bin: must be an absolute path to a file"
    if [[ -n $HUB_CONFIG ]]; then
        [[ $HUB_CONFIG =~ ^/[A-Za-z0-9._/@+-]*$ && $HUB_CONFIG != */ ]] && valid_abs "$HUB_CONFIG" || die "invalid --hub-config: must be an absolute path to a file"
    fi
    if [[ -n $MAX_TENANTS ]]; then
        if [[ ! $MAX_TENANTS =~ ^[0-9]{1,5}$ ]] || ((10#$MAX_TENANTS < 1 || 10#$MAX_TENANTS > 10000)); then
            die "invalid --max-tenants: membership.max_tenants is 1-10000"
        fi
        MAX_TENANTS=$((10#$MAX_TENANTS))
    fi
    if [[ $CMD != check ]] && [[ -n $HUB_CONFIG$MAX_TENANTS || $HUB_BIN != /usr/local/bin/stratum-hub ]]; then
        die "--hub-config, --hub-bin and --max-tenants apply only to check"
    fi
    if [[ -n $RELEASE_VERSION ]] && [[ ! $RELEASE_VERSION =~ $VERSION_RE ]]; then
        die "invalid --release-version: expected a version such as 0.1.0-alpha.24"
    fi
    if [[ -n $EXTRAS && -z $EXTRAS_SHA ]] || [[ -z $EXTRAS && -n $EXTRAS_SHA ]]; then
        die "--rootless-extras and --rootless-extras-sha256 go together"
    fi
    if [[ -n $SLIRP && -z $SLIRP_SHA ]] || [[ -z $SLIRP && -n $SLIRP_SHA ]]; then
        die "--slirp4netns and --slirp4netns-sha256 go together"
    fi
    if [[ -n $SLOTS ]]; then
        if [[ ! $SLOTS =~ ^[0-9]{1,3}$ ]] || ((10#$SLOTS < 1 || 10#$SLOTS > MAX_SLOTS)); then die "--slots must be 1-$MAX_SLOTS"; fi
        SLOTS=$((10#$SLOTS))
    fi
    USABLE=''
    if [[ -n $USABLE_SIZE_ARG ]]; then
        USABLE=$(parse_size "$USABLE_SIZE_ARG") || die "invalid --usable-size '$USABLE_SIZE_ARG'"
        ((USABLE >= MIN_SLOT_BYTES && USABLE <= MAX_SLOT_BYTES)) || die "--usable-size must be between 64MiB and 16TiB"
    fi
    if [[ -n $SLOT_DIR && -n $WS_ROOT ]]; then
        [[ $SLOT_DIR != "$WS_ROOT" && $SLOT_DIR != "$WS_ROOT"/* && $WS_ROOT != "$SLOT_DIR"/* ]] ||
            die "--slot-dir and --workspace-root must be separate, neither inside the other"
    fi
    # The per-slot roots hold <root>/<slot> directories the script makes and
    # removes: none may equal, contain or lie inside another root, the slot
    # directory, the workspace root (whose slot mount points are named alike),
    # the bridge parent or the state directory.
    local -a taken=() names=()
    local r s
    for v in AUTH_ROOT CACHE_ROOT SKILLS_ROOT; do
        r=${!v}
        [[ -n $r ]] || continue
        for s in "${!taken[@]}"; do
            if overlaps "$r" "${taken[$s]}"; then die "${flag[$v]} $r overlaps ${names[$s]} ${taken[$s]}; the per-slot roots must be separate"; fi
        done
        for s in SLOT_DIR WS_ROOT BRIDGE_PARENT STATE_DIR; do
            if [[ -n ${!s} ]] && overlaps "$r" "${!s}"; then die "${flag[$v]} $r overlaps ${flag[$s]:-$s} ${!s}; the per-slot roots must be separate"; fi
        done
        taken+=("$r"); names+=("${flag[$v]}")
    done
    if [[ -n $MEMORY_USER ]]; then valid_user "$MEMORY_USER" || die "invalid --memory-user"; fi
    for v in "${MEMBERS[@]}"; do valid_member "$v" || die "invalid --member '$v': 64 lower-case hex digits"; done
    for v in "${SLOT_NAMES[@]}"; do valid_slot "$v" || die "invalid --slot '$v': a slot name such as slot0"; done
    if [[ $DRY_RUN == 1 ]]; then
        case $CMD in check|host-addresses) die "--dry-run does not apply to $CMD (it changes nothing)" ;; esac
    fi
    if [[ $UNDO_HOST == 1 && $CMD != undo ]]; then die "--host applies only to undo"; fi
    if [[ $WITH_BRIDGES == 1 && $CMD != undo ]]; then die "--with-bridges applies only to undo"; fi
    if [[ $DELETE_SLOT_DATA == 1 && $CMD != undo && $CMD != remove-slots ]]; then die "--delete-slots-with-tenant-data applies only to undo and remove-slots"; fi
    if [[ ${#SLOT_NAMES[@]} -gt 0 && $CMD != remove-slots ]]; then die "--slot applies only to remove-slots"; fi
    if [[ ${#MEMBERS[@]} -gt 0 && $CMD != member-dirs && $CMD != check ]]; then die "--member applies only to member-dirs and check"; fi
    if [[ -n $AUTH_ROOT$CACHE_ROOT$SKILLS_ROOT ]]; then
        case $CMD in check|add-slots|remove-slots|undo) ;; *) die "--auth-root, --cache-root and --member-skills-root apply only to check, add-slots, remove-slots and undo" ;; esac
    fi
    if [[ -n $MEMORY_DIR$GATEWAY_DIR$MEMORY_USER ]]; then
        case $CMD in check|member-dirs) ;; *) die "--memory-dir, --memory-user and --gateway-dir apply only to check and member-dirs" ;; esac
    fi
    if [[ $WITH_BRIDGES == 1 ]]; then
        [[ -n $TENANT_USER && -n $NODE_USER ]] ||
            die "--with-bridges needs --tenant-user and --node-user: it lists the containers of both daemons first, and removes nothing if either cannot be listed"
    fi
}

need_cmds() {
    local c missing=()
    for c in "$@"; do command -v "$c" >/dev/null 2>&1 || missing+=("$c"); done
    [[ ${#missing[@]} -eq 0 ]] || die "missing commands: ${missing[*]}"
}

# ---------------------------------------------------------------------------
# Output, dry run and the state file.

CHANGED=0
DRY_PENDING=''

out() { printf '%s\n' "$*"; }
detail() { printf '      %s\n' "$*"; }
item_line() { printf 'item %s %s: %s\n' "$1" "$2" "$3"; }
# Stop the run: an item failed in prepare, add-slots or undo.
stop() { item_line "$1" "$2" "FAILED: $3"; out "$PROG $CMD: stopped at item $1; nothing after it was done."; exit 1; }

run() {
    if [[ $DRY_RUN == 1 ]]; then
        detail "would run: $*"
    else
        "$@"
    fi
}

STATE_FILE=''

# Small seams the tests replace (deploy/host/tests/stratum-host-test.sh).
need_root() { [[ $EUID -eq 0 ]] || die "$CMD must run as root"; }
root_owned() { [[ $(stat -c %u -- "$1") == 0 ]]; }
# "<uid>:<gid> <octal mode>" of a path.
dir_facts() { stat -c '%u:%g %a' -- "$1"; }

state_init_rw() {
    [[ -n $STATE_DIR ]] || die "$CMD needs --state-dir"
    local parent
    parent=$(dirname -- "$STATE_DIR")
    if [[ ! -e $STATE_DIR ]]; then
        [[ -d $parent ]] || die "parent of --state-dir does not exist: $parent"
        if [[ $DRY_RUN == 1 ]]; then
            detail "would create state directory $STATE_DIR (root, 0700)"
        else
            mkdir -m 0700 -- "$STATE_DIR"
            chown root:root -- "$STATE_DIR"
        fi
    fi
    state_dir_safe
    STATE_FILE=$STATE_DIR/$STATE_NAME
}

state_dir_safe() {
    [[ -e $STATE_DIR ]] || return 0
    [[ ! -L $STATE_DIR && -d $STATE_DIR ]] || die "--state-dir is not a plain directory"
    local mode
    mode=$(stat -c %a -- "$STATE_DIR")
    root_owned "$STATE_DIR" || die "--state-dir is not owned by root"
    (((8#$mode & 8#022) == 0)) || die "--state-dir is writable by group or others"
    if [[ -e $STATE_DIR/$STATE_NAME ]]; then
        [[ ! -L $STATE_DIR/$STATE_NAME && -f $STATE_DIR/$STATE_NAME ]] || die "state file is not a regular file"
        root_owned "$STATE_DIR/$STATE_NAME" || die "state file is not owned by root"
    fi
}

state_has() { [[ -n $STATE_FILE && -f $STATE_FILE ]] && grep -qxF -- "$*" "$STATE_FILE"; }

state_add() {
    [[ $DRY_RUN == 1 ]] && return 0
    state_has "$*" && return 0
    local tmp
    tmp=$(mktemp -- "$STATE_FILE.XXXXXX")
    { if [[ -f $STATE_FILE ]]; then cat -- "$STATE_FILE"; fi; printf '%s\n' "$*"; } >"$tmp"
    chmod 0600 -- "$tmp"
    sync -- "$tmp" 2>/dev/null || true
    mv -f -- "$tmp" "$STATE_FILE"
}

state_del() {
    [[ $DRY_RUN == 1 ]] && return 0
    [[ -f $STATE_FILE ]] || return 0
    local tmp
    tmp=$(mktemp -- "$STATE_FILE.XXXXXX")
    grep -vxF -- "$*" "$STATE_FILE" >"$tmp" || true
    chmod 0600 -- "$tmp"
    mv -f -- "$tmp" "$STATE_FILE"
}

# Records whose first field is $1, newest first.
state_records() {
    [[ -n $STATE_FILE && -f $STATE_FILE ]] || return 0
    tac -- "$STATE_FILE" | awk -v k="$1" '$1 == k'
}

# ---------------------------------------------------------------------------
# Users, subordinate ranges, mapped 65532.

TU='' TG='' TH='' NU='' NG='' NH=''
T_SUB_UID='' T_SUB_GID='' N_SUB_UID='' N_SUB_GID=''
TMU='' TMG='' NMU='' NMG=''

load_user() { # name -> "uid gid home" or nothing
    local e
    e=$(getent passwd "$1") || return 1
    awk -F: '{print $3, $4, $6}' <<<"$e"
}

load_tenant() {
    TU='' TG='' TH=''
    local v
    v=$(load_user "$TENANT_USER") || return 1
    read -r TU TG TH <<<"$v"
}

load_node() {
    NU='' NG='' NH=''
    local v
    v=$(load_user "$NODE_USER") || return 1
    read -r NU NG NH <<<"$v"
}

subid_files_only() {
    # Subordinate ranges must come from /etc/subuid and /etc/subgid, which the
    # overlap check reads. An NSS subid source would hide ranges from it.
    if [[ -r /etc/nsswitch.conf ]] && grep -Eq '^[[:space:]]*subid:' /etc/nsswitch.conf; then
        grep -Eq '^[[:space:]]*subid:[[:space:]]*files[[:space:]]*(#.*)?$' /etc/nsswitch.conf || return 1
    fi
    return 0
}

# subid_start FILE NAME UID: prints the start of the one range of >= 65536
# naming the user (by name or UID). Fails if none or more than one.
subid_start() {
    local f=$1 lines n
    [[ -r $f ]] || return 1
    lines=$(awk -F: -v u="$2" -v id="$3" '($1 == u || $1 == id) && $3 + 0 >= 65536 {print $2}' "$f")
    n=$(grep -c . <<<"$lines" || true)
    [[ $n == 1 ]] || return 1
    printf '%s\n' "$lines"
}

# subid_overlaps FILE NAME UID START: other entries intersecting [START, START+65536).
subid_overlaps() {
    awk -F: -v u="$2" -v id="$3" -v s="$4" \
        '$1 != u && $1 != id && NF >= 3 && ($2 + 0) < s + 65536 && s < ($2 + $3) {print $1 ":" $2 ":" $3}' "$1"
}

subid_ranges_of() { # FILE NAME UID: all ranges naming the user
    awk -F: -v u="$2" -v id="$3" '$1 == u || $1 == id {print $2 "+" $3}' "$1" | paste -sd ' ' -
}

load_subids() {
    T_SUB_UID='' T_SUB_GID='' N_SUB_UID='' N_SUB_GID='' TMU='' TMG='' NMU='' NMG=''
    if [[ -n $TU ]]; then
        T_SUB_UID=$(subid_start /etc/subuid "$TENANT_USER" "$TU") || T_SUB_UID=
        T_SUB_GID=$(subid_start /etc/subgid "$TENANT_USER" "$TU") || T_SUB_GID=
        [[ -n $T_SUB_UID ]] && TMU=$((T_SUB_UID + 65531))
        [[ -n $T_SUB_GID ]] && TMG=$((T_SUB_GID + 65531))
    fi
    if [[ -n $NU ]]; then
        N_SUB_UID=$(subid_start /etc/subuid "$NODE_USER" "$NU") || N_SUB_UID=
        N_SUB_GID=$(subid_start /etc/subgid "$NODE_USER" "$NU") || N_SUB_GID=
        [[ -n $N_SUB_UID ]] && NMU=$((N_SUB_UID + 65531))
        [[ -n $N_SUB_GID ]] && NMG=$((N_SUB_GID + 65531))
    fi
    return 0
}

as_user() { # USER UID HOME CMD...: run with a clean environment as that user
    local u=$1 id=$2 h=$3
    shift 3
    runuser -u "$u" -- env -i HOME="$h" USER="$u" LOGNAME="$u" \
        PATH="$h/bin:/usr/local/bin:/usr/bin:/bin" \
        XDG_RUNTIME_DIR="/run/user/$id" \
        DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$id/bus" "$@"
}
as_tenant() { as_user "$TENANT_USER" "$TU" "$TH" "$@"; }
as_node() { as_user "$NODE_USER" "$NU" "$NH" "$@"; }

tenant_writes_rootful() {
    [[ -e $ROOTFUL_SOCKET ]] || return 1
    as_tenant /usr/bin/test -w "$ROOTFUL_SOCKET"
}

DOCKER_CLI=''

# Every docker call goes through here: as the tenant user, to the tenant
# daemon's socket only, never as root and never to the rootful daemon.
tdocker() {
    local sock=/run/user/$TU/docker.sock
    [[ -n $DOCKER_CLI ]] || { echo "no docker CLI found" >&2; return 1; }
    [[ -S $sock && ! -L $sock ]] || { echo "tenant daemon socket $sock is missing" >&2; return 1; }
    [[ $(stat -c %u -- "$sock") == "$TU" ]] || { echo "tenant daemon socket is not owned by the tenant user" >&2; return 1; }
    if tenant_writes_rootful; then
        echo "REFUSED: the tenant user can write the rootful Docker socket $ROOTFUL_SOCKET" >&2
        return 1
    fi
    as_tenant env DOCKER_HOST="unix://$sock" "$DOCKER_CLI" "$@"
}

tenant_systemctl() { as_tenant systemctl --user "$@"; }

engine_version() {
    local v
    command -v dockerd >/dev/null 2>&1 || return 1
    v=$(dockerd --version 2>/dev/null) || return 1   # contacts no daemon
    v=$(sed -n 's/^Docker version \([^, ]*\),.*/\1/p' <<<"$v")
    [[ -n $v ]] || return 1
    printf '%s\n' "$v"
}

# ---------------------------------------------------------------------------
# Item 1: cgroups.

cgroup_unified() { [[ $(stat -f -c %T /sys/fs/cgroup 2>/dev/null) == cgroup2fs ]]; }

controllers_file() { printf '/sys/fs/cgroup/user.slice/user-%s.slice/user@%s.service/cgroup.controllers\n' "$TU" "$TU"; }

CG_MSG=''
check_controllers() {
    local f c have missing=()
    f=$(controllers_file)
    if [[ ! -r $f ]]; then CG_MSG="cannot read the user manager's cgroup.controllers (is the manager running?)"; return 1; fi
    have=" $(cat -- "$f") "
    for c in cpu memory pids; do [[ $have == *" $c "* ]] || missing+=("$c"); done
    if [[ ${#missing[@]} -gt 0 ]]; then
        CG_MSG="controllers missing from the tenant user's manager: ${missing[*]} (delegated: ${have# }). No delegation drop-in is written; see the contract's open question X1b"
        return 1
    fi
    CG_MSG="delegated:${have% }"
    return 0
}

# ---------------------------------------------------------------------------
# Item 2: tenant daemon user.

U2_MSG=''
check_tenant_user() {
    local uidmin pw sock_group f
    load_tenant || { U2_MSG="user $TENANT_USER does not exist"; return 1; }
    uidmin=$(awk '$1 == "SYS_UID_MAX" {print $2}' /etc/login.defs 2>/dev/null || true)
    if [[ ! $uidmin =~ ^[0-9]+$ ]]; then
        uidmin=$(awk '$1 == "UID_MIN" {print $2}' /etc/login.defs 2>/dev/null || true)
        [[ $uidmin =~ ^[0-9]+$ ]] || uidmin=1000
        uidmin=$((uidmin - 1))
    fi
    if ((TU > uidmin)); then U2_MSG="UID $TU is not a system UID (system range ends at $uidmin)"; return 1; fi
    if [[ ! -d $TH ]] || [[ $(stat -c %u -- "$TH") != "$TU" ]]; then U2_MSG="home $TH missing or not owned by the user"; return 1; fi
    if [[ $EUID -ne 0 ]]; then U2_MSG="cannot read the password field without root"; return 1; fi
    pw=$(getent shadow "$TENANT_USER" | cut -d: -f2) || pw=
    if [[ -z $pw ]]; then U2_MSG="password field is empty (must be locked: '!' or '*')"; return 1; fi
    if [[ $pw != '!'* && $pw != '*'* ]]; then U2_MSG="the user has a password"; return 1; fi
    for f in "$TH/.ssh/authorized_keys" "$TH/.ssh/authorized_keys2"; do
        if [[ -s $f ]]; then U2_MSG="SSH key present in $f"; return 1; fi
    done
    if [[ -e $ROOTFUL_SOCKET ]]; then
        sock_group=$(stat -c %G -- "$ROOTFUL_SOCKET")
        if id -nG -- "$TENANT_USER" | tr ' ' '\n' | has_line "$sock_group"; then
            U2_MSG="the user is in group '$sock_group', which owns the rootful Docker socket"; return 1
        fi
        if tenant_writes_rootful; then U2_MSG="the user can write the rootful Docker socket $ROOTFUL_SOCKET"; return 1; fi
    fi
    if [[ -n $NU ]]; then
        if [[ $TU == "$NU" || $TG == "$NG" ]]; then U2_MSG="shares a UID or primary GID with the node daemon user"; return 1; fi
        if id -nG -- "$TENANT_USER" | tr ' ' '\n' | has_line "$(id -gn -- "$NODE_USER")"; then
            U2_MSG="the user is in the node daemon user's primary group"; return 1
        fi
        if [[ -e $NH ]] && [[ $(stat -c %u -- "$NH") == "$TU" ]]; then U2_MSG="owns the node daemon user's home"; return 1; fi
        if [[ -e $NH ]] && as_tenant /usr/bin/test -w "$NH"; then U2_MSG="can write the node daemon user's home"; return 1; fi
    fi
    U2_MSG="uid $TU, home $TH, password locked, no SSH key, cannot write the rootful socket"
    return 0
}

# ---------------------------------------------------------------------------
# Item 3: subordinate ranges.

U3_MSG=''
check_subids() {
    local ov
    if ! subid_files_only; then U3_MSG="nsswitch.conf names a subid source other than files; ranges cannot be checked"; return 1; fi
    load_subids
    if [[ -z $T_SUB_UID || -z $T_SUB_GID ]]; then
        U3_MSG="tenant user needs exactly one UID and one GID range of 65536 (subuid: $(subid_ranges_of /etc/subuid "$TENANT_USER" "$TU"); subgid: $(subid_ranges_of /etc/subgid "$TENANT_USER" "$TU"))"
        return 1
    fi
    if [[ -z $N_SUB_UID || -z $N_SUB_GID ]]; then
        U3_MSG="node daemon user needs exactly one UID and one GID range of 65536 (subuid: $(subid_ranges_of /etc/subuid "$NODE_USER" "$NU"))"
        return 1
    fi
    ov=$(subid_overlaps /etc/subuid "$TENANT_USER" "$TU" "$T_SUB_UID")
    if [[ -n $ov ]]; then U3_MSG="tenant UID range overlaps: $(paste -sd ' ' - <<<"$ov")"; return 1; fi
    ov=$(subid_overlaps /etc/subgid "$TENANT_USER" "$TU" "$T_SUB_GID")
    if [[ -n $ov ]]; then U3_MSG="tenant GID range overlaps: $(paste -sd ' ' - <<<"$ov")"; return 1; fi
    U3_MSG="tenant uid $T_SUB_UID+65536 gid $T_SUB_GID+65536; node uid $N_SUB_UID+65536 gid $N_SUB_GID+65536; no overlap; tenant-mapped 65532 = $TMU:$TMG, node-mapped 65532 = $NMU:$NMG"
    return 0
}

# A free range: above every existing subuid and subgid entry, aligned to 65536.
pick_subid_start() {
    local top
    top=$(cat /etc/subuid /etc/subgid 2>/dev/null | awk -F: 'NF >= 3 {e = $2 + $3; if (e > m) m = e} END {print m + 0}')
    ((top < 100000)) && top=100000
    printf '%s\n' $(( (top + 65535) / 65536 * 65536 ))
}

# ---------------------------------------------------------------------------
# Item 4: lingering.

U4_MSG=''
check_linger() {
    if [[ ! -e /var/lib/systemd/linger/$TENANT_USER ]]; then U4_MSG="lingering is off"; return 1; fi
    if ! systemctl is-active --quiet "user@$TU.service"; then
        U4_MSG="lingering is on but user@$TU.service is not running (after 'loginctl terminate-user', run 'loginctl enable-linger' again)"
        return 1
    fi
    U4_MSG="lingering on, user@$TU.service active"
    return 0
}

wait_for_manager() {
    local i
    for i in $(seq 1 30); do
        if systemctl is-active --quiet "user@$TU.service" && [[ -S /run/user/$TU/bus ]]; then return 0; fi
        sleep 1
    done
    return 1
}

# ---------------------------------------------------------------------------
# Item 5: tenant daemon.

ROOTLESS_FILES=(dockerd-rootless-setuptool.sh dockerd-rootless.sh rootlesskit slirp4netns docker)
# The extras members the host spike installed and the daemon needs; others in
# the archive (proxies, vpnkit) must match if present but may be absent.
EXTRAS_REQUIRED=" dockerd-rootless-setuptool.sh dockerd-rootless.sh rootlesskit "
U5_MSG=''
U5_FACTS=()

extras_members() { # regular files directly under docker-rootless-extras/
    tar -tzf "$EXTRAS" | awk '!/\/$/' | while IFS= read -r m; do
        [[ $m =~ ^docker-rootless-extras/[A-Za-z0-9._-]+$ ]] || { echo "BAD:$m"; continue; }
        printf '%s\n' "$m"
    done
}

# Reads all of stdin (unlike grep -q, which can make the writer die of
# SIGPIPE and, under pipefail, turn a match into a failure).
has_line() { grep -xF -- "$1" >/dev/null; }

sha_of() { sha256sum -- "$1" | awk '{print $1}'; }
# Files inside the tenant-owned home are hashed and read as the tenant user,
# never as root: the tenant user can swap a path for a FIFO or a symlink to an
# endless file between a check and the read, and root must not follow it.
# Absolute tool paths, because as_user puts the tenant's own bin first on PATH.
# Only the calls whose answer gates a root decision (the hash compare, the text
# compare, the rootful-socket test) need that. The other as_tenant calls (env,
# systemctl --user, sh -c, ln, rm, rmdir) act as the tenant on the tenant's own
# state, so a shadowing binary there gains nothing: leave them as they are.
tenant_sha_of() { as_tenant /usr/bin/timeout 60 /usr/bin/sha256sum -- "$1" | awk '{print $1}'; }
# At most 4 KiB of a tenant-owned file, within 10 s; the caller compares it with fixed text.
tenant_read_text() { as_tenant /usr/bin/timeout 10 /usr/bin/head -c 4096 -- "$1"; }

# The two installer inputs are copied once into a root-private directory and
# every later read (hash, tar listing, unpack, copy to the tenant) uses the
# copy. The given paths may sit where the tenant daemon account can replace
# them, so they are opened exactly once, here, and never again: a path swapped
# for a symlink to a root-only file after this point is never read, and a swap
# before it is caught by the checksum of the copy. EXTRAS and SLIRP then name
# the staged copies; EXTRAS_GIVEN and SLIRP_GIVEN keep the operator's paths
# for messages. The directory is made in /tmp (sticky, so no other user can
# rename it away), not under an inherited TMPDIR, and is removed by cleanup on every exit.
STAGE_DIR='' EXTRAS_GIVEN='' SLIRP_GIVEN=''
stage_one() { # GIVEN-PATH SUBDIR -> the staged path on stdout
    local src=$1 dir=$STAGE_DIR/$2 dst
    dst=$dir/$(basename -- "$src")
    mkdir -m 0700 -- "$dir" || return 1
    # -P: a final symlink is copied as a symlink (and refused below), not followed.
    timeout 300 cp -P --no-preserve=all -- "$src" "$dst" || return 1
    [[ -f $dst && ! -L $dst && $(stat -c '%u %h' -- "$dst") == "$EUID 1" ]] || return 1
    printf '%s\n' "$dst"
}
stage_inputs() { # on failure U5_MSG says which input
    [[ -z $STAGE_DIR ]] || return 0
    local d e s
    d=$(mktemp -d -p /tmp) || { U5_MSG="cannot create a staging directory for the installer inputs"; return 1; }
    chmod 0700 -- "$d" || { rm -rf -- "$d"; U5_MSG="cannot restrict the staging directory"; return 1; }
    STAGE_DIR=$d
    e=$(stage_one "$EXTRAS" extras) || { U5_MSG="cannot copy $EXTRAS (a symlink, not a regular file, or unreadable)"; rm -rf -- "$STAGE_DIR"; STAGE_DIR=''; return 1; }
    s=$(stage_one "$SLIRP" slirp) || { U5_MSG="cannot copy $SLIRP (a symlink, not a regular file, or unreadable)"; rm -rf -- "$STAGE_DIR"; STAGE_DIR=''; return 1; }
    EXTRAS_GIVEN=$EXTRAS SLIRP_GIVEN=$SLIRP EXTRAS=$e SLIRP=$s
}

verify_inputs() { # tarball and slirp4netns checksums and engine version
    local ev
    [[ -n $EXTRAS && -n $SLIRP ]] || { U5_MSG="pass --rootless-extras and --slirp4netns with their SHA-256 to verify checksums"; return 1; }
    [[ -f $EXTRAS && -r $EXTRAS ]] || { U5_MSG="cannot read ${EXTRAS_GIVEN:-$EXTRAS}"; return 1; }
    [[ -f $SLIRP && -r $SLIRP ]] || { U5_MSG="cannot read ${SLIRP_GIVEN:-$SLIRP}"; return 1; }
    stage_inputs || return 1
    # From here EXTRAS and SLIRP are the staged copies: the bytes hashed are the bytes used.
    [[ $(sha_of "$EXTRAS") == "$EXTRAS_SHA" ]] || { U5_MSG="SHA-256 of $EXTRAS_GIVEN does not match"; return 1; }
    [[ $(sha_of "$SLIRP") == "$SLIRP_SHA" ]] || { U5_MSG="SHA-256 of $SLIRP_GIVEN does not match"; return 1; }
    ev=$(engine_version) || { U5_MSG="dockerd not found; the engine package must be installed"; return 1; }
    [[ $(basename -- "$EXTRAS") == "docker-rootless-extras-$ev.tgz" ]] ||
        { U5_MSG="the extras archive must be docker-rootless-extras-$ev.tgz for the installed engine $ev"; return 1; }
    if [[ $'\n'$(extras_members)$'\n' == *$'\n'BAD:* ]]; then U5_MSG="unexpected entries in ${EXTRAS_GIVEN:-$EXTRAS}"; return 1; fi
    return 0
}

installed_checksums_match() {
    local m name members
    members=$(extras_members)   # collected first: an early return must not SIGPIPE a writer
    while IFS= read -r m; do
        name=${m#docker-rootless-extras/}
        if [[ ! -f $TH/bin/$name ]]; then
            if [[ $EXTRAS_REQUIRED == *" $name "* ]]; then U5_MSG="$TH/bin/$name missing"; return 1; fi
            U5_FACTS+=("not installed (optional): $name from the extras archive")
            continue
        fi
        [[ $(tar -xzOf "$EXTRAS" "$m" | sha256sum | awk '{print $1}') == "$(tenant_sha_of "$TH/bin/$name")" ]] ||
            { U5_MSG="$TH/bin/$name differs from ${EXTRAS_GIVEN:-$EXTRAS}"; return 1; }
    done <<<"$members"
    for name in $EXTRAS_REQUIRED; do
        [[ $'\n'$members$'\n' == *$'\n'"docker-rootless-extras/$name"$'\n'* ]] ||
            { U5_MSG="${EXTRAS_GIVEN:-$EXTRAS} has no $name"; return 1; }
    done
    [[ -x $TH/bin/docker ]] || { U5_MSG="$TH/bin/docker missing (the setup tool needs it)"; return 1; }
    [[ $(tenant_sha_of "$TH/bin/slirp4netns") == "$SLIRP_SHA" ]] || { U5_MSG="$TH/bin/slirp4netns differs from the given SHA-256"; return 1; }
    return 0
}

# The daemon's own state: unit enabled, docker info facts.
check_daemon_state() {
    local en info ver cgv drv lr root sd sec ev
    U5_FACTS=()
    en=$(tenant_systemctl is-enabled docker.service 2>/dev/null) || true
    U5_FACTS+=("user unit docker.service: ${en:-not found}")
    [[ $en == enabled ]] || { U5_MSG="the user unit docker.service is not enabled (${en:-not found})"; return 1; }
    info=$(tdocker info --format '{{.ServerVersion}}|{{.CgroupVersion}}|{{.CgroupDriver}}|{{.LiveRestoreEnabled}}|{{.DockerRootDir}}|{{.Driver}}|{{range .SecurityOptions}}{{.}};{{end}}' 2>&1) ||
        { U5_MSG="docker info on the tenant daemon failed: $(head -n1 <<<"$info")"; return 1; }
    IFS='|' read -r ver cgv drv lr root sd sec <<<"$info"
    U5_FACTS+=("docker info: version $ver, cgroup v$cgv, cgroup driver $drv, live-restore $lr, storage driver $sd, data root $root")
    U5_FACTS+=("security options: ${sec%;}")
    ev=$(engine_version) || ev=unknown
    [[ $ver == "$ev" ]] || { U5_MSG="tenant daemon version $ver differs from the installed engine $ev"; return 1; }
    [[ $cgv == 2 ]] || { U5_MSG="the tenant daemon reports cgroup version $cgv, not 2"; return 1; }
    [[ $drv == systemd ]] || { U5_MSG="cgroup driver is $drv, not systemd"; return 1; }
    [[ $lr == false ]] || { U5_MSG="live-restore is on; turn it off in the tenant daemon's daemon.json (not done by this script)"; return 1; }
    [[ ";$sec" == *";name=seccomp"* ]] || { U5_MSG="seccomp is not in the security options"; return 1; }
    [[ ";$sec" == *";name=rootless"* ]] || { U5_MSG="the tenant daemon is not rootless"; return 1; }
    [[ -d $root && $(stat -c %u -- "$root") == "$TU" ]] || { U5_MSG="data root $root is not owned by the tenant user"; return 1; }
    return 0
}

check_rootless() {
    local f
    U5_FACTS=()
    for f in "${ROOTLESS_FILES[@]}"; do
        [[ -e $TH/bin/$f ]] || { U5_MSG="$TH/bin/$f missing"; return 1; }
    done
    # Daemon state first, so check records its facts even when checksums fail.
    check_daemon_state || return 1
    verify_inputs || return 1
    installed_checksums_match || return 1
    U5_MSG="rootless daemon installed, checksums match, unit enabled, cgroup v2 with systemd, live-restore off, seccomp on"
    return 0
}

# ---------------------------------------------------------------------------
# Item 6: bridge directories.

lease_dir() { printf '%s/%s/lease\n' "$BRIDGE_PARENT" "$PROJECT"; }
runner_dir() { printf '%s/%s/runner\n' "$BRIDGE_PARENT" "$PROJECT"; }
project_dir() { printf '%s/%s\n' "$BRIDGE_PARENT" "$PROJECT"; }

acl_of() { getfacl -cpn -- "$1" 2>/dev/null | sed -e 's/[[:space:]]*#.*$//' -e '/^$/d' | sort; }

lease_acl_expected() {
    printf '%s\n' "user::rwx" "user:$TU:--x" "user:$TMU:--x" "group::---" "mask::--x" "other::---" \
        "default:user::rwx" "default:user:$TMU:rwx" "default:group::---" "default:mask::rwx" "default:other::---" | sort
}
runner_acl_expected() {
    printf '%s\n' "user::rwx" "user:$NMU:--x" "group::---" "mask::--x" "other::---" \
        "default:user::rwx" "default:user:$NMU:rw-" "default:group::---" "default:mask::rwx" "default:other::---" | sort
}

under() { [[ $1 == "$2" || $1 == "$2"/* ]]; }

U6_MSG=''
check_parent_dir() { # PATH: root-owned 0755, outside both homes, traversable by both
    local p=$1 rh
    [[ -d $p && ! -L $p ]] || { U6_MSG="$p does not exist"; return 1; }
    [[ $(stat -c '%u:%g %a' -- "$p") == "0:0 755" ]] || { U6_MSG="$p is $(stat -c '%u:%g %a' -- "$p"), must be 0:0 755"; return 1; }
    for rh in "$TH" "$NH"; do
        [[ -n $rh ]] || continue
        if under "$p" "$(realpath -m -- "$rh")"; then U6_MSG="$p is inside a daemon user's home"; return 1; fi
    done
    as_tenant /usr/bin/test -x "$p" || { U6_MSG="the tenant daemon user cannot traverse $p"; return 1; }
    as_node /usr/bin/test -x "$p" || { U6_MSG="the node daemon user cannot traverse $p"; return 1; }
    return 0
}

check_bridge() { # KIND PATH OWNER EXPECTED_ACL_FN
    local kind=$1 p=$2 own=$3 fn=$4 got want
    [[ -d $p && ! -L $p ]] || { U6_MSG="$kind bridge $p does not exist"; return 1; }
    [[ $(stat -c '%u:%g %a' -- "$p") == "$own 710" ]] ||
        { U6_MSG="$kind bridge $p is $(stat -c '%u:%g %a' -- "$p"), expected $own 710 (drwx--x---+)"; return 1; }
    got=$(acl_of "$p")
    want=$("$fn")
    [[ $got == "$want" ]] || { U6_MSG="$kind bridge $p has ACL [$(paste -sd ',' - <<<"$got")], expected [$(paste -sd ',' - <<<"$want")]"; return 1; }
    return 0
}

check_bridges() {
    [[ -n $TMU && -n $TMG && -n $NMU && -n $NMG ]] || { U6_MSG="mapped UIDs unknown (item 3 failed)"; return 1; }
    check_parent_dir "$BRIDGE_PARENT" || return 1
    check_parent_dir "$(project_dir)" || return 1
    check_bridge lease "$(lease_dir)" "$NMU:$NMG" lease_acl_expected || return 1
    check_bridge runner "$(runner_dir)" "$TU:$TG" runner_acl_expected || return 1
    U6_MSG="$(lease_dir) owner $NMU:$NMG and $(runner_dir) owner $TU:$TG, both drwx--x---+ with the contract's access and default ACLs"
    return 0
}

# ---------------------------------------------------------------------------
# Item 7: workspace slots.

slot_mount() { printf '%s/%s\n' "$WS_ROOT" "$1"; }
slot_image() { printf '%s/%s.img\n' "$SLOT_DIR" "$1"; }
slot_unit() { systemd-escape --path --suffix=mount "$(slot_mount "$1")"; }
unit_header() { printf '# Managed by stratum-host.sh: project=%s slot=%s\n' "$PROJECT" "$1"; }

fs_type() { stat -f -c %T -- "$1"; }

# btrfs: copy-on-write must be off (attribute C). ext2/3/4, xfs: no
# copy-on-write for a preallocated file. Anything else: stop.
cow_policy() { # PATH -> "need-C" | "none" ; fails for unknown filesystems
    case $(fs_type "$1") in
        btrfs) echo need-C ;;
        ext2/ext3|ext4|xfs) echo none ;;
        *) return 1 ;;
    esac
}

has_nocow() { [[ $(lsattr -d "$1" 2>/dev/null | awk '{print $1}') == *C* ]]; }

usable_bytes() { # f_bavail x f_frsize
    local a s
    read -r a s < <(stat -f -c '%a %S' -- "$1")
    printf '%s\n' $((a * s))
}

pct1() { # A B -> A/B as a percentage with one decimal
    awk -v a="$1" -v b="$2" 'BEGIN {printf "%.1f", (b > 0 ? 100 * a / b : 0)}'
}

mib() { awk -v b="$1" 'BEGIN {printf "%.1f MiB", b / 1048576}'; }

existing_slots() { # names of slot images present, sorted by number
    local f n
    [[ -d $SLOT_DIR ]] || return 0
    for f in "$SLOT_DIR"/slot*.img; do
        [[ -e $f ]] || continue
        n=$(basename -- "$f" .img)
        [[ $n =~ ^slot[0-9]{1,3}$ ]] && printf '%s\n' "$n"
    done | sort -V
}

S_MSG=''
slot_status() { # NAME -> 0 healthy; S_MSG describes it
    local n=$1 img mnt unit src fs back own size alloc usable pol opts
    img=$(slot_image "$n"); mnt=$(slot_mount "$n"); unit=$(slot_unit "$n")
    [[ -f $img && ! -L $img ]] || { S_MSG="$n: image $img missing"; return 1; }
    [[ $(stat -c %u -- "$img") == 0 ]] || { S_MSG="$n: image not owned by root"; return 1; }
    size=$(stat -c %s -- "$img")
    alloc=$(( $(stat -c '%b * %B' -- "$img") ))
    ((alloc >= size)) || { S_MSG="$n: image is sparse ($alloc of $size bytes allocated)"; return 1; }
    pol=$(cow_policy "$SLOT_DIR") || { S_MSG="$n: unsupported filesystem under $SLOT_DIR"; return 1; }
    if [[ $pol == need-C ]] && ! has_nocow "$img"; then S_MSG="$n: copy-on-write is on for $img"; return 1; fi
    [[ -f $UNIT_DIR/$unit ]] || { S_MSG="$n: mount unit $UNIT_DIR/$unit missing"; return 1; }
    [[ $(head -n1 -- "$UNIT_DIR/$unit") == "$(unit_header "$n")" ]] || { S_MSG="$n: $UNIT_DIR/$unit is not this script's unit for project $PROJECT"; return 1; }
    [[ $(systemctl is-enabled "$unit" 2>/dev/null || true) == enabled ]] || { S_MSG="$n: $unit is not enabled"; return 1; }
    src='' fs=''
    read -r src fs < <(findmnt -n -o SOURCE,FSTYPE --mountpoint "$mnt" 2>/dev/null || true) || true
    [[ -n ${src:-} ]] || { S_MSG="$n: nothing mounted at $mnt"; return 1; }
    [[ ${fs:-} == ext4 ]] || { S_MSG="$n: $mnt is $fs, not ext4"; return 1; }
    back=$(losetup -n -O BACK-FILE "$src" 2>/dev/null | sed 's/[[:space:]]*$//') || back=
    [[ $back == "$img" ]] || { S_MSG="$n: $mnt is mounted from $src ($back), not $img"; return 1; }
    opts=,$(findmnt -n -o OPTIONS --mountpoint "$mnt" 2>/dev/null || true),
    [[ $opts == *,nodev,* && $opts == *,nosuid,* && $opts == *,noexec,* ]] ||
        { S_MSG="$n: $mnt is not mounted nodev,nosuid,noexec"; return 1; }
    own=$(stat -c '%u:%g %a' -- "$mnt")
    [[ $own == "$TMU:$TMG 700" ]] || { S_MSG="$n: filesystem root is $own, expected $TMU:$TMG 700"; return 1; }
    usable=$(usable_bytes "$mnt")
    S_MSG="$n: file $size bytes ($(mib "$size")), usable $usable bytes ($(mib "$usable")), overhead $((size - usable)) bytes ($(pct1 $((size - usable)) "$size")%)"
    if [[ -n $USABLE ]] && ((usable < USABLE)); then S_MSG="$S_MSG, BELOW the requested $USABLE"; return 1; fi
    return 0
}

slot_holds_data() { # NAME -> 0 if it holds data, a marker, or cannot be checked
    local n=$1 mnt
    mnt=$(slot_mount "$n")
    [[ -e $WS_ROOT/markers/$n ]] && return 0
    findmnt -n --mountpoint "$mnt" >/dev/null 2>&1 || return 0
    [[ -n $(find "$mnt" -mindepth 1 -maxdepth 1 ! -name lost+found -print -quit 2>/dev/null) ]] && return 0
    [[ -n $(find "$mnt/lost+found" -mindepth 1 -print -quit 2>/dev/null) ]] && return 0
    return 1
}

# SLOT_DIR and every ancestor of it must be beyond a non-root user's reach: a
# user who can write the slot directory, or replace any directory above it,
# can race the creation of an image there (add-slots runs fallocate, chmod and
# mkfs.ext4 as root on the path). The slot directory itself must be root's and
# closed to group and others; an ancestor must not be writable by a non-root
# owner, nor by group or others unless it carries the sticky bit (as /tmp does).
# ACLs need no separate check: a named user or group entry that can write needs
# w in the ACL mask, and stat shows the mask as the group bits, so it reads as
# group-writable here.
# A sticky ancestor still protects only entries other users own, so an image
# directory is never kept in a world-writable place by choice; the allowance is
# for system layouts. Sets U7_MSG on refusal.
slot_dir_chain_safe() {
    local p=$SLOT_DIR mode
    mode=$(stat -c %a -- "$p")
    root_owned "$p" || { U7_MSG="$p is not owned by root"; return 1; }
    (((8#$mode & 8#022) == 0)) || { U7_MSG="$p is writable by group or others (mode $mode); a non-root user could race the creation of a slot image there"; return 1; }
    while [[ $p != / ]]; do
        p=$(dirname -- "$p")
        mode=$(stat -c %a -- "$p") || { U7_MSG="cannot stat $p, an ancestor of the slot directory"; return 1; }
        if ! root_owned "$p" && (((8#$mode & 8#200) != 0)); then
            U7_MSG="$p, above the slot directory, is owned by a non-root user who can write it"; return 1
        fi
        if (((8#$mode & 8#022) != 0 && (8#$mode & 8#1000) == 0)); then
            U7_MSG="$p, above the slot directory, is writable by group or others without the sticky bit (mode $mode)"; return 1
        fi
    done
}

U7_MSG=''
check_ws_dirs() {
    local pol
    [[ -d $SLOT_DIR && ! -L $SLOT_DIR ]] || { U7_MSG="slot directory $SLOT_DIR does not exist"; return 1; }
    slot_dir_chain_safe || return 1
    pol=$(cow_policy "$SLOT_DIR") || { U7_MSG="$SLOT_DIR is on $(fs_type "$SLOT_DIR"); supported: btrfs (with copy-on-write off), ext4, xfs"; return 1; }
    if [[ $pol == need-C ]] && ! has_nocow "$SLOT_DIR"; then U7_MSG="$SLOT_DIR is on btrfs with copy-on-write on (no attribute C)"; return 1; fi
    [[ -d $WS_ROOT && ! -L $WS_ROOT ]] || { U7_MSG="workspace root $WS_ROOT does not exist"; return 1; }
    [[ $(stat -c '%u:%g %a' -- "$WS_ROOT") == "0:0 755" ]] || { U7_MSG="$WS_ROOT is $(stat -c '%u:%g %a' -- "$WS_ROOT"), must be 0:0 755"; return 1; }
    as_tenant /usr/bin/test -x "$WS_ROOT" || { U7_MSG="the tenant daemon user cannot traverse $WS_ROOT"; return 1; }
    [[ -d $WS_ROOT/markers && ! -L $WS_ROOT/markers ]] || { U7_MSG="$WS_ROOT/markers does not exist"; return 1; }
    [[ $(stat -c '%u:%g %a' -- "$WS_ROOT/markers") == "$TU:$TG 700" ]] ||
        { U7_MSG="$WS_ROOT/markers is $(stat -c '%u:%g %a' -- "$WS_ROOT/markers"), expected $TU:$TG 700"; return 1; }
    U7_MSG="$SLOT_DIR ($(fs_type "$SLOT_DIR"), copy-on-write ${pol/need-C/off}), $WS_ROOT/markers owned by the tenant user"
    return 0
}

# ---------------------------------------------------------------------------
# Item 7, per-slot directories: <root>/<slot> under --auth-root, --cache-root
# and --member-skills-root. The runner mounts each into its slot's worker and
# refuses the slot while one is missing (a wipe also empties it).

root_of() { # KIND -> that root's path, or nothing
    case $1 in
        auth) printf '%s' "$AUTH_ROOT" ;;
        cache) printf '%s' "$CACHE_ROOT" ;;
        member-skills) printf '%s' "$SKILLS_ROOT" ;;
    esac
}

# Slot names that should have per-slot directories: the slots present, and in
# a dry run the ones it would create.
DRY_NEW_SLOTS=()
slot_names_for_dirs() {
    local n
    { existing_slots; for n in "${DRY_NEW_SLOTS[@]}"; do printf '%s\n' "$n"; done; } | sort -uV
}

SD_MSG=''
check_slot_root() { # KIND ROOT -> 0 if usable; SD_MSG says why not
    local r=$2
    if [[ -L $r ]]; then SD_MSG="$r is a symlink"; return 1; fi
    if [[ ! -d $r ]]; then SD_MSG="$r does not exist (add-slots makes it)"; return 1; fi
    if [[ $(dir_facts "$r") != "0:0 755" ]]; then
        SD_MSG="$r is $(dir_facts "$r"), must be 0:0 755 (root's, so a member can never replace it)"
        return 1
    fi
    return 0
}

check_slot_dir() { # KIND ROOT SLOT -> 0 if as add-slots makes it; SD_MSG says why not
    local p=$2/$3
    if [[ -L $p ]]; then SD_MSG="$p is a symlink"; return 1; fi
    if [[ ! -d $p ]]; then SD_MSG="$p does not exist (add-slots makes it; the runner refuses the slot until it exists)"; return 1; fi
    if [[ $(dir_facts "$p") != "$TMU:$TMG 700" ]]; then
        SD_MSG="$p is $(dir_facts "$p"), expected $TMU:$TMG 700 (the tenant-mapped workspace user)"
        return 1
    fi
    SD_MSG="$p, $TMU:$TMG 0700"
    return 0
}

# check: one PASS/FAIL line per slot per root; SLOTDIR_FAILS counts the FAILs.
SLOTDIR_FAILS=0
check_slot_dirs() {
    local k r n names
    SLOTDIR_FAILS=0
    names=$(existing_slots)
    for k in "${ROOT_KINDS[@]}"; do
        r=$(root_of "$k")
        [[ -n $r ]] || continue
        if ! check_slot_root "$k" "$r"; then
            if [[ -z $names ]]; then
                printf 'FAIL  item 7 slot %s root: %s\n' "$k" "$SD_MSG"; SLOTDIR_FAILS=$((SLOTDIR_FAILS + 1))
            fi
            for n in $names; do
                printf 'FAIL  item 7 slot %s directory %s: %s\n' "$k" "$n" "$SD_MSG"; SLOTDIR_FAILS=$((SLOTDIR_FAILS + 1))
            done
            continue
        fi
        [[ -n $names ]] || printf 'PASS  item 7 slot %s root: %s, 0:0 755 (no slot yet)\n' "$k" "$r"
        for n in $names; do
            if check_slot_dir "$k" "$r" "$n"; then printf 'PASS  item 7 slot %s directory %s: %s\n' "$k" "$n" "$SD_MSG"
            else printf 'FAIL  item 7 slot %s directory %s: %s\n' "$k" "$n" "$SD_MSG"; SLOTDIR_FAILS=$((SLOTDIR_FAILS + 1)); fi
        done
    done
}

# add-slots: the roots first (a root that is wrong stops the run before any
# slot is made), then each slot's directories.
ensure_slot_roots() {
    local k r
    for k in "${ROOT_KINDS[@]}"; do
        r=$(root_of "$k")
        [[ -n $r ]] || continue
        if [[ ! -e $r && ! -L $r ]]; then
            make_root_dir 7 "workspace slots" "$r" 0755 "$PROJECT" "$k-root"
            note_created 7 "workspace slots" "$(verb create created) the $k root $r (root-owned, 0755)"
        fi
        if [[ $DRY_RUN == 0 || -e $r || -L $r ]]; then
            check_slot_root "$k" "$r" || stop 7 "workspace slots" "$SD_MSG (existing directories are not changed)"
        fi
    done
}

ensure_slot_dirs() {
    local k r n p
    for k in "${ROOT_KINDS[@]}"; do
        r=$(root_of "$k")
        [[ -n $r ]] || continue
        for n in $(slot_names_for_dirs); do
            p=$r/$n
            if [[ -e $p || -L $p ]]; then
                check_slot_dir "$k" "$r" "$n" || stop 7 "workspace slots" "$SD_MSG (existing directories are not changed)"
                item_line 7 "workspace slots" "already present: $k directory $SD_MSG"
                continue
            fi
            # A directory that already existed is never recorded: undo removes only what this script made.
            run install -d -o "$TMU" -g "$TMG" -m 0700 -- "$p" || stop 7 "workspace slots" "cannot create $p"
            state_add "dir $PROJECT slot-$k $p"
            note_created 7 "workspace slots" "$(verb create created) $k directory $p ($TMU:$TMG, 0700)"
        done
    done
}

# ---------------------------------------------------------------------------
# Item 9: member directories. <memory dir>/<member hex> is made by the member's
# own stratum-memory (create_dir_all) when it starts; the runner mounts it into
# the member's workspace and refuses the workspace while it is missing, and it
# cannot make it (it has no mount of the memory directory). Made here, it is
# owned by the memory server's user and traversable by the workspace user.

U9_MSG=''
member_dir_ok() { # MEMBER -> 0 if as member-dirs makes it; U9_MSG says what is wrong
    local p=$MEMORY_DIR/$1 want uid
    if [[ -L $p ]]; then U9_MSG="$p is a symlink"; return 1; fi
    if [[ ! -d $p ]]; then U9_MSG="$p does not exist (member-dirs makes it)"; return 1; fi
    want="$TMG 750"
    uid=''
    if [[ -n $MEMORY_USER ]]; then uid=$(id -u -- "$MEMORY_USER" 2>/dev/null) || { U9_MSG="memory user $MEMORY_USER does not exist"; return 1; }; fi
    local facts owner
    facts=$(dir_facts "$p")
    owner=${facts%%:*}
    if [[ -n $uid && $owner != "$uid" ]] || [[ -z $uid && $owner == 0 ]]; then
        U9_MSG="$p is owned by uid $owner, not the memory server's user${MEMORY_USER:+ $MEMORY_USER}"
        return 1
    fi
    if [[ ${facts#*:} != "$want" ]]; then
        U9_MSG="$p is group:mode ${facts#*:}, expected $want (the tenant-mapped group, so the workspace user can traverse)"
        return 1
    fi
    U9_MSG="$p, owner uid $owner, group $TMG, 0750"
    return 0
}

# member-dirs: make each, never change one that exists.
do_member_dirs() {
    need_root
    need_cmds getent id stat install realpath
    req --tenant-user "$TENANT_USER"; req --memory-dir "$MEMORY_DIR"; req --memory-user "$MEMORY_USER"
    [[ ${#MEMBERS[@]} -gt 0 ]] || die "member-dirs needs at least one --member"
    load_tenant || die "tenant daemon user $TENANT_USER does not exist; run prepare first"
    subid_files_only || die "nsswitch.conf names a subid source other than files"
    load_subids
    [[ -n $TMG ]] || die "the tenant daemon user has no single subordinate range; run prepare first"
    getent passwd "$MEMORY_USER" >/dev/null || die "memory user $MEMORY_USER does not exist"
    [[ -d $MEMORY_DIR && ! -L $MEMORY_DIR ]] || die "--memory-dir $MEMORY_DIR does not exist or is a symlink; make it first (it must be traversable by the tenant-mapped workspace user)"
    # install -d follows a final symlink and, as root, chowns its target: the
    # parent must not be somewhere the memory user (or anyone but root) can write.
    local facts
    facts=$(dir_facts "$MEMORY_DIR") || die "cannot stat --memory-dir $MEMORY_DIR"
    [[ ${facts%% *} == 0:* && $(( 8#${facts##* } & 8#022 )) -eq 0 ]] ||
        die "--memory-dir $MEMORY_DIR must be owned by root and not writable by group or others (now ${facts}); the memory user makes nothing in it until member-dirs has"
    [[ $DRY_RUN == 1 ]] && out "DRY RUN: nothing will be changed."
    local m p uid
    uid=$(id -u -- "$MEMORY_USER")
    for m in "${MEMBERS[@]}"; do
        p=$MEMORY_DIR/$m
        if [[ -e $p || -L $p ]]; then
            member_dir_ok "$m" || stop 9 "member directories" "$U9_MSG (an existing directory is not changed)"
            item_line 9 "member directories" "already present: $U9_MSG"
        else
            # Nothing is recorded for undo: the directory holds a member's data, and no purge removes it (D26).
            run install -d -o "$uid" -g "$TMG" -m 0750 -- "$p" || stop 9 "member directories" "cannot create $p"
            note_created 9 "member directories" "$(verb create created) $p (owner $MEMORY_USER, group $TMG, 0750)"
        fi
        if [[ -n $GATEWAY_DIR ]]; then
            # stratum-gateway makes its own member directory; this only reports.
            if [[ -d $GATEWAY_DIR/$m ]]; then item_line 9 "member directories" "gateway directory present: $GATEWAY_DIR/$m"
            else item_line 9 "member directories" "gateway directory not present yet: $GATEWAY_DIR/$m (stratum-gateway makes it)"; fi
        fi
    done
    if [[ $DRY_RUN == 1 ]]; then out "member-dirs (dry run): the directories marked 'would' would be created."
    else
        out "member-dirs: done. Start each member's stratum-memory next (docs/guides/memory-grants.md); until then their workspace attaches with memory unavailable."
        out "These directories are not recorded for undo, and no purge removes them: remove one by hand after that member's purge."
    fi
}

# check --memory-dir D --member HEX ...: one line per member; MEMBERDIR_FAILS counts the FAILs.
MEMBERDIR_FAILS=0
check_member_dirs() {
    local m
    MEMBERDIR_FAILS=0
    for m in "${MEMBERS[@]}"; do
        if member_dir_ok "$m"; then printf 'PASS  item 9 member directory %s: %s\n' "$m" "$U9_MSG"
        else printf 'FAIL  item 9 member directory %s: %s\n' "$m" "$U9_MSG"; MEMBERDIR_FAILS=$((MEMBERDIR_FAILS + 1)); fi
        if [[ -n $GATEWAY_DIR ]]; then
            if [[ -d $GATEWAY_DIR/$m ]]; then detail "gateway directory present: $GATEWAY_DIR/$m"
            else detail "gateway directory not present: $GATEWAY_DIR/$m (stratum-gateway makes it)"; fi
        fi
    done
}

# ---------------------------------------------------------------------------
# host-addresses: every global-scope address of this host as a comma-separated
# CIDR list (IPv4 /32, IPv6 /128), the value of STRATUM_EGRESS_HOST_ADDRESSES.
# Read-only. The same computation is in stratum-instance.

host_addresses() {
    local lines list
    lines=$(ip -o addr show) || return 1
    list=$(awk '
        {
            fam = ""; addr = ""; glob = 0
            for (i = 1; i <= NF; i++) {
                if ($i == "inet" || $i == "inet6") { fam = $i; addr = $(i + 1) }
                if ($i == "scope" && $(i + 1) == "global") glob = 1
            }
            sub(/\/.*$/, "", addr)
            if (glob && addr ~ /^[0-9A-Fa-f:.]+$/) print addr (fam == "inet" ? "/32" : "/128")
        }' <<<"$lines" | sort -u | paste -sd ',' -) || return 1
    [[ -n $list ]] || return 1
    printf '%s\n' "$list"
}

do_host_addresses() {
    need_cmds ip awk sort paste
    host_addresses || die "no global-scope host address found ('ip -o addr show' listed none); set STRATUM_EGRESS_HOST_ADDRESSES by hand"
}

# ---------------------------------------------------------------------------
# Item 10: the federation relay binary.
#
# `stratum-relay` is a host binary with no package of its own, and until
# alpha.24 nothing named it, so a node kept an old build through every upgrade
# and ran none of the relay limits added since. This only reads: it never
# starts or stops the relay. A node without federation has no relay (the item
# is then not applicable). Return 0 pass, 1 fail, 2 not applicable, 3 version
# reported but not compared (no release version given: never a pass); R_MSG says why.

# release_default: when no version was given, read VERSION_FILE into
# RELEASE_VERSION. Same rule as the relay binary: a regular file, no symlink,
# root-owned, not writable by group or others; one short line, validated, data.
# Anything else leaves RELEASE_VERSION empty and sets RV_WHY.
RV_WHY=''
release_default() {
    local f=$VERSION_FILE facts line
    RV_WHY=''
    [[ -z $RELEASE_VERSION ]] || return 0
    if [[ -z $f ]]; then f=$(dirname -- "$(realpath -- "$SCRIPT_SOURCE")")/RELEASE_VERSION; fi
    if [[ ! -e $f && ! -L $f ]]; then RV_WHY="no $f beside the script and no --release-version"; return 0; fi
    if [[ -L $f || ! -f $f ]]; then RV_WHY="$f is not a regular file"; return 0; fi
    facts=$(stat -c '%a' -- "$f") || { RV_WHY="cannot stat $f"; return 0; }
    if ! root_owned "$f" || (( (8#$facts & 8#022) != 0 )); then RV_WHY="$f is not root-owned or is writable by group or others"; return 0; fi
    line=$(head -c 100 -- "$f" | sed -n 1p) || line=''
    if [[ ! $line =~ $VERSION_RE ]]; then RV_WHY="$f does not hold a version"; return 0; fi
    RELEASE_VERSION=$line
}

R_MSG=''
check_relay() {
    local p=$RELAY_BIN facts mode owner raw first
    R_MSG=''
    if [[ ! -e $p && ! -L $p ]]; then R_MSG="no relay installed at $p (a node without federation has none)"; return 2; fi
    # Same rule as the other items that act on a path the script did not make:
    # no symlink (the target could change under the check), a regular file, owned
    # by root (as root_owned requires of every installed binary) and not
    # writable by group or others, so no other account can swap it between this
    # check and a restart.
    # The directory holding it must be canonical too (no symlink in the path).
    if [[ $(realpath -m -- "${p%/*}") != "${p%/*}" ]]; then R_MSG="the directory of $p is or passes through a symbolic link; use the canonical path"; return 1; fi
    if [[ -L $p ]]; then R_MSG="$p is a symbolic link; install the binary itself, not a link"; return 1; fi
    if [[ ! -f $p ]]; then R_MSG="$p is not a regular file"; return 1; fi
    facts=$(stat -c '%u %a' -- "$p") || { R_MSG="cannot stat $p"; return 1; }
    owner=${facts%% *}
    mode=${facts##* }
    if ! root_owned "$p"; then R_MSG="$p is owned by uid $owner, not root; reinstall it as root (install -o root -g root -m 0755)"; return 1; fi
    if (( (8#$mode & 8#022) != 0 )); then R_MSG="$p has mode $mode, writable by group or others; chmod 0755 it"; return 1; fi
    if [[ ! -x $p ]]; then R_MSG="$p is not executable"; return 1; fi
    if [[ -z $TU ]]; then R_MSG="$p exists but is not run: the tenant user, whose account runs it, is missing"; return 1; fi
    # Run it as the unprivileged tenant user, by absolute path, with a clean
    # environment, no input and a time limit. Its output is data: one line,
    # cut at 200 bytes, and only an exact `stratum-relay <version>` is believed.
    if ! raw=$(as_tenant /usr/bin/timeout -k 1 5 "$p" --version </dev/null 2>/dev/null | head -c 200); then
        R_MSG="$p did not answer --version (an old build, before the relay reported its version, or a hang): rebuild it from the release and replace it"
        return 1
    fi
    first=$(printf '%s\n' "$raw" | sed -n 1p)
    if [[ ! $first =~ ^stratum-relay\ ([0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?)$ ]]; then
        R_MSG="$p did not answer --version with 'stratum-relay <version>': an old build or not the relay; rebuild it from the release and replace it"
        return 1
    fi
    first=${BASH_REMATCH[1]}
    release_default
    if [[ -z $RELEASE_VERSION ]]; then R_MSG="$p reports $first; not compared with the release ($RV_WHY; give --release-version)"; return 3; fi
    if [[ $first != "$RELEASE_VERSION" ]]; then
        R_MSG="$p is version $first, the release is $RELEASE_VERSION: rebuild the relay from the release, replace the binary and restart stratum-relay.service"
        return 1
    fi
    R_MSG="$p reports $first, the release's version"
    return 0
}

H_MSG=''
H_NOTES=()
# check_hub: item 11, D22 (ruled 20 December 2026). A node may not admit a
# second member while a node-shared hub server holds a credential file. The
# installed hub applies the rule to its own configuration
# (stratum-hub --check --max-tenants N; crates/stratum-hub/src/config.rs,
# Config::check_tenancy), so the script never parses TOML. Returns 0 pass,
# 1 fail, 2 not applicable (no --hub-config and no hub on this host: neither
# $HUB_DEFAULT_CONFIG nor $UNIT_DIR/stratum-hub.service exists). A host that
# has either and is checked without --hub-config fails: D22 is unchecked.
check_hub() {
    local p=$HUB_BIN facts mode owner raw rc=0 line found=''
    H_MSG='' H_NOTES=()
    if [[ -z $HUB_CONFIG ]]; then
        if [[ -e $HUB_DEFAULT_CONFIG || -L $HUB_DEFAULT_CONFIG ]]; then found=$HUB_DEFAULT_CONFIG
        elif [[ -e $UNIT_DIR/stratum-hub.service || -L $UNIT_DIR/stratum-hub.service ]]; then found=$UNIT_DIR/stratum-hub.service
        fi
        if [[ -n $found ]]; then
            H_MSG="a hub is configured on this host ($found exists) and no --hub-config was given, so D22's rule on node-shared credentials is unchecked; run check again with --hub-config $HUB_DEFAULT_CONFIG --max-tenants N (N is membership.max_tenants from the node's stratum.toml)"
            return 1
        fi
        H_MSG="no --hub-config given and no hub on this host (neither $HUB_DEFAULT_CONFIG nor $UNIT_DIR/stratum-hub.service exists)"
        return 2
    fi
    if [[ -z $MAX_TENANTS ]]; then H_MSG="--hub-config needs --max-tenants: give membership.max_tenants from the node's stratum.toml"; return 1; fi
    if [[ ! -f $HUB_CONFIG || -L $HUB_CONFIG ]]; then H_MSG="$HUB_CONFIG is not a regular file"; return 1; fi
    # The binary is run as root (it must read the root-only configuration and
    # stat the root-owned env files), so it gets the relay's installation rules.
    if [[ $(realpath -m -- "${p%/*}") != "${p%/*}" ]]; then H_MSG="the directory of $p is or passes through a symbolic link; use the canonical path"; return 1; fi
    if [[ -L $p ]]; then H_MSG="$p is a symbolic link; install the binary itself, not a link"; return 1; fi
    if [[ ! -f $p ]]; then H_MSG="no hub installed at $p (give --hub-bin)"; return 1; fi
    facts=$(stat -c '%u %a' -- "$p") || { H_MSG="cannot stat $p"; return 1; }
    owner=${facts%% *}
    mode=${facts##* }
    if ! root_owned "$p"; then H_MSG="$p is owned by uid $owner, not root; reinstall it as root (install -o root -g root -m 0755)"; return 1; fi
    if (( (8#$mode & 8#022) != 0 )); then H_MSG="$p has mode $mode, writable by group or others; chmod 0755 it"; return 1; fi
    if [[ ! -x $p ]]; then H_MSG="$p is not executable"; return 1; fi
    # A clean environment, no input, a time limit; the output is data, cut
    # at 4 KiB, and the hub never prints a credential.
    raw=$(env -i PATH=/usr/bin:/bin /usr/bin/timeout -k 1 10 "$p" --config "$HUB_CONFIG" --check --max-tenants "$MAX_TENANTS" </dev/null 2>&1 >/dev/null | head -c 4096) || rc=$?
    # pipefail: rc is the hub's status unless head failed. The hub's error is
    # anyhow's chain ("Error: configuration", "Caused by:", the reason); keep
    # the lines that say something, joined.
    while IFS= read -r line; do
        line=${line//[^[:print:]]/}
        line=${line#"${line%%[![:space:]]*}"}
        case $line in
            warning:*) H_NOTES+=("$line") ;;
            ''|'Caused by:') ;;
            *) H_MSG=${H_MSG:+$H_MSG; }$line ;;
        esac
    done <<<"$raw"
    if ((rc != 0)); then
        H_MSG="$p refused $HUB_CONFIG with membership.max_tenants = $MAX_TENANTS: ${H_MSG:-no reason given (an old hub without --max-tenants? install stratum-hub from the release)}"
        return 1
    fi
    H_MSG="$HUB_CONFIG has no node-shared server with a credential file that membership.max_tenants = $MAX_TENANTS forbids"
    return 0
}

# ---------------------------------------------------------------------------
# check

do_check() {
    local fails=0 s ev
    [[ $EUID -eq 0 ]] || out "WARNING: not running as root; checks that need runuser, shadow or the state directory will fail."
    need_cmds getent awk sed stat findmnt runuser systemctl getfacl lsattr losetup sha256sum tar systemd-escape realpath timeout
    req --tenant-user "$TENANT_USER"; req --node-user "$NODE_USER"
    req --bridge-parent "$BRIDGE_PARENT"; req --project "$PROJECT"
    DOCKER_CLI=$(command -v docker || true)

    pass() { printf 'PASS  item %s %s: %s\n' "$1" "$2" "$3"; }
    fail() { printf 'FAIL  item %s %s: %s\n' "$1" "$2" "$3"; fails=$((fails + 1)); }

    out "host facts:"
    detail "systemd: $( { systemctl --version 2>/dev/null || true; } | sed -n 1p)"
    detail "cgroup filesystem: $(stat -f -c %T /sys/fs/cgroup 2>/dev/null || echo unknown)"
    ev=$(engine_version) || ev="not installed"
    detail "docker engine (dockerd --version): $ev"

    load_node || true
    if [[ -z $NU ]]; then fail 0 "node daemon user" "user $NODE_USER does not exist"; else
        pass 0 "node daemon user" "uid $NU, home $NH (checked, never changed)"; fi
    load_tenant || true

    # 1
    if ! cgroup_unified; then fail 1 cgroups "cgroup v2 unified hierarchy not mounted at /sys/fs/cgroup"
    elif [[ -z $TU ]]; then fail 1 cgroups "cgroup v2 unified; controllers not checked: tenant user missing"
    elif check_controllers; then pass 1 cgroups "cgroup v2 unified; $CG_MSG"
    else fail 1 cgroups "cgroup v2 unified; $CG_MSG"; fi

    # 2
    if check_tenant_user; then pass 2 "tenant daemon user" "$U2_MSG"; else fail 2 "tenant daemon user" "$U2_MSG"; fi
    if [[ -z $TU ]]; then
        fail 3 "subordinate ranges" "not checked: tenant user missing"
        fail 4 lingering "not checked: tenant user missing"
        fail 5 "tenant daemon" "not checked: tenant user missing"
        fail 6 "bridge directories" "not checked: tenant user missing"
    else
        # 3
        if [[ -n $NU ]] && check_subids; then pass 3 "subordinate ranges" "$U3_MSG"
        else fail 3 "subordinate ranges" "${U3_MSG:-node daemon user missing}"; fi
        detail "subuid: tenant $(subid_ranges_of /etc/subuid "$TENANT_USER" "$TU"); node $(subid_ranges_of /etc/subuid "$NODE_USER" "${NU:--}")"
        detail "subgid: tenant $(subid_ranges_of /etc/subgid "$TENANT_USER" "$TU"); node $(subid_ranges_of /etc/subgid "$NODE_USER" "${NU:--}")"
        # 4
        if check_linger; then pass 4 lingering "$U4_MSG"; else fail 4 lingering "$U4_MSG"; fi
        # 5
        if check_rootless; then pass 5 "tenant daemon" "$U5_MSG"; else fail 5 "tenant daemon" "$U5_MSG"; fi
        for s in "${U5_FACTS[@]}"; do detail "$s"; done
        if check_slice; then pass 5 "tenant cgroup slice" "$U5S_MSG"; else fail 5 "tenant cgroup slice" "$U5S_MSG"; fi
        # 6
        if [[ -z $NU ]]; then fail 6 "bridge directories" "not checked: node daemon user missing"
        elif check_bridges; then pass 6 "bridge directories" "$U6_MSG"
        else fail 6 "bridge directories" "$U6_MSG"; fi
        for s in "$(lease_dir)" "$(runner_dir)"; do
            if [[ -e $s ]]; then detail "acl $s: $(acl_of "$s" | paste -sd ',' -)"; fi
        done
    fi

    # 7
    if [[ -z $SLOT_DIR && -z $WS_ROOT ]]; then
        out "SKIP  item 7 workspace slots: no --slot-dir/--workspace-root given (3b-3 only)"
    elif [[ -z $SLOT_DIR || -z $WS_ROOT || -z $TU || -z $TMU ]]; then
        fail 7 "workspace slots" "needs --slot-dir, --workspace-root and a tenant user with a subordinate range"
    elif ! check_ws_dirs; then
        fail 7 "workspace slots" "$U7_MSG"
    else
        local names n bad=0 count=0
        names=$(existing_slots)
        for n in $names; do
            count=$((count + 1))
            if slot_status "$n"; then detail "ok   $S_MSG"; else detail "bad  $S_MSG"; bad=1; fi
        done
        if ((bad)); then fail 7 "workspace slots" "$U7_MSG; $count slot(s), at least one unhealthy"
        elif [[ -n $SLOTS ]] && ((count < SLOTS)); then fail 7 "workspace slots" "$U7_MSG; $count slot(s), $SLOTS requested"
        else pass 7 "workspace slots" "$U7_MSG; $count healthy slot(s)"; fi
        # The per-slot directories: one line per slot per root.
        if [[ -n $AUTH_ROOT$CACHE_ROOT$SKILLS_ROOT ]]; then
            check_slot_dirs
            fails=$((fails + SLOTDIR_FAILS))
        fi
    fi

    # 9
    if [[ ${#MEMBERS[@]} -gt 0 ]]; then
        if [[ -z $MEMORY_DIR ]]; then fail 9 "member directories" "--member needs --memory-dir"
        elif [[ -z $TMG ]]; then fail 9 "member directories" "not checked: the tenant-mapped group is unknown (item 3 failed)"
        else
            check_member_dirs
            fails=$((fails + MEMBERDIR_FAILS))
        fi
    elif [[ -n $MEMORY_DIR ]]; then
        out "SKIP  item 9 member directories: no --member given (the script cannot list members; name them)"
    fi

    # 10
    local rrc=0
    check_relay || rrc=$?
    case $rrc in
        0) pass 10 "federation relay" "$R_MSG" ;;
        2) out "SKIP  item 10 federation relay: $R_MSG" ;;
        3) out "INFO  item 10 federation relay: $R_MSG" ;;
        *) fail 10 "federation relay" "$R_MSG" ;;
    esac

    # 11
    local hrc=0 note
    check_hub || hrc=$?
    case $hrc in
        0) pass 11 "hub credentials (D22)" "$H_MSG" ;;
        2) out "SKIP  item 11 hub credentials (D22): $H_MSG" ;;
        *) fail 11 "hub credentials (D22)" "$H_MSG" ;;
    esac
    for note in "${H_NOTES[@]}"; do detail "$note"; done

    # 8
    if [[ -n $TU ]] && tdocker info >/dev/null 2>&1; then
        out "INFO  item 8 application images (nothing to check); on the tenant daemon:"
        tdocker image ls --no-trunc --format '{{.ID}} {{.Repository}}:{{.Tag}}' 2>/dev/null | sed 's/^/      /' || true
    else
        out "INFO  item 8 application images: tenant daemon not reachable, images not listed"
    fi

    if ((fails)); then out "check: $fails item(s) failed"; exit 1; fi
    out "check: all items pass"
    return 0
}

# ---------------------------------------------------------------------------
# prepare

TMPD=''
TMP_MOUNT=''
TMP_IMG=''
TMP_MNTDIR=''
cleanup() {
    if [[ -n $TMP_MOUNT ]]; then umount -- "$TMP_MOUNT" 2>/dev/null || true; fi
    if [[ -n $TMP_IMG ]]; then rm -f -- "$TMP_IMG" || true; fi
    if [[ -n $TMP_MNTDIR ]]; then rmdir -- "$TMP_MNTDIR" 2>/dev/null || true; fi
    if [[ -n $TMPD ]]; then rm -rf -- "$TMPD" || true; fi
    if [[ -n $STAGE_DIR ]]; then rm -rf -- "$STAGE_DIR" || true; fi
}
trap cleanup EXIT

note_created() { CHANGED=1; item_line "$1" "$2" "$3"; }

# Skip an item in a dry run when an earlier item would be created first.
dry_skip() {
    if [[ $DRY_RUN == 1 && -n $DRY_PENDING ]]; then
        item_line "$1" "$2" "not evaluated in the dry run: depends on $DRY_PENDING, which would be created first"
        return 0
    fi
    return 1
}

prep_item1_unified() {
    cgroup_unified || stop 1 cgroups "cgroup v2 unified hierarchy not mounted at /sys/fs/cgroup"
    item_line 1 cgroups "checked: cgroup v2 unified (controllers are checked after item 4)"
}

prep_item1_controllers() {
    dry_skip 1 "cgroups (controllers)" && return 0
    check_controllers || stop 1 cgroups "$CG_MSG"
    item_line 1 "cgroups (controllers)" "checked: $CG_MSG"
}

prep_item2() {
    if load_tenant; then
        check_tenant_user || stop 2 "tenant daemon user" "$U2_MSG (the existing user is not changed)"
        item_line 2 "tenant daemon user" "already present: $U2_MSG"
        return 0
    fi
    [[ -n $TENANT_HOME ]] || stop 2 "tenant daemon user" "user $TENANT_USER does not exist; pass --tenant-home to create it"
    [[ ! -e $TENANT_HOME ]] || stop 2 "tenant daemon user" "$TENANT_HOME already exists; refusing to adopt it"
    [[ -d $(dirname -- "$TENANT_HOME") ]] || stop 2 "tenant daemon user" "parent of $TENANT_HOME does not exist"
    [[ -x $TENANT_SHELL ]] || stop 2 "tenant daemon user" "shell $TENANT_SHELL not found"
    if [[ $DRY_RUN == 1 ]]; then
        run useradd -r -U -m -d "$TENANT_HOME" -s "$TENANT_SHELL" "$TENANT_USER"
        note_created 2 "tenant daemon user" "would create $TENANT_USER (system user, home $TENANT_HOME, password locked)"
        DRY_PENDING="item 2"
        return 0
    fi
    useradd -r -U -m -d "$TENANT_HOME" -s "$TENANT_SHELL" "$TENANT_USER" || stop 2 "tenant daemon user" "useradd failed"
    state_add "user host $TENANT_USER $TENANT_HOME"
    load_tenant || stop 2 "tenant daemon user" "created but not found"
    check_tenant_user || stop 2 "tenant daemon user" "created, but: $U2_MSG"
    note_created 2 "tenant daemon user" "created: $U2_MSG"
}

prep_item3() {
    dry_skip 3 "subordinate ranges" && return 0
    load_node || stop 3 "subordinate ranges" "node daemon user $NODE_USER does not exist"
    subid_files_only || stop 3 "subordinate ranges" "nsswitch.conf names a subid source other than files"
    load_subids
    if [[ -z $N_SUB_UID || -z $N_SUB_GID ]]; then
        stop 3 "subordinate ranges" "the node daemon user has no single range of 65536 (never changed by this script)"
    fi
    local has_u has_g start
    has_u=$(subid_ranges_of /etc/subuid "$TENANT_USER" "$TU")
    has_g=$(subid_ranges_of /etc/subgid "$TENANT_USER" "$TU")
    if [[ -n $has_u || -n $has_g ]]; then
        check_subids || stop 3 "subordinate ranges" "$U3_MSG (existing ranges are not changed)"
        item_line 3 "subordinate ranges" "already present: $U3_MSG"
        return 0
    fi
    start=$(pick_subid_start)
    if [[ $DRY_RUN == 1 ]]; then
        run usermod --add-subuids "$start-$((start + 65535))" --add-subgids "$start-$((start + 65535))" "$TENANT_USER"
        note_created 3 "subordinate ranges" "would add UID and GID range $start+65536"
        DRY_PENDING=${DRY_PENDING:-"item 3"}
        return 0
    fi
    usermod --add-subuids "$start-$((start + 65535))" --add-subgids "$start-$((start + 65535))" "$TENANT_USER" ||
        stop 3 "subordinate ranges" "usermod failed"
    state_add "subids host $TENANT_USER $start"
    check_subids || stop 3 "subordinate ranges" "added, but: $U3_MSG"
    note_created 3 "subordinate ranges" "created: $U3_MSG"
}

prep_item4() {
    dry_skip 4 lingering && return 0
    if check_linger; then item_line 4 lingering "already present: $U4_MSG"; return 0; fi
    if [[ -e /var/lib/systemd/linger/$TENANT_USER ]]; then
        # Lingering was on before: re-applying it starts the manager (host spike X3). Not recorded.
        run loginctl enable-linger "$TENANT_USER" || stop 4 lingering "loginctl enable-linger failed"
        if [[ $DRY_RUN == 1 ]]; then item_line 4 lingering "would re-apply lingering to start the user manager"; return 0; fi
        wait_for_manager || stop 4 lingering "user@$TU.service did not start within 30 s"
        item_line 4 lingering "already present (lingering re-applied; the user manager was not running and is now)"
        return 0
    fi
    if [[ $DRY_RUN == 1 ]]; then
        run loginctl enable-linger "$TENANT_USER"
        note_created 4 lingering "would enable lingering"
        DRY_PENDING=${DRY_PENDING:-"item 4"}
        return 0
    fi
    loginctl enable-linger "$TENANT_USER" || stop 4 lingering "loginctl enable-linger failed"
    state_add "linger host $TENANT_USER"
    wait_for_manager || stop 4 lingering "lingering on, but user@$TU.service did not start within 30 s"
    check_linger || stop 4 lingering "$U4_MSG"
    note_created 4 lingering "created: $U4_MSG"
}

install_tenant_file() { # SRC NAME
    local src=$1 dest=$TH/bin/$2
    [[ ! -L $TH && ! -L $TH/bin ]] ||
        stop 5 "tenant daemon" "refusing symlink in tenant home path ($TH/bin)"
    if [[ -e $dest || -L $dest ]]; then
        [[ -f $dest && ! -L $dest && $(tenant_sha_of "$dest") == "$(sha_of "$src")" ]] ||
            stop 5 "tenant daemon" "$dest exists and differs; refusing to overwrite it"
        return 0
    fi
    # Write under tenant privileges via stdin so root never traverses
    # tenant-controlled paths or alters permissions on source inputs.
    if [[ $DRY_RUN == 1 ]]; then
        detail "would run as $TENANT_USER: install 0755 $dest"
    else
        as_tenant sh -c 'umask 022 && cat > "$1" && chmod 0755 "$1"' _ "$dest" < "$src" ||
            stop 5 "tenant daemon" "cannot install $dest"
    fi
    state_add "file host $dest"
}

prep_item5() {
    dry_skip 5 "tenant daemon" && return 0
    if tenant_writes_rootful; then stop 5 "tenant daemon" "REFUSED: the tenant user can write $ROOTFUL_SOCKET"; fi
    if check_rootless; then item_line 5 "tenant daemon" "already present: $U5_MSG"; return 0; fi
    local why=$U5_MSG f m name dataroot members
    # Only an incomplete install is completed. A complete install that fails a
    # check (live-restore on, wrong driver, ...) is reported, never changed.
    if [[ -e $TH/bin/docker && -e $TH/bin/dockerd-rootless-setuptool.sh ]] &&
        [[ $(tenant_systemctl is-enabled docker.service 2>/dev/null || true) == enabled ]]; then
        stop 5 "tenant daemon" "installed but: $why"
    fi
    verify_inputs || stop 5 "tenant daemon" "$U5_MSG"
    item_line 5 "tenant daemon" "checked: incomplete ($why); installing from $(basename -- "$EXTRAS") and slirp4netns, checksums verified"
    if [[ ! -d $TH/bin ]]; then
        # As the tenant user, never root: $TH is tenant-owned, and a root install -d
        # follows a final symlink and chowns its target.
        run as_tenant /bin/mkdir -m 0755 -- "$TH/bin" || stop 5 "tenant daemon" "cannot create $TH/bin"
        state_add "dir host tenant-bin $TH/bin"
    fi
    TMPD=$(mktemp -d -p /tmp)
    tar -xzf "$EXTRAS" -C "$TMPD" || stop 5 "tenant daemon" "cannot unpack ${EXTRAS_GIVEN:-$EXTRAS}"
    members=$(extras_members)
    while IFS= read -r m; do
        name=${m#docker-rootless-extras/}
        install_tenant_file "$TMPD/$m" "$name"
    done <<<"$members"
    install_tenant_file "$SLIRP" slirp4netns
    if [[ ! -e $TH/bin/docker && ! -L $TH/bin/docker ]]; then
        [[ -n $DOCKER_CLI ]] || stop 5 "tenant daemon" "no docker CLI on the host for the setup tool"
        [[ ! -L $TH && ! -L $TH/bin ]] || stop 5 "tenant daemon" "refusing symlink in tenant home path ($TH/bin)"
        run as_tenant ln -s "$DOCKER_CLI" "$TH/bin/docker" || stop 5 "tenant daemon" "cannot link $TH/bin/docker"
        state_add "file host $TH/bin/docker"
    fi
    dataroot=$TH/.local/share/docker
    if [[ ! -e $dataroot ]]; then state_add "dataroot host $dataroot"; fi
    if [[ $DRY_RUN == 1 ]]; then
        detail "would run as $TENANT_USER: $TH/bin/dockerd-rootless-setuptool.sh install"
        note_created 5 "tenant daemon" "would install the rootless daemon and enable its user unit"
        DRY_PENDING=${DRY_PENDING:-"item 5"}
        return 0
    fi
    as_tenant "$TH/bin/dockerd-rootless-setuptool.sh" install || stop 5 "tenant daemon" "the setup tool failed"
    state_add "rootless host $TENANT_USER"
    for f in "${ROOTLESS_FILES[@]}"; do [[ -e $TH/bin/$f ]] || stop 5 "tenant daemon" "$TH/bin/$f missing after install"; done
    check_daemon_state || stop 5 "tenant daemon" "installed, but: $U5_MSG"
    note_created 5 "tenant daemon" "created: rootless daemon installed, unit enabled, cgroup v2 with systemd, live-restore off, seccomp on"
}

# ---------------------------------------------------------------------------
# Item 5, second part: the tenant manager's user.slice.
#
# The runner bind-mounts <tenant user manager>/user.slice read-only. systemd
# only makes that cgroup once a unit first lands in it, so on a fresh host
# (and again after every reboot) the bind source does not exist and the runner
# cannot start. A drop-in on the tenant's docker.service pulls the slice in
# and orders it before the daemon, so it is there before dockerd restarts the
# runner at boot; `systemctl --user start user.slice` makes it now. Nothing is
# ever created inside the cgroup tree by hand.

SLICE_DROPIN_TEXT=$'[Unit]\n# Written by stratum-host.sh: the runner bind-mounts this slice, so it must exist\n# before the daemon (and the runner it restarts) starts.\nWants=user.slice\nAfter=user.slice'
slice_dropin_dir() { printf '%s/.config/systemd/user/docker.service.d\n' "$TH"; }
slice_dropin() { printf '%s/stratum-slice.conf\n' "$(slice_dropin_dir)"; }
slice_cgroup() { printf '/sys/fs/cgroup/user.slice/user-%s.slice/user@%s.service/user.slice\n' "$TU" "$TU"; }
slice_path_safe() { # no symlink anywhere on the way to the drop-in
    [[ -n $TH && ! -L $TH && ! -L $TH/.config && ! -L $TH/.config/systemd && ! -L $TH/.config/systemd/user && ! -L $(slice_dropin_dir) ]]
}

U5S_MSG=''
check_slice() {
    local f cg have c missing=()
    f=$(slice_dropin); cg=$(slice_cgroup)
    slice_path_safe || { U5S_MSG="a symlink lies on the path to $f"; return 1; }
    [[ -f $f && ! -L $f ]] ||
        { U5S_MSG="$f is missing, so user.slice is not started before the tenant daemon after a reboot"; return 1; }
    [[ $(tenant_read_text "$f") == "$SLICE_DROPIN_TEXT" ]] || { U5S_MSG="$f is not the drop-in this script writes"; return 1; }
    [[ -d $cg ]] ||
        { U5S_MSG="$cg does not exist, so the runner's cgroup bind would fail (user.slice is not started in the tenant manager)"; return 1; }
    [[ -r $cg/cgroup.controllers ]] || { U5S_MSG="cannot read $cg/cgroup.controllers"; return 1; }
    have=" $(cat -- "$cg/cgroup.controllers") "
    for c in cpu memory pids; do [[ $have == *" $c "* ]] || missing+=("$c"); done
    if [[ ${#missing[@]} -gt 0 ]]; then
        U5S_MSG="controllers missing from the tenant's user.slice: ${missing[*]} (available:${have% })"
        return 1
    fi
    U5S_MSG="drop-in in place; user.slice exists with controllers${have% }"
    return 0
}

prep_item5_slice() {
    dry_skip 5 "tenant cgroup slice" && return 0
    if check_slice; then item_line 5 "tenant cgroup slice" "already present: $U5S_MSG"; return 0; fi
    local why=$U5S_MSG f d
    f=$(slice_dropin); d=$(slice_dropin_dir)
    slice_path_safe || stop 5 "tenant cgroup slice" "$why"
    if [[ -e $f || -L $f ]]; then
        # An existing drop-in is completed, never rewritten: if it is ours the
        # slice is only not started yet; if it differs it is somebody's.
        [[ -f $f && ! -L $f && $(tenant_read_text "$f") == "$SLICE_DROPIN_TEXT" ]] ||
            stop 5 "tenant cgroup slice" "$f exists and differs; refusing to overwrite it"
    elif [[ $DRY_RUN == 1 ]]; then
        detail "would run as $TENANT_USER: write $f (Wants=user.slice, After=user.slice)"
    else
        as_tenant sh -c 'umask 022 && mkdir -p -- "$1" && printf "%s\n" "$2" > "$3"' _ "$d" "$SLICE_DROPIN_TEXT" "$f" ||
            stop 5 "tenant cgroup slice" "cannot write $f"
        state_add "slice host $TENANT_USER $f"
    fi
    if [[ $DRY_RUN == 1 ]]; then
        detail "would run as $TENANT_USER: systemctl --user daemon-reload; systemctl --user start user.slice"
        note_created 5 "tenant cgroup slice" "would write the drop-in and start user.slice ($why)"
        return 0
    fi
    tenant_systemctl daemon-reload || stop 5 "tenant cgroup slice" "systemctl --user daemon-reload failed"
    tenant_systemctl start user.slice || stop 5 "tenant cgroup slice" "systemctl --user start user.slice failed"
    check_slice || stop 5 "tenant cgroup slice" "written and started, but: $U5S_MSG"
    note_created 5 "tenant cgroup slice" "created: $U5S_MSG"
}

# Directories a dry run would have created, so that a directory inside one
# of them is not refused for a parent that is only missing because nothing
# was created.
DRY_MADE=()

make_root_dir() { # ITEM NAME PATH MODE SCOPE KIND
    local p=$3 parent d would=0
    parent=$(dirname -- "$p")
    if [[ $DRY_RUN == 1 ]]; then
        for d in "${DRY_MADE[@]}"; do [[ $d == "$parent" ]] && would=1; done
    fi
    [[ -d $parent || $would == 1 ]] || stop "$1" "$2" "parent of $p does not exist"
    run install -d -o root -g root -m "$4" "$p" || stop "$1" "$2" "cannot create $p"
    [[ $DRY_RUN == 1 ]] && DRY_MADE+=("$p")
    state_add "dir $5 $6 $p"
}

make_bridge() { # KIND PATH OWNER GROUP ACCESS DEFAULT
    run install -d -o "$3" -g "$4" -m 0700 "$2" || stop 6 "bridge directories" "cannot create $2"
    state_add "dir $PROJECT $1 $2"
    run setfacl -m "$5" "$2" || stop 6 "bridge directories" "setfacl on $2 failed"
    run setfacl -d -m "$6" "$2" || stop 6 "bridge directories" "default setfacl on $2 failed"
}

prep_item6() {
    dry_skip 6 "bridge directories" && return 0
    load_subids
    [[ -n $TMU && -n $NMU ]] || stop 6 "bridge directories" "mapped UIDs unknown"
    local made=0 lease runner pdir
    lease=$(lease_dir); runner=$(runner_dir); pdir=$(project_dir)
    if [[ ! -e $BRIDGE_PARENT ]]; then make_root_dir 6 "bridge directories" "$BRIDGE_PARENT" 0755 host bridge-parent; made=1; fi
    if [[ $DRY_RUN == 0 || -e $BRIDGE_PARENT ]]; then
        check_parent_dir "$BRIDGE_PARENT" || stop 6 "bridge directories" "$U6_MSG (existing directories are not changed)"
    fi
    if [[ ! -e $pdir ]]; then make_root_dir 6 "bridge directories" "$pdir" 0755 "$PROJECT" project-dir; made=1; fi
    if [[ $DRY_RUN == 0 || -e $pdir ]]; then
        check_parent_dir "$pdir" || stop 6 "bridge directories" "$U6_MSG"
    fi
    if [[ ! -e $lease ]]; then
        make_bridge lease "$lease" "$NMU" "$NMG" "u:$TU:x,u:$TMU:x" "u::rwx,g::---,o::---,u:$TMU:rwx,m::rwx"
        made=1
    fi
    if [[ ! -e $runner ]]; then
        make_bridge runner "$runner" "$TU" "$TG" "u:$NMU:x" "u::rwx,g::---,o::---,u:$NMU:rw,m::rwx"
        made=1
    fi
    if [[ $DRY_RUN == 1 ]]; then
        if ((made)); then note_created 6 "bridge directories" "would create the missing bridge directories and ACLs"
        else
            check_bridges || stop 6 "bridge directories" "$U6_MSG (existing directories are not changed)"
            item_line 6 "bridge directories" "already present: $U6_MSG"
        fi
        return 0
    fi
    check_bridges || stop 6 "bridge directories" "$U6_MSG (existing directories are not changed)"
    if ((made)); then note_created 6 "bridge directories" "created: $U6_MSG"
    else item_line 6 "bridge directories" "already present: $U6_MSG"; fi
}

prep_item8() {
    if [[ ${#IMAGES[@]} -eq 0 ]]; then item_line 8 "application images" "nothing to load (no --image given)"; return 0; fi
    dry_skip 8 "application images" && return 0
    local img before after new id
    for img in "${IMAGES[@]}"; do
        [[ -f $img && -r $img ]] || stop 8 "application images" "cannot read $img"
    done
    for img in "${IMAGES[@]}"; do
        if [[ $DRY_RUN == 1 ]]; then
            detail "would run as $TENANT_USER: docker load < $img (DOCKER_HOST=unix:///run/user/$TU/docker.sock)"
            continue
        fi
        before=$(tdocker image ls -q --no-trunc | sort -u) || stop 8 "application images" "cannot list images on the tenant daemon"
        # The archive is read by root and fed on stdin: the tenant user need not read it.
        tdocker load <"$img" >/dev/null || stop 8 "application images" "docker load of $img failed"
        after=$(tdocker image ls -q --no-trunc | sort -u) || stop 8 "application images" "cannot list images on the tenant daemon"
        new=$(comm -13 <(printf '%s\n' "$before") <(printf '%s\n' "$after") | sed '/^$/d')
        if [[ -z $new ]]; then
            item_line 8 "application images" "already present: $(basename -- "$img")"
        else
            for id in $new; do state_add "image host $id"; done
            note_created 8 "application images" "created: loaded $(basename -- "$img") as $(paste -sd ' ' - <<<"$new")"
        fi
    done
    [[ $DRY_RUN == 1 ]] && note_created 8 "application images" "would load ${#IMAGES[@]} archive(s)"
    return 0
}

do_prepare() {
    need_root
    need_cmds getent awk sed stat findmnt runuser systemctl loginctl useradd usermod getfacl setfacl \
        install sha256sum tar comm tac realpath mktemp seq
    req --tenant-user "$TENANT_USER"; req --node-user "$NODE_USER"
    req --bridge-parent "$BRIDGE_PARENT"; req --project "$PROJECT"; req --state-dir "$STATE_DIR"
    DOCKER_CLI=$(command -v docker || true)
    load_node || die "node daemon user $NODE_USER does not exist"
    [[ $DRY_RUN == 1 ]] && out "DRY RUN: nothing will be changed."
    state_init_rw
    prep_item1_unified
    prep_item2
    prep_item3
    prep_item4
    prep_item1_controllers
    prep_item5
    prep_item5_slice
    prep_item6
    prep_item8
    if ((CHANGED)); then
        if [[ $DRY_RUN == 1 ]]; then out "prepare (dry run): the items above marked 'would' would be created."
        else out "prepare: done; created items are recorded in $STATE_FILE."; fi
    else
        out "prepare: nothing to do; every item was already present. Nothing was changed."
    fi
}

# ---------------------------------------------------------------------------
# add-slots

write_unit() { # NAME
    local n=$1 unit tmp
    unit=$(slot_unit "$n")
    tmp=$(mktemp -- "$UNIT_DIR/.stratum-host.XXXXXX")
    {
        unit_header "$n"
        cat <<EOF
[Unit]
Description=Stratum workspace slot $PROJECT/$n
RequiresMountsFor=$SLOT_DIR $WS_ROOT
Before=user@$TU.service

[Mount]
What=$(slot_image "$n")
Where=$(slot_mount "$n")
Type=ext4
Options=loop,nodev,nosuid,noexec

[Install]
WantedBy=user@$TU.service
WantedBy=multi-user.target
EOF
    } >"$tmp"
    chmod 0644 -- "$tmp"
    mv -f -- "$tmp" "$UNIT_DIR/$unit"
}

# The image is made exclusively and never through a path another user could
# have pointed elsewhere: a unique name in the slot directory (mktemp creates
# it O_EXCL, root, 0600), hard-linked to its final name (ln -T fails if the
# name exists, symlink or not, and never follows one), then the temporary name
# is dropped. The result must be a regular, empty, root-owned file with one
# link (root: add-slots needs root); its device and inode are kept (SLOT_IMG_ID) and slot_image_is_ours
# checks them before every fallocate and mkfs. add-slots refuses a slot
# directory a non-root user can write (check_ws_dirs), so this is the second
# fence, not the first.
SLOT_IMG_ID=''
slot_image_is_ours() { # IMG
    [[ -f $1 && ! -L $1 ]] && [[ $(stat -c '%u %h %d:%i' -- "$1") == "$EUID 1 $SLOT_IMG_ID" ]]
}
make_slot_image() { # IMG NAME
    local img=$1 tmp
    tmp=$(mktemp -- "$SLOT_DIR/.$2.XXXXXX") || stop 7 "workspace slots" "cannot create a temporary image in $SLOT_DIR"
    TMP_IMG=$tmp
    [[ -f $tmp && ! -L $tmp && $(stat -c '%u %h %a %s' -- "$tmp") == "$EUID 1 600 0" ]] ||
        stop 7 "workspace slots" "$tmp is not a fresh root-owned 0600 file; image removed"
    SLOT_IMG_ID=$(stat -c '%d:%i' -- "$tmp")
    ln -T -- "$tmp" "$img" || stop 7 "workspace slots" "$img appeared while it was being made; refusing to use it"
    rm -f -- "$tmp" || stop 7 "workspace slots" "cannot remove $tmp"
    TMP_IMG=$img
    slot_image_is_ours "$img" || stop 7 "workspace slots" "$img is not the file just created; image removed"
}

create_slot() { # NAME
    local n=$1 img mnt unit size usable attempt=1 ok=0 pol alloc fsize
    img=$(slot_image "$n"); mnt=$(slot_mount "$n"); unit=$(slot_unit "$n")
    [[ ! -e $img && ! -L $img ]] || stop 7 "workspace slots" "$img exists but is not a healthy slot; resolve it by hand"
    [[ ! -e $mnt && ! -L $mnt ]] || stop 7 "workspace slots" "$mnt exists; refusing to reuse it"
    [[ ! -e $UNIT_DIR/$unit ]] || stop 7 "workspace slots" "$UNIT_DIR/$unit exists; refusing to overwrite it"
    if [[ $DRY_RUN == 1 ]]; then
        detail "would create $n: fallocate $img, mkfs.ext4 -m 0, measure f_bavail x f_frsize, enlarge up to $SLOT_ATTEMPTS times to reach $USABLE usable bytes"
        detail "would mount it at $mnt via $UNIT_DIR/$unit (Before= and WantedBy= user@$TU.service), root $TMU:$TMG 0700"
        CHANGED=1
        DRY_NEW_SLOTS+=("$n")
        return 0
    fi
    mkdir -m 0755 -- "$mnt" || stop 7 "workspace slots" "cannot create $mnt"
    TMP_MNTDIR=$mnt
    make_slot_image "$img" "$n"
    size=$USABLE
    while ((attempt <= SLOT_ATTEMPTS)); do
        slot_image_is_ours "$img" || stop 7 "workspace slots" "$img was replaced while it was being made; image removed"
        fallocate -l "$size" -- "$img" || stop 7 "workspace slots" "fallocate $img failed"
        # Disable discard and lazy inode/journal init so neither mke2fs nor
        # the kernel's ext4lazyinit thread (REQ_OP_WRITE_ZEROES -> loop
        # FALLOC_FL_PUNCH_HOLE) punches holes into the fallocated slot image.
        slot_image_is_ours "$img" || stop 7 "workspace slots" "$img was replaced while it was being made; image removed"
        mkfs.ext4 -q -F -m 0 -E nodiscard,lazy_itable_init=0,lazy_journal_init=0 "$img" || stop 7 "workspace slots" "mkfs.ext4 $img failed"
        mount -o loop,nodev,nosuid,noexec -- "$img" "$mnt" || stop 7 "workspace slots" "mount of $img failed"
        TMP_MOUNT=$mnt
        usable=$(usable_bytes "$mnt")
        detail "$n attempt $attempt: file $size bytes, usable $usable bytes (target $USABLE)"
        if ((usable >= USABLE)); then
            chown "$TMU:$TMG" -- "$mnt" || stop 7 "workspace slots" "cannot set the owner of $n's root"
            chmod 0700 -- "$mnt" || stop 7 "workspace slots" "cannot set the mode of $n's root"
            umount -- "$mnt" || stop 7 "workspace slots" "cannot unmount $mnt"
            TMP_MOUNT=''
            ok=1
            break
        fi
        umount -- "$mnt" || stop 7 "workspace slots" "cannot unmount $mnt"
        TMP_MOUNT=''
        size=$((size + (USABLE - usable) + USABLE / 100))
        size=$(( ((size + 4095) / 4096) * 4096 ))
        attempt=$((attempt + 1))
    done
    ((ok)) || stop 7 "workspace slots" "$n is below $USABLE usable bytes after $SLOT_ATTEMPTS attempts; image removed"
    fsize=$(stat -c %s -- "$img")
    alloc=$(( $(stat -c '%b * %B' -- "$img") ))
    ((alloc >= fsize)) || stop 7 "workspace slots" "$img is sparse; image removed"
    pol=$(cow_policy "$SLOT_DIR")
    if [[ $pol == need-C ]] && ! has_nocow "$img"; then stop 7 "workspace slots" "copy-on-write is on for $img; image removed"; fi
    # From here the slot is recorded and undo owns it.
    state_add "dir $PROJECT mountpoint $mnt"
    state_add "slot $PROJECT $n $img $mnt $unit"
    TMP_IMG='' TMP_MNTDIR=''
    if [[ ! -e $UNIT_DIR/user@$TU.service.wants ]]; then state_add "dir host wants $UNIT_DIR/user@$TU.service.wants"; fi
    write_unit "$n" || stop 7 "workspace slots" "cannot write $UNIT_DIR/$unit"
    systemctl daemon-reload || stop 7 "workspace slots" "systemctl daemon-reload failed"
    systemctl enable --now "$unit" || stop 7 "workspace slots" "systemctl enable --now $unit failed"
    slot_status "$n" || stop 7 "workspace slots" "created, but: $S_MSG"
    note_created 7 "workspace slots" "created $S_MSG"
}

do_add_slots() {
    need_root
    need_cmds getent awk sed stat findmnt losetup runuser systemctl systemd-escape fallocate mkfs.ext4 mount umount \
        lsattr chattr install tac realpath mktemp sort
    req --tenant-user "$TENANT_USER"; req --project "$PROJECT"; req --state-dir "$STATE_DIR"
    req --slot-dir "$SLOT_DIR"; req --workspace-root "$WS_ROOT"; req --slots "$SLOTS"; req --usable-size "$USABLE"
    load_tenant || die "tenant daemon user $TENANT_USER does not exist; run prepare first"
    subid_files_only || die "nsswitch.conf names a subid source other than files"
    load_subids
    [[ -n $TMU && -n $TMG ]] || die "the tenant daemon user has no single subordinate range; run prepare first"
    [[ $DRY_RUN == 1 ]] && out "DRY RUN: nothing will be changed."
    state_init_rw
    item_line 7 "workspace slots" "checked: tenant-mapped 65532 is $TMU:$TMG"

    local pol n i have names count
    # Slot directory: copy-on-write off.
    if [[ ! -e $SLOT_DIR ]]; then
        pol=$(cow_policy "$(dirname -- "$SLOT_DIR")") || stop 7 "workspace slots" "$(dirname -- "$SLOT_DIR") is on $(fs_type "$(dirname -- "$SLOT_DIR")"); supported: btrfs, ext4, xfs"
        make_root_dir 7 "workspace slots" "$SLOT_DIR" 0700 "$PROJECT" slot-dir
        if [[ $pol == need-C ]]; then run chattr +C "$SLOT_DIR" || stop 7 "workspace slots" "chattr +C $SLOT_DIR failed"; fi
        note_created 7 "workspace slots" "created slot directory $SLOT_DIR (copy-on-write ${pol/need-C/off})"
    fi
    if [[ ! -e $WS_ROOT ]]; then
        make_root_dir 7 "workspace slots" "$WS_ROOT" 0755 "$PROJECT" workspace-root
        note_created 7 "workspace slots" "created workspace root $WS_ROOT"
    fi
    if [[ ! -e $WS_ROOT/markers ]]; then
        run install -d -o "$TU" -g "$TG" -m 0700 "$WS_ROOT/markers" || stop 7 "workspace slots" "cannot create $WS_ROOT/markers"
        state_add "dir $PROJECT markers $WS_ROOT/markers"
        note_created 7 "workspace slots" "created $WS_ROOT/markers (owner $TENANT_USER, 0700)"
    fi
    if [[ $DRY_RUN == 0 ]] || [[ -e $SLOT_DIR && -e $WS_ROOT && -e $WS_ROOT/markers ]]; then
        check_ws_dirs || stop 7 "workspace slots" "$U7_MSG (existing directories are not changed)"
    fi
    ensure_slot_roots

    names=$(existing_slots)
    count=0
    for n in $names; do
        count=$((count + 1))
        slot_status "$n" || stop 7 "workspace slots" "existing slot unhealthy: $S_MSG"
        item_line 7 "workspace slots" "already present: $S_MSG"
    done
    if ((count >= SLOTS)); then
        ((count > SLOTS)) && out "note: $count slots exist, more than the $SLOTS requested; none is removed."
        ensure_slot_dirs
        if ((CHANGED == 0)); then out "add-slots: nothing to do; $count slot(s) present. Nothing was changed."; fi
        slots_next_steps
        return 0
    fi
    i=0
    while ((count < SLOTS)); do
        have=0
        for n in $names; do [[ $n == "slot$i" ]] && have=1; done
        if ((have == 0)); then
            create_slot "slot$i"
            count=$((count + 1))
        fi
        i=$((i + 1))
    done
    ensure_slot_dirs
    if [[ $DRY_RUN == 1 ]]; then out "add-slots (dry run): the slots above marked 'would' would be created."
    else
        out "add-slots: done; $count slot(s) present. Members are told the usable size, never the file size."
        slots_next_steps
    fi
}

# What the operator sets after add-slots: the runner learns its slots from
# the tenant project's env file, not from this script.
slots_next_steps() {
    local n list=''
    for n in $(existing_slots); do list=${list:+$list,}$n; done
    [[ -n $list ]] || return 0
    out "next, in the tenant project's env file (deploy/tenant-compose.workspace.yml reads it):"
    detail "STRATUM_WORKSPACE_ROOT=$WS_ROOT"
    detail "STRATUM_SLOTS=$list"
    [[ -z $AUTH_ROOT ]] || detail "STRATUM_WORKSPACE_AUTH_ROOT=$AUTH_ROOT"
    [[ -z $CACHE_ROOT ]] || detail "STRATUM_WORKSPACE_CACHE_ROOT=$CACHE_ROOT"
    [[ -z $SKILLS_ROOT ]] || detail "STRATUM_WORKSPACE_MEMBER_SKILLS_ROOT=$SKILLS_ROOT"
    out "then restart the tenant project with the workspace override (as the tenant daemon user):"
    detail "docker compose -f deploy/tenant-compose.yml -f deploy/tenant-compose.workspace.yml --env-file <tenant env file> up -d"
    out "the node's limits.workspace_bytes_per_tenant must be $USABLE, the --usable-size given here: a slot below it is never reserved."
}

# ---------------------------------------------------------------------------
# undo

UNDO_FAILED=0
undo_line() { item_line "$1" "$2" "$3"; }
undo_fail() { item_line "$1" "$2" "FAILED: $3"; UNDO_FAILED=1; }

expected_dir() { # SCOPE KIND [PATH] -> the path this record must have, from the arguments
    case $2 in
        bridge-parent) printf '%s\n' "$BRIDGE_PARENT" ;;
        project-dir) [[ -n $BRIDGE_PARENT ]] && project_dir ;;
        lease) [[ -n $BRIDGE_PARENT ]] && lease_dir ;;
        runner) [[ -n $BRIDGE_PARENT ]] && runner_dir ;;
        slot-dir) printf '%s\n' "$SLOT_DIR" ;;
        workspace-root) printf '%s\n' "$WS_ROOT" ;;
        markers) [[ -n $WS_ROOT ]] && printf '%s/markers\n' "$WS_ROOT" ;;
        tenant-bin) [[ -n $TH ]] && printf '%s/bin\n' "$TH" ;;
        wants) [[ -n $TU ]] && printf '%s/user@%s.service.wants\n' "$UNIT_DIR" "$TU" ;;
        auth-root) [[ -n $AUTH_ROOT ]] && printf '%s\n' "$AUTH_ROOT" ;;
        cache-root) [[ -n $CACHE_ROOT ]] && printf '%s\n' "$CACHE_ROOT" ;;
        member-skills-root) [[ -n $SKILLS_ROOT ]] && printf '%s\n' "$SKILLS_ROOT" ;;
        # <root>/<slot>: the root comes from the arguments, the slot name from the record.
        slot-auth|slot-cache|slot-member-skills)
            local r
            r=$(root_of "${2#slot-}")
            [[ -n $r && -n ${3:-} && $(dirname -- "$3") == "$r" ]] && valid_slot "$(basename -- "$3")" && printf '%s\n' "$3" ;;
        *) return 1 ;;
    esac
}

# The runner keeps scratch in markers/: reports/<slot>.json, written by a
# wipe or check container, and .tmp-* files left by an interrupted marker
# write. undo clears them so markers/ can be removed, but only when nothing
# else is there: a marker names an owner whose data may still exist, and is
# removed only with its slot (undo_slot).
clear_runner_scratch() { # ITEM NAME MARKERS_DIR
    local item=$1 name=$2 m=$3 reports=$3/reports f
    [[ -z $(find "$m" -mindepth 1 -maxdepth 1 ! -name reports ! -name '.tmp-*' -print -quit) ]] || return 0
    if [[ -e $reports || -L $reports ]]; then
        [[ -d $reports && ! -L $reports ]] || return 0
        [[ -z $(find "$reports" -mindepth 1 -maxdepth 1 \( ! -name '*.json' -o -type d \) -print -quit) ]] || return 0
    fi
    [[ -n $(find "$m" -mindepth 1 -maxdepth 1 -print -quit) ]] || return 0
    if [[ -d $reports ]]; then
        if [[ $DRY_RUN == 1 ]]; then
            while IFS= read -r -d '' f; do PLANNED_FILES+=("$f"); done < <(find "$reports" -mindepth 1 -maxdepth 1 -name '*.json' ! -type d -print0)
            PLANNED_FILES+=("$reports")
        fi
        run find "$reports" -mindepth 1 -maxdepth 1 -name '*.json' ! -type d -delete ||
            { undo_fail "$item" "$name" "cannot clear $reports"; return 0; }
        run rmdir -- "$reports" || { undo_fail "$item" "$name" "rmdir $reports failed"; return 0; }
    fi
    if [[ $DRY_RUN == 1 ]]; then
        while IFS= read -r -d '' f; do PLANNED_FILES+=("$f"); done < <(find "$m" -mindepth 1 -maxdepth 1 -name '.tmp-*' ! -type d -print0)
    fi
    run find "$m" -mindepth 1 -maxdepth 1 -name '.tmp-*' ! -type d -delete ||
        { undo_fail "$item" "$name" "cannot clear $m"; return 0; }
    undo_line "$item" "$name" "$(verb clear cleared) the runner's scratch in $m (report files and unfinished marker writes; no marker)"
}

# 0 if PATH holds anything a dry run has not already planned to remove, so
# that a dry run counts a directory as empty once its planned removals are done.
has_other_children() { # PATH
    local c d planned
    while IFS= read -r -d '' c; do
        planned=0
        for d in "${WOULD_REMOVE[@]}" "${PLANNED_FILES[@]}"; do [[ $d == "$c" ]] && planned=1; done
        ((planned)) || return 0
    done < <(find "$1" -mindepth 1 -maxdepth 1 -print0)
    return 1
}

undo_dir_record() { # ITEM NAME SCOPE KIND PATH
    local item=$1 name=$2 scope=$3 kind=$4 p=$5 want
    want=$(expected_dir "$scope" "$kind" "$p" || true)
    if [[ -z $want || $want != "$p" ]]; then
        undo_fail "$item" "$name" "recorded $kind $p does not match the arguments given (${want:-none}); left in place"
        return 0
    fi
    if [[ ! -e $p ]]; then state_del "dir $scope $kind $p"; undo_line "$item" "$name" "already gone: $p"; return 0; fi
    [[ -d $p && ! -L $p ]] || { undo_fail "$item" "$name" "$p is not a directory; left in place"; return 0; }
    if [[ $kind == markers ]]; then clear_runner_scratch "$item" "$name" "$p"; fi
    if has_other_children "$p"; then
        if [[ $kind == slot-auth || $kind == slot-cache || $kind == slot-member-skills ]]; then
            # Member data (credentials, cache, skills): never deleted here, with or without --delete-slots-with-tenant-data.
            # Fails in a dry run too, so the dry run exits as the real run will.
            undo_fail "$item" "$name" "$p holds a member's files; left in place. Wipe the slot first (stratum member wipe-workspace): this script never deletes their contents"
            return 0
        fi
        if [[ $DRY_RUN == 1 ]]; then
            undo_line "$item" "$name" "would remove $p if the steps above leave it empty (it is not empty now)"
            WOULD_REMOVE_IF+=("$p")
            return 0
        fi
        undo_fail "$item" "$name" "$p is not empty; left in place (its contents were not made by this script)"
        return 0
    fi
    run rmdir -- "$p" || { undo_fail "$item" "$name" "rmdir $p failed"; return 0; }
    if [[ $DRY_RUN == 1 ]]; then WOULD_REMOVE+=("$p"); fi
    state_del "dir $scope $kind $p"
    undo_line "$item" "$name" "$(verb remove removed) $p"
}

verb() { if [[ $DRY_RUN == 1 ]]; then printf 'would %s' "$1"; else printf '%s' "$2"; fi; }

# Names of the slots this run removed (or, in a dry run, would remove): their
# per-slot directories go with them.
REMOVED_SLOTS=()
# Dry run: files (images, markers) it would delete, so that a directory they
# leave empty is counted as emptied.
PLANNED_FILES=()

undo_slot() { # SCOPE NAME IMG MNT UNIT
    local scope=$1 n=$2 img=$3 mnt=$4 unit=$5 rec="slot $1 $2 $3 $4 $5"
    if [[ -z $SLOT_DIR || -z $WS_ROOT || $img != "$(slot_image "$n")" || $mnt != "$(slot_mount "$n")" || $unit != "$(slot_unit "$n")" ]]; then
        undo_fail 7 "workspace slots" "$n: recorded paths do not match --slot-dir/--workspace-root; left in place"
        return 0
    fi
    if [[ -f $UNIT_DIR/$unit && $(head -n1 -- "$UNIT_DIR/$unit") != "$(unit_header "$n")" ]]; then
        undo_fail 7 "workspace slots" "$n: $UNIT_DIR/$unit is not this script's unit; left in place"
        return 0
    fi
    if slot_holds_data "$n"; then
        if [[ $DELETE_SLOT_DATA != 1 ]]; then
            undo_fail 7 "workspace slots" "$n holds tenant data or a marker (or is not mounted, so it cannot be checked); left in place. Deleting it is NOT reversible: only --delete-slots-with-tenant-data does it"
            return 0
        fi
        undo_line 7 "workspace slots" "$n holds data or a marker; deleting it because --delete-slots-with-tenant-data was given"
    fi
    if [[ -f $UNIT_DIR/$unit ]]; then
        run systemctl disable --now "$unit" || { undo_fail 7 "workspace slots" "$n: cannot stop $unit (in use?)"; return 0; }
        run rm -f -- "$UNIT_DIR/$unit"
        run systemctl daemon-reload
    fi
    if findmnt -n --mountpoint "$mnt" >/dev/null 2>&1; then
        run umount -- "$mnt" || { undo_fail 7 "workspace slots" "$n: cannot unmount $mnt"; return 0; }
    fi
    if [[ -e $WS_ROOT/markers/$n ]]; then
        run rm -f -- "$WS_ROOT/markers/$n"
        if [[ $DRY_RUN == 1 ]]; then PLANNED_FILES+=("$WS_ROOT/markers/$n"); fi
    fi
    if [[ -f $img ]]; then
        run rm -f -- "$img"
        if [[ $DRY_RUN == 1 ]]; then PLANNED_FILES+=("$img"); fi
    fi
    if [[ -d $mnt ]]; then
        run rmdir -- "$mnt" || { undo_fail 7 "workspace slots" "$n: $mnt not empty after unmount"; return 0; }
        if [[ $DRY_RUN == 1 ]]; then WOULD_REMOVE+=("$mnt"); fi
    fi
    state_del "$rec"
    state_del "dir $scope mountpoint $mnt"
    REMOVED_SLOTS+=("$n")
    undo_line 7 "workspace slots" "$(verb remove removed) $n (unit, image, mount point); its space is released"
}

WOULD_REMOVE=()
WOULD_REMOVE_IF=()
# A dry run ends with one line listing the directories it would remove, so
# the list is not lost in a long output (alpha.20 finding).
dry_summary() {
    [[ $DRY_RUN == 1 ]] || return 0
    out "would remove directories: ${WOULD_REMOVE[*]:-none}"
    if ((${#WOULD_REMOVE_IF[@]})); then out "would also remove, if the steps above leave them empty: ${WOULD_REMOVE_IF[*]}"; fi
}

slot_recorded() { # SCOPE NAME -> 0 if the state file still records that slot
    [[ -f $STATE_FILE ]] || return 1
    awk -v s="$1" -v n="$2" '$1 == "slot" && $2 == s && $3 == n {f = 1} END {exit !f}' "$STATE_FILE"
}

# The per-slot directories of slots that are gone, or in this run were (or in
# a dry run would be) removed. NAME... limits it to those slots. Only ever an
# rmdir of an empty directory (undo_dir_record).
undo_slot_dirs() { # [NAME...]
    local scope kind p n only=" $* "
    while read -r _ scope kind p; do
        [[ $scope == "$PROJECT" ]] || continue
        case $kind in slot-auth|slot-cache|slot-member-skills) ;; *) continue ;; esac
        n=$(basename -- "$p")
        [[ $# -eq 0 || $only == *" $n "* ]] || continue
        # Only a slot this run removed, or one that is already gone (no image,
        # no mount point), gives up its directories. A live slot that the
        # state file does not record (hand-made, adopted) keeps them.
        if [[ " ${REMOVED_SLOTS[*]:-} " != *" $n "* ]]; then
            if slot_recorded "$scope" "$n" || [[ -e $(slot_image "$n") || -L $(slot_image "$n") || -e $(slot_mount "$n") || -L $(slot_mount "$n") ]]; then continue; fi
        fi
        undo_dir_record 7 "workspace slots" "$scope" "$kind" "$p"
    done < <(state_records dir)
}

# ---------------------------------------------------------------------------
# Bridge directories in service. The lease bridge is mounted by the node's
# proxy (node daemon) and by the runner (tenant daemon); the runner bridge by
# the node and the runner. Removing one under a running container leaves the
# container on a deleted inode, so `undo` removes bridges only with
# --with-bridges, and then only when no container on any daemon mounts them.

MOUNTS_LOADED=0
MOUNTS_FAIL=''
MOUNT_SOURCES=()   # "<daemon> <host path>", one per mount of every container

# One function per daemon, so that a test can replace them.
daemon_tenant() { tdocker "$@"; }
daemon_node() {
    local sock=${NODE_SOCKET:-/run/user/${NU:-unknown}/docker.sock}
    [[ -n $DOCKER_CLI ]] || { echo "no docker CLI found" >&2; return 1; }
    [[ -n $NU ]] || { echo "node daemon user $NODE_USER does not exist" >&2; return 1; }
    [[ -S $sock && ! -L $sock ]] || { echo "node daemon socket $sock is missing" >&2; return 1; }
    as_node env DOCKER_HOST="unix://$sock" "$DOCKER_CLI" "$@"
}
# Read-only listing only (ps, inspect): the script changes nothing on this daemon.
daemon_rootful() { "$DOCKER_CLI" -H "unix://$ROOTFUL_SOCKET" "$@"; }

list_daemon_mounts() { # LABEL FUNCTION
    local label=$1 fn=$2 ids srcs line
    local -a idl=()
    if ! ids=$("$fn" ps -aq 2>/dev/null); then
        MOUNTS_FAIL+="${MOUNTS_FAIL:+; }the $label daemon's containers cannot be listed"
        return 0
    fi
    [[ -n $ids ]] || return 0
    mapfile -t idl <<<"$ids"
    if ! srcs=$("$fn" inspect -f '{{range .Mounts}}{{println .Source}}{{end}}' "${idl[@]}" 2>/dev/null); then
        MOUNTS_FAIL+="${MOUNTS_FAIL:+; }the $label daemon's containers cannot be inspected"
        return 0
    fi
    while IFS= read -r line; do
        [[ -z $line ]] || MOUNT_SOURCES+=("$label $line")
    done <<<"$srcs"
}

# Fail closed: a daemon that cannot be listed leaves MOUNTS_FAIL set, and then
# no bridge is removed.
load_mounts() {
    [[ $MOUNTS_LOADED == 1 ]] && return 0
    MOUNTS_LOADED=1
    list_daemon_mounts tenant daemon_tenant
    list_daemon_mounts node daemon_node
    if [[ -S $ROOTFUL_SOCKET ]]; then list_daemon_mounts rootful daemon_rootful; fi
    return 0
}

# True when A is B, below B, or above B.
path_overlaps() { # A B
    [[ $1 == "$2" || $1 == "$2"/* || $2 == "$1"/* ]]
}

# Prints "<daemon> <source>" and returns 0 when a container mounts PATH, below
# it, or a directory above it; 1 when none does. Both sides are compared as
# written and with every symlink resolved, so a mount made through an alias of
# the bridge path (a symlinked parent, or a symlink to the bridge) is matched.
bridge_blocker() { # PATH
    local p=$1 e src rp rsrc
    rp=$(realpath -m -- "$p" 2>/dev/null) || rp=$p
    for e in "${MOUNT_SOURCES[@]}"; do
        src=${e#* }
        rsrc=$(realpath -m -- "$src" 2>/dev/null) || rsrc=$src
        if path_overlaps "$p" "$src" || path_overlaps "$rp" "$rsrc" ||
            path_overlaps "$p" "$rsrc" || path_overlaps "$rp" "$src"; then
            printf '%s\n' "$e"
            return 0
        fi
    done
    return 1
}

undo_bridge_record() { # SCOPE KIND PATH
    local scope=$1 kind=$2 p=$3 hit
    if [[ $WITH_BRIDGES != 1 ]]; then
        # Kept by design, not a failure: the node may be in service.
        if [[ -e $p || -L $p ]]; then undo_line 6 "bridge directories" "kept (in service): $p; pass --with-bridges to remove"
        else undo_line 6 "bridge directories" "kept: $p is not present; its record stays, pass --with-bridges to clear it"; fi
        return 0
    fi
    load_mounts
    if [[ -n $MOUNTS_FAIL ]]; then
        undo_fail 6 "bridge directories" "$p left in place: $MOUNTS_FAIL, so a container may still mount it"
        return 0
    fi
    if hit=$(bridge_blocker "$p"); then
        undo_fail 6 "bridge directories" "$p left in place: a container on the ${hit%% *} daemon mounts ${hit#* }"
        return 0
    fi
    undo_dir_record 6 "bridge directories" "$scope" "$kind" "$p"
}

do_undo() {
    need_root
    need_cmds awk sed stat findmnt losetup runuser systemctl systemd-escape loginctl userdel usermod tac realpath mktemp find
    req --state-dir "$STATE_DIR"
    [[ -n $PROJECT || $UNDO_HOST == 1 ]] || die "undo needs --project, --host or both"
    state_dir_safe
    STATE_FILE=$STATE_DIR/$STATE_NAME
    [[ -f $STATE_FILE ]] || { out "undo: no state file at $STATE_FILE; nothing was recorded, nothing to undo."; dry_summary; return 0; }
    DOCKER_CLI=$(command -v docker || true)
    if [[ -n $TENANT_USER ]]; then load_tenant || true; load_subids; fi
    if [[ $WITH_BRIDGES == 1 ]]; then load_node || true; fi
    [[ $DRY_RUN == 1 ]] && out "DRY RUN: nothing will be changed."

    local scope kind p rec n img mnt unit u start id f any
    # Project scope: item 7 then item 6. The bridges are kept unless --with-bridges.
    if [[ -n $PROJECT ]]; then
        while read -r _ scope n img mnt unit; do
            [[ $scope == "$PROJECT" ]] || continue
            undo_slot "$scope" "$n" "$img" "$mnt" "$unit"
        done < <(state_records slot)
        undo_slot_dirs
        while read -r _ scope kind p; do
            [[ $scope == "$PROJECT" ]] || continue
            case $kind in
                markers|workspace-root|slot-dir|auth-root|cache-root|member-skills-root)
                    undo_dir_record 7 "workspace slots" "$scope" "$kind" "$p" ;;
            esac
        done < <(state_records dir)
        while read -r _ scope kind p; do
            [[ $scope == "$PROJECT" ]] || continue
            case $kind in
                lease|runner|project-dir) undo_bridge_record "$scope" "$kind" "$p" ;;
            esac
        done < <(state_records dir)
    fi

    if [[ $UNDO_HOST == 1 ]]; then
        # Host-wide items only when no project's records remain.
        any=$(awk '($1 == "slot" || $1 == "dir") && $2 != "host"' "$STATE_FILE" | head -n1 || true)
        # A dry run changes nothing, so it stops where the real run would: when
        # a step above failed, or a bridge record is kept (no --with-bridges).
        if [[ $DRY_RUN == 1 ]]; then
            any=''
            if ((UNDO_FAILED)); then any='a step above failed'
            elif [[ $WITH_BRIDGES != 1 ]]; then
                any=$(awk -v p="$PROJECT" '$1 == "dir" && $2 == p && ($3 == "lease" || $3 == "runner" || $3 == "project-dir") {print; exit}' "$STATE_FILE" || true)
            fi
        fi
        if [[ -n $any ]]; then
            undo_fail - "host-wide items" "project records remain (e.g. '$any'); undo each project first (its bridge directories need --with-bridges)"
            out "undo: stopped before host-wide items."
            dry_summary
            return 1
        fi
        [[ -n $TENANT_USER ]] || die "undo --host needs --tenant-user"
        # Item 8.
        while read -r _ _ id; do
            if [[ -z $TU ]] || ! tdocker image inspect "$id" >/dev/null 2>&1; then
                state_del "image host $id"; undo_line 8 "application images" "already gone: $id"; continue
            fi
            run tdocker image rm "$id" || { undo_fail 8 "application images" "cannot remove $id (in use?)"; continue; }
            state_del "image host $id"
            undo_line 8 "application images" "$(verb remove removed) $id"
        done < <(state_records image)
        # Item 7: the user manager's .wants directory that enabling slot units created.
        while read -r _ scope kind p; do
            [[ $scope == host && $kind == wants ]] || continue
            undo_dir_record 7 "workspace slots" host wants "$p"
        done < <(state_records dir)
        # Item 6: the shared bridge parent.
        while read -r _ scope kind p; do
            [[ $scope == host && $kind == bridge-parent ]] || continue
            undo_dir_record 6 "bridge directories" host bridge-parent "$p"
        done < <(state_records dir)
        # Item 5, tenant cgroup slice (made after the daemon, so undone before it).
        while read -r _ _ u f; do
            if [[ $u != "$TENANT_USER" || -z $TU || $f != "$(slice_dropin)" ]]; then
                undo_fail 5 "tenant cgroup slice" "record for $u ($f) does not match --tenant-user; left in place"; continue
            fi
            slice_path_safe || { undo_fail 5 "tenant cgroup slice" "a symlink lies on the path to $f; left in place"; continue; }
            if [[ -e $f || -L $f ]]; then run as_tenant rm -f -- "$f"; fi
            if [[ -d $(slice_dropin_dir) ]]; then run as_tenant rmdir -- "$(slice_dropin_dir)" 2>/dev/null || true; fi
            run tenant_systemctl daemon-reload 2>/dev/null || true
            state_del "slice host $u $f"
            undo_line 5 "tenant cgroup slice" "$(verb remove removed) the docker.service drop-in $f (a running user.slice is left; it goes with the manager)"
        done < <(state_records slice)
        # Item 5.
        while read -r _ _ u; do
            [[ $u == "$TENANT_USER" && -n $TU ]] || { undo_fail 5 "tenant daemon" "record for $u does not match --tenant-user"; continue; }
            local ctrs
            if ! ctrs=$(tdocker ps -aq); then
                undo_fail 5 "tenant daemon" "cannot list the tenant daemon's containers (is it running?); nothing removed"
                dry_summary
                return 1
            fi
            if [[ -n $ctrs ]]; then
                undo_fail 5 "tenant daemon" "the tenant daemon still has containers; remove them first"
                dry_summary
                return 1
            fi
            run as_tenant "$TH/bin/dockerd-rootless-setuptool.sh" uninstall || { undo_fail 5 "tenant daemon" "the setup tool's uninstall failed"; dry_summary; return 1; }
            state_del "rootless host $u"
            undo_line 5 "tenant daemon" "$(verb uninstall uninstalled) the rootless daemon (setup tool's uninstall)"
        done < <(state_records rootless)
        while read -r _ _ p; do
            if [[ -z $TH || $p != "$TH/.local/share/docker" ]]; then undo_fail 5 "tenant daemon" "recorded data root $p does not match the tenant home"; continue; fi
            if [[ $DRY_RUN == 0 && -n $(state_records rootless) ]]; then undo_fail 5 "tenant daemon" "data root kept: the daemon is still installed"; continue; fi
            if [[ -L $TH || -L $TH/.local || -L $TH/.local/share || -L $p ]]; then
                undo_fail 5 "tenant daemon" "refusing symlink in tenant data root path $p"; continue
            fi
            if [[ -e $p ]]; then
                run as_tenant rm -rf --one-file-system -- "$p"
                if [[ $DRY_RUN == 1 ]]; then WOULD_REMOVE+=("$p"); fi
            fi
            state_del "dataroot host $p"
            undo_line 5 "tenant daemon" "$(verb remove removed) data root $p (and the images in it)"
        done < <(state_records dataroot)
        while read -r _ _ f; do
            if [[ -z $TH || $(dirname -- "$f") != "$TH/bin" ]]; then undo_fail 5 "tenant daemon" "recorded file $f is not in the tenant's bin; left in place"; continue; fi
            if [[ -L $TH || -L $TH/bin ]]; then undo_fail 5 "tenant daemon" "refusing symlink in tenant bin path"; continue; fi
            if [[ -e $f || -L $f ]]; then run as_tenant rm -f -- "$f"; fi
            state_del "file host $f"
            undo_line 5 "tenant daemon" "$(verb remove removed) $f"
        done < <(state_records file)
        while read -r _ scope kind p; do
            [[ $scope == host && $kind == tenant-bin ]] || continue
            undo_dir_record 5 "tenant daemon" host tenant-bin "$p"
        done < <(state_records dir)
        # Item 4.
        while read -r _ _ u; do
            [[ $u == "$TENANT_USER" ]] || { undo_fail 4 lingering "record for $u does not match --tenant-user"; continue; }
            run loginctl disable-linger "$u" || { undo_fail 4 lingering "disable-linger failed"; continue; }
            state_del "linger host $u"
            undo_line 4 lingering "$(verb disable disabled) lingering for $u"
        done < <(state_records linger)
        # Item 3.
        while read -r _ _ u start; do
            [[ $u == "$TENANT_USER" && $start =~ ^[0-9]+$ ]] || { undo_fail 3 "subordinate ranges" "record for $u does not match"; continue; }
            run usermod --del-subuids "$start-$((start + 65535))" --del-subgids "$start-$((start + 65535))" "$u" ||
                { undo_fail 3 "subordinate ranges" "usermod failed"; continue; }
            state_del "subids host $u $start"
            undo_line 3 "subordinate ranges" "$(verb remove removed) range $start+65536 (reversible with care: files left under those numeric owners stay until deleted; never reissue the range while they exist)"
        done < <(state_records subids)
        # Item 2.
        while read -r _ _ u p; do
            [[ $u == "$TENANT_USER" && $p == "$TH" ]] || { undo_fail 2 "tenant daemon user" "record for $u ($p) does not match"; continue; }
            if [[ $DRY_RUN == 0 && ( -n $(state_records rootless) || -n $(state_records linger) ) ]]; then
                undo_fail 2 "tenant daemon user" "kept: items 4 or 5 are not undone"; continue
            fi
            if [[ -n $TU ]] && systemctl is-active --quiet "user@$TU.service"; then
                run loginctl terminate-user "$u" || true
            fi
            run userdel -r "$u" || { undo_fail 2 "tenant daemon user" "userdel failed"; continue; }
            if [[ $DRY_RUN == 1 ]]; then WOULD_REMOVE+=("$p"); fi
            state_del "user host $u $p"
            undo_line 2 "tenant daemon user" "$(verb remove removed) $u and its home $p"
        done < <(state_records user)
    fi

    dry_summary
    if ((UNDO_FAILED)); then out "undo: some items were left in place (see FAILED lines)"; return 1; fi
    out "undo: done."
    return 0
}

# remove-slots: undo_slot for the named slots of --project, and their per-slot
# directories. It reads no other record and touches no bridge directory.
do_remove_slots() {
    need_root
    need_cmds awk sed stat findmnt umount systemctl systemd-escape tac realpath mktemp find
    req --project "$PROJECT"; req --state-dir "$STATE_DIR"; req --slot-dir "$SLOT_DIR"; req --workspace-root "$WS_ROOT"
    [[ ${#SLOT_NAMES[@]} -gt 0 ]] || die "remove-slots needs at least one --slot"
    state_dir_safe
    STATE_FILE=$STATE_DIR/$STATE_NAME
    [[ $DRY_RUN == 1 ]] && out "DRY RUN: nothing will be changed."
    local n scope sn img mnt unit found seen=' '
    for n in "${SLOT_NAMES[@]}"; do
        [[ $seen != *" $n "* ]] || continue
        seen+="$n "
        found=0
        while read -r _ scope sn img mnt unit; do
            [[ $scope == "$PROJECT" && $sn == "$n" ]] || continue
            found=1
            undo_slot "$scope" "$sn" "$img" "$mnt" "$unit"
        done < <(state_records slot)
        if ((found == 0)); then
            if [[ -e $(slot_image "$n") || -L $(slot_image "$n") || -e $(slot_mount "$n") ]]; then
                undo_fail 7 "workspace slots" "$n is not recorded for project $PROJECT (this script did not make it); left in place"
            elif ! state_records dir | awk -v p="$PROJECT" -v n="$n" '$2 == p && $3 ~ /^slot-/ {k = $4; sub(/.*\//, "", k); if (k == n) f = 1} END {exit !f}'; then
                undo_line 7 "workspace slots" "$n: already gone (no record, image or mount point)"
            fi
        fi
    done
    undo_slot_dirs "${SLOT_NAMES[@]}"
    dry_summary
    if ((UNDO_FAILED)); then out "remove-slots: some items were left in place (see FAILED lines)"; return 1; fi
    if [[ $DRY_RUN == 0 ]]; then
        out "remove-slots: done. Take ${SLOT_NAMES[*]} out of STRATUM_SLOTS (and lower the slot count) in the tenant env file, then recreate the runner."
    else
        out "remove-slots (dry run): nothing was changed."
    fi
    return 0
}

# ---------------------------------------------------------------------------
# node-daemon: a rootless Docker daemon for the NODE account.
#
#   node-daemon check                      read-only; one PASS/WARN/FAIL line per fact; exit 1 on any FAIL
#   node-daemon prepare [--dry-run]        make the daemon only when the account has none
#   node-daemon load-image [--dry-run] --image-sha256 HEX FILE
#
# Everything here is new code. It calls the shared helpers above (as_user,
# load_node, daemon_node, verify_inputs, state_init_rw, ...) and edits none of
# them, and `check`, `prepare` and `undo` never reach it: main() hands over
# before parse_args and only for the word node-daemon.
#
# Rules this block keeps (the first four are the ones the tenant code keeps):
#  - Root never reads, hashes or executes a file under the node home. Every
#    probe, hash, copy and run there is the node user's own, through as_node
#    (runuser with a clean environment and a constant PATH), and each tool that
#    answers a question root acts on is named by absolute path, because the
#    node user's own bin comes first on that PATH.
#  - The node account stays nologin. XDG_RUNTIME_DIR is as_user's explicit
#    /run/user/<uid>, which exists because lingering keeps the user manager up.
#  - A daemon this command did not make is never reinstalled, reconfigured or
#    restarted: prepare reports "already present, nothing changed" (when it
#    passes the checks) or refuses (when it does not).
#  - What this command made is recorded in its own file,
#    $STATE_DIR/stratum-node-daemon.state, not in stratum-host.state, so that
#    `undo` (which reads only the latter) never acts on it. Each record is
#    written BEFORE the thing it names is made: a record for something absent
#    is harmless, a thing with no record would look like someone else's.
#  - There is no node-daemon undo. Removing a daemon safely means stopping it,
#    which must never happen while it has running containers, and removing the
#    unit, the data root and lingering only if they were made here. That is not
#    small, so it is left out; deploy/host/README.md says how to do it by hand.

ND_STATE_NAME=stratum-node-daemon.state
ND_FILES=(dockerd-rootless-setuptool.sh dockerd-rootless.sh rootlesskit slirp4netns docker)
ND_SUB='' ND_FILE='' ND_IMAGE_SHA=''
ND_EXPECT=()
ND_IMGS=() ND_BEFORE=()
ND_FAILS=0
ND_MSG=''
# 1 when the node account has a daemon this command did not make: its problems are
# reported as warnings and nothing about it is ever changed or refused for them.
ND_ADOPTED=0

nd_usage() {
    cat <<EOF
Usage: $PROG node-daemon <check|prepare|load-image> [options] [FILE]

  check       Read-only: lingering, cgroup v2 delegation, the installed files and the
              daemon (user unit, docker info). Exit 1 if any line is FAIL.
  prepare     Give the node account a rootless Docker daemon, only when it has none.
              A daemon that is already there is never changed.
  load-image  Load one verified image archive (FILE) into the node account's daemon.

Options:
  --node-user NAME            the node account [STRATUM_NODE_USER]
  --state-dir PATH            root-owned directory for stratum-node-daemon.state [STRATUM_STATE_DIR]
  --node-socket PATH          the daemon's socket (default /run/user/<uid>/docker.sock)
  --rootful-socket PATH       the host's rootful Docker socket (default /var/run/docker.sock)
  --rootless-extras FILE, --rootless-extras-sha256 HEX
  --slirp4netns FILE, --slirp4netns-sha256 HEX
  --image-sha256 HEX          load-image: the SHA-256 FILE must have
  --expect-image REPO:TAG     load-image: an image the archive may tag (repeatable); a tag outside the list fails the run
  --dry-run                   prepare, load-image: change nothing
EOF
}

nd_parse() {
    while [[ $# -gt 0 ]]; do
        case $1 in
            --node-user) need_val "$@"; NODE_USER=$2; shift 2 ;;
            --state-dir) need_val "$@"; STATE_DIR=$2; shift 2 ;;
            --node-socket) need_val "$@"; NODE_SOCKET=$2; shift 2 ;;
            --rootful-socket) need_val "$@"; ROOTFUL_SOCKET=$2; shift 2 ;;
            --rootless-extras) need_val "$@"; EXTRAS=$2; shift 2 ;;
            --rootless-extras-sha256) need_val "$@"; EXTRAS_SHA=$2; shift 2 ;;
            --slirp4netns) need_val "$@"; SLIRP=$2; shift 2 ;;
            --slirp4netns-sha256) need_val "$@"; SLIRP_SHA=$2; shift 2 ;;
            --image-sha256) need_val "$@"; ND_IMAGE_SHA=$2; shift 2 ;;
            --expect-image) need_val "$@"; ND_EXPECT+=("$2"); shift 2 ;;
            --dry-run) DRY_RUN=1; shift ;;
            -h|--help) nd_usage; exit 0 ;;
            -*) die "node-daemon: unknown option '$1' (see node-daemon --help)" ;;
            *)
                if [[ -z $ND_SUB ]]; then ND_SUB=$1
                elif [[ -z $ND_FILE ]]; then ND_FILE=$1
                else die "node-daemon: unexpected argument '$1'"
                fi
                shift ;;
        esac
    done
}

nd_validate() {
    case $ND_SUB in
        check|prepare|load-image) ;;
        '') die "node-daemon needs a command: check, prepare or load-image" ;;
        *) die "unknown node-daemon command '$ND_SUB' (check, prepare, load-image)" ;;
    esac
    CMD="node-daemon $ND_SUB"
    [[ -n $NODE_USER ]] || die "$CMD needs --node-user"
    valid_user "$NODE_USER" || die "invalid --node-user"
    if [[ -n $STATE_DIR ]]; then
        valid_path "$STATE_DIR" || die "invalid --state-dir: must be absolute and canonical (no symlinks, '..' or trailing '/')"
    fi
    local v
    for v in NODE_SOCKET ROOTFUL_SOCKET EXTRAS SLIRP; do
        if [[ -n ${!v} ]]; then valid_abs "${!v}" || die "invalid path for $v: must be absolute"; fi
    done
    if [[ -n $EXTRAS_SHA ]]; then valid_sha "$EXTRAS_SHA" || die "invalid --rootless-extras-sha256"; fi
    if [[ -n $SLIRP_SHA ]]; then valid_sha "$SLIRP_SHA" || die "invalid --slirp4netns-sha256"; fi
    if [[ -n $EXTRAS && -z $EXTRAS_SHA ]] || [[ -z $EXTRAS && -n $EXTRAS_SHA ]]; then
        die "--rootless-extras and --rootless-extras-sha256 go together"
    fi
    if [[ -n $SLIRP && -z $SLIRP_SHA ]] || [[ -z $SLIRP && -n $SLIRP_SHA ]]; then
        die "--slirp4netns and --slirp4netns-sha256 go together"
    fi
    if [[ $DRY_RUN == 1 && $ND_SUB == check ]]; then die "--dry-run does not apply to node-daemon check (it changes nothing)"; fi
    if [[ $ND_SUB == load-image ]]; then
        [[ -n $ND_FILE ]] || die "node-daemon load-image needs the archive FILE"
        valid_abs "$ND_FILE" || die "invalid archive path: must be absolute"
        [[ -n $ND_IMAGE_SHA ]] || die "node-daemon load-image needs --image-sha256"
        valid_sha "$ND_IMAGE_SHA" || die "invalid --image-sha256"
        [[ -n $STATE_DIR ]] || die "$CMD needs --state-dir"
        for v in "${ND_EXPECT[@]}"; do
            [[ $v =~ ^[A-Za-z0-9._/:-]+$ ]] || die "invalid --expect-image: a repository name and a tag, nothing else"
        done
    else
        [[ -z $ND_FILE ]] || die "node-daemon $ND_SUB takes no file argument"
        [[ -z $ND_IMAGE_SHA && ${#ND_EXPECT[@]} -eq 0 ]] || die "--image-sha256 and --expect-image apply only to node-daemon load-image"
    fi
    if [[ $ND_SUB == prepare ]]; then [[ -n $STATE_DIR ]] || die "$CMD needs --state-dir"; fi
}

nd_pass() { printf 'PASS  node-daemon %s: %s\n' "$1" "$2"; }
nd_warn() { printf 'WARN  node-daemon %s: %s\n' "$1" "$2"; }
nd_fail() { printf 'FAIL  node-daemon %s: %s\n' "$1" "$2"; ND_FAILS=$((ND_FAILS + 1)); }
# Stop the run: something this command must not go past.
nd_stop() { printf 'FAIL  node-daemon %s: %s\n' "$1" "$2"; out "$PROG $CMD: stopped; nothing after it was done."; exit 1; }

# Seams the tests replace.
nd_mode_of() { stat -c %a -- "$1"; }
nd_node_test() { as_node /usr/bin/test "$@"; }
nd_systemctl() { as_node /usr/bin/systemctl --user "$@"; }
# The SHA-256 of a file under the node home, computed by the node user: root
# must not follow a link or open a FIFO the node user swapped in.
nd_sha_of() { as_node /usr/bin/timeout 60 /usr/bin/sha256sum -- "$1" | awk '{print $1}'; }
nd_sock() { printf '%s\n' "${NODE_SOCKET:-/run/user/$NU/docker.sock}"; }
nd_is_socket() { [[ -S $1 && ! -L $1 ]]; }
nd_uid_of() { stat -c %u -- "$1"; }
# The open archive, copied by root from its descriptor: never more than the size that
# was checked, and not for ever (a writer that keeps appending, a source that never ends).
nd_copy_fd() { # FD SIZE DEST
    (umask 077; timeout 300 head -c "$2" <&"$1" >"$3")
}
# Free space, in KiB, on the file system that holds a directory.
nd_avail_kib() { df -Pk -- "$1" | awk 'NR == 2 {print $4}'; }
# Text the node's daemon or the node user's files supplied, made safe for root's
# terminal: everything but printable ASCII becomes '?', so no escape sequence passes.
nd_clean() { local LC_ALL=C s=$1; printf '%s' "${s//[^ -~]/?}"; }
nd_is_root_uid() { [[ $1 == 0 ]]; }

# The state file is its own (see the header); the host state file's helpers
# are reused by pointing STATE_NAME at it before they run.
nd_state_rw() { STATE_NAME=$ND_STATE_NAME; state_init_rw; }
nd_state_ro() {
    STATE_NAME=$ND_STATE_NAME
    STATE_FILE=''
    [[ -n $STATE_DIR && -e $STATE_DIR ]] || return 0
    state_dir_safe
    STATE_FILE=$STATE_DIR/$STATE_NAME
}
nd_recorded() { state_has "nd-rootless $NODE_USER"; }
nd_provenance() {
    if nd_recorded; then printf 'recorded in %s as made by node-daemon prepare' "$ND_STATE_NAME"
    else printf 'not recorded by node-daemon prepare: made by hand or by something else'; fi
}
# Whether this command's own half-made install can be finished: it is recorded
# as ours, and its unit is neither enabled nor running. Docker's setup tool
# starts the service and enables it last, so a run that failed before the end
# leaves exactly this; the tool skips a unit file that exists and starts the
# service again, which is not a restart of anything running. A daemon that is
# enabled or running is never resumed, whoever made it.
nd_resumable() {
    local en ac unit text line found=0
    nd_recorded || return 1
    # The unit must be the one this command's own run made, and starting the daemon
    # from this node user's own bin. A unit someone put there while debugging is theirs.
    unit=$NH/.config/systemd/user/docker.service
    # Written only after the setup tool ran, and only when there was no unit before it
    # and there is one now; and never once the install was recorded as finished (a
    # daemon someone then stopped on purpose stays stopped).
    state_has "nd-unit-written $unit" || return 1
    ! state_has "nd-done $NODE_USER" || return 1
    text=$(as_node /usr/bin/timeout 10 /usr/bin/head -c 4096 -- "$unit" 2>/dev/null || true)
    while IFS= read -r line; do
        [[ $line == "ExecStart=$NH/bin/dockerd-rootless.sh"* ]] && found=1
    done <<<"$text"
    ((found)) || return 1
    en=$(nd_systemctl is-enabled docker.service 2>/dev/null || true)
    ac=$(nd_systemctl is-active docker.service 2>/dev/null || true)
    case $en in enabled|enabled-runtime|linked|linked-runtime) return 1 ;; esac
    case $ac in active|activating|reloading) return 1 ;; esac
    return 0
}

nd_setup() {
    need_root
    need_cmds getent awk sed stat runuser systemctl sha256sum tar sort paste cat df mktemp seq sleep dirname head
    load_node || die "node daemon user $NODE_USER does not exist"
    ((NU != 0)) || die "refusing: $NODE_USER is user ID 0"
    [[ $NH == /* && $NH != / ]] || die "the home of $NODE_USER is not an absolute path other than /"
    DOCKER_CLI=$(command -v docker || true)
}

# A node user that can write the rootful socket owns the host: the same
# refusal item 5 makes for the tenant user.
nd_rootful_refuse() {
    [[ -e $ROOTFUL_SOCKET ]] || return 0
    if nd_node_test -w "$ROOTFUL_SOCKET"; then
        nd_stop account "REFUSED: the node user can write the rootful Docker socket $ROOTFUL_SOCKET"
    fi
}

# --- lingering and the user manager ----------------------------------------

nd_linger_on() { [[ -e /var/lib/systemd/linger/$NODE_USER ]]; }
nd_manager_up() { systemctl is-active --quiet "user@$NU.service" && [[ -S /run/user/$NU/bus ]]; }
nd_wait_manager() {
    local i
    for i in $(seq 1 30); do
        if nd_manager_up; then return 0; fi
        sleep 1
    done
    return 1
}

# cgroup v2 must be mounted and the node user's manager must have a cgroup to
# read. Which controllers it was delegated is reported and never required: the
# node project's Compose file sets no cpu, memory or pids limit, and a missing
# controller only costs a limit nobody asks for. (The tenant account needs them
# for the jobs it runs; that is stratum-host.sh item 1.) This command writes no
# delegation drop-in; to give a user `cpu`, a drop-in under
# /etc/systemd/system/user@.service.d/ with `Delegate=cpu cpuset io memory pids`
# does it (Docker's rootless tips), which is a host change for you to make.
nd_controllers_file() { printf '/sys/fs/cgroup/user.slice/user-%s.slice/user@%s.service/cgroup.controllers\n' "$NU" "$NU"; }
nd_controllers() { # ND_MSG says what was found; 0 when cgroup v2 is there to read
    local f c have missing=()
    f=$(nd_controllers_file)
    if ! cgroup_unified; then ND_MSG="cgroup v2 unified hierarchy not mounted at /sys/fs/cgroup"; return 1; fi
    if [[ ! -r $f ]]; then ND_MSG="cannot read the node user's cgroup.controllers (is its manager running?)"; return 1; fi
    have=" $(cat -- "$f") "
    for c in cpu memory pids; do [[ $have == *" $c "* ]] || missing+=("$c"); done
    ND_MSG="cgroup v2 unified; delegated:${have% }"
    if [[ ${#missing[@]} -gt 0 ]]; then
        ND_MSG="$ND_MSG (not delegated: ${missing[*]}; limits that need them will not work, and the node project sets none)"
    fi
    return 0
}

# --- the daemon's traces ----------------------------------------------------

# One line for each sign that a daemon exists for the node account, whoever
# made it. The extras files alone are not a daemon: a file that matches is
# skipped on install and one that differs is refused, so nothing foreign is
# changed by them.
nd_traces() {
    local en ac sock
    sock=$(nd_sock)
    if nd_node_test -e "$NH/.config/systemd/user/docker.service" || nd_node_test -L "$NH/.config/systemd/user/docker.service"; then
        echo "the user unit docker.service exists"
    fi
    if nd_node_test -e "$sock" || nd_node_test -L "$sock"; then echo "the socket $sock exists"; fi
    en=$(nd_systemctl is-enabled docker.service 2>/dev/null || true)
    case $en in enabled|enabled-runtime|linked|linked-runtime) echo "the user unit docker.service is $en" ;; esac
    ac=$(nd_systemctl is-active docker.service 2>/dev/null || true)
    case $ac in active|activating|reloading) echo "the user unit docker.service is $ac" ;; esac
    return 0
}

# --- the check items (read-only) --------------------------------------------

# A problem a daemon someone else made may have, and that this command cannot
# fix without changing it: a FAIL for one it made or would make, a WARN for one
# it did not (the item still passes then, on the facts that matter).
nd_soft() { # ITEM MESSAGE
    if ((ND_ADOPTED)); then nd_warn "$1" "$2"; else nd_fail "$1" "$2"; fi
}

nd_item_linger() {
    if ! nd_linger_on; then
        nd_soft linger "lingering is off for $NODE_USER: the daemon stops with the account's last session and does not start at boot"
    elif ! systemctl is-active --quiet "user@$NU.service"; then
        nd_soft linger "lingering is on but user@$NU.service is not running"
    else
        nd_pass linger "lingering on, user@$NU.service active"
        return 0
    fi
    if ((ND_ADOPTED)); then nd_pass linger "reported only: the daemon is not one this command made"; fi
}

nd_item_cgroups() {
    if nd_controllers; then nd_pass cgroups "$ND_MSG"; else nd_fail cgroups "$ND_MSG"; fi
}

nd_item_files() {
    local f m name members have_inputs=0 differ=() missing=()
    [[ -n $EXTRAS && -n $SLIRP ]] && have_inputs=1
    for f in "${ND_FILES[@]}"; do
        nd_node_test -e "$NH/bin/$f" || missing+=("$f")
    done
    if [[ ${#missing[@]} -gt 0 ]]; then
        # A daemon from the engine's own packages keeps these in /usr/bin and not here.
        nd_soft files "$NH/bin lacks: ${missing[*]}"
        if ((ND_ADOPTED)); then nd_pass files "reported only: the daemon is not one this command made"; fi
        return 0
    fi
    if ((have_inputs == 0)); then
        nd_pass files "the five files are present; checksums not compared (no --rootless-extras and --slirp4netns given)"
        return 0
    fi
    # Compared with the verified copies of the inputs, as the node user hashes the installed files.
    members=$(extras_members)
    while IFS= read -r m; do
        [[ -n $m ]] || continue
        name=${m#docker-rootless-extras/}
        nd_node_test -f "$NH/bin/$name" || continue
        [[ $(tar -xzOf "$EXTRAS" "$m" | sha256sum | awk '{print $1}') == "$(nd_sha_of "$NH/bin/$name")" ]] || differ+=("$name")
    done <<<"$members"
    [[ $(nd_sha_of "$NH/bin/slirp4netns") == "$SLIRP_SHA" ]] || differ+=(slirp4netns)
    if [[ ${#differ[@]} -eq 0 ]]; then nd_pass files "the five files are present and match the given archive and slirp4netns"; return 0; fi
    # A daemon someone else made may legitimately run other builds of these
    # files: reported, never repaired.
    nd_soft files "$NH/bin differs from the given inputs: ${differ[*]}"
    if ((ND_ADOPTED)); then nd_pass files "reported only: the daemon is not one this command made, and nothing is changed"; fi
}

nd_item_daemon() {
    local en sock info ver cgv drv lr root sd sec ev
    sock=$(nd_sock)
    en=$(nd_clean "$(nd_systemctl is-enabled docker.service 2>/dev/null || true)")
    if [[ $en != enabled ]]; then
        # Not enabled: a daemon someone made may be started some other way, and it is
        # theirs to enable; one this command made is not finished.
        nd_soft daemon "the user unit docker.service is not enabled (${en:-not found}), so it does not start at boot"
        if ! ((ND_ADOPTED)); then return 0; fi
    fi
    if ! nd_is_socket "$sock"; then nd_fail daemon "the daemon socket $sock is missing or a link"; return 0; fi
    if [[ $(nd_uid_of "$sock") != "$NU" ]]; then nd_fail daemon "the daemon socket is not owned by the node user"; return 0; fi
    info=$(daemon_node info --format '{{.ServerVersion}}|{{.CgroupVersion}}|{{.CgroupDriver}}|{{.LiveRestoreEnabled}}|{{.DockerRootDir}}|{{.Driver}}|{{range .SecurityOptions}}{{.}};{{end}}' 2>&1) ||
        { nd_fail daemon "docker info on the node daemon failed: $(nd_clean "$(head -n1 <<<"$info")")"; return 0; }
    # What the node's daemon printed is its own to say: nothing but printable text goes on.
    info=$(nd_clean "$info")
    IFS='|' read -r ver cgv drv lr root sd sec <<<"$info"
    ev=$(engine_version) || ev=unknown
    [[ $cgv == 2 ]] || { nd_fail daemon "the node daemon reports cgroup version $cgv, not 2"; return 0; }
    [[ $drv == systemd ]] || { nd_fail daemon "cgroup driver is $drv, not systemd"; return 0; }
    [[ ";$sec" == *";name=seccomp"* ]] || { nd_fail daemon "seccomp is not in the security options"; return 0; }
    [[ ";$sec" == *";name=rootless"* ]] || { nd_fail daemon "the node daemon is not rootless"; return 0; }
    if [[ ! $(as_node /usr/bin/stat -c %u -- "$root" 2>/dev/null || true) == "$NU" ]]; then
        nd_fail daemon "data root $root is not owned by the node user"
        return 0
    fi
    # Reported and never a failure, because nothing here sets either: an engine
    # package upgrade leaves the old daemon running until it is restarted, which this
    # command never does, and live-restore is the tenant daemon's rule (job
    # containers are meant to stop with it), with no source saying the node's daemon
    # needs it off.
    if [[ $ver != "$ev" ]]; then nd_warn daemon "the daemon runs version $ver and the installed engine is $ev; it keeps running the old one until it is restarted, which this command never does"; fi
    if [[ $lr != false ]]; then nd_warn daemon "live-restore is $lr (a daemon restart stops containers that have no restart policy when it is off, and keeps them when it is on); not changed by this command"; fi
    nd_pass daemon "user unit ${en:-not found}; docker info: version $ver, cgroup v$cgv, cgroup driver $drv, live-restore $lr, storage driver $sd, data root $root; seccomp on, rootless"
}

nd_check_items() {
    ND_FAILS=0
    nd_item_linger
    nd_item_cgroups
    nd_item_files
    nd_item_daemon
}

do_nd_check() {
    nd_setup
    nd_state_ro
    printf 'PASS  node-daemon account: uid %s, home %s (checked, never changed)\n' "$NU" "$NH"
    if [[ -n $EXTRAS && -n $SLIRP ]]; then
        # Staged copies, hashed once: the later reads use the copies.
        if ! verify_inputs; then
            # The inputs are wrong; the installed files cannot be compared with them.
            nd_fail inputs "$U5_MSG"
            EXTRAS='' SLIRP='' EXTRAS_SHA='' SLIRP_SHA=''
        fi
    fi
    local prior=$ND_FAILS
    if [[ -n $(nd_traces) ]] && ! nd_recorded; then ND_ADOPTED=1; fi
    nd_check_items
    ND_FAILS=$((ND_FAILS + prior))
    if ((ND_FAILS == 0)); then out "node-daemon check: ready ($(nd_provenance))."; return 0; fi
    out "node-daemon check: not ready ($ND_FAILS failing)."
    return 1
}

# --- prepare ------------------------------------------------------------------

# Every file this command would install is looked at first, before lingering is
# enabled or anything is written: one that exists and differs from the verified
# input stops the run, and an identical one is simply skipped later.
nd_files_conflict() {
    local m name dest members
    members=$(extras_members)
    while IFS= read -r m; do
        [[ -n $m ]] || continue
        name=${m#docker-rootless-extras/}
        dest=$NH/bin/$name
        if nd_node_test -e "$dest" || nd_node_test -L "$dest"; then
            nd_node_test -f "$dest" && ! nd_node_test -L "$dest" &&
                [[ $(tar -xzOf "$EXTRAS" "$m" | sha256sum | awk '{print $1}') == "$(nd_sha_of "$dest")" ]] ||
                nd_stop files "$dest exists and differs; refusing to overwrite it"
        fi
    done <<<"$members"
    dest=$NH/bin/slirp4netns
    if nd_node_test -e "$dest" || nd_node_test -L "$dest"; then
        nd_node_test -f "$dest" && ! nd_node_test -L "$dest" && [[ $(nd_sha_of "$dest") == "$SLIRP_SHA" ]] ||
            nd_stop files "$dest exists and differs; refusing to overwrite it"
    fi
}

# A file from the verified extras archive, installed by the node user from a
# pipe: root reads only its own staged copy of the archive. One that is already
# there was found identical by nd_files_conflict.
nd_install_member() { # MEMBER NAME
    local m=$1 dest=$NH/bin/$2
    if nd_node_test -e "$dest" || nd_node_test -L "$dest"; then return 0; fi
    state_add "nd-file $dest"
    if [[ $DRY_RUN == 1 ]]; then detail "would run as $NODE_USER: install 0755 $dest"; return 0; fi
    tar -xzOf "$EXTRAS" "$m" | as_node /bin/sh -c 'umask 022 && cat > "$1" && chmod 0755 "$1"' _ "$dest" ||
        nd_stop files "cannot install $dest"
}

nd_install_slirp() {
    local dest=$NH/bin/slirp4netns
    if nd_node_test -e "$dest" || nd_node_test -L "$dest"; then return 0; fi
    state_add "nd-file $dest"
    if [[ $DRY_RUN == 1 ]]; then detail "would run as $NODE_USER: install 0755 $dest"; return 0; fi
    as_node /bin/sh -c 'umask 022 && cat > "$1" && chmod 0755 "$1"' _ "$dest" <"$SLIRP" ||
        nd_stop files "cannot install $dest"
}

nd_wait_socket() {
    local i sock
    sock=$(nd_sock)
    for i in $(seq 1 30); do
        if nd_node_test -S "$sock"; then return 0; fi
        sleep 1
    done
    return 1
}

do_nd_prepare() {
    local traces m name members pending=0 dataroot bindir
    nd_setup
    bindir=$NH/bin
    [[ $DRY_RUN == 1 ]] && out "DRY RUN: nothing will be changed."
    nd_state_rw
    nd_rootful_refuse
    traces=$(nd_traces)
    if [[ -n $traces ]] && nd_resumable; then
        out "node-daemon: $NODE_USER has an unfinished install made by this command ($(paste -sd ';' - <<<"$traces")), not enabled and not running; Docker's setup tool is run again to finish it (it keeps the unit file and starts the service)."
    elif [[ -n $traces ]]; then
        out "node-daemon: a rootless Docker daemon already exists for $NODE_USER ($(paste -sd ';' - <<<"$traces"))."
        if ! nd_recorded; then ND_ADOPTED=1; fi
        if [[ -n $EXTRAS && -n $SLIRP ]]; then
            verify_inputs || nd_stop inputs "$U5_MSG"
        fi
        nd_check_items
        if ((ND_FAILS == 0)); then
            # An install this command recorded, found complete on a later run (the first
            # run stopped after the tool), is finished: from now on nothing resumes it, so
            # a daemon someone disables on purpose stays disabled.
            if ((ND_ADOPTED == 0)) && nd_recorded; then state_add "nd-done $NODE_USER"; fi
            out "node-daemon: already present, nothing changed ($(nd_provenance))."
            return 0
        fi
        out "node-daemon: REFUSED. The daemon above does not pass the checks, and this command never reinstalls, reconfigures or restarts a daemon that is enabled or running, or one it did not make ($(nd_provenance)). Fix it by hand, or remove it by hand, then run again."
        out "$PROG $CMD: stopped; nothing was changed."
        exit 1
    fi
    [[ -n $EXTRAS && -n $SLIRP ]] ||
        nd_stop inputs "$NODE_USER has no rootless daemon, and one cannot be installed without --rootless-extras and --slirp4netns, each with its SHA-256"
    [[ -n $DOCKER_CLI ]] || nd_stop files "no docker CLI on the host for the setup tool"
    verify_inputs || nd_stop inputs "$U5_MSG"
    out "node-daemon: $NODE_USER has no rootless daemon; installing from $(basename -- "${EXTRAS_GIVEN:-$EXTRAS}") and slirp4netns, checksums verified."
    nd_files_conflict
    # No unit, socket or enabled or active unit is left (that is what reaching here means), so
    # a record that says an earlier install finished, or left a unit, protects nothing: a hand
    # removal that kept this file must not lock a fresh install's own resume out.
    if [[ -z $traces ]]; then
        state_del "nd-done $NODE_USER"
        state_del "nd-unit-written $NH/.config/systemd/user/docker.service"
    fi

    # Lingering keeps the node user's manager, and /run/user/<uid>, up without a login.
    if nd_linger_on; then
        if nd_manager_up; then
            out "node-daemon linger: already present: lingering on, user@$NU.service active"
        else
            run loginctl enable-linger "$NODE_USER" || nd_stop linger "loginctl enable-linger failed"
            if [[ $DRY_RUN == 1 ]]; then pending=1
            else nd_wait_manager || nd_stop linger "user@$NU.service did not start within 30 s"; fi
        fi
    else
        state_add "nd-linger $NODE_USER"
        run loginctl enable-linger "$NODE_USER" || nd_stop linger "loginctl enable-linger failed"
        if [[ $DRY_RUN == 1 ]]; then pending=1
        else nd_wait_manager || nd_stop linger "lingering on, but user@$NU.service did not start within 30 s"; fi
    fi

    if ((pending)); then
        out "node-daemon cgroups: not evaluated in the dry run: depends on the user manager, which lingering would start"
    else
        nd_controllers || nd_stop cgroups "$ND_MSG"
        out "node-daemon cgroups: checked: $ND_MSG"
    fi

    # The home, then bin/, made and written only by the node user.
    nd_node_test -d "$NH" || nd_stop files "the home $NH is not a directory"
    ! nd_node_test -L "$NH" || nd_stop files "refusing: the home $NH is a symbolic link"
    if nd_node_test -e "$NH/bin" || nd_node_test -L "$NH/bin"; then
        nd_node_test -d "$NH/bin" && ! nd_node_test -L "$NH/bin" || nd_stop files "$NH/bin exists and is not a plain directory"
    else
        state_add "nd-dir $NH/bin"
        if [[ $DRY_RUN == 1 ]]; then detail "would run as $NODE_USER: mkdir -m 0755 $bindir"
        else as_node /bin/mkdir -m 0755 -- "$NH/bin" || nd_stop files "cannot create $NH/bin"; fi
    fi
    members=$(extras_members)
    while IFS= read -r m; do
        [[ -n $m ]] || continue
        name=${m#docker-rootless-extras/}
        nd_install_member "$m" "$name"
    done <<<"$members"
    nd_install_slirp
    if ! nd_node_test -e "$NH/bin/docker" && ! nd_node_test -L "$NH/bin/docker"; then
        state_add "nd-file $NH/bin/docker"
        if [[ $DRY_RUN == 1 ]]; then detail "would run as $NODE_USER: ln -s $DOCKER_CLI $bindir/docker"
        else as_node /bin/ln -s "$DOCKER_CLI" "$NH/bin/docker" || nd_stop files "cannot link $NH/bin/docker"; fi
    fi

    dataroot=$NH/.local/share/docker
    nd_node_test -e "$dataroot" || state_add "nd-dataroot $dataroot"
    # Only when there is none: a record names what this command made.
    nd_node_test -e "$NH/.config/systemd/user/docker.service" || state_add "nd-unit $NH/.config/systemd/user/docker.service"
    state_add "nd-rootless $NODE_USER"
    if [[ $DRY_RUN == 1 ]]; then
        detail "would run as $NODE_USER: $NH/bin/dockerd-rootless-setuptool.sh install"
        out "node-daemon prepare (dry run): the lines marked 'would' would be done."
        return 0
    fi
    # Upstream's tool takes a different path when the user manager cannot be reached:
    # it prints how to start the daemon by hand and exits 0, writing no unit. That would
    # look like success until the socket never appeared.
    nd_systemctl show-environment >/dev/null 2>&1 || nd_stop daemon "the node user's systemd user manager cannot be reached (systemctl --user show-environment fails), and Docker's setup tool would then install nothing; nothing was installed"
    # Whether the tool wrote the unit is known only after it ran, and only that
    # lets a later run finish an install that failed: the unit was absent, and is there.
    local unit=$NH/.config/systemd/user/docker.service existed=0 rc=0 line
    ! nd_node_test -e "$unit" || existed=1
    # The tool sits in a bin the node user owns: what it prints is the node user's text, and
    # is shown with anything but printable ASCII replaced (through a root-private file, so the
    # tool's own exit status is kept).
    [[ -n $TMPD ]] || TMPD=$(mktemp -d -p /tmp)
    # The node user chooses how much it prints: only the captured stream is bounded (256 KiB),
    # not the tool's own files. The tool's status is the first of the pipeline's, and a tool
    # stopped for printing more than the limit counts as failed.
    local pst=(0 0)
    as_node "$NH/bin/dockerd-rootless-setuptool.sh" install 2>&1 | head -c 262144 >"$TMPD/tool.out" || pst=("${PIPESTATUS[@]}")
    rc=${pst[0]}
    while IFS= read -r line || [[ -n $line ]]; do out "$(nd_clean "$line")"; done <"$TMPD/tool.out"
    if ((existed == 0)) && nd_node_test -e "$unit"; then state_add "nd-unit-written $unit"; fi
    # A tool that prints past the limit is stopped by the closed pipe, but its status then
    # depends on how it handles the write error (141, or 1 from a shell's echo), so the
    # captured size is what says it overflowed.
    if ((rc != 0)) && (($(wc -c <"$TMPD/tool.out") >= 262144)); then nd_stop daemon "the setup tool printed more than 262144 bytes, so its output exceeded the limit and it was stopped"; fi
    ((rc == 0)) || nd_stop daemon "the setup tool failed"
    # The tool ran to the end (it enables the unit last): whatever happens next, a wait that
    # times out, a failed check, Ctrl-C, this install is finished as far as this command goes,
    # and nothing resumes it. Only a tool that failed leaves an install a rerun may finish.
    state_add "nd-done $NODE_USER"
    nd_wait_socket || nd_stop daemon "installed, but the daemon's socket $(nd_sock) did not appear within 30 s"
    nd_check_items
    ((ND_FAILS == 0)) || nd_stop daemon "installed, but a check above fails"
    # (nd-done was written when the tool finished: a daemon someone stops later stays stopped.)
    out "node-daemon prepare: done; what was created is recorded in $STATE_FILE."
}

# --- load-image ---------------------------------------------------------------

# Every component from / down to DIR is a real directory, owned by root and
# closed to group and others, with no sticky-bit exception: nobody but root
# can then rename, replace or link anything inside it.
nd_dir_chain_safe() { # DIR -> 0; ND_MSG says why not
    local p=$1 mode
    while :; do
        [[ -d $p && ! -L $p ]] || { ND_MSG="$p is not a plain directory"; return 1; }
        root_owned "$p" || { ND_MSG="$p is not owned by root"; return 1; }
        mode=$(nd_mode_of "$p") || { ND_MSG="cannot stat $p"; return 1; }
        (((8#$mode & 8#022) == 0)) || { ND_MSG="$p is writable by group or others (mode $mode)"; return 1; }
        [[ $p == / ]] && return 0
        p=$(dirname -- "$p")
    done
}

# The node daemon's images, "repo:tag sha256:ID" a line, in ND_IMGS. Root does not
# word-split or glob what the node's daemon prints: each line is read whole and must
# be exactly that shape, or nothing is trusted.
nd_list_images() { # -> 0, or 1 with ND_MSG
    local raw line re='^[A-Za-z0-9._/:<>@-]+ sha256:[0-9a-f]{64}$'
    ND_IMGS=()
    raw=$(daemon_node image ls --no-trunc --format '{{.Repository}}:{{.Tag}} {{.ID}}' 2>"$TMPD/ls.err") ||
        { ND_MSG="cannot list the images of the node daemon: $(nd_clean "$(head -n1 -- "$TMPD/ls.err")")"; return 1; }
    while IFS= read -r line; do
        [[ -n $line ]] || continue
        [[ $line =~ $re ]] || { ND_MSG="the node daemon listed an image line this command will not trust: $(nd_clean "$line")"; return 1; }
        ND_IMGS+=("$line")
    done <<<"$raw"
}

# What the load changed, from the lists before and after: new image IDs, tags that
# are new, and tags that now name another image. Nothing else counts as "nothing changed".
ND_NEW=() ND_ADDED=() ND_MOVED=() ND_CHANGED=()
nd_image_diff() { # BEFORE-LINES... are in ND_BEFORE; ND_IMGS is the after
    local line ref id
    local -A bref=() bid=() seen=()
    ND_NEW=() ND_ADDED=() ND_MOVED=() ND_CHANGED=()
    for line in "${ND_BEFORE[@]}"; do ref=${line% *}; id=${line##* }; bref[$ref]=$id; bid[$id]=1; done
    for line in "${ND_IMGS[@]}"; do
        ref=${line% *}; id=${line##* }
        if [[ -z ${bid[$id]:-} && -z ${seen[$id]:-} ]]; then ND_NEW+=("$id"); seen[$id]=1; fi
        [[ $ref == '<none>:<none>' ]] && continue
        if [[ -z ${bref[$ref]:-} ]]; then ND_ADDED+=("$ref"); ND_CHANGED+=("$ref")
        elif [[ ${bref[$ref]} != "$id" ]]; then ND_MOVED+=("$ref from ${bref[$ref]} to $id"); ND_CHANGED+=("$ref")
        fi
    done
}

# An archive whose load added or moved a tag outside the profile's images is recorded as
# refused. Loading it again would add and move nothing (the images are already there), so
# without this a rerun would say "already present" and let the stage pass with them in place.
nd_refused_check() {
    if state_has "nd-loading $ND_IMAGE_SHA"; then
        nd_stop archive "an earlier load of this archive did not finish its tag check (record nd-loading $ND_IMAGE_SHA in $STATE_FILE), so a tag outside the profile's images may already be in the node daemon, where a rerun would not see it. List the images as the node account, remove any that you do not expect, delete that line from the record file, and run again. Nothing was loaded"
    fi
    state_has "nd-refused $ND_IMAGE_SHA" || return 0
    nd_stop archive "this archive was loaded before and added tags outside the profile's images (record nd-refused $ND_IMAGE_SHA in $STATE_FILE); those images are still in the node daemon. Remove them as the node account (docker image rm, as that account), delete that line from the record file, and run again. Nothing was loaded"
}

do_nd_load_image() {
    local fd meta kind owner mode links size need avail got copied base stage rc=0 id ref m x listed=1
    nd_setup
    [[ -n $DOCKER_CLI ]] || die "no docker CLI found"
    [[ $DRY_RUN == 1 ]] && out "DRY RUN: nothing will be loaded or recorded."
    nd_state_rw
    nd_rootful_refuse
    base=$(basename -- "$ND_FILE")

    # 1. The directory. Only root can change anything inside the chain, so the
    #    name cannot be swapped between the checks below and the open.
    nd_is_socket "$(nd_sock)" || nd_stop daemon "the node daemon's socket $(nd_sock) is missing or a link; nothing was loaded"
    [[ $(nd_uid_of "$(nd_sock)") == "$NU" ]] || nd_stop daemon "the node daemon's socket is not owned by the node user; nothing was loaded"
    nd_dir_chain_safe "$(dirname -- "$ND_FILE")" || nd_stop archive "$ND_MSG; root will not open an archive anyone else could replace"
    [[ -f $ND_FILE && ! -L $ND_FILE ]] || nd_stop archive "$ND_FILE is not a regular file, or is a link"

    # 2. One open. Every later read goes through this descriptor. bash cannot
    #    pass O_NOFOLLOW, so the guarantee comes from step 1 (no one else can
    #    plant a link in that directory) and from the fstat below, which looks
    #    at what was actually opened.
    exec {fd}<"$ND_FILE" || nd_stop archive "cannot open $ND_FILE"
    meta=$(stat -L -c '%F|%u|%a|%h|%s' "/proc/self/fd/$fd") || nd_stop archive "cannot stat the open archive"
    IFS='|' read -r kind owner mode links size <<<"$meta"
    [[ $kind == 'regular file' || $kind == 'regular empty file' ]] || nd_stop archive "$ND_FILE is not a regular file ($kind)"
    nd_is_root_uid "$owner" || nd_stop archive "$ND_FILE is not owned by root"
    (((8#$mode & 8#022) == 0)) || nd_stop archive "$ND_FILE is writable by group or others (mode $mode)"
    [[ $links == 1 ]] || nd_stop archive "$ND_FILE has $links hard links"

    # A dry run only reads: the digest of the open file, and nothing is copied or loaded.
    if [[ $DRY_RUN == 1 ]]; then
        got=$(sha256sum <"/proc/self/fd/$fd" | awk '{print $1}')
        exec {fd}<&-
        [[ $got == "$ND_IMAGE_SHA" ]] || nd_stop archive "nothing was loaded: SHA-256 of $ND_FILE does not match the one given"
        nd_refused_check
        detail "would run as $NODE_USER: docker load < a root-private copy of $ND_FILE (DOCKER_HOST=unix://$(nd_sock)), digest verified; needs $(((size + 1048575) / 1048576)) MiB free in $STATE_DIR"
        out "node-daemon load-image (dry run): $base matches the digest given and would be loaded."
        return 0
    fi

    # 3. One copy, made once from the open descriptor into a directory only root
    #    can enter, and hashed there. Everything after this reads the copy, so the
    #    digest checked is the digest of the bytes the daemon is given, whatever the
    #    original does from now on (a file system that reports false owners, a
    #    writer that kept the file open). The copy sits beside the state file and
    #    not in /tmp, which may be memory, and needs the archive's size free.
    # A killed run leaves its staging directory (and a full copy) behind: remove the ones
    # root made (owner, mode 0700, the mktemp name) that are old enough not to be a load
    # still running.
    find "$STATE_DIR" -mindepth 1 -maxdepth 1 -type d -name '.load.??????' -uid "$EUID" -perm 0700 -mmin +120 -exec rm -rf -- {} + 2>/dev/null || true
    need=$(((size + 1023) / 1024 + 64))   # the archive's size and 64 KiB of slack
    avail=$(nd_avail_kib "$STATE_DIR") || avail=0
    [[ $avail =~ ^[0-9]+$ ]] || avail=0
    if ((avail < need)); then
        exec {fd}<&-
        nd_stop archive "the root-private copy of $ND_FILE needs $((need / 1024 + 1)) MiB free in $STATE_DIR and $((avail / 1024)) MiB is free; nothing was loaded"
    fi
    TMPD=$(mktemp -d -p "$STATE_DIR" .load.XXXXXX) || { exec {fd}<&-; nd_stop archive "cannot make a staging directory in $STATE_DIR"; }
    stage=$TMPD/archive
    nd_copy_fd "$fd" "$size" "$stage" || { exec {fd}<&-; nd_stop archive "cannot copy $ND_FILE"; }
    exec {fd}<&-
    copied=$(stat -c %s -- "$stage" 2>/dev/null || echo 0)
    [[ $copied == "$size" ]] || nd_stop archive "the copy of $ND_FILE is $copied bytes, not the $size bytes it had when it was opened; nothing was loaded"
    got=$(sha256sum <"$stage" | awk '{print $1}')
    [[ $got == "$ND_IMAGE_SHA" ]] || nd_stop archive "nothing was loaded: SHA-256 of $ND_FILE does not match the one given"
    nd_refused_check

    # 4. The copy goes to `docker load` as the node user, on stdin: the node user is
    #    never given a path and holds no descriptor of the original (it was closed above).
    nd_list_images || nd_stop daemon "$ND_MSG; nothing was loaded"
    ND_BEFORE=("${ND_IMGS[@]}")
    # With tags to expect, a load that stops before its tag check could leave one outside the
    # list that a rerun would then not see (it is already there): the record, written before
    # the load, stays until the check has passed, and refuses a rerun until you look.
    if ((${#ND_EXPECT[@]} > 0)); then state_add "nd-loading $ND_IMAGE_SHA"; fi
    daemon_node load <"$stage" >"$TMPD/load.out" 2>"$TMPD/load.err" || rc=1
    rm -f -- "$stage"
    nd_list_images || listed=0
    if ((listed)); then nd_image_diff; else ND_NEW=() ND_ADDED=() ND_MOVED=() ND_CHANGED=(); fi
    for id in "${ND_NEW[@]}"; do state_add "nd-image $id"; done
    if ((rc != 0)); then
        out "$(nd_clean "$(head -n 5 -- "$TMPD/load.err")")"
        if ((listed)); then
            # The listing worked, so what is outside the list is known. Nothing appeared: a
            # transient failure leaves nothing to look at, and the record is dropped. A tag
            # outside the list appeared: it is refused by name. Anything else (images or tags
            # that are all within the list) keeps nd-loading: a partial load is for someone to see.
            if ((${#ND_NEW[@]} == 0 && ${#ND_CHANGED[@]} == 0)); then
                state_del "nd-loading $ND_IMAGE_SHA"
            elif ((${#ND_EXPECT[@]} > 0)); then
                local out_tags=()
                for ref in "${ND_CHANGED[@]}"; do
                    x=0
                    for m in "${ND_EXPECT[@]}"; do [[ $m == "$ref" ]] && x=1; done
                    ((x)) || out_tags+=("$ref")
                done
                if ((${#out_tags[@]} > 0)); then
                    state_add "nd-refused $ND_IMAGE_SHA"
                    state_del "nd-loading $ND_IMAGE_SHA"
                    nd_stop images "docker load of $ND_FILE failed, and tags outside the profile's images were added or moved: ${out_tags[*]}; the images are loaded and this command cannot unload them, so remove them by hand if you do not trust the archive"
                fi
            fi
            nd_stop daemon "docker load of $ND_FILE failed; images may already be loaded and tags moved before it failed (new images: ${ND_NEW[*]:-none}; tags added: ${ND_ADDED[*]:-none}; tags moved: ${ND_MOVED[*]:-none}); this command cannot unload them"
        fi
        nd_stop daemon "docker load of $ND_FILE failed, and the images cannot be listed to say what appeared ($ND_MSG); images may already be loaded"
    fi
    ((listed)) || nd_stop daemon "loaded, but $ND_MSG"
    if ((${#ND_NEW[@]} == 0 && ${#ND_CHANGED[@]} == 0)); then
        state_del "nd-loading $ND_IMAGE_SHA"
        out "node-daemon load-image: already present: $base added no image and moved no tag; nothing changed."
        return 0
    fi
    out "node-daemon load-image: created: loaded $base; new images: ${ND_NEW[*]:-none}; tags added: ${ND_ADDED[*]:-none}; recorded in $STATE_FILE."
    for m in "${ND_MOVED[@]}"; do out "node-daemon load-image: tag MOVED $m"; done
    if ((${#ND_EXPECT[@]} > 0)); then
        local outside=()
        for ref in "${ND_CHANGED[@]}"; do
            x=0
            for m in "${ND_EXPECT[@]}"; do [[ $m == "$ref" ]] && x=1; done
            ((x)) || outside+=("$ref")
        done
        if ((${#outside[@]} > 0)); then
            state_add "nd-refused $ND_IMAGE_SHA"
            state_del "nd-loading $ND_IMAGE_SHA"
            nd_stop images "tags outside the profile's images were added or moved: ${outside[*]}; the images are loaded and this command cannot unload them, so remove them by hand if you do not trust the archive"
        fi
    fi
    state_del "nd-loading $ND_IMAGE_SHA"
}

node_daemon_main() {
    nd_parse "$@"
    nd_validate
    case $ND_SUB in
        check) do_nd_check ;;
        prepare) do_nd_prepare ;;
        load-image) do_nd_load_image ;;
    esac
}

# ---------------------------------------------------------------------------

main() {
    if [[ ${1:-} == node-daemon ]]; then shift; node_daemon_main "$@"; return; fi
    parse_args "$@"
    validate_common
    case $CMD in
        check) do_check ;;
        prepare) do_prepare ;;
        add-slots) do_add_slots ;;
        remove-slots) do_remove_slots ;;
        member-dirs) do_member_dirs ;;
        host-addresses) do_host_addresses ;;
        undo) do_undo ;;
    esac
}

# Run unless sourced (deploy/host/tests/stratum-host-test.sh sources this file).
if [[ ${BASH_SOURCE[0]} == "$0" ]]; then main "$@"; fi
