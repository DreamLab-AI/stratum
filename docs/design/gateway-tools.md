# The model gateway carries a node's tool routes

[Decision register](ADR.md) · [Agent runtime](agent-runtime.md) · [Gateway crate page](../crates/stratum-gateway.md) · [Gateway contract](../expectations/step-4c-gateway.md)

## D27 · The model gateway carries a node's MCP tool routes

**Agreed by the operator on 18 December 2026 and built. Not run on a host.** The build is merged after `0.1.0-alpha.29` and is unreleased. Extends D09 (gateway routes) and D15 (workspace profile, tier 3); constrained by D11 (governed corpus) and D12 (operator trust).

**Status re-verified 20 December 2026.** Released in `0.1.0-alpha.30` (`crates/stratum-gateway/src/server/mcp.rs` is in the tag); still not run on a host. The sentence above about being unreleased describes the record's date.

Members' agents on a full node need the Ontology Loom's corpus tools for the knowledge-graph work the `Notes` pane is designed for, and the Loom's credential and the record of its use belong with the node, not the workspace. The gateway already holds upstream keys, grants routes per member, meters and refuses. It gains a third wire format, `api = "mcp"`: a route whose `base_url` is an MCP streamable-HTTP endpoint and whose `tools` list names what may be called. A member's socket gains `POST /mcp/<route>`. One JSON-RPC request per HTTP request, of `initialize`, `ping`, `tools/list` and `tools/call`; two notifications answered by the gateway; no batch, no stream, no session. Each `tools/call` is one request in the usage ledger under its tool name, and a budget may cap requests. The route's key goes upstream; nothing of the member's but the checked body does. Results are passed on unchanged: the gateway does not defend an agent against what the corpus says.

*Alternatives considered.* The MCP hub (D15 tier 3) serves stdio servers node-wide, has no per-member grant, budget or ledger, and the Loom ships no stdio binary; it would have needed all three. A tools flag on the chat route would give one route two wire formats and tie a tools grant to a model grant.

*Cost.* Tool calls share a member's in-flight slots with chat; upstreams that need sessions, streams or server requests are not carried; the Loom sees one caller for every member, so the gateway ledger is the only per-member record.

*Review trigger.* A second MCP upstream, an upstream that needs sessions, or a Loom that serves different content to different callers.

### What was built

- **Route.** `api = "mcp"` with a required `tools` list (1 to 128 visible ASCII characters each, no repeats). The route's `base_url` is the endpoint itself. A route of this API refuses `models`, prices, `max_output_tokens`, `stream_usage`, `max_tokens_field`, `anthropic_beta` and `server_tools`; `tools` is refused on any other route. A file that uses either is refused by an older gateway, so remove the route before a downgrade.
- **Path.** `POST /mcp/<route>`. A name that is unknown, not granted, not an mcp route or malformed is one `404 route_not_found`, answered before the method is checked. `GET` and `DELETE` on a granted route are `405` with `Allow: POST`.
- **Body.** One JSON-RPC 2.0 object. The gateway does not carry batches: an array is `400 invalid_request`. A request without `id` is a notification: `notifications/initialized` and `notifications/cancelled` are answered `202` by the gateway and not forwarded, and any other is `400`. A method other than the four, and a tool outside the route's list, get `200` with a JSON-RPC error `-32601` carrying the caller's `id` and `data.stratum` set to `method_not_allowed` or `tool_not_allowed`.
- **Answer.** Passed on whole. It must be JSON, a JSON-RPC 2.0 object with the request's `id` (compared as values) and exactly one of `result` and `error`, or the member gets `502 upstream_error`. A `tools/list` result is cut to the route's tools. An upstream 401 or 403, an upstream's own non-2xx answer and a failure to connect are charged nothing; the other failures after the request was sent are charged one request.
- **Ledger.** A `tools/call` is one request under `(member, day, route, tool name)` with no tokens and no cost. The handshake and the listing are not counted. The JSON-RPC error code of an answer is in the log line only; the schema is unchanged (version 1).
- **Budget.** `[[member.budget]]` takes `requests = <n>`, the most settled requests, calls in flight included, on the routes the budget covers in its period. It counts chat requests as well when the budget covers a chat route. A token or cost limit does not refuse a tool call.
- **Workspace.** An opt-in profile feature points each harness's MCP client at `http://127.0.0.1:8119/mcp/<route>` through the bridge that already carries the model gateway. It is not in the default workhorse profile.

### Settled for this build on 18 December 2026

The operator agreed the decision above and asked for it to be built. These points, left open in the design, were settled by the lead of the build for it.

- `tools/list` is filtered to the route's tools. The Loom's `initialize` instructions name every tool, so a model may still call one the route omits and get `-32601`.
- Error codes are in the log line only. A per-code count would need ledger schema version 2.
- The profile feature checks only that the gateway socket exists. A member who is not granted the route gets an MCP server that fails at `initialize` with 404.
- There is no listing endpoint for tool routes.
- Per-member identity at the Loom is not provided. It is not needed while the corpus is shared by the node.

### Tool classes and decisions (21 December 2026)

*Added after the decision, as a recommendation; the owner may reverse it.* Every tool the gateway offers has a class in one table: read-only, write, or needs a decision (it publishes, spends, deletes, sends or changes access). A tool with no class counts as the last. By default the gateway only reports a call that would need a decision. An operator can set it to refuse one that does not cite a kind-31403 approval, by a key the operator lists and not the calling member's own, of a kind-31402 request the calling member signed for exactly that call; each request allows one call.

This is the first step of an idea from the retired workspace's records: that a dangerous action needs a signed human decision. The binding is a digest of the canonical call, provisional and private to Stratum until the forum's events have a field for it. What is left: something that makes the request, puts it before a person and gives the harness the answer; the same rule for tools served by `stratum-hub` and for tools a model provider runs, which this does not reach; and the owner's ruling on whether enforce becomes the default. Details: [crate page](../crates/stratum-gateway.md#tool-classes); cases G56 to G60 in the [contract](../expectations/step-4c-gateway.md#tool-classes).

### Known limits

- The scan for a leaked key reads the raw bytes, so a JSON-escaped copy of the key in an answer is not caught.
- There is no cap across members on one route: a route's in-flight limit is each member's own.
- `loom.sparql` is not in the shipped HP allowlist. *Corrected 21 December 2026:* the reason first given here, that the Loom had no deadline, no longer holds. Since its commit `6888e14` the Loom answers each query by a deadline (5 seconds by default), off its async workers and two at a time. What is still missing is a bound on memory: a sort already under way cannot be stopped, and the Loom's own measurement had one sorted query peak at 10 GB with a 10 second deadline and still hold its slot a minute later. The tool stays withheld until the Loom evaluates queries in a child process with a memory limit, killed at the deadline, which is not built.
- A member with no budget covering the tool route has unlimited tool calls.
- A request that names an `Origin`, or is not `application/json`, is refused on tool routes only. The chat endpoints do not check `Origin`.

### Not done, not verified

- No host has run it. No stock MCP client (Claude Code, Codex, OpenCode, Antigravity) has been pointed at it; the gateway closes each member connection after one request, which a stock client is expected to tolerate and which is untested.
- Whether Rune calls the corpus tools itself or only the agents beside it is open. If Rune does, it needs its own client configuration for the gateway, outside the profile projector.
- The tests use a stand-in tool server, not the Loom.
- The diagram corpus has not been re-checked against the changed source.
