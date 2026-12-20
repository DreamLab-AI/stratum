#!/bin/bash
# Tests for the GPU library links in deploy/workspace/stratum-workspace-attach.sh
# (the block between `# BEGIN gpu-libs` and `# END gpu-libs`): only the driver
# libraries CDI bind-mounted, and the links its hooks made beside them, are
# linked; the image's own libraries in the same directory are not; 32-bit
# copies never replace 64-bit names; the four globs are the fallback when
# the mount table names none; nothing is made when there is nothing to link.
# Self-contained: a fake mount table and library directory. No root, no
# Docker, no GPU.
#
#   deploy/host/tests/workspace-attach-gpu-test.sh

set -Euo pipefail
export LC_ALL=C

HERE=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
REPO=$(cd -- "$HERE/../../.." && pwd)
ATTACH=$REPO/deploy/workspace/stratum-workspace-attach.sh
T=$(mktemp -d "${TMPDIR:-/tmp}/workspace-attach-gpu-test.XXXXXX")
trap 'rm -rf -- "$T"' EXIT

PASSED=0
FAILED=0
pass() { PASSED=$((PASSED + 1)); printf 'ok    %s\n' "$1"; }
fail() { FAILED=$((FAILED + 1)); printf 'FAIL  %s\n' "$1"; shift; local l; for l in "$@"; do printf '      %s\n' "$l"; done; }

# Source only the function, never the attach script itself.
sed -n '/^# BEGIN gpu-libs/,/^# END gpu-libs/p' "$ATTACH" >"$T/gpu-libs.sh"
if ! grep -q '^gpu_lib_links()' "$T/gpu-libs.sh"; then
    fail "the attach script has the gpu-libs block" "no gpu_lib_links() between the markers"
    printf '\n%d passed, %d failed\n' "$PASSED" "$FAILED"
    exit 1
fi
# shellcheck disable=SC1091
. "$T/gpu-libs.sh"

# links DIR: the names in DIR and where each points, sorted.
links() {
    local l
    for l in "$1"/*; do
        [ -L "$l" ] && printf '%s -> %s\n' "${l##*/}" "$(readlink -- "$l")"
    done | sort
}

# A container root: the image's own libraries, the driver files CDI mounted
# (made here as plain files), the links its hooks made, and a 32-bit copy.
R=$T/root
mkdir -p "$R/usr/lib" "$R/usr/lib32" "$R/usr/bin"
for f in libc.so.6 libstdc++.so.6 libnvidia-unrelated-image.so.1; do : >"$R/usr/lib/$f"; done
: >"$R/usr/lib/libcuda.so.999.1"
: >"$R/usr/lib/libnvidia-ml.so.999.1"
: >"$R/usr/lib/libnvidia-ptxjitcompiler.so.999.1"
: >"$R/usr/lib32/libcuda.so.999.1"
: >"$R/usr/bin/nvidia-smi"
ln -s libcuda.so.999.1 "$R/usr/lib/libcuda.so.1"
ln -s libcuda.so.1 "$R/usr/lib/libcuda.so"
ln -s libnvidia-ml.so.999.1 "$R/usr/lib/libnvidia-ml.so.1"
ln -s libc.so.6 "$R/usr/lib/libcuda-not-the-driver.so"
ln -s libcuda.so.999.1 "$R/usr/lib32/libcuda.so.1"

# The mount table as /proc/self/mountinfo gives it: mount point is field 5.
cat >"$T/mountinfo" <<'EOF'
100 90 0:50 / / ro,relatime - overlay overlay rw
101 100 0:51 / /tmp rw,nosuid,nodev - tmpfs tmpfs rw
102 100 259:2 /usr/lib/libcuda.so.999.1 /usr/lib/libcuda.so.999.1 ro,nosuid,nodev - ext4 /dev/x rw
103 100 259:2 /usr/lib/libnvidia-ml.so.999.1 /usr/lib/libnvidia-ml.so.999.1 ro,nosuid,nodev - ext4 /dev/x rw
104 100 259:2 /usr/lib/libnvidia-ptxjitcompiler.so.999.1 /usr/lib/libnvidia-ptxjitcompiler.so.999.1 ro - ext4 /dev/x rw
105 100 259:2 /usr/lib32/libcuda.so.999.1 /usr/lib32/libcuda.so.999.1 ro - ext4 /dev/x rw
106 100 259:2 /usr/bin/nvidia-smi /usr/bin/nvidia-smi ro - ext4 /dev/x rw
107 100 0:5 /nvidia2 /dev/nvidia2 rw - devtmpfs udev rw
108 100 259:2 /x /usr/lib/../etc/libbad.so.1 ro - ext4 /dev/x rw
EOF

# 1. From the mount table: the mounted libraries and the links beside them.
out=$T/out1
if gpu_lib_links "$T/mountinfo" "$R/usr/lib" "$out" "$R"; then
    got=$(links "$out")
    want=$(printf '%s\n' \
        "libcuda.so -> $R/usr/lib/libcuda.so" \
        "libcuda.so.1 -> $R/usr/lib/libcuda.so.1" \
        "libcuda.so.999.1 -> $R/usr/lib/libcuda.so.999.1" \
        "libnvidia-ml.so.1 -> $R/usr/lib/libnvidia-ml.so.1" \
        "libnvidia-ml.so.999.1 -> $R/usr/lib/libnvidia-ml.so.999.1" \
        "libnvidia-ptxjitcompiler.so.999.1 -> $R/usr/lib/libnvidia-ptxjitcompiler.so.999.1" | sort)
    if [ "$got" = "$want" ]; then
        pass "only the CDI-mounted libraries and their links are linked"
    else
        fail "only the CDI-mounted libraries and their links are linked" "got:" "$got" "want:" "$want"
    fi
    mode=$(stat -c %a "$out")
    if [ "$mode" = 700 ]; then pass "the link directory is owner-only"; else fail "the link directory is owner-only" "mode $mode"; fi
else
    fail "only the CDI-mounted libraries and their links are linked" "returned non-zero"
fi

# 2. Run again over the same directory: idempotent, same links.
before=$(links "$out")
if gpu_lib_links "$T/mountinfo" "$R/usr/lib" "$out" "$R" && [ "$(links "$out")" = "$before" ]; then
    pass "a second attach leaves the same links"
else
    fail "a second attach leaves the same links" "$(links "$out")"
fi

# 3. No driver mount in the table: the four globs over the fallback dirs.
grep -v -e libcuda -e libnvidia "$T/mountinfo" >"$T/mountinfo-none"
out=$T/out3
if gpu_lib_links "$T/mountinfo-none" "$R/usr/lib" "$out" "$R"; then
    got=$(links "$out" | cut -d' ' -f1 | tr '\n' ' ')
    want="libcuda-not-the-driver.so libcuda.so libcuda.so.1 libcuda.so.999.1 libnvidia-ml.so.1 libnvidia-ml.so.999.1 libnvidia-ptxjitcompiler.so.999.1 libnvidia-unrelated-image.so.1 "
    if [ "$got" = "$want" ]; then
        pass "without driver mounts the four globs are the fallback"
    else
        fail "without driver mounts the four globs are the fallback" "got:  $got" "want: $want"
    fi
    if [ ! -e "$out/libc.so.6" ] && [ ! -e "$out/libstdc++.so.6" ]; then
        pass "the fallback never links the image's own system libraries"
    else
        fail "the fallback never links the image's own system libraries" "$(links "$out")"
    fi
else
    fail "without driver mounts the four globs are the fallback" "returned non-zero"
fi

# 4. Nothing to link: returns 1 and makes no directory.
mkdir -p "$T/empty"
out=$T/out4
if gpu_lib_links "$T/mountinfo-none" "$T/empty" "$out" "$R"; then
    fail "nothing to link returns 1" "returned 0"
elif [ -e "$out" ]; then
    fail "nothing to link makes no directory" "$out exists"
else
    pass "nothing to link returns 1 and makes no directory"
fi

# 5. An unreadable mount table falls back too.
out=$T/out5
if gpu_lib_links "$T/no-such-mountinfo" "$R/usr/lib" "$out" "$R" && [ -L "$out/libcuda.so.1" ]; then
    pass "an unreadable mount table falls back to the globs"
else
    fail "an unreadable mount table falls back to the globs" "$(links "$out" 2>&1)"
fi

# shellcheck disable=SC2016 # the patterns are the script's literal text
# 6. The attach script only calls it behind /dev/nvidiactl and prepends,
# never replaces, LD_LIBRARY_PATH; the tmux server gets the result.
if grep -q '^if \[ -e /dev/nvidiactl \]' "$ATTACH" \
    && grep -q 'export LD_LIBRARY_PATH="$GPU_LIB_DIR${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"' "$ATTACH" \
    && grep -q 'set-environment -g LD_LIBRARY_PATH "$LD_LIBRARY_PATH"' "$ATTACH"; then
    pass "attach gates on /dev/nvidiactl, prepends LD_LIBRARY_PATH and passes it to tmux"
else
    fail "attach gates on /dev/nvidiactl, prepends LD_LIBRARY_PATH and passes it to tmux"
fi

printf '\n%d passed, %d failed\n' "$PASSED" "$FAILED"
[ "$FAILED" -eq 0 ]
