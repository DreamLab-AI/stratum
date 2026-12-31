#!/bin/bash
# Tests for deploy/workspace-bundle.sh: the provenance manifest, the
# <TOOL>_BIN overrides, the <TOOL>_SHA256 pins, and the failure when a Nix
# dependency cannot be resolved. Self-contained: the harnesses are stub shell
# scripts, a prebuilt bridge and sessions binary are stubs too (so no source is
# staged), and `readelf` is stubbed where a test needs a store path. No root,
# no Docker, no network.
#
#   deploy/host/tests/workspace-bundle-test.sh

set -Euo pipefail
export LC_ALL=C

HERE=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
REPO=$(cd -- "$HERE/../../.." && pwd)
BUNDLE=$REPO/deploy/workspace-bundle.sh
T=$(mktemp -d "${TMPDIR:-/tmp}/workspace-bundle-test.XXXXXX")
trap 'rm -rf -- "$T"' EXIT

PASSED=0
FAILED=0
pass() { PASSED=$((PASSED + 1)); printf 'ok    %s\n' "$1"; }
fail() { FAILED=$((FAILED + 1)); printf 'FAIL  %s\n' "$1"; shift; local l; for l in "$@"; do printf '      %s\n' "$l"; done; }

STUBS=$T/stubs
mkdir -p "$STUBS"
for tool in claude codex agy opencode systemscape; do
    printf '#!/bin/sh\necho "%s 1.2.3"\n' "$tool" >"$STUBS/$tool"
    chmod 0755 "$STUBS/$tool"
done
printf '#!/bin/sh\necho "bridge 9.9"\n' >"$STUBS/bridge"
printf '#!/bin/sh\necho "sessions 8.8"\n' >"$STUBS/sessions"
chmod 0755 "$STUBS/bridge" "$STUBS/sessions"

RC=0 ERR=''
# bundle [VAR=value ...]: run the script with every harness overridden to a stub.
bundle() {
    RC=0
    env -u CLAUDE_SHA256 -u CODEX_SHA256 -u AGY_SHA256 -u OPENCODE_SHA256 -u SYSTEMSCAPE_SHA256 \
        CLAUDE_BIN="$STUBS/claude" CODEX_BIN="$STUBS/codex" AGY_BIN="$STUBS/agy" \
        OPENCODE_BIN="$STUBS/opencode" SYSTEMSCAPE_BIN="$STUBS/systemscape" "$@" \
        bash "$BUNDLE" "$T/ctx" "$STUBS/bridge" "$STUBS/sessions" >"$T/out" 2>"$T/err" </dev/null || RC=$?
    ERR=$(cat -- "$T/err")
}
sha() { sha256sum "$1" | cut -d' ' -f1; }

bundle
M=$T/ctx/etc/harness-manifest.tsv
if [[ $RC == 0 && -f $M ]]; then pass bundle_succeeds_and_writes_a_manifest
else fail bundle_succeeds_and_writes_a_manifest "rc=$RC err=$ERR"; fi

lines=$(grep -vc '^#' "$M" 2>/dev/null || true)
if [[ $lines == 7 ]]; then pass manifest_has_a_line_per_binary
else fail manifest_has_a_line_per_binary "lines=$lines" "$(cat -- "$M" 2>/dev/null)"; fi

want=$(printf 'codex\t%s\tcodex 1.2.3\t%s' "$STUBS/codex" "$(sha "$STUBS/codex")")
if grep -qxF -- "$want" "$M"; then pass manifest_records_source_version_and_sha256
else fail manifest_records_source_version_and_sha256 "$(cat -- "$M")"; fi

if grep -qP '^stratum-ws-bridge\t.*\tbridge 9.9\t[0-9a-f]{64}$' "$M" && grep -qP '^stratum-sessions\t.*\tsessions 8.8\t[0-9a-f]{64}$' "$M"; then
    pass manifest_covers_the_prebuilt_bridge_and_sessions
else fail manifest_covers_the_prebuilt_bridge_and_sessions "$(cat -- "$M")"; fi

# An override wins over the same name on PATH.
mkdir -p "$T/path"
printf '#!/bin/sh\necho "decoy 0"\n' >"$T/path/codex"; chmod 0755 "$T/path/codex"
bundle PATH="$T/path:$PATH"
if [[ $RC == 0 ]] && grep -qF "codex 1.2.3" "$M"; then pass override_beats_path
else fail override_beats_path "rc=$RC err=$ERR"; fi

bundle CODEX_SHA256="$(sha "$STUBS/codex")"
if [[ $RC == 0 ]]; then pass matching_sha256_pin_is_accepted
else fail matching_sha256_pin_is_accepted "rc=$RC err=$ERR"; fi

bundle OPENCODE_SHA256="$(printf 0%.0s {1..64})"
if [[ $RC != 0 && $ERR == *"opencode sha256 mismatch"* && $ERR == *OPENCODE_SHA256* ]]; then pass sha256_mismatch_fails_the_bundle
else fail sha256_mismatch_fails_the_bundle "rc=$RC err=$ERR"; fi

printf '#!/bin/sh\n' >"$T/notexec"; chmod 0644 "$T/notexec"
bundle AGY_BIN="$T/notexec"
if [[ $RC != 0 && $ERR == *"AGY_BIN=$T/notexec is not executable"* ]]; then pass non_executable_override_fails
else fail non_executable_override_fails "rc=$RC err=$ERR"; fi

# A pin on a tool that is not found must not be skipped silently. PATH holds
# only the utilities the script needs, so no real claude can be found.
mkdir -p "$T/minbin"
for u in bash env sha256sum cut tr head timeout rm mkdir cp dirname basename readlink sort grep sed chmod du ls cat printf; do
    p=$(command -v "$u" 2>/dev/null || true)
    case $p in /*) ln -sf "$p" "$T/minbin/$u" ;; esac
done
RC=0
env -u CLAUDE_BIN -u CODEX_BIN -u AGY_BIN -u OPENCODE_BIN -u SYSTEMSCAPE_BIN CLAUDE_SHA256=abc \
    PATH="$T/minbin" "$T/minbin/bash" "$BUNDLE" "$T/ctx" "$STUBS/bridge" "$STUBS/sessions" >"$T/out" 2>"$T/err" </dev/null || RC=$?
ERR=$(cat -- "$T/err")
if [[ $RC != 0 && $ERR == *"CLAUDE_SHA256 is set but claude was not found"* ]]; then pass pin_on_a_missing_tool_fails_the_bundle
else fail pin_on_a_missing_tool_fails_the_bundle "rc=$RC err=$ERR"; fi

# The slim bundle and Workhorse must agree on the release and digest.
pin=$(sed -n 's/^    digest=//p' "$BUNDLE")
url=$(sed -n 's/^    url=//p' "$BUNDLE")
if [[ $pin =~ ^[0-9a-f]{64}$ && $url == https://github.com/DreamLab-AI/systemscape/releases/download/* ]] &&
    grep -Fqx "ADD --checksum=sha256:$pin --chmod=0755 $url /usr/local/bin/systemscape" "$REPO/deploy/Dockerfile.workspace.workhorse"; then
    pass systemscape_pins_match
else fail systemscape_pins_match; fi

# A corrupt download must fail before the new binary is ever executed.
mkdir -p "$T/fakebin"
cat >"$T/fakebin/curl" <<'CURL'
#!/bin/bash
printf 'wrong bytes' >"${!#}"
CURL
chmod 0755 "$T/fakebin/curl"
bundle SYSTEMSCAPE_BIN= PATH="$T/fakebin:$PATH"
if [[ $RC != 0 && $ERR == *"systemscape sha256 mismatch"* ]]; then pass corrupt_systemscape_rejected
else fail corrupt_systemscape_rejected "rc=$RC err=$ERR"; fi

# An unresolvable Nix store reference in the ELF headers fails the bundle.
mkdir -p "$T/fakebin"
cat >"$T/fakebin/readelf" <<'RE'
#!/bin/sh
echo "      [Requesting program interpreter: /nix/store/00000000000000000000000000000000-glibc-9.9/lib/ld-linux-x86-64.so.2]"
RE
chmod 0755 "$T/fakebin/readelf"
bundle PATH="$T/fakebin:$PATH"
if [[ $RC != 0 && $ERR == *"which does not exist on this host"* && $ERR == *"-glibc-9.9"* ]]; then pass unresolved_nix_dependency_fails_the_bundle
else fail unresolved_nix_dependency_fails_the_bundle "rc=$RC err=$ERR"; fi

printf '\n%d passed, %d failed\n' "$PASSED" "$FAILED"
[[ $FAILED == 0 ]]
