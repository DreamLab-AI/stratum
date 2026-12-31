#!/usr/bin/env bash
# Stage pinned coding harnesses, monitoring TUIs, minimal Nix
# runtime libraries, and stratum-ws-bridge into a Docker build context for
# `deploy/Dockerfile.workspace.harnesses`.
#
# Usage:
#   deploy/workspace-bundle.sh <out_context_dir> <path_to_stratum_ws_bridge | -> [path_to_stratum_sessions | -]
#
# `stratum-ws-bridge` and `stratum-sessions` are built in the image from this
# repository's source (the `bridge` stage of the Dockerfile, with
# cargo-auditable and the deployment lock, as deploy/Dockerfile builds them)
# unless a prebuilt binary is given: pass `-` (the default for the third
# argument) to build one, or a path to override the build. The attach script
# opens the declared tabs (etc/sessions.toml) with stratum-sessions.
#
# Systemscape defaults to the verified static release. Explicit overrides
# and checksum pins keep the local bundling path for offline operators.
# Harness binaries (claude, codex, agy, opencode)
# are taken from PATH. When `nix-store` is there, each
# one's full runtime closure is copied, minus the harness packages
# themselves. Without it, the Nix libraries a binary's interpreter and RUNPATH
# name are copied, and so is libgcc_s, which glibc loads at run time for
# unwinding and thread cancellation and no RUNPATH names. The image build then
# runs deploy/workspace/check-binaries-load.sh, which fails it if any binary
# cannot load.
#
# Environment, per harness tool (CLAUDE, CODEX, AGY, OPENCODE, SYSTEMSCAPE):
#   <TOOL>_BIN     explicit path, used instead of the PATH lookup; a path that
#                  is not executable fails the bundle.
#   <TOOL>_SHA256  expected sha256 of the file that is bundled (after the Nix
#                  wrapper is unwrapped); a mismatch fails the bundle. A tool
#                  with a pin that is not found also fails it.
# Provenance: etc/harness-manifest.tsv (-> /etc/stratum/harness-manifest.tsv in
# the image) has one line per bundled binary: name, source path, version
# string, sha256. Also for a prebuilt stratum-ws-bridge or stratum-sessions.
# A Nix store path the binary names (interpreter, RUNPATH) that does not exist
# on the build host fails the bundle, as does a staged Nix glibc with no
# libgcc_s.so.1 in a directory its loader names.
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

MANIFEST="$OUT_DIR/etc/harness-manifest.tsv"
printf '# name\tsource\tversion\tsha256\n' >"$MANIFEST"
die() { echo "error: $*" >&2; exit 1; }

# record_manifest <name> <source path> <staged file>
record_manifest() {
  local ver sum
  sum="$(sha256sum "$3" | cut -d' ' -f1)"
  ver="$(timeout 10 "$3" --version </dev/null 2>/dev/null | head -n 1 | tr '\t\r' '  ' || true)"
  printf '%s\t%s\t%s\t%s\n' "$1" "$2" "${ver:-unknown}" "$sum" >>"$MANIFEST"
}

cp "$SCRIPT_DIR/workspace/tmux.conf" "$OUT_DIR/etc/tmux.conf"
cp "$SCRIPT_DIR/workspace/stratum-workspace-attach.sh" "$OUT_DIR/etc/stratum-workspace-attach.sh"
cp "$SCRIPT_DIR/workspace/sessions.toml" "$OUT_DIR/etc/sessions.toml"
cp "$SCRIPT_DIR/workspace/check-binaries-load.sh" "$OUT_DIR/etc/check-binaries-load.sh"
if [ -n "$BRIDGE_BIN" ]; then
  cp "$BRIDGE_BIN" "$OUT_DIR/bin/stratum-ws-bridge"
  record_manifest stratum-ws-bridge "$BRIDGE_BIN" "$OUT_DIR/bin/stratum-ws-bridge"
fi
if [ -n "$SESSIONS_BIN" ]; then
  cp "$SESSIONS_BIN" "$OUT_DIR/bin/stratum-sessions"
  record_manifest stratum-sessions "$SESSIONS_BIN" "$OUT_DIR/bin/stratum-sessions"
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
    *claude-code*|*codex*|*antigravity*|*opencode*|*systemscape*)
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
for tool in claude codex agy opencode systemscape; do
  upper="$(printf '%s' "$tool" | tr '[:lower:]' '[:upper:]')"
  override_var="${upper}_BIN"
  sha_var="${upper}_SHA256"
  override="${!override_var:-}"
  expected_sha="${!sha_var:-}"
  if [[ $tool == systemscape && -z $override && -z $expected_sha ]]; then
    url=https://github.com/DreamLab-AI/systemscape/releases/download/v0.6.0/systemscape-x86_64-unknown-linux-musl
    digest=2d41e99ca799cdc5fb869819a38bd7ba7e54e48c1c0ce2a040d33c41cbd17dc1
    dest="$OUT_DIR/bin/systemscape"
    curl --fail --silent --show-error --location --proto '=https' --retry 3 "$url" -o "$dest"
    [[ $(sha256sum <"$dest" | cut -d' ' -f1) == "$digest" ]] || die "systemscape sha256 mismatch"
    chmod 0755 "$dest"
    [[ $(timeout 5 "$dest" --renderers) == "ansi tgk" ]] || die "missing TGK renderer"
    record_manifest "$tool" "$url" "$dest"
    continue
  fi
  if [ -n "$override" ]; then
    [ -x "$override" ] || die "$override_var=$override is not executable"
    bin_path="$override"
  else
    bin_path="$(command -v "$tool" 2>/dev/null || true)"
  fi
  if [ -z "$bin_path" ]; then
    [ -z "$expected_sha" ] || die "$sha_var is set but $tool was not found (set $override_var)"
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
  if [ -n "$expected_sha" ]; then
    actual_sha="$(sha256sum "$OUT_DIR/bin/$tool" | cut -d' ' -f1)"
    [ "$actual_sha" = "$expected_sha" ] || die "$tool sha256 mismatch: $real_bin is $actual_sha, $sha_var expects $expected_sha"
  fi
  record_manifest "$tool" "$real_bin" "$OUT_DIR/bin/$tool"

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
      [ -d "$nix_dir" ] || die "$tool ($real_bin) names $nix_dir, which does not exist on this host: the dependency cannot be resolved"
      copy_nix_dir "$nix_dir"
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
      die "$(basename "$glibc_dir") names no directory with libgcc_s.so.1 (glibc loads it for unwinding); install nix-store on the build host or bundle a libgcc"
    fi
  done
  shopt -u nullglob
fi

# Avoid copying the huge top-level harness /nix/store dirs (we already placed
# their standalone binaries in bin/); keep only shared runtime lib dirs (glibc, gcc-lib)
for tool in claude-code codex antigravity opencode systemscape; do
  rm -rf "$OUT_DIR/nix-store"/*"${tool}"*
done

echo "staged workspace build context in $OUT_DIR:"
du -sh "$OUT_DIR/bin" "$OUT_DIR/nix-store"
ls -lh "$OUT_DIR/bin"
if [ -z "$BRIDGE_BIN" ]; then
  echo "stratum-ws-bridge is not staged: the image builds it from $OUT_DIR/src" >&2
fi
