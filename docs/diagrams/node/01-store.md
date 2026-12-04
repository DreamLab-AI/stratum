---
id: NODE-01
title: The store, one SQLite file holding every durable fact
area: node
governing: [docs/expectations/step-1.md, docs/expectations/step-2.md, docs/design/ADR.md, docs/design/DDD.md]
adrs: [D03, D06, D08, D13]
sources:
  - crates/stratum-store/src/lib.rs
  - crates/stratum-store/src/store.rs
  - crates/stratum-controller/src/api/context.rs
  - crates/stratum-store/src/mutation.rs
  - crates/stratum-store/src/audit.rs
  - crates/stratum-store/src/schema.rs
  - crates/stratum-store/src/snapshot.rs
  - crates/stratum-store/src/membership.rs
  - crates/stratum-controller/src/api/bootstrap.rs
  - crates/stratum-controller/src/api/admin.rs
  - crates/stratum-controller/src/boot.rs
  - crates/stratum-controller/src/restore.rs
  - docs/expectations/step-1.md
  - docs/expectations/step-2.md
  - docs/design/ADR.md
verified_commit: ac0750dff26258985cff322e888502238b845356
---
## For developers

`stratum-store` is the node's authority. The contract fixes that SQLite is authoritative and `stratum.toml` on disk is only a projection (`docs/expectations/step-1.md:30`), so everything the node must remember across a restart lives in one file: the node DID, the hash of the bootstrap token, outstanding challenges, the administrator binding, every config revision as exact text, the active-revision marker, the replay table and the hash-chained audit log (`crates/stratum-store/src/lib.rs:12`). Schema 2 adds invitations and members (`crates/stratum-store/src/lib.rs:23`, `crates/stratum-store/src/lib.rs:24`).

The crate is deliberately dumb about the outside world. It has no clock, no network, no key and no signature verification; the controller verifies a signed request with `stratum-node-core` and hands the verified facts in as a `Mutation` (`crates/stratum-store/src/lib.rs:3`, `crates/stratum-store/src/mutation.rs:34`). Config text is opaque here: the caller validates it first (`crates/stratum-store/src/lib.rs:8`).

Read this topic to learn what each table holds and why most are single-row, the fixed order inside every request-driven transaction, how the replay table tells a retry from a conflict, how the audit chain is built and what it can and cannot detect, how a snapshot is published, what an open refuses and how a Step 1 file is migrated, how a redemption commits in one transaction, and which member transitions the store allows. It does not cover how the controller maps store errors to HTTP (NODE-03), how backup and restore use snapshots end to end (FLOW-02, and FLOW-03 for nodes with pods), or admission across the client, gate and controller (FLOW-03).

## For the business

Everything the node knows about who owns it and how it is configured sits in one database file on the node's disk. That makes a backup a single consistent copy rather than a collection of files that might disagree, and it means a hand-edited configuration file can never quietly change what the node does.

The file also keeps a tamper-evident log of every change. Anyone who edits, deletes or reorders an entry is caught. Someone with full control of the disk can still rewrite the whole log from scratch; the protection against that is a checkpoint the owner keeps elsewhere, which the backup carries and the client prints on request. Requests that are retried after a lost response get the original answer back instead of doing the work twice.

The same file records who has been invited and who is a member. A redemption either happens completely, using the invitation, taking a place and creating the membership, or not at all, so two people racing for the last place cannot both get it. An older node's database is upgraded in place the first time the new version opens it, in one step that either finishes or leaves the file as it was.

## NODE-01.1 What the file holds

> **Superseded** by NODE-01.9 at 9137098 (frozen at d93cefc).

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

**What it shows.** Nine strict tables. Four are constrained to a single row with `CHECK (id = 1)`, which turns "at most one node DID, one token, one administrator, one active marker" into schema facts rather than code paths. The head revision is not stored: it is the highest `config_revision` row (`crates/stratum-store/src/store.rs:1130`).

**Why it is this way.** The contract makes the store authoritative for config revisions, the administrator binding, challenges, replay and audit (`docs/expectations/step-1.md:30`). ADR D06 puts every transactional fact in one local SQLite database (`docs/design/ADR.md:12`).

**Invariant:** a second administrator binding is impossible at the schema level: the `administrator` table admits only the row with `id = 1` (`crates/stratum-store/src/schema.rs:92`).

**Drift (contract vs code):** the contract's scope row at `d93cefc` named "replay and operation tables" (`docs/expectations/step-1.md` at that revision); the code keeps one `request` table, where the operation ID is a unique column beside the event ID (`crates/stratum-store/src/schema.rs:109`).

## NODE-01.2 The fixed order inside one claim transaction

> **Superseded** by NODE-01.10 at 9137098 (frozen at d93cefc).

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

**Why it is this way.** E1.8 requires the claim, the first revision, token consumption and the audit record to commit together (`docs/expectations/step-1.md:50`), and the wire rules require a resend to be matched by event ID before any token, freshness or already-bound check (`docs/expectations/step-1.md:153`). Nothing committed comes from an unsigned parameter: the administrator and the config text are read back from the stored challenge (`crates/stratum-store/src/store.rs:665`, `crates/stratum-store/src/store.rs:671`).

**Invariant:** a repeat of a committed claim executes nothing and returns the stored bytes, because the replay check precedes every other check in the same transaction (`crates/stratum-store/src/store.rs:624`).

**Tension (contract vs store API):** the contract at `d93cefc` said the claim activates revision 1 at once (its activation rule in `docs/expectations/step-1.md` at that revision), but activation is not part of the claim transaction: the controller calls `set_active_revision` afterwards (`crates/stratum-controller/src/api/bootstrap.rs:169`), so a crash between the two leaves a bound node with no active revision until the next boot activates the head (`crates/stratum-controller/src/boot.rs:172`).

## NODE-01.3 Retry or conflict: the replay decision

```mermaid
flowchart TB
    S["mutation arrives inside the write transaction<br/>crates/stratum-store/src/mutation.rs:258"]
    E{"event ID already in request?<br/>crates/stratum-store/src/mutation.rs:263"}
    O{"operation ID present?<br/>crates/stratum-store/src/mutation.rs:266"}
    P{"operation ID already in request?<br/>crates/stratum-store/src/mutation.rs:284"}
    M{"same signer, same fingerprint,<br/>same action?<br/>crates/stratum-store/src/mutation.rs:293"}
    R1["Replayed, stored response<br/>crates/stratum-store/src/mutation.rs:264"]
    R2["record the retry's event ID against<br/>the same response, then Replayed<br/>crates/stratum-store/src/mutation.rs:297"]
    C["Conflict, the caller answers 409<br/>crates/stratum-store/src/mutation.rs:294"]
    F["Fresh, run the operation's own checks<br/>crates/stratum-store/src/mutation.rs:285"]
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

**What it shows.** An event ID seen before always replays. An operation ID seen before replays only for a re-signed retry of the same request by the same signer to the same action; any other reuse is a conflict. A missing body digest on either side never counts as a match (`crates/stratum-store/src/mutation.rs:288`, `crates/stratum-store/src/mutation.rs:290`). The fingerprint compared is the body digest, except for a revoke, a cancel or a repair, whose target is in the path rather than the body: there it is a digest over a domain tag, the target and the body digest, so one operation ID reused against another invitation or member is a conflict (`crates/stratum-store/src/mutation.rs:252`, `crates/stratum-store/src/mutation.rs:130`, `crates/stratum-store/src/membership.rs:412`, `crates/stratum-store/src/membership.rs:771`, `crates/stratum-store/src/membership.rs:841`).

**Why it is this way.** The round 2 contract change made an operation ID belong to one action, so reusing it for a different outcome is a 409 (`docs/expectations/step-1.md:121`); Step 2 extends that to an operation ID reused against a different invitation or member (`docs/expectations/step-2.md:222`). Refused requests are not stored (`docs/expectations/step-1.md:103`, `crates/stratum-store/src/lib.rs:55`): only a commit writes a `request` row.

**Invariant:** the replay check cannot be separated from the write it guards, because every mutating method takes the `Mutation` and runs the check in its own transaction (`crates/stratum-store/src/mutation.rs:12`, `crates/stratum-store/src/store.rs:938`).

**Debt:** inside the store, `record_operation` and `apply_config` look up the stored response before they check the administrator (`crates/stratum-store/src/store.rs:938`, `crates/stratum-store/src/store.rs:942`, `crates/stratum-store/src/store.rs:764`, `crates/stratum-store/src/store.rs:770`). That is the reverse of the contract's order (`docs/expectations/step-1.md:149`). The route order still holds, because the controller authorises before its own lookup and before it calls the store (`crates/stratum-controller/src/api/context.rs:111`, `crates/stratum-controller/src/api/context.rs:112`). The store's inner order therefore only matters to a caller that skips the controller. An event ID commits to its signer, so even then no other key can reach a stored response.

**Invariant:** the replay table is never pruned, including on restore, so a request recorded before a backup still replays after it (`crates/stratum-store/src/lib.rs:21`, `crates/stratum-store/src/store.rs:557`).

## NODE-01.4 The audit chain and what verification checks

```mermaid
flowchart TB
    subgraph APPEND["append, inside the caller's transaction"]
        T["read the tail, next sequence and prev hash<br/>genesis gets 32 zero bytes<br/>crates/stratum-store/src/audit.rs:432"]
        N["node DID from node_identity,<br/>null for genesis<br/>crates/stratum-store/src/audit.rs:443"]
        B["compact JSON in fixed field order<br/>v, seq, time, node, actor, action, detail<br/>crates/stratum-store/src/audit.rs:448"]
        H["hash = SHA-256 of domain, prev, record bytes<br/>crates/stratum-store/src/audit.rs:415"]
        I["store exact bytes, prev hash, hash<br/>crates/stratum-store/src/audit.rs:459"]
    end
    subgraph VERIFY["verify, walk from sequence 0"]
        V1["contiguous sequence<br/>crates/stratum-store/src/audit.rs:580"]
        V2["stored prev equals running prev<br/>crates/stratum-store/src/audit.rs:586"]
        V3["recomputed hash equals stored hash<br/>crates/stratum-store/src/audit.rs:590"]
        V4["record decodes with its own seq,<br/>chain rules hold<br/>crates/stratum-store/src/audit.rs:594"]
        V5["against a checkpoint: the record at that<br/>sequence must carry that hash<br/>crates/stratum-store/src/audit.rs:511"]
    end
    T --> N --> B --> H --> I
    V1 --> V2 --> V3 --> V4 --> V5
    I -. "re-read and re-hashed" .-> V1
```

**What it shows.** Each record is stored as the exact bytes that were hashed, so verification recomputes rather than re-encodes. Verification detects an edited, removed, inserted or reordered record; checking against a kept checkpoint adds detection of truncation and of a divergent rewrite of the prefix.

**Why it is this way.** The contract fixes the construction `SHA-256("stratum.audit.v1" ‖ prev_hash ‖ record_bytes)`, the genesis record and the checkpoint defence (`docs/expectations/step-1.md:35`); the domain constant is `crates/stratum-store/src/audit.rs:21`. ADR D13 adopts Agentbox's hash-chained audit log here (`docs/design/ADR.md:30`).

**Invariant:** the node DID enters the chain only through a single well-formed `node.did_recorded` record by `system` whose detail holds exactly that DID, and every later record must carry the same DID (`crates/stratum-store/src/audit.rs:545`, `crates/stratum-store/src/audit.rs:552`).

**Invariant:** sequence 0 is genesis by `system` with no node and time 0, and no other record may be genesis (`crates/stratum-store/src/audit.rs:536`, `crates/stratum-store/src/audit.rs:542`).

**Invariant:** callers cannot forge the store's own records: an action name the store reserves is refused from `append_audit` and `record_operation` (`crates/stratum-store/src/audit.rs:355`, `crates/stratum-store/src/store.rs:936`). The reserved list includes the Step 2 names, `store.migrated`, `invitation.*` and `member.*` (`crates/stratum-store/src/audit.rs:74`).

**Open:** the chain is unkeyed (`crates/stratum-store/src/lib.rs:81`); between the operator's last kept checkpoint and the present, someone able to rewrite the file can replace the tail undetected. How often an operator is expected to take a checkpoint is not stated anywhere in the contract (`docs/expectations/step-1.md:35`).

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
        crates/stratum-store/src/store.rs:468
        crates/stratum-store/src/store.rs:491
    end note
    note right of Expired
        refused at claim whether purged or not
        crates/stratum-store/src/store.rs:640
    end note
```

**What it shows.** A challenge is stored with the exact claim body and initial config it commits to, and ends either consumed by its claim, deleted by another claim (every challenge is removed when one claim commits, `crates/stratum-store/src/store.rs:686`), expired, or expired en bloc after a restore (`crates/stratum-store/src/store.rs:570`).

**Why it is this way.** Challenge creation is reachable without authentication, so it is capped and not audited; otherwise any local process could grow the log (`docs/expectations/step-1.md:102`, `crates/stratum-store/src/store.rs:453`). E1.16 requires a restore to expire every outstanding challenge while keeping the replay table (`docs/expectations/step-1.md:58`).

**Invariant:** the outstanding-challenge cap is enforced inside the same immediate transaction that inserts, after purging expired rows, so concurrent creators cannot exceed it (`crates/stratum-store/src/store.rs:490`, `crates/stratum-store/src/store.rs:491`).

**Debt:** a stored challenge is re-validated on every read: a body whose nonce or expiry disagrees with its row is reported as corruption (`crates/stratum-store/src/store.rs:1148`), and a stored config text whose digest no longer matches the issued body fails the claim as corruption rather than as a refusal (`crates/stratum-store/src/store.rs:662`).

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

**Why it is this way.** Because config and bindings live in the store, one `VACUUM INTO` is the whole snapshot boundary (`docs/expectations/step-1.md:36`). The round 2 contract change requires snapshot directories closed to group and others (`docs/expectations/step-1.md:120`); the directory mode check masks `0o077`, not only the write bits (`crates/stratum-store/src/snapshot.rs:84`). A leftover sidecar beside the destination would make the published copy fail the store's own open checks or be read with a stale journal, so it is refused before and again just before linking (`crates/stratum-store/src/snapshot.rs:204`).

**Invariant:** the snapshot is switched out of WAL mode before publication, so it is one self-contained file with no sidecar (`crates/stratum-store/src/snapshot.rs:266`).

**Debt:** the directory checks read path metadata, not a held directory handle (`crates/stratum-store/src/snapshot.rs:83`, `crates/stratum-store/src/snapshot.rs:173`); the code comments state that a sidecar appearing in the last window is the directory owner's own doing (`crates/stratum-store/src/snapshot.rs:202`).

## NODE-01.7 What an open refuses before writing anything

```mermaid
flowchart TB
    A["resolve directory, keep final name<br/>crates/stratum-store/src/schema.rs:246"]
    C["create O_EXCL 0600 if missing,<br/>read-write only<br/>crates/stratum-store/src/schema.rs:248"]
    P["file and each sidecar: regular file,<br/>no group or other bits<br/>crates/stratum-store/src/schema.rs:301"]
    O["open with NOFOLLOW, busy timeout,<br/>foreign keys<br/>crates/stratum-store/src/schema.rs:190"]
    PR{"probe in one read transaction<br/>crates/stratum-store/src/schema.rs:342"}
    NS["NotStratumDatabase<br/>crates/stratum-store/src/schema.rs:455"]
    US["UnsupportedSchema or<br/>UnsupportedAuditEncoding<br/>crates/stratum-store/src/schema.rs:469"]
    W["switch to WAL, synchronous FULL<br/>crates/stratum-store/src/schema.rs:198"]
    G["fresh file: schema, application_id,<br/>versions and genesis in one immediate tx<br/>crates/stratum-store/src/schema.rs:353"]
    A --> C --> P --> O --> PR
    PR -- "foreign file" --> NS
    MG["version 1: migrate to version 2,<br/>append store.migrated, same tx<br/>crates/stratum-store/src/schema.rs:384"]
    PR -- "other version" --> US
    PR -- "fresh, version 1 or current" --> W --> G
    G -- "version 1" --> MG
```

**What it shows.** Permissions, foreign files and version mismatches are refused before the journal-mode switch, which would rewrite the header (`crates/stratum-store/src/schema.rs:195`). A fresh file gets its schema and the genesis record exactly once even when two processes open it together, because creation re-probes inside an immediate transaction (`crates/stratum-store/src/schema.rs:357`). A fresh file gets the version 1 schema and genesis record and then every migration in that one transaction, so a new file and a migrated Step 1 file hold the same schema (`crates/stratum-store/src/schema.rs:382`).

**Why it is this way.** Every format carries its own version constant and an on-disk version the binary does not support refuses to start (`docs/expectations/step-1.md:37`); the store accepts its own version and version 1, which it migrates, and refuses any other, newer or older (`crates/stratum-store/src/schema.rs:464`, `crates/stratum-store/src/schema.rs:469`). E2.26 requires the Step 1 migration in one transaction and a newer database still to refuse (`docs/expectations/step-2.md:91`). The round 2 contract change requires the database and its sidecars closed to group and others (`docs/expectations/step-1.md:120`).

**Invariant:** a failed migration leaves the file at version 1: the schema change, the version update and the `store.migrated` record share one immediate transaction, and the version update must change exactly one row (`crates/stratum-store/src/schema.rs:405`, `crates/stratum-store/src/schema.rs:413`).

**Invariant:** only a truly empty file counts as fresh: no schema objects and a zero `application_id` and `user_version` (`crates/stratum-store/src/schema.rs:452`), so a foreign SQLite file is never initialised as a store.

## NODE-01.8 Operations whose effect lives outside the store

```mermaid
sequenceDiagram
    autonumber
    participant AH as record_backup<br/>crates/stratum-controller/src/api/admin.rs:309
    participant ST as Store record_operation<br/>crates/stratum-store/src/store.rs:926
    participant AU as audit append<br/>crates/stratum-store/src/audit.rs:425
    Note over AH: the external effect is done first,<br/>synced and published
    AH->>ST: mutation, action backup.created, detail
    ST->>ST: reserved action names refused (crates/stratum-store/src/store.rs:936)
    ST->>ST: replay check, conflict or Replayed (crates/stratum-store/src/store.rs:938)
    ST->>ST: signer must be the administrator (crates/stratum-store/src/store.rs:943)
    ST->>AU: append with event and operation IDs (crates/stratum-store/src/store.rs:948)
    ST->>ST: store response and commit (crates/stratum-store/src/store.rs:956)
    ST-->>AH: Fresh checkpoint or Replayed response
    Note over AH,ST: DEBT: effect and record are never one atomic step,<br/>crates/stratum-store/src/store.rs:901
```

**What it shows.** `record_operation` makes an operation the store cannot see (a backup, or a refused backup recorded at `crates/stratum-controller/src/api/admin.rs:203`) audited and replayable. The audit record and stored response commit together; the effect does not.

**Why it is this way.** A refused backup is a recorded operation rather than a bare audit append, so a retried request returns the same refusal and grows nothing (`docs/expectations/step-1.md:101`). The method's documentation prescribes effect first, durable and recognisable by operation ID, then the record (`crates/stratum-store/src/store.rs:912`).

**Debt:** the crash window between an external effect and its record is accepted by design: effect first means a retry repeats the effect, record first means a retry replays a success that never happened (`crates/stratum-store/src/store.rs:905`, `crates/stratum-store/src/store.rs:908`); artefacts left between the two must be reconciled at restart (`crates/stratum-store/src/store.rs:918`).

**Debt:** restore expires challenges and appends its own `node.restored` record in two separate store transactions, both as `operator` (`crates/stratum-controller/src/restore.rs:790`, `crates/stratum-controller/src/restore.rs:799`).

## NODE-01.9 What the file holds

```mermaid
flowchart TB
    subgraph ID["identity and bootstrap"]
        NI["node_identity, one row<br/>the node DID, recorded once<br/>crates/stratum-store/src/schema.rs:65"]
        BT["bootstrap_token, one row<br/>SHA-256 of the token, never the token<br/>crates/stratum-store/src/schema.rs:71"]
        CH["challenge<br/>exact claim body bytes and initial config text<br/>crates/stratum-store/src/schema.rs:98"]
        AD["administrator, one row<br/>bound DID and its first revision<br/>crates/stratum-store/src/schema.rs:91"]
    end
    subgraph CF["configuration"]
        CR["config_revision from 1<br/>exact TOML text with SHA-256<br/>crates/stratum-store/src/schema.rs:77"]
        CS["config_state, one row<br/>active revision marker<br/>crates/stratum-store/src/schema.rs:86"]
    end
    subgraph RP["replay"]
        RQ["request<br/>event ID, unique operation ID,<br/>signer, body digest, action, stored response<br/>crates/stratum-store/src/schema.rs:107"]
    end
    subgraph AU["audit"]
        AL["audit<br/>exact record bytes, prev hash, hash<br/>crates/stratum-store/src/schema.rs:118"]
        MT["meta<br/>schema and audit encoding versions<br/>crates/stratum-store/src/schema.rs:60"]
    end
    subgraph MB["membership, since schema 2"]
        IV["invitation<br/>16-byte identifier, one subject DID,<br/>issued, redeemed or revoked<br/>crates/stratum-store/src/schema.rs:134"]
        ME["member, keyed by DID<br/>state, consumed invitation, operation ID,<br/>pod URL, times, last error<br/>crates/stratum-store/src/schema.rs:144"]
    end
    ID --> CF --> RP --> AU --> MB
    ME -. "invitation references, unique" .-> IV
    AD -. "revision references" .-> CR
    CS -. "active revision references" .-> CR
```

**What it shows.** Eleven strict tables: the nine of schema 1 and, since schema 2, `invitation` and `member` (`crates/stratum-store/src/schema.rs:126`). Four are constrained to a single row with `CHECK (id = 1)`, which turns "at most one node DID, one token, one administrator, one active marker" into schema facts rather than code paths. The head revision is not stored: it is the highest `config_revision` row (`crates/stratum-store/src/store.rs:1130`). An invitation's `expired` state is not stored either; it is derived from `expires_at` when read (`crates/stratum-store/src/schema.rs:128`).

**Why it is this way.** The contract makes the store authoritative for config revisions, the administrator binding, challenges, one request table for replay and operations, and audit (`docs/expectations/step-1.md:22`, `docs/expectations/step-1.md:30`). ADR D06 puts every transactional fact, memberships included, in one local SQLite database (`docs/design/ADR.md:12`).

**Invariant:** a second administrator binding is impossible at the schema level: the `administrator` table admits only the row with `id = 1` (`crates/stratum-store/src/schema.rs:92`).

**Invariant:** an identity holds at most one membership, whatever its state, and an invitation is consumed by at most one: `member` is keyed by DID and its `invitation` and `operation_id` columns are unique (`crates/stratum-store/src/schema.rs:145`, `crates/stratum-store/src/schema.rs:148`, `crates/stratum-store/src/schema.rs:149`). A cancelled identity therefore cannot be admitted again in Step 2 (`docs/expectations/step-2.md:219`).

## NODE-01.10 The fixed order inside one claim transaction

```mermaid
sequenceDiagram
    autonumber
    participant CT as controller claim handler<br/>crates/stratum-controller/src/api/bootstrap.rs:150
    participant ST as Store claim<br/>crates/stratum-store/src/store.rs:613
    participant MU as replay check<br/>crates/stratum-store/src/mutation.rs:258
    participant AU as audit append<br/>crates/stratum-store/src/audit.rs:425
    CT->>ST: verified mutation, claim body bytes, token
    ST->>ST: BEGIN IMMEDIATE (crates/stratum-store/src/store.rs:623)
    ST->>MU: seen event ID or retried operation ID?
    MU-->>ST: Replayed returns the stored response (crates/stratum-store/src/store.rs:624)
    ST->>ST: no administrator bound (crates/stratum-store/src/store.rs:630)
    ST->>ST: token digest matches in constant time (crates/stratum-store/src/store.rs:636)
    ST->>ST: challenge exists, unexpired, byte-identical body (crates/stratum-store/src/store.rs:643)
    ST->>ST: signer is the claimant, node and base match (crates/stratum-store/src/store.rs:647)
    ST->>ST: insert revision from the stored config text (crates/stratum-store/src/store.rs:668)
    ST->>ST: bind administrator, delete token and challenges (crates/stratum-store/src/store.rs:685)
    ST->>AU: bootstrap.administrator_bound (crates/stratum-store/src/store.rs:692)
    ST->>MU: record response against the event ID (crates/stratum-store/src/store.rs:706)
    ST->>ST: COMMIT (crates/stratum-store/src/store.rs:707)
    ST-->>CT: Fresh receipt and response
    CT->>ST: set_active_revision in a second transaction (crates/stratum-controller/src/api/bootstrap.rs:169)
```

**What it shows.** Every request-driven write runs the same three phases inside one immediate transaction: replay check, its own checks, then its writes plus the audit record plus the stored response. A failure anywhere rolls back all of it, including a failed audit or response insert. Activation of the first revision is a separate call made after the commit.

**Why it is this way.** E1.8 requires the claim, the first revision, token consumption and the audit record to commit together, and states that activating revision 1 is a separate step straight after the commit, repaired by the next start if it fails (`docs/expectations/step-1.md:50`). The wire rules require a resend to be matched by event ID before any token, freshness or already-bound check (`docs/expectations/step-1.md:153`). Nothing committed comes from an unsigned parameter: the administrator and the config text are read back from the stored challenge (`crates/stratum-store/src/store.rs:665`, `crates/stratum-store/src/store.rs:671`).

**Invariant:** a repeat of a committed claim executes nothing and returns the stored bytes, because the replay check precedes every other check in the same transaction (`crates/stratum-store/src/store.rs:624`).

## NODE-01.11 A redemption in one transaction

```mermaid
flowchart TB
    TX["BEGIN IMMEDIATE<br/>crates/stratum-store/src/membership.rs:523"]
    RE{"event ID seen?<br/>crates/stratum-store/src/membership.rs:524"}
    RP["Replayed, the stored response,<br/>whatever has changed since"]
    AM{"signer already a member,<br/>in any state?<br/>crates/stratum-store/src/membership.rs:528"}
    AL["AlreadyMember, nothing consumed<br/>or stored"]
    IC{"intake closed?<br/>crates/stratum-store/src/membership.rs:531"}
    IV{"invitation exists, names the signer<br/>and is issued at the request time?<br/>crates/stratum-store/src/membership.rs:536"}
    CP{"fewer slot holders than max_tenants?<br/>crates/stratum-store/src/membership.rs:546"}
    RF["refusal, everything rolled back,<br/>the invitation stays issued"]
    WR["invitation redeemed, member reserved<br/>with operation ID and pod URL<br/>crates/stratum-store/src/membership.rs:552"]
    AU["member.reserved audit record<br/>crates/stratum-store/src/membership.rs:576"]
    SR["response stored under the event ID<br/>crates/stratum-store/src/membership.rs:591"]
    CM["COMMIT<br/>crates/stratum-store/src/membership.rs:592"]
    TX --> RE
    RE -- "yes" --> RP
    RE -- "no" --> AM
    AM -- "yes" --> AL
    AM -- "no" --> IC
    IC -- "yes" --> RF
    IC -- "no" --> IV
    IV -- "no" --> RF
    IV -- "yes" --> CP
    CP -- "no" --> RF
    CP -- "yes" --> WR --> AU --> SR --> CM
```

**What it shows.** `redeem` receives a request the controller has already verified, with the admission claim checked, and decides everything else in one immediate transaction (`crates/stratum-store/src/membership.rs:489`). The replay check comes first, so a resent redemption gets its stored answer even after its invitation is used; a second, different redemption by an existing member returns that membership and consumes nothing. Slot holders are members in `reserved`, `provisioned` or `active` (`crates/stratum-store/src/membership.rs:984`).

**Why it is this way.** E2.2 lists the effects of one redemption and requires none after a failure (`docs/expectations/step-2.md:67`); E2.5 fixes the order, stored response before freshness, invitation and capacity (`docs/expectations/step-2.md:70`). The immediate transaction serialises racing redemptions, so the capacity count cannot be overtaken and the loser's invitation stays issued (E2.4, `docs/expectations/step-2.md:69`, `crates/stratum-store/src/membership.rs:508`).

**Drift (contract vs code):** E2.2 lists "records the provisioning operation" among the transaction's effects (`docs/expectations/step-2.md:67`); the store records it as the member row's `operation_id` and stores the response under the event ID only, outside the operation-ID column the administrator's operations use (`crates/stratum-store/src/membership.rs:584`, `crates/stratum-store/src/membership.rs:586`).

**Invariant:** a capacity race yields one membership: the slot count and the insert run inside the same immediate transaction (`crates/stratum-store/src/store.rs:324`, `crates/stratum-store/src/membership.rs:545`).

## NODE-01.12 The member transitions the store allows

```mermaid
stateDiagram-v2
    [*] --> reserved : redeem
    reserved --> provisioned : mark_provisioned or repair_member
    provisioned --> active : confirm_member
    reserved --> cancelled : cancel_member
    provisioned --> provisioned : repair_member
    active --> active : confirm_member or repair_member
    note right of reserved
        holds a slot, refused by the gate
        crates/stratum-store/src/membership.rs:514
    end note
    note right of provisioned
        a repeat after a crash records nothing
        crates/stratum-store/src/membership.rs:630
    end note
    note right of active
        a second confirm is harmless, confirm from
        reserved or cancelled is refused
        crates/stratum-store/src/membership.rs:714
    end note
    note right of cancelled
        holds no slot, never left
        crates/stratum-store/src/membership.rs:762
    end note
```

**What it shows.** The four member states and the only transitions between them (`crates/stratum-store/src/membership.rs:5`). `mark_provisioned` checks the provisioning operation ID, so a late result for one membership cannot land on another (`crates/stratum-store/src/membership.rs:625`), and leaves a member already `provisioned` or `active` alone with no audit record (`crates/stratum-store/src/membership.rs:631`). Cancel and repair are administrator operations with the Step 1 replay check (`crates/stratum-store/src/membership.rs:773`, `crates/stratum-store/src/membership.rs:843`). A provisioning failure is kept as the member's last error and is not audited (`crates/stratum-store/src/membership.rs:646`).

**Why it is this way.** The contract's membership states (`docs/expectations/step-2.md:96`) and E2.7: a controller killed after the pod server created the pod reaches `provisioned` once after restart, with one audit record (`docs/expectations/step-2.md:72`). Not auditing failures keeps a retrying reconciler from growing the log without bound.

**Invariant:** no transition leaves `cancelled`: `mark_provisioned` and `repair_member` refuse a cancelled member (`crates/stratum-store/src/membership.rs:633`, `crates/stratum-store/src/membership.rs:852`).
