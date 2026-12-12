# Step 3b expectations: isolated work, application keys, withdrawal, suspension that stops work

Source requirements: R05, R06 and the work half of R07 in [PRD](../design/PRD.md), and the application-key part of R10; decisions D04, D05, D06, D08 and D12 in [ADR](../design/ADR.md); the workspace in [agent-runtime.md](../design/agent-runtime.md#isolation-and-providers); the decisions [Step 3a](step-3a.md#what-step-3b-will-add) took for this step. This file is the contract the Step 3b work is built and accepted against. An expectation is met only when its named check has been run and its output read. Steps 1, 2 and 3a stay in force; this file adds to them and [supersedes them in the places listed](#what-this-supersedes). Where the design documents say otherwise, this contract wins; each such place is listed under [Contract changes](#contract-changes).

The facts this contract was written from are in [design-facts.md](../evidence/step-3/design-facts.md) (cited as "facts §n" or "Qn"), the Step 2 evidence on the pod server ([solid-pod-rs-facts.md](../evidence/step-2/solid-pod-rs-facts.md)), the pod server experiment ([pod-spike-3b.md](../evidence/step-3/pod-spike-3b.md), cited as "pod spike") and the host experiment ([host-spike-3b.md](../evidence/step-3/host-spike-3b.md), cited as "host spike"). Step 3a is cited by section of its revision 3, never by its code.

## Status of this contract

**Changed by Step 4f, slice 1** (9 December 2026; [its contract](step-4f.md#changes-to-earlier-contracts) lists every change and the tests that moved). Four rules here no longer read as first written, and each place is marked "Step 4f" below:

1. **One job of an installation at a time.** An installation holds one current lease, and the scheduler makes no job for it while one of its jobs is `pending` or `running` ([Schedule](#schedule)). Before, every ended period got its job at once and they ran together up to the node's bound.
2. **Periods the scheduler passes over have no row.** They are counted in one `schedule.missed` audit record (first and last period, count, reason). Before, each got a `skipped` job and a `job.skipped` record. A store written before Step 4f keeps the `skipped` rows it has.
3. **A member's `run` is refused (409 `conflict`) while a job of the installation is `pending` or `running`.** Before, any number could be queued.
4. **A claim also waits for the installation's latest earlier lease to be settled**, not only for the job's own earlier leases ([Job, attempt and lease](#job-attempt-and-lease)).

Nothing else in this contract is changed by those four. Revisions 0 to 3 below are as they were.

Revision 3 (5 December 2026) adds the decisions the 3b-3 build needed and the changes that followed three reviews ([security](step-3b3-code-review-security.md), [correctness](step-3b3-code-review-correctness.md) and an outside review of the gate, the proxy and the administrator routes), listed under [Contract changes](#contract-changes). Revision 2 added the decisions the 3b-2 build plan needed. Revision 1 followed an independent design review ([step-3b-design-review.md](step-3b-design-review.md), 59 findings) and three experiments. It is a working draft on the same terms as Step 3a: the build lead resolves internal tensions by the trust boundary and the simpler mechanism, edits the text and logs it under [Contract changes](#contract-changes). How each review finding was answered is in [Review dispositions](#review-dispositions). What still needs evidence is under [Open questions](#open-questions); the contract does not rely on it. Choices that are irreversible or touch the host or people's data are under [Owner decisions](#owner-decisions).

## Why 3b is one step, and how it is split

Step 3b adds everything Step 3a left out: a second container daemon, a runner, a signing service behind a socket, a pod proxy, a catalogue of applications, installations, grants, jobs, leases and workspace slots. It is built in three parts, each with its own expectations and its own acceptance run ([The split](#the-split)): **3b-1**, keys behind the signer; **3b-2**, isolated work; **3b-3**, workspace slots. 3b-2 does not depend on 3b-3: without slots, an installation that asks for a workspace is refused. Expectations are numbered once across the step, and each names the part that accepts it.

## What Step 3b delivers, and what it leaves out

The administrator approves an application: one container image, identified by its image ID, and a manifest that says which containers of a pod it reads and writes and what resources it may use. A member installs it. The node mints one key for that installation, held only by the signer. The member's own client previews and writes the access grant into the member's pod, reads it back, and tells the node it has done so. The node then runs the application for that member, on demand or on a fixed interval, in a container on a second rootless Docker daemon that runs under its own Unix user. The container has no network. It reaches the member's pod only through the pod proxy, over a Unix socket made for that one attempt, presenting a secret made for that one attempt. The proxy has the signer sign each request as the installation; the gate admits the installation's key only on its owner's pod, and only from the proxy.

Two members can run the same image at the same time, each against their own pod, and neither container can see the other's files. A crash at any point leaves one durable result per period. A member can withdraw a grant while a job runs: the job's next request through the proxy is refused, its container is stopped, and the other member's job finishes. Suspending a member, as defined in Step 3a, now also stops their containers and disables their installations' keys, and `enforced` waits for both. The gate limits how fast any one key, and the node as a whole, can send signed requests to the pod server, so that nobody can fill the pod server's replay cache. In 3b-3, a member whose installation's grant allows it has one persistent workspace, a fixed-size disk image prepared by the host's root, mounted at `/workspace` into that member's containers only.

Left out, with where it goes:

| Left out | Goes to |
|---|---|
| Interactive sessions, the workspace profile, `stratum attach`, the egress allowlisting proxy | Step 4b. Step 3b runs the job profile only. |
| Capability tokens (EdDSA JWS) and a verifier for them | Step 4b, with the first sidecar that checks one. The job carries a lease secret (Q12). |
| The platform baseline grants offered at activation (session plane, memory export, vault sync, graph projection, federation inbox) | With each service: 4a (federation inbox), 4b, 4c, 5. Step 3b proves the path with one application and offers nothing at activation (Q31). |
| `authority_rev` | Step 4b, as Step 3a decided. |
| Upgrading an installation to a new version, and R10's rollback of a worker version | Step 4b, with the first package that keeps state. In 3b an installation is bound to one application record; a new version is a new application and a new installation (Q34). |
| Long-lived sidecars, node-shared packages, the broker | Steps 4b and 4c. 3b has one lifecycle (ephemeral job) and one tenancy (per installation). |
| Pulling images from a registry | Not planned. The administrator loads an image into the tenant daemon from the host shell (Q14). |
| Creating, resizing or deleting a workspace slot from the node | Never by the node. Slots are made by root with the host script ([Host preparation](#host-preparation)). |
| Publishing `stratum-node-sdk` | Not until a second consumer exists, as Step 3a decided (Q13). |
| Collecting container logs | Not in 3b. Containers run with logging off; the owner sees the job's outcome and exit code. |
| More than one gate, one pod proxy or one runner per node | Its own step. 3b supports exactly one of each. |
| The public origin and TLS | Its own step, as before. |

## Terms

Each term below is used in this sense only.

- **Node daemon.** The rootless Docker daemon that runs the node's Compose project today (facts §3.5).
- **Tenant daemon.** A second rootless Docker daemon, run by the **tenant daemon user**, a Unix user that owns nothing of the node's. Only tenant work and the runner run on it.
- **Mapped 65532.** The host UID that a daemon maps container UID 65532 to: its user's subordinate range start plus 65531 (host spike, X2). "Node-mapped 65532" and "tenant-mapped 65532" name the two.
- **Application.** One catalogue record: an image ID on the tenant daemon, a manifest, and a state. Approved by the administrator.
- **Image ID.** The `sha256:` content digest of the image's configuration, as the daemon reports it. It names the image's content; it is not a registry digest (Q14).
- **Installation.** One member's use of one application, in one membership generation. It owns exactly one application key.
- **Generation.** The member's membership generation, as Step 3a defines it. Never an attempt number.
- **Application key.** A secp256k1 key the signer holds for one installation. Its `did:nostr` is the grantee in the member's ACL.
- **Grant.** The authorisations the member's client writes into the member's pod ACLs naming an application key. The node never writes it and cannot read it.
- **Consent.** The member's signed statement to the node that the grant has been written and read back. It is the node's only record of the grant, and a claim, not a fact the node has checked.
- **Job.** One run of one installation for one period.
- **Period.** A number that names a job within its installation. The key of a job is (installation, period).
- **Attempt.** One try at a job, numbered from 1. Each attempt has one lease.
- **Lease.** The node's record that one attempt may act now: its installation, owner, generation, attempt number, deadline and the SHA-256 of its lease secret. It is a row in the store.
- **Lease secret.** 32 random bytes from the operating system's generator, written as 64 lower-case hex characters, given to one attempt's container. It is a bearer secret: it carries no claims and has no format beyond its length; the proxy compares its hash.
- **Lease socket.** A Unix socket the proxy creates for one lease, in a directory of its own named by the lease ID.
- **Window.** A period during which the signer will sign as one application key for one lease. The controller opens it when a lease's container has started with its limits verified and closes it when the lease ends.
- **Container.** A container the runner created on the tenant daemon for one lease.
- **Workspace slot.** One fixed-size ext4 disk image, prepared and mounted by root under the workspace root. A member is assigned at most one per generation.
- **Usable size.** The bytes an unprivileged writer can store in an empty slot, measured as `f_bavail × f_frsize` from `statfs`. It is smaller than the image file (host spike, X5: 87.9% at 256 MiB).
- **Bridge directory.** A host directory, prepared by root, through which a process on one daemon reaches a socket made by a process on the other.
- **Principal.** The author of a signed request: a member's key or an application key.
- **`enforced`.** As Step 3a defines it, extended under [Enforcement](#enforcement-of-withdrawal-and-suspension).
- **Stopped.** For a scope (an installation or a member): the runner's list for that scope returns no container in state `created`, `running`, `paused` or `restarting`, from a list taken under the rules in [What stopped means](#what-stopped-means).

## Trust boundary

Step 2's and Step 3a's boundaries stand. Step 3b adds four processes and one new kind of principal, the application key.

**Containers are hostile.** Everything a container sends to its lease socket is treated like bytes arriving on the gate's listener. The image is approved by the administrator, but approval is a review, not a proof; a container is assumed to try everything its mounts, its socket and its lease secret allow.

**Isolation is by mount and by secret, never by peer credentials.** Every node service runs as UID 65532 (Step 2), so on the host they are one numeric user, node-mapped 65532. Across the two daemons `SO_PEERCRED` reports the overflow UID 65534 and PID 0 on both sides (host spike, X2), so it identifies nothing and no check rests on it. What separates parties instead:

- A socket can be reached only by a process into which its directory is mounted. Each socket lives in a volume or bridge directory mounted only into the processes that must reach it.
- A socket can be created only by a user with write permission on its directory. Only the tenant daemon user can create `runner.sock`; only node-mapped 65532 can create entries in the lease bridge.
- On a lease socket the job also presents the lease secret, which the proxy compares in constant time ([The pod proxy](#the-pod-proxy)). On `runner.sock` there is no secret: the controller is the only process that mounts the runner bridge, and the runner is the only one that can create the socket. A node service that mounted the runner bridge by mistake would be indistinguishable from the controller; E3b.33 checks that none does.

**The administrator still cannot act as a member.** Installing, consenting, running and withdrawing are tenant routes signed by the member. No administrator route does any of them in a member's name. The administrator's key may also be a member's key (nothing in Step 2 forbids it); then it acts as that one member only. The node holds application keys, one per installation, never a member's key. The administrator has root on the host and can read workspaces and the tenant daemon's data (D12); the client says so at install ([Catalogue, manifest, consent](#catalogue-manifest-consent)).

**The node cannot see grants.** It cannot read a member's ACL over HTTP (Step 2, "The controller has no ambient pod access"). What the node enforces is its own side: the key, the lease, the proxy and the gate. The pod server enforces the grant. Withdrawal takes effect on the node's side at once and on the pod's side when the member's client removes the grant. The manifest limits what the node asks for and what the proxy forwards; the gate confines an application key to its owner's pod and no further; what the key can reach there is what the member's ACLs grant it.

### What each new process holds, reaches, and yields if compromised

| Process | Runs on | Holds | Can reach | A compromise yields | It does not yield |
|---|---|---|---|---|---|
| `stratum-signer` | Node daemon, no network | The node key and every application key, in the `keys` volume; the export recipients, in its own configuration | Nothing; it only listens on two sockets | Signing as the node (backup and archive manifests, restore proofs) and as every application key; a forged application request is still limited by the gate's rules and each grant at the pod server. Every key in plaintext | Any member key. Any grant the member has not written. Reaching the pod server: it has no network |
| `stratum-pod-proxy` | Node daemon, `proxy-gate` network only | Nothing durable. Its lease view (secret hashes, not secrets), the lease sockets it made | The gate's proxy listener; the signer's application socket; the controller's proxy socket | Signing as any application key that has an open window, for paths in its owner's pod, within the grant; false job results to the controller; refusing or delaying jobs. At most 16 gate connections, 128 MiB of the gate's body budget and the application keys' share of the rate limits, all enforced by the gate | Keys (the signer holds them). Keys without an open window. Another owner's pod (the signer and the gate refuse). More of the gate than its listener allows. The runner, the store, the administrator API |
| `stratum-runner` | Tenant daemon, no network, as container UID 0 (the tenant daemon user) | The tenant daemon's socket | The tenant daemon; the runner bridge; the workspace root; a read-only view of the tenant's container cgroups | Everything the tenant daemon can do: every tenant container, every workspace slot, every lease secret in a running container's environment, so acting as any installation with a live lease within its grant. Every Compose project sharing this tenant daemon shares this boundary | The node's state, keys, pod data or control files: the tenant daemon user owns none of them. Any key. Any lease that is not live |
| Tenant daemon | Host, as the tenant daemon user | Images, container layers, its own data root | What that user can reach: its data root, the workspace root, the bridge directories root granted it | Same as the runner | As the runner |
| Signer sockets | `signer-admin` and `signer-app` volumes | — | — | Whoever mounts `signer-admin` can create, enable, disable and destroy keys, open windows and ask for an export, which is encrypted only to the recipients in the signer's own configuration; whoever mounts `signer-app` can ask for application signatures within windows | Only the controller mounts `signer-admin`; only the proxy mounts `signer-app` |
| A container | Tenant daemon, no network | Its lease secret, its `/tmp`, its workspace slot if allowed | Its own lease socket | That attempt's lease: requests within its grant until the lease ends; its workspace slot | Any other lease (the secret is checked against its own socket's lease). The network. The tenant daemon socket. Another member's slot |

The gate gains no key, database or state volume. It gains the application-key rules, a second listener for the proxy and the rate limits.

A compromise of the controller yields what it yielded in Steps 2 and 3a, plus the runner's fixed create call (approved image IDs, the fixed profile, mounts under fixed roots) and the signer's administration socket: it can create, enable and open windows for keys, and so sign as an application through a lease it invents, on its owner's pod, within the grant. It does not yield any key's material: an export goes only to the signer's own recipients. It does not yield the tenant daemon's raw API: the runner validates every field it receives.

## Processes and networks

| Process | Crate | Daemon | Networks | Mounts |
|---|---|---|---|---|
| `stratumd` | `stratum-controller` | node | `node-pod`, `node-edge` | As Step 3a, plus `signer-admin` (ro), `proxy-run` (rw), the runner bridge (ro). It no longer mounts the keystore: the `state` volume holds none after the move |
| `stratum-gate` | `stratum-gate` | node | `gate-pod`, `gate-edge`, `proxy-gate` (new) | As Step 2 |
| pod server | upstream | node | as Step 2 | as Step 2 |
| `stratum-signer` | `stratum-signer` (gains a binary) | node | none | `keys` (rw), `signer-admin` (rw), `signer-app` (rw) |
| `stratum-pod-proxy` | `stratum-pod-proxy` (new, unpublished) | node | `proxy-gate` only | `signer-app` (ro), `proxy-run` (ro), the lease bridge (rw) |
| `stratum-runner` | `stratum-runner` (new, unpublished) | tenant | none | The tenant daemon's socket, the runner bridge (rw), the workspace root (rw), the tenant user manager's container slice of the cgroup tree (ro) |
| job container | the application's image | tenant | none | Its lease directory at `/run/stratum` (ro), a tmpfs at `/tmp`, and its workspace slot at `/workspace` if allowed |

`proxy-gate` is internal and joins exactly the proxy and the gate. The gate listens on it with a second listener of its own ([The gate: application keys](#the-gate-application-keys)). The proxy signs the canonical URL like any client and is subject to every gate decision. The signer, the runner and every job container have no network at all. The proxy does not mount the `run` volume, so it cannot reach `gate.sock` and cannot pretend to be the gate in the backup's drain protocol.

The two bridge directories, both prepared by root ([Host preparation](#host-preparation)):

| Bridge | Directory owner and ACL | Socket made by | Connected by | Contents |
|---|---|---|---|---|
| Runner bridge | the tenant daemon user; access `x` for node-mapped 65532; default ACL giving node-mapped 65532 `rw` | the runner, which sets `runner.sock` to mode 0660 after `bind()` | the controller, through a read-only mount | `runner.sock` only |
| Lease bridge | node-mapped 65532; access `x` for the tenant daemon user and for tenant-mapped 65532; default ACL giving tenant-mapped 65532 `rwx` | the proxy, which creates `<lease>/` with mode 0750 and sets `<lease>/pod.sock` to mode 0660 after `bind()` | that lease's job, through a read-only mount of `<lease>/` | One directory per lease, named by the lease ID, holding `pod.sock` |

The `chmod` after `bind()` is a code requirement on the proxy and the runner: the kernel applies the process umask when it creates a socket, before default ACLs are inherited, so a default ACL alone never makes a socket connectable (host spike, X2). A read-only mount stops writes to the filesystem, not connects to a socket (host spike, X2). A job's container mounts its lease's directory, not the socket file, so a proxy restart that recreates the socket at the same path reaches the running container. Every parent of the bridge directories must be traversable by both daemon users, so neither bridge sits in either user's home.

## Lifecycles

Every transition below is made in one store transaction that also appends its audit record, unless the row says otherwise. "Actor" is who may cause it. "Audit" names the action; every audit record carries actor, target, the generation of the object it concerns and the operation ID. No audit record holds a lease secret, key material or a report body (DDD:72).

**Every transition is conditional.** Each is an update guarded by the row's current state and ID, and by the generation it was made in; a transition whose guard fails changes nothing and writes no audit record. Installations, keys, jobs, leases and stored responses carry the generation they were made in; every claim, renewal, result, signing request and mount checks it against the member's current generation.

External effects follow D06: intent is committed first, the effect is made, and the result is recorded. On restart the controller reads every row whose intent is ahead of its recorded effect and finishes or undoes it, as the reconciler does in Step 2.

### Application

States: `approved`, `withdrawn`, `disabled`. `disabled` is terminal.

| Transition | Actor | Stored | Audit | Failure and restart |
|---|---|---|---|---|
| — → `approved` | administrator, signed | manifest, image ID, approval time | `application.approved` | Refused unless the runner reports the image ID present on the tenant daemon, its configuration declares no volumes, and the manifest passes [validation](#the-manifest). Nothing is stored on refusal |
| `approved` → `withdrawn` | administrator | time | `application.withdrawn` | No new installations. Existing installations keep running |
| `withdrawn` → `approved` | administrator | time | `application.approved` | Touches no key |
| `approved` or `withdrawn` → `disabled` | administrator | time | `application.disabled` | Emergency stop. In the same transaction every installation of it gains the key-disable reason `application`, and every live lease is revoked. Containers are stopped as for withdrawal. A new version is a new application |

### Installation

States: `pending_consent`, `active`, `withdrawn`, `removed`. `withdrawn` and `removed` are terminal.

| Transition | Actor | Stored | Audit | Failure and restart |
|---|---|---|---|---|
| — → `pending_consent` | the member, `active`, signed | application, schedule, workspace mode, generation, the application key's public key once the signer returns it | `installation.created`, `key.created` | Refused unless the application is `approved`. A workspace mode other than `none` is refused 409 `workspace_unavailable` while the runner reports no slot (always, in 3b-2). Intent first (row with no key), then the signer creates the key, then the public key is recorded. A restart finishes a row that has no key. A key the signer holds that no row names is destroyed by the key reconcile, which runs at every controller start before any backup may begin ([Restore](#restore)) |
| `pending_consent` → `active` | the member, signed consent | the consent request and its signature event, verbatim; for a workspace mode other than `none`, the slot reservation | `consent.recorded` | Refused unless the body names this installation's key and exactly the authorisations the node offered (by their hash). With a workspace mode other than `none`, refused 409 `workspace_unavailable` if the member has no slot and none is `free`. The key is enabled at the signer, and its enable confirmed, before the transition is reported |
| `pending_consent` or `active` → `withdrawn` | the member, signed | time; key-disable reason `withdrawal`; every live lease revoked; every `pending` job `cancelled` | `installation.withdrawn` | [Enforcement](#enforcement-of-withdrawal-and-suspension). The key is destroyed at the signer once its disable is confirmed and no window is open |
| any → `removed` | the controller, inside Step 3a's `remove` | key marked for destruction | `installation.removed`; `key.destroyed` when done | The member is already `suspended`, so the key carries `suspension` and the gate refuses it. The key is destroyed once its disable is confirmed and no window is open, as on withdrawal; removal does not wait for that. A later generation of the same member key starts with no installations |

A suspended member's installations keep their state; their keys are disabled ([Application key](#application-key)). The administrator has no route that creates, consents to, runs or withdraws an installation.

### Grant (the node's consent record)

States, per installation and per granted container: `offered`, `consented`, `withdrawn`, `cleanup_reported`.

The node cannot observe the grant. These states are what the member's client has told it, signed, at a point in time. They are shown as such and are not facts: a second device of the same member can write or remove a grant after either report, and nothing the node does depends on the grant being absent. A destroyed key makes a leftover grant inert.

| Transition | Actor | Stored | Audit |
|---|---|---|---|
| — → `offered` | controller, at installation | the exact authorisations, rendered as Turtle, per container, and their SHA-256 | (in `installation.created`) |
| `offered` → `consented` | the member's consent | as above | `consent.recorded` |
| `offered` or `consented` → `withdrawn` | the member's withdrawal | the list of containers whose cleanup is pending, before the client's first ACL write | `installation.withdrawn` |
| `withdrawn` → `cleanup_reported` | the member's client, after removing the authorisation from every container and reading each ACL back | the member's signed report | `grant.cleanup_reported` |

A withdrawn grant without a cleanup report is shown to the member by every `stratum app` command until it is reported. The pending list is in the store and survives restarts of the controller and the client. This is how 3b meets R07's "record and retry incomplete external revocations": the node records, and only the member's client can retry, because only the member can sign the ACL change (Q20). No unattended retry is promised. While the owner is suspended, cleanup cannot run (tenant routes are 403 and the gate refuses their pod writes) and the pending state is not shown; it is shown again after resume. Nothing is inferred about an ACL from suspension, removal or key destruction. A grant has no lifetime: WAC has no expiry, and none is invented.

### Application key

Stored state per key: the public key, the installation, the owner, the generation, the origin it may sign for, a set of disable reasons drawn from `suspension`, `application`, `withdrawal`, `restore`, a **key revision** (an integer raised by one on every change the controller asks of the signer), and the signer's last confirmed state with the revision and signer boot identifier it was confirmed under. A key is **enabled** when the reason set is empty and it is not destroyed. Removing one reason while another remains changes no key state the signer sees, so it writes no key audit record of its own; the record of the act that removed it (the member's resume, the application's re-approval) covers it (code review S21).

| Transition | Actor | Effect | Audit |
|---|---|---|---|
| created | controller, for a new installation | Signer makes the key, disabled, at revision 1, and returns the public key | `key.created` |
| reason added | suspend, withdraw, application disable, restore | The directory revision drops the key from `app_keys` and revokes its leases; the signer is told to disable it at the next key revision | `key.disabled` with the reason |
| reason removed | resume (removes `suspension` only); the owner's `resume` after a restore (removes `restore` only). Approving a `withdrawn` application touches no key | When the set becomes empty: the signer enables it at the next key revision, then the directory lists the key | `key.enabled` |
| destroyed | withdrawal (after disable is confirmed and no window is open), removal | Signer deletes the key record; the store keeps the public key | `key.destroyed` |

**Changes are ordered by revision.** Every enable, disable and destroy carries the key revision. The signer stores the highest revision it has applied, with the key, and refuses a request at or below it with 409 `stale_revision`, answering its current revision and state. So a delayed enable cannot undo a later disable. A confirmation counts only for the revision it names.

**Disable is confirmed, never assumed.** The controller retries the signer until it answers that the key is disabled at the current revision and its windows are closed. The signer writes the state and syncs it before it answers. At every controller start, and on seeing a new signer boot identifier, the controller lists the signer's keys and reconciles against what the signer actually reports, not against its own cached confirmation. A destroyed key's public key is never reused: keys are random.

**Enforcement work checks its cause.** The enforcement worker's work for a suspension carries the member's generation and suspension number; for a withdrawal, the installation. Before each effect it takes the owner's lifecycle lock and checks that its cause is still current. Work queued for a suspension that has since been resumed does nothing.

**Deletion is not erasure.** The signer unlinks the key record. Earlier backups hold it until they are deleted, and on a copy-on-write filesystem the old blocks may survive until reused. This is stated, as Step 3a states it for purge.

### Job, attempt and lease

Job states: `pending`, `running`, `succeeded`, `failed`, `cancelled`, `conflict`, `skipped`. Lease states: `claimed`, `started`, `ended`, `revoked`, `expired`. A lease is **current** only in `claimed` or `started`; `revoked`, `expired` and `ended` leases are not current. Each row names its source state; the guard is part of the transition.

| Transition | From | Actor | Stored | Audit | Failure and restart |
|---|---|---|---|---|---|
| — → job `pending` | — | the scheduler, or the member's `run` | installation, period, generation | `job.created` | One job per (installation, period): a second `run` for the same period returns the existing job. Step 4f: neither makes a job while another job of the installation is `pending` or `running`; the scheduler waits, and `run` for a period without a job is 409 `conflict` |
| lease `claimed`, job → `running` | job `pending` | controller | lease ID, generation, attempt number, deadline, secret hash; per-owner lifecycle lock held | `lease.claimed` | Refused unless the member is `active` in the installation's generation, the installation `active`, the key enabled and the application not `disabled`, all read in the same transaction |
| lease → `started` | lease `claimed`, job `running` | controller, after the proxy holds the lease, the runner reports the container running with its limits verified, and the signer's window is open | container name | `lease.started` | Each external step is idempotent by lease ID. A restart resumes from the last recorded step |
| lease → `ended`, job → `succeeded` or `conflict` | lease `started`, job `running` | controller, on the result the job reports through the proxy | outcome, resource path, its SHA-256 and length, the result body's hash | `job.succeeded` or `job.conflict` | This is the acknowledgement. A result for a lease that is not current is refused and changes nothing, except an identical resubmission ([Wire shapes](#proxy-socket-proxysock-new-in-the-proxy-run-volume)) |
| lease → `ended`, job → `pending` (attempts left) or `failed` | lease `started`, job `running` | controller, when the container exits without a result | exit code | `lease.ended`, `job.failed` when final | At most 3 attempts per job. The next attempt is eligible 30 s, then 120 s, after the previous lease ended, and not before its container is shown stopped and its window closed. Step 4f: a claim for any job of the installation likewise waits until the installation's most recently claimed lease, whichever job it was for, is settled in that way, so the next job does not start beside a container that is still being stopped. A job whose result was `insufficient_storage` or `not_granted` is `failed` at once |
| job → `failed` | job `pending` | controller, at launch when the manifest exceeds a lowered ceiling | outcome `limit_above_ceiling` | `job.failed` (`reason = limit_above_ceiling`) | No lease is claimed and no container is launched |
| lease → `expired`, job → `pending` (attempts left) or `failed` | lease `claimed` or `started`, job `running` | controller, at the deadline | — | `lease.expired`, `job.failed` when final | In the same transaction. Then the window is closed, the lease dropped from the proxy view and the container stopped. Eligibility of the next attempt as in the row above |
| lease → `revoked`, job → `cancelled` | lease `claimed` or `started`, job `pending` or `running` | withdrawal, suspension, application disable, removal | — | `lease.revoked`, `job.cancelled` | In the transaction that causes it |
| job → `skipped` | job `pending` with no lease | scheduler | — | `job.skipped` | Step 4f: only a calendar job under the `skip` policy that waited more than 300 s for its first lease (outcome `late`; [Step 4f](step-4f.md), SJ16). An interval period that is passed over no longer becomes a `skipped` job: see [Schedule](#schedule) |

A start acknowledgement, an exit notification or a deadline that arrives for a lease that is not current, or for a terminal job, changes nothing and writes no record.

**Which attempts count.** An attempt counts against the limit of three once its container has started. The runner's container is the record: it carries the lease label and keeps its `StartedAt` time until the controller has read its exit code, and the runner removes it only then. After a crash, a `claimed` lease whose container the runner lists with a start time counts as an attempt; one the runner does not list, or lists as created and never started, is expired without counting, and the job gets a new lease with a new secret. A `claimed` lease cannot be resumed after a restart because the secret exists only in the process that made it.

The lease secret is generated in the controller, its hash stored, and the secret itself passed once to the runner as the container's environment. It is never stored, logged or audited. The runner can read it back from the daemon (it can read any container's configuration), which the trust boundary table states.

A job's period result is a resource in the owner's pod at a fixed path, created with `If-None-Match: *` ([The report application](#the-report-application)). The pod server answers such a `PUT` with 412 when the resource exists, and leaves it unchanged, through the gate and directly (pod spike, X4).

### Container

States as the runner reports them: `created`, `running`, `exited` (with code), `absent`. The runner names each container `stratum-<node tag>-<lease ID>`, where the node tag is the first 16 hex characters of the node's public key, and labels it with the node DID, the owner, the generation, the installation and the lease. It acts only on containers carrying its node's label, so two Compose projects can share one tenant daemon.

| Transition | Actor | Stored | Audit | Failure and restart |
|---|---|---|---|---|
| — → `created` → `running` | runner, on the controller's create | the container name on the lease, when the runner answers | `lease.started` (with the lease) | A create for a name that exists returns that container only if its labels and its effective profile match the request; otherwise `container_identity_conflict`, and the runner neither starts, stops nor removes it for this lease. The runner does not begin a create whose `not_after` has passed, or whose caller has disconnected |
| `running` → `exited` | the process, or the runner's stop | exit code, when read | `lease.ended` (with the lease) | Stop sends SIGTERM, waits 10 s, then SIGKILL. On the target host a stop with no grace and a kill each end every process of a 53-process container, including one that ignores SIGTERM, with the container exited and its cgroup gone in at most 75 ms (host spike, X8) |
| `exited` → `absent` | runner, after the controller has read the exit code | — | — | — |

Containers themselves are not audited; their lease is. Every create carries `not_after`: the controller's `CLOCK_MONOTONIC` reading plus 30 s. The runner compares it with its own reading of the same clock. Containers on both daemons share one time namespace with zero offsets (host spike, X3), so the two readings are comparable. A create the runner has not begun by then is refused, wherever it was queued. A reboot ends every container and lease, so a reading that does not survive one is harmless.

**A tenant daemon restart kills every job container.** `live-restore` is off on the target host, and a daemon restart leaves containers with no restart policy `exited` with code 137 (host spike, X3). Job containers have no restart policy, so a daemon restart ends their attempts. The runner itself runs with restart policy `unless-stopped`, which brings it back after a daemon or user-manager restart (host spike, X3). The installer checks that `live-restore` is off and the runner refuses to start if the daemon reports it on, because the recovery rules here assume a restart ends job containers.

**Reconcile.** At every controller start, and every 30 s, the controller lists the runner's containers, holding each owner's lifecycle lock while it acts on that owner. A container whose lease is not current is stopped and removed. A `started` lease whose container is `absent` ends as an attempt without a result.

### Workspace slot

States: `free`, `reserved` (owner, generation), `assigned` (owner, generation), `wipe_pending`, `quarantined`.

**The slot itself records its owner.** The store's assignment can be wrong after a restore: workspaces are not backed up, so a restored store may show a slot `free` that holds a member's data, or assigned to someone whose data has since gone. So the runner keeps a marker for each slot outside it, at `<workspace root>/markers/<slot>`, written by the runner, naming the owner and generation, never mounted into a container. The runner reports every marker in `/v1/info`. It mounts a slot only if the marker matches the request, and assigns a slot only if it has no marker and is empty. Any mismatch moves the slot to `quarantined` and refuses the job's workspace; the administrator resolves it.

| Transition | Actor | Audit |
|---|---|---|
| `free` → `reserved` | controller, at consent for an installation whose workspace mode is not `none`, for an owner with no slot in this generation, in the consent transaction. A unique constraint in the store allows one owner and generation per slot and one slot per owner and generation, so two owners cannot take one slot | `workspace.reserved` |
| `reserved` → `assigned` | controller, after the runner has checked the slot empty and written the marker. A crash between reservation and marker is finished by the reconcile: it repeats the check and the marker write, which are idempotent for the same owner and generation | `workspace.assigned` |
| `assigned` → `wipe_pending` | Step 3a's `purge` (offline), recording that the owner's pod data is gone. It does not touch the slot's contents | `workspace.wipe_pending` |
| `reserved`, `assigned` → `wipe_pending` | administrator, `stratum member release-workspace <did>`, for a member `removed` or `cancelled`, at any time before or after `purge_not_before`. It does not touch pod data | `workspace.released` |
| `wipe_pending` → `free` | administrator, `stratum member wipe-workspace <did>` (after a purge or a release), or the same request that released it, which the runner carries out and then deletes the marker | `workspace.wipe.begun`, `workspace.wipe.done` |
| any → `quarantined` | runner, on a marker or emptiness mismatch, or a reservation whose emptiness check fails | `workspace.quarantined` |
| `quarantined` → `free` | administrator, `wipe-workspace --slot <slot> --quarantined`, after reading what the marker names | `workspace.wipe.begun`, `workspace.wipe.done` |

**A wipe never races a mount.** Only an `assigned` slot is ever mounted, so a slot in `wipe_pending` or `quarantined` gains no new mount. Before it deletes anything, the wipe asks the runner to list every container of the slot's owner, in any generation, and every container of this node whose mounts name the slot; if one exists in any state, the wipe is refused 409 `workspace_in_use` and nothing is deleted. Removal and purge do not wait for containers to stop; the wipe does. `release-workspace` runs the same wipe with the same in-use refusal: it moves the slot to `wipe_pending` first, so a refused or interrupted release leaves the slot waiting, and the same command again, or `wipe-workspace <did>`, finishes it.

**A slot's member directories go with it.** A node may keep part of a member's workspace data outside the slot's filesystem, in one host directory per slot under a root the operator names: harness credentials, a cache, the member skill store. They are bound to the slot's owner as the slot is. A wipe of the slot empties each in the same container and by the same walk, the marker is deleted only when all are empty, and a slot is reserved only when all are empty, so a later owner of the slot never inherits them (E3b.29a). The directories themselves stay.

**The wipe runs as the slot's owner.** The runner's own process cannot delete the job's files: it has no capabilities, and the files belong to tenant-mapped 65532. So the runner starts a one-off container from its own image, as user 65532, network `none`, read-only root, with only that slot mounted, which deletes the contents and exits. It works by descriptor, relative to the slot's root, never following a link and never crossing a mount point. Before it descends into a directory it owns, it restores its own read, write and search permission on it; an entry it cannot repair leaves the slot in its state, with the marker kept and a report naming the entry. It can be run again after a crash. The emptiness check before assignment runs the same way.

No background process wipes a slot. Suspension keeps the slot and its contents. Removal keeps them until the purge, or until the administrator releases them with `release-workspace`. Retained contents stay bound to the owner and generation in the marker; a later generation of the same key never inherits them. Re-admission of a key is refused 409 `workspace_present`, at invitation issue and again at redemption, while any store record or marker links a slot that is `reserved`, `assigned`, `wipe_pending` or `quarantined`, or a wipe that began and did not finish, to an earlier generation of that key, as Step 3a refuses it while pod data is present.

**Workspace capacity is not membership capacity.** `reserved`, `assigned`, `wipe_pending` and `quarantined` slots are not available. With departures, not every current member is guaranteed a slot. A member who asks for a workspace when none is free is refused at consent with 409 `workspace_unavailable` and can install with workspace `none`. Exhaustion never triggers deletion. The administrator adds slots with the host script ([Host preparation](#host-preparation)).

## Enforcement of withdrawal and suspension

### What each part stops, and its bound

Withdrawal and suspension both act on four places. Each has its own bound, derived from its own numbers.

| Place | What it refuses | When it starts refusing | Fallback if the node cannot reach it |
|---|---|---|---|
| Gate | Every request signed by the key (withdrawal), or by any key of the member and any request to their pod (suspension) | When it applies the revision that drops the key or suspends the member | 310 s, Step 3a's mechanism and number: the gate's lease runs 300 s from the moment it sent the poll the answer replies to, and 10 s are allowed for the two clocks running at different rates. Then 503 on every pod route |
| Proxy | Every request on a revoked lease | When it applies the revision that drops the lease | 310 s, by the same mechanism: the proxy's view lease runs 300 s from the moment it sent the poll, with the same poll deadline as the gate's and the same 10 s allowance. Then it refuses every lease request with 503 `lease_expired` |
| Signer | Every signature for the key | When it has written the disable | None. Until confirmed, the other places carry the bound |
| Runner | — (it stops containers) | When the containers are stopped | None. See below |

**Authorisation is bounded at 310 s whatever fails.** An application request needs both the gate and the proxy; each refuses within 310 s of the controller's last answer to it, even if the controller, signer and runner are all down.

**Stopping containers has no bound when the runner or the tenant daemon is down.** The contract does not claim one. What holds meanwhile: the container has no network; its lease socket refuses (the proxy) or is gone; the gate refuses its key; its CPU, memory and PIDs stay limited. It can burn its own allowance and write its `/tmp` and, if allowed, its workspace slot. It cannot reach any pod. `loginctl terminate-user` on the tenant daemon user leaves the user manager and the daemon down, though lingering is still recorded, until lingering is applied again, the user manager is started or the host reboots (host spike, X3); readiness then reports the runner unreachable.

### What `enforced` means

- **For a withdrawal** of installation I: `enforced` when all of these hold, observed after the commit:
  1. the gate has polled in the current epoch holding a revision at or after the one that dropped I's key, or 310 s have passed since the later of the controller's start and its last directory answer sent to the gate;
  2. the proxy has, likewise, by its own poll, or 310 s since the later of the controller's start and its last lease answer sent to the proxy;
  3. the signer has confirmed I's key disabled at the current key revision and its windows closed;
  4. I is [stopped](#what-stopped-means).
- **For a suspension** (Step 3a): Step 3a's condition, and 2 to 4 for every installation of the member, with "stopped" taken over the member.

**Archive and remove wait for authorisation only.** Step 3a's `archive` requires the suspension `enforced`, and `remove` follows it. In Step 3b they require Step 3a's gate condition and the proxy part (conditions 1 and 2), not `keys` or `work`: with both refusing, nothing new reaches the pod. Archive still pauses writes and waits for the gate to report itself drained and untainted, as Step 3a requires, because `enforced` does not mean earlier requests have ended. A down signer or runner therefore does not block archive or removal. Removal marks the member's keys for destruction; each is destroyed, as on withdrawal, once its disable is confirmed and no window is open. A container still running after removal may hold the member's workspace slot; the wipe refuses until it is gone.

Each part is also reported on its own: `GET /members/{pk}` and the owner's `GET /installations/{id}` show `authorisation` (`enforcing`, `enforced`), `keys` (`disabling`, `disabled`) and `work` (`stopping`, `stopped`). `enforced` is their conjunction. Enforcement is not stored, as in Step 3a: after a controller start each part is recomputed from new polls, a fresh query of the signer, and a runner list taken under the rules below.

A resume that ends a suspension ends its enforcement record; a later suspension starts again at `enforcing`. Withdrawal is terminal, so its record ends only when it is `enforced`.

### What stopped means

A list proves a scope stopped only if no create that could still land is missing from it. Three rules make that true:

1. **Creates and stops for one owner are serialised in the controller.** The controller holds a per-owner lock from the lease check before a create until the runner answers, and the enforcement worker holds the same lock while it stops and lists. Either the create finishes first and the stop kills it, or the stop goes first and the create's lease check, made under the lock, sees the lease revoked and sends nothing.
2. **The runner serialises calls per owner, in arrival order,** and a list for an owner waits for any create for that owner it has begun.
3. **A create whose outcome is unknown stays recorded under its owner.** This covers a create whose call timed out or disconnected, and every create sent by a previous controller process. Its `not_after` was set by its sender at most 30 s after sending, and the runner refuses to begin a create past its `not_after`, however late it reads it. So `work` stays `stopping` until either a stop and a list ordered after the unknown create have completed, or its `not_after` has passed and a later list shows the scope empty. After a controller start, every create of the previous process is unknown, so `work` is `stopping` until a list that began at least 30 s after the start shows the scope empty. The disconnect check alone does not close this: a request read from the buffer after its sender died may still look complete.

Rule 3 makes the earliest `stopped` after a restart, or after a create of unknown outcome, 30 s plus the stop itself.

### A request in flight through the proxy

| Where the request is when the revision lands | Outcome |
|---|---|
| Not yet checked by the proxy | Refused 403 `lease_revoked` |
| Body arriving at the proxy | The proxy checks the lease again after the body, before asking the signer: refused 403 |
| Signed, sent to the gate, before the gate's body check | The gate checks the key again after the body, under the permit lock (Step 3a's second test, extended to application keys): refused 403 if the gate holds the revision |
| Forwarded by the gate to the pod server | Runs to its end. The gate's 60 s upstream deadline bounds its own wait for the response head; it does not stop the pod server's work and does not bound a response body. The effect can land after `enforced`, with no bound from the node. A write whose outcome the gate never learned taints the gate under Step 2's drain protocol |

So `enforced` means no new request is admitted; it does not mean earlier ones have ended. Archive uses Step 3a's drained-and-untainted wait for anything that needs writes to have ended.

### Withdrawal, step by step

The member runs `stratum app withdraw <installation>`.

1. The client sends the signed withdrawal. The controller commits: installation `withdrawn`, reason `withdrawal` on the key, every live lease `revoked`, every pending job `cancelled`, the per-container cleanup list, and a new directory revision. It answers with `authorisation: "enforcing"`.
2. The gate and the proxy pick up the revision by long poll. From then on the job's next proxy request is refused 403 `lease_revoked`.
3. The enforcement worker tells the signer to disable the key, and stops the installation's containers under the rules above.
4. The client rewrites each granted container's ACL without the installation's authorisation, reads it back, and reports cleanup. If the client is interrupted, `stratum app cleanup` finishes later; the node shows the cleanup as pending until then.

The partly written output of a cancelled job stays in the member's pod; the node cannot delete it and does not try. The cancelled period is not retried.

### Suspension, the steps it gains

Step 3a's suspend commits the member's state and a directory revision. In the same transaction Step 3b adds: reason `suspension` on every key of the member, every live lease of theirs `revoked`, every pending job `cancelled`. Then the enforcement worker disables the keys at the signer and stops the member's containers. A gate holding the revision already refuses the member's application keys before the signer acts, because the gate admits an application key only while its owner is `active`.

**Resume** removes the reason `suspension` from each of the member's keys. A key with no other reason is enabled again. A key withdrawn during the suspension stays withdrawn. Jobs cancelled during the suspension stay cancelled. The schedule's ordinary rule then applies ([Schedule](#schedule)): the latest ended period runs, and earlier ones without a job do not (Step 4f: they are counted in one `schedule.missed` record, reason `downtime`, where they were each `skipped`).

## Fixed design choices

### Custody: the signer behind sockets

- **One process holds every node-held key.** The node key moves from the `state` volume to a `keys` volume that only the signer mounts. The controller asks the signer for every signature it needs (backup manifest, restore proof, archive manifest) and for the encrypted keystore export.
- **Two sockets, two purposes.** `signer-admin.sock` serves the controller: create, enable, disable and destroy keys, open and close windows, node signatures, export, and signing challenges for `verify-restore`. `signer-app.sock` serves the proxy: one operation, sign a NIP-98 request as an application key. Neither socket serves the other's operations; each answers 404 to them and to any unknown route.
- **The signer checks what it signs.** It signs as an application key only if the key is enabled, a window is open for it for the named lease, the method is `GET`, `HEAD`, `PUT` or `DELETE`, the URL is the key's recorded origin followed by a path that passes the gate's path grammar (Step 2) and lies in `/pods/<owner>/` of the key's owner, the path is not an ACL ([The ACL test](#the-acl-test)), and the body rule below holds. Window and key state are checked when the signature is made, under the key's lock, not when the request was queued. It sets `created_at` from its own clock.
- **The signer builds the event itself,** kind 27235, with exactly these tags: one `u`, one `method`, one `payload` if and only if the request has a body, and one `["nonce", <32 lower-case hex>]` whose 16 bytes come from the operating system's generator. The proxy cannot add or choose a tag. The nonce is the same tag Step 2's client sends (`sign_request_with_nonce` in `stratum-node-core`): without it, two identical requests by one key within one second have the same event ID and the gate refuses the second as a replay (review F10). The repository's verifier ignores other non-empty tags, and the pod server accepted every request in the pod spike, each of which carried such a tag. No gate or verifier change is needed.
- **The body rule.** `PUT` always has a body (an empty one included) and so always a `payload` tag with the SHA-256 of the body as 64 lower-case hex digits. `GET`, `HEAD` and `DELETE` have no body and no `payload` tag; the proxy refuses a body on them. The signer's request carries `payload_sha256` exactly when there is a body, and the signer refuses a request that breaks this rule. The signer is the side that changes: the repository's verifier already rejects a `payload` tag on a request with no body (`UnexpectedPayloadTag`) and requires one on a request with a body, and Step 2's client already signs this way (review F59).
- **Purpose separation stays, and gains one row.** Node signatures keep their fixed kinds and domain tags, each with its own constructor and verifier; the caller supplies no kind and no tags. The archive manifest gets its own: kind 30078, `["d", "stratum/archive-manifest/v1"]`, content the manifest Step 3a defines (node, key, generation, suspension number, entry count, unpacked byte count, ciphertext hash and size), verified only by `verify_archive_manifest`. If Step 3a's build has already defined this purpose, 3b keeps its kind and tag and this row cites it. An archive event fails the backup and restore-proof verifiers, and the reverse. An application key signs two things only: NIP-98 requests on `signer-app.sock`, and restore-proof challenges on `signer-admin.sock` for `verify-restore`. The node key never signs a NIP-98 request.
- **Export goes only to the signer's own recipients.** `POST /v1/export` takes no recipients. The signer encrypts to the post-quantum `age` recipients in its own configuration file in the `keys` volume, which the controller cannot read or write. The administrator sets them with a profile-gated one-off service, `signer-recipients`, with no network, mounting `keys`, run from the host shell. With no recipients configured, export is refused and so is backup. The answer names the recipients' public values so the backup manifest records them.
- **Windows live in memory.** A signer restart closes every window. The controller notices the signer's new boot identifier on its next call and opens the windows of current `started` leases again. A confirmation from an earlier signer boot confirms no window. This fails closed.
- **Bounded before signing.** Each socket accepts at most 32 connections, a request head and body of at most 16 KiB, and a read deadline of 5 s. Each socket has its own accept loop and workers, so disable, window close and every other administration operation never queue behind application signing. The one thing the two share is a key's own lock, under which a signature is made; on it administration is served first, so an operation on a key that is being flooded with signing requests waits for the signature in progress and not for those waiting behind it.
- **Keystore version 2.** A directory with one file per key, named by public key, mode `0600`. The node key's file is the version 1 format (header, suite, hex secret). An application key's file is one record: the version 1 lines followed by its state lines (installation, owner, generation, origin, key revision, enabled or disabled). Every write is a whole-file replacement: write a temporary file, sync it, rename it over the old one, sync the directory. So a key and its state never disagree after a crash. At start the signer removes leftover temporary files, refuses to sign for a file whose name does not match the public key derived from its secret, and lists such files as damaged. Destroy unlinks the file and syncs the directory before it answers. The signer refuses a keystore version it does not know. It is plaintext at rest, as version 1 is; the protection is the volume and the mode, and the backup export is `age` with post-quantum recipients only (D14). No new envelope or wrapping is defined.
- **Moving the key is a one-off.** A profile-gated `keymove` service, with no network, runs with the controller stopped and moves the version 1 keystore from `state` into `keys` as version 2: exclusive create in `keys`, sync, compare the bytes, unlink from `state`, sync both directories. If both copies exist and are byte-identical it removes the source; if they differ it fails and removes neither. It removes leftover temporary secrets of the version 1 keystore (`.node-key.tmp-*`) from `state`. Run twice it changes nothing. The controller refuses to start while any key file or temporary secret is still in `state`.

### The pod proxy

- **One process, one socket per lease.** This meets "per-lease proxy" (ADR D05) with one process: each lease has its own socket and its own secret. A socket's path names its lease; the proxy compares a presented secret only with that lease's hash.
- **The secret is compared in constant time.** The proxy computes the SHA-256 of the presented secret and compares it with the stored hash using `subtle::ConstantTimeEq` (a maintained crate). A secret that is not 64 lower-case hex characters is refused before hashing. Nothing about the secret is logged.
- **What a job may send.** HTTP/1.1 on the lease socket. Every request carries `Authorization: Bearer <lease secret>`. The proxy runs Step 2's request grammar and the token check, then dispatches on the exact target:
  - `POST /_lease/v1/result`: JSON, `Content-Length` at most 64 KiB, the lease taken from the socket, never signed, never sent to the gate; forwarded to the controller ([Wire shapes](#proxy-socket-proxysock-new-in-the-proxy-run-volume)).
  - `GET`, `HEAD`, `PUT`, `DELETE` on `/pods/<owner>/<path>`. Refused: a lease not current (403 `lease_revoked`); a lease not yet `started` (503 `lease_starting`, retryable); a path not inside one of the manifest's containers, or an ACL (403 `outside_grant`); a method the manifest does not declare for that container (405); a body on `GET`, `HEAD` or `DELETE` (400); a body over the manifest's `max_body_bytes` or `limits.max_pod_body_bytes`, whichever is smaller (413).
  - Anything else: 404.
- **It parses, then builds, like the gate.** Upstream it sends the method, path, the job's body and only `Content-Type`, `If-Match` and `If-None-Match` from the job, with `Host` the canonical origin's authority, the `Authorization` the signer returned, and `Content-Length` generated from the held body (`0` for an empty `PUT`; absent for a request with no body). From the gate's answer it relays status, `Content-Type`, `Content-Length`, `ETag`, `Retry-After` and the body, with framing it generates itself; nothing else.
- **It holds the whole body before signing.** The payload hash covers the whole body, so the proxy holds it in memory, never on disk, before it asks the signer. The bounds: per request the size limit above; at most 2 requests in flight per lease and 16 in all; a total body budget of 128 MiB, beyond which a request is 503 `busy` before its body is read; a body must arrive within 60 s, or the request is 408. A reservation is held until the gate's exchange for that request ends, not only until the job disconnects.
- **Two checks, like the gate.** The lease is checked when the head arrives and again after the body, before the signer is asked.
- **No retries.** The proxy sends each signed request once. The pod server refuses a replayed event, so a retry needs a new signature, which is the job's decision ([What a job sees](#what-a-job-sees)).
- **It limits each application key's rate.** At most 10 signed requests a second per application key, burst 20, and 20 a second for all application keys together, burst 20, by token bucket, checked when the head arrives, before the body is read and before the signer is asked; beyond, 429 `rate_limited` with `Retry-After`. These are the gate's numbers for application keys ([Rate limits at the gate](#rate-limits-at-the-gate)); the proxy applies them first so that a job usually meets the proxy's cheaper refusal. The two buckets sample at different moments (the proxy at the job's head, the gate at forwarding), so the gate can still refuse a burst the proxy admitted; the job retries that 429 like any other. The gate enforces the limits whatever the proxy does.
- **A 401 from the pod server is not a bad key.** The pod server answers 401 when its replay cache is full (pod spike, O3), and a full cache looks like a failed signature. The proxy tells the two 401s apart: the gate's own 401 has a JSON body with `error.code`, the pod server's has an empty body and `WWW-Authenticate: Nostr realm="Solid"` (pod spike). The proxy relays the pod server's 401 as 503 `pod_auth_refused` with `Retry-After: 5`, and relays the gate's 401 as it is (it cannot happen for a request the proxy built, so it is logged as a fault). Nothing in the node disables a key, fails a job or counts an attempt because of a 401. With the gate's limits ([below](#rate-limits-at-the-gate)) the pod server's cache does not fill from gated traffic, so `pod_auth_refused` means something outside the derivation happened; readiness counts them.
- **A job that stops reading is closed.** The proxy relays the response under the gate's rule: a job that reads nothing for 10 s is disconnected.
- **The lease view is a long poll, and a lease.** The proxy asks the controller on `proxy.sock`, as the gate asks on `gate.sock`: its boot identifier, epoch and applied revision; a 30 s wait; the same poll deadline as the gate's, covering the whole answer, head and body; a late answer is discarded and renews nothing. Each answer renews a 300 s lease measured on a monotonic clock from the moment the proxy sent the poll; reconnect backoff capped at 5 s. With the lease run out it refuses every job request with 503 `lease_expired`. The controller accepts exactly one proxy boot identifier while one is live, as Step 3a does for the gate.
- **The proxy reports results.** `POST /_lease/v1/result` is forwarded to the controller on `proxy.sock` synchronously. The job sees the controller's answer. A result for a lease that is not current is 409, unless it is identical to the one already recorded for that lease, which returns the stored acknowledgement. For 300 s after a lease ends the proxy keeps its socket and secret hash for this one route only; every pod route on it answers 403 `lease_revoked`.

### The gate: application keys

- **The directory gains `app_keys`.** It lists only enabled keys whose owner is `active` and whose application is not `disabled`, each with its owner. A key not listed is refused. `app_keys` and members are disjoint: a gate that finds one key in both refuses that key in both roles and keeps the rest of the directory, as Step 3a's rule for an unknown state does.
- **A second listener, on `proxy-gate` only.** The gate admits an application key only on this listener, and admits no member key on it (403 `app_forbidden`). It allows at most 16 connections and 128 MiB of buffered bodies on it; these count toward the gate's global 256 connections and 512 MiB (Step 2), so members always keep at least 240 connections and 384 MiB. A compromised proxy is bound by this listener, not only by its own limits. The direct-signing harness of 3b-1 connects to this listener.
- **Decision 6 gains one branch.** If the author is a listed application key, it is admitted only on the proxy listener, only if the route is a pod route, the pod in the path is its owner's, and the path is not an ACL. Otherwise 403 `app_forbidden`. An application key on an admission or tenant route is 403. An application key is never treated as a member: decisions 8 and 9 still test the owner.
- **Step 3a's second test after the body includes the application key:** under the permit lock the gate re-reads whether the key is still listed.
- **A gate that does not know `app_keys`.** The Step 2 directory parser ignores unknown members of the answer (review F25), so a gate that does not know `app_keys` refuses an otherwise valid signed pod request by an application key with 403 `not_member` and keeps serving members; earlier refusals are unchanged. E3b.9 confirms this against the Step 3a gate as built. Nothing relies on it: the gate is upgraded before the controller lists any key.

### Rate limits at the gate

The pod server's replay guard refuses, and does not evict, when full: an in-memory cache of 10,000 event IDs (the default; the shipped launcher does not change it), each kept at least 122 s; with it full, every new signed request is answered 401, for every member, until entries age out (pod spike, O3). Every signed request the gate forwards spends one entry, including one the pod server then refuses with 403, because the pod server records the event at authentication, before the ACL. The sustained ceiling is 10,000 / 122 ≈ 82 requests a second for the whole node. Without a limit, one member's client can fill it alone. So the gate limits signed pod requests:

| Bucket | Rate | Burst | Most forwarded in any 182 s | Share of the pod server's 10,000 |
|---|---|---|---|---|
| Each principal (a member key or an application key) | 10 a second | 20 | 20 + 10 × 182 = 1,840 | 18.4% |
| All application keys together | 20 a second | 20 | 20 + 20 × 182 = 3,660 | 36.6% |
| The whole node | 40 a second | 40 | 40 + 40 × 182 = 7,320 | 73.2% |

**Why 182 s.** An entry is live at the pod server for 122 s after the pod server first sees the event. The gate takes the tokens at the moment it decides to forward, f, after the body is held and the write permit (if any) is taken, and it writes the head and body upstream within its 60 s upstream deadline, so the pod server receives the event between f and f + 60 s. The entries live at any moment were therefore forwarded within the preceding 122 + 60 = 182 s, and a token bucket of rate r and burst b admits at most b + r × 182 in that span. The derivation assumes the pod server reads and authenticates a request it has been sent within that 60 s; a pod server that sits on received requests longer is outside it, and there is no bound then. The node-wide bucket keeps the cache at most 73.2% full from gated traffic, with 2,680 entries spare. Nothing else sends signed requests to the pod server: it is on internal networks only, the controller has no pod access over HTTP, and unsigned profile reads spend no entry.

**Where the limit sits.** Tokens are taken at forwarding: after the body is held, at Step 9 under the permit lock, immediately before the event is reserved in the gate's replay cache, which in Step 2 already comes after the membership decisions and the permit. Taking a permit refuses at once and never waits, so nothing lies between taking the tokens and starting the exchange. Counting earlier, at the head, would add the gate's 300 s body deadline to the window and give no useful bound. There is one bucket per listed principal and no more, because only listed authors reach this point. A request is admitted only if its author's bucket, the application keys' bucket when it applies, and the node's bucket each hold a token; then it takes one from each. Otherwise it is 429 `rate_limited` with `Retry-After` in whole seconds, at least 1, and nothing is reserved or forwarded. So that a client is not made to send a body for nothing, a request whose buckets are already empty when its head arrives is refused 429 then, without taking a token. Only pod routes count. Admission and tenant routes go to the controller and keep Step 2's limits.

**The gate's own cache.** It holds 65,536 events, each until 60 s past its `created_at`, and `created_at` may be up to 60 s ahead, so an entry lives at most 120 s after receipt. Pod-route events are reserved only after the tokens are taken, so at most 40 + 40 × 120 = 4,840 of them (7.4%) are live. Signed admission and tenant requests also reserve entries and are not bucketed; they keep Step 2's own limits on those routes.

**What this does and does not give.** No single principal can fill the pod server's cache: one at its limit holds at most 18.4%. Many principals together cannot fill it either: the node-wide bucket stops them first, with a 429 the client understands in place of a 401 that looks like a bad signature. What the node-wide bucket does not give is fairness beyond the per-principal limit: four principals at their own limit take the node's whole allowance, and others are refused 429 until tokens return. That is an [accepted limit](#accepted-limits). A member's client waits `Retry-After` and resends with a new signature (a new nonce), at most 5 times, then reports the refusal. 10 a second is above what the `stratum` client sends in normal use.

**The limits are constants of the gate,** with a test-only constructor that replaces them, as the replay cache's capacity already has. They are not node configuration.

### What a job sees

An application's request passes every Step 2 and Step 3a gate rule. The table is keyed by status and `error.code` as the proxy relays them. Internal decision names of the gate are not wire codes. The report application and the SDK react as follows; another application should do the same, and the proxy and gate refuse it anyway.

| Answer | Cause | What the job does |
|---|---|---|
| 503 `gate_unavailable` | backup or archive pause at the gate | Retry with a new request after 2, 4, 8, 16, 30, 30 … s, or after `Retry-After` if longer, and start no retry later than 60 s before `STRATUM_LEASE_DEADLINE`; then exit non-zero |
| 503 `busy`, `lease_starting`, `lease_expired`, `pod_unavailable`, `pod_auth_refused`; 502; 504; 429 `rate_limited` | proxy or gate pressure, a lease not yet started, an outage, the pod server's replay cache | Same as above. After 502 or 504 the outcome is unknown: the retry is the same conditional `PUT`, which either creates or finds the resource |
| 507 `insufficient_storage` | pod volume low (Step 2) or owner over quota (Step 3a) | Exit at once with the result `insufficient_storage`. The controller marks the job `failed` without further attempts; the next period tries again |
| 403 `lease_revoked`, `app_forbidden`, `outside_grant`; 401 relayed from the gate | withdrawn, suspended, misconfigured | Exit at once. The controller records the job as `cancelled` if its lease was revoked, else `failed` |
| 403 from the pod server (empty body) | the grant is missing or narrower than the manifest | Exit with the result `not_granted`; job `failed`. The owner sees it |
| 412 on the result `PUT` | the period's result exists | The idempotency path ([The report application](#the-report-application)) |
| 401 `unauthorized`, 408 `request_timeout`, 413 `payload_too_large`, 400, from the proxy itself | the job's own fault: a missing or wrong lease secret; a body not sent whole within 60 s, or 10 s without a byte; a body above `max_body_bytes`, or a result above 64 KiB; a request outside the grammar | Exit at once; job `failed`. None is retried: the same request would be refused again |

**The retry window outlasts the pod server's recovery.** `STRATUM_LEASE_DEADLINE` is the lease's deadline as a Unix time in seconds, from the controller's clock; the job measures against its own, and the 60 s margin absorbs skew between them. The proxy enforces the deadline itself. The 60 s is a cut-off for starting a retry, not a promise that an admitted request finishes. Manifest validation refuses `timeout_secs` below 240, so an attempt's retry window, from its start to the cut-off, is at least 180 s. A `pod_auth_refused` that arrives later in the attempt has less; the next attempt, 30 s or 120 s later, has a full window again. The 122 s a full pod server cache takes to recover therefore fits within one attempt's window, or across two.

### Containers and limits

- **The runner builds every create itself.** The controller sends: lease ID, owner, generation, installation, image ID, the limits, the lease secret and the job's fixed environment (`STRATUM_LEASE_SECRET`, `STRATUM_LEASE_DEADLINE`, `STRATUM_POD`, `STRATUM_INSTALLATION`, `STRATUM_PERIOD`, `STRATUM_PERIOD_START`, `STRATUM_PERIOD_END`), and the workspace mode and slot if any. The runner refuses any other environment name, an image ID not present on the tenant daemon, an image whose configuration declares a volume, a limit that is zero, negative or above its own configured ceiling, `tmp_bytes` at or above `memory_bytes`, a lease ID that is not 32 lower-case hex digits and a slot not in its list. It never relays a Docker API call.
- **The profile is fixed in the runner's code:** user `65532:65532`, overriding the image's own `User`; read-only root filesystem; every capability dropped; `no-new-privileges`; network mode `none`; no devices; not privileged; IPC private; PID namespace private; cgroup namespace private; logging off; restart policy none; the daemon's default seccomp profile (the runner refuses to start if the daemon's security options do not list `seccomp`; AppArmor is not claimed); a tmpfs at `/tmp` with `size=` the manifest's `tmp_bytes`, `noexec`, `nosuid`, `nodev`; the lease directory bind-mounted read-only at `/run/stratum`; the workspace slot bind-mounted at `/workspace`, read-only or read-write as the consent says, or nothing.
- **Mounts are made with `HostConfig.Mounts`, type `bind`, never `HostConfig.Binds`.** With `Binds` (the `-v` form) a rootless daemon creates a missing source directory itself; with `Mounts` a missing source is refused (host spike, X2). So a missing lease directory or slot is an error, never an empty directory made by the daemon.
- **`StorageOpt` is never set.** The tenant daemon accepts `--storage-opt size=` without error and does not apply it (host spike, X1; storage driver `overlayfs`, the containerd snapshotter). The root filesystem is read-only, so there is no writable layer to limit.
- **Limits and how each is enforced.** All four were applied in the container's cgroup and enforced in behaviour on the target host (host spike, X1).

| Limit | Docker setting | Enforced by | Measured on the target host |
|---|---|---|---|
| CPU | `NanoCpus` from `cpus` | `cpu.max` | 4 busy loops under 1.5 CPUs used 1.501 CPUs; `nr_throttled` 120 in 10 s |
| Memory | `Memory` from `memory_bytes`; `MemorySwap` equal to it | `memory.max`; `memory.swap.max` is then 0, which matters on a host with swap | 200 MiB allocated under 64 MiB: exit 137, `OOMKilled` |
| Processes | `PidsLimit` from `pids` | `pids.max` | Fork loop under 32: 31 children, then `EAGAIN`; `pids.events max` 1 |
| Scratch space | tmpfs `size=` | the tmpfs, and memory: tmpfs pages are charged to the container | The writer is OOM-killed at the memory limit, and the tmpfs pages stay charged, holding the container at its limit. Hence `tmp_bytes` must be below `memory_bytes` |
| Writable layer | none: the root filesystem is read-only | — | `--storage-opt size=` silently ignored; never used |
| Workspace | the slot's own filesystem | ext4, at the slot's usable size | `ENOSPC` at 99.7% of the usable size ([Workspace storage](#workspace-storage)) |
| Run time | the manifest's `timeout_secs` | the lease deadline: the runner's stop and the proxy's refusal | — |

- **Limits are verified on the cgroup before the window opens.** The runner reads each started container's `cpu.max`, `memory.max`, `memory.swap.max` and `pids.max` from `docker-<full container ID>.scope/` under a read-only bind mount of the tenant user manager's container slice of the cgroup tree, mounted into the runner at a fixed path. The full ID comes from the create response, so the files cannot belong to another container, whatever happens to PIDs. It compares them with what it asked for: `cpu.max` equal to `<cpus × 100000> 100000`, `memory.max` to `memory_bytes`, `memory.swap.max` to `0`, `pids.max` to `pids`. If any is missing or different it kills the container and the attempt fails with `limits_not_applied`. The runner also refuses to start if the tenant daemon does not report cgroup version 2 with the systemd driver. `/proc/<pid>/cgroup` is not a route: from the runner's namespaces it is unreachable or relative (host spike, X1). The API's stats endpoint gives no CPU quota, so it cannot replace reading `cpu.max`.
- **The unverified interval.** The cgroup exists only once the container has started, so the application runs for the time the runner takes to read four files before its limits are known. During that interval it has no network, and the proxy refuses its requests with 503 `lease_starting`, because the controller opens the signing window and records `started` only after the runner reports the limits verified. It can spend CPU and memory, under limits that are probably applied.
- **Default limits and ceilings.** The manifest names each limit; approval refuses a value above the node's ceiling, and so does launch, in case the ceiling was lowered since. Defaults if the manifest omits one: 1 CPU, 512 MiB, 128 processes, 64 MiB scratch, 600 s. Ceilings (configuration): 4 CPUs, 4 GiB, 512 processes, 1 GiB scratch, 3600 s. `timeout_secs` is at least 240. At most `runner.max_concurrent_jobs` (default 4) containers run at once; a job beyond that stays `pending`.

### Workspace storage

- **A workspace is one fixed-size disk image per slot.** Each slot is a file, preallocated (not sparse), in a directory with copy-on-write turned off, formatted ext4 with no blocks reserved for root, loop-mounted with `nodev`, `nosuid` and `noexec` by a mount unit root writes, ordered before the tenant daemon user's manager starts, with the filesystem's root owned by tenant-mapped 65532, mode 0700. The limit is the filesystem's size, enforced by ext4, and independent of the daemon. On the target host a write from a container with the job profile stopped with `ENOSPC` at 99.7% of the usable size, `noexec` held, and nothing tried from the container got past the size (host spike, X5).
- **Slots are made by root, never by the node.** Mounting a loop device needs host root: as the tenant daemon user, `mount -o loop`, `unshare -rm mount` and `udisksctl loop-setup` are all refused (host spike, X5). No Stratum process has root. So a small, fixed set of slots is created by root at installation with the host script, and more only when the administrator runs the same script again as root ([Host preparation](#host-preparation)). The node assigns slots; it never creates, resizes, mounts or unmounts one. The runner learns the slots from its configuration and reports them, with their measured usable size and markers, in `/v1/info`.
- **The configured size is the usable size, not the file size.** `limits.workspace_bytes_per_tenant` is the usable size each slot must show when empty. ext4's metadata and its own reservation, which `-m 0` does not remove, take part of the file: at 256 MiB the usable size was 88.1% of the file and writes stopped at 87.9% (host spike, X5). The overhead at a realistic size has not been measured ([Open questions](#open-questions)). So the host script does not compute the file size; it creates the image, formats it, mounts it, measures the usable size, and if it is short enlarges the file by the shortfall plus 1% and formats again, at most three times, then prints the file size and the usable size. Members are told the usable size, never the file size.
- **The runner checks the filesystem at every use.** At reservation, and before each mount, the runner checks that the slot path is a mount point (its device differs from its parent's), that `statfs` reports ext4, that its root is owned by tenant-mapped 65532, and that its total size equals the size recorded when it was first assigned. At reservation it also checks the slot is empty and its usable size is at least `limits.workspace_bytes_per_tenant`. A missing mount, another filesystem or a size that changed refuses the job's workspace and quarantines the slot; the runner never falls back to the directory beneath, which is on the host's unlimited filesystem.
- **Workspaces are not backed up,** as agent-runtime.md says, and are not in Step 3a's archive. The client says so the first time a member asks for a workspace, with the usable size.

### Catalogue, manifest, consent

- **The image is loaded by the administrator** into the tenant daemon from the host shell, as the tenant daemon user. Approval records the image ID the runner reports. The runner refuses to create a container from any image ID that is not approved and present. "The same image for two members" means the same image ID.
- **An image may not declare volumes.** Docker gives each `VOLUME` an anonymous writable volume on the daemon's data root, with no size limit, even under a read-only root filesystem. Approval reads the image's configuration through the runner and refuses an image with any `Volumes` entry (409 `image_has_volumes`); the runner refuses it again at create.

#### The manifest

- **Shape.** JSON, with unknown members refused: `name`, `version`, `image_id`, `profile` (`"job"` only), `containers` (one to eight entries of `{"path": str, "modes": ["Read"] | ["Read","Write"], "operations": [...]}`), `workspace` (`"none"`, `"read"` or `"write"`: the most the application may be given), `max_body_bytes`, and `limits` (`cpus`, `memory_bytes`, `pids`, `tmp_bytes`, `timeout_secs`).
- **Validation** refuses: a mode other than `Read` or `Write` (so no `Control` and no `Append`); a path that fails the path rule below; an operation not in `GET`, `HEAD`, `PUT`, `DELETE`; `PUT` or `DELETE` on a container without `Write`; two entries for one path; a limit that is zero, negative or above the ceiling; `memory_bytes` below 6 MiB or not a multiple of 4096; `tmp_bytes` at or above `memory_bytes`; `timeout_secs` below 240. This is R05's "reject … undeclared capability, `acl:Control` delegation".
- **The path rule.** A manifest path is relative and names a container: it has no leading `/`, exactly one terminal `/`, no empty inner segment, no `.` or `..` segment and no `%`; it is case-sensitive and never decoded. It is validated by prefixing `/pods/<owner>/` and applying the gate's path parser to the result. Its first segment may not be `profile`. It may not be an ACL.

#### The ACL test

One function in `stratum-node-core`, used by the gate, the signer, the proxy and manifest validation. A path is an ACL if it is the root ACL `/pods/<owner>.acl`, or if it does not end in `/` and its last segment ends in the four bytes `.acl`, compared byte for byte, case-sensitively. Tests include `.acl`, `a.acl`, `a.acl/`, `a.ACL`, `profile/card.acl`, `reports.acl` and the root ACL. `a.ACL` is not an ACL to this function; the pod server's own reading of it is not relied on, because an application key never holds `Control`.

#### The offered grant and the client's write

- **The offered grant.** For each container `C` the controller renders one authorisation: agent the application key's `did:nostr`, `acl:default <C>`, the manifest's modes. One `acl:default` rule is enough: it gives the key read and write on `C`'s listing, existing and new children and nested containers, and nothing outside `C`, not even `C`'s own ACL (pod spike, X7). An `acl:accessTo`-only rule would give no child. The client is given the rules as Turtle with their SHA-256.
- **The client previews.** For each `C` the client reads the ACL that governs `C` now: `C`'s own, or the nearest ancestor's with `acl:default`. It builds `C`'s new ACL from:
  - the owner's authorisation, with `acl:accessTo <C>`, `acl:default <C>` and Read, Write and Control (the pod server refuses an ACL that removes the writer's control: Step 3a, profile spike);
  - for an ACL `C` already has, every authorisation in it, unchanged;
  - for an inherited ACL, each of its authorisations with an `acl:default` target that covers `C` (`C` itself or a container above it, which is how the pod server matches `acl:default`), copied with the same agents and modes and with `acl:accessTo <C>` and `acl:default <C>`. That is exactly the access it gave `C` and its descendants by inheritance. An authorisation whose `acl:default` targets lie only beneath `C` is copied with those targets unchanged: `C`'s new ACL would otherwise cut it off from them, and widening it to `C` would give access it never had. An authorisation with only `acl:accessTo`, or with `acl:default` elsewhere, never reached `C` and is not copied. So materialisation preserves every principal's effective access and never widens it. If the governing ACL holds a statement the client does not evaluate (an `acl:agentGroup`, an `acl:origin`, an agent class other than `foaf:Agent`, an unknown predicate on an authorisation), the client refuses and names it;
  - the offered authorisation.

  It prints the diff, the owner, the application, its version, the image ID, and the statement that the operator has root on the host and can read workspaces, the tenant daemon's data and backups (D12). It asks.
- **The client writes conditionally.** It writes `C.acl` with `If-Match` and the ETag it read, or `If-None-Match: *` if `C` had no ACL of its own. The pod server honours both on an ACL `PUT` and answers 412 on a mismatch (pod spike, X9). On 412 it starts again from the read. A conditional write that is also malformed is answered 400, or 409 if it drops the owner's control, not 412 (pod spike), so the client sends only a well-formed ACL with the owner's control and treats 400 and 409 as faults, not lost races. `If-None-Match` protects the creation of `C.acl`, not the inherited ACL it was built from: immediately before writing, the client reads the governing ACL again and compares its ETag, and starts again if it changed. A change to the inherited ACL between that read and the write is not detected; the contract does not claim otherwise.
- **The client reads back.** It reads `C.acl` back and compares the parsed statements with what it wrote. An ACL change takes effect on the pod server's next request (pod spike, 5 of 5 cycles). Only if every container matches does it send consent. Before each grant write it checks the installation is still `pending_consent`; if it is not, or consent is refused, it removes what it wrote.
- **Withdrawal edits, it does not delete.** The client removes only the installation's authorisation from each `C.acl`, writes it with `If-Match`, and reads it back. It leaves the rest of `C.acl` as it is. An owner-signed ACL write by an `active` owner is not affected by the rule that refuses ACL paths to application keys.

### Schedule

- **A schedule is an interval.** `schedule_secs` is 0 (manual only) or between 300 and 604800. The anchor is the activation time rounded down to a multiple of the interval, in seconds since the Unix epoch. Period `n` covers `[anchor + n·i, anchor + (n+1)·i)` and its job becomes eligible when it ends.
- **Only the latest ended period runs.** When the scheduler finds several ended periods without a job, it creates the latest and passes over the others. So a controller that was down, or a member who was suspended, does not cause a burst. *As first written, the others were each recorded `skipped`. Step 4f:* they are counted in one `schedule.missed` audit record (`first_period`, `last_period`, the times those periods ended as `first` and `last`, `count` to 1,000 then `more`, and `reason`: `overlap` when a job of the installation was in progress as the first of them ended, `downtime` otherwise, a suspension included). No row is written for a period passed over, so its owner may still run it by hand.
- **One job at a time (Step 4f).** While a job of the installation is `pending` or `running`, the scheduler makes no job for it, however many periods end; when that job ends the rule above applies to what ended meanwhile. A run that outlasts its interval therefore runs back to back and skips periods; it does not build a queue. A job whose period has not ended within 300 s of the node's time (made under a clock since set back, or by a `run` for a period to come) does not count as the latest period with a job, so it cannot stall the schedule.
- **A manual run names its period.** `stratum app run <installation> --period <n>` creates the job for period `n` if none exists; it is how the crash tests get a fixed period. Manual runs use the same key, so they collide with scheduled ones by design. Step 4f: a run for a period that has no job is refused, 409 `conflict`, while another job of the installation is `pending` or `running`.
- **The controller owns the clock** (scope.md:121). Tests drive it.

### The report application

- **`stratum-report`** is built from this repository into an image, unpublished, using `stratum-node-sdk` as a path dependency. Its manifest grants `Read` on `reports-input/` and `Read`, `Write` on `reports/`, workspace `none`.
- **What it does.** It reads the listing of `reports-input/` through the proxy, and writes `reports/<installation>-<period>.json` with `If-None-Match: *`. The body names the installation, the period, the period's start and end, and the SHA-256 and length of the listing it read.
- **Idempotency.** On 412 it reads the existing resource. If its `installation` and `period` match, the result is `existing`, whatever the rest says (the input may have changed between attempts). If they do not, or it does not parse, the result is `conflict`. It reports `created`, `existing` or `conflict` with the resource's SHA-256 and length, then exits 0. It never overwrites a resource.
- **A test mode** controlled by a file in `reports-input/` makes it pause between its read and its write, so a withdrawal can land mid-flight. The pause is part of the image, approved like the rest.

### Restore

- **Leases do not survive a restore.** A restored store's `claimed` and `started` leases are expired at the first start after the restore, and their jobs return to `pending` or `failed` by the attempt count.
- **Application keys come back disabled.** Restore adds the reason `restore` to every key in the restored keystore, at a new key revision. A key is enabled again only by its owner's signed `resume` of the installation, which removes `restore` only, and only for an `active` member, in the generation the installation records, for an installation that is `active`. A `withdrawn` or `removed` installation cannot be resumed.
- **The store and the keystore are taken together.** Keys are created and destroyed only under the controller's writer lock. A backup does not begin until the key reconcile since the last controller start has finished. Under the writer lock it snapshots the store and asks the signer for the export and for its key list, compares the undestroyed keys, with installation, owner, generation and origin, against the store snapshot, and aborts with `keys_inconsistent` on any difference, before anything is published.
- **Two sets of recipients.** The keystore export is encrypted to the signer's recipients; the store, configuration and pod data to the backup recipients (Step 2). They may be the same. Restore takes an identity for each and refuses to start without both.
- **`verify-restore`** checks that the store's undestroyed keys, disabled ones included, and the restored keystore's keys are the same set, answers a signing challenge with the node key and with every application key (R10, D08), and prints every installation with its owner, state and key reasons, so the administrator can see what the backup held.
- **Grants come back with the pod data.** A restored pod holds the ACLs the backup held, including grants withdrawn since. This is Step 3a's accepted limit, extended; disabled keys are what stops them taking effect.

## Wire shapes

Conventions are those of Steps 1, 2 and 3a. Every administrator and tenant `POST` takes an `operation_id` bound to action, target, generation and body, as Step 3a defines. Internal sockets speak HTTP/1.1 with JSON bodies, like `gate.sock`; their idempotency is stated per route.

### Directory (`gate.sock`), changes

The answer gains `"app_keys":[{"pk":hex,"owner":hex}]`: enabled keys only, as defined above. Absent means empty. Every change to the list is a new revision.

### Proxy socket (`proxy.sock`, new, in the `proxy-run` volume)

| Route | Serves |
|---|---|
| `GET /internal/v1/leases?proxy=<boot>&epoch=<e>&after=<rev>&wait=<s>` | `{"epoch":hex,"rev":int,"lease_secs":300,"canonical_origin":str,"leases":[{"lease":hex,"state":"claimed"\|"started","secret_sha256":hex,"installation":str,"app_pk":hex,"owner":hex,"generation":int,"deadline":int,"max_body_bytes":int,"containers":[{"path":str,"modes":[str],"operations":[str]}]}]}`. Answers as `gate.sock` does |
| `POST /internal/v1/results` | Body: `{"lease":hex,"outcome":"created"\|"existing"\|"conflict"\|"insufficient_storage"\|"not_granted","resource":str\|null,"sha256":hex\|null,"length":int\|null}`. 200 `{"job":str,"state":str}`. Idempotent by lease and the SHA-256 of the canonical body: an identical resubmission returns the stored answer and changes nothing; a different body for a lease with a recorded result, or any result for a lease that is not current and has none, is 409 |

### Lease socket (`<lease bridge>/<lease>/pod.sock`)

Pod routes as above. `POST /_lease/v1/result` with the body above minus `lease`. New refusals: `lease_revoked` 403, `outside_grant` 403, `lease_starting` 503, `busy` 503, `pod_auth_refused` 503, `rate_limited` 429.

### Signer sockets

`signer-admin.sock`. Key state changes carry the key revision and are idempotent at the same revision.

| Route | Body | Answer |
|---|---|---|
| `POST /v1/keys` | `{"installation":str,"owner":hex,"generation":int,"origin":str}` | `{"pk":hex,"rev":1,"boot":hex}`; the key starts disabled |
| `POST /v1/keys/{pk}/enable`, `/disable`, `/destroy` | `{"rev":int}` | `{"pk":hex,"state":str,"rev":int,"boot":hex}` after the state is synced; 409 `stale_revision` with the current `rev` and `state` |
| `POST /v1/keys/{pk}/window` | `{"lease":hex,"until":int}` | `{"boot":hex}` |
| `DELETE /v1/keys/{pk}/window/{lease}` | — | `{"boot":hex}` |
| `GET /v1/keys` | — | `{"boot":hex,"keys":[{"pk":hex,"installation":str,"owner":hex,"generation":int,"origin":str,"state":str,"rev":int,"windows":int}],"damaged":[str]}` |
| `POST /v1/node/sign` | `{"purpose":"backup_manifest"\|"restore_proof"\|"archive_manifest","content":{...}}`; the content schema is fixed per purpose | the signed event |
| `POST /v1/challenge` | `{"pk":hex\|"node","challenge":hex}` | the restore-proof event signed by that key |
| `POST /v1/export` | `{}` | the `age` ciphertext of the whole keystore, to the signer's configured post-quantum recipients, and the recipients' public values; 409 `no_recipients` if none is configured |

`signer-app.sock`:

| Route | Body | Answer |
|---|---|---|
| `POST /v1/nip98` | `{"pk":hex,"lease":hex,"method":str,"url":str,"payload_sha256":hex}`, with `payload_sha256` present exactly when the request has a body | `{"authorization":"Nostr <base64>"}`, or 403 `key_disabled`, `no_window`, `outside_pod`, or 400 `payload_rule` |

### Runner socket (`<runner bridge>/runner.sock`)

| Route | Answer |
|---|---|
| `GET /v1/info` | `{"boot":hex,"node":did,"daemon":{"version":str,"cgroup_version":int,"cgroup_driver":str,"live_restore":bool,"security_options":[str]},"images":[str],"slots":[{"slot":str,"total_bytes":int,"usable_bytes":int\|null,"marker":{"owner":hex,"generation":int}\|null}]}`; `slots` is empty in 3b-2 |
| `POST /v1/containers` | body as under [Containers and limits](#containers-and-limits); `{"name":str,"id":str,"state":str,"limits_verified":bool}` |
| `POST /v1/containers/{lease}/stop` | `{"state":str,"exit_code":int\|null}` |
| `POST /v1/owners/{pk}/stop` | `{"remaining":[{"lease":hex,"state":str}]}` |
| `GET /v1/containers?owner=<pk>` | `{"containers":[{"lease":hex,"owner":hex,"generation":int,"installation":str,"state":str,"started_at":int\|null,"exit_code":int\|null,"slot":str\|null}]}` |
| `DELETE /v1/containers/{lease}` | `{}` |
| `POST /v1/slots/{slot}/reserve` | Body `{"owner":hex,"generation":int}`. Checks the filesystem and emptiness, writes the marker; idempotent for the same owner and generation. `{"slot":str,"total_bytes":int,"usable_bytes":int}` |
| `POST /v1/slots/{slot}/wipe` | `{"slot":str,"entries_removed":int}`; 409 `workspace_in_use` |

### Administrator routes (loopback API, signed)

| Route | Does | Answers |
|---|---|---|
| `POST /api/v1/applications` | Approves. Body: `manifest` | `{"application":str,"state":"approved","image_id":str}` |
| `GET /api/v1/applications` | Lists | each with state, manifest and installation count |
| `POST /api/v1/applications/{id}/withdraw`, `/approve`, `/disable` | Transitions | `{"state":str}` |
| `GET /api/v1/installations` | Lists every installation: owner, application, state, key reasons, job counts by state, grant state. No result bodies | — |
| `POST /api/v1/members/{pk}/wipe-workspace` | `wipe_pending` → `free`; with `{"slot":str,"quarantined":true}`, `quarantined` → `free` | `{"slot":str,"entries_removed":int}` |
| `POST /api/v1/members/{pk}/release-workspace` | `reserved`/`assigned` → `wipe_pending` → `free` for a member `removed` or `cancelled`; body `{"node":str,"operation_id":str}` and an optional `"reason":str` (1 to 200 characters, no control character and no invisible formatting character such as a zero-width character, byte order mark or bidirectional override, recorded in `workspace.released`). 409 `conflict` for a member not yet removed or cancelled, and when no slot is held; 404 for an unknown key; the wipe's own refusals follow | `{"slot":str,"entries_removed":int}` |
| `GET /api/v1/members/{pk}` | gains `authorisation`, `keys`, `work`, `workspace` (slot state and usable size, never contents) | — |

### Tenant routes (through the gate, signed by the member)

The gate forwards to `tenant.sock` exactly `/api/v1/catalogue` (`GET`), `/api/v1/installations` (`GET`, `POST`) and paths of the form `/api/v1/installations/<id>` or `/api/v1/installations/<id>/<action>` (`GET`, `POST`), where `<id>` and `<action>` are single non-empty segments of lower-case letters, digits and `-`; never a lexical prefix, never a query. Before forwarding it refuses an application key (403 `app_forbidden`) and a requester that is not an `active` member (403 `suspended` for a suspended one, 403 otherwise), with the 64 KiB body limit of admission routes. The controller verifies the signature itself and refuses any key that is not the installation's owner, the administrator's included.

| Route | Does | Answers |
|---|---|---|
| `GET /api/v1/catalogue` | Approved applications and their manifests | — |
| `POST /api/v1/installations` | Body: `application`, `schedule_secs`, `workspace` (no more than the manifest allows; absent means `none`) | `{"installation":str,"app_did":did,"grant":{"turtle":str,"sha256":hex},"state":"pending_consent"}` |
| `POST /api/v1/installations/{id}/consent` | Body: `grant_sha256` (must equal the offered one), `read_back: true` | `{"state":"active","workspace":{"slot":str,"usable_bytes":int}\|null}` |
| `POST /api/v1/installations/{id}/run` | Body: `period` | `{"job":str,"state":str}` |
| `POST /api/v1/installations/{id}/withdraw` | | `{"state":"withdrawn","authorisation":"enforcing","cleanup_pending":[str]}` |
| `POST /api/v1/installations/{id}/cleanup` | Body: `containers` (those now cleaned), `read_back: true` | `{"grant":"cleanup_reported"\|"withdrawn","cleanup_pending":[str]}` |
| `POST /api/v1/installations/{id}/resume` | Removes the `restore` reason only, under the rule in [Restore](#restore) | `{"keys":str}` |
| `GET /api/v1/installations`, `GET /api/v1/installations/{id}`, `GET /api/v1/installations/{id}/jobs` | The owner's own; enforcement parts and grant state as above | — |

**New error codes:** `app_forbidden` 403, `lease_revoked` 403, `outside_grant` 403, `key_disabled` 403, `no_window` 403 (signer; mapped to 503 `lease_starting` by the proxy), `outside_pod` 403, `payload_rule` 400, `busy` 503, `lease_starting` 503, `lease_expired` 503, `pod_auth_refused` 503, `runner_unavailable` 503, `signer_unavailable` 503, `rate_limited` 429 (gate and proxy), `stale_revision` 409 (signer), `no_recipients` 409 (signer), `application_unavailable` 409, `image_has_volumes` 409, `image_absent` 409, `workspace_present` 409, `workspace_unavailable` 409, `workspace_in_use` 409, `container_identity_conflict` 409 (runner), `create_expired` 409 (runner), `daemon_unavailable` 503 (runner), `daemon_error` 502 (runner), `keys_inconsistent` (backup outcome), `limits_not_applied` (job outcome), `limit_above_ceiling` (job outcome).

### Configuration added

`runner.max_concurrent_jobs` (default 4), `limits.job_max_cpus` (4), `limits.job_max_memory_bytes` (4 GiB), `limits.job_max_pids` (512), `limits.job_max_tmp_bytes` (1 GiB), `limits.job_max_timeout_secs` (3600), `limits.workspace_bytes_per_tenant` (the usable size each slot must show when empty; default 10 GiB; 3b-3). Each changes the public configuration hash, as in Step 2. The number of slots is not node configuration: it is what root made, as the runner reports it. Host paths are not configuration of the node: the bridge directories, the workspace root and the cgroup slice are mounted by the Compose files. The gate's rate limits are constants ([Rate limits at the gate](#rate-limits-at-the-gate)). The signer's export recipients are the signer's own configuration.

### Store

Schema version 4 (Step 3a is 3). New tables: `application`, `installation`, `grant_record` (with a row per granted container), `app_key` (with its reason set, key revision and confirmed state), `job`, `lease`, `workspace_slot`. Each step of the migration writes its literal version, existing audit records are kept byte for byte, and one `store.migrated` entry is appended, as Step 3a requires. A Step 3a binary refuses a version 4 database without changing it.

## Gate decisions, changes to Step 3a's list

- Step 1, the allow-list: also the tenant routes, exactly as listed under [Tenant routes](#tenant-routes-through-the-gate-signed-by-the-member), forwarded to `tenant.sock` with the 64 KiB limit; an application key, or a requester who is not an `active` member, is 403 before forwarding.
- Step 6: an author that is a listed application key is admitted only on the proxy listener, only on a pod route, only on its owner's pod, and only on a path that is not an ACL; otherwise 403 `app_forbidden`. A member key on the proxy listener is 403 `app_forbidden`. A key listed both as a member and as an application key is refused in both roles. An application key's owner must be `active`; that is already a condition of being listed.
- On pod routes, when the head arrives: 429 `rate_limited` if a bucket that applies is already empty, taking no token. At Step 9, under the permit lock, immediately before the replay reservation: take the tokens, or 429 `rate_limited` with `Retry-After`, nothing reserved or forwarded.
- Step 9, after the body, under the permit lock: an application author must still be listed.
- Only mutating requests (`PUT`, `DELETE`) take a write permit and meet write pauses. Every signed pod request, a read included, spends an event in the gate's replay cache and the pod server's, a token in each bucket that applies to it, and a share of its listener's body budget.

## Expectations

Each expectation names the part that accepts it. An expectation split between parts is split into named subchecks, and each part owns its own.

| ID | Part | Expectation | Check |
|---|---|---|---|
| E3b.1 | 3b-1 | The signer runs as its own process with no network and serves exactly the routes listed on each of its two sockets; each route is 404 on the other socket and any unknown route is 404 on both. It signs as an application key only within the stated checks, builds the event itself, and refuses a request that breaks the body rule. | Signer tests: a route inventory of both sockets; a refusal table for a disabled key, no window, a window for another lease, a window ended, another owner's pod, an ACL path, `../` and `%2e` in the path, another origin, a fifth method, a malformed payload hash, a `payload_sha256` on `GET`, `HEAD` and `DELETE`, none on `PUT`; each refused and nothing signed. A test that the event has kind 27235, exactly the `u` and `method` tags, `payload` if and only if a body is present, and one `nonce` tag of 32 lower-case hex, with `created_at` from the signer's clock. Two signings of an identical request in one second give different event IDs. E3b.33's network and mount evidence for the signer. |
| E3b.1a | 3b-1 | Purpose separation holds for three node purposes. | Tests that an archive manifest fails the backup and restore-proof verifiers and each of those fails the archive verifier; `/v1/node/sign` refuses content outside the purpose's schema. |
| E3b.2 | 3b-1 | Disable is written and synced before the signer answers; a signer killed after answering still has the key disabled on restart. Key changes are ordered by revision: a stale enable after a newer disable is refused 409 and changes nothing. Windows do not survive a signer restart, and the controller reopens current leases' windows on seeing a new boot identifier. A key record is never half-written: after a kill at each write the key and its state agree, or the key is listed as damaged and not used. | Kill-point test at each write; a delayed-enable test; restart test with a direct-signing lease: signing refused until reopened, then accepted. |
| E3b.2a | 3b-1 | Each signer socket bounds connections, request size and read time, and administration is not delayed by signing load. | Signer test: with `signer-app.sock` saturated by valid requests, a disable and a window close on `signer-admin.sock` each answer within 1 s. |
| E3b.3 | 3b-1 | `keymove` moves a version 1 keystore into `keys` as version 2; a second run changes nothing; with both copies present and identical it removes the source, and with them different it fails and removes neither; leftover temporary secrets are removed from `state`. The controller refuses to start while any key file or temporary secret is in `state`. A keystore of an unknown version is refused. | Tests on a fixture keystore, killed at each step, and with a planted `.node-key.tmp-` file. |
| E3b.4 | 3b-1 | Custody: only the signer mounts `keys`; no route on either socket returns private key material; export is encrypted only to the signer's configured post-quantum recipients and takes none from the caller; a backup contains the keystore only as that export. A backup does not start before the key reconcile has run, and aborts with `keys_inconsistent` if the signer's keys and the store disagree. `verify-restore` answers a challenge with the node key and every application key and prints every key's installation. After a restore every key carries the reason `restore` and is not listed in `app_keys`. | Compose test of mounts and process identity; the route inventory of E3b.1; an export request carrying a `recipients` member is refused; backup and restore tests with two application keys made by the 3b-1 test fixture; a crash after key creation and before its record, then a backup; the E1.12 secret search over the controller's memory and logs, extended to the signer's files. |
| E3b.4a | 3b-2 | After a restore only the owner's `resume` re-enables a key, and only for an `active` member and installation in the recorded generation; a `withdrawn` or `removed` installation cannot be resumed. | End-to-end restore with two installations, one withdrawn after the backup. |
| E3b.5 | 3b-2 | Approval refuses each manifest in the validation list (each path-rule case, each mode, operation and limit case, `memory_bytes` below 6 MiB or not a multiple of 4096, `tmp_bytes` at or above `memory_bytes`, `timeout_secs` below 240), an image ID the runner does not report, and an image that declares a volume; it accepts a valid one. Withdraw, approve again and disable behave as the table says; disable revokes leases and adds the reason `application`. | Controller tests with a refusal table; end-to-end disable with a job running. |
| E3b.6 | 3b-2 | Only the member can create, consent to, run, withdraw, clean up or resume an installation. The administrator's key is refused on another member's installation, and no administrator route does any of these. A suspended member's tenant routes are 403 `suspended`. The gate forwards only the listed tenant paths and methods. | Controller tests with the administrator's key, another member's key, an application key and a suspended member; route inventory test listing every administrator route; gate tests for `/api/v1/installationsX`, a query, an extra segment and an unlisted method. |
| E3b.7 | 3b-2 | `stratum app install` shows the diff, the owner, application, version, image ID and the D12 statement; writes each container's ACL with the owner's control, existing rules kept, inherited `acl:default` rules materialised and `acl:accessTo`-only ones not copied; never gives the application `Control`; refuses a governing ACL it cannot evaluate; rereads the governing ACL before a write; reads back; and sends consent only if every read-back matches. A mismatch sends nothing and says which container. | Client tests with a stub pod, including an ancestor rule with only `acl:accessTo`, one with `acl:agentGroup`, and an ETag change between the reread and the write; end-to-end against the real pod server with a pre-existing `acl:default` grant to another member on the pod root, which must keep exactly its access, and an assertion that no written authorisation names the application key with `Control`. |
| E3b.8a | 3b-1 | Through the real gate's proxy listener and pod server, with a direct-signing harness holding an application key: the key reads and writes its granted containers; cannot write a container granted `Read` only; is refused 403 by the pod server outside its grant, at the pod root, and on any ACL; is refused 403 `app_forbidden` by the gate on any ACL path and on another member's pod even where that member's ACL names the key. The fixture has no other grant to the key and no public ACL; the listing of a granted container names only its children. No grant to `profile/` is offered; the public card is not asserted unreadable. | End-to-end with the harness. |
| E3b.8b | 3b-2 | The same outcomes through the proxy, from a job container. | End-to-end with the report application and a probe image. |
| E3b.9 | 3b-1 | The gate admits an application key only as stated, on the proxy listener only, and re-checks it after the body; refuses a member key on the proxy listener; refuses a key listed in both roles in both roles; and holds the proxy listener to 16 connections and 128 MiB within its global limits. A gate that does not know `app_keys` refuses an otherwise valid application request 403 `not_member` and keeps serving members. | Gate tests for each branch, before and after the body; a listener load test; a compatibility test with the Step 3a gate as built. |
| E3b.10 | 3b-2 | The proxy refuses, without asking the signer: a missing or wrong secret, a secret from another lease's socket, a revoked lease, a lease not yet started, a path outside the grant or an ACL, an undeclared method, a body on `GET`, `HEAD` or `DELETE`, an oversize body, and a body slower than 60 s; and dispatches `POST /_lease/v1/result` separately. It forwards only the stated fields with generated `Content-Length`, signs after the body, sends once, and relays only the stated response fields. It relays the pod server's 401 as 503 `pod_auth_refused` and changes nothing about the key or job. | Proxy tests with a scripted signer and gate recording what they received, including both forms of 401. |
| E3b.11 | 3b-2 | The proxy's budget, per-lease and total concurrency limits hold; beyond them it answers 503 `busy` before reading a body; a reservation lasts until the gate's exchange ends. A member's write succeeds during an application flood. | Proxy load test; end-to-end with a member writing during an application flood held at the proxy's limits. |
| E3b.11a | 3b-1 | The gate's buckets hold: no principal is forwarded more than 20 + 10·T signed pod requests in any T seconds, application keys together no more than 20 + 20·T, the node no more than 40 + 40·T, counted at forwarding; the excess is 429 with `Retry-After`, reserves no replay entry and is not forwarded. With the limits in place the pod server's replay cache never fills; with them removed, the same load fills it. The `stratum` client waits `Retry-After` and resends with a new nonce, at most 5 times. | Gate test with a controlled clock. End-to-end through a test-only launcher that passes `SOLID_POD_NIP98_REPLAY_MAX_SIZE=1000` to the pod server, with the gate's limits scaled to one tenth (1 a second per principal, burst 2; 2 for application keys, burst 2; 4 for the node, burst 4: at most 4 + 4 × 182 = 732 entries), six principals sending flat out for 200 s: no 401 from the pod server, and each principal refused 429. Negative control in the same run: the limits removed, the same load, and the pod server's 401 appears. Client test with a scripted gate answering 429. |
| E3b.11b | 3b-2 | The proxy refuses beyond 10 a second per application key and 20 for all, before reading a body or asking the signer; a job flat out completes through the SDK's retries, whether the 429 came from the proxy or the gate. | Proxy test with a controlled clock; end-to-end with two jobs flat out. |
| E3b.12 | 3b-2 | The proxy's view is a lease: with the controller stopped, job requests continue until the view's lease runs out, then 503 `lease_expired`. The lease runs from the sending of the poll, and a late answer renews nothing. A newer proxy boot identifier replaces the older one, which is refused from then on; no lease counts as enforced by a poll until 310 s after the last answer to the replaced proxy, and a controller restart does not shorten that interval. | Proxy and controller tests with a controlled clock and a delayed answer. |
| E3b.13 | 3b-2 | The runner creates exactly the fixed profile. For a started container, the daemon's inspect output, normalised and compared with a versioned expected profile, matches for: user, `ReadonlyRootfs`, `CapDrop` and `CapAdd`, security options, `Privileged` false, no devices, `NetworkMode` `none`, PID, IPC and cgroup namespace modes, `Mounts` (only the lease directory read-only and, in 3b-3, the slot), `Binds` empty, `StorageOpt` empty, tmpfs, `Memory`, `MemorySwap`, `PidsLimit`, `NanoCpus`, log driver `none`, restart policy. The runtime's own mounts (`/proc`, `/dev`, `/sys`, generated files) are listed separately; any unexpected writable or host-sourced mount fails. A name reused with other labels or profile is `container_identity_conflict`. | Runner test against a fake backend; the same comparison against the real tenant daemon in the 3b-2 trial. |
| E3b.14 | 3b-2 | The runner refuses: an image ID that is not present, an image declaring a volume, an extra environment name, a zero, negative or over-ceiling limit, `tmp_bytes` at or above `memory_bytes`, a malformed lease ID, a slot not in its list, and a create received after its `not_after`. It refuses to start if the daemon reports `live_restore` on, cgroup version other than 2, a driver other than systemd, or no `seccomp`. It acts only on containers with its node's label. | Runner tests; a test with two runners for two node DIDs on one fake daemon. |
| E3b.15 | 3b-2 | Each limit is verified before the window opens: in a started container `cpu.max`, `memory.max`, `memory.swap.max` and `pids.max`, read by full container ID through the read-only cgroup mount, equal what was asked. A container whose limits are not applied is killed and its attempt fails `limits_not_applied`. On the target host each limit is attributed: memory past the limit gives `oom_kill` in `memory.events`; a fork loop stops at the limit with `pids.events max` raised; a busy loop raises `nr_throttled` in `cpu.stat`; filling `/tmp` stops with no space at the tmpfs size while `memory.current` is below the memory limit. Each with a positive control in the same run that stays under the limit. | Runner test with a backend that ignores limits; 3b-2 host trial with the probe image. |
| E3b.16 | 3b-2 | From inside a job container: no network interface but loopback; no Docker socket anywhere; no mount but those listed; the other member's lease directory, the node's state, keys, control and pod data are absent. | 3b-2 host trial with a probe image run for A while B's job runs, its `/proc/self/mountinfo` compared with E3b.13's normalised profile. |
| E3b.17 | 3b-2 | A and B run the same image ID at once with distinct inputs, and each result lands in its own pod and nowhere else. | End-to-end; 3b-2 host trial. |
| E3b.18 | 3b-2 | A crash at each point leaves exactly one durable result resource for the period, with the right installation and period and a listing hash matching the input, and exactly one `job.succeeded` audit record; no retry overwrites a resource. Crash points: controller killed after the lease claim; after the proxy holds the lease; after the runner's create; after start and before `started` is recorded; after the window opens; after the result `PUT` and before the result is reported; after the report reaches the controller and before it commits; runner killed with a container running; tenant daemon restarted; proxy restarted (the container reconnects on the same path); signer restarted. The check says "one durable result", not "run once". | Kill-point tests, one per point, with the real pod server and a fake runner backend; the daemon and proxy restarts in the 3b-2 host trial. |
| E3b.19 | 3b-2 | A job gets at most 3 attempts; the next is eligible 30 s and then 120 s after the previous lease ended and not before its container is stopped and its window closed; expiry moves the job to `pending` or `failed` in the same transaction; a start recorded only by the runner counts; a 507 fails the job without another attempt; every retryable answer in the job table, `pod_auth_refused` included, is retried by the job within the lease with the stated backoff and cut-off. Late callbacks for a lease that is not current change nothing. | Controller tests with a controlled clock, including a start acknowledgement and an exit after revocation; report application tests against a scripted proxy. |
| E3b.20 | 3b-2 | Periods are as defined. Several ended periods produce one job for the latest and `skipped` for the rest (Step 4f: one `schedule.missed` record for the rest and no `skipped` row; and no job at all while one of the installation is in progress: [Step 4f](step-4f.md), SJ40). A manual run for a period that has a job returns that job. | Scheduler tests with a controlled clock. |
| E3b.21 | 3b-2 | Withdrawal while B's job is paused between its read and its write: B's write is refused 403 `lease_revoked` at the proxy and never reaches the gate; B's container is stopped; B's job is `cancelled`; A's concurrent job finishes and writes its result. Separately, timing: a probe sending a `HEAD` every 250 ms on B's lease socket (4 a second, under the 10 a second limit), with A's requests succeeding throughout, is first refused under 2 s after the controller's commit on the target host. | End-to-end for the outcome; timed host run with the probe for the bound. The paused job is not used for timing, because its first refusal comes when its pause ends. A refusal of a request sent before the commit, or a 429, does not count. |
| E3b.22 | 3b-2 | Withdrawal is `enforced` only when the four conditions hold. With the signer stopped it stays `enforcing` with `keys: "disabling"` and is reported so; requests are still refused at the proxy and gate. With the runner stopped it stays `work: "stopping"`. A poll after a restart counts only in the new epoch. In one run, one disabled key is refused by the proxy, by the gate when signed directly by the harness, and by the signer. Enforcement work for a resumed suspension does nothing. | Controller tests with scripted gate, proxy, signer and runner and a controlled clock; the three-place refusal in one end-to-end run. |
| E3b.23 | 3b-2 | A create racing a withdrawal or suspension never leaves a container running while `work` says `stopped`: either it is never created or it is stopped before `stopped` is reported. A create whose call timed out keeps `work` at `stopping` until its `not_after` has passed and a later list is empty. After a controller start, `stopped` is not reported before a list that began 30 s after the start. | Controller tests with a runner that delays creates at each point and one that times out; restart test with a create queued at the runner. |
| E3b.24 | 3b-2 | The ACL cleanup is shown as pending, per container, until the client reports it, across a controller restart and a client restart; `stratum app cleanup` finishes an interrupted withdrawal; the cleaned ACL keeps every other authorisation. While the owner is suspended cleanup is refused and resumes after resume. | Client tests with an interruption between containers; a controller restart between the withdrawal and the cleanup; end-to-end read-back. |
| E3b.25 | 3b-2 | Suspending B while B's job runs: B's application requests are refused at the gate as soon as it holds the revision, before the signer acts; B's keys are disabled; B's containers are stopped; `enforced` waits for all of Step 3a's condition and these. A's work is unaffected. On the target host the time from commit to `work: "stopped"` is measured and recorded. | End-to-end; 3b-2 host trial. |
| E3b.26 | 3b-2 | Resume enables the keys disabled only by that suspension. An installation withdrawn during the suspension stays withdrawn; an application disabled during it keeps its keys disabled; cancelled jobs stay cancelled; periods that ended during it are `skipped` (Step 4f: passed over and counted in one `schedule.missed` record, with no row each). A delayed enable from the resume does not undo a later suspension. | Controller tests for each combination, with the signer's answers delayed. |
| E3b.27 | 3b-2 | Removal destroys the member's keys and marks their installations `removed`. A key re-admitted under the next generation has no installations, and requests signed by the old application keys are refused at the gate and by the signer. A lease, job or key of the earlier generation is refused at every check. | End-to-end across suspend, remove, purge, rejoin. |
| E3b.28 | 3b-3 | A member's slot is reserved at consent for an installation that asks for a workspace, and assigned once the runner has checked it empty and written the marker; mounted only into that member's containers, read-only unless the consent says write; kept through suspension and removal. Two owners consenting at once never get the same slot. Writing past the usable size fails inside the container with `ENOSPC` within 1% of the usable size the runner reported, while the other member's slot and the host are unaffected. A slot whose mount is missing, whose filesystem is not ext4, or whose size changed is quarantined and mounted into nobody's container. With no slot free, consent is 409 `workspace_unavailable`. After a restore whose store disagrees with a slot's marker (a slot `free` in the store that holds data, or assigned to another owner), the slot is `quarantined`. | Controller and runner tests, including concurrent consents, a crash between reservation and marker, both restore cases and an unmounted slot; 3b-3 host trial with the filler image. |
| E3b.28a | 3b-2 | An image whose configuration declares a volume is refused at approval and again at create. In 3b-2 an installation asking for a workspace is refused 409 `workspace_unavailable`. | Runner test with such an image; controller test with a runner that reports no slots. |
| E3b.29 | 3b-3 | `wipe-workspace` is refused unless the slot is `wipe_pending`, or `quarantined` with the explicit option; is refused 409 `workspace_in_use` while any container of the owner, or any container mounting the slot, exists in any state; runs as container user 65532 in a one-off container with only that slot mounted; repairs permissions on entries it owns before descending; empties the slot by descriptor, never following a link or crossing a mount; and can be run again after a crash. Re-admission is 409 `workspace_present`, at issue and at redemption, while a slot of an earlier generation is `reserved`, `assigned`, `wipe_pending` or `quarantined`, or a wipe of it began and did not finish. | Runner tests with a symbolic link, a nested mount and a directory made unreadable by its owner planted in the slot; a wipe attempted with an exited container still present; kill-point test; end-to-end. |
| E3b.29a | after 4b | On a node whose runner is configured with per-slot member directories outside the slot (credentials, cache, member skills), an authorised wipe of a slot also empties that slot's directory under each, in the same one-off container, by the same walk and under the same rules (user 65532, by descriptor, never following a link or crossing a mount, stopping at and naming the first entry it cannot remove); the directory itself stays, mode 0700. The slot's marker is deleted only when the slot and every such directory are reported emptied; a blocked directory is 409 `workspace_wipe_incomplete`, a report that does not speak of each is 500 `wipe_failed`, and the slot is not handed on. A reserve of an unmarked slot is refused `not_empty` while any of them holds an entry. The wipe container mounts the slot, its report file and that slot's own directories, and no other slot's; with none configured its create body and report are those of E3b.29, byte for byte. | Runner tests on temporary directories with a link pointing outside, a nested tree, a directory made unreadable, a simulated nested mount, a missing directory and another user's; golden create bodies with and without the directories; a hand-over test in which a slot is refused, wiped, and reserved for another member. Host: at `0.1.0-alpha.20` a wipe emptied the slot and its credential, cache and member-skills directories (3, 12, 10 and 5 entries to none) and kept the credential, cache and member-skills directories at mode 700, and the slot was then reassigned ([record](../evidence/step-4f/alpha20-host-run.md#alpha20-acceptance)); the refusals (`workspace_wipe_incomplete`, `not_empty`) were not run. |
| E3b.30 | 3b-1 (key transitions), 3b-2 (the rest) | Every transition in [Lifecycles](#lifecycles) is audited with actor, target, generation and operation, and a transition whose guard fails writes no record. No audit record, log line or error contains a lease secret, key material or a report body. | Store tests per transition; a secret search over the audit, the logs of every service and the error bodies across each part's end-to-end run. |
| E3b.31 | 3b-1 | A Step 3a state database, a Step 2 and a Step 1 one upgrade in place to the same version 4 schema a fresh database has, with Step 3a's guarantees (rollback on failure, second open changes nothing, chain verifies from a checkpoint before the migration). A Step 3a binary refuses version 4 and leaves it unchanged. All version 4 tables are created in 3b-1. | Migration tests on committed fixtures. |
| E3b.32 | 3b-2 (job limits and `runner.max_concurrent_jobs`), 3b-3 (`workspace_bytes_per_tenant`) | The new configuration fields have the stated defaults and ceilings, refuse values above a ceiling, and change the public configuration hash. | Configuration tests, run in the part that adds each field. |
| E3b.33 | 3b-1 (signer, `keymove`, gate network), 3b-2 (proxy, runner, jobs) | Networks and mounts are as tabled: the signer, the runner and every job container have no network; the proxy is on `proxy-gate` only; no service but the signer mounts `keys`; no service but the controller mounts `signer-admin` or the runner bridge; none but the proxy mounts `signer-app` or the lease bridge; the proxy does not mount `run`. | A test that reads both Compose files and asserts the table; `docker inspect` in each part's host trial. |
| E3b.34 | 3b-2 | `stratum-runner` reaches Docker only through `RuntimeBackend`, with one Docker implementation on bollard and one fake for tests. The workspace builds at its declared `rust-version` with bollard included, and `cargo deny` and `cargo audit` pass over the new tree. | Build at the declared toolchain in CI; the existing supply-chain checks. If bollard 0.22.0 does not build at 1.89 the build lead chooses between an earlier bollard and raising the runner's own `rust-version`, and logs it. |
| E3b.35 | 3b-2 | The published crates are released as `0.1.0-alpha.4` with the new wire types (manifest, installation, job, directory `app_keys`, the ACL test) in `stratum-node-core` and the new commands in `stratum-node-cli`, documented as Step 1 requires. `stratum-node-sdk`, `stratum-runner`, `stratum-pod-proxy` and `stratum-report` stay `publish = false`. | The Step 1 release checks; `cargo metadata` shows the four unpublished. |
| E3b.35a | 3b-1 (signer), 3b-2 (proxy, runner) | `/readyz` reports whether the signer, the proxy and the runner are reachable, with the signer's and runner's boot identifiers, the tenant daemon's cgroup version and `live_restore`, and the count of `pod_auth_refused`; the node is `degraded` if any is unreachable. The gate's pod traffic for members does not depend on any of them. | Readiness tests with each stopped in turn. |
| E3b.36 | 3b-2 | The installer's `check` on the target host records, before any change: the cgroup version, the controllers delegated to the tenant daemon user, the systemd version, the tenant daemon's `docker info` (version, driver, `live-restore`, security options), whether its user unit is enabled, whether lingering is on, the subordinate ranges of both daemon users and that they do not overlap, and the bridge directories' ACLs. It changes nothing. | The output in `docs/evidence/step-3/`, with host names, users, UIDs and paths replaced by placeholders. |
| E3b.36a | 3b-3 | The installer's slot creation records, for each slot, the file size, the usable size and the overhead at the configured size, and refuses to finish if any slot is below `limits.workspace_bytes_per_tenant` after three attempts. | The output in `docs/evidence/step-3/`, as above. |
| E3b.37 | 3b-2 | On the target host, as a second node project and a second tenant project beside the operator's node: two tenants; one application approved by image ID; both install it, consent and run it concurrently; E3b.13, E3b.15 and E3b.16 pass against the real tenant daemon; a crash after the result write recovers to one result; B withdraws mid-flight and A finishes; B is suspended with a job running and `enforced` is reached; B is resumed and runs again. Before and after, the operator's containers, their start times, volumes, networks and ports are unchanged, and the operator's gate answers as before. The trial's containers, volumes, networks and bridge subdirectories are removed afterwards and the removal is listed. | 3b-2 host trial, evidence in `docs/evidence/step-3/`. |
| E3b.37a | 3b-3 | On the target host, in the same arrangement: two tenants each with a slot; E3b.28 and E3b.29 pass against the real tenant daemon, including a fill to `ENOSPC`, a restore that quarantines a slot, and a wipe after purge; E3b.13 and E3b.16 pass with the slot mounted. The operator's node is unchanged before and after. The trial's slots are emptied by `wipe-workspace` and listed; the images themselves are left or removed by the host script, as the owner decides. | 3b-3 host trial, evidence in `docs/evidence/step-3/`. |
| E3b.38 | 3b-3 (alpha.21) | `release-workspace` is the administrator's alone and applies to a member `removed` or `cancelled`, before or after `purge_not_before`; an `active`, `provisioned` or `suspended` member is 409 `conflict` and nothing is written. It moves the member's `reserved` or `assigned` slot of the current generation to `wipe_pending` in one transaction with one `workspace.released` record (slot, owner, generation, prior state, the member's state, `purge_not_before`, operation and event ID, and the reason if one was given), and the existing wipe then runs in the same request, with its in-use refusal. A second release writes nothing. An operation ID that finished a different request is refused 409 before anything moves. A `reserved` slot whose marker was never written is wiped like any other, because the runner accepts an absent marker; only a marker naming someone else is `workspace_mismatch`, which quarantines the slot as any wipe does, and the operator recovers it with `workspace reinstate` or `member wipe-workspace --slot <slot> --quarantined`. A `quarantined` slot is left alone. The member's row, its pod data and `purge_not_before` are unchanged, and a later purge moves no slot, including one the freed slot has since gone to. Re-admission is still refused while pod data is present (`pod_data_present`), and refused `workspace_present` until the wipe has finished. A crash between the release and the wipe leaves `wipe_pending`, which the same request again or `wipe-workspace <did>` finishes. | Store, controller, client and end-to-end tests, as listed in the alpha.21 build record. |
| E3b.38a | 3b-3 (alpha.21) | On the target host: remove a member who used a slot, release before the grace ends, and attach a new member to that slot. The slot goes free with entries removed above zero, its per-slot directories are emptied, the audit has `workspace.released`, `workspace.wipe.begun` and `workspace.wipe.done`, the public configuration hash is unchanged, and the released member's pod is intact and is purged normally later. A suspended member is refused. | Host trial, evidence in `docs/evidence/step-3/`. |

## Deployment

**Node project** (`deploy/compose.yml`) gains:

- `signer`: the node image, `stratum-signer` binary, no network, hardened as every service; volumes `keys`, `signer-admin`, `signer-app`. (3b-1)
- `signer-recipients` and `keymove`: profile-gated one-offs, no network; `signer-recipients` mounts `keys`, `keymove` mounts `state` and `keys`. (3b-1)
- The `node` service gains `signer-admin` (ro) (3b-1), `proxy-run` (rw) and a bind mount of the runner bridge (ro) (3b-2). The `restore` service gains `keys`. (3b-1)
- The `gate` service joins `proxy-gate` and gains its second listener. (3b-1)
- `proxy`: a new `stratum-pod-proxy` image; network `proxy-gate`; volumes `signer-app` (ro) and `proxy-run` (ro); a bind mount of the lease bridge (rw). (3b-2)
- One new internal network, `proxy-gate`. No new published port.

**Tenant project** (`deploy/tenant-compose.yml`, new, 3b-2), started on the tenant daemon as the tenant daemon user:

- `runner`: the `stratum-runner` image, as container UID 0, which is the tenant daemon user on the host and the only identity the daemon's socket admits (container UID 65532 is refused: host spike, X3); restart policy `unless-stopped`; every capability dropped, `no-new-privileges`, read-only root, network `none`; mounts the daemon's socket, the runner bridge (rw), the workspace root (rw, 3b-3) and the tenant user manager's container slice of the cgroup tree (ro). Its configuration names the node DID, the lease bridge as the daemon sees it, the workspace root and its slots, and its ceilings.

Both projects take a project name and their bridge subdirectories by variable, so a trial project runs beside the operator's without sharing a socket, a slot or a label.

Upgrade from Step 3a: take and verify a backup; configure the signer's recipients; run the installer (once); upgrade the gate; stop the node; run `keymove`; start the signer; start the upgraded node (schema 4); start the proxy; start the tenant project. No downgrade except by restoring that backup with the Step 3a images.

## Host preparation

The installer is a root-run host script in the repository (`deploy/host/`), with four commands: `check` (read-only), `prepare`, `add-slots` and `undo`. It names no user, UID, address or path of any host in the repository: the operator passes them as arguments, and they appear in evidence only as placeholders. On the target host the tenant daemon user and its rootless daemon already exist from the host spike; `prepare` checks them and creates only what is missing. Each item says what is checked and what is created, and whether creating it is **reversible** (undone by `undo`, leaving the host as before), **reversible with care** (undone, with a cost or a condition) or **not reversible**.

| # | Item | Checked | Created if missing | Reversibility |
|---|---|---|---|---|
| 1 | cgroups | cgroup v2, unified; the tenant daemon user's manager lists `cpu`, `memory` and `pids` in `cgroup.controllers` | Nothing. If a controller is missing, the installer stops and reports it. It writes no delegation drop-in: how the daemon behaves with a controller undelegated is not known ([Open questions](#open-questions)), and the runner's verification of each limit is what guarantees them | — |
| 2 | Tenant daemon user | A system user with a home directory, no password, no SSH key, in no group that can write the host's rootful Docker socket (the `docker` group is root-equivalent, and the setup tool aborts if that socket is writable), owning nothing of the node's | The user | Reversible: removed after item 5 is undone |
| 3 | Subordinate ranges | The tenant daemon user has UID and GID ranges of 65536 that overlap no other user's, in particular not the node daemon user's | The ranges (`useradd -r` gives none) | Reversible with care: removing a range leaves files under the old numeric owners until they are deleted, and a range must never be reissued to another user while such files exist |
| 4 | Lingering | Lingering is on and the user manager is running | Lingering | Reversible |
| 5 | Tenant daemon | Rootless Docker for the tenant daemon user, from Docker's `docker-rootless-extras` for the installed engine version plus slirp4netns, checksums matching; a `docker` CLI on the user's `$HOME/bin` path for the setup tool; the user unit enabled; data root owned by that user; `live-restore` off; cgroup driver systemd; `seccomp` in the security options | The rootless install, completed until the user unit is enabled | Reversible: the setup tool's `uninstall`, then removing the data root, which deletes the images loaded in item 8 |
| 6 | Bridge directories | Under a root-owned, mode 0755 parent outside both users' homes and traversable by both daemon users: the lease bridge and the runner bridge per project, with the owners, access ACLs and default ACLs in [Processes and networks](#processes-and-networks). After `setfacl` the mode shows `drwx--x---+` | The directories and ACLs | Reversible |
| 7 | Workspace slots (3b-3) | A slot directory on a filesystem where copy-on-write can be turned off, and the workspace root holding a `markers/` directory owned by the tenant daemon user | Per slot, as in [Workspace storage](#workspace-storage): the preallocated image, ext4 with `-m 0`, the mount unit ordered before the tenant user's manager, the filesystem root owned by tenant-mapped 65532 with mode 0700, the measured usable size. `add-slots` adds more the same way | Reversible while the slot is empty: stop and remove the unit, delete the file. The space is held until then. Once a slot holds tenant data, deleting it is not reversible |
| 8 | Application images | — | Loaded into the tenant daemon as the tenant daemon user, from the host shell | Reversible: remove the images |

Nothing in this list deletes data that exists before it runs. Anything written into a slot afterwards is tenant data: deleting it is not reversible. Operations note for the runbook: `loginctl terminate-user` on the tenant daemon user leaves its daemon down until `enable-linger` is run again, the user manager is started or the host reboots.

## Owner decisions

| Decision | Taken | Alternative and its cost |
|---|---|---|
| **Run the host preparation on the target host** | Recommended: approve items 1 to 6 and 8 for 3b-2 and item 7 for 3b-3, on the understanding that they stay for Step 3b's acceptance | A separate test machine. The trials then prove nothing about the target host |
| **How many slots, and how large** | Recommended: for the trial projects, 3 slots of 1 GiB usable; for the operator's node, `membership.max_tenants` (8) slots of 10 GiB usable, about 90 GiB of disk held up front (the overhead at 10 GiB is to be measured; it was 12% at 256 MiB) | Fewer or smaller slots hold less disk, and members beyond them are refused a workspace. More are added later only by root with `add-slots` |
| **Application keys after a restore** | Restored disabled; the owner re-enables each with `resume` (build lead's decision) | Restored as the backup held them. Then a grant withdrawn after the backup works again at once, because the pod's ACLs come back too, until the owner withdraws it again |
| **Workspace deletion at departure** | Only by the administrator's explicit `wipe-workspace` after Step 3a's purge, or `release-workspace` at any time after removal (owner's decision, alpha.21) | Wipe as part of `purge`. Purge runs offline with the node stopped and cannot reach the runner, so this would need the runner reachable from the offline command, or a host script |
| **May a job get the workspace** | Only when the installation's grant says so, never by default: the manifest states the most an application may get, and the member chooses at install time (build lead's decision) | No workspace for jobs until Step 4b. Step 3b-3 then proves the limit only with a test application |

The second Unix user and its daemon, the signer behind a socket and the SDK staying unpublished are already decided (Step 3a, "What Step 3b will add").

## Accepted limits

| Limit | Why it is accepted |
|---|---|
| A destroyed key's revision is remembered only until the signer restarts | The version 2 keystore removes a destroyed key's file and has no other durable record. Before a restart a stale request for the key is answered 409 `stale_revision` with state `destroyed`; after one the signer cannot tell "already destroyed" from "never existed", so it acknowledges a repeated destroy and refuses everything else for the key. The controller treats each of these as final for a key the store holds as destroyed, and a destroyed key can never sign again in any case. Code review S09. |
| Stopping containers has no time bound while the runner or the tenant daemon is down | The node cannot stop what it cannot reach. Authorisation is still bounded at 310 s, and a container with no network can reach no pod |
| A compromised proxy can sign as any key with an open window, within its grant | The proxy must ask for signatures. Windows narrow it to live leases; the gate narrows it to the owner's pod, its own listener and the application keys' rate; the pod server narrows it to the grant |
| A compromised controller can open windows and sign through an invented lease as any application key, on its owner's pod, within the grant | It administers the keys. It cannot extract them: export goes only to the signer's own recipients |
| A compromised runner or tenant daemon can act as any installation with a live lease and read every workspace, for every project sharing that daemon | Whoever holds a Docker socket controls what runs on it (facts §5.3). It holds nothing of the node's |
| The gate confines an application key to its owner's pod, not to the manifest's containers | The manifest limits what the proxy forwards; at the gate the grant decides. A pod whose owner has other grants or public rules exposes them to the key as to anyone they name |
| The node cannot see or verify a grant, and consent and cleanup are claims | It holds no member key. Consent is the member's statement, as `active` is in Step 2 |
| A change to an inherited ACL between the client's reread and its write is not detected | WAC offers no condition on another resource |
| A request forwarded before enforcement can take effect after it, with no bound from the node | Step 3a's meaning of `enforced`; archive waits for drained and untainted |
| A destroyed key does not retract requests it signed earlier | They were authorised when made |
| Four principals at their own rate limit can take the node's whole allowance, and others are refused 429 until tokens return | The node-wide limit is what keeps the pod server's replay cache from filling for everyone. A 429 is understood; the pod server's 401 is not |
| The rate-limit bound assumes the pod server authenticates a request within 60 s of the gate sending it | A stalled pod server is outside it; `pod_auth_refused` is counted in readiness |
| The application runs for a few file reads before its limits are verified | The cgroup exists only after start. It has no network and no signing window meanwhile |
| Partial output of a cancelled job stays in the pod | Only the owner can delete it |
| A restore brings back grants the member withdrew since | Step 3a's restore limit; disabled keys stop them taking effect |
| Workspaces are not backed up, and the administrator can read them | agent-runtime.md and D12 |
| A workspace's size, and the number of slots, are changed only by root | Mounting a loop device needs host root, and no Stratum process has it |
| A deleted application key may survive in backups and on disk | As purge in Step 3a |
| Missed periods are skipped, not run | Avoids a burst after an outage; the owner can run a period by hand (Step 4f: literally so, since a passed-over period no longer has a `skipped` job standing in its place) |

Accepted alternative not taken: btrfs quota groups for the workspace limit, rejected because enabling quotas starts accounting across the host's one data filesystem, which also holds `/`, `/home` and the operator's data (host spike, X5).

## Open questions

Each says what evidence would settle it. The contract does not rely on any of them.

| ID | Question | What settles it |
|---|---|---|
| X1b | How does the tenant daemon behave with the `cpu` controller undelegated: does it refuse `--cpus`, or accept it and not apply it? On the target host every controller is delegated by the distribution's own files, which a package upgrade could change | **Experiment** on a host, or a VM, where the controller is undelegated. Until then the installer stops if a controller is missing, and the runner's verification catches a limit not applied |
| X5b | What is the ext4 overhead, and the `ENOSPC` point, for a slot at the configured usable size (10 GiB by default) rather than 256 MiB? | **Experiment**: the installer's slot creation (E3b.36a) records it on the target host |
| X6 | Does bollard 0.22.0 build at Rust 1.89 and pass `cargo deny`? Facts §5.5: no MSRV declared, not tried | Build in CI (E3b.34) |
| X10 | Does the pod server accept an application key's request through the Step 3b gate's proxy listener exactly as it accepted the stand-in member key in the pod spike? The stand-in cannot show the gate branch itself | E3b.8a in the e2e suite |
| X11 | Does the pod server read and authenticate a request within 60 s of receiving it under load, as the rate-limit derivation assumes? | Measure under E3b.11a's load: the gap between the gate's forward and the pod server's record |
| O2 | Whether 2 attempts or 3 suit the report application | Build lead, after the trial |

Settled since revision 0: X1 except the undelegated case, X2, X3, X5 for the disk image, X8 (host spike); X4, X7, X9, O3 (pod spike); O1, by X1 (read-only cgroup slice mount).

## Disposition of the Step 3 design questions

How each question in [design-facts.md](../evidence/step-3/design-facts.md) section 4 is answered here.

| Q | Answer | Where |
|---|---|---|
| Q1 | Two daemons, a second Unix user (decided in Step 3a) | Terms; Host preparation 2–5 |
| Q2 | Unix sockets in bridge directories prepared by root, with the ACLs and `chmod` the host spike found; no peer credentials | Processes and networks; Trust boundary |
| Q3 | Separate process; the gate stays keyless | The pod proxy; Trust boundary |
| Q4 | The runner builds every create from fixed values and validates every field | Containers and limits; E3b.13, E3b.14 |
| Q5 | A fixed-size disk image per slot, made by root, measured usable size | Workspace storage; E3b.28, E3b.36a |
| Q6 | Manifest declares, node ceilings cap, defaults stated; verified on the cgroup before the window opens | Containers and limits; E3b.15 |
| Q7 | Network mode `none` and a Unix socket: no egress by construction | Containers and limits; E3b.16 |
| Q8 | `app_keys` in the directory, gate branch at decision 6, proxy listener | The gate: application keys; E3b.9 |
| Q9 | Keystore version 2, one file per key, key and state in one record | Custody; E3b.2 |
| Q10 | Moves now (decided in Step 3a) | Custody; E3b.3 |
| Q11 | The proxy asks the signer, which builds the NIP-98 event with a nonce; the proxy hashes the body | Custody; The pod proxy; E3b.1 |
| Q12 | A lease secret, 32 random bytes in hex, compared by hash in constant time; JWS to Step 4b | Terms; The pod proxy; E3b.10 |
| Q13 | Unpublished | Left out; E3b.35 |
| Q14 | Image ID on the tenant daemon, loaded by the administrator | Catalogue, manifest, consent; E3b.5 |
| Q15 | Settled by Step 3a; 3b adds no member state | Step 3a |
| Q16 | Settled by Step 3a; 3b adds `workspace_present` | Workspace slot; E3b.29 |
| Q17 | Settled by Step 3a for pods; workspaces by explicit wipe | Workspace slot; Owner decisions; E3b.29 |
| Q18 | Workspace in 3b-3, for jobs, only by the grant | Workspace storage; Owner decisions; E3b.28 |
| Q19 | One disabled key is refused by the proxy, the gate and the signer | E3b.22 (one run) |
| Q20 | The node records cleanup per container; the client retries; the client previews and reads back | Grant; Catalogue, manifest, consent; E3b.7, E3b.24 |
| Q21 | One release, `0.1.0-alpha.4` | E3b.35 |
| Q22–Q26 | Settled by Step 3a | Step 3a |
| Q27 | Fixed interval from an anchor; manual run with a period | Schedule; E3b.20 |
| Q28 | `reports/<installation>-<period>.json`, conditional create, identity in the body; settled by the pod spike (X4) | The report application; E3b.18 |
| Q29 | Enumerated | E3b.18 |
| Q30 | Container stopped, job `cancelled`, partial output left, period not retried | Withdrawal, step by step; E3b.21 |
| Q31 | Deferred to each service's step | Left out |
| Q32 | Step 4b (Step 3a) | Left out |
| Q33 | JSON manifest submitted at approval; validation list | Catalogue, manifest, consent; E3b.5 |
| Q34 | Upgrade and rollback to Step 4b; R10's rollback is deferred | Left out |
| Q35 | Store tables back up with the store; keys through the signer's export, compared with the store before publishing; leases expire; keys restored disabled | Restore; E3b.4 (backup comparison, restore state), E3b.18 (leases) |

D12's statement at invitation is Step 2's. Step 3b adds the same statement at install, with the workspace and the tenant daemon named (E3b.7).

## What this supersedes

| Earlier said | Step 3b says |
|---|---|
| The controller holds the node key in the `state` volume (Step 1) | The signer holds it in `keys`; the controller asks |
| The node key signs archive manifests in-process under no fixed purpose of its own (Step 3a) | The signer signs them under their own kind and tag |
| Decision 6 refuses any author not in the member directory (Step 2) | A listed application key is admitted on its owner's pod, on the proxy listener only |
| The gate has one listener (Step 2) | It also listens on `proxy-gate`, for application keys only |
| Signed pod requests are not rate limited (Step 2) | Each principal, application keys together and the node are limited, 429 beyond. A member's client backs off. A re-run of Step 3a's timed check (E3a.6) keeps its control stream under 10 requests a second per key |
| The gate forwards only admission routes to the controller (Step 2) | Also the listed tenant routes |
| Suspension is a directory change (Step 3a) | Also disables keys and stops containers; `enforced` waits for both |
| `archive` needs the suspension `enforced` (Step 3a) | It needs the gate and proxy parts of it only, not `keys` or `work`, and still waits for drained and untainted |
| Re-admission needs only the pod data purged (Step 3a) | Also no slot of an earlier generation left unwiped |

## The split

Each part ends with its own run and its own evidence, and is accepted on its own expectations. Expectations shared between parts are split into the subchecks named in the Part column; no part claims another's.

| Part | Carries | Needs | Accepted on |
|---|---|---|---|
| **3b-1 · Keys behind the signer** | The signer process and sockets, keystore version 2, `keymove`, `signer-recipients`, backup and restore through the signer, `app_keys` in the directory, the gate's branch and proxy listener, the gate's rate limits, the ACL test, schema version 4, a direct-signing test harness and a test-only fixture that writes `app_key` rows and creates and enables their keys through `signer-admin`, so keys can be listed without the installation flow of 3b-2 | A built and accepted Step 3a. No host change; the node daemon only | E3b.1, E3b.1a, E3b.2, E3b.2a, E3b.3, E3b.4, E3b.8a, E3b.9, E3b.11a, E3b.30 (key transitions), E3b.31, E3b.33 (signer, `keymove`, gate network), E3b.35a (signer) |
| **3b-2 · Isolated work** | Host items 1–6 and 8, the tenant daemon, the runner, the proxy, catalogue, installations, consent, jobs, leases, schedule, crash recovery, withdrawal, suspension's new steps, limits. No slots: an installation asking for a workspace is refused | An accepted 3b-1; the owner's approval of host items 1–6 and 8 | E3b.4a, E3b.5, E3b.6, E3b.7, E3b.8b, E3b.10, E3b.11, E3b.11b, E3b.12 to E3b.27, E3b.28a, E3b.30 (the rest), E3b.32 (job limits), E3b.33 (proxy, runner, jobs), E3b.34, E3b.35, E3b.35a (proxy, runner), E3b.36, E3b.37 |
| **3b-3 · Workspace slots** | Host item 7, the host script's slot commands, slots, markers, reservation at consent, mounting, wipe, quarantine, `workspace_present` | An accepted 3b-2; the owner's decision on slot count and size | E3b.28, E3b.29, E3b.32 (`workspace_bytes_per_tenant`), E3b.36a, E3b.37a |

3b-1 can start once Step 3a is built. 3b-2 waits on 3b-1 and on the owner's approval of the host items, not on anything in 3b-3. 3b-3 waits on 3b-2 and adds to it without changing its acceptance.

## Contract changes

| Change | Why |
|---|---|
| Revision 0 | Architect's draft. |
| Revision 1: the gate's and the proxy's fallback is 310 s, with each lease running from the sending of the poll; revision 0's figure is withdrawn | Step 3a revision 3; review F11. |
| Revision 1: a forwarded request's effect has no bound from the node; archive waits for drained and untainted | Step 3a revision 3; review F12. |
| Revision 1: every application signature carries a `nonce` tag; `payload` is present exactly when there is a body, and the signer is the side that changes | Review F10 (blocker) and F59; build lead's decision 2. The pod spike's requests all carried a nonce and were accepted. |
| Revision 1: export goes only to the signer's own recipients | Review F01; build lead's decision 3. |
| Revision 1: key changes are ordered by revision; key and state are one record; `keymove` handles both copies and temporary secrets; backup compares key sets before publishing; signer sockets are bounded; the archive manifest has its own purpose | Review F02 to F09. |
| Revision 1: authentication across the two daemons rests on mounts, directory permissions and the lease secret, never on peer credentials; the lease secret is 32 bytes in hex, compared by hash in constant time | Host spike, X2 (`SO_PEERCRED` gives the overflow UID); build lead's decision 4. |
| Revision 1: the gate limits signed pod requests per principal, for application keys and for the node; the proxy limits each application key; the signer's rate limit is removed; a pod server 401 is relayed as retryable 503 | Pod spike, O3: the pod server's replay guard refuses when full, at about 82 requests a second for the whole node, answering 401. The signer's former total limit exceeded that. |
| Revision 1: the gate gains a proxy listener with its own connection and body limits | Review F15. |
| Revision 1: the offered grant is one `acl:default` rule; the client materialises only inheritance that governs the container; conditional writes rely on measured behaviour | Pod spike, X7 and X9; review F27, F28. |
| Revision 1: host preparation is an installer that checks, then creates what is missing; no delegation drop-in; extra bridge ACLs and a `chmod` after `bind()`; `--mount`, never `-v`; `StorageOpt` never set; limits read through a read-only cgroup slice mount; `memory.swap.max` read; `tmp_bytes` below `memory_bytes`; `live-restore` checked; the runner restarts with its daemon | Host spike, X1, X2, X3; build lead's decision 9. |
| Revision 1: the workspace is one fixed-size disk image per slot, made only by root with the host script; the configured size is the usable size; the second mechanism of revision 0 removed | Host spike, X5; build lead's decision 1. |
| Revision 1: slots are reserved at consent under a unique constraint; a wipe refuses while any container of the owner or on the slot exists; `workspace_present` covers every uncleared state, at issue and redemption; a job gets a workspace only by its grant, and none when no slot is free | Review F38, F48 to F53; build lead's decision 6. |
| Revision 1: application keys after a restore come back disabled, and only an `active` installation can be resumed | Build lead's decision 5; review F52. |
| Revision 1: every lifecycle transition is guarded by its source state and generation; expiry moves the job; starts are counted from the runner's container; unknown creates hold `work` at `stopping` | Review F34 to F37, F39. |
| Revision 1: the step is split into three parts with their own expectations and acceptance, and 3b-2 does not need 3b-3 | Review F54; build lead's decision 7. |
| Revision 1: remaining review findings answered as listed under [Review dispositions](#review-dispositions) | Review. |
| Revision 2 (3b-2 build plan): the newest proxy boot identifier wins, as the gate's does in Step 3a as built; the replaced one is refused, and the 310 s interval after its last answer survives a controller restart | E3b.18 restarts the proxy and needs it served at once; "refuse while live" would stall every job for up to 300 s. Only one proxy holds a live view either way. Cross-vendor plan review asked that a restart must not reset the interval. |
| Revision 2: the proxy counts as holding a lease when a later poll from the tracked boot, in the current epoch, carries an applied revision at or above the one that listed it; the proxy creates the lease socket before it sends that poll. Its cumulative `pod_auth_refused` count travels as a poll parameter | The contract had `started` follow "the proxy holds the lease" without saying how the controller learns it. |
| Revision 2: the lease view also lists leases ended within the last 300 s as `ended`; the proxy serves only the result route on them, with no signing and no pod access, and removes a lease directory once the lease has left the view | A result resubmitted after a proxy restart would otherwise be refused at the proxy although the controller holds the stored acknowledgement. |
| Revision 2: the runner gains `GET /v1/images/{image_id}` (the image's declared volumes) and an optional `owner` on the container list; a create received past its `not_after` is 409 `create_expired` | Approval must read an image's volumes, and reconcile must list every container of the node; neither had a route. |
| Revision 2: the job's environment gains `STRATUM_PERIOD_START` and `STRATUM_PERIOD_END` (Unix seconds), set only for a scheduled installation; `STRATUM_POD` is the pod's root path, never a URL | The report needs the period's bounds, and a job has no network to use an origin with. |
| Revision 2: the lease deadline is the claim time plus the timeout, and the signing window's `until` is the deadline | One number to defend. Claim to start is seconds. |
| Revision 2: a manifest's `cpus` is a decimal with at most three places, held as millicpus; `max_body_bytes` is required; application, installation and job identifiers are 32 lower-case hex characters; an invalid manifest is 400 `invalid` naming the rule; the proxy's 503 `lease_expired` joins the error codes; a query string on a lease socket's pod route is refused 400 | Left open by revision 1. |
| Revision 2: the combined grant is the per-container rules in manifest order joined by one blank line, and the tenant answer also lists each container's rule and hash | The store keeps one rule per container while consent sends one hash. |
| Revision 2: no schema change. A signing window's closure, a container shown stopped and a create of unknown outcome are held in memory and recomputed after a restart from the runner's list and the signer's key windows | Schema version 4 is released. After a restart every create is of unknown outcome by rule 3, and `not_after` bounds it. |
| Revision 2: the internal wire types for `runner.sock` and `proxy.sock` live in an unpublished crate; the proxy reuses the gate's request grammar and rate limits through a documented module of the gate's library | Keeps bollard out of the controller and an internal protocol out of the published crates. |
| Revision 2: in an upgrade the installer runs first, before the node is restarted | The node bind-mounts the runner bridge and refuses to start when it is missing (`create_host_path: false`), so the directory must exist before the upgraded node starts. Found by the deployment build. |
| Revision 2: the gate's member listener takes a name as well as an address, and the deployment binds it to the gate's `gate-edge` address alone | Host trial of 3b-1: it was bound on every interface, including `proxy-gate`, which a second container joins in 3b-2. |
| Revision 2: manifest validation refuses `memory_bytes` below 6 MiB or not a multiple of 4096 | The kernel rounds `memory.max` down to a whole page, so any other value always fails limit verification; the container engine refuses less than 6 MiB. Approval now refuses what could never run (runner build). |
| Revision 2: materialisation copies every inherited rule whose `acl:default` covers the container, and copies a rule that targets only containers beneath it with those targets unchanged | The earlier wording ("has `acl:default` on the ancestor") missed both cases; either would have changed someone's effective access, against the section's own rule (client build). |
| Revision 2: "What a job sees" lists the proxy's own 401, 408, 413 and 400 | They are refusals of a misbehaving job and were not in the table (proxy build). |
| Revision 2: the runner answers 503 `daemon_unavailable` and 502 `daemon_error` when the tenant daemon cannot be reached or refuses a call; the controller treats both as an unknown outcome | Internal codes on `runner.sock`; never evidence that a container is stopped (runner build). |
| Revision 2: two job outcomes, `limits_not_applied` and `limit_above_ceiling`, and two error codes, `runner_unavailable` and `signer_unavailable` | A job killed because its limits were not applied was recorded as a lost claim; a pending job whose manifest no longer fits lowered ceilings stayed pending for ever and now fails, visible to its owner; the two codes are what an administrator or member sees when approval or install cannot reach the runner or the signer (client exit codes 45 and 46). No schema change (integration). |
| Revision 2: neither an unreachable proxy nor an unreachable runner makes an `unconfigured` node `degraded` | Before the claim the controller refuses the proxy's polls, and the tenant project is started after the node project, so a node deployed with the work services could never be claimed (the proxy found end to end, the runner in the host trial). Both are still reported in `/readyz`. |
| Revision 2: proxy maps the signer's 403 `no_window` to retryable 503 `lease_starting`, and checks concurrency/body budget (`busy`) before spending rate-limit tokens | A signer restart drops in-memory windows until the controller reopens them, so `no_window` on a `started` lease must be retried by the job; checking `busy` first avoids burning tokens on refused pressure requests. |
| Revision 2: definitive 4xx runner create refusals (other than `create_expired`) count against the 3-attempt limit | Prevents a job whose image was deleted or whose profile conflicts from tight-looping forever; `create_expired` never began and does not count. |
| Revision 2: operational defaults and build choices from the 3b-2 plan (Q9 2 s exit poll; Q10 `oxttl` a normal client dependency; Q18 fixed stand-in owner for manifest path validation; Q21 runner ceilings and `max_concurrent_jobs`; Q22 `.cargo/config.toml` fallback; Q23 `stratum-probe` as a second binary in `stratum-report`) | Codified in the build plan and wave 0–1 implementation. |
| Revision 3: a quarantined slot keeps what its marker said. The owner column is cleared unless the fault is the filesystem of an assigned slot; the marker's owner and generation are kept in the quarantine reason. An unreadable marker keeps the slot's former owner there. No schema change | The schema is released. The administrator must see whose data a quarantined slot holds, and the re-admission check must see it too. |
| Revision 3: an owner whose quarantined slot or marker names their generation is given no other slot until the administrator reinstates or wipes it | Otherwise a restore, or one failed read of the runner, gives the owner an empty slot and leaves the one with their data impossible to reinstate (correctness review F1, F2). |
| Revision 3: administrator routes list slots, wipe a slot by name (including a quarantined one), and reinstate a quarantined slot whose marker and filesystem match again; client `stratum workspace list`, `stratum workspace reinstate`, `stratum member wipe-workspace` | A quarantined slot names no member the member route could address, and a fault that clears should not cost the member their data. |
| Revision 3: the controller's reconcile finishes reservations and reserves on demand; consent answers 503 `runner_unavailable` after committing until the slot is assigned, and the same operation ID finishes it. Before the first read of the runner since start, consent answers the same way | The emptiness check runs in a container and can take longer than a request should hold a lock; a restored store must be compared with the markers before any slot is named. |
| Revision 3: the client derives the consent's operation ID from the create's, and a create replayed as `active` for the same application, schedule and workspace completes with exit 0 | A rerun could not otherwise reach a consent the node had recorded. |
| Revision 3: a job whose owner has no assigned slot fails with outcome `workspace_unavailable`; a create refused 409 `conflict` while a reserve of the slot runs is retried and not counted | A job must not wait for ever on a quarantined slot; a healthy slot must not be quarantined for a race. |
| Revision 3: `workspace_present` covers any generation of the key, in any state but `free`, in the store or in a marker; purge also moves `reserved` slots to `wipe_pending` | E3b.29's refusal must hold after a restore and for a slot reserved but never used. |
| Revision 3: error codes `workspace_mismatch` and `workspace_wipe_incomplete`; client exit codes 47 to 50; exit 45 now also covers a consent recorded but not finished | The plan's routes needed them. |
| Revision 3: the marker is a JSON file beside the slot, written by the runner alone, recording node, owner, generation, sizes, filesystem identity and the start of a wipe. The runner refuses a slot whose filesystem identity or size differs from its marker | A different filesystem of the same size mounted in a slot's place would otherwise pass (review at plan lock, A4). |
| Revision 3: emptiness checks and wipes run in one-off containers from the runner's own image as 65532, with the slot (read-only for a check) and one report file mounted. The runner finds its image from its own container's label. The wipe report names the filesystem it emptied, and the marker is deleted only when that matches what the runner sees | The runner cannot read inside a slot. A report alone must not free the wrong filesystem (security review). |
| Revision 3: the wipe repairs permissions only through a descriptor it has verified, checks the mount of every directory it opens, bounds its memory whatever the depth (a chain deeper than 4,096 is moved to the slot root and continued), lists a directory in one pass, clears the slot root's extended attributes, ACL and flags, and syncs the filesystem before reporting it empty | Review at plan lock (A1 to A3) and the security review: a hostile previous owner must not be able to make a slot unwipeable or pass data to the next owner. |
| Revision 3: `lost+found` at a slot's root, owned by host root, does not count as content and is left by the wipe | A fresh ext4 has it and the wipe's user cannot remove it. Files `fsck` recovers into it are an accepted limit: only the host script reports them. |
| Revision 3: a free slot that fails a check is not offered, not quarantined; `limits.workspace_bytes_per_tenant` (default 1 GiB, 64 MiB to 1 TiB) is the least usable size a slot must have, shown to the member before consent | A slot the host has not finished preparing is not a fault; the member should know the size they consent to. |
| Revision 3: the first mount of a slot after a runner start, or after the runner's view of it changes, is preceded by a check of how the tenant daemon sees the slot | The two can differ after a host change; the reservation's check alone would not see it. |
| Revision 3: the wipe is one synchronous request of up to 30 minutes (client allows 40); the slot reconcile runs apart from the container reconcile and stops promptly at shutdown | A long reserve or wipe must stall neither lease expiry nor shutdown. |
| Revision 3: the proxy removes the directory of a lease its view lists as `ended` when it stops | The 3b-2 host trial found one left behind, which blocked the host script's `undo`. |
| Revision 3: the gate verifies the signature and the body's hash on tenant routes before it records a requester or forwards, limits them per member (30 a second) and node-wide (60 a second), serves only the admission routes `notice`, `redeem`, `operation` and `confirm`, and limits each | An outside review: anyone knowing a member's public key could load the controller and put that member's key in the request log. |
| Revision 3: the proxy limits the result route per lease (5, then one per 10 s), refuses a `resource` over 1,024 bytes and answers identical repeats itself; the controller accepts a result's `resource` only as a pod path inside a container the lease may write, and takes no write lock for a result that changes nothing | An outside review: a hostile job could contend the store's write lock and put arbitrary text in the audit log. |
| Revision 3: application approve, withdraw, reapprove and disable, and workspace wipe and reinstate, carry `node` in the signed body and are refused for another node | An outside review: with one administrator key and the same loopback address on two nodes, a captured request could be replayed on the other (Step 2's E1.10 rule, which these routes had missed). |
| Revision 3: no lifecycle or consent route holds the store's lock or the directory's state across a call to the signer | An outside review: a stalled signer froze readiness and every other route for 10 s per key. |
| After revision 3 (8 December 2026): a wipe also empties the slot's per-slot member directories (credentials, cache, member skills) where the runner is configured with them, a slot is freed only when they are empty, and a reserve refuses a slot while one holds anything (E3b.29a). The wipe container then mounts those directories of that slot as well as the slot; E3b.29's "only that slot mounted" stands for a node without them | Those directories were added after 3b-3, outside the slot, and no wipe reached them: a slot given to another member handed over the previous member's credentials, cache and unreviewed skills unless the operator emptied them by hand. |
| After revision 3 (8 December 2026): on a key's lock the signer serves administration before signing requests that are waiting; a disable or window close waits for the one signature being made (E3b.2a, unchanged in wording) | Measured: with the application socket at its limit, an administrator queued behind every waiting signing request on the flooded key, about 32 signatures and sometimes twice that, so the 1 s of E3b.2a was met only by the speed of a signature (3 ms in a release build, 100 ms in a test build, over 1 s under load). |
| After revision 3 (12 December 2026, alpha.21): a departed member's slot can be released before the grace ends; the grace protects pod data only | Owner's decision. The grace was written to protect the member's pod data and the operator's manual recovery; a removed member's workspace can never be returned to anyone (reinstatement needs a membership that holds a slot), so keeping it for 30 days only held a slot a new member needed. Re-admission stays blocked by the pod-data rule until the purge. No schema change. |

### Where the design documents differ

The design documents were corrected to match this contract on 4 December 2026.

## Review dispositions

Findings are in [step-3b-design-review.md](step-3b-design-review.md). "Changed" means the contract text changed; "accepted" means the finding is right and is stated as a limit; "rejected" means the contract already answered it. Revision 0's E3b.8 is now E3b.8a (direct, 3b-1) and E3b.8b (through the proxy, 3b-2), and its E3b.37 is now E3b.37 (work) and E3b.37a (workspace).

| Finding | Answer | Where |
|---|---|---|
| F01 | Changed: export takes no recipients; the signer reads them from its own configuration | Custody; Trust boundary; Wire shapes (signer); E3b.4 |
| F02 | Changed: the archive manifest has its own kind, tag, constructor and verifier | Custody; Wire shapes (signer); E3b.1a |
| F03 | Changed: an application key and its state are one file, replaced whole | Custody (keystore version 2); E3b.2 |
| F04 | Changed: backup waits for the key reconcile and compares key sets before publishing | Restore; Installation table; E3b.4 |
| F05 | Changed: per-key revision, stale requests refused; enforcement work checks its cause; reconcile against the signer's actual state | Application key; E3b.2, E3b.22, E3b.26 |
| F06 | Changed: `keymove` runs with the controller stopped, handles both copies and removes temporary secrets | Custody; E3b.3 |
| F07 | Changed: socket bounds; administration on its own loop; state checked at signing time | Custody; E3b.2a |
| F08 | Changed: custody acceptance combines mounts, process identity, the route inventory, the export check and the secret search | E3b.4 |
| F09 | Changed: route inventory on both sockets; network evidence part of E3b.1 | E3b.1 |
| F10 | Changed: a random `nonce` tag on every application signature, as Step 2's client sends; the pod spike shows the pod server accepts it | Custody; E3b.1 |
| F11 | Changed: 310 s, lease from the sending of the poll, one poll deadline, a late answer renews nothing; revision 0's figure withdrawn | Enforcement; The pod proxy; E3b.12 |
| F12 | Changed: the upstream deadline does not bound the pod server's work; archive waits for drained and untainted | A request in flight; What `enforced` means; Accepted limits |
| F13 | Changed: `STRATUM_LEASE_DEADLINE` in the environment; the 60 s is a cut-off for starting a retry | What a job sees; Containers and limits |
| F14 | Changed: the table is keyed by wire status and code (`gate_unavailable`), with rows for the proxy's codes, 429 and `pod_auth_refused` | What a job sees |
| F15 | Changed: a gate listener for the proxy, with 16 connections and 128 MiB inside the gate's global limits; the proxy holds its reservation until the gate's exchange ends | The gate: application keys; The pod proxy; E3b.9, E3b.11 |
| F16 | Changed: generated `Content-Length` and framing | The pod proxy; E3b.10 |
| F17 | Changed: the result route is dispatched separately | The pod proxy; E3b.10 |
| F18 | Changed: results idempotent by lease and body hash; a result-only receipt for 300 s | The pod proxy; Wire shapes (proxy socket) |
| F19 | Accepted: the gate confines a key to its owner's pod, not to the manifest; E3b.8a's fixture has no other grant or public ACL | Trust boundary; Accepted limits; E3b.8a |
| F20 | Changed: E3b.8a asserts no `profile/` grant is offered and ACLs are refused, not that the public card is unreadable | E3b.8a |
| F21 | Changed: one path rule, validated through the gate's parser with the owner prefix | The manifest |
| F22 | Changed: one ACL test, byte for byte, with named cases | The ACL test |
| F23 | Changed: `app_keys` and members disjoint; a key in both is refused in both roles | The gate: application keys; Gate decisions; E3b.9 |
| F24 | Changed: tenant routes listed exactly, with methods and segment grammar | Tenant routes; E3b.6 |
| F25 | Changed: the compatibility claim narrowed to `not_member` for an otherwise valid request | The gate: application keys; E3b.9 |
| F26 | Changed: only mutating requests take a write permit | Gate decisions |
| F27 | Changed: only `acl:default` inheritance that governs the container is materialised; unknown statements refused | The offered grant and the client's write; E3b.7 |
| F28 | Changed: the client rereads the governing ACL's ETag before the write; the remaining window is stated | The offered grant and the client's write; Accepted limits; E3b.7 |
| F29 | Changed: stated what holds while the owner is suspended | Grant; The offered grant and the client's write; E3b.24 |
| F30 | Accepted: consent and cleanup are signed claims at a point in time; the client checks the installation's state before each grant write | Grant; Terms; Accepted limits |
| F31 | Rejected, confirmed: every `POST` is already bound by `operation_id` to action, target, generation and body | Wire shapes (conventions) |
| F32 | Rejected, confirmed: `enforced` is not confused with ACL cleanup. Codex's one point added: a destroyed key does not retract earlier requests | Accepted limits |
| F33 | Changed: cleanup pending per container, in the store; a controller restart added to the check | Grant; E3b.24 |
| F34 | Changed: every transition names its source state; a revoked lease is not current; late callbacks change nothing | Lifecycles; Job, attempt and lease; E3b.19 |
| F35 | Changed: expiry moves the job in the same transaction; next attempt after the container is stopped and the window closed | Job, attempt and lease; E3b.19 |
| F36 | Changed: the runner's container, with its start time, is the record of a start; recovery counts it | Job, attempt and lease; E3b.19 |
| F37 | Changed: a create of unknown outcome keeps `work` at `stopping` until its `not_after` and a later list | What stopped means; E3b.23 |
| F38 | Changed: the wipe refuses while any container of the owner or on the slot exists; only `assigned` slots are mounted | Workspace slot; What `enforced` means; E3b.29 |
| F39 | Changed: "generation" is the member's only; a lease has a separate attempt number; every object carries and checks its generation | Terms; Lifecycles; E3b.27 |
| F40 | Changed: the bridges state the mapped UIDs, access and default ACLs and the socket mode, as measured | Terms; Processes and networks; Host preparation 6 |
| F41 | Changed: the window opens only after limits are verified; `memory.swap.max` read; the cgroup found by full container ID; the interval before verification stated | Containers and limits; Job, attempt and lease; E3b.15 |
| F42 | Changed: a reused name must match labels and profile, else `container_identity_conflict` | Container; E3b.13 |
| F43 | Changed: zero and negative limits refused; the image's `User` overridden; `seccomp` required; AppArmor not claimed | Containers and limits; E3b.14 |
| F44 | Changed: a normalised, versioned profile with runtime mounts listed separately | E3b.13, E3b.16 |
| F45 | Changed: each limit attributed by its cgroup's event counters, with `/tmp` shown to stop at the tmpfs size | E3b.15 |
| F46 | Rejected, confirmed: the runner row already says it yields the tenant daemon. Added: projects sharing a tenant daemon share this boundary | Trust boundary; Accepted limits |
| F47 | Rejected, confirmed: now measured (host spike, X3): `live-restore` is off and a daemon restart ends job containers; the runner restarts with its daemon | Container |
| F48 | Changed: slots reserved at consent under a store unique constraint; marker written after; a crash in between recovered | Workspace slot; E3b.28 |
| F49 | Changed: `workspace_present` covers `reserved`, `assigned`, `wipe_pending`, `quarantined` and an unfinished wipe, at issue and at redemption | Workspace slot; E3b.29 |
| F50 | Changed: workspace capacity separate from membership capacity; no slot means 409 at consent | Workspace slot; Owner decisions |
| F51 | Changed: the configured size is the usable size; the host script measures and enlarges the image | Terms; Workspace storage; E3b.36a |
| F52 | Changed: `resume` after a restore only for an `active` member and installation in its generation | Restore; Tenant routes |
| F53 | Changed: the wipe repairs permissions on entries it owns; an unrepairable entry leaves the slot and the marker | Workspace slot; E3b.29 |
| F54 | Changed: three parts with their own expectations and acceptance; shared expectations split into named subchecks; E3b.37 split into E3b.37 and E3b.37a; 3b-2 refuses a workspace | Why 3b is split; The split; Expectations (Part column) |
| F55 | Changed: each disposition row names its check; Q19 is one run; D12's install-time statement is checked; R10's rollback marked deferred | Disposition of the Step 3 design questions; E3b.7, E3b.22 |
| F56 | Rejected, confirmed: the validation list refuses `Control`. Added: E3b.7 asserts no written authorisation gives the application `Control` | E3b.7 |
| F57 | Changed: one durable result with the right installation, period and listing hash; no overwrite | E3b.18 |
| F58 | Changed: the duplicated header row removed; E3b.11a placed after E3b.11; the split names expectations by ID | Container; Expectations; The split |
| F59 | Changed: `payload` present exactly when there is a body; the signer changes, the verifier does not | Custody; Wire shapes (signer); E3b.1 |

Counts: 52 changed, 2 accepted as limits (F19, F30), 5 rejected (F31, F32, F46, F47, F56, each confirmed, three with a sentence added).
