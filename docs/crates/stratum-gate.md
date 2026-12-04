# stratum-gate

The request filter in front of the pod server, and its binary, `stratum-gate`. Unpublished (`publish = false`): it is built from this repository and shipped in the node's container image, never installed from crates.io.

Diagrams: [the gate request filter](../diagrams/node/04-gate.md) · [the step 2 system](../diagrams/flows/03-step2-system.md)

## What it is for

The gate is the only listener a remote caller reaches on a node that has members. It treats every byte arriving on its listener as hostile, whether or not it carries a valid signature. It holds no key, no database and no state volume: only an in-memory copy of the member directory, a replay cache and a random boot identifier that changes at every start.

It is trusted for three things only: the membership check, confining callers to pod and admission routes, and filtering headers. The pod server verifies every signature and access rule again. It is a separate binary so that a controller restart does not interrupt pod traffic.

It speaks to two upstreams. Pod requests go over plain HTTP to the pod server's `host:port`. Admission requests go over a Unix socket (`tenant.sock`) to the controller, which authenticates them itself. A third socket (`gate.sock`) carries the member directory from the controller to the gate.

## Command

| Command | Flags | What it does |
|---|---|---|
| `stratum-gate` | `--upstream <host:port>` (required); `--run-dir <dir>` (required); `--listen <addr>` (default port 7461 on the host's loopback address); `--bind-private-network`; `--body-budget-bytes <n>` (default 512 MiB) | Binds the listener, starts the directory client and serves until Ctrl-C or SIGTERM. Requests already accepted run to completion, so an upstream write in flight is not abandoned. |

`--listen` must be a loopback address unless `--bind-private-network` is given. That flag exists for containers, where a published port reaches the container's own interface; it states that the network namespace is private and the port is published on the host's loopback address only. It relaxes nothing else: `Host` must still be the canonical authority. `--run-dir` holds the controller's `gate.sock` and `tenant.sock`.

The request log, one JSON line per request, goes to standard output. Operational messages go to standard error. Exit status is 0 on a clean stop, 1 when the gate refuses to start or fails, and 2 for a usage error.

## What a request passes

A request is read under a strict HTTP/1.1 grammar and refused with 400 if it breaks it. For a pod route the decisions then run in this order, each refusal ending the connection:

1. Path outside the allow-list (404) or of the wrong shape (400).
2. A directory must be held (503), then `Host` must be the canonical authority (421) and any `Origin` the canonical origin (403).
3. The directory's lease must be current (503).
4. Method must be `GET`, `HEAD`, `PUT` or `DELETE`, and not `DELETE` of a root ACL (405).
5. `Authorization` must be present and a well-formed signed event (401 with `WWW-Authenticate: Nostr`).
6. The claimed author must be an active member, or a provisioned member addressing their own pod (403). No signature is checked for a key that is not in the directory.
7. The signature, event ID, kind, tags, URL, method and time must verify (401).
8. The owner in the path must be an active member, or the requester (404).
9. A declared body over the directory's limit or the whole body budget is 413, decided from `Content-Length` with nothing read, so an unsigned or non-member caller gets 401 or 403 first. The body's length is reserved from the body budget (503 with `Retry-After`) and the whole body is read (408 on a stall or a late finish). Then, by the clock read again, the lease is tested once more (503); a write, under the same lock, takes a permit unless writes are paused (503) or the pod volume is low (507).
10. By a clock read immediately before it, the event is reserved in the replay cache: refused if dated before the gate's start during its first 60 seconds, if it has left the 60-second signing window while its body arrived, or if it was used before (401), and 503 if the cache is full.
11. The request is built from the parsed parts, with a fixed list of headers, and sent once. No answer is 502; too slow is 504.

Admission routes pass the grammar, `Host` and `Origin`, the per-minute limit on `redeem` (429), a 64 KiB body bound, and then go to the controller's tenant socket. Every other path is 404.

## Invariants it holds

- No signature is verified for a key that is not in the member directory.
- A request is built from what the gate parsed. Only `Authorization`, `Content-Type`, `Content-Length`, `Accept`, `If-Match`, `If-None-Match` and `Range` reach the pod server; `Set-Cookie`, every `Access-Control-` field and every hop-by-hop field are removed from the answer.
- A signed event is reserved in the replay cache, atomically, before the request is sent, and kept until 60 seconds after its own `created_at`. A full cache refuses; it never evicts a live entry.
- A request whose body finishes arriving after the directory's lease has run out is never forwarded. A write holds a permit from once its body is in memory until the pod server has answered, taken under the same lock that tests the lease and the pause. The upstream request is not abandoned when the caller disconnects.
- An event that is already outside its window when it would be reserved is refused, never reserved, so a slow request cannot put back an event another request has purged.
- Every write to a connection must make progress within a stall bound (10 seconds towards a caller), so a caller that stops reading a response is cut off and its connection slot freed.
- An upload is held once: it is read into one allocation of its declared length and written upstream from that buffer, which is what the body budget counts.
- A request refused for being paused, over budget or low on space has not spent its event and can be sent again unchanged.
- A directory from a different epoch replaces the held one whatever its revision number, and no lease is held for longer than 300 seconds.
- The log line holds no `Authorization` value, query string or body.

## What it deliberately does not do

- No TLS and no secrets: it holds no key and no database, and it never signs anything.
- No retry of an upstream request, and no second connection to the pod server for one request.
- No membership changes: the directory is the controller's, and the gate only reads it.
- No answer for an unsigned read: every pod request needs a signed event. Profile documents that are public without a signature belong to Step 3.
- No quotas per tenant; it refuses writes only when the controller reports the pod volume low.

## Known limits

- With no directory, every route answers 503, admission included. After the controller is stopped, pod traffic for existing members continues until the lease (at most 300 seconds) runs out.
- A body may take up to 300 seconds to arrive, but an event more than 60 seconds old is refused as stale once the body is in, so an upload slower than about a minute is read in full and then refused. The pod server checks the same window.
- An event whose upstream exchange fails stays spent for 60 seconds, so a caller whose request ended in 502 or 504 must sign a new event.
- A connection that closes or times out before a complete head arrives is ended without a response and without a log line.
- The admission body read has a stall bound but no whole-body deadline, and the admission rate limit is a fixed window, so up to twice the limit can pass across a window boundary.
- The replay cache and the body budget are in memory. After a restart the replay cache is empty, and the first 60 seconds are covered by refusing events dated before the start.
