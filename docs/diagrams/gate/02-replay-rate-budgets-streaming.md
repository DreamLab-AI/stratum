---
id: GT-02
title: Replay, rate limits, budgets and streaming
area: gate
governing: [docs/design/ADR.md, docs/crates/stratum-gate.md]
adrs: [D13, D28]
sources:
  - crates/stratum-gate/src/replay.rs
  - crates/stratum-gate/src/ratelimit.rs
  - crates/stratum-gate/src/budget.rs
  - crates/stratum-gate/src/stream_pump.rs
  - crates/stratum-gate/src/log.rs
  - crates/stratum-gate/src/clock.rs
  - crates/stratum-gate/src/handler.rs
  - crates/stratum-gate/src/directory.rs
  - crates/stratum-gate/src/lib.rs
  - crates/stratum-gate/src/poller.rs
  - docs/design/ADR.md
  - crates/stratum-controller/src/api/gate.rs
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---
## For developers

The gate protects the pod server and the controller from three kinds of excess: a signed request used twice, too many requests, and too many bytes held at once. All three live in memory and are lost on restart, which is why the start hold of GT-01.5 exists. This topic follows each mechanism to the line that enforces it and then the session stream pump, the one place the gate carries bytes in both directions without parsing them.

The route that feeds these mechanisms is described in GT-01. `docs/crates/stratum-gate.md` describes them as decisions 9 and 10 of the pod route. The plan named "challenge and login" routes for the rate limits. The code has no such names: the limited admission routes are `notice`, `redeem`, `operation` and `confirm` (`crates/stratum-gate/src/ratelimit.rs:399`).

The record cited for this topic, D13, is the Agentbox capability disposition. It does not itself state any limit in the gate (`docs/design/ADR.md:44`), so each figure below is evidenced by code alone.

## For the business

The front door puts a ceiling on how often one member, the applications acting for members, and the node as a whole can ask for things, and on how much data it will hold in flight at once. A busy or misbehaving client is told to wait and retry. It does not slow other members down, and it cannot make the node run out of memory by announcing large uploads.

A signed request can only be used once. If the front door restarts it cannot remember what it saw, so for a minute after a start it refuses to accept changes it cannot prove are new, and asks the client to try again. A member sees a brief "try again shortly", not a lost write.

## GT-02.1 Replay cache life

```mermaid
stateDiagram-v2
    [*] --> Absent
    Absent --> Reserved: reserve ok, expires at created plus 60 s
    Absent --> Stale: expires before now
    Absent --> Full: entries at capacity
    Reserved --> Duplicate: same event id again
    Reserved --> Absent: purged when expiry passes now
    Stale --> [*]
    Full --> [*]
    Duplicate --> [*]
```

**What it shows.** An event id is reserved once, for sixty seconds from its own creation time. A second presentation inside that window is a duplicate, one whose window has already ended is stale and a full cache refuses new ids without evicting live ones. Reserved ids are purged lazily, at the next reserve call, when their expiry is behind the cache's clock (`crates/stratum-gate/src/replay.rs:91`). The checks are in order: duplicate (`crates/stratum-gate/src/replay.rs:98`), stale (`crates/stratum-gate/src/replay.rs:102`), full (`crates/stratum-gate/src/replay.rs:105`). Default capacity is 65,536 (`crates/stratum-gate/src/replay.rs:29`).

**Why it is this way.** The retention equals the signing window of sixty seconds (`crates/stratum-gate/src/replay.rs:16`), so anything older cannot verify and need not be remembered. The cache's time is the caller's reading raised to the last reservation's by at most one second (`crates/stratum-gate/src/replay.rs:88`): of two requests whose readings straddle a second, the earlier cannot re-insert an entry the later one purged (`crates/stratum-gate/src/replay.rs:194`), while a clock set back further is followed, so a jump ahead does not leave the cache refusing fresh events (`crates/stratum-gate/src/replay.rs:214`).

**Invariant:** a full cache never evicts a live entry, so a flood of fresh ids returns 503 `replay_full` and does not make an old event replayable (`crates/stratum-gate/src/replay.rs:105`, refusal at `crates/stratum-gate/src/handler.rs:1664`).

## GT-02.2 Rate-limit decision

```mermaid
flowchart TB
    A["signed pod request authenticated<br/>crates/stratum-gate/src/handler.rs:1529"] --> P{"peek_available<br/>principal, app keys, node buckets<br/>crates/stratum-gate/src/handler.rs:1554"}
    P -->|"any bucket empty"| R1["429 pod_rate_limited with Retry-After<br/>crates/stratum-gate/src/handler.rs:494"]
    P -->|ok| H{"start hold?<br/>crates/stratum-gate/src/handler.rs:1570"}
    H -->|"inside hold"| R2["503 start_hold, no token taken"]
    H -->|no| B["body size and budget checks, body read<br/>crates/stratum-gate/src/handler.rs:1616"]
    B --> T{"take_permit_with_rate_limit<br/>lease, recheck, paused, low space<br/>crates/stratum-gate/src/directory.rs:662"}
    T -->|refused| R3["write refusal"]
    T -->|ok| L{"limiter.try_take<br/>crates/stratum-gate/src/directory.rs:674"}
    L -->|"bucket short"| R4["429 RateLimited with wait"]
    L -->|ok| W["one token off each bucket, permit if write<br/>crates/stratum-gate/src/directory.rs:681"]
```

**What it shows.** The rate check runs twice. An early peek refuses a client whose bucket is already empty, before any body is read. The real take happens later under the directory lock, together with the lease re-test and the pause check, so tokens are consumed only for a request that will be forwarded. The principal bucket is always counted, the application-key bucket only on the proxy listener, and the node bucket always (`crates/stratum-gate/src/ratelimit.rs:266`). Defaults are 10 per second with a burst of 20 per principal, 20 and 20 for application keys, and 40 and 40 for the node (`crates/stratum-gate/src/ratelimit.rs:32`).

**Why it is this way.** A refusal leaves every balance unchanged because the take is preceded by a refill-and-wait over all applicable buckets (`crates/stratum-gate/src/ratelimit.rs:307`), so a client refused by the node bucket is not also charged on its own. A per-principal map is trimmed once it passes 256 entries, keeping memory to active principals (`crates/stratum-gate/src/ratelimit.rs:295`).

**Invariant:** the admission routes are limited for the whole gate, not per caller, because the gate verifies no signature there and so has no principal to count by (`crates/stratum-gate/src/handler.rs:1885`, buckets at `crates/stratum-gate/src/ratelimit.rs:465`).

Two more limits sit outside the pod path. Tenant routes are counted per verified member and for the node, 30 a second with a burst of 60 and 60 a second with a burst of 120, constants of the gate rather than directory figures (`crates/stratum-gate/src/ratelimit.rs:74`, taken at `crates/stratum-gate/src/handler.rs:1221`). A browser WebSocket upgrade of the session stream (D28), which carries no signature, is counted for the whole gate against the directory's admission figure per minute (`crates/stratum-gate/src/handler.rs:1272`, `crates/stratum-gate/src/ratelimit.rs:531`).

## GT-02.3 Budget accounting

```mermaid
flowchart TB
    S["declared Content-Length<br/>crates/stratum-gate/src/handler.rs:1579"] --> C{"over directory max, total budget<br/>or listener cap?<br/>crates/stratum-gate/src/handler.rs:1585"}
    C -->|yes| E1["413 too_large, nothing read<br/>crates/stratum-gate/src/handler.rs:2404"]
    C -->|no| Q{"PUT and owner over quota?<br/>crates/stratum-gate/src/handler.rs:1594"}
    Q -->|yes| E2["507 over quota"]
    Q -->|no| PR{"proxy listener: try_reserve on proxy budget<br/>crates/stratum-gate/src/handler.rs:1606"}
    PR -->|full| E3["503 body_budget, Stratum-Busy gate, Retry-After 1"]
    PR -->|ok| GR{"try_reserve on gate budget<br/>crates/stratum-gate/src/handler.rs:1614"}
    GR -->|full| E3
    GR -->|ok| RD["read body"]
    RD --> UP["reservations held across the upstream task<br/>crates/stratum-gate/src/handler.rs:1699"]
    UP --> DR["drop returns bytes<br/>crates/stratum-gate/src/budget.rs:67"]
```

**What it shows.** Bytes are reserved against a gate-wide budget (512 MiB by default, `crates/stratum-gate/src/budget.rs:12`) before the body is read, and on the proxy listener also against its own cap. A reservation is an object that gives the bytes back when it is dropped, which happens when the upstream task ends.

**Why it is this way.** `try_reserve` takes the declared length and fails if the total would be exceeded (`crates/stratum-gate/src/budget.rs:43`), so a client cannot make the gate allocate more than the budget by announcing large bodies; a zero-length body always fits.

**Invariant:** the reservations are moved into the spawned upstream task and dropped only after the exchange completes, so a caller disconnecting does not release budget while the pod server is still receiving bytes (`crates/stratum-gate/src/handler.rs:1699`).

## GT-02.4 Stream pump

```mermaid
sequenceDiagram
    autonumber
    participant CL as client browser
    participant HD as relay_session_stream<br/>crates/stratum-gate/src/handler.rs:1290
    participant PP as pump_session_stream<br/>crates/stratum-gate/src/stream_pump.rs:197
    participant CT as controller tenant socket
    CL->>HD: GET sessions stream with websocket upgrade
    HD->>CT: rebuilt head, five named fields copied, plus the gate-attested origin on the browser path (handler.rs:1303, handler.rs:1314)
    CT-->>HD: head, status 101 or a refusal (handler.rs:1360)
    HD-->>CL: head written to client
    HD->>PP: pump_upgraded with leftover bytes (handler.rs:1396)
    par downstream
        CT-->>PP: read in 8 KiB pieces (stream_pump.rs:42)
        PP-->>CL: write with 10 s stall bound (stream_pump.rs:101)
    and upstream
        CL->>PP: read pieces (stream_pump.rs:159)
        PP->>CT: write through (stream_pump.rs:159)
    end
    Note over PP: either side ending is answered by the other within the stall bound (stream_pump.rs:197)
    PP-->>HD: StreamEnd with outcome and byte counts (stream_pump.rs:197)
    HD->>HD: abort sets zero linger and drops the socket (handler.rs:1424)
```

**What it shows.** After a 101, the gate stops parsing and copies bytes in both directions. A write to the client that makes no progress for ten seconds cuts the connection. When the controller ends the stream, the client has the same ten seconds to finish its own side. The outcome is logged as one of `session_stream_closed`, `session_stream_client_stalled`, `session_stream_client_never_closed` or `session_stream_client_gone` (`crates/stratum-gate/src/stream_pump.rs:74`).

**Why it is this way.** A quiet connection is not a fault: the pump applies a stall bound to writes, not an idle timeout on reads, so a stream that is silent for an hour stays open (test `crates/stratum-gate/src/stream_pump.rs:303`). Only a stalled or never-closing client is reset instead of closed (`crates/stratum-gate/src/stream_pump.rs:69`).

**Invariant:** bytes already read with the head are written first and counted, so the byte tally in the log line equals bytes moved in each direction (`crates/stratum-gate/src/stream_pump.rs:133`, `crates/stratum-gate/src/stream_pump.rs:166`; test at `crates/stratum-gate/src/stream_pump.rs:401`).

## GT-02.5 Restart and boot identifier

```mermaid
sequenceDiagram
    autonumber
    participant GT as gate start<br/>crates/stratum-gate/src/lib.rs:1028
    participant CT as controller directory poll
    participant RQ as signed mutation
    participant SG as start_guard<br/>crates/stratum-gate/src/handler.rs:1809
    GT->>GT: started_at from clock, random boot id, empty replay cache (lib.rs:1054)
    GT->>CT: every poll names the boot id and tainted flag (poller.rs:58)
    Note over CT: tainted for 60 s after start and after an unanswered write (directory.rs:36)
    RQ->>SG: created before start plus 5 s
    SG-->>RQ: 503 start_hold with Retry-After if created at or after start (handler.rs:1847)
    SG-->>RQ: 401 before_start if created before start (handler.rs:1858)
    RQ->>SG: created more than 5 s ahead of gate clock
    SG-->>RQ: 401 clock_ahead (handler.rs:1824)
    Note over SG: INVARIANT: hold ends at start plus 5 plus 60 s (handler.rs:1831)
    Note over GT: DEBT: the replay cache is memory only, so the start hold is the whole substitute for persistence (handler.rs:1800)
```

**What it shows.** Because the replay cache is empty after a start, the gate cannot know whether an old event was already spent. For mutations it refuses events dated up to the start plus five seconds until they could no longer be fresh, 503 for a client that signed after the start, 401 for one that signed before. The boot identifier lets the controller tell a new gate process from the same one reconnecting.

**Why it is this way.** Any event accepted before the restart was dated before the start plus the five-second allowance, so refusing mutations dated up to that floor for the retention period closes the replay gap without persisting the cache (`crates/stratum-gate/src/replay.rs:16`, `crates/stratum-gate/src/replay.rs:26`). Reads have a nil allowance and keep the strict test.

The controller keeps one gate, the newest identifier; a replaced gate's poll is recorded as a report, renews no lease and is refused (`crates/stratum-controller/src/api/gate.rs:9`).
