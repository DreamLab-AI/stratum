---
id: WS-07
title: The model gateway
area: workspace
governing:
  - docs/design/agent-runtime.md
  - docs/design/ADR.md
adrs: [D13]
sources:
  - crates/stratum-gateway/src/lib.rs
  - crates/stratum-gateway/src/main.rs
  - crates/stratum-gateway/src/config.rs
  - crates/stratum-gateway/src/gateway.rs
  - crates/stratum-gateway/src/server.rs
  - crates/stratum-gateway/src/consent.rs
  - crates/stratum-gateway/src/ledger.rs
  - crates/stratum-gateway/src/meter.rs
  - crates/stratum-gateway/src/upstream.rs
  - crates/stratum-gateway/src/socket.rs
  - crates/stratum-gateway/src/lock.rs
  - deploy/examples/gateway.example.toml
  - deploy/examples/gateway-consent.example.toml
  - deploy/workhorse/profile.toml
  - docs/design/agent-runtime.md
  - docs/design/ADR.md
verified_commit: 131594a05271fee5127352597ceefc3213fb4328
---
## For developers

`stratum-gateway` is a host daemon that holds the node's model API keys and gives each member a Unix socket with authorised routes and budgets (`crates/stratum-gateway/src/lib.rs:1`). The workspace has no network, so a harness reaches a model either under the member's own subscription login through the egress allowlist, or through this gateway. The gateway is the first kind of route D09 describes, the metered one (`docs/design/ADR.md:32`).

A request goes through six steps, in this order: who, which route, consent, budget, upstream, metering (`crates/stratum-gateway/src/lib.rs:13`). The member is the socket the request arrived on and nothing in the request is read for identity. The request's `model` selects a configured route and nothing else, and no request is passed to a destination the configuration does not name.

This topic does not cover TLS certificate handling beyond the dialer's address rule, the SQLite writer thread's batching, or the per-provider request shaping in `shape`.

**Drift (D09 vs profile):** D09 says no shipped profile points a harness at the gateway (`docs/design/ADR.md:32`), while the workhorse profile carries a `model-gateway-opencode` feature that sets an OpenCode provider and default model against the member's gateway socket (`deploy/workhorse/profile.toml:116`).

**Drift (design vs code):** the runtime design describes cost-aware route selection by a nearest-neighbour selector as a sidecar (`docs/design/agent-runtime.md:50`), and this crate has no selection step: the route is the one the request's model name maps to (`crates/stratum-gateway/src/server.rs:625`).

## For the business

Members can use hosted AI models without ever holding the provider's key. The node's administrator decides which models each member may use, and sets a daily or monthly allowance in tokens or in money. When an allowance is used up, the request is turned away with a clear message saying which allowance and when it resets.

Using a model hosted outside the organisation needs a recorded consent from the member, tied to the specific provider and the class of data it will see. If the provider or the data class changes, the old consent no longer counts.

Models that run on the organisation's own machines need no consent and are held to staying on the private network. Prompts and answers are never stored by the gateway, only counts of use.

## WS-07.1 The gateway in the workspace picture

```mermaid
flowchart TB
    subgraph WSC["workspace container, no network"]
        direction TB
        HAR["harness, OpenCode in the shipped profile<br/>deploy/workhorse/profile.toml:116"]
        BRG["bridge on loopback port 8119<br/>deploy/workhorse/profile.toml:97"]
    end
    subgraph HOST["host"]
        direction TB
        SOCK["one socket per member, in that member's own directory<br/>crates/stratum-gateway/src/lib.rs:7"]
        GW["stratum-gateway holds the route keys, root-owned files<br/>crates/stratum-gateway/src/lib.rs:7"]
        CNS["consent file, outside every workspace<br/>crates/stratum-gateway/src/consent.rs:1"]
        DB["usage database, counters only<br/>crates/stratum-gateway/src/lib.rs:40"]
        UP["upstream model, local or remote<br/>crates/stratum-gateway/src/upstream.rs:1"]
    end
    HAR --> BRG
    BRG --> SOCK
    SOCK --> GW
    GW --> CNS
    GW --> DB
    GW --> UP
```

**What it shows.** The harness talks to a loopback address inside its container. A bridge carries that to the member's socket, and the host daemon does everything else.

**Why it is this way.** The runner mounts a member's socket directory into that member's workspace alone (`crates/stratum-gateway/src/lib.rs:7`), and the key never enters the workspace. The profile sets a placeholder key because the gateway ignores whatever a harness sends as one (`deploy/workhorse/profile.toml:99`).

**Invariant:** a key appears in no log, error or answer: an upstream's 401 or 403 is replaced, and an answer that contains the route's key is withheld (`crates/stratum-gateway/src/lib.rs:38`, `crates/stratum-gateway/src/server.rs:1248`).

**Debt:** the model name `default` is a convention, not configuration. The operator's gateway must offer a model of that name on an OpenAI-style route, and a member not granted it gets a 404 from OpenCode until they set their own model (`deploy/workhorse/profile.toml:104`).

## WS-07.2 Request path

```mermaid
sequenceDiagram
    autonumber
    participant HR as harness
    participant SV as Call handle and forward<br/>crates/stratum-gateway/src/server.rs
    participant CN as Consents<br/>crates/stratum-gateway/src/consent.rs
    participant LG as Ledger<br/>crates/stratum-gateway/src/ledger.rs
    participant UP as upstream
    HR->>SV: POST on the member's socket (crates/stratum-gateway/src/server.rs:534)
    SV->>SV: select route by endpoint API and model name (crates/stratum-gateway/src/server.rs:625)
    Note over SV: no granted route offers the model, answer is 404 model_not_found,<br/>crates/stratum-gateway/src/server.rs:712
    SV->>CN: usable, remote routes only (crates/stratum-gateway/src/server.rs:584)
    CN-->>SV: Recorded, Missing or Unavailable (crates/stratum-gateway/src/consent.rs:130)
    SV->>SV: server-side tools refused unless the route allows them (crates/stratum-gateway/src/server.rs:747)
    SV->>LG: reserve the worst case against every covering budget (crates/stratum-gateway/src/server.rs:793)
    LG-->>SV: Hold, or a refusal with the budget, limit and reset time (crates/stratum-gateway/src/ledger.rs:468)
    SV->>UP: build request with the route's key (crates/stratum-gateway/src/server.rs:813)
    UP-->>SV: answer, whole or streamed
    SV->>LG: usage reported replaces the reservation (crates/stratum-gateway/src/ledger.rs:1000)
    SV-->>HR: answer forwarded
```

**What it shows.** The checks are in a fixed order, and each refusal is a distinct error code: model not found, consent required, consent unavailable, and budget exhausted with status 429. The reservation is taken before the request is sent, and settled when the hold is dropped.

**Why it is this way.** A member who asks for a model on a route not granted to them learns nothing about routes that are not theirs, so an ungranted model and a nonexistent one give the same answer (`crates/stratum-gateway/src/server.rs:711`). The budget check and the reservation are one step under one lock, so concurrent requests cannot both fit under the same remaining allowance (`crates/stratum-gateway/src/ledger.rs:468`).

**Invariant:** no request is ever passed through to a destination the configuration does not name (`crates/stratum-gateway/src/lib.rs:15`).

## WS-07.3 Consent states

```mermaid
stateDiagram-v2
    [*] --> Unavailable
    Unavailable --> Missing: file read, no matching record
    Unavailable --> Recorded: file read, record matches
    Missing --> Recorded: operator records consent
    Recorded --> Missing: route reclassified or repointed
    Recorded --> Unavailable: file unreadable or invalid
    Missing --> Unavailable: file unreadable or invalid
```

**What it shows.** Consent is a verdict, not a flag: recorded, missing, or unavailable when the file cannot be read, in which case no remote route is allowed. A record matches only while member, route, data class and upstream host all equal the current configuration.

**Why it is this way.** A route that is reclassified or pointed elsewhere needs a new consent (`crates/stratum-gateway/src/consent.rs:3`). The file is re-read whenever it changes (`crates/stratum-gateway/src/consent.rs:114`), and `readyz` reports not ready when it cannot be used (`crates/stratum-gateway/src/server.rs:568`).

**Tension (D09 text vs code):** D09 describes consent by a client-signed grant, while the gateway reads consent from an operator-written file, a difference the ADR itself records (`docs/design/ADR.md:32`, `crates/stratum-gateway/src/consent.rs:1`).

**Invariant:** a local route needs no consent and a remote route with no readable consent file is refused (`crates/stratum-gateway/src/server.rs:584`).

## WS-07.4 Ledger and meter

```mermaid
flowchart TB
    RSV["reserve: used plus held plus requested must fit every covering budget<br/>crates/stratum-gateway/src/ledger.rs:468"]
    HOLD["Hold: settled once, by release or by drop<br/>crates/stratum-gateway/src/ledger.rs:873"]
    NS["never sent upstream: charged nothing<br/>crates/stratum-gateway/src/ledger.rs:859"]
    END["answer ended properly: the upstream's reported output, else answer bytes<br/>crates/stratum-gateway/src/ledger.rs:953"]
    CUT["stream cut: larger of bytes received and last reported count<br/>crates/stratum-gateway/src/ledger.rs:953"]
    LOST["sent, no answer: the whole reserved output is charged<br/>crates/stratum-gateway/src/ledger.rs:953"]
    CAP["any report capped at four times the reservation, plus an input allowance<br/>crates/stratum-gateway/src/ledger.rs:51"]
    MET["meter reads usage from a whole body or from the lines of a stream<br/>crates/stratum-gateway/src/meter.rs:58"]
    WR["writer thread adds each settled request to SQLite and syncs<br/>crates/stratum-gateway/src/ledger.rs:792"]
    RSV --> HOLD
    HOLD --> NS
    HOLD --> END
    HOLD --> CUT
    HOLD --> LOST
    END --> CAP
    MET --> END
    CAP --> WR
```

**What it shows.** Every request reserves its worst case up front and is settled exactly once. What the upstream reports replaces the reservation, and a cut or silent answer is charged conservatively.

**Why it is this way.** What an upstream reports is not trusted without bound, so a count is capped at a multiple of what the request reserved and the database is repaired at start if a counter is not a whole number (`crates/stratum-gateway/src/ledger.rs:13`). Usage is counted per member, UTC day, route and model.

**Debt:** a request in flight when the process is killed is never settled and so is not counted, at most `max_in_flight_per_member` requests per member (`crates/stratum-gateway/src/ledger.rs:9`).

**Open:** a budget with no `routes` list covers every route, including one since removed from the configuration, so a budget's reach can outlive the route it was written for (`crates/stratum-gateway/src/config.rs:424`).

## WS-07.5 Configuration

```mermaid
flowchart TB
    CFG["Config, every table refuses unknown keys<br/>crates/stratum-gateway/src/config.rs:458"]
    LIM["Limits: body, in-flight bytes, timeouts, connections<br/>crates/stratum-gateway/src/config.rs:69"]
    RT["Route: name, API style, locality, data class, models, key file<br/>crates/stratum-gateway/src/config.rs:372"]
    LOC["local resolves only to non-public addresses, remote only to public ones<br/>crates/stratum-gateway/src/upstream.rs:112"]
    MB["Member: id and granted routes<br/>crates/stratum-gateway/src/config.rs:437"]
    BG["Budget: day or month, tokens or cost, optional route list<br/>crates/stratum-gateway/src/config.rs:419"]
    SOK["socket path at most 107 bytes, member key takes 64<br/>crates/stratum-gateway/src/config.rs:24"]
    LCK["two advisory locks, socket directory then state directory<br/>crates/stratum-gateway/src/lock.rs:1"]
    CFG --> LIM
    CFG --> RT
    CFG --> MB
    RT --> LOC
    MB --> BG
    CFG --> SOK
    CFG --> LCK
```

**What it shows.** The host-only file defines routes, members and their budgets. It is checked as far as can be done without opening a connection, including the ownership and mode of every file it names.

**Why it is this way.** A lock answers whether another gateway is serving, because under the shipped unit root without `CAP_DAC_OVERRIDE` cannot connect to another user's 0600 socket, so a live socket looks dead (`crates/stratum-gateway/src/lock.rs:3`). The member's socket is created in a staging directory and then renamed into place, as the hub does (`crates/stratum-gateway/src/socket.rs:1`).

**Invariant:** a key is never sent in clear across the network: a route with `key_file` cannot set `plaintext_lan` (`crates/stratum-gateway/src/config.rs:896`), and plain http without `plaintext_lan` is accepted only to a loopback host (`crates/stratum-gateway/src/config.rs:882`).
