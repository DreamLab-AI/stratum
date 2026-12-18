---
id: OP-07
title: The RVF sidecar
area: operations
governing: [docs/guides/rvf-exports.md, sidecars/stratum-rvf/README.md, docs/design/ADR.md]
adrs: [D05]
sources:
  - sidecars/stratum-rvf/src/lib.rs
  - sidecars/stratum-rvf/src/main.rs
  - sidecars/stratum-rvf/src/pack.rs
  - sidecars/stratum-rvf/src/serve.rs
  - sidecars/stratum-rvf/src/verify.rs
  - sidecars/stratum-rvf/src/pin.rs
  - sidecars/stratum-rvf/src/confine.rs
  - sidecars/stratum-rvf/src/record.rs
  - sidecars/stratum-rvf/src/error.rs
  - sidecars/stratum-rvf/src/exit.rs
  - sidecars/stratum-rvf/Cargo.toml
verified_commit: 131594a05271fee5127352597ceefc3213fb4328
---

## For developers

`stratum-rvf` packs JSON-lines records into one signed `.rvf` store, writes a separate pin record beside it, verifies the pair offline, and serves the two operations as an MCP server on a Unix socket. It adds no cryptography and no file format: signing and verification belong to the `rvf-runtime` and `rvf-crypto` crates (`sidecars/stratum-rvf/src/lib.rs:11`). Three facts about that library shape the design. A signature proves who wrote a store, not that it is the newest state or that its tail is whole, so those facts live in the pin record outside the file. The runtime re-signs the whole manifest at every append, so one pack is capped at 1,000 records. The runtime takes the signing key as raw bytes, so each pack generates a key, signs, and drops it; no long-lived key exists (`sidecars/stratum-rvf/src/lib.rs:12`).

The sidecar is a Cargo workspace of its own, with its own lock file and supply-chain policy, because the RVF crates carry a licence and an advisory the root workspace does not accept (`sidecars/stratum-rvf/Cargo.toml:14`). It runs under the hub as a per-connection server (the hub is OP-06) and the D05 package model governs how it is offered to workspaces.

## For the business

An export of a member's records can be sealed so that a later reader can prove who made it, that nothing was added or dropped from the end, that it is not an older copy swapped in, and that the file has not changed by a single byte. The seal has two parts: the signed file, and a small receipt kept beside it. The receipt, not the file, says what the newest state should be.

The same operations are available to a workspace through a local socket, limited to one folder and to a handful of connections. A receipt that nobody has independently confirmed proves only that the file matches itself; the documentation says so plainly.

## OP-07.1 Pack to serve to verify

```mermaid
flowchart TB
    IN["JSON-lines records:<br/>namespace, key, value<br/>record.rs:41"]
    LIM["at most 1,000 records, 255-byte keys,<br/>16 MiB values, no duplicate keys<br/>record.rs:21"]
    PACK["pack: temp files, then rename both<br/>pack.rs:51"]
    STORE["signed .rvf store"]
    PIN["pin record: hash, size, epoch, witness head,<br/>count, signer, runtime<br/>pin.rs:42"]
    VER["verify: store and pin together<br/>verify.rs:36"]
    SERVE["serve: rvf_pack and rvf_verify over a Unix socket<br/>serve.rs:126"]
    CLI["command line: pack, verify, serve<br/>main.rs:48"]
    OUT["Verified, or a plain-language refusal with an exit code<br/>exit.rs:28"]
    IN --> LIM --> PACK
    PACK --> STORE
    PACK --> PIN
    STORE --> VER
    PIN --> VER
    VER --> OUT
    CLI --> PACK
    CLI --> VER
    CLI --> SERVE
    SERVE --> PACK
    SERVE --> VER
```

**What it shows.** The three entries (command line, MCP socket, library) and the two operations behind them. `pack` writes the store and the pin together; `verify` takes both and returns a verified pin or a refusal.

**Why it is this way.** Pack builds the store and pin under temporary names beside their destinations and renames both only when the store has been written, a pin described from it, and a verification of the pair has passed, so a failure leaves neither file (`sidecars/stratum-rvf/src/pack.rs:104`, `sidecars/stratum-rvf/src/pack.rs:84`). By default it refuses to overwrite either file, and it refuses the same path for both (`sidecars/stratum-rvf/src/pack.rs:58`, `sidecars/stratum-rvf/src/pack.rs:61`).

**Invariant:** `pack` re-verifies its own output with the same `verify` before it places the files (`sidecars/stratum-rvf/src/pack.rs:104`).

## OP-07.2 Witness chain

```mermaid
sequenceDiagram
    participant PK as pack<br/>pack.rs:104
    participant RT as rvf-runtime store
    participant PN as pin<br/>pin.rs:207
    participant VF as verify<br/>verify.rs:36
    PK->>PK: random 32-byte signing key, zeroised on drop (pack.rs:106)
    PK->>RT: create_signed store (pack.rs:104)
    loop each record
        PK->>RT: append record segment, type 0xC0 (pack.rs:104)
    end
    PK->>RT: close, which writes a witness segment (pack.rs:104)
    PK->>PN: describe the store (pin.rs:207)
    PN->>RT: open under the Strict policy, signer trusted (pin.rs:139)
    RT-->>PN: epoch, newest witness hash, record count (pin.rs:159)
    PN-->>PK: Pin with the file digest
    VF->>RT: open with the pin's signer and epoch floor (verify.rs:43)
    RT-->>VF: epoch, witness head, count
    VF->>VF: compare epoch, witness head, count, then file digest (verify.rs:56)
```

**What it shows.** How the pin ties to the store's witness chain. Packing records the newest witness hash and the manifest epoch in the pin. Verifying reopens the store with the pin's key as the only trusted signer and the pin's epoch as the floor, then compares the epoch, the witness head and the record count with the pin, and last the whole-file digest.

**Why it is this way.** A witness chain proves order inside a file, and the pin is what makes a truncated or rolled-back file detectable, as the node's audit-log tail hash does in a backup manifest (documented at `sidecars/stratum-rvf/src/lib.rs:14`). The `rvf-runtime` version is pinned exactly because the format is young and one release shipped a writer that its own verifier rejected; a bump is a deliberate change that reruns the witness-chain test (`sidecars/stratum-rvf/Cargo.toml:27`).

**Invariant:** a store with a record whose key appears twice is refused, comparing the number of stored segments with the number of live ones (`sidecars/stratum-rvf/src/pin.rs:152`).

**Debt:** `RUNTIME` names one runtime version as a string inside the pin, and the Cargo pin names it again, so a bump has two places to change (`sidecars/stratum-rvf/src/pin.rs:24`, `sidecars/stratum-rvf/Cargo.toml:31`).

## OP-07.3 Confinement rules

```mermaid
flowchart TB
    ARG["a path argument from an MCP caller"]
    MAL{"empty, NUL byte, or a dot-dot component?<br/>confine.rs:32"}
    REL["relative: joined to the root,<br/>never the current directory<br/>confine.rs:6"]
    EX{"must exist?"}
    CAN["canonicalise, following links,<br/>result must be inside the root and a file<br/>confine.rs:129"]
    NEW["create: parent canonicalised and inside the root,<br/>last component a plain name,<br/>an existing entry must not be a link<br/>confine.rs:154"]
    REF["refused, naming the cause<br/>confine.rs:32"]
    OKP["confined path"]
    SOCK["socket: mode 0600 before it has its name,<br/>one root, up to 8 connections, request line 64 KiB,<br/>idle 600 s, packs one at a time<br/>serve.rs:377"]
    ARG --> MAL
    MAL -- yes --> REF
    MAL -- no --> REL --> EX
    EX -- yes --> CAN
    EX -- no --> NEW
    CAN -- outside --> REF
    NEW -- outside --> REF
    CAN --> OKP
    NEW --> OKP
    OKP --> SOCK
```

**What it shows.** How a caller's path becomes a path the sidecar will open. Absolute paths are accepted only inside the root, links are followed and the result checked, and a path to be created has its parent checked the same way.

**Why it is this way.** The sidecar is offered to workspaces that may be adversarial, so every path is confined to one directory and there is no network code: the only listener is the Unix socket (`sidecars/stratum-rvf/src/serve.rs:14`). Packs run one at a time because a pack writes beside its destination under fixed temporary names (`sidecars/stratum-rvf/src/serve.rs:164`).

**Tension (path-name confinement vs a racing writer):** confinement checks a path and then uses it in two steps, so a process that can rename directories inside the root between them can still win a race; the module states this as a limit of confinement by path name without `openat2` and says the root should be a directory only the operator and the sidecar write (`sidecars/stratum-rvf/src/confine.rs:21`, `sidecars/stratum-rvf/src/confine.rs:22`).

## OP-07.4 Pin and refusal cases

```mermaid
flowchart TB
    START["verify store and pin<br/>verify.rs:36"]
    PU{"pin readable and well-formed?<br/>verify.rs:37"}
    OPEN{"store opens under Strict with the pin's signer?<br/>pin.rs:139"}
    EPOCH{"epoch at or above the pin's floor?<br/>pin.rs:134"}
    TAIL{"signed to the end?<br/>pin.rs:165"}
    DUP{"every key unique?<br/>pin.rs:152"}
    FIELDS{"epoch, witness head, count equal the pin?<br/>verify.rs:56"}
    DIG{"file digest and size equal the pin?<br/>verify.rs:75"}
    OK["Verified, exit 0<br/>exit.rs:28"]
    R73["73 pin invalid<br/>exit.rs:50"]
    R66["66 bad signature, or 71 unknown signer<br/>exit.rs:36"]
    R67["67 rolled back<br/>exit.rs:38"]
    R68["68 unsigned tail<br/>exit.rs:40"]
    R70["70 duplicate keys<br/>exit.rs:44"]
    R69["69 pin mismatch<br/>exit.rs:42"]
    R65["65 digest mismatch<br/>exit.rs:34"]
    START --> PU
    PU -- no --> R73
    PU -- yes --> OPEN
    OPEN -- no --> R66
    OPEN -- yes --> EPOCH
    EPOCH -- no --> R67
    EPOCH -- yes --> TAIL
    TAIL -- no --> R68
    TAIL -- yes --> DUP
    DUP -- no --> R70
    DUP -- yes --> FIELDS
    FIELDS -- no --> R69
    FIELDS -- yes --> DIG
    DIG -- no --> R65
    DIG -- yes --> OK
```

**What it shows.** The order of the verification checks and the exit status each refusal carries. Each status is distinct, so a caller can tell a swapped older copy (67) from a damaged one (72), an altered file (65) from a wrong signer (71), and a refusal of the input (74) from a usage error (64).

**Why it is this way.** Every refusal has a stable code and a plain-language message, and no variant of the error carries text from the input, so a result is safe to log (`sidecars/stratum-rvf/src/exit.rs:66`). Pack input problems map to `rvf_input_refused` with status 74 and existing-file or same-path problems to a usage status 64 (`sidecars/stratum-rvf/src/exit.rs:85`).

**Open:** a pin without a statement from a person that they made it proves integrity against itself only (`sidecars/stratum-rvf/src/lib.rs:22`); nothing in the sidecar records who made a pin or where a verifier should obtain one it can trust.

## OP-07.5 Why it has its own workspace

```mermaid
flowchart TB
    ROOT["root workspace: supply-chain policy"]
    RVF["stratum-rvf: workspace of its own<br/>Cargo.toml:17"]
    WHY["RVF crates bring a licence and an advisory<br/>the root policy does not accept<br/>Cargo.toml:14"]
    PINV["runtime pinned exactly: rvf-runtime and rvf-types<br/>Cargo.toml:31"]
    LOCK["own lock file and own policy beside the crate"]
    NOUNS["unsafe code forbidden; missing docs warn<br/>Cargo.toml:44"]
    REL["release profile: thin LTO, stripped, panic abort<br/>Cargo.toml:81"]
    NOPUB["publish = false: not a published crate<br/>Cargo.toml:12"]
    ROOT -. excludes .-> RVF
    WHY --> RVF
    RVF --> PINV
    RVF --> LOCK
    RVF --> NOUNS
    RVF --> REL
    RVF --> NOPUB
```

**What it shows.** The reasons the sidecar stands apart from the root workspace and what it keeps. It carries its own lock file and its own policy file, exact version pins for the format crates, and the same safety lints as the rest of the repository.

**Why it is this way.** The root workspace's policy does not accept the RVF crates' licence or one of their advisories, and a narrower exception here is better than widening the shared lists (`sidecars/stratum-rvf/Cargo.toml:14`). The sidecar's version is bumped by hand, because it is not a member of the root workspace (this is why the lock refresh script checks it separately, OP-05.5).

**Invariant:** `unsafe_code` is forbidden in the crate (`sidecars/stratum-rvf/src/lib.rs:42`, `sidecars/stratum-rvf/Cargo.toml:44`).
