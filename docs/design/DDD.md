# Stratum domain model

> References to files of Agentbox or other sibling projects are by name only: those files are in the projects' own repositories, not in this one, so they are not links.

The central rule is that admitting a person, granting an application access to data and trusting a federation peer are three distinct decisions. Each has a different issuer, recipient and revocation effect. Keep the same distinction in the UI, persistent state, public APIs and audit stream. [Release scenarios](PRD.md) · [Architecture decisions](ADR.md)

## Language and ownership

| Context | Aggregate or entity | Commands, invariants and collaborators |
|---|---|---|
| Node administration | NodePolicy, identified by NodeId and policy revision | Bootstrap once, prove admin possession, edit by expected revision, preserve the original public binding across host restarts. NodeId survives restart. A node principal signs peer traffic; the administrator authorises policy changes. Publishes PolicyChanged. R01, R10. |
| Membership | Invitation, Admission reservation, Membership | Issue (administrator or steward), redeem, reconcile, suspend, resume and archive. A steward's issue is refused when members holding a slot and outstanding invitations already fill capacity, decided in the same transaction as the issue, as is the refusal of the steward's own key, a member, or a key the administrator removed or cancelled. Membership key is node plus tenant principal. Capacity includes active and pending reservations; suspended tenants retain their slot until archival. Expiry and revocation are checked during redemption. Publishes MembershipActivated and MembershipSuspended. R02, R03, R07. |
| Pod ownership | PodBinding, Grant | Bind one membership to its canonical pod origin and lowercase 64-char hex root (`/pods/<64-hex>/`, never `npub`). The tenant's client signs NIP-98 `.acl` `PUT`/`DELETE` for grantee (per-installation app DID), container and modes (never `Control`), with no lifetime; Stratum previews the Turtle diff and verifies read-back. `solid-pod-rs` runs on an internal network with registration closed; `stratum-gate` identifies the requester from NIP-98, enforces active membership for owner and requester, strips `x-pod-admin-key` and `x-invite-token`, and forwards the original `Authorization` header. Only the controller's provisioner holds the pod server's pre-shared admin key for `/_admin/provision/{pubkey}`. Platform services (session plane, memory export, vault sync, graph projection, federation inbox) are grantees like any application, each with a per-tenant app DID. Owner export (`stratum export`) walks LDP containers over authenticated Solid HTTP, signed by the owner's client. R03, R04, R05, R07. |
| Application catalogue | PackageRelease | Admin approves or withdraws an immutable OCI digest plus manifest (lifecycle: `ephemeral job` vs. `long-lived sidecar`; tenancy: `per-tenant` vs. `node-shared`; declared contracts, health check, grants and state format). Availability for new installations and emergency disablement of existing ones are distinct operations. R05, R10. |
| Installation and execution | Installation, SidecarInstance, Job and Lease | Owner installs a release, receives a dedicated per-installation app `did:nostr` keypair held in `stratum-signer`, grants pod access, schedules work or withdraws consent. A per-tenant job or sidecar belongs to exactly one installation and tenant; node-shared sidecars activated by the administrator (`system-one-proxy`, embeddings, Headroom compactor) enforce `(tenant_did, policy_rev, data_class, budget)` per brokered request with zero cross-tenant cache leakage. A lease has an expiry, generation and short-lived opaque token. Only the current generation may access pods (via `stratum-pod-proxy`) or finalise a job. `stratum-runner` launches job containers (including supervised sidecar workers) and interactive workspace containers on a rootless daemon with bounded capabilities and no Docker socket. R05–R07, R10–R14. |
| Federation | PeerAgreement, OutboundEnvelope, InboxReceipt | Enable peer, send addressed message, accept, retry, withdraw trust. Peer agreement binds authenticated identity, allowed direction, kinds and endpoint. Exchange is node key to node key; a tenant recipient is a routing field inside the rumor, delivered locally under that tenant's inbox grant. Transport acknowledgement belongs to the envelope; durable delivery belongs to the recipient. R08, R09. |
| Operations | AuditRecord, BackupManifest, RestoreRun | Append attributable, hash-chained changes, check component readiness, checkpoint application and pod state, restore on isolated volumes. Administrative queries are redacted and tenant queries are owner-scoped. R01, R07, R10. |

A **principal** is identified canonically by did:nostr and the 64 lowercase hex characters of its x-only public key. Authenticate possession before acting. Sovereign DID keys remain with their holders. Losing the last copy ends the ability to authenticate as that DID. A fresh key is a distinct principal and inherits no membership, resources, grants or offices. This applies to administrators too. A **tenant** is a locally admitted principal acting as a resource owner. An **administrator** is entitled to manage membership and node policy. A **peer** is an independently operated node. A **grant** gives a named principal specific resource modes. A **lease** gives a particular worker time-limited authority to attempt a job. Use typed identifiers for node, tenant, installation, job, package digest and event ID. A caller-supplied path or namespace never establishes tenant identity.

## Extension boundaries

[D20 and D21](extensions.md) distinguish the following owners. A **publisher** owns package source, build inputs and state migrations. The **catalogue** binds a reviewed manifest to an immutable release. The **installation** binds that release to one member’s consent. A **lease** authorises one execution generation. Upgrading a release changes neither the owner nor the scope of consent.

A supervised **sidecar** is the desired running state of an installation. Its worker can expire and be replaced. Readiness belongs to the current lease. A tool call has an operation ID and can finish with an unknown outcome. Reconcile durable effects before resubmission. A **job** has a finite attempt and a distinct occurrence key. An installation may use a **broker** for authorised shared infrastructure. The broker owns routing and policy checks. The provider owns computation.

A deployment operator tracks the previous and next owner of each migrated workload outside the node schema. The [Agentbox transfer record](agentbox-retirement.md) is one example. Its archive grants no membership, package approval or peer trust.

## Context map

```mermaid
flowchart LR
    Admin[Administrator] --> Config[Node policy]
    Admin --> Admission[Membership]
    Admission -->|provision by operation ID| Pod[Pod ownership]
    Tenant[Tenant] -->|client-signed ACL consent| PodGate[Pod ingress gate]
    Tenant --> Install[Installation]
    Publisher[Extension publisher] -->|image digest and manifest| ReviewPackage[Package review]
    Admin --> ReviewPackage
    ReviewPackage --> Catalogue[Approved releases]
    Catalogue --> Install
    PodGate -->|forwarded NIP-98| Pod[Pod ownership]
    Pod -->|effective grant| Install
    Admission -->|membership status| PodGate
    Admission -->|membership status| Install
    Install -->|scoped lease| Worker[Worker runner]
    Worker -->|lease token| PodProxy[Pod proxy, one process per lease socket]
    Install -->|declared secrets, released once per lease| Worker
    Worker -->|approved, consented destinations only| JobEgress[Job egress service]
    PodProxy -->|app-signed NIP-98| PodGate
    Obsidian[Obsidian tenant editor] -->|conditional sync| PodGate
    Pod -->|tenant revision| VC[VisionClaw]
    VC -->|gated proposal| Forum[Forum]
    Review[Forum admins] -->|signed decision| Forum
    Forum -->|approved write| Corpus[Formal corpus]
    VC -->|approved decision and write grant| Corpus
    Config -->|peer agreements| Bridge[Federation adapter]
    Peer[Trusted peer node] <--> Bridge
    Bridge -->|app-signed delivery under tenant inbox grant| PodGate
    Tenant -->|signed memory grant to a peer's principal| MemGrant[Memory grants]
    Bridge -->|grantee-signed request and answer| MemGrant
    MemGrant -->|read-only grant socket| Memory[Member memory]
```

The controller owns orchestration state. The pod service owns resource bytes and effective access control. The runner owns an attempt's temporary execution environment. On the federation boundary translate an external envelope into an authorised inbox operation only after identity and recipient checks. Keep payloads inert. None of these contexts needs to understand how the setup frontend renders TOML.

## Lifecycles and partial failure

**Membership.** An invitation progresses from issued to redeemed, expired or revoked. Redeem verifies node, subject, expiry, challenge and current admin authority. In one controller transaction consume the invite, reserve capacity and create a provisioning operation. An authenticated retry by the same owner returns that operation. The reconciliation worker ensures the pod exists and is bound to the expected owner, then checks owner access before activation. Conflict on an existing root with different ownership stops reconciliation. Surface repairable failures to the administrator with reservation and operation intact. Explicit cancellation reconciles partially created resources before releasing capacity.

**Withdrawal of access.** Revocation and suspension enforce two layers without requiring Stratum to hold a tenant's sovereign private key. For **installation grant withdrawal**, the tenant's client signs the `.acl` `PUT`/`DELETE` directly while Stratum immediately disables that installation's app keypair in `stratum-signer` and invalidates active leases — worker pod access via `stratum-pod-proxy` stops on the next request even if the tenant is offline before `.acl` cleanup completes. For **administrator suspension**, a suspension request immediately changes local dispatch policy and increments `authority_rev` (instantly invalidating `authority_rev`-bound browser sessions), cancels queued work, invalidates leases, terminates workers, disables all of that tenant's installation app keys in `stratum-signer`, and flips the Stratum pod ingress gate to block direct HTTP/Obsidian access to that tenant's pod (while `solid-pod-rs` remains unreachable directly on the internal network). The owner's WebID profile document stays readable; requests signed by the suspended principal against other pods are refused at the gate. Expose suspension in progress until worker drain and local enforcement are confirmed. Prior disclosures cannot be recalled. Resume requires a fresh policy evaluation; a grant revoked during suspension stays revoked. Archive follows a completed suspension and is the administrator's copy of the pod data (`.tar.zst` + SHA-256 manifest); the owner's own copy is `stratum export`, and per-member restore is Step 5. A restored archive enters a disabled state pending admin action.

**Installation.** Prepare validates package digest, requested grants, state version and runner constraints. Activation records the tenant's consent and observed grant. Drain stops new dispatch and waits for or cancels attempts. Upgrade stages a new revision and isolates its state changes; switch only once health and compatibility checks pass. Removal withdraws credentials, releases leases and applies the owner's retention choice. A failed installation never makes the node's administrative surface unavailable.

**Execution.** A scheduled occurrence has a unique key comprising installation, schedule and period. Claim a lease transactionally. Before a side effect, check current membership, grant and lease generation. The report writes to a deterministic resource using conditional creation. On retry verify the existing resource against the expected job identity and content before acknowledging completion; a conflicting resource becomes a visible conflict. This proposal covers the sample application's idempotency. Future plugins must define their own retry semantics for external effects.

**Federation.** Commit outbound intent and envelope identity before sending. Retransmit the original envelope after reconnect and recheck peer policy at dispatch. At receipt, unwrap with the node key in `stratum-signer`, then validate the seal signer against the peer agreement, the kind, the local recipient and applicable expiry. Reserve a unique inbox key for sender, receiver and rumor ID (stable across re-wrapping), commit the deterministic inbox resource, then mark delivered. Restart reconciles a pending receipt. Quarantine conflicting content and retain rejection metadata without exposing private payloads. A relay acknowledgement alone cannot advance application delivery. Observe a receiver-side receipt when the peer has no receipt protocol.

## Durable data and API ownership

| Data | Authoritative store | External contract |
|---|---|---|
| Deployment policy and approved admin identity | Revisioned TOML with separate `stratum-signer` custody (node & app keys only) | Local loopback setup (SSH forward, NIP-07 / `stratum sign-challenge`), NIP-98 API/CLI (`stratum-node-cli`), validate, diff and atomic apply |
| Invitations, membership lifecycle, capacity reservations, sessions | Controller SQLite database (with `authority_rev` for session invalidation) | Admin NIP-98 issue/revoke/inspect; subject single-use nonce challenge, redeem and poll |
| Canonical resource, ACL, export | Internal-only `solid-pod-rs` (`/pods/<64-hex>/`, registration closed) behind Stratum pod ingress gate | Authenticated Solid HTTP (forwarded NIP-98); client-signed `.acl`; version-checked writes; LDP-traversal owner export (`stratum export`, `.tar.zst` + SHA-256 manifest) |
| Release metadata, installation revisions, leases | Controller SQLite database; immutable OCI package digest; per-installation app keys in `stratum-signer` | Admin catalogue; tenant install, client-signed consent, run, status, `stratum-pod-proxy` (one process, one socket and secret per lease; `stratum-node-sdk`, unpublished), and disable |
| Peer configuration and delivery state | Peer policy declared dynamically in TOML; queued envelopes and `(sender_did, recipient_did, rumor_id)` receipts in controller SQLite | Admin peer policy plus signed wire exchange |
| Audit and recovery | Append-only hash-chained audit records; quiesced `VACUUM INTO` + hashed `manifest.json` covering SQLite DB, pod data volume, `stratum.toml`, public bindings, the `age`-encrypted signer keystore and the audit tail hash (and per-tenant `pg_dump` once introduced) | Scoped status, admin incident inspection, `stratum backup`/`restore`/`verify-restore` with egress paused until verified |

An operation ID spans admin request, controller transaction, worker attempt and resource receipt. Tenant, principal, policy revision, target, outcome and timestamp are audit metadata. Exclude tokens, key material, invite proofs and private report bodies. Concurrency tests should run two distinct callers and force a restart between each external side effect and its local acknowledgement.

## First interoperability fixture

Use two independently configured Stratum nodes. Record the direction, canonical test envelope, verified seal signer, allowed kind, intended receiver, rumor ID, transport outcome and receiver's durable inbox record. Change the recipient while retaining valid signing authority and require zero commits. Test replay, outage and peer withdrawal separately. See the [LAN trial](../evidence/step-4/step-4a-lan-federation-trial.md) for the exercised subset.

For offline wire compatibility, retain benign `nostr-pod-bridge` vectors with test keys. Distinguish the outer event from the sealed sender and stable rumor ID. A relay NIP-20 `OK` alone says nothing about inbox delivery. D07 and D23 remove any need for a running legacy peer.

The pod grant/revocation design is now resolved (client-signed `.acl` + per-installation app keys in `stratum-signer` + Stratum pod ingress gate) and will be verified via the two-owner direct-HTTP grant/revoke exercise (R04, R07). Verify node-to-node NIP-59 kind `1059` over the two-node exchange (R08).

**Agent runtime context.** A tenant owns agent profiles and a private per-tenant tmux session plane (`stratum-sessions` running on an isolated socket inside that tenant's workspace, accessed via authenticated `stratum attach` and the `stratum-sessions` commands). Each session tab binds one tenant DID, delegate, workspace, harness revision, instruction snapshot, skill set, model policy and lease generation (`@stratum-lease-gen`). A memory collection has an owner, permitted readers/writers and retention policy. A model budget reservation belongs to a tenant and job. The session never becomes a tenant principal merely by selecting a model, and a tmux tab name alone never grants authority. Attach, launch, resume, programmatic send, tool invocation and memory access revalidate current membership and grants; suspension tears down the tenant's tmux server immediately. R11–R14. [Detailed contract](agent-runtime.md)

**Knowledge and provenance contexts.** A WorkingVault is owned by a tenant DID and contains versioned resources. In the deferred history design, a GitMark identifies a restorable content revision when its objects are retained; a Blocktrail supplies a separately verifiable commitment. A VisionClaw projection is keyed by owner DID, vault and source revision. A FormalCorpus exposes one conditional apply contract shared by authorised executors. A Proposal binds a disclosed evidence revision and patch to its formal target. A ForumDecision binds the authorised reviewer DID to the proposal and outcome. An ApplicationReceipt records the formal revision produced. A forum administrator decides. The forum or an explicitly write-gated VisionClaw agent records application against a unique decision ID. A proposal grant permits only submission. R15–R18. [Contracts and invariants](knowledge-and-history.md)

## Workspace profile context

**Language.** A *profile* declares a workspace's agent environment as *features*. The *projector* writes a profile into each harness on attach and records every entry in its *ledger*. An *owner entry* is anything in a harness configuration the projector did not write. The *hub* runs MCP servers outside the workspace: a *resident server* once for all callers, a *per-connection server* once for each. *Shared memory* is an operator's existing corpus, written only by its own governed server. D15, D16. [Contract](../expectations/step-4b-profile.md)

```mermaid
flowchart LR
    Admin[Administrator] -->|writes| Profile[Profile document]
    Admin -->|writes, host only| HubCfg[Hub config and credential files]
    subgraph Host
        Runner[Runner] -->|tier 1: policy at creation| WS
        Hub[stratum-hub] -->|one process, shared| Resident[Resident MCP servers]
        Hub -->|one process per connection| PerConn[Governed memory server]
        Relay[Sidecar relay] --> Sidecars[Named sidecars]
        PerConn --> SharedDB[(Shared memory corpus)]
        TenantMem[stratum-memory] --> TenantDB[(Tenant memory, one database per member)]
        Egress[stratum-egress proxy] -->|allowlisted HTTPS| Named[Named hosts]
        Gateway[stratum-gateway, one socket per member] -->|budgeted, consented routes| Models[Model routes]
        HubCfg --> Hub
    end
    subgraph WS[Workspace container, no network]
        Projector[Projector, on every attach] -->|tier 2: writes and records| Harness[Harness configs]
        Projector --> Ledger[Ownership ledger]
        Harness --> Bridge[stratum-ws-bridge]
    end
    Profile --> Projector
    Bridge -->|Unix socket| Hub
    Bridge -->|Unix socket| Relay
    Bridge -->|Unix socket| TenantMem
    Bridge -->|Unix socket| Egress
    Bridge -->|Unix socket, read-only mount| Gateway
    TenantMem -. read-only, never writes .-> SharedDB
```

**Invariants.** The projector removes only what its ledger records and never edits an owner entry. A request to the hub selects a configured name; no request field reaches a command line, an environment or a path. A hub child starts with a cleared environment. The workspace holds no credential for anything the hub serves. A shared corpus has one writer implementation; `stratum-memory` reads it and refuses to write it. A feature whose required service does not answer is absent, never half-applied.

**Lifecycle.** On attach the projector reads the profile, probes each required service, resolves single-slot claims, writes each harness and then the ledger. A dropped feature's entries go on the next attach. A resident server that dies is restarted by the hub; a per-connection server ends with its connection.
