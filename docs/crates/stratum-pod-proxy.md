# stratum-pod-proxy

The proxy between job containers and the gate, and its binary, `stratum-pod-proxy`. Unpublished (`publish = false`): it is built from this repository into the `pod-proxy` image and runs as the `proxy` service of the node's Compose project.

Step 3b-2 shipped in alpha.4. The [two-daemon trial](../evidence/step-3/step-3b2-host-trial.md) records the host checks.

Diagrams: [NODE-07, the pod proxy](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/node-07-pod-proxy.md) · [NODE-09, the proxy view](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/node-09-work-engine.md) · [Step 3b-2 end to end](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-07-step3b2-system.md) · [the Step 3b-2 deployment](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/deploy-02-step3b2-deployment.md)

## What it is for

A job holds a one-time lease secret and no key. The proxy gives each current lease its own Unix socket, `<lease>/pod.sock`, in a directory only that job's container mounts. A request on it is checked against the lease, the secret and the member's grant, signed with the installation's application key through the signer's application socket, and forwarded once to the gate's proxy listener, which checks it again as it checks anyone. A job's result goes the same way to the controller.

The proxy holds nothing durable. What it may serve is a lease view it renews by long poll on the controller's `proxy.sock`: each lease's state, the SHA-256 of its secret (never the secret), its key, owner, deadline, body limit and granted containers.

## Command

| Command | Flags | What it does |
|---|---|---|
| `stratum-pod-proxy` | `--controller-socket <path>` (default `/run/proxy/proxy.sock`); `--signer-socket <path>` (default `/run/signer-app/signer-app.sock`); `--gate <host:port>` (default `gate-proxy-listener:7462`, resolved at each connection); `--lease-dir <dir>` (default `/run/leases`) | Checks that the lease directory is a directory, draws a boot identifier and starts polling. It binds a lease socket only when a view lists the lease. Serves until SIGTERM or SIGINT; lease directories are left for the next process. |

Clocks, timeouts and limits are constants, not flags. The library exposes `start`, `ProxyOptions` (with `with_clock`, `with_limits`, `with_timeouts` for tests), `ProxyHandle` (`boot`, `pod_auth_refused`, `lease_socket`, `bound_leases`, `shutdown`), `ProxyTimeouts`, `ProxyLimits`, `StartError` and the default socket and timing constants.

## What a job's request passes, in order

1. A strict HTTP/1.1 head within 10 s (the gate's grammar, from `stratum_gate::wire`), else 400.
2. The socket's lease in a current view: no view or a run-out view lease is 503 `lease_expired`; a lease no longer listed is 403 `lease_revoked`.
3. `Authorization: Bearer <secret>`: 64 lower-case hex whose SHA-256 equals this lease's hash, compared in constant time, else 401.
4. No query string, else 400.
5. `/_lease/v1/exchange` goes to the exchange route (POST only, else 405; a declared length over 32 KiB is 413); `/_lease/v1/result` to the result route (`POST`, else 404); a path under `/_lease/v1/secrets/` to the secrets route; a path under `/pods/` to the pod route; anything else is 404.
6. Pod route: the lease `started` (a `claimed` lease is 503 `lease_starting` with `Retry-After: 2`; any other state is 403 `lease_revoked`) and before its deadline (403 `lease_revoked`); method `GET`, `HEAD`, `PUT` or `DELETE` (405); the owner's own pod, not an ACL, inside a granted container (403 `outside_grant`); a method that container declares (405); a declared length within the lease's `max_body_bytes` (413).
7. Tokens: 10 a second, burst 20, per application key, and 20 a second, burst 20, for all keys, all or nothing (429 with `Retry-After`).
8. A reservation: 2 in flight per lease, 16 in all, 128 MiB of bodies (503 `busy`, `Retry-After: 1`).
9. The body in full, 10 s stall, 60 s whole (408).
10. The lease again on the view held now: same secret hash, still started (503 `lease_starting` while `claimed`), still in time (403 `lease_revoked`).
11. Signing through the signer: `key_disabled` 403, `no_window` 503 `lease_starting`, `outside_pod` 403, anything else 502.
12. One exchange with the gate, 60 s, no retry (504 on timeout, 502 otherwise). A 401 with the pod server's `Nostr realm="Solid"` challenge and an empty body is counted and answered 503 `pod_auth_refused`.
13. The answer relayed with `Content-Type`, `Content-Length`, `ETag` and `Retry-After` only, and the connection closed.

The result route needs the lease (claimed, started or ended) and the secret, a `Content-Length` of at most 64 KiB, a reservation, a token from the lease's own result bucket (`RESULT_BURST`, 5, refilled one every `RESULT_REFILL_SECS`, 10 s; 429 `rate_limited` with `Retry-After`) and the body; a resource name over 1,024 bytes is 400. It adds the lease from the socket and posts the report unsigned to the controller, relaying its answer. A final answer (200, or 409 for a started or ended lease) of at most `MAX_CACHED_ANSWER_BYTES` (4,096) is remembered per lease and body hash, up to `MAX_CACHED_RESULTS_PER_LEASE` (4) answers, so a job that sends the same result again is answered by the proxy without reaching the controller.

The exchange route is the sidecar's reverse call over its lease socket: the job cannot name a lease, a member, a route, headers or a target. It needs `POST` (405), a `Content-Length` (400) of at most `MAX_EXCHANGE_BYTES`, 32 KiB (413), a reservation (503 `busy`), the lease `started` and in time (as on the pod route), a token from the application key's bucket (429) and a body that parses as an `Exchange` (400). The lease is checked again, and the proxy then posts a `WorkerExchange` (the socket's lease and the job's exchange) to the controller's `POST /internal/v1/exchange`. A controller answer of 403, 404 or 409 is 403 `lease_revoked`, any other failure 502; a 200 of at most 32 KiB is checked against the lease once more and written to the job as `application/json`: the next invocation for the sidecar, if any.

## Invariants it holds

- **A view lease, never more.** The view lease runs 300 s from the moment the poll was sent, on a monotonic clock; an answer past the 45 s deadline, or an older revision in the same epoch, renews nothing. With no current view every job request is 503 `lease_expired`.
- **The socket before the report.** The next poll reports a revision as applied only once every lease it lists has its socket, which is how the controller learns that the proxy holds a lease.
- **Directories and sockets moded after creation.** `<lease>/` is 0750 and `pod.sock` 0660, set with `chmod` after `mkdir` and `bind`; the umask is not trusted. A lease directory is removed, socket then `rmdir`, never recursively, once the lease leaves the view; at start, only canonical lease directories absent from the first answer are removed.
- **A secret is compared only with its own lease's hash.** The lease is the socket's; the job's own `Authorization` is never forwarded, logged or formatted.
- **Nothing is signed before the body is in and the lease checked twice.** The signer signs `<canonical origin><path>`, with a payload hash for `PUT` only.
- **Refusals are fixed text.** Nothing from a request appears in an answer.

## What it deliberately does not do

- It does not listen on any network; it reaches only the controller's socket, the signer's application socket and the gate's proxy listener.
- It does not hold or see a key, and holds no secret, only hashes.
- It does not retry an upstream request.
- It does not compute the body limit: the controller sends `max_body_bytes` already reduced to the node's pod body limit.

## Known limits

- Tokens are taken before the reservation, so a request then refused `busy` has spent them.
- A passed lease deadline is answered 403 `lease_revoked`, while the shared error code's documentation describes it under `lease_expired`.
- The signer's `no_window` becomes a retryable 503 `lease_starting`, where the contract lists `no_window` as 403. A lease the view still shows as `claimed` is answered the same way, before any signing.
- The result route does not compare the secret hash a second time after the body, as the pod route does.
- The start-up sweep is spent on the first applied answer even if a bind in it failed.
- It reports nothing of the signer's or the gate's reachability.

## Step 4f additions: secrets (slice 2)

`GET /_lease/v1/secrets/<name>` on a lease socket: 405 for another method; 503 `lease_starting` for a `claimed` lease and 403 `lease_revoked` for an `ended` one; 404 for a name the lease's view does not list; then the controller is asked (`POST /internal/v1/secrets/release`: it re-checks and writes `secret.released`; 409 is `lease_revoked`) and **only then** the signer's `POST /v1/secret`, which refuses once per lease and name (409 `secret_released`) and for a closed window or disabled key. The value is written with `Content-Type: application/octet-stream` and `Cache-Control: no-store`, and the proxy's buffers are cleared (`zeroize`, one more dependency of this crate already in the workspace). The proxy still holds no secret between requests and decides nothing about one.
