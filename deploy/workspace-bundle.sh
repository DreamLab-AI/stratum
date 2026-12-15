#!/usr/bin/env bash
# Stage pinned Agentbox/Nix coding harnesses, monitoring TUIs, minimal Nix
# runtime libraries, and stratum-ws-bridge into a Docker build context for
# `deploy/Dockerfile.workspace.harnesses`.
#
# Usage:
#   deploy/workspace-bundle.sh <out_context_dir> <path_to_stratum_ws_bridge | -> [path_to_stratum_sessions]
#
# `stratum-ws-bridge` is built in the image from this repository's source
# (the `bridge` stage of the Dockerfile, with cargo-auditable and the
# deployment lock, as deploy/Dockerfile builds it) unless a prebuilt binary is
# given: pass `-` to build it, or a path to override the build.
#
# With the third argument the image carries `stratum-sessions`, and the
# attach script opens the declared tabs (etc/sessions.toml) with it. Without
# it the image is as before: the attach script seeds the same eight tabs
# imperatively. (The deployment lock does not cover `stratum-sessions` yet, so
# it is not built in the image; give a binary built with cargo-auditable.)
#
# Harness binaries (claude, codex, agy, opencode, systemscape,
# agentbox-sessions) are taken from PATH. When `nix-store` is there, each
# one's full runtime closure is copied, minus the harness packages
# themselves. Without it, the Nix libraries a binary's interpreter and RUNPATH
# name are copied, and so is libgcc_s, which glibc loads at run time for
# unwinding and thread cancellation and no RUNPATH names. The image build then
# runs deploy/workspace/check-binaries-load.sh, which fails it if any binary
# cannot load.
#
# Environment: SYSTEMSCAPE_BIN overrides the systemscape found on PATH.
set -euo pipefail

OUT_DIR="${1:?usage: $0 <out_context_dir> <path_to_stratum_ws_bridge | -> [path_to_stratum_sessions | -]}"
BRIDGE_BIN="${2:?missing path to compiled stratum-ws-bridge binary, or - to build it in the image}"
SESSIONS_BIN="${3:--}"
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

if [ "$BRIDGE_BIN" = "-" ]; then
  BRIDGE_BIN=""
elif [ ! -x "$BRIDGE_BIN" ]; then
  echo "error: stratum-ws-bridge not executable at $BRIDGE_BIN" >&2
  exit 1
fi
if [ "$SESSIONS_BIN" = "-" ]; then
  SESSIONS_BIN=""
elif [ -n "$SESSIONS_BIN" ] && [ ! -x "$SESSIONS_BIN" ]; then
  echo "error: stratum-sessions not executable at $SESSIONS_BIN" >&2
  exit 1
fi

rm -rf "$OUT_DIR"
mkdir -p "$OUT_DIR/nix-store" "$OUT_DIR/bin" "$OUT_DIR/etc" "$OUT_DIR/src" "$OUT_DIR/pins"

cp "$SCRIPT_DIR/workspace/tmux.conf" "$OUT_DIR/etc/tmux.conf"
cp "$SCRIPT_DIR/workspace/stratum-workspace-attach.sh" "$OUT_DIR/etc/stratum-workspace-attach.sh"
cp "$SCRIPT_DIR/workspace/sessions.toml" "$OUT_DIR/etc/sessions.toml"
cp "$SCRIPT_DIR/workspace/check-binaries-load.sh" "$OUT_DIR/etc/check-binaries-load.sh"
if [ -n "$BRIDGE_BIN" ]; then
  cp "$BRIDGE_BIN" "$OUT_DIR/bin/stratum-ws-bridge"
fi
if [ -n "$SESSIONS_BIN" ]; then
  cp "$SESSIONS_BIN" "$OUT_DIR/bin/stratum-sessions"
fi
if [ -z "$BRIDGE_BIN" ] || [ -z "$SESSIONS_BIN" ]; then
  # Stage the deployment workspace (internal crates, published crates from
  # crates.io), its lock, and the pinned cargo-auditable checksum so the
  # Dockerfile builds stratum-ws-bridge and stratum-sessions from source.
  sh "$SCRIPT_DIR/registry-workspace.sh" "$REPO_ROOT" "$OUT_DIR/src"
  cp "$SCRIPT_DIR/Cargo.lock" "$OUT_DIR/src/Cargo.lock"
  cp "$SCRIPT_DIR/cargo-auditable.sha256" "$OUT_DIR/pins/cargo-auditable.sha256"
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

# The store path of a file: /nix/store/<hash>-<name>, or nothing.
store_root_of() {
  if [[ "$1" =~ ^(/nix/store/[^/]+) ]]; then
    printf '%s\n' "${BASH_REMATCH[1]}"
  fi
}

BUNDLED=()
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
  BUNDLED+=("$real_bin")
  # Copy the binary directly into /usr/local/bin/<tool>
  cp -L "$real_bin" "$OUT_DIR/bin/$tool"
  chmod 0755 "$OUT_DIR/bin/$tool"

  # With Nix on the build host, the whole runtime closure of the package the
  # binary came from: whatever it, or its glibc, loads at run time.
  if command -v nix-store >/dev/null 2>&1 && root="$(store_root_of "$real_bin")" && [ -n "$root" ]; then
    while IFS= read -r nix_dir; do
      [ -d "$nix_dir" ] && copy_nix_dir "$nix_dir"
    done < <(nix-store -qR "$root")
  fi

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

# Without nix-store the closure was not walked. glibc dlopens libgcc_s.so.1 for
# unwinding and thread cancellation, and it looks only in its own "system
# search path", which is stored in the loader (ld-linux*.so.*), not in
# libc.so.6, and not in any RUNPATH. Copy every store path the staged glibc's
# libc.so.6 and loader name; that brings the xgcc-*-libgcc directory the loader
# searches. If the loader names none that holds libgcc_s.so.1, say so: the
# image's load check fails the build for the same reason.
if ! command -v nix-store >/dev/null 2>&1; then
  shopt -s nullglob
  for glibc_dir in "$OUT_DIR"/nix-store/*-glibc-*; do
    for lib in "$glibc_dir"/lib/libc.so.6 "$glibc_dir"/lib/ld-linux*.so*; do
      [ -f "$lib" ] || continue
      while IFS= read -r ref; do
        if [ -d "$ref" ]; then copy_nix_dir "$ref"; fi
      done < <(grep -aoE '/nix/store/[a-z0-9]{32}-[A-Za-z0-9._+-]+' "$lib" | sort -u)
    done
    have_gcc_lib=0
    for _ in "$OUT_DIR"/nix-store/*/lib/libgcc_s.so.1; do have_gcc_lib=1; done
    if [ "$have_gcc_lib" -eq 0 ]; then
      echo "warn: $(basename "$glibc_dir") names no directory with libgcc_s.so.1; the image's load check will fail" >&2
    fi
  done
  shopt -u nullglob
fi

# Avoid copying the huge top-level harness /nix/store dirs (we already placed
# their standalone binaries in bin/); keep only shared runtime lib dirs (glibc, gcc-lib)
for tool in claude-code codex antigravity opencode systemscape agentbox-sessions; do
  rm -rf "$OUT_DIR/nix-store"/*"${tool}"*
done

echo "staged workspace build context in $OUT_DIR:"
du -sh "$OUT_DIR/bin" "$OUT_DIR/nix-store"
ls -lh "$OUT_DIR/bin"
if [ -z "$BRIDGE_BIN" ]; then
  echo "stratum-ws-bridge is not staged: the image builds it from $OUT_DIR/src" >&2
fi
