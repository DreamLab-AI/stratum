---
id: GT-01
title: The gate's request pipeline
area: gate
governing: [docs/crates/stratum-gate.md, docs/design/ADR.md]
adrs: [D03, D04, D28]
sources:
  - crates/stratum-gate/src/lib.rs
  - crates/stratum-gate/src/main.rs
  - crates/stratum-gate/src/http.rs
  - crates/stratum-gate/src/handler.rs
  - crates/stratum-gate/src/wire.rs
  - crates/stratum-gate/src/upstream.rs
  - crates/stratum-gate/src/directory.rs
  - crates/stratum-gate/src/poller.rs
  - crates/stratum-gate/src/web.rs
  - crates/stratum-gate/src/ratelimit.rs
  - crates/stratum-controller/src/api/sessions.rs
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---
## For developers

`stratum-gate` is the only listener a remote caller reaches on a node with members (D04, `docs/crates/stratum-gate.md`). This topic follows one request from the accepted socket to the forwarded upstream call: the HTTP grammar, route classification, the member-directory checks, the pod-route decision sequence and the two header filters. Replay, rate limits, byte budgets and streaming are in GT-02. The front page the gate serves from memory is only touched here at classification (`crates/stratum-gate/src/web.rs:180`); its build is GT-05.

The shape to hold in mind: one task per connection (`crates/stratum-gate/src/lib.rs:1216`), one parse per request head (`crates/stratum-gate/src/handler.rs:668`), one classification into five route kinds (`crates/stratum-gate/src/handler.rs:785`), then a per-route function. The gate keeps no key and no database. Its only authority is an in-memory copy of the member directory, which a background poller refreshes from the controller over `gate.sock` (`crates/stratum-gate/src/poller.rs:113`).

Not covered: the admission, steward and tenant route bodies beyond how they are classified, and the CORS preflight answer (`crates/stratum-gate/src/handler.rs:969`).

## For the business

Every request from the outside world, signed or not, reaches the node through one narrow front door. The door checks that the caller is a current member, that the request is asking for something the node offers and that it is asking in the right way, before anything is passed to the member's storage. The storage then checks the caller's signature and access rules again, so a mistake at the door does not on its own open anything. One exception is a browser page attaching to a member's workspace session: the door lets that connection through on a single-use ticket bound to the page's site, and the node's controller, which issued the ticket, checks it.

The door keeps no member data of its own. It holds a short-lived copy of the member list from the node's controller. If the controller is away for more than five minutes the door stops serving members and says so, rather than relying on a list that may have changed. A restart of the controller does not interrupt the door.

## GT-01.1 Pipeline stages

```mermaid
flowchart TB
    A["accept_loop<br/>one task per connection<br/>crates/stratum-gate/src/lib.rs:1216"]
    B["read_head, 16 KiB cap<br/>crates/stratum-gate/src/handler.rs:656"]
    C["parse_request_head<br/>crates/stratum-gate/src/handler.rs:668"]
    D["handle: classify<br/>crates/stratum-gate/src/handler.rs:889"]
    E{"directory held?<br/>crates/stratum-gate/src/handler.rs:921"}
    F["check_host_origin<br/>crates/stratum-gate/src/handler.rs:924"]
    G["preflight 2a<br/>crates/stratum-gate/src/handler.rs:930"]
    H["route function<br/>pod, admission, steward, tenant, web<br/>crates/stratum-gate/src/handler.rs:933"]
    R["Refusal written, connection closed<br/>crates/stratum-gate/src/handler.rs:683"]
    A --> B --> C
    C -->|"grammar error"| R
    C --> D --> E
    E -->|"none: 503 no_directory"| R
    E --> F
    F -->|"421 or 403"| R
    F --> G
    G -->|"preflight refused: 403"| R
    G -->|"preflight answered: 204"| B
    G --> H
    H -->|"Stop::Refuse"| R
    H -->|"answer relayed"| B
```

**What it shows.** A connection is read head by head. Each head is parsed, classified, tested against the directory and routed. Any refusal ends the connection, while a relayed answer returns the connection to the read loop for keep-alive.

**Why it is this way.** D04 makes the gate a separate binary so controller restarts do not interrupt pod traffic, and the doc orders the refusals so the cheapest and least revealing come first (`docs/crates/stratum-gate.md`). Classification runs before the directory test so that the web page and a malformed pod path get their own answers, then the directory is required "as decision 3 would" (`crates/stratum-gate/src/handler.rs:916`).

**Invariant:** a request for `/` or anything at or under `/_stratum` ends in classification and never reaches a later branch, so no upstream sees such a path (`crates/stratum-gate/src/handler.rs:791`).

## GT-01.2 HTTP grammar refusals

```mermaid
flowchart TB
    S["head bytes"] --> L{"over 16 KiB?<br/>crates/stratum-gate/src/http.rs:210"}
    L -->|yes| X1["HeadTooLarge"]
    L -->|no| C{"CR or LF outside a CRLF pair?<br/>crates/stratum-gate/src/http.rs:213"}
    C -->|yes| X2["BareLineFeed"]
    C -->|no| F{"folded line or bad field?<br/>crates/stratum-gate/src/http.rs:219"}
    F -->|yes| X3["Folded or HeaderField"]
    F -->|no| D{"host, authorization, content-length,<br/>content-type or origin twice?<br/>crates/stratum-gate/src/http.rs:290"}
    D -->|yes| X4["Duplicate"]
    D -->|no| T{"transfer-encoding present?<br/>crates/stratum-gate/src/http.rs:295"}
    T -->|yes| X5["TransferEncoding"]
    T -->|no| U{"expect, or upgrade other than<br/>a websocket on the session stream?<br/>crates/stratum-gate/src/http.rs:298"}
    U -->|yes| X6["UpgradeOrExpect"]
    U -->|no| H{"connection token other than<br/>keep-alive or close, or no host?<br/>crates/stratum-gate/src/http.rs:308"}
    H -->|yes| X7["Connection or MissingHost"]
    H -->|no| M{"PUT without length, or GET HEAD<br/>DELETE with a body?<br/>crates/stratum-gate/src/http.rs:327"}
    M -->|yes| X8["PutWithoutLength or UnexpectedBody"]
    M -->|no| Q{"query outside the pod query grammar?<br/>crates/stratum-gate/src/http.rs:335"}
    Q -->|yes| X9["Query"]
    Q -->|no| OK["RequestHead accepted"]
```

**What it shows.** The refusals of the strict HTTP/1.1 reader in the order the parser applies them. Every one becomes a 400 with the decision `grammar` and ends the connection.

**Why it is this way.** The gate treats every byte as hostile (`docs/crates/stratum-gate.md`), so ambiguities that enable request smuggling are refused rather than interpreted: bare line feeds, folded lines, duplicate framing fields and `Transfer-Encoding`.

**Drift:** the `GrammarError::UpgradeOrExpect` documentation says any `Upgrade` or `Expect` field is refused (`crates/stratum-gate/src/http.rs:80`), while the parser admits `Upgrade: websocket` on a `GET` of the session stream target (`crates/stratum-gate/src/http.rs:303`).

## GT-01.3 Route confinement

```mermaid
flowchart TB
    P["path and target"] --> W{"WebSurface.owns<br/>slash or under /_stratum<br/>crates/stratum-gate/src/handler.rs:791"}
    W -->|yes| W2["resolve exact page or asset<br/>else 404 not_found<br/>crates/stratum-gate/src/web.rs:192"]
    W -->|no| T{"is_tenant_route<br/>crates/stratum-gate/src/handler.rs:801"}
    T -->|yes| TR["Route::Tenant"]
    T -->|no| S{"target equals steward target<br/>crates/stratum-gate/src/handler.rs:805"}
    S -->|yes| SR["Route::Steward"]
    S -->|no| A{"prefix /api/v1/admission/<br/>crates/stratum-gate/src/handler.rs:809"}
    A -->|"name on the list"| AR["Route::Admission"]
    A -->|"other name"| N1["404 not_found"]
    A -->|no| PP{"PodPath::parse<br/>crates/stratum-gate/src/handler.rs:817"}
    PP -->|ok| POD["Route::Pod, owner recorded"]
    PP -->|"not a pod path"| N2["404 not_found"]
    PP -->|"pod path, bad shape"| B4["400 path_shape"]
```

**What it shows.** Classification is an allow-list in a fixed order. Anything not recognised is a 404 and is never forwarded. A path that starts like a pod path but is malformed is a 400 and still counts as a pod route for CORS purposes.

**Why it is this way.** The gate is trusted to confine callers to pod and admission routes (`docs/crates/stratum-gate.md`). The admission allow-list names routes exactly "however well formed" a different name is (`crates/stratum-gate/src/handler.rs:809`).

**The browser session path (D28).** Two tenant targets behave differently for a browser. `POST /api/v1/sessions/attach` is a CORS route of its own, judged against `node.session_browser_origins` rather than `node.browser_origins` (`crates/stratum-gate/src/handler.rs:843`, `:170`). A WebSocket upgrade of `/api/v1/sessions/stream` that carries no `Authorization` and whose `Origin` is the canonical origin or a listed session browser origin skips the gate's membership and signature checks (`crates/stratum-gate/src/handler.rs:1195`, `:1244`): the gate requires a well-formed ticket in `Sec-WebSocket-Protocol` (`:1262`), counts the upgrade against a gate-wide per-minute limit (`:1272`, `crates/stratum-gate/src/ratelimit.rs:531`) and forwards it with the origin in a header of its own (`crates/stratum-gate/src/handler.rs:1315`). The controller then redeems the ticket only for the origin it was minted for (`crates/stratum-controller/src/api/sessions.rs:431`). `check_host_origin` admits a listed session browser origin on that target only (`crates/stratum-gate/src/handler.rs:869`).

**Invariant:** the web surface compares the target byte for byte, so a query, another build identifier, an encoded character or a trailing slash names nothing (`crates/stratum-gate/src/web.rs:192`).

## GT-01.4 Directory refresh and lease

```mermaid
sequenceDiagram
    autonumber
    participant PL as poller run<br/>crates/stratum-gate/src/poller.rs:113
    participant CT as controller gate.sock
    participant ST as state apply<br/>crates/stratum-gate/src/directory.rs:612
    participant RQ as pod handler<br/>crates/stratum-gate/src/handler.rs:1438
    PL->>PL: read monotonic clock before sending (poller.rs:123)
    PL->>CT: GET internal directory with gate id, wait 30, epoch, after (poller.rs:58)
    CT-->>PL: directory answer, long poll up to 45 s deadline (poller.rs:40)
    PL->>ST: apply directory, sent (poller.rs:132)
    Note over ST: lease runs from the sending, not the answer<br/>lease_until = sent + lease_secs (directory.rs:619)
    Note over ST: INVARIANT: an answer naming more than 300 s is held for 300 s (directory.rs:32)
    RQ->>ST: lease_current (handler.rs:1451)
    ST-->>RQ: false if no directory or monotonic now at or past lease_until (directory.rs:566)
    PL->>PL: on failure back off 100 ms doubling to the configured maximum (poller.rs:153)
    Note over PL: a lower revision in the same epoch is ignored (directory.rs:616)
```

**What it shows.** The poller long-polls the controller over a Unix socket. Each applied answer sets a lease measured from the moment the poll was sent. A request handler tests the lease at its start and again under the permit lock (`crates/stratum-gate/src/directory.rs:429`). A failed poll backs off and the lease simply runs out.

**Why it is this way.** Reading the clock before sending means the lease can only be shorter than the controller granted, never longer (`crates/stratum-gate/src/poller.rs:121`). The gate holds no state volume, so a stale directory is the failure to bound, and the answer is to refuse, 503, once it expires.

**Invariant:** pod traffic for members survives a controller restart shorter than the lease, and stops at the lease end (at most 300 s) because every pod request tests the lease first (`crates/stratum-gate/src/directory.rs:32`, `crates/stratum-gate/src/handler.rs:1451`).

## GT-01.5 Forwarding and header filtering

```mermaid
sequenceDiagram
    autonumber
    participant CL as caller
    participant PH as pod handler<br/>crates/stratum-gate/src/handler.rs:1438
    participant UP as exchange<br/>crates/stratum-gate/src/upstream.rs:140
    participant PS as pod server
    CL->>PH: signed request with any headers
    Note over PH: only Authorization plus six named fields are copied<br/>POD_FORWARDED (handler.rs:367, copy loop handler.rs:1670)
    PH->>UP: built from parsed parts, target without raw query reuse (handler.rs:1681)
    Note over UP: Host set to canonical authority, Connection close always (upstream.rs:78)
    UP->>PS: one HTTP request, one connection
    PS-->>UP: answer head and body
    UP-->>PH: Answer
    PH->>PH: confine_pod_answer keeps 20 fields, adds three (handler.rs:1869)
    Note over PH: POD_RELAYED_FIELDS allow-list (handler.rs:1752)
    PH-->>CL: relay drops hop-by-hop, cookies, CORS fields again (upstream.rs:210)
    Note over PH: DEBT: two filters apply in sequence, an allow-list then a deny-list (handler.rs:1869, http.rs:832)
```

**What it shows.** The request toward the pod server is built from parsed parts and a fixed header list, never a copy of the caller's head. The answer coming back passes an allow-list of twenty fields, three confining fields are added, and the relay applies a second, deny-list, filter while writing the head.

**Why it is this way.** Members can store arbitrary bytes under the same origin as the page, so a pod server must not be able to speak to the browser about that origin (`docs/crates/stratum-gate.md`, section "Why members' files may share the page's origin").

**Invariant:** every answer relayed from a pod carries exactly `X-Content-Type-Options: nosniff`, `Content-Security-Policy: sandbox` and `Cache-Control: no-store`, because the allow-list drops any pod-supplied copy before the three are appended (`crates/stratum-gate/src/handler.rs:1869`).

## GT-01.6 What the gate holds

```mermaid
flowchart TB
    subgraph held["held in memory, lost on restart"]
        D["directory and lease<br/>crates/stratum-gate/src/directory.rs:560"]
        BI["random boot identifier<br/>crates/stratum-gate/src/lib.rs:1054"]
        W["embedded web assets and build id<br/>crates/stratum-gate/src/web.rs:173"]
    end
    subgraph limits["fixed limits"]
        C["256 connections<br/>crates/stratum-gate/src/lib.rs:384"]
        HT["head 10 s, upstream 60 s<br/>crates/stratum-gate/src/lib.rs:495"]
    end
    subgraph not["not held"]
        K["no key, no database, no state volume<br/>docs/crates/stratum-gate.md"]
    end
    D --> BI --> W
    C --> HT
    held --> not
```

**What it shows.** The gate's whole state: the directory with its lease, a boot identifier chosen at start, the embedded page and its build identifier, plus connection and timeout limits. Replay cache and byte budgets are also memory-only and are described in GT-02.

**Why it is this way.** D04 gives the gate only the membership check, route confinement and header filtering (`docs/crates/stratum-gate.md`), leaving signature and access rules to the pod server so a gate compromise cannot widen what a member may do.

**Open:** nothing in the cited sources says what a node operator should observe to tell a lease expiry from a controller outage, beyond the 503 `gate_unavailable` refusal (`crates/stratum-gate/src/handler.rs:1451`).
