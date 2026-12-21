# stratum-gate

The request filter in front of the pod server, and its binary, `stratum-gate`. Unpublished (`publish = false`): it is built from this repository and shipped in the node's container image, never installed from crates.io.

Diagrams: [the gate request filter](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/node-04-gate.md) · [Step 3b-2 end to end](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-07-step3b2-system.md) · [the member lifecycle](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-04-member-lifecycle.md) · [the step 2 system](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-03-step2-system.md) · [the step 3 system](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-06-step3-system.md)

## What it is for

The gate is the only listener a remote caller reaches on a node that has members. It treats every byte arriving on its listener as hostile, whether or not it carries a valid signature. It holds no key, no database and no state volume: only an in-memory copy of the member directory, a replay cache and a random boot identifier that changes at every start.

It is trusted for three things only: the membership check, confining callers to pod and admission routes, and filtering headers. It also serves the node's front page, a single-page application embedded in the binary, from memory. The pod server verifies every signature and access rule again. It is a separate binary so that a controller restart does not interrupt pod traffic.

It has two listeners. The member listener serves members, admission and the unsigned requests: the read of a member's public profile card, and the front page with its assets. The optional proxy listener (`--proxy-listen`) is for the pod proxy of Step 3b-2 and admits only application keys listed in the directory, each on its owner's pod. Step 3b-2 shipped in alpha.4. The [two-daemon trial](../evidence/step-3/step-3b2-host-trial.md) records the host checks.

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
2. A directory must be held (503), then `Host` must be the canonical authority (421) and any `Origin` the canonical origin (403), or, on the member listener and a pod, admission or steward route, one of the directory's browser origins (forum tier; see below), or, on the member listener and `/api/v1/sessions/attach` or `/api/v1/sessions/stream`, one of the directory's session browser origins (D28; see [Browser sessions](#browser-sessions-d28)).
   2a. A listed browser origin's preflight is answered here, 204 or 403 `preflight_refused`, and goes no further.
3. The directory's lease must be current (503).
4. Method must be `GET`, `HEAD`, `PUT` or `DELETE`, and not `DELETE` of a root ACL (405).
   Then, on the member listener only, a `GET` or `HEAD` with no `Authorization` field whose target is byte for byte `/pods/<key>/profile/card` is the unsigned profile read: forwarded for a `provisioned`, `active` or `suspended` owner with at most 32 in flight (503 beyond), answered with a fixed set of fields, and 404 for any other owner or any upstream answer other than a small JSON-LD document (`PROFILE_CONTENT_TYPE`, `application/ld+json`). It ends here.
5. `Authorization` must be present and a well-formed signed event (401 with `WWW-Authenticate: Nostr`).
6. On the member listener: a listed application key is 403 `app_forbidden`; a `suspended` author is 403 `suspended`; otherwise the author must be an active member, or a provisioned member addressing their own pod (403). On the proxy listener: the author must be a listed application key whose owner is active and owns the pod in the path, on a path that is not an ACL (403 `app_forbidden`). No signature is checked for a key that is not in the directory.
7. The signature, event ID, kind, tags, URL, method and time must verify (401).
8. The owner in the path: `suspended` is 403 `suspended` whoever signs; otherwise active, or the requester (404).
9. A correctly clocked pod mutation inside the start hold (decision 10) is answered 503 `start_hold` here, with `Retry-After` and the response field `Stratum-Hold: start` (set by no other refusal, and dropped from a pod server's answer so it cannot be forged from behind the gate; the client's retry keys on it), before any rate token is taken and before any body is read, so a client that waits out the hold is not rate limited afterwards; only an authenticated active member reaches this point, and the hold lasts at most 65 seconds after a start. If a rate bucket is already empty, 429 with `Retry-After`, before any body is read. A declared body over the directory's limit or a budget is 413, and a `PUT` to an owner over quota is 507, both decided with nothing read. The body's length is reserved from the body budget (503 with `Retry-After`) and the whole body is read (408 on a stall or a late finish). Then, by the clock read again and under one lock: the lease once more (503); both ends judged again against the directory held now (403 `suspended` for a suspended or unknown state, otherwise as decisions 6 and 8, 507 for a `PUT` to an owner now over quota); for a write, paused (503) or low on space (507); the rate tokens taken (429); and a write permit. A pause or a full request body budget gives a 503 with `Retry-After` and `Stratum-Busy: gate` before forwarding. The gate drops this marker from upstream responses too. An unmarked 503 may follow a committed write.
10. By a clock read immediately before it, the event is reserved in the replay cache: refused if it is a pod mutation (`PUT` or `DELETE`) dated more than 5 seconds ahead of the gate's clock (401 `clock_ahead`, the message says the client's clock is ahead); if it is dated before the gate's start (a mutation: at or before the start plus 5 seconds) while the clock is within 60 seconds of that point (a mutation: through the start plus 65 seconds), where a correctly clocked mutation (dated at or after the start) is answered 503 with `Retry-After` (seconds until the start plus 6) and one dated before the start 401 `before_start`; if it has left the 60-second signing window while its body arrived, or if it was used before (401), and 503 if the cache is full.
11. The request is built from the parsed parts, with a fixed list of headers, and sent once. No answer is 502; too slow is 504.

Admission routes are served on the member listener only. They pass the grammar, `Host` and `Origin`, a refusal of any application key (403 `app_forbidden`), the per-minute limit on `redeem` (429), a 64 KiB body bound, and then go to the controller's tenant socket. The tenant route paths of Step 3b, `/api/v1/catalogue`, `/api/v1/installations`, `/api/v1/installations/<id>` and `/api/v1/installations/<id>/<action>`, the session routes, and the memory routes of Step 4e, `/api/v1/memory/grants` (`GET`, `POST`), `/api/v1/memory/grants/<grant_id>/revoke` (`POST`), `/api/v1/memory/remote` (`POST`) and `/api/v1/memory/remote/<rumor_id>` (`GET`), each identifier 64 lower-case hexadecimal digits, matched exactly with no query, go to the tenant socket too, for an `active` member only (one exception: the browser WebSocket upgrade described in [Browser sessions](#browser-sessions-d28)). `/api/v1/memory/federated`, the name a federated memory request is signed for, is no route (404). Because only `active` members are forwarded, a suspended member cannot revoke a memory grant through the gate, although the controller allows it; their grants answer nothing while they are suspended. Refusals, in order: on the proxy listener, or from a claimed author that is a listed application key (or a key listed in both roles), 403 `app_forbidden`; a method the path does not take, 405; a directory lease that has run out, 503 `gate_unavailable`; no well-formed `Authorization`, or a claimed author who is not an `active` member, 403 (`suspended`, or `forbidden`), before any signature work; the NIP-98 signature, event ID, kind, tags, URL (the canonical origin followed by the target as received), method or time failing, 401 `bad_signature`, with no requester logged; a declared body over 64 KiB, 413; the member's or the node's tenant bucket empty, 429 `rate_limited` with `Retry-After`; and, once the body is held, an event whose `payload` tag is not the body's SHA-256, 401 `payload_mismatch`. The tenant buckets are constants of the gate (`TENANT_RATE_LIMITS`): 30 a second with a burst of 60 per verified member, and 60 a second with a burst of 120 for the node. A token is taken only after the signature holds, so no one can spend a member's tokens by naming their key. The gate keeps no replay record on these routes: the controller verifies the request again against its canonical origin, keeps the replay record and refuses any key that is not the installation's owner. Only `Authorization`, `Content-Type` and `Content-Length` are forwarded, with the browser origin field described below on `/api/v1/sessions/attach`. Their log lines carry the route class `tenant`.

The front page, `/`, and its assets under `/_stratum/assets/<build-id>/` are answered by the gate itself; see [The front page](#the-front-page). Every other path is 404.

## The front page

The gate embeds the five files of `crates/stratum-gate/web-dist/` at compile time (`index.html`, `app.css`, `boot.js`, `stratum_web.js`, `stratum_web_bg.wasm`), so building the server needs no WebAssembly toolchain and the gate reads no file to serve them. `scripts/build-web.sh` writes that directory, and it is committed.

At start the gate computes one **build ID**: the first 16 lower-case hexadecimal digits of the SHA-256 over the five files in the order above, each preceded by its name, a NUL, its length in decimal and a line feed. It also computes each asset's SHA-256. The build ID is logged on the `stratum-gate listening` line as `web`.

| Target, exactly as received | Answer |
|---|---|
| `/` | `index.html`, with every `{{assets}}` replaced by `/_stratum/assets/<build-id>`. Nothing else is templated. |
| `/_stratum/assets/<build-id>/<name>`, where `<name>` is `app.css`, `boot.js`, `stratum_web.js` or `stratum_web_bg.wasm` | That file's bytes. |
| Anything else at or under `/_stratum`, and either target above with a query | 404 `not_found`. |

There is no fallback to the page: `/index.html` and every unknown path are 404. The comparison is byte for byte, so another build ID, another name, an encoded character, `.` or `..`, an empty segment or a trailing `/` names nothing.

The decisions, in order, each refusal ending the connection:

1. The grammar (400), then the target: 404 unless it is one of the two shapes above.
2. A directory must be held (503 `gate_unavailable`), because the page's policy names the canonical origin. Then `Host` must be the canonical authority (421) and any `Origin` the canonical origin (403), as on every route.
3. On the proxy listener: 403 `app_forbidden`. The page is for a member's browser, which reaches the member listener only.
4. A method other than `GET` or `HEAD`: 405 with `Allow: GET, HEAD`.
5. The answer, written from memory. `HEAD` gets the same head and no body.

No `Authorization` is read and no signature is checked; a signed request is treated as an unsigned one. The directory's lease is not tested, so the page is still served while the controller is away, with the origin of the directory last held; every request the page then makes is judged on its own.

The page is answered with exactly these fields, in this order (`<origin>` is the directory's canonical origin, never the request's `Host` or any forwarding header):

```
Content-Type: text/html; charset=utf-8
Content-Length: <n>
Cache-Control: no-store
Content-Security-Policy: default-src 'none'; script-src <origin>/_stratum/assets/ 'wasm-unsafe-eval'; script-src-attr 'none'; style-src <origin>/_stratum/assets/; style-src-attr 'none'; connect-src 'self'; img-src blob:; object-src 'none'; frame-src 'none'; worker-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; require-trusted-types-for 'script'; trusted-types 'none'
X-Content-Type-Options: nosniff
X-Frame-Options: DENY
Referrer-Policy: no-referrer
Cross-Origin-Opener-Policy: same-origin
Cross-Origin-Resource-Policy: same-origin
Permissions-Policy: camera=(), microphone=(), geolocation=(), payment=(), usb=()
```

An asset is answered with exactly these:

```
Content-Type: <text/css; charset=utf-8 | text/javascript; charset=utf-8 | application/wasm>
Content-Length: <n>
ETag: "<the file's SHA-256, 64 hex digits>"
Cache-Control: public, max-age=31536000, immutable
X-Content-Type-Options: nosniff
Cross-Origin-Resource-Policy: same-origin
Referrer-Policy: no-referrer
Content-Security-Policy: default-src 'none'; sandbox; frame-ancestors 'none'
```

A request whose `If-None-Match` names the asset's entity tag (as written, with a `W/` prefix, in a list, or as `*`) is answered 304 with the same fields less `Content-Type` and `Content-Length`, and no body. Both answers add `Connection: close` when the caller asked to close; otherwise the connection serves the next request, so a browser loads the page and its assets on one. `Range` is ignored.

The log line of such a request has the route class `web`, no owner and no requester, and the decision `web_page`, `web_asset`, `web_not_modified` or `web_timeout`, or a refusal's (`not_found`, `no_directory`, `misdirected`, `origin_refused`, `proxy_web_forbidden`, `method_not_allowed`). It never holds the asset's name.

No rate bucket counts these requests. The gate keeps no per-address limit on any route (behind a tunnel every caller arrives from the connector's one address), and a page or asset costs it no upstream exchange, no lock beyond reading the directory and no memory beyond the connection. What bounds them is the 256 connections, the stall bound on every write, and a deadline of 60 seconds for the whole answer (`WEB_RESPONSE_DEADLINE`), past which the connection is closed. They take nothing from the signed limits.

### Why members' files may share the page's origin

A member can store any bytes in a pod, and a pod's URLs are on the same origin as the page. Four properties of the gate keep that from mattering, and each is tested:

- **A browser cannot load a pod file as code or as a document.** Such a load carries no `Authorization`, and an unsigned `GET` or `HEAD` of any pod path other than exactly `/pods/<key>/profile/card` is 401 before anything is forwarded. The gate reads no `Sec-Fetch-*` field, so what the browser says the load is for changes nothing.
- **The page's policy does not allow the origin.** Script and style come from `<origin>/_stratum/assets/` alone, never `'self'`, and nothing at or under `/_stratum` is ever forwarded to the pod server or the controller.
- **Every answer relayed from a pod is confined.** Whatever its status, and whatever the pod server sent under those names, it carries exactly one `Content-Security-Policy: sandbox`, one `X-Content-Type-Options: nosniff` and one `Cache-Control: no-store`. The unsigned profile read carries the same three.
- **A pod server can say nothing to the browser about the origin.** Of its answer the gate relays only the fields in the list below and drops every other, whether or not it knows the name. So `Clear-Site-Data`, `NEL`, `Report-To`, `Reporting-Endpoints`, `Strict-Transport-Security`, `Alt-Svc`, `Accept-CH`, `Set-Cookie`, `Refresh`, `Service-Worker-Allowed`, a report-only policy and every `Access-Control-` field never arrive, and nor does a field invented after this was written.

#### Fields relayed from a pod

| Purpose | Fields |
|---|---|
| The representation | `Content-Type`, `Content-Encoding` |
| Validators and ranges | `ETag`, `Last-Modified`, `Content-Range`, `Accept-Ranges` |
| Where a resource is and what belongs to it | `Location`, `Link` |
| What the caller may do | `WAC-Allow`, `Allow`, `Accept-Patch`, `Accept-Post`, `Accept-Put`, `MS-Author-Via`, `Updates-Via` |
| Refusals | `WWW-Authenticate`, `Retry-After` |
| Other | `Date`, `Vary` |

The list is `POD_RELAYED_FIELDS` in `src/handler.rs`. Names are compared whole and without regard to case; a field sent more than once is relayed as often, in order. The framing (`Content-Length` or `Transfer-Encoding: chunked`, and `Connection`) is the gate's own, as before. The rule covers both listeners, because both reach a pod through the same code and a member's browser is the caller on one of them. It does not cover answers from the controller, which the gate trusts and which set their own `nosniff` and `no-store`: those lose only cookies, CORS fields, `Service-Worker-Allowed` and the hop-by-hop fields (`is_dropped_response_field`). The pod proxy (`stratum-pod-proxy`) keeps its own shorter list for jobs: `Content-Type`, `Content-Length`, `ETag` and `Retry-After`.

`Content-Encoding` is relayed although the gate forwards no `Accept-Encoding`, so a correct pod server never sends it: if one did, dropping the field would hand the caller coded bytes labelled as plain ones. `Link` and `Location` name URLs a pod server chooses. They are kept because Solid clients find a resource's access rules and type through `Link` and a created resource through `Location`. A pod path is never loaded as a document (an unsigned load is 401) and the page fetches with `redirect: error`; how a browser treats a `Link` on a `fetch` answer has not been checked in one.

## Invariants it holds

- No signature is verified for a key that is not in the member directory.
- A suspended member reaches no pod, and nobody reaches a suspended member's pod, once the gate holds the revision that suspends them; a body that was arriving when the suspension landed is refused after it arrives.
- An application key is admitted only on the proxy listener, only on its owner's pod and never on an ACL; a member key is never admitted there. A key listed both as member and as application key is refused in both roles.
- The proxy listener holds at most 16 connections and 128 MiB of bodies, counted within the global 256 connections and 512 MiB. A setting above either is refused at start with `StartError::ProxyLimit`, never silently capped; lower figures work. When a host name resolves to several addresses, they share the one limit, and a listener takes its permits only after it has accepted a connection, so an idle address reserves nothing.
- Signed pod requests pass token buckets: 10 a second, burst 20, per key; 20 a second, burst 20, for all application keys together; 40 a second, burst 40, for the node. A request refused 429 reserves no replay entry and is not forwarded. The limits are constants, not configuration.
- The unsigned profile read carries no `Authorization`, no body and no conditional field upstream, and a caller cannot tell a private card from a missing one.
- A request is built from what the gate parsed. Only `Authorization`, `Content-Type`, `Content-Length`, `Accept`, `If-Match`, `If-None-Match` and `Range` reach the pod server; `Set-Cookie`, every `Access-Control-` field, `Service-Worker-Allowed` and every hop-by-hop field are removed from the answer.
- A signed event is reserved in the replay cache, atomically, before the request is sent, and kept until 60 seconds after its own `created_at`. A full cache refuses; it never evicts a live entry.
- A request whose body finishes arriving after the directory's lease has run out is never forwarded. A write holds a permit from once its body is in memory until the pod server has answered, taken under the same lock that tests the lease and the pause. The upstream request is not abandoned when the caller disconnects.
- An event that is already outside its window when it would be reserved is refused, never reserved, so a slow request cannot put back an event another request has purged.
- Every write to a connection must make progress within a stall bound (10 seconds towards a caller), so a caller that stops reading a response is cut off and its connection slot freed.
- An upload is held once: it is read into one allocation of its declared length and written upstream from that buffer, which is what the body budget counts.
- A request refused for being paused, over budget, over quota, too fast or low on space has not spent its event and can be sent again unchanged.
- A directory from a different epoch replaces the held one whatever its revision number. The lease is at most 300 seconds, measured on a monotonic clock from the moment the poll it answers was sent, and one deadline covers the whole poll.
- A member in a state the gate does not know is refused in both roles while the rest of the directory is kept.
- The log line holds no `Authorization` value, query string or body.
- Nothing at or under `/_stratum`, and no request for `/`, reaches the pod server or the controller, whatever the method and whoever signs it.
- The front page's `Content-Security-Policy` is built from the directory's canonical origin and from nothing in the request, and never allows `'self'` for script or style.
- Every answer relayed from a pod carries `Content-Security-Policy: sandbox`, `X-Content-Type-Options: nosniff` and `Cache-Control: no-store`, each once and set by the gate.
- No field of a pod server's answer reaches the caller unless it is in the list of relayed fields; a name the gate does not know is dropped.
- Every refusal the gate writes itself is `application/json` with `X-Content-Type-Options: nosniff`.

## What it deliberately does not do

- No TLS and no secrets: it holds no key and no database, and it never signs anything.
- No retry of an upstream request, and no second connection to the pod server for one request.
- No membership changes: the directory is the controller's, and the gate only reads it.
- No unsigned read of a pod other than the profile card, whatever a member's ACLs make public.
- No file served from disk and no fallback route: the front page is the five embedded files, and a path that is not exactly one of them is 404.
- No compression, no `Range` and no CORS on the front page, its assets or the tenant routes other than `POST /api/v1/sessions/attach`: pod, admission and steward routes answer a listed browser origin, and session attach a listed session browser origin.
- No measuring of pods: the controller measures and marks an owner `over_quota` in the directory; the gate only refuses `PUT` to that owner.
- No signing for applications: the pod proxy signs, through the signer, and the gate only checks.

## Known limits

- With no directory, every route answers 503, admission and the front page included. After the controller is stopped, pod traffic for existing members continues until the lease (at most 300 seconds) runs out.
- A body may take up to 300 seconds to arrive, but an event more than 60 seconds old is refused as stale once the body is in, so an upload slower than about a minute is read in full and then refused. The pod server checks the same window.
- An event whose upstream exchange fails stays spent for 60 seconds, so a caller whose request ended in 502 or 504 must sign a new event.
- A connection that closes or times out before a complete head arrives is ended without a response and without a log line.
- The admission body read has a stall bound but no whole-body deadline, and the admission rate limit is a fixed window, so up to twice the limit can pass across a window boundary.
- Rate tokens are taken before the replay reservation and the send, so a request then refused at the reservation, or ending in 502 or 504, has spent its tokens.
- A requester in a state the gate does not know is 403 `forbidden` before the body but 403 `suspended` when the same state is met after it.
- Binding the proxy listener to the `proxy-gate` address alone rests on the Compose network alias; the gate binds whatever the name resolves to and does not itself check which network an address belongs to.
- The front page is sent uncompressed: the gate writes the embedded bytes as they are, and their sizes are those of the committed dist (recorded in `docs/expectations/web-surface.md`). A tunnel or proxy in front may compress.
- The front page and its assets are counted by no rate limit. An unsigned caller can ask for them as fast as the 256 connections allow; each answer comes from memory.
- A browser that holds an asset caches it for a year without asking again. A new build changes the build ID, and so every asset URL; the page itself is never stored.
- A cache between the caller and the gate may no longer keep an answer relayed from a pod: the gate now sets `Cache-Control: no-store` on all of them, where it used to pass the pod server's value.
- A pod server's response field outside the list of relayed fields does not reach the caller, however harmless: `Content-Disposition`, `Content-Language`, `Server`, `X-Frame-Options` and any `X-` field of the pod server's own (its payment and provenance fields among them) are dropped. A client that comes to need one needs the list changed.
- A refusal on the front page's routes is the gate's JSON error, not a page.
- The replay cache and the body budget are in memory. After a restart the replay cache is empty. A read dated before the start is refused for the first 60 seconds. A pod mutation is held to a tighter rule (`MUTATION_FUTURE_ALLOWANCE_SECS`, 5 s): one dated more than 5 s ahead of the gate's clock is refused at all times (401 `clock_ahead`), and one dated at or before start + 5 s is refused through start + 65 s. So every mutation the gate accepted before a restart, even in the very second it restarted, is dated at or before start + 5 s and is refused after it for as long as it is still fresh. The cost is that a client whose clock runs more than 5 s fast cannot write, and a correctly clocked write signed in the first 6 s after a start is answered 503 with `Retry-After` (resend it). A backwards step of the gate's clock across a restart is outside this rule.
- The start hold assumes the gate's clock does not step backwards across a restart. If it does, each second of step lets one more second of mutation dates through the hold, so a captured request that was accepted just before the restart can be accepted a second time while it is still fresh; that case is outside what the hold covers (a monotonic clock and one gate per instance are assumed). An authenticated member also learns the gate's start time from the 503's `Retry-After`; a refusal by the hold takes no rate token and reads no body.

## Step 3b-2 additions

- **Tenant routes forwarded.** The tenant routes now reach the controller's `tenant.sock` for an `active` member, in the order given above (diagram NODE-04.18). The gate verifies the signature and the `payload` digest and applies the tenant rate limits; the controller verifies the request again.
- **The member listener by name.** `--listen` takes a host name as well as an address (`GateOptions::with_listen_at`, `GateHandle::local_addrs`, `StartError::ListenUnresolved`). The Compose file passes `gate-member-listener`, an alias that exists on `gate-edge` alone, so the member listener is no longer reachable from `gate-pod` or `proxy-gate`.
- **`stratum_gate::wire`.** The strict HTTP/1.1 reader and writer, the upstream exchange, the token buckets, the clocks, the four timeouts and `PodPath` are public in one documented module, which the pod proxy uses so that it parses a job exactly as the gate parses a remote caller. Nothing in it is a second copy.
- The request log's documentation of the `tenant` route class still says Step 3b-1 forwards no tenant route.

## Forum tier additions (S1: browser origins; S2: the steward route)

Contract: [forum tier](../expectations/forum-tier.md), FT1 to FT29, FT70, FT71.

- **The directory carries `browser_origins`** (`node.browser_origins`). The gate reads it with a default of none and decides it by `stratum_node_core::check_browser_origins`, the configuration validator's own rule (at most eight `https://` origins, each a lower-case DNS name or canonical IPv6 literal with a non-default port, none repeated, none the canonical origin); otherwise it refuses the whole answer, keeping the directory it held.
- **With none listed, nothing changes**: every answer is byte for byte alpha.13's, except on the steward route below, which alpha.13 did not serve. `tests/data/ft1-alpha13-answers.txt` holds the alpha.13 gate's answers to a 20-request corpus, written before the change, and the new gate is checked against it with the field absent and present but empty.
- **With some listed**, the pod paths (the profile read included) and the four admission routes on the member listener are CORS routes. A listed `Origin` passes decision 2 there and nowhere else. Its preflight is answered at decision 2a: 204 with the origin, the route's methods, `Accept, Authorization, Content-Type, If-Match, If-None-Match, Range`, ten minutes, `Vary: Origin`, `nosniff`, `no-store`; or 403 `preflight_refused` without `Access-Control-Allow-Origin`. It is decided before the lease, the method and membership, the same for every path, and takes no rate token. Every other answer on a CORS route, relayed or refused, carries `Vary` naming `Origin` once (merged into a relayed `Vary`), and to a listed origin `Access-Control-Allow-Origin` naming it and the exposed-field list. Never credentials, never `*`. The pod server's and the controller's own `Access-Control-*` fields are still dropped; `Origin` is not forwarded.
- **The log** records a listed `Origin` as `origin`, and the decisions `preflight` and `preflight_refused`. A line without a listed `Origin` is alpha.13's line.
- **`PREFLIGHT_MAX_AGE_SECS`** (600) is public. A cached preflight grants nothing: once an origin is removed, its next request is 403 without `Access-Control-Allow-Origin` whether or not the browser repeats the preflight (FT77).
- **Preflight request fields per route class** (review FT-1, L4): a pod path allows `Accept, Authorization, Content-Type, If-Match, If-None-Match, Range`; an admission route and the steward route, which forward only `Authorization`, `Content-Type` and `Content-Length`, allow `Accept, Authorization, Content-Type` (FT76).
- **One writer of the CORS fields** (review FT-1, L2): `Cors::allow_fields` for answers and `Cors::preflight_fields` for the preflight's 204 are the only code that writes an `Access-Control-*` field.
- **The WebSocket route `/api/v1/sessions/stream`** is a tenant route, not a CORS route: an upgrade with an `Origin` listed only in `node.browser_origins` is 403 at decision 2 with no CORS field, as with a foreign one (FT78). An origin listed in `node.session_browser_origins` is admitted there; see [Browser sessions](#browser-sessions-d28). After the controller's `101` the gate pumps bytes in two independent directions (`stream_pump.rs`) with no idle deadline, so a terminal that is quiet for hours stays open. What is bounded is progress: a write to the client that makes no progress for 10 seconds (`SESSION_STREAM_STALL`, the controller's own write bound) drops the client, and once the controller has ended the stream the client has 10 seconds to close its side. A client that is dropped for either reason has its connection reset, not closed politely, so it cannot hold the connection open by not reading. **On a rootless deployment this is true at the gate's own socket and not at the client's:** the gate logged the stall about 16 seconds after the client stopped reading, but the client's connection stayed established at the rootless port forwarder, holding undelivered output, for as long as the client stayed stopped (134 seconds observed on a host; the gate's own socket was not observed, so the reset is read from its log and the code). The member-visible hold is not fixed there ([issue #103](https://github.com/DreamLab-AI/stratum/issues/103), [record](../evidence/step-4f/alpha24-host-run.md#alpha24-check6)). This is a change for a stream that is still open, not only a backstop after the controller has closed: a client that stops reading is cut when its own TCP window has been full for 10 seconds, which is earlier than the controller's write to the gate would have blocked. For a session writing steadily the difference is a few seconds; for a session writing a trickle (`top`, `tail -f`) and a client whose network is down for 10 seconds or more, the gate now cuts a stream the controller's buffering (about 200 KiB) would have held for much longer. The member reattaches and tmux keeps the session. The log's decision is `session_stream_closed`, `session_stream_client_stalled`, `session_stream_client_never_closed` or `session_stream_client_gone`, and the line's byte counts include the stream.
- **The steward route (S2)**, `/api/v1/steward/invitations`, matched as the whole target, is a new route class (`steward` in the log). On the member listener only (403 `app_forbidden` on the proxy listener); `POST` only (405 `Allow: POST`); a current lease (503); a NIP-98 `Authorization` (401); no application key (403 `app_forbidden`); a gate-wide budget of signature checks at `admission_requests_per_minute`, drawn on by every request whatever key it claims (once spent, a claimed author not among the directory's `stewards` gets the same 401 as a bad signature, with nothing checked; a steward's is still checked); the signature over the canonical URL (401, one answer whatever key is claimed; freshness aside for a steward only); a validly signed key that is no steward (403 `forbidden`, the controller's body); 64 KiB (413); the `payload` digest (401); then, for a fresh event its window has not counted, the steward's own window at `admission_requests_per_minute`, apart from `redeem`'s and every other steward's (429 with `Retry-After`), while the same event again or a stale one counts only in a gate-wide resend window at the same rate (429); then `tenant.sock` with `Authorization`, `Content-Type` and `Content-Length`, the steward logged as requester. Nothing but a steward's new, verified event takes from its window (review FT-1, L1: before, the window was one for the whole gate and spent before any check, so anyone could exhaust it; review FT-2, N2: a resend of a captured request no longer spends it, and N3: a key is no longer answered differently for being a steward; review FT-3, F1: the budget is spent alike by every claim, so its state says nothing either). Anyone can spend the two gate-wide windows: junk requests make validly signed non-stewards see 401 rather than 403, and one captured steward request, even stale, makes every steward's resends 429 until it signs a new event. The directory carries `stewards`, the list in force, read tolerantly (absent is none; a malformed list refuses the answer whole). It is a CORS route (its preflight lists `POST`). alpha.13 answered this path 404; with no steward listed the gate answers 401 without a valid signature and 403 with one, which is the one change to a feature-off gate's answers. Tests: `tests/gate/steward.rs`.

## Browser sessions (D28)

Shipped in alpha.30. The directory carries `session_browser_origins` (`node.session_browser_origins`), the browser origins besides the node's own whose pages may attach to a member's interactive workspace session. It is kept apart from `browser_origins`, so listing an origin for pod access grants no shell access. The gate reads it with a default of none and decides it by the same `check_browser_origins` rule as `browser_origins`; an entry that fails refuses the directory answer whole.

- **`POST /api/v1/sessions/attach` is a CORS route** on the member listener when some session browser origin is listed. A listed `Origin` passes decision 2, its preflight is answered at decision 2a (methods `POST`; request fields `Accept, Authorization, Content-Type`), and its answers carry `Vary: Origin` and `Access-Control-Allow-Origin` naming it, as on the other CORS routes. The request is otherwise a signed tenant request, judged as above. The gate passes the request's `Origin` to the controller in the internal field `x-stratum-browser-session-origin` (`BROWSER_SESSION_ORIGIN_HEADER`), which the controller binds the attach ticket to.
- **The browser WebSocket upgrade.** A browser's `WebSocket` cannot set `Authorization`. So a `GET /api/v1/sessions/stream` on the member listener with no `Authorization` field and an `Origin` that is the canonical origin or a listed session browser origin skips the membership, signature, body and tenant-rate checks. After the proxy-listener, application-key, method and lease refusals, it must instead carry a `Sec-WebSocket-Protocol` of exactly `stratum.attach.v1` and one `stratum.ticket.<64 lower-case hex>` token (`parse_browser_ws_ticket`), or it is 401 `missing_browser_ticket`; then it draws on a gate-wide window of `admission_requests_per_minute` a minute (429 `rate_limited` with `Retry-After`). It is forwarded to `tenant.sock` with the WebSocket fields and the origin in `x-stratum-browser-session-origin`, and the controller redeems the single-use ticket against that origin. After `101` the bytes are pumped as for a signed stream.

## Step 4f additions (slice 1)

None to the source. `POST /api/v1/installations/<id>/schedule` is forwarded under the existing tenant route rule (`<id>/<action>`, `GET` or `POST`, a 64 KiB body); `tests/gate/tenant.rs` has a case for it (SJ11). The embedded web bundle was rebuilt.
