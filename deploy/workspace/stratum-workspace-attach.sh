#!/usr/bin/env bash
# Stratum interactive workspace launcher (Step 4b/4c).
#
# Runs inside the hardened workspace/1 container (UID/GID 65532, read-only
# rootfs, network_mode: none, /workspace mounted rw) on `stratum attach`.
#
# 1. Wires persistent per-tenant auth in /workspace/.stratum-auth (mode 0700).
# 2. Starts the in-container loopback egress bridge if /run/egress/egress.sock
#    is mounted, exporting HTTP_PROXY/HTTPS_PROXY=http://127.0.0.1:8118.
#    If /run/gateway/gateway.sock is mounted (the member's own model
#    gateway socket), bridges it to 127.0.0.1:8119 and exports
#    STRATUM_MODEL_GATEWAY; no harness is pointed at it here.
# 3. Auto-configures the per-tenant external memory MCP server
#    (`stratum-memory`) for claude, codex, agy, and opencode if
#    /run/memory/memory.sock is mounted.
# 4. On a workhorse image (an MCP registry in /etc/stratum and a skill store
#    at /run/skills): loads the toolchain environment and the per-tenant
#    secrets file, points caches at /cache, starts the sidecar bridge for
#    /run/sidecars, writes every registry server and the pinned skills into
#    each harness (`stratum-skills project`), and checks every skill in the
#    background (report in /workspace/.stratum/skills-check.md).
# 5. Opens the declared tabs on first attach (`stratum-sessions apply`:
#    /etc/stratum/sessions.toml, with the member's own
#    /workspace/.stratum-auth/sessions.toml over it; by default 4
#    monitoring tabs, System, Sessions, Activity, Federation, and 4 work
#    tabs, alpha, beta, gamma, delta) without disturbing existing sessions
#    or ad-hoc user tabs on reconnect. An image without `stratum-sessions`
#    seeds the same eight tabs imperatively, as before.
#
# On a worker given a GPU (the runner's opt-in --workspace-gpu), the NVIDIA
# driver libraries CDI injected are linked into ~/.stratum-gpu-libs and that
# directory is prepended to LD_LIBRARY_PATH; without /dev/nvidiactl nothing
# changes.

set -euo pipefail

# Opt-in expiry for /cache/tmp (register row STRATUM-WORKSPACE-TMPDIR-UNBOUNDED).
# Off unless STRATUM_CACHE_TMP_EXPIRE_DAYS (a positive whole number of days) is
# set, in the member's $AUTH_ROOT/env file or the container environment. Unset
# or empty: nothing runs and nothing is logged. A value that is not a positive
# integer of at most five digits: one line is logged and nothing is removed.
#
# Only direct children of the directory are candidates, and a child is removed
# only when nothing inside it (itself included) was modified or changed within
# the period and no file inside it, other than a directory, was read within the
# period. The change time (ctime) counts because a copy keeps the old
# modification and access times (cp -a, rsync -a, tar -x) but cannot keep the
# old ctime: a tree copied in a minute ago is new. For a directory this is the
# newest ctime anywhere inside it, found by the same walk that looks for a
# recent modification or read: the walk stops at the first recent entry, and
# a walk cut short by the time budget counts as recent, so the cost stays
# within the budget below.
# Directory access times are ignored on purpose: listing a directory (this scan
# does) can refresh them under relatime, which would let the scan keep its own
# entries alive. A child that is a symbolic link is skipped, never followed and
# never removed; so is a child on another filesystem. The walk never crosses
# filesystems (find -xdev, rm --one-file-system). A child that any process
# holds open, or uses as its working directory, is kept (read from
# /proc/<pid>/fd and /proc/<pid>/cwd; processes of another user cannot be
# read, and a file mapped but no longer open is not seen). The whole pass has a
# time budget (STRATUM_CACHE_TMP_EXPIRE_BUDGET_SECS, default 600): what is not
# reached is left for the next attach.
# The directory is /cache/tmp. No environment variable chooses it: the member's
# own $AUTH_ROOT/env file is sourced with `set -a`, so every variable in it
# reaches the background pass, and one that named the directory could point the
# expiry at /workspace.
# The function takes the current time (Unix seconds) as its first argument and
# the directory as an optional second one, and reads no environment variable
# for either: the caller below passes $(date +%s) and no directory. Only a
# harness that sources this block (between the BEGIN and END markers, as the
# GPU test does for its block) can pass a later "now", which a test needs since
# it cannot make a change time old, or another directory; an env file cannot.
# What is still read from the environment is STRATUM_CACHE_TMP_EXPIRE_DAYS,
# the setting itself, and STRATUM_CACHE_TMP_EXPIRE_BUDGET_SECS, a bound (both
# are validated). The pass is started with a cleared environment, a fixed PATH
# and no BASH_ENV (start_cache_tmp_expiry below), and the --expire-cache-tmp
# branch fixes PATH and drops BASH_ENV again, so a member's wrapper cannot
# stand in for `date`, `find` or `rm`. The pass runs as the member, so the
# worst a member can do is to their own files; this keeps the environment from
# being the way to do it.
# BEGIN cache-tmp-expire (deploy/host/tests/cache-tmp-expire-test.sh sources this)
expire_cache_tmp() {
  local now="$1" days="${STRATUM_CACHE_TMP_EXPIRE_DAYS:-}"
  [ -n "$days" ] || return 0
  stamp() { date -u +%Y-%m-%dT%H:%M:%SZ; }
  case "$days" in
    *[!0-9]* | 0* | ??????*)
      echo "$(stamp) cache-tmp-expire: ignoring STRATUM_CACHE_TMP_EXPIRE_DAYS='${days:0:20}' (want a positive whole number of days, at most 99999); nothing removed"
      return 0
      ;;
  esac
  local dir="${2:-/cache/tmp}" base
  if [ -L "$dir" ] || [ ! -d "$dir" ]; then
    echo "$(stamp) cache-tmp-expire: $dir is not a directory; nothing removed"
    return 0
  fi
  base="$(readlink -f -- "$dir")"
  local budget="${STRATUM_CACHE_TMP_EXPIRE_BUDGET_SECS:-600}"
  case "$budget" in '' | *[!0-9]* | 0*) budget=600 ;; esac
  local cutoff=$((now - days * 86400)) deadline=$((SECONDS + budget))
  local root_dev entry dev left kib fresh total=0 count=0 kept=0
  root_dev="$(stat -c %d -- "$base")"

  # Succeeds when a process has $1 (or anything under it) open or as its cwd.
  # find walks /proc itself: the open files of every process are never passed
  # as one argument list, which on a busy host is longer than the kernel
  # allows; the command then does not run at all and nothing looks in use.
  # A listing that comes back empty is not believed either (this shell has a
  # working directory, so a true listing is never empty): the entry is kept.
  entry_in_use() {
    local target="$1" l seen=0
    while IFS= read -r l; do
      seen=1
      case "$l" in "$target" | "$target"/*) return 0 ;; esac
    done < <(find /proc -mindepth 2 -maxdepth 3 \( -path '/proc/[0-9]*/cwd' -o -path '/proc/[0-9]*/fd/*' \) -type l -printf '%l\n' 2>/dev/null || true)
    [ "$seen" -eq 1 ] || return 0
    return 1
  }

  while IFS= read -r -d '' entry; do
    left=$((deadline - SECONDS))
    if [ "$left" -le 0 ]; then
      echo "$(stamp) cache-tmp-expire: time budget of ${budget}s used; the rest is left for the next attach"
      break
    fi
    [ -L "$entry" ] && continue
    dev="$(stat -c %d -- "$entry" 2>/dev/null)" || continue
    [ "$dev" = "$root_dev" ] || continue
    # Any fresh modification or change anywhere inside, or a fresh read of a
    # file, keeps the entry. A walk cut short by the budget counts as fresh.
    if ! fresh="$(timeout "$left" find "$entry" -xdev \
        \( -newermt "@$cutoff" -o -newerct "@$cutoff" \
        -o \( ! -type d -a -newerat "@$cutoff" \) \) -print -quit 2>/dev/null)"; then
      kept=$((kept + 1))
      continue
    fi
    if [ -n "$fresh" ]; then
      kept=$((kept + 1))
      continue
    fi
    if entry_in_use "$entry"; then
      kept=$((kept + 1))
      echo "$(stamp) cache-tmp-expire: kept $entry (in use by a running process)"
      continue
    fi
    left=$((deadline - SECONDS))
    [ "$left" -gt 0 ] || continue
    kib="$(timeout "$left" du -skx -- "$entry" 2>/dev/null | cut -f1)" || kib=0
    kib="${kib:-0}"
    # Look again just before removing: a process may have started with it.
    if entry_in_use "$entry"; then
      kept=$((kept + 1))
      echo "$(stamp) cache-tmp-expire: kept $entry (in use by a running process)"
      continue
    fi
    left=$((deadline - SECONDS))
    [ "$left" -gt 0 ] || continue
    if timeout "$left" rm -rf --one-file-system -- "$entry" 2>/dev/null && [ ! -e "$entry" ]; then
      echo "$(stamp) cache-tmp-expire: removed $entry (${kib} KiB)"
      total=$((total + kib))
      count=$((count + 1))
    else
      echo "$(stamp) cache-tmp-expire: could not remove all of $entry"
    fi
  done < <(find "$base" -mindepth 1 -maxdepth 1 -print0)
  echo "$(stamp) cache-tmp-expire: removed $count entries, freed ${total} KiB, kept $kept (older than $days days: $base)"
}
# END cache-tmp-expire

# Starts one expiry pass in the background, as the attach does. The child gets
# a cleared environment (`env -i`) holding only a fixed PATH, HOME, LANG and
# the two expiry settings, never what the member's env file exported (PATH,
# BASH_ENV, STRATUM_CACHE_TMP_DIR and the like). $1 is this script; $2 and $3
# are the log and lock files, which only a test passes (an env file cannot).
# The utilities, bash included, are found on the fixed PATH, which `env -i`
# applies before it looks the command up (not "$BASH", which the env file,
# sourced with `set -a`, could overwrite).
# BEGIN cache-tmp-launch (deploy/host/tests/cache-tmp-expire-test.sh sources this)
start_cache_tmp_expiry() {
  local self="$1" log="${2:-/workspace/.stratum/cache-tmp-expire.log}"
  local lock="${3:-/workspace/.stratum/cache-tmp-expire.lock}"
  local fixed_path="/usr/local/bin:/usr/bin:/bin"
  mkdir -p -- "$(dirname -- "$log")"
  # One pass at a time: a second attach while a pass runs starts none.
  local expire_lock=()
  if [ -x /usr/bin/flock ] || [ -x /bin/flock ]; then
    expire_lock=(flock -n "$lock")
  fi
  /usr/bin/env -i PATH="$fixed_path" HOME=/home/stratum LANG=C.UTF-8 LC_ALL=C.UTF-8 \
    STRATUM_CACHE_TMP_EXPIRE_DAYS="${STRATUM_CACHE_TMP_EXPIRE_DAYS:-}" \
    STRATUM_CACHE_TMP_EXPIRE_BUDGET_SECS="${STRATUM_CACHE_TMP_EXPIRE_BUDGET_SECS:-}" \
    nohup timeout 1800 "${expire_lock[@]}" bash "$self" --expire-cache-tmp \
    >>"$log" 2>&1 </dev/null &
}
# END cache-tmp-launch

SESSION="${1:-main}"

# `stratum-workspace-attach --expire-cache-tmp` runs only the expiry above (the
# attach below starts it this way, in the background) and exits.
if [ "$SESSION" = "--expire-cache-tmp" ]; then
  # Whatever environment this was started with (start_cache_tmp_expiry clears
  # it, but the script can be run by hand), use the fixed search path.
  export PATH="/usr/local/bin:/usr/bin:/bin"
  unset BASH_ENV ENV STRATUM_CACHE_TMP_DIR
  expire_cache_tmp "$(date +%s)"
  exit 0
fi
TMUX_SOCK="/run/tmux/stratum.sock"
TMUX_CONF="/etc/stratum/tmux.conf"
AUTH_ROOT="/workspace/.stratum-auth"
EGRESS_SOCK="/run/egress/egress.sock"
MEMORY_SOCK="/run/memory/memory.sock"
GATEWAY_SOCK="/run/gateway/gateway.sock"
BRIDGE_BIN="/usr/local/bin/stratum-ws-bridge"
SESSIONS_BIN="/usr/local/bin/stratum-sessions"

export HOME="/home/stratum"
export TERM="${TERM:-xterm-256color}"
export COLORTERM="truecolor"
export LANG="C.UTF-8"
export LC_ALL="C.UTF-8"
export TMUX_TMPDIR="/run/tmux"
export PATH="/usr/local/bin:/usr/bin:/bin"
if [ -d /opt/stratum/bin ]; then
  export PATH="/opt/stratum/bin:$PATH"
fi
REGISTRY="/etc/stratum/mcp.json"
PROFILE="/etc/stratum/profile.toml"
SKILLS_STORE="/run/skills"
SIDECAR_DIR="/run/sidecars"
SKILLS_BIN="/usr/local/bin/stratum-skills"
WORKHORSE=0
if [ -f "$REGISTRY" ] && [ -x "$SKILLS_BIN" ]; then
  WORKHORSE=1
fi

# 1. Persistent per-tenant auth directories inside /workspace/.stratum-auth
umask 077
mkdir -p \
  "$AUTH_ROOT/claude" \
  "$AUTH_ROOT/codex" \
  "$AUTH_ROOT/gemini" \
  "$AUTH_ROOT/opencode-config" \
  "$AUTH_ROOT/opencode-data" \
  "$AUTH_ROOT/gh" \
  "$HOME/.config" \
  "$HOME/.local/share"
chmod 700 "$AUTH_ROOT"

link_auth() {
  local src="$1" dst="$2"
  if [ ! -e "$dst" ] && [ ! -L "$dst" ]; then
    ln -s "$src" "$dst"
  fi
}

link_auth "$AUTH_ROOT/claude"          "$HOME/.claude"
link_auth "$AUTH_ROOT/codex"           "$HOME/.codex"
link_auth "$AUTH_ROOT/gemini"          "$HOME/.gemini"
link_auth "$AUTH_ROOT/opencode-config" "$HOME/.config/opencode"
link_auth "$AUTH_ROOT/opencode-data"   "$HOME/.local/share/opencode"
link_auth "$AUTH_ROOT/gh"              "$HOME/.config/gh"

# Multi-repo workspaces (meta), on an image that carries it and names its two
# directories: meta's own folder, in the credential directory, and the root
# its worktree sets go under. Made here, owner-only, so that both exist
# before a harness or a shell first runs meta.
if command -v meta-mcp >/dev/null 2>&1; then
  for meta_dir in "${META_DATA_DIR:-}" "${META_WORKTREES:-}"; do
    case "$meta_dir" in
      /workspace/*) mkdir -p "$meta_dir" ;;
    esac
  done
fi

if [ ! -f "$AUTH_ROOT/claude/claude.json" ]; then
  printf '{}\n' > "$AUTH_ROOT/claude/claude.json"
fi
link_auth "$AUTH_ROOT/claude/claude.json" "$HOME/.claude.json"

# Workhorse: toolchain environment, secrets, caches (before anything that
# reads them).
if [ "$WORKHORSE" = 1 ]; then
  if [ -f /etc/stratum/toolchain.env ]; then
    set -a
    # shellcheck disable=SC1091
    . /etc/stratum/toolchain.env
    set +a
  fi
  # Per-tenant secrets (API keys, gateway tokens): KEY=value lines in a 0600
  # file inside the persistent auth directory; never in the image.
  if [ -f "$AUTH_ROOT/env" ]; then
    chmod 600 "$AUTH_ROOT/env"
    set -a
    # shellcheck disable=SC1091
    . "$AUTH_ROOT/env"
    set +a
  fi
  if [ -d /cache ] && [ -w /cache ]; then
    mkdir -p /cache/cargo /cache/npm /cache/npm-global /cache/uv /cache/uv-tools /cache/pip \
      /cache/xdg /cache/tmp /cache/codebase-memory
    export TMPDIR=/cache/tmp
    # Opt-in expiry of old entries in /cache/tmp. Nothing runs unless the
    # member or operator sets STRATUM_CACHE_TMP_EXPIRE_DAYS. In the background
    # and time-bounded, so attach is not delayed; there is no periodic job in
    # a workspace, so it runs at each attach.
    if [ -n "${STRATUM_CACHE_TMP_EXPIRE_DAYS:-}" ]; then
      start_cache_tmp_expiry "$0"
    fi
  fi
  # codebase-memory's daemon socket wants a directory it owns under a parent
  # that is not world-writable (so not /tmp); the tmpfs home is that, and
  # its socket does not outlive the worker.
  # $HOME exists, so .cbm-run is the only component made and -m covers it.
  # shellcheck disable=SC2174
  mkdir -p -m 0700 "$HOME/.cbm-run"
  mkdir -p /workspace/.stratum
fi

# GPU (opt-in, the runner's --workspace-gpu): CDI bind-mounts the host's
# NVIDIA driver libraries into the image's library directory (/usr/lib or its
# multiarch directory), but the Nix-built programs' glibc reads neither
# /etc/ld.so.cache nor /usr/lib. That directory also holds the image's own
# Debian libraries, so it cannot go on LD_LIBRARY_PATH whole. Link only the
# injected libraries into a directory of the worker's own tmpfs home and
# prepend that. Without /dev/nvidiactl nothing changes.
# BEGIN gpu-libs (deploy/host/tests/workspace-attach-gpu-test.sh sources this)
#
# gpu_lib_links MOUNTINFO FALLBACK_DIRS LINK_DIR [ROOT]
# The driver libraries are the files bind-mounted under /usr/lib* or /lib*
# whose name starts lib and contains .so (read from MOUNTINFO's mount
# points), with the symlinks beside each that the CDI hooks made
# (libcuda.so.1 -> libcuda.so.<driver version>). When MOUNTINFO names none,
# the files and links in FALLBACK_DIRS (space-separated) matching libcuda*,
# libnvidia*, libnvoptix* and libnvcuvid* are taken. Links each, by its own
# name, into LINK_DIR (the first of a name wins; 32-bit directories are
# skipped). ROOT (empty here; a test directory in the test) is prefixed to
# every mount point. Returns 1 when there was nothing to link.
gpu_lib_links() {
  local mountinfo="$1" fallback="$2" link_dir="$3" root="${4:-}"
  local -a found=()
  local point dir base stem cand dirs
  if [ -r "$mountinfo" ]; then
    while read -r _ _ _ _ point _; do
      case "$point" in *\\* | *..*) continue ;; esac
      case "$point" in /usr/lib*/lib*.so* | /lib*/lib*.so*) ;; *) continue ;; esac
      # 32-bit copies share the 64-bit names; they must not replace them.
      case "$point" in /usr/lib32/* | /lib32/* | */i386-linux-gnu/*) continue ;; esac
      point="$root$point"
      [ -f "$point" ] || continue
      found+=("$point")
      dir=${point%/*}
      base=${point##*/}
      stem=${base%%.so*}.so
      for cand in "$dir/$stem"*; do
        if [ -L "$cand" ] && [ "$(readlink -f -- "$cand")" = "$(readlink -f -- "$point")" ]; then
          found+=("$cand")
        fi
      done
    done <"$mountinfo"
  fi
  if [ "${#found[@]}" -eq 0 ]; then
    read -r -a dirs <<<"$fallback"
    for dir in "${dirs[@]}"; do
      for cand in "$dir"/libcuda*.so* "$dir"/libnvidia*.so* "$dir"/libnvoptix*.so* "$dir"/libnvcuvid*.so*; do
        [ -e "$cand" ] && found+=("$cand")
      done
    done
  fi
  [ "${#found[@]}" -gt 0 ] || return 1
  # $link_dir's parent exists, so -m covers the one directory made.
  # shellcheck disable=SC2174
  mkdir -p -m 0700 "$link_dir"
  local seen=" "
  for cand in "${found[@]}"; do
    base=${cand##*/}
    case "$seen" in *" $base "*) continue ;; esac
    seen="$seen$base "
    ln -sfn -- "$cand" "$link_dir/$base"
  done
}
# END gpu-libs
GPU_LIB_DIR="$HOME/.stratum-gpu-libs"
if [ -e /dev/nvidiactl ] \
  && gpu_lib_links /proc/self/mountinfo "/usr/lib /usr/lib64 /usr/lib/x86_64-linux-gnu /usr/lib/aarch64-linux-gnu" "$GPU_LIB_DIR"; then
  case ":${LD_LIBRARY_PATH:-}:" in
    *":$GPU_LIB_DIR:"*) ;;
    *) export LD_LIBRARY_PATH="$GPU_LIB_DIR${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" ;;
  esac
fi

# Sidecars are reached by name through the in-container bridge, never through
# the egress proxy (it only tunnels to public hosts): every sidecar name joins
# NO_PROXY. Names, not address ranges, because Node ignores CIDRs there.
NO_PROXY_LIST="localhost,127.0.0.1"
if [ -d "$SIDECAR_DIR" ]; then
  for sock in "$SIDECAR_DIR"/*.sock; do
    [ -S "$sock" ] || continue
    name="$(basename "$sock" .sock)"
    name="${name%-*}"
    case ",$NO_PROXY_LIST," in *",$name,"*) ;; *) NO_PROXY_LIST="$NO_PROXY_LIST,$name" ;; esac
  done
fi

# 2. In-container loopback egress bridge (network_mode: none -> allowlist proxy)
PROXY_ENV_ARGS=()
if [ -S "$EGRESS_SOCK" ] && [ -x "$BRIDGE_BIN" ]; then
  if ! pgrep -f "^$BRIDGE_BIN egress --listen 127[.]0[.]0[.]1:8118 " >/dev/null 2>&1; then
    nohup "$BRIDGE_BIN" egress --listen 127.0.0.1:8118 --socket "$EGRESS_SOCK" \
      >/tmp/stratum-egress-bridge.log 2>&1 </dev/null &
  fi
  export HTTP_PROXY="http://127.0.0.1:8118"
  export HTTPS_PROXY="http://127.0.0.1:8118"
  export http_proxy="http://127.0.0.1:8118"
  export https_proxy="http://127.0.0.1:8118"
  export NO_PROXY="$NO_PROXY_LIST"
  export no_proxy="$NO_PROXY_LIST"
  PROXY_ENV_ARGS=(
    -e "HTTP_PROXY=http://127.0.0.1:8118"
    -e "HTTPS_PROXY=http://127.0.0.1:8118"
    -e "NO_PROXY=$NO_PROXY_LIST"
    -e "no_proxy=$NO_PROXY_LIST"
  )
fi

# 2b. Model gateway bridge. The member's own gateway socket (stratum-gateway
# on the node holds the keys; this workspace holds none) becomes a loopback
# port. Nothing is pointed at it here: a harness uses it only when the
# profile or the member configures that harness with this address, since
# doing so takes the harness off its direct subscription route.
if [ -S "$GATEWAY_SOCK" ] && [ -x "$BRIDGE_BIN" ]; then
  if ! pgrep -f "stratum-ws-bridge gateway" >/dev/null 2>&1; then
    nohup "$BRIDGE_BIN" gateway --listen 127.0.0.1:8119 --socket "$GATEWAY_SOCK" \
      >/tmp/stratum-gateway-bridge.log 2>&1 </dev/null &
  fi
  export STRATUM_MODEL_GATEWAY="http://127.0.0.1:8119"
fi

# Workhorse: sidecars by name, then every registry MCP server and the
# pinned skills in every harness, then the skill check in the background.
if [ "$WORKHORSE" = 1 ]; then
  if [ -d "$SIDECAR_DIR" ] && [ -x "$BRIDGE_BIN" ]; then
    if ! pgrep -f "stratum-ws-bridge sidecars" >/dev/null 2>&1; then
      nohup "$BRIDGE_BIN" sidecars --dir "$SIDECAR_DIR" \
        >/tmp/stratum-sidecar-bridge.log 2>&1 </dev/null &
      sleep 1
    fi
  fi
  if [ -f "$SKILLS_STORE/index.json" ]; then
    # The profile is optional: without one, only the registry is projected.
    # Only the read-only, operator-reviewed store can supply a combined profile.
    if [ -d /run/member-apps ] && [ -f "$SKILLS_STORE/profile.toml" ]; then
      PROFILE="$SKILLS_STORE/profile.toml"
    fi
    PROFILE_ARGS=""
    [ -f "$PROFILE" ] && PROFILE_ARGS="--profile $PROFILE"
    # shellcheck disable=SC2086
    # A broken profile must not stop the workspace attaching: the failure is
    # recorded in project.log and said once on stderr, and attach goes on.
    if ! "$SKILLS_BIN" project --home "$HOME" --mcp "$REGISTRY" --store "$SKILLS_STORE" \
      --sidecars "$SIDECAR_DIR" $PROFILE_ARGS \
      --report /workspace/.stratum/projection-report.json \
      >/workspace/.stratum/project.log 2>&1; then
      echo "stratum-skills project failed (see /workspace/.stratum/project.log)" >&2
    fi
    if ! pgrep -f "stratum-skills check" >/dev/null 2>&1; then
      nohup "$SKILLS_BIN" check --store "$SKILLS_STORE" --sidecars "$SIDECAR_DIR" --mcp "$REGISTRY" \
        --json /workspace/.stratum/skills-check.json \
        --markdown /workspace/.stratum/skills-check.md \
        >/workspace/.stratum/skills-check.log 2>&1 </dev/null &
    fi
  fi
fi

# 3. Auto-wire per-tenant external memory MCP sidecar into all 4 harnesses
# (slim image only: on a workhorse image the profile's member-memory feature
# carries it, projected only while the socket answers).
if [ "$WORKHORSE" = 0 ] && [ -S "$MEMORY_SOCK" ] && [ -x "$BRIDGE_BIN" ]; then
  # Claude Code user-scoped MCP config (~/.claude.json -> $AUTH_ROOT/claude/claude.json)
  if command -v jq >/dev/null 2>&1; then
    CLAUDE_TMP="$(mktemp /tmp/claude-json.XXXXXX)"
    if jq '.mcpServers = (.mcpServers // {}) | .mcpServers["stratum-memory"] = (.mcpServers["stratum-memory"] // {"type":"stdio","command":"/usr/local/bin/stratum-ws-bridge","args":["stdio","--socket","/run/memory/memory.sock"]})' \
        "$AUTH_ROOT/claude/claude.json" > "$CLAUDE_TMP" 2>/dev/null; then
      mv "$CLAUDE_TMP" "$AUTH_ROOT/claude/claude.json"
    else
      rm -f "$CLAUDE_TMP"
    fi
  elif [ "$(tr -d '[:space:]' < "$AUTH_ROOT/claude/claude.json")" = "{}" ]; then
    cat > "$AUTH_ROOT/claude/claude.json" << 'JSON'
{
  "mcpServers": {
    "stratum-memory": {
      "type": "stdio",
      "command": "/usr/local/bin/stratum-ws-bridge",
      "args": ["stdio", "--socket", "/run/memory/memory.sock"]
    }
  }
}
JSON
  fi

  # Standard .mcp.json in $HOME for other compatible harnesses
  if [ ! -f "$HOME/.mcp.json" ]; then
    cat > "$HOME/.mcp.json" << 'JSON'
{
  "mcpServers": {
    "stratum-memory": {
      "command": "/usr/local/bin/stratum-ws-bridge",
      "args": ["stdio", "--socket", "/run/memory/memory.sock"]
    }
  }
}
JSON
  fi

  # Antigravity CLI (agy) MCP servers. agy reads `~/.gemini/config/mcp_config.json`
  # and ignores `mcpServers` in `~/.gemini/settings.json`; the shape is the one
  # `agy mcp add` writes (no "type", "disabled" always present). A settings.json
  # seeded by an earlier release is left alone: agy ignores it.
  if [ ! -f "$AUTH_ROOT/gemini/config/mcp_config.json" ]; then
    mkdir -p "$AUTH_ROOT/gemini/config"
    cat > "$AUTH_ROOT/gemini/config/mcp_config.json" << 'JSON'
{
  "mcpServers": {
    "stratum-memory": {
      "args": ["stdio", "--socket", "/run/memory/memory.sock"],
      "command": "/usr/local/bin/stratum-ws-bridge",
      "disabled": false
    }
  }
}
JSON
  fi

  # Codex CLI config.toml
  if [ ! -f "$AUTH_ROOT/codex/config.toml" ]; then
    cat > "$AUTH_ROOT/codex/config.toml" << 'TOML'
[mcp_servers.stratum-memory]
command = "/usr/local/bin/stratum-ws-bridge"
args = ["stdio", "--socket", "/run/memory/memory.sock"]
TOML
  fi

  # OpenCode v2 config
  if [ ! -f "$AUTH_ROOT/opencode-config/opencode.json" ]; then
    cat > "$AUTH_ROOT/opencode-config/opencode.json" << 'JSON'
{
  "mcp": {
    "stratum-memory": {
      "type": "local",
      "command": ["/usr/local/bin/stratum-ws-bridge", "stdio", "--socket", "/run/memory/memory.sock"],
      "enabled": true
    }
  }
}
JSON
  fi
fi

# Reconnect only an opted-in member, after projecting the environment and
# before any tab can run codex resume. Codex owns locking and stale sockets.
start_codex_daemon() {
  local settings="${CODEX_HOME:-$HOME/.codex}/app-server-daemon/settings.json"
  [ "$WORKHORSE" = 1 ] && [ -f "$settings" ] || return 0
  command -v codex >/dev/null && command -v jq >/dev/null || return 0
  jq -es 'length == 1 and .[0].remoteControlEnabled == true' "$settings" >/dev/null 2>&1 || return 0
  # Never take over the attach terminal or require a running daemon to log in.
  if ! timeout -k 2s 15s codex app-server daemon start </dev/null >/dev/null 2>&1; then
    echo "Codex daemon start failed. Check codex app-server daemon version." >&2
  fi
}
start_codex_daemon

# Helper: choose default interactive shell (fish if installed, else bash)
SHELL_BIN="/bin/bash"
if [ -x /usr/bin/fish ]; then
  SHELL_BIN="/usr/bin/fish"
fi

TMUX_ARGS=(-u -S "$TMUX_SOCK")
if [ -f "$TMUX_CONF" ]; then
  TMUX_ARGS+=(-f "$TMUX_CONF")
fi

# Terminal, proxy and auth environment, set globally in the tmux server for
# every window and pane. Needs a running server.
push_tmux_environment() {
  tmux -u -S "$TMUX_SOCK" set-environment -g COLORTERM "truecolor"
  tmux -u -S "$TMUX_SOCK" set-environment -g LANG "C.UTF-8"
  tmux -u -S "$TMUX_SOCK" set-environment -g LC_ALL "C.UTF-8"
  if [ -S "$EGRESS_SOCK" ]; then
    tmux -S "$TMUX_SOCK" set-environment -g HTTP_PROXY "http://127.0.0.1:8118"
    tmux -S "$TMUX_SOCK" set-environment -g HTTPS_PROXY "http://127.0.0.1:8118"
    tmux -S "$TMUX_SOCK" set-environment -g NO_PROXY "$NO_PROXY_LIST"
    tmux -S "$TMUX_SOCK" set-environment -g no_proxy "$NO_PROXY_LIST"
    tmux -S "$TMUX_SOCK" set-environment -g http_proxy "http://127.0.0.1:8118"
    tmux -S "$TMUX_SOCK" set-environment -g https_proxy "http://127.0.0.1:8118"
  fi
  tmux -S "$TMUX_SOCK" set-environment -g STRATUM_MEMORY_SOCKET "$MEMORY_SOCK"
  if [ -n "${STRATUM_MODEL_GATEWAY:-}" ]; then
    tmux -S "$TMUX_SOCK" set-environment -g STRATUM_MODEL_GATEWAY "$STRATUM_MODEL_GATEWAY"
  fi
  # The member skill store, when the runner mounted one: it set the variable
  # in the container, so this script has it; name it to the tmux server too,
  # so every pane's `stratum-skills` (serve, add, remove) reads the same store.
  if [ -n "${STRATUM_SKILLS_MEMBER_STORE:-}" ]; then
    tmux -S "$TMUX_SOCK" set-environment -g STRATUM_SKILLS_MEMBER_STORE "$STRATUM_SKILLS_MEMBER_STORE"
  fi
  tmux -S "$TMUX_SOCK" set-environment -g PATH "$PATH"
  if [ -n "${LD_LIBRARY_PATH:-}" ]; then
    tmux -S "$TMUX_SOCK" set-environment -g LD_LIBRARY_PATH "$LD_LIBRARY_PATH"
  fi
  # The projected harness configs name secrets as ${VAR}, which each harness
  # expands from its own environment: push every name in the secrets file
  # into the server, so panes see a value changed since the server started.
  if [ -f "$AUTH_ROOT/env" ]; then
    while IFS='=' read -r key _; do
      key=${key#export }
      case "$key" in '' | \#* | *[!A-Za-z0-9_]*) continue ;; esac
      tmux -S "$TMUX_SOCK" set-environment -g "$key" "${!key-}"
    done < "$AUTH_ROOT/env"
  fi
  if [ "${TMPDIR:-}" ]; then
    tmux -S "$TMUX_SOCK" set-environment -g TMPDIR "$TMPDIR"
  fi
}

# 4. Tabs, when the session does not exist yet. The declared layout is
# applied by `stratum-sessions apply`, which creates the session and its tabs
# and never ends a running one. A member's own declaration that is refused
# does not stop the attach: the node's default is applied and the reason is
# in the log and in `stratum-sessions list`.
if [ -x "$SESSIONS_BIN" ] && ! tmux -u -S "$TMUX_SOCK" has-session -t "$SESSION" 2>/dev/null; then
  # A new tmux server takes its global environment from the process that
  # starts it, so everything exported above reaches the first tabs. The
  # memory socket is the one name the seeding sets without exporting.
  export STRATUM_MEMORY_SOCKET="$MEMORY_SOCK"
  # A server that is already running (an attach to a second session name)
  # takes this attach's values before its tabs start.
  if tmux -S "$TMUX_SOCK" list-sessions >/dev/null 2>&1; then
    push_tmux_environment
  fi
  SESSIONS_ARGS=(--socket "$TMUX_SOCK" --session "$SESSION")
  if [ -f "$TMUX_CONF" ]; then
    SESSIONS_ARGS+=(--config "$TMUX_CONF")
  fi
  if ! "$SESSIONS_BIN" "${SESSIONS_ARGS[@]}" apply >/tmp/stratum-sessions-apply.log 2>&1; then
    echo "stratum-sessions apply reported a failure; see /tmp/stratum-sessions-apply.log" >&2
  fi
  if tmux -u -S "$TMUX_SOCK" has-session -t "$SESSION" 2>/dev/null; then
    push_tmux_environment
  fi
fi

# Fallback: an image without `stratum-sessions`, or an apply that left no
# session. Seeds the same eight tabs imperatively.
if ! tmux -u -S "$TMUX_SOCK" has-session -t "$SESSION" 2>/dev/null; then
  # Only image-owned locations. The workhorse links its Nix tools in /opt.
  VIEW_BIN=""
  for view in /usr/local/bin/systemscape /opt/stratum/bin/systemscape; do
    if [ -x "$view" ] && timeout 5 "$view" --version >/dev/null 2>&1; then
      VIEW_BIN="$view"
      break
    fi
  done

  # Tab 0: System (systemscape or top)
  if [ -n "$VIEW_BIN" ]; then
    SYS_CMD="export SYSTEMSCAPE_RENDERER=\${SYSTEMSCAPE_RENDERER:-tgk}; exec $VIEW_BIN"
  else
    SYS_CMD="exec top"
  fi
  tmux "${TMUX_ARGS[@]}" new-session -d -s "$SESSION" -n "System" -c /workspace \
    "${PROXY_ENV_ARGS[@]}" "/bin/bash -lc '$SYS_CMD || exec $SHELL_BIN'"
  tmux -S "$TMUX_SOCK" set-window-option -t "${SESSION}:0" @stratum-owned 1

  push_tmux_environment

  # Tab 1: Sessions (workspace tab overview & switcher)
  SESS_CMD="while :; do clear; echo '=== Stratum Workspace Sessions ==='; tmux -S $TMUX_SOCK list-windows -t $SESSION -F '  #I: #W  (#{window_panes} panes)  cmd=#{pane_current_command}  #{?window_active,[active],}'; echo; echo 'Harnesses: claude | codex | agy | opencode --standalone --auto'; echo 'Memory MCP: $([ -S $MEMORY_SOCK ] && echo connected || echo unavailable)  |  Egress Proxy: $([ -S $EGRESS_SOCK ] && echo allowlist-active || echo offline)'; sleep 3; done"
  tmux -S "$TMUX_SOCK" new-window -t "${SESSION}:1" -n "Sessions" -c /workspace \
    "/bin/bash -lc \"$SESS_CMD\""
  tmux -S "$TMUX_SOCK" set-window-option -t "${SESSION}:1" @stratum-owned 1

  # Tab 2: Activity (systemscape --activity or live workspace watcher)
  if [ -n "$VIEW_BIN" ]; then
    ACT_CMD="export SYSTEMSCAPE_RENDERER=\${SYSTEMSCAPE_RENDERER:-tgk}; exec $VIEW_BIN --activity"
  else
    ACT_CMD="while :; do clear; echo \"=== Stratum Workspace Activity ===\"; ps -eo pid,pcpu,pmem,etime,comm --sort=-pcpu | head -20; sleep 3; done"
  fi
  tmux -S "$TMUX_SOCK" new-window -t "${SESSION}:2" -n "Activity" -c /workspace \
    "/bin/bash -lc '$ACT_CMD || exec $SHELL_BIN'"
  tmux -S "$TMUX_SOCK" set-window-option -t "${SESSION}:2" @stratum-owned 1

  # Tab 3: Federation (systemscape --federation /run/telemetry across LAN peers)
  if [ -d /run/telemetry ] && [ -n "$VIEW_BIN" ]; then
    FED_CMD="export SYSTEMSCAPE_RENDERER=\${SYSTEMSCAPE_RENDERER:-tgk}; export SYSTEMSCAPE_FEDERATION_VIEW=3d; exec $VIEW_BIN --federation /run/telemetry"
  else
    FED_CMD="while :; do clear; echo \"=== Stratum Federation Hardware Monitor ===\"; ls -la /run/telemetry 2>/dev/null || echo \"no /run/telemetry mount\"; sleep 3; done"
  fi
  tmux -S "$TMUX_SOCK" new-window -t "${SESSION}:3" -n "Federation" -c /workspace \
    "/bin/bash -lc '$FED_CMD || exec $SHELL_BIN'"
  tmux -S "$TMUX_SOCK" set-window-option -t "${SESSION}:3" @stratum-owned 1

  # Tabs 4..7: Default work shells (alpha, beta, gamma, delta)
  IDX=4
  for NAME in alpha beta gamma delta; do
    tmux -S "$TMUX_SOCK" new-window -t "${SESSION}:${IDX}" -n "$NAME" -c /workspace "$SHELL_BIN"
    tmux -S "$TMUX_SOCK" set-window-option -t "${SESSION}:${IDX}" @stratum-owned 1
    IDX=$((IDX + 1))
  done

  # Focus 'alpha' (tab 4) on first attach
  tmux -S "$TMUX_SOCK" select-window -t "${SESSION}:4"
fi

exec tmux -u -S "$TMUX_SOCK" attach-session -t "$SESSION"
