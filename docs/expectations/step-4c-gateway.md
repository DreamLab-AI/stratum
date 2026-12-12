# Step 4c expectations: the model gateway

Source decisions: D09 in [ADR](../design/ADR.md) ("broker-authorised model routes"; gateway routes hold credentials in custody and enforce budgets, R14) and the deferred privacy filter ("a remote route needs the tenant's data-class consent"). Roadmap: [Step 4c](../design/roadmap.md). Acceptance case R14 in [agent runtime](../design/agent-runtime.md).

## Status of this contract

Revision 2 (8 December 2026). Revision 1 was written with the build of `stratum-gateway`. Revision 2 follows a security review of that build: it amends G3, G4, G12, G13, G16, G18, G20, G23, G24, G29, G30 and G31, adds G37 to G42, and adds rows to the table of what is left out. Each amended case says what changed in its last sentence.

Cases marked **tests** are checked by `cargo test -p stratum-gateway`, except G4 and G31, which are checked by `cargo test -p stratum-runner`, and G32, by `cargo test -p stratum-e2e --test e2e compose::`. Two clauses have no test: in G1, giving a socket to `socket_owner`, which needs root (G34, and the root half of G40: that the lock is taken and honoured by a root process holding `CAP_CHOWN` alone, which stays a host case; the rest of G40 is tested except its usage-directory clause: `StateDirectoryMode=0755` in the shipped unit is not tested, and `Ledger::open` applies 0700 only to a directory it creates, so that clause is open and likely failing on a host); in G38, the memory figures, which are read from the code and not measured. Every upstream in those tests is a stand-in in the test process; no request has been sent to a model provider, and no harness has been pointed at the gateway. G27 needs `openssl` on the test machine and says `skipped` on standard error without it. Cases marked **host** need a node; each says in its own cell how far it has been run.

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
| Reading a request for what it asks the upstream to do | The gateway refuses the server-run tool types and connector fields it knows (G39) and nothing more. It does not find an input given by URL, which the upstream fetches itself, so a member can make a provider or a local model server request an address the workspace's egress rules would refuse. It does not look at fields that change a token's price (`service_tier`). |
| Charging what the provider bills | A budget counts input and output tokens at two prices. A per-call tool fee, a premium tier and the higher price of an Anthropic cache write are not counted; a cache write is charged at the input price, which understates it. |
| A rate limit | A member can send as fast as the in-flight limit allows. `count_tokens` and requests an upstream refuses are free, so a member can use up a shared key's rate limit at the provider. Each refusal writes one log line. |
| A key filter beyond the body | The route's key is searched for in a buffered answer and in each stream line up to `max_line_bytes`. A longer line and the answer headers passed on are not searched. |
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

Consent is recorded in one TOML file named by `consent_file` in the gateway's configuration, kept outside every workspace, owned by root or the gateway's user and not writable by group or others. The operator writes a record on the member's instruction; nothing in Stratum writes it yet. A record names the member, the route, the route's data class and the upstream host, and it matches only while all four equal the configuration: reclassifying a route or pointing it at another host ends the consent without anyone editing the file. The port, scheme and path of the upstream are not part of a consent. A `local` route needs none, including one whose upstream is a façade that itself forwards to the internet: declaring such a route `local` is the operator's statement.

## Egress

The gateway dials each upstream itself and does not go through `stratum-egress-proxy`. The proxy is an allowlist for an untrusted workspace and refuses every address that is not public, so it cannot reach a local model. The gateway's destinations are not chosen by a request: each route has one host and port, written by the operator in a root-owned file, which is the allowlist. The gateway applies the proxy's own address test in both directions (G28).

## Identity and sockets

| # | Expectation | Checked by |
|---|---|---|
| G1 | Each configured member has one socket, `<socket_dir>/<member>/gateway.sock`. It is given its owner and mode before it appears under that name. A stale socket is replaced; a file that is not a socket, or a socket another process still answers on, stops the gateway. | tests |
| G2 | The member of a request is the socket it arrived on. A header, query parameter or body field naming another member changes nothing: the request is authorised, metered and reported as the socket's member. | tests |
| G3 | From the member, the upstream receives the body and the headers `accept` and `anthropic-version`, and nothing else unless the route allows it (G39). A member's `authorization`, `x-api-key`, cookie or any other header is dropped; the key and every other header sent are the route's. Revision 2: the query string and `anthropic-beta` are no longer passed on by default. | tests |
| G4 | A job container gets no gateway socket. The runner mounts a member's directory at `/run/gateway`, read-only, in that member's workspace worker only. Revision 2: read-only (G42 is the host check that a workspace still connects). | tests (runner) |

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
| G12 | A streamed response reaches the member byte for byte. Once its end marker has been read (`data: [DONE]`, OpenAI style; an event of type `message_stop`, Anthropic style) it is metered from the usage in the stream: the last chunk carrying `usage` (OpenAI style; the gateway sets `stream_options.include_usage` unless the route turns that off), or `message_start` and the last `message_delta` (Anthropic style). Revision 2: a count is final only after the end marker. | tests |
| G13 | A response that ends properly and reports no usage is charged an estimate and counted as estimated: input tokens equal to the request's bytes, output tokens equal to the response's bytes received, at most the request's reserved output. A stream that stops before its end marker after some of it arrived, however it stops, is charged the reported input (or the request's bytes) and, as output, the larger of the bytes that arrived (at most the reserved output) and the last count it reported; it is counted as estimated. A count read before the end marker is never the charge by itself. Revision 2: the second and third sentences; before, a stream cut after Anthropic's `message_start` was charged the one output token that event reports. | tests |
| G14 | A budget resets at 00:00 UTC, daily or on the first of the month. After the reset a refused member is admitted again, and the previous period's usage no longer counts. | tests |
| G15 | Usage is kept in a database in `state_dir`. After a stop and a start the member's usage is what it was, and a budget that was exhausted still is. | tests |
| G16 | A request reserves its bytes as input tokens and its `max_tokens` (times `n`) as output tokens until it is settled, and the check in G10 counts reservations. However many requests a member sends at once, used plus reserved never passes a limit when a request is admitted. A member overshoots a limit only by what an upstream reports beyond a reservation, which needs an upstream that ignores `max_tokens` or tokenises to more tokens than bytes, and by no more than G37 allows. Revision 2: the overshoot is bounded. | tests |
| G17 | `GET /stratum/usage` reports the member's own budgets (limit, used, reserved, reset time) and usage by route and model for the current day and month. No parameter selects another member. | tests |
| G18 | A request that was never sent (refused, or the upstream could not be reached) is charged nothing. An upstream answer that is not 2xx, or an upstream that closes without answering, is charged nothing. A request that was sent and has no usable answer is charged its bytes as input (or the reported input) and its whole reserved output, and counted as estimated: no answer in time, the member gone before the answer, a 2xx body that broke, was too large or was compressed, or a stream that stopped before any of it arrived. Revision 2: the reserved output, where revision 1 charged no output. A provider commonly finishes and bills a request whose client has gone, so charging nothing let a member spend the operator's money outside the budget by leaving each request before its answer. | tests |

## Surface and limits

| # | Expectation | Checked by |
|---|---|---|
| G19 | The gateway serves `POST /v1/chat/completions`, `POST /v1/messages`, `POST /v1/messages/count_tokens` (authorised like a message, never metered), `GET /v1/models`, `GET /stratum/usage`, `GET /healthz` and `GET /readyz`. Any other path is 404 and any other method 405. | tests |
| G20 | A request body over `max_request_bytes` is refused 413, by its declared length before any of it is read. A body that is not a JSON object with a `model` string, or that has more than 128 top-level fields, is 400. Only the top level is parsed: the value of a field the gateway does not set is sent as the text it arrived as, and a duplicate key keeps its last value. Revision 2: the field limit and the top-level parse (G38). | tests |
| G21 | A request's `max_tokens` above the route's `max_output_tokens` is refused 400, naming the limit. A request with none is sent with the route's limit written in, so the reservation is one the upstream is asked to keep. | tests |
| G22 | An upstream that does not answer within `response_timeout_secs`, or a stream silent for `stream_idle_secs`, ends in 504 `upstream_timeout` (or the stream is cut). An upstream that cannot be reached is 502 `upstream_unreachable`. | tests |
| G23 | At most `max_in_flight_per_member` requests of one member are in flight; one more is refused 429 `too_many_requests` at once. At most `max_connections_per_member` connections of one member are served; one more is answered 503 and closed as it is accepted, and no other member is affected. A configuration whose members, times that limit, exceed `max_connections` is refused. Revision 2: the per-member limit; before, one member's idle connections could use up every member's. | tests |
| G24 | A route's key appears in no log line, no error, no `Debug` output, no `check` output and no answer to the member. An upstream 401 or 403 is replaced with 502 `upstream_auth_failed`. An upstream body or stream line that contains the key is replaced with 502 `upstream_error` or the stream is cut. An answer that says it is compressed, which the gateway asked it not to be and could neither search nor meter, is replaced with 502 `upstream_error`, and `content-encoding` is not passed on. Revision 2: the last sentence. | tests |
| G25 | No request or response body is logged or stored. The database holds counters only. | tests |
| G26 | `GET /healthz` is 200 while the process serves. `GET /readyz` is 200 only while the usage database is writable and the consent file is readable; otherwise 503 naming which. While the database is not writable every metered request is refused 503 `ledger_unavailable`. | tests |

## Bounds added by the security review

| # | Expectation | Checked by |
|---|---|---|
| G37 | One request is charged at most four times its reserved output as output tokens and at most four times its bytes plus 16,384 as input tokens, whatever the upstream reports; a report above that is charged the cap, logged and counted as estimated. Every counter saturates at the largest integer in memory and in the database. A counter found at start that is a floating-point or negative number is clamped to a whole number and logged, and the gateway starts; one that is not a number stops the start with a message naming the row and column. | tests |
| G38 | A request takes room for its declared length, or for `max_request_bytes` when it declares none, before its body is read, and gives it back when the request has been sent. A member has `max_in_flight_bytes_per_member` of room and the node `max_in_flight_bytes`; a request that does not fit is refused 429 `too_many_requests` at once. Nothing nested in a body is built into a tree. By the code, a body is held about twice at most, so bodies take at most about twice `max_in_flight_bytes` (512 MiB with the defaults); this figure is not measured. | tests, less the figure |
| G39 | Unless the route's operator allows it: no `anthropic-beta` name is passed on (`anthropic_beta` lists those that are); no query string is passed on (`beta=true` alone is, on a route with a non-empty `anthropic_beta`); and a request that defines a tool or connector the upstream would run itself is refused 403 `server_tools_not_allowed` and not sent (`server_tools = true` allows it). A tool type the gateway does not know counts as the upstream's. `count_tokens` is exempt from the tool rule, since it runs nothing. | tests |

## Upstream connections

| # | Expectation | Checked by |
|---|---|---|
| G27 | An `https` upstream is verified against the certificates in `ca_file`, TLS 1.3, by `rustls`. An upstream whose certificate does not chain to that file is refused 502 and receives no request. | tests |
| G28 | A `remote` route connects only to public addresses and a `local` route only to addresses that are not public; a name that resolves to none of the right kind is refused 502. | tests |
| G29 | `http` is accepted only for a `local` route: to a loopback address, or to another private address when the route sets `plaintext_lan = true`. A `remote` route with `http` fails `check`, and so does a route that sets both `plaintext_lan` and `key_file`: a key is never sent across a network in clear. Revision 2: the key rule. The one exception is a switch the tests compile in and the daemon's binary is built without. | tests |

## Configuration

| # | Expectation | Checked by |
|---|---|---|
| G30 | `stratum-gateway check` and `serve` refuse, with a message naming the setting: an unknown key; a member that is not 64 lower-case hex; a duplicate member, route, model or budget name; a grant of an unknown route; a model offered by two routes of one API style; a budget with no limit or a zero limit; a base URL with credentials, a query or a fragment; a key file that is missing, a symlink, readable by group or others, or empty; a `socket_dir` or `state_dir` that is a symlink or writable by group or others; a configuration file or `ca_file` that is writable by group or others or owned by neither root nor the gateway's user; limits that do not fit each other (G23, G38); `anthropic_beta` on a route that is not Anthropic style. The configuration, each key file, the consent file and `ca_file` are opened once and checked through the open descriptor, so what is checked is what is read, and a pipe at a key file's path is refused without waiting on it. `check` prints each member's socket and routes and never a key. Revision 2: from "a configuration file" on. | tests |

## Wiring

| # | Expectation | Checked by |
|---|---|---|
| G31 | The runner's `--workspace-gateway-dir` mounts `<dir>/<owner>` at `/run/gateway`, read-only, in that owner's workspace worker; without the flag a worker is created exactly as before. Revision 2: read-only. | tests (runner) |
| G32 | `deploy/tenant-compose.defaults.yml` passes the flag from `STRATUM_WORKSPACE_GATEWAY_DIR`, off when unset, and gives the runner no mount for it. | tests (e2e compose) |
| G33 | In a workspace, `stratum-ws-bridge gateway` listens on `127.0.0.1:8119` and forwards to `/run/gateway/gateway.sock`; the attach script starts it when the socket is mounted and sets `STRATUM_MODEL_GATEWAY`. | host: passed at alpha.17, [record](../evidence/step-4c/alpha17-host-run.md) |
| G34 | Under systemd with `socket_owner` set to the tenant-mapped user, a workspace connects to its own socket and no workspace can open another member's directory. | host: passed at alpha.17, [record](../evidence/step-4c/alpha17-host-run.md) |
| G35 | A harness in a workspace completes a turn through the gateway against a real upstream, streamed, and the member's usage shows the upstream's reported tokens. | host: passed with limits at alpha.20 against a self-hosted model on a private network the node was allowed to reach (plaintext HTTP), with `opencode` as the harness: the meter grew and nothing was estimated, but only the direct stream was compared exactly with the upstream's reported tokens, not the harness turn ([record](../evidence/step-4f/alpha20-host-run.md#alpha20-acceptance)); alpha.17 had a stub upstream and no harness ([record](../evidence/step-4c/alpha17-host-run.md)) |
| G36 | The gateway is stopped while requests are in flight and started again; usage settled before the stop is intact. | host: passed against a stub upstream at alpha.17, [record](../evidence/step-4c/alpha17-host-run.md) |
| G40 | Under `deploy/host/stratum-gateway.service` as shipped (root, `CAP_CHOWN` alone): the gateway starts with `socket_owner` set; a second start while the first serves is refused as "already served" and does not remove the live sockets; the usage directory's mode is what the operator intends. The first host run (alpha.17) found the second start taking the sockets over, because root without `CAP_DAC_OVERRIDE` cannot connect to another user's 0600 socket and the old probe read that as "stale". Single-instance exclusion no longer connects to anything: non-blocking `flock`s on `<socket_dir>/.gateway.lock` (guards the sockets) and `<state_dir>/gateway.lock` (guards the database) are taken, in that order, before the database or any socket is touched and held for the process's life; a held lock refuses the start, a free one makes every socket found stale. **tests** (`g40_*`: second start refused, first's sockets the same inodes and answering; a socket that cannot be connected to is not stale while the lock is held (skipped as root); two configurations sharing a `socket_dir` with different `state_dir`s are refused with the first's sockets intact; sockets left by an earlier run are replaced, and a gateway process killed with SIGKILL leaves stale sockets that the next start replaces; a lock file open to group or others is refused; a symlinked lock file is refused); the host half (`socket_owner` under `CAP_CHOWN` alone) was run once on one rootless host at alpha.18 and **passed** (a second start exited 1 as already served, both sockets intact and answering; the lock files and sockets were mode 0600; [record](../evidence/step-4f/alpha18-host-run.md)). The usage directory's mode was **observed, not judged**: the socket and state directories were root-owned at 0755, as the unit's `StateDirectoryMode` sets, and whether that is what an operator intends is not decided by the run. The alpha.17 host run found the fault ([record](../evidence/step-4c/alpha17-host-run.md)); the fix is in PR #15, after the tag. |
| G41 | A workspace whose member is not in the gateway's configuration (no directory to mount) is created, or refused with a message that says why. **Refused, not created** (the runner cannot see the host directory, G32, so it learns of the gap from the daemon's refusal of the create, 400 "bind source path does not exist", matched against the worker's own mount sources and never passed on). A worker made without the mount would differ from the spec every later ensure computes and be replaced on each attach, and would never gain the mount. 409 `mount_source_missing` with `field` `workspace_gateway_dir` (or `workspace_memory_dir`, or `mount`); the runner logs the setting and host path at warn; the member is told the node's model gateway has no socket directory for them and to ask the operator (409 `workspace_unavailable`). Known limits: a member *removed* from the gateway's configuration keeps their (empty) directory, so the worker is created with a mount that holds no socket and G41 does not fire for them; the same message appears if the gateway has never started; a running worker keeps its bind to the old directory until it is replaced. **tests** (`g41_* in runner and controller; the daemon wording is unrun against a live daemon) and the daemon's real answer was seen once on one rootless host at alpha.18 (**passed**: the refusal wording matched; [record](../evidence/step-4f/alpha18-host-run.md)); the client appended a generic workspace-slot hint that contradicts the message, not addressed here. At alpha.17 the runner refused with no reason ([record](../evidence/step-4c/alpha17-host-run.md)); the fix is in PR #15, after the tag. |
| G42 | A workspace connects to `/run/gateway/gateway.sock` through the read-only mount of G4, and cannot create, remove or rename anything in `/run/gateway`. | host: passed at alpha.17, [record](../evidence/step-4c/alpha17-host-run.md) |
