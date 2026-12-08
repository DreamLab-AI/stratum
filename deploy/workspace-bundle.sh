#!/usr/bin/env bash
# Stage pinned Agentbox/Nix coding harnesses, monitoring TUIs, minimal Nix
# runtime libraries, and stratum-ws-bridge into a Docker build context for
# `deploy/Dockerfile.workspace.harnesses`.
#
# Usage:
#   deploy/workspace-bundle.sh <out_context_dir> <path_to_stratum_ws_bridge> [path_to_stratum_sessions]
#
# With the third argument the image carries `stratum-sessions`, and the
# attach script opens the declared tabs (etc/sessions.toml) with it. Without
# it the image is as before: the attach script seeds the same eight tabs
# imperatively.
set -euo pipefail

OUT_DIR="${1:?usage: $0 <out_context_dir> <path_to_stratum_ws_bridge> [path_to_stratum_sessions]}"
BRIDGE_BIN="${2:?missing path to compiled stratum-ws-bridge binary}"
SESSIONS_BIN="${3:-}"
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"

if [ ! -x "$BRIDGE_BIN" ]; then
  echo "error: stratum-ws-bridge not executable at $BRIDGE_BIN" >&2
  exit 1
fi
if [ -n "$SESSIONS_BIN" ] && [ ! -x "$SESSIONS_BIN" ]; then
  echo "error: stratum-sessions not executable at $SESSIONS_BIN" >&2
  exit 1
fi

rm -rf "$OUT_DIR"
mkdir -p "$OUT_DIR/nix-store" "$OUT_DIR/bin" "$OUT_DIR/etc"

cp "$SCRIPT_DIR/workspace/tmux.conf" "$OUT_DIR/etc/tmux.conf"
cp "$SCRIPT_DIR/workspace/stratum-workspace-attach.sh" "$OUT_DIR/etc/stratum-workspace-attach.sh"
cp "$SCRIPT_DIR/workspace/sessions.toml" "$OUT_DIR/etc/sessions.toml"
cp "$BRIDGE_BIN" "$OUT_DIR/bin/stratum-ws-bridge"
if [ -n "$SESSIONS_BIN" ]; then
  cp "$SESSIONS_BIN" "$OUT_DIR/bin/stratum-sessions"
else
  echo "note: no stratum-sessions binary given; the image will seed its tabs imperatively" >&2
fi

# Copy pinned harness & TUI binaries and record any Nix runtime lib dirs they reference
copy_nix_dir() {
  local dir="$1"
  local base
  base="$(basename "$dir")"
  case "$base" in
    *claude-code*|*codex*|*antigravity*|*opencode*|*systemscape*|*agentbox-sessions*)
      return 0
      ;;
  esac
  if [ ! -e "$OUT_DIR/nix-store/$base" ]; then
    cp -a "$dir" "$OUT_DIR/nix-store/$base"
    chmod -R u+w "$OUT_DIR/nix-store/$base"
  fi
}

for tool in claude codex agy opencode systemscape agentbox-sessions; do
  if [ "$tool" = "systemscape" ] && [ -n "${SYSTEMSCAPE_BIN:-}" ] && [ -x "${SYSTEMSCAPE_BIN}" ]; then
    bin_path="${SYSTEMSCAPE_BIN}"
  else
    bin_path="$(command -v "$tool" 2>/dev/null || true)"
  fi
  if [ -z "$bin_path" ]; then
    echo "warn: $tool not found on PATH; skipping" >&2
    continue
  fi
  real_bin="$(readlink -f "$bin_path")"
  # Unwrap Nix makeWrapper binaries (.claude-wrapped, .opencode-wrapped, etc.)
  wrapped="$(dirname "$real_bin")/.${tool}-wrapped"
  if [ -x "$wrapped" ]; then
    real_bin="$wrapped"
  fi
  echo "bundling $tool <- $real_bin"
  # Copy the binary directly into /usr/local/bin/<tool>
  cp -L "$real_bin" "$OUT_DIR/bin/$tool"
  chmod 0755 "$OUT_DIR/bin/$tool"

  # Inspect ELF interpreter and RUNPATH for /nix/store/<pkg> runtime deps
  if command -v readelf >/dev/null 2>&1; then
    while IFS= read -r nix_dir; do
      [ -d "$nix_dir" ] && copy_nix_dir "$nix_dir"
    done < <(
      {
        readelf -l "$real_bin" 2>/dev/null | grep -oE '/nix/store/[^/ ]+' || true
        readelf -d "$real_bin" 2>/dev/null | grep -oE '/nix/store/[^/: ]+' || true
      } | sort -u
    )
  fi
done

# Avoid copying the huge top-level harness /nix/store dirs (we already placed
# their standalone binaries in bin/); keep only shared runtime lib dirs (glibc, gcc-lib)
for tool in claude-code codex antigravity opencode systemscape agentbox-sessions; do
  rm -rf "$OUT_DIR/nix-store"/*"${tool}"*
done

echo "staged workspace build context in $OUT_DIR:"
du -sh "$OUT_DIR/bin" "$OUT_DIR/nix-store"
ls -lh "$OUT_DIR/bin"
