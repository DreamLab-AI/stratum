# Stratum extensions

[Decision register](ADR.md) · [Domain model](DDD.md#extension-boundaries) · [Build and try a pod application](../guides/pod-applications.md) · [Acceptance](../expectations/extensions.md)

## D20 · A plugin is an independently installable capability

**Direction agreed by the operator, 16 December 2026.** Extends D05, D09 and D15. Applies to every Stratum node. R05–R07, R10–R14 and R19. Individual packages need their own acceptance evidence.

A fresh node must work with an empty optional catalogue. A publisher ships a versioned package. An administrator approves a release for the node. A member installs that release, reviews the requested access and chooses which assistants can use it. These are three separate decisions. Installing an application on one peer grants nothing on another.

### Where a feature belongs

| Need | Owner | Example |
|---|---|---|
| Enforce a rule for every application | Stratum core owns identity, admission, policy, catalogue, grants, signer, leases, isolation, audit, recovery and peer trust | Refuse a call after revocation |
| Describe what an assistant can discover | A D15 profile feature and a versioned skill own instructions, tool names and client settings | Offer the same installed tool to Codex and Claude |
| Perform finite work | A pod application runs a bounded job on demand or on a schedule | Produce a report from granted input |
| Keep a tool ready between calls | A pod application runs a supervised sidecar per installation | Search a member's private index |
| Share an expensive resource | An operator supplies infrastructure behind a policy-enforcing broker | Embedding inference with a per-member budget |

A job and a sidecar are execution choices under D05. A workspace hosts interactive sessions. A profile describes the workspace and owns no running process. An infrastructure provider has no implicit right to read pods. A feature that needs a new privilege must first specify a generally useful, enforceable contract and its denial cases. Keep vendor choices, prompts, migrations and business logic in the extension.

### Package boundary

1. **Publish.** Pin the OCI image by digest. Declare the interface and version, execution profile, inputs and outputs, grants, secrets by reference, destinations, limits, readiness, state version and upgrade behaviour. A change of implementation produces a new release. Production builds must identify the source and locked dependencies.
2. **Approve and install.** Show the package identity and access diff. Bind a member installation to its own key, grant and state. An upgrade that broadens authority waits for fresh consent. A skill, a profile entry and a peer advertisement cannot approve a package.
3. **Invoke.** Discover eligible tools through the signed member surface. Check installation, caller, grant and current lease at use. Keep pod access behind the proxy. Limit shared requests by principal, policy revision, data class and budget. Deny the route if the broker cannot enforce these checks.
4. **Operate.** Report unavailable dependencies. Withdraw only the affected tools. Stop cancels work and preserves the installation. Revocation invalidates authority. Track prepare, migrate, activate, drain, upgrade and remove by operation ID. Drain before changing state format, verify the migrated copy and keep the previous recoverable revision. Roll back only to a release that can read the current data. Removal follows the owner's export and retention choices.

### Runner isolation and skill delegation

**D05 constraints.** Keep the runtime daemon behind `stratum-runner` and its `RuntimeBackend` boundary. Use a dedicated rootless daemon. The controller, gate and workers receive no Docker socket. Drop capabilities, set `no-new-privileges`, mount the image read-only and bound CPU, memory and processes. Give interactive workspaces a non-root user, a writable member home and allowlisted egress. A sidecar receives no workspace.

Use a dedicated app DID in `stratum-signer`. The `stratum-node-sdk` handles the token for a `stratum-pod-proxy` socket and secret scoped to one lease. Default jobs to proxy access only. Additional destinations need explicit approval. A package cannot choose its caller or mint authority.

**Proposed Tier 2 delegation.** For an executable skill, issue a short-lived EdDSA-signed JWS from a dedicated Ed25519 signer key. Bind `sub` to the member DID and `aud` to the sidecar. Include `exp`, `jti`, `installation_id`, `lease_gen`, `skill_digest` and `allowed_tools`. Verify through a maintained JOSE crate with the published key and a configured algorithm allowlist (D14). Check the current grant and lease separately for revocation. Ordinary approved `SKILL.md` content stays digest-pinned and read-only without a per-skill token. Private skills remain owner-scoped.

**Implemented subset.** The [source build](../guides/pod-applications.md#worker-contract-and-limits) provides local tools through `profile=sidecar`, `workspace=none` and the lease exchange. The local MCP bridge exposes every tool in its installation to a configured client. Keep its credentials and socket private to that member. The [controller](../../crates/stratum-controller/src/work/reconcile.rs) supervises the worker under the job sandbox. Each lease handles one outstanding call. A timeout can leave an unknown outcome. Reconcile before repeating a side effect. Use a job for scheduled work. The [shared tool protocol](../guides/pod-applications.md#shared-tools) binds a signed request to the authenticated member and a private operator broker. Each broker remains responsible for policy, provider isolation and durable budgets. The D05 delegated skill token and automatic state upgrades remain design targets. The echo example proves none of those by itself.

**Trade-off.** Separate packages cost build time, start time and version management. Loading arbitrary code into the controller would share its authority. A mandatory image containing every tool would tie unrelated upgrades together. Revisit the contract when two independent packages require the same missing primitive, or a measured limit prevents safe isolation. A host-specific exception stays outside core.

## D21 · Build extensions independently

**Operator direction agreed, layout proposed 16 December 2026.** Extends D01 and D05. R01 and R19. The layout below is for authors. The node consumes a release by digest and has no dependency on a particular source tree.

**Status, 2 January 2027.** Decision: accepted. Implementation: partial. This repository's builds are pinned and locked; the common entry point `scripts/sidecars/` is not built, and no run of [EX07](../expectations/extensions.md) is recorded. A repository that builds its own extensions records their state itself.

| Proposed path in a publishing repository | Responsibility |
|---|---|
| `scripts/sidecars/` | Common build, test and release entry points. Resolve paths from the checkout, select one package explicitly and report its digest. |
| `sidecars/<name>/` | Package-owned source, locked inputs, build recipe, manifest, state migration, fixtures, licence and operator notes |
| Separate build output directory per package and version | Disposable artefacts, provenance and test results. Keep live volumes, credentials and backups outside the build context. |

Keep reusable SDK examples and first-party packages in Stratum. A separate extension repository can follow the same layout and publish through the same contract. Its catalogue and deployment profile select the packages for an estate. Private integrations and host configuration stay there. A third-party author can use any builder that supplies the same verified artefacts.

Build against an explicit context from the host that owns the paths. Pin the base image and toolchain. Allow a disposable build cache. Test with an empty cache and no sibling checkout. Record the source revision, dependency locks, target platform, manifest version, image digest and fixture result together. Promote the tested digest without rebuilding.

**Trade-off.** One build per package costs more than a single composed development image. It permits an independent rollback and keeps the node usable without an extension checkout. Revisit shared build tooling if independently maintained recipes diverge. The [Agentbox transition](agentbox-retirement.md) is one application of this layout.
