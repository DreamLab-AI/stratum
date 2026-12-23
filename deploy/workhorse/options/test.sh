#!/usr/bin/env bash
set -euo pipefail
dir=$(dirname "$0")
file=$(mktemp)
trap 'rm -f "$file"' EXIT
append() { bash "$dir/append.sh" "$file" "$@"; }
append
if append cuda invalid 2>/dev/null || append nsight 2>/dev/null; then exit 1; fi
test ! -s "$file"
append nsight android cuda xvfb cargo-deny cuda
test "$(grep -c '^USER 65532:65532' "$file")" = 5
test "$(grep -c '^ENV NVCC_CCBIN=' "$file")" = 1
for cmd in nvcc ptxas compute-sanitizer nsys xvfb-run adb javac ndk-build 'cargo ndk' 'cargo deny'; do
    grep -Fq "$cmd" "$file"
done
sed -n '/^RUN /{ :join; /\\$/ { N; b join; }; s/^RUN //; p; }' "$file" | sh -n
