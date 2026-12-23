---
id: ES-02
title: One request end to end
area: estate
governing: [docs/design/ADR.md, docs/design/DDD.md]
adrs: [D03, D04, D10]
sources:
  - crates/stratum-gate/src/lib.rs
  - crates/stratum-gate/src/handler.rs
  - crates/stratum-gate/src/upstream.rs
  - crates/stratum-gate/src/replay.rs
  - crates/stratum-gate/src/budget.rs
  - crates/stratum-gate/src/directory.rs
  - crates/stratum-node-core/src/request.rs
  - crates/stratum-web-core/src/sign.rs
  - crates/stratum-pod-launch/src/lib.rs
  - crates/stratum-pod-proxy/src/handler.rs
  - crates/stratum-pod-proxy/src/view.rs
  - crates/stratum-pod-proxy/src/limits.rs
  - crates/stratum-signer/src/server.rs
  - crates/stratum-signer/src/custody.rs
  - crates/stratum-signer/src/client.rs
  - deploy/Dockerfile
  - docs/design/ADR.md
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---
## For developers

Two requests are traced here. A member's signed read or write enters through the gate, which decides in a fixed order whether it may reach the member's pod. A job's write enters through a per-lease Unix socket on the pod proxy, which has the signer sign it as an application key and then sends it through the gate like any other request. The gate is the only door to the pod; the pod server runs as an unmodified third-party binary started by a launcher that clears its environment (`crates/stratum-pod-launch/src/lib.rs:195`).

The decisions are D04 (resource authority: the gate in front of the pod server, and signing custody, `docs/design/ADR.md:28`), D03 (admission and membership, `docs/design/ADR.md:27`) and D10 (the `did:nostr` principal, `docs/design/ADR.md:38`). The topic does not cover the admission, tenant, steward or web routes of the gate, which classification separates from pod routes (`crates/stratum-gate/src/handler.rs:785`), and it leaves the controller's side of the lease exchange to the node topics.

## For the business

A member's request is a signed message, and the node decides whether to pass it on before the member's data is touched. The checks run cheapest first, so a stranger is turned away before any expensive work. When a background job needs to read or write the member's files, it does not hold the member's key. It asks a small local service, which signs for it only while a window for that job is open, and the signed request then goes through the same door as everyone else's. Each stage keeps only what it needs, and a failure at any stage returns a clear refusal rather than a partial result.

## ES-02.1 A member's request through the gate

```mermaid
sequenceDiagram
    autonumber
    participant CL as member client
    participant GT as handle<br/>crates/stratum-gate/src/handler.rs:889
    participant PD as pod<br/>crates/stratum-gate/src/handler.rs:1438
    participant NC as UnverifiedRequest<br/>crates/stratum-node-core/src/request.rs:427
    participant UP as exchange<br/>crates/stratum-gate/src/upstream.rs:140
    participant PS as pod server
    CL->>GT: signed GET or PUT on a pod path
    GT->>GT: classify the route, judge origin and CORS (crates/stratum-gate/src/handler.rs:906)
    GT->>PD: pod route on the member listener (crates/stratum-gate/src/handler.rs:934)
    PD->>NC: parse the Authorization value (crates/stratum-gate/src/handler.rs:1484)
    PD->>PD: membership of the claimed author (crates/stratum-gate/src/handler.rs:1512)
    PD->>NC: verify without body (crates/stratum-gate/src/handler.rs:1529)
    NC-->>PD: signer, event id, created_at (request.rs:517)
    PD->>PD: owner standing, rate peek, body size, quota (crates/stratum-gate/src/handler.rs:1536)
    PD->>PD: read body under budget (crates/stratum-gate/src/handler.rs:1616)
    PD->>PD: write permit, replay reservation (crates/stratum-gate/src/handler.rs:1630)
    PD->>UP: build request, send once (crates/stratum-gate/src/handler.rs:1700)
    UP->>PS: forwarded fields only plus the original Authorization
    PS-->>UP: answer
    UP-->>PD: answer head and body
    PD-->>CL: confined answer with three fixed fields (crates/stratum-gate/src/handler.rs:1720)
    Note over PD: INVARIANT: the replay reservation is taken last,<br/>after every refusal, crates/stratum-gate/src/handler.rs:1645
```

**What it shows.** The gate parses the request head, picks a route, and for a pod route runs the eleven-step ladder in one function. The original `Authorization` value is forwarded to the pod server together with a fixed list of other fields (`crates/stratum-gate/src/handler.rs:367`). The answer is confined to a list of relayed fields and gains three fixed security fields (`crates/stratum-gate/src/handler.rs:1720`).

**Why it is this way.** D04 puts a thin gate in front of the pod server, verifying the request far enough to identify the requester, enforcing membership for owner and requester, then forwarding the original `Authorization` header (`docs/design/ADR.md:28`). The decisions are kept in one function, in the contract's order, and the lint exception says so (`crates/stratum-gate/src/handler.rs:1431`).

**Invariant:** the exchange with the pod runs in a spawned task that holds the write permit, the body reservations and the request until it ends, and marks the node unanswered if the exchange failed after a permit was taken (`crates/stratum-gate/src/handler.rs:1699-1708`).

## ES-02.2 The refusal ladder in order

```mermaid
flowchart TB
    S1["1 to 2: route, host, origin, CORS<br/>crates/stratum-gate/src/handler.rs:906"]
    S3["3: directory lease current, else 503<br/>crates/stratum-gate/src/handler.rs:1449"]
    S4["4: method allowed, else 405<br/>crates/stratum-gate/src/handler.rs:1454"]
    S5["5: Authorization is a well-formed event, else 401<br/>crates/stratum-gate/src/handler.rs:1480"]
    S6["6: claimed author admitted, else 403<br/>crates/stratum-gate/src/handler.rs:1490"]
    S7["7: signature, kind, tags, URL, method, time, else 401<br/>crates/stratum-gate/src/handler.rs:1526"]
    S8["8: pod owner standing, else 403 or 404<br/>crates/stratum-gate/src/handler.rs:1533"]
    S9["9: body size, quota, budget, read body, write permit<br/>crates/stratum-gate/src/handler.rs:1572"]
    S10["10: replay reservation, else 401 or 503<br/>crates/stratum-gate/src/handler.rs:1632"]
    S11["11: build and send once<br/>crates/stratum-gate/src/handler.rs:1668"]
    PROF["unsigned profile read bypasses 5 to 10<br/>crates/stratum-gate/src/handler.rs:1476"]
    S1 --> S3 --> S4 --> S5 --> S6 --> S7 --> S8 --> S9 --> S10 --> S11
    S4 -.-> PROF
```

**What it shows.** Every refusal precedes the next, cheaper first. Membership of the claimed author (step 6) is judged before any signature work (step 7), so an unknown key costs the gate no cryptography. The unsigned profile read, on the member listener with no `Authorization` at all, branches off between steps 4 and 5 (`crates/stratum-gate/src/handler.rs:1476`).

**Why it is this way.** The same ordering rationale is written for the tenant route: a token is taken from a member's bucket only after the signature, so no one can spend a member's tokens by naming their key (`crates/stratum-gate/src/handler.rs:1144`).

**Debt:** the pod function carries two `expect` attributes for too many lines and too many arguments (`crates/stratum-gate/src/handler.rs:1431`), and the handler file is 2,516 lines, so the ladder's contract and its code sit far apart in one file.

## ES-02.3 What is signed and who verifies it

```mermaid
flowchart TB
    subgraph SIGN["Signing side"]
        TPL["EventTemplate: kind, tags u method payload nonce<br/>crates/stratum-web-core/src/sign.rs:59"]
        AUT["authorise: the signed event must equal the template and the expected key<br/>crates/stratum-web-core/src/sign.rs:173"]
        NIP["signer sign_nip98: same tags, nonce from getrandom<br/>crates/stratum-signer/src/custody.rs:814"]
    end
    subgraph GATE["Gate, first check"]
        PRF["check_profile: id, signature, kind, tags, URL, method<br/>crates/stratum-node-core/src/request.rs:537"]
        WIN["check_window: created_at within clock skew<br/>crates/stratum-node-core/src/request.rs:591"]
        CLM["claimed_payload: a claim, not a proof<br/>crates/stratum-node-core/src/request.rs:344"]
    end
    subgraph TEN["Tenant and admission routes"]
        CMP["gate compares payload tag to body SHA-256<br/>crates/stratum-gate/src/handler.rs:1230"]
    end
    POD["pod server verifies the forwarded header itself"]
    TPL --> AUT
    AUT --> PRF
    NIP --> PRF
    PRF --> WIN
    WIN --> CLM
    CLM --> CMP
    PRF --> POD
```

**What it shows.** Both signing paths produce the same event shape: a kind, a URL tag, a method tag, a payload tag exactly when there is a body, and a nonce. The gate verifies everything except the body, and the result is documented as proving who signed, never what was sent (`crates/stratum-node-core/src/request.rs:344`). The browser-side signer refuses an event that differs from its template in kind, time, tags or content, or that was signed by another key (`crates/stratum-web-core/src/sign.rs:173`).

**Why it is this way.** D04 describes the same split. Splitting verification lets the gate decide by signer before it holds the body, and the body check follows only where the gate holds the whole body: the tenant and admission routes (`crates/stratum-gate/src/handler.rs:1227`, `docs/design/ADR.md:28`).

**Open:** on the pod route the gate verifies without the body (`crates/stratum-gate/src/handler.rs:1529`) and no comparison of the `payload` tag to the held body appears in that function, so the body digest on pod writes is checked by the pod server alone, a third-party binary the gate does not control. The gate documents that it is trusted for membership, route confinement and header filtering only, and that the pod server verifies every signature and access rule again (`crates/stratum-gate/src/lib.rs:7-9`).

## ES-02.4 A job's write from lease socket to pod

```mermaid
sequenceDiagram
    autonumber
    participant JB as job container
    participant PP as pod_route<br/>crates/stratum-pod-proxy/src/handler.rs:284
    participant LK as look_up<br/>crates/stratum-pod-proxy/src/handler.rs:104
    participant SG as sign<br/>crates/stratum-pod-proxy/src/handler.rs:527
    participant SC as sign_nip98<br/>crates/stratum-signer/src/custody.rs:814
    participant GT as pod<br/>crates/stratum-gate/src/handler.rs:1438
    JB->>PP: PUT on the lease socket with the lease secret
    PP->>LK: lease present and unexpired (crates/stratum-pod-proxy/src/handler.rs:104)
    LK-->>PP: held view and lease record
    PP->>PP: Bearer secret hash compare (crates/stratum-pod-proxy/src/handler.rs:114)
    PP->>PP: lease state started, grant covers path and method (crates/stratum-pod-proxy/src/handler.rs:174)
    PP->>PP: body cap, byte reservation, token bucket (crates/stratum-pod-proxy/src/handler.rs:284)
    PP->>PP: read body, second look at the lease (crates/stratum-pod-proxy/src/handler.rs:284)
    PP->>SG: sign method, path, body digest for a PUT
    SG->>SC: nip98 request over the signer app socket
    SC-->>SG: Nostr header, or key_disabled, no_window, outside_pod
    SG-->>PP: authorization
    PP->>GT: request built from parsed parts, sent to the gate
    GT-->>PP: answer
    PP-->>JB: allowed fields only
    Note over PP: INVARIANT: the upstream request is built from parsed parts only,<br/>job headers limited to three, crates/stratum-pod-proxy/src/handler.rs:578
```

**What it shows.** The proxy owns the lease socket for one lease. It checks the lease secret, the lease state and the grant for the path before reading the body, and checks the lease again after the body, because a revoke may have landed meanwhile. It then asks the signer for an authorisation, which the signer gives only for an enabled application key with an open window for that lease (`crates/stratum-signer/src/custody.rs:838-846`). The signed request goes to the gate, where the application key is admitted on the proxy listener only (`crates/stratum-gate/src/handler.rs:1499`).

**Why it is this way.** D04 gives the signer only node and application keys, never tenant keys (`docs/design/ADR.md:28`), and D05 rejects raw signer access for jobs because it hinders revocation (`docs/design/ADR.md:29`). The built request carries only `Content-Type`, `If-Match` and `If-None-Match` from the job (`crates/stratum-pod-proxy/src/handler.rs:578`).

**Invariant:** the secret is compared by hash in constant time against this lease's stored hash only (`crates/stratum-pod-proxy/src/handler.rs:114`).

## ES-02.5 Where each hop holds state

```mermaid
flowchart TB
    subgraph G["Gate process"]
        DIR["directory and lease clock<br/>crates/stratum-gate/src/directory.rs:566"]
        RPL["replay cache, bounded, no eviction<br/>crates/stratum-gate/src/replay.rs:59"]
        BUD["body budget, reservations<br/>crates/stratum-gate/src/budget.rs:16"]
        SEC["no durable state: mounts the run volume only<br/>deploy/Dockerfile:217"]
    end
    subgraph P["Pod proxy process"]
        VW["held views by lease<br/>crates/stratum-pod-proxy/src/view.rs:134"]
        LM["limiter: per lease bytes and per key tokens<br/>crates/stratum-pod-proxy/src/limits.rs:118"]
    end
    subgraph S["Signer process"]
        WND["per key map of lease to window end<br/>crates/stratum-signer/src/custody.rs:125"]
    end
    PODS["pod server: member data, the only durable state on this path"]
    G --> PODS
    P --> G
    S --> P
```

**What it shows.** Each hop holds only what its decision needs. The gate keeps a directory snapshot with a lease clock, the replay cache and the body budget. The proxy keeps held views and limiters. The signer keeps signing windows. Only the pod holds member data.

**Why it is this way.** The gate image is described as holding nothing durable (`deploy/Dockerfile:217`), which makes a gate restart cheap. The replay cache is bounded and refuses a new event when full rather than evict a live entry (`crates/stratum-gate/src/replay.rs:1`).


## ES-02.6 The same request failing at each layer

```mermaid
sequenceDiagram
    autonumber
    participant JB as job
    participant PP as pod_route<br/>crates/stratum-pod-proxy/src/handler.rs:284
    participant SC as sign_nip98<br/>crates/stratum-signer/src/custody.rs:814
    participant GT as pod<br/>crates/stratum-gate/src/handler.rs:1438
    participant PS as pod server
    JB->>PP: write with a wrong secret
    PP-->>JB: 401, crates/stratum-pod-proxy/src/handler.rs:143
    JB->>PP: write outside any grant
    PP-->>JB: outside_grant, crates/stratum-pod-proxy/src/handler.rs:294
    PP->>SC: sign for a lease with no open window
    SC-->>PP: 403 no_window (custody.rs:847)
    PP-->>JB: lease starting, retryable (crates/stratum-pod-proxy/src/handler.rs:561)
    PP->>GT: signed write
    GT-->>PP: refusal at a ladder step, for example replay (crates/stratum-gate/src/handler.rs:1652)
    GT->>PS: write forwarded
    PS-->>GT: 401 from the pod server
    GT-->>PP: relayed
    PP-->>JB: pod_auth_refused (crates/stratum-pod-proxy/src/handler.rs:332)
    Note over PP: a 401 from the gate itself is logged as an error<br/>and relayed as it is, crates/stratum-pod-proxy/src/handler.rs:334
```

**What it shows.** A failure is turned into a different answer at each hop. The proxy answers its own checks directly, maps signer refusals to retryable or final answers, and distinguishes a 401 from the pod server from a 401 from the gate (`crates/stratum-pod-proxy/src/handler.rs:516`).

**Why it is this way.** A closed signing window is retryable because a signer restart closes every window until the controller reopens it (`crates/stratum-pod-proxy/src/handler.rs:556`).

**Debt:** the proxy relays a 401 from the gate unchanged and only logs it, since the proxy built the request and should never see one (`crates/stratum-pod-proxy/src/handler.rs:334-337`).
