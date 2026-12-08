# stratum-gateway

The host daemon that holds a node's model API keys and gives each member a Unix socket with authorised routes and budgets, and its binary, `stratum-gateway`. Not published (`publish = false`). The design documents call it `stratum-model-gateway`; the crate has the shorter name.

**Built and tested against stand-in upstreams in the test process. Not run on a host: no request has gone to a model provider, no harness has been pointed at it, and it has not run under systemd.** The [contract](../expectations/step-4c-gateway.md) lists what is tested (G1 to G32) and what needs a node (G33 to G36).

## What it is for

A workspace container has no network interface. A harness in it reaches a model in one of two ways (decision D09):

- a **direct subscription route**: the harness calls its vendor under the member's own login, through the egress allowlist. Stratum holds no credential and meters nothing.
- a **gateway route**: the harness calls this daemon over a socket. The daemon holds the key, decides whether this member may use this route, checks the member's budgets, and meters what the upstream reports.

The gateway is for API-key providers and for models on the operator's own machines. Any upstream that speaks the OpenAI chat completions API or the Anthropic messages API can be a route, including a façade in front of a model that is swapped behind it.

## What a request goes through

1. **Who.** The member is the socket the request arrived on: `<socket_dir>/<member>/gateway.sock`, one per configured member. Nothing in the request is read for identity.
2. **Which route.** The request's `model` must be offered by a route of the endpoint's API style that the operator granted this member. An unknown model, a model on a route not granted, and a model of the other API style get the same `404 model_not_found`.
3. **Consent.** A `remote` route needs a record in the consent file naming this member, the route, the route's data class and the upstream's host.
4. **Budget.** Every budget of the member that covers the route is checked and the request's worst case reserved, in one step.
5. **Upstream.** The gateway connects to the route's one host and port, sends the body with the route's key, and forwards the answer, whole or streamed.
6. **Metering.** The usage the upstream reports replaces the reservation. Without a report the request is charged an estimate.

## Commands

| Command | Flags | What it does |
|---|---|---|
| `stratum-gateway serve` | `--config <path>` (default `/etc/stratum/gateway.toml`) | Validates the configuration, loads the certificate authorities, reads the consent file, opens the usage database and binds every member's socket. Serves until SIGTERM or SIGINT, then ends requests in hand (each is settled from what is known of it), writes the database and removes the sockets. |
| `stratum-gateway check` | `--config <path>` | Validates the same things without binding a socket or opening the database, and prints each member's socket, routes (with whether each remote route has a recorded consent) and budgets. Never prints a key. Exits non-zero with the setting at fault. |

The library exposes `Config` (`load`, `parse`, `members`, `routes`, `socket_dir`, `socket_path`, `database_path`, `consent_file`), `ConfigError`, `Limits`, `Api`, `Locality`, `Period`, `Member`, `Route`, `Gateway` (`start`, `socket_paths`, `shutdown`), `describe`, `StartError`, `SocketError`, `LedgerError`, `TlsError` and `Clock`.

## Endpoints

On each member's socket, HTTP/1.1, one request per connection.

| Endpoint | What it does |
|---|---|
| `POST /v1/chat/completions` | Forwarded to an `openai` route as `<base_url>/chat/completions`. Budgeted and metered. |
| `POST /v1/messages` | Forwarded to an `anthropic` route as `<base_url>/v1/messages`. Budgeted and metered. |
| `POST /v1/messages/count_tokens` | Forwarded to an `anthropic` route. Authorised like a message (route and consent); never budgeted or metered. |
| `GET /v1/models` | The models this member can use now: granted, and consented where remote. Answered from the configuration. Each entry carries `id`, `owned_by` (the route), `api` and `locality`. |
| `GET /stratum/usage` | This member's budgets (limit, used, reserved, reset time) and usage by route and model for the current UTC day and month. |
| `GET /healthz` | `{"ok": true}` while the process serves. |
| `GET /readyz` | `{"ready", "ledger", "consent"}`: 200 while the usage database is writable and the consent file readable, otherwise 503. |

Anything else is 404; a known path with the wrong method is 405. There are no embeddings, responses, batches or files endpoints.

A refusal has one shape, which clients of both API styles read: `{"type": "error", "error": {"type": <code>, "code": <code>, "message": …}, "stratum": {…}}`.

| Code | Status | When |
|---|---|---|
| `model_not_found` | 404 | No route granted to this member offers that model on this endpoint. |
| `consent_required` | 403 | The route is remote and no consent matches. `stratum` names the route and its data class. |
| `consent_unavailable` | 503 | The consent file is missing, unreadable or invalid, or none is configured. |
| `budget_exhausted` | 429 | A budget has no room. `stratum` holds `budget`, `period`, `limit_kind`, `limit`, `used`, `reserved`, `requested`, `resets_at`. Headers: `Retry-After` (seconds to the reset) and `x-should-retry: false`. |
| `too_many_requests` | 429 | The member already has `max_in_flight_per_member` requests in flight. `Retry-After: 1`. |
| `ledger_unavailable` | 503 | Usage cannot be written, so nothing is sent. |
| `request_too_large` | 413 | The body is over `max_request_bytes`. |
| `invalid_request` | 400 | The body is not a JSON object naming a model, or its output limit is above the route's. |
| `upstream_unreachable` | 502 | The upstream did not resolve, resolved to no address of the route's kind, refused the connection or failed TLS. Nothing was sent. |
| `upstream_auth_failed` | 502 | The upstream answered 401 or 403. Its body is not passed on. |
| `upstream_timeout` | 504 | The upstream did not begin to answer, or stopped. |
| `upstream_error` | 502 | The upstream closed without answering, answered too much, or answered with the route's key in the body. |

Any other upstream answer, including its own 4xx and 5xx, is passed on with its status and body.

## What reaches the upstream

From the member: the body, the query string, and the headers `accept`, `anthropic-version` and `anthropic-beta`. Everything else comes from the route: `host`, the key (`authorization: Bearer …` for `openai`, `x-api-key` for `anthropic`, or as `auth` says), `content-type: application/json`, `accept-encoding: identity` and a `user-agent`. A member's `authorization`, `x-api-key`, cookies and any other header are dropped.

The body is parsed and written again, so its key order is not kept. Three changes are made to it:

- `model` becomes the route's `upstream` name for that model.
- If the request sets no output limit, the route's `max_output_tokens` is written into `max_tokens` (or `max_completion_tokens` if the route's `max_tokens_field` says so). A request asking for more than the route's limit is refused, not lowered.
- On a streamed `openai` request, `stream_options.include_usage` is set to `true`, so the stream ends with the usage. `stream_usage = false` on a route turns this off for an upstream that rejects the field; its streams are then charged the estimate.

## Budgets and metering

A budget belongs to one member, has a name, a period (`day` or `month`, UTC calendar), a limit in `tokens`, in `cost_micros`, or both, and optionally a list of `routes` it covers. Tokens are input plus output. Cost is tokens at the model's `input_price` and `output_price`, which are millionths of the operator's unit of account for a million tokens, rounded up per request.

**Reservation.** Before a request is sent it reserves its own size in bytes as input tokens and its output limit (times `n`) as output tokens. The check counts what is used in the period plus every reservation in flight, under one lock, so however many requests arrive at once, used plus reserved never passes a limit. A member can therefore pass a limit only by what an upstream reports beyond a reservation, which needs an upstream that ignores the output limit or tokenises to more tokens than bytes. The reservation is deliberately high: a request whose reservation does not fit is refused even if its real cost would have.

**Settlement.** One of:

| What happened | Charged |
|---|---|
| Refused by the gateway, or the upstream could not be reached | Nothing |
| The upstream answered with a status that is not 2xx, or closed without answering | Nothing |
| A 2xx answer reporting usage | What it reports. Anthropic cache-creation and cache-read tokens count as input at the input price, which overstates a cache read. |
| A 2xx answer or stream with no usage, a stream cut short, a member who went away mid-stream | The estimate: the request's bytes as input tokens (or the reported input, if the stream got that far), and the answer's bytes received, at most the reservation, as output tokens. Counted under `estimated_requests`. |
| Sent, and no answer began within `response_timeout_secs` | The estimate, with no output. |

**Durability.** Usage is kept per member, UTC day, route and model in `<state_dir>/usage.sqlite` (`SQLite`, write-ahead log, synchronous). Every settled request is written and synced by a writer thread; a restart reads the counters back, so an exhausted budget stays exhausted. Rows older than 400 days are removed at start. The database holds names and counters only. If a write fails, `/readyz` turns 503 and every metered request is refused until a write succeeds; nothing settled in the meantime is dropped while the process lives.

A request in flight when the process is killed (not stopped) is never settled, so it is not counted: at most `max_in_flight_per_member` requests a member. A stop by SIGTERM settles requests in hand first.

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
- **TLS.** `https` is TLS 1.3 by `rustls` with the `aws-lc-rs` provider, verified against the certificates in `ca_file` (default `/etc/ssl/certs/ca-certificates.crt`), HTTP/1.1. There is no option to skip verification.
- **Plain HTTP.** Accepted only for a `local` route: to this machine, or to another private address when the route sets `plaintext_lan = true`. A `remote` route over `http` fails `check`. The tests reach a stand-in "remote" upstream on loopback through `Config::parse_for_tests`, which exists only when the crate is built with its `test-util` feature; `cargo test` enables it through a dev-dependency and the daemon's binary is built without it, so no configuration file can ask for it.
- **Egress.** The gateway does not dial through `stratum-egress-proxy`. That proxy is the allowlist for an untrusted workspace and refuses every address that is not public, so it could not reach a local model. Here the allowlist is the configuration itself: the hosts the operator wrote in a root-owned file.
- **One connection per request**, closed afterwards. No pool.

## Configuration

One TOML file, host-only. Every table refuses unknown keys. The example is `deploy/examples/gateway.example.toml`; a test parses it.

| Key | Meaning |
|---|---|
| `socket_dir` | Absolute path, at most 29 bytes (a socket path is at most 107 and the member's key takes 64). A real directory owned by root or the gateway's user, not writable by group or others. Created 0755 if absent, as is each member's directory in it. |
| `socket_owner` | Optional uid given each socket, so only that user and root can connect. Needs root or `CAP_CHOWN` unless it is the daemon's own. |
| `socket_mode` | Octal, default `600`. |
| `state_dir` | Absolute path, same rules as `socket_dir`. Created 0700 if absent. Holds `usage.sqlite`, mode 0600. |
| `ca_file` | Absolute path to PEM certificates. Read only if a route uses `https`. |
| `consent_file` | Optional absolute path. Without it no remote route is usable. |
| `[limits]` | `max_request_bytes` (16 MiB), `max_response_bytes` (16 MiB, a buffered answer), `max_stream_bytes` (64 MiB), `max_line_bytes` (1 MiB, the longest stream line read for usage), `header_timeout_secs` (10), `body_timeout_secs` (60), `connect_timeout_secs` (15), `response_timeout_secs` (300), `stream_idle_secs` (120), `request_timeout_secs` (1800), `max_connections` (256), `max_in_flight_per_member` (8). None may be zero. |
| `[[route]]` `name` | `[a-z0-9][a-z0-9-]{0,62}`, unique. |
| `base_url` | `https://host[:port][/prefix]` or `http://…` under the plaintext rule. `openai`: requests go to `<base_url>/chat/completions`, so the prefix usually ends in `/v1`. `anthropic`: `<base_url>/v1/messages`. |
| `api` | `openai` or `anthropic`. |
| `locality` | `local` or `remote`. |
| `data_class` | A label, `[a-z0-9][a-z0-9-]{0,62}`. |
| `models` | A list of names, or tables `{ name, upstream, input_price, output_price }`. A name is 1 to 128 visible ASCII characters and is unique among all routes of one API style, because a request names only the model. |
| `key_file` | Optional absolute path to a file holding one key: regular, not a symlink, owned by root or the gateway's user, no group or other bits, at most 4 KiB. Read at start; a new key needs a restart. |
| `auth` | `bearer` or `x-api-key`. Default by `api`. |
| `plaintext_lan` | `true` accepts plain HTTP from a local route to a private address that is not this machine. |
| `input_price`, `output_price` | The route's default prices; 0 if unset. |
| `max_output_tokens` | The most output a request may ask for, and what is written in when it asks for none. Default 32768. |
| `max_tokens_field` | `max_tokens` (default) or `max_completion_tokens`, for `openai` routes. |
| `stream_usage` | Default `true`; see above. |
| `[[member]]` `id` | 64 lower-case hex: the member's public key, as the runner names a workspace's owner. Unique. |
| `routes` | The routes granted to the member. |
| `[[member.budget]]` | `name`, `period` (`day` or `month`), `tokens` and/or `cost_micros` (each above zero), optional `routes` (granted ones). A member with no budget is unlimited. |

## Wiring into a workspace

- **Runner.** `--workspace-gateway-dir <host dir>` (`STRATUM_WORKSPACE_GATEWAY_DIR` in `deploy/tenant-compose.defaults.yml`) is the gateway's `socket_dir`. The runner mounts `<dir>/<owner>` at `/run/gateway` in that owner's workspace worker and nowhere else. The runner itself gets no mount: it only names the path to the tenant daemon. **A job gets no gateway socket**, so a job can spend nothing.
- **Bridge.** `stratum-ws-bridge gateway` listens on `127.0.0.1:8119` inside the workspace and forwards to `/run/gateway/gateway.sock`. The attach script starts it when the socket is there and sets `STRATUM_MODEL_GATEWAY=http://127.0.0.1:8119` in every pane.
- **Harnesses.** Nothing points a harness at the gateway by default, because doing so takes the harness off its direct subscription route. `deploy/examples/profile.gateway.example.toml` holds two features an operator can add to a profile: an OpenAI-compatible provider for OpenCode, and `ANTHROPIC_BASE_URL` for Claude Code. They pass `stratum-skills profile check`; no harness has been run with them.
- **Host.** `deploy/host/stratum-gateway.service` runs the daemon as root with `CAP_CHOWN` alone, like the hub.

Isolation between members on the host is the mount: every workspace runs as the same mapped user, so the socket's owner does not tell members apart. A workspace has only its own member's directory.

## Limits of this build

- Consent is an operator-written file, not a client-signed grant.
- There is no per-job budget and no gateway access for jobs.
- The configuration is read once; a changed route, grant, budget or key needs a restart. The consent file alone is live.
- One upstream connection per request; no keep-alive to the upstream or the member.
- A stream line longer than `max_line_bytes` is forwarded without being read for usage or checked for the key.
- A reasoning level is passed through uninterpreted (design note T14 asks the gateway to report or refuse one; it does neither).
- Prices are per route and model, input and output only; a cache read is charged as input.
- Nothing has been measured: no throughput, latency or memory figures exist.

## Tests

`cargo test -p stratum-gateway`: unit tests beside the code (configuration parsing, the consent file, period arithmetic, the ledger against a real `SQLite` file, the stream line reader, request shaping, the address rules), and three integration suites against the real daemon in a scratch directory with a stand-in upstream in the test process (`tests/gateway.rs`, `tests/config.rs`, `tests/tls.rs`). The TLS suite makes its certificates with `openssl` and says `skipped` on standard error without it.
