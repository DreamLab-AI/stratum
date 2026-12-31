#!/usr/bin/env bash
set -euo pipefail
dir=$(dirname "$0")
file=$(mktemp)
trap 'rm -f "$file"' EXIT
append() { bash "$dir/append.sh" "$file" "$@"; }
append
if append cuda invalid 2>/dev/null || append nsight 2>/dev/null; then exit 1; fi
test ! -s "$file"
if append cuda cuda-typo 2>/dev/null || bash "$dir/append.sh" "$file.absent" cuda 2>/dev/null; then exit 1; fi
test ! -s "$file" && test ! -e "$file.absent"
append build-tools nsight android cuda musl xvfb cargo-deny cuda
test "$(grep -c '^USER 65532:65532' "$file")" = 7
test "$(grep -c '^ENV NVCC_CCBIN=' "$file")" = 1
for cmd in nvcc ptxas compute-sanitizer nsys xvfb-run adb javac ndk-build 'cargo ndk' 'cargo deny' x86_64-linux-musl-gcc mold 'cargo nextest'; do
    grep -Fq "$cmd" "$file"
done
sed -n '/^RUN /{ :join; /\\$/ { N; b join; }; s/^RUN //; p; }' "$file" | sh -n
if append xvfb 2>/dev/null; then exit 1; fi
test "$(grep -c '^USER 65532:65532' "$file")" = 7
# D01, "zero floating apt-get". The parts follow a stage whose Debian sources are
# a dated snapshot, whose security suite has expired: a plain update stops there.
# NVIDIA's packages come from its own live index, so each names its version.
if grep -E 'apt-get( -y| -qq)* update' "$file" || grep -Fq 'deb.debian.org' "$file"; then exit 1; fi
test "$(grep -c 'apt-get -o Acquire::Check-Valid-Until=false update' "$file")" = 6
packages=$(grep -oE '(cuda|libcurand)-[a-z-]+-13-4(=[0-9.]+-[0-9]+)?' "$file")
test "$(wc -l <<<"$packages")" = 4
if grep -v = <<<"$packages"; then exit 1; fi
