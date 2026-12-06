#!/usr/bin/env bash
# Host-side Stratum Federation Hardware Telemetry Sync (Step 4a/4b).
#
# Runs periodically on each federated Stratum host:
#   1. Captures one real host-level `systemscape --probe` JSON frame into
#      `${TELEMETRY_DIR}/${LOCAL_NAME}.json` (atomic write, 0644).
#   2. Publishes the frame over Stratum's LAN NIP-59 federation transport
#      (`stratum federation send <peer>`) to every trusted peer (prefix
#      `STRATUM_TELEMETRY:<name>:<json>`).
#   3. Reads the latest verified `STRATUM_TELEMETRY:<peer_name>:<json>` entry
#      from `stratum federation messages --json` and writes
#      `${TELEMETRY_DIR}/${peer_name}.json` atomically so
#      `systemscape --federation /run/telemetry` inside workspace containers
#      renders live 3D hardware telemetry across the federation.
set -euo pipefail

STRATUM_BIN="${STRATUM_BIN:?set STRATUM_BIN to stratum CLI path}"
OPERATOR_KEY="${OPERATOR_KEY:?set OPERATOR_KEY to operator.nsec path}"
SYSTEMSCAPE_BIN="${SYSTEMSCAPE_BIN:?set SYSTEMSCAPE_BIN to systemscape binary path}"
LOCAL_NAME="${LOCAL_NAME:-$(hostname -s)}"
TELEMETRY_DIR="${TELEMETRY_DIR:-/var/lib/stratum-telemetry}"
PEER_DID="${PEER_DID:-}"

mkdir -p "$TELEMETRY_DIR"
chmod 755 "$TELEMETRY_DIR"

# 1. Capture one local hardware probe frame
FRAME="$("$SYSTEMSCAPE_BIN" --probe --interval 1 --gpu-interval 2 2>/dev/null | head -n 1 || true)"
if [ -n "$FRAME" ]; then
  TMP="${TELEMETRY_DIR}/.${LOCAL_NAME}.json.tmp.$$"
  printf '%s\n' "$FRAME" > "$TMP"
  chmod 644 "$TMP"
  mv -f "$TMP" "${TELEMETRY_DIR}/${LOCAL_NAME}.json"

  # 2. Publish over Stratum LAN federation (if a trusted peer DID is configured)
  if [ -n "$PEER_DID" ]; then
    PAYLOAD="STRATUM_TELEMETRY:${LOCAL_NAME}:${FRAME}"
    if [ "${#PAYLOAD}" -le 4000 ]; then
      "$STRATUM_BIN" --key-file "$OPERATOR_KEY" federation send "$PEER_DID" \
        --message "$PAYLOAD" --yes >/dev/null 2>&1 || true
    fi
  fi
fi

# 3. Extract latest verified peer telemetry frames from federation inbox
MSGS_FILE="$(mktemp "${TMPDIR:-/tmp}/stratum-telemetry-msgs.XXXXXX")"
trap 'rm -f "$MSGS_FILE"' EXIT
"$STRATUM_BIN" --key-file "$OPERATOR_KEY" --json federation messages > "$MSGS_FILE" 2>/dev/null || true
if [ -s "$MSGS_FILE" ]; then
  python3 - "$TELEMETRY_DIR" "$MSGS_FILE" << 'PY'
import json, os, re, sys
out_dir, msgs_path = sys.argv[1], sys.argv[2]
with open(msgs_path, "r", encoding="utf-8") as f:
    data = json.load(f)
seen = set()
for entry in data.get("inbox", []):
    content = entry.get("content", "")
    if not content.startswith("STRATUM_TELEMETRY:"):
        continue
    parts = content.split(":", 2)
    if len(parts) != 3:
        continue
    name, frame = parts[1], parts[2]
    if name in seen or not re.fullmatch(r"[A-Za-z0-9._-]{1,16}", name):
        continue
    # Validate JSON frame before writing
    try:
        obj = json.loads(frame)
        if not isinstance(obj, dict) or obj.get("v") != 1:
            continue
    except Exception:
        continue
    seen.add(name)
    tmp = os.path.join(out_dir, f".{name}.json.tmp.{os.getpid()}")
    dst = os.path.join(out_dir, f"{name}.json")
    with open(tmp, "w", encoding="utf-8") as f:
        f.write(frame.strip() + "\n")
    os.chmod(tmp, 0o644)
    os.replace(tmp, dst)
PY
fi
