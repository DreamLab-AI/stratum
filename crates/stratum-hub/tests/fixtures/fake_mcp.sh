#!/bin/sh
# A stateless stdio MCP server for the hub's tests: newline-delimited JSON-RPC.
# Tools: pong, slow (answers after a second, out of order), pid, env,
# cancels (how many notifications/cancelled it received), hang (never answers), flood (one very long line), echo (returns its text).
reply() { printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$1" "$2"; }
cancels=0
while IFS= read -r line; do
  id=$(printf '%s' "$line" | grep -o '"id":[0-9]*' | head -1 | cut -d: -f2)
  case "$line" in
    *'"method":"initialize"'*)
      reply "$id" '{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"0"}}' ;;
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
        *'"name":"hang"'*) ;;
        *) reply "$id" '{}' ;;
      esac ;;
    *'"method":"notifications/cancelled"'*) cancels=$((cancels + 1)) ;;
    *) ;;
  esac
done
