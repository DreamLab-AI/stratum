#!/usr/bin/env bash
# Run as the operator. Only the fixed command below reaches the sandbox.
set -euo pipefail
coproc MCP { exec socat - UNIX-CONNECT:/run/stratum-gcpu/gcpu.sock; }
exec 3<&"${MCP[0]}" 4>&"${MCP[1]}"
send_frame() { printf '%s\n' "$1" >&4; }
receive_frame() {
    local line
    IFS= read -r -t 30 line <&3 || return 1
    jq -ce --argjson id "$1" 'select(.id == $id) | .result' <<<"$line"
}
send_frame '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"stratum-probe","version":"1"}}}'
receive_frame 1 | jq -e '.capabilities.tools != null' >/dev/null
send_frame '{"jsonrpc":"2.0","method":"notifications/initialized"}'
call_tool() {
    local frame
    frame=$(jq -cn --argjson id "$1" --arg name "$2" --argjson args "$3" \
        '{jsonrpc:"2.0",id:$id,method:"tools/call",params:{name:$name,arguments:$args}}')
    send_frame "$frame"
    receive_frame "$1" | jq -ce 'select(.isError == false) | .content[0].text | fromjson'
}
session=$(call_tool 2 sandbox_create '{"files":{"probe.txt":"GPU_READY"}}' |
    jq -er 'select(.encrypted == true) | .session_id | strings')
args=$(jq -cn --arg sid "$session" '{session_id:$sid}')
call_tool 3 sandbox_exec "$(jq -c '.command="cat /workspace/probe.txt"' <<<"$args")" |
    jq -er 'select(.exit == 0 and .encrypted == true and .output == "GPU_READY") | .output'
call_tool 4 sandbox_destroy "$args" | jq -e '.deleted == true' >/dev/null
