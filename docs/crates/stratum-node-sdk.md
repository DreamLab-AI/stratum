# stratum-node-sdk

The library a job links to talk to its lease socket. Unpublished (`publish = false`) at this step: it is built from this repository into job images such as `stratum-report`.

Step 3b-2 shipped in alpha.4. The [two-daemon trial](../evidence/step-3/step-3b2-host-trial.md) records the host checks.

Diagrams: [NODE-08, the job library and the report](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/node-08-sdk-report.md) · [Step 3b-2 end to end](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-07-step3b2-system.md)

## What it is for

A job runs in a container with no network and two sockets: `/run/stratum/pod.sock`, the proxy's door for its lease, and, for an application with approved egress, the egress socket (`/run/stratum-egress/egress.sock`), through which `LeaseClient::egress_connect` opens a byte-stream tunnel to a named host and port. The library reads the job's fixed environment, speaks HTTP/1.1 to that socket with the lease secret as a bearer token, applies the contract's retry table, and submits the job's result. It links neither the signer, the store nor `age`: the job holds no key and signs nothing.

## Public surface

- **`env`.** `JobEnvironment::from_process` (or `from_lookup` with an injected lookup) reads `STRATUM_LEASE_SECRET`, `STRATUM_LEASE_DEADLINE`, `STRATUM_POD`, `STRATUM_INSTALLATION`, `STRATUM_PERIOD` and, for a scheduled installation only, `STRATUM_PERIOD_START` and `STRATUM_PERIOD_END`. `STRATUM_POD` must be exactly a pod root, `/pods/<owner hex>/`, and the owner is taken from it. Decimals have no sign, leading zero or spaces; the two bounds come together or not at all, start before end. `EnvError` names the variable and the problem (`Missing`, `Malformed`, `BoundsOutOfOrder`), never the value. Accessors: `secret`, `deadline`, `pod`, `owner`, `installation`, `period`, `period_bounds`; `with_secret` copies the environment with another secret.
- **`http`.** `Method` (`Get`, `Head`, `Put`, `Delete`, and `Post` for the result and exchange routes), `Request` (origin-form, visible ASCII target; `if_none_match_any`, `if_match`, `json`, `body_with_type`), `Response` (`status`, `header`, `body`, `error_code`, `retry_after` in whole seconds), `BadRequest`, `MAX_BODY_BYTES` (16 MiB).
- **`client`.** `LeaseClient` (`new`, `with_clock`, `with_timeout`, `environment`, `socket`, `clock`, `with_egress_socket`, `egress_connect`, `send_once`, `send`, `secret`, `report`, `exchange`), `classify` and `Verdict`, `JobError` (`Refused`, `NotGranted`, `InsufficientStorage`, `GaveUp`, `Unexpected`, `Protocol`), `socket_in`, and the constants `DEFAULT_LEASE_DIR` (`/run/stratum`), `BACKOFF` (2, 4, 8, 16, 30 s), `CUT_OFF` (60 s), `DEFAULT_EXCHANGE_TIMEOUT` (120 s), `RETRIED_503_CODES`.
- **`clock`.** `Clock`, `SystemClock`, `ManualClock`.
- **`egress`.** `connect` (the tunnel `LeaseClient::egress_connect` opens: a `CONNECT` to a plain host name or IP literal and a non-zero port over the egress socket) and `EgressError` (`Io`, `BadDestination`, `Refused { status, reason }`, with 403 for a destination the lease may not reach or an address that is not public, 429 for a limit and 502 for an unreachable destination, and `Malformed`).

There is no typed get, put or delete: a job builds a `Request` and calls `send`. The typed calls are `report` (the result, under the retry table), `secret` (one secret for this lease; 404 for an undeclared or unset name, 409 for one already given) and `exchange` (a sidecar's poll on `/_lease/v1/exchange`; an exchange carrying a reply is sent once with `send_once`, never retried).

## Invariants it holds

- **One request per connection, one signature per request.** Every attempt is a new request on a new connection, so the proxy signs each afresh.
- **The retry table.** 502, 504 and 429 are retried, as is a 503 to a `HEAD` or a 503 with one of `gate_unavailable`, `busy`, `lease_starting`, `lease_expired`, `pod_unavailable`, `pod_auth_refused`, and a connection that gives no answer. An empty-body 403 is `NotGranted`; 401 or any other 403 is `Refused`; 507 is `InsufficientStorage`; everything else goes back to the caller.
- **Retries stop before the deadline.** The delay is the table's step, the last repeating, or a longer `Retry-After`; no retry starts if it would pass the lease deadline minus 60 s, measured on the job's own clock.
- **Bounded answers.** One deadline from connect to last byte; a head of at most 16 KiB, HTTP/1.1, a three-digit status; exactly one framing; a body of at most 16 MiB however framed.
- **The secret stays in zeroised memory** while the request head is built, and is redacted in debug output.

## What it deliberately does not do

- It does not make a resend safe: it resends the caller's request unchanged, so idempotency is the caller's (the report uses `If-None-Match: *`).
- It does not percent-encode targets; the caller passes an encoded path.
- It enforces no request-body limit of its own; the proxy refuses an oversized body with 413.

## Known limits

- The number of retries has no cap but the cut-off, so a lease with a long timeout can retry for most of it.
- The proxy's own 400, 408 and 413 go back to the caller, and the contract does not say what a job should do with them.

## Step 4f additions: secrets (slice 2)

`LeaseClient::secret(name)` asks `GET /_lease/v1/secrets/<name>` under the retry table and returns the value in a buffer that is cleared when dropped. It is given once per lease and name (a second ask is 409 `secret_released`), so a job keeps it; it is the job's own memory from there on, and the application writes it nowhere, puts it in no result and no log. 404 is a name the manifest does not declare or no value set. The HTTP buffer inside the exchange is not cleared.
