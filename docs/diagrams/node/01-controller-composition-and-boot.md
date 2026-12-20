---
id: ND-01
title: The controller, composition and boot
area: node
governing: [docs/crates/stratum-controller.md, docs/design/DDD.md, docs/design/ADR.md]
adrs: [D01, D06]
sources:
  - crates/stratum-controller/src/lib.rs
  - crates/stratum-controller/src/main.rs
  - crates/stratum-controller/src/boot.rs
  - crates/stratum-controller/src/server.rs
  - crates/stratum-controller/src/listener.rs
  - crates/stratum-controller/src/quota.rs
  - crates/stratum-controller/src/sockets.rs
  - crates/stratum-controller/src/statelock.rs
  - crates/stratum-controller/src/readiness_work.rs
  - crates/stratum-controller/src/clock.rs
  - crates/stratum-controller/src/fsutil.rs
  - crates/stratum-controller/src/token.rs
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---

## For developers

`stratumd` is the node controller. `lib.rs` declares the modules and the public surface; `main.rs` is a thin `clap` front end that builds `ServeOptions` and calls `start`, or runs one of the offline commands (`restore`, `verify-restore`, `purge`, `verify-archive`, `audit verify`). The crate doc comment in `lib.rs` is the long-form contract for the boot order, the sockets and the lock order, and this topic checks it against the code.

Boot is two layers. `server.rs` `start` takes the state directory lock, then calls `boot::boot` on a blocking thread, and only afterwards binds the TCP listener, builds the shared `App` state and spawns the background tasks. `boot::boot` itself touches only the state directory, the store and the signer. A failure in the store, the signer or a legacy key file stops the start; a failure of the audit chain, the stored-config projection, or (when the store already names the node) the signer being unreachable is recorded in a `degraded` set that `/readyz` reports.

Read this topic with ND-08 (the routes the router serves), ND-04 (the store, held) and ND-06 (the signer the controller talks to).

## For the business

The controller is the one program on a node that owns the member list, the node's settings and the audit record. Starting it is deliberately cautious: it refuses to start if another copy is already running on the same data, refuses to start if it finds a leftover private-key file where none belongs, and refuses to listen on anything but the machine's own loopback address unless the operator says the network is private. If something non-fatal is wrong, such as the signing service being briefly unreachable, the node starts anyway and says plainly that it is degraded, so a restart after a short outage does not turn into a longer one.

## ND-01.1 Module map

```mermaid
flowchart TB
    subgraph FRONT["Front end"]
        MAIN["main.rs: clap commands<br/>main.rs:656 run"]
    end
    subgraph CORE["Composition"]
        LIB["lib.rs: module list<br/>lib.rs:343"]
        SRV["server.rs: start and App<br/>server.rs:1079"]
        BOOT["boot.rs: boot<br/>boot.rs:317"]
    end
    subgraph EDGE["Edge of the process"]
        LST["listener.rs: Limited<br/>listener.rs:108"]
        SOCK["sockets.rs: bind<br/>sockets.rs:47"]
        LCK["statelock.rs: StateLock<br/>statelock.rs:107"]
        RDY["readiness_work.rs: respond<br/>readiness_work.rs:141"]
    end
    subgraph SUPPORT["Support"]
        CLK["clock.rs: Clock trait<br/>clock.rs:16"]
        FS["fsutil.rs: DIR_MODE<br/>fsutil.rs:18"]
        TOK["token.rs: ensure<br/>token.rs:109"]
    end
    MAIN --> SRV
    LIB --> SRV
    SRV --> LCK
    SRV --> BOOT
    BOOT --> TOK
    BOOT --> FS
    SRV --> LST
    SRV --> SOCK
    SRV --> RDY
    SRV --> CLK
```

**What it shows.** The controller's own modules grouped by role. `start` is the only place that wires them: it takes the lock, calls `boot`, binds, and hands the result to the router and to the background tasks. The domain modules (members, backup, restore, work, federation, memory and the rest) hang off `App` and are covered in their own topics.

**Why it is this way.** D01 ships a modular Rust workspace with the controller as the single composition root, and D06 keeps authoritative state in one local transactional store that only the controller opens. The module list at `crates/stratum-controller/src/lib.rs:343` is private (`mod`), with a small `pub use` surface at `crates/stratum-controller/src/lib.rs:378`, so the binary and the integration tests see only the options, the commands and the constants.

**Invariant:** wall-clock time is injected, not read ambiently: `Clock` has `now` and `monotonic` (`crates/stratum-controller/src/clock.rs:16`), the only `SystemTime::now` is the `SystemClock` implementation (`crates/stratum-controller/src/clock.rs:37`), and `start` reads `options.clock.now()` once at entry (`crates/stratum-controller/src/server.rs:1080`). Interval timing outside the gate lease (request-head deadlines at `crates/stratum-controller/src/listener.rs:63`, quota rounds at `crates/stratum-controller/src/quota.rs:104`) still reads `Instant::now` directly.

## ND-01.2 Boot sequence

```mermaid
sequenceDiagram
    participant CLI as run<br/>main.rs:656
    participant ST as start<br/>server.rs:1079
    participant LK as acquire<br/>statelock.rs:107
    participant BT as boot<br/>boot.rs:317
    participant TK as ensure<br/>token.rs:109
    CLI->>ST: ServeOptions (main.rs:445)
    ST->>LK: lock_state_dir on a blocking thread (server.rs:1242)
    Note over LK: INVARIANT: non-blocking exclusive flock,<br/>a second holder is refused, statelock.rs:116
    LK-->>ST: StateLock
    ST->>BT: boot on the same thread (server.rs:1087)
    Note over BT: refuse any v1 key material<br/>in the state directory, boot.rs:333
    BT->>BT: open store, settle node key (boot.rs:355)
    Note over BT: signer unreachable but the store names the node:<br/>start with signer degraded, boot.rs:360
    BT->>BT: verify audit chain, degraded audit (boot.rs:378)
    BT->>TK: bootstrap token (boot.rs:382)
    BT->>BT: reconcile stratum.toml (boot.rs:383)
    BT->>BT: head revision becomes active (boot.rs:392)
    BT->>BT: clean backup staging (boot.rs:414)
    BT-->>ST: Booted
    ST->>ST: setup_pods, bind TCP, build App (server.rs:1096)
    ST->>ST: spawn router and background tasks (server.rs:1194)
```

**What it shows.** The order of the start, from the lock to the first listening socket. Everything before the TCP bind can fail the start; after the bind, only background tasks remain.

**Why it is this way.** The lock is taken before boot so that a controller still draining under the old lock cannot overlap the new one (comment at `crates/stratum-controller/src/server.rs:1092`). The signer is settled before the audit check so that the node DID the store records is checked against the signer's key before anything is served (`crates/stratum-controller/src/boot.rs:355`). D06 owns the store; the order here is recorded in the `lib.rs` crate documentation, steps 1 to 8 (`crates/stratum-controller/src/lib.rs:160`).

**Drift:** the boot order in the crate documentation (`crates/stratum-controller/src/lib.rs:155`) lists eight steps and none of them is the state directory lock, which is described separately (`crates/stratum-controller/src/lib.rs:143`) and taken in `start` before `boot` runs (`crates/stratum-controller/src/server.rs:1086`); a reader of `boot` alone does not see it. Step 1 of that list, the non-loopback `--listen` refusal, likewise runs in `lock_state_dir` before the lock is taken (`crates/stratum-controller/src/server.rs:1247`), not in `boot`.

## ND-01.3 Listeners and sockets

```mermaid
flowchart TB
    TCP["TCP listener<br/>loopback by default<br/>server.rs:1115"]
    LIM["Limited accept:<br/>64 permits, head deadline<br/>listener.rs:132"]
    ROUTER["api router<br/>server.rs:1185"]
    subgraph UDS["Unix sockets, only on a node with pods"]
        TEN["tenant.sock<br/>server.rs:1511"]
        GATE["gate.sock<br/>server.rs:1512"]
        PRX["proxy.sock, work only<br/>server.rs:1592"]
        EGR["egress.sock, egress only<br/>server.rs:1569"]
    end
    BIND["bind: temp name, mode 0600, rename<br/>sockets.rs:62"]
    SERVE["serve_socket: same Limited wrapper<br/>server.rs:1363"]
    TCP --> LIM --> ROUTER
    TEN --> BIND
    GATE --> BIND
    PRX --> BIND
    EGR --> BIND
    BIND --> SERVE
    SERVE --> LIM
```

**What it shows.** One public TCP listener and up to four Unix sockets, all wrapped by the same `Limited` listener that caps connections and arms a request-head deadline. Each Unix socket is created under a temporary name, set to mode `0600` and renamed onto its final name, so it never exists with a wider mode.

**Why it is this way.** Each socket serves a different caller class with a different router: the tenant socket for members' tooling, the gate socket for the sync gate's directory poll, the proxy and egress sockets for the pod proxy and the egress service (callers are ND-08 and the work topics). A leftover file at a socket name is replaced only if it is a socket (`crates/stratum-controller/src/sockets.rs:51`); anything else refuses the start (`crates/stratum-controller/src/sockets.rs:54`).

**Invariant:** every controller socket is created `0600` (`crates/stratum-controller/src/sockets.rs:37`).

**Tension (listener rationale vs bind option):** the connection cap is justified in `crates/stratum-controller/src/listener.rs:37` as sized for "a loopback administration interface with one operator", while `start` also accepts a non-loopback bind when the caller asserts a private network and only warns (`crates/stratum-controller/src/server.rs:1125`).

## ND-01.4 State directory lock

```mermaid
stateDiagram-v2
    [*] --> Resolving: acquire
    Resolving --> Refused: dangling symlink
    Resolving --> Opening: lock path derived
    Opening --> Contended: flock would block
    Opening --> Held: flock taken
    Contended --> Refused: StateLockError.Held
    Held --> Released: holder exits or drops
    Released --> [*]
    Refused --> [*]
    note right of Resolving
        statelock.rs:71 resolves the directory,
        statelock.rs:79 refuses a dangling link
    end note
    note right of Held
        statelock.rs:116 non-blocking
        exclusive flock on the dot file
        beside the state directory
    end note
    note right of Released
        statelock.rs:64 unlock on drop
    end note
```

**What it shows.** How `serve`, `restore` and `purge` exclude each other. The lock is a file beside the state directory, named from the resolved directory so every spelling of the path takes the same lock; it is never removed and is released when the holder exits.

**Why it is this way.** A restore needs the state directory absent or empty and renames a staged directory onto it, so the lock cannot live inside it (`crates/stratum-controller/src/statelock.rs:1`). The lock file is on the same volume in each container that mounts the state volume, so `flock` is honoured across containers on one host (same comment). `STATE_LOCK_SUFFIX` is the public suffix constant (`crates/stratum-controller/src/statelock.rs:26`).

**Invariant:** the lock is taken without waiting; a second holder gets `Held` and the start is refused (`crates/stratum-controller/src/statelock.rs:120`).

## ND-01.5 Readiness gates

```mermaid
flowchart TB
    REQ["GET /readyz<br/>readiness_work.rs:141 respond"]
    BASE["node status from the store view:<br/>unconfigured, ready or degraded<br/>boot.rs:116 degraded set"]
    HASRUN{"node has a runner?"}
    PROBE["probe runner info<br/>readiness_work.rs:80"]
    PROXY["proxy reachable?<br/>readiness_work.rs:104"]
    UNC{"status is unconfigured?"}
    DEG["degraded, HTTP 503<br/>readiness_work.rs:182"]
    PLAIN["answer unchanged"]
    REQ --> BASE --> HASRUN
    HASRUN -- no --> PLAIN
    HASRUN -- yes --> PROBE --> PROXY --> UNC
    UNC -- yes --> PLAIN
    UNC -- no --> DEG
```

**What it shows.** How the work services change the readiness answer. Without a runner the answer is the base status. With one, an unreachable runner, a runner that belongs to another node, or an unreachable proxy turns a configured node's answer into `degraded` with HTTP 503. The runner and proxy facts are added to the body either way.

**Why it is this way.** An unconfigured node is never degraded by the work services: setup claims only a node that reports `unconfigured`, and neither service can be expected before the claim (found in a host trial, recorded at `crates/stratum-controller/src/readiness_work.rs:174`). `boot` contributes `signer`, `audit` and `projection` to the degraded set (`crates/stratum-controller/src/boot.rs:376`, `crates/stratum-controller/src/boot.rs:380`, `crates/stratum-controller/src/boot.rs:385`).

**Invariant:** a runner that answers for a different node is treated as unusable (`node_matches` must be `Some(true)`, `crates/stratum-controller/src/readiness_work.rs:64`).

## ND-01.6 Offline commands

```mermaid
flowchart TB
    CMD{"stratumd command<br/>main.rs:656 run"}
    SERVE["serve<br/>main.rs:658"]
    RESTORE["restore<br/>main.rs:659"]
    VR["verify-restore<br/>main.rs:695"]
    PURGE["purge<br/>main.rs:708"]
    VA["verify-archive<br/>main.rs:713"]
    AUD["audit verify<br/>main.rs:719"]
    LOCKED["take the state directory lock<br/>statelock.rs:107"]
    NOLOCK["read only, no lock taken here"]
    EXIT["exit 3 if installed but<br/>the final sync failed<br/>main.rs:35"]
    CMD --> SERVE --> LOCKED
    CMD --> RESTORE --> LOCKED
    CMD --> PURGE --> LOCKED
    CMD --> VR --> NOLOCK
    CMD --> VA --> NOLOCK
    CMD --> AUD --> NOLOCK
    RESTORE --> EXIT
```

**What it shows.** The six commands. Three take the exclusive state lock (`serve`, `restore`, `purge`, named at `crates/stratum-controller/src/lib.rs:143`); the three verifiers read only. `restore` has a distinct exit status 3 for the case where the directory was installed but its parent directory could not be synced.

**Why it is this way.** Each command is a library entry (`restore_with_pods`, `PurgeRun`, `verify_archive`, `audit_verify`) so the same code runs under test and in the binary (`crates/stratum-controller/src/main.rs:659`). The detail of backup, restore and purge is ND-07.

The binary prints each library report line by line through `out` (`crates/stratum-controller/src/main.rs:376`); `say` (`crates/stratum-controller/src/main.rs:382`) is used only by `purge`, which must not delete before its basis is on the console (`crates/stratum-controller/src/main.rs:594`).

**Open:** the `lib.rs` crate documentation says the three state-lock commands refuse "while another holds it" (`crates/stratum-controller/src/lib.rs:145`), and says nothing about how long an operator should expect `serve` to drain before `restore` can run; `wait` releases the lock only after every background task ends (`crates/stratum-controller/src/server.rs:1008`).
