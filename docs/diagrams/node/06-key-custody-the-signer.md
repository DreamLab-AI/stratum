---
id: ND-06
title: Key custody, the signer
area: node
governing: [docs/crates/stratum-signer.md, docs/design/ADR.md]
adrs: [D04, D12, D14]
sources:
  - crates/stratum-signer/src/lib.rs
  - crates/stratum-signer/src/main.rs
  - crates/stratum-signer/src/custody.rs
  - crates/stratum-signer/src/custody/secret_ops.rs
  - crates/stratum-signer/src/server.rs
  - crates/stratum-signer/src/http.rs
  - crates/stratum-signer/src/wire.rs
  - crates/stratum-signer/src/signer.rs
  - crates/stratum-signer/src/keystore.rs
  - crates/stratum-signer/src/keys.rs
  - crates/stratum-signer/src/keylock.rs
  - crates/stratum-signer/src/keymove.rs
  - crates/stratum-signer/src/secrets.rs
  - crates/stratum-signer/src/export.rs
  - crates/stratum-signer/src/client.rs
  - crates/stratum-controller/src/signer_client.rs
  - crates/stratum-controller/src/restore.rs
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---

## For developers

`stratum-signer` holds every key the node itself owns: the node key and one application key per installation. It is a separate process with no network, serving two Unix sockets: `signer-admin.sock` for the controller and `signer-app.sock` for the pod proxy. A route that belongs to one socket is 404 on the other (`crates/stratum-signer/src/lib.rs:13`). The same crate also keeps the older in-process `NodeSigner` for the version 1 keystore, which the controller still reads during the move and a restore.

The signer signs only for named purposes. An application key signs a NIP-98 request only while it is enabled, has an open window for the named lease, and the URL is the key's own origin plus a non-ACL path in its owner's pod. The controller's side is `crates/stratum-controller/src/signer_client.rs`, which wraps those calls as `SignerBridge`. D04 gives the pod its own authority, D12 states what the operator can and cannot do with the keys, and D14 owns the cryptographic choices. Backups of the keystore are ND-07; the signing windows are opened for work in WK-02.

## For the business

Every member's pod is reached through a key the node holds on the member's behalf, and the node's own identity is a key too. These keys are kept by one small service that has no network connection and answers only the controller and the pod proxy, on two private channels. The controller can ask it to create, switch off or destroy a key and to open a time-limited permission to sign. The pod proxy can only ask it to sign a request, and only inside a permission that is currently open.

Switching a key off stops it signing straight away, even if the write that records the change fails and has to be retried. A key is protected by the disk and file permissions, not by encryption at rest, and the host's operator can always read it; the guarantee is against the controller, the gate and the network, not against the person who owns the machine.

## ND-06.1 Two sockets and their callers

```mermaid
flowchart TB
    subgraph CALLERS["Callers"]
        CTL["controller SignerBridge<br/>signer_client.rs:107"]
        PRX["pod proxy"]
    end
    subgraph SIGNER["Signer process"]
        ADM["signer-admin.sock<br/>wire.rs:17"]
        APP["signer-app.sock<br/>wire.rs:20"]
        ROUTE["route by socket<br/>server.rs:437"]
        CUS["Custody"]
    end
    subgraph ADMROUTES["Admin routes"]
        A1["keys: create, enable, disable,<br/>destroy, window<br/>server.rs:459"]
        A2["node sign, challenge, export<br/>server.rs:502"]
        A3["secrets: set, list, delete<br/>server.rs:518"]
        A4["federation wrap and unwrap<br/>server.rs:525"]
    end
    subgraph APPROUTES["App routes"]
        P1["POST v1/nip98<br/>server.rs:450"]
        P2["POST v1/secret, release<br/>server.rs:455"]
    end
    CTL --> ADM
    PRX --> APP
    ADM --> ROUTE
    APP --> ROUTE
    ROUTE --> A1
    ROUTE --> A2
    ROUTE --> A3
    ROUTE --> A4
    ROUTE --> P1
    ROUTE --> P2
    A1 --> CUS
    P1 --> CUS
```

**What it shows.** The controller reaches the signer over the admin socket and the pod proxy over the app socket, and `route` matches on the socket first and the method and path second. The app socket carries exactly two routes; every other path there is 404.

**Why it is this way.** Separating the sockets means that a compromised proxy cannot create or destroy a key, only ask for a signature inside a window. At most 32 connections are served at once and each socket is created `0600` (`crates/stratum-signer/src/server.rs:36`, `crates/stratum-signer/src/server.rs:41`).

**Invariant:** the unknown or other-socket route is 404 with or without a body (`crates/stratum-signer/src/server.rs:456`, `crates/stratum-signer/src/server.rs:533`).

## ND-06.2 Keystore version 2 layout

```mermaid
flowchart TB
    VOL["keys volume<br/>keys.rs:48"]
    MARK["keystore marker file, version 2<br/>keys.rs:51"]
    REC["recipients file: post-quantum age recipients<br/>keys.rs:54"]
    NODE["node key file, named by public key<br/>version 1 format<br/>lib.rs:34"]
    APPK["application key file:<br/>version 1 lines plus state lines<br/>lib.rs:34"]
    LIM["at most 4096 application keys<br/>keys.rs:59"]
    WR["every write: temp file, sync, rename, directory sync<br/>lib.rs:34"]
    START["at start: temporaries removed,<br/>a file whose name is not its derived public key is damaged<br/>lib.rs:36"]
    SEC["secrets volume, separate<br/>secrets.rs:14"]
    VOL --> MARK
    VOL --> REC
    VOL --> NODE
    VOL --> APPK
    APPK --> LIM
    NODE --> WR
    APPK --> WR
    VOL --> START
    SEC -.-> VOL
```

**What it shows.** The `keys` volume holds a version marker, a recipients file and one file per key, named by its public key. An application key's file is the version 1 key lines followed by state lines (installation, owner, generation, origin, key revision, enabled or disabled). The secrets the signer releases to jobs sit on a different volume that only the signer mounts.

**Why it is this way.** Whole-file replacement means a key and its state never disagree after a crash. The recipients are read from the signer's own configuration and never from a caller, so no request can redirect an export (`crates/stratum-signer/src/keys.rs:785`).

**Invariant:** keys are plaintext at rest, and the protection is the volume and the mode `0600` (`crates/stratum-signer/src/lib.rs:38`).

D12 places root with the administrator; the signer's custody is against the controller, the gate and the network, not the host's owner (`crates/stratum-signer/src/secrets.rs:22`).

## ND-06.3 Application key states

```mermaid
stateDiagram-v2
    [*] --> Enabled: create_key
    Enabled --> Disabled: disable, higher revision
    Disabled --> Enabled: enable, higher revision
    Enabled --> Destroyed: destroy, higher revision
    Disabled --> Destroyed: destroy, higher revision
    Destroyed --> [*]
    Enabled --> Enabled: same revision and state, answered as success
    note right of Disabled
        custody.rs:552 halted at once,
        windows cleared, before the write
    end note
    note right of Destroyed
        custody.rs:575 secret records removed first,
        then the key file, then a tombstone
    end note
    note right of Enabled
        custody.rs:537 a revision at or below the key's own
        is stale unless it repeats the same change
    end note
```

**What it shows.** The three states of an application key and the rule for moving between them. Every change carries a revision from the controller. A revision at or below the key's own is refused as stale, except an exact repeat of the change already made, which is answered as success.

**Why it is this way.** A delayed enable must never undo a later disable, so the signer compares revisions rather than trusting arrival order (documented at `crates/stratum-signer/src/lib.rs:51`). For disable and destroy, the key stops signing in memory before the write and stays stopped if the write fails, so the controller's retry applies (`crates/stratum-signer/src/custody.rs:552`).

**Invariant:** the node key is never reachable through an application-key operation; `change_key` and `open_window` answer unknown key for it (`crates/stratum-signer/src/custody.rs:520`).

## ND-06.4 Signing window

```mermaid
sequenceDiagram
    participant CTL as controller<br/>signer_client.rs:489
    participant OW as open_window<br/>custody.rs:677
    participant PX as pod proxy
    participant SN as sign_nip98<br/>custody.rs:814
    CTL->>OW: lease, until (signer_client.rs:489)
    Note over OW: until must be in the future and at most<br/>86400 s ahead, custody.rs:699
    Note over OW: at most 16 open windows per key,<br/>custody.rs:710
    OW-->>CTL: boot id
    PX->>SN: method, url, payload hash, lease
    Note over SN: method GET HEAD PUT or DELETE,<br/>payload only for PUT, custody.rs:815
    SN->>SN: URL is key origin plus owner pod path, not ACL (custody.rs:837)
    SN->>SN: key enabled and not halted (custody.rs:838)
    SN->>SN: window for this lease still open (custody.rs:842)
    SN->>SN: kind 27235 event with random nonce (custody.rs:853)
    SN-->>PX: Authorization Nostr base64
    CTL->>OW: close_window (signer_client.rs:504)
```

**What it shows.** The life of one signing permission. The controller opens a window for a lease with an expiry. The proxy asks for signatures while the window is open, and the signer checks method, URL, key state and window on every request, under the key's own lock.

**Why it is this way.** The window bounds what a stolen proxy credential can do in time, and the URL check bounds it in space. Administration takes the key's lock ahead of waiting signing requests, so a disable waits for the one signature being made and never for the queue (`crates/stratum-signer/src/custody.rs:246`).

**Invariant:** a URL with a query or fragment, another owner's pod, or an ACL path is refused as outside the pod (`crates/stratum-signer/src/custody.rs:1162`).

## ND-06.5 Keymove migration

```mermaid
stateDiagram-v2
    [*] --> Inspect: keymove state and keys
    Inspect --> Refused: other key material in state, or damaged keys
    Inspect --> NothingToMove: no keystore in state and one node key in keys
    Inspect --> Copy: keystore in state and keys empty
    Inspect --> Compare: keystore in state and same node already in keys
    Inspect --> Conflict: a different node key in keys
    Copy --> Compare: written exclusively
    Compare --> Conflict: bytes differ
    Compare --> Unlink: byte for byte equal
    Unlink --> Synced: source removed, both directories synced
    Synced --> [*]
    NothingToMove --> [*]
    note right of Copy
        keymove.rs:116 copies the source file's
        own bytes, not a re-encoding
    end note
    note right of Unlink
        a stop between copy and unlink is
        finished by the next run, keymove.rs:21
    end note
```

**What it shows.** The one-off move of a version 1 node key from the `state` volume into the `keys` volume. The copy is compared byte for byte before the source is removed, and an interrupted run is finished by running it again (outcomes `Moved`, `SourceRemoved`, `AlreadyMoved`).

**Why it is this way.** The controller refuses to start while any key file remains in the state directory (ND-01.2), so the move is the only path from the old layout to the new one. A different key already present in `keys` is a conflict, never an overwrite.

**Invariant:** the source is unlinked only after the copy has been read back and compared (`crates/stratum-signer/src/keymove.rs:172`, unlink at `crates/stratum-signer/src/keymove.rs:181`).

**Drift:** the crate documentation says the version 1 `NodeSigner` stays "for the controller until it is wired to the sockets, and for reading version 1 keystores during the move and a restore" (`crates/stratum-signer/src/lib.rs:20`), while the controller talks to the signer over its sockets (`crates/stratum-controller/src/signer_client.rs:228`), restores through the version 2 `import_keystore` (`crates/stratum-controller/src/restore.rs:755`), and names `NodeSigner` only in tests; its boot guard `legacy_key_material` reads directory entries, not `NodeSigner` (`crates/stratum-signer/src/keymove.rs:377`).

## ND-06.6 Secret records per application

```mermaid
flowchart TB
    CL["member's client encrypts a value with age<br/>to the signer's recipient<br/>secrets.rs:4"]
    SET["admin route: set secret<br/>secret_ops.rs:128"]
    REC["record = Authorization header line<br/>and request body line, as received<br/>secrets.rs:8"]
    NAME["name grammar a-z then a-z 0-9 _ up to 32<br/>secrets.rs:21"]
    STORE["secrets volume: identity, then pk and name<br/>secrets.rs:14"]
    REL["app route: release for an enabled key<br/>with an open window<br/>secret_ops.rs:305"]
    DEL["delete, and removal on destroy<br/>secret_ops.rs:236"]
    CL --> SET --> NAME --> REC --> STORE
    STORE --> REL
    STORE --> DEL
```

**What it shows.** Secrets a job may be given. The signer keeps the two texts it received, the signed header and the body that holds the `age` file, so that anyone holding a record can see the member's signature over exactly that ciphertext. A release needs an enabled key and an open window for the lease, the same as a signature.

**Why it is this way.** Nothing here is an envelope: no format of the signer's own is added. The names are checked before they become file names, so a name is never a path (`crates/stratum-signer/src/secrets.rs:21`).

**Invariant:** destroying a key removes its secret records before the key file (`crates/stratum-signer/src/custody.rs:575`).
