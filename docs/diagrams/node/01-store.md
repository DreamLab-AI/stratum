---
id: NODE-01
title: The store, one SQLite file holding every durable fact
area: node
governing: [docs/expectations/step-1.md, docs/design/ADR.md, docs/design/DDD.md]
adrs: [D06, D08, D13]
sources:
  - crates/stratum-store/src/lib.rs
  - crates/stratum-store/src/store.rs
  - crates/stratum-controller/src/api/context.rs
  - crates/stratum-store/src/mutation.rs
  - crates/stratum-store/src/audit.rs
  - crates/stratum-store/src/schema.rs
  - crates/stratum-store/src/snapshot.rs
  - crates/stratum-controller/src/api/bootstrap.rs
  - crates/stratum-controller/src/api/admin.rs
  - crates/stratum-controller/src/boot.rs
  - crates/stratum-controller/src/restore.rs
  - docs/expectations/step-1.md
  - docs/design/ADR.md
verified_commit: d93cefc7c7cf8264b0d3ad6f0f49bdf1e9eee134
---
## For developers

`stratum-store` is the node's authority. The contract fixes that SQLite is authoritative and `stratum.toml` on disk is only a projection (`docs/expectations/step-1.md:30`), so everything the node must remember across a restart lives in one file: the node DID, the hash of the bootstrap token, outstanding challenges, the administrator binding, every config revision as exact text, the active-revision marker, the replay table and the hash-chained audit log (`crates/stratum-store/src/lib.rs:12`).

The crate is deliberately dumb about the outside world. It has no clock, no network, no key and no signature verification; the controller verifies a signed request with `stratum-node-core` and hands the verified facts in as a `Mutation` (`crates/stratum-store/src/lib.rs:3`, `crates/stratum-store/src/mutation.rs:34`). Config text is opaque here: the caller validates it first (`crates/stratum-store/src/lib.rs:8`).

Read this topic to learn what each table holds and why most are single-row, the fixed order inside every request-driven transaction, how the replay table tells a retry from a conflict, how the audit chain is built and what it can and cannot detect, how a snapshot is published, and what an open refuses. It does not cover how the controller maps store errors to HTTP (NODE-03) or how backup and restore use snapshots end to end (FLOW-02).

## For the business

Everything the node knows about who owns it and how it is configured sits in one database file on the node's disk. That makes a backup a single consistent copy rather than a collection of files that might disagree, and it means a hand-edited configuration file can never quietly change what the node does.

The file also keeps a tamper-evident log of every change. Anyone who edits, deletes or reorders an entry is caught. Someone with full control of the disk can still rewrite the whole log from scratch; the protection against that is a checkpoint the owner keeps elsewhere, which the backup carries and the client prints on request. Requests that are retried after a lost response get the original answer back instead of doing the work twice.

## NODE-01.1 What the file holds

```mermaid
flowchart TB
    subgraph ID["identity and bootstrap"]
        NI["node_identity, one row<br/>the node DID, recorded once<br/>crates/stratum-store/src/schema.rs:46"]
        BT["bootstrap_token, one row<br/>SHA-256 of the token, never the token<br/>crates/stratum-store/src/schema.rs:52"]
        CH["challenge<br/>exact claim body bytes and initial config text<br/>crates/stratum-store/src/schema.rs:79"]
        AD["administrator, one row<br/>bound DID and its first revision<br/>crates/stratum-store/src/schema.rs:72"]
    end
    subgraph CF["configuration"]
        CR["config_revision from 1<br/>exact TOML text with SHA-256<br/>crates/stratum-store/src/schema.rs:58"]
        CS["config_state, one row<br/>active revision marker<br/>crates/stratum-store/src/schema.rs:67"]
    end
    subgraph RP["replay"]
        RQ["request<br/>event ID, unique operation ID,<br/>signer, body digest, action, stored response<br/>crates/stratum-store/src/schema.rs:88"]
    end
    subgraph AU["audit"]
        AL["audit<br/>exact record bytes, prev hash, hash<br/>crates/stratum-store/src/schema.rs:99"]
        MT["meta<br/>schema and audit encoding versions<br/>crates/stratum-store/src/schema.rs:41"]
    end
    ID --> CF --> RP --> AU
    AD -. "revision references" .-> CR
    CS -. "active revision references" .-> CR
```

**What it shows.** Nine strict tables. Four are constrained to a single row with `CHECK (id = 1)`, which turns "at most one node DID, one token, one administrator, one active marker" into schema facts rather than code paths. The head revision is not stored: it is the highest `config_revision` row (`crates/stratum-store/src/store.rs:1109`).

**Why it is this way.** The contract makes the store authoritative for config revisions, the administrator binding, challenges, replay and audit (`docs/expectations/step-1.md:22`, `docs/expectations/step-1.md:30`). ADR D06 puts every transactional fact in one local SQLite database (`docs/design/ADR.md:12`).

**Invariant:** a second administrator binding is impossible at the schema level: the `administrator` table admits only the row with `id = 1` (`crates/stratum-store/src/schema.rs:73`).

**Drift (contract vs code):** the contract's scope row names "replay and operation tables" (`docs/expectations/step-1.md:22`); the code keeps one `request` table, where the operation ID is a unique column beside the event ID (`crates/stratum-store/src/schema.rs:90`).

## NODE-01.2 The fixed order inside one claim transaction

```mermaid
sequenceDiagram
    autonumber
    participant CT as controller claim handler<br/>crates/stratum-controller/src/api/bootstrap.rs:150
    participant ST as Store claim<br/>crates/stratum-store/src/store.rs:592
    participant MU as replay check<br/>crates/stratum-store/src/mutation.rs:222
    participant AU as audit append<br/>crates/stratum-store/src/audit.rs:400
    CT->>ST: verified mutation, claim body bytes, token
    ST->>ST: BEGIN IMMEDIATE (crates/stratum-store/src/store.rs:602)
    ST->>MU: seen event ID or retried operation ID?
    MU-->>ST: Replayed returns the stored response (crates/stratum-store/src/store.rs:603)
    ST->>ST: no administrator bound (crates/stratum-store/src/store.rs:609)
    ST->>ST: token digest matches in constant time (crates/stratum-store/src/store.rs:615)
    ST->>ST: challenge exists, unexpired, byte-identical body (crates/stratum-store/src/store.rs:622)
    ST->>ST: signer is the claimant, node and base match (crates/stratum-store/src/store.rs:626)
    ST->>ST: insert revision from the stored config text (crates/stratum-store/src/store.rs:647)
    ST->>ST: bind administrator, delete token and challenges (crates/stratum-store/src/store.rs:664)
    ST->>AU: bootstrap.administrator_bound (crates/stratum-store/src/store.rs:671)
    ST->>MU: record response against the event ID (crates/stratum-store/src/store.rs:685)
    ST->>ST: COMMIT (crates/stratum-store/src/store.rs:686)
    ST-->>CT: Fresh receipt and response
    CT->>ST: set_active_revision in a second transaction (crates/stratum-controller/src/api/bootstrap.rs:169)
```

**What it shows.** Every request-driven write runs the same three phases inside one immediate transaction: replay check, its own checks, then its writes plus the audit record plus the stored response. A failure anywhere rolls back all of it, including a failed audit or response insert. Activation of the first revision is a separate call made after the commit.

**Why it is this way.** E1.8 requires the claim, the first revision, token consumption and the audit record to commit together (`docs/expectations/step-1.md:50`), and the wire rules require a resend to be matched by event ID before any token, freshness or already-bound check (`docs/expectations/step-1.md:151`). Nothing committed comes from an unsigned parameter: the administrator and the config text are read back from the stored challenge (`crates/stratum-store/src/store.rs:644`, `crates/stratum-store/src/store.rs:650`).

**Invariant:** a repeat of a committed claim executes nothing and returns the stored bytes, because the replay check precedes every other check in the same transaction (`crates/stratum-store/src/store.rs:603`).

**Tension (contract vs store API):** the contract says the claim activates revision 1 at once (`docs/expectations/step-1.md:147`), but activation is not part of the claim transaction: the controller calls `set_active_revision` afterwards (`crates/stratum-controller/src/api/bootstrap.rs:169`), so a crash between the two leaves a bound node with no active revision until the next boot activates the head (`crates/stratum-controller/src/boot.rs:162`).

## NODE-01.3 Retry or conflict: the replay decision

```mermaid
flowchart TB
    S["mutation arrives inside the write transaction<br/>crates/stratum-store/src/mutation.rs:222"]
    E{"event ID already in request?<br/>crates/stratum-store/src/mutation.rs:227"}
    O{"operation ID present?<br/>crates/stratum-store/src/mutation.rs:230"}
    P{"operation ID already in request?<br/>crates/stratum-store/src/mutation.rs:248"}
    M{"same signer, same body digest,<br/>same action?<br/>crates/stratum-store/src/mutation.rs:257"}
    R1["Replayed, stored response<br/>crates/stratum-store/src/mutation.rs:228"]
    R2["record the retry's event ID against<br/>the same response, then Replayed<br/>crates/stratum-store/src/mutation.rs:261"]
    C["Conflict, the caller answers 409<br/>crates/stratum-store/src/mutation.rs:258"]
    F["Fresh, run the operation's own checks<br/>crates/stratum-store/src/mutation.rs:249"]
    S --> E
    E -- "yes" --> R1
    E -- "no" --> O
    O -- "no" --> F
    O -- "yes" --> P
    P -- "no" --> F
    P -- "yes" --> M
    M -- "yes" --> R2
    M -- "no" --> C
```

**What it shows.** An event ID seen before always replays. An operation ID seen before replays only for a re-signed retry of the same request by the same signer to the same action; any other reuse is a conflict. A missing body digest on either side never counts as a match (`crates/stratum-store/src/mutation.rs:252`).

**Why it is this way.** The round 2 contract change made an operation ID belong to one action, so reusing it for a different outcome is a 409 (`docs/expectations/step-1.md:120`). Refused requests are not stored (`docs/expectations/step-1.md:103`, `crates/stratum-store/src/lib.rs:43`): only a commit writes a `request` row.

**Invariant:** the replay check cannot be separated from the write it guards, because every mutating method takes the `Mutation` and runs the check in its own transaction (`crates/stratum-store/src/mutation.rs:12`, `crates/stratum-store/src/store.rs:917`).

**Debt:** inside the store, `record_operation` and `apply_config` look up the stored response before they check the administrator (`crates/stratum-store/src/store.rs:917`, `crates/stratum-store/src/store.rs:921`, `crates/stratum-store/src/store.rs:743`, `crates/stratum-store/src/store.rs:749`). That is the reverse of the contract's order (`docs/expectations/step-1.md:148`). The route order still holds, because the controller authorises before its own lookup and before it calls the store (`crates/stratum-controller/src/api/context.rs:106`, `crates/stratum-controller/src/api/context.rs:107`). The store's inner order therefore only matters to a caller that skips the controller. An event ID commits to its signer, so even then no other key can reach a stored response.

**Invariant:** the replay table is never pruned, including on restore, so a request recorded before a backup still replays after it (`crates/stratum-store/src/lib.rs:21`, `crates/stratum-store/src/store.rs:536`).

## NODE-01.4 The audit chain and what verification checks

```mermaid
flowchart TB
    subgraph APPEND["append, inside the caller's transaction"]
        T["read the tail, next sequence and prev hash<br/>genesis gets 32 zero bytes<br/>crates/stratum-store/src/audit.rs:407"]
        N["node DID from node_identity,<br/>null for genesis<br/>crates/stratum-store/src/audit.rs:418"]
        B["compact JSON in fixed field order<br/>v, seq, time, node, actor, action, detail<br/>crates/stratum-store/src/audit.rs:423"]
        H["hash = SHA-256 of domain, prev, record bytes<br/>crates/stratum-store/src/audit.rs:390"]
        I["store exact bytes, prev hash, hash<br/>crates/stratum-store/src/audit.rs:434"]
    end
    subgraph VERIFY["verify, walk from sequence 0"]
        V1["contiguous sequence<br/>crates/stratum-store/src/audit.rs:541"]
        V2["stored prev equals running prev<br/>crates/stratum-store/src/audit.rs:547"]
        V3["recomputed hash equals stored hash<br/>crates/stratum-store/src/audit.rs:551"]
        V4["record decodes with its own seq,<br/>chain rules hold<br/>crates/stratum-store/src/audit.rs:555"]
        V5["against a checkpoint: the record at that<br/>sequence must carry that hash<br/>crates/stratum-store/src/audit.rs:472"]
    end
    T --> N --> B --> H --> I
    V1 --> V2 --> V3 --> V4 --> V5
    I -. "re-read and re-hashed" .-> V1
```

**What it shows.** Each record is stored as the exact bytes that were hashed, so verification recomputes rather than re-encodes. Verification detects an edited, removed, inserted or reordered record; checking against a kept checkpoint adds detection of truncation and of a divergent rewrite of the prefix.

**Why it is this way.** The contract fixes the construction `SHA-256("stratum.audit.v1" ‖ prev_hash ‖ record_bytes)`, the genesis record and the checkpoint defence (`docs/expectations/step-1.md:35`); the domain constant is `crates/stratum-store/src/audit.rs:21`. ADR D13 adopts Agentbox's hash-chained audit log here (`docs/design/ADR.md:30`).

**Invariant:** the node DID enters the chain only through a single well-formed `node.did_recorded` record by `system` whose detail holds exactly that DID, and every later record must carry the same DID (`crates/stratum-store/src/audit.rs:506`, `crates/stratum-store/src/audit.rs:513`).

**Invariant:** sequence 0 is genesis by `system` with no node and time 0, and no other record may be genesis (`crates/stratum-store/src/audit.rs:497`, `crates/stratum-store/src/audit.rs:503`).

**Invariant:** callers cannot forge the store's own records: an action name the store reserves is refused from `append_audit` and `record_operation` (`crates/stratum-store/src/audit.rs:330`, `crates/stratum-store/src/store.rs:915`).

**Open:** the chain is unkeyed (`crates/stratum-store/src/lib.rs:69`); between the operator's last kept checkpoint and the present, someone able to rewrite the file can replace the tail undetected. How often an operator is expected to take a checkpoint is not stated anywhere in the contract (`docs/expectations/step-1.md:35`).

## NODE-01.5 A bootstrap challenge's life

```mermaid
stateDiagram-v2
    [*] --> Outstanding: create_challenge
    Outstanding --> Consumed: claim commits
    Outstanding --> Expired: now reaches expires_at
    Expired --> Purged: next create or purge
    Outstanding --> Deleted: claim commits for another challenge
    Outstanding --> Deleted: restore expires all
    Consumed --> [*]
    Purged --> [*]
    Deleted --> [*]
    note right of Outstanding
        refused unless the body names the recorded node,
        commits to the config text, expires after now,
        is based on the head, and fewer than max are open
        crates/stratum-store/src/store.rs:447
        crates/stratum-store/src/store.rs:470
    end note
    note right of Expired
        refused at claim whether purged or not
        crates/stratum-store/src/store.rs:619
    end note
```

**What it shows.** A challenge is stored with the exact claim body and initial config it commits to, and ends either consumed by its claim, deleted by another claim (every challenge is removed when one claim commits, `crates/stratum-store/src/store.rs:665`), expired, or expired en bloc after a restore (`crates/stratum-store/src/store.rs:549`).

**Why it is this way.** Challenge creation is reachable without authentication, so it is capped and not audited; otherwise any local process could grow the log (`docs/expectations/step-1.md:102`, `crates/stratum-store/src/store.rs:432`). E1.16 requires a restore to expire every outstanding challenge while keeping the replay table (`docs/expectations/step-1.md:58`).

**Invariant:** the outstanding-challenge cap is enforced inside the same immediate transaction that inserts, after purging expired rows, so concurrent creators cannot exceed it (`crates/stratum-store/src/store.rs:469`, `crates/stratum-store/src/store.rs:470`).

**Debt:** a stored challenge is re-validated on every read: a body whose nonce or expiry disagrees with its row is reported as corruption (`crates/stratum-store/src/store.rs:1127`), and a stored config text whose digest no longer matches the issued body fails the claim as corruption rather than as a refusal (`crates/stratum-store/src/store.rs:641`).

## NODE-01.6 Publishing a snapshot

```mermaid
flowchart TB
    R["resolve destination, refuse file URI,<br/>memory name and NUL<br/>crates/stratum-store/src/snapshot.rs:65"]
    D{"directory closed to group<br/>and other entirely?<br/>crates/stratum-store/src/snapshot.rs:84"}
    X["refuse: destination exists<br/>crates/stratum-store/src/snapshot.rs:34"]
    SC["refuse: a -wal, -shm or -journal<br/>of the destination exists<br/>crates/stratum-store/src/snapshot.rs:97"]
    ST["create private staging file O_EXCL 0600<br/>crates/stratum-store/src/snapshot.rs:136"]
    OW{"directory owned by us or root?<br/>crates/stratum-store/src/snapshot.rs:174"}
    VI["VACUUM INTO the staging file<br/>crates/stratum-store/src/snapshot.rs:254"]
    JM["switch copy to rollback journal,<br/>quick_check must be ok<br/>crates/stratum-store/src/snapshot.rs:264"]
    SY["sync through the handle held since creation<br/>crates/stratum-store/src/snapshot.rs:201"]
    LN["hard link to destination, never replaces<br/>crates/stratum-store/src/snapshot.rs:205"]
    FN["same inode check, unlink staging,<br/>sync directory<br/>crates/stratum-store/src/snapshot.rs:220"]
    RF["refuse insecure directory<br/>crates/stratum-store/src/snapshot.rs:85"]
    R --> D
    D -- "no" --> RF
    D -- "yes" --> X --> SC --> ST --> OW
    OW -- "no" --> RF
    OW -- "yes" --> VI --> JM --> SY --> LN --> FN
```

**What it shows.** A snapshot appears at its destination name only when complete, checked and synced, and never by replacing a file. On failure the staging file and only the sidecars this call caused are removed (`crates/stratum-store/src/snapshot.rs:232`); after a failed finish the published link is removed again if it is still ours (`crates/stratum-store/src/snapshot.rs:213`).

**Why it is this way.** Because config and bindings live in the store, one `VACUUM INTO` is the whole snapshot boundary (`docs/expectations/step-1.md:36`). The round 2 contract change requires snapshot directories closed to group and others (`docs/expectations/step-1.md:119`); the directory mode check masks `0o077`, not only the write bits (`crates/stratum-store/src/snapshot.rs:84`). A leftover sidecar beside the destination would make the published copy fail the store's own open checks or be read with a stale journal, so it is refused before and again just before linking (`crates/stratum-store/src/snapshot.rs:204`).

**Invariant:** the snapshot is switched out of WAL mode before publication, so it is one self-contained file with no sidecar (`crates/stratum-store/src/snapshot.rs:266`).

**Debt:** the directory checks read path metadata, not a held directory handle (`crates/stratum-store/src/snapshot.rs:83`, `crates/stratum-store/src/snapshot.rs:173`); the code comments state that a sidecar appearing in the last window is the directory owner's own doing (`crates/stratum-store/src/snapshot.rs:202`).

## NODE-01.7 What an open refuses before writing anything

```mermaid
flowchart TB
    A["resolve directory, keep final name<br/>crates/stratum-store/src/schema.rs:177"]
    C["create O_EXCL 0600 if missing,<br/>read-write only<br/>crates/stratum-store/src/schema.rs:179"]
    P["file and each sidecar: regular file,<br/>no group or other bits<br/>crates/stratum-store/src/schema.rs:232"]
    O["open with NOFOLLOW, busy timeout,<br/>foreign keys<br/>crates/stratum-store/src/schema.rs:122"]
    PR{"probe in one read transaction<br/>crates/stratum-store/src/schema.rs:273"}
    NS["NotStratumDatabase<br/>crates/stratum-store/src/schema.rs:341"]
    US["UnsupportedSchema or<br/>UnsupportedAuditEncoding<br/>crates/stratum-store/src/schema.rs:351"]
    W["switch to WAL, synchronous FULL<br/>crates/stratum-store/src/schema.rs:130"]
    G["fresh file: schema, application_id,<br/>versions and genesis in one immediate tx<br/>crates/stratum-store/src/schema.rs:283"]
    A --> C --> P --> O --> PR
    PR -- "foreign file" --> NS
    PR -- "other version" --> US
    PR -- "fresh or current" --> W --> G
```

**What it shows.** Permissions, foreign files and version mismatches are refused before the journal-mode switch, which would rewrite the header (`crates/stratum-store/src/schema.rs:127`). A fresh file gets its schema and the genesis record exactly once even when two processes open it together, because creation re-probes inside an immediate transaction (`crates/stratum-store/src/schema.rs:287`).

**Why it is this way.** Every format carries its own version constant and an on-disk version the binary does not support refuses to start (`docs/expectations/step-1.md:37`); the store refuses any version other than its own (`crates/stratum-store/src/schema.rs:350`), not only newer ones. The round 2 contract change requires the database and its sidecars closed to group and others (`docs/expectations/step-1.md:119`).

**Invariant:** only a truly empty file counts as fresh: no schema objects and a zero `application_id` and `user_version` (`crates/stratum-store/src/schema.rs:338`), so a foreign SQLite file is never initialised as a store.

## NODE-01.8 Operations whose effect lives outside the store

```mermaid
sequenceDiagram
    autonumber
    participant AH as backup handler<br/>crates/stratum-controller/src/api/admin.rs:226
    participant ST as Store record_operation<br/>crates/stratum-store/src/store.rs:905
    participant AU as audit append<br/>crates/stratum-store/src/audit.rs:400
    Note over AH: the external effect is done first,<br/>synced and published
    AH->>ST: mutation, action backup.created, detail
    ST->>ST: reserved action names refused (crates/stratum-store/src/store.rs:915)
    ST->>ST: replay check, conflict or Replayed (crates/stratum-store/src/store.rs:917)
    ST->>ST: signer must be the administrator (crates/stratum-store/src/store.rs:922)
    ST->>AU: append with event and operation IDs (crates/stratum-store/src/store.rs:927)
    ST->>ST: store response and commit (crates/stratum-store/src/store.rs:935)
    ST-->>AH: Fresh checkpoint or Replayed response
    Note over AH,ST: DEBT: effect and record are never one atomic step,<br/>crates/stratum-store/src/store.rs:880
```

**What it shows.** `record_operation` makes an operation the store cannot see (a backup, or a refused backup recorded at `crates/stratum-controller/src/api/admin.rs:193`) audited and replayable. The audit record and stored response commit together; the effect does not.

**Why it is this way.** A refused backup is a recorded operation rather than a bare audit append, so a retried request returns the same refusal and grows nothing (`docs/expectations/step-1.md:101`). The method's documentation prescribes effect first, durable and recognisable by operation ID, then the record (`crates/stratum-store/src/store.rs:891`).

**Debt:** the crash window between an external effect and its record is accepted by design: effect first means a retry repeats the effect, record first means a retry replays a success that never happened (`crates/stratum-store/src/store.rs:884`, `crates/stratum-store/src/store.rs:887`); artefacts left between the two must be reconciled at restart (`crates/stratum-store/src/store.rs:897`).

**Debt:** restore expires challenges and appends its own `node.restored` record in two separate store transactions, both as `operator` (`crates/stratum-controller/src/restore.rs:532`, `crates/stratum-controller/src/restore.rs:541`).
