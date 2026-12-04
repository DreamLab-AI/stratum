---
id: NODE-02
title: The signer, custody of every node-held key
area: node
governing: [docs/expectations/step-1.md, docs/expectations/step-3b.md, docs/design/ADR.md]
adrs: [D04, D08, D10, D12, D14]
sources:
  - crates/stratum-signer/src/lib.rs
  - crates/stratum-signer/src/main.rs
  - crates/stratum-signer/src/server.rs
  - crates/stratum-signer/src/http.rs
  - crates/stratum-signer/src/wire.rs
  - crates/stratum-signer/src/client.rs
  - crates/stratum-signer/src/custody.rs
  - crates/stratum-signer/src/keys.rs
  - crates/stratum-signer/src/export.rs
  - crates/stratum-signer/src/keymove.rs
  - crates/stratum-signer/src/keystore.rs
  - crates/stratum-signer/src/signer.rs
  - crates/stratum-signer/src/backup.rs
  - crates/stratum-controller/src/boot.rs
  - crates/stratum-controller/src/backup.rs
  - crates/stratum-node-config/src/schema.rs
  - docs/expectations/step-1.md
  - docs/expectations/step-3b.md
  - docs/evidence/step-3/signer-build.md
  - docs/design/ADR.md
verified_commit: ba066696b7687bfb19ce9a2a0a9ccabc2395e6e6
---
## For developers

`stratum-signer` holds every node-held secp256k1 key: the node key and one application key per installation, and it signs with them only for named purposes (`crates/stratum-signer/src/lib.rs:3`). It has two shapes. The signer process, `stratum-signer serve`, has no network and serves two Unix sockets: `signer-admin.sock` for the controller and `signer-app.sock` for the pod proxy, every route of one socket being 404 on the other (`crates/stratum-signer/src/lib.rs:7`). Its keys live in keystore version 2, a directory in the `keys` volume, moved there once from the `state` volume by `keymove` (`crates/stratum-signer/src/lib.rs:16`). The in-process library of Steps 1 to 3a, `NodeSigner` over a version 1 keystore file, stays for reading version 1 keystores during the move and a restore (`crates/stratum-signer/src/lib.rs:18`). The contract that governs the process is the 3b-1 part of Step 3b: one process holds every node-held key, two sockets for two purposes, keystore version 2, export only to the signer's own recipients, and the one-off move (`docs/expectations/step-3b.md:323`, `docs/expectations/step-3b.md:324`, `docs/expectations/step-3b.md:332`, `docs/expectations/step-3b.md:333`).

Read this topic to learn the version 1 library surface (NODE-02.1 to NODE-02.5), the process and its sockets (NODE-02.9), how keystore version 2 is laid out and opened (NODE-02.10, NODE-02.7), how an application key's state is ordered by revision (NODE-02.11), what the signer checks before it signs a request as an application (NODE-02.12), the version 2 export and its import for a restore (NODE-02.13), `keymove` (NODE-02.14), and what a crash leaves behind (NODE-02.8).

Not covered here: how the controller talks to the signer, settles the node identity at start and reconciles application keys (NODE-03, FLOW-05); key custody end to end across controller, store and signer, including backup export, restore with keys disabled and `verify-restore` (FLOW-05); the backup directory and manifest (FLOW-02); the store's `app_key` table (NODE-01); and the Compose services that mount each volume (DEP-01).

## For the business

The node's keys are its identity and, from Step 3b, each installed application's identity. One small process holds them all, apart from everything else, with no network connection. The node's main service asks it for signatures through a private door; a second door is reserved for the pod proxy of the next part of Step 3b, which is not built yet. Neither door hands out a key.

The signer only signs a few kinds of statement for the node ("this is my backup", "this is a member's archive", "I still hold my key"), each labelled so one cannot be passed off as another. It signs as an application only for that application's owner's pod, at its own address, while the application is switched on and a short signing window is open, and never on an access-control file. Switching an application key off is written to disk before the signer answers, and an old "switch on" request arriving late cannot undo a newer "switch off".

When keys leave the machine in a backup they are encrypted to post-quantum keys that the administrator configures on the signer itself; the main service cannot choose them. A key restored from a backup comes back switched off. Keys are plaintext on the signer's own volume; root on the host can read them, and the protection is against other users and other services.

## NODE-02.1 The version 1 library surface

```mermaid
classDiagram
    class NodeSigner {
        create_or_load(state_dir) NodeSigner
        load_expecting(state_dir, expected) NodeSigner
        node_did() DidNostr
        sign_backup_manifest(json, created_at) SignedEvent
        sign_archive_manifest(json, created_at) SignedEvent
        sign_restore_proof(challenge, created_at) SignedEvent
        export_encrypted(recipients) bytes
        crates/stratum-signer/src/signer.rs:49
    }
    class StagedKey {
        node_did() DidNostr
        install_into(state_dir) NodeSigner
        crates/stratum-signer/src/backup.rs:269
    }
    class PqRecipient {
        parse age1pq1 only
        crates/stratum-signer/src/backup.rs:59
    }
    class PqIdentity {
        parse AGE-SECRET-KEY-PQ-1 only
        recipient() PqRecipient
        crates/stratum-signer/src/backup.rs:111
    }
    class Verifiers {
        verify_backup_manifest(event, expected) str
        verify_archive_manifest(event, expected) str
        verify_restore_proof(event, expected, challenge)
        import_encrypted(ciphertext, identity) StagedKey
        crates/stratum-signer/src/signer.rs:261
    }
    NodeSigner ..> PqRecipient : encrypts to
    Verifiers ..> PqIdentity : decrypts with
    Verifiers ..> StagedKey : returns
    StagedKey ..> NodeSigner : installs as
```

**What it shows.** The library of Steps 1 to 3a: two secret-holding types, `NodeSigner` and `StagedKey`, plus the operator's `PqIdentity`; none has a method that signs an arbitrary event. Verifiers are free functions that need no key, so a client can run them (`crates/stratum-signer/src/signer.rs:252`); `verify_archive_manifest` is the third purpose, Step 3a's member archive (`crates/stratum-signer/src/signer.rs:285`). The process's own types, `Custody`, the socket server and the typed clients, are in NODE-02.9.

**Why it is this way.** The contract's secret rules require hand-written redacting `Debug`, zeroise on drop, and no `Clone` or `Serialize` (`docs/expectations/step-1.md:85`); each type carries a `compile_fail` doctest proving it is not `Clone` (`crates/stratum-signer/src/signer.rs:45`, `crates/stratum-signer/src/backup.rs:107`, `crates/stratum-signer/src/backup.rs:265`). The library stays because the version 2 keystore keeps the version 1 file format for the node key, and a Step 1 to 3a backup still holds a version 1 export (`crates/stratum-signer/src/export.rs:205`).

**Invariant:** `NodeSigner`'s `Debug` shows only the node DID (`crates/stratum-signer/src/signer.rs:235`) and `PqIdentity`'s shows nothing (`crates/stratum-signer/src/backup.rs:145`).

**Drift (crate docs vs code):** the crate documentation says the library "stays for the controller until it is wired to the sockets" (`crates/stratum-signer/src/lib.rs:19`), but the controller is wired: it settles the node identity from the signer's key list over `signer-admin.sock` and never opens a keystore (`crates/stratum-controller/src/boot.rs:236`, `crates/stratum-controller/src/boot.rs:257`).

## NODE-02.2 Creating a key so that exactly one exists

```mermaid
flowchart TB
    SD["open state dir O_NOFOLLOW, real dir,<br/>owned by euid, no group or other write<br/>crates/stratum-signer/src/keystore.rs:175"]
    GEN["32 bytes from getrandom, retry if out of range<br/>crates/stratum-signer/src/keystore.rs:56"]
    TMP["openat .node-key.tmp-pid-hex<br/>O_CREAT O_EXCL O_NOFOLLOW, mode 0600<br/>crates/stratum-signer/src/keystore.rs:383"]
    MODE["fchmod 0600 on the descriptor,<br/>verify mode is exactly 0600<br/>crates/stratum-signer/src/keystore.rs:404"]
    WR["write header and hex, fsync<br/>crates/stratum-signer/src/keystore.rs:409"]
    LK{"linkat to node-key<br/>crates/stratum-signer/src/keystore.rs:414"}
    INO["same inode as ours?<br/>crates/stratum-signer/src/keystore.rs:430"]
    AE["AlreadyExists, caller reads the winner<br/>crates/stratum-signer/src/keystore.rs:422"]
    RM["unlink temporary, sync directory<br/>crates/stratum-signer/src/keystore.rs:435"]
    RP["ReplacedDuringCreate<br/>crates/stratum-signer/src/keystore.rs:431"]
    SD --> GEN --> TMP --> MODE --> WR --> LK
    LK -- "linked" --> INO
    LK -- "name exists" --> AE --> RM
    INO -- "yes" --> RM
    INO -- "no" --> RP
```

**What it shows.** The version 1 key is written complete to a private temporary, then linked to its final name with `linkat`, which fails if the name already exists. A creator returns only after the directory sync, so a returned key is durable and its DID may be recorded (`crates/stratum-signer/src/lib.rs:85`). Keystore version 2 creates each new record the same way, temporary then hard link then directory sync (`crates/stratum-signer/src/keys.rs:438`), without the inode comparison.

**Why it is this way.** E1.11 requires the key created exclusively with mode `0600`, surviving restart, and two controllers started together on a fresh volume producing one key (`docs/expectations/step-1.md:53`). The round 2 contract change requires the state directory to be a real directory owned by the running user and closed to group and other writers (`docs/expectations/step-1.md:119`); the check masks only the write bits `0o022` (`crates/stratum-signer/src/keystore.rs:149`, `crates/stratum-signer/src/keystore.rs:249`). The `keys` directory is opened through the same check (`crates/stratum-signer/src/keys.rs:312`).

**Invariant:** two racing creators on one empty directory end with one key: the loser's `linkat` gets `EXIST` and it adopts the file on disk (`crates/stratum-signer/src/signer.rs:87`).

**Invariant:** a loaded key file must be a regular file owned by the effective user with no mode bit outside `0600` (`crates/stratum-signer/src/keystore.rs:268`), opened with `O_NOFOLLOW | O_NONBLOCK` so it never follows a symlink or blocks on a FIFO (`crates/stratum-signer/src/keystore.rs:288`). Every file of the version 2 directory is read under the same rule (`crates/stratum-signer/src/keys.rs:362`, `crates/stratum-signer/src/keys.rs:374`).

## NODE-02.3 Three ways in, chosen by what the node has recorded

> **Superseded** by NODE-02.7 at ba06669 (frozen at d93cefc).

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

**Why it is this way.** E1.11: if the store records a node DID and the keystore is missing or holds a different key, the controller refuses to start and generates nothing (`docs/expectations/step-1.md:53`). Keeping creation out of `load_expecting` makes that guarantee structural rather than a check the caller has to remember (`crates/stratum-signer/src/signer.rs:96`).

**Invariant:** a restore can never overwrite a live keystore: `install_into` maps the `linkat` `EXIST` result to an error instead of adopting the existing key (`crates/stratum-signer/src/backup.rs:304`).

**Open:** a key returned by `create_or_load` after a failed directory sync is complete on disk, and the caller is told not to record its DID (`crates/stratum-signer/src/signer.rs:64`); what tells the operator that the next start adopted that key rather than making a new one is left to the caller (`crates/stratum-signer/src/lib.rs:92`).

## NODE-02.4 Purpose separation

```mermaid
flowchart TB
    subgraph SIGN["signing, kind and tags fixed by the method"]
        BM["sign_backup_manifest<br/>kind 30078, d = stratum/backup-manifest/v1<br/>content = manifest JSON<br/>crates/stratum-signer/src/signer.rs:143"]
        AM["sign_archive_manifest<br/>kind 30078, d = stratum/archive-manifest/v1<br/>content = manifest JSON<br/>crates/stratum-signer/src/signer.rs:168"]
        RP["sign_restore_proof<br/>kind 30078, d = stratum/restore-proof/v1,<br/>challenge = hex, empty content<br/>crates/stratum-signer/src/signer.rs:191"]
        NS["process: POST /v1/node/sign builds the same events<br/>from a fixed schema per purpose, created_at from the signer's clock<br/>crates/stratum-signer/src/custody.rs:769"]
        AUX["fresh aux randomness per attempt,<br/>BIP-340 by stratum-node-core<br/>crates/stratum-signer/src/signer.rs:219"]
    end
    subgraph VER["verification, no key needed"]
        ENV["author is the expected DID, kind 30078,<br/>first tag exactly d and the domain<br/>crates/stratum-signer/src/signer.rs:331"]
        VBM["backup manifest: exactly one tag<br/>crates/stratum-signer/src/signer.rs:266"]
        VAM["archive manifest: exactly one tag<br/>crates/stratum-signer/src/signer.rs:290"]
        VRP["proof: exactly two tags, empty content,<br/>challenge hex equals expected<br/>crates/stratum-signer/src/signer.rs:318"]
    end
    BM --> AUX
    AM --> AUX
    RP --> AUX
    NS --> AUX
    AUX --> ENV
    ENV --> VBM
    ENV --> VAM
    ENV --> VRP
```

**What it shows.** Each operation fixes the NIP-78 kind and a domain tag, and each verifier demands exactly that kind and tag set, so a backup manifest fails as an archive manifest or a restore proof with `WrongPurpose`, and the reverse (`crates/stratum-signer/src/signer.rs:259`). The process signs node content through one route whose body names a purpose and carries content of that purpose's schema; the caller supplies no kind and no tags, a manifest must name this node, and the content is re-serialised from the parsed schema (`crates/stratum-signer/src/custody.rs:780`, `crates/stratum-signer/src/custody.rs:783`, `crates/stratum-signer/src/wire.rs:420`).

**Why it is this way.** The contract requires the backup manifest signed by the node key as a NIP-78 application-data event (`docs/expectations/step-1.md:36`) and `verify-restore` to have the restored key sign a fresh domain-separated challenge (`docs/expectations/step-1.md:58`). Step 3b keeps purpose separation and adds the archive manifest's row, and lets an application key sign restore challenges but never the node key a NIP-98 request (`docs/expectations/step-3b.md:328`).

**Invariant:** a restore challenge must be 16 to 256 bytes on both sides, so a proof cannot be guessed or answered for a trivially short challenge (`crates/stratum-signer/src/signer.rs:26`, `crates/stratum-signer/src/signer.rs:315`); the process applies the same bound to the hex it is sent (`crates/stratum-signer/src/custody.rs:904`).

**Invariant:** a restore proof's freshness comes only from the caller's single-use challenge; `verify_restore_proof` does not read the event's `created_at` (`crates/stratum-signer/src/signer.rs:298`).

## NODE-02.5 The post-quantum archive and its bounds

```mermaid
flowchart TB
    subgraph EXP["export"]
        PR["PqRecipient parses age1pq1 only,<br/>classical age1 is NotPostQuantum<br/>crates/stratum-signer/src/backup.rs:74"]
        N0{"0 recipients or more than 32?<br/>crates/stratum-signer/src/backup.rs:154"}
        EN["age Encryptor with pq recipients<br/>crates/stratum-signer/src/backup.rs:163"]
        RF["refused, nothing encrypted<br/>crates/stratum-signer/src/backup.rs:158"]
    end
    subgraph IMP["import"]
        SZ{"longer than the bound?<br/>32 x 2048 + 4096 for one key,<br/>larger for a version 2 export<br/>crates/stratum-signer/src/backup.rs:237"}
        HS{"more than 33 header stanzas?<br/>crates/stratum-signer/src/backup.rs:251"}
        DE["age decrypt with the PQ identity<br/>crates/stratum-signer/src/backup.rs:201"]
        DC["bounded read, decode,<br/>hold in memory only<br/>crates/stratum-signer/src/backup.rs:208"]
        TL["TooLarge or TooManyRecipients,<br/>before age parses anything<br/>crates/stratum-signer/src/backup.rs:239"]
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

**What it shows.** Only post-quantum hybrid recipients can be constructed, so every archive is encrypted to ML-KEM-768 with X25519. The importer bounds the archive's length and stanza count before `age` sees it, so a substituted archive cannot force unbounded decapsulations (`crates/stratum-signer/src/backup.rs:22`); one extra stanza is allowed for the random grease stanza `age` writes (`crates/stratum-signer/src/backup.rs:216`). The version 2 keystore export goes through the same encryption and the same pre-parse check, under a length bound derived from the most application keys a keystore may hold (`crates/stratum-signer/src/export.rs:228`, `crates/stratum-signer/src/export.rs:42`).

**Why it is this way.** ADR D14 allows post-quantum hybrid `age` recipients only, never falling back to classical X25519 and never implementing the recipient type here (`docs/design/ADR.md:46`); its acceptance check ignores the grease stanza (`docs/design/ADR.md:55`). The 32-recipient limit came from the round 3 review, after the configuration accepted lists the signer then refused (`docs/expectations/step-1.md:106`).

**Invariant:** the configuration's and the signer's recipient limits are separate constants in separate crates (`crates/stratum-node-config/src/schema.rs:36`, `crates/stratum-signer/src/backup.rs:26`), and the controller build fails if they differ (`crates/stratum-controller/src/backup.rs:17`). The signer's own recipients file is held to the same limit (`crates/stratum-signer/src/keys.rs:638`).

**Debt:** the stanza count is a byte scan for `\n-> ` before the first `\n--- `, which depends on the binary `age` v1 header layout and on base64 bodies never containing a dash (`crates/stratum-signer/src/backup.rs:222`, `crates/stratum-signer/src/backup.rs:247`); a future `age` header format would need this scan revisited, and the version 2 export import depends on it too (`crates/stratum-signer/src/export.rs:228`).

## NODE-02.6 What a crash during key creation leaves behind

> **Superseded** by NODE-02.8 at ba06669 (frozen at d93cefc).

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

**What it shows.** On an error path the temporary's guard unlinks it (`crates/stratum-signer/src/keystore.rs:466`). Only a crash between creation and unlink leaves a `0600` temporary holding a never-used key; the controller warns about it at every start and leaves it for the operator.

**Why it is this way.** A recorded contract change: such a file is never swept automatically, because a sweep could delete a concurrent creator's file, and it never enters a backup, because backups export the keystore through the signer rather than copying the directory (`docs/expectations/step-1.md:99`).

**Debt:** the temporary-name prefix is written twice, privately in the signer (`crates/stratum-signer/src/keystore.rs:153`) and again in the controller's start-up scan (`KEY_TEMP_PREFIX` in `crates/stratum-controller/src/boot.rs` at d93cefc), with nothing tying the two; a rename on one side silently stops the warning.

**Invariant:** the keystore format names its version and key suite, and a newer version or another suite is refused rather than guessed at (`crates/stratum-signer/src/keystore.rs:113`, `crates/stratum-signer/src/keystore.rs:119`), so a later key suite can sit beside this one as ADR D14 plans (`docs/design/ADR.md:48`).

## NODE-02.7 Opening keystore version 2 for serving

```mermaid
flowchart TB
    OPEN["Custody::open: check the keys directory,<br/>scan it, draw a fresh boot identifier<br/>crates/stratum-signer/src/custody.rs:274"]
    SCAN["scan: remove temporaries, check the marker,<br/>read every record<br/>crates/stratum-signer/src/keys.rs:474"]
    Q{"what did the scan find?<br/>crates/stratum-signer/src/keys.rs:562"}
    FIRST["nothing but a recipients file:<br/>generate a node key, write it, then the marker<br/>crates/stratum-signer/src/keys.rs:565"]
    HALF["no marker, exactly one node key, nothing else:<br/>interrupted first start or keymove, write the marker<br/>crates/stratum-signer/src/keys.rs:570"]
    NOM["any other directory without a marker:<br/>NoMarker, refused<br/>crates/stratum-signer/src/keys.rs:574"]
    COUNT{"exactly one node key?<br/>crates/stratum-signer/src/keys.rs:578"}
    BAD["NodeKeyMissing or MultipleNodeKeys<br/>crates/stratum-signer/src/keys.rs:579"]
    SERVE["serve: node key held apart,<br/>application keys each behind their own lock,<br/>no window open<br/>crates/stratum-signer/src/custody.rs:292"]
    OPEN --> SCAN --> Q
    Q -- "empty" --> FIRST --> COUNT
    Q -- "no marker" --> HALF --> COUNT
    Q -- "no marker, more" --> NOM
    Q -- "marker present" --> COUNT
    COUNT -- "no" --> BAD
    COUNT -- "yes" --> SERVE
```

**What it shows.** The process opens its keystore by what the `keys` directory holds, not by what the store records: an empty directory gets a fresh node key; a directory interrupted after its node key and before its marker is completed; anything else must carry the version 2 marker and exactly one node key. The node DID the store records is compared with the signer's node key by the controller at its own start, from the signer's key list (`crates/stratum-controller/src/boot.rs:236`, `crates/stratum-controller/src/boot.rs:239`); that comparison belongs to NODE-03 and FLOW-05.

**Why it is this way.** The contract has the node key move to a `keys` volume only the signer mounts, and the signer refuse a keystore version it does not know (`docs/expectations/step-3b.md:323`, `docs/expectations/step-3b.md:332`). Writing the node key before the marker lets an interrupted first start finish on the next one; an interrupted restore writes application keys before the node key and the marker, so it lands in the refused branch (`crates/stratum-signer/src/export.rs:142`).

**Invariant:** the marker's version must be exactly 2; any other is refused (`crates/stratum-signer/src/keys.rs:528`, `crates/stratum-signer/src/keys.rs:531`).

**Open:** a fresh node key is made on any `keys` directory holding nothing but a recipients file (`crates/stratum-signer/src/keys.rs:564`). On an upgrade where the signer is started before `keymove`, it mints a second identity; `keymove` then refuses with `Conflict` and removes neither copy (`crates/stratum-signer/src/keymove.rs:137`), and the minted file must be removed by hand. The build report leaves the choice of an explicit initialisation one-off to the lead (`docs/evidence/step-3/signer-build.md:246`).

## NODE-02.8 What a crash leaves behind, version 1 and version 2

```mermaid
stateDiagram-v2
    [*] --> TempCreated: exclusive create, mode 0600
    TempCreated --> Placed: link or rename succeeds
    TempCreated --> Removed: error, guard unlinks
    Placed --> Removed: temporary unlinked or renamed away
    TempCreated --> Orphan: process crashes
    Orphan --> SweptKeys: next signer start, keys directory
    Orphan --> SweptState: keymove, state directory
    Orphan --> Refused: controller start finds one in state
    Refused --> SweptState: operator runs keymove
    SweptKeys --> [*]
    SweptState --> [*]
    Removed --> [*]
    note right of SweptKeys
        both temporary prefixes are removed at every scan
        crates/stratum-signer/src/keys.rs:484
    end note
    note right of Refused
        boot lists node-key and .node-key.tmp- files and refuses
        crates/stratum-controller/src/boot.rs:165
    end note
```

**What it shows.** Every write of keystore version 2 is a temporary created exclusively with mode `0600`, synced, then renamed over the record or hard-linked for a new one, then the directory synced (`crates/stratum-signer/src/keys.rs:422`, `crates/stratum-signer/src/keys.rs:438`), so a crash leaves the old record or the new one and at most a temporary. The signer removes leftover temporaries of both prefixes from `keys` at every start (`crates/stratum-signer/src/keys.rs:484`). Version 1 temporaries in `state` are removed by `keymove` (`crates/stratum-signer/src/keymove.rs:204`), and until then the controller refuses to start (`crates/stratum-controller/src/boot.rs:167`).

**Why it is this way.** E3b.2 requires a key record never half-written, and E3b.3 requires leftover temporary secrets removed from `state` and the controller refusing to start while any key file or temporary secret is there (`docs/expectations/step-3b.md:583`, `docs/expectations/step-3b.md:585`). Sweeping in `keys` is safe because only the signer writes there; in `state` the Step 1 rule against sweeping a shared directory (`docs/expectations/step-1.md:99`) leaves the sweep to the one-off move, run with the controller stopped (`crates/stratum-signer/src/main.rs:67`).

**Invariant:** the version 1 temporary prefix is one constant (`crates/stratum-signer/src/keystore.rs:153`), used by both `keymove`'s sweep and the listing the controller's start refusal reads (`crates/stratum-signer/src/keymove.rs:194`, `crates/stratum-signer/src/keymove.rs:237`).

**Invariant:** the keystore format names its version and key suite, and a newer version or another suite is refused rather than guessed at (`crates/stratum-signer/src/keystore.rs:113`, `crates/stratum-signer/src/keystore.rs:119`); a version 2 application record keeps the version 1 lines as its first two (`crates/stratum-signer/src/keys.rs:145`).

## NODE-02.9 The process and its two sockets

```mermaid
flowchart TB
    MAIN["stratum-signer serve: open custody,<br/>warn on damaged entries, bind both sockets<br/>crates/stratum-signer/src/main.rs:151"]
    BIND["bind under a temporary name, chmod 0600,<br/>rename onto the path<br/>crates/stratum-signer/src/server.rs:92"]
    ACC["one accept thread per socket,<br/>at most 32 connections, the 33rd gets 503 busy<br/>crates/stratum-signer/src/server.rs:198"]
    READ["one request per connection,<br/>16 KiB and 5 s, else 413 or 408<br/>crates/stratum-signer/src/server.rs:229"]
    subgraph ADMIN["signer-admin.sock, for the controller"]
        A1["POST /v1/keys, GET /v1/keys<br/>crates/stratum-signer/src/server.rs:345"]
        A2["POST /v1/keys/PK/enable, disable, destroy, window<br/>crates/stratum-signer/src/server.rs:349"]
        A3["DELETE /v1/keys/PK/window/LEASE<br/>crates/stratum-signer/src/server.rs:374"]
        A4["POST /v1/node/sign, /v1/challenge, /v1/export<br/>crates/stratum-signer/src/server.rs:384"]
    end
    subgraph APP["signer-app.sock, for the pod proxy"]
        P1["POST /v1/nip98<br/>crates/stratum-signer/src/server.rs:337"]
    end
    NF["anything else on either socket: 404 not_found<br/>crates/stratum-signer/src/server.rs:394"]
    MAIN --> BIND --> ACC --> READ
    READ -- "on signer-admin.sock" --> ADMIN
    ADMIN -- "no route matched" --> NF
    READ -- "on signer-app.sock" --> APP
    APP -- "no route matched" --> NF
```

**What it shows.** `serve` opens the keystore, binds both sockets and starts one accept loop for each (`crates/stratum-signer/src/server.rs:135`); each connection runs on its own thread and carries one request (`crates/stratum-signer/src/server.rs:227`). Routing is one match per socket: the application socket has one route, the administration socket the rest, and every other method and path is 404 on both (`crates/stratum-signer/src/server.rs:342`). A body on `GET` or `DELETE` is 400 (`crates/stratum-signer/src/server.rs:332`). The same binary carries the one-offs `recipients show|set` and `keymove` (`crates/stratum-signer/src/main.rs:60`, `crates/stratum-signer/src/main.rs:70`). `stratum_signer::client` holds a blocking `AdminClient` and `AppClient` (`crates/stratum-signer/src/client.rs:113`, `crates/stratum-signer/src/client.rs:325`).

**Why it is this way.** The contract fixes the two sockets and their routes, each 404 on the other (`docs/expectations/step-3b.md:324`, `docs/expectations/step-3b.md:501`), and bounds each socket at 32 connections, 16 KiB and 5 s, with its own accept loop so administration never queues behind signing (`docs/expectations/step-3b.md:331`); the bounds are the crate's constants (`crates/stratum-signer/src/server.rs:31`, `crates/stratum-signer/src/http.rs:15`, `crates/stratum-signer/src/http.rs:18`).

**Invariant:** a socket never exists at its path with a mode wider than `0600`: it is bound under a private name, set to its mode, then renamed into place (`crates/stratum-signer/src/server.rs:36`, `crates/stratum-signer/src/server.rs:93`). Who may connect rests on which volume a service mounts, since every node service runs as one user (`crates/stratum-signer/src/server.rs:33`).

**Drift (contract vs code):** `GET /v1/keys` answers a `node` member the contract's shape does not have, which the code itself records (`crates/stratum-signer/src/wire.rs:322`, `docs/expectations/step-3b.md:507`).

**Open:** `signer-app.sock` and `AppClient` are built, but in 3b-1 nothing in the deployment calls them; the proxy that is their only intended client arrives in 3b-2 (`crates/stratum-signer/src/client.rs:300`, `docs/expectations/step-3b.md:777`).

## NODE-02.10 Keystore version 2 on disk

```mermaid
flowchart TB
    subgraph DIR["keys directory, owned by the signer's user, no group or other write"]
        MK["keystore: the marker, stratum-keystore-dir v2<br/>crates/stratum-signer/src/keys.rs:5"]
        RC["recipients: one age1pq1 per line,<br/>written only by the recipients one-off<br/>crates/stratum-signer/src/keys.rs:6"]
        NK["node pk hex: the version 1 two lines<br/>crates/stratum-signer/src/keys.rs:9"]
        AK["app pk hex: version 1 lines, then installation, owner,<br/>generation, origin, rev, state<br/>crates/stratum-signer/src/keys.rs:10"]
    end
    DEC["decode: 2 lines is a node key, 8 lines an application record,<br/>anything else malformed<br/>crates/stratum-signer/src/keys.rs:141"]
    NAME["usable only when the file name is the<br/>public key of the secret inside<br/>crates/stratum-signer/src/keys.rs:514"]
    DMG["otherwise listed as damaged, never used<br/>crates/stratum-signer/src/keys.rs:498"]
    REP["every write: temporary 0600, sync,<br/>rename or link, directory sync<br/>crates/stratum-signer/src/keys.rs:422"]
    DIR --> DEC --> NAME
    NAME -- "no" --> DMG
    DIR --> REP
```

**What it shows.** One file per key, named by its public key, mode `0600`; the node key's file is byte-identical to a version 1 keystore, and an application key's file is one record holding the key and its state together (`crates/stratum-signer/src/keys.rs:8`). A record's values are checked on creation and again on load, so a newline cannot inject a line (`crates/stratum-signer/src/keys.rs:162`, `crates/stratum-signer/src/custody.rs:343`). Any name that is not the marker, the recipients file, a temporary or 64 lower-case hex digits is damaged (`crates/stratum-signer/src/keys.rs:501`). At most 4096 application keys are held (`crates/stratum-signer/src/keys.rs:57`).

**Why it is this way.** The contract's keystore version 2: a directory, one whole-file-replaced record per key, damaged files listed and never signed for, plaintext at rest with the volume and mode as the protection, and no new envelope (`docs/expectations/step-3b.md:332`). The marker file is the build's answer to a version the contract names but gives no place (`docs/evidence/step-3/signer-build.md:247`).

**Invariant:** a key and its state never disagree after a crash, because the state lives in the key's own file and every write replaces the file whole (`crates/stratum-signer/src/keys.rs:24`, `crates/stratum-signer/src/keys.rs:548`).

**Invariant:** the recipients file is never written through a socket: only `set_recipients`, which the `recipients set` one-off runs, writes it (`crates/stratum-signer/src/keys.rs:693`, `crates/stratum-signer/src/main.rs:132`), and an empty list is refused (`crates/stratum-signer/src/keys.rs:694`).

## NODE-02.11 An application key's state, ordered by revision

```mermaid
stateDiagram-v2
    [*] --> Disabled: create, revision 1
    Disabled --> Enabled: enable at a revision above the key's
    Enabled --> Disabled: disable at a revision above the key's
    Disabled --> Destroyed: destroy at a revision above the key's
    Enabled --> Destroyed: destroy at a revision above the key's
    Enabled --> Enabled: window opened or closed
    Destroyed --> [*]
    note right of Disabled
        create is idempotent by installation, disabled at revision 1
        crates/stratum-signer/src/custody.rs:398
    end note
    note right of Enabled
        same change at the same revision answers again, any other at or below is 409
        crates/stratum-signer/src/custody.rs:495
    end note
    note right of Destroyed
        record unlinked and directory synced before the answer
        crates/stratum-signer/src/custody.rs:527
    end note
```

**What it shows.** A key is created disabled at revision 1; a create for the same installation with the same owner, generation and origin returns the existing key, and other attributes are 409 `installation_conflict` (`crates/stratum-signer/src/custody.rs:369`, `crates/stratum-signer/src/custody.rs:376`). Enable, disable and destroy each carry a revision and apply only above the key's own (`crates/stratum-signer/src/custody.rs:447`). Disable and destroy stop the key signing and close its windows before the write and stay in effect if the write fails, the answer then being 500 with the revision unchanged so a retry applies; a failed enable is rolled back (`crates/stratum-signer/src/custody.rs:509`, `crates/stratum-signer/src/custody.rs:518`). Windows live in memory only, open only on an enabled key, at most 16 per key and at most a day ahead (`crates/stratum-signer/src/custody.rs:583`, `crates/stratum-signer/src/custody.rs:591`, `crates/stratum-signer/src/custody.rs:599`).

**Why it is this way.** E3b.2: disable written and synced before the answer, changes ordered by revision so a delayed enable cannot undo a later disable, and windows not surviving a restart (`docs/expectations/step-3b.md:583`, `docs/expectations/step-3b.md:179`). The build's answers to "idempotent at the same revision" against "refused at or below it", and to a destroy of a key the signer does not hold, are recorded as contract questions (`docs/evidence/step-3/signer-build.md:237`, `docs/evidence/step-3/signer-build.md:238`).

**Invariant:** the node key is never an application key: every key operation refuses it as `unknown_key`, signing refuses it as `key_disabled`, and a generated application key equal to it is refused (`crates/stratum-signer/src/custody.rs:453`, `crates/stratum-signer/src/custody.rs:721`, `crates/stratum-signer/src/custody.rs:391`).

**Invariant:** a destroy of a key the signer does not hold unlinks any record under that name, a damaged one included, and answers `destroyed` at the requested revision, so a retried destroy whose answer was lost succeeds (`crates/stratum-signer/src/custody.rs:458`, `crates/stratum-signer/src/custody.rs:461`).

**Open:** a destroyed key's revision is not remembered, because its record is gone (`crates/stratum-signer/src/custody.rs:527`); the contract's "the signer stores the highest revision it has applied, with the key" (`docs/expectations/step-3b.md:179`) is silent on what bounds a later request for that public key, which the signer answers `unknown_key` for an enable or disable (`crates/stratum-signer/src/custody.rs:476`).

## NODE-02.12 What the signer checks before it signs as an application

```mermaid
flowchart TB
    M{"method GET, HEAD, PUT or DELETE?<br/>crates/stratum-signer/src/custody.rs:709"}
    P{"payload_sha256 64 lower hex for PUT only?<br/>crates/stratum-signer/src/custody.rs:716"}
    K{"an application key the signer holds,<br/>not the node key, not destroyed?<br/>crates/stratum-signer/src/custody.rs:721"}
    U{"URL is the key's origin, then a path in /pods/owner/,<br/>no query or fragment, not an ACL?<br/>crates/stratum-signer/src/custody.rs:920"}
    E{"under the key's lock: enabled?<br/>crates/stratum-signer/src/custody.rs:730"}
    W{"window for this lease open by the signer's clock?<br/>crates/stratum-signer/src/custody.rs:734"}
    B["build kind 27235: u, method, payload if a body,<br/>nonce of 16 random bytes, created_at from the signer's clock<br/>crates/stratum-signer/src/custody.rs:746"]
    S["Authorization: Nostr base64 event<br/>crates/stratum-signer/src/custody.rs:755"]
    R1["400 bad_method or payload_rule"]
    R2["403 key_disabled, outside_pod or no_window"]
    M -- "yes" --> P
    M -- "no" --> R1
    P -- "yes" --> K
    P -- "no" --> R1
    K -- "yes" --> U
    K -- "no" --> R2
    U -- "yes" --> E
    U -- "no" --> R2
    E -- "yes" --> W
    E -- "no" --> R2
    W -- "yes" --> B --> S
    W -- "no" --> R2
```

**What it shows.** The signer builds the event itself from the request's method, URL and body hash; the caller chooses no tag, kind or time (`crates/stratum-signer/src/custody.rs:744`). The path check parses the path with the gate's grammar, requires the key owner's pod and refuses an ACL through `stratum-node-core`'s single ACL test (`crates/stratum-signer/src/custody.rs:928`, `crates/stratum-signer/src/custody.rs:930`, `crates/stratum-signer/src/custody.rs:934`). An unknown key and the node key answer the same `key_disabled` as a disabled one (`crates/stratum-signer/src/custody.rs:724`).

**Why it is this way.** The contract's signing checks, the event it must build and the body rule (`docs/expectations/step-3b.md:325`, `docs/expectations/step-3b.md:326`, `docs/expectations/step-3b.md:327`). The nonce tag stops two identical requests in one second having the same event ID, which the gate would refuse as a replay (`docs/expectations/step-3b.md:326`).

**Invariant:** key state and window are checked when the signature is made, under the key's lock, and the lock is held until the event is signed, so a disable that has answered is never followed by a signature (`crates/stratum-signer/src/custody.rs:725`, `crates/stratum-signer/src/custody.rs:753`).

## NODE-02.13 The keystore export and its import for a restore

```mermaid
flowchart TB
    subgraph OUT["export, POST /v1/export with an empty body"]
        RR["read the recipients file afresh<br/>crates/stratum-signer/src/custody.rs:854"]
        NR["none configured: 409 no_recipients<br/>crates/stratum-signer/src/custody.rs:856"]
        LK["lock every application key,<br/>build a deterministic ustar of marker and records<br/>crates/stratum-signer/src/custody.rs:870"]
        EN["age to the signer's own pq recipients,<br/>answer ciphertext, recipients, node, key list<br/>crates/stratum-signer/src/custody.rs:884"]
    end
    subgraph IN["import and install, offline restore"]
        IK["import_keystore: bounds, decrypt,<br/>version 2 ustar or a version 1 key<br/>crates/stratum-signer/src/export.rs:224"]
        ST["strict read: regular entries only, names checked,<br/>one node key, marker v2<br/>crates/stratum-signer/src/export.rs:243"]
        EM{"keys directory empty but for recipients?<br/>crates/stratum-signer/src/export.rs:154"}
        WR["write each application key disabled at rev + 1,<br/>then the node key, then the marker<br/>crates/stratum-signer/src/export.rs:159"]
        NE["NotEmpty, nothing written<br/>crates/stratum-signer/src/export.rs:155"]
    end
    RR --> NR
    RR --> LK --> EN
    EN -. "node-key.age in the backup" .-> IK
    IK --> ST --> EM
    EM -- "yes" --> WR
    EM -- "no" --> NE
```

**What it shows.** The export takes no recipients from the caller: an export request with any member is refused (`crates/stratum-signer/src/wire.rs:473`), and the recipients are the signer's own, read at each export so a running signer needs no restart (`crates/stratum-signer/src/custody.rs:837`). The plaintext is a plain `ustar` archive of the marker and key files, sorted and with fixed mode, owner and time, so it depends only on the keys (`crates/stratum-signer/src/export.rs:8`). A restore installs every application key disabled at its exported revision plus one, and the restored store records the same revision with the reason `restore` (`crates/stratum-signer/src/export.rs:139`). A version 1 export from a Step 1 to 3a backup restores as a keystore with no application keys (`crates/stratum-signer/src/export.rs:244`).

**Why it is this way.** The contract: export only to the signer's recipients, configured by a one-off the controller cannot reach, refused with none configured, and keys restored disabled at a new revision (`docs/expectations/step-3b.md:329`, `docs/expectations/step-3b.md:472`). The answer's `node` and `keys` members let the backup compare the export's own key set with the store without a second call (`docs/evidence/step-3/signer-build.md:248`).

**Invariant:** no route returns private key material: the export answer carries only ciphertext and public values (`crates/stratum-signer/src/wire.rs:501`), and the install writes the node key and marker last, so an install interrupted before its marker is refused at the next start unless it holds only the node key (`crates/stratum-signer/src/keys.rs:570`, `crates/stratum-signer/src/export.rs:170`, `crates/stratum-signer/src/export.rs:176`).

**Drift (contract vs code):** the contract says the export answer names the recipients' public values "so the backup manifest records them" (`docs/expectations/step-3b.md:329`); the signed backup-manifest schema has no recipients member (`crates/stratum-signer/src/wire.rs:359`), so the answer's recipients are returned and not recorded.

## NODE-02.14 keymove, the one-off move

```mermaid
flowchart TB
    CK["check both directories<br/>crates/stratum-signer/src/keymove.rs:104"]
    TM["remove .node-key.tmp- files from state, sync<br/>crates/stratum-signer/src/keymove.rs:106"]
    SC{"keys holds a damaged entry?<br/>crates/stratum-signer/src/keymove.rs:108"}
    RD{"state holds node-key?<br/>crates/stratum-signer/src/keymove.rs:118"}
    AM["keys holds one node key: AlreadyMoved,<br/>write the marker if missing<br/>crates/stratum-signer/src/keymove.rs:120"]
    CF{"keys holds another node key,<br/>or application keys and no node key?<br/>crates/stratum-signer/src/keymove.rs:134"}
    CR["create keys/PK exclusively<br/>crates/stratum-signer/src/keymove.rs:140"]
    CMP{"read back, byte for byte equal?<br/>crates/stratum-signer/src/keymove.rs:148"}
    UL["marker, sync keys, unlink node-key from state,<br/>sync both directories<br/>crates/stratum-signer/src/keymove.rs:155"]
    X["KeysDamaged or Conflict, nothing removed"]
    CK --> TM --> SC
    SC -- "yes" --> X
    SC -- "no" --> RD
    RD -- "no" --> AM
    RD -- "yes" --> CF
    CF -- "yes" --> X
    CF -- "no" --> CR --> CMP
    CMP -- "no" --> X
    CMP -- "yes" --> UL
```

**What it shows.** `keymove` copies the version 1 node key into `keys` under its public key's name, compares the bytes, writes the marker and only then unlinks the source; with both copies present and identical it only removes the source (`crates/stratum-signer/src/keymove.rs:167`). Run again after success it reports `AlreadyMoved` and changes nothing; run after a crash at any step it finishes the move (`crates/stratum-signer/src/keymove.rs:92`).

**Why it is this way.** E3b.3 and the contract's one-off move: exclusive create, sync, compare, unlink, sync both, remove leftover temporaries from `state`, fail and remove neither copy when they differ (`docs/expectations/step-3b.md:333`, `docs/expectations/step-3b.md:585`).

**Invariant:** the source is unlinked only after the copy is read back equal and the marker and `keys` directory are synced (`crates/stratum-signer/src/keymove.rs:148`, `crates/stratum-signer/src/keymove.rs:154`), so no crash leaves the node key in neither directory.
