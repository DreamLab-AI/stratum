---
id: NODE-03
title: The stratumd controller
area: node
governing: [docs/expectations/step-1.md, docs/design/ADR.md]
adrs: [D02, D06, D08, D12]
sources:
  - crates/stratum-controller/src/lib.rs
  - crates/stratum-controller/src/main.rs
  - crates/stratum-controller/src/boot.rs
  - crates/stratum-controller/src/server.rs
  - crates/stratum-controller/src/listener.rs
  - crates/stratum-controller/src/projection.rs
  - crates/stratum-controller/src/configs.rs
  - crates/stratum-controller/src/token.rs
  - crates/stratum-controller/src/api/mod.rs
  - crates/stratum-controller/src/api/policy.rs
  - crates/stratum-controller/src/api/context.rs
  - crates/stratum-controller/src/api/admin.rs
  - crates/stratum-controller/src/api/public.rs
  - crates/stratum-controller/src/api/bootstrap.rs
  - crates/stratum-controller/src/api/setup.rs
  - crates/stratum-node-config/src/schema.rs
  - docs/expectations/step-1.md
  - docs/design/ADR.md
verified_commit: d93cefc7c7cf8264b0d3ad6f0f49bdf1e9eee134
---
## For developers

`stratum-controller` is the unpublished crate behind the `stratumd` binary. It composes the four libraries (signed requests and claim bodies from `stratum-node-core`, schema and preview from `stratum-node-config`, the authoritative SQLite state from `stratum-store`, node-key custody from `stratum-signer`) into a loopback HTTP API, an unauthenticated setup page and three offline commands (`crates/stratum-controller/src/lib.rs:3`). The binary is a thin `clap` front end over `start`, `restore`, `verify_restore` and `audit_verify` (`crates/stratum-controller/src/main.rs:37`).

Read this topic to learn: the order `stratumd serve` boots in and why each step sits where it does; what every request passes before a handler sees it; which routes need the administrator; the order a mutating request is checked in, compared with the contract; how an applied revision becomes active; what `/readyz` reports and when; and how `stratum.toml` is kept a projection rather than a source of truth.

Every handler runs on a blocking thread under one mutex that guards the store and the in-memory runtime together (`crates/stratum-controller/src/server.rs:126`, `crates/stratum-controller/src/api/mod.rs:30`), so requests are serialised end to end.

Not covered here: the bootstrap claim end to end, including the token file and the client's local checks (FLOW-01); backup building, restore and `verify-restore` (FLOW-02); the container wiring, the `--bind-private-network` flag as deployed and `/readyz` image digests (DEP-01). The store's transaction semantics and the signer's keystore are NODE-01 and NODE-02.

## For the business

This is the node itself: the program the operator starts on the host. On a fresh install it comes up "unconfigured", writes a one-time token that only someone with access to the machine can read, and waits to be claimed. After that it accepts configuration changes and backup requests only when they are signed by the one administrator key that claimed it.

It is reachable only from the machine it runs on. It refuses requests that arrive under any other host name, that come from a web page on another site, or that are too large or too slow, before it looks at who sent them. That is what stops a malicious web page in the operator's browser, or another program on the host, from driving it.

The configuration file on disk is a copy for people to read. Editing it by hand changes nothing: the node rewrites it from its database at the next start and records that it did. The health endpoint tells monitoring whether the node is ready, unclaimed or degraded, and whether it is running a restored backup.

## NODE-03.1 Boot order of `stratumd serve`

```mermaid
flowchart TB
    A["listen override checked first,<br/>loopback unless PrivateNetwork<br/>crates/stratum-controller/src/boot.rs:139"]
    B["state directory created,<br/>store opened<br/>crates/stratum-controller/src/boot.rs:144"]
    C["node key settled against the<br/>recorded node DID<br/>crates/stratum-controller/src/boot.rs:146"]
    D["key temporaries reported,<br/>never removed<br/>crates/stratum-controller/src/boot.rs:147"]
    E["audit chain verified,<br/>failure marks degraded audit<br/>crates/stratum-controller/src/boot.rs:150"]
    F["bootstrap token ensured while unbound,<br/>removed once bound<br/>crates/stratum-controller/src/boot.rs:154"]
    G["stratum.toml reconciled from the store,<br/>failure marks degraded projection<br/>crates/stratum-controller/src/boot.rs:155"]
    H["head activated if ahead of active<br/>crates/stratum-controller/src/boot.rs:162"]
    I["running document is the head,<br/>or the seed when none<br/>crates/stratum-controller/src/boot.rs:167"]
    J["restored flag derived from the audit log<br/>crates/stratum-controller/src/boot.rs:176"]
    K["configured listen.address must be loopback<br/>crates/stratum-controller/src/boot.rs:186"]
    L["exact-name backup staging removed<br/>crates/stratum-controller/src/boot.rs:189"]
    M["listener bound only after boot succeeds<br/>crates/stratum-controller/src/server.rs:247"]
    A --> B --> C --> D --> E --> F --> G --> H --> I --> J --> K --> L --> M
```

**What it shows.** The fixed order of `boot`, run on a blocking thread before any socket is bound, so a refused start binds nothing (`crates/stratum-controller/src/server.rs:230`). Fatal steps return a `BootError`; the audit check and projection reconcile only degrade readiness.

**Why it is this way.** The override is checked before anything is touched so that a non-loopback bind creates no state directory (E1.1, `docs/expectations/step-1.md:43`). The key is settled against the DID the store records, so a missing or different keystore refuses the start and generates nothing (E1.11, `crates/stratum-controller/src/boot.rs:205`). The state directory comes from `--state-dir` because the configuration lives in the store inside it (`docs/expectations/step-1.md:116`).

**Invariant:** a store that records a node DID never gets a new key: `settle_key` takes the `load_expecting` path and returns its error without falling through to creation (`crates/stratum-controller/src/boot.rs:206`).

**Invariant:** a token file never outlives a binding: once an administrator is bound, boot removes any token file instead of installing it (`crates/stratum-controller/src/token.rs:119`), and a claim that lands between the check and the install also removes it (`crates/stratum-controller/src/token.rs:154`).

**Drift (schema vs controller):** the schema describes `storage.state_dir` as the directory holding the store, keystore and token (`crates/stratum-node-config/src/schema.rs:461`), but the controller never reads it; `--state-dir` is the only source (`crates/stratum-controller/src/main.rs:43`). The contract records this as a Step 1 limit (`docs/expectations/step-1.md:116`).

**Debt:** a crashed key creation leaves a temporary that boot only warns about (`crates/stratum-controller/src/boot.rs:236`); removing it is left to the operator while no controller runs (`docs/expectations/step-1.md:99`).

**Tension (backup vs boot clean-up):** boot removes any directory named exactly like a backup's staging directory (`crates/stratum-controller/src/boot.rs:294`, `crates/stratum-controller/src/boot.rs:304`) with no lock shared with a running backup, so a second `stratumd` starting on the same state while the first is mid-backup can delete the live staging directory; the exact-name, owner and directory-mode checks (`crates/stratum-controller/src/boot.rs:282`) narrow this but do not exclude it.

## NODE-03.2 What every request passes before a handler

```mermaid
flowchart TB
    AC["accept waits for one of 64 permits<br/>crates/stratum-controller/src/listener.rs:124"]
    HD{"head within 10 s of accept<br/>or of the previous response?<br/>crates/stratum-controller/src/listener.rs:190"}
    CL["connection closed"]
    HO{"exactly one Host, a 127.0.0.0/8 literal,<br/>bracketed ::1 or localhost?<br/>crates/stratum-controller/src/api/policy.rs:86"}
    OR{"Origin absent or equal to<br/>http plus the Host?<br/>crates/stratum-controller/src/api/policy.rs:91"}
    MB{"method carries a body,<br/>anything but GET or HEAD?<br/>crates/stratum-controller/src/api/policy.rs:113"}
    CT{"Content-Type application/json?<br/>crates/stratum-controller/src/api/policy.rs:114"}
    LN{"declared length within max_body?<br/>crates/stratum-controller/src/api/policy.rs:122"}
    BD{"body read within the cap<br/>and within 10 s?<br/>crates/stratum-controller/src/api/policy.rs:127"}
    RT["router and handler<br/>crates/stratum-controller/src/api/policy.rs:182"]
    SH["security headers on every response<br/>crates/stratum-controller/src/api/policy.rs:188"]
    AC --> HD
    HD -- "no" --> CL
    HD -- "yes" --> HO
    HO -- "no, 400 or 403" --> SH
    HO -- "yes" --> OR
    OR -- "no, 403" --> SH
    OR -- "yes" --> MB
    MB -- "no" --> RT
    MB -- "yes" --> CT
    CT -- "no, 415" --> SH
    CT -- "yes" --> LN
    LN -- "no, 413" --> SH
    LN -- "yes" --> BD
    BD -- "413 or 408" --> SH
    BD -- "yes" --> RT --> SH
```

**What it shows.** The listener bounds connections and head time below hyper (`crates/stratum-controller/src/listener.rs:40`, `crates/stratum-controller/src/listener.rs:45`); the policy middleware is the outermost router layer, so refusals and unknown routes carry the same `Content-Security-Policy`, `nosniff`, `no-store` and `no-referrer` headers (`crates/stratum-controller/src/api/mod.rs:101`, `crates/stratum-controller/src/api/policy.rs:149`). `Forwarded` headers are never read.

**Why it is this way.** The loopback policy is the contract's defence against DNS rebinding and hostile web pages (`docs/expectations/step-1.md:34`); the 64-connection, 10 s head and 10 s body bounds were added after the round 3 review because a slow client could hold a connection before authentication (`docs/expectations/step-1.md:109`). The body cap is the running configuration's `limits.max_body_bytes`, read once at start (`crates/stratum-controller/src/server.rs:245`), which is why that field is restart-class (`crates/stratum-node-config/src/schema.rs:519`).

**Invariant:** a duplicated `Host`, `Origin`, `Authorization` or bootstrap-token header is refused rather than resolved by picking one (`crates/stratum-controller/src/api/policy.rs:55`).

**Debt:** a `GET` or `HEAD` that carries a body skips the content-type and size checks and its body is never read (`crates/stratum-controller/src/api/policy.rs:72`, `crates/stratum-controller/src/api/policy.rs:133`); handlers ignore it, so there is no effect, but the policy does not refuse it.

## NODE-03.3 Routes and who may call them

```mermaid
flowchart TB
    subgraph OPEN["open to any loopback caller"]
        HZ["GET /healthz<br/>crates/stratum-controller/src/api/mod.rs:86"]
        RZ["GET /readyz<br/>crates/stratum-controller/src/api/mod.rs:87"]
        SP["GET /setup with setup.js and setup.css<br/>crates/stratum-controller/src/api/mod.rs:88"]
        SC["GET /api/v1/config/schema<br/>crates/stratum-controller/src/api/mod.rs:91"]
    end
    subgraph GATED["open until bound, then administrator"]
        PV["POST /api/v1/config/preview<br/>crates/stratum-controller/src/api/public.rs:72"]
        CH["POST /api/v1/bootstrap/challenge<br/>409 to the administrator once bound<br/>crates/stratum-controller/src/api/bootstrap.rs:62"]
    end
    subgraph CLAIM["signed by the claimant, plus the token"]
        CM["POST /api/v1/bootstrap/claim<br/>crates/stratum-controller/src/api/bootstrap.rs:129"]
    end
    subgraph ADMIN["signed by the bound administrator"]
        CF["GET /api/v1/config<br/>crates/stratum-controller/src/api/admin.rs:51"]
        AP["POST /api/v1/config/apply<br/>crates/stratum-controller/src/api/admin.rs:79"]
        CK["GET /api/v1/audit/checkpoint<br/>crates/stratum-controller/src/api/admin.rs:142"]
        BK["POST /api/v1/backup<br/>crates/stratum-controller/src/api/admin.rs:179"]
    end
    OPEN --> GATED --> CLAIM --> ADMIN
    NF["anything else, or a wrong method, 404<br/>crates/stratum-controller/src/api/mod.rs:99"]
```

**What it shows.** Thirteen routes in four authorisation classes. Reads by the administrator use `authenticate_admin`; mutations use `authenticate_mutation`, which adds the stored-response lookup (`crates/stratum-controller/src/api/context.rs:131`, `crates/stratum-controller/src/api/context.rs:93`). The arrows show the order of increasing authority, not a call path.

**Why it is this way.** E1.9 leaves only `/healthz`, `/readyz`, `/setup` and the schema open after binding (`docs/expectations/step-1.md:51`); the two same-origin setup assets were added so the content security policy needs no nonce (`docs/expectations/step-1.md:114`). The setup page is unauthenticated, so it shows the schema, the node DID, the status and the head revision number but no configured value and no absolute path (`crates/stratum-controller/src/api/setup.rs:7`).

**Invariant:** after binding, preview runs only for the administrator: `preview` calls `authenticate_admin` whenever the store holds an administrator (`crates/stratum-controller/src/api/public.rs:67`, `crates/stratum-controller/src/api/public.rs:72`).

## NODE-03.4 The order a configuration apply is checked in

```mermaid
sequenceDiagram
    autonumber
    participant CL as client
    participant AP as apply<br/>crates/stratum-controller/src/api/admin.rs:76
    participant AM as authenticate_mutation<br/>crates/stratum-controller/src/api/context.rs:93
    participant ST as store<br/>crates/stratum-controller/src/api/admin.rs:102
    CL->>AP: POST apply, signed (crates/stratum-controller/src/api/admin.rs:79)
    AP->>AM: verify signature, URL, method, payload (crates/stratum-controller/src/api/context.rs:104)
    AM->>AM: authorise, require_admin, 403 otherwise (crates/stratum-controller/src/api/context.rs:106)
    AM->>AM: stored response by event ID (crates/stratum-controller/src/api/context.rs:107)
    AM-->>AP: Stored returns the exact stored bytes (crates/stratum-controller/src/api/admin.rs:80)
    AP->>AP: body node must be this node, 403 (crates/stratum-controller/src/api/admin.rs:84)
    AP->>AP: preview on the request's own base, 422 if invalid (crates/stratum-controller/src/api/admin.rs:91)
    AP->>ST: apply_config decides staleness 409 and operation ID (crates/stratum-controller/src/api/admin.rs:103)
    ST-->>AP: Fresh, or Replayed with the stored response (crates/stratum-controller/src/api/admin.rs:134)
    Note over AM: a stale event with a stored response is re-verified<br/>at its own created_at and still authorised,<br/>crates/stratum-controller/src/api/context.rs:116
```

**What it shows.** Signature, administrator, stored response, `node`, preview against the request's base, then the store as the only judge of staleness and operation-ID reuse. A repeat outside the clock window gets its stored result only if everything but freshness still verifies and the signer still passes the administrator check.

**Why it is this way.** This is the contract's order (`docs/expectations/step-1.md:148`) and its replay rule (`docs/expectations/step-1.md:151`). The administrator check now runs inside `authenticate_mutation` before the lookup (`crates/stratum-controller/src/api/context.rs:106`), so the order the round 3 review observed as reversed holds at this revision. The claim passes `no_authorisation` instead, because there is no administrator yet (`crates/stratum-controller/src/api/context.rs:157`).

**Invariant:** an unseen request outside the ±60 s window is refused with the freshness error whoever signed it (`crates/stratum-controller/src/api/context.rs:123`).

**Open:** a `base_revision` that does not exist yet is answered 409 "base revision does not exist" before any preview (`crates/stratum-controller/src/api/admin.rs:89`), although the contract says a request that is both stale and invalid gets 422 (`docs/expectations/step-1.md:148`); is a future revision "stale" in the contract's sense?

**Debt:** a backup is built and published before the store admits its operation ID, so a crash between the rename and `record_operation` leaves a complete but unrecorded backup directory, and a retry with a fresh signature builds another and discards it (`crates/stratum-controller/src/api/admin.rs:164`, `crates/stratum-controller/src/api/admin.rs:235`). Detail is in FLOW-02.

## NODE-03.5 How an applied revision becomes active

```mermaid
flowchart TB
    CM["store commits the new revision<br/>crates/stratum-controller/src/api/admin.rs:102"]
    RS["restored flag cleared in memory<br/>crates/stratum-controller/src/api/admin.rs:117"]
    PJ["projection written, failure<br/>marks degraded projection<br/>crates/stratum-controller/src/api/bootstrap.rs:196"]
    DF{"every field differing from the running<br/>document is live?<br/>crates/stratum-controller/src/api/admin.rs:98"}
    SA["set_active_revision, outside<br/>the commit's transaction<br/>crates/stratum-controller/src/api/admin.rs:120"]
    OK["running document replaced<br/>crates/stratum-controller/src/api/admin.rs:125"]
    DG["degraded activation<br/>crates/stratum-controller/src/api/admin.rs:128"]
    RR["restart_required true, head becomes<br/>active at next start<br/>crates/stratum-controller/src/boot.rs:162"]
    CM --> RS --> PJ --> DF
    DF -- "yes" --> SA
    DF -- "no" --> RR
    SA -- "ok" --> OK
    SA -- "error" --> DG --> RR
```

**What it shows.** Activation is decided against the running document, not the base, using the strictest apply class among differing fields (`crates/stratum-controller/src/configs.rs:35`). A non-live change is committed but left inactive until the next start, when boot activates the head.

**Why it is this way.** The contract's activation rule (`docs/expectations/step-1.md:147`): comparing with the running document means a restart-class change still pending from an earlier apply is not silently carried live by a later live-only one. The claim follows the same pattern for revision 1 (`crates/stratum-controller/src/api/bootstrap.rs:169`).

**Tension (contract vs code):** the contract says the claim "activates revision 1 at once" (`docs/expectations/step-1.md:147`) and lists the claim, first revision, token consumption and audit record as one commit (`docs/expectations/step-1.md:50`), but activation is a separate store call after the claim's transaction (`crates/stratum-controller/src/api/bootstrap.rs:169`); if it fails the node runs on the seed with `degraded` until a restart activates the head (`crates/stratum-controller/src/boot.rs:162`). Recorded as accepted in the round 3 fix report, not moved into the transaction.

**Debt:** the `activation` degraded reason is inserted on failure (`crates/stratum-controller/src/api/admin.rs:128`, `crates/stratum-controller/src/api/bootstrap.rs:177`) but nothing removes it; only `projection` is cleared on a later success (`crates/stratum-controller/src/api/bootstrap.rs:199`), so `/readyz` stays 503 until restart even after a later activation succeeds.

## NODE-03.6 Readiness

```mermaid
stateDiagram-v2
    [*] --> unconfigured
    unconfigured --> ready
    unconfigured --> degraded
    ready --> degraded
    degraded --> ready
    degraded --> unconfigured
    note right of unconfigured
        200, no administrator bound
        crates/stratum-controller/src/api/public.rs:44
    end note
    note right of ready
        200, administrator bound
        crates/stratum-controller/src/api/public.rs:42
    end note
    note right of degraded
        503 while any reason is held, audit,
        projection or activation
        crates/stratum-controller/src/api/public.rs:39
    end note
```

**What it shows.** `/readyz` checks the degraded set first, then whether an administrator is bound. It always carries the node DID and API version, the head and active revisions, the public hash only once a revision is active, and the `restored` flag (`crates/stratum-controller/src/api/public.rs:46`, `crates/stratum-controller/src/api/public.rs:59`). Image digests are covered in DEP-01.

**Why it is this way.** E1.13 fixes the three statuses and fields (`docs/expectations/step-1.md:55`). `restored` is derived from the audit log, a `node.restored` record later than the last `config.applied` (`crates/stratum-controller/src/boot.rs:338`), so it survives restarts with no extra stored state (`docs/expectations/step-1.md:146`). Leaving `degraded` needs a restart for `audit` and `activation`; `projection` clears on the next successful write.

**Open:** ADR D08 keeps federation egress off on a restored node until `verify-restore` passes and the operator enables it (`docs/design/ADR.md:14`); the controller reports `restored` but never reads `federation.egress_enabled` (`crates/stratum-node-config/src/schema.rs:502`), and the flag clears on any apply (`crates/stratum-controller/src/api/admin.rs:117`), not on a verified restore. Which step wires egress to it?

## NODE-03.7 `stratum.toml` as a projection

```mermaid
flowchart TB
    H{"head revision is 0?<br/>crates/stratum-controller/src/projection.rs:51"}
    N["nothing to project"]
    R["read the file, regular,<br/>at most twice the document cap<br/>crates/stratum-controller/src/projection.rs:65"]
    EQ{"bytes equal the head text?<br/>crates/stratum-controller/src/projection.rs:66"}
    W["atomic write, temp file, fsync, rename<br/>crates/stratum-controller/src/projection.rs:71"]
    AU["audit config.projection_repaired<br/>with reason and revision<br/>crates/stratum-controller/src/projection.rs:76"]
    H -- "yes" --> N
    H -- "no" --> R --> EQ
    EQ -- "yes" --> N
    EQ -- "missing, differs or unreadable" --> W --> AU
```

**What it shows.** At boot the file is compared byte for byte with the head revision's stored text and rewritten when missing, different or unreadable, with an audit record naming why. After every commit the same text is written again (`crates/stratum-controller/src/api/bootstrap.rs:197`).

**Why it is this way.** SQLite is authoritative and the file is a projection (`docs/expectations/step-1.md:30`, ADR D02 at `docs/design/ADR.md:8`); E1.5 requires a crash between commit and projection, or a hand edit, to be repaired from the store and noted.

**Invariant:** the file is never read back as state: the only read compares it with the store's text, and an unbound node with no revision ignores it entirely, so a planted file cannot reopen bootstrap (`crates/stratum-controller/src/projection.rs:51`, `crates/stratum-controller/src/lib.rs:17`).

## NODE-03.8 What the server holds in memory

```mermaid
classDiagram
    class AppInner {
        core Mutex of Core
        signer NodeSigner
        node_did DidNostr
        state_dir PathBuf
        max_body usize
        server.rs:133
    }
    class Core {
        store Store
        runtime Runtime
        server.rs:126
    }
    class Runtime {
        running ConfigDocument
        degraded set of reasons
        restored bool
        boot.rs:88
    }
    AppInner *-- Core
    Core *-- Runtime
    note for AppInner "every handler locks core on a blocking thread<br/>crates/stratum-controller/src/server.rs:154"
```

**What it shows.** The store and the runtime (running document, degraded reasons, restored flag) sit behind one mutex, so every request sees one consistent view; the signer and node DID sit outside it. A poisoned lock is taken over because every write is one SQLite transaction (`crates/stratum-controller/src/server.rs:151`).

**Why it is this way.** One operator on loopback makes a single serialised writer cheap, and ADR D06 already constrains the controller to one writer (`docs/design/ADR.md:12`).

**Tension (ADR D08 vs code):** ADR D08 describes the backup as a "brief write pause" (`docs/design/ADR.md:14`), but the backup handler builds the snapshot, encrypts the key and signs the manifest while holding the core lock (`crates/stratum-controller/src/api/admin.rs:177`, `crates/stratum-controller/src/api/admin.rs:207`), so reads, `/readyz` and the setup page also wait for the whole backup.
