---
id: OP-03
title: Vault sync
area: operations
governing: [docs/guides/vault-sync.md]
adrs: [D11]
sources:
  - docs/design/ADR.md
  - crates/stratum-node-config/src/schema.rs
  - crates/stratum-node-cli/src/vault/mod.rs
  - crates/stratum-node-cli/src/vault/scan.rs
  - crates/stratum-node-cli/src/vault/merge.rs
  - crates/stratum-node-cli/src/vault/manifest.rs
  - crates/stratum-node-cli/src/vault/remote.rs
  - crates/stratum-node-cli/src/vault/state.rs
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---

## For developers

`stratum vault` mirrors a folder that a note editor edits into the member's own pod. It is a member-side command only: it signs every request with the member's key through the gate and needs no change to the node, the gate or the pod path rules (`crates/stratum-node-cli/src/vault/mod.rs:1`). There are five commands, `push`, `pull`, `sync`, `repair` and `status`, and they all go through one function that builds a pod client and an `Engine` and runs the chosen operation (`crates/stratum-node-cli/src/vault/mod.rs:1452`, `crates/stratum-node-cli/src/vault/mod.rs:227`). `sync` is a pull followed by a push under one lock (`crates/stratum-node-cli/src/vault/mod.rs:1486`).

In the pod, a vault lives under `vault/<name>/` and has two kinds of resource. `manifest.json` is the one mutable resource and names every file of the current revision. `blobs/<sha256>` holds one immutable resource per distinct file content, so a real file name never becomes a pod name (`crates/stratum-node-cli/src/vault/mod.rs:10`). The vault name is `a-z`, `0-9` and `-`, at most 64 characters (`crates/stratum-node-cli/src/vault/remote.rs:175`).

The folder keeps its own record of what it last synced in `.stratum-vault/state.json`, and that record is the base of a three-way comparison with the folder as it is now and the manifest as the pod has it (`crates/stratum-node-cli/src/vault/merge.rs:1`, `crates/stratum-node-cli/src/vault/state.rs:1`). The comparison is a set of pure functions of three maps, so every rule can be tested without a pod or a folder (`crates/stratum-node-cli/src/vault/merge.rs:46`, `crates/stratum-node-cli/src/vault/merge.rs:145`).

The command reports through exit codes that OP-01 lists: 69 when the run finished but something needs the member's eye, 70 when another vault command holds the folder's lock, and 31 when another device pushed first (`crates/stratum-node-cli/src/vault/mod.rs:1497`, `crates/stratum-node-cli/src/vault/state.rs:281`, `crates/stratum-node-cli/src/vault/mod.rs:1518`). The gate and the pod paths it writes through are ES-02 and ND-08.

## For the business

The vault keeps a member's notes in step across their devices. A member points the command at a folder, usually the one a note editor such as Obsidian uses, and the notes are copied into the member's own pod on the node. On another device the same command brings them down.

If the same note was changed on two devices, nothing is lost. The pod's copy keeps its name and the other copy is saved beside it with a short tag in the name, and the command tells the member so they can sort it out. The node never needs to understand the notes: it stores files for a member, and only the member's key can write them.

## OP-03.1 Sync run

```mermaid
sequenceDiagram
    participant MB as member
    participant EN as Engine
    participant FD as folder
    participant PD as pod through the gate
    MB->>EN: vault sync with folder and name
    EN->>FD: take the lock, state.rs:281
    Note over EN: another vault command on the folder gives exit 70, state.rs:295
    EN->>PD: read the manifest
    PD-->>EN: manifest and entity tag
    EN->>EN: refuse an older or altered revision, mod.rs:337
    EN->>FD: scan the folder
    EN->>EN: plan the pull from base, local and remote, merge.rs:46
    EN->>PD: fetch the blobs the plan needs
    EN->>FD: apply, flush the folders, then save the state, mod.rs:425
    EN->>EN: plan the push, merge.rs:145
    EN->>PD: write new blobs, each only if absent, remote.rs:316
    EN->>PD: write the manifest, only if it is still the one last read, remote.rs:290
    PD-->>EN: new entity tag
    EN->>FD: save the state at the new revision, mod.rs:958
    EN-->>MB: report, exit 0 or 69
```

**What it shows.** The order of one `sync`. A pull applies the pod's current revision to the folder and never writes to the pod. A push then publishes the folder's changes as a new revision: blobs first, the manifest last, every write conditional (`crates/stratum-node-cli/src/vault/mod.rs:367`, `crates/stratum-node-cli/src/vault/mod.rs:761`). A revision is therefore visible to a reader only when it is complete.

**Why it is this way.** Each step is arranged so that an interruption leaves a state the next run can finish. The pull flushes the folders it wrote into before it saves the state, because a state at the new revision over the old bytes would make the old bytes look like a local edit (`crates/stratum-node-cli/src/vault/mod.rs:422`, `crates/stratum-node-cli/src/vault/mod.rs:433`). The push records the blobs it means to delete before it writes the manifest, so an interrupted push finishes them (`crates/stratum-node-cli/src/vault/mod.rs:889`). A manifest write whose outcome is not known is settled by reading the manifest back and comparing the bytes, never by assuming (`crates/stratum-node-cli/src/vault/mod.rs:990`).

**Invariant:** a write is never sent a second time after a relayed 503, because that answer may follow a write the pod applied, and resending would turn a success into a 412 or a 404; reads use a client that does retry a busy gate (`crates/stratum-node-cli/src/vault/remote.rs:8`, `crates/stratum-node-cli/src/vault/mod.rs:1461`).

**Invariant:** the lock is held for the whole of any command that changes the folder, the state or the pod, `sync` across both halves, and `status` takes none (`crates/stratum-node-cli/src/vault/mod.rs:1475`). It is an advisory file lock that the system releases when the process ends, so a crash leaves nothing stale (`crates/stratum-node-cli/src/vault/state.rs:266`).

## OP-03.2 Three-way merge

```mermaid
flowchart TB
    START["for every path in base, local or remote<br/>merge.rs:68"]
    SKIP["path under something unreadable<br/>hold if the pod changed it<br/>merge.rs:68"]
    EQ["local equals remote<br/>converge on the pod entry<br/>merge.rs:86"]
    FOLD["remote equals base<br/>only the folder changed, a push's business<br/>merge.rs:91"]
    POD["local equals base<br/>only the pod changed<br/>merge.rs:94"]
    APPLY["pod entry: apply<br/>pod removed it: delete here"]
    BOTH["both changed, different bytes<br/>merge.rs:100"]
    CONF["both present: Conflict<br/>merge.rs:101"]
    KEEP["pod deleted, folder changed: KeepLocal<br/>merge.rs:105"]
    REST["folder deleted, pod changed: RestoreRemote<br/>merge.rs:106"]
    START --> SKIP
    START --> EQ
    EQ -->|"no"| FOLD
    FOLD -->|"no"| POD
    POD -->|"yes"| APPLY
    POD -->|"no"| BOTH
    BOTH --> CONF
    BOTH --> KEEP
    BOTH --> REST
```

**What it shows.** What a pull does with one path, decided by comparing three digests: the base (last synced), the local file and the remote entry. When local and remote agree the base simply follows the pod. When only the pod differs from the base the pod's bytes are applied or its deletion is applied. When both differ, a file present on both sides becomes a conflict, a file the pod deleted but the folder changed stays, and a file the folder deleted but the pod changed comes back from the pod (`crates/stratum-node-cli/src/vault/merge.rs:86`, `crates/stratum-node-cli/src/vault/merge.rs:105`). In every case where an edit and a deletion meet, the edit wins.

A push is the other half. It adds a file the pod lacks, modifies one whose bytes differ, and deletes one that was synced and has gone from the folder. A deleted path and an added path with the same bytes are reported as a rename, and a rename moves no data because the blob is already named (`crates/stratum-node-cli/src/vault/merge.rs:170`, `crates/stratum-node-cli/src/vault/merge.rs:191`, `crates/stratum-node-cli/src/vault/merge.rs:207`).

**Why it is this way.** Two devices that sync a folder never see each other, only the pod, so the rule has to give the same answer on each. The conflict name is a function of the path and the bytes only, so repeating a pull makes the same name and does not pile up copies (`crates/stratum-node-cli/src/vault/merge.rs:368`). A path the scan could not read, or anything under it, is left exactly as the pod has it: the folder's state there is unknown, so the pod's copy is neither written over it nor treated as deleted (`crates/stratum-node-cli/src/vault/merge.rs:68`, `crates/stratum-node-cli/src/vault/scan.rs:49`).

**Invariant:** a push whose file is as last synced but whose entry the pod has since removed does not send the file back; it is the pod's deletion, and the next pull applies it here (`crates/stratum-node-cli/src/vault/merge.rs:176`).

## OP-03.3 Manifest

```mermaid
classDiagram
    class Manifest {
        format stratum-vault-manifest/1
        vault name
        revision number
        files list of Entry
        parse() manifest.rs:134
        to_bytes() manifest.rs:117
    }
    class Entry {
        path real vault-relative path
        pod name of the bytes, the digest
        size bytes
        sha256 hex digest
    }
    class State {
        member and origin and vault
        revision last synced
        manifest_etag last read
        files base digests
        held paths a pull could not resolve
        pending_deletes blobs to delete
        relied blobs a push found already present
        save() state.rs:198
    }
    class Base {
        sha256
        size
    }
    Manifest "1" o-- "many" Entry
    State "1" o-- "many" Base
```

**What it shows.** Two documents, one in each place. The manifest lives in the pod and lists every file of a revision with its real path, the pod name of its bytes, its size and its SHA-256 (`crates/stratum-node-cli/src/vault/manifest.rs:59`, `crates/stratum-node-cli/src/vault/manifest.rs:73`). The state lives in the folder and holds the revision and entity tag last synced, the digest of every file as last synced, the paths a pull could not resolve, and the blobs a push still has to delete (`crates/stratum-node-cli/src/vault/state.rs:104`).

**Why it is this way.** Everything read from the pod passes `Manifest::parse`, which refuses a hostile or damaged document whole: too large, not JSON of the expected shape, another format, another vault, or an entry whose path is not acceptable (`crates/stratum-node-cli/src/vault/manifest.rs:82`, `crates/stratum-node-cli/src/vault/manifest.rs:134`). A push round-trips its own manifest through that same reader before publishing, so it never writes one that every device, itself included, would refuse (`crates/stratum-node-cli/src/vault/mod.rs:976`, `crates/stratum-node-cli/src/vault/mod.rs:979`). The state is private (`0600`), replaced whole by a rename and never synced (`crates/stratum-node-cli/src/vault/state.rs:7`, `crates/stratum-node-cli/src/vault/state.rs:217`).

**Invariant:** a pod revision that is older than the one this folder last synced, or the same number with other contents, is refused with nothing changed, and the message says what to do if the pod was restored from an older backup (`crates/stratum-node-cli/src/vault/mod.rs:343`, `crates/stratum-node-cli/src/vault/mod.rs:346`).

**Debt:** a vault file may be up to 50 MiB, the most any node can be set to accept (`crates/stratum-node-cli/src/vault/manifest.rs:19-21`, `crates/stratum-node-config/src/schema.rs:669`), while a default node refuses a body over 16 MiB (`crates/stratum-node-config/src/schema.rs:671`). The client cannot read the node's setting, so the scan lists a 20 MiB file as syncable and the upload then fails and reports the limit (`crates/stratum-node-cli/src/vault/mod.rs:1200-1204`). The engine's 16 MiB constant only words a reset connection (`crates/stratum-node-cli/src/vault/mod.rs:211-214`).

## OP-03.4 Conflict states

```mermaid
stateDiagram-v2
    [*] --> Synced : base equals local equals remote
    Synced --> LocalChanged : folder edit
    Synced --> PodChanged : another device pushes
    LocalChanged --> Synced : push publishes it
    PodChanged --> Synced : pull applies it
    LocalChanged --> Conflicted : the pod also changed
    PodChanged --> Conflicted : the folder also changed
    Conflicted --> Synced : pull keeps the pod copy and saves the folder copy beside it
    Synced --> Held : a pull cannot apply the path
    Held --> Synced : the path is released on a later pull
    Held --> Reported : listed in the report, exit 69
    Conflicted --> Reported : listed in the report, exit 69
```

**What it shows.** The states one path goes through. A conflict is resolved at once, by keeping both versions: the pod's bytes take the name and the folder's bytes are saved beside it under a name that carries the first eight characters of their digest, before the final extension (`crates/stratum-node-cli/src/vault/mod.rs:714`, `crates/stratum-node-cli/src/vault/merge.rs:368`). A held path is one a pull could not apply, such as a name the folder cannot hold or a path where something that cannot be synced sits (`crates/stratum-node-cli/src/vault/merge.rs:68`).

**Why it is this way.** The member's attention is the scarce thing, so the command finishes what it can and says what remains. It exits 69 when anything was conflicted, skipped, held or could not be repaired, and 0 otherwise, and `status` never exits 69 (`crates/stratum-node-cli/src/vault/mod.rs:87`, `crates/stratum-node-cli/src/vault/mod.rs:1497`). The conflict copy is written with a hard link so a file made in the meantime is never replaced (`crates/stratum-node-cli/src/vault/mod.rs:742`).

**Invariant:** a push refuses to publish a name that cannot share a manifest with the others; it reports the name and leaves it out, because readers refuse such a manifest whole (`crates/stratum-node-cli/src/vault/mod.rs:792`).

**Debt:** after a push is cut off, the lists in the state (`pending_deletes` and `relied`) are what finish it, so a vault's cleanliness depends on a later run happening (`crates/stratum-node-cli/src/vault/mod.rs:968`, `crates/stratum-node-cli/src/vault/state.rs:124`).

## OP-03.5 What leaves the machine

```mermaid
flowchart TB
    FOLDER["the folder"]
    NEVER["never read: .stratum-vault, .trash, .git<br/>manifest.rs:30"]
    LINKS["never followed: symbolic links<br/>scan.rs:184"]
    BIG["refused: over 50 MiB<br/>scan.rs:206"]
    OBS["editor configuration .obsidian<br/>only if asked<br/>manifest.rs:27"]
    SENT["sent: file bytes as blobs by SHA-256,<br/>and a manifest with the real paths<br/>mod.rs:1187"]
    WHO["signed with the member's own key,<br/>through the gate, to the member's own pod<br/>mod.rs:1458"]
    STAYS["stays local: the state file and the lock<br/>state.rs:264"]
    FOLDER --> NEVER
    FOLDER --> LINKS
    FOLDER --> BIG
    FOLDER --> OBS
    FOLDER --> SENT
    SENT --> WHO
    FOLDER --> STAYS
```

**What it shows.** The scan never follows a symbolic link, and it uses `symlink_metadata` to avoid it, so a link to a file or a directory, inside or outside the folder, is listed as skipped and never read (`crates/stratum-node-cli/src/vault/scan.rs:1`, `crates/stratum-node-cli/src/vault/scan.rs:184`). Three top-level folders are never synced, the editor configuration folder is synced only on request and the choice is recorded when the folder is first synced, and a file over 50 MiB is refused (`crates/stratum-node-cli/src/vault/manifest.rs:24`, `crates/stratum-node-cli/src/vault/manifest.rs:30`, `crates/stratum-node-cli/src/vault/scan.rs:206`). What is sent is the file bytes, named by their digest, and a manifest that carries each file's real name.

**Why it is this way.** The folder is the member's, so the command touches only what it can read safely and says what it skipped. A skipped item is a reason in the report, not a silent omission (`crates/stratum-node-cli/src/vault/scan.rs:25`). Bytes are hashed while they are read, and a file that changed between the scan and the upload is refused for that reason, not sent with a stale digest (`crates/stratum-node-cli/src/vault/mod.rs:1446`).

**Invariant:** every upload re-reads the file and checks its digest against the one in the plan before it is sent (`crates/stratum-node-cli/src/vault/mod.rs:1193`).

Files go to the pod as they are (`crates/stratum-node-cli/src/vault/mod.rs:1193-1194`); D12 makes client-side encryption of pod content a review trigger, not a decision (`docs/design/ADR.md:42`; ES-03 Open).
