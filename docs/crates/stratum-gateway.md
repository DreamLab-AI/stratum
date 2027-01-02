# stratum-gateway

The host daemon that holds a node's model API keys and gives each member a Unix socket with authorised routes and budgets, and its binary, `stratum-gateway`. Not published (`publish = false`). The design documents call it `stratum-model-gateway`; the crate has the shorter name.

**Built and tested against stand-in upstreams in the test process, and run on a host in part.** On a host it ran against a stand-in upstream (G33, G34 and G36 at alpha.17, G35 not claimed then; G40 and G41 at alpha.18, [record](../evidence/step-4f/alpha18-host-run.md)), and at alpha.20 against a self-hosted model on a private network the node was allowed to reach (plaintext HTTP) with `opencode` as the harness (G33 and G35, [record](../evidence/step-4f/alpha20-host-run.md#alpha20-acceptance)). In the harness turn the meter grew and nothing was estimated, but its token counts were not compared with the upstream's per-request figures; only the direct stream matched exactly. No request has gone to a model provider, and no other harness has been pointed at it. The default profile's OpenCode feature (below) is built and tested but not yet run on a host. Tool routes (`api = "mcp"`, [D27](../design/gateway-tools.md)), released in alpha.30, are tested against a stand-in tool server only: no host, no stock MCP client and not the Loom itself. The [contract](../expectations/step-4c-gateway.md) lists what is tested (G1 to G32) and what needs a node (G33 to G36).

The single-instance locks (`.gateway.lock`, `gateway.lock`) are taken by [stratum-instance-lock](stratum-instance-lock.md), shared with the memory server, the egress proxy and the sidecar relay. The gateway's behaviour is unchanged: a held lock still ends the start with status 1.

## What it is for

A workspace container has no network interface. A harness in it reaches a model in one of two ways (decision D09):

- a **direct subscription route**: the harness calls its vendor under the member's own login, through the egress allowlist. Stratum holds no credential and meters nothing.
- a **gateway route**: the harness calls this daemon over a socket. The daemon holds the key, decides whether this member may use this route, checks the member's budgets, and meters what the upstream reports.

The gateway is for API-key providers and for models on the operator's own machines. Any upstream that speaks the OpenAI chat completions API or the Anthropic messages API can be a route, including a façade in front of a model that is swapped behind it.

A route may instead carry the tools of an MCP server, such as the Ontology Loom's corpus tools (decision D27). The gateway then holds that server's credential, grants the route per member and counts each tool call in the same ledger. See [Tool routes](#tool-routes).

## What a request goes through

1. **Who.** The member is the socket the request arrived on: `<socket_dir>/<member>/gateway.sock`, one per configured member. Nothing in the request is read for identity.
2. **Which route.** The request's `model` must be offered by a route of the endpoint's API style that the operator granted this member. An unknown model, a model on a route not granted, and a model of the other API style get the same `404 model_not_found`. A tool request (`POST /mcp/<route>`) names its route in the path instead, and a miss there is `404 route_not_found`.
3. **Consent.** A `remote` route needs a record in the consent file naming this member, the route, the route's data class and the upstream's host.
4. **Budget.** Every budget of the member that covers the route is checked and the request's worst case reserved, in one step.
5. **Upstream.** The gateway connects to the route's one host and port, sends the body with the route's key, and forwards the answer, whole or streamed.
6. **Metering.** The usage the upstream reports replaces the reservation, once the answer has ended properly and within a cap. Otherwise the request is charged an estimate, which is never less than what is known to have been generated.

## Commands

| Command | Flags | What it does |
|---|---|---|
| `stratum-gateway serve` | `--config <path>` (default `/etc/stratum/gateway.toml`) | Validates the configuration, loads the certificate authorities, reads the consent file, opens the usage database and binds every member's socket. Serves until SIGTERM or SIGINT, then ends requests in hand (each is settled from what is known of it), writes the database and removes the sockets. |
| `stratum-gateway check` | `--config <path>` | Validates the same things without binding a socket or opening the database, and prints each member's socket, routes (with whether each remote route has a recorded consent) and budgets. Never prints a key. Exits non-zero with the setting at fault. |

The library exposes `Config` (`load`, `parse`, `members`, `routes`, `socket_dir`, `socket_path`, `database_path`, `decisions_path`, `tool_decisions`, `consent_file`), `ConfigError`, `Limits`, `ToolDecisions`, `DecisionMode`, `ToolClass`, `TOOL_CLASSES`, `tool_class`, `Api`, `Locality`, `Period`, `Member`, `Route`, `Gateway` (`start`, `socket_paths`, `shutdown`), `describe`, `StartError`, `SocketError`, `LedgerError`, `TlsError` and `Clock`.

## Endpoints

On each member's socket, HTTP/1.1, one request per connection.

| Endpoint | What it does |
|---|---|
| `POST /v1/chat/completions` | Forwarded to an `openai` route as `<base_url>/chat/completions`. Budgeted and metered. |
| `POST /v1/messages` | Forwarded to an `anthropic` route as `<base_url>/v1/messages`. Budgeted and metered. |
| `POST /v1/messages/count_tokens` | Forwarded to an `anthropic` route. Authorised like a message (route and consent); never budgeted or metered. |
| `POST /mcp/<route>` | One JSON-RPC message to a route of the `mcp` API, forwarded to the route's `base_url` as it stands. A tool call is counted as one request; nothing else is. See [Tool routes](#tool-routes). |
| `GET /v1/models` | The models this member can use now: granted, and consented where remote. Answered from the configuration. Each entry carries `id`, `owned_by` (the route), `api` and `locality`. |
| `GET /stratum/usage` | This member's budgets (limit, used, reserved, reset time) and usage by route and model for the current UTC day and month. |
| `GET /healthz` | `{"ok": true}` while the process serves. |
| `GET /readyz` | `{"ready", "ledger", "consent"}`: 200 while the usage database is writable and the consent file readable, otherwise 503. |

Anything else is 404; a known path with the wrong method is 405 `method_not_allowed`, with an `Allow` header. There are no embeddings, responses, batches or files endpoints. `GET /v1/models` lists models only and does not list tool routes.

A refusal has one shape, which clients of both API styles read: `{"type": "error", "error": {"type": <code>, "code": <code>, "message": …}, "stratum": {…}}`.

| Code | Status | When |
|---|---|---|
| `model_not_found` | 404 | No route granted to this member offers that model on this endpoint. |
| `route_not_found` | 404 | `POST /mcp/<route>` names a route that is unknown, not granted to this member, not of the `mcp` API or not a valid name. One answer for all four, given before the method is checked. |
| `consent_required` | 403 | The route is remote and no consent matches. `stratum` names the route and its data class. |
| `consent_unavailable` | 503 | The consent file is missing, unreadable or invalid, or none is configured. |
| `budget_exhausted` | 429 | A budget has no room. `stratum` holds `budget`, `period`, `limit_kind`, `limit`, `used`, `reserved`, `requested`, `resets_at`. Headers: `Retry-After` (seconds to the reset) and `x-should-retry: false`. |
| `too_many_requests` | 429 | The member already has `max_in_flight_per_member` requests in flight, or the request's body does not fit in `max_in_flight_bytes_per_member` or `max_in_flight_bytes`. `Retry-After: 1`. |
| `server_tools_not_allowed` | 403 | The request defines a tool or connector the upstream would run itself, and the route does not set `server_tools = true`. Nothing is sent. |
| `ledger_unavailable` | 503 | Usage cannot be written, so nothing is sent. |
| `request_too_large` | 413 | The body is over `max_request_bytes`. |
| `request_timeout` | 408 | The request body did not arrive within `body_timeout_secs`. |
| `invalid_request` | 400 | The body is not a JSON object naming a model, has more than 128 top-level fields, asks for `n` above 128, or its output limit is above the route's. On a tool route: the body is not one JSON-RPC 2.0 object (a batch is refused), `id` is not a string or a whole number of at most 1024 bytes, a notification other than the two carried, `jsonrpc` is not `"2.0"`, `method` is not a string, `params` of a `tools/call` is not an object, or `params.name` is missing or not a string. |
| `upstream_unreachable` | 502 | The upstream did not resolve, resolved to no address of the route's kind, refused the connection or failed TLS. Nothing was sent. |
| `upstream_auth_failed` | 502 | The upstream answered 401 or 403. Its body is not passed on. |
| `upstream_timeout` | 504 | The upstream did not begin to answer, or stopped. |
| `upstream_error` | 502 | The upstream closed without answering, answered too much, answered compressed though asked not to, or answered with the route's key in the body. |

Any other upstream answer, including its own 4xx and 5xx, is passed on with its status and body.

Three refusals on a tool route are not HTTP errors. A method the gateway does not carry, and a tool outside the route's `tools`, are answered `200` with a JSON-RPC error `-32601` that carries the caller's own `id` and `data.stratum` set to `method_not_allowed` or `tool_not_allowed`, because that is what a stock MCP client shows its model. In enforce mode a tool that needs a signed decision is refused the same way with code `-32000` ([Tool classes](#tool-classes)). Nothing is sent upstream.

A connection beyond the member's `max_connections_per_member` is answered `503` with `Retry-After: 1` and closed as it is accepted.

## What reaches the upstream

From the member: the body and the headers `accept` and `anthropic-version`. Everything else comes from the route: `host`, the key (`authorization: Bearer …` for `openai`, `x-api-key` for `anthropic`, or as `auth` says), `content-type: application/json`, `accept-encoding: identity` and a `user-agent`. A member's `authorization`, `x-api-key`, cookies and any other header are dropped. On a tool route the member contributes the body alone: `accept` is not passed on either, and the gateway sends `accept: application/json, text/event-stream`.

Three things a member sends reach the upstream only where the route's operator allows them. All are off by default:

- **`anthropic-beta`.** Only the names in the route's `anthropic_beta` list are passed on. Other names are dropped from the header.
- **The query string.** Only `beta=true`, and only on an `anthropic` route with a non-empty `anthropic_beta`. Nothing else after the `?` is passed on.
- **Tools the upstream runs.** A request is refused `403 server_tools_not_allowed` unless the route sets `server_tools = true` when it carries: on an `anthropic` route, `mcp_servers`, `container`, or a tool whose `type` is anything but absent, `custom`, or a client-run type (`bash_…`, `text_editor_…`, `computer_…`, `memory_…`); on an `openai` route, `web_search_options`, or a tool whose `type` is anything but absent, `function` or `custom`. A type the gateway does not know is treated as the upstream's.

The body is split into its top-level fields and written again in key order. A duplicate key keeps its last value. The value of every field the gateway does not set is sent as the text it arrived as; nothing nested is parsed, so nesting depth is the upstream's to refuse. Three changes are made:

- `model` becomes the route's `upstream` name for that model.
- If the request sets no output limit, the route's `max_output_tokens` is written into `max_tokens` (or `max_completion_tokens` if the route's `max_tokens_field` says so). A request that sets one, in either `max_tokens` or `max_completion_tokens`, has the larger of the two kept in one field and the other removed, so the figure the reservation was made on is the one the upstream is sent. The field is the route's `max_tokens_field` when the operator set it; on a route that did not, it is the request's own, which is `max_completion_tokens` only when that was the one field the request carried (a reasoning model refuses `max_tokens`) and `max_tokens` otherwise. A request asking for more than the route's limit, or for 0, is refused, not lowered.
- On a streamed `openai` request, `stream_options.include_usage` is set to `true`, so the stream ends with the usage. `stream_usage = false` on a route turns this off for an upstream that rejects the field; its streams are then charged the estimate.

## Budgets and metering

A budget belongs to one member, has a name, a period (`day` or `month`, UTC calendar), a limit in `tokens`, in `cost_micros`, in `requests`, or any of them, and optionally a list of `routes` it covers. Tokens are input plus output. Cost is tokens at the model's `input_price` and `output_price`, which are millionths of the operator's unit of account for a million tokens, rounded up per request. A `requests` limit counts settled requests on the routes the budget covers, and requests in flight on them: chat requests and tool calls alike. A budget with no `routes`, or with a chat route among them, therefore counts chat requests against its `requests` limit. A tool call is held against `requests` limits only: a spent token or cost budget does not refuse it, and it is charged one request and no tokens, whatever the upstream sent, and is never marked estimated.

**Reservation.** Before a request is sent it reserves its own size in bytes as input tokens and its output limit (times `n`) as output tokens. The check counts what is used in the period plus every reservation in flight, under one lock, so however many requests arrive at once, used plus reserved never passes a limit. The reservation is deliberately high: a request whose reservation does not fit is refused even if its real cost would have.

**Settlement.** One of:

| What happened | Charged |
|---|---|
| Refused by the gateway, or the upstream could not be reached | Nothing |
| The upstream answered with a status that is not 2xx, or closed without answering | Nothing |
| A 2xx answer read to its end, or a stream whose end marker was read (`data: [DONE]`, or an event of type `message_stop`), reporting usage | What it reports, within the cap below. Anthropic cache-creation and cache-read tokens count as input at the input price. |
| The same, reporting no usage | The estimate: the request's bytes as input tokens and the answer's bytes, at most the reserved output, as output tokens. |
| A stream that stopped before its end marker, after some of it arrived: the member went away, the upstream went silent or closed, a limit was reached, the gateway was stopped | Input as reported, or the request's bytes. Output: the larger of the bytes that arrived (at most the reserved output) and the last count the stream reported. A count read before the end marker is a running count and is never the charge by itself: Anthropic's `message_start` reports one output token. |
| Sent, with no usable answer: no answer began in `response_timeout_secs`, the member went away before the answer, a 2xx body broke, was too large or was compressed, or a stream stopped before any of it arrived | Input as above. Output: the whole reserved output. A provider commonly finishes, and bills, a request whose client has gone, so the gateway assumes every token the request allowed was generated. |

Every row but the third is counted under `estimated_requests`.

**Cap.** One request is charged at most four times its reserved output as output, and at most four times its bytes plus 16,384 as input, whatever the upstream reports. A report above the cap is charged the cap, logged as a warning and counted under `estimated_requests`. A broken or hostile upstream can therefore cost a member at most that for each request the member sends, and cannot exhaust a budget with one answer. Used plus reserved never passes a limit when a request is admitted; what is used can pass a limit afterwards by at most the cap less the reservation for each request in flight.

**Durability.** Usage is kept per member, UTC day, route and model in `<state_dir>/usage.sqlite` (`SQLite`, write-ahead log, synchronous). Every settled request is written and synced by a writer thread; a restart reads the counters back, so an exhausted budget stays exhausted. Rows older than 400 days are removed at start. The database holds names and counters only. Every counter saturates at the largest integer, in memory and in the database, and a counter found at start that is not a whole number is clamped and logged (an integer sum that overflows in `SQLite` becomes a floating-point number); a counter that is not a number at all stops the start with a message naming the row. If a write fails, `/readyz` turns 503 and every metered request is refused until a write succeeds; nothing settled in the meantime is dropped while the process lives.

A request in flight when the process is killed (not stopped) is never settled, so it is not counted: at most `max_in_flight_per_member` requests a member. A stop by SIGTERM settles requests in hand first.

## Tool routes

A route with `api = "mcp"` carries the tools of one MCP server over streamable HTTP. It was added for the Ontology Loom's corpus tools (`loom.manifest`, `loom.browse`, `loom.resolve`, `loom.sparql`, `loom.neighbours`, `loom.paths`), and works for any server that answers one JSON-RPC message with one JSON body. The decision is [D27](../design/gateway-tools.md).

```toml
[[route]]
name = "loom-tools"
base_url = "http://127.0.0.1:8084/mcp"
api = "mcp"
locality = "local"
data_class = "internal"
tools = ["loom.manifest", "loom.browse", "loom.resolve", "loom.neighbours", "loom.paths"]
# key_file = "/etc/stratum/gateway/loom-tools.key"   # when the Loom's caller tokens are on
```

The route is granted to a member like any other. The member's agent sends `POST /mcp/loom-tools` on the socket, which the workspace bridge presents as `http://127.0.0.1:8119/mcp/loom-tools`.

**What is carried.** `initialize`, `ping`, `tools/list` and `tools/call`, one message per request. `notifications/initialized` and `notifications/cancelled` are answered `202` by the gateway and not sent upstream. The gateway does not carry batches. Any other method, and any tool not in `tools`, is a JSON-RPC error `-32601` (see the refusal table). The body is read as its top-level fields and, for `tools/call`, the fields of `params`; what the upstream receives is what was checked, and a repeated key keeps its last value. `arguments` is sent as it arrived.

**Order of checks.** The route from the path (one `404 route_not_found` for every miss), then the method (`POST` only, `405` otherwise), then the member's in-flight slot and byte room, which tool calls share with chat, then consent for a `remote` route, then the body, then, for a `tools/call` only, whether usage can be written and whether a budget has a request left.

**Before the body.** A request that carries an `Origin` header is `403 origin_not_allowed`, and one whose `content-type` is not `application/json` (parameters allowed) is `415 unsupported_media_type`; nothing is sent upstream or charged. No harness CLI sends `Origin`; this keeps web pages in a workspace off the route. The chat endpoints do not check `Origin`: a known limit.

**What comes back.** Whole, never streamed. The answer must be `application/json` and a JSON-RPC 2.0 object whose `id` equals the request's (as values, not text) with exactly one of `result` and `error`; otherwise `502 upstream_error`. A 202 is not an answer to a request with an id and is `502 upstream_error`, charged like any 2xx that was not usable. A JSON-RPC `error` from the upstream must be an object with an integer `code` and at most 128 fields, and is then passed on unchanged; any other is `502 upstream_error`. An upstream non-2xx answer reaches the member with its status and body unchanged and is not charged, as on chat. A `tools/list` result is cut to the route's `tools`; its other fields are kept. A list of more than 4096 tools, or longer than 1 MiB before it is cut, is `502 upstream_error`. An answer holding the route's key is withheld, as for chat. No `Mcp-Session-Id` is sent or returned, so an upstream that needs sessions, server-sent events, sampling or elicitation does not work through a tool route.

**Charges.**

| What happened | Charged |
|---|---|
| `initialize`, `ping`, `tools/list`, a notification, or anything the gateway refused | Nothing, and nothing is held |
| The upstream could not be reached, closed without answering, refused the route's key (401, 403) or answered with a non-2xx status | Nothing |
| A 2xx answer, a JSON-RPC `result` or `error`, or one that was not a JSON-RPC answer to this request, was a stream, held the key, broke, was too large or was compressed | One request under the tool's name |
| No answer within `response_timeout_secs` | One request |

The ledger row is `(member, day, route, tool name)` with `requests` and no tokens or cost; `GET /stratum/usage` shows it with the chat rows. The log line `request` for a tool route also carries `method`, `tool` and `rpc_error` (the JSON-RPC error code, or `none`). The ledger keeps no error code.

**What the gateway does not do to results.** It passes tool results and the server's `initialize` instructions on unchanged. It does not scan, sanitise or label them, and it does not inspect SPARQL. The shipped HP route leaves `loom.sparql` out, because the memory one query can use at the Loom is not bounded and the gateway's timeout does not stop that work: the Loom has had a deadline since its commit `6888e14`, but a sort already under way outlives it ([the condition for adding the tool](../design/gateway-tools.md#known-limits)). Text a reviewer gets into the corpus can reach a member's agent through this path. What guards against that is the harness's treatment of tool results and the corpus's governance (D11), not the gateway.

**Who the Loom sees.** Every member reaches the Loom with the route's one credential, so the Loom cannot tell members apart. The gateway ledger is the only per-member record of tool use. Give the gateway its own `read` token for this route, apart from the chat route's.

**Profile.** A profile feature can point each harness's MCP client at the route; see [`deploy/gcpu/README.md`](../../deploy/gcpu/README.md). It is not in the default profile. The feature checks that the gateway socket is mounted and nothing more: a member who is not granted the route gets an MCP server that fails at `initialize`.

## Tool classes

**The classes cover only what passes through this gateway as a tool call.** They say nothing about tools served by [`stratum-hub`](stratum-hub.md), tools a workspace runs itself, or tools a model provider runs during a chat request on a route with `server_tools = true`. Those are neither reported nor refused here, in either mode.

Every tool a shipped route offers has a class in one table, `TOOL_CLASSES` in `crates/stratum-gateway/src/tool_class.rs`. A test fails when a route in `deploy/` or on this page names a tool that is not in it.

| Class | Meaning | Tools today |
|---|---|---|
| `read_only` | Returns information, changes nothing | The six `loom.*` tools |
| `write` | Changes something the member can put right alone | None |
| `needs_decision` | Publishes, spends, deletes, sends or changes access | None |
| *(unclassified)* | Nobody has said. Treated as `needs_decision` | Any other tool an operator puts in a route |

The assignments are a recommendation; the owner may reverse it. The table is keyed by the tool's name alone, so an upstream that gives a harmful tool a harmless tool's name gets the harmless class: name in `tools` only what you know the upstream to do.

```toml
[tool_decisions]
mode = "report"         # the default, also without the table; or "enforce"
approvers = []          # keys, 64 lower-case hex, whose approval counts
max_age_secs = 3600     # how long after signing an approval may be used
```

**Report**, the default, carries every call as before. A call of a tool that needs a decision writes one warning with the member, route, tool, class, whether enforce mode would refuse it and why. Arguments are never logged. Report mode does not record decisions as used, so it does not say when one is used twice. When nothing is cited it does not read the arguments either, so it says `no_decision` whatever they are.

**Enforce** refuses such a call unless it cites a decision for exactly that call. The refusal is `200` with a JSON-RPC error `-32000`; its `data` has `stratum = "decision_required"`, the `reason`, and `call_digest`, the digest a decision must carry. Nothing is sent or charged.

| Reason | Meaning |
|---|---|
| `no_decision`, `malformed` | None is cited, or it is not two events, or it is longer than 64 KiB |
| `wrong_kind`, `bad_signature` | Not a kind-31402 request and a kind-31403 response, or an id or signature is wrong. From the forum kit `1.0.0-beta.26`, a `pubkey` or `sig` that is not lower-case hexadecimal is `bad_signature` too; before, it was accepted |
| `other_request`, `other_call` | The response answers another request, or the request is for another call: other arguments, tool, route or member |
| `not_an_approver` | The response's key is not in `approvers` |
| `self_approved` | The response's key is the calling member's own, or it signed the request too |
| `not_the_members_request` | The request is not signed by the calling member's key |
| `not_approved` | The outcome is anything but `approve` |
| `out_of_date` | Signed more than `max_age_secs` ago, or over a minute ahead of the gateway's clock |
| `already_used` | One request allows one call, however often it is approved |
| `unreadable_arguments` | The arguments are not JSON the gateway can hash |
| `arguments_too_long` | The arguments are longer than 64 KiB, as sent. The gateway does not read them, so `call_digest` is `null` and no decision can allow the call |

A decision is recorded as used in `<state_dir>/decisions.sqlite`, synced, before the call is sent, and stays used if the upstream then fails. If it cannot be recorded, the answer is `503 decision_unavailable`. An approved call is sent as its name and its arguments in canonical form, and nothing else the caller put beside them. Losing the file, or restoring an old one, lets a decision still inside `max_age_secs` be used again.

**The format is provisional and private to Stratum.** The forum's events have no agreed way to name a tool call. Until they do, the kind-31402 request's content holds `fields.stratum_call_digest`: the lower-case hex SHA-256 of `{"arguments": …, "member": …, "route": …, "tool": …, "v": 1}` with sorted keys and no white space. The call carries both events in `params._meta["stratum/decision"]` as `{"request": …, "response": …}`, which the gateway removes before sending. `nostr-bbs-core`, the forum's published crate, checks the ids, signatures and outcome. Do not build on this shape outside Stratum.

**Keep an approver's key out of every workspace.** The gateway refuses a member's approval of its own call, but it cannot know who holds a key. An agent that can sign with a listed approver's key can approve another member's calls, **and its own member's too**: a request signed by the member and approved with a second, listed key that the same member holds is carried, because the gateway sees two unrelated keys.

So list only keys of people who are not members of this gateway, or whom you accept as approving their own calls. No setting checks this for you. `stratum-gateway check` prints every listed key, one a line, and marks one that is itself a member's id. An entry that is not a public key, such as an `nsec`, is refused by its place in the list and never printed. A secret key written as 64 hex characters can look just like a public one, and is then printed: list only what the person gave you as their public key. For each of the others, find out from the person who gave it to you who holds it and where it is kept, and do so again whenever you change `approvers` or add a member. A key you cannot place does not belong in the list.

**What this does not do.**

- The request must be signed with the calling member's key. A workspace that does not hold that key cannot ask for itself.
- No harness cites a decision by itself, and nothing in Stratum makes the request or asks for the approval yet. Turning on `enforce` today means such tools are refused.
- The approver's client shows what the requester wrote beside the digest, not what the digest covers. An approver who wants certainty must work the digest out from the arguments.
- It does not see a decision withdrawn after it was signed. `max_age_secs` is the bound.

## Consent

Consent is recorded in the file `consent_file` names, in TOML:

```toml
schema = "stratum-gateway-consent/1"

[[consent]]
member = "<64 hex>"
route = "provider"
data_class = "internal"
upstream = "api.example.com"   # the host in the route's base_url
recorded = "2026-12-08"        # optional, for the reader
reference = "…"                # optional, for the reader
```

The file is owned by root or the gateway's user, is not writable by group or others, and sits outside every workspace. The operator writes it on the member's instruction: no client-signed grant for a model route exists yet, and nothing in Stratum writes this file. A record matches only while its four parts equal the configuration, so reclassifying a route or pointing it at another host ends every consent to it. The file is read again whenever it changes; replace it by rename. While it cannot be read, or if none is configured, every remote route is refused and local routes still work. A configured file that is unusable when the gateway starts stops the start.

`data_class` is a label. The gateway does not classify what a request contains: the privacy filter on model egress is deferred (ADR). A consent says the member accepts that route carrying whatever their workspace sends.

## Upstream connections

- **One destination per route.** A request cannot choose where the gateway connects. `base_url` must not carry credentials, a query or a fragment.
- **Address kind.** A `remote` route connects only to public addresses; a `local` route only to addresses that are not public (loopback, private, link-local, unique-local, carrier-grade NAT), by the same test `stratum-egress-proxy` uses. A name that resolves to none of the right kind is refused before any connection. A route declared local therefore cannot send data off the operator's network, which is why it needs no consent.
- **TLS.** `https` is TLS 1.3 by `rustls` with the `aws-lc-rs` provider, preferring the hybrid key exchange group `X25519MLKEM768` and keeping the classical groups for an upstream without it (D14, G62), verified against the certificates in `ca_file` (default `/etc/ssl/certs/ca-certificates.crt`), HTTP/1.1. There is no option to skip verification.
- **Plain HTTP.** Accepted only for a `local` route: to this machine, or to another private address when the route sets `plaintext_lan = true`. A route with a `key_file` cannot set `plaintext_lan`: a key is never sent across a network in clear. A `remote` route over `http` fails `check`. The tests reach a stand-in "remote" upstream on loopback through `Config::parse_for_tests`, which exists only when the crate is built with its `test-util` feature; `cargo test` enables it through a dev-dependency and the daemon's binary is built without it, so no configuration file can ask for it.
- **Egress.** The gateway does not dial through `stratum-egress-proxy`. That proxy is the allowlist for an untrusted workspace and refuses every address that is not public, so it could not reach a local model. Here the allowlist is the configuration itself: the hosts the operator wrote in a root-owned file.
- **One connection per request**, closed afterwards. No pool.

## Configuration

One TOML file, host-only, owned by root or the gateway's user and not writable by group or others. Every table refuses unknown keys. The configuration, each key file, the consent file and `ca_file` are each opened once and checked through the open descriptor, so the file that is checked is the file that is read; the directories above them are not checked and must be the operator's. The example is `deploy/examples/gateway.example.toml`; a test parses it.

| Key | Meaning |
|---|---|
| `socket_dir` | Absolute path, at most 29 bytes (a socket path is at most 107 and the member's key takes 64). A real directory owned by root or the gateway's user, not writable by group or others. Created 0755 if absent, as is each member's directory in it. |
| `socket_owner` | Optional uid given each socket, so only that user and root can connect. Needs root or `CAP_CHOWN` unless it is the daemon's own. |
| `socket_mode` | Octal, default `600`. |
| `state_dir` | Absolute path, same rules as `socket_dir`. Created 0700 if absent. Holds `usage.sqlite`, mode 0600. |
| `ca_file` | Absolute path to PEM certificates. Read only if a route uses `https`. A regular file (a symlink to one is followed) owned by root or the gateway's user and not writable by group or others. |
| `consent_file` | Optional absolute path. Without it no remote route is usable. |
| `[limits]` | `max_request_bytes` (4 MiB), `max_in_flight_bytes_per_member` (16 MiB) and `max_in_flight_bytes` (256 MiB) (see [Memory](#memory)), `max_response_bytes` (4 MiB, a buffered answer), `max_stream_bytes` (64 MiB), `max_line_bytes` (1 MiB, the longest stream line read for usage), `header_timeout_secs` (10), `body_timeout_secs` (60), `connect_timeout_secs` (15), `response_timeout_secs` (300), `stream_idle_secs` (120), `request_timeout_secs` (1800), `max_connections` (256), `max_connections_per_member` (16), `max_in_flight_per_member` (8). None may be zero. `max_request_bytes` ≤ `max_in_flight_bytes_per_member` ≤ `max_in_flight_bytes` ≤ 4294967295. `max_connections_per_member` ≥ `max_in_flight_per_member`. The number of members times `max_connections_per_member` must not exceed `max_connections`. |
| `[[route]]` `name` | `[a-z0-9][a-z0-9-]{0,62}`, unique. |
| `base_url` | `https://host[:port][/prefix]` or `http://…` under the plaintext rule. `openai`: requests go to `<base_url>/chat/completions`, so the prefix usually ends in `/v1`. `anthropic`: `<base_url>/v1/messages`. `mcp`: requests go to `<base_url>` itself, which is the MCP endpoint (for the Loom, `http://127.0.0.1:8084/mcp`); a `base_url` with no path is sent as `/`. |
| `api` | `openai`, `anthropic` or `mcp`. |
| `locality` | `local` or `remote`. |
| `data_class` | A label, `[a-z0-9][a-z0-9-]{0,62}`. |
| `models` | Required on an `openai` or `anthropic` route, refused on an `mcp` route. A list of names, or tables `{ name, upstream, input_price, output_price }`. A name is 1 to 128 visible ASCII characters and is unique among all routes of one API style, because a request names only the model. |
| `key_file` | Optional absolute path to a file holding one key: regular, not a symlink, owned by root or the gateway's user, no group or other bits, at most 4 KiB. Read at start; a new key needs a restart. |
| `auth` | `bearer` or `x-api-key`. Default by `api`. |
| `plaintext_lan` | `true` accepts plain HTTP from a local route to a private address that is not this machine. Refused together with `key_file`. |
| `anthropic_beta` | For an `anthropic` route: the `anthropic-beta` names a member may pass on. Default none. |
| `server_tools` | `true` lets a request define tools and connectors the upstream runs itself. Default `false`. |
| `input_price`, `output_price` | The route's default prices; 0 if unset. |
| `max_output_tokens` | The most output a request may ask for, and what is written in when it asks for none. Default 32768. |
| `max_tokens_field` | `max_tokens` or `max_completion_tokens`, for `openai` routes. Left unset, the request's own field stands (see above); set, it forces the figure into that field. On a route with no field set, a request that carries only `max_completion_tokens` keeps its limit in that name and relies on the upstream honouring it; set the field for an upstream that honours only one of the two names. |
| `stream_usage` | Default `true`; see above. |
| `tools` | Required and non-empty on an `mcp` route, refused on any other. The tool names a member may call, each 1 to 128 visible ASCII characters, no repeats. Also the filter on `tools/list` and the bound on the ledger's keys: only these names ever reach it. The keys `input_price`, `output_price`, `max_output_tokens`, `stream_usage`, `max_tokens_field`, `anthropic_beta` and `server_tools` are refused on an `mcp` route. |
| `[[member]]` `id` | 64 lower-case hex: the member's public key, as the runner names a workspace's owner. Unique. |
| `routes` | The routes granted to the member. |
| `[[member.budget]]` | `name`, `period` (`day` or `month`), at least one of `tokens`, `cost_micros` and `requests` (each above zero), optional `routes` (granted ones). A member with no budget is unlimited. |

## Wiring into a workspace

- **Runner.** `--workspace-gateway-dir <host dir>` (`STRATUM_WORKSPACE_GATEWAY_DIR` in `deploy/tenant-compose.defaults.yml`) is the gateway's `socket_dir`. The runner mounts `<dir>/<owner>` at `/run/gateway`, read-only, in that owner's workspace worker and nowhere else. Linux allows `connect(2)` to a socket on a read-only mount; that a workspace still connects through this mount has not been run (it needs a host). The runner itself gets no mount: it only names the path to the tenant daemon. **A job gets no gateway socket**, so a job can spend nothing.
- **Bridge.** `stratum-ws-bridge gateway` listens on `127.0.0.1:8119` inside the workspace and forwards to `/run/gateway/gateway.sock`. The attach script starts it when the socket is there and sets `STRATUM_MODEL_GATEWAY=http://127.0.0.1:8119` in every pane.
- **Harnesses (models).** Decided on 12 December 2026: by default a workspace profile points `opencode`, and only `opencode`, at the gateway; `claude`, `codex` and `agy` keep their own provider logins (the direct subscription route, which the gateway does not see). The shipped `deploy/workhorse/profile.toml` has the feature `model-gateway-opencode`: when `/run/gateway/gateway.sock` is mounted, the projector writes an OpenAI-compatible provider named `stratum-gateway` (base URL `http://127.0.0.1:8119/v1`, a placeholder key the gateway ignores) and `model = "stratum-gateway/default"` into OpenCode's configuration. Without the socket the feature is left out and nothing changes. It is tested (G43, `cargo test -p stratum-skills gateway_`) and **has not been run on a host in this form**: at alpha.20 OpenCode went through the gateway with a configuration written by hand (G35).
  - **The model name is a convention.** A setting's value is not expanded from the environment, so the profile cannot take the name from the node. The operator's gateway configuration must offer a model named `default` on a route of the OpenAI API style (in a route's `models`, or as `{ name = "default", upstream = "..." }`) and grant that route to each member who should use it. The gateway allows one `default` per API style for the whole node, so it is the same route for every member. A member without it, or whose remote route has no recorded consent, gets 404 until they set their own `model` (which the projector never overwrites) and list it under a provider of their own.
  - **Known limits.** There is no switch to turn the feature off short of editing the profile. A member who changes the default model inside OpenCode rather than in its configuration file may be put back on `stratum-gateway/default` at the next attach. If the bridge binary is missing the socket still answers, so the feature applies and OpenCode points at a port nothing listens on. The provider package `@ai-sdk/openai-compatible` is named in the setting; that OpenCode bundles it, and does not fetch it at run time, is not recorded.
  - **Output limit.** OpenCode asks for 32000 output tokens when it is not told otherwise. A request above a route's `max_output_tokens` is refused, not lowered, so that limit must be at least 32000 (the default is 32768). At alpha.20 a limit of 4096 refused the request with a clear message.
  - **Opt-in for the others.** `deploy/examples/profile.gateway.example.toml` still shows `ANTHROPIC_BASE_URL` for Claude Code as a feature an operator can add; it passes `stratum-skills profile check` and no harness has been run with it.
- **Harnesses (tools).** Tool routes are not tied to one harness: the MCP servers a profile declares are written into all four harnesses' configurations. The shipped `deploy/workhorse/profile.toml` declares none for the gateway; an operator adds the opt-in feature from `deploy/gcpu/` to a private profile (see [Tool routes](#tool-routes)). The projector's golden test checks that such a feature, with `type = "http"` and a `url` under `127.0.0.1:8119`, is written into all four when the socket exists and left out when it does not (`cargo test -p stratum-skills gateway_`). No harness has been run against it.
- **Host.** `deploy/host/stratum-gateway.service` runs the daemon as root with `CAP_CHOWN` alone, like the hub.

Isolation between members on the host is the mount: every workspace runs as the same mapped user, so the socket's owner does not tell members apart. A workspace has only its own member's directory.

## Memory

What bounds it, by reading the code (a test holds the fields of a request, and an upstream's answer, to it):

- **Request bodies.** A request takes room for its declared length (or `max_request_bytes` when it declares none) before any of its body is read, and gives it back once the request has been sent upstream. A member has `max_in_flight_bytes_per_member` of room and the node `max_in_flight_bytes`. A body is held at most about twice at once (as received, and as its top-level fields; then as fields, and as the body to send). For a tool call, whose fields are read at two levels more, it is up to about five times: four 4 MiB calls at once took a gateway to between 80 and 90 MiB in a test build. Nothing nested in a body is built into a tree, with one exception: to work out a decision's digest the gateway reads arguments and a citation of at most 64 KiB each, and in report mode only when a decision is cited. The worst case for bodies is therefore about five times `max_in_flight_bytes`, if all of it is tool calls: 1.25 GiB with the defaults, 80 MiB of it from any one member.
- **Answers.** A buffered answer is at most `max_response_bytes`, and a member has at most `max_in_flight_per_member` in flight: 32 MiB a member with the defaults, and only if the upstream sends answers that large. Reading one takes more. Of a tool server's answer the `id`, of at most 6 KiB, is parsed in full; its other fields are copied as text, a `tools/list` two levels deep, and only the list's tool names are looked at. A chat answer, and a stream line that reports usage, is searched for its counts without copying it. In a test build, four 4 MiB answers at once took a gateway to at most 70 MiB from a tool server and 36 MiB from a chat upstream. A stream holds one line of at most `max_line_bytes` and a backlog of 16 pieces.
- **Connections.** At most `max_connections`, each with a 64 KiB head buffer.

`deploy/host/stratum-gateway.service` sets `MemoryMax=2G`. With the defaults the request side cannot reach it. The answer side could, by those figures, with about 15 members whose tool servers all send 4 MiB answers to eight requests each at once; it takes hostile or faulty upstreams, and in `0.1.0-alpha.30` one member's eight requests to such an upstream were enough. Lower `max_response_bytes` or raise `MemoryMax` on a node that large.

## Limits of this build

- Consent is an operator-written file, not a client-signed grant. It matches the upstream's host, not its port, scheme or path: pointing a route at another port of the same host keeps the consent.
- A `local` route needs no consent. A façade on the operator's network that itself forwards to a provider on the internet is still `local` to the gateway; declaring it so is the operator's statement that this is acceptable.
- There is no per-job budget and no gateway access for jobs.
- **Tool calls share a member's slots with chat.** One member's chat requests and tool calls together are at most `max_in_flight_per_member`, and their request bodies draw on the same byte room. An agent that fans out tool calls while a reply streams can be told `429 too_many_requests`.
- **A tool route is one JSON body per request.** No streaming, no session, no server-to-client request, no batch. One connection per request, which a stock MCP client is expected to tolerate and which no stock client has been shown to.
- **Tool names are not checked against the server.** The `tools` list is the operator's. A name the server does not have is carried, and the server answers it.
- The configuration is read once; a changed route, grant, budget or key needs a restart. The consent file alone is live.
- One upstream connection per request; no keep-alive to the upstream or the member.
- **The body is not interpreted beyond the fields named above.** With `server_tools` off the gateway refuses the tool types and connector fields it knows; it does not know every field of every provider. In particular it does not look for inputs given by URL (an image or document the upstream fetches itself), so a member can make a provider, or a local model server that fetches URLs, request an address the workspace's own egress rules would refuse, including one on the operator's network from a `local` model server. It does not look at `service_tier` or similar fields that change the price of a token.
- **A budget counts tokens at two prices.** A fee that is not a token (a per-call tool fee), a premium tier, and an Anthropic cache write (priced above plain input by the provider, charged here at the input price, which understates it; a cache read is overstated) are not what the provider bills. With `server_tools = true` or an allowed beta, expect the provider's bill to differ from the usage shown.
- **No rate limit.** A member can send requests as fast as `max_in_flight_per_member` allows. `count_tokens` and requests the upstream refuses are charged nothing, so a member can use up a shared key's rate limit at the provider and deny the route to others. Each refusal writes one log line.
- **The key filter is narrow.** It finds the route's key, byte for byte, in a buffered answer or in a stream line of at most `max_line_bytes`. A longer line is forwarded unread and unmetered. The answer headers that are passed on (`content-type`, `retry-after`, `request-id`, `x-request-id`) are not searched. It guards against an upstream that repeats its request; an upstream that is hostile already has the key.
- **A stream's count is final only after its end marker.** An OpenAI-style upstream that never sends `data: [DONE]` has every stream charged the larger of its bytes and its count, which overstates. A stream whose generation is not sent as it happens (hidden reasoning) and is cut is charged for the bytes that arrived, which can understate.
- **Single instance is two `flock`s,** `<socket_dir>/.gateway.lock` and `<state_dir>/gateway.lock`, local to a host (on a network filesystem a lock may be lost or per-client; the shipped layout uses none). A process that does not take them is not excluded.
- **Run once under the shipped unit, at alpha.18, on one host.** The capabilities in `deploy/host/stratum-gateway.service` were enough for G40: sockets were given to `socket_owner`, and a second start was refused as already served ([record](../evidence/step-4f/alpha18-host-run.md)). Kernel permission rules differ between hosts, so one run is one run. The unit's `StateDirectoryMode=0755` also applies to the usage directory; the database in it is 0600.
- The key is held zeroised-on-drop, but a copy is made for the request header and is not zeroised.
- A reasoning level is passed through uninterpreted (design note T14 asks the gateway to report or refuse one; it does neither).
- No throughput or latency has been measured, and memory only as [above](#memory).

## Tests

`cargo test -p stratum-gateway`: unit tests beside the code (configuration parsing, the consent file, period arithmetic, the ledger against a real `SQLite` file, the stream line reader, request shaping and the top-level body split, the tool and beta rules, the address rules), and four integration suites against the real daemon in a scratch directory with a stand-in upstream in the test process (`tests/gateway.rs`, `tests/config.rs`, `tests/tls.rs`, and `tests/tools.rs` for tool routes, against a stand-in tool server). The TLS suite makes its certificates with `openssl` and says `skipped` on standard error without it.
