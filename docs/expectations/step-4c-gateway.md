# Step 4c expectations: the model gateway

Source decisions: D09 in [ADR](../design/ADR.md) ("broker-authorised model routes"; gateway routes hold credentials in custody and enforce budgets, R14) and the deferred privacy filter ("a remote route needs the tenant's data-class consent"). Roadmap: [Step 4c](../design/roadmap.md). Acceptance case R14 in [agent runtime](../design/agent-runtime.md).

## Status of this contract

Revision 1 (8 December 2026), written with the build of `stratum-gateway`. Cases marked **tests** are checked by `cargo test -p stratum-gateway`, except G4 and G31, which are checked by `cargo test -p stratum-runner`, and G32, by `cargo test -p stratum-e2e --test e2e compose::`. One clause has no test: in G1, giving a socket to `socket_owner`, which needs root (G34). Every upstream in those tests is a stand-in in the test process; no request has been sent to a model provider, and no harness has been pointed at the gateway. G27 needs `openssl` on the test machine and says `skipped` on standard error without it. Cases marked **host** need a node and are not yet run.

## What this slice delivers, and what it leaves out

One host daemon, `stratum-gateway`, that holds the API keys of the node's model routes and gives each member a Unix socket of their own. A request on that socket is authorised against the routes the operator granted that member, checked against the member's budgets, sent to the route's upstream with the route's key, and metered from the usage the upstream reports. The runner mounts a member's socket directory into that member's workspace.

Left out, with the reason:

| Left out | Why |
|---|---|
| A privacy filter on what is sent | Deferred by the ADR. The gateway does not read prompts for content. A `data_class` is a label the operator declares on a route and a consent must repeat; it is not a classification of any request. |
| Consent recorded by the controller from a client-signed grant | No such grant exists yet. Consent is read from one file the operator writes (see [Consent](#consent)). |
| Budgets for jobs | A job gets no gateway socket (G4), so it can spend nothing. R14's "two concurrent jobs cannot spend the same reservation" is met here for concurrent requests of one member (G16). |
| Direct subscription routes | They do not pass through the gateway by definition (D09): the harness calls its vendor under the member's own login, through the egress allowlist. The gateway neither meters nor records them. |
| Cost-aware route selection | Step 4d. A request names a model; the gateway never picks one. |
| Reasoning-level reporting (T14) | The gateway passes the request's fields through and does not interpret a reasoning level. |
| Embeddings, responses, batches, files and every other provider endpoint | Refused with 404 (G19). |
| Reloading the configuration without a restart | The file is read once. Budgets survive the restart (G15). The consent file alone is re-read while running (G8). |
| Dialling upstreams through `stratum-egress-proxy` | See [Egress](#egress). |
| Harness configuration that points at the gateway by default | A harness sent to the gateway stops using its direct subscription route, which is the member's and the operator's choice. An example profile feature is shipped; the workhorse profile is unchanged. |

## Terms

- **Member**: a `did:nostr` public key, 64 lower-case hex characters, as the runner names a workspace's owner.
- **Route**: a named upstream the operator declares: base URL, API style (`openai` or `anthropic`), `local` or `remote`, a data class, the models it offers, and optionally a key file.
- **Grant**: a route listed under a member in the gateway's configuration.
- **Consent**: a record that a member agrees to a remote route carrying data of the route's declared class to the route's upstream host.
- **Budget**: a named limit for one member over a UTC calendar day or month, in tokens, in cost, or both, optionally limited to some routes.
- **Reservation**: what a request is assumed to cost while it is in flight (G16).
- **Estimate**: what a request is charged when the upstream reports no usage (G13).

## Consent

Consent is recorded in one TOML file named by `consent_file` in the gateway's configuration, kept outside every workspace, owned by root or the gateway's user and not writable by group or others. The operator writes a record on the member's instruction; nothing in Stratum writes it yet. A record names the member, the route, the route's data class and the upstream host, and it matches only while all four equal the configuration: reclassifying a route or pointing it at another host ends the consent without anyone editing the file.

## Egress

The gateway dials each upstream itself and does not go through `stratum-egress-proxy`. The proxy is an allowlist for an untrusted workspace and refuses every address that is not public, so it cannot reach a local model. The gateway's destinations are not chosen by a request: each route has one host and port, written by the operator in a root-owned file, which is the allowlist. The gateway applies the proxy's own address test in both directions (G28).

## Identity and sockets

| # | Expectation | Checked by |
|---|---|---|
| G1 | Each configured member has one socket, `<socket_dir>/<member>/gateway.sock`. It is given its owner and mode before it appears under that name. A stale socket is replaced; a file that is not a socket, or a socket another process still answers on, stops the gateway. | tests |
| G2 | The member of a request is the socket it arrived on. A header, query parameter or body field naming another member changes nothing: the request is authorised, metered and reported as the socket's member. | tests |
| G3 | From the member, the upstream receives the body, the query string and the headers `accept`, `anthropic-version` and `anthropic-beta`, and nothing else. A member's `authorization`, `x-api-key`, cookie or any other header is dropped; the key and every other header sent are the route's. | tests |
| G4 | A job container gets no gateway socket. The runner mounts a member's directory at `/run/gateway` in that member's workspace worker only. | tests (runner) |

## Routes

| # | Expectation | Checked by |
|---|---|---|
| G5 | A request for a model that no route offers, that only a route not granted to the member offers, or that a route of the other API style offers, is refused with the same 404 `model_not_found`. Nothing is sent upstream. | tests |
| G6 | A model name is rewritten to the route's `upstream` name when the route declares one. No other name reaches an upstream. | tests |
| G7 | A request on a remote route without a matching consent is refused 403 `consent_required`, naming the route and the data class. Nothing is sent. A consent for another member, another route, another data class or another upstream host does not match. A local route needs no consent. | tests |
| G8 | A consent added or removed in the file takes effect on the next request, without a restart. While the file is missing, unreadable or invalid, every remote route is refused 503 `consent_unavailable`; local routes still work. | tests |
| G9 | `GET /v1/models` lists the models the member can use now: granted, and consented where remote. It is answered from the configuration; nothing is sent upstream. | tests |

## Budgets

| # | Expectation | Checked by |
|---|---|---|
| G10 | Every budget that covers the route is checked before the request is sent. A request that does not fit is refused 429 `budget_exhausted`, naming the budget, which limit, the limit, what is used and reserved, what the request would reserve, and when the budget resets, with `Retry-After` and `x-should-retry: false`. Nothing is sent. | tests |
| G11 | A buffered response is metered from the usage it reports: `prompt_tokens` and `completion_tokens` (OpenAI style), or `input_tokens`, `cache_creation_input_tokens`, `cache_read_input_tokens` and `output_tokens` (Anthropic style). Cache tokens count as input at the input price. Cost is the tokens at the model's declared prices, rounded up per request. | tests |
| G12 | A streamed response reaches the member byte for byte and is metered from the usage in the stream: the last chunk carrying `usage` (OpenAI style; the gateway sets `stream_options.include_usage` unless the route turns that off), or `message_start` and the last `message_delta` (Anthropic style). | tests |
| G13 | A response that reports no usage, or a stream that ends before it does, is charged an estimate and counted as estimated: input tokens equal to the request's bytes, output tokens equal to the response's bytes received, at most the request's reservation. | tests |
| G14 | A budget resets at 00:00 UTC, daily or on the first of the month. After the reset a refused member is admitted again, and the previous period's usage no longer counts. | tests |
| G15 | Usage is kept in a database in `state_dir`. After a stop and a start the member's usage is what it was, and a budget that was exhausted still is. | tests |
| G16 | A request reserves its bytes as input tokens and its `max_tokens` (times `n`) as output tokens until it is settled, and the check in G10 counts reservations. However many requests a member sends at once, used plus reserved never passes a limit. A member overshoots a limit only by what an upstream reports beyond a reservation, which needs an upstream that ignores `max_tokens` or tokenises to more tokens than bytes. | tests |
| G17 | `GET /stratum/usage` reports the member's own budgets (limit, used, reserved, reset time) and usage by route and model for the current day and month. No parameter selects another member. | tests |
| G18 | A request that was never sent (refused, or the upstream could not be reached) is charged nothing. An upstream answer that is not 2xx, or an upstream that closes without answering, is charged nothing. A request that was sent and timed out before an answer is charged the estimate in G13. | tests |

## Surface and limits

| # | Expectation | Checked by |
|---|---|---|
| G19 | The gateway serves `POST /v1/chat/completions`, `POST /v1/messages`, `POST /v1/messages/count_tokens` (authorised like a message, never metered), `GET /v1/models`, `GET /stratum/usage`, `GET /healthz` and `GET /readyz`. Any other path is 404 and any other method 405. | tests |
| G20 | A request body over `max_request_bytes` is refused 413, by its declared length before any of it is read. A body that is not a JSON object with a `model` string is 400. | tests |
| G21 | A request's `max_tokens` above the route's `max_output_tokens` is refused 400, naming the limit. A request with none is sent with the route's limit written in, so the reservation is one the upstream is asked to keep. | tests |
| G22 | An upstream that does not answer within `response_timeout_secs`, or a stream silent for `stream_idle_secs`, ends in 504 `upstream_timeout` (or the stream is cut). An upstream that cannot be reached is 502 `upstream_unreachable`. | tests |
| G23 | At most `max_in_flight_per_member` requests of one member are in flight; one more is refused 429 `too_many_requests` at once. At most `max_connections` connections are served in all. | tests |
| G24 | A route's key appears in no log line, no error, no `Debug` output, no `check` output and no answer to the member. An upstream 401 or 403 is replaced with 502 `upstream_auth_failed`. An upstream body or stream line that contains the key is replaced with 502 `upstream_error` or the stream is cut. | tests |
| G25 | No request or response body is logged or stored. The database holds counters only. | tests |
| G26 | `GET /healthz` is 200 while the process serves. `GET /readyz` is 200 only while the usage database is writable and the consent file is readable; otherwise 503 naming which. While the database is not writable every metered request is refused 503 `ledger_unavailable`. | tests |

## Upstream connections

| # | Expectation | Checked by |
|---|---|---|
| G27 | An `https` upstream is verified against the certificates in `ca_file`, TLS 1.3, by `rustls`. An upstream whose certificate does not chain to that file is refused 502 and receives no request. | tests |
| G28 | A `remote` route connects only to public addresses and a `local` route only to addresses that are not public; a name that resolves to none of the right kind is refused 502. | tests |
| G29 | `http` is accepted only for a `local` route: to a loopback address, or to another private address when the route sets `plaintext_lan = true`. A `remote` route with `http` fails `check`. The one exception is a switch the tests compile in and the daemon's binary is built without. | tests |

## Configuration

| # | Expectation | Checked by |
|---|---|---|
| G30 | `stratum-gateway check` and `serve` refuse, with a message naming the setting: an unknown key; a member that is not 64 lower-case hex; a duplicate member, route, model or budget name; a grant of an unknown route; a model offered by two routes of one API style; a budget with no limit or a zero limit; a base URL with credentials, a query or a fragment; a key file that is missing, a symlink, readable by group or others, or empty; a `socket_dir` or `state_dir` that is a symlink or writable by group or others. `check` prints each member's socket and routes and never a key. | tests |

## Wiring

| # | Expectation | Checked by |
|---|---|---|
| G31 | The runner's `--workspace-gateway-dir` mounts `<dir>/<owner>` at `/run/gateway` in that owner's workspace worker; without the flag a worker is created exactly as before. | tests (runner) |
| G32 | `deploy/tenant-compose.defaults.yml` passes the flag from `STRATUM_WORKSPACE_GATEWAY_DIR`, off when unset, and gives the runner no mount for it. | tests (e2e compose) |
| G33 | In a workspace, `stratum-ws-bridge gateway` listens on `127.0.0.1:8119` and forwards to `/run/gateway/gateway.sock`; the attach script starts it when the socket is mounted and sets `STRATUM_MODEL_GATEWAY`. | host |
| G34 | Under systemd with `socket_owner` set to the tenant-mapped user, a workspace connects to its own socket and no workspace can open another member's directory. | host |
| G35 | A harness in a workspace completes a turn through the gateway against a real upstream, streamed, and the member's usage shows the upstream's reported tokens. | host |
| G36 | The gateway is stopped while requests are in flight and started again; usage settled before the stop is intact. | host |
