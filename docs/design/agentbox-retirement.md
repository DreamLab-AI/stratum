# Retiring the Agentbox fleet

[Decision register](ADR.md) · [General plugin contract](extensions.md) · [Original inventory](archive/inventory.md) · [Cutover checks](../expectations/agentbox-retirement.md)

**Deployment plan, 16 December 2026.** The operator has chosen native Stratum extensions and full retirement of the running fleet. The proposed sequence and directory names below await host trials. R20 applies only to this migration. A Stratum installation elsewhere can skip this document.

## D22 · Transfer each capability to one owner

**Extends D05, D06, D13, D15, D16 and D21.** The old deployment combines build selection, process supervision, configuration projection and access to long-lived data. Keeping that supervisor behind a new tool name would preserve its credentials, failure modes and upgrade cycle. Take the useful behaviour and fixtures across. Reimplement the integration against Stratum's public contracts.

### From the old build directory to the new one

In the consuming project, use `stratum/` beside `agentbox/` during the transition. Here `stratum/` means the extension build root. It can be a checkout of the estate's own extension repository. The upstream Stratum repository stays usable without either directory.

| Project path | During migration | After retirement |
|---|---|---|
| `agentbox/` | Reproduce the old build and capture fixtures | Absent from the active project. Keep a cold copy. |
| `stratum/scripts/sidecars/` | Build and test one selected extension | Publish independent releases |
| `stratum/sidecars/<name>/` | Own the new implementation, recipe and tests | Maintain on the extension's release cycle |
| `scripts/launch.sh` | Switch accepted consumers individually | Select Stratum deployment only |

1. **Capture.** Use the working `agentbox/` build tree to identify one service's recipe, inputs, configuration, health checks and outputs. Record both the parent gitlink and the actual checkout revision, plus any local changes. Build a reference image there when needed. Use synthetic inputs or an authorised isolated copy to record behaviour.
2. **Extract.** Borrow directory-relative path resolution, locked inputs and explicit service selection. Port useful integration logic to Rust. Keep upstream specialist engines and supported language bindings where appropriate. Preserve licence and provenance.
3. **Build separately.** Use distinct project names, networks, image references and writable volumes. Bring across no entrypoint, supervisor, ambient host mounts or credentials. Compare both implementations on the same fixtures. Verify the candidate again with `agentbox/` absent. Building a package must neither start production services nor grant access.
4. **Switch the consumer.** For each accepted package, move the parent launcher, build automation and deployment selection to the Stratum path. At runtime select a pinned release through the catalogue or broker. Disable the old selector for that package. When the last reference is gone, remove the active `agentbox/` submodule, checkout and build hooks from the parent. Preserve the archived tree described in D23. No compatibility symlink or automatic fallback.

### What moves where

The operator records each actual consumer, owner, host, criticality, dependencies, state, replacement and acceptance result privately. Compare the [December inventory](archive/inventory.md) with live services, dormant startup rules and scheduled tasks on **each** host. Choose **replace**, **retain independently** or **retire** for every entry. Retain independently only where a service can operate and recover without Agentbox.

| Capability | Target in this deployment | Evidence before transfer |
|---|---|---|
| Coding sessions, skills, hooks and project access | Stratum workspace and D15 profile, curated skills, D17 mounts | Attach and resume in the selected harnesses, confirm owned settings and least access to projects, cache and executable work areas |
| Tool hub, browser, mail and private integrations | Per-installation applications with scoped tools, separate credentials and approved destinations | Two members cannot discover each other's tools, sessions or secrets. Revoke while a call is pending. |
| Models, embeddings, Loom, speech and GPU services | Independently managed engines behind a broker where shared, private state in the installation | Verify consent, budgets, isolation and a denied route. Leave an unbrokered route off. |
| Dream sweep, aggregation and distillation | Separate bounded jobs under the owning member, one schedule per task. Keep learned patterns deferred under [D13](agent-runtime.md#telemetry-and-learned-patterns) pending opt-in and review. | Preserve exclusions, provenance and last completed occurrence. Test missed runs, replay and a revoked grant. |
| Private and governed memory | Per-member stores plus a separately governed corpus only where D16 permits it | Apply the writer transfer below and prove recall and restore |
| Federation, System and Activity | Local workspace control and Stratum peer agreements, with bounded telemetry on explicit view demand | Check peer withdrawal, local continuity and expiry of remote Activity requests after leaving the tab |
| Obsolete boot repairs, duplicate launchers and unused tools | Retire with a recorded reason and retained source | Identify dependants and show clean startup without the component |

### Interim: hub servers with file credentials (outstanding)

The target in the second row is not built yet. Until it is, a single-operator node may carry an old deployment's MCP servers as `stratum-hub` resident servers, such as provider consultants, search tools and a read-only knowledge base. Each runs as the hub's unprivileged child account with its credential in its own `env_file` (root-owned, `0600`, one credential per file), as [stratum-hub](../crates/stratum-hub.md) specifies. This keeps keys out of workspaces, profiles and the process command line, but it is not the end state:

- **Stratum's secrets manager is not used.** `stratum app secret` encrypts a value to the node's signer and releases it to one installation's jobs while they run. Hub servers are not installations, so it cannot reach them. File credentials are readable by root, are unrecorded in the audit log and are not scoped to a member.
- **Every member on the node shares the hub's tools.** That is acceptable only while the node has one member. It fails the row's evidence: two members must not discover each other's tools, sessions or secrets.
- **Copied credentials count as shared with a retained service** under D23 and need rotation after the old deployment is retired.

**Outstanding work.** Repackage each carried server as a per-installation application, with its credential set through `stratum app secret set`, its destinations approved and its tools scoped to the installation. Then remove the hub entry and its `env_file`, and rotate the credential. A node may not admit a second member while any hub server holds a file credential.

*Ruling of 20 December 2026 (D22, second-member rule): decided by the estate's owner.* Two rulings. **Scope:** the rule above applies to node-shared hubs; a hub whose socket directory is mounted into one member's workspace may hold that member's file credentials. **Enforcement:** each hub server declares `scope = "node"` or `scope = "member"` in `hub.toml`, a server with no `scope` being read as `"node"`; `stratum-hub --check --max-tenants N` refuses a `"node"` server that holds an `env_file` while `membership.max_tenants` is above 1, and `stratum-host.sh check --hub-config PATH --max-tenants N` runs that as item 11. `stratum.toml` and its schema are unchanged. Code: `crates/stratum-hub/src/config.rs:211` (`Scope`), `:484` (`Config::check_tenancy`), `:711` (the default reading); `crates/stratum-hub/src/main.rs:42` (`--max-tenants`); `deploy/host/stratum-host.sh:1301` (`check_hub`) and `:1446` (item 11). What it does not do: the hub cannot see which workspaces mount its directory, so `"member"` is the operator's declaration; and the check reads the files when it is run, so raising `max_tenants` later without running it again is not caught. *Review* when the controller admits members against the hub's declared scopes, or when the interim hub servers are gone.

*D22 note, 21 December 2026 (estate audit, review of the ruling's enforcement).* An independent review found four gaps in the enforcement above; what code could fix is fixed, and one gap is recorded. (1) `check_tenancy` counted only `env_file`, so a node-scoped server with credentials inline in `env = { … }` passed. Now any non-empty `env` counts as well (`Server::holds_credentials`, `crates/stratum-hub/src/config.rs`): the hub cannot know which variables are secret, so all of them count, and a node-scoped server with even `LOG_LEVEL` in `env` is refused while `membership.max_tenants` is above 1; move such settings into the `env_file` of a `"member"` hub, or into the application. (2) Item 11 reported `SKIP` without `--hub-config`; it now fails when a hub is configured on the host (`/etc/stratum/hub.toml` or `/etc/systemd/system/stratum-hub.service` exists) and skips only where neither does. (3) `scope = "member"` remains the operator's declaration; nothing can check it, since the hub cannot see the mounts. (4) **Gap kept:** admission does not consult the hub. The controller deliberately knows nothing of the hub (a host daemon it may not even share a filesystem with), and `stratum invite create` may run on another machine, so neither can run the check; forcing it would cross that boundary. Instead `stratum invite create` prints the exact host command (`stratum-hub --check --config /etc/stratum/hub.toml --max-tenants N`, with N read from the node when it was) on standard error. Not covered by that note: a steward's invitation, a configuration change raising `membership.max_tenants`, and the shipped `stratum-hub.service`, which does not pass `--max-tenants` (the hub does not read `stratum.toml`). Implementation: complete for (1) and (2), with tests; not run on a host.

### Transfer state and schedules

Run comparisons on isolated copies. Before transfer stop new dispatch, drain leases and reconcile any unknown external effects. Disable the source scheduler, revoke its write access and record the final snapshot, schema, checksum and last completed occurrence. Verify the imported copy before enabling a single new writer or scheduler. A missed occurrence requires an explicit replay decision. Never retry an uncertain external action under a fresh ID without checking its effect.

**D16 remains binding.** The existing governed server can be the sole writer during transition. No shared profile belongs on a multi-member node. Disable such a binding if found and verify isolation before proceeding. Keep the legacy schema adapter read-only. Require all 39 behaviour cases against both implementations and the recall gate for changed embedding input before admitting a replacement. If the corpus can wait, freeze and archive it offline. If writes are essential, the owning service remains a blocker until qualified. Other hosts may retire.

**Recovery boundary.** Before any new write or external effect, fence the candidate and return authority to the verified source if necessary. Afterwards, stop dispatch and reconcile the new records, outstanding calls and external effects. Repair forward or demonstrate a lossless reverse migration on a copy before changing ownership. A stale snapshot cannot undo delivered mail or a completed job. Revisit placement if a service still needs host-wide access or a second writer.

## D23 · Retire each host as soon as its essential work is safe

**Extends D07, D08 and D22. Supersedes Step 4a-live.** A running standby would retain trust and a path to restart duplicate work. A cold archive costs restore time. Record the acceptable recovery time and data loss per essential workload and measure both before shutdown.

- **Retire Agentbox on one host.** As soon as its essential replacements pass, remaining work has an explicit disposition and restore has been demonstrated, stop Agentbox there. Disable Compose restart policies, supervisor entries, cron, timers, launch hooks and CI jobs. Remove old routes, mounts, sockets, peer grants and deployment credentials. Rotate credentials shared with retained services. Reboot and exercise the replacement with the old paths and endpoints absent. Check the next due job or a controlled equivalent. Optional tools can stay archived.
- **Confirm fleet retirement.** Reconcile all hosts and consumers, including offline machines before they rejoin. Verify no active builds, writers, schedules, traffic, peer trust or automatic restarts depend on Agentbox. Repeat delivery and withdrawal between two Stratum nodes. Keep any useful legacy wire examples as inert test vectors with test identities.
- **Keep two recovery sets.** Maintain routine Stratum backups and prove a fresh restore without Agentbox. Separately retain a read-only Agentbox reference with Git history and local changes, build recipes and locks, images by digest, compatible tools, configuration templates, diagrams, runbooks, fixtures and migration records. Encrypt private configuration and consistent data snapshots, keep recovery keys separately and restrict access. Record checksums, owners, retention and restore review dates. Honour member deletion and retention terms.
- **Recover deliberately.** Rehearse archive recovery in isolation with outbound traffic, schedules and production identities disabled. Verify representative data and a reference build. An operator must authorise any return to service and reconcile state under D22 with fresh credentials. The archive has no standing production authority.

Reopen retirement if an essential consumer still resolves an old dependency, a machine rejoins with active startup rules or a restore fails. Record the affected host as blocked. Keep unrelated hosts retired.

## Evidence behind the plan

These are inspected source snapshots. They establish the starting layout and protocol, without asserting that a host has passed the [cutover checks](../expectations/agentbox-retirement.md).

| Repository and revision | Observation |
|---|---|
| Stratum `00bb824e954b62a37b78df18b7fb3dd62b3b7fc1` | [Local sidecar contract](../guides/pod-applications.md) and [example worker](../../crates/stratum-node-sdk/examples/echo_sidecar.rs) |
| Agentbox `62a4d46f2e730985c4a424dfcf4494c30621a3c6` | `agentbox.sh` resolves service overlays from its directory. `docker-compose.browsercontainer.yml` and `docker-compose.speech.yml` select package build contexts. `flake.nix` includes provider choices. |
| Consuming project `a485b43023f8060a40fc6fe3730733cda34ff86f` | `.gitmodules` declares `agentbox`. `scripts/launch.sh` invokes its launcher and selects a speech overlay directly. Both paths need removal. |
