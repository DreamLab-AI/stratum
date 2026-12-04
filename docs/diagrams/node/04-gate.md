---
id: NODE-04
title: The stratum-gate request filter
area: node
governing: [docs/expectations/step-2.md, docs/design/ADR.md]
adrs: [D03, D04, D08]
sources:
  - crates/stratum-gate/src/lib.rs
  - crates/stratum-gate/src/main.rs
  - crates/stratum-gate/src/handler.rs
  - crates/stratum-gate/src/http.rs
  - crates/stratum-gate/src/directory.rs
  - crates/stratum-gate/src/poller.rs
  - crates/stratum-gate/src/replay.rs
  - crates/stratum-gate/src/budget.rs
  - crates/stratum-gate/src/upstream.rs
  - crates/stratum-gate/src/log.rs
  - crates/stratum-gate/src/ratelimit.rs
  - crates/stratum-gate/src/clock.rs
  - docs/expectations/step-2.md
  - docs/design/ADR.md
verified_commit: ac0750dff26258985cff322e888502238b845356
---
## For developers

`stratum-gate` is the unpublished crate and binary that owns the only listener a remote caller reaches (`crates/stratum-gate/src/lib.rs:1`). It holds no key, no database and no state volume: an in-memory copy of the member directory, a replay cache and a random boot identifier (`crates/stratum-gate/src/lib.rs:425`, `crates/stratum-gate/src/lib.rs:442`, `crates/stratum-gate/src/lib.rs:443`). It is trusted for three things only: the membership check, confining callers to pod and admission routes, and filtering headers (`docs/expectations/step-2.md:34`). The pod server verifies every signature and access rule again, and ADR D04 gives the gate its own binary so that controller restarts never interrupt pod traffic (`docs/design/ADR.md:10`).

Read this topic to learn: the order in which `pod` and `admission` in `crates/stratum-gate/src/handler.rs` actually take their decisions, compared with the contract's list; what the strict HTTP/1.1 reader refuses before any decision; how the member directory arrives by long poll and what a lease and an epoch do to it; how write permits, the pause and the taint rule let a backup know the gate is quiet; what the replay cache and the body budget reserve and when they give it back; what leaves for the pod server and what comes back; and what one request log line holds.

Each connection runs on its own task under a 256-permit accept loop (`crates/stratum-gate/src/lib.rs:469`). A request that passes every decision is forwarded once and never retried (`crates/stratum-gate/src/upstream.rs:111`). The directory client runs on a separate task for the life of the process (`crates/stratum-gate/src/lib.rs:454`).

Not covered here: the controller side of the directory and the tenant routes (the controller topic, NODE-03), the pod server's entrypoint (NODE-05), the Compose wiring (FLOW-03.11), and the whole-system picture across gate, controller and pod server (the step 2 system flow). Every time-dependent rule reads one injected clock (`crates/stratum-gate/src/clock.rs:17`).

## For the business

The gate is the front door of a node that has members. Everything arriving from outside goes through it, and it assumes every request is hostile whether or not it carries a signature. It lets through only two kinds of request: those addressed to a member's pod, and the few admission routes a new member uses to join. Everything else the pod server might offer is invisible from outside.

For a pod request it asks, in order and cheaply first: is the request well formed, is it addressed to this node under the canonical name, does the gate currently know who the members are, is the sender a member, is the signature genuine and fresh, is the pod's owner a member, has this exact signed message been used before. Only then does it pass the request to the pod server, which checks again. A message that was refused for being too busy or too large to hold is not spent, so an honest sender can send it again unchanged.

The gate keeps no records of its own beyond one log line per request. The line names who asked for what and what was decided, and never holds a password, a signature header, a query string or a body. If the controller is stopped, members' reads and writes carry on for up to five minutes on the last member list; after that the gate stops serving pods rather than trust a list that may be stale. When the operator takes a backup, the gate is what stops new writes and tells the controller when the last one has finished, so the backup is a consistent copy.

## NODE-04.1 The order a pod request is decided in

> **Superseded** by NODE-04.11 at ac0750d (frozen at 9137098).

```mermaid
flowchart TB
    AC["accept waits for one of 256 permits<br/>crates/stratum-gate/src/lib.rs:470"]
    HD["head read within 10 s of accept<br/>or of the previous response<br/>crates/stratum-gate/src/handler.rs:182"]
    GR{"head obeys the grammar?<br/>crates/stratum-gate/src/handler.rs:194"}
    CL{"path in the allow-list and well shaped?<br/>crates/stratum-gate/src/handler.rs:348"}
    DI{"a directory is held?<br/>crates/stratum-gate/src/handler.rs:354"}
    HO{"Host is the canonical authority,<br/>Origin absent or canonical?<br/>crates/stratum-gate/src/handler.rs:355"}
    RT{"pod or admission route?<br/>crates/stratum-gate/src/handler.rs:356"}
    ADM["admission path, NODE-04.3<br/>crates/stratum-gate/src/handler.rs:358"]
    LE{"lease current?<br/>crates/stratum-gate/src/handler.rs:376"}
    ME{"GET, HEAD, PUT or DELETE,<br/>and not DELETE of a root ACL?<br/>crates/stratum-gate/src/handler.rs:383"}
    SZ{"declared length within the directory limit<br/>and the whole body budget?<br/>crates/stratum-gate/src/handler.rs:399"}
    AU{"Authorization present and a<br/>well-formed event?<br/>crates/stratum-gate/src/handler.rs:408"}
    MB{"claimed author active, or a provisioned<br/>owner of this pod?<br/>crates/stratum-gate/src/handler.rs:420"}
    SG{"signature, id, kind, tags, URL,<br/>method and time verify?<br/>crates/stratum-gate/src/handler.rs:434"}
    OW{"owner in the path active, or the requester?<br/>crates/stratum-gate/src/handler.rs:440"}
    BS{"event dated before gate start<br/>in its first 60 s?<br/>crates/stratum-gate/src/handler.rs:445"}
    BU{"length fits the body budget now?<br/>crates/stratum-gate/src/handler.rs:459"}
    BD{"whole body in memory, stall under 10 s,<br/>total under 300 s?<br/>crates/stratum-gate/src/handler.rs:463"}
    WP{"write: not paused, not low on space?<br/>permit taken<br/>crates/stratum-gate/src/handler.rs:465"}
    RP{"event reserved in the replay cache?<br/>crates/stratum-gate/src/handler.rs:469"}
    UP["request built from parsed parts and sent<br/>once, in its own task<br/>crates/stratum-gate/src/handler.rs:518"]
    UR{"pod server answered in time?<br/>crates/stratum-gate/src/handler.rs:528"}
    RS["answer relayed, decision forwarded<br/>crates/stratum-gate/src/handler.rs:537"]
    FN["refusal written, logged, connection closed<br/>crates/stratum-gate/src/handler.rs:249"]
    AC --> HD --> GR
    GR -- "no, 400" --> FN
    GR -- "yes" --> CL
    CL -- "no, 404 or 400" --> FN
    CL -- "yes" --> DI
    DI -- "no, 503" --> FN
    DI -- "yes" --> HO
    HO -- "no, 421 or 403" --> FN
    HO -- "yes" --> RT
    RT -- "admission" --> ADM
    RT -- "pod" --> LE
    LE -- "no, 503" --> FN
    LE -- "yes" --> ME
    ME -- "no, 405" --> FN
    ME -- "yes" --> SZ
    SZ -- "no, 413" --> FN
    SZ -- "yes" --> AU
    AU -- "no, 401" --> FN
    AU -- "yes" --> MB
    MB -- "no, 403" --> FN
    MB -- "yes" --> SG
    SG -- "no, 401" --> FN
    SG -- "yes" --> OW
    OW -- "no, 404" --> FN
    OW -- "yes" --> BS
    BS -- "yes, 401" --> FN
    BS -- "no" --> BU
    BU -- "no, 503" --> FN
    BU -- "yes" --> BD
    BD -- "no, 408" --> FN
    BD -- "yes" --> WP
    WP -- "no, 503 or 507" --> FN
    WP -- "yes" --> RP
    RP -- "no, 401 or 503" --> FN
    RP -- "yes" --> UP --> UR
    UR -- "no, 502 or 504" --> FN
    UR -- "yes" --> RS
```

**What it shows.** The decisions in the order `pod` takes them, from the grammar to the relay. The listener, the head read and the allow-list run for every route; the lease and everything after it are pod-only. Every refusal is written in the Step 1 error shape and ends the connection (`crates/stratum-gate/src/handler.rs:177`, `crates/stratum-gate/src/handler.rs:216`); only a forwarded answer can keep the connection alive (`crates/stratum-gate/src/handler.rs:689`). Without a directory the canonical origin is unknown, so the request is refused as no directory before `Host` can be tested (`crates/stratum-gate/src/handler.rs:361`).

**Why it is this way.** The contract lists eleven decisions, cheapest and least informative first, so that an unauthenticated caller learns as little as possible and no signature work is spent on a key that is not a member (`docs/expectations/step-2.md:115`, `docs/expectations/step-2.md:120`). An active member can learn that another key is an active member, because step 8 answers 404 where the pod server would answer 403 (`docs/expectations/step-2.md:129`). The write pause and the body budget are checked before the event is recorded so that a refused write does not spend its event (`docs/expectations/step-2.md:213`). Unsigned reads are refused outright, because the WebID profile and every read without a signature are a Step 3 behaviour (`docs/expectations/step-2.md:193`).

**Invariant:** no signature is verified for a key that is not in the directory: the membership match at `crates/stratum-gate/src/handler.rs:417` returns before `verify_without_body` at `crates/stratum-gate/src/handler.rs:432`.

**Drift (contract vs code):** the contract places the body-size 413 in step 9, after the signature, and only for a body larger than the whole budget (step 9 of the pod decisions in `docs/expectations/step-2.md` at 9137098). The code refuses by declared `Content-Length` before `Authorization` is read, and also against the directory's `max_pod_body_bytes` (`pod` in `crates/stratum-gate/src/handler.rs` at 9137098), so an unsigned caller declaring a large body gets 413 where the contract's order would give 401.

**Drift (contract vs code):** the contract groups "dated before the gate's start" with the replay check in step 10, after the body is read (step 10 of the pod decisions in `docs/expectations/step-2.md` at 9137098). The code takes it before the budget is reserved and before any body byte is read (decision 9 of `pod` in `crates/stratum-gate/src/handler.rs` at 9137098). The 401 is the same; the order of side effects differs.

**Debt:** the lease is tested once, before the body is read, and the `now` taken there is reused for the replay reservation (`pod` in `crates/stratum-gate/src/handler.rs` at 9137098). A body allowed to arrive over up to 300 s (`crates/stratum-gate/src/lib.rs:157`) can therefore be forwarded after the lease has run out.

## NODE-04.2 What the reader refuses before any decision

```mermaid
flowchart TB
    H1{"head over 16 KiB?<br/>crates/stratum-gate/src/http.rs:170"}
    H2{"a CR or LF outside a CRLF pair?<br/>crates/stratum-gate/src/http.rs:173"}
    H3{"request line: three parts, token method,<br/>HTTP/1.1, visible target?<br/>crates/stratum-gate/src/http.rs:219"}
    H4{"target in origin form,<br/>starting with a slash?<br/>crates/stratum-gate/src/http.rs:236"}
    H5{"folded line, or a malformed field?<br/>crates/stratum-gate/src/http.rs:178"}
    H6{"more than one of Host, Authorization,<br/>Content-Length, Content-Type, Origin?<br/>crates/stratum-gate/src/http.rs:248"}
    H7{"Transfer-Encoding present?<br/>crates/stratum-gate/src/http.rs:252"}
    H8{"Upgrade or Expect present?<br/>crates/stratum-gate/src/http.rs:255"}
    H9{"Connection names anything but<br/>keep-alive or close?<br/>crates/stratum-gate/src/http.rs:265"}
    H10{"no Host?<br/>crates/stratum-gate/src/http.rs:270"}
    H11{"Content-Length not 1 to 19 digits?<br/>crates/stratum-gate/src/http.rs:273"}
    H12{"PUT without Content-Length?<br/>crates/stratum-gate/src/http.rs:277"}
    H13{"GET, HEAD or DELETE with a positive length?<br/>crates/stratum-gate/src/http.rs:279"}
    H14{"query holds a character outside the path set<br/>and equals, ampersand, percent, plus?<br/>crates/stratum-gate/src/http.rs:285"}
    OK["RequestHead accepted, length and close recorded<br/>crates/stratum-gate/src/http.rs:289"]
    BAD["GrammarError, fixed text, answered 400<br/>crates/stratum-gate/src/handler.rs:203"]
    H1 -- "no" --> H2 -- "no" --> H3 -- "ok" --> H4 -- "yes" --> H5 -- "no" --> H6 -- "no" --> H7 -- "no" --> H8 -- "no" --> H9 -- "no" --> H10 -- "no" --> H11 -- "no" --> H12 -- "no" --> H13 -- "no" --> H14 -- "no" --> OK
    H1 -- "yes" --> BAD
    H2 -- "yes" --> BAD
    H3 -- "no" --> BAD
    H4 -- "no" --> BAD
    H5 -- "yes" --> BAD
    H6 -- "yes" --> BAD
    H7 -- "yes" --> BAD
    H8 -- "yes" --> BAD
    H9 -- "yes" --> BAD
    H10 -- "yes" --> BAD
    H11 -- "yes" --> BAD
    H12 -- "yes" --> BAD
    H13 -- "yes" --> BAD
    H14 -- "yes" --> BAD
```

**What it shows.** `parse_request_head` (`crates/stratum-gate/src/http.rs:169`) turns the bytes before the blank line into a `RequestHead`, or a `GrammarError` whose text is fixed and never taken from the request (`crates/stratum-gate/src/handler.rs:233`). The reader also refuses while still reading: a head that outgrows 16 KiB (`crates/stratum-gate/src/http.rs:362`) and a bare line feed seen mid-read (`crates/stratum-gate/src/http.rs:546`) are refused before the blank line arrives. A head that never completes, or a peer that closes, ends the connection without a response (`crates/stratum-gate/src/handler.rs:197`).

**Why it is this way.** The gate builds the upstream request from what it parsed and never relays the caller's bytes, so the parser's result must be the whole of what it acts on; a general HTTP library normalises exactly the duplicate fields, folded lines and alternative framings the grammar has to refuse (`crates/stratum-gate/src/http.rs:13`, `docs/expectations/step-2.md:201`). The grammar is the contract's, applied before any other decision (`docs/expectations/step-2.md:109`).

**Invariant:** a duplicated `Host`, `Authorization`, `Content-Length`, `Content-Type` or `Origin` is refused rather than resolved by picking one (`crates/stratum-gate/src/http.rs:248`).

**Drift (contract vs code):** the code also refuses a missing `Host` (`crates/stratum-gate/src/http.rs:270`), a `Content-Length` that is not plain digits (`crates/stratum-gate/src/http.rs:273`), a head not made of CRLF pairs (`crates/stratum-gate/src/http.rs:173`), and a `GET`, `HEAD` or `DELETE` that declares a body (`crates/stratum-gate/src/http.rs:279`). The contract's grammar paragraph names none of these (`docs/expectations/step-2.md:109`).

## NODE-04.3 The admission path

```mermaid
flowchart TB
    CL{"path under the admission prefix,<br/>name of lowercase letters, digits, hyphen?<br/>crates/stratum-gate/src/handler.rs:294"}
    DH["directory held, Host and Origin checked<br/>crates/stratum-gate/src/handler.rs:367"]
    ME{"GET, HEAD or POST?<br/>crates/stratum-gate/src/handler.rs:571"}
    RD{"redeem: inside the per-minute window?<br/>crates/stratum-gate/src/handler.rs:574"}
    WN["fixed 60 s window counted for the whole gate<br/>crates/stratum-gate/src/ratelimit.rs:33"]
    SZ{"declared length at most 64 KiB?<br/>crates/stratum-gate/src/handler.rs:589"}
    BD{"body arrives with no stall over 10 s?<br/>crates/stratum-gate/src/handler.rs:597"}
    HD["Authorization, Content-Type, Content-Length only<br/>crates/stratum-gate/src/handler.rs:598"]
    TS["exchange with the controller tenant socket<br/>crates/stratum-gate/src/handler.rs:615"]
    OK["answer relayed unchanged<br/>crates/stratum-gate/src/handler.rs:619"]
    FN["refusal written, logged, connection closed<br/>crates/stratum-gate/src/handler.rs:257"]
    CC["connection closed, no response<br/>crates/stratum-gate/src/handler.rs:218"]
    CL -- "no, 404" --> FN
    CL -- "yes" --> DH --> ME
    ME -- "no, 405" --> FN
    ME -- "yes" --> RD
    RD -- "over, 429 with Retry-After" --> FN
    RD -.-> WN
    RD -- "yes" --> SZ
    SZ -- "no, 413" --> FN
    SZ -- "yes" --> BD
    BD -- "no" --> CC
    BD -- "yes" --> HD --> TS
    TS -- "no socket, 503" --> FN
    TS -- "answered" --> OK
```

**What it shows.** An admission request is classified before the directory is consulted, then shares the pod path's `Host` and `Origin` test (`crates/stratum-gate/src/handler.rs:367`). It has no membership check, no signature check and no replay reservation: the controller authenticates it. The gate forwards three headers and the body, and nothing else the caller sent (`crates/stratum-gate/src/handler.rs:599`). A failed connection to the tenant socket is 503 `gate_unavailable`, where the same failure towards the pod server is 502 (`crates/stratum-gate/src/handler.rs:132`). The lease is not consulted on this path: `admission` never calls `lease_current` (`crates/stratum-gate/src/handler.rs:563`).

**Why it is this way.** Admission has to work for a person who is not yet a member, so it cannot ask the directory who they are; ADR D03 keeps admission closed behind invitations that the controller owns (`docs/design/ADR.md:9`). The gate's only added protections are the rate limit on `redeem`, the 64 KiB body bound and confinement to a fixed route prefix (`docs/expectations/step-2.md:131`, `docs/expectations/step-2.md:80`).

**Invariant:** only `Authorization`, `Content-Type` and `Content-Length` leave for the controller from an admission request: the header list is built from three explicit reads (`crates/stratum-gate/src/handler.rs:599`, `crates/stratum-gate/src/handler.rs:602`, `crates/stratum-gate/src/handler.rs:605`).

**Debt:** the admission body read has only the 10 s stall bound and no whole-body deadline (`crates/stratum-gate/src/handler.rs:673`), where a pod body also has the 300 s total (`crates/stratum-gate/src/handler.rs:640`). A caller that sends one byte every few seconds can hold an admission connection, though never more than 64 KiB of memory.

**Debt:** the rate limit is a fixed window that resets whole (`crates/stratum-gate/src/ratelimit.rs:29`), so up to twice the configured count can pass across a window boundary.

## NODE-04.4 The directory long poll

```mermaid
sequenceDiagram
    autonumber
    participant RN as run<br/>crates/stratum-gate/src/poller.rs:90
    participant ST as State<br/>crates/stratum-gate/src/directory.rs:190
    participant CT as controller gate socket<br/>crates/stratum-gate/src/poller.rs:62
    participant DR as Directory<br/>crates/stratum-gate/src/directory.rs:115
    RN->>ST: report drained and tainted for now (crates/stratum-gate/src/directory.rs:268)
    RN->>CT: GET directory with gate, wait 30, drained, tainted (crates/stratum-gate/src/poller.rs:44)
    Note over RN,CT: epoch and after are added only once a directory is held,<br/>crates/stratum-gate/src/poller.rs:48
    Note over CT: parks until the directory changes or the wait ends,<br/>answers at once for a new epoch or a newer revision,<br/>docs/expectations/step-2.md:172
    alt the report changes while parked
        ST-->>RN: report differs from the one sent (crates/stratum-gate/src/poller.rs:83)
        RN->>RN: drop the parked request and send a new one (crates/stratum-gate/src/poller.rs:100)
    else an answer arrives
        CT-->>RN: status 200 and the directory body (crates/stratum-gate/src/poller.rs:65)
        RN->>DR: parse and validate (crates/stratum-gate/src/poller.rs:104)
        RN->>ST: apply at the current time, lease renewed (crates/stratum-gate/src/poller.rs:106)
    else the request fails or the body is refused
        RN->>RN: wait, doubling up to the reconnect maximum (crates/stratum-gate/src/poller.rs:127)
    end
    Note over RN: a request waits at most the 30 s wait plus a 15 s grace,<br/>crates/stratum-gate/src/poller.rs:61
```

**What it shows.** One iteration of `run`: read the report, send a request on `gate.sock` that names this gate's boot identifier, ask for a 30 s wait and say whether the gate is drained and tainted, then either apply an answer, restart because the report changed, or back off (`crates/stratum-gate/src/poller.rs:90`). The request carries `Host: localhost` and no other header (`crates/stratum-gate/src/poller.rs:58`). A refused body (not valid JSON of the expected shape, an epoch that is not lowercase hex, an origin that is not an http or https origin, a member key that is not lowercase hex, a state other than `provisioned` or `active`, or a member listed twice) is treated as a failure and the gate keeps what it held (`crates/stratum-gate/src/directory.rs:115`, `crates/stratum-gate/src/directory.rs:134`, `crates/stratum-gate/src/directory.rs:137`).

**Why it is this way.** A change of membership has to reach the gate without a restart, and a backup waiting for `drained` has to learn of it without waiting out the poll, so a changed report drops the parked request (`docs/expectations/step-2.md:79`, `crates/stratum-gate/src/poller.rs:73`). The gate and controller share no network and talk only over the socket the gate mounts read-only (`docs/expectations/step-2.md:215`). The directory is a push in effect, built on a pull, so the gate never needs to be reachable from the controller.

**Invariant:** a directory answer that fails validation never replaces a held directory: `parse` returns an error before `apply` is called (`crates/stratum-gate/src/directory.rs:115`, `crates/stratum-gate/src/poller.rs:109`).

**Tension (poller comment vs apply):** the module comment says every answer renews the lease (`crates/stratum-gate/src/poller.rs:9`), but `apply` renews it only when it replaces the directory, and a same-epoch answer at an older revision is ignored with the lease untouched (`crates/stratum-gate/src/directory.rs:253`, `crates/stratum-gate/src/directory.rs:255`).

## NODE-04.5 The directory, its lease and its replacement

```mermaid
stateDiagram-v2
    [*] --> NoDirectory
    NoDirectory --> Leased: first valid answer applied
    Leased --> Leased: same epoch and a revision not older replaces and renews
    Leased --> Leased: a different epoch replaces whatever the revision
    Leased --> Leased: same epoch and an older revision is ignored, lease not renewed
    Leased --> Expired: now reaches lease_until
    Expired --> Leased: next answer applied
    note right of NoDirectory
        every route answers 503 no directory
        crates/stratum-gate/src/handler.rs:366
    end note
    note right of Leased
        lease is the answer's lease_secs, at most 300
        crates/stratum-gate/src/directory.rs:148
        pod routes served while now is below lease_until
        crates/stratum-gate/src/directory.rs:235
    end note
    note right of Expired
        pod routes answer 503, the directory is kept
        crates/stratum-gate/src/handler.rs:388
        admission routes are not refused for the lease
        crates/stratum-gate/src/handler.rs:563
    end note
```

**What it shows.** `State` holds one directory and one `lease_until`, both under one mutex (`crates/stratum-gate/src/directory.rs:190`). `apply` replaces the directory when none is held, when the epoch differs, or when the revision is not older (`crates/stratum-gate/src/directory.rs:253`), and then sets the lease from the answer's `lease_secs`, capped at 300 s (`crates/stratum-gate/src/directory.rs:148`, `crates/stratum-gate/src/directory.rs:256`). At start there is no directory and the lease is zero (`crates/stratum-gate/src/directory.rs:203`). An expired directory is not dropped: `Host` and `Origin` are still tested against it (`crates/stratum-gate/src/handler.rs:367`).

**Why it is this way.** Each controller start has a new epoch, so a restarted or restored controller whose revision number is lower can still make the gate drop a stale directory, and a gate with no controller stops serving after five minutes instead of for ever (`docs/expectations/step-2.md:205`, `docs/expectations/step-2.md:79`). ADR D04's "controller restarts never interrupt pod traffic" is read as "for up to five minutes" (`docs/design/ADR.md:10`).

**Invariant:** a directory answer naming a longer lease is held only for 300 s: `lease_secs` is clamped with `min(MAX_LEASE_SECS)` when the answer is parsed (`crates/stratum-gate/src/directory.rs:148`, `crates/stratum-gate/src/directory.rs:19`).

**Invariant:** a new epoch always replaces the held directory, whatever its revision number (`crates/stratum-gate/src/directory.rs:253`).

## NODE-04.6 Write permits, the pause and the taint rule

```mermaid
flowchart TB
    BI["write whose body is in memory,<br/>clock read again<br/>crates/stratum-gate/src/handler.rs:463"]
    LK["one lock taken<br/>crates/stratum-gate/src/directory.rs:289"]
    LE{"lease run out by that clock?<br/>crates/stratum-gate/src/directory.rs:290"}
    EX5["503 lease expired, as decision 3<br/>crates/stratum-gate/src/directory.rs:291"]
    TP{"pod_writes, tested and permit taken<br/>under the same lock<br/>crates/stratum-gate/src/directory.rs:293"}
    NO["no directory, 503<br/>crates/stratum-gate/src/directory.rs:294"]
    PA["paused, 503 with Retry-After 10<br/>crates/stratum-gate/src/directory.rs:295"]
    LS["low space, 507<br/>crates/stratum-gate/src/directory.rs:296"]
    OP["open, permit count plus one<br/>crates/stratum-gate/src/directory.rs:298"]
    SP["request sent from its own task holding the permit<br/>crates/stratum-gate/src/handler.rs:541"]
    ER{"exchange ended with an error?<br/>crates/stratum-gate/src/handler.rs:543"}
    MU["unanswered time recorded<br/>crates/stratum-gate/src/directory.rs:308"]
    DP["permit dropped, count minus one, report may change<br/>crates/stratum-gate/src/directory.rs:329"]
    RPT["report: drained is paused with no permit,<br/>tainted is within 60 s of start or of an unanswered write<br/>crates/stratum-gate/src/directory.rs:276"]
    BI --> LK --> LE
    LE -- "yes" --> EX5
    LE -- "no" --> TP
    TP -- "none" --> NO
    TP -- "paused" --> PA
    TP -- "low_space" --> LS
    TP -- "open" --> OP --> SP --> ER
    ER -- "yes" --> MU --> DP
    ER -- "no" --> DP
    DP --> RPT
    MU --> RPT
```

**What it shows.** Only `PUT` and `DELETE` take a permit; reads take none (`crates/stratum-gate/src/handler.rs:459`). The permit is taken after the body is in memory, so a slow upload cannot keep the gate from reporting drained, and it is held until the pod server has answered or the exchange has failed (`crates/stratum-gate/src/handler.rs:457`, `crates/stratum-gate/src/handler.rs:548`). Before the pause is tested, the lease is tested against the clock read once the body arrived, which may be up to the body deadline after decision 3 (`crates/stratum-gate/src/directory.rs:281`, `crates/stratum-gate/src/handler.rs:458`). The exchange runs in a spawned task, so a caller that disconnects mid-write does not abandon the upstream request (`crates/stratum-gate/src/handler.rs:541`). When the exchange ends in an error the time is recorded, which keeps `tainted` true for 60 s (`crates/stratum-gate/src/handler.rs:544`, `crates/stratum-gate/src/directory.rs:23`). The report, built on each poll, is `drained` when writes are paused and no permit is held, and `tainted` when the gate started, or a write ended unanswered, within the last 60 s (`crates/stratum-gate/src/directory.rs:276`, `crates/stratum-gate/src/directory.rs:277`). `low_space` is not paused, so it never makes the gate report drained (`crates/stratum-gate/src/directory.rs:296`).

**Why it is this way.** A backup pauses writes at the gate and waits for it to report drained, and fails with 503 when the gate does not drain in 90 s, is not the gate that was paused, or is tainted (`docs/expectations/step-2.md:88`). Holding the permit until the pod server answers, and counting an unanswered write as taint, stops a backup from treating an abandoned write as finished (`docs/expectations/step-2.md:206`). A write refused while paused must not have spent its event, so the pause is tested before the replay reservation (`docs/expectations/step-2.md:213`). ADR D08 requires the backup to be quiesced (`docs/design/ADR.md:14`).

**Invariant:** the lease test, the pause test and the permit take happen under one lock, so neither a pause applied by the directory client nor the end of the lease can fall between them (`crates/stratum-gate/src/directory.rs:289`, `crates/stratum-gate/src/directory.rs:290`, `crates/stratum-gate/src/directory.rs:293`).

**Invariant:** a permit is returned however the exchange ends: the task drops it after `exchange` returns, and `Drop` lowers the count and wakes the poller (`crates/stratum-gate/src/handler.rs:548`, `crates/stratum-gate/src/directory.rs:329`).

## NODE-04.7 The replay cache

```mermaid
flowchart TB
    CALL["reserve called with event id, created_at and a clock<br/>read just before it, after the permit, before the send<br/>crates/stratum-gate/src/handler.rs:486"]
    LK["one lock held for the whole check and insert<br/>crates/stratum-gate/src/replay.rs:76"]
    TM["cache time: that reading, raised to the last<br/>reservation's time by at most 1 s<br/>crates/stratum-gate/src/replay.rs:78"]
    PU["purge entries whose expiry is before the cache time<br/>crates/stratum-gate/src/replay.rs:82"]
    DU{"event id already held?<br/>crates/stratum-gate/src/replay.rs:88"}
    SL{"created_at plus 60 s already<br/>before the cache time?<br/>crates/stratum-gate/src/replay.rs:92"}
    FU{"held count at capacity 65536?<br/>crates/stratum-gate/src/replay.rs:95"}
    IN["insert id with expiry created_at plus 60 s<br/>crates/stratum-gate/src/replay.rs:98"]
    R401["401 event already used<br/>crates/stratum-gate/src/handler.rs:491"]
    R401S["401 signed request is no longer fresh<br/>crates/stratum-gate/src/handler.rs:497"]
    R503["503 replay cache is full<br/>crates/stratum-gate/src/handler.rs:503"]
    GO["send upstream<br/>crates/stratum-gate/src/handler.rs:541"]
    CALL --> LK --> TM --> PU --> DU
    DU -- "yes" --> R401
    DU -- "no" --> SL
    SL -- "yes" --> R401S
    SL -- "no" --> FU
    FU -- "yes" --> R503
    FU -- "no" --> IN --> GO
```

**What it shows.** An event is reserved after every refusal that could be retried and before the request leaves, so one that is refused for being paused, over budget or late has spent nothing (`crates/stratum-gate/src/handler.rs:472`). The clock it is given is read immediately before the call, not when the head arrived, because the body may have taken minutes (`crates/stratum-gate/src/handler.rs:476`, `crates/stratum-gate/src/replay.rs:66`). The entry stays until 60 s after the event's own `created_at`, which is the width of the signed-request window (`crates/stratum-gate/src/replay.rs:16`, `crates/stratum-gate/src/replay.rs:91`); it is live while the cache time is not past that expiry (`crates/stratum-gate/src/replay.rs:82`). The cache time is the caller's reading raised to the time of the last reservation, but by at most one second, so of two readings that straddle a second the earlier cannot undo the later one's purge, and a clock that jumped ahead and came back is forgotten after one reservation (`crates/stratum-gate/src/replay.rs:38`, `crates/stratum-gate/src/replay.rs:78`). Only requests that have passed the membership and signature checks reach the cache, so an unauthenticated caller cannot fill it. The cache is memory only (`crates/stratum-gate/src/lib.rs:443`), so after a restart the start-time rule is what protects the first 60 s (`crates/stratum-gate/src/handler.rs:478`).

**Why it is this way.** Reserving before the send closes the window in which two copies of one event could both be forwarded, and refusing rather than evicting when the cache is full means a live event can never be spent twice (`docs/expectations/step-2.md:78`). The capacity is 65,536 live events by default (`crates/stratum-gate/src/replay.rs:19`).

**Invariant:** of two racing presentations of one event exactly one succeeds: the membership test and the insert are under the same guard (`crates/stratum-gate/src/replay.rs:76`, `crates/stratum-gate/src/replay.rs:88`, `crates/stratum-gate/src/replay.rs:98`).

**Invariant:** a live entry is never evicted to make room: a full cache refuses (`crates/stratum-gate/src/replay.rs:95`), and only entries past their expiry are removed (`crates/stratum-gate/src/replay.rs:82`).

**Invariant:** an event already outside its window is refused, never reserved, so a slow request cannot put back an event ID that another request has purged (`crates/stratum-gate/src/replay.rs:92`, `crates/stratum-gate/src/replay.rs:93`).

**Invariant:** an event dated before the gate started is refused during the gate's first 60 s, which covers the empty cache after a restart (`crates/stratum-gate/src/handler.rs:478`, `crates/stratum-gate/src/lib.rs:436`).

**Debt:** the reservation is made before the send and kept whatever the pod server then does, so an event whose exchange ends in 502 or 504 stays spent for 60 s and the caller must sign a new one (`crates/stratum-gate/src/handler.rs:486`, `crates/stratum-gate/src/handler.rs:552`).

## NODE-04.8 The body budget

```mermaid
flowchart TB
    LN["declared Content-Length, after decision 8<br/>crates/stratum-gate/src/handler.rs:449"]
    BG{"over max_pod_body_bytes or over the whole budget?<br/>crates/stratum-gate/src/handler.rs:450"}
    RS{"bytes already reserved plus this length<br/>within the total?<br/>crates/stratum-gate/src/budget.rs:45"}
    HOLD["reservation held<br/>crates/stratum-gate/src/budget.rs:46"]
    BD["body read into one allocation of its length<br/>crates/stratum-gate/src/http.rs:465"]
    EX["request task ends, body freed first,<br/>then the reservation dropped<br/>crates/stratum-gate/src/handler.rs:546"]
    RET["bytes returned to the budget<br/>crates/stratum-gate/src/budget.rs:70"]
    R413["413 payload too large<br/>crates/stratum-gate/src/handler.rs:655"]
    R503["503 with Retry-After 1<br/>crates/stratum-gate/src/handler.rs:453"]
    LN --> BG
    BG -- "yes" --> R413
    BG -- "no" --> RS
    RS -- "no" --> R503
    RS -- "yes" --> HOLD --> BD --> EX --> RET
```

**What it shows.** The gate buffers a pod body whole before sending it, so it reserves the declared length from one gate-wide total (512 MiB by default, set by `--body-budget-bytes`) before reading a byte (`crates/stratum-gate/src/budget.rs:12`, `crates/stratum-gate/src/main.rs:39`, `crates/stratum-gate/src/handler.rs:453`). A body that cannot fit now is 503 with `Retry-After: 1` and a body larger than the whole budget is 413 (`crates/stratum-gate/src/handler.rs:29`, `crates/stratum-gate/src/handler.rs:450`). Both are decided only after the signature and owner checks (NODE-04.11). The body is read into one allocation of exactly its declared length, and each read asks only for the bytes still missing, so it never sits in a buffer that grew by doubling and bytes sent after it stay on the socket (`crates/stratum-gate/src/handler.rs:642`, `crates/stratum-gate/src/http.rs:455`). A refusal after the reservation, such as a 408, returns the bytes when the reservation value drops (`crates/stratum-gate/src/budget.rs:67`). Admission bodies are outside the budget and bounded at 64 KiB each (`crates/stratum-gate/src/handler.rs:22`).

**Why it is this way.** Without the budget, 256 connections could each hold a body of up to `max_pod_body_bytes` (`docs/expectations/step-2.md:213`, `crates/stratum-gate/src/lib.rs:144`).

**Invariant:** the budget never counts less than the memory held: the request, with its body, is dropped before the reservation (`crates/stratum-gate/src/handler.rs:546`, `crates/stratum-gate/src/handler.rs:547`).

**Invariant:** an upload is held once while it is sent: the bytes built for the upstream head do not include the body, which is written from the request itself as a second write (`crates/stratum-gate/src/upstream.rs:63`, `crates/stratum-gate/src/upstream.rs:128`).

**Invariant:** a reservation cannot overflow the total: the sum is checked, and a failed sum reserves nothing (`crates/stratum-gate/src/budget.rs:45`).

## NODE-04.9 What leaves for the pod server and what comes back

```mermaid
flowchart TB
    PT["method, validated path, query as received<br/>crates/stratum-gate/src/handler.rs:523"]
    HF["Authorization unchanged, plus Content-Type, Content-Length,<br/>Accept, If-Match, If-None-Match, Range<br/>crates/stratum-gate/src/handler.rs:39"]
    EN["head only: request line, gate-set Host,<br/>Connection close<br/>crates/stratum-gate/src/upstream.rs:63"]
    EX["connect, write the head then the body,<br/>read the head, under one 60 s deadline<br/>crates/stratum-gate/src/upstream.rs:111"]
    OC{"outcome<br/>crates/stratum-gate/src/handler.rs:130"}
    E504["timeout, 504 gateway_timeout<br/>crates/stratum-gate/src/handler.rs:135"]
    E502["connect, protocol or io failure, 502 bad_gateway<br/>crates/stratum-gate/src/handler.rs:141"]
    SK["1xx heads skipped, 101 refused<br/>crates/stratum-gate/src/upstream.rs:143"]
    CH["response head: hop-by-hop, framing, Set-Cookie,<br/>proxy and Access-Control fields dropped<br/>crates/stratum-gate/src/http.rs:665"]
    FR["gate sets its own framing<br/>crates/stratum-gate/src/upstream.rs:187"]
    RL["body relayed in pieces, each write<br/>to the caller within the 10 s stall<br/>crates/stratum-gate/src/upstream.rs:225"]
    PT --> HF --> EN --> EX --> OC
    EX --> SK
    OC -- "timeout" --> E504
    OC -- "failure" --> E502
    OC -- "answered" --> CH --> FR --> RL
```

**What it shows.** The upstream request is built from the parsed method, the validated path and the query exactly as received, the `Authorization` value unchanged, and a fixed list of other fields; repeated values of a listed field are each forwarded, and `Content-Length` is rewritten from the parsed number (`crates/stratum-gate/src/handler.rs:511`, `crates/stratum-gate/src/handler.rs:519`). `Host` is the canonical authority (`crates/stratum-gate/src/handler.rs:531`), every request opens one connection and asks for it to close (`crates/stratum-gate/src/upstream.rs:77`), and nothing is retried (`crates/stratum-gate/src/upstream.rs:2`). On the way back, hop-by-hop fields, `Set-Cookie`, every `proxy-` field and every `access-control-` field are dropped (`crates/stratum-gate/src/http.rs:676`, `crates/stratum-gate/src/http.rs:678`, `crates/stratum-gate/src/http.rs:679`) and the gate states its own `Content-Length` or chunked framing (`crates/stratum-gate/src/upstream.rs:188`, `crates/stratum-gate/src/upstream.rs:190`). Each write to the caller, relayed or the gate's own refusal, must make progress within the body stall timeout of 10 s, so a caller that stops reading ends the relay and frees its connection slot (`crates/stratum-gate/src/upstream.rs:222`, `crates/stratum-gate/src/handler.rs:703`, `crates/stratum-gate/src/handler.rs:261`, `crates/stratum-gate/src/lib.rs:153`).

**Why it is this way.** Relaying bytes left room for the gate and the pod server to read one request two ways, and an allow-list of headers replaces a list of headers to strip, so `x-pod-admin-key`, `x-invite-token`, `Cookie` and forwarding headers cannot reach the pod server (`docs/expectations/step-2.md:201`, `docs/expectations/step-2.md:77`). ADR D04 first said the gate strips those two headers; the contract replaced that with the allow-list (`docs/design/ADR.md:10`).

**Invariant:** only the six listed fields, plus `Authorization`, are copied from the caller: the loop reads `POD_FORWARDED` and nothing else (`crates/stratum-gate/src/handler.rs:39`, `crates/stratum-gate/src/handler.rs:512`).

**Invariant:** the caller's framing is never relayed: `Content-Length` is dropped from the answer and re-stated, and `Transfer-Encoding` is dropped and re-stated only when the gate frames the body as chunked (`crates/stratum-gate/src/http.rs:673`, `crates/stratum-gate/src/upstream.rs:179`).

**Invariant:** no peer can hold a connection task by not reading: the gate writes to a connection only through `write_all_within`, which fails a write that makes no progress within its stall bound (`crates/stratum-gate/src/http.rs:491`, `crates/stratum-gate/src/http.rs:494`).

**Debt:** the log line takes its status from the upstream head before the body is relayed (`crates/stratum-gate/src/handler.rs:695`). A body that fails mid-relay closes the caller's connection and records the upstream status with fewer bytes out (`crates/stratum-gate/src/handler.rs:711`).

## NODE-04.10 The request log line

```mermaid
flowchart TB
    EN["Entry created per head, route unparsed<br/>crates/stratum-gate/src/handler.rs:199"]
    RT["route class and owner key from the path<br/>crates/stratum-gate/src/handler.rs:309"]
    RQ["requester set only after the signature verifies<br/>crates/stratum-gate/src/handler.rs:435"]
    DC["decision set by the refusal or by forwarded<br/>crates/stratum-gate/src/handler.rs:259"]
    ST["status and bytes out set when written<br/>crates/stratum-gate/src/handler.rs:265"]
    WR["one JSON line on standard output<br/>crates/stratum-gate/src/log.rs:80"]
    DR["a failed write is dropped, the gate still answers<br/>crates/stratum-gate/src/log.rs:85"]
    NL["connection closed with no response,<br/>no status, no line when no head arrived<br/>crates/stratum-gate/src/handler.rs:197"]
    EN --> RT --> RQ --> DC --> ST --> WR --> DR
    EN -.-> NL
```

**What it shows.** An `Entry` holds the time, the method, the route class, the owner key from the path, the verified requester key, the decision, the status and the byte counts (`crates/stratum-gate/src/log.rs:30`). It is written once per request, at the end of `finish` for a refusal or after `handle` for a forwarded answer (`crates/stratum-gate/src/handler.rs:268`, `crates/stratum-gate/src/handler.rs:211`). The requester is the verified signer, not the claimed author, so a request refused before verification logs it as null (`crates/stratum-gate/src/handler.rs:435`). Standard output carries the log alone; operational messages go to standard error (`crates/stratum-gate/src/main.rs:78`).

**Why it is this way.** The contract asks for one line per request holding no `Authorization` value, no query string and no body (`docs/expectations/step-2.md:81`). The type has no field that could carry one, so a later change cannot log them by accident.

**Invariant:** no secret can reach the log: `Entry` has no field for an `Authorization` value, a query string or a body (`crates/stratum-gate/src/log.rs:30`).

**Tension (E2.16 vs code):** the contract says the gate writes one line per request (`docs/expectations/step-2.md:81`), but a connection that closes or times out before a head is complete is ended without a response and without a line (`crates/stratum-gate/src/handler.rs:197`).

## NODE-04.11 The order a pod request is decided in

```mermaid
flowchart TB
    AC["accept waits for one of 256 permits<br/>crates/stratum-gate/src/lib.rs:474"]
    HD["head read within 10 s of accept<br/>or of the previous response<br/>crates/stratum-gate/src/handler.rs:189"]
    GR{"1. head obeys the grammar,<br/>path in the allow-list and well shaped?<br/>crates/stratum-gate/src/handler.rs:360"}
    DI{"a directory is held?<br/>crates/stratum-gate/src/handler.rs:366"}
    HO{"2. Host is the canonical authority,<br/>Origin absent or canonical?<br/>crates/stratum-gate/src/handler.rs:367"}
    RT{"pod or admission route?<br/>crates/stratum-gate/src/handler.rs:368"}
    ADM["admission path, NODE-04.3<br/>crates/stratum-gate/src/handler.rs:370"]
    LE{"3. lease current?<br/>crates/stratum-gate/src/handler.rs:388"}
    ME{"4. GET, HEAD, PUT or DELETE,<br/>and not DELETE of a root ACL?<br/>crates/stratum-gate/src/handler.rs:392"}
    AU{"5. Authorization present and a<br/>well-formed event?<br/>crates/stratum-gate/src/handler.rs:405"}
    MB{"6. claimed author active, or a provisioned<br/>owner of this pod?<br/>crates/stratum-gate/src/handler.rs:417"}
    SG{"7. signature, id, kind, tags, URL,<br/>method and time verify?<br/>crates/stratum-gate/src/handler.rs:431"}
    OW{"8. owner in the path active, or the requester?<br/>crates/stratum-gate/src/handler.rs:437"}
    SZ{"9. declared length within the directory limit<br/>and the whole body budget?<br/>crates/stratum-gate/src/handler.rs:450"}
    BU{"length fits the body budget now?<br/>crates/stratum-gate/src/handler.rs:453"}
    BD{"whole body in memory, stall under 10 s,<br/>total under 300 s?<br/>crates/stratum-gate/src/handler.rs:457"}
    CK["clock read again<br/>crates/stratum-gate/src/handler.rs:458"]
    WP{"write: lease current, not paused,<br/>not low on space, permit taken, one lock<br/>crates/stratum-gate/src/handler.rs:463"}
    RL{"read: lease current?<br/>crates/stratum-gate/src/handler.rs:467"}
    C2["10. clock read again<br/>crates/stratum-gate/src/handler.rs:476"]
    BS{"event dated before gate start<br/>in its first 60 s?<br/>crates/stratum-gate/src/handler.rs:478"}
    RP{"event not held, still inside its window,<br/>cache has room? reserved<br/>crates/stratum-gate/src/handler.rs:486"}
    UP["11. request built from parsed parts and sent<br/>once, in its own task<br/>crates/stratum-gate/src/handler.rs:541"]
    UR{"pod server answered in time?<br/>crates/stratum-gate/src/handler.rs:551"}
    RS["answer relayed, decision forwarded<br/>crates/stratum-gate/src/handler.rs:560"]
    FN["refusal written, logged, connection closed<br/>crates/stratum-gate/src/handler.rs:257"]
    AC --> HD --> GR
    GR -- "no, 400 or 404" --> FN
    GR -- "yes" --> DI
    DI -- "no, 503" --> FN
    DI -- "yes" --> HO
    HO -- "no, 421 or 403" --> FN
    HO -- "yes" --> RT
    RT -- "admission" --> ADM
    RT -- "pod" --> LE
    LE -- "no, 503" --> FN
    LE -- "yes" --> ME
    ME -- "no, 405" --> FN
    ME -- "yes" --> AU
    AU -- "no, 401" --> FN
    AU -- "yes" --> MB
    MB -- "no, 403" --> FN
    MB -- "yes" --> SG
    SG -- "no, 401" --> FN
    SG -- "yes" --> OW
    OW -- "no, 404" --> FN
    OW -- "yes" --> SZ
    SZ -- "no, 413" --> FN
    SZ -- "yes" --> BU
    BU -- "no, 503" --> FN
    BU -- "yes" --> BD
    BD -- "no, 408" --> FN
    BD -- "yes" --> CK
    CK -- "PUT or DELETE" --> WP
    CK -- "GET or HEAD" --> RL
    WP -- "no, 503 or 507" --> FN
    RL -- "no, 503" --> FN
    WP -- "yes" --> C2
    RL -- "yes" --> C2
    C2 --> BS
    BS -- "yes, 401" --> FN
    BS -- "no" --> RP
    RP -- "no, 401 or 503" --> FN
    RP -- "yes" --> UP --> UR
    UR -- "no, 502 or 504" --> FN
    UR -- "yes" --> RS
```

**What it shows.** The decisions in the order `pod` takes them, numbered as the contract numbers them (`docs/expectations/step-2.md:115`) and as the crate documentation lists them (`crates/stratum-gate/src/lib.rs:15`). The listener, the head read and the allow-list run for every route; the lease and everything after it are pod-only. Every refusal is written in the Step 1 error shape and ends the connection (`crates/stratum-gate/src/handler.rs:177`, `crates/stratum-gate/src/handler.rs:216`); only a forwarded answer can keep the connection alive (`crates/stratum-gate/src/handler.rs:689`). Without a directory the canonical origin is unknown, so the request is refused as no directory before `Host` can be tested (`crates/stratum-gate/src/handler.rs:361`). Decisions 3 to 8 use the clock read when the head arrived (`crates/stratum-gate/src/handler.rs:386`). The clock is read again once the body is in, because the body may have taken minutes, and once more immediately before the replay reservation (`crates/stratum-gate/src/handler.rs:458`, `crates/stratum-gate/src/handler.rs:476`).

**Why it is this way.** The contract lists eleven decisions, cheapest and least informative first, so that an unauthenticated caller learns as little as possible and no signature work is spent on a key that is not a member (`docs/expectations/step-2.md:115`, `docs/expectations/step-2.md:120`). The size refusal sits in step 9 and is decided from `Content-Length` with nothing read, so an unsigned or non-member caller declaring a large body gets its 401 or 403, not 413 (`docs/expectations/step-2.md:123`). Step 9 tests the lease again after the body and step 10 reads the clock again, so a slow upload can neither outlive the lease nor be reserved by a clock reading from minutes earlier (`docs/expectations/step-2.md:124`). The code review's findings on the gate are recorded as fixed in the contract (`docs/expectations/step-2.md:222`). An active member can learn that another key is an active member, because step 8 answers 404 where the pod server would answer 403 (`docs/expectations/step-2.md:129`). Unsigned reads are refused outright, because the WebID profile and every read without a signature are a Step 3 behaviour (`docs/expectations/step-2.md:193`).

**Invariant:** no signature is verified for a key that is not in the directory: the membership match at `crates/stratum-gate/src/handler.rs:417` returns before `verify_without_body` at `crates/stratum-gate/src/handler.rs:432`.

**Invariant:** a declared length is judged only after authentication: the `Authorization` test, the membership match and the signature check all return before the 413 test (`crates/stratum-gate/src/handler.rs:407`, `crates/stratum-gate/src/handler.rs:421`, `crates/stratum-gate/src/handler.rs:433`, `crates/stratum-gate/src/handler.rs:450`).

**Invariant:** a request whose body finishes arriving after the lease has run out is never forwarded: a write's permit tests the lease against the clock read after the body, under the same lock as the pause, and a read tests it at the same point; both refuse with the 503 decision 3 gives (`crates/stratum-gate/src/directory.rs:290`, `crates/stratum-gate/src/handler.rs:467`, `crates/stratum-gate/src/handler.rs:102`).

**Invariant:** nothing refused in step 9 has spent its event: the replay reservation is the last decision before the send (`crates/stratum-gate/src/handler.rs:472`, `crates/stratum-gate/src/handler.rs:486`).

**Debt:** a body is read for up to 300 s (`crates/stratum-gate/src/lib.rs:157`), but an event more than 60 s past its `created_at` is refused as stale once the body is in (`crates/stratum-gate/src/replay.rs:92`). An upload that takes longer than about a minute is therefore read in full, holding its share of the body budget, and then refused; the pod server checks the same window and would refuse it too.
