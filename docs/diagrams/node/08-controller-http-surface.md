---
id: ND-08
title: The controller's HTTP surface
area: node
governing: [docs/design/DDD.md, docs/crates/stratum-controller.md, docs/design/ADR.md]
adrs: [D03, D06, D08, D28]
sources:
  - crates/stratum-controller/src/api/mod.rs
  - crates/stratum-controller/src/api/admin.rs
  - crates/stratum-controller/src/api/tenant.rs
  - crates/stratum-controller/src/api/public.rs
  - crates/stratum-controller/src/api/setup.rs
  - crates/stratum-controller/src/api/catalogue.rs
  - crates/stratum-controller/src/api/gate.rs
  - crates/stratum-controller/src/api/proxy.rs
  - crates/stratum-controller/src/api/context.rs
  - crates/stratum-controller/src/api/wire.rs
  - crates/stratum-controller/src/api/error.rs
  - crates/stratum-controller/src/api/policy.rs
  - crates/stratum-controller/src/api/bootstrap.rs
  - crates/stratum-controller/src/api/sessions.rs
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---

## For developers

The controller serves four different routers, one per caller class. The loopback router (`router` in `crates/stratum-controller/src/api/mod.rs:175`) serves the setup page, the open health and schema routes, the administrator's routes and the catalogue, workspace, federation and backup routers it merges. The tenant router serves the four admission routes and the member routes on `tenant.sock`. The gate router serves one route, the directory long poll, on `gate.sock`. The proxy router serves the lease view and result routes on `proxy.sock`. A route that belongs to one router is 404 on the others.

Handlers are synchronous functions run on a blocking thread: `blocking` takes the clock reading once, runs the handler, and turns an `ApiError` into a response (`crates/stratum-controller/src/api/mod.rs:54`). Authentication lives in `RequestCtx`, which holds the validated `Host`, the method, path, query and buffered body, and the two credential headers. The request policy that fills it is `admit`: it refuses a Host that is not a loopback address and an Origin that differs from the Host (`crates/stratum-controller/src/api/policy.rs:76`), requires JSON on any method that carries a body, rejects a declared length over the limit, and reads the body under a timeout before authentication (`crates/stratum-controller/src/api/policy.rs:122`). Every response, refused or not, then gets the security headers (`crates/stratum-controller/src/api/policy.rs:151`, `crates/stratum-controller/src/api/policy.rs:173`).

The routes' domain behaviour is covered elsewhere: admission and members in ND-05 (held), backups in ND-07, work in WK-02, federation in FD-02. D03 sets admission, D06 the transactional store behind every mutation, and D08 the operations surface (health, readiness, audit).

## For the business

A node answers on four private doors, and each door has its own list of questions it will answer. The operator's door is on the machine itself and accepts only signed instructions from the node's administrator, apart from a few open pages (is it alive, is it ready, what settings exist, the setup page). Members' tools use a second door that the sync gate passes them through. The gate itself and the pod proxy use two more doors that nobody else can reach.

Every instruction that changes something is signed and carries a one-time operation number, so sending the same instruction twice gives the same answer rather than doing it twice, even if the second send arrives after its signature would normally have expired. The setup page never handles a private key: it shows the settings, previews a change, and prints the commands to run on the administrator's own machine.

## ND-08.1 Route table by caller

```mermaid
flowchart TB
    subgraph LB["Loopback router: mod.rs"]
        OPEN["open: healthz, readyz, setup page and assets,<br/>config schema, preview before binding<br/>mod.rs:177"]
        BOOT["bootstrap: challenge, claim<br/>mod.rs:185"]
        ADM["administrator: config, apply, audit, backup,<br/>invitations, members, lifecycle<br/>mod.rs:187"]
        MERGED["merged routers: catalogue, workspace,<br/>federation, backups<br/>mod.rs:208"]
    end
    subgraph TS["tenant.sock: tenant.rs"]
        T1["admission: notice, redeem, operation, confirm<br/>tenant.rs:331"]
        T2["member routes merged: installations, sessions,<br/>memory, steward<br/>tenant.rs:335"]
    end
    subgraph GS["gate.sock: gate.rs"]
        G1["GET internal directory, HEAD is 405<br/>gate.rs:320"]
    end
    subgraph PS["proxy.sock: proxy.rs"]
        P1["leases, exchange, results, secret release<br/>proxy.rs:57"]
    end
    FB["every other path or method: 404<br/>mod.rs:212"]
    OPEN --> FB
    ADM --> FB
    T2 --> FB
    G1 --> FB
    P1 --> FB
```

**What it shows.** The four routers and what each serves. The loopback router carries about thirty routes directly and merges four more modules; the other three routers are small and fixed.

**Why it is this way.** Separating the routers by socket means that the gate and the proxy, which are the least-trusted callers, can reach only their own routes. The proxy and egress routers are wrapped in `internal_socket`, which pauses the head deadline for the long poll and adds the security headers (`crates/stratum-controller/src/api/mod.rs:153`). The proxy comment is explicit: never put these routes on the loopback or tenant router (`crates/stratum-controller/src/api/proxy.rs:9`).

The loopback and tenant routers answer a wrong method as 404 (`crates/stratum-controller/src/api/mod.rs:213`, `crates/stratum-controller/src/api/tenant.rs:340`), while the gate socket answers `HEAD` on its one route as 405 with `Allow: GET`, because axum would otherwise run the `GET` handler and record a gate report (`crates/stratum-controller/src/api/gate.rs:297`, `crates/stratum-controller/src/api/gate.rs:300`), and the proxy socket answers `HEAD` on the lease route as 405 (`crates/stratum-controller/src/api/proxy.rs:57`).

**Invariant:** the tenant socket authenticates every request itself, whatever the gate checked before forwarding it (`crates/stratum-controller/src/api/tenant.rs:5`).

The browser session path (D28) is the one request on `tenant.sock` that carries no signature. `POST /api/v1/sessions/attach` is signed as before and mints a single-use ticket, recording the browser origin the gate attested in a header of its own (`crates/stratum-controller/src/api/sessions.rs:460`). A WebSocket upgrade of `/api/v1/sessions/stream` with no `Authorization` but with that origin header is authenticated by the ticket instead: the controller refuses an origin that is neither the canonical origin nor listed in `node.session_browser_origins`, takes the ticket from `Sec-WebSocket-Protocol`, and redeems it only for the origin it was minted for (`crates/stratum-controller/src/api/sessions.rs:760`, `:773`, `:790`).

## ND-08.2 Request context and authentication

```mermaid
sequenceDiagram
    participant H as handler<br/>mod.rs:87
    participant CX as authenticate_mutation<br/>context.rs:106
    participant VR as verify<br/>context.rs:67
    participant ST as store
    H->>CX: store, now, authorise function
    CX->>VR: verify now
    VR->>VR: URL is origin plus path plus query, never from the token (context.rs:59)
    alt signature and time are good
        VR-->>CX: VerifiedRequest
        CX->>CX: authorise signer (context.rs:118)
        CX->>ST: stored response for this event id (context.rs:120)
        alt seen before
            CX-->>H: Stored, return the same bytes
        else new
            CX-->>H: Fresh, go on to the mutation
        end
    else created too long ago or too far ahead
        CX->>VR: verify again at the request's own created_at (context.rs:129)
        CX->>ST: stored response, only if the signer is still authorised (context.rs:131)
        CX-->>H: Stored, or refuse with the time error
    else any other failure
        CX-->>H: 401 with the check that failed (context.rs:76)
    end
    Note over H,ST: INVARIANT: an administrator route also needs<br/>the signer to be the bound administrator, context.rs:192
```

**What it shows.** How a signed mutation is admitted. A resend is answered from the stored response for its event id, even when its clock window has passed, but only if the signer is still authorised. A new request returns `Fresh` and the handler continues to the store's mutation entry point, which owns operation-id retry and staleness (ND-04).

**Why it is this way.** Idempotent resend is how a client recovers from a lost response without redoing a change, and the double check (signature at the original time, authorisation now) means a stored answer is never given to someone who has since lost the right to see it. The signature verifier itself is ND-02.2.

**Invariant:** `Debug` on a request context prints the authorisation as `<present>` and the bootstrap token as `<redacted>` (`crates/stratum-controller/src/api/context.rs:46`).

**Open:** the stale-resend path calls `authorise` and then looks up the stored response, so a request outside the clock window by a signer who is no longer authorised returns the time error rather than a 403 (`crates/stratum-controller/src/api/context.rs:129`); the record does not say whether the two should differ.

## ND-08.3 Error mapping

```mermaid
flowchart TB
    SRC["handler returns ApiError<br/>mod.rs:54"]
    SHAPE["body: error with code, message and optional errors list<br/>error.rs:16"]
    PLAIN["plain kinds: 400 bad_request, 401 unauthorized,<br/>403 forbidden, 404 not_found, 409 conflict<br/>error.rs:78"]
    CODED["shared ErrorCode: status from the code itself<br/>error.rs:58"]
    SPEC["specific: 413 payload too large, 408 timeout,<br/>415 media type, 422 invalid, 429 too many challenges<br/>error.rs:129"]
    RETRY["Retry-After header when retryable<br/>error.rs:316"]
    OUT["JSON response, content type application/json<br/>error.rs:324"]
    PANIC["a panicking handler thread becomes 500 internal<br/>mod.rs:62"]
    SRC --> SHAPE
    SHAPE --> PLAIN
    SHAPE --> CODED
    SHAPE --> SPEC
    PLAIN --> OUT
    CODED --> OUT
    SPEC --> OUT
    RETRY --> OUT
    SRC --> PANIC
```

**What it shows.** Every error a handler returns becomes the same JSON shape, with the status taken from one of three places: a plain constructor for the common statuses, a shared `ErrorCode` whose status is defined once in the node-core crate (ND-02.5), or a specific constructor for the statuses the request policy and the validators use.

**Why it is this way.** Messages are fixed strings or built from typed errors whose `Display` carries no request content and no secret, so a refusal can be logged (documented at `crates/stratum-controller/src/api/error.rs:11`). A thread failure inside `blocking` becomes an internal error rather than an unhandled panic (`crates/stratum-controller/src/api/mod.rs:62`).

**Invariant:** `ApiError::coded` takes its HTTP status from `ErrorCode::status`, and falls back to 500 only if the number is not a valid status (`crates/stratum-controller/src/api/error.rs:60`).

## ND-08.4 Setup and claim

```mermaid
sequenceDiagram
    participant OP as operator browser
    participant SP as page<br/>setup.rs:138
    participant PV as preview<br/>public.rs:153
    participant CH as challenge and claim<br/>mod.rs:185
    OP->>SP: GET setup (mod.rs:179)
    SP-->>OP: status unconfigured or ready, head revision, bootstrap token file name (setup.rs:150)
    Note over SP: the page never shows a configuration value,<br/>an absolute path, or handles a private key, setup.rs:134
    OP->>PV: POST config preview with changes (mod.rs:184)
    Note over PV: open until an administrator is bound,<br/>then needs the administrator, public.rs:161
    PV-->>OP: text, diff, changes, strictest apply class, errors (public.rs:187)
    OP->>CH: POST bootstrap challenge, then claim (mod.rs:185)
    Note over CH: signed on the administrator's own machine,<br/>the page only prints the command, setup.rs:171
```

**What it shows.** The three steps of first-time setup from the browser's side. The page lists the settings and previews edits against the head revision, and the claim itself is made by the command line on a machine that holds the administrator key.

**Why it is this way.** The page runs inside a node that is not yet trusted to hold a key, so it only prepares the claim. Preview adds one check the pure validator cannot make: it knows the host's own addresses and refuses a LAN range that holds one (`crates/stratum-controller/src/api/public.rs:171`, `crates/stratum-controller/src/api/public.rs:176`). The challenge handler refuses once an administrator is bound and refuses a base revision that is not the head (`crates/stratum-controller/src/api/bootstrap.rs:53`). The claim handler authenticates the signed request, checks the challenge nonce and the bootstrap token through the store, and applies the same LAN-range rule to the first configuration (`crates/stratum-controller/src/api/bootstrap.rs:126`, `crates/stratum-controller/src/api/bootstrap.rs:147`, `crates/stratum-controller/src/api/bootstrap.rs:162`).

Until an administrator is bound, preview is open on the loopback address (D02's local bootstrap); afterwards it requires the administrator (`crates/stratum-controller/src/api/public.rs:161`). It is read-only and returns no stored value.

## ND-08.5 Public readiness view

```mermaid
flowchart TB
    RQ["GET readyz, no signature<br/>public.rs:66"]
    POD["pod server health and free space<br/>public.rs:27"]
    SIG["signer list and reconcile if needed<br/>public.rs:77"]
    DEG{"degraded set not empty,<br/>or pod degrades, or signer not clean?<br/>public.rs:119"}
    D503["degraded, HTTP 503<br/>public.rs:120"]
    BND{"administrator bound?"}
    READY["ready, 200<br/>public.rs:122"]
    UNC["unconfigured, 200<br/>public.rs:124"]
    WORK["runner and proxy facts added,<br/>may turn it degraded<br/>public.rs:128"]
    BODY["body: status, version, image digests,<br/>head and active revision, public config hash,<br/>node did, restored, pod, signer, build<br/>public.rs:131"]
    RQ --> POD
    RQ --> SIG
    POD --> DEG
    SIG --> DEG
    DEG -- yes --> D503
    DEG -- no --> BND
    BND -- yes --> READY
    BND -- no --> UNC
    D503 --> WORK
    READY --> WORK
    UNC --> WORK
    WORK --> BODY
```

**What it shows.** How `/readyz` decides its status. The pod server is probed for open registration or an unpinned version, the signer for key reconciliation, and the controller's own degraded set (audit, projection, signer) is read. Only then does the bound-administrator check pick `ready` over `unconfigured`.

**Why it is this way.** Readiness is the one open route that reports operational facts, so it reports hashes and digests and never a secret reference (the public configuration hash is ND-03.4). Readiness only tries the writer lock when it reconciles; if a backup holds it, the key sync worker does the work instead (`crates/stratum-controller/src/keysync.rs`, noted at `crates/stratum-controller/src/api/public.rs:71`).

**Invariant:** the `/readyz` body carries the public configuration hash only once a revision is active (`crates/stratum-controller/src/api/public.rs:127`).
