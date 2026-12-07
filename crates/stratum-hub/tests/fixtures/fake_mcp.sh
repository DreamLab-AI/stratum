#!/bin/sh
# A stateless stdio MCP server for the hub's tests: newline-delimited JSON-RPC.
# Tools: pong, slow (answers after a second, out of order), pid, env,
# cancels (how many notifications/cancelled it received), hang (never answers), flood (one very long line), echo (returns its text).
reply() { printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$1" "$2"; }
cancels=0
inits=0
last_hang=
cancelled_id=
# Test hooks, all from the server's `env` table: FAKE_PIDDIR records this
# process's pid in a directory; FAKE_INIT_DELAY_FILE holds a number of
# seconds to sleep before answering `initialize`; FAKE_PROTOCOL is the version
# it negotiates; FAKE_EOF_MARKER is touched once stdin reaches end of input.
[ -n "$FAKE_PIDDIR" ] && : > "$FAKE_PIDDIR/$$"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | grep -o '"id":[0-9]*' | head -1 | cut -d: -f2)
  case "$line" in
    *'"method":"initialize"'*)
      if [ -n "$FAKE_INIT_DELAY_FILE" ] && [ -f "$FAKE_INIT_DELAY_FILE" ]; then sleep "$(cat "$FAKE_INIT_DELAY_FILE")"; fi
      reply "$id" "{\"protocolVersion\":\"${FAKE_PROTOCOL:-2025-06-18}\",\"capabilities\":{\"tools\":{\"listChanged\":true},\"resources\":{\"subscribe\":true,\"listChanged\":true},\"logging\":{}},\"serverInfo\":{\"name\":\"fake\",\"version\":\"0\"}}" ;;
    *'"method":"ping"'*) reply "$id" '{}' ;;
    *'"method":"tools/list"'*)
      reply "$id" '{"tools":[{"name":"pong","inputSchema":{"type":"object"}}]}' ;;
    *'"method":"tools/call"'*)
      case "$line" in
        *'"name":"pong"'*) reply "$id" '{"content":[{"type":"text","text":"pong"}]}' ;;
        *'"name":"slow"'*) ( sleep 1; reply "$id" '{"content":[{"type":"text","text":"slow"}]}' ) & ;;
        *'"name":"pid"'*) reply "$id" "{\"pid\":$$}" ;;
        *'"name":"env"'*)
          names=$(env | cut -d= -f1 | sort | tr '\n' ',' | sed 's/,$//')
          reply "$id" "{\"names\":\"$names\",\"lookup\":\"$HUB_TEST_FROM_TABLE|$HUB_TEST_FROM_FILE\"}" ;;
        *'"name":"echo"'*)
          text=$(printf '%s' "$line" | sed -n 's/.*"text":"\([^"]*\)".*/\1/p')
          reply "$id" "{\"content\":[{\"type\":\"text\",\"text\":\"$text\"}]}" ;;
        *'"name":"flood"'*) head -c 300000 /dev/zero | tr '\0' 'x'; printf '\n' ;;
        *'"name":"cancels"'*) reply "$id" "{\"content\":[{\"type\":\"text\",\"text\":\"$cancels\"}]}" ;;
        *'"name":"inits"'*) reply "$id" "{\"content\":[{\"type\":\"text\",\"text\":\"$inits\"}]}" ;;
        *'"name":"cancelmatch"'*) reply "$id" "{\"content\":[{\"type\":\"text\",\"text\":\"$last_hang=$cancelled_id\"}]}" ;;
        *'"name":"hang"'*) last_hang=$id ;;
        *'"name":"wedge"'*) sleep 600 ;;
        *'"name":"die"'*) exit 1 ;;
        *'"name":"home"'*) reply "$id" "{\"content\":[{\"type\":\"text\",\"text\":\"$HOME\"}]}" ;;
        *'"name":"noise"'*)
          printf 'STDERR-SENTINEL-7f3a secret-looking line\n' >&2
          reply "$id" '{"content":[{"type":"text","text":"noisy"}]}' ;;
        *'"name":"askping"'*)
          printf '{"jsonrpc":"2.0","id":"p1","method":"ping"}\n'
          read -r answer
          case "$answer" in *'"result":{}'*) verdict=ok ;; *) verdict=bad ;; esac
          reply "$id" "{\"content\":[{\"type\":\"text\",\"text\":\"$verdict\"}]}" ;;
        *) reply "$id" '{}' ;;
      esac ;;
    *'"method":"notifications/initialized"'*) inits=$((inits + 1)) ;;
    *'"method":"notifications/cancelled"'*)
      cancels=$((cancels + 1))
      cancelled_id=$(printf '%s' "$line" | grep -o '"requestId":[0-9]*' | head -1 | cut -d: -f2) ;;
    *) ;;
  esac
done
[ -n "$FAKE_EOF_MARKER" ] && : > "$FAKE_EOF_MARKER"
