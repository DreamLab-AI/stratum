---
id: OP-01
title: The stratum client
area: operations
governing: [docs/crates/stratum-node-cli.md, docs/guides/quick-start.md, docs/design/PRD.md]
adrs: [D02, D03, D08]
sources:
  - crates/stratum-node-cli/src/lib.rs
  - crates/stratum-node-cli/src/main.rs
  - crates/stratum-node-cli/src/client.rs
  - crates/stratum-node-cli/src/wire.rs
  - crates/stratum-node-cli/src/key.rs
  - crates/stratum-node-cli/src/claim.rs
  - crates/stratum-node-cli/src/join.rs
  - crates/stratum-node-cli/src/setup.rs
  - crates/stratum-node-cli/src/admin.rs
  - crates/stratum-node-cli/src/gate.rs
  - crates/stratum-node-cli/src/connect.rs
  - crates/stratum-node-cli/src/output.rs
  - crates/stratum-node-cli/src/exit.rs
  - crates/stratum-node-cli/src/error.rs
  - crates/stratum-node-cli/src/redact.rs
  - crates/stratum-node-cli/src/resume.rs
  - crates/stratum-node-cli/src/session.rs
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---

## For developers

`stratum` is one binary with two audiences. The administrator's commands talk plain HTTP to the controller's loopback API and sign each request with the operator's own Nostr key. A tenant's commands go through the node's gate with the tenant's key, either to a loopback address or over TLS to the node's public origin (`crates/stratum-node-cli/src/lib.rs:8`, `crates/stratum-node-cli/src/lib.rs:67`). The client never sees the node key or the node's state volume; the one file of the node's it reads is the bootstrap token that the operator points `setup` at (`crates/stratum-node-cli/src/lib.rs:10`).

The entry point parses the command line with clap, builds a `Session` from the node URL, the key file path and the output format, runs one command, and turns the result into an exit code (`crates/stratum-node-cli/src/main.rs:2038`, `crates/stratum-node-cli/src/main.rs:2131`). The command list is one enum (`crates/stratum-node-cli/src/main.rs:126`). Each command is a method on `Session`, spread over the modules named in the sources. The crate supports Unix only and refuses to compile elsewhere, because key files depend on permission bits (`crates/stratum-node-cli/src/lib.rs:133`).

Two request paths exist. The loopback `Client` is built with no proxy and no redirects, and refuses to dial a URL that is not on its own origin (`crates/stratum-node-cli/src/client.rs:161`, `crates/stratum-node-cli/src/client.rs:218`). The `GateClient` carries the tenant's requests and owns the retry policy for a busy or rate-limited gate (`crates/stratum-node-cli/src/gate.rs:286`, `crates/stratum-node-cli/src/gate.rs:300`). Both sign through one function that adds a random nonce, so no two requests are the same event (`crates/stratum-node-cli/src/client.rs:469`, `crates/stratum-node-cli/src/gate.rs:540`).

The terminal interface is OP-02 and the vault is OP-03. The server side of the API is ND-08, the signed-request scheme is ND-02, and the guided-setup command that drives this client is OP-04.

## For the business

`stratum` is the tool people use to run and join a node. An administrator uses it on the node's own machine to check health, set the node up, invite members and take backups. A member uses it from their own computer to join, read and write their pod, export it and sync a notes folder. It holds the person's own key and signs every request with it, so the node can tell who is asking, and nothing the client prints includes the key.

Every failure has a number. A script can tell a node that could not be reached from one that refused the request, and a refused invitation from a full node, without reading the message.

## OP-01.1 Command map by role

```mermaid
flowchart TB
    subgraph LOCAL["Local only, no node needed"]
        K["key generate, show<br/>main.rs:128"]
    end
    subgraph ADMIN["Administrator, loopback API"]
        A1["status, config, setup<br/>main.rs:134"]
        A2["guide, connect, tui<br/>main.rs:148"]
        A3["sign-challenge, audit, backup<br/>main.rs:172"]
        A4["invite, member, workspace<br/>main.rs:206"]
        A5["application, installations<br/>main.rs:277"]
    end
    subgraph TENANT["Member, through the gate"]
        T1["join, steward<br/>main.rs:232"]
        T2["pod, vault, export<br/>main.rs:244"]
        T3["profile, app<br/>main.rs:264"]
    end
    subgraph FED["Federation"]
        F1["attach, federation, memory<br/>main.rs:286"]
    end
    SESS["Session: url, key file, output<br/>session.rs:605"]
    A1 --> SESS
    A2 --> SESS
    A3 --> SESS
    A4 --> SESS
    A5 --> SESS
    T1 --> SESS
    T2 --> SESS
    T3 --> SESS
    F1 --> SESS
```

**What it shows.** Every command is a variant of one enum and runs as a method on one `Session`. The commands fall into four groups: key handling that needs no node, the administrator's commands on the loopback API, the member's commands through the gate, and the federation commands. The library documentation lists the same groups (`crates/stratum-node-cli/src/lib.rs:33`, `crates/stratum-node-cli/src/lib.rs:67`).

**Why it is this way.** The split follows who holds which key and which socket is reachable. An administrator command is only useful on the node's machine, or through a forward to it, so it talks to the loopback address. A member's command must work from anywhere, so it goes through the gate, which is the one public entry. The `Session` carries the shared state, which is the URL, the key path and the output writer, and builds the right client from it (`crates/stratum-node-cli/src/session.rs:605`, `crates/stratum-node-cli/src/session.rs:625`).

**Invariant:** `Session::client` refuses a URL that is not a bare origin, so a path on the `--url` cannot reach the signing step (`crates/stratum-node-cli/src/session.rs:606`).

## OP-01.2 Administrator path against member path

```mermaid
flowchart TB
    subgraph ADM["Administrator command"]
        S1["Session.client<br/>session.rs:605"]
        C1["Client: no proxy, no redirects<br/>client.rs:163"]
        SG1["sign with a fresh nonce<br/>client.rs:469"]
        L1["controller loopback API"]
    end
    subgraph MEM["Member command"]
        G0["GateTarget: origin and transport<br/>lib.rs:67"]
        G1["GateClient<br/>gate.rs:286"]
        R1["retry a busy or rate-limited gate<br/>gate.rs:300"]
        SG2["sign for the canonical origin"]
        L2["gate, loopback or TLS 1.3"]
    end
    S1 --> C1 --> SG1 --> L1
    G0 --> G1 --> R1 --> SG2 --> L2
```

**What it shows.** The two paths differ in what they send to and what they retry. The loopback client dials one address and reports a transport failure straight away; the gate client names the node's canonical origin, signs for that origin, and retries a busy or rate-limited gate a bounded number of times (`crates/stratum-node-cli/src/gate.rs:300`, `crates/stratum-node-cli/src/gate.rs:304`).

**Why it is this way.** The node rebuilds the signed URL from the `Host` it receives, so the URL the client signs must be the one the node will rebuild. For the loopback client that is the origin as typed, with `localhost` dialled as `127.0.0.1` but signed as `localhost` (`crates/stratum-node-cli/src/client.rs:212`). For the gate it is the canonical origin, which is why a tenant command takes an origin as well as an address to connect to (`crates/stratum-node-cli/src/lib.rs:69`).

**Invariant:** the loopback client refuses to send a request for any URL outside its own origin (`crates/stratum-node-cli/src/client.rs:218`).

## OP-01.3 Key handling

```mermaid
flowchart TB
    GEN["key generate<br/>key.rs:58"]
    RND["32 bytes from the system random source<br/>key.rs:62"]
    CRE["create exclusively, mode 0600<br/>key.rs:74"]
    FILE["one nsec line in a file"]
    LOAD["load: regular file, owner only, 128 bytes at most<br/>key.rs:91"]
    SESS["Session.key per command<br/>session.rs:625"]
    SIGN["sign each request<br/>client.rs:478"]
    OUT["every line printed passes redact<br/>output.rs:143"]
    GEN --> RND --> CRE --> FILE
    FILE --> LOAD --> SESS --> SIGN
    SIGN --> OUT
```

**What it shows.** A key file holds one `nsec1` line. Generation draws 32 random bytes, retries the negligible case where they are not a valid scalar, writes the file exclusively with owner-only permissions, and never returns the secret as text (`crates/stratum-node-cli/src/key.rs:58`). Every command loads the key afresh, and the loader refuses a symbolic link, a file that is not regular, a mode wider than `0600` and a file longer than 128 bytes (`crates/stratum-node-cli/src/key.rs:91`).

**Why it is this way.** The key is the operator's identity on the node, so a file another account could read is treated as a failed check, not a warning. Output is the second place a key could leak: error and status text passes through a redactor that knows the key forms registered during the run, in hex and base64, and replaces them with a marker (`crates/stratum-node-cli/src/redact.rs:144`, `crates/stratum-node-cli/src/redact.rs:22`).

**Invariant:** no `KeyFileError` variant carries any part of the key, and the file is read into memory that is zeroised afterwards (`crates/stratum-node-cli/src/key.rs:107`, `crates/stratum-node-cli/src/key.rs:92`).

## OP-01.4 Claim a node

```mermaid
sequenceDiagram
    participant OP as operator
    participant CL as stratum setup
    participant ND as node, loopback
    OP->>CL: setup with token file and optional changes
    CL->>CL: read the bootstrap token file (setup.rs:99)
    CL->>ND: readyz
    ND-->>CL: status and head revision
    Note over CL: must be unconfigured at the seed revision, setup.rs:112
    CL->>ND: preview of the initial configuration
    Note over CL: the node's preview must equal the client's own derivation, setup.rs:129
    CL->>ND: challenge request
    ND-->>CL: claim body and expiry
    Note over CL: node, claimant, nonce, expiry, revision and hash are all checked, setup.rs:356
    CL->>OP: show the claim, ask to confirm
    OP-->>CL: yes
    CL->>CL: sign the claim and save the resume file, 0600 (setup.rs:174)
    CL->>ND: claim with signature and bootstrap token header
    ND-->>CL: administrator, node, revision, public hash
    Note over CL: a 4xx discards the resume file, any other failure keeps it, setup.rs:274
```

**What it shows.** The first claim of a node. The client checks that the node is unconfigured, derives the initial configuration itself and compares it with the node's preview, checks every field of the challenge, asks the operator, signs, writes a resume file and sends. When the response is lost, running the same command again resends the identical request from the file (`crates/stratum-node-cli/src/setup.rs:84`, `crates/stratum-node-cli/src/setup.rs:194`).

**Why it is this way.** A claim binds an administrator to a node for good, so the client trusts neither side's text. It re-derives the hash of the configuration with its own copy of the seed and refuses a node built from another version before anything is signed (`crates/stratum-node-cli/src/setup.rs:129`). A split claim, where one machine reaches the node and another holds the key, uses the same check on its own (`crates/stratum-node-cli/src/claim.rs:282`), and the signing half signs only the claim route for the claimant that holds this key (`crates/stratum-node-cli/src/claim.rs:391`, `crates/stratum-node-cli/src/claim.rs:400`).

**Invariant:** the resume file holds the bootstrap token because the node deletes its own token file once a claim commits, and an identical resend must carry the same header (`crates/stratum-node-cli/src/resume.rs:21`, `crates/stratum-node-cli/src/resume.rs:52`). It is written with owner-only permissions and an existing file is never overwritten (`crates/stratum-node-cli/src/resume.rs:62`).

## OP-01.5 Join

```mermaid
sequenceDiagram
    participant MB as member
    participant CL as stratum join
    participant GT as gate
    CL->>GT: notice, unsigned
    GT-->>CL: notice text, hash, node, origin
    Note over CL: node and origin must match the invitation, the hash must be the one this client knows, join.rs:389
    CL->>GT: own operation, signed
    GT-->>CL: none, or an operation in progress
    Note over CL: suspended stops here, join.rs:450
    CL->>MB: show the notice, ask to accept
    MB-->>CL: yes
    CL->>GT: redeem the invitation, signed claim of admission
    Note over CL: a lost response is resent once, as the identical request, join.rs:247
    loop until provisioned or the wait runs out
        CL->>GT: own operation
    end
    CL->>GT: write, read back and delete a probe resource
    CL->>GT: write the public profile card if missing
    CL->>GT: confirm
    GT-->>CL: member active at the expected pod
```

**What it shows.** Joining as a member, in order: fetch and check the admission notice, look for an operation already under way, ask the member to accept the notice, redeem the invitation, wait for the pod, prove the pod works with a probe, make the public card, and confirm. Each step after the first is signed with the member's own key.

**Why it is this way.** The notice is a legal text the member accepts, so the client accepts only the version it was built with. A node that offers other text is refused with nothing signed (`crates/stratum-node-cli/src/join.rs:414`). The command is safe to rerun after a partial run, because the first thing it does is look for the member's own operation and continue from there (`crates/stratum-node-cli/src/join.rs:426`, `crates/stratum-node-cli/src/join.rs:126`).

**Invariant:** the final answer is checked against the expected member and pod, and anything other than `active` is a refusal (`crates/stratum-node-cli/src/join.rs:188`).

## OP-01.6 Exit codes and output

```mermaid
flowchart TB
    ERR["CliError<br/>error.rs:23"]
    MAP["exit_code<br/>error.rs:197"]
    SRV["server error code<br/>error.rs:207"]
    FOR["for_server_code<br/>exit.rs:516"]
    JOB["job-only codes<br/>exit.rs:475"]
    UNK["unknown code, 21<br/>exit.rs:143"]
    USG["usage, 64<br/>exit.rs:399"]
    HUM["human: error line, details, hint<br/>output.rs:145"]
    JSN["json: error object and exit_code<br/>output.rs:134"]
    ERR --> MAP
    MAP --> SRV --> FOR
    FOR --> JOB
    FOR --> UNK
    MAP --> USG
    ERR --> HUM
    ERR --> JSN
```

**What it shows.** Every failure is a `CliError`, which maps to one `u8`. Client-found failures have their own codes; a server error maps through its `error.code`, and a code this client does not know exits 21 (`crates/stratum-node-cli/src/error.rs:197`, `crates/stratum-node-cli/src/exit.rs:516`). A bad command line exits 64, and help text exits 0 (`crates/stratum-node-cli/src/main.rs:2043`). Failures print on standard error as `error:` text with a hint, or as one JSON object under `--json` (`crates/stratum-node-cli/src/output.rs:130`).

**Why it is this way.** Scripts and the guided setup branch on the code, so the table is public and stable, and code 37 is left unassigned so that an older meaning is never reused (`crates/stratum-node-cli/src/exit.rs:76`). Twelve codes only a job can meet fall through to 21 if one reaches a person (`crates/stratum-node-cli/src/exit.rs:475`).

**Invariant:** the error report is passed through the redactor in both formats, so a secret that reached an error message is replaced before it is printed (`crates/stratum-node-cli/src/output.rs:143`, `crates/stratum-node-cli/src/output.rs:145`).

**Open:** the constants in `exit.rs` are not declared in numeric order: `GUIDE_REFUSED` (51) and `PLAN_STALE` (52) come before `OK` (0) (`crates/stratum-node-cli/src/exit.rs:83`, `crates/stratum-node-cli/src/exit.rs:88`), and `SECRET_MISSING` (66) comes after `TERMS_CHANGED` (67) (`crates/stratum-node-cli/src/exit.rs:430`, `crates/stratum-node-cli/src/exit.rs:437`). Nothing in the sources says whether the order carries meaning.
