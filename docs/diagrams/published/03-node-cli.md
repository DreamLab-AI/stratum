---
id: PUB-03
title: The stratum operator client
area: published
governing: [docs/expectations/step-1.md, docs/expectations/step-2.md, docs/design/ADR.md, crates/stratum-node-cli/README.md]
adrs: [D02, D03, D04, D08, D12, D14]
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
  - crates/stratum-node-cli/src/admin.rs
  - crates/stratum-node-cli/src/join.rs
  - crates/stratum-node-cli/src/origin.rs
  - crates/stratum-node-cli/src/gate.rs
  - crates/stratum-node-cli/src/pod.rs
  - crates/stratum-node-cli/src/export.rs
  - crates/stratum-node-cli/src/listing.rs
  - crates/stratum-controller/src/main.rs
  - crates/stratum-controller/src/api/error.rs
  - docs/expectations/step-1.md
  - docs/expectations/step-2.md
verified_commit: ac0750dff26258985cff322e888502238b845356
---
## For developers

`stratum-node-cli` is the published crate that installs the `stratum` binary: the operator's client for a node's loopback API. It holds the operator's Nostr key and never the node key; the only node-side file it reads is the bootstrap token the operator points it at (`crates/stratum-node-cli/src/lib.rs:8`). It depends on exactly two sibling crates, `stratum-node-core` and `stratum-node-config` (`crates/stratum-node-cli/Cargo.toml:28`, `crates/stratum-node-cli/Cargo.toml:29`), which is what lets it install from crates.io on any Unix machine and why the offline commands that need the store and signer live in `stratumd` instead (`docs/expectations/step-1.md:98`).

`src/main.rs` only parses the command line with `clap` and hands each subcommand to a method on `Session` (`crates/stratum-node-cli/src/main.rs:552`); everything testable lives in the library. Every authenticated request is signed with `NostrSecretKey::sign_request_with_nonce` over the exact URL, method and body bytes sent, with the current time, a fresh 16-byte random nonce and fresh auxiliary randomness, so every signing is a new event and nothing waits for the clock (`crates/stratum-node-cli/src/client.rs:314`, `crates/stratum-node-cli/src/client.rs:321`, `crates/stratum-node-cli/src/client.rs:323`). A request that must be resent as the same event, the claim from a resume file or the single `join` resend, reuses the header it already has (`crates/stratum-node-cli/src/client.rs:311`). Each failure is a `CliError` that maps to a stable exit code (`crates/stratum-node-cli/src/error.rs:139`).

Step 2 adds administrator commands for invitations and members on the same loopback API, and three tenant commands, `join`, `pod` and `export`, that reach the node's gate over plain HTTP on a loopback address while signing URLs on the node's canonical origin (`crates/stratum-node-cli/src/main.rs:50`).

After reading this topic you should be able to say which local checks the client applies before it signs anything during setup, how a lost claim response is recovered, how a backup response is verified before it is printed, which hosts the client will dial, which of its guarantees rest on an unsigned `/readyz`, how a tenant command chooses where to connect, what `join` checks before it signs, which listed children `export` follows, and how its archive and manifest are put in place.

Not covered here: the server side of each route (NODE-03, NODE-04), admission end to end (FLOW-03), the claim body and signed-request types themselves (PUB-01), the schema and preview engine the client embeds (PUB-02), and the end-to-end claim and backup flows (FLOW-01, FLOW-02).

## For the business

`stratum` is the tool an operator installs on the machine that administers a node. It creates the operator's key, claims a freshly started node, changes its configuration with a preview-and-confirm step, records a checkpoint of the audit log and asks for backups.

It is deliberately suspicious of the node it talks to. Before the operator signs the claim that makes them administrator, the client works out for itself what configuration is being agreed to and refuses if the node disagrees; it checks that a backup really was signed by the node before reporting it. What it cannot do in this release is prove it is talking to the genuine node rather than an impostor that knows the node's public identity, because there is no encrypted, authenticated connection yet. An operator who skips the node-identity pin during setup trusts whatever answers on the local port with the one-time token that confers ownership.

Exit codes are stable and documented, so the tool can be scripted. Its output never shows the operator's secret key or the bootstrap token, even if a hostile node echoes the token back.

## PUB-03.1 What the crate is made of

```mermaid
flowchart TB
    MAIN["stratum binary, clap parsing only<br/>crates/stratum-node-cli/src/main.rs:533"]
    subgraph LIB["stratum_node_cli library"]
        SES["Session, one node, one key, one output<br/>crates/stratum-node-cli/src/session.rs:131"]
        SET["setup and its resume path<br/>crates/stratum-node-cli/src/setup.rs:77"]
        CLI["blocking HTTP client, client.rs"]
        GTC["gate client, canonical origin and<br/>loopback connect address<br/>crates/stratum-node-cli/src/origin.rs:257"]
        TEN["join, pod, export, invite, member<br/>crates/stratum-node-cli/src/join.rs:103"]
        URL["LoopbackUrl<br/>crates/stratum-node-cli/src/url.rs:51"]
        KEY["operator key files<br/>crates/stratum-node-cli/src/key.rs:58"]
        TOK["BootstrapToken<br/>crates/stratum-node-cli/src/token.rs:43"]
        OUT["Output, sanitise and redact<br/>crates/stratum-node-cli/src/output.rs:128"]
        CHG["parse_changes, typed by the schema<br/>crates/stratum-node-cli/src/changes.rs:50"]
        EXIT["exit code table<br/>crates/stratum-node-cli/src/exit.rs:141"]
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
    SES --> TEN --> GTC
    CHG --> CONF
    SET --> CONF
    KEY --> CORE
    CLI --> CORE
```

**What it shows.** A thin binary over a library whose only Stratum dependencies are the two other published crates. `stratum-node-config` is used twice: to type `--set` values by the schema, and to derive the initial configuration locally during setup.

**Why it is this way.** The contract change that made the CLI "a client only" (`docs/expectations/step-1.md:98`): a crate published to crates.io cannot depend on the unpublished store and signer. The crate refuses to build off Unix because key-file protection relies on Unix permission bits (`crates/stratum-node-cli/src/lib.rs:61`).

**Invariant:** the client and the node must be built on the same `stratum-node-config` version, because setup compares the node's preview with its own derivation byte for byte (`crates/stratum-node-cli/src/setup.rs:129`, `docs/expectations/step-1.md:108`).

## PUB-03.2 Commands and how each ends

> **Superseded** by PUB-03.10 at 9137098 (frozen at d93cefc).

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

**Why it is this way.** The exit table is part of the public surface and "stable across releases" (`crates/stratum-node-cli/src/exit.rs:1`), so scripts can branch on it. The README states the `--json` limit for usage errors explicitly (`crates/stratum-node-cli/README.md:35`).

**Tension (contract vs CLI):** the contract's error-code list includes `request_timeout` 408 (`docs/expectations/step-1.md:140`), which the controller emits (`crates/stratum-controller/src/api/error.rs:87`), but the client's server-code table at `d93cefc` had no entry for it, so a timed-out request exited 21, "unknown server error code" (`for_server_code` in `crates/stratum-node-cli/src/exit.rs` at that revision).

**Invariant:** a command that needs the operator key fails with `MissingKeyFile` before touching the network (`crates/stratum-node-cli/src/session.rs:593`, exit 64 at `crates/stratum-node-cli/src/error.rs:141`).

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

**Why it is this way.** Two round-3 contract changes. The first made the client recompute the previewed configuration from the seed and refuse unless the node's preview matches byte for byte, because the operator had been shown a diff but signed a hash of text supplied by the same untrusted response (`docs/expectations/step-1.md:108`). The second added the optional `--expect-node` (`docs/expectations/step-1.md:107`). The claim-body checks implement the contract rule that `config_sha256` is the SHA-256 of exactly the previewed text (`docs/expectations/step-1.md:144`).

**Tension (contract vs CLI):** `--expect-node` is the only defence against a local impostor on the port, but it compares against an unsigned `/readyz` (`crates/stratum-node-cli/src/setup.rs:110`, `crates/stratum-node-cli/src/setup.rs:111`), so an impostor that has learned the node DID passes the pin and receives the bootstrap token; the contract accepts this because Step 1 has no TLS (`docs/expectations/step-1.md:107`).

**Debt:** the pin is optional for `setup` (`crates/stratum-node-cli/src/main.rs:471`); without it the token goes to whatever answers on the loopback port, which the help text states but does not prevent (`crates/stratum-node-cli/src/main.rs:467`).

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

**Why it is this way.** E1.8 requires that a client whose response was lost can repeat the same signed request and receive the stored result (`docs/expectations/step-1.md:50`), and the contract matches a repeat by event ID before any token or already-bound check (`docs/expectations/step-1.md:153`). The presence of the file alone selects the resume path (`crates/stratum-node-cli/src/setup.rs:84`).

**Invariant:** a resend never mixes a saved claim with a different key or claim URL: the claimant must be this key (`crates/stratum-node-cli/src/setup.rs:216`) and the saved URL must equal this client's claim URL (`crates/stratum-node-cli/src/setup.rs:203`).

**Open:** on the resume path `/readyz` is consulted only when `--expect-node` is given (`crates/stratum-node-cli/src/setup.rs:223`); a resend without the pin carries the saved token to whatever answers on the port. Is the pin meant to be required for a resend, as it is for `sign-challenge`?

## PUB-03.5 Offline signing with sign-challenge

```mermaid
flowchart TB
    U{"--url is an origin, or ends in<br/>the claim path?<br/>crates/stratum-node-cli/src/session.rs:533"}
    U -- "other path" --> R64["usage error, nothing signed<br/>crates/stratum-node-cli/src/session.rs:538"]
    U --> F["read claim body file, any mode, 64 KiB cap<br/>crates/stratum-node-cli/src/session.rs:542"]
    F --> PB["ClaimBody parse<br/>crates/stratum-node-cli/src/session.rs:547"]
    PB --> CL{"claimant is this key?<br/>crates/stratum-node-cli/src/session.rs:556"}
    CL -- "no" --> RF["refused, exit 7"]
    CL --> CH{"names --expect-node and not expired?<br/>crates/stratum-node-cli/src/session.rs:563"}
    CH -- "no" --> RF
    CH --> SG["sign POST for the claim URL<br/>crates/stratum-node-cli/src/session.rs:565"]
    SG --> PR["print Authorization value"]
    OPEN["OPEN: config hash and base revision<br/>are signed as issued, unchecked offline<br/>crates/stratum-node-cli/src/session.rs:508"]
    CH -.-> OPEN
```

**What it shows.** The air-gapped path for an operator whose key never touches the node's host. The expected node DID is a required argument supplied by the operator, never read from the file, and only the claim route can be signed.

**Why it is this way.** Round 3 found that offline signing compared the claim's node with itself; the contract change made `--expect-node` mandatory for `sign-challenge` (`docs/expectations/step-1.md:107`, `crates/stratum-node-cli/src/main.rs:110`). The README directs the operator to review the challenge response or use `setup` instead (`crates/stratum-node-cli/README.md:205`).

**Debt:** a substituted claim file for the right node and claimant but a different configuration is signed: offline there is no seed comparison, so the configuration hash and base revision the operator signs are whatever the file says (`crates/stratum-node-cli/src/session.rs:508`, `crates/stratum-node-cli/src/session.rs:509`).

## PUB-03.6 Backup: verifying the answer before printing it

```mermaid
flowchart TB
    RZ["GET readyz, node DID<br/>crates/stratum-node-cli/src/session.rs:436"]
    EX{"--expect-node given and different?<br/>crates/stratum-node-cli/src/session.rs:437"}
    EX -- "yes" --> RF["refused, nothing signed"]
    EX --> POST["signed POST backup with node and operation id<br/>crates/stratum-node-cli/src/session.rs:446"]
    POST --> V1["manifest is a valid signed event<br/>crates/stratum-node-cli/src/session.rs:448"]
    V1 --> V2["author is the readyz node DID<br/>crates/stratum-node-cli/src/session.rs:451"]
    V2 --> V3["kind 30078, NIP-78<br/>crates/stratum-node-cli/src/session.rs:458"]
    V3 --> V4["checkpoint text shape seq and 64 hex<br/>crates/stratum-node-cli/src/session.rs:464"]
    V4 --> V5["content stratum-backup version 1 or 2,<br/>unknown fields refused<br/>crates/stratum-node-cli/src/session.rs:743"]
    V5 --> V6["names this node<br/>crates/stratum-node-cli/src/session.rs:761"]
    V6 --> V7["signed audit_checkpoint equals response checkpoint<br/>crates/stratum-node-cli/src/session.rs:767"]
    V7 --> V8["files exactly stratum.db, stratum.toml, node-key.age,<br/>then pods.tar.zst.age for version 2<br/>crates/stratum-node-cli/src/session.rs:773"]
    V8 --> PRT["print directory, checkpoint, revision, event id<br/>crates/stratum-node-cli/src/session.rs:480"]
```

**What it shows.** Eight checks stand between the node's backup response and the operator's terminal. Every printed fact except the directory path comes from the signed manifest; the directory is the node's unsigned statement of where it wrote the files.

**Why it is this way.** The contract makes the signed manifest one of the two checkpoints held outside the node (`docs/expectations/step-1.md:35`), so the value the operator copies down has to be the signed one. The rustdoc states the unsigned-directory exception (`crates/stratum-node-cli/src/session.rs:418`). A fresh random operation ID is minted unless the operator passes one, because reusing an ID for a different outcome is a 409 (`docs/expectations/step-1.md:121`, `crates/stratum-node-cli/src/session.rs:836`).

**Invariant:** the client reads manifest format versions 1 and 2 and refuses any other before parsing the rest, and a `pod_archive` member must be present exactly when the version is 2 (`crates/stratum-node-cli/src/session.rs:743`, `crates/stratum-node-cli/src/session.rs:757`). The backup request waits up to 15 minutes, because the node may wait 90 s for the gate to drain before it builds anything (`crates/stratum-node-cli/src/session.rs:45`, `docs/expectations/step-2.md:217`).

**Drift (doc vs code):** the rustdoc of `backup` still says the manifest must be version 1 and list the three backup files (`crates/stratum-node-cli/src/session.rs:416`), while the code accepts version 2 with a fourth file (`crates/stratum-node-cli/src/session.rs:745`, `crates/stratum-node-cli/src/session.rs:775`).

**Open:** the per-file `sha256` and `size` in the manifest are parsed but not checked by the client, which leaves that to `stratumd restore` (`crates/stratum-node-cli/src/wire.rs:189`); nothing in the client confirms the files at the printed directory match the manifest it verified.

## PUB-03.7 Which hosts the client dials, and how

```mermaid
flowchart TB
    IN["--url or STRATUM_URL<br/>default loopback, port 7460<br/>crates/stratum-node-cli/src/main.rs:60"]
    H{"host is canonical 127.0.0.0/8 IPv4,<br/>[::1] or localhost?<br/>crates/stratum-node-cli/src/url.rs:172"}
    IN --> PS["http only, no user info,<br/>printable path, no query<br/>crates/stratum-node-cli/src/url.rs:135"]
    PS --> H
    H -- "no" --> RJ["refused, exit 64"]
    H --> CN["connect host: localhost becomes 127.0.0.1,<br/>no name lookup<br/>crates/stratum-node-cli/src/url.rs:84"]
    CN --> AG["agent: no proxy, no redirects,<br/>no compression, 30 s, 4 MiB body cap<br/>crates/stratum-node-cli/src/client.rs:114"]
    AG --> HD["Host is host and port as written,<br/>signed URL keeps localhost<br/>crates/stratum-node-cli/src/client.rs:163"]
    HD --> SAME{"request URL on this origin?<br/>crates/stratum-node-cli/src/client.rs:139"}
    SAME -- "no" --> LF["local failure, never dialled"]
```

**What it shows.** The client refuses every host the node's `Host` policy would refuse, never resolves a name, and sends a `Host` header from which the node rebuilds exactly the URL that was signed.

**Why it is this way.** The node verifies the signed `u` tag against `http://<Host><path>` (`docs/expectations/step-1.md:34`), and the contract widened `Host` to any `127.0.0.0/8` literal (`docs/expectations/step-1.md:104`). Dialling `localhost` as a literal keeps `/etc/hosts` or a resolver from sending the token off the machine (`crates/stratum-node-cli/src/url.rs:67`).

**Invariant:** a signed request is never replayed to another URL: proxies are off and redirects are capped at zero (`crates/stratum-node-cli/src/client.rs:115`, `crates/stratum-node-cli/src/client.rs:116`).

## PUB-03.8 Wire shapes the client reads and writes

```mermaid
classDiagram
    class ChallengeRequest {
        did DidNostr
        base_revision u64
        changes list of Change
        crates/stratum-node-cli/src/wire.rs:24
    }
    class ChallengeResponse {
        challenge_id ChallengeId
        claim_body String
        url String
        method String
        expires_at UnixTime
        crates/stratum-node-cli/src/wire.rs:89
    }
    class ApplyRequest {
        node DidNostr
        operation_id OperationId
        base_revision u64
        changes list of Change
        crates/stratum-node-cli/src/wire.rs:32
    }
    class Readyz {
        status String
        head_revision u64
        node_did DidNostr
        api_version u64
        crates/stratum-node-cli/src/wire.rs:48
    }
    class BackupManifest {
        format String
        format_version u64
        node_did DidNostr
        audit_checkpoint String
        files list of ManifestFile
        pod_archive optional, format 2
        crates/stratum-node-cli/src/wire.rs:161
    }
    class ErrorEnvelope {
        error ErrorDetail
        errors list of ValidationEntry
        crates/stratum-node-cli/src/wire.rs:206
    }
    ChallengeRequest ..> ChallengeResponse : answered by
    ApplyRequest ..> Readyz : node taken from
```

**What it shows.** Requests are serialised once in a fixed field order and those exact bytes are signed and sent; responses ignore members they do not name, except the backup manifest, which refuses unknown fields. The `node` in every mutating request is the DID `/readyz` reported (`crates/stratum-node-cli/src/session.rs:353`).

**Why it is this way.** Signing the bytes sent avoids any re-serialisation mismatch (`crates/stratum-node-cli/src/wire.rs:4`); tolerating new response members keeps an older client readable against a node that adds one, such as `/readyz` `restored` and `image_digests`, which the client does not model (`docs/expectations/step-1.md:130`), and the Step 2 `pod` and `build` members, which it does not model either (`crates/stratum-node-cli/src/wire.rs:48`). The manifest's Step 2 `pod_archive` member is modelled and checked (`crates/stratum-node-cli/src/wire.rs:171`).

**Drift (wire.rs vs contract):** the client's comment says the contract does not say at which level an `invalid` error's `errors` sits, and reads both (`crates/stratum-node-cli/src/wire.rs:203`), while the contract now states that `errors` sits inside the `error` object (`docs/expectations/step-1.md:155`).

## PUB-03.9 Secret files and what the terminal can show

```mermaid
flowchart TB
    subgraph FILES["files read through one checked open"]
        RD["open once with O_NOFOLLOW, O_NONBLOCK, O_CLOEXEC,<br/>then type, mode, owner on the descriptor<br/>crates/stratum-node-cli/src/private_file.rs:87"]
        KF["key file and resume file: OwnerOnly<br/>crates/stratum-node-cli/src/key.rs:92"]
        TF["token file and claim body: any mode<br/>crates/stratum-node-cli/src/token.rs:59"]
        MB["mode check is group and other bits only<br/>crates/stratum-node-cli/src/private_file.rs:19"]
    end
    subgraph OUTP["everything written"]
        REG["token registered on read, hex any case<br/>and four base64 forms<br/>crates/stratum-node-cli/src/redact.rs:30"]
        SIG["every Authorization value signed is registered,<br/>kept as digests, never forgotten<br/>crates/stratum-node-cli/src/redact.rs:123"]
        SAN["node text has control characters escaped<br/>crates/stratum-node-cli/src/output.rs:178"]
        RED["every line passes redact<br/>crates/stratum-node-cli/src/output.rs:142"]
    end
    RD --> KF
    RD --> TF
    KF --> MB
    TF --> REG --> RED
    SIG --> RED
    SAN --> RED
```

**What it shows.** Secret-bearing files are opened once and checked on the open descriptor, so a symbolic link or FIFO swapped in at the path is refused without blocking. The token, once read, is replaced by `<redacted>` in everything the process writes, including text a hostile node sends back. Every `Authorization` value the process signs is registered too, for the life of the process however many follow; it is held only as digests of its first 64 characters and of the whole token, and an echoed header prints as `Nostr <redacted>` because the scheme word is not secret (`crates/stratum-node-cli/src/redact.rs:3`, `crates/stratum-node-cli/src/redact.rs:70`, `crates/stratum-node-cli/src/redact.rs:118`).

**Why it is this way.** E1.12 requires that secret bytes never appear in CLI output, including error paths (`docs/expectations/step-1.md:54`). The operator key is never sent to the node, so it cannot be reflected, and is not registered for redaction (`crates/stratum-node-cli/src/redact.rs:10`).

**Drift (key.rs vs private_file.rs):** the key loader's rustdoc and the error message both say a mode "wider than 0600" is refused (`crates/stratum-node-cli/src/key.rs:87`, `crates/stratum-node-cli/src/private_file.rs:37`), but the check clears only group and other bits, so an owner-executable `0700` key file is accepted (`crates/stratum-node-cli/src/private_file.rs:102`).

**Drift (README vs stratumd):** the README tells the operator to read the node DID from a log line shaped `stratumd listening … node=did:nostr:…` (`crates/stratum-node-cli/README.md:135`); `stratumd` prints `listening on http://<addr> node <did>` with no `node=` (`crates/stratum-controller/src/main.rs:193`).

**Invariant:** a new key or resume file is never readable by others and never replaces anything: its contents are written to a hidden temporary file created exclusively with mode `0600`, synced, and only then moved to the final name by a placement that refuses an existing target, so an existing file or link is never followed or overwritten and a process killed part-way leaves nothing under the final name (`crates/stratum-node-cli/src/private_file.rs:124`, `crates/stratum-node-cli/src/private_file.rs:152`, `crates/stratum-node-cli/src/private_file.rs:153`, `crates/stratum-node-cli/src/private_file.rs:161`, `crates/stratum-node-cli/src/private_file.rs:206`).

## PUB-03.10 Commands and how each ends

```mermaid
flowchart TB
    P{"clap parse<br/>crates/stratum-node-cli/src/main.rs:534"}
    P -- "usage error" --> E64["exit 64, plain text even under --json<br/>crates/stratum-node-cli/src/main.rs:538"]
    P --> D["dispatch to Session<br/>crates/stratum-node-cli/src/main.rs:553"]
    D --> K["key generate, key show<br/>no network"]
    D --> ST["status<br/>crates/stratum-node-cli/src/session.rs:179"]
    D --> CF["config schema, show, preview, apply<br/>crates/stratum-node-cli/src/session.rs:320"]
    D --> SU["setup<br/>crates/stratum-node-cli/src/setup.rs:77"]
    D --> SC["sign-challenge, offline<br/>crates/stratum-node-cli/src/session.rs:527"]
    D --> AC["audit checkpoint<br/>crates/stratum-node-cli/src/session.rs:391"]
    D --> BK["backup<br/>crates/stratum-node-cli/src/session.rs:428"]
    D --> IV["invite create, list, revoke<br/>member list, repair, cancel<br/>crates/stratum-node-cli/src/main.rs:593"]
    D --> JN["join, through the gate<br/>crates/stratum-node-cli/src/main.rs:595"]
    D --> PD["pod ls, get, put, rm, acl<br/>crates/stratum-node-cli/src/main.rs:609"]
    D --> EX["export<br/>crates/stratum-node-cli/src/main.rs:610"]
    JN --> E8["8 not provisioned within --wait-secs<br/>crates/stratum-node-cli/src/exit.rs:13"]
    EX --> E9["9 archive written, an entry changed,<br/>vanished or was skipped<br/>crates/stratum-node-cli/src/exit.rs:14"]
    JN --> E7
    ST --> SX["0 ready, 3 unconfigured, 4 degraded<br/>crates/stratum-node-cli/src/session.rs:184"]
    CF --> E6["6 previewed, not confirmed<br/>crates/stratum-node-cli/src/error.rs:152"]
    SU --> E7["7 a local check refused the answer<br/>crates/stratum-node-cli/src/error.rs:150"]
    BK --> E7
    D --> ERR["CliError to exit code<br/>crates/stratum-node-cli/src/error.rs:139"]
    ERR --> E1["1 local, 2 unreachable, 5 protocol"]
    ERR --> E10["10 to 33 one per server code,<br/>21 unknown code<br/>crates/stratum-node-cli/src/exit.rs:141"]
```

**What it shows.** The Step 1 command groups behind one `Session`, and the Step 2 commands beside them: the administrator's invitation and member commands on the loopback API, and the tenant's `join`, `pod` and `export` through the gate. `status` encodes readiness in its exit code, and every failure path, local or remote, ends in one of a fixed set of codes. The `--json` flag shapes results and run-time errors but not `clap`'s own usage errors.

**Why it is this way.** The exit table is part of the public surface and "stable across releases" (`crates/stratum-node-cli/src/exit.rs:1`), so scripts can branch on it; every Step 2 error code has its own exit status, `request_timeout` included (`crates/stratum-node-cli/src/exit.rs:154`). E2.27 names the Step 2 commands (`docs/expectations/step-2.md:92`). The README states the `--json` limit for usage errors explicitly (`crates/stratum-node-cli/README.md:35`).

**Invariant:** a command that needs the operator key fails with `MissingKeyFile` before touching the network (`crates/stratum-node-cli/src/session.rs:593`, exit 64 at `crates/stratum-node-cli/src/error.rs:141`).

## PUB-03.11 Where a tenant command connects, and what it signs

```mermaid
flowchart TB
    OR["--origin, one spelling only: http or https,<br/>lowercase host, no default port, no path<br/>crates/stratum-node-cli/src/origin.rs:122"]
    CA["--connect host and port, a loopback literal,<br/>port written, canonical form<br/>crates/stratum-node-cli/src/origin.rs:341"]
    NT["GateTarget new<br/>crates/stratum-node-cli/src/origin.rs:271"]
    HS{"https origin without --connect?<br/>crates/stratum-node-cli/src/origin.rs:275"}
    RF["usage error: the remote transport<br/>arrives with the public origin"]
    HL{"http origin without --connect<br/>on a loopback address?<br/>crates/stratum-node-cli/src/origin.rs:282"}
    TG["requests sent to the connect address,<br/>Host is the origin's authority,<br/>URL signed is the origin plus path<br/>crates/stratum-node-cli/src/origin.rs:108"]
    OR --> NT
    CA --> NT
    NT --> HS
    HS -- "yes" --> RF
    HS -- "no" --> HL
    HL -- "no" --> RF
    HL -- "yes" --> TG
```

**What it shows.** A tenant command holds two addresses: the canonical origin it signs for and whose authority it sends as `Host`, and the loopback address it actually dials (`crates/stratum-node-cli/src/origin.rs:94`, `crates/stratum-node-cli/src/origin.rs:301`). The origin is kept in the single spelling the node's configuration allows, because the gate compares the signed URL and `Host` with it byte for byte (`crates/stratum-node-cli/src/origin.rs:43`).

**Why it is this way.** E2.27: tenant commands take the canonical origin and a `--connect` to reach it over plain HTTP on a local address, and refuse an `https://` origin without one (`docs/expectations/step-2.md:92`). The client has no TLS transport until the public origin step (`docs/expectations/step-2.md:22`).

**Invariant:** a signed tenant request never leaves the machine in clear text: the connect address must be a loopback literal, and `localhost` is dialled as `127.0.0.1` without a name lookup (`crates/stratum-node-cli/src/origin.rs:230`, `crates/stratum-node-cli/src/origin.rs:345`).

## PUB-03.12 What `join` checks before it signs

```mermaid
flowchart TB
    NO["GET the admission notice, unsigned<br/>crates/stratum-node-cli/src/join.rs:337"]
    N1{"notice names the node<br/>the invitation names?<br/>crates/stratum-node-cli/src/join.rs:341"}
    N2{"notice origin is the canonical origin?<br/>crates/stratum-node-cli/src/join.rs:348"}
    N3{"text hashes to the hash the node reports?<br/>crates/stratum-node-cli/src/join.rs:355"}
    N4{"and to the notice this client was built with?<br/>crates/stratum-node-cli/src/join.rs:362"}
    RF["refused, exit 7, nothing signed"]
    SH["notice shown, confirmation asked<br/>crates/stratum-node-cli/src/join.rs:118"]
    RD["redeem with the signed admission claim<br/>crates/stratum-node-cli/src/join.rs:199"]
    PR["probe written, read back and deleted<br/>crates/stratum-node-cli/src/join.rs:283"]
    CF{"confirmation names this member<br/>at its own pod URL, active?<br/>crates/stratum-node-cli/src/join.rs:154"}
    NO --> N1
    N1 -- "no" --> RF
    N1 -- "yes" --> N2
    N2 -- "no" --> RF
    N2 -- "yes" --> N3
    N3 -- "no" --> RF
    N3 -- "yes" --> N4
    N4 -- "no" --> RF
    N4 -- "yes" --> SH --> RD --> PR --> CF
    CF -- "no" --> RF
```

**What it shows.** The client-side half of admission. A caller who is already a member continues from where an earlier run stopped without redeeming again, and a lost redemption response is answered by resending the identical signed request once (`crates/stratum-node-cli/src/join.rs:75`, `crates/stratum-node-cli/src/join.rs:80`). The whole exchange across the gate and the controller is FLOW-03.

**Why it is this way.** E2.27 requires `join` to show the notice, check that the node reached is the node the invitation names, and write and read the probe before it confirms (`docs/expectations/step-2.md:92`); `active` records that statement by the owner (`docs/expectations/step-2.md:56`). Comparing the notice with the one built into the client means a node cannot have a tenant sign a different notice from the one the client shows.

**Invariant:** every pod URL the node reports must be exactly the canonical origin, `/pods/`, the caller's key and a slash (`crates/stratum-node-cli/src/join.rs:91`, `crates/stratum-node-cli/src/join.rs:411`).

## PUB-03.13 Which listed children `export` follows

```mermaid
flowchart TB
    RA["root ACL fetched first<br/>crates/stratum-node-cli/src/export.rs:244"]
    LS["container listed, breadth first<br/>crates/stratum-node-cli/src/export.rs:247"]
    RD{"listing answered with a redirect?<br/>crates/stratum-node-cli/src/export.rs:312"}
    SK["recorded as skipped, never followed<br/>crates/stratum-node-cli/src/export.rs:320"]
    ID{"listed id: no query, fragment,<br/>percent-encoding or whitespace<br/>crates/stratum-node-cli/src/listing.rs:109"}
    AB{"absolute URL on exactly the canonical origin,<br/>root-relative, or relative?<br/>crates/stratum-node-cli/src/listing.rs:112"}
    PP{"parses as a PodPath<br/>crates/stratum-node-cli/src/listing.rs:131"}
    SP{"same pod as the container?<br/>crates/stratum-node-cli/src/listing.rs:132"}
    UN{"strictly under the container?<br/>crates/stratum-node-cli/src/listing.rs:138"}
    FT["fetched, and its sibling ACL asked for<br/>crates/stratum-node-cli/src/export.rs:281"]
    LM["stop at 100000 entries or 64 GiB<br/>crates/stratum-node-cli/src/export.rs:26"]
    RA --> LS --> RD
    RD -- "yes" --> SK
    RD -- "no" --> ID
    ID -- "no" --> SK
    ID -- "yes" --> AB
    AB -- "no" --> SK
    AB -- "yes" --> PP
    PP -- "no" --> SK
    PP -- "yes" --> SP
    SP -- "no" --> SK
    SP -- "yes" --> UN
    UN -- "no" --> SK
    UN -- "yes" --> FT --> LM
```

**What it shows.** `export` walks the caller's own pod over signed requests and follows a listed child only if it resolves onto the canonical origin, obeys the gate's path rules and lies under the container it was listed in (`crates/stratum-node-cli/src/listing.rs:91`). Each container's and resource's sibling ACL is asked for (`crates/stratum-node-cli/src/export.rs:252`). After the walk every entry is checked again, and what changed or vanished is reported rather than hidden (`crates/stratum-node-cli/src/export.rs:436`); the manifest is written beside the archive (`crates/stratum-node-cli/src/export.rs:39`), and the two are put in place as PUB-03.14 shows.

**Why it is this way.** E2.21 fixes the resolution rule, the refusal of redirects, the ACL walk and the limits (`docs/expectations/step-2.md:86`). The manifest sits beside the archive because a manifest inside it cannot hold the archive's hash (`docs/expectations/step-2.md:210`). The export is not a snapshot, an accepted limit (`docs/expectations/step-2.md:224`).

**Invariant:** no dot segment is resolved away: a child is parsed as a `PodPath` as written, so `..` is refused rather than normalised into another pod (`crates/stratum-node-cli/src/listing.rs:96`, `crates/stratum-node-cli/src/listing.rs:131`).

## PUB-03.14 How an export's two files are put in place

```mermaid
flowchart TB
    CA{"without --force: archive or manifest<br/>name already taken?<br/>crates/stratum-node-cli/src/export.rs:838"}
    TMP["archive and manifest written under hidden<br/>temporary names, mode 0600, synced<br/>crates/stratum-node-cli/src/export.rs:844"]
    MD{"--force?<br/>crates/stratum-node-cli/src/export.rs:697"}
    PA["archive placed by a rename that<br/>never replaces<br/>crates/stratum-node-cli/src/export.rs:721"]
    PM["manifest placed the same way, last<br/>crates/stratum-node-cli/src/export.rs:723"]
    WD["archive withdrawn if its name<br/>still holds the same file<br/>crates/stratum-node-cli/src/export.rs:726"]
    AS["old manifest moved aside,<br/>directory synced<br/>crates/stratum-node-cli/src/export.rs:737"]
    RA["archive renamed over the old one<br/>crates/stratum-node-cli/src/export.rs:750"]
    RB["old manifest moved back,<br/>old pair unchanged<br/>crates/stratum-node-cli/src/export.rs:751"]
    RM["old manifest discarded,<br/>new manifest renamed into place<br/>crates/stratum-node-cli/src/export.rs:768"]
    SY["directory synced<br/>crates/stratum-node-cli/src/export.rs:701"]
    RF["refused, exit with the name<br/>that already exists<br/>crates/stratum-node-cli/src/export.rs:709"]
    CA -- "yes" --> RF
    CA -- "no" --> TMP --> MD
    MD -- "no" --> PA
    PA -- "taken" --> RF
    PA -- "placed" --> PM
    PM -- "taken" --> WD --> RF
    PM -- "placed" --> SY
    MD -- "yes" --> AS --> RA
    RA -- "fails" --> RB
    RA -- "done" --> RM --> SY
```

**What it shows.** The manifest is the commit point: the archive is put in place first and the manifest last, so a manifest under its final name always describes the archive beside it, and an archive with no manifest is an export that did not finish (`crates/stratum-node-cli/src/export.rs:677`). Without `--force` both names are created by a placement that refuses an existing target, so a file that appears at either name after the early absence check is kept and the export fails; if the manifest's name was taken, the archive placed a moment before is removed only if its name still holds the same inode (`crates/stratum-node-cli/src/export.rs:681`, `crates/stratum-node-cli/src/private_file.rs:206`). With `--force` the old manifest is set aside before the archive is replaced and put back if the archive cannot be moved (`crates/stratum-node-cli/src/export.rs:687`).

**Why it is this way.** E2.21 states the order and that without `--force` neither name is ever replaced (`docs/expectations/step-2.md:86`). The placement is one `renameat2` with `RENAME_NOREPLACE` on Linux, and falls back to a hard link and unlink where that is unsupported, never to a plain rename (`crates/stratum-node-cli/src/private_file.rs:200`, `crates/stratum-node-cli/src/private_file.rs:210`, `crates/stratum-node-cli/src/private_file.rs:222`).

**Invariant:** no manifest is ever left beside an archive it does not describe: every path that places the archive either places the manifest after it, restores the old pair, or leaves the archive with no manifest (`crates/stratum-node-cli/src/export.rs:693`, `crates/stratum-node-cli/src/export.rs:770`).

**Debt:** two renames cannot be one atomic step, so a failure or crash between them leaves an archive with no manifest and, under `--force`, possibly a hidden set-aside manifest; concurrent forced exports to one name are not coordinated (`crates/stratum-node-cli/src/export.rs:693`, `crates/stratum-node-cli/src/export.rs:695`).
