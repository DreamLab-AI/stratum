---
id: NODE-02
title: The signer, custody of the node key
area: node
governing: [docs/expectations/step-1.md, docs/design/ADR.md]
adrs: [D04, D08, D10, D12, D14]
sources:
  - crates/stratum-signer/src/lib.rs
  - crates/stratum-signer/src/keystore.rs
  - crates/stratum-signer/src/signer.rs
  - crates/stratum-signer/src/backup.rs
  - crates/stratum-controller/src/boot.rs
  - crates/stratum-controller/src/backup.rs
  - crates/stratum-node-config/src/schema.rs
  - docs/expectations/step-1.md
  - docs/design/ADR.md
verified_commit: d93cefc7c7cf8264b0d3ad6f0f49bdf1e9eee134
---
## For developers

`stratum-signer` owns the node's secp256k1 secret: it generates it, keeps it in one keystore file in the state directory, signs with it only for named purposes, and exports it only as a post-quantum `age` archive (`crates/stratum-signer/src/lib.rs:3`). It is an in-process library with a deliberately narrow interface so that it can move behind a socket in Step 3; only the constructors take a path, never the signing calls (`crates/stratum-signer/src/lib.rs:6`). Its arrival in Step 1 rather than Step 3 is a recorded contract change: bootstrap binds a node DID and backups are signed, so the key must exist from first boot (`docs/expectations/step-1.md:105`).

Read this topic to learn the public surface, how a key is created so that exactly one exists even under concurrent starts, the three ways a caller opens the keystore and how it chooses, how purpose separation stops a signature made for one job verifying as another, the post-quantum archive and its bounds, and what a crash during key creation leaves behind.

What it does not cover: how the controller decides which constructor to call at boot and refuses on a mismatch (NODE-03), and how backup and restore drive export, import and the restore proof (FLOW-02).

## For the business

The node's identity is one private key on the node's disk. This component is the only part of the system that touches it. It makes the key once, refuses to make a second one, refuses to start if the key on disk is not the one the node's records name, and only ever signs two kinds of statement: "this is my backup" and "I still hold my key", each labelled so it cannot be passed off as the other.

When the key leaves the machine in a backup it is encrypted to keys the owner chooses, and only to the post-quantum kind, so a backup captured today stays unreadable even if today's public-key encryption is broken later. The identity itself is not post-quantum and cannot be on this protocol; losing both the key and every backup of it ends the node's identity, and nothing restores it. Root on the host can read the key; the protection is against other users.

## NODE-02.1 The public surface

```mermaid
classDiagram
    class NodeSigner {
        create_or_load(state_dir) NodeSigner
        load_expecting(state_dir, expected) NodeSigner
        node_did() DidNostr
        sign_backup_manifest(json, created_at) SignedEvent
        sign_restore_proof(challenge, created_at) SignedEvent
        export_encrypted(recipients) bytes
        crates/stratum-signer/src/signer.rs:46
    }
    class StagedKey {
        node_did() DidNostr
        install_into(state_dir) NodeSigner
        crates/stratum-signer/src/backup.rs:248
    }
    class PqRecipient {
        parse age1pq1 only
        crates/stratum-signer/src/backup.rs:59
    }
    class PqIdentity {
        parse AGE-SECRET-KEY-PQ-1 only
        recipient() PqRecipient
        crates/stratum-signer/src/backup.rs:104
    }
    class Verifiers {
        verify_backup_manifest(event, expected) str
        verify_restore_proof(event, expected, challenge)
        import_encrypted(ciphertext, identity) StagedKey
        crates/stratum-signer/src/signer.rs:232
    }
    NodeSigner ..> PqRecipient : encrypts to
    Verifiers ..> PqIdentity : decrypts with
    Verifiers ..> StagedKey : returns
    StagedKey ..> NodeSigner : installs as
```

**What it shows.** Two secret-holding types, `NodeSigner` and `StagedKey`, plus the operator's `PqIdentity`; none has a method that signs an arbitrary event. Verifiers are free functions that need no key, so a client can run them (`crates/stratum-signer/src/signer.rs:224`).

**Why it is this way.** The contract's secret rules require hand-written redacting `Debug`, zeroise on drop, and no `Clone` or `Serialize` (`docs/expectations/step-1.md:85`); each type carries a `compile_fail` doctest proving it is not `Clone` (`crates/stratum-signer/src/signer.rs:42`, `crates/stratum-signer/src/backup.rs:100`, `crates/stratum-signer/src/backup.rs:244`).

**Invariant:** `NodeSigner`'s `Debug` shows only the node DID (`crates/stratum-signer/src/signer.rs:207`) and `PqIdentity`'s shows nothing (`crates/stratum-signer/src/backup.rs:133`).

## NODE-02.2 Creating a key so that exactly one exists

```mermaid
flowchart TB
    SD["open state dir O_NOFOLLOW, real dir,<br/>owned by euid, no group or other write<br/>crates/stratum-signer/src/keystore.rs:175"]
    GEN["32 bytes from getrandom, retry if out of range<br/>crates/stratum-signer/src/keystore.rs:56"]
    TMP["openat .node-key.tmp-pid-hex<br/>O_CREAT O_EXCL O_NOFOLLOW, mode 0600<br/>crates/stratum-signer/src/keystore.rs:359"]
    MODE["fchmod 0600 on the descriptor,<br/>verify mode is exactly 0600<br/>crates/stratum-signer/src/keystore.rs:380"]
    WR["write header and hex, fsync<br/>crates/stratum-signer/src/keystore.rs:385"]
    LK{"linkat to node-key<br/>crates/stratum-signer/src/keystore.rs:390"}
    INO["same inode as ours?<br/>crates/stratum-signer/src/keystore.rs:406"]
    AE["AlreadyExists, caller reads the winner<br/>crates/stratum-signer/src/keystore.rs:398"]
    RM["unlink temporary, sync directory<br/>crates/stratum-signer/src/keystore.rs:411"]
    RP["ReplacedDuringCreate<br/>crates/stratum-signer/src/keystore.rs:407"]
    SD --> GEN --> TMP --> MODE --> WR --> LK
    LK -- "linked" --> INO
    LK -- "name exists" --> AE --> RM
    INO -- "yes" --> RM
    INO -- "no" --> RP
```

**What it shows.** The key is written complete to a private temporary, then linked to its final name with `linkat`, which fails if the name already exists. A creator returns only after the directory sync, so a returned key is durable and its DID may be recorded (`crates/stratum-signer/src/lib.rs:44`).

**Why it is this way.** E1.11 requires the key created exclusively with mode `0600`, surviving restart, and two controllers started together on a fresh volume producing one key (`docs/expectations/step-1.md:53`). The round 2 contract change requires the state directory to be a real directory owned by the running user and closed to group and other writers (`docs/expectations/step-1.md:118`); the check masks only the write bits `0o022` (`crates/stratum-signer/src/keystore.rs:149`, `crates/stratum-signer/src/keystore.rs:234`).

**Invariant:** two racing creators on one empty directory end with one key: the loser's `linkat` gets `EXIST` and it adopts the file on disk (`crates/stratum-signer/src/signer.rs:84`).

**Invariant:** a loaded key file must be a regular file owned by the effective user with no mode bit outside `0600` (`crates/stratum-signer/src/keystore.rs:253`), opened with `O_NOFOLLOW | O_NONBLOCK` so it never follows a symlink or blocks on a FIFO (`crates/stratum-signer/src/keystore.rs:273`).

## NODE-02.3 Three ways in, chosen by what the node has recorded

```mermaid
flowchart TB
    Q{"what does the store record?"}
    C["create_or_load<br/>load if present, else create<br/>crates/stratum-signer/src/signer.rs:76"]
    L["load_expecting<br/>never creates anything<br/>crates/stratum-signer/src/signer.rs:102"]
    I["import_encrypted then install_into<br/>crates/stratum-signer/src/backup.rs:184"]
    MS["Missing<br/>crates/stratum-signer/src/signer.rs:104"]
    KM["KeyMismatch, expected and found<br/>crates/stratum-signer/src/signer.rs:107"]
    OK["signer for the recorded DID<br/>crates/stratum-signer/src/signer.rs:112"]
    NE["never overwrites: AlreadyExists<br/>crates/stratum-signer/src/backup.rs:283"]
    Q -- "no node DID yet" --> C
    Q -- "node DID recorded" --> L
    Q -- "restoring into an empty state dir" --> I
    L -- "no keystore" --> MS
    L -- "another key" --> KM
    L -- "same key" --> OK
    I -- "keystore present" --> NE
```

**What it shows.** The caller picks the constructor by the store's state: a fresh volume may create, a volume with a recorded DID may only load and compare, and a restore installs a decrypted key with the same exclusive creation and never replaces one.

**Why it is this way.** E1.11: if the store records a node DID and the keystore is missing or holds a different key, the controller refuses to start and generates nothing (`docs/expectations/step-1.md:53`). Keeping creation out of `load_expecting` makes that guarantee structural rather than a check the caller has to remember (`crates/stratum-signer/src/signer.rs:93`).

**Invariant:** a restore can never overwrite a live keystore: `install_into` maps the `linkat` `EXIST` result to an error instead of adopting the existing key (`crates/stratum-signer/src/backup.rs:283`).

**Open:** a key returned by `create_or_load` after a failed directory sync is complete on disk, and the caller is told not to record its DID (`crates/stratum-signer/src/signer.rs:61`); what tells the operator that the next start adopted that key rather than making a new one is left to the caller (`crates/stratum-signer/src/lib.rs:51`).

## NODE-02.4 Purpose separation

```mermaid
flowchart TB
    subgraph SIGN["signing, kind and tags fixed by the method"]
        BM["sign_backup_manifest<br/>kind 30078, d = stratum/backup-manifest/v1<br/>content = manifest JSON<br/>crates/stratum-signer/src/signer.rs:140"]
        RP["sign_restore_proof<br/>kind 30078, d = stratum/restore-proof/v1,<br/>challenge = hex, empty content<br/>crates/stratum-signer/src/signer.rs:163"]
        AUX["fresh aux randomness per attempt,<br/>BIP-340 by stratum-node-core<br/>crates/stratum-signer/src/signer.rs:191"]
    end
    subgraph VER["verification, no key needed"]
        ENV["author is the expected DID, kind 30078,<br/>first tag exactly d and the domain<br/>crates/stratum-signer/src/signer.rs:277"]
        VBM["manifest: exactly one tag<br/>crates/stratum-signer/src/signer.rs:237"]
        VRP["proof: exactly two tags, empty content,<br/>challenge hex equals expected<br/>crates/stratum-signer/src/signer.rs:264"]
    end
    BM --> AUX
    RP --> AUX
    AUX --> ENV
    ENV --> VBM
    ENV --> VRP
```

**What it shows.** Each operation fixes the NIP-78 kind and a domain tag, and each verifier demands exactly that kind and tag set, so a manifest fails as a restore proof and a proof fails as a manifest with `WrongPurpose` (`crates/stratum-signer/src/signer.rs:231`).

**Why it is this way.** The contract requires the backup manifest signed by the node key as a NIP-78 application-data event (`docs/expectations/step-1.md:36`) and `verify-restore` to have the restored key sign a fresh domain-separated challenge (`docs/expectations/step-1.md:58`).

**Invariant:** a restore challenge must be 16 to 256 bytes on both sides, so a proof cannot be guessed or answered for a trivially short challenge (`crates/stratum-signer/src/signer.rs:23`, `crates/stratum-signer/src/signer.rs:261`).

**Invariant:** a restore proof's freshness comes only from the caller's single-use challenge; `verify_restore_proof` does not read the event's `created_at` (`crates/stratum-signer/src/signer.rs:245`).

## NODE-02.5 The post-quantum archive and its bounds

```mermaid
flowchart TB
    subgraph EXP["export"]
        PR["PqRecipient parses age1pq1 only,<br/>classical age1 is NotPostQuantum<br/>crates/stratum-signer/src/backup.rs:67"]
        N0{"0 recipients or more than 32?<br/>crates/stratum-signer/src/backup.rs:142"}
        EN["age Encryptor with pq recipients,<br/>plaintext is the keystore file text<br/>crates/stratum-signer/src/backup.rs:151"]
        RF["refused, nothing encrypted<br/>crates/stratum-signer/src/backup.rs:146"]
    end
    subgraph IMP["import"]
        SZ{"longer than 32 x 2048 + 4096 bytes?<br/>crates/stratum-signer/src/backup.rs:216"}
        HS{"more than 33 header stanzas?<br/>crates/stratum-signer/src/backup.rs:230"}
        DE["age decrypt with the PQ identity<br/>crates/stratum-signer/src/backup.rs:189"]
        DC["bounded read, decode keystore,<br/>hold in memory only<br/>crates/stratum-signer/src/backup.rs:196"]
        TL["TooLarge or TooManyRecipients,<br/>before age parses anything<br/>crates/stratum-signer/src/backup.rs:218"]
    end
    PR --> N0
    N0 -- "yes" --> RF
    N0 -- "no" --> EN
    EN -. "node-key.age" .-> SZ
    SZ -- "yes" --> TL
    SZ -- "no" --> HS
    HS -- "yes" --> TL
    HS -- "no" --> DE --> DC
```

**What it shows.** Only post-quantum hybrid recipients can be constructed, so every archive is encrypted to ML-KEM-768 with X25519. The importer bounds the archive's length and stanza count before `age` sees it, so a substituted archive cannot force unbounded decapsulations (`crates/stratum-signer/src/backup.rs:21`); one extra stanza is allowed for the random grease stanza `age` writes (`crates/stratum-signer/src/backup.rs:205`).

**Why it is this way.** ADR D14 allows post-quantum hybrid `age` recipients only, never falling back to classical X25519 and never implementing the recipient type here (`docs/design/ADR.md:46`); its Step 2 acceptance check ignores the grease stanza (`docs/design/ADR.md:55`). The 32-recipient limit came from the round 3 review, after the configuration accepted lists the signer then refused (`docs/expectations/step-1.md:106`).

**Invariant:** the configuration's and the signer's recipient limits are separate constants in separate crates (`crates/stratum-node-config/src/schema.rs:36`, `crates/stratum-signer/src/backup.rs:26`), and the controller build fails if they differ (`crates/stratum-controller/src/backup.rs:14`).

**Debt:** the stanza count is a byte scan for `\n-> ` before the first `\n--- `, which depends on the binary `age` v1 header layout and on base64 bodies never containing a dash (`crates/stratum-signer/src/backup.rs:210`, `crates/stratum-signer/src/backup.rs:226`); a future `age` header format would need this scan revisited.

## NODE-02.6 What a crash during key creation leaves behind

```mermaid
stateDiagram-v2
    [*] --> TempCreated: openat O_EXCL
    TempCreated --> Linked: linkat succeeds
    TempCreated --> Removed: error, guard unlinks
    Linked --> Removed: unlink after link
    TempCreated --> Orphan: process crashes
    Orphan --> Reported: next stratumd start warns
    Reported --> Reported: never swept
    Removed --> [*]
    note right of TempCreated
        guard armed only once this call created the file
        crates/stratum-signer/src/keystore.rs:361
    end note
    note right of Reported
        reported, not removed, a concurrent creator may own it
        crates/stratum-controller/src/boot.rs:226
    end note
```

**What it shows.** On an error path the temporary's guard unlinks it (`crates/stratum-signer/src/keystore.rs:442`). Only a crash between creation and unlink leaves a `0600` temporary holding a never-used key; the controller warns about it at every start and leaves it for the operator.

**Why it is this way.** A recorded contract change: such a file is never swept automatically, because a sweep could delete a concurrent creator's file, and it never enters a backup, because backups export the keystore through the signer rather than copying the directory (`docs/expectations/step-1.md:99`).

**Debt:** the temporary-name prefix is written twice, privately in the signer (`crates/stratum-signer/src/keystore.rs:153`) and again in the controller's start-up scan (`crates/stratum-controller/src/boot.rs:35`), with nothing tying the two; a rename on one side silently stops the warning.

**Invariant:** the keystore format names its version and key suite, and a newer version or another suite is refused rather than guessed at (`crates/stratum-signer/src/keystore.rs:113`, `crates/stratum-signer/src/keystore.rs:119`), so a later key suite can sit beside this one as ADR D14 plans (`docs/design/ADR.md:48`).
