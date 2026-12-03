---
id: FLOW-02
title: Backup and restore end to end
area: flows
governing: [docs/expectations/step-1.md, docs/design/ADR.md]
adrs: [D06, D08, D12, D13, D14]
sources:
  - crates/stratum-controller/src/api/admin.rs
  - crates/stratum-controller/src/backup.rs
  - crates/stratum-controller/src/boot.rs
  - crates/stratum-controller/src/fsutil.rs
  - crates/stratum-controller/src/restore.rs
  - crates/stratum-controller/src/main.rs
  - crates/stratum-controller/src/api/public.rs
  - crates/stratum-store/src/store.rs
  - crates/stratum-store/src/snapshot.rs
  - crates/stratum-signer/src/signer.rs
  - crates/stratum-signer/src/backup.rs
  - crates/stratum-node-config/src/schema.rs
  - crates/stratum-node-cli/src/session.rs
  - docs/expectations/step-1.md
  - docs/design/ADR.md
verified_commit: d93cefc7c7cf8264b0d3ad6f0f49bdf1e9eee134
---
## For developers

A Step 1 backup is one directory holding exactly four files: a `VACUUM INTO` snapshot of the store, the head configuration text, the node key encrypted to post-quantum `age` recipients, and a manifest signed by the node key (`crates/stratum-controller/src/backup.rs:43`). Because the configuration and the administrator binding live in the store, the snapshot is the whole state boundary (`docs/expectations/step-1.md:36`). Restore is offline, run by `stratumd` against an empty destination, and `verify-restore` is a separate offline proof that the restored key signs for the DID the operator names and that the restored audit chain extends the backup's checkpoint.

This topic follows one backup from the signed request to the renamed directory (`crates/stratum-controller/src/api/admin.rs:176`), the client's checks on what comes back (`crates/stratum-node-cli/src/session.rs:419`), then restore (`crates/stratum-controller/src/restore.rs:344`), verify-restore (`crates/stratum-controller/src/restore.rs:603`), the `restored` readiness flag, and the start-up clean-up of interrupted backups. The contract rows are E1.15 and E1.16 (`docs/expectations/step-1.md:57`, `docs/expectations/step-1.md:58`); ADR D08 owns the operational decision and D14 the post-quantum recipient rule (`docs/design/ADR.md:14`, `docs/design/ADR.md:46`).

Not covered: the store's snapshot publication internals beyond the boundary used here (NODE-01), keystore custody (NODE-02), and the container run book for restore (DEP-01).

## For the business

The operator can take a backup on demand with one command, but only after naming at least one post-quantum encryption key; with none, the node refuses and says so, and asking again changes nothing. The node's own identity key never leaves the node unencrypted. Every backup is signed by the node, so a backup that has been tampered with, swapped, or taken from another node is refused at restore.

Restoring is a deliberate offline act into an empty directory. The operator must name the node they expect; a backup is never trusted to say whose it is. After restoring, a second command proves the restored key really is that node's and that no history was cut off. Two costs are known: while a backup runs the node pauses every other request, and a crash at exactly the wrong moment can leave a complete backup that the node has no record of making.

## FLOW-02.1 The backup route, in the order it decides

```mermaid
flowchart TB
    IN["POST backup, signed<br/>crates/stratum-controller/src/api/admin.rs:176"]
    A1{"signature valid and signer<br/>is the administrator?<br/>crates/stratum-controller/src/api/admin.rs:179"}
    A2{"event ID already stored?<br/>crates/stratum-controller/src/api/admin.rs:180"}
    A3{"body names this node?<br/>crates/stratum-controller/src/api/admin.rs:184"}
    A4{"running config has<br/>an age recipient?<br/>crates/stratum-controller/src/api/admin.rs:189"}
    RF["record backup.refused once as the<br/>operation's stored result, build nothing<br/>crates/stratum-controller/src/api/admin.rs:193"]
    BLD["build and publish the directory<br/>crates/stratum-controller/src/api/admin.rs:207"]
    REC["record backup.created against<br/>the operation ID<br/>crates/stratum-controller/src/api/admin.rs:226"]
    Q{"store outcome<br/>crates/stratum-controller/src/api/admin.rs:229"}
    OK["200 directory, manifest, checkpoint"]
    SUR["retry or conflict: remove the<br/>directory just built<br/>crates/stratum-controller/src/api/admin.rs:235"]
    E401["401 or 403"]
    ST["stored response"]
    E403["403 another node"]
    IN --> A1
    A1 -- "no" --> E401
    A1 -- "yes" --> A2
    A2 -- "yes" --> ST
    A2 -- "no" --> A3
    A3 -- "no" --> E403
    A3 -- "yes" --> A4
    A4 -- "no" --> RF
    A4 -- "yes" --> BLD --> REC --> Q
    Q -- "Fresh" --> OK
    Q -- "Replayed or conflict" --> SUR
```

**What it shows.** Authentication and the replay lookup come first; a missing recipient is recorded as the operation's stored result, so a retry returns the same refusal and grows nothing. A backup that will be built is built before the store admits its operation ID.

**Why it is this way.** E1.15 requires the refusal to be recorded once (`docs/expectations/step-1.md:57`), made a recorded operation rather than a bare audit append by a contract change (`docs/expectations/step-1.md:101`). The recipient list is read from the running configuration, and the field is `live` class so an applied recipient takes effect at once (`crates/stratum-node-config/src/schema.rs:487`).

**Debt:** the backup directory is built and published before `record_operation` decides replay or conflict (`crates/stratum-controller/src/api/admin.rs:207`, `crates/stratum-controller/src/api/admin.rs:226`); a retry under a fresh signature wastes a full build, and a crash between publishing and recording leaves one complete, valid but unrecorded backup directory. The handler's own documentation names this as accepted (`crates/stratum-controller/src/api/admin.rs:164`); it is the store-wide limit that external effects are not atomic with the replay record.

**Open:** the whole controller core is locked for the duration of the build (`crates/stratum-controller/src/api/admin.rs:177`), which is the only "write pause" the code has, and it covers the snapshot, the `age` encryption and the hashing of the snapshot file; nothing bounds or documents how long that pause can be on a large store. Is an unbounded pause acceptable for Step 1?

## FLOW-02.2 Building the directory

```mermaid
sequenceDiagram
    autonumber
    participant BK as backup create<br/>crates/stratum-controller/src/backup.rs:194
    participant SN as snapshot write<br/>crates/stratum-store/src/snapshot.rs:31
    participant SG as NodeSigner<br/>crates/stratum-signer/src/signer.rs:183
    participant FS as backup directory<br/>crates/stratum-controller/src/backup.rs:202
    BK->>FS: create staging, dot-staging-backup-time-8hex (crates/stratum-controller/src/backup.rs:208)
    BK->>SN: VACUUM INTO staging stratum.db (crates/stratum-controller/src/backup.rs:214)
    SN->>SN: fill and switch to rollback journal (crates/stratum-store/src/snapshot.rs:254)
    BK->>BK: read node, head, head text, verified audit tail from the snapshot (crates/stratum-controller/src/backup.rs:166)
    BK->>FS: write stratum.toml from the snapshot's head text (crates/stratum-controller/src/backup.rs:225)
    BK->>SG: export the keystore encrypted to the recipients (crates/stratum-controller/src/backup.rs:229)
    SG-->>BK: one age file, one ML-KEM stanza per recipient (crates/stratum-signer/src/backup.rs:151)
    BK->>BK: hash and size the three data files (crates/stratum-controller/src/backup.rs:236)
    BK->>SG: sign the manifest JSON (crates/stratum-controller/src/backup.rs:255)
    SG-->>BK: kind 30078 event, d tag stratum backup-manifest v1 (crates/stratum-signer/src/signer.rs:141)
    BK->>FS: write manifest.json, sync staging (crates/stratum-controller/src/backup.rs:260)
    BK->>FS: rename staging to backup-time-8hex, then sync the directory (crates/stratum-controller/src/backup.rs:264)
```

**What it shows.** Every file is written inside a staging directory guarded for removal on any error, and one rename publishes the finished backup. The manifest's facts (node, head revision, audit checkpoint) are read back from the snapshot, not from the live store.

**Why it is this way.** The contract wants the audit tail hash "taken from the snapshot itself" and no partial directory after an interrupted run (`docs/expectations/step-1.md:57`). The keystore is exported through the signer, never by copying files, so a crash-left key temporary never enters a backup (`docs/expectations/step-1.md:99`).

**Invariant:** the manifest checkpoint is the snapshot's own verified audit tail (`crates/stratum-controller/src/backup.rs:180`, `crates/stratum-controller/src/backup.rs:250`), so the signed manifest commits to exactly the history inside the snapshot.

**Invariant:** the configuration crate and the signer refuse recipient lists at the same size, enforced at compile time (`crates/stratum-controller/src/backup.rs:14`); the signer refuses more than 32 (`crates/stratum-signer/src/backup.rs:145`).

**Invariant:** only post-quantum hybrid recipients can be encrypted to: the recipient type wraps `age::pq::Recipient` and nothing else (`crates/stratum-signer/src/backup.rs:59`), as ADR D14 requires (`docs/design/ADR.md:46`).

## FLOW-02.3 What the operator's client checks in the response

```mermaid
flowchart TB
    IN["stratum backup<br/>crates/stratum-node-cli/src/session.rs:419"]
    P{"readyz node equals<br/>the pin, if given?<br/>crates/stratum-node-cli/src/session.rs:428"}
    S["sign and POST node and operation ID<br/>crates/stratum-node-cli/src/session.rs:437"]
    E{"manifest is a validly<br/>signed event?<br/>crates/stratum-node-cli/src/session.rs:438"}
    A{"author is the node DID?<br/>crates/stratum-node-cli/src/session.rs:441"}
    K{"kind is 30078?<br/>crates/stratum-node-cli/src/session.rs:448"}
    F{"content is stratum-backup<br/>format version 1?<br/>crates/stratum-node-cli/src/session.rs:722"}
    N{"manifest names this node?<br/>crates/stratum-node-cli/src/session.rs:736"}
    C{"signed checkpoint equals<br/>the response checkpoint?<br/>crates/stratum-node-cli/src/session.rs:742"}
    L{"lists exactly the three files<br/>in order?<br/>crates/stratum-node-cli/src/session.rs:748"}
    R["refused"]
    OK["print directory, checkpoint,<br/>revision, manifest event<br/>crates/stratum-node-cli/src/session.rs:469"]
    IN --> P
    P -- "no" --> R
    P -- "yes" --> S --> E
    E -- "no" --> R
    E -- "yes" --> A
    A -- "no" --> R
    A -- "yes" --> K
    K -- "no" --> R
    K -- "yes" --> F
    F -- "no" --> R
    F -- "yes" --> N
    N -- "no" --> R
    N -- "yes" --> C
    C -- "no" --> R
    C -- "yes" --> L
    L -- "no" --> R
    L -- "yes" --> OK
```

**What it shows.** The client prints nothing until the manifest is shown to be the node's signed statement and the printed checkpoint is the signed one. The directory path it prints is the only unsigned fact (`crates/stratum-node-cli/src/session.rs:409`).

**Why it is this way.** The checkpoint the operator keeps is what protects the audit prefix against someone who can rewrite the whole database (`docs/expectations/step-1.md:35`). The equality check between the signed and the reported checkpoint was added after the round-3 review.

**Debt:** the client checks author, kind and content but not the manifest's `d` tag (`crates/stratum-node-cli/src/session.rs:441`, `crates/stratum-node-cli/src/session.rs:448`), whereas restore requires exactly `["d", stratum/backup-manifest/v1]` (`crates/stratum-signer/src/signer.rs:236`); a node-signed kind-30078 event of another purpose is refused only because its content does not parse as a manifest (`crates/stratum-node-cli/src/session.rs:722`).

**Invariant:** a retry with the same explicit operation ID after the outcome changed is a conflict, not a replay: a stored operation matches only on the same signer, request digest and action (`docs/expectations/step-1.md:120`), so the client mints a fresh ID unless the operator passes one (`crates/stratum-node-cli/src/session.rs:424`).

## FLOW-02.4 What restore refuses

```mermaid
flowchart TB
    S["stratumd restore<br/>crates/stratum-controller/src/restore.rs:344"]
    D{"destination absent or empty,<br/>parent exists?<br/>crates/stratum-controller/src/restore.rs:232"}
    I{"identity file 0600, regular,<br/>a PQ age identity?<br/>crates/stratum-controller/src/restore.rs:210"}
    L{"backup is a directory of exactly<br/>the four regular files?<br/>crates/stratum-controller/src/restore.rs:257"}
    CP{"each copied into staging without<br/>following links, size-bounded?<br/>crates/stratum-controller/src/restore.rs:370"}
    MS{"manifest signed by the expected DID,<br/>purpose tag, format, node?<br/>crates/stratum-controller/src/restore.rs:299"}
    MF{"manifest lists the three files once,<br/>sizes and hashes match the copies?<br/>crates/stratum-controller/src/restore.rs:391"}
    KD{"key decrypts and is the expected DID?<br/>crates/stratum-controller/src/restore.rs:416"}
    SC{"snapshot node, audit tail equals checkpoint,<br/>head equals revision, toml equals head text?<br/>crates/stratum-controller/src/restore.rs:484"}
    OK["install, see FLOW-02.5"]
    R["refused, exit 1, destination untouched,<br/>staging removed<br/>crates/stratum-controller/src/main.rs:214"]
    S --> D
    D -- "no" --> R
    D -- "yes" --> I
    I -- "no" --> R
    I -- "yes" --> L
    L -- "no" --> R
    L -- "yes" --> CP
    CP -- "no" --> R
    CP -- "yes" --> MS
    MS -- "no" --> R
    MS -- "yes" --> MF
    MF -- "no" --> R
    MF -- "yes" --> KD
    KD -- "no" --> R
    KD -- "yes" --> SC
    SC -- "no" --> R
    SC -- "yes" --> OK
```

**What it shows.** Every check runs on copies inside a private staging directory next to the destination, so the source can change during the copy without bypassing the hash check. The expected node DID comes from the operator's command line and is compared with the manifest signer, the manifest content, the decrypted key and the snapshot.

**Why it is this way.** E1.16 lists the rejections and requires the destination untouched on failure (`docs/expectations/step-1.md:58`); the contract fixes that a DID read only from the backup proves nothing (`docs/expectations/step-1.md:36`). A restored snapshot's tail must equal the manifest checkpoint because the backup is exactly that state (`docs/expectations/step-1.md:117`).

**Invariant:** a symbolic link or a FIFO swapped into the backup cannot redirect or stall the copy: the source is opened with `O_NOFOLLOW` and `O_NONBLOCK` and checked on the descriptor (`crates/stratum-controller/src/fsutil.rs:164`, `crates/stratum-controller/src/fsutil.rs:175`).

**Invariant:** the encrypted key is bounded before `age` parses it, by length and by header stanza count (`crates/stratum-signer/src/backup.rs:188`).

## FLOW-02.5 Installing the restored state

```mermaid
sequenceDiagram
    autonumber
    participant RS as restore<br/>crates/stratum-controller/src/restore.rs:344
    participant KY as StagedKey install_into<br/>crates/stratum-signer/src/backup.rs:279
    participant SS as finish_staged_store<br/>crates/stratum-controller/src/restore.rs:523
    participant IN as install<br/>crates/stratum-controller/src/restore.rs:469
    participant MN as stratumd main<br/>crates/stratum-controller/src/main.rs:188
    RS->>RS: move the snapshot into staging state as stratum.db (crates/stratum-controller/src/restore.rs:429)
    RS->>KY: write the key exclusively, mode 0600 (crates/stratum-controller/src/restore.rs:434)
    RS->>SS: open the staged store (crates/stratum-controller/src/restore.rs:435)
    SS->>SS: delete every challenge, audit the count (crates/stratum-store/src/store.rs:549)
    SS->>SS: append node.restored with manifest event and checkpoint (crates/stratum-controller/src/restore.rs:541)
    RS->>RS: project stratum.toml, sync state, staging and parent (crates/stratum-controller/src/restore.rs:436)
    RS->>IN: rename staged state onto the destination, the commit point (crates/stratum-controller/src/restore.rs:446)
    IN->>IN: sync the parent directory (crates/stratum-controller/src/restore.rs:476)
    IN-->>RS: Durable, or Unconfirmed if that sync failed (crates/stratum-controller/src/restore.rs:478)
    RS-->>MN: report, or InstalledUnconfirmed (crates/stratum-controller/src/restore.rs:448)
    MN->>MN: exit 0, or exit 3 installed durability not confirmed (crates/stratum-controller/src/main.rs:212)
```

**What it shows.** The staged state is completed (key installed, challenges expired, restore record appended, projection written) before a single rename installs it. Only a failure of the sync after that rename produces the one exception to "destination untouched": exit status 3.

**Why it is this way.** E1.16 requires challenges expired and the replay table kept (`docs/expectations/step-1.md:58`); expiring outstanding challenges closes any bootstrap state carried in the snapshot, and keeping the replay table means a request recorded before the backup still returns its stored response and executes nothing (`crates/stratum-store/src/store.rs:536`). The round-3 review (A21) found the post-rename sync failure was reported as a refusal although the destination had changed; it is now its own outcome (`crates/stratum-controller/src/restore.rs:176`).

**Invariant:** the replay table survives restore: only the challenge table is cleared (`crates/stratum-store/src/store.rs:549`).

**Invariant:** the restored keystore can never replace an existing key: installation is exclusive and reports `AlreadyExists` (`crates/stratum-signer/src/backup.rs:283`).

## FLOW-02.6 verify-restore

```mermaid
sequenceDiagram
    autonumber
    participant OP as operator
    participant VR as verify_restore<br/>crates/stratum-controller/src/restore.rs:603
    participant SG as NodeSigner<br/>crates/stratum-signer/src/signer.rs:157
    participant ST as Store<br/>crates/stratum-store/src/store.rs:1018
    OP->>VR: state dir, expected node DID, backup directory (crates/stratum-controller/src/main.rs:221)
    VR->>SG: load the keystore, refusing any other DID (crates/stratum-controller/src/restore.rs:610)
    VR->>SG: sign a fresh 32-byte challenge (crates/stratum-controller/src/restore.rs:613)
    SG-->>VR: kind 30078 event with the restore-proof d tag (crates/stratum-signer/src/signer.rs:164)
    VR->>VR: reparse and verify the proof for the expected DID (crates/stratum-controller/src/restore.rs:618)
    VR->>VR: read and verify the backup manifest, take its checkpoint (crates/stratum-controller/src/restore.rs:630)
    VR->>ST: store must record the expected node (crates/stratum-controller/src/restore.rs:638)
    VR->>ST: audit chain must extend the checkpoint (crates/stratum-controller/src/restore.rs:642)
    VR-->>OP: verified, backup checkpoint, current checkpoint (crates/stratum-controller/src/main.rs:228)
```

**What it shows.** The restored key answers a random challenge under a purpose tag no manifest can carry, and the restored chain is checked to extend, not equal, the manifest checkpoint.

**Why it is this way.** E1.16 asks for a fresh domain-separated challenge and an extends check, because restore itself appends records and equality would fail every valid restore (`docs/expectations/step-1.md:58`, `docs/expectations/step-1.md:100`). Distinct `d` tags for manifests and proofs mean neither can be passed off as the other (`crates/stratum-signer/src/signer.rs:16`, `crates/stratum-signer/src/signer.rs:19`).

**Invariant:** the proof is made and checked in one process, so it shows that the keystore on disk holds the expected key, not that any remote party holds it (`crates/stratum-controller/src/restore.rs:613`, `crates/stratum-controller/src/restore.rs:618`).

**Open:** nothing in `stratumd serve` requires that `verify-restore` has passed before a restored state directory is served (`crates/stratum-controller/src/boot.rs:133`); ADR D08 makes passing it the condition for re-enabling federation egress (`docs/design/ADR.md:14`), which Step 1 does not have. Is running it before serving an operator duty only?

## FLOW-02.7 The `restored` readiness flag

```mermaid
stateDiagram-v2
    [*] --> NotRestored: fresh volume
    NotRestored --> Restored: restore appends node.restored
    Restored --> Restored: restart recomputes from the audit log
    Restored --> NotRestored: a configuration apply commits
    NotRestored --> NotRestored: restart recomputes from the audit log
    note right of Restored
        derived at boot, crates/stratum-controller/src/boot.rs:317
        reported, crates/stratum-controller/src/api/public.rs:59
        cleared on apply, crates/stratum-controller/src/api/admin.rs:117
    end note
```

**What it shows.** `/readyz` says `restored: true` from a restore until the next applied configuration. The value is recomputed at every start from the audit log, by comparing the last `node.restored` record with the last `config.applied` record.

**Why it is this way.** ADR D08 needs a restored node to say so, and deriving the flag from the audit log needs no new stored state (`docs/expectations/step-1.md:115`, `docs/expectations/step-1.md:146`).

**Invariant:** the flag survives restarts because it is computed from records in the hash-chained log, not held in memory (`crates/stratum-controller/src/boot.rs:176`).

## FLOW-02.8 Start-up clean-up of interrupted backups

```mermaid
flowchart TB
    B["boot, after the store and key<br/>crates/stratum-controller/src/boot.rs:189"]
    O{"backup dir owned by this user<br/>and not group or other writable?<br/>crates/stratum-controller/src/boot.rs:282"}
    W["warn, remove nothing<br/>crates/stratum-controller/src/boot.rs:283"]
    E["each entry<br/>crates/stratum-controller/src/boot.rs:291"]
    N{"name is exactly dot-staging-backup-<br/>digits-8 hex?<br/>crates/stratum-controller/src/boot.rs:247"}
    K["skip"]
    D{"a directory, not a link,<br/>owned by this user?<br/>crates/stratum-controller/src/boot.rs:298"}
    RM["remove it<br/>crates/stratum-controller/src/boot.rs:304"]
    B --> O
    O -- "no" --> W
    O -- "yes" --> E --> N
    N -- "no" --> K
    N -- "yes" --> D
    D -- "no" --> K
    D -- "yes" --> RM
```

**What it shows.** At start the controller deletes only directories whose names match the exact staging pattern a backup creates, that it owns, inside a backup directory nobody else can write.

**Why it is this way.** The round-3 review (A22) found boot deleted every `.staging-` entry, including unrelated ones and, in a shared writable directory, an operator backup renamed by another user (`crates/stratum-controller/src/boot.rs:265`). The fix narrowed the match; the suggested lock between backup and clean-up was not added.

**Open:** there is still no lock between a running backup's staging directory (`crates/stratum-controller/src/backup.rs:208`) and the start-up clean-up (`crates/stratum-controller/src/boot.rs:271`); a second controller started on the same state while the first is mid-backup would delete the live staging directory and the first backup would fail. Is a second controller on one state directory a case Step 1 must survive, given E1.11 already tests concurrent starts?

**Drift (ADR D08 vs contract):** ADR D08 describes the backup as `stratum backup` with a brief write pause, the pod volume, public bindings and a `backup-manifest.json`, restored by `stratum restore` and checked by `stratum verify-restore` (`docs/design/ADR.md:14`); the contract and code have a `manifest.json` in a four-file directory (`docs/expectations/step-1.md:155`, `crates/stratum-controller/src/backup.rs:40`) and moved restore and verify-restore into `stratumd` (`docs/expectations/step-1.md:98`, `crates/stratum-controller/src/main.rs:60`).
