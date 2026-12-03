<p align="center">
  <img src="assets/stratum-hero.svg" alt="Stratum: a multi-tenant sovereign node. Five stacked layers: tenants, gate, pods, signer, workers. Pre-release, design stage." width="100%">
</p>

<p align="center">
  <img alt="Status: pre-release" src="https://img.shields.io/badge/status-pre--release-e8a86b?style=for-the-badge">
  <img alt="Stage: design" src="https://img.shields.io/badge/stage-design-f4d9a0?style=for-the-badge">
  <img alt="Code: early, six crates" src="https://img.shields.io/badge/code-early%20%C2%B7%206%20crates-5b6fd6?style=for-the-badge">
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
  <img alt="crates.io: not yet published" src="https://img.shields.io/badge/crates.io-not%20yet%20published-lightgrey?style=flat-square&logo=rust">
  <img alt="Last commit" src="https://img.shields.io/github/last-commit/DreamLab-AI/stratum?style=flat-square">
  <img alt="Open issues" src="https://img.shields.io/github/issues/DreamLab-AI/stratum?style=flat-square">
</p>

> [!WARNING]
> **Stratum is a pre-release.** Nothing here is installable, nothing is published to crates.io and nothing has been deployed. The repository holds the design and the six crates of the first build step: a node daemon that can be set up, configured, backed up and restored on loopback only. It has run in tests and on a development machine, not on a host. Statements below about what Stratum *does* describe what the design commits to building. Interfaces and the build order may change before the first deployment.

## State of the repository

| Area | Now |
|---|---|
| Design | Scope, requirements, decisions and domain model under [`docs/design/`](docs/design/). A working draft: the build corrects it as it goes. |
| Step 1 contract | [`docs/expectations/step-1.md`](docs/expectations/step-1.md), with a log of every change the build has forced, and its [design review](docs/expectations/step-1-design-review.md) by a different model family. |
| `stratum-node-core` | Built, 104 tests. `did:nostr` identity, typed identifiers, signed-request verification and signing (NIP-98 profile, BIP-340 through `k256`, checked against the published vectors), bootstrap claim bodies. |
| `stratum-node-config` | Built, 133 tests. `stratum.toml` schema, validation, comment-preserving change preview, public-config hash. |
| `stratum-node-cli` | Built, 74 tests. The `stratum` operator client: keys, setup, config preview and apply, backup. Refuses any address that is not loopback. |
| `stratum-store` | Built, 88 tests. SQLite state: config revisions, single-use bootstrap claim, request replay table, hash-chained audit log, snapshot. |
| `stratum-signer` | Built, 57 tests. Node key custody, purpose-bound signing, backup of the key to post-quantum `age` recipients. |
| `stratum-controller` | Built, 78 tests. The `stratumd` daemon: loopback HTTP API, setup page, bootstrap claim, config apply, signed backup, restore and its verification. One test drives it with the real `stratum` binary from setup through restore. |
| Review | Three independent code reviews by a different model family. [Round 1](docs/reviews/step-1-code-review-core-config.md): eleven defects, fixed. [Round 2](docs/reviews/step-1-code-review-round-2.md): four high and seventeen medium findings, fixed; four of those fixes close a race or a disk-sync ordering and have no deterministic test. [Round 3](docs/reviews/step-1-code-review-round-3.md), the release gate over the daemon, the client and the round-2 fixes: no high, two medium and twenty-two low findings, four of them marked as blocking publication. **Round 3 findings are open on `main`.** |
| Not written | Deployment files, and every later component in the table below. |
| Not done | The setup page has not been loaded in a real browser. Nothing has run on a host. |
| Published / deployed | Nothing. |

## What Stratum is

Stratum is a design for a small, self-hosted node that several people share without sharing authority. One administrator runs the host, approves software and admits members by invitation. Each member owns a [Solid](https://solidproject.org/) pod, holds their own keys, and decides which approved applications and agents may read or write their data.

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
| Status | Running | Design only |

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

Each step ends with an acceptance run on the target host. Nothing is ticked because nothing has been built.

- [ ] **Step 0 · Preflight.** Choose storage and ports, create the tunnel and canonical origin, install the rootless Docker daemon.
- [ ] **Step 1 · Fresh install.** Boot an unconfigured, supply-chain-pinned Compose project and configure it only through the setup interface and CLI. Minimal backup and restore.
- [ ] **Step 2 · Membership and pods.** Admit two test members by invitation behind the gate and prove they cannot reach each other's data.
- [ ] **Step 3 · Isolated work and revocation.** Run the same application image for both members under owner-signed grants. Prove crash recovery, mid-flight grant withdrawal and suspension.
- [ ] **Step 4a · Federation transport.** Exchange messages node to node with a fixture peer; test outage, replay and trust withdrawal.
- [ ] **Step 4b · Sessions, instructions and skills.** Per-member agent sessions with `stratum attach` over an authenticated stream.
- [ ] **Step 4c · Memory and model routing.** One memory sidecar per member; the model gateway with budgets.
- [ ] **Step 4d · Optional sidecars.** Opt-in skill picker and context compactors, each fail-open.
- [ ] **Step 5 · Knowledge and full restore.** Obsidian sync, per-member VisionClaw isolation, forum-governed ontology changes and a full-stack restore test.
- [ ] **Step 4a-live · Agentbox exchange.** Deferred until the Agentbox-side federation work lands. Blocks nothing above.

## Crates

Three crates are intended for [crates.io](https://crates.io/). None is published.

| Crate | Purpose | State |
|---|---|---|
| `stratum-node-core` | `did:nostr` types, typed identifiers, signed-request verification, bootstrap claim types | In the repository, unpublished |
| `stratum-node-config` | Versioned `stratum.toml` schema, validation and change preview | In the repository, unpublished |
| `stratum-node-cli` | The `stratum` command-line tool | In the repository, unpublished |

The remaining crates in the component table above are internal to the node.

## Design documents

These are working design records, not user documentation. Guides, operator runbooks and API references will be written after the first deployment lands.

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

Some links inside these documents point at sibling checkouts on the author's machine and will not resolve on GitHub.

## Contributing

It is early. The most useful contribution right now is a challenge to the design: open an issue naming the decision (for example "ADR D07") and what you think is wrong with it. Code contributions will make sense once Step 1 exists.

## Licence

[AGPL-3.0-only](LICENSE), matching `solid-pod-rs`, which every node runs.

## Acknowledgements

Stratum stands on [Solid](https://solidproject.org/), [Nostr](https://github.com/nostr-protocol/nips) and its NIP-98 and NIP-59 specifications, and the work already done in [Agentbox](https://github.com/DreamLab-AI/agentbox) and [solid-pod-rs](https://github.com/DreamLab-AI/solid-pod-rs).
