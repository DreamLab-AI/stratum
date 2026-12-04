---
id: NODE-03
title: The stratumd controller
area: node
governing: [docs/expectations/step-1.md, docs/expectations/step-2.md, docs/design/ADR.md]
adrs: [D02, D03, D04, D06, D08, D12]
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
  - crates/stratum-controller/src/api/members.rs
  - crates/stratum-controller/src/api/gate.rs
  - crates/stratum-controller/src/sockets.rs
  - crates/stratum-controller/src/control.rs
  - crates/stratum-controller/src/directory.rs
  - crates/stratum-controller/src/pod.rs
  - crates/stratum-node-config/src/schema.rs
  - docs/expectations/step-1.md
  - docs/expectations/step-2.md
  - docs/design/ADR.md
verified_commit: ac0750dff26258985cff322e888502238b845356
---
## For developers

`stratum-controller` is the unpublished crate behind the `stratumd` binary. It composes the four libraries (signed requests and claim bodies from `stratum-node-core`, schema and preview from `stratum-node-config`, the authoritative SQLite state from `stratum-store`, node-key custody from `stratum-signer`) into a loopback HTTP API, an unauthenticated setup page and three offline commands (`crates/stratum-controller/src/lib.rs:3`). The binary is a thin `clap` front end over `start`, `restore_with_pods`, `verify_restore_with_pods` and `audit_verify` (`crates/stratum-controller/src/main.rs:39`, `crates/stratum-controller/src/lib.rs:8`). Given `--run-dir`, `--control-dir`, `--pod-upstream` and `--pod-data-dir` together, it also runs with pods: two Unix sockets, the pod admin key, the member directory the gate long-polls, a reconciler and pod-aware backups (`crates/stratum-controller/src/main.rs:63`, `crates/stratum-controller/src/lib.rs:13`). Without them it behaves as in Step 1.

Read this topic to learn: the order `stratumd serve` boots in and why each step sits where it does; what every request passes before a handler sees it; which routes need the administrator; the order a mutating request is checked in, compared with the contract; how an applied revision becomes active; what `/readyz` reports and when; how `stratum.toml` is kept a projection rather than a source of truth; and, on a node with pods, what start-up adds, which administrator routes manage invitations and members, and how the directory answers the gate.

Every handler runs on a blocking thread (`crates/stratum-controller/src/api/mod.rs:39`) and takes one mutex that guards the store and the in-memory runtime together (`crates/stratum-controller/src/server.rs:305`, `crates/stratum-controller/src/server.rs:360`). Most handlers hold it for their whole run; a backup on a node with pods and the directory's long poll release it while they wait (NODE-03.13).

Not covered here: the bootstrap claim end to end, including the token file and the client's local checks (FLOW-01); backup building, restore and `verify-restore` (FLOW-02); the container wiring, the `--bind-private-network` flag as deployed and `/readyz` image digests (DEP-01). The store's transaction semantics and the signer's keystore are NODE-01 and NODE-02. The gate is NODE-04 and the pod server's entrypoint NODE-05. Admission end to end, the reconciler, the quiesced backup with pods and the offline restore of pod data are FLOW-03.

## For the business

This is the node itself: the program the operator starts on the host. On a fresh install it comes up "unconfigured", writes a one-time token that only someone with access to the machine can read, and waits to be claimed. After that it accepts configuration changes, backup requests, invitations and member changes only when they are signed by the one administrator key that claimed it.

On a node with pods it also answers two private channels that only processes on the same host can open: one through which the gate forwards a tenant's admission requests, and one from which the gate learns who is a member. It never lets a tenant reach the administrator's API.

It is reachable only from the machine it runs on. It refuses requests that arrive under any other host name, that come from a web page on another site, or that are too large or too slow, before it looks at who sent them. That is what stops a malicious web page in the operator's browser, or another program on the host, from driving it.

The configuration file on disk is a copy for people to read. Editing it by hand changes nothing: the node rewrites it from its database at the next start and records that it did. The health endpoint tells monitoring whether the node is ready, unclaimed or degraded, and whether it is running a restored backup.

## NODE-03.1 Boot order of `stratumd serve`

```mermaid
flowchart TB
    A["listen override checked first,<br/>loopback unless PrivateNetwork<br/>crates/stratum-controller/src/boot.rs:149"]
    B["state directory created,<br/>store opened<br/>crates/stratum-controller/src/boot.rs:154"]
    C["node key settled against the<br/>recorded node DID<br/>crates/stratum-controller/src/boot.rs:156"]
    D["key temporaries reported,<br/>never removed<br/>crates/stratum-controller/src/boot.rs:157"]
    E["audit chain verified,<br/>failure marks degraded audit<br/>crates/stratum-controller/src/boot.rs:160"]
    F["bootstrap token ensured while unbound,<br/>removed once bound<br/>crates/stratum-controller/src/boot.rs:164"]
    G["stratum.toml reconciled from the store,<br/>failure marks degraded projection<br/>crates/stratum-controller/src/boot.rs:165"]
    H["head activated if ahead of active<br/>crates/stratum-controller/src/boot.rs:172"]
    I["running document is the head,<br/>or the seed when none<br/>crates/stratum-controller/src/boot.rs:177"]
    J["restored flag derived from the audit log<br/>crates/stratum-controller/src/boot.rs:186"]
    K["configured listen.address must be loopback<br/>crates/stratum-controller/src/boot.rs:196"]
    L["exact-name backup staging removed<br/>crates/stratum-controller/src/boot.rs:199"]
    M["listener bound only after boot succeeds<br/>crates/stratum-controller/src/server.rs:514"]
    A --> B --> C --> D --> E --> F --> G --> H --> I --> J --> K --> L --> M
```

**What it shows.** The fixed order of `boot`, run on a blocking thread before any socket is bound, so a refused start binds nothing (`crates/stratum-controller/src/server.rs:478`). Fatal steps return a `BootError`; the audit check and projection reconcile only degrade readiness.

**Why it is this way.** The override is checked before anything is touched so that a non-loopback bind creates no state directory (E1.1, `docs/expectations/step-1.md:43`). The key is settled against the DID the store records, so a missing or different keystore refuses the start and generates nothing (E1.11, `crates/stratum-controller/src/boot.rs:215`). The state directory comes from `--state-dir` because the configuration lives in the store inside it (`docs/expectations/step-1.md:117`).

**Invariant:** a store that records a node DID never gets a new key: `settle_key` takes the `load_expecting` path and returns its error without falling through to creation (`crates/stratum-controller/src/boot.rs:216`).

**Invariant:** a token file never outlives a binding: once an administrator is bound, boot removes any token file instead of installing it (`crates/stratum-controller/src/token.rs:119`), and a claim that lands between the check and the install also removes it (`crates/stratum-controller/src/token.rs:154`).

**Drift (schema vs controller):** the schema describes `storage.state_dir` as the directory holding the store, keystore and token (`crates/stratum-node-config/src/schema.rs:461`), but the controller never reads it; `--state-dir` is the only source (`crates/stratum-controller/src/main.rs:45`). The contract records this as a Step 1 limit (`docs/expectations/step-1.md:117`).

**Debt:** a crashed key creation leaves a temporary that boot only warns about (`crates/stratum-controller/src/boot.rs:246`); removing it is left to the operator while no controller runs (`docs/expectations/step-1.md:99`).

**Tension (backup vs boot clean-up):** boot removes any directory named exactly like a backup's staging directory (`crates/stratum-controller/src/boot.rs:304`, `crates/stratum-controller/src/boot.rs:314`) with no lock shared with a running backup, so a second `stratumd` starting on the same state while the first is mid-backup can delete the live staging directory; the exact-name, owner and directory-mode checks (`crates/stratum-controller/src/boot.rs:292`) narrow this but do not exclude it.

## NODE-03.2 What every request passes before a handler

```mermaid
flowchart TB
    AC["accept waits for one of 64 permits<br/>crates/stratum-controller/src/listener.rs:136"]
    HD{"head within 10 s of accept<br/>or of the previous response?<br/>crates/stratum-controller/src/listener.rs:180"}
    CL["connection closed"]
    HO{"exactly one Host, a 127.0.0.0/8 literal,<br/>bracketed ::1 or localhost?<br/>crates/stratum-controller/src/api/policy.rs:86"}
    OR{"Origin absent or equal to<br/>http plus the Host?<br/>crates/stratum-controller/src/api/policy.rs:91"}
    MB{"method carries a body,<br/>anything but GET or HEAD?<br/>crates/stratum-controller/src/api/policy.rs:113"}
    CT{"Content-Type application/json?<br/>crates/stratum-controller/src/api/policy.rs:114"}
    LN{"declared length within max_body?<br/>crates/stratum-controller/src/api/policy.rs:122"}
    BD{"body read within the cap<br/>and within 10 s?<br/>crates/stratum-controller/src/api/policy.rs:127"}
    RT["router and handler<br/>crates/stratum-controller/src/api/policy.rs:183"]
    SH["security headers on every response<br/>crates/stratum-controller/src/api/policy.rs:189"]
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

**What it shows.** The listener bounds connections and head time below hyper (`crates/stratum-controller/src/listener.rs:39`, `crates/stratum-controller/src/listener.rs:44`); the policy middleware is the outermost router layer, so refusals and unknown routes carry the same `Content-Security-Policy`, `nosniff`, `no-store` and `no-referrer` headers (`crates/stratum-controller/src/api/mod.rs:137`, `crates/stratum-controller/src/api/policy.rs:150`). `Forwarded` headers are never read.

**Why it is this way.** The loopback policy is the contract's defence against DNS rebinding and hostile web pages (`docs/expectations/step-1.md:34`); the 64-connection, 10 s head and 10 s body bounds were added after the round 3 review because a slow client could hold a connection before authentication (`docs/expectations/step-1.md:109`). The body cap is the running configuration's `limits.max_body_bytes`, read once at start (`crates/stratum-controller/src/server.rs:512`), which is why that field is restart-class (`crates/stratum-node-config/src/schema.rs:555`).

**Invariant:** a duplicated `Host`, `Origin`, `Authorization` or bootstrap-token header is refused rather than resolved by picking one (`crates/stratum-controller/src/api/policy.rs:55`).

**Debt:** a `GET` or `HEAD` that carries a body skips the content-type and size checks and its body is never read (`crates/stratum-controller/src/api/policy.rs:72`, `crates/stratum-controller/src/api/policy.rs:133`); handlers ignore it, so there is no effect, but the policy does not refuse it.

## NODE-03.3 Routes and who may call them

```mermaid
flowchart TB
    subgraph OPEN["open to any loopback caller"]
        HZ["GET /healthz<br/>crates/stratum-controller/src/api/mod.rs:111"]
        RZ["GET /readyz<br/>crates/stratum-controller/src/api/mod.rs:112"]
        SP["GET /setup with setup.js and setup.css<br/>crates/stratum-controller/src/api/mod.rs:113"]
        SC["GET /api/v1/config/schema<br/>crates/stratum-controller/src/api/mod.rs:116"]
    end
    subgraph GATED["open until bound, then administrator"]
        PV["POST /api/v1/config/preview<br/>crates/stratum-controller/src/api/public.rs:115"]
        CH["POST /api/v1/bootstrap/challenge<br/>409 to the administrator once bound<br/>crates/stratum-controller/src/api/bootstrap.rs:62"]
    end
    subgraph CLAIM["signed by the claimant, plus the token"]
        CM["POST /api/v1/bootstrap/claim<br/>crates/stratum-controller/src/api/bootstrap.rs:129"]
    end
    subgraph ADMIN["signed by the bound administrator"]
        CF["GET /api/v1/config<br/>crates/stratum-controller/src/api/admin.rs:52"]
        AP["POST /api/v1/config/apply<br/>crates/stratum-controller/src/api/admin.rs:80"]
        CK["GET /api/v1/audit/checkpoint<br/>crates/stratum-controller/src/api/admin.rs:143"]
        BK["POST /api/v1/backup<br/>crates/stratum-controller/src/api/admin.rs:189"]
    end
    OPEN --> GATED --> CLAIM --> ADMIN
    NF["anything else, or a wrong method, 404<br/>crates/stratum-controller/src/api/mod.rs:135"]
```

**What it shows.** The thirteen Step 1 routes in four authorisation classes; the six Step 2 administrator routes are in NODE-03.10. Reads by the administrator use `authenticate_admin`; mutations use `authenticate_mutation`, which adds the stored-response lookup (`crates/stratum-controller/src/api/context.rs:136`, `crates/stratum-controller/src/api/context.rs:98`). The arrows show the order of increasing authority, not a call path.

**Why it is this way.** E1.9 leaves only `/healthz`, `/readyz`, `/setup` and the schema open after binding (`docs/expectations/step-1.md:51`); the two same-origin setup assets were added so the content security policy needs no nonce (`docs/expectations/step-1.md:115`). The setup page is unauthenticated, so it shows the schema, the node DID, the status and the head revision number but no configured value and no absolute path (`crates/stratum-controller/src/api/setup.rs:7`).

**Invariant:** after binding, preview runs only for the administrator: `preview` calls `authenticate_admin` whenever the store holds an administrator (`crates/stratum-controller/src/api/public.rs:110`, `crates/stratum-controller/src/api/public.rs:115`).

## NODE-03.4 The order a configuration apply is checked in

```mermaid
sequenceDiagram
    autonumber
    participant CL as client
    participant AP as apply<br/>crates/stratum-controller/src/api/admin.rs:77
    participant AM as authenticate_mutation<br/>crates/stratum-controller/src/api/context.rs:98
    participant ST as store<br/>crates/stratum-controller/src/api/admin.rs:103
    CL->>AP: POST apply, signed (crates/stratum-controller/src/api/admin.rs:80)
    AP->>AM: verify signature, URL, method, payload (crates/stratum-controller/src/api/context.rs:109)
    AM->>AM: authorise, require_admin, 403 otherwise (crates/stratum-controller/src/api/context.rs:111)
    AM->>AM: stored response by event ID (crates/stratum-controller/src/api/context.rs:112)
    AM-->>AP: Stored returns the exact stored bytes (crates/stratum-controller/src/api/admin.rs:81)
    AP->>AP: body node must be this node, 403 (crates/stratum-controller/src/api/admin.rs:85)
    AP->>AP: preview on the request's own base, 422 if invalid (crates/stratum-controller/src/api/admin.rs:92)
    AP->>ST: apply_config decides staleness 409 and operation ID (crates/stratum-controller/src/api/admin.rs:104)
    ST-->>AP: Fresh, or Replayed with the stored response (crates/stratum-controller/src/api/admin.rs:135)
    Note over AM: a stale event with a stored response is re-verified<br/>at its own created_at and still authorised,<br/>crates/stratum-controller/src/api/context.rs:121
```

**What it shows.** Signature, administrator, stored response, `node`, preview against the request's base, then the store as the only judge of staleness and operation-ID reuse. A repeat outside the clock window gets its stored result only if everything but freshness still verifies and the signer still passes the administrator check.

**Why it is this way.** This is the contract's order (`docs/expectations/step-1.md:149`) and its replay rule (`docs/expectations/step-1.md:153`). The administrator check now runs inside `authenticate_mutation` before the lookup (`crates/stratum-controller/src/api/context.rs:111`), so the order the round 3 review observed as reversed holds at this revision. The claim passes `no_authorisation` instead, because there is no administrator yet (`crates/stratum-controller/src/api/context.rs:162`).

**Invariant:** an unseen request outside the ±60 s window is refused with the freshness error whoever signed it (`crates/stratum-controller/src/api/context.rs:128`).

**Open:** a `base_revision` that does not exist yet is answered 409 "base revision does not exist" before any preview (`crates/stratum-controller/src/api/admin.rs:90`), although the contract says a request that is both stale and invalid gets 422 (`docs/expectations/step-1.md:149`); is a future revision "stale" in the contract's sense?

**Debt:** a backup is built and published before the store admits its operation ID, so a crash between the rename and `record_operation` leaves a complete but unrecorded backup directory, and a retry with a fresh signature builds another and discards it (`crates/stratum-controller/src/api/admin.rs:165`, `crates/stratum-controller/src/api/admin.rs:337`). Detail is in FLOW-02.

## NODE-03.5 How an applied revision becomes active

> **Superseded** by NODE-03.12 at 9137098 (frozen at d93cefc).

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

**Why it is this way.** The contract's activation rule (`docs/expectations/step-1.md:148`): comparing with the running document means a restart-class change still pending from an earlier apply is not silently carried live by a later live-only one. The claim follows the same pattern for revision 1 (`crates/stratum-controller/src/api/bootstrap.rs:169`).

**Tension (contract vs code):** the contract at `d93cefc` said the claim "activates revision 1 at once" and listed the claim, first revision, token consumption and audit record as one commit (rule and E1.8 in `docs/expectations/step-1.md` at that revision), but activation is a separate store call after the claim's transaction (`crates/stratum-controller/src/api/bootstrap.rs:169`); if it fails the node runs on the seed with `degraded` until a restart activates the head (`crates/stratum-controller/src/boot.rs:172`). Recorded as accepted in the round 3 fix report, not moved into the transaction.

**Debt:** the `activation` degraded reason is inserted on failure (`crates/stratum-controller/src/api/admin.rs:129`, `crates/stratum-controller/src/api/bootstrap.rs:177`) but nothing removes it; only `projection` is cleared on a later success (`crates/stratum-controller/src/api/bootstrap.rs:204`), so `/readyz` stays 503 until restart even after a later activation succeeds.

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
        crates/stratum-controller/src/api/public.rs:82
    end note
    note right of ready
        200, administrator bound
        crates/stratum-controller/src/api/public.rs:80
    end note
    note right of degraded
        503 while any reason is held, audit,
        projection, activation or control,
        or the pod server reports open
        registration or another version
        crates/stratum-controller/src/api/public.rs:77
    end note
```

**What it shows.** `/readyz` checks the degraded set first, then whether an administrator is bound. It always carries the node DID and API version, the head and active revisions, the public hash only once a revision is active, and the `restored` flag (`crates/stratum-controller/src/api/public.rs:84`, `crates/stratum-controller/src/api/public.rs:97`). Step 2 adds `pod`, `null` without pods and otherwise read from the pod server's NodeInfo and the pod volume's free space before the core lock is taken (`crates/stratum-controller/src/api/public.rs:25`, `crates/stratum-controller/src/api/public.rs:65`), and `build`, the crate version and the lock-file hash supplied at build time (`crates/stratum-controller/src/api/public.rs:21`, `crates/stratum-controller/src/api/public.rs:99`). Image digests are covered in DEP-01.

**Why it is this way.** E1.13 fixes the three statuses and fields (`docs/expectations/step-1.md:55`). `restored` is derived from the audit log, a `node.restored` record later than the last `config.applied` (`crates/stratum-controller/src/boot.rs:348`), so it survives restarts with no extra stored state (`docs/expectations/step-1.md:147`). Leaving `degraded` needs a restart for `audit` and `activation`; `projection` and `control` clear on the next successful write (`crates/stratum-controller/src/api/bootstrap.rs:204`, `crates/stratum-controller/src/api/bootstrap.rs:217`). E2.19 makes open registration, or a reachable pod server whose version is not the pinned one, degrade the node (`docs/expectations/step-2.md:84`, `crates/stratum-controller/src/api/public.rs:49`, `crates/stratum-controller/src/pod.rs:25`); an unreachable pod server does not, and is reported only in `pod` (`docs/expectations/step-2.md:218`).

**Open:** ADR D08 keeps federation egress off on a restored node until `verify-restore` passes and the operator enables it (`docs/design/ADR.md:14`); the controller reports `restored` but never reads `federation.egress_enabled` (`crates/stratum-node-config/src/schema.rs:503`), and the flag clears on any apply (`crates/stratum-controller/src/api/admin.rs:118`), not on a verified restore. Which step wires egress to it?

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

**What it shows.** At boot the file is compared byte for byte with the head revision's stored text and rewritten when missing, different or unreadable, with an audit record naming why. After every commit the same text is written again (`crates/stratum-controller/src/api/bootstrap.rs:202`).

**Why it is this way.** SQLite is authoritative and the file is a projection (`docs/expectations/step-1.md:30`, ADR D02 at `docs/design/ADR.md:8`); E1.5 requires a crash between commit and projection, or a hand edit, to be repaired from the store and noted.

**Invariant:** the file is never read back as state: the only read compares it with the store's text, and an unbound node with no revision ignores it entirely, so a planted file cannot reopen bootstrap (`crates/stratum-controller/src/projection.rs:51`, `crates/stratum-controller/src/lib.rs:54`).

## NODE-03.8 What the server holds in memory

> **Superseded** by NODE-03.13 at 9137098 (frozen at d93cefc).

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

**What it shows.** The store and the runtime (running document, degraded reasons, restored flag) sit behind one mutex, so every request sees one consistent view; the signer and node DID sit outside it. A poisoned lock is taken over because every write is one SQLite transaction (`crates/stratum-controller/src/server.rs:357`).

**Why it is this way.** One operator on loopback makes a single serialised writer cheap, and ADR D06 already constrains the controller to one writer (`docs/design/ADR.md:12`).

**Tension (ADR D08 vs code):** ADR D08 at `d93cefc` described the backup as a "brief write pause", but the backup handler built the snapshot, encrypted the key and signed the manifest while holding the core lock (`backup` in `crates/stratum-controller/src/api/admin.rs` at that revision), so reads, `/readyz` and the setup page also wait for the whole backup.

## NODE-03.9 What start-up adds on a node with pods

```mermaid
flowchart TB
    BT["boot runs first, unchanged<br/>crates/stratum-controller/src/server.rs:489"]
    CD["control directory created<br/>and canonicalised<br/>crates/stratum-controller/src/server.rs:642"]
    EX{"control directory inside the pod data<br/>or backup directory?<br/>crates/stratum-controller/src/server.rs:647"}
    RF["start refused, ControlDirExposed<br/>crates/stratum-controller/src/server.rs:648"]
    AK["admin key created exclusively, mode 0600,<br/>only when absent<br/>crates/stratum-controller/src/control.rs:80"]
    MK["existing key read, malformed refuses<br/>the start and is never replaced<br/>crates/stratum-controller/src/control.rs:111"]
    CO["canonical-origin written when configured<br/>crates/stratum-controller/src/server.rs:651"]
    SK["tenant.sock and gate.sock bound<br/>crates/stratum-controller/src/server.rs:654"]
    TL["loopback listener bound<br/>crates/stratum-controller/src/server.rs:514"]
    TS["tenant socket served, 64 connections<br/>crates/stratum-controller/src/server.rs:596"]
    GS["gate socket served, 64 connections<br/>crates/stratum-controller/src/server.rs:605"]
    RC["reconciler and free-space monitor started<br/>crates/stratum-controller/src/server.rs:614"]
    BT --> CD --> EX
    EX -- "yes" --> RF
    EX -- "no" --> AK --> MK --> CO --> SK --> TL --> TS --> GS --> RC
```

**What it shows.** With pods, `start` runs `prepare_pods` on a blocking thread after the Step 1 boot and before any listener is bound (`crates/stratum-controller/src/server.rs:637`): a refused control directory, an unreadable or malformed admin key, or a socket that cannot be bound stops the start with a `BootError` naming the step (`crates/stratum-controller/src/boot.rs:86`, `crates/stratum-controller/src/boot.rs:89`, `crates/stratum-controller/src/boot.rs:93`). Both sockets get their own connection limit and the same head deadline as the loopback API (`crates/stratum-controller/src/server.rs:28`).

**Why it is this way.** E2.18 requires the admin key to be created in the control directory only when absent and never to reach a backup (`docs/expectations/step-2.md:83`); refusing a control directory inside the pod data or backup directory keeps the key out of both archives. The control directory is shared read-only with the pod container (`docs/expectations/step-2.md:174`), and the canonical origin it holds is rewritten after every commit that sets one (`crates/stratum-controller/src/api/bootstrap.rs:215`).

**Invariant:** a socket never exists under its final name with a wider mode: it is bound under a temporary name, set to `0600`, then renamed into place (`crates/stratum-controller/src/sockets.rs:47`, `crates/stratum-controller/src/sockets.rs:49`).

**Invariant:** only a stale socket at a socket's name is replaced; any other file there refuses the start (`crates/stratum-controller/src/sockets.rs:39`).

**Invariant:** an existing admin key is never rewritten: exclusive creation reports `AlreadyExists` and the existing file is read instead (`crates/stratum-controller/src/control.rs:84`, `crates/stratum-controller/src/control.rs:92`).

## NODE-03.10 Invitation and member routes

```mermaid
flowchart TB
    subgraph READS["signed by the administrator, read only"]
        LI["GET /api/v1/invitations<br/>crates/stratum-controller/src/api/members.rs:255"]
        LM["GET /api/v1/members<br/>crates/stratum-controller/src/api/members.rs:323"]
    end
    subgraph INV["signed by the administrator, mutating"]
        IS["POST /api/v1/invitations<br/>crates/stratum-controller/src/api/members.rs:188"]
        DIS{"invitations_enabled?<br/>crates/stratum-controller/src/api/members.rs:197"}
        RFD["refusal recorded as the<br/>operation's result, 403<br/>crates/stratum-controller/src/api/members.rs:206"]
        TTL{"expires_in within 60 s to 30 days?<br/>crates/stratum-controller/src/api/members.rs:215"}
        ISS["store issues a 16-byte identifier<br/>crates/stratum-controller/src/api/members.rs:232"]
        RV["POST /api/v1/invitations/id/revoke<br/>crates/stratum-controller/src/api/members.rs:276"]
    end
    subgraph MEM["signed by the administrator, under the writer lock"]
        CN["POST /api/v1/members/pk/cancel<br/>crates/stratum-controller/src/api/members.rs:390"]
        RP["POST /api/v1/members/pk/repair<br/>crates/stratum-controller/src/api/members.rs:408"]
        RR{"member read again under the writer lock:<br/>cancelled meanwhile?<br/>crates/stratum-controller/src/api/members.rs:438"}
        RX["409, no pod call<br/>crates/stratum-controller/src/api/members.rs:428"]
        PV["pod admin route called again<br/>crates/stratum-controller/src/api/members.rs:439"]
        PF["failure recorded as last error,<br/>503 pod_unavailable, nothing audited<br/>crates/stratum-controller/src/api/members.rs:445"]
    end
    IS --> DIS
    DIS -- "no" --> RFD
    DIS -- "yes" --> TTL --> ISS
    RP --> RR
    RR -- "yes" --> RX
    RR -- "no" --> PV
    PV -- "error" --> PF
    READS --> INV --> MEM
```

**What it shows.** The six administrator routes Step 2 adds to the loopback API (`crates/stratum-controller/src/api/mod.rs:125`, `crates/stratum-controller/src/api/mod.rs:132`). Every mutation follows the Step 1 order, signature, administrator, stored response, `node`, then the store (`crates/stratum-controller/src/api/members.rs:2`). Cancel and repair take the writer lock after authenticating, so they wait for a provisioning call in flight and for a backup (`crates/stratum-controller/src/api/members.rs:7`). A repair refuses a cancelled member before it waits, and reads the member again once it holds the lock, so a cancel that committed while it waited is refused with no pod call (`crates/stratum-controller/src/api/members.rs:405`, `crates/stratum-controller/src/api/members.rs:436`, `crates/stratum-controller/src/api/members.rs:438`). A repair of a `reserved` member moves it to `provisioned` and announces the change to the gate (`crates/stratum-controller/src/api/members.rs:456`).

**Why it is this way.** E2.1 fixes the invitation routes, the expiry bounds and the refusal while invitations are disabled (`docs/expectations/step-2.md:66`); E2.6 adds cancel and E2.25 repair (`docs/expectations/step-2.md:71`, `docs/expectations/step-2.md:90`). A disabled-invitations refusal is stored as the operation's result, the Step 1 pattern for refused backups, so a retry gets the same answer.

**Open:** an invitation issued while no canonical origin is configured carries an empty `origin` (`crates/stratum-controller/src/api/members.rs:220`); the contract's response shape gives `origin` as a string with no rule for that case (`docs/expectations/step-2.md:141`), and the tenant socket answers 503 until an origin is set.

## NODE-03.11 The directory on `gate.sock`

```mermaid
sequenceDiagram
    autonumber
    participant GT as stratum-gate
    participant DH as directory<br/>crates/stratum-controller/src/api/gate.rs:168
    participant DS as Directory<br/>crates/stratum-controller/src/directory.rs:112
    GT->>DH: GET /internal/v1/directory, gate, epoch, after, drained, tainted, wait (crates/stratum-controller/src/api/gate.rs:243)
    DH->>DH: unknown, repeated or malformed parameter, 400 (crates/stratum-controller/src/api/gate.rs:82)
    DH->>DS: report recorded before the answer is decided (crates/stratum-controller/src/api/gate.rs:183)
    alt epoch absent or not this start's, or rev already beyond after
        DH->>DH: answer at once (crates/stratum-controller/src/api/gate.rs:191)
    else gate is current
        DH->>DS: wait for a newer rev, at most 30 s (crates/stratum-controller/src/api/gate.rs:197)
    end
    DH->>DH: members read after the revision, provisioned and active only (crates/stratum-controller/src/api/gate.rs:145)
    DH-->>GT: epoch, rev, lease_secs 300, canonical origin, pod_writes, members, limits (crates/stratum-controller/src/api/gate.rs:153)
    Note over DS: a random 16-byte epoch per start, rev from 1,<br/>bumped after each committed change,<br/>crates/stratum-controller/src/directory.rs:123
```

**What it shows.** The controller's side of the long poll. The revision is held in memory and counts every change the gate must see: a member entering or leaving `provisioned` or `active`, a pause or resume, a low-space change and any applied configuration (`crates/stratum-controller/src/directory.rs:5`, `crates/stratum-controller/src/directory.rs:151`). `pod_writes` reports a pause in preference to low space (`crates/stratum-controller/src/directory.rs:77`). A node without pods answers 404 (`crates/stratum-controller/src/api/gate.rs:173`), and every other path on the socket is 404 (`crates/stratum-controller/src/api/gate.rs:244`). The route answers `GET` only: `HEAD`, which axum would otherwise route to the `GET` handler and so record a gate report, is 405 with `Allow: GET` (`crates/stratum-controller/src/api/gate.rs:220`, `crates/stratum-controller/src/api/gate.rs:243`); other methods on the path fall through to 404 (`crates/stratum-controller/src/api/gate.rs:245`). The gate's side is NODE-04; how a backup reads the reports is FLOW-03.

**Why it is this way.** The epoch and lease answer the design review's finding that a restarted or restored controller could never make a gate drop a stale directory (`docs/expectations/step-2.md:52`, `docs/expectations/step-2.md:205`). A gate that names another epoch has its `after` ignored, so it is answered at once with the whole directory even when the new revision is lower (`crates/stratum-controller/src/api/gate.rs:181`). The head deadline is disarmed while a request is handled, so a 30 s poll is not cut off by the 10 s head limit (`crates/stratum-controller/src/api/gate.rs:253`).

**Invariant:** members are never older than the revision they are sent with: the state is read before `answer` takes the core lock and reads the members (`crates/stratum-controller/src/api/gate.rs:190`, `crates/stratum-controller/src/api/gate.rs:138`).

**Invariant:** the socket carries no `Host` or `Origin` policy and no signature; its only gate is the `0600` socket mode (`crates/stratum-controller/src/sockets.rs:24`) and the contract's read-only mount of the run volume into the gate (`docs/expectations/step-2.md:180`).

## NODE-03.12 How an applied revision becomes active

```mermaid
flowchart TB
    CM["store commits the new revision<br/>crates/stratum-controller/src/api/admin.rs:103"]
    RS["restored flag cleared in memory<br/>crates/stratum-controller/src/api/admin.rs:118"]
    PJ["projection written, failure<br/>marks degraded projection<br/>crates/stratum-controller/src/api/bootstrap.rs:201"]
    CO["with pods, canonical-origin written,<br/>failure marks degraded control<br/>crates/stratum-controller/src/api/bootstrap.rs:215"]
    BU["with pods, directory revision bumped<br/>crates/stratum-controller/src/api/bootstrap.rs:225"]
    DF{"every field differing from the running<br/>document is live?<br/>crates/stratum-controller/src/api/admin.rs:99"}
    SA["set_active_revision, outside<br/>the commit's transaction<br/>crates/stratum-controller/src/api/admin.rs:121"]
    OK["running document replaced<br/>crates/stratum-controller/src/api/admin.rs:126"]
    DG["degraded activation<br/>crates/stratum-controller/src/api/admin.rs:129"]
    RR["restart_required true, head becomes<br/>active at next start<br/>crates/stratum-controller/src/boot.rs:172"]
    CM --> RS --> PJ --> CO --> BU --> DF
    DF -- "yes" --> SA
    DF -- "no" --> RR
    SA -- "ok" --> OK
    SA -- "error" --> DG --> RR
```

**What it shows.** Activation is decided against the running document, not the base, using the strictest apply class among differing fields (`crates/stratum-controller/src/configs.rs:35`). A non-live change is committed but left inactive until the next start, when boot activates the head. On a node with pods every commit also rewrites `canonical-origin` and bumps the directory, because the limits the gate enforces may have changed (`crates/stratum-controller/src/api/bootstrap.rs:197`).

**Why it is this way.** The contract's activation rule (`docs/expectations/step-1.md:148`): comparing with the running document means a restart-class change still pending from an earlier apply is not silently carried live by a later live-only one. The contract now states that the claim activates revision 1 straight after its commit, as a separate step, and that a failure reports `degraded` until the next start repairs it (`docs/expectations/step-1.md:50`, `docs/expectations/step-1.md:148`), which is what the claim handler does (`crates/stratum-controller/src/api/bootstrap.rs:169`). The six Step 2 settings are all live (`docs/expectations/step-2.md:176`).

**Debt:** the `activation` degraded reason is inserted on failure (`crates/stratum-controller/src/api/admin.rs:129`, `crates/stratum-controller/src/api/bootstrap.rs:177`) but nothing removes it; only `projection` and `control` are cleared on a later success (`crates/stratum-controller/src/api/bootstrap.rs:204`, `crates/stratum-controller/src/api/bootstrap.rs:217`), so `/readyz` stays 503 until restart even after a later activation succeeds.

## NODE-03.13 What the server holds in memory

```mermaid
classDiagram
    class AppInner {
        core Mutex of Core
        signer NodeSigner
        node_did DidNostr
        state_dir PathBuf
        max_body usize
        pods Option of Pods
        shutdown watch Sender
        server.rs:334
    }
    class Core {
        store Store
        runtime Runtime
        server.rs:305
    }
    class Runtime {
        running ConfigDocument
        degraded set of reasons
        restored bool
        boot.rs:98
    }
    class Pods {
        client PodClient
        directory Directory
        writer async Mutex
        backup_running AtomicBool
        reconcile Notify
        server.rs:312
    }
    AppInner *-- Core
    Core *-- Runtime
    AppInner *-- Pods
    note for Pods "writer lock taken before the core lock,<br/>never while holding it<br/>crates/stratum-controller/src/server.rs:318"
```

**What it shows.** The store and the runtime sit behind one mutex, so every request sees one consistent view; the signer, node DID and, on a node with pods, the pod client, directory and writer lock sit outside it. A poisoned lock is taken over because every write is one SQLite transaction (`crates/stratum-controller/src/server.rs:357`). The writer lock serialises the reconciler's provisioning calls, repair, cancel and a backup (`crates/stratum-controller/src/server.rs:315`).

**Why it is this way.** One operator on loopback makes a single serialised writer cheap, and ADR D06 already constrains the controller to one writer (`docs/design/ADR.md:12`). On a node with pods a backup takes the writer lock and releases the core lock while it waits for the gate and builds the archive, taking the core lock again only for the snapshot and the record (`crates/stratum-controller/src/api/admin.rs:236`, `crates/stratum-controller/src/api/admin.rs:255`, `crates/stratum-controller/src/api/admin.rs:276`, `crates/stratum-controller/src/api/admin.rs:303`), so the directory keeps answering the gate meanwhile (`crates/stratum-controller/src/api/admin.rs:184`).

**Debt:** on a node without pods the backup handler still builds the snapshot, encrypts the key and signs the manifest while holding the core lock (`crates/stratum-controller/src/api/admin.rs:187`, `crates/stratum-controller/src/api/admin.rs:226`), so reads, `/readyz` and the setup page wait for the whole backup.
