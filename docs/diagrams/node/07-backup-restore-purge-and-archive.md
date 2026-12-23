---
id: ND-07
title: Backup, restore, purge and archive
area: node
governing: [docs/design/ADR.md, docs/design/PRD.md]
adrs: [D08, D14]
sources:
  - crates/stratum-controller/src/backup.rs
  - crates/stratum-controller/src/backups.rs
  - crates/stratum-controller/src/restore.rs
  - crates/stratum-controller/src/purge.rs
  - crates/stratum-controller/src/archive.rs
  - crates/stratum-controller/src/podarchive.rs
  - crates/stratum-controller/src/poddata.rs
  - crates/stratum-controller/src/keysync.rs
  - crates/stratum-node-core/src/backups.rs
  - crates/stratum-signer/src/backup.rs
  - crates/stratum-signer/src/archive.rs
  - crates/stratum-signer/src/export.rs
  - deploy/stratum-memory-backup.sh
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---

## For developers

A backup is a directory the controller builds in a staging name and renames into place, holding an `age`-encrypted copy of the store snapshot and configuration, the signer's encrypted key export, an encrypted pod archive on a node with pods, and a signed manifest that names every file by hash and size. The format version written today is 3; restore still reads versions 1 and 2 (`crates/stratum-controller/src/backup.rs:85`). The signer produces the key export and signs the manifest, so the controller never holds node-key bytes (the signer is ND-06). Encryption is to post-quantum `age` recipients only, up to 32 of them (`crates/stratum-signer/src/backup.rs:26`).

Restore is offline and writes nothing to the destination until everything has been checked in a staging directory. Purge deletes one removed member's pod data, descriptor-relative and resumable. The administrator's archive is a separate, two-file artefact for one suspended member. Memory databases are not part of the node backup directory: a separate script dumps them next to it (`deploy/stratum-memory-backup.sh:5`). The durable-state side, the audit chain and the snapshot, belongs to ND-04, which is held; this topic cites it only through the controller's own files.

## For the business

A backup is a sealed folder: nobody without the backup identity can read the member data inside it, and the node checks its own signature on the folder's contents list before a restore will start. A restore refuses a backup that does not belong to the node it is meant for, that has been altered, or whose key list disagrees with the member list. Restoring never half-installs; either the restored node appears whole or the old state is left as it was.

Removing a member does not delete their data at once. Their data is deleted only by a separate, deliberate step that runs with the node stopped, after a waiting period, and only once an archive exists or the administrator has waived it. Backups and archives keep their own copies, so deleting the live data does not reach into them.

## ND-07.1 Backup sequence

```mermaid
sequenceDiagram
    participant CT as create<br/>stratum-controller/src/backup.rs:415
    participant SN as snapshot<br/>stratum-controller/src/backup.rs:291
    participant SG as signer bridge<br/>signer_client.rs
    participant FS as backup directory
    CT->>CT: signer reconciled with the store, else refuse (stratum-controller/src/backup.rs:423)
    CT->>FS: staging directory, hidden prefix (stratum-controller/src/backup.rs:442)
    CT->>SN: plaintext snapshot beside the live database (stratum-controller/src/backup.rs:442)
    SN-->>CT: node, head revision, config text, audit checkpoint, live keys (stratum-controller/src/backup.rs:291)
    Note over CT: snapshot node must equal the signer node,<br/>stratum-controller/src/backup.rs:450
    CT->>FS: seal snapshot to backup recipients (stratum-controller/src/backup.rs:456)
    CT->>FS: seal configuration (stratum-controller/src/backup.rs:465)
    CT->>SG: export the keystore (stratum-controller/src/backup.rs:472)
    Note over CT: exported keys must match the snapshot's<br/>undestroyed keys, else refuse, stratum-controller/src/backup.rs:481
    CT->>FS: pod archive on a node with pods (stratum-controller/src/backup.rs:490)
    CT->>SG: sign manifest (stratum-controller/src/backup.rs:530)
    CT->>CT: gate must still be quiet (stratum-controller/src/backup.rs:538)
    CT->>FS: rename staging to backup-time-hex (stratum-controller/src/backup.rs:541)
```

**What it shows.** The order of one backup, from the reconciliation check to the final rename. The six `BackupStage` hooks (snapshot, config, key, pod archive, manifest, rename) sit between these steps and let a test stop the run at each (`crates/stratum-controller/src/backup.rs:138`).

**Why it is this way.** D08 requires a quiesced backup whose manifest binds the audit tail. Refusing when the signer has not reconciled (`crates/stratum-controller/src/backup.rs:423`) means a backup never records a key set that disagrees with the store. The directory appears under its final name only by rename, so a listing never shows a half-written backup.

**Invariant:** every file in a format 3 backup directory is one of the four sealed names plus the optional pod archive, and nothing else (`crates/stratum-controller/src/backup.rs:110`).

**Debt:** the snapshot is written in plaintext into the state directory before it is encrypted into staging, removed on every path, and a crash can leave one for the next start to remove (`crates/stratum-controller/src/backup.rs:119`, `crates/stratum-controller/src/backup.rs:354`).

## ND-07.2 Archive contents and manifest

```mermaid
flowchart TB
    subgraph BK["Node backup directory: backup-time-hex"]
        B1["stratum.db.age<br/>stratum-controller/src/backup.rs:100"]
        B2["stratum.toml.age<br/>stratum-controller/src/backup.rs:103"]
        B3["node-key.age, the signer export<br/>stratum-controller/src/backup.rs:95"]
        B4["pods.tar.zst.age, nodes with pods<br/>stratum-controller/src/backup.rs:126"]
        B5["manifest.json, signed by the node<br/>stratum-controller/src/backup.rs:97"]
    end
    subgraph AR["Member archive: archive-time-hex"]
        A1["pod.tar.zst.age, one member's pod data<br/>stratum-controller/src/archive.rs:49"]
        A2["manifest.json, NIP-78 event signed with<br/>the archive-manifest purpose<br/>stratum-controller/src/archive.rs:52"]
    end
    MAN["manifest names each file by sha256 and size<br/>stratum-controller/src/backup.rs:157"]
    LIM["at most 1,000,000 archived entries<br/>podarchive.rs:45"]
    SEP["a backup manifest never verifies as an archive<br/>manifest, and the reverse<br/>stratum-controller/src/archive.rs:17"]
    B5 --> MAN
    B4 --> LIM
    A1 --> LIM
    A2 --> SEP
    B5 --> SEP
```

**What it shows.** The two artefacts the node makes. A backup is the whole node, with five names. An archive is one member's pod data in exactly two files, named `pod.tar.zst.age` and `manifest.json`, and its reference is the manifest event's id.

**Why it is this way.** The two manifests are signed with different signer purposes, so restore refuses an archive and `verify-archive` refuses a backup (`crates/stratum-controller/src/archive.rs:17`). The archive is built in a staging directory and renamed into place, like a backup (`crates/stratum-controller/src/archive.rs:12`).

**Invariant:** `ARCHIVE_FILES` is exactly two names (`crates/stratum-controller/src/archive.rs:55`).

## ND-07.3 Restore with verification

```mermaid
sequenceDiagram
    participant RS as restore_with_pods<br/>restore.rs:709
    participant LK as StateLock<br/>restore.rs:727
    participant ST as stage_backup<br/>restore.rs:875
    participant KS as import_keystore<br/>restore.rs:755
    participant DST as state directory
    RS->>LK: take the state directory lock (restore.rs:727)
    RS->>RS: destination absent or empty, pods destination ok (restore.rs:729)
    RS->>ST: copy backup into staging, verify manifest (restore.rs:751)
    Note over ST: manifest signature checked against the expected node,<br/>restore.rs:630
    RS->>KS: decrypt the keystore with the signer identity (restore.rs:755)
    Note over RS: key node must equal the expected node,<br/>restore.rs:758
    RS->>RS: unseal snapshot and configuration (restore.rs:763)
    RS->>RS: snapshot checks, keys match store, pod archive present if members exist (restore.rs:781)
    RS->>RS: extract pod archive into pod staging (restore.rs:799)
    RS->>RS: append restore audit record, project config (restore.rs:816)
    RS->>DST: install keystore, then commit rename (restore.rs:830)
    Note over DST: durable, or installed but parent sync failed:<br/>exit status 3, restore.rs:852
```

**What it shows.** The steps of a restore, all but the last in a staging directory beside the destination. The manifest is checked against the node the operator expects, the key export is decrypted and its node compared, the store snapshot and the key list are cross-checked, and only then is anything moved into place.

**Why it is this way.** A backup is restorable only by someone who holds both identities (the backup identity and the signer's identity file), and only for the node they name. If the final rename succeeds but the parent directory sync fails, the result is reported as `InstalledUnconfirmed` and not as an error, because the destination is already installed (`crates/stratum-controller/src/restore.rs:1098`). On a later failure, installed pod directories and keystore files are rolled back (`crates/stratum-controller/src/restore.rs:1041`).

**Invariant:** a restore never overwrites: the destination must be absent or empty and `install_into` refuses any non-empty keys directory except one that holds only a recipients file (`crates/stratum-controller/src/restore.rs:729`, keys directory at `crates/stratum-controller/src/restore.rs:830` into `crates/stratum-signer/src/export.rs:152`).

**Open:** `verify_restore` proves the live signer holds the restored node key by asking it to answer a random 32-byte challenge (`crates/stratum-controller/src/restore.rs:1294`); the record does not say how long after a restore an operator is expected to run it.

## ND-07.4 Purge of one member

```mermaid
stateDiagram-v2
    [*] --> Refused: member not removed or cancelled
    [*] --> Refused: purge_not_before not reached
    [*] --> Refused: clock earlier than last audit entry
    [*] --> Begun: begin, lock held, purge.begun recorded
    Begun --> Listed: pod data names selected
    Listed --> Removed: each entry deleted by descriptor
    Removed --> Emptied: all entries gone
    Emptied --> Synced: pods directory synced
    Synced --> Done: purge.done recorded
    Done --> [*]
    Begun --> Begun: killed, next run resumes
    note right of Begun
        purge.rs:161 begin takes the lock,
        purge.rs:43 PurgeStage names the steps
    end note
    note right of Removed
        no link followed, no mount crossed,
        purge.rs:18 and poddata.rs:19
    end note
```

**What it shows.** Purge as a resumable procedure. A run killed between steps leaves `purge.begun` without `purge.done`, and the next run finishes it. Only entries whose names are exactly the member's key, or the key followed by a dot and a non-empty suffix, are ever selected.

**Why it is this way.** The data is deleted by an explicit offline command, not by the server, so the running node never holds the authority to remove a member's files. A wrong-type entry with a pod data name is refused before anything is deleted, naming it (`crates/stratum-controller/src/poddata.rs:19`). The basis printed before deleting is the archive reference, the administrator's waiver, or the cancellation (`crates/stratum-controller/src/purge.rs:15`).

**Invariant:** the state directory lock is held for the whole run, so `serve`, `restore` and another `purge` cannot start (`crates/stratum-controller/src/purge.rs:167`).

**Invariant:** purge deletes the live copy only; backups and archives keep what they hold (`crates/stratum-controller/src/purge.rs:25`).

## ND-07.5 What is and is not in a backup

```mermaid
flowchart TB
    subgraph IN["In the node backup"]
        I1["store snapshot: configuration revisions,<br/>membership, audit chain<br/>stratum-controller/src/backup.rs:93"]
        I2["head configuration text<br/>stratum-controller/src/backup.rs:93"]
        I3["keystore export, to the signer's recipients<br/>stratum-controller/src/backup.rs:95"]
        I4["pod data archive, nodes with pods<br/>stratum-controller/src/backup.rs:76"]
        I5["signed manifest binding the audit checkpoint<br/>stratum-controller/src/backup.rs:170"]
    end
    subgraph OUT["Held elsewhere"]
        O1["member memory databases:<br/>one encrypted dump per member, beside the node backup<br/>stratum-memory-backup.sh:5"]
        O2["signer secret records are in the keys export only<br/>if the keystore is: secrets volume is separate<br/>keys.rs, see ND-06.2"]
        O3["the backup identity and signer identity files:<br/>never stored with the backup<br/>restore.rs:424"]
    end
```

**What it shows.** What a node backup holds, and what a restore needs from outside it. Member memory databases are dumped by a separate script into the same destination and restored separately onto a fresh volume.

**Why it is this way.** Each part is encrypted to its own recipients, and a restore needs two identities, so no single stolen file opens the whole node (`crates/stratum-controller/src/restore.rs:424`). The memory script pipes `pg_dump` straight into `age` and never writes a plaintext dump to disk (`deploy/stratum-memory-backup.sh:21`).

**Open:** the secret records the signer keeps for jobs (`crates/stratum-signer/src/secrets.rs`) are on a separate volume, and nothing in the backup builder names them; whether a restored node is expected to have them is not stated in the cited files (`crates/stratum-controller/src/backup.rs:472`).

## ND-07.6 Recovery from partial failure

```mermaid
flowchart TB
    START["node starts<br/>boot.rs sweeps backup directory"]
    STG{"hidden staging directory<br/>from an interrupted backup?"}
    SNAP{"plaintext snapshot left<br/>in the state directory?"}
    DEL{"backup renamed to a deleting name<br/>with no audit record?"}
    RMS["removed at start<br/>stratum-controller/src/backup.rs:354"]
    PUTB["put back under its own name<br/>stratum-controller/src/backups.rs:373"]
    TOMB["tombstone removed, record already made<br/>stratum-controller/src/backups.rs:401"]
    OUT1["state is clean"]
    START --> STG
    START --> SNAP
    START --> DEL
    STG -- yes --> RMS
    SNAP -- yes --> RMS
    DEL -- yes --> PUTB
    DEL -- recorded --> TOMB
    RMS --> OUT1
    PUTB --> OUT1
    TOMB --> OUT1
```

**What it shows.** What the next start repairs after an interrupted backup or delete. Staging directories and leftover snapshots are removed; a deletion is two steps (rename to a deleting name, then remove the tree) with an audit record between them, and a rename the record did not follow is put back.

**Why it is this way.** Deleting a backup renames it first so that no listing shows it and restore finds no backup of that name, and the removal that follows uses bounded descriptors and no recursion (`crates/stratum-controller/src/backups.rs:283`, `crates/stratum-controller/src/backups.rs:401`). Whether a tombstone has an audit record decides whether it is finished or reversed (`crates/stratum-controller/src/backups.rs:373`).

**Invariant:** a backup name must match the grammar the node itself gives (`backup-<unix time>-<8 hex>`) before any filesystem step uses it (`crates/stratum-controller/src/backup.rs:53`).
