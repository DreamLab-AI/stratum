# stratum-gate

The request filter in front of the pod server, and its binary, `stratum-gate`. Unpublished (`publish = false`): it is built from this repository and shipped in the node's container image, never installed from crates.io.

Diagrams: [the gate request filter](../diagrams/node/04-gate.md) · [Step 3b-2 end to end](../diagrams/flows/07-step3b2-system.md) · [the member lifecycle](../diagrams/flows/04-member-lifecycle.md) · [the step 2 system](../diagrams/flows/03-step2-system.md) · [the step 3 system](../diagrams/flows/06-step3-system.md)

## What it is for

The gate is the only listener a remote caller reaches on a node that has members. It treats every byte arriving on its listener as hostile, whether or not it carries a valid signature. It holds no key, no database and no state volume: only an in-memory copy of the member directory, a replay cache and a random boot identifier that changes at every start.

It is trusted for three things only: the membership check, confining callers to pod and admission routes, and filtering headers. The pod server verifies every signature and access rule again. It is a separate binary so that a controller restart does not interrupt pod traffic.

It has two listeners. The member listener serves members, admission and the one unsigned request, the read of a member's public profile card. The optional proxy listener (`--proxy-listen`) is for the pod proxy of Step 3b-2 and admits only application keys listed in the directory, each on its owner's pod. Step 3b-2 shipped in alpha.4. The [two-daemon trial](../evidence/step-3/step-3b2-host-trial.md) records the host checks.

It speaks to two upstreams. Pod requests go over plain HTTP to the pod server's `host:port`. Admission requests go over a Unix socket (`tenant.sock`) to the controller, which authenticates them itself. A third socket (`gate.sock`) carries the member directory from the controller to the gate.

## Command

| Command | Flags | What it does |
|---|---|---|
| `stratum-gate` | `--upstream <host:port>` (required); `--run-dir <dir>` (required); `--listen <IP:PORT or HOST:PORT>` (default port 7461 on the host's loopback address; a host name is resolved once at start and every address it names is bound, all sharing the gate-wide connection limit); `--proxy-listen <addr or host:port>` (optional second listener for application keys); `--bind-private-network`; `--body-budget-bytes <n>` (default 512 MiB); `--proxy-body-budget-bytes <n>` (default and ceiling 128 MiB, counted within the whole budget; a higher figure refuses the start) | Binds the listener, starts the directory client and serves until Ctrl-C or SIGTERM. Requests already accepted run to completion, so an upstream write in flight is not abandoned. |

`--listen` and `--proxy-listen` must be loopback addresses unless `--bind-private-network` is given. That flag exists for containers, where a published port reaches the container's own interface; it states that the network namespace is private and the port is published on the host's loopback address only. It relaxes nothing else: `Host` must still be the canonical authority. `--run-dir` holds the controller's `gate.sock` and `tenant.sock`.

`--proxy-listen` takes `IP:PORT`, `[IPv6]:PORT` or `HOST:PORT`. A host name is resolved once at start and every address it resolves to is bound, all sharing the listener's one connection limit and body budget; a name that resolves to nothing stops the gate. Each address is held to the loopback rule above. The Compose deployment passes a network alias that exists on `proxy-gate` alone, so the listener is bound only on the gate's `proxy-gate` address.

The library adds `ProxyListen` (with `ProxyListenParseError`), `GateOptions::with_proxy_listen_at` and `GateHandle::proxy_addrs`; `StartError` gains `ProxyLimit` and `ProxyUnresolved`. `with_proxy_listen` and `proxy_addr` keep their signatures.

The request log, one JSON line per request, goes to standard output. Operational messages go to standard error. Exit status is 0 on a clean stop, 1 when the gate refuses to start or fails, and 2 for a usage error.

## What a request passes

A request is read under a strict HTTP/1.1 grammar and refused with 400 if it breaks it. For a pod route the decisions then run in this order, each refusal ending the connection:

1. Path outside the allow-list (404) or of the wrong shape (400).
2. A directory must be held (503), then `Host` must be the canonical authority (421) and any `Origin` the canonical origin (403).
3. The directory's lease must be current (503).
4. Method must be `GET`, `HEAD`, `PUT` or `DELETE`, and not `DELETE` of a root ACL (405).
   Then, on the member listener only, a `GET` or `HEAD` with no `Authorization` field whose target is byte for byte `/pods/<key>/profile/card` is the unsigned profile read: forwarded for a `provisioned`, `active` or `suspended` owner with at most 32 in flight (503 beyond), answered with a fixed set of fields, and 404 for any other owner or any upstream answer other than a small Turtle document. It ends here.
5. `Authorization` must be present and a well-formed signed event (401 with `WWW-Authenticate: Nostr`).
6. On the member listener: a listed application key is 403 `app_forbidden`; a `suspended` author is 403 `suspended`; otherwise the author must be an active member, or a provisioned member addressing their own pod (403). On the proxy listener: the author must be a listed application key whose owner is active and owns the pod in the path, on a path that is not an ACL (403 `app_forbidden`). No signature is checked for a key that is not in the directory.
7. The signature, event ID, kind, tags, URL, method and time must verify (401).
8. The owner in the path: `suspended` is 403 `suspended` whoever signs; otherwise active, or the requester (404).
9. If a rate bucket is already empty, 429 with `Retry-After`, before any body is read. A declared body over the directory's limit or a budget is 413, and a `PUT` to an owner over quota is 507, both decided with nothing read. The body's length is reserved from the body budget (503 with `Retry-After`) and the whole body is read (408 on a stall or a late finish). Then, by the clock read again and under one lock: the lease once more (503); both ends judged again against the directory held now (403 `suspended` for a suspended or unknown state, otherwise as decisions 6 and 8, 507 for a `PUT` to an owner now over quota); for a write, paused (503) or low on space (507); the rate tokens taken (429); and a write permit.
10. By a clock read immediately before it, the event is reserved in the replay cache: refused if dated before the gate's start during its first 60 seconds, if it has left the 60-second signing window while its body arrived, or if it was used before (401), and 503 if the cache is full.
11. The request is built from the parsed parts, with a fixed list of headers, and sent once. No answer is 502; too slow is 504.

Admission routes are served on the member listener only. They pass the grammar, `Host` and `Origin`, a refusal of any application key (403 `app_forbidden`), the per-minute limit on `redeem` (429), a 64 KiB body bound, and then go to the controller's tenant socket. The tenant route paths of Step 3b, `/api/v1/catalogue`, `/api/v1/installations`, `/api/v1/installations/<id>` and `/api/v1/installations/<id>/<action>`, matched exactly with no query, go to the tenant socket too, for an `active` member only. Refusals, in order: on the proxy listener, or from a claimed author that is a listed application key, 403 `app_forbidden`; a method the path does not take, 405; a directory lease that has run out, 503 `gate_unavailable`; a claimed author who is not an `active` member, 403 (`suspended`, or `forbidden`); a declared body over 64 KiB, 413. The gate does not verify the signature on these routes; the controller does. Their log lines carry the route class `tenant`. Every other path is 404.

## Invariants it holds

- No signature is verified for a key that is not in the member directory.
- A suspended member reaches no pod, and nobody reaches a suspended member's pod, once the gate holds the revision that suspends them; a body that was arriving when the suspension landed is refused after it arrives.
- An application key is admitted only on the proxy listener, only on its owner's pod and never on an ACL; a member key is never admitted there. A key listed both as member and as application key is refused in both roles.
- The proxy listener holds at most 16 connections and 128 MiB of bodies, counted within the global 256 connections and 512 MiB. A setting above either is refused at start with `StartError::ProxyLimit`, never silently capped; lower figures work. When a host name resolves to several addresses, they share the one limit, and a listener takes its permits only after it has accepted a connection, so an idle address reserves nothing.
- Signed pod requests pass token buckets: 10 a second, burst 20, per key; 20 a second, burst 20, for all application keys together; 40 a second, burst 40, for the node. A request refused 429 reserves no replay entry and is not forwarded. The limits are constants, not configuration.
- The unsigned profile read carries no `Authorization`, no body and no conditional field upstream, and a caller cannot tell a private card from a missing one.
- A request is built from what the gate parsed. Only `Authorization`, `Content-Type`, `Content-Length`, `Accept`, `If-Match`, `If-None-Match` and `Range` reach the pod server; `Set-Cookie`, every `Access-Control-` field and every hop-by-hop field are removed from the answer.
- A signed event is reserved in the replay cache, atomically, before the request is sent, and kept until 60 seconds after its own `created_at`. A full cache refuses; it never evicts a live entry.
- A request whose body finishes arriving after the directory's lease has run out is never forwarded. A write holds a permit from once its body is in memory until the pod server has answered, taken under the same lock that tests the lease and the pause. The upstream request is not abandoned when the caller disconnects.
- An event that is already outside its window when it would be reserved is refused, never reserved, so a slow request cannot put back an event another request has purged.
- Every write to a connection must make progress within a stall bound (10 seconds towards a caller), so a caller that stops reading a response is cut off and its connection slot freed.
- An upload is held once: it is read into one allocation of its declared length and written upstream from that buffer, which is what the body budget counts.
- A request refused for being paused, over budget, over quota, too fast or low on space has not spent its event and can be sent again unchanged.
- A directory from a different epoch replaces the held one whatever its revision number. The lease is at most 300 seconds, measured on a monotonic clock from the moment the poll it answers was sent, and one deadline covers the whole poll.
- A member in a state the gate does not know is refused in both roles while the rest of the directory is kept.
- The log line holds no `Authorization` value, query string or body.

## What it deliberately does not do

- No TLS and no secrets: it holds no key and no database, and it never signs anything.
- No retry of an upstream request, and no second connection to the pod server for one request.
- No membership changes: the directory is the controller's, and the gate only reads it.
- No unsigned read other than the profile card, whatever a member's ACLs make public.
- No measuring of pods: the controller measures and marks an owner `over_quota` in the directory; the gate only refuses `PUT` to that owner.
- No signing for applications: the pod proxy signs, through the signer, and the gate only checks.

## Known limits

- With no directory, every route answers 503, admission included. After the controller is stopped, pod traffic for existing members continues until the lease (at most 300 seconds) runs out.
- A body may take up to 300 seconds to arrive, but an event more than 60 seconds old is refused as stale once the body is in, so an upload slower than about a minute is read in full and then refused. The pod server checks the same window.
- An event whose upstream exchange fails stays spent for 60 seconds, so a caller whose request ended in 502 or 504 must sign a new event.
- A connection that closes or times out before a complete head arrives is ended without a response and without a log line.
- The admission body read has a stall bound but no whole-body deadline, and the admission rate limit is a fixed window, so up to twice the limit can pass across a window boundary.
- Rate tokens are taken before the replay reservation and the send, so a request then refused at the reservation, or ending in 502 or 504, has spent its tokens.
- A requester in a state the gate does not know is 403 `forbidden` before the body but 403 `suspended` when the same state is met after it.
- Binding the proxy listener to the `proxy-gate` address alone rests on the Compose network alias; the gate binds whatever the name resolves to and does not itself check which network an address belongs to.
- The replay cache and the body budget are in memory. After a restart the replay cache is empty, and the first 60 seconds are covered by refusing events dated before the start.

## Step 3b-2 additions

- **Tenant routes forwarded.** The tenant routes now reach the controller's `tenant.sock` for an `active` member, in the order given above, with the controller verifying the signature (diagram NODE-04.18).
- **The member listener by name.** `--listen` takes a host name as well as an address (`GateOptions::with_listen_at`, `GateHandle::local_addrs`, `StartError::ListenUnresolved`). The Compose file passes `gate-member-listener`, an alias that exists on `gate-edge` alone, so the member listener is no longer reachable from `gate-pod` or `proxy-gate`.
- **`stratum_gate::wire`.** The strict HTTP/1.1 reader and writer, the upstream exchange, the token buckets, the clocks, the four timeouts and `PodPath` are public in one documented module, which the pod proxy uses so that it parses a job exactly as the gate parses a remote caller. Nothing in it is a second copy.
- The request log's documentation of the `tenant` route class still says Step 3b-1 forwards no tenant route.
