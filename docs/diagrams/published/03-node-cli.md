---
id: PUB-03
title: The stratum operator client
area: published
governing: [docs/expectations/step-1.md, docs/design/ADR.md, crates/stratum-node-cli/README.md]
adrs: [D02, D08, D12, D14]
sources:
  - crates/stratum-node-cli/Cargo.toml
  - crates/stratum-node-cli/README.md
  - crates/stratum-node-cli/src/main.rs
  - crates/stratum-node-cli/src/lib.rs
  - crates/stratum-node-cli/src/exit.rs
  - crates/stratum-node-cli/src/error.rs
  - crates/stratum-node-cli/src/session.rs
  - crates/stratum-node-cli/src/setup.rs
  - crates/stratum-node-cli/src/client.rs
  - crates/stratum-node-cli/src/url.rs
  - crates/stratum-node-cli/src/wire.rs
  - crates/stratum-node-cli/src/key.rs
  - crates/stratum-node-cli/src/private_file.rs
  - crates/stratum-node-cli/src/token.rs
  - crates/stratum-node-cli/src/resume.rs
  - crates/stratum-node-cli/src/redact.rs
  - crates/stratum-node-cli/src/output.rs
  - crates/stratum-node-cli/src/changes.rs
  - crates/stratum-controller/src/main.rs
  - crates/stratum-controller/src/api/error.rs
  - docs/expectations/step-1.md
verified_commit: d93cefc7c7cf8264b0d3ad6f0f49bdf1e9eee134
---
## For developers

`stratum-node-cli` is the published crate that installs the `stratum` binary: the operator's client for a node's loopback API. It holds the operator's Nostr key and never the node key; the only node-side file it reads is the bootstrap token the operator points it at (`crates/stratum-node-cli/src/lib.rs:6`). It depends on exactly two sibling crates, `stratum-node-core` and `stratum-node-config` (`crates/stratum-node-cli/Cargo.toml:28`, `crates/stratum-node-cli/Cargo.toml:29`), which is what lets it install from crates.io on any Unix machine and why the offline commands that need the store and signer live in `stratumd` instead (`docs/expectations/step-1.md:98`).

`src/main.rs` only parses the command line with `clap` and hands each subcommand to a method on `Session` (`crates/stratum-node-cli/src/main.rs:260`); everything testable lives in the library. Every authenticated request is signed with `NostrSecretKey::sign_request` over the exact URL, method and body bytes sent, with fresh auxiliary randomness (`crates/stratum-node-cli/src/client.rs:268`). Each failure is a `CliError` that maps to a stable exit code (`crates/stratum-node-cli/src/error.rs:128`).

After reading this topic you should be able to say which local checks the client applies before it signs anything during setup, how a lost claim response is recovered, how a backup response is verified before it is printed, which hosts the client will dial, and which of its guarantees rest on an unsigned `/readyz`.

Not covered here: the server side of each route (NODE-03), the claim body and signed-request types themselves (PUB-01), the schema and preview engine the client embeds (PUB-02), and the end-to-end claim and backup flows (FLOW-01, FLOW-02).

## For the business

`stratum` is the tool an operator installs on the machine that administers a node. It creates the operator's key, claims a freshly started node, changes its configuration with a preview-and-confirm step, records a checkpoint of the audit log and asks for backups.

It is deliberately suspicious of the node it talks to. Before the operator signs the claim that makes them administrator, the client works out for itself what configuration is being agreed to and refuses if the node disagrees; it checks that a backup really was signed by the node before reporting it. What it cannot do in this release is prove it is talking to the genuine node rather than an impostor that knows the node's public identity, because there is no encrypted, authenticated connection yet. An operator who skips the node-identity pin during setup trusts whatever answers on the local port with the one-time token that confers ownership.

Exit codes are stable and documented, so the tool can be scripted. Its output never shows the operator's secret key or the bootstrap token, even if a hostile node echoes the token back.

## PUB-03.1 What the crate is made of

```mermaid
flowchart TB
    MAIN["stratum binary, clap parsing only<br/>crates/stratum-node-cli/src/main.rs:241"]
    subgraph LIB["stratum_node_cli library"]
        SES["Session, one node, one key, one output<br/>crates/stratum-node-cli/src/session.rs:122"]
        SET["setup and its resume path<br/>crates/stratum-node-cli/src/setup.rs:77"]
        CLI["blocking HTTP client<br/>crates/stratum-node-cli/src/client.rs:105"]
        URL["LoopbackUrl<br/>crates/stratum-node-cli/src/url.rs:51"]
        KEY["operator key files<br/>crates/stratum-node-cli/src/key.rs:58"]
        TOK["BootstrapToken<br/>crates/stratum-node-cli/src/token.rs:43"]
        OUT["Output, sanitise and redact<br/>crates/stratum-node-cli/src/output.rs:128"]
        CHG["parse_changes, typed by the schema<br/>crates/stratum-node-cli/src/changes.rs:50"]
        EXIT["exit code table<br/>crates/stratum-node-cli/src/exit.rs:81"]
    end
    subgraph DEPS["published siblings only"]
        CORE["stratum-node-core<br/>crates/stratum-node-cli/Cargo.toml:28"]
        CONF["stratum-node-config<br/>crates/stratum-node-cli/Cargo.toml:29"]
    end
    MAIN --> SES
    SES --> SET
    SES --> CLI --> URL
    SES --> KEY
    SET --> TOK
    SES --> OUT
    SES --> CHG
    SES --> EXIT
    CHG --> CONF
    SET --> CONF
    KEY --> CORE
    CLI --> CORE
```

**What it shows.** A thin binary over a library whose only Stratum dependencies are the two other published crates. `stratum-node-config` is used twice: to type `--set` values by the schema, and to derive the initial configuration locally during setup.

**Why it is this way.** The contract change that made the CLI "a client only" (`docs/expectations/step-1.md:98`): a crate published to crates.io cannot depend on the unpublished store and signer. The crate refuses to build off Unix because key-file protection relies on Unix permission bits (`crates/stratum-node-cli/src/lib.rs:49`).

**Invariant:** the client and the node must be built on the same `stratum-node-config` version, because setup compares the node's preview with its own derivation byte for byte (`crates/stratum-node-cli/src/setup.rs:129`, `docs/expectations/step-1.md:108`).

## PUB-03.2 Commands and how each ends

```mermaid
flowchart TB
    P{"clap parse<br/>crates/stratum-node-cli/src/main.rs:242"}
    P -- "usage error" --> E64["exit 64, plain text even under --json<br/>crates/stratum-node-cli/src/main.rs:246"]
    P --> D["dispatch to Session<br/>crates/stratum-node-cli/src/main.rs:261"]
    D --> K["key generate, key show<br/>no network"]
    D --> ST["status<br/>crates/stratum-node-cli/src/session.rs:170"]
    D --> CF["config schema, show, preview, apply<br/>crates/stratum-node-cli/src/session.rs:311"]
    D --> SU["setup<br/>crates/stratum-node-cli/src/setup.rs:77"]
    D --> SC["sign-challenge, offline<br/>crates/stratum-node-cli/src/session.rs:510"]
    D --> AC["audit checkpoint<br/>crates/stratum-node-cli/src/session.rs:382"]
    D --> BK["backup<br/>crates/stratum-node-cli/src/session.rs:419"]
    ST --> SX["0 ready, 3 unconfigured, 4 degraded<br/>crates/stratum-node-cli/src/session.rs:175"]
    CF --> E6["6 previewed, not confirmed<br/>crates/stratum-node-cli/src/error.rs:141"]
    SU --> E7["7 a local check refused the answer<br/>crates/stratum-node-cli/src/error.rs:139"]
    BK --> E7
    D --> ERR["CliError to exit code<br/>crates/stratum-node-cli/src/error.rs:128"]
    ERR --> E1["1 local, 2 unreachable, 5 protocol"]
    ERR --> E10["10 to 20 one per server code<br/>21 unknown code<br/>crates/stratum-node-cli/src/exit.rs:94"]
```

**What it shows.** Seven command groups behind one `Session`; `status` encodes readiness in its exit code, and every failure path, local or remote, ends in one of a fixed set of codes. The `--json` flag shapes results and run-time errors but not `clap`'s own usage errors.

**Why it is this way.** The exit table is part of the public surface and "stable across releases" (`crates/stratum-node-cli/src/exit.rs:1`), so scripts can branch on it. The README states the `--json` limit for usage errors explicitly (`crates/stratum-node-cli/README.md:31`).

**Tension (contract vs CLI):** the contract's error-code list includes `request_timeout` 408 (`docs/expectations/step-1.md:139`), which the controller emits (`crates/stratum-controller/src/api/error.rs:78`), but the client's server-code table has no entry for it, so a timed-out request exits 21, "unknown server error code" (`crates/stratum-node-cli/src/exit.rs:94`).

**Invariant:** a command that needs the operator key fails with `MissingKeyFile` before touching the network (`crates/stratum-node-cli/src/session.rs:576`, exit 64 at `crates/stratum-node-cli/src/error.rs:130`).

## PUB-03.3 A fresh setup: what is checked before anything is signed

```mermaid
sequenceDiagram
    autonumber
    participant OP as operator
    participant SU as fresh_setup<br/>crates/stratum-node-cli/src/setup.rs:91
    participant LC as local derivation<br/>crates/stratum-node-cli/src/setup.rs:328
    participant ND as node API
    OP->>SU: setup with token file, optional set, optional expect-node
    SU->>SU: read token, parse changes, empty list allowed (:107)
    SU->>ND: GET readyz, unsigned (:110)
    SU->>SU: node DID equals expect-node if given (:111)
    SU->>SU: status unconfigured at revision 0, else refuse (:118)
    SU->>LC: seed text plus changes (:127)
    SU->>ND: unsigned preview of the same changes (:128)
    SU->>SU: node text and diff equal the local ones byte for byte (:129)
    SU->>ND: POST challenge for this key DID (:157)
    SU->>SU: check claim body, URL, method, nonce, expiry, base, config hash (:159)
    SU->>OP: show claim fields, ask or take yes (:169)
    SU->>SU: sign body verbatim, save resume file before sending (:181)
    SU->>ND: POST claim with token header (:186)
    Note over SU,ND: INVARIANT: config_sha256 must hash the locally derived text,<br/>crates/stratum-node-cli/src/setup.rs:395
```

**What it shows.** The order the code fixes: identity pin, state check, local derivation and comparison, challenge, claim-body checks, confirmation, save, send. Nothing is signed until every check has passed, and the signed request is on disk before it leaves the machine.

**Why it is this way.** Two round-3 contract changes. The first made the client recompute the previewed configuration from the seed and refuse unless the node's preview matches byte for byte, because the operator had been shown a diff but signed a hash of text supplied by the same untrusted response (`docs/expectations/step-1.md:108`). The second added the optional `--expect-node` (`docs/expectations/step-1.md:107`). The claim-body checks implement the contract rule that `config_sha256` is the SHA-256 of exactly the previewed text (`docs/expectations/step-1.md:143`).

**Tension (contract vs CLI):** `--expect-node` is the only defence against a local impostor on the port, but it compares against an unsigned `/readyz` (`crates/stratum-node-cli/src/setup.rs:110`, `crates/stratum-node-cli/src/setup.rs:111`), so an impostor that has learned the node DID passes the pin and receives the bootstrap token; the contract accepts this because Step 1 has no TLS (`docs/expectations/step-1.md:107`).

**Debt:** the pin is optional for `setup` (`crates/stratum-node-cli/src/main.rs:197`); without it the token goes to whatever answers on the loopback port, which the help text states but does not prevent (`crates/stratum-node-cli/src/main.rs:193`).

## PUB-03.4 The resume file: recovering a lost claim response

```mermaid
stateDiagram-v2
    [*] --> NoFile
    NoFile --> Saved: signed claim and token written 0600, exclusive
    Saved --> Sent: POST claim
    Sent --> Deleted: 2xx with matching administrator and node
    Sent --> Deleted: any 4xx, cannot succeed later
    Sent --> Kept: transport failure, protocol error or 5xx
    Kept --> Resent: rerun the same command
    Resent --> Sent: identical bytes, same token header
    Deleted --> [*]
    note right of Saved
        crates/stratum-node-cli/src/resume.rs:47
        token kept because the node deletes
        its token file once the claim commits
        crates/stratum-node-cli/src/resume.rs:21
    end note
    note right of Kept
        crates/stratum-node-cli/src/setup.rs:270
        4xx discard at
        crates/stratum-node-cli/src/setup.rs:275
    end note
```

**What it shows.** The resume file holds everything needed to resend the identical claim request, token included. It survives exactly the failures after which the node may already have committed, and is removed after success or a definite refusal.

**Why it is this way.** E1.8 requires that a client whose response was lost can repeat the same signed request and receive the stored result (`docs/expectations/step-1.md:50`), and the contract matches a repeat by event ID before any token or already-bound check (`docs/expectations/step-1.md:151`). The presence of the file alone selects the resume path (`crates/stratum-node-cli/src/setup.rs:84`).

**Invariant:** a resend never mixes a saved claim with a different key or claim URL: the claimant must be this key (`crates/stratum-node-cli/src/setup.rs:216`) and the saved URL must equal this client's claim URL (`crates/stratum-node-cli/src/setup.rs:203`).

**Open:** on the resume path `/readyz` is consulted only when `--expect-node` is given (`crates/stratum-node-cli/src/setup.rs:223`); a resend without the pin carries the saved token to whatever answers on the port. Is the pin meant to be required for a resend, as it is for `sign-challenge`?

## PUB-03.5 Offline signing with sign-challenge

```mermaid
flowchart TB
    U{"--url is an origin, or ends in<br/>the claim path?<br/>crates/stratum-node-cli/src/session.rs:516"}
    U -- "other path" --> R64["usage error, nothing signed<br/>crates/stratum-node-cli/src/session.rs:521"]
    U --> F["read claim body file, any mode, 64 KiB cap<br/>crates/stratum-node-cli/src/session.rs:525"]
    F --> PB["ClaimBody parse<br/>crates/stratum-node-cli/src/session.rs:530"]
    PB --> CL{"claimant is this key?<br/>crates/stratum-node-cli/src/session.rs:539"}
    CL -- "no" --> RF["refused, exit 7"]
    CL --> CH{"names --expect-node and not expired?<br/>crates/stratum-node-cli/src/session.rs:546"}
    CH -- "no" --> RF
    CH --> SG["sign POST for the claim URL<br/>crates/stratum-node-cli/src/session.rs:548"]
    SG --> PR["print Authorization value"]
    OPEN["OPEN: config hash and base revision<br/>are signed as issued, unchecked offline<br/>crates/stratum-node-cli/src/session.rs:491"]
    CH -.-> OPEN
```

**What it shows.** The air-gapped path for an operator whose key never touches the node's host. The expected node DID is a required argument supplied by the operator, never read from the file, and only the claim route can be signed.

**Why it is this way.** Round 3 found that offline signing compared the claim's node with itself; the contract change made `--expect-node` mandatory for `sign-challenge` (`docs/expectations/step-1.md:107`, `crates/stratum-node-cli/src/main.rs:97`). The README directs the operator to review the challenge response or use `setup` instead (`crates/stratum-node-cli/README.md:159`).

**Debt:** a substituted claim file for the right node and claimant but a different configuration is signed: offline there is no seed comparison, so the configuration hash and base revision the operator signs are whatever the file says (`crates/stratum-node-cli/src/session.rs:491`, `crates/stratum-node-cli/src/session.rs:492`).

## PUB-03.6 Backup: verifying the answer before printing it

```mermaid
flowchart TB
    RZ["GET readyz, node DID<br/>crates/stratum-node-cli/src/session.rs:427"]
    EX{"--expect-node given and different?<br/>crates/stratum-node-cli/src/session.rs:428"}
    EX -- "yes" --> RF["refused, nothing signed"]
    EX --> POST["signed POST backup with node and operation id<br/>crates/stratum-node-cli/src/session.rs:437"]
    POST --> V1["manifest is a valid signed event<br/>crates/stratum-node-cli/src/session.rs:438"]
    V1 --> V2["author is the readyz node DID<br/>crates/stratum-node-cli/src/session.rs:441"]
    V2 --> V3["kind 30078, NIP-78<br/>crates/stratum-node-cli/src/session.rs:448"]
    V3 --> V4["checkpoint text shape seq and 64 hex<br/>crates/stratum-node-cli/src/session.rs:454"]
    V4 --> V5["content stratum-backup v1, unknown fields refused<br/>crates/stratum-node-cli/src/wire.rs:150"]
    V5 --> V6["names this node<br/>crates/stratum-node-cli/src/session.rs:736"]
    V6 --> V7["signed audit_checkpoint equals response checkpoint<br/>crates/stratum-node-cli/src/session.rs:742"]
    V7 --> V8["files exactly stratum.db, stratum.toml, node-key.age<br/>crates/stratum-node-cli/src/session.rs:748"]
    V8 --> PRT["print directory, checkpoint, revision, event id<br/>crates/stratum-node-cli/src/session.rs:469"]
```

**What it shows.** Eight checks stand between the node's backup response and the operator's terminal. Every printed fact except the directory path comes from the signed manifest; the directory is the node's unsigned statement of where it wrote the files.

**Why it is this way.** The contract makes the signed manifest one of the two checkpoints held outside the node (`docs/expectations/step-1.md:35`), so the value the operator copies down has to be the signed one. The rustdoc states the unsigned-directory exception (`crates/stratum-node-cli/src/session.rs:409`). A fresh random operation ID is minted unless the operator passes one, because reusing an ID for a different outcome is a 409 (`docs/expectations/step-1.md:120`, `crates/stratum-node-cli/src/session.rs:807`).

**Invariant:** the client reads only manifest format version 1 and refuses any other before parsing the rest (`crates/stratum-node-cli/src/session.rs:726`).

**Open:** the per-file `sha256` and `size` in the manifest are parsed but not checked by the client, which leaves that to `stratumd restore` (`crates/stratum-node-cli/src/wire.rs:166`); nothing in the client confirms the files at the printed directory match the manifest it verified.

## PUB-03.7 Which hosts the client dials, and how

```mermaid
flowchart TB
    IN["--url or STRATUM_URL<br/>default loopback, port 7460<br/>crates/stratum-node-cli/src/main.rs:48"]
    H{"host is canonical 127.0.0.0/8 IPv4,<br/>[::1] or localhost?<br/>crates/stratum-node-cli/src/url.rs:172"}
    IN --> PS["http only, no user info,<br/>printable path, no query<br/>crates/stratum-node-cli/src/url.rs:135"]
    PS --> H
    H -- "no" --> RJ["refused, exit 64"]
    H --> CN["connect host: localhost becomes 127.0.0.1,<br/>no name lookup<br/>crates/stratum-node-cli/src/url.rs:84"]
    CN --> AG["agent: no proxy, no redirects,<br/>no compression, 30 s, 4 MiB body cap<br/>crates/stratum-node-cli/src/client.rs:113"]
    AG --> HD["Host is host and port as written,<br/>signed URL keeps localhost<br/>crates/stratum-node-cli/src/client.rs:162"]
    HD --> SAME{"request URL on this origin?<br/>crates/stratum-node-cli/src/client.rs:138"}
    SAME -- "no" --> LF["local failure, never dialled"]
```

**What it shows.** The client refuses every host the node's `Host` policy would refuse, never resolves a name, and sends a `Host` header from which the node rebuilds exactly the URL that was signed.

**Why it is this way.** The node verifies the signed `u` tag against `http://<Host><path>` (`docs/expectations/step-1.md:34`), and the contract widened `Host` to any `127.0.0.0/8` literal (`docs/expectations/step-1.md:104`). Dialling `localhost` as a literal keeps `/etc/hosts` or a resolver from sending the token off the machine (`crates/stratum-node-cli/src/url.rs:67`).

**Invariant:** a signed request is never replayed to another URL: proxies are off and redirects are capped at zero (`crates/stratum-node-cli/src/client.rs:114`, `crates/stratum-node-cli/src/client.rs:115`).

## PUB-03.8 Wire shapes the client reads and writes

```mermaid
classDiagram
    class ChallengeRequest {
        did DidNostr
        base_revision u64
        changes list of Change
        crates/stratum-node-cli/src/wire.rs:21
    }
    class ChallengeResponse {
        challenge_id ChallengeId
        claim_body String
        url String
        method String
        expires_at UnixTime
        crates/stratum-node-cli/src/wire.rs:86
    }
    class ApplyRequest {
        node DidNostr
        operation_id OperationId
        base_revision u64
        changes list of Change
        crates/stratum-node-cli/src/wire.rs:29
    }
    class Readyz {
        status String
        head_revision u64
        node_did DidNostr
        api_version u64
        crates/stratum-node-cli/src/wire.rs:45
    }
    class BackupManifest {
        format String
        format_version u64
        node_did DidNostr
        audit_checkpoint String
        files list of ManifestFile
        crates/stratum-node-cli/src/wire.rs:151
    }
    class ErrorEnvelope {
        error ErrorDetail
        errors list of ValidationEntry
        crates/stratum-node-cli/src/wire.rs:183
    }
    ChallengeRequest ..> ChallengeResponse : answered by
    ApplyRequest ..> Readyz : node taken from
```

**What it shows.** Requests are serialised once in a fixed field order and those exact bytes are signed and sent; responses ignore members they do not name, except the backup manifest, which refuses unknown fields. The `node` in every mutating request is the DID `/readyz` reported (`crates/stratum-node-cli/src/session.rs:344`).

**Why it is this way.** Signing the bytes sent avoids any re-serialisation mismatch (`crates/stratum-node-cli/src/wire.rs:3`); tolerating new response members keeps an older client readable against a node that adds one, such as `/readyz` `restored` and `image_digests`, which the client does not model (`docs/expectations/step-1.md:129`).

**Drift (wire.rs vs contract):** the client's comment says the contract does not say at which level an `invalid` error's `errors` sits, and reads both (`crates/stratum-node-cli/src/wire.rs:180`), while the contract now states that `errors` sits inside the `error` object (`docs/expectations/step-1.md:153`).

## PUB-03.9 Secret files and what the terminal can show

```mermaid
flowchart TB
    subgraph FILES["files read through one checked open"]
        RD["open once with O_NOFOLLOW, O_NONBLOCK, O_CLOEXEC,<br/>then type, mode, owner on the descriptor<br/>crates/stratum-node-cli/src/private_file.rs:86"]
        KF["key file and resume file: OwnerOnly<br/>crates/stratum-node-cli/src/key.rs:92"]
        TF["token file and claim body: any mode<br/>crates/stratum-node-cli/src/token.rs:59"]
        MB["mode check is group and other bits only<br/>crates/stratum-node-cli/src/private_file.rs:18"]
    end
    subgraph OUTP["everything written"]
        REG["token registered on read, hex any case<br/>and four base64 forms<br/>crates/stratum-node-cli/src/redact.rs:27"]
        SAN["node text has control characters escaped<br/>crates/stratum-node-cli/src/output.rs:178"]
        RED["every line passes redact<br/>crates/stratum-node-cli/src/output.rs:142"]
    end
    RD --> KF
    RD --> TF
    KF --> MB
    TF --> REG --> RED
    SAN --> RED
```

**What it shows.** Secret-bearing files are opened once and checked on the open descriptor, so a symbolic link or FIFO swapped in at the path is refused without blocking. The token, once read, is replaced by `<redacted>` in everything the process writes, including text a hostile node sends back.

**Why it is this way.** E1.12 requires that secret bytes never appear in CLI output, including error paths (`docs/expectations/step-1.md:54`). The operator key is never sent to the node, so it cannot be reflected, and is not registered for redaction (`crates/stratum-node-cli/src/redact.rs:9`).

**Drift (key.rs vs private_file.rs):** the key loader's rustdoc and the error message both say a mode "wider than 0600" is refused (`crates/stratum-node-cli/src/key.rs:87`, `crates/stratum-node-cli/src/private_file.rs:36`), but the check clears only group and other bits, so an owner-executable `0700` key file is accepted (`crates/stratum-node-cli/src/private_file.rs:101`).

**Drift (README vs stratumd):** the README tells the operator to read the node DID from a log line shaped `stratumd listening … node=did:nostr:…` (`crates/stratum-node-cli/README.md:89`); `stratumd` prints `listening on http://<addr> node <did>` with no `node=` (`crates/stratum-controller/src/main.rs:156`).

**Invariant:** a new key file is created exclusively with mode `0600` set at creation, so an existing file or link is never followed or overwritten (`crates/stratum-node-cli/src/private_file.rs:129`, `crates/stratum-node-cli/src/private_file.rs:130`).
