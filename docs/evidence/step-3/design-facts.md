# Step 3 design facts

Prepared 4 December 2026 against `main` at `f1f4401`, for the lead engineer writing the Step 3 contract. Read-only research: nothing in the repository was changed except this file, no host was contacted and no container was run. Citations are `path:line` relative to the repository root. Design documents are a working draft; where they disagree, the disagreement is listed in section 4 and not resolved. Items marked ★ in section 4 look owner-level or irreversible.

Abbreviations: PRD, ADR, DDD, scope and AR are `docs/design/PRD.md`, `ADR.md`, `DDD.md`, `scope.md` and `agent-runtime.md`; S2 is `docs/expectations/step-2.md`.

---

## 1. What the design says Step 3 must deliver and prove

### 1.1 The step itself

| Source | Text |
|---|---|
| `docs/design/PRD.md:50` | "3. **Isolated plugin execution and revocation:** Add `stratum-signer` (node + per-installation app keys), `stratum-runner` (rootless Docker backend, job profile), per-lease `stratum-pod-proxy`, published `stratum-node-sdk`, approved OCI package catalogue and the scheduled report worker, including crash recovery, grant withdrawal and admin suspension (R05–R07)." |
| `docs/design/scope.md:133` | "Step 3 · Isolated report & revocation — Add `stratum-signer`, `stratum-runner` (rootless Docker backend, job profile) and `stratum-pod-proxy`. Run the same report OCI digest for both tenants with client-signed `.acl` grants. Verify crash recovery, mid-flight grant withdrawal and admin suspension (R05–R07)." |
| `README.md:299` | "Step 3 · Isolated work and revocation. Run the same application image for both members under owner-signed grants. Prove crash recovery, mid-flight grant withdrawal and suspension." |
| `docs/design/ADR.md:7` (D01) | `stratum-node-sdk` is "Step 3"; `stratum-runner` stays `publish = false`, behind a `RuntimeBackend` trait "with a single Docker implementation". |
| `docs/design/scope.md:119` | "`stratum-node-sdk`, `stratum-signer` and `stratum-runner` in Step 3". (`stratum-signer` already exists since Step 1; see 3.4.) |

### 1.2 Acceptance rows (verbatim)

**R05** (`docs/design/PRD.md:27`): "Approved packages and revocable installation grants — Install the same approved report OCI digest for A and B, minting a dedicated per-installation app DID in `stratum-signer` for each. The platform baseline services (session plane, memory export, vault sync, graph projection, federation inbox) use the same path: each is offered at activation with its own app DID and Turtle diff, and a declined one stays off. Show owner, requested containers, operations, Turtle ACL diff and version before the tenant's client signs the `.acl` `PUT`. Reject an unapproved digest, undeclared capability, `acl:Control` delegation or request directed to another owner."

**R06** (`docs/design/PRD.md:28`): "Isolated, repeatable work — Run A and B concurrently with distinct inputs through `stratum-runner` (ephemeral job-profile containers on the rootless tenant daemon, with no Docker socket) and `stratum-pod-proxy` (per-lease opaque token). Each receives the expected report under its own pod URL. Crash after output commit and before acknowledgement; retry produces one result for the period. A worker cannot read the other work directory, logs, SQLite DB, signer or control socket."

**R07** (`docs/design/PRD.md:29`): "Revocation, suspension and archive — Revoke B's grant while B has queued work: disabling B's installation app key in `stratum-signer` and invalidating active leases stops newly authorised writes on the next proxy request (even before `.acl` cleanup), while A finishes. Admin suspension increments `authority_rev` (invalidating sessions), drains workers, disables B's app keys and blocks B's direct pod HTTP traffic at the Stratum ingress gate without requiring B's private key. B's WebID profile stays readable, B's other resources return 403, and a request signed by B against A's pod is refused even where A's ACL still names B. Archive yields an owner-scoped LDP export with a verified restore. Record and retry incomplete external revocations."

R10 also names a Step 3 piece: "Roll back a worker version with compatible state; block incompatible rollback" (`docs/design/PRD.md:32`) and verification that "every app key answer[s] a signing challenge" on restore (same line; `docs/design/ADR.md:14`).

### 1.3 The sample application

`docs/design/scope.md:121`: "a scheduled report that reads one granted pod container and writes a dated result back to that owner's reports container. Schedule the same package for Alice and Bob. The controller owns the clock and retry key; the pod owns the input, result and access decision; the worker owns only temporary files. Crash after the result write and before job acknowledgement. Recovery should find the existing result for that installation and period. Revoke Bob's grant while Alice's job is running. Bob's next write should fail and Alice's should finish."

`docs/design/DDD.md:57` (Execution): "A scheduled occurrence has a unique key comprising installation, schedule and period. Claim a lease transactionally. Before a side effect, check current membership, grant and lease generation. The report writes to a deterministic resource using conditional creation. On retry verify the existing resource against the expected job identity and content before acknowledging completion; a conflicting resource becomes a visible conflict. This proposal covers the sample application's idempotency."

### 1.4 Items Step 2 deferred to Step 3 (and every other "Step 3" mention)

| Item | Where flagged |
|---|---|
| Suspension, resumption, archive, grant withdrawal (R07) | S2:23 |
| Reads without a signature, including resources an owner made public | S2:24; S2:193; `docs/crates/stratum-gate.md:58` |
| A storage quota per tenant ("Step 2 stops all writes when the pod volume runs low") | S2:26; S2:208 |
| A WebID profile document ("In Step 2 a tenant's identity is their `did:nostr`") | S2:27; S2:193; `docs/design/PRD.md:11` |
| Removing the pod directory of a cancelled member ("Removing it is Step 3 (archive)") | S2:105 |
| Re-admission of a cancelled key, "with member removal in Step 3" | S2:219 |
| Gate bound on a controller that is down: D04 "blocking suspended tenants" needs the directory lease; the lease (300 s) already exists | `docs/expectations/step-2-design-review.md:43` (C19); S2:52 |
| A `reserved` member's slot: workaround exists (administrator cancel, added in Step 2) | `docs/expectations/step-2-design-review.md:53` (C29); S2:71 |
| 403 versus 404 and public reads for a suspended owner: "Record both as a contract change against D04 (public reads and the profile arrive in Step 3)" | `docs/expectations/step-2-design-review.md:59` (R05) |
| `stratum-signer` "moves behind a socket in Step 3" | `docs/expectations/step-1.md:23`, `:105` |
| Public-origin work is a separate later step, not Step 3 | S2:21; `docs/design/scope.md:132` |

`crates/stratum-node-cli/src/join.rs:197` says "Step 3: redeems…". That is a numbered step in the `join` procedure, not the build step. Ignore it. There is no other "Step 3" in the code or deployment files (grep of `crates/` and `deploy/`).

### 1.5 Wider obligations the design attaches to the Step 3 machinery

- Tenant-facing journey: pick the report application from the approved catalogue; "See the exact input and output containers before granting access"; inspect only own jobs and results; withdraw the grant; export (`docs/design/PRD.md:11`). Application author: "versioned package with its digest, entry point, input and output grants, resource limits and health check. The administrator reviews it once. Each tenant chooses whether to install it. A failed upgrade affects the installation that requested it." (`PRD.md:13`).
- Administrator operations: "approve package … suspend, resume, export/archive" with actor, target, operation ID and outcome audited (`PRD.md:41`). Tenant operations: "application consent, run status, report retrieval … grant withdrawal and data export. Return an operation ID for work that can survive a client disconnect." (`PRD.md:42`).
- Catalogue: "Admin approves or withdraws an immutable OCI digest plus manifest… Availability for new installations and emergency disablement of existing ones are distinct operations" (`docs/design/DDD.md:12`).
- Installation lifecycle `prepare → migrate → activate → drain → upgrade → remove` with durable operation ID; "A rollback reinstates the previous digest only when it can read the current state version" (`docs/design/ADR.md:11`; `docs/design/scope.md:78`; `docs/design/DDD.md:55`).
- Results between agents: "a job whose result exceeds every message cap in the path is retrieved complete and hash-verified by its dispatcher, and a result over a configured limit produces a refusal at the sender" (`docs/design/agent-runtime.md:79`). This is stated under the agent runtime but concerns "the job-result path".
- Audit hygiene: "Exclude tokens, key material, invite proofs and private report bodies" (`docs/design/DDD.md:72`).
- Concurrency testing expectation: "two distinct callers and force a restart between each external side effect and its local acknowledgement" (`docs/design/DDD.md:72`).

---

## 2. The runner and worker model in the design

### 2.1 Components and who holds what

| Component | Design statement | Citation |
|---|---|---|
| `stratum-runner` | "Dedicated narrow runner service behind a `RuntimeBackend` trait with one implementation, Docker, talking to a dedicated **rootless** Docker daemon reserved for tenant workloads (never the host's rootful socket, and no socket in the controller, gate or workers)". Consumes "signed launch requests for approved OCI digests, injects only the per-lease proxy token / capability token and attempt storage, reports results and releases resources." Not published. | `scope.md:93`; `ADR.md:11` |
| Controller | Dispatches "jobs to `stratum-runner` with owner, installation, lease token, deadline and idempotency key"; owns quotas, drain, upgrade. | `scope.md:90` |
| `stratum-gate` (pod ingress + per-lease pod proxy) | "Only the proxy half reaches `stratum-signer`, and only for app-key signing." Fails closed when its membership view is unreadable. | `scope.md:91`; `scope.md:9` |
| `stratum-signer` | "Isolated custody process holding only node, per-installation application and capability-token signing keys (never tenant keys)"; "Narrow socket interface used by `stratum-pod-proxy` and `stratum-federation`; immediate key disablement on revocation or suspension." | `scope.md:92` |
| `stratum-node-sdk` | Typed client for the proxy, lease-token headers, "stateless sidecar capability-token (JWS) verifier and plugin/sidecar manifest contract". Published. | `scope.md:88` |
| Tenant client | Holds the sovereign key; "signs NIP-98 `PUT`/`DELETE` to `<container>.acl` at consent and withdrawal (Stratum previews the Turtle diff and verifies read-back)". | `ADR.md:10` (D04); `DDD.md:11` |

### 2.2 Profiles

- **Job** profile: "`--read-only`, `--cap-drop=ALL`, `--security-opt=no-new-privileges`, CPU/RAM/PID limits, egress only to `stratum-pod-proxy`" plus "fresh attempt tmpdir" (`ADR.md:11`; `scope.md:93`). Per-installation workers "access pods only via `stratum-pod-proxy` (per-lease opaque token wrapped by `stratum-node-sdk`)" (`ADR.md:11`).
- **Workspace** profile: "non-root, `--cap-drop=ALL`, `no-new-privileges`, read-only image, writable tenant home volume, egress only through the allowlisting proxy" with "a fresh harness home" (`AR:38`; `scope.md:93`). Used by the interactive session plane, which the delivery order puts in Step 4b (`PRD.md:53`).
- The design's own example table puts the "Scheduled report (Step 3)" under "Ephemeral Job × per-tenant" (`scope.md:73`). The three records are kept distinct: catalogue package, owner installation, running lease or instance (`scope.md:76`).

### 2.3 Leases, grants, installations

- **Lease**: "has an expiry, generation and short-lived opaque token. Only the current generation may access pods (via `stratum-pod-proxy`) or finalise a job." (`DDD.md:13`). A lease "gives a particular worker time-limited authority to attempt a job" (`DDD.md:17`). Claimed transactionally (`DDD.md:57`).
- **Grant**: "gives a named principal specific resource modes" (`DDD.md:17`). Pod grant: "The tenant's client signs NIP-98 `.acl` `PUT`/`DELETE` for grantee (per-installation app DID), container, modes (never `Control`) and lifetime; Stratum previews the Turtle diff and verifies read-back." (`DDD.md:11`). Who signs: the tenant client only. The node signs nothing in the ACL. "Lifetime" appears in the grant description; how a lifetime is expressed in a WAC `.acl` is not stated anywhere.
- **Installation**: "Owner installs a release … receives a dedicated per-installation app `did:nostr` keypair held in `stratum-signer`, grants pod access, schedules work or withdraws consent. A per-tenant job or sidecar belongs to exactly one installation and tenant" (`DDD.md:13`). Portable installation metadata and user-facing resources "in the pod"; "process state and leases in the host; keep secrets in custody" (`scope.md:76`).
- **Withdrawal, installation grant** (`DDD.md:53`): "the tenant's client signs the `.acl` `PUT`/`DELETE` directly while Stratum immediately disables that installation's app keypair in `stratum-signer` and invalidates active leases — worker pod access via `stratum-pod-proxy` stops on the next request even if the tenant is offline before `.acl` cleanup completes."
- **Suspension, administrator** (`DDD.md:53`): "immediately changes local dispatch policy and increments `authority_rev` (instantly invalidating `authority_rev`-bound browser sessions), cancels queued work, invalidates leases, terminates workers, disables all of that tenant's installation app keys in `stratum-signer`, and flips the Stratum pod ingress gate to block direct HTTP/Obsidian access to that tenant's pod… The owner's WebID profile document stays readable; requests signed by the suspended principal against other pods are refused at the gate. Expose suspension in progress until worker drain and local enforcement are confirmed. Prior disclosures cannot be recalled. Resume requires a fresh policy evaluation; a grant revoked during suspension stays revoked. Archive follows a completed suspension and a verified owner LDP export… A restored archive enters a disabled state pending admin action."
- Membership summary (`DDD.md:10`): "Issue, redeem, reconcile, suspend, resume and archive… suspended tenants retain their slot until archival. … Publishes MembershipActivated and MembershipSuspended."
- Scope's list of departure semantics (`scope.md:57`): "Define suspension to stop running work, pending jobs and new grants. Archive needs an export and a restore drill."
- Owner-selection guidance (`scope.md:58`): "Prefer an owner-authorised grant during installation, a distinct revocable app identity and no standing host-wide right to impersonate owners."

### 2.4 Two-layer revocation, as designed

1. Layer 1 (immediate, node-side): disable app key in the signer; invalidate leases; proxy refuses on next request.
2. Layer 2 (eventual, pod-side): the tenant's client deletes or rewrites the `.acl`. "Record and retry incomplete external revocations" (`PRD.md:29`).
3. For suspension, the gate flips the owner and the requester to refused without the tenant's key (`ADR.md:10`).

### 2.5 Tenant runtime daemon and workspace volume

- The "tenant runtime" is "a dedicated rootless Docker daemon for tenant workloads" installed in Step 0 (`PRD.md:47`; `scope.md:125`, `:129`). It is "reserved for tenant workloads (never the host's rootful socket…)" (`scope.md:93`).
- **Workspace volume** (`AR:36`, recently added): "one persistent workspace volume for project work… a named Docker volume on the tenant runtime's rootless daemon, created when the tenant's first workspace worker starts and mounted read-write at `/workspace` in every workspace-profile worker of that tenant, and in no other tenant's. It is separate from the harness home… and from the pod. Recreating the worker, upgrading its image, restarting the node or the host leaves it intact. The volumes live under `storage.workspace_dir`, which the administrator points at the host's large disk; each has a size limit, `limits.workspace_bytes_per_tenant`, which the administrator can raise per tenant. A full volume fails that tenant's writes only. Job-profile workers get it only when the owner grants it to that installation, read-only by default. Suspension stops the worker and keeps the volume; departure deletes it after the same grace period as the pod. `stratum backup` does not include workspace volumes… The administrator has root on the host and can read it (D12)." Same in `ADR.md:18` (D09). Neither config key exists in code (see 3.6).
- **Resource limits**: job profile "CPU/RAM/PID limits" (`ADR.md:11`), "resource limits" in the package manifest (`PRD.md:13`; `scope.md:69`). No numbers are given anywhere. The quota for pods is `limits.min_pod_free_bytes`, a free-space floor, not a per-tenant figure (`S2:85`).
- **Egress**: job profile only to the pod proxy; workspace profile through an allowlisting proxy (`AR:38`). The mechanism for enforcing "egress only to X" on a rootless daemon is not stated.
- **Suspension of the workspace**: "terminates their tmux server/worker immediately so no live shell outlives suspension" (`AR:32`), which is Step 4b material.
- **Node-shared infrastructure sidecars** sit behind a broker; not Step 3.
- Capability tokens: EdDSA JWS, claims include `installation_id`, `lease_gen`, algorithm from an allowlist, issued by the signer "from a dedicated Ed25519 token key" and verified by a "maintained JOSE crate" (`ADR.md:11`; `AR:51`; `ADR.md:49`). The design says tokens are for "sidecar-backed / Tier 2 skill call[s]"; the job pod proxy uses an "opaque" per-lease token (`PRD.md:28`; `ADR.md:11`). Which of the two the report job carries is unstated (see Q15).

---

## 3. What Step 2 already provides, and what is missing

### 3.1 Member states and store

- Member states: `reserved`, `provisioned`, `active`, `cancelled` (`crates/stratum-node-core/src/admission.rs:325-336`, `#[non_exhaustive]`, published crate). `holds_slot` is true for the first three (`admission.rs:349-351`).
- Schema version 2 (`crates/stratum-store/src/schema.rs:25`). Tables: `meta`, `node_identity`, `bootstrap_token`, `config_revision`, `config_state`, `administrator`, `challenge`, `request` (`schema.rs:107`), `audit` (`schema.rs:118`), `invitation` (`schema.rs:134`), `member` (`schema.rs:144-155`). The `member` primary key is `did` and the state is a `CHECK (state IN ('reserved','provisioned','active','cancelled'))` (`schema.rs:144-148`); the invitation column is `UNIQUE`. A new state or a second membership for one DID therefore needs a table rebuild, and migration v3.
- Membership operations in the store: issue/revoke/list invitations, `redeem`, `mark_provisioned`, `record_provision_failure`, `confirm_member`, `cancel_member`, `repair_member`, `members`, `member`, `slots_used` (`crates/stratum-store/src/membership.rs:327-931`). There is no suspend, resume, archive or remove.
- Request table keyed by event ID, with unique `operation_id`, stores the response for resend (`schema.rs:107-116`; E1.8, E2.5 at S2:70). `Mutation` carries the operation ID into the audit detail (`crates/stratum-store/src/store.rs:1198-1199`).
- Audit: hash chain with domain `stratum.audit.v1` (`crates/stratum-store/src/audit.rs:21`). Action names present: genesis, node DID, bootstrap, config, store migrated, `invitation.issued|revoked`, `member.reserved|provisioned|activated|cancelled|repaired` (`audit.rs:32-63`). No action exists for any Step 3 concept. Audit encoding is versioned (`audit.rs:18`).
- None of these exist anywhere in `crates/`: tables or code for package, installation, grant, lease, job, schedule, app key, `authority_rev` or session. (grep for `authority_rev`, `installation`, `lease` in non-test code finds only the directory lease and docs.)

### 3.2 Directory long-poll and the gate

- `gate.sock` serves `GET /internal/v1/directory` only (`crates/stratum-controller/src/api/gate.rs:243`). Epoch per controller start, revision from 1 in memory, 300 s lease renewed by each answer, long-poll up to 30 s (`crates/stratum-controller/src/directory.rs:1-27`; S2:52, S2:170-172).
- Directory payload: `{"epoch","rev","lease_secs":300,"canonical_origin","pod_writes":"open|paused|low_space","members":[{"pk","state":"provisioned|active"}],"limits":{…}}` (S2:172). It carries no installations, no app keys, no suspended flag and no per-tenant limit.
- Gate decisions: author must be `active` or a `provisioned` owner on their own pod (`crates/stratum-gate/src/handler.rs:418-424`); owner must be `active` unless the owner signed it themselves (`handler.rs:437`). A key not in the directory gets 403 before any signature is checked (S2:119-120). The gate depends only on `stratum-node-core` among sibling crates (`crates/stratum-gate/Cargo.toml:28`); S2:184 makes that a rule ("the gate has no dependency on `stratum-store` or `stratum-signer`").
- Gate allow-list: `GET|HEAD|PUT|DELETE` on `/pods/<64 hex>/…` and `/pods/<64 hex>.acl`, and `/api/v1/admission/…` (S2:48, S2:75). `DELETE` of the root ACL is refused 405 (S2:75). Every pod request needs `Authorization` (S2:119); there is no unsigned path.
- The gate has no key and no state volume (S2:34, S2:41). `compose.yml` gives it the socket volume read-only and nothing else (`deploy/compose.yml`, `gate` service).

### 3.3 Routes, CLI, config

- Controller loopback administrator routes (`crates/stratum-controller/src/api/mod.rs:111-134`): setup, config, audit checkpoint, backup, `invitations` (+revoke), `members` list, `members/{pk}/repair`, `members/{pk}/cancel`. No suspend, resume, archive, catalogue, installation, grant or job route.
- Tenant socket routes (`crates/stratum-controller/src/api/tenant.rs:292-295`): `admission/notice|redeem|operation|confirm` only.
- CLI (S2:92): `invite`, `member list|repair|cancel`, `join`, `pod ls|get|put|rm|acl`, `export`. `pod acl` exists, which is the client-signed ACL channel Step 3 needs. No `catalogue`, `install`, `grant`, `run`, `suspend`.
- Config schema version 1 (`crates/stratum-node-config/src/schema.rs:16`); fields: `node.name`, `node.canonical_origin`, `listen.address`, `storage.state_dir` (not read), `storage.backup_dir`, `backup.age_recipients`, `secrets.pod_admin_key_ref`, `federation.egress_enabled`, `membership.max_tenants|invitations_enabled|invitation_ttl_secs`, `limits.max_body_bytes|max_outstanding_challenges|max_pod_body_bytes|admission_requests_per_minute|min_pod_free_bytes` (`schema.rs:426-591`). There is no `storage.workspace_dir`, `limits.workspace_bytes_per_tenant`, runner, daemon, catalogue or schedule field. Adding fields changes the public-config hash (S2:211).

### 3.4 Signer

- Holds exactly one secp256k1 key in a version-1 keystore file; key suite string `secp256k1-bip340` (`crates/stratum-signer/src/keystore.rs:26`). In-process library, no socket (`crates/stratum-signer/src/lib.rs:3-6`).
- Signing operations: backup manifest and restore proof only, each with a fixed kind (30078) and domain tag (`lib.rs:84-86`). No operation signs a NIP-98 request, an app-key event, a JWS or an unwrap.
- Backup: keystore exported only as post-quantum `age` archive (`lib.rs:~60-70`; `docs/design/ADR.md:46`). `verify-restore` answers a signing challenge for the node key only (S2:89, `ADR.md:14`).
- Missing: per-installation keys, a record of which are enabled, a token key, a key-suite field per key (D14 requires one: `ADR.md:48`), a socket.

### 3.5 Deployment

- Compose project with `node`, `gate`, `pod`, and a profile-gated `restore`; four narrow networks; all read-only, UID 65532, caps dropped (`deploy/compose.yml`; S2:180). No runner, no job network, no second daemon, no Docker socket mount anywhere.
- The Step 2 trial ran "under rootless Docker 29.9 with Compose 5.7" (`docs/evidence/step-2/host-trial.md:3`); volumes "sit inside the rootless daemon's private data directory" (`host-trial.md:35`). So the daemon that runs the node stack is already rootless. The design documents describe the host as "rootful Docker 29.9.2" (`scope.md:125`; `PRD.md:47`). These differ; see Q1.
- Backup: covers the store, config, keystore, pod data; covers nothing about workspaces, installations (none exist), or app keys (S2:87).

### 3.6 Plainly missing for Step 3

Runner crate and `RuntimeBackend`; tenant Docker daemon wiring; package catalogue and manifest format; installation, grant, schedule, job, lease tables; app-key custody and disablement; the pod proxy (listener, token validation, app-signed requests to the gate or pod); an `app` principal type at the gate; suspended and `removed` states; resume; archive; re-admission; WebID profile writing; unsigned-read route; per-tenant quota; `authority_rev`; a signer socket; `stratum-node-sdk` crate; CLI for all of the above; the report application image and its schedule clock; evidence directory `docs/evidence/step-3/` held only this file.

---

## 4. Open questions and internal tensions

Each question gives the options the documents imply. ★ marks a question that looks owner-level or irreversible. Nothing is resolved here.

### A. Tenant runtime

**Q1 ★ One rootless daemon or two?** The node stack already runs under rootless Docker (`host-trial.md:3`); scope says the host runs rootful Docker and a separate rootless daemon is installed for tenant workloads (`scope.md:125`, `:129`; `PRD.md:47`; `ADR.md:11` "dedicated rootless daemon"). Options: (a) a second daemon under a second dedicated Unix user; (b) a second daemon for the same Unix user; (c) tenant work on the same daemon that already runs the node. In (c) whoever holds the runner's socket can mount the state, pod and control volumes, which contradicts R06's "cannot read … SQLite DB, signer or control socket" (`PRD.md:28`). Choosing (a) or (b) changes the host (new user, subuid range, linger; see 5.1) and is not easily undone. If the existing daemon is not what the design called "rootful", the documents also need correcting.

**Q2 How do job containers reach the proxy across daemons?** If the node stack and tenant work sit on different daemons, container networks do not join. Options: a Unix socket in a host directory both can mount; a proxy container on the tenant daemon that the runner launches; host loopback with the egress rule applied on the host. UID 65532 maps to a different subuid range under each daemon, so a shared socket or volume needs a mode or ownership plan. The documents say only "egress only to `stratum-pod-proxy`" (`ADR.md:11`).

**Q3 Where does `stratum-pod-proxy` live and what does it hold?** `scope.md:9` and `:91` make it half of `stratum-gate`, with signer access "for app-key signing". S2:34, S2:41 and S2:184 say the gate "holds no key", "no database", and has no dependency on the signer. Options: keep the gate keyless and make the proxy a separate process (the signer socket is then mounted only there); break the gate's no-key rule; sign in the controller. Ties to Q11.

**Q4 How is the runner's access to the daemon socket bounded?** The runner holds the socket by design (`scope.md:93`; "no Docker socket in … workers"). Docker's own text says a bind-mounted socket gives "full access to create and manipulate the host's Docker daemon" (see 5.3). Options: runner exposes only a fixed create path (digest, profile flags, mounts, limits fixed by Stratum) and never relays raw API calls; a socket filter in front; a Docker authorisation plugin (not investigated). The documents do not say how the runner itself is confined.

**Q5 What does "per-volume size limit" mean on a rootless daemon, and who prepares it?** `AR:36` promises a size limit per tenant and a "named Docker volume". Section 5.4 finds that the in-daemon size options likely do not work rootless and the working routes need host-root preparation (XFS project quota on per-tenant directories, or btrfs subvolume quotas, or per-tenant loop-mounted images) then a bind mount, not a named volume. Options: accept bind mounts and amend `AR:36`; use named volumes and give up the hard limit in Step 3 (soft accounting only, as Step 2 did for pods); defer the whole workspace volume to Step 4b (Q18). ★ if it needs a filesystem remount or new mount on the host.

**Q6 CPU, memory, PID limits: numbers, and who sets them?** Manifest declares "resource limits" (`PRD.md:13`); no values or ceilings exist. Delegation of `cpu`/`cpuset` needs a host change (5.2). Options: package manifest declares, administrator caps, node default; or memory and PID only (delegated by default) in Step 3.

**Q7 Egress enforcement under rootless.** Job profile "egress only to `stratum-pod-proxy`" (`ADR.md:11`). Options: `--network none` plus a Unix socket to the proxy (no egress by construction); an internal network joined to the proxy; host firewall rules. Which is available depends on Q1/Q2 and the rootless network driver (5.1).

### B. Identity, keys and the gate

**Q8 App principals at the gate.** Gate decision 6 refuses any author not in the member directory (`handler.rs:418-424`; S2:119). A proxy request signed by an app key is refused 403 and the key is not a member. The directory shape `members:[{pk,state}]` (S2:172) has no place for installations. Options: add `installations:[{pk,owner,state}]` to the directory and a gate rule (app may act only on its owner's pod, only while enabled); have the proxy talk to the pod server directly and skip the gate (loses the single enforcement point and the gate's membership check on the owner); have the proxy forward under a different header the gate trusts (new trust path). Wire-format change; the directory protocol is "being fixed" (`step-2-design-review.md:43`).

**Q9 Which keys go in the signer and in what format?** Keystore is one key, format v1 (`keystore.rs:26`; `lib.rs:3`). App keys, a token key and a `key_suite` per principal are required (`ADR.md:48`, `:49`). Options: a keystore v2 holding many keys; one file per app key; derive app keys from the node key (not what the design says: "dedicated per-installation app `did:nostr` keypair"). Consequences: backup coverage of app keys, `verify-restore` answering a challenge for "every installation app key" (`ADR.md:14`), and a format migration. The design also says "Losing both the signer keystore and its archive ends the node DID and every app DID … every tenant must re-sign their grants" (`ADR.md:14`).

**Q10 ★ Does the signer move behind a socket in Step 3?** `step-1.md:23` and `:105` say it does; `scope.md:92` assumes a "narrow socket interface". Nothing in Step 3's delivery line says it must. Options: move now (needed if the proxy is a separate process, Q3); stay in-process in the controller and have the controller sign for the proxy. This is a custody boundary; flagged owner-level because it changes which process can sign as any app.

**Q11 Who signs an app request to the pod, and with what event?** The proxy "wraps" the per-lease opaque token and signs "app-signed NIP-98" to the gate (`DDD.md` context map line `PodProxy -->|app-signed NIP-98| PodGate`; `PRD.md:28`). The signer currently has no NIP-98 signing operation and its design is one fixed purpose per method (`lib.rs:84-86`). A new purpose per method is implied; payload hashing (NIP-98 `payload` tag, S1 profile) must be done by whoever has the body.

**Q12 Opaque lease token versus JWS capability token.** For the report job the design says "per-lease opaque token" (`PRD.md:28`; `ADR.md:11`), and the JWS format is for sidecar and Tier 2 calls issued by the signer from a token key (`ADR.md:11`; `AR:51`). `scope.md:88` puts "stateless sidecar capability-token (JWS) verifier" in the Step 3 SDK, but no Step 3 consumer verifies one. Options: ship only the opaque-token client in Step 3 and the JWS verifier with 4b; ship both. Related: D14 acceptance "a token signed with an algorithm outside the allowlist is refused" (`ADR.md:55`) has no home until a JWS exists.

**Q13 ★ Publishing `stratum-node-sdk`.** The SDK is a published crate (`ADR.md:7`, `scope.md:88`). Publication is irreversible on crates.io and global instructions require full rustdoc and no bespoke token or envelope format in a published crate. Options: publish `0.1.0-alpha.3` with the proxy client and manifest types only; hold publication until the manifest contract has a second consumer. Release of the other published crates would be needed anyway (Q21).

**Q14 Image identity: "the same report OCI digest".** R05 and scope.md:133 require the same digest for both tenants. S2:199 records that a host-built image has no registry digest and `image_digests` stays `null`. Options: image ID (content hash of the local image config) as the identity; registry repo digest after pushing to a local registry; digest recorded at approval and compared by the runner before launch. Needs a choice of what the administrator approves and how the runner verifies it.

### C. Admission states, revocation and departure

**Q15 State machine for suspension, resume, archive, departure.** Today four states (3.1). Options: add `suspended` (holds a slot, `DDD.md:10`), `archived`/`removed`; or keep a separate `suspension` record so the member state stays as is and the directory gains a flag. A new enum variant is allowed (`#[non_exhaustive]`) but the published crate needs a new alpha release, the `CHECK` constraint needs a v3 table rebuild, the directory protocol needs the new state, and the gate must treat it as refused-as-owner and refused-as-requester (`DDD.md:53`). "Departure", "archive", "removal" and "cancel" are used interchangeably in `scope.md:57`, `AR:36`, `S2:105`, `S2:219` and `PRD.md:29`; the contract needs one vocabulary.

**Q16 ★ Re-admission.** `member.did` is the primary key and `invitation` is `UNIQUE` (`schema.rs:144-155`); S2:219 says a cancelled key cannot be admitted again "in Step 2" and that re-admission "arrives with member removal in Step 3". Options: reuse the same row (history in audit only); new row with a surrogate key (migration, and every audit entry about a key points at several rows, which S2:219 gave as the reason for one row); forbid re-admission and require a new key (consistent with D10, "a fresh key is a distinct principal", `ADR.md:20`). Policy question about who may return and what they inherit. Archived pod data and a later re-admission of the same key must be defined together.

**Q17 ★ Departure: deletion and the grace period.** "departure deletes it after the same grace period as the pod" (`AR:36`). No document defines the period or the pod's deletion rule. Options: a configured number of days; deletion only on explicit administrator command after a verified export; no automatic deletion. Deleting tenant data is irreversible. Also decide what happens to the pod directory of a member cancelled in `reserved` state (S2:105) and whether `cancelled` and `archived` differ.

**Q18 Is any workspace volume in Step 3?** The volume is used by the workspace profile, which is Step 4b (`PRD.md:53`; `scope.md:136`); job-profile workers get it "only when the owner grants it" (`AR:36`). Step 3 runs only the job profile (`PRD.md:50`). Options: none of it in Step 3 (and `workspace_dir` / `workspace_bytes_per_tenant` are added in 4b); only config fields and the directory in Step 3; full volume with quota (needs Q5).

**Q19 Disabling an app key versus the ACL.** R07: disabling the key "stops newly authorised writes on the next proxy request (even before `.acl` cleanup)" (`PRD.md:29`). But app writes arrive at the pod server, which checks only the `.acl`; the node's block is at the proxy and the gate. Direct requests by the app key outside the proxy (the key is held by the signer, so none unless the proxy is bypassed) are the only gap. State what R07's test must show: the proxy refuses, and a request signed by a disabled app key and sent straight to the gate is refused at decision 6/8 (see Q8).

**Q20 "Record and retry incomplete external revocations".** R07 wants retry of external revocations (`PRD.md:29`), but the `.acl` DELETE can be signed only by the tenant (`ADR.md:10`) and "the controller has no ambient pod access" (S2:54). So the node cannot retry the external revocation itself. Options: the node records "ACL still names disabled app" and nags the tenant (visible state, no retry); the tenant's client retries; the controller does a signed-by-owner replay (impossible). Likewise "Stratum previews the Turtle diff and verifies read-back" (`ADR.md:10`; `DDD.md:11`) needs a read of the owner's `.acl`, which the controller cannot do over HTTP without the owner's signature (S2:54). Options: client submits the diff and read-back evidence; the controller reads the pod data directory (it can for backup, S2:54) but "writes it only in an offline restore"; the proxy-side app key is granted read on its own ACL.

**Q21 Release train.** `MemberState`, admission types and any new wire types are in published crates (`stratum-node-core`, `-config`, `-cli`). A new state or config field means `0.1.0-alpha.3` of these crates (S2:93 handled alpha.2 on the E1.17 terms). Config additions change the public config hash (S2:211). Is Step 3 one release or several?

### D. WebID, unsigned reads, suspended owners

**Q22 Who writes the WebID profile and where?** The pod server's admin provision route creates no profile and the ACL names the `did:nostr` directly (S2:193). The profile must exist before R07 can say it "stays readable". Options: the controller writes it at provisioning or repair (a pod write with no owner signature, against S2:54); the owner's client writes it during `join`/`confirm`; the gate synthesises it. Whether a profile resource at a fixed path is public and what it contains (the `did:nostr`, nothing else) is unspecified.

**Q23 Unsigned reads versus gate decision 5.** Gate decision 5 demands `Authorization` on every pod request (S2:119). R07 and D04 need the owner's profile readable without one. Options: a gate exception for a single profile path per pod (GET/HEAD only); serve the profile from the controller instead; keep a signature requirement and say "readable" means "readable by members". Also "a public ACL entry set by a tenant has no effect through the gate" (`step-2-design-review.md:59`): decide whether Step 3 removes that rule generally ("resources an owner has made public", S2:24) or only for the profile.

**Q24 Status code for a suspended owner: 403 or 404.** D04 and R07 say 403 (`ADR.md:10`; `PRD.md:29`); the Step 2 gate answers 404 when the owner is not active (S2:123 step 8; S2:129). Step 2's own contract-change log promised to record this against D04 (`step-2-design-review.md:59`). Options: keep 404 and amend D04/R07; return 403 for suspended specifically (and reveal that the owner exists, which a member can already learn per S2:129).

**Q25 Suspended requester against other pods.** "a request signed by B against A's pod is refused even where A's ACL still names B" (`PRD.md:29`). Today decision 6 already refuses any non-active author (`handler.rs:418`). The requirement is therefore met by the state change alone; the contract should say so and name the test.

**Q26 Bound on enforcement time.** `step-2-design-review.md:43` (C19) asked for a decision: with the 300 s lease, a controller that is down cannot tell the gate a member is suspended, so suspension takes effect within lease expiry at worst and the gate fails closed after expiry (S2:52). The contract should state the bound R07 relies on, or shorten the lease.

### E. Execution semantics

**Q27 The clock and schedule.** "The controller owns the clock and retry key" (`scope.md:121`) but there is no schedule format, period definition or time zone. Unique key is installation + schedule + period (`DDD.md:57`). Options: fixed-interval periods from a stored anchor; cron expression; manual "run now" only in Step 3 with an explicit period string. The crash-recovery test needs a deterministic period.

**Q28 The report's result resource and its idempotency check.** "Deterministic resource using conditional creation… verify the existing resource against the expected job identity and content" (`DDD.md:57`). The gate allows only `GET|HEAD|PUT|DELETE` (S2:75) and forwards `If-None-Match` (S2:77), so `PUT` with `If-None-Match: *` is possible; `POST`/`PATCH` are not. What identity is embedded in the result (job ID, content hash, installation) and where is it stored (resource body, a sibling resource, or a response header)?

**Q29 Crash points to test.** The design lists one (after output commit, before acknowledgement, `PRD.md:28`) and the general rule "force a restart between each external side effect and its local acknowledgement" (`DDD.md:72`). The contract should enumerate: after lease claim; after container create; after container start; after result `PUT`; after acknowledgement write; runner restart with a container still running; daemon restart. Step 2's kill-point test (E2.7) is the model.

**Q30 Mid-flight withdrawal granularity.** "Revoke Bob's grant while Alice's job is running. Bob's next write should fail and Alice's should finish." (`scope.md:121`). What happens to Bob's in-flight container (kill, or let it fail on its next write), what state the job ends in, and whether the partially written result is deleted or left.

**Q31 Platform baseline grants.** R05 says the session plane, memory export, vault sync, graph projection and federation inbox "use the same path" with their own app DIDs, offered "at activation" (`PRD.md:27`; `scope.md:32`; `ADR.md:10`). None of those services exists in Step 3. Options: Step 3 proves the path with the report only and the contract says the baseline offers wait for their steps; build the activation offer with an empty list.

**Q32 `authority_rev` and sessions.** Suspension "increments `authority_rev` (invalidating sessions)" (`PRD.md:29`; `ADR.md:8`). The code has neither the counter nor browser sessions (3.1). Options: add the counter now and bind nothing to it; omit it and amend R07's text until sessions exist (4b).

**Q33 Package manifest and catalogue.** The manifest fields are named (entry point, input and output grants, limits, health check, egress, state/migration version, `ADR.md:11`; `PRD.md:13`) but no schema, file format, or location is given. Options: TOML or JSON beside the image; OCI labels; a record the administrator submits. "Reject … undeclared capability, `acl:Control` delegation or request directed to another owner" (`PRD.md:27`) needs the manifest to be machine-checkable. Also whether "node-shared" tenancy exists in Step 3 (no: scope.md:73 only needs per-tenant job).

**Q34 Health checks and rollback.** R10 asks to "Roll back a worker version with compatible state; block incompatible rollback" (`PRD.md:32`). The report worker has no state beyond the result. Say whether Step 3 includes upgrade and rollback or only prepare, activate and remove.

**Q35 Backup and restore coverage.** Backups must now cover installation, grant, schedule, lease tables (in the store snapshot, automatically) and app keys (keystore, Q9). Workspace volumes are explicitly out (`AR:36`). A restored node "enters a disabled state pending admin action" for an archive (`DDD.md:53`), while restore already disables egress until verified (`ADR.md:14`). Decide whether restore resumes leases (it should not: restored leases name a past generation).

### F. Arguably inconsistent documents (listed for the record)

- `docs/design/ADR.md:7` calls the HP's tenant daemon rootless while `scope.md:125` and `PRD.md:47` say the host runs rootful Docker. See Q1.
- D04 says app-key disablement plus gate flips give "two-layer revocation"; `ADR.md:10` also says the gate "enforces membership for both the pod owner and the requester". In Step 2 the gate does not look at app principals at all.
- `docs/design/scope.md:91` says the gate reads "a read-only view of the controller store"; Step 2 replaced that with a pushed directory (S2:52).
- `docs/design/scope.md:112` (the layout sketch) lists `stratum-controller` as holding "pod ingress gate, pod proxy"; Step 2 made the gate a separate binary.
- `docs/design/PRD.md:47` (Step 0) places the rootless daemon install before coding; `docs/design/scope.md:129` repeats it; the host trial records only one rootless daemon running the stack and mentions no separate tenant daemon (absence of a record, not proof).

---

## 5. External facts (checked 4 December 2026)

Status words: **Established** = stated by current primary documentation or source read this session. **Inferred** = reasoned from source, not run. **Not confirmed** = could not be checked from here. Nothing was run on the host.

### 5.1 A second rootless Docker daemon

**Established**
- One install command per user: `dockerd-rootless-setuptool.sh install` creates a systemd user unit `~/.config/systemd/user/docker.service`, and since Engine 23.0 also a CLI context named `rootless`. Default data directory `~/.local/share/docker`; daemon config `~/.config/docker/daemon.json`; `data-root` may be set there (not on NFS). Default socket `$XDG_RUNTIME_DIR/docker.sock`. Start at boot: enable the unit and `loginctl enable-linger <user>`. Running rootless Docker as a system-wide service, even with `User=`, is "not supported". ([Rootless mode](https://docs.docker.com/engine/security/rootless/), [Tips](https://docs.docker.com/engine/security/rootless/tips/), [Troubleshoot](https://docs.docker.com/engine/security/rootless/troubleshoot/))
- Prerequisites include `newuidmap`/`newgidmap` and "at least 65,536 subordinate UIDs/GIDs" per user (rootless page).
- The setup tool at the moby `master` commit `b33fe34839bab1cf65323dfc413a54eeaae137c9` has only `-f/--force` and `--skip-iptables`; the unit name (`docker.service`) and context name (`rootless`) are constants; it aborts if rootful Docker is running unless `--force` is given. `dockerd-rootless.sh` reads `DOCKERD_ROOTLESS_ROOTLESSKIT_STATE_DIR` (default `$XDG_RUNTIME_DIR/dockerd-rootless`) and several `DOCKERD_ROOTLESS_ROOTLESSKIT_*` network variables, then `exec`s `dockerd` with the arguments it was given. ([setuptool](https://github.com/moby/moby/blob/b33fe34839bab1cf65323dfc413a54eeaae137c9/contrib/dockerd-rootless-setuptool.sh), [dockerd-rootless.sh](https://github.com/moby/moby/blob/b33fe34839bab1cf65323dfc413a54eeaae137c9/contrib/dockerd-rootless.sh))
- Contexts: `docker context use rootless`, or `DOCKER_HOST=unix://$XDG_RUNTIME_DIR/docker.sock`; the install output prints an `export DOCKER_HOST=unix:///run/user/<uid>/docker.sock` line (rootless page, tips page).
- Network drivers named by the current troubleshoot page: `gvisor-tap-vsock` (default when slirp4netns is absent), `slirp4netns` (default when present), `pasta` variants, `lxc-user-nic`, `vpnkit`; AppArmor is listed as unsupported; ports below 1024 need a capability on the rootlesskit binary or a sysctl (tips page, troubleshoot page).
- Storage drivers supported rootless: `overlay2` only on kernel 5.11 or later, `fuse-overlayfs`, `btrfs`, `vfs` (troubleshoot page).

**Inferred** (not documented anywhere I could read)
- A second dedicated Unix user is the supported pattern: install per user with the tool unchanged; each user gets its own socket, data directory, subuid range and linger setting. This is the shortest path.
- A second daemon for the same user is not supported by the install tool (no flag, hard-coded unit and context names). It would be a hand-written second user unit that passes `dockerd` its own `-H unix://…` socket, `--data-root` and other per-daemon paths and sets its own `DOCKERD_ROOTLESS_ROOTLESSKIT_STATE_DIR`. The exact set of `dockerd` flags that must differ (exec root, pid file, bridge) was not checked against the dockerd reference.

**Not confirmed:** whether this host already has a second user, subuid ranges, or linger; whether the current daemon's data directory is on the filesystem Step 3 wants for workspaces. The sources I read do not record the filesystem type of the host's data disk.

### 5.2 cgroup v2 delegation for limits

**Established** ([Tips](https://docs.docker.com/engine/security/rootless/tips/), [rootlesscontaine.rs cgroup v2](https://rootlesscontaine.rs/getting-started/common/cgroup2/), [systemd cgroup delegation](https://systemd.io/CGROUP_DELEGATION/))
- `--cpus`, `--memory` and `--pids-limit` work rootless "only when running with cgroup v2 and systemd" (Troubleshoot page lists the same).
- By default a non-root user gets only the `memory` and `pids` controllers delegated. To delegate more, write `/etc/systemd/system/user@.service.d/delegate.conf` with `[Service]` and `Delegate=cpu cpuset io memory pids`, reload systemd, re-login or reboot. `cpuset` delegation needs systemd 244 or later.
- systemd: delegation is a property of service and scope units; "only a single process should own a specific cgroup" (single-writer rule).

**Not confirmed:** the host's cgroup version, systemd version, and which controllers are already delegated to the tenant daemon's user. The usual check is the `cgroup.controllers` file under that user's `user@<uid>.service` cgroup and `docker info` reporting cgroup version and driver; neither was run. Changing `user@.service.d` is a host-level, root-only change.

### 5.3 Controlling the daemon from a container that holds the socket

**Established**
- Docker's security page: a user who controls the daemon can start a container with the host root mounted and "alter your host filesystem without any restriction"; "only trusted users should be allowed to control your Docker daemon". The `docker run` reference: bind-mounting the socket "give[s] the container the full access to create and manipulate the host's Docker daemon". ([Engine security](https://docs.docker.com/engine/security/), [docker run](https://docs.docker.com/reference/cli/docker/container/run/))
- bollard (below) connects to a Unix socket path; so a container with the socket mounted can use it.

**Inferred**
- With a rootless daemon the same API power is bounded by the daemon user's own privileges, not host root: a socket holder can create containers that bind-mount anything that Unix user can read or write, and can start `--privileged` containers only within the user namespace. Docker's pages do not state this consequence. With one daemon shared with the node stack (Q1 option c) that user owns the state, pod and control volumes, so the socket is equivalent to read-write access to all of them.
- Therefore the runner must be the only holder and must build every create request itself from fixed values (digest from the catalogue, profile flags, mounts, limits) rather than relay API calls (Q4). I did not investigate Docker authorisation plugins or socket-filtering proxies.

### 5.4 Per-volume size limits, rootless

**Established**
- `docker run --storage-opt size=` (container writable layer, not volumes): "only available for the `btrfs`, `overlay2`, `windowsfilter`, and `zfs` storage drivers"; for `overlay2` the backing filesystem must be XFS mounted with `pquota`. The rootless pages do not mention it. ([docker run](https://docs.docker.com/reference/cli/docker/container/run/); the volumes page documents no size option.)
- The `local` volume driver forwards `type`, `o` and `device` options "unaltered" to the Linux `mount` syscall ([Volumes](https://docs.docker.com/engine/storage/volumes/)). Its source also accepts a `size` option meaning a quota limit and rejects it with "quota size requested but no quota support" when the volumes directory has no quota control ([`local_unix.go`](https://github.com/moby/moby/blob/b33fe34839bab1cf65323dfc413a54eeaae137c9/daemon/volume/local/local_unix.go) lines 24-27, 65-71, 95-101; [`local.go`](https://github.com/moby/moby/blob/b33fe34839bab1cf65323dfc413a54eeaae137c9/daemon/volume/local/local.go) line 74).
- That quota control is XFS project quota: it needs a quotactl call on the backing filesystem's block device and reports "not supported" on `ENOSYS`/`EPERM` ([`projectquota.go`](https://github.com/moby/moby/blob/b33fe34839bab1cf65323dfc413a54eeaae137c9/daemon/internal/quota/projectquota.go) lines 120-144, 405-421).
- rootlesscontaine.rs lists "Can't mount block devices such as iSCSI" among rootless caveats ([caveats](https://rootlesscontaine.rs/caveats/)) and says rootless OverlayFS needs kernel 5.11 or later ([overlayfs](https://rootlesscontaine.rs/how-it-works/overlayfs/)).

**Inferred, not run:** the daemon-side `size` volume option and `--storage-opt size` very probably do not work under a rootless daemon, because the quota check needs a privileged quotactl on a block device the daemon user does not control, and the driver then treats `EPERM` as "no quota support". This is a reading of source, not a test. A `tmpfs` volume with `o=size=` would be size-limited but is RAM and not persistent, so it does not meet "outlive a session".

**Routes that do not depend on the daemon, all needing host root to prepare** (standard Linux facilities; not verified from documentation in this session): (1) an XFS filesystem mounted with `prjquota` and a project ID per tenant directory under `storage.workspace_dir`, set by host root (`xfs_quota`), then bind-mounted into the container: the limit is enforced by the host kernel whatever runs inside; (2) a btrfs subvolume per tenant with a qgroup limit; (3) one loop-mounted filesystem image of fixed size per tenant, mounted by host root at boot. Each one makes the volume a bind mount, not a named Docker volume (Q5), and each requires the host's data filesystem to be of the right type or a new mount, which is owner-level. The host filesystem type was not found in the repository's records.

### 5.5 A Rust crate for the Docker Engine API

- **bollard** 0.22.0, published 2026-11-30 (previous 0.21.1, 2026-08-16); licence Apache-2.0; async over tokio (`tokio = 1.47`, features `time`, `net`, `io-util`); connects to a Unix socket path (`Docker::connect_with_socket` and `connect_with_unix` exist at the tag below); API stubs generated from moby's schema; Docker version negotiation available. Default features are `http` and `pipe` (hyper and hyperlocal, no TLS stack); TLS is opt-in (`ssl` with rustls and ring, or `aws-lc-rs`). ([docs.rs](https://docs.rs/crate/bollard/latest), [crates.io API record](https://crates.io/crates/bollard), [repository](https://github.com/fussybeaver/bollard), [Cargo.toml](https://raw.githubusercontent.com/fussybeaver/bollard/master/Cargo.toml), tag [v0.22.0](https://github.com/fussybeaver/bollard/tree/v0.22.0))
- **MSRV:** none declared. The crates.io record has `rust_version: null` and the repository `Cargo.toml` has no `rust-version`. Whether it builds on this workspace's `rust-version = 1.89` (`Cargo.toml`, workspace package) was not tried. The README states no MSRV policy.
- **Licence policy:** `deny.toml` allows `Apache-2.0` (`deny.toml:14-17`), so the licence is acceptable; the transitive tree was not checked against `cargo deny`.
- **Advisories:** I looked for `crates/bollard` in the RustSec advisory database (GitHub API for `rustsec/advisory-db`, not the rustsec.org page, which returned 404 for the package URL). The directory does not exist (404), while the same call finds `crates/tokio` (200). That means no advisory is filed against bollard in that database at the time of the check. It says nothing about its dependencies.
- **Maintenance:** a release 4 days before this document and a yanked 0.19.5; the repository page shows 39 open issues. I could not read the latest commit date.
- **Versus shelling out to the CLI:** the CLI needs a `docker` binary in the runner image and parsing of output; bollard gives typed requests and a stable API surface and removes the binary and `PATH` from the runner image (the node images are distroless, S2:93, `ADR.md:7`). Cost: a hyper and tokio dependency tree in an otherwise small runner, and a version-coupling to the daemon's API (negotiation mitigates). No document in the repository decides between them. The `RuntimeBackend` trait (`ADR.md:7`, `:11`) keeps either behind a seam.
- **Unverified:** the `Docker::connect_with_unix` semantics versus `connect_with_socket` beyond existence; the exact moby API version targeted (the stubs pin `bollard-stubs = "=1.57.0-rc.29.10.0"`, which is a crate version, not an API statement).

### 5.6 Sources that could not be read

The rustsec.org package page (404); the crates.io HTML page (empty to the fetcher, JSON API worked); the pinned moby links above were read from `master` through raw file fetches and then pinned by commit; a moby issue search on "rootless storage-opt size" was not run. The statements marked Inferred above stand in for those gaps and should be tested on the target host before the contract relies on them.

---

## 6. Owner-level items (summary)

From section 4, marked ★:

1. Q1 One rootless daemon or two (a second Unix user, subuid range and linger on the host).
2. Q5 How per-tenant size limits are provided (host filesystem type, new mounts, remounts).
3. Q10 Whether the signer moves behind a socket (custody boundary).
4. Q13 Publishing `stratum-node-sdk` to crates.io.
5. Q16 Re-admission policy for a cancelled or departed key.
6. Q17 Deleting tenant data on departure, and the grace period.

Also touching the host and so worth the owner's eye even though not marked: the cgroup delegation drop-in in 5.2 (Q6).
