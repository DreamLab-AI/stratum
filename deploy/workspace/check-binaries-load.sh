#!/usr/bin/env bash
# Build-time check for the harness image: every binary that was bundled must
# load, and a Nix glibc must have what it dlopens at run time.
#
# Run by `RUN` in deploy/Dockerfile.workspace.harnesses, with no network,
# after the bundle is copied in. A bad bundle fails the image build here,
# instead of a tab failing for a member at run time (alpha.20: a harness whose
# glibc could not find libgcc_s.so.1 for unwinding).
#
# Usage: check-binaries-load.sh [bin_dir]     (default /usr/local/bin)
#
# What it does:
#   1. For every Nix glibc in /nix/store: each store path its libc.so.6 names
#      must exist, and some libgcc_s.so.1 must exist under /nix/store.
#   2. For every ELF file in bin_dir: run it with `--version` (10 s limit, no
#      input, a throwaway HOME). It fails on exit status 126 or 127 (cannot be
#      executed: missing interpreter), or output that says a library could not
#      be found or loaded. Any other exit status is accepted: a binary that does
#      not know `--version` still proved that it loads.
#   3. For a binary whose interpreter is not in /nix/store, `ldd` must not
#      report a missing library.
set -u

dir="${1:-/usr/local/bin}"
fail=0
say() { printf 'check-binaries-load: %s\n' "$*" >&2; }
bad() { say "FAIL: $*"; fail=1; }

scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
export HOME="$scratch/home" XDG_CONFIG_HOME="$scratch/home/.config" XDG_CACHE_HOME="$scratch/home/.cache"
mkdir -p "$HOME"

elf_magic="$(printf '\177ELF')"
is_elf() { [ -f "$1" ] && [ "$(head -c4 "$1" 2>/dev/null)" = "$elf_magic" ]; }

# 1. A Nix glibc needs its own references, and libgcc_s.so.1 in the directories
#    its loader searches. glibc dlopens libgcc_s for unwinding and thread
#    cancellation, looking only in the loader's "system search path" (stored in
#    the loader, not in libc.so.6, and not in any binary's RUNPATH), so a
#    libgcc_s elsewhere in /nix/store does not help.
shopt -s nullglob
libcs=(/nix/store/*-glibc-*/lib/libc.so.6)
for libc in "${libcs[@]}"; do
  glibc_lib="$(dirname "$libc")"
  for lib in "$libc" "$glibc_lib"/ld-linux*.so*; do
    [ -f "$lib" ] || continue
    while IFS= read -r ref; do
      [ -e "$ref" ] || bad "$lib names $ref, which is not in the image"
    done < <(grep -aoE '/nix/store/[a-z0-9]{32}-[A-Za-z0-9._+-]+' "$lib" | sort -u)
  done
  found=0
  loader_ok=0
  for loader in "$glibc_lib"/ld-linux*.so.*; do
    [ -x "$loader" ] || continue
    if paths="$(timeout 10 "$loader" --help 2>/dev/null </dev/null)" && [ -n "$paths" ]; then
      loader_ok=1
      while IFS= read -r d; do
        [ -e "$d/libgcc_s.so.1" ] && found=1
      done < <(printf '%s\n' "$paths" | sed -nE 's/^ *(\/[^ ]+) \(system search path\)$/\1/p')
    fi
    break
  done
  if [ "$loader_ok" -eq 0 ]; then
    # The loader would not report its path: accept a libgcc_s in any directory it names.
    for lib in "$glibc_lib"/ld-linux*.so*; do
      while IFS= read -r ref; do
        [ -e "$ref/lib/libgcc_s.so.1" ] && found=1
      done < <(grep -aoE '/nix/store/[a-z0-9]{32}-[A-Za-z0-9._+-]+' "$lib" | sort -u)
    done
  fi
  [ "$found" -eq 1 ] || bad "$glibc_lib: no libgcc_s.so.1 in the loader's system search path (glibc loads it for unwinding and thread cancellation)"
done

# 2 and 3. Every ELF in the directory loads.
checked=0
for f in "$dir"/*; do
  is_elf "$f" || continue
  checked=$((checked + 1))
  out="$scratch/out"
  timeout 10 "$f" --version </dev/null >"$out" 2>&1
  status=$?
  if [ "$status" -eq 126 ] || [ "$status" -eq 127 ]; then
    bad "$f cannot be executed (status $status): $(head -c 300 "$out" | tr '\n' ' ')"
  fi
  if grep -qiE 'error while loading shared libraries|cannot open shared object|libgcc_s|: not found|=> not found' "$out"; then
    bad "$f does not load: $(grep -iE 'shared librar|libgcc_s|not found' "$out" | head -n 3 | tr '\n' ' ')"
  fi
  if ! head -c 1024 "$f" | grep -aq '/nix/store/'; then
    if command -v ldd >/dev/null 2>&1 && ldd "$f" 2>&1 | grep -q '=> not found'; then
      bad "$f needs a library that is not in the image: $(ldd "$f" 2>&1 | grep '=> not found' | tr '\n' ' ')"
    fi
  fi
done

if [ "$checked" -eq 0 ]; then
  bad "no ELF binary found in $dir"
fi
if [ "$fail" -ne 0 ]; then
  exit 1
fi
say "ok: $checked binaries load"
