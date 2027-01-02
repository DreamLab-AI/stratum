---
id: ND-04
title: Durable state
area: node
governing: [docs/crates/stratum-store.md, docs/design/DDD.md, docs/design/ADR.md]
adrs: [D06]
sources:
  - docs/design/ADR.md
  - crates/stratum-store/src/lib.rs
  - crates/stratum-store/src/db.rs
  - crates/stratum-store/src/schema.rs
  - crates/stratum-store/src/store.rs
  - crates/stratum-store/src/mutation.rs
  - crates/stratum-store/src/audit.rs
  - crates/stratum-store/src/snapshot.rs
  - crates/stratum-store/src/plans.rs
  - crates/stratum-store/src/error.rs
  - crates/stratum-store/src/secret.rs
  - crates/stratum-store/src/lifecycle.rs
  - crates/stratum-store/src/federation.rs
  - crates/stratum-store/src/memory.rs
  - crates/stratum-controller/src/backup.rs
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---
## For developers

This topic maps `stratum-store`, the one SQLite file that holds a node's durable state. It is a synchronous library with no clock, no network, no key material and no signature verification: the controller verifies a signed request and hands the store the verified facts as a `Mutation` (`crates/stratum-store/src/lib.rs:3-8`). Every time is a parameter. The topic covers the table groups, the path a mutation takes from a verified request to a commit, the hash-chained audit log, the schema versions and their migration, the snapshot used by backups, and the file settings that make deleted rows disappear.

It does not cover what the controller does with the store (membership is ND-05, backup is ND-07, federation is FD-02), nor the signer's separate key store. The decision behind the store is D06: a local transactional controller database for memberships, reservations, install revisions, job leases, peer policy state, outbox and audit (`docs/design/ADR.md:30`).

## For the business

Everything a node needs to remember in order to behave consistently after a restart lives in a single file on its disk: who the administrator is, which members exist, which applications are installed, which jobs ran, which messages are waiting to go to other nodes, and a log of what changed. The file never holds a member's private key, a secret's value or a pod's contents. Each change is made all-or-nothing, so a crash leaves the file either before or after a change, never half way. The log of changes is chained so that an edit or a removal in the middle shows up when the log is checked, and a copy of the file can be taken at any moment without stopping the node.

## ND-04.1 Table groups: identity, configuration, replay and audit

```mermaid
erDiagram
    meta {
        text key
        int value
    }
    node_identity {
        int id "always 1"
        text did
    }
    bootstrap_token {
        int id "always 1"
        blob sha256
    }
    challenge {
        blob id
        blob claim_body
        text config_text
    }
    administrator {
        int id "always 1"
        text did
        int revision
    }
    config_revision {
        int revision
        text text
        blob sha256
    }
    config_state {
        int id "always 1"
        int active_revision
    }
    request {
        blob event_id
        text operation_id
        int status
        blob response
    }
    audit {
        int seq
        blob record
        blob prev_hash
        blob hash
    }
    config_revision ||--o| config_state : "active head marker"
    config_revision ||--o| administrator : "bound at revision"
```

**What it shows.** The tables that exist from schema version 1, which is the base the later versions grow from (`crates/stratum-store/src/schema.rs:107-173`). Four of them are single-row by a `CHECK (id = 1)`: `node_identity` (`crates/stratum-store/src/schema.rs:114-118`), `bootstrap_token` (`crates/stratum-store/src/schema.rs:120-124`), `config_state` (`crates/stratum-store/src/schema.rs:135-138`) and `administrator` (`crates/stratum-store/src/schema.rs:140-145`). `config_state.active_revision` and `administrator.revision` are the only foreign keys in the group, both pointing at `config_revision`. `request` is the replay table and `audit` the chain (`crates/stratum-store/src/schema.rs:156-172`).

**Why it is this way.** The single-row constraint on `administrator` makes a second binding impossible at the schema level, not only in code (`crates/stratum-store/src/lib.rs:36`). The head revision and the active revision are separate rows so that applying a configuration and activating it are separate, audited steps (`crates/stratum-store/src/store.rs:871-899`). The bootstrap token and the node DID each have one row, and neither is a secret value: the token is held only as its SHA-256 (`crates/stratum-store/src/schema.rs:122`).

**Invariant:** the `request` table is never pruned, including on restore (`crates/stratum-store/src/lib.rs:29`), and a search of the store crate finds no statement that deletes from `request` or `audit` or updates `audit` (`crates/stratum-store/src/mutation.rs:490-513` is the only writer of `request`).

## ND-04.2 Table groups: members, work, federation and consent

```mermaid
erDiagram
    invitation ||--o| member : "consumed by"
    member ||--o{ installation : "owns"
    application ||--o{ installation : "instance of"
    installation ||--o{ grant_record : "consent"
    installation ||--o{ app_key : "keys"
    member ||--o{ app_key : "owner"
    installation ||--o{ job : "queues"
    job ||--o{ lease : "attempts"
    member ||--o{ lease : "owner"
    member ||--o| workspace_slot : "owner"
    application ||--o| application_egress : "declares"
    installation ||--o| installation_egress : "consented"
    lease ||--o{ egress_usage : "metered"
    member ||--o{ egress_day : "owner"
    installation ||--o{ installation_secret : "named secrets"
    federation_peer ||--o{ federation_outbox : "queued for"
    member ||--o{ memory_grant : "grantor"
    federation_peer ||--o{ memory_grant : "peer"
    federation_inbox {
        text sender
        text recipient
        text rumor_id
    }
    secret_release {
        text lease_id
        text name
    }
```

**What it shows.** Every table added after schema version 1 and the foreign keys that tie them to each other. The edges come from the `REFERENCES` clauses: an invitation to a member (`crates/stratum-store/src/schema.rs:197`), an installation to its application and owner (`crates/stratum-store/src/schema.rs:320-321`), a grant record to its installation (`crates/stratum-store/src/schema.rs:336`), an application key to its installation and owner (`crates/stratum-store/src/schema.rs:348-351`), a job to its installation (`crates/stratum-store/src/schema.rs:377`), a lease to its job, installation and owner (`crates/stratum-store/src/schema.rs:396-398`), a workspace slot to its owner (`crates/stratum-store/src/schema.rs:415`), an outbox row to its peer (`crates/stratum-store/src/schema.rs:443`), a memory grant to its grantor and peer (`crates/stratum-store/src/schema.rs:479-480`), and the egress and secret tables (`crates/stratum-store/src/schema.rs:607-644`). `federation_inbox` has no foreign key: its key is sender, recipient and rumor identifier (`crates/stratum-store/src/schema.rs:457-467`). `secret_release` is keyed by lease and name and is not drawn with an edge because its definition declares none (`crates/stratum-store/src/schema.rs:653`).

**Why it is this way.** Each foreign key makes a removal impossible while something depends on it, and `foreign_keys` is switched on for every read-write connection (`crates/stratum-store/src/schema.rs:748`). A migration checks `pragma_foreign_key_check` before it commits, so a migrated file cannot hold a dangling reference (`crates/stratum-store/src/schema.rs:1082-1088`). The member table is the root of ownership: installations, keys, leases and slots all name a member DID. `federation_inbox` is deduplicated rather than linked, because a message from a peer can arrive before or after the peer's policy row changes (`crates/stratum-store/src/lib.rs:44`).

**Invariant:** the store records the name and state of a secret, never a value, a ciphertext or a signature (`crates/stratum-store/src/secret.rs:5-7`).

**Debt:** the table in the crate documentation is not complete: `installation_secret` and `secret_release` give a Step instead of a schema (`crates/stratum-store/src/lib.rs:20`, `crates/stratum-store/src/lib.rs:21`), and the egress tables of schemas 9 and 10 have no row at all, appearing only in the schema-version prose (`crates/stratum-store/src/lib.rs:50`).

## ND-04.3 A mutation from verified request to commit

```mermaid
sequenceDiagram
    participant C as Controller
    participant S as Store (apply_config)
    participant DB as SQLite file
    C->>S: Mutation from verified request, base revision, text (store.rs:783)
    S->>DB: BEGIN IMMEDIATE (store.rs:351-355)
    S->>DB: replay check by event id, then operation id (mutation.rs:336)
    alt seen event id or matching operation
        DB-->>S: stored response
        S->>DB: COMMIT, nothing executed (store.rs:797)
        S-->>C: Outcome Replayed
    else operation id reused by another request
        S-->>C: OperationConflictError, rollback
    else fresh
        S->>DB: actor is the bound administrator (store.rs:800-803)
        S->>DB: base revision equals head, else Stale (store.rs:805-810)
        S->>DB: INSERT config_revision (store.rs:813)
        S->>DB: append audit record, chain hash (store.rs:826)
        S->>DB: INSERT request row with response (store.rs:840)
        S->>DB: COMMIT (store.rs:841)
        S-->>C: Outcome Fresh with response
    end
```

**What it shows.** The shape every request-driven write takes, using `apply_config` as the worked case. One immediate transaction holds the replay check, the checks of the operation itself, its writes, its audit record and the stored response. The same three steps are documented as the rule for `claim`, `apply_config`, `record_operation` and the membership operations (`crates/stratum-store/src/lib.rs:166-181`).

**Why it is this way.** Taking the write lock with `BEGIN IMMEDIATE` serialises writers from any number of handles or processes, so the second of two racing applies on one base finds its base stale (`crates/stratum-store/src/lib.rs:162-165`). The replay check sits inside the same transaction as the write it guards, so it cannot be skipped or separated from it (`crates/stratum-store/src/mutation.rs:11-15`). A seen operation identifier returns the stored answer only when the signer, the body digest and the action all match, which makes a re-signed retry safe and any other reuse a conflict (`crates/stratum-store/src/mutation.rs:326-335`). A retry is recorded under its own event identifier so the next repeat is answered directly (`crates/stratum-store/src/mutation.rs:344-347`).

**Invariant:** a refused request is not recorded in the replay table, because it changed nothing; any failure inside the transaction, including the audit insert or the response insert, rolls back everything (`crates/stratum-store/src/lib.rs:178-181`).

**Invariant:** an operation identifier is bound to its target, so one identifier cannot be replayed against another invitation, member or slot: the fingerprint is SHA-256 over a domain tag, the target, a NUL and the request digest (`crates/stratum-store/src/mutation.rs:208-219`). The three tags are versioned, so an identifier fingerprinted before a membership generation existed conflicts instead of replaying (`crates/stratum-store/src/mutation.rs:58-73`).

## ND-04.4 The audit hash chain

```mermaid
flowchart LR
    G["seq 0 genesis<br/>actor system, node null, time 0<br/>prev_hash is 32 zero bytes<br/>crates/stratum-store/src/audit.rs:845-849"]
    N["node.did_recorded<br/>the only record that may introduce the node DID<br/>crates/stratum-store/src/audit.rs:854-868"]
    R1["record n<br/>compact JSON with v, seq, time, node, actor, action, detail<br/>crates/stratum-store/src/audit.rs:757-766"]
    R2["record n+1<br/>hash = SHA-256 of domain, prev_hash, record bytes<br/>crates/stratum-store/src/audit.rs:724-729"]
    V["verify walks seq ascending<br/>checks hash, link, encoding version and meaning<br/>crates/stratum-store/src/audit.rs:875-880"]
    CP["external checkpoint seq and tail hash<br/>crates/stratum-store/src/audit.rs:810-830"]
    TR["Truncated when the chain is shorter than the checkpoint<br/>crates/stratum-store/src/audit.rs:821-824"]
    DV["Diverged when the record there has another hash<br/>crates/stratum-store/src/audit.rs:826-828"]
    G --> N --> R1 --> R2
    R2 --> V
    V --> CP
    CP --> TR
    CP --> DV
```

**What it shows.** How the log links. Each record is stored as the exact bytes that were hashed, and its hash is `SHA-256("stratum.audit.v1" ‖ prev_hash ‖ record_bytes)` (`crates/stratum-store/src/audit.rs:21`, `crates/stratum-store/src/audit.rs:723-730`). `append` reads the tail, takes the next sequence number and the tail hash, writes the record and returns a checkpoint, all on the caller's connection so the caller's commit decides whether it stands (`crates/stratum-store/src/audit.rs:734-773`). Verification goes beyond the hash: sequence 0 must be genesis and no later record may be, every action name must be well formed, and the node DID may enter the chain only through one `node.did_recorded` record whose detail is exactly that DID (`crates/stratum-store/src/audit.rs:832-871`).

**Why it is this way.** The documentation says plainly what the chain cannot do: it detects an edited, removed, inserted or reordered record anywhere except at the very end, because deleting the last records leaves a valid shorter chain, and only a checkpoint kept outside the file detects that (`crates/stratum-store/src/store.rs:1045-1052`). `verify_audit_against` is that check (`crates/stratum-store/src/store.rs:1069-1071`). The encoding version is part of every record and is compared on decode, so a record written under another encoding fails verification rather than being read loosely (`crates/stratum-store/src/audit.rs:711-712`).

**Invariant:** the audit table has no update or delete path in the store crate; the only writer of `audit` is `append` (`crates/stratum-store/src/audit.rs:768-771`).

**Open:** the chain's head is only as trustworthy as the checkpoint someone keeps elsewhere, and this topic's sources do not show who keeps one outside the file or how often; the backup manifest is the likely holder, which ND-07 maps.

## ND-04.5 Schema versions and migration

```mermaid
stateDiagram-v2
    [*] --> Fresh: no file or an empty one
    Fresh --> Current: schema 1, genesis, then every migration in one transaction (schema.rs:935-969)
    Step1 --> Current: migrations 1 to 11 and a store.migrated record (schema.rs:970-982)
    Step5 --> Current: migrations 5 to 11 and a store.migrated record (schema.rs:1016-1024)
    Step10 --> Current: migration 10 to 11 and a store.migrated record (schema.rs:1051-1054)
    Current --> Current: nothing to do (schema.rs:1055)
    Fresh --> Refused: not a Stratum file (schema.rs:1241-1248)
    Current --> Refused: newer schema or other audit encoding (schema.rs:1273-1280)
    Refused --> [*]: file unchanged
    Current --> [*]: foreign key check, then commit (schema.rs:1057-1058)
```

**What it shows.** What `Store::open` does with a file. The probe classifies it as fresh, as one of eleven older versions, or as current (`crates/stratum-store/src/schema.rs:690-736`); the migration then runs inside one `BEGIN IMMEDIATE` transaction (`crates/stratum-store/src/schema.rs:930-933`). Only the Step 1, Step 5 and Step 10 arms are drawn; the arms between them are the same pattern, each a run of the later migrations followed by `record_migration` (`crates/stratum-store/src/schema.rs:983-1054`). A fresh file takes the same path as a migrated Step 1 file, so both end with the same schema, and a fresh file gets no `store.migrated` record because nothing existed to migrate (`crates/stratum-store/src/schema.rs:82-89`). The current version is 12 (`crates/stratum-store/src/schema.rs`, `DB_SCHEMA_VERSION`).

**Why it is this way.** There is no downgrade: a binary that knows version 11 refuses a version 12 file without changing it, and the way back is a restore of an older backup, which the new binary migrates on open (`crates/stratum-store/src/schema.rs:44-50`). Refusing before anything is written includes the journal-mode switch, which would otherwise rewrite the file header (`crates/stratum-store/src/schema.rs:750-753`). Every migration is recorded as one `store.migrated` audit record naming the version it came from and the version it reached, so the chain shows when a file was upgraded (`crates/stratum-store/src/schema.rs:1063-1078`). A read-only open reads a version 1 or 2 file as it is, without migrating it (`crates/stratum-store/src/lib.rs:73-75`).

**Invariant:** the migration, its audit record and the foreign key check all sit in the one transaction that commits, so a failure leaves the file at its old version (`crates/stratum-store/src/schema.rs:1057-1058`).

**Debt:** `initialise` repeats the whole tail of migrations in each of eleven match arms, held in place by an `expect` on `too_many_lines` that says one arm per schema version is intended (`crates/stratum-store/src/schema.rs:926-929`); adding schema 12 means touching every arm.

## ND-04.6 Snapshot and backup read

```mermaid
sequenceDiagram
    participant B as Backup caller
    participant S as Store (snapshot_into)
    participant ST as Staging file (hidden name, same directory)
    participant D as Destination
    B->>S: snapshot_into(dest) (store.rs:1125)
    S->>S: refuse a read-only handle (store.rs:1126-1128)
    S->>D: refuse an existing destination or any sidecar (snapshot.rs:33-38)
    S->>ST: create private staging file, check directory owner (snapshot.rs:39-40)
    S->>ST: VACUUM INTO (snapshot.rs:254)
    S->>ST: switch to rollback journal, check the mode (snapshot.rs:263-268)
    S->>ST: PRAGMA quick_check must say ok (snapshot.rs:269-274)
    S->>ST: fsync through the held handle (snapshot.rs:201)
    ST->>D: hard link, never replaces (snapshot.rs:205-211)
    S->>ST: remove staging name, fsync directory (snapshot.rs:223-227)
    S-->>B: Ok, destination now complete
```

**What it shows.** The way a consistent copy is taken while the node keeps running. `VACUUM INTO` writes a self-contained copy from the live connection; the copy is switched to rollback-journal mode so it is a single file, checked, synced and then published with a hard link, which cannot replace an existing file (`crates/stratum-store/src/snapshot.rs:1-9`). On any failure only the staging files this call created are removed, and a replaced staging file is left alone (`crates/stratum-store/src/snapshot.rs:231-247`).

**Why it is this way.** The destination name is used by a restore, so nothing may appear there until the copy is whole. The hard link gives that: either the complete file is at the name or nothing is. A crash can leave a hidden temporary file in the directory, never a partial file at the destination (`crates/stratum-store/src/store.rs:1104-1106`). The destination directory must give group and others no access and be owned by the process's user or root, and `file:` URIs, `:memory:` and NUL bytes are refused outright because the bundled SQLite would read them as something other than a path (`crates/stratum-store/src/snapshot.rs:51-59`).

**Invariant:** `snapshot_into` on a read-only handle returns `ReadOnlyStore` before it creates anything (`crates/stratum-store/src/store.rs:1126-1128`).

The snapshot is a plaintext SQLite file while it exists; the backup encrypts it afterwards, which ND-07.1 records as debt (`crates/stratum-controller/src/backup.rs:119`).

## ND-04.7 Secure delete and file settings

```mermaid
flowchart TB
    subgraph OPEN["Opening the read-write connection"]
        P["create_new with mode 0600, refuse anything but a private regular file<br/>crates/stratum-store/src/schema.rs:814-844"]
        SC["sidecars -wal, -shm, -journal checked the same way<br/>crates/stratum-store/src/schema.rs:837-842"]
        FL["NOFOLLOW, busy timeout 10 seconds, foreign keys on<br/>crates/stratum-store/src/schema.rs:742-749"]
        PR["probe before any write<br/>crates/stratum-store/src/schema.rs:750-752"]
        W["journal_mode WAL, synchronous FULL<br/>crates/stratum-store/src/schema.rs:753-755"]
        SD["secure_delete on<br/>crates/stratum-store/src/schema.rs:756-761"]
    end
    subgraph WHY["Why secure_delete matters"]
        PL["asking node holds a peer's memory answers in plaintext<br/>crates/stratum-store/src/lib.rs:10-12"]
        PR2["prune removes old answers in batches<br/>crates/stratum-store/src/memory.rs:1144-1165"]
        LIM["page images may survive in the write-ahead log until checkpoint and reuse<br/>crates/stratum-store/src/lib.rs:12-14"]
    end
    P --> SC --> FL --> PR --> W --> SD
    SD --> PL
    PL --> PR2
    PR2 --> LIM
```

**What it shows.** What is set before the store accepts a write. The file is created exclusively with mode `0600`; an existing file or sidecar that is not a regular file, or that grants any group or other bit, refuses the open (`crates/stratum-store/src/schema.rs:864-873`). The connection is opened with `NOFOLLOW`, waits at most ten seconds for a lock (`crates/stratum-store/src/schema.rs:105`), enforces foreign keys, and only then switches to write-ahead logging, with `synchronous` set to `FULL` and `secure_delete` on (`crates/stratum-store/src/schema.rs:740-763`). The test that proves it reads the pragma back: the store sets it, SQLite's default is off (`crates/stratum-store/src/store.rs:1252-1255`).

**Why it is this way.** The asking node holds a peer's memory answers in plaintext until they are read or pruned, so a deleted row must be overwritten in the file and not left in a free page (`crates/stratum-store/src/lib.rs:10-12`). The same discipline applies to federation rows, which are pruned in batches once final (`crates/stratum-store/src/federation.rs:998-1020`), while a queued outbox row is never pruned (`crates/stratum-store/src/federation.rs:1474`).

**Debt:** `secure_delete` overwrites the main file but the crate documentation itself says a page image written before the delete may survive in the write-ahead log until it is checkpointed and reused (`crates/stratum-store/src/lib.rs:12-14`). The node therefore does not promise that a pruned answer is unrecoverable from disk, only that it is not left in a free page.

**Drift:** D06 lists sessions (`authority_rev`) among what the SQLite database holds (`docs/design/ADR.md:30`), and the store crate holds no `authority_rev` and no session table in its schema (`crates/stratum-store/src/schema.rs:107-173`).

**Open:** the index plans are pinned by tests that assert the scheduler's queries read only the pending-job and current-lease indexes (`crates/stratum-store/src/plans.rs:81-93`); no equivalent test covers the other tables' read paths.
