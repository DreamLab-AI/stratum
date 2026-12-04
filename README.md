<p align="center">
  <img src="assets/stratum-hero.svg" alt="Stratum: a multi-tenant sovereign node. Five stacked layers: tenants, gate, pods, signer, workers. Pre-release, first build step." width="100%">
</p>

<p align="center">
  <img alt="Status: pre-release" src="https://img.shields.io/badge/status-pre--release-e8a86b?style=for-the-badge">
  <img alt="Stage: build step 3 of 5" src="https://img.shields.io/badge/stage-build%20step%203%20of%205-f4d9a0?style=for-the-badge">
  <a href="LICENSE"><img alt="Licence: AGPL-3.0-only" src="https://img.shields.io/badge/licence-AGPL--3.0--only-3fb8a5?style=for-the-badge"></a>
</p>

<p align="center">
  <img alt="Rust 1.89 or later" src="https://img.shields.io/badge/Rust-1.89%2B-b7410e?style=flat-square&logo=rust&logoColor=white">
  <img alt="Solid pods with WAC" src="https://img.shields.io/badge/Solid-pods%20%2B%20WAC-7c4dff?style=flat-square&logo=solid&logoColor=white">
  <img alt="Identity: did:nostr" src="https://img.shields.io/badge/identity-did%3Anostr-8e44ad?style=flat-square">
  <img alt="Auth: NIP-98" src="https://img.shields.io/badge/auth-NIP--98-8e44ad?style=flat-square">
  <img alt="Federation: NIP-59" src="https://img.shields.io/badge/federation-NIP--59-8e44ad?style=flat-square">
  <img alt="TLS 1.3 with hybrid ML-KEM key exchange" src="https://img.shields.io/badge/TLS%201.3-hybrid%20ML--KEM-2e86c1?style=flat-square">
  <img alt="Workers: rootless OCI" src="https://img.shields.io/badge/workers-rootless%20OCI-2496ed?style=flat-square&logo=docker&logoColor=white">
  <img alt="Obsidian vault sync, planned" src="https://img.shields.io/badge/Obsidian-vault%20sync%20planned-7c3aed?style=flat-square&logo=obsidian&logoColor=white">
  <a href="https://crates.io/crates/stratum-node-cli"><img alt="crates.io: 0.1.0-alpha.2" src="https://img.shields.io/badge/crates.io-0.1.0--alpha.2-b7410e?style=flat-square&logo=rust"></a>
  <img alt="Last commit" src="https://img.shields.io/github/last-commit/DreamLab-AI/stratum?style=flat-square">
  <img alt="Open issues" src="https://img.shields.io/github/issues/DreamLab-AI/stratum?style=flat-square">
</p>

> [!WARNING]
> **Stratum is a pre-release.** The current release is `0.1.0-alpha.2` and runs on loopback only. It carries the first two build steps, the node and then members and pods, both run end to end on their target host. Everything after that is design. Sections below that describe what Stratum *does* beyond that step describe what the design commits to building, and interfaces may change.

## What works today

The first build step: a node you can start, claim, configure, back up and restore, reachable only from the machine it runs on.

| | |
|---|---|
| **`stratumd`** | The node daemon. Creates the node's identity on first start, serves a setup page and a small HTTP API on loopback, and keeps its state in SQLite with a tamper-evident audit log. |
| **`stratum`** | The operator's command-line client. Generates the administrator key, claims a fresh node with a one-time bootstrap token, previews and applies configuration changes, and takes backups. |
| **Signed requests** | Every administrative request is signed by the administrator's key and checked by the node. There are no passwords and no sessions. |
| **Configuration** | Changes are previewed as a diff, applied as numbered revisions, and written back to a commented `stratum.toml` without losing the comments. |
| **Backup and restore** | A backup is a signed manifest, the database, the configuration, and the node key encrypted to post-quantum `age` recipients. Restore is offline and is verified before the node is trusted again. |

Not here yet: suspending or removing a member, running applications or a workspace inside the node, workers, federation, TLS or any remote access. See the [roadmap](#roadmap).

### Members and pods

The second build step: members and their pods. It is in the release, and the quick start below ends with a tenant in their own pod.

| | |
|---|---|
| **Invitations** | The administrator invites one public identity. Only that key can redeem the invitation, with a signed request; there is no secret to leak. |
| **Pods** | Each member gets a [Solid](https://solidproject.org/) pod on an unmodified upstream [`solid-pod-rs`](https://crates.io/crates/solid-pod-rs-server) server, pinned to an exact version and started so that open registration cannot be switched on. |
| **`stratum-gate`** | The only door to the pods. It serves pod paths and admission routes and nothing else, checks membership on every request, and holds no key and no database. The pod server checks every signature and access rule again. |
| **Isolation** | A member reads and writes their own pod with requests signed by their own key. Another member is refused unless the owner writes a grant naming them. |
| **Export** | `stratum export` walks a member's own pod and writes an archive with a manifest of hashes. |
| **Backups with pods** | A backup briefly pauses pod writes and takes the database and every pod together, encrypted to the backup recipients. |

What it must do is in the [Step 2 contract](docs/expectations/step-2.md), with the independent reviews of its [design](docs/expectations/step-2-design-review.md) and its [code](docs/expectations/step-2-code-review.md).

<p align="center">
  <img src="assets/screenshots/setup-page-fresh-node.png" alt="The setup page of a fresh, unconfigured node: its DID, status, and the first configuration fields with their descriptions and defaults." width="720">
</p>
<p align="center"><sub>The setup page of a fresh node, served on loopback. It never handles a private key: it describes each field and prints the <code>stratum</code> commands to run. <a href="assets/screenshots/setup-page-claimed-node.png">The same page after the node is claimed.</a></sub></p>

## Quick start

Three small containers on one machine (the node, the gate in front of tenants' pods, and the pod server), driven entirely from a terminal, so it works over SSH on a headless host. You need Docker with Compose (rootless Docker under a dedicated user is a good fit) and `git`. Nothing here opens a port to the network: the node and the gate answer on the host's loopback address only, and the pod server is not reachable from the host at all.

**1. Start the node.** The first build takes a few minutes.

```sh
git clone https://github.com/DreamLab-AI/stratum && cd stratum
docker compose -f deploy/compose.yml up -d --build
```

**2. Get the client.** It is in the image; copy it onto your path.

```sh
mkdir -p ~/.local/bin
docker compose -f deploy/compose.yml cp node:/usr/local/bin/stratum ~/.local/bin/stratum
export PATH="$HOME/.local/bin:$PATH"
```

**3. Choose the administrator key.** This key will own the node. Either generate one:

```sh
mkdir -p -m 700 ~/.config/stratum
stratum key generate --out ~/.config/stratum/operator.nsec
```

or use a Nostr key you already hold, by putting its `nsec1…` line in that file yourself (`chmod 600` it; paste it into an editor, not onto a command line). Then:

```sh
export STRATUM_KEY_FILE=~/.config/stratum/operator.nsec
```

**4. Claim the node.** A fresh node writes a one-time token and prints its own identity. Fetch both, then claim:

```sh
(umask 077; docker compose -f deploy/compose.yml cp node:/var/lib/stratum/state/bootstrap-token ~/.config/stratum/bootstrap-token)
NODE=$(docker compose -f deploy/compose.yml logs node | grep -o 'did:nostr:[0-9a-f]\{64\}' | head -1)
echo "$NODE"

stratum setup --token-file ~/.config/stratum/bootstrap-token --expect-node "$NODE" --set node.name=my-node
```

`setup` shows the configuration change and the claim it is about to sign, and asks you to confirm before sending. (In a script, where there is no terminal to ask on, add `--yes`.) Check that it took:

```sh
stratum status
```

```console
status: ready
node: did:nostr:c662ba2e…
revision: head 1, active 1
```

Once it says `ready` the token is spent, so remove your copy: `rm ~/.config/stratum/bootstrap-token`.

**5. Set up backups.** A backup encrypts the node's key to a post-quantum [`age`](https://age-encryption.org) recipient (`age` 1.3 or later), and is refused until one is configured.

```sh
age-keygen -pq -o ~/.config/stratum/backup-identity.txt
stratum config apply --set "backup.age_recipients=$(age-keygen -y ~/.config/stratum/backup-identity.txt)"
stratum backup
```

`config apply` shows the change and asks before applying. Move `backup-identity.txt` off this machine: it is what decrypts the node key in every backup.

**6. Name the node and admit a tenant.** Pods are addressed under one canonical name, fixed when the first member joins. Until a public origin exists (a later step) the name is only a label that clients send while connecting to loopback, so choose the name you intend to serve from. Set it, then restart the node so the pod server starts:

```sh
stratum config apply --set "node.canonical_origin=https://stratum.example"
docker compose -f deploy/compose.yml restart node
stratum status
```

A tenant is any Nostr key you invite. Here it is a second key on the same machine:

```sh
stratum key generate --out ~/.config/stratum/tenant.nsec
TENANT=$(stratum --key-file ~/.config/stratum/tenant.nsec key show | grep -o 'did:nostr:[0-9a-f]\{64\}')
stratum invite create "$TENANT"          # prints the invitation
```

The tenant joins through the gate, reads the node's admission notice, and gets a pod only they can read and write:

```sh
export STRATUM_ORIGIN=https://stratum.example STRATUM_CONNECT=127.0.0.1:7461
stratum --key-file ~/.config/stratum/tenant.nsec join --invitation <invitation> --node "$NODE"
stratum --key-file ~/.config/stratum/tenant.nsec pod put notes/hello.txt ./hello.txt
stratum --key-file ~/.config/stratum/tenant.nsec pod ls
stratum --key-file ~/.config/stratum/tenant.nsec export -o my-pod.tar
```

`stratum member list` shows who is admitted. From now on `stratum backup` also archives every pod.

**From here.** `stratum config show`, `stratum config preview --set path=value` and `stratum config apply --set path=value` change the configuration; `stratum audit checkpoint` shows the head of the audit log. [deploy/README.md](deploy/README.md) covers restore, and the client's [README](crates/stratum-node-cli/README.md) lists every command.

<details>
<summary>The setup page, from a headless host</summary>

The node also serves a read-only setup page that describes every field and prints the commands to run. It is on loopback, so from another machine forward the port over SSH and open <code>http://127.0.0.1:7460/setup</code> locally:

```sh
ssh -L 7460:127.0.0.1:7460 you@the-host
```

It never handles a key, and nothing in the quick start needs it.
</details>

<details>
<summary>Starting again, or running from source</summary>

To throw the node away, including its identity and state:

```sh
docker compose -f deploy/compose.yml down -v
```

Without a container (Rust 1.89 or later): `cargo build --release`, then `./target/release/stratumd serve --state-dir ./state --listen 127.0.0.1:7460`. The token is then at `./state/bootstrap-token` and the client at `./target/release/stratum`.
</details>

## What Stratum is

Stratum is a small, self-hosted node that several people share without sharing authority. One administrator runs the host, approves software and admits members by invitation. Each member owns a [Solid](https://solidproject.org/) pod, holds their own keys, and decides which approved applications and agents may read or write their data.

It is the multi-tenant sibling of [Agentbox](https://github.com/DreamLab-AI/agentbox), which gives one operator a sovereign agent container. Agentbox answers "how does one person run their agents on their own terms?" Stratum asks the next question: how do a handful of people do that on one machine, when none of them should have to trust the others, and the operator's power should be stated plainly instead of hidden.

## The rules the design is built on

| Rule | What it means in practice |
|---|---|
| **Tenant keys never leave the tenant** | The node holds its own key and one key per installed application. It never holds a member's private key. |
| **Every grant is signed by the owner** | Access to a pod is a Web Access Control document the member signs from their own client, after seeing the exact change. |
| **Platform services are guests too** | The session plane, memory export, vault sync and federation inbox each get their own identity and need the same owner-signed grant as any application. Nothing has ambient access to a pod. |
| **Suspension needs no tenant key** | The administrator can block a member at the gate. They cannot impersonate one. |
| **Operator trust is stated, not implied** | The administrator has root on the host and holds the backups. Ownership is enforced by policy, key custody and a tamper-evident audit trail; it is not encryption against the operator. Members are told this when invited. |
| **No home-made cryptography** | Established primitives and formats only: BIP-340 Schnorr, NIP-98, NIP-59, JWS, `age`. No bespoke token or envelope format is published. |

## Architecture

```mermaid
flowchart TB
    subgraph clients["Member devices"]
        C1["Client and keys<br/>(did:nostr)"]
        C2["Obsidian vault"]
    end

    CF["Cloudflare Tunnel<br/>TLS 1.3, hybrid ML-KEM"]

    subgraph node["Stratum node"]
        direction TB
        GATE["stratum-gate<br/>membership check, pod proxy"]
        CTRL["stratum-controller<br/>admission, provisioning, attach relay"]
        POD[("solid-pod-rs<br/>internal only")]
        SIGN["stratum-signer<br/>node and app keys"]
        RUN["stratum-runner<br/>rootless OCI workers"]
        SESS["Agent sessions<br/>memory, model gateway"]
        FED["stratum-federation"]
    end

    PEER["Agentbox peer<br/>(deferred)"]

    C1 --> CF
    C2 --> CF
    CF --> GATE
    CF --> CTRL
    GATE --> POD
    GATE -. app signing .-> SIGN
    CTRL --> RUN
    RUN --> SESS
    SESS -. owner-signed grant .-> GATE
    CTRL --> FED
    FED -. unwrap .-> SIGN
    FED <-. "NIP-59, node to node" .-> PEER
```

The gate and the controller are separate processes on purpose. The gate carries pod traffic; the controller carries administration. Restarting or upgrading the controller therefore never interrupts a member's pod or their Obsidian sync.

| Component | Role |
|---|---|
| `stratum-gate` | Pod data plane. Checks that both the pod owner and the requester are active members, strips administrative headers, forwards to the pod server. Also hosts the per-lease proxy that applications use. |
| `stratum-controller` | Setup, invitations, provisioning, quotas, drain and upgrade, and the authenticated terminal relay for `stratum attach`. |
| `solid-pod-rs` | The unmodified upstream pod server, reachable only from inside the node, with open registration disabled. |
| `stratum-signer` | Isolated key custody for the node key, per-installation application keys and the capability-token key. |
| `stratum-runner` | Launches hardened containers on a rootless Docker daemon in two profiles: locked-down batch jobs and interactive workspaces. |
| `stratum-sessions` | Per-member agent sessions in tmux, with layered instructions and three tiers of skills. |
| `stratum-memory` | One memory sidecar per member, over that member's own database. |
| `stratum-model-gateway` | Authorises model routes by member, provider and data class, and enforces budgets on the routes it carries. |
| `stratum-federation` | Node-to-node message exchange using the same wire profile as Agentbox's `nostr-pod-bridge`. |
| `stratum-vault-sync` | Obsidian-facing sync adapter and change feed for VisionClaw. |

## Where Stratum sits in the VisionFlow estate

Stratum is part of the [VisionFlow](https://github.com/DreamLab-AI/VisionFlow) estate: a set of projects for governed agent meshes with shared semantics, self-sovereign data and human judgement in the loop. Stratum is the piece that lets more than one person live on a node.

| Project | What it is | How Stratum relates |
|---|---|---|
| [VisionFlow](https://github.com/DreamLab-AI/VisionFlow) | Distributed coordination platform for governed agent meshes | The estate Stratum belongs to; Stratum supplies multi-tenant nodes for it. |
| [Agentbox](https://github.com/DreamLab-AI/agentbox) | Nix-built sovereign agent container for a single operator | Sibling and federation peer. Stratum reuses its protocols and several of its design lessons; it makes no feature-parity promise. |
| [solid-pod-rs](https://github.com/DreamLab-AI/solid-pod-rs) | Rust-native Solid pod server with NIP-98 authentication | Runs unmodified inside every Stratum node as the pod store. |
| [VisionClaw](https://github.com/DreamLab-AI/VisionClaw) | Obsidian-vault knowledge graph engine with 3D and XR | Consumes each member's vault changes, isolated per member. |
| [nostr-rust-forum](https://github.com/DreamLab-AI/nostr-rust-forum) | Decentralised Nostr forum in Rust | Carries the governance decisions that approve shared ontology changes. |
| [ontomark](https://github.com/DreamLab-AI/ontomark) | Ontologies in Markdown with OWL 2 EL reasoning | The format for the formal knowledge a node's members agree on. |
| [loom](https://github.com/DreamLab-AI/loom) | Ontology node for the estate | A model endpoint a node can route to. |
| [visioncraft](https://github.com/DreamLab-AI/visioncraft) | Engineering guidance and evidence-bound quality gates | The quality bar Stratum's code will be built to. |

### Stratum and Agentbox, side by side

| | Agentbox | Stratum |
|---|---|---|
| Who it serves | One operator | One administrator and several invited members |
| Trust model | The operator trusts themselves | Members do not need to trust each other |
| Pod access | Operator-wide | Per member, by owner-signed grant |
| Key custody | Operator and agent keys on the box | Member keys stay on member devices |
| Build | Nix flake | Digest-pinned OCI images and Compose |
| Status | Running | Second build step, alpha |

**Federation with Agentbox is deferred.** Stratum's side is designed and will be proved against a fixture peer running Agentbox's unmodified bridge binary. The live exchange waits for changes on the Agentbox side: a peer relay, client mesh mode and an allowlist that can be reloaded at runtime.

## Security posture

- **Transport.** The public origin is a Cloudflare Tunnel with TLS 1.3 and hybrid X25519 + ML-KEM-768 key exchange. The host opens no inbound listener for Stratum. Cloudflare terminates TLS and can therefore read pod traffic in transit; members are told this.
- **Identity.** `did:nostr` on secp256k1 Schnorr, which has no post-quantum form. The design records a key suite on every principal so a later migration can run two suites side by side, and it states the residual risk instead of papering over it.
- **Backups.** Signing keys are archived only as `age`-encrypted files to post-quantum hybrid recipients. A restore is not accepted until every restored key answers a signing challenge.
- **Audit.** Records are hash-chained, and the chain's tail is pinned in each backup so truncation shows.
- **Workers.** Containers run on a rootless daemon reserved for tenant workloads, with no Docker socket anywhere a tenant process can reach.
- **Model traffic.** API-key providers and local models go through the gateway with budgets. Subscription logins such as Claude Code talk to their vendor directly; the design confines them with an egress allowlist and reports them as unmetered.

The full reasoning is in [ADR.md](docs/design/ADR.md), decisions D12 to D14.

## Roadmap

Each step ends with an acceptance run on the target host, and is ticked only after that run.

- [x] **Step 0 · Preflight.** Storage, ports and a rootless Docker daemon on the target host. The canonical name is chosen; serving it publicly is its own item below.
- [x] **Step 1 · Fresh install.** Boot an unconfigured, supply-chain-pinned Compose project and configure it only through the setup interface and CLI. Minimal backup and restore.
- [x] **Step 2 · Membership and pods.** Admit two test members by invitation behind the gate and prove they cannot reach each other's data. Released in `0.1.0-alpha.2`: [contract](docs/expectations/step-2.md).
- [ ] **Public origin.** Serve the canonical name through a tunnel with TLS, and give the client a TLS transport. Until then everything runs on loopback.
- [ ] **Step 3a · Suspension and departure.** Suspend, resume, archive and remove a member without their key; a public profile document per pod; a size limit per pod. Built on `main` to its [contract](docs/expectations/step-3a.md) and passing end to end against the real binaries, with an [independent code review](docs/expectations/step-3a-code-review.md) answered. Not yet released, and not yet run on the target host.
- [ ] **Step 3b · Isolated work and revocation.** Run the same application image for both members on a separate tenant daemon under owner-signed grants. Prove crash recovery, mid-flight grant withdrawal and that suspension stops running work. The [contract](docs/expectations/step-3b.md) is settled after an [independent design review](docs/expectations/step-3b-design-review.md) and measurements on the host; the first part, keys held by a separate signer process, is in build.
- [ ] **Step 4a · Federation transport.** Exchange messages node to node with a fixture peer; test outage, replay and trust withdrawal.
- [ ] **Step 4b · Sessions, instructions and skills.** Per-member agent sessions with `stratum attach` over an authenticated stream.
- [ ] **Step 4c · Memory and model routing.** One memory sidecar per member; the model gateway with budgets.
- [ ] **Step 4e · Memory access from a federated node.** A member grants a named principal on a trusted peer access to chosen memory collections, carried over the federation transport. Needs 4a and 4c.
- [ ] **Step 4d · Optional sidecars.** Opt-in skill picker and context compactors, each fail-open.
- [ ] **Step 5 · Knowledge and full restore.** Obsidian sync, per-member VisionClaw isolation, forum-governed ontology changes and a full-stack restore test.
- [ ] **Step 4a-live · Agentbox exchange.** Deferred until the Agentbox-side federation work lands. Blocks nothing above.

## Crates

Three crates are on [crates.io](https://crates.io/) at `0.1.0-alpha.2`. The others are internal to the node.

| Crate | Purpose | |
|---|---|---|
| [`stratum-node-core`](crates/stratum-node-core) | `did:nostr` identity, typed identifiers, signed-request signing and verification, bootstrap claim types | [crates.io](https://crates.io/crates/stratum-node-core) · [docs.rs](https://docs.rs/stratum-node-core) |
| [`stratum-node-config`](crates/stratum-node-config) | Versioned `stratum.toml` schema, validation, change preview and public-config hash | [crates.io](https://crates.io/crates/stratum-node-config) · [docs.rs](https://docs.rs/stratum-node-config) |
| [`stratum-node-cli`](crates/stratum-node-cli) | The `stratum` command-line client | [crates.io](https://crates.io/crates/stratum-node-cli) · [docs.rs](https://docs.rs/stratum-node-cli) |
| [`stratum-store`](crates/stratum-store) | SQLite state: configuration revisions, bootstrap claim, replay table, audit log, snapshots | Internal |
| [`stratum-signer`](crates/stratum-signer) | Node key custody, purpose-bound signing, encrypted key backup | Internal |
| [`stratum-controller`](crates/stratum-controller) | The `stratumd` daemon | Internal |
| [`stratum-gate`](crates/stratum-gate) | The gate in front of the pods: allow-list, membership check, replay cache, write pause | Internal |
| [`stratum-pod-launch`](crates/stratum-pod-launch) | Starts the upstream pod server under a fixed environment | Internal |

## Design documents

These are design records, not user documentation. Guides, operator runbooks and API references follow the first deployment.

| Document | Contents |
|---|---|
| [scope.md](docs/design/scope.md) | What is being built, component ownership and the build order |
| [PRD.md](docs/design/PRD.md) | People, journeys, release requirements and acceptance tests |
| [ADR.md](docs/design/ADR.md) | Architecture decisions D01 to D14 |
| [DDD.md](docs/design/DDD.md) | Domain model, aggregates and lifecycles |
| [agent-runtime.md](docs/design/agent-runtime.md) | Agent sessions, instruction tiers, skills, memory and model routing |
| [knowledge-and-history.md](docs/design/knowledge-and-history.md) | Vault sync, graph projection, ontology governance and history |
| [inventory.md](docs/design/inventory.md) | Source inventory of Agentbox components and protocol edges |
| [diagram-review.md](docs/design/diagram-review.md) | Review notes on the design diagrams |
| [step-1.md](docs/expectations/step-1.md) | What the first build step must do, and its HTTP interface |
| [step-2.md](docs/expectations/step-2.md) | What the second step must do: invitations, pods behind the gate, isolation, export. Released |
| [docs/crates/](docs/crates/) | One page per crate: what it is for, what it promises, what it leaves out |
| [docs/diagrams/](docs/diagrams/README.md) | Diagrams of the first build step, each citing the code it was drawn from, with a register of known limits |

Some links inside these documents point at sibling checkouts on the author's machine and will not resolve on GitHub.

## Contributing

It is early. The most useful contribution right now is a challenge to the design: open an issue naming the decision (for example "ADR D07") and what you think is wrong with it. Security reports go through [private vulnerability reporting](SECURITY.md).

## Licence

[AGPL-3.0-only](LICENSE), matching `solid-pod-rs`, which every node runs.

## Acknowledgements

Stratum stands on [Solid](https://solidproject.org/), [Nostr](https://github.com/nostr-protocol/nips) and its NIP-98 and NIP-59 specifications, and the work already done in [Agentbox](https://github.com/DreamLab-AI/agentbox) and [solid-pod-rs](https://github.com/DreamLab-AI/solid-pod-rs).
