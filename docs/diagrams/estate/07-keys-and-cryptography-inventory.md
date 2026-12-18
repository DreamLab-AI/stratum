---
id: ES-07
title: Keys and cryptography inventory
area: estate
governing: [docs/design/ADR.md]
adrs: [D10, D14]
sources:
  - docs/design/ADR.md
  - deploy/compose.yml
  - crates/stratum-node-core/src/schnorr.rs
  - crates/stratum-node-core/src/secret.rs
  - crates/stratum-node-core/src/sessions.rs
  - crates/stratum-node-core/Cargo.toml
  - crates/stratum-signer/src/keys.rs
  - crates/stratum-signer/src/keystore.rs
  - crates/stratum-signer/src/custody.rs
  - crates/stratum-signer/src/nip44.rs
  - crates/stratum-signer/src/archive.rs
  - crates/stratum-signer/src/backup.rs
  - crates/stratum-federation/src/tls.rs
  - crates/stratum-work-wire/src/lease.rs
verified_commit: 131594a05271fee5127352597ceefc3213fb4328
---
## For developers

This topic lists every key and cryptographic primitive the node uses, where each key lives, who may use it, and how the code lines up with the posture decision D14 (`docs/design/ADR.md:53`). The identity decision D10 fixes the principal as the estate's `did:nostr` (`docs/design/ADR.md:34`). The code builds no primitive of its own: signatures are `k256` BIP-340 behind a small adapter (`crates/stratum-node-core/src/schnorr.rs:1-5`), archives are `age`, transport is `rustls` with `aws-lc-rs`, and hashes are `sha2` and `subtle`.

It covers the files named in its sources. It does not cover the pod server's own cryptography, the `stratum-rvf` sidecar's `ed25519` and witness chain, or the TLS that the public origin's terminator applies.

## For the business

The node holds a small number of secrets. Its own identity key and one key per installed application live in a locked service with no network. Members' keys never come to the node. Backups of the key store are sealed so that only an operator-chosen recipient can open them, and the sealing is built to resist a future quantum computer. Messages between two nodes travel inside an encrypted tunnel and are encrypted again inside it. Background jobs carry a one-time secret that the node stores only as a fingerprint. The design records one honest limit: the signature scheme that identifies people and nodes has no quantum-safe form, and the record says what is done around it.

## ES-07.1 Key inventory and custody

```mermaid
flowchart TB
    subgraph SIG["Signer process, no network"]
        NK["node key, secp256k1 BIP-340<br/>crates/stratum-signer/src/keys.rs:9"]
        AK["application keys, one per installation, up to 4096<br/>crates/stratum-signer/src/keys.rs:59"]
        REC["export recipients file, age1pq1 lines<br/>crates/stratum-signer/src/keys.rs:6"]
        ID["signer's own post-quantum age identity<br/>deploy/compose.yml:161"]
    end
    subgraph FILE["On disk"]
        FMT["one file per key, mode 0600, replaced whole<br/>crates/stratum-signer/src/keys.rs:24"]
        MODE["a key file with any other mode bits is refused<br/>crates/stratum-signer/src/keystore.rs:292"]
    end
    subgraph MEM["In memory"]
        ZS["secret held in a zeroising buffer<br/>crates/stratum-signer/src/keystore.rs:62"]
        NSK["NostrSecretKey: no Clone, Serialize or Display<br/>crates/stratum-node-core/src/secret.rs:22"]
    end
    LS["lease secret, 32 random bytes, hash stored<br/>crates/stratum-work-wire/src/lease.rs:79"]
    TEN["tenant sovereign keys, never on the node<br/>docs/design/ADR.md:24"]
    TLSK["federation TLS server certificate and key, from PEM files<br/>crates/stratum-federation/src/tls.rs:113"]
    NK --> FMT
    AK --> FMT
    FMT --> MODE
    NK --> ZS
    AK --> ZS
    ZS --> NSK
    REC --> ID
```

**What it shows.** Two classes of key sit in the signer's keys directory: the node key and the application keys, each in its own file named by public key. They are held at rest as a text record with the secret as hex, protected by file mode 0600 and by being on a volume only the signer mounts (`crates/stratum-signer/src/keys.rs:13-22`, `deploy/compose.yml:159`). In memory the secret is held in buffers that are cleared on drop, and the key type has no way to print or copy the secret (`crates/stratum-node-core/src/secret.rs:22-26`). Tenant keys do not appear at all (`docs/design/ADR.md:24`).

**Why it is this way.** Every write is a whole-file replacement through an open directory handle, created exclusively with mode 0600, synced, renamed over the final name, and the directory is synced, so a crash leaves the old record or the new one (`crates/stratum-signer/src/keys.rs:24-29`).

**Debt:** the secret key at rest is hex text in a file with no encryption of its own, so its protection is the volume mount and the mode (`crates/stratum-signer/src/keys.rs:14-15`, `crates/stratum-signer/src/keystore.rs:57`). Zeroising is documented as best effort: copies on the stack while parsing are not all reachable (`crates/stratum-node-core/src/secret.rs:24-26`).

**Invariant:** a key file whose mode has any bit beyond 0600 is refused when it is read (`crates/stratum-signer/src/keystore.rs:292`).

## ES-07.2 The signing window life

```mermaid
stateDiagram-v2
    [*] --> Enabled: key created, state enabled
    Enabled --> WindowOpen: open_window for a lease
    WindowOpen --> WindowOpen: sign_nip98 within the window
    WindowOpen --> Enabled: window ends or close_window
    WindowOpen --> Halted: disable or destroy
    Enabled --> Halted: disable or destroy
    Halted --> Enabled: enable at a newer revision
    Halted --> [*]: destroy, record unlinked
    Enabled --> Enabled: signer restart closes every window
    note right of WindowOpen
        until in the future, at most one day ahead,
        at most 16 windows per key
        crates/stratum-signer/src/custody.rs:699
    end note
    note right of Halted
        windows and released secrets cleared in memory
        before the write
        crates/stratum-signer/src/custody.rs:552
    end note
    note right of Enabled
        windows live in a map in memory only
        crates/stratum-signer/src/custody.rs:125
    end note
```

**What it shows.** A key signs only inside a window opened for one lease. The window is a time bound in memory, at most one day ahead and at most 16 per key (`crates/stratum-signer/src/custody.rs:40-44`). A signature request is refused unless the key is enabled and not halted and a window exists for the request's lease (`crates/stratum-signer/src/custody.rs:838-846`). Disable and destroy halt the key at once, clear its windows and released secrets in memory, and apply before the write, so a failed write does not leave the key signing (`crates/stratum-signer/src/custody.rs:549-554`).

**Why it is this way.** A restart of the signer therefore closes every window until the controller reopens it, which is the reason the pod proxy treats a missing window as retryable (`crates/stratum-signer/src/custody.rs:125`).

**Invariant:** the node key can never be given a window or sign as an application key: a request for the node's own public key is answered as an unknown key or a disabled key (`crates/stratum-signer/src/custody.rs:683`, `crates/stratum-signer/src/custody.rs:827`).

## ES-07.3 Encrypted archive export

```mermaid
sequenceDiagram
    autonumber
    participant OP as operator or controller
    participant PQ as PqRecipient<br/>crates/stratum-signer/src/backup.rs:59
    participant AW as ArchiveWriter new<br/>crates/stratum-signer/src/archive.rs:70
    participant AG as age Encryptor
    participant AR as ArchiveReader new<br/>crates/stratum-signer/src/archive.rs:142
    OP->>PQ: parse each recipient string
    PQ-->>OP: accepted only if age1pq1, hybrid ML-KEM-768 with X25519 (backup.rs:47)
    OP->>AW: write with a list of recipients
    AW->>AW: refuse an empty list or more than 32 (archive.rs:71)
    AW->>AG: with_recipients, wrap_output (archive.rs:80)
    AG-->>OP: stream of age v1 ciphertext
    OP->>AW: finish writes the last chunk (archive.rs:97)
    OP->>AR: restore with a post-quantum identity
    AR->>AG: decrypt with one identity, header stanza count bounded (archive.rs:189)
    AG-->>AR: plaintext stream, or wrong identity
    Note over AW: INVARIANT: nothing here invents an envelope, plain age v1,<br/>crates/stratum-signer/src/archive.rs:7
```

**What it shows.** The only way to build a recipient list is to parse recipient strings into a type that refuses classical X25519, tagged, SSH and plugin recipients (`crates/stratum-signer/src/backup.rs:44-48`). The writer refuses an empty list or more than 32 recipients and streams ciphertext without holding a multi-gigabyte pod archive in memory (`crates/stratum-signer/src/archive.rs:5-8`). Dropping the writer without finishing leaves a truncated file that fails to decrypt (`crates/stratum-signer/src/archive.rs:26-28`).

**Why it is this way.** D14 requires post-quantum hybrid `age` recipients only and says never to fall back to a classical recipient or implement the recipient type in this repository (`docs/design/ADR.md:60`).

**Invariant:** the header of an archive being read may hold at most one stanza per recipient plus age's one grease stanza (`crates/stratum-signer/src/archive.rs:24`, `crates/stratum-signer/src/archive.rs:188`).

## ES-07.4 Federation TLS and payload layers

```mermaid
flowchart TB
    subgraph TRANSPORT["Transport: TLS 1.3, rustls with aws-lc-rs"]
        KX["X25519MLKEM768 put first in the group list<br/>crates/stratum-federation/src/tls.rs:68"]
        REST["the provider's other groups kept after it<br/>crates/stratum-federation/src/tls.rs:69"]
        V13["TLS 1.3 only, client and server<br/>crates/stratum-federation/src/tls.rs:99"]
        NOCA["no client authentication, server certificate from PEM<br/>crates/stratum-federation/src/tls.rs:128"]
        HI["HandshakeInfo records the negotiated group<br/>crates/stratum-federation/src/tls.rs:29"]
    end
    subgraph PAYLOAD["Payload: NIP-59 gift wrap inside the signer"]
        CK["conversation key: secp256k1 ECDH then HKDF extract with salt nip44-v2<br/>crates/stratum-signer/src/nip44.rs:53"]
        MK["message keys: HKDF expand to ChaCha20 key, nonce and HMAC key<br/>crates/stratum-signer/src/nip44.rs:79"]
        ENC["ChaCha20 stream and HMAC-SHA256 over padded message<br/>crates/stratum-signer/src/nip44.rs:131"]
        MAC["MAC compared in constant time before decrypt<br/>crates/stratum-signer/src/nip44.rs:166"]
        VEC["published NIP-44 test vectors in the test module<br/>crates/stratum-signer/src/nip44.rs:199"]
    end
    KX --> REST --> V13 --> NOCA --> HI
    CK --> MK --> ENC --> MAC
    VEC -.-> ENC
```

**What it shows.** Two layers. The transport is TLS 1.3 with the hybrid ML-KEM group placed first. The payload inside it is a NIP-44 version 2 message built from `k256` ECDH, HKDF-SHA256, ChaCha20 and HMAC-SHA256, with padding and a constant-time MAC check before decryption (`crates/stratum-signer/src/nip44.rs:1-3`, `crates/stratum-signer/src/nip44.rs:166`).

**Why it is this way.** D14 says a recorded wrap becomes readable if the curve falls and that Nostr offers no alternative, so payloads carry no secrets and the relay link runs over hybrid-key-exchange TLS (`docs/design/ADR.md:61`).

**Tension:** D14 says the relay link between nodes runs over hybrid-key-exchange TLS (`docs/design/ADR.md:61`), while the code only prefers the hybrid group and keeps every other group after it (`crates/stratum-federation/src/tls.rs:69-73`), so a peer without ML-KEM negotiates a classical group and the handshake still succeeds. The negotiated group is recorded in `HandshakeInfo` and the cited file does not refuse a classical one (`crates/stratum-federation/src/tls.rs:29-35`).

**Open:** the NIP-44 composition is written in this repository from `hkdf`, `chacha20` and `hmac` and checked against the published vectors (`crates/stratum-signer/src/nip44.rs:7-9`, `crates/stratum-signer/src/nip44.rs:199`), and the cited files name no maintained NIP-44 crate it could use instead.

## ES-07.5 Lease secret handling

```mermaid
flowchart TB
    GEN["generate: 32 random bytes, zeroised on a failed draw<br/>crates/stratum-work-wire/src/lease.rs:79"]
    HEX["shown as 64 lower-case hex, once, in a zeroising string<br/>crates/stratum-work-wire/src/lease.rs:106"]
    HASH["only the SHA-256 is stored<br/>crates/stratum-work-wire/src/lease.rs:112"]
    PRES["job presents the hex as a Bearer value<br/>crates/stratum-work-wire/src/lease.rs:95"]
    CHK["verify_presented: malformed refused, then hash and ct_eq<br/>crates/stratum-work-wire/src/lease.rs:122"]
    RED["Debug and Display print redacted<br/>crates/stratum-work-wire/src/lease.rs:141"]
    MONO["not_after on the monotonic clock<br/>crates/stratum-work-wire/src/lease.rs:254"]
    GEN --> HEX
    GEN --> HASH
    HEX --> PRES --> CHK
    HASH --> CHK
    RED -.-> HEX
    MONO -.-> CHK
```

**What it shows.** The secret is random, not derived. The controller keeps only its hash, the job receives the hex and presents it, and the comparison hashes what was presented and compares the two hashes in constant time, after refusing anything that is not exactly 64 lower-case hex characters (`crates/stratum-work-wire/src/lease.rs:118-126`). The pod proxy applies this check on every lease socket request.

**Why it is this way.** A fast hash is enough here because the secret is 32 random bytes and not a human-chosen value. The type has no `Serialize` body and redacts itself in `Debug` and `Display` (`crates/stratum-work-wire/src/lease.rs:47-50`).

**Invariant:** the secret is compared only after a hash of the presented bytes, never as text, so a timing difference cannot reveal where two secrets first differ (`crates/stratum-work-wire/src/lease.rs:122-126`).

## ES-07.6 The D14 table against the code

```mermaid
flowchart TB
    R1["archive: post-quantum age recipients only<br/>docs/design/ADR.md:60"]
    C1["PqRecipient parse refuses classical<br/>crates/stratum-signer/src/backup.rs:47"]
    R2["TLS we open prefers X25519MLKEM768<br/>docs/design/ADR.md:58"]
    C2["group first in list, classical groups kept<br/>crates/stratum-federation/src/tls.rs:68"]
    R3["identity stays secp256k1 Schnorr<br/>docs/design/ADR.md:62"]
    C3["k256 BIP-340 only, aux randomness checked<br/>crates/stratum-node-core/src/schnorr.rs:47"]
    R4["capability tokens EdDSA JWS from an allowlist<br/>docs/design/ADR.md:63"]
    C4["no source file under crates names EdDSA or JWS"]
    R5["no AES-128, SHA-1 or MD5 anywhere<br/>docs/design/ADR.md:64"]
    C5["SHA-1 for the WebSocket accept key<br/>crates/stratum-node-core/src/sessions.rs:254"]
    R1 --> C1
    R2 --> C2
    R3 --> C3
    R4 --> C4
    R5 --> C5
```

**What it shows.** Two of five rows match the code outright: the archive and the identity scheme. The TLS row matches in wording only, one row has no counterpart in the cited code, and one row has a stated exception. The BIP-340 adapter refuses to return a signature unless `k256` drew its auxiliary randomness exactly once as one 32-byte request, so a dependency change cannot silently sign with other data (`crates/stratum-node-core/src/schnorr.rs:47-52`).

**Why it is this way.** D14 keeps secp256k1 identity because it has no post-quantum form and a forgery needs the break to exist at the time of use (`docs/design/ADR.md:62`). The capability-token row states the intended algorithm choice (`docs/design/ADR.md:63`).

**Drift:** D14 says there is no SHA-1 anywhere (`docs/design/ADR.md:64`), while the sessions module computes the RFC 6455 WebSocket accept value with SHA-1 (`crates/stratum-node-core/src/sessions.rs:254`), and the node-core manifest declares the crate (`crates/stratum-node-core/Cargo.toml:33`).

**Tension:** D14's symmetric row names ChaCha20-Poly1305 (`docs/design/ADR.md:64`), while its federation row names NIP-44 (`docs/design/ADR.md:61`), whose cipher is ChaCha20 with HMAC-SHA256 (`crates/stratum-signer/src/nip44.rs:1-2`).

**Open:** the table row for capability tokens names an algorithm allowlist and a move to ML-DSA-65 (`docs/design/ADR.md:63`), and a search of the crates at this commit finds no code that issues or checks a JWS, so the row has no implementation to compare.

**Debt:** D14's residual risk, that a break of secp256k1 lets an attacker who can reach the origin forge a request as any tenant, is stated in the record and compensated by network reach and not removed (`docs/design/ADR.md:67`).
