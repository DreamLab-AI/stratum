# Step 3b expectations: isolated work, application keys, withdrawal, suspension that stops work

Source requirements: R05, R06 and the work half of R07 in [PRD](../design/PRD.md), and the application-key part of R10; decisions D04, D05, D06, D08 and D12 in [ADR](../design/ADR.md); the workspace volume in [agent-runtime.md](../design/agent-runtime.md#isolation-and-providers); the decisions [Step 3a](step-3a.md#what-step-3b-will-add) took for this step. This file is the contract the Step 3b work is built and accepted against. An expectation is met only when its named check has been run and its output read. Steps 1, 2 and 3a stay in force; this file adds to them and [supersedes them in the places listed](#what-this-supersedes).

The facts this contract was written from are in [design-facts.md](../evidence/step-3/design-facts.md) (cited below as "facts §n" or "Qn") and the Step 2 evidence on the pod server ([solid-pod-rs-facts.md](../evidence/step-2/solid-pod-rs-facts.md)). Step 3a is being built while this is written, so it is cited by section, never by its code.

## Status of this contract

Revision 0, architect's draft, not yet reviewed. It goes to the build lead, then to an independent cross-vendor design review. Every behaviour of rootless Docker, cgroups, the host filesystem or the pod server that nobody has run is marked **experiment** and listed under [Open questions](#open-questions); the contract does not rely on it until the experiment has run. Choices that change the host or touch people's data are under [Owner decisions](#owner-decisions).

## Why 3b is one step, and how it can be split

Step 3b adds everything Step 3a left out: a second container daemon, a runner, a signing service behind a socket, a pod proxy, a catalogue of applications, installations, grants, jobs and leases. It is large. The work divides along what waits on the host and the owner; the proposed split is under [Proposed split](#proposed-split). The expectations below are numbered once, across the whole step, and each split part names the ones it carries.

## What Step 3b delivers, and what it leaves out

The administrator approves an application: one container image, identified by its image ID, and a manifest that says which containers of a pod it reads and writes and what resources it may use. A member installs it. The node mints one key for that installation, held only by the signer. The member's own client previews and writes the access grant into the member's pod, reads it back, and tells the node it has done so. The node then runs the application for that member, on demand or on a fixed interval, in a container on a second rootless Docker daemon that runs under its own Unix user. The container has no network. It reaches the member's pod only through the pod proxy, over a Unix socket made for that one attempt, with a token made for that one attempt. The proxy has the signer sign each request as the installation; the gate admits the installation's key only on its owner's pod.

Two members can run the same image at the same time, each against their own pod, and neither container can see the other's files. A crash at any point leaves one result per period. A member can withdraw a grant while a job runs: the job's next request through the proxy is refused, its container is stopped, and the other member's job finishes. Suspending a member, as defined in Step 3a, now also stops their containers and disables their installations' keys, and `enforced` waits for both. Each member has one persistent workspace directory with a size limit enforced by the host's filesystem, mounted at `/workspace` into that member's containers only when the member allows it.

Left out, with where it goes:

| Left out | Goes to |
|---|---|
| Interactive sessions, the workspace profile, `stratum attach`, the egress allowlisting proxy | Step 4b. Step 3b runs the job profile only. |
| Capability tokens (EdDSA JWS) and a verifier for them | Step 4b, with the first sidecar that checks one. The job carries an opaque per-lease token (Q12). |
| The platform baseline grants offered at activation (session plane, memory export, vault sync, graph projection, federation inbox) | With each service: 4a (federation inbox), 4b, 4c, 5. Step 3b proves the path with one application and offers nothing at activation (Q31). |
| `authority_rev` | Step 4b, as Step 3a decided. |
| Upgrading an installation to a new version, and R10's rollback of a worker version | Step 4b, with the first package that keeps state. In 3b an installation is bound to one application record; a new version is a new application and a new installation (Q34). |
| Long-lived sidecars, node-shared packages, the broker | Steps 4b and 4c. 3b has one lifecycle (ephemeral job) and one tenancy (per installation). |
| Pulling images from a registry | Not planned. The administrator loads an image into the tenant daemon from the host shell (Q14). |
| Raising one member's workspace limit from the node | Later. In 3b a limit is changed by root on the host. |
| Publishing `stratum-node-sdk` | Not until a second consumer exists, as Step 3a decided (Q13). |
| Collecting container logs | Not in 3b. Containers run with logging off; the owner sees the job's outcome and exit code. |
| More than one gate, one pod proxy or one runner per node | Its own step. 3b supports exactly one of each. |
| The public origin and TLS | Its own step, as before. |

## Terms

Each term below is used in this sense only.

- **Node daemon.** The rootless Docker daemon that runs the node's Compose project today (facts §3.5).
- **Tenant daemon.** A second rootless Docker daemon, run by `<tenant daemon user>`, a Unix user that owns nothing of the node's. Only tenant work and the runner run on it.
- **Application.** One catalogue record: an image ID on the tenant daemon, a manifest, and a state. Approved by the administrator.
- **Image ID.** The `sha256:` content digest of the image's configuration, as the daemon reports it. It names the image's content; it is not a registry digest (Q14).
- **Installation.** One member's use of one application. It owns exactly one application key.
- **Application key.** A secp256k1 key the signer holds for one installation. Its `did:nostr` is the grantee in the member's ACL.
- **Grant.** The authorisations the member's client writes into the member's pod ACLs naming an application key. The node never writes it and cannot read it.
- **Consent.** The member's signed statement to the node that the grant has been written and read back. It is the node's only record of the grant.
- **Job.** One run of one installation for one period.
- **Period.** A number that names a job within its installation. The key of a job is (installation, period).
- **Attempt.** One try at a job. Each attempt has one lease.
- **Lease.** The node's record that one attempt may act now: its installation, owner, generation, deadline and the SHA-256 of its token. It is a row in the store, not a token format.
- **Lease token.** 32 random bytes, base64url without padding, given to one attempt's container. It carries no claims; the proxy looks it up.
- **Lease socket.** A Unix socket the proxy creates for one lease, in a directory of its own.
- **Window.** A period during which the signer will sign as one application key. The controller opens a window when a lease starts and closes it when the lease ends.
- **Container.** A container the runner created on the tenant daemon for one lease.
- **Workspace slot.** One directory on the host with a size limit enforced by the host's filesystem, prepared by root. A member is assigned one slot.
- **Bridge directory.** A host directory, prepared by root, through which a process on one daemon reaches a socket made by a process on the other.
- **`enforced`.** As Step 3a defines it, extended under [Enforcement](#enforcement-of-withdrawal-and-suspension).
- **Stopped.** For a scope (an installation or a member): the runner's list for that scope returns no container in state `created`, `running`, `paused` or `restarting`, from a list that [began late enough](#what-stopped-means) to see every create that could still land.

## Trust boundary

Step 2's and Step 3a's boundaries stand. Step 3b adds four processes and one new kind of principal, the application key.

**Containers are hostile.** Everything a container sends to its lease socket is treated like bytes arriving on the gate's listener. The image is approved by the administrator, but approval is a review, not a proof; a container is assumed to try everything its mounts, its socket and its token allow.

**Isolation is by mount, not by Unix user.** Every node service runs as UID 65532 (Step 2), so on the host they are one numeric user. A bridge directory therefore admits whichever container it is mounted into. Each socket lives in a volume or bridge directory mounted only into the processes that must reach it.

**The administrator still cannot act as a member.** Installing, consenting, running and withdrawing are tenant routes signed by the member. No administrator route does any of them in a member's name. The administrator's key may also be a member's key (nothing in Step 2 forbids it); then it acts as that one member only. The node holds application keys, one per installation, never a member's key. The administrator has root on the host and can read workspaces and the tenant daemon's data (D12).

**The node cannot see grants.** It cannot read a member's ACL over HTTP (Step 2, "The controller has no ambient pod access"). What the node enforces is its own side: the key, the lease, the proxy and the gate. The pod server enforces the grant. Withdrawal takes effect on the node's side at once and on the pod's side when the member's client removes the grant.

### What each new process holds, reaches, and yields if compromised

| Process | Runs on | Holds | Can reach | A compromise yields | It does not yield |
|---|---|---|---|---|---|
| `stratum-signer` | Node daemon, no network | The node key and every application key, in the `keys` volume | Nothing; it only listens on two sockets | Signing as the node (backup and archive manifests, restore proofs) and as every application key: a forged request is still limited by each grant at the pod server | Any member key. Any grant the member has not written. Reaching the pod server: it has no network |
| `stratum-pod-proxy` | Node daemon, `proxy-gate` network only | Nothing durable. Its lease view (token hashes, not tokens), the lease sockets it made | The gate; the signer's application socket; the controller's proxy socket | Signing as any application key that has an open window, for paths in its owner's pod, within the grant; false job results to the controller; refusing or delaying jobs | Keys (the signer holds them). Keys without an open window. Another owner's pod (the signer and the gate refuse). The runner, the store, the administrator API |
| `stratum-runner` | Tenant daemon, no network, as the daemon's own user | The tenant daemon's socket | The tenant daemon; its runner bridge directory; the workspace root | Everything the tenant daemon can do: every tenant container, every workspace slot, every lease token in a running container's environment, so acting as any installation with a live lease within its grant | The node's state, keys, pod data or control files: the tenant daemon's user owns none of them. Any key. Any lease that is not live |
| Tenant daemon | Host, as `<tenant daemon user>` | Images, container layers, its own data root | What that Unix user can reach: its data root, the workspace slots, the bridge directories root granted it | Same as the runner | As the runner |
| Signer sockets | `signer-admin` and `signer-app` volumes | — | — | Whoever mounts `signer-admin` can create, enable, disable and destroy keys, open windows and export the keystore encrypted; whoever mounts `signer-app` can ask for application signatures within windows | Only the controller mounts `signer-admin`; only the proxy mounts `signer-app` |
| A container | Tenant daemon, no network | Its lease token, its `/tmp`, its workspace slot if allowed | Its own lease socket | That attempt's lease: requests within its grant until the lease ends; its workspace slot | Any other lease (a token is checked against its own socket's lease). The network. The tenant daemon socket. Another member's slot |

The gate is unchanged in what it holds: no key, no database, no state volume. It gains one rule, for application keys.

A compromise of the controller yields what it yielded in Steps 2 and 3a, plus the runner's fixed create call (approved image IDs, fixed profile, mounts under fixed roots) and the signer's administration socket. It does not yield the tenant daemon's raw API: the runner validates every field it receives.

## Processes and networks

| Process | Crate | Daemon | Networks | Mounts |
|---|---|---|---|---|
| `stratumd` | `stratum-controller` | node | `node-pod`, `node-edge` | As Step 3a, plus `signer-admin` (ro), `proxy-run` (rw), the runner bridge directory (ro). It no longer mounts the keystore: the `state` volume holds none after the move |
| `stratum-gate` | `stratum-gate` | node | `gate-pod`, `gate-edge`, `proxy-gate` (new) | As Step 2 |
| pod server | upstream | node | as Step 2 | as Step 2 |
| `stratum-signer` | `stratum-signer` (gains a binary) | node | none | `keys` (rw), `signer-admin` (rw), `signer-app` (rw) |
| `stratum-pod-proxy` | `stratum-pod-proxy` (new, unpublished) | node | `proxy-gate` only | `signer-app` (ro), `proxy-run` (ro), the lease bridge directory (rw) |
| `stratum-runner` | `stratum-runner` (new, unpublished) | tenant | none | The tenant daemon's socket, the runner bridge directory (rw), the workspace root (rw) |
| job container | the application's image | tenant | none | Its lease directory at `/run/stratum` (ro), a tmpfs at `/tmp`, and its workspace slot at `/workspace` if allowed |

`proxy-gate` is internal and joins exactly the proxy and the gate. The proxy reaches the gate there at the gate's listener, signs the canonical URL like any client, and is subject to every gate decision. The signer, the runner and every job container have no network at all. Each socket file sits in a volume or bridge directory of its own: in particular the proxy does not mount the `run` volume, so it cannot reach `gate.sock` and cannot pretend to be the gate in the backup's drain protocol.

The two bridge directories, both prepared by root (see [Host preparation](#host-preparation)):

| Bridge | Socket made by | Connected by | Contents |
|---|---|---|---|
| Runner bridge | the runner (tenant daemon user) | the controller (node daemon) | `runner.sock` only |
| Lease bridge | the proxy (node daemon) | job containers (tenant daemon) | One directory per lease, named by the lease ID, holding `pod.sock` |

A job's container mounts its lease's directory, not the socket file, so a proxy restart that recreates the socket at the same path reaches the running container. Whether a socket made in one user namespace can be connected from another through these modes and ACLs is **experiment X2**. Connecting to a socket through a read-only mount works within one daemon: the Step 2 gate does it with `run:ro`.

## Lifecycles

Every transition below is made in one store transaction that also appends its audit record, unless the row says otherwise. "Actor" is who may cause it. "Audit" names the action; every audit record carries actor, target, the member's generation (Step 3a) and the operation ID. No audit record holds a token, key material or a report body (DDD:72).

External effects follow D06: intent is committed first, the effect is made, and the result is recorded. On restart the controller reads every row whose intent is ahead of its recorded effect and finishes or undoes it, as the reconciler does in Step 2.

### Application

States: `approved`, `withdrawn`, `disabled`. `disabled` is terminal.

| Transition | Actor | Stored | Audit | Failure and restart |
|---|---|---|---|---|
| — → `approved` | administrator, signed | manifest, image ID, approval time | `application.approved` | Refused unless the runner reports the image ID present on the tenant daemon and the manifest passes [validation](#the-manifest). Nothing is stored on refusal |
| `approved` → `withdrawn` | administrator | time | `application.withdrawn` | No new installations. Existing installations keep running |
| `withdrawn` → `approved` | administrator | time | `application.approved` | — |
| `approved` or `withdrawn` → `disabled` | administrator | time | `application.disabled` | Emergency stop. In the same transaction every installation of it gains the key-disable reason `application`, and every live lease is revoked. Containers are stopped as for withdrawal. A new version is a new application |

### Installation

States: `pending_consent`, `active`, `withdrawn`, `removed`. `withdrawn` and `removed` are terminal.

| Transition | Actor | Stored | Audit | Failure and restart |
|---|---|---|---|---|
| — → `pending_consent` | the member, `active`, signed | application, schedule, workspace mode, the application key's public key once the signer returns it | `installation.created`, `key.created` | Refused unless the application is `approved`. Intent first (row with no key), then the signer creates the key, then the public key is recorded. A restart finishes a row that has no key; a key the signer made for a row the store lost is destroyed by the next reconcile, which lists the signer's keys |
| `pending_consent` → `active` | the member, signed consent | the consent request and its signature event, verbatim | `consent.recorded` | Refused unless the body names this installation's key and exactly the authorisations the node offered (by their hash, [Wire shapes](#tenant-routes)). The key is enabled at the signer before the transition is reported |
| `pending_consent` or `active` → `withdrawn` | the member, signed | time; key-disable reason `withdrawal`; every live lease revoked; every `pending` job `cancelled` | `installation.withdrawn` | [Enforcement](#enforcement-of-withdrawal-and-suspension). The key is destroyed at the signer once its disable is confirmed and no window is open |
| any → `removed` | the controller, inside Step 3a's `remove` | key marked for destruction | `installation.removed`; `key.destroyed` when done | The member is already `suspended`, so the key carries `suspension` and the gate refuses it. The key is destroyed once its disable is confirmed and no window is open, as on withdrawal; removal does not wait for that. A later generation of the same member key starts with no installations |

A suspended member's installations keep their state; their keys are disabled ([Application key](#application-key)). The administrator has no route that creates, consents to, runs or withdraws an installation.

### Grant (the node's consent record)

States: `offered`, `consented`, `withdrawn`, `cleanup_reported`.

The node cannot observe the grant. These states are what the member's client has told it, and are shown as such.

| Transition | Actor | Stored | Audit |
|---|---|---|---|
| — → `offered` | controller, at installation | the exact authorisations, rendered as Turtle, and their SHA-256 | (in `installation.created`) |
| `offered` → `consented` | the member's consent | as above | `consent.recorded` |
| `offered` or `consented` → `withdrawn` | the member's withdrawal | — | `installation.withdrawn` |
| `withdrawn` → `cleanup_reported` | the member's client, after removing the authorisations and reading the ACL back | the member's signed report | `grant.cleanup_reported` |

A withdrawn grant without a cleanup report is shown to the member by every `stratum app` command until it is reported. This is R07's "record and retry incomplete external revocations": the node records it, and the member's client retries, because only the member can sign the ACL change (Q20). A grant has no lifetime: WAC has no expiry, and none is invented (DDD:11 names a lifetime; see [Contradictions](#contradictions-in-the-design-documents)).

### Application key

Stored state per key: the public key, the installation, the owner, the origin it may sign for, and a set of disable reasons drawn from `suspension`, `application`, `withdrawal`, `restore`. A key is **enabled** when the set is empty and it is not destroyed. The store also records the signer's last confirmed state.

| Transition | Actor | Effect | Audit |
|---|---|---|---|
| created | controller, for a new installation | Signer makes the key, disabled, and returns the public key | `key.created` |
| reason added | suspend, withdraw, application disable, restore | Directory revision drops the key from `app_keys` and revokes its leases; the signer is told to disable it | `key.disabled` with the reason |
| reason removed | resume (removes `suspension` only), the owner's `resume` after a restore (removes `restore` only), approval of a `withdrawn` application does not touch keys | When the set becomes empty: signer enables, then the directory lists the key | `key.enabled` |
| destroyed | withdrawal (after disable is confirmed and no window is open), removal | Signer deletes the key file; the store keeps the public key | `key.destroyed` |

**Disable is confirmed, never assumed.** The controller retries the signer until it answers that the key is disabled and its windows closed. The signer writes the state and syncs it before it answers. After a controller restart, keys whose confirmed state differs from the stored one are sent again. A destroyed key's public key is never reused: keys are random.

**Deletion is not erasure.** The signer unlinks the key file. Earlier backups hold it until they are deleted, and on a copy-on-write filesystem the old blocks may survive until reused. This is stated, as Step 3a states it for purge.

### Job, attempt and lease

Job states: `pending`, `running`, `succeeded`, `failed`, `cancelled`, `conflict`, `skipped`. Lease states: `claimed`, `started`, `ended`, `revoked`, `expired`.

| Transition | Actor | Stored | Audit | Failure and restart |
|---|---|---|---|---|
| — → job `pending` | the scheduler, or the member's `run` | installation, period | `job.created` | One job per (installation, period): a second `run` for the same period returns the existing job |
| job `pending` → `running`, lease `claimed` | controller | lease ID, generation (attempt number), deadline, token hash; per-owner lifecycle lock held | `lease.claimed` | Refused unless the member is `active`, the installation `active`, the key enabled and the application not `disabled`, all read in the same transaction |
| lease `claimed` → `started` | controller, after the proxy holds the lease, the signer's window is open and the runner reports the container running | container name | `lease.started` | Each external step is idempotent by lease ID. A restart resumes from the last recorded step |
| lease `started` → `ended`, job → `succeeded` or `conflict` | controller, on the result the job reports through the proxy | outcome, resource path, its SHA-256 and length | `job.succeeded` or `job.conflict` | This is the acknowledgement. A result for a lease that is not current is refused and changes nothing |
| lease → `ended`, job → `pending` (attempts left) or `failed` | controller, when the container exits without a result | exit code | `lease.ended`, `job.failed` when final | At most 3 attempts per job, 30 s then 120 s apart. A job refused 507 is `failed` at once (see [What a job sees](#what-a-job-sees-from-the-gate)) |
| lease → `expired` | controller, at the deadline | — | `lease.expired` | Window closed, lease dropped from the proxy view, container stopped. Counts as an attempt |
| lease → `revoked`, job → `cancelled` | withdrawal, suspension, application disable, removal | — | `lease.revoked`, `job.cancelled` | In the transaction that causes it |
| job `pending` → `skipped` | scheduler | — | `job.skipped` | See [Schedule](#schedule) |

The token is generated in the controller, its hash stored, and the token itself passed once to the runner as the container's environment. It is never stored, logged or audited. The runner can read it back from the daemon (it can read any container's configuration), which the trust boundary table states.

A job's period result is a resource in the owner's pod at a fixed path, created with `If-None-Match: *` ([The report application](#the-report-application)). That the pod server answers 412 to such a `PUT` when the resource exists is **experiment X4**.

### Container

States as the runner reports them: `created`, `running`, `exited` (with code), `absent`. The runner names each container `stratum-<node tag>-<lease ID>`, where the node tag is the first 16 hex characters of the node's public key, and labels it with the node DID, the owner, the installation and the lease. It acts only on containers carrying its node's label, so two Compose projects can share one tenant daemon.

| Transition | Actor | Failure and restart |
|---|---|---|
| Transition | Actor | Stored | Audit | Failure and restart |
|---|---|---|---|---|
| — → `created` → `running` | runner, on the controller's create | the container name on the lease, when the runner answers | `lease.started` (with the lease) | A create for a name that exists returns that container. The runner does not begin a create whose `not_after` (below) has passed, or whose caller has disconnected |
| `running` → `exited` | the process, or the runner's stop | exit code, when read | `lease.ended` (with the lease) | Stop sends SIGTERM, waits 10 s, then SIGKILL |
| `exited` → `absent` | runner, after the controller has read the exit code | — | — | — |

Containers themselves are not audited; their lease is. Every create carries `not_after`: the controller's monotonic clock reading plus 30 s. The runner compares it with its own reading of the same clock, which is the host kernel's, since both processes run on one kernel and Docker creates no time namespace (part of **experiment X3**). A create the runner has not begun by then is refused, wherever it was queued.

**Reconcile.** At every controller start, and every 30 s, the controller lists the runner's containers, holding each owner's lifecycle lock while it acts on that owner. A container whose lease is neither `claimed` nor `started`, or not current, is stopped and removed. A `started` lease whose container is `absent` ends as an attempt without a result.

**A claimed lease whose container was never created cannot be resumed after a restart,** because the token exists only in the process that made it. Such a lease is `expired` and the job gets a new lease with a new token. An attempt counts against the limit of three only once its lease reaches `started`.

### Workspace slot

States: `free`, `assigned` (owner, generation), `wipe_pending`, `quarantined`.

**The slot itself records its owner.** The store's assignment can be wrong after a restore: workspaces are not backed up, so a restored store may show a slot `free` that holds a member's data, or assigned to someone whose data has since gone. So the runner keeps a marker for each slot outside it, at `<workspace root>/markers/<slot>`, written by the runner, naming the owner and generation, never mounted into a container. The runner mounts a slot only if the marker matches the request, and assigns a `free` slot only if it has no marker and is empty. Any mismatch moves the slot to `quarantined` and refuses the job's workspace; the administrator resolves it.

| Transition | Actor | Audit |
|---|---|---|
| `free` → `assigned` | controller, at the first job of an installation whose consent allows the workspace, for an owner with no slot; the runner checks the slot is empty and writes the marker | `workspace.assigned` |
| `assigned` → `wipe_pending` | Step 3a's `purge` (offline), recording that the owner's pod data is gone | `workspace.wipe_pending` |
| `wipe_pending` → `free` | administrator, `stratum member wipe-workspace <did>`, which the runner carries out and then deletes the marker | `workspace.wipe.begun`, `workspace.wipe.done` |
| any → `quarantined` | runner, on a marker or emptiness mismatch | `workspace.quarantined` |
| `quarantined` → `free` | administrator, `wipe-workspace --slot <slot> --quarantined`, after reading what the marker names | `workspace.wipe.begun`, `workspace.wipe.done` |

**The wipe runs as the slot's owner.** The runner's own process cannot delete the job's files: it has no capabilities, and the files belong to container user 65532. So the runner starts a one-off container from its own image, as user 65532, network `none`, read-only root, with only that slot mounted, which deletes the contents and exits. The emptiness check before assignment runs the same way.

No background process wipes a slot. Suspension keeps the slot and its contents. Removal keeps them. Re-admission of the same key under a new generation is refused 409 `workspace_present` while that key's old slot is `assigned` or `wipe_pending`, as Step 3a refuses it while pod data is present. With every slot assigned, an installation that asks for the workspace runs without one and the job sees no `/workspace`; the owner's `GET` of the installation says so. Wiping deletes the slot's contents by descriptor, relative to the slot's root, never following a link and never crossing a mount point, and can be run again after a crash.

## Enforcement of withdrawal and suspension

### What each part stops, and its bound

Withdrawal and suspension both act on four places. Each has its own bound, derived from its own numbers.

| Place | What it refuses | When it starts refusing | Fallback if the node cannot reach it |
|---|---|---|---|
| Gate | Every request signed by the key (withdrawal), or by any key of the member and any request to their pod (suspension) | When it applies the revision that drops the key or suspends the member | 335 s: the 300 s lease, plus the 30 s longest poll and 5 s reconnect (Step 3a). Then 503 on every pod route |
| Proxy | Every request on a revoked lease | When it applies the revision that drops the lease | 335 s, by the same arithmetic: the proxy polls with the same 300 s lease, 30 s wait and 5 s reconnect cap. Then it refuses every lease request with 503 |
| Signer | Every signature for the key | When it has written the disable | None. Until confirmed, the other places carry the bound |
| Runner | — (it stops containers) | When the containers are stopped | None. See below |

**Authorisation is bounded at 335 s whatever fails.** A request needs both the gate and, for an application, the proxy; each refuses within 335 s of the commit even if the controller, signer and runner are all down.

**Stopping containers has no bound when the runner or the tenant daemon is down.** The contract does not claim one. What holds meanwhile: the container has no network; its lease socket refuses (the proxy) or is gone; the gate refuses its key; its CPU, memory and PIDs stay limited. It can burn its own allowance and write its `/tmp` and, if allowed, its workspace slot. It cannot reach any pod.

### What `enforced` means

- **For a withdrawal** of installation I: `enforced` when all of these hold, observed after the commit:
  1. the gate has polled in the current epoch holding a revision at or after the one that dropped I's key, or 335 s have passed since the later of the controller's start and its last directory answer;
  2. the proxy has, likewise, by its own poll, or 335 s by its own last answer;
  3. the signer has confirmed I's key disabled and its windows closed;
  4. I is [stopped](#what-stopped-means).
- **For a suspension** (Step 3a): Step 3a's condition, and 2 to 4 for every installation of the member, with "stopped" taken over the member.

**Archive and remove wait for authorisation only.** Step 3a's `archive` requires the suspension `enforced`, and `remove` follows it. In Step 3b they require Step 3a's gate condition and the proxy part (conditions 1 and 2), not `keys` or `work`: with both refusing, nothing new reaches the pod, and archive still pauses and drains writes at the gate. A down signer or runner therefore does not block archive or removal. Removal marks the member's keys for destruction; each is destroyed, as on withdrawal, once its disable is confirmed and no window is open.

Each part is also reported on its own: `GET /members/{pk}` and the owner's `GET /installations/{id}` show `authorisation` (`enforcing`, `enforced`), `keys` (`disabling`, `disabled`) and `work` (`stopping`, `stopped`). `enforced` is their conjunction. Enforcement is not stored, as in Step 3a: after a controller start each part is recomputed from new polls, a fresh query of the signer, and a runner list taken under the rule below.

A resume that ends a suspension ends its enforcement record; a later suspension starts again at `enforcing`. Withdrawal is terminal, so its record ends only when it is `enforced`.

### What stopped means

A list proves a scope stopped only if no create that could still land is missing from it. Three rules make that true:

1. **Creates and stops for one owner are serialised in the controller.** The controller holds a per-owner lock from the lease check before a create until the runner answers, and the enforcement worker holds the same lock while it stops and lists. Either the create finishes first and the stop kills it, or the stop goes first and the create's lease check, made under the lock, sees the lease revoked and sends nothing.
2. **The runner serialises calls per owner, in arrival order,** and a list for an owner waits for any create for that owner it has begun.
3. **After a controller start,** the lock's memory is gone, and a create sent by the previous process may still sit at the runner, possibly unread in its socket. Its `not_after` was set by the sender, at most 30 s after it was sent, and so at most 30 s after the previous process died. The runner refuses to begin a create past its `not_after`, however late it reads it. So after a start, `work` is `stopping` until a list that began at least 30 s after the start shows the scope empty. The disconnect check alone does not close this: a request read from the buffer after its sender died may still look complete.

Rule 3 makes the earliest `stopped` after a restart 30 s, plus the stop itself.

### A request in flight through the proxy

| Where the request is when the revision lands | Outcome |
|---|---|
| Not yet checked by the proxy | Refused 403 `lease_revoked` |
| Body arriving at the proxy | The proxy checks the lease again after the body, before asking the signer: refused 403 |
| Signed, sent to the gate, before the gate's body check | The gate checks the key again after the body, under the permit lock (Step 3a's second test, extended to application keys): refused 403 if the gate holds the revision |
| Forwarded by the gate to the pod server | Runs to its end. The pod server's work is bounded by the gate's 60 s upstream deadline. Its effect can land after `enforced` |

So after `enforced`, at most the requests holding a gate write permit are still running, each for at most 60 s after it was forwarded. This is Step 3a's meaning of `enforced`; archive keeps using the gate's drain for anything that needs writes to have ended.

### Withdrawal, step by step

The member runs `stratum app withdraw <installation>`.

1. The client sends the signed withdrawal. The controller commits: installation `withdrawn`, reason `withdrawal` on the key, every live lease `revoked`, every pending job `cancelled`, and a new directory revision. It answers with `authorisation: "enforcing"`.
2. The gate and the proxy pick up the revision by long poll. From then on the job's next proxy request is refused 403 `lease_revoked`.
3. The enforcement worker tells the signer to disable the key, and stops the installation's containers under the rules above.
4. The client rewrites each granted container's ACL without the installation's authorisations, reads it back, and reports cleanup. If the client is interrupted, `stratum app cleanup` finishes later; the node shows the cleanup as pending until then.

The partly written output of a cancelled job stays in the member's pod; the node cannot delete it and does not try. The cancelled period is not retried.

### Suspension, the steps it gains

Step 3a's suspend commits the member's state and a directory revision. In the same transaction Step 3b adds: reason `suspension` on every key of the member, every live lease of theirs `revoked`, every pending job `cancelled`. Then the enforcement worker disables the keys at the signer and stops the member's containers. A gate holding the revision already refuses the member's application keys before the signer acts, because the gate admits an application key only while its owner is `active`.

**Resume** removes the reason `suspension` from each of the member's keys. A key with no other reason is enabled again. A key withdrawn during the suspension stays withdrawn. Jobs cancelled during the suspension stay cancelled. The schedule's ordinary rule then applies ([Schedule](#schedule)): the latest ended period runs, and earlier ones without a job are `skipped`.

## Fixed design choices

### Custody: the signer behind sockets

- **One process holds every node-held key.** The node key moves from the `state` volume to a `keys` volume that only the signer mounts. The controller asks the signer for every signature it needs (backup manifest, restore proof, archive manifest) and for the encrypted keystore export.
- **Two sockets, two purposes.** `signer-admin.sock` serves the controller: create, enable, disable and destroy keys, open and close windows, node signatures, export, and signing challenges for `verify-restore`. `signer-app.sock` serves the proxy: one operation, sign a NIP-98 request as an application key. Neither socket serves the other's operations.
- **The signer checks what it signs.** It signs as an application key only if the key is enabled, a window is open for it, the method is `GET`, `HEAD`, `PUT` or `DELETE`, the URL is the key's recorded origin followed by a path that passes the gate's path grammar (Step 2) and lies in `/pods/<owner>/` of the key's owner, the path does not name an ACL, and the payload hash is 64 lower-case hex digits. It sets `created_at` from its own clock. It returns the `Authorization` value. It builds the event itself: kind 27235, one `u`, one `method`, one `payload` tag. The proxy cannot add tags.
- **Purpose separation stays.** Node signatures keep their fixed kinds and domain tags (the existing table in `stratum-signer`). An application key signs two things only: NIP-98 requests on `signer-app.sock`, and restore-proof challenges on `signer-admin.sock` for `verify-restore`, under the existing restore-proof kind and tag. The node key never signs a NIP-98 request.
- **Windows live in memory.** A signer restart closes every window. The controller notices the signer's new boot identifier on its next call and opens the windows of current leases again. This fails closed.
- **Keystore version 2.** A directory of files, one per key, each in the version 1 format (header, suite, hex secret), named by public key, mode `0600`, plus one state file per application key (installation, owner, origin, enabled or disabled). Written and synced like version 1. The signer refuses a version it does not know. It is plaintext at rest, as version 1 is; the protection is the volume and mode, and the backup export is `age` with post-quantum recipients only (D14). No new envelope or wrapping is defined.
- **Moving the key is a one-off.** A profile-gated `keymove` service, with no network, moves the version 1 keystore from `state` into `keys` as version 2: exclusive create in `keys`, sync, check the bytes, then unlink from `state`, then sync. Run twice it changes nothing. The controller refuses to start while a keystore file is still in `state`.

### The pod proxy

- **One process, one socket per lease.** This meets "per-lease proxy" (ADR D05) with one process: each lease has its own socket and token. The proxy refuses a token presented on another lease's socket.
- **What a job may send.** HTTP/1.1 on the lease socket. `GET`, `HEAD`, `PUT`, `DELETE` on `/pods/<owner>/<path>`, and `POST /_lease/v1/result`. Every request carries `Authorization: Bearer <lease token>`. The proxy runs Step 2's request grammar, then refuses: a token that does not match (401), a lease not current (403 `lease_revoked`), a path not inside one of the manifest's containers or naming an ACL (403 `outside_grant`), a method the manifest does not declare for that container (405), a body over the manifest's `max_body_bytes` or `limits.max_pod_body_bytes`, whichever is smaller (413).
- **It parses, then builds, like the gate.** Upstream it sends the method, path, the job's body and only `Content-Type`, `If-Match` and `If-None-Match` from the job, with `Host` the canonical origin's authority and the `Authorization` the signer returned. Nothing else the job sent goes upstream. From the gate's answer it relays status, `Content-Type`, `Content-Length`, `ETag` and the body; nothing else.
- **It holds the whole body before signing.** The pod server requires the `payload` tag whenever a body is present ([solid-pod-rs-facts.md](../evidence/step-2/solid-pod-rs-facts.md), NIP-98 section), so the proxy hashes the whole body before it asks the signer. Bodies are held in memory, never on disk. The bounds: per request the size limit above; at most 2 requests in flight per lease and 16 in all; a total body budget of 128 MiB, beyond which a request is 503 `busy` before its body is read; a body must arrive within 60 s, or the request is 408.
- **Two checks, like the gate.** The lease is checked when the head arrives and again after the body, before the signer is asked.
- **No retries.** The proxy sends each signed request once. The pod server refuses a replayed event, so a retry needs a new signature, which is the job's decision ([What a job sees](#what-a-job-sees-from-the-gate)).
- **Its share of the gate is bounded.** Application traffic can hold at most 16 of the gate's 256 connections and 128 MiB of its 512 MiB body budget (Step 2). The gate's replay cache holds 65,536 events, each kept 60 s past its `created_at`, and refuses every new signed request when full (Step 2, E2.13; `DEFAULT_REPLAY_CAPACITY` in `stratum-gate`). So the signer also limits application signatures: at most 20 a second per key and 100 a second in all, answered 429 `rate_limited` beyond. At 100 a second, and with `created_at` set by the signer, application events can hold at most about 6,000 entries, under 10% of the cache. The limit is in the signer so that a compromised proxy cannot exceed it. How the pod server's own replay guard behaves when full is not known (open question O3).
- **A job that stops reading is closed.** The proxy relays the response under the gate's rule: a job that reads nothing for 10 s is disconnected.
- **The lease view is a long poll, and a lease.** The proxy asks the controller on `proxy.sock`, as the gate asks on `gate.sock`: its boot identifier, epoch and applied revision; a 30 s wait; each answer renews a 300 s lease; reconnect backoff capped at 5 s. With the lease run out it refuses every job request with 503 `lease_expired`. The controller accepts exactly one proxy boot identifier while one is live, as Step 3a does for the gate.
- **The proxy reports results.** `POST /_lease/v1/result` is forwarded to the controller on `proxy.sock` synchronously. The job sees the controller's answer. A result for a lease that is not current is 409.

### The gate: application keys

- **The directory gains `app_keys`.** It lists only enabled keys whose owner is `active` and whose application is not `disabled`, each with its owner. A key not listed is refused.
- **Decision 6 gains one branch.** If the author is not a member and is a listed application key, it is admitted only if the pod in the path is its owner's, the path does not name an ACL (`*.acl`, the root ACL), and the route is a pod route. Otherwise 403 `app_forbidden`. An application key on an admission or tenant route is 403. An application key is never treated as a member: decisions 8 and 9 still test the owner.
- **Step 3a's second test after the body includes the application key:** under the permit lock the gate re-reads whether the key is still listed.
- **A Step 3a gate is expected to refuse application keys.** The Step 2 gate ignores unknown members of the answer (the Step 3a review found this for `over_quota`, D05) and refuses a key in no member list with 403. Whether the Step 3a gate, now being built, keeps that parser is for E3b.9 to confirm against the built gate. Nothing relies on it: the gate is upgraded before the controller lists any key.

### What a job sees from the gate

An application's write passes every Step 2 and Step 3a gate rule. The report application, and the SDK, react as follows; another application should do the same, and the proxy and gate refuse it anyway.

| Answer | Cause | What the job does |
|---|---|---|
| 503 `writes_paused` | backup or archive pause | Retry with a new request after 2, 4, 8, 16, 30, 30 … s, until 60 s before the lease deadline, then exit non-zero |
| 503 `busy`, `lease_expired`, `pod_unavailable`, 502, 504 | proxy or gate pressure, outage | Same as above. After 502 or 504 the outcome is unknown: the retry is the same conditional `PUT`, which either creates or finds the resource |
| 507 `insufficient_storage` | pod volume low (Step 2) or owner over quota (Step 3a) | Exit at once with the result `insufficient_storage`. The controller marks the job `failed` without further attempts; the next period tries again |
| 403 `lease_revoked`, `app_forbidden`, `outside_grant`, 401 | withdrawn, suspended, misconfigured | Exit at once. The controller records the job as `cancelled` if its lease was revoked, else `failed` |
| 403 from the pod server | the grant is missing or narrower than the manifest | Exit with the result `not_granted`; job `failed`. The owner sees it |
| 412 on the result `PUT` | the period's result exists | The idempotency path below |

### Containers and limits

- **The runner builds every create itself.** The controller sends: lease ID, owner, installation, image ID, the limits, the lease token and the job's fixed environment (`STRATUM_LEASE_TOKEN`, `STRATUM_POD`, `STRATUM_INSTALLATION`, `STRATUM_PERIOD`), and the workspace mode and slot if any. The runner refuses any other environment name, an image ID not present on the tenant daemon, a limit above its own configured ceiling, a lease ID that is not 32 lower-case hex digits and a slot name outside its configured list. It never relays a Docker API call.
- **The profile is fixed in the runner's code:** user `65532:65532`; read-only root filesystem; every capability dropped; `no-new-privileges`; network mode `none`; no devices; not privileged; IPC private; PID namespace private; logging off; restart policy none; the daemon's default seccomp profile; a tmpfs at `/tmp` with `size=` the manifest's `tmp_bytes`, `noexec`, `nosuid`, `nodev`; the lease directory bind-mounted read-only at `/run/stratum`; the workspace slot bind-mounted at `/workspace`, read-only or read-write as the consent says, or nothing.
- **Limits and how each is enforced.**

| Limit | Docker setting | Enforced by | Under rootless | Status |
|---|---|---|---|---|
| CPU | `NanoCpus` from `cpus` | the `cpu` controller, `cpu.max` | Works only with cgroup v2 and systemd, and the `cpu` controller is not delegated to a user by default; root adds a delegation drop-in (facts §5.2) | Host change, **experiment X1** |
| Memory | `Memory` from `memory_bytes`; `MemorySwap` equal to it, so no swap | `memory.max`; tmpfs pages are charged to the container's memory | `memory` is delegated by default (facts §5.2) | **experiment X1** |
| Processes | `PidsLimit` from `pids` | `pids.max` | `pids` is delegated by default (facts §5.2) | **experiment X1** |
| Scratch space | tmpfs `size=` | the tmpfs, and memory | — | Charged to memory, so bounded twice |
| Writable layer | none: the root filesystem is read-only | — | `--storage-opt size=` is "very probably" unavailable rootless: facts §5.4 says this is inferred from source, not run. The contract does not use it | — |
| Workspace | the slot's filesystem | the host's filesystem ([Workspace storage](#workspace-storage)) | Independent of the daemon | **experiment X5** |
| Run time | the manifest's `timeout_secs` | the runner's stop at the deadline, and the lease's expiry at the proxy | — | — |

- **Limits are checked on the cgroup, not on the flag.** Facts §5.2 says the flags work only with cgroup v2 and systemd. It does not say what the daemon does with a limit whose controller is not delegated, and it may accept the flag and not apply it. So after start, before the lease becomes `started`, the runner reads the container's `cpu.max`, `memory.max` and `pids.max` (located through the container's init process, from `/proc/<pid>/cgroup` in the daemon's namespace) and compares them with what it asked for. If any is missing or different it kills the container and the attempt fails with `limits_not_applied`. The runner also refuses to start at all if the tenant daemon does not report cgroup version 2. How the runner reads those files from inside its own container is **experiment X1**.
- **Default limits and ceilings.** The manifest names each limit; approval refuses a value above the node's ceiling, and so does launch, in case the ceiling was lowered since. Defaults if the manifest omits one: 1 CPU, 512 MiB, 128 processes, 64 MiB scratch, 600 s. Ceilings (configuration): 4 CPUs, 4 GiB, 512 processes, 1 GiB scratch, 3600 s. At most `runner.max_concurrent_jobs` (default 4) containers run at once; a job beyond that stays `pending`.

### Workspace storage

- **A workspace is a bind-mounted host directory,** not a Docker named volume. Facts §5.4 finds no size limit a rootless daemon can apply to a volume (inferred, not run), so the limit comes from the host's filesystem, and root prepares it.
- **Slots are prepared ahead.** Root prepares `storage.workspace_slots` slots, one per possible member (default `membership.max_tenants`), each with the limit `limits.workspace_bytes_per_tenant`. The node assigns them; it never creates or resizes one. This avoids a root action at each admission.
- **Two mechanisms; the owner chooses one.** Both meet "a full workspace fails that member's writes only". What each costs is under [Owner decisions](#owner-decisions).
  - **btrfs subvolume with a quota group limit.** Each slot is a subvolume; root sets a limit on its quota group. Requires quotas enabled on the whole filesystem.
  - **A fixed-size disk image per slot.** Each slot is a file of exactly the limit, preallocated, in a directory with copy-on-write turned off, formatted ext4 and loop-mounted by a mount unit root writes. The limit is the filesystem's size.
- **The runner checks what it can.** At assignment, and before each mount, the runner checks that the slot is a mount point (image) or a subvolume (btrfs) under the workspace root, owned by the container user's host UID. For an image, it also checks that the filesystem's usable space when empty matches the configured limit within a tolerance the build lead fixes from experiment X5 (ext4's own metadata takes some of the file). For btrfs it cannot read the quota group without privilege; the trial measures it instead (**experiment X5**).
- **Workspaces are not backed up,** as agent-runtime.md says, and are not in Step 3a's archive. The client says so the first time a member allows the workspace.

### Catalogue, manifest, consent

- **The image is loaded by the administrator** into the tenant daemon from the host shell, as `<tenant daemon user>`. Approval records the image ID the runner reports. The runner refuses to create a container from any image ID that is not approved and present. "The same image for two members" means the same image ID.
- **An image may not declare volumes.** Docker gives each `VOLUME` an anonymous writable volume on the daemon's data root, with no size limit, even under a read-only root filesystem. Approval reads the image's configuration through the runner and refuses an image with any `Volumes` entry; the runner refuses it again at create.
- **The manifest** is JSON, with unknown members refused: `name`, `version`, `image_id`, `profile` (`"job"` only), `containers` (one to eight entries of `{"path": str, "modes": ["Read"] | ["Read","Write"], "operations": [...]}`), `workspace` (`"none"`, `"read"` or `"write"`: the most the application may be given), `max_body_bytes`, and `limits` (`cpus`, `memory_bytes`, `pids`, `tmp_bytes`, `timeout_secs`).
- **Manifest validation** refuses: a mode other than `Read` or `Write` (so no `Control` and no `Append`); a path that is empty, not relative, does not end in `/`, contains an empty, `.` or `..` segment, fails the gate's path grammar, names an ACL, or starts with `profile/`; an operation not in `GET`, `HEAD`, `PUT`, `DELETE`; `PUT` or `DELETE` on a container without `Write`; two entries for one path; a limit above the ceiling. This is R05's "reject … undeclared capability, `acl:Control` delegation".
- **The offered grant.** For each container `C` the controller renders one authorisation: agent the application key's `did:nostr`, `acl:accessTo` and `acl:default` `<C>`, the manifest's modes. The client is given these as Turtle with their SHA-256.
- **The client previews, writes and reads back.** For each `C` the client reads the ACL that governs `C` now (its own, or the nearest ancestor's with `acl:default`). It builds `C`'s new ACL: the governing ACL's authorisations that apply to `C`, retargeted to `C` (so nobody loses access by inheritance being replaced), the owner's authorisation with Read, Write and Control (the pod server refuses an ACL that removes it; [profile-spike.md](../evidence/step-3/profile-spike.md), Q2), and the offered authorisation. It prints the diff, the owner, the application, its version and the image ID, and asks. It writes `C.acl` conditionally, with `If-Match` and the ETag it read (or `If-None-Match: *` if `C` had no ACL of its own), so that a concurrent install or withdrawal from another device is refused with 412 rather than overwritten; on 412 it starts again from the read. It then reads `C.acl` back and compares the parsed statements with what it wrote. Only if every container matches does it send consent. That the pod server grants an application key access to `C`'s children through `acl:default` is **experiment X7**.
- **Withdrawal edits, it does not delete.** The client removes only the installation's authorisation from each `C.acl`, writes it with `If-Match`, and reads it back. It leaves the rest of `C.acl` as it is. That the pod server honours `If-Match` and `If-None-Match` on an ACL `PUT` is **experiment X9**.

### Schedule

- **A schedule is an interval.** `schedule_secs` is 0 (manual only) or between 300 and 604800. The anchor is the activation time rounded down to a multiple of the interval, in seconds since the Unix epoch. Period `n` covers `[anchor + n·i, anchor + (n+1)·i)` and its job becomes eligible when it ends.
- **Only the latest ended period runs.** When the scheduler finds several ended periods without a job, it creates the latest and records the others `skipped`. So a controller that was down, or a member who was suspended, does not cause a burst.
- **A manual run names its period.** `stratum app run <installation> --period <n>` creates the job for period `n` if none exists; it is how the crash tests get a fixed period. Manual runs use the same key, so they collide with scheduled ones by design.
- **The controller owns the clock** (scope.md:121). Tests drive it.

### The report application

- **`stratum-report`** is built from this repository into an image, unpublished, using `stratum-node-sdk` as a path dependency. Its manifest grants `Read` on `reports-input/` and `Read`, `Write` on `reports/`.
- **What it does.** It reads the listing of `reports-input/` through the proxy, and writes `reports/<installation>-<period>.json` with `If-None-Match: *`. The body names the installation, the period, the period's start and end, and the SHA-256 and length of the listing it read.
- **Idempotency.** On 412 it reads the existing resource. If its `installation` and `period` match, the result is `existing`, whatever the rest says (the input may have changed between attempts). If they do not, or it does not parse, the result is `conflict`. It reports `created`, `existing` or `conflict` with the resource's SHA-256 and length, then exits 0.
- **A test mode** controlled by a file in `reports-input/` makes it pause between its read and its write, so a withdrawal can land mid-flight. The pause is part of the image, approved like the rest.

### Restore

- **Leases do not survive a restore.** A restored store's `claimed` and `started` leases are expired at the first start after the restore, and their jobs return to `pending` or `failed` by the attempt count.
- **Application keys come back disabled.** Restore adds the reason `restore` to every key in the restored keystore. A key is enabled again only by its owner's signed `resume` of the installation. This is the [recommended choice](#owner-decisions); the alternative is to restore the keys' states as the backup held them.
- **The store and the keystore are taken together.** Keys are created and destroyed only under the controller's writer lock, which a backup holds while it snapshots the store and asks the signer for the export, so a backup never names a key its keystore lacks or the reverse.
- **`verify-restore`** checks that the store's undestroyed keys and the restored keystore's keys are the same set, answers a signing challenge with the node key and with every application key (R10, D08), and prints every installation with its owner, state and key reasons, so the administrator can see what the backup held.
- **Grants come back with the pod data.** A restored pod holds the ACLs the backup held, including grants withdrawn since. This is Step 3a's accepted limit, extended; disabled keys are what stops them taking effect.

## Wire shapes

Conventions are those of Steps 1, 2 and 3a. Every `POST` takes an `operation_id` bound to action, target, generation and body, as Step 3a defines. Every socket below speaks HTTP/1.1 with JSON bodies, like `gate.sock`.

### Directory (`gate.sock`), changes

The answer gains `"app_keys":[{"pk":hex,"owner":hex}]`: enabled keys only, as defined above. Absent means empty. Every change to the list is a new revision.

### Proxy socket (`proxy.sock`, new, in the `proxy-run` volume)

| Route | Serves |
|---|---|
| `GET /internal/v1/leases?proxy=<boot>&epoch=<e>&after=<rev>&wait=<s>` | `{"epoch":hex,"rev":int,"lease_secs":300,"canonical_origin":str,"leases":[{"lease":hex,"token_sha256":hex,"installation":str,"app_pk":hex,"owner":hex,"deadline":int,"max_body_bytes":int,"containers":[{"path":str,"modes":[str],"operations":[str]}]}]}`. Answers as `gate.sock` does |
| `POST /internal/v1/results` | Body: `{"lease":hex,"outcome":"created"\|"existing"\|"conflict"\|"insufficient_storage"\|"not_granted","resource":str\|null,"sha256":hex\|null,"length":int\|null}`. 200 `{"job":str,"state":str}`; 409 if the lease is not current |

### Lease socket (`<lease bridge>/<lease>/pod.sock`)

Pod routes as above. `POST /_lease/v1/result` with the body above minus `lease`. New refusals: `lease_revoked` 403, `outside_grant` 403, `busy` 503.

### Signer sockets

`signer-admin.sock`:

| Route | Body | Answer |
|---|---|---|
| `POST /v1/keys` | `{"installation":str,"owner":hex,"origin":str}` | `{"pk":hex,"boot":hex}`; the key starts disabled |
| `POST /v1/keys/{pk}/enable`, `/disable`, `/destroy` | `{}` | `{"pk":hex,"state":str,"boot":hex}` after the state is synced |
| `POST /v1/keys/{pk}/window` | `{"lease":hex,"until":int}` | `{"boot":hex}` |
| `DELETE /v1/keys/{pk}/window/{lease}` | — | `{"boot":hex}` |
| `GET /v1/keys` | — | `{"boot":hex,"keys":[{"pk":hex,"installation":str,"owner":hex,"state":str,"windows":int}]}` |
| `POST /v1/node/sign` | `{"purpose":"backup_manifest"\|"restore_proof"\|"archive_manifest", ...}` | the signed event |
| `POST /v1/challenge` | `{"pk":hex\|"node","challenge":hex}` | the restore-proof event signed by that key |
| `POST /v1/export` | `{"recipients":[str]}` | the `age` ciphertext of the whole keystore, to post-quantum recipients only |

`signer-app.sock`:

| Route | Body | Answer |
|---|---|---|
| `POST /v1/nip98` | `{"pk":hex,"method":str,"url":str,"payload_sha256":hex}` | `{"authorization":"Nostr <base64>"}`, or 403 `key_disabled`, `no_window`, `outside_pod` |

### Runner socket (`<runner bridge>/runner.sock`)

| Route | Answer |
|---|---|
| `GET /v1/info` | `{"boot":hex,"node":did,"daemon":{"version":str,"cgroup_version":int,"cgroup_driver":str},"images":[str],"slots":[{"slot":str,"kind":"image"\|"btrfs","bytes":int\|null}]}` |
| `POST /v1/containers` | body as under [Containers and limits](#containers-and-limits); `{"name":str,"state":str,"limits_applied":bool}` |
| `POST /v1/containers/{lease}/stop` | `{"state":str,"exit_code":int\|null}` |
| `POST /v1/owners/{pk}/stop` | `{"remaining":[{"lease":hex,"state":str}]}` |
| `GET /v1/containers?owner=<pk>` | `{"containers":[{"lease":hex,"owner":hex,"installation":str,"state":str,"exit_code":int\|null}]}` |
| `DELETE /v1/containers/{lease}` | `{}` |
| `POST /v1/slots/{slot}/wipe` | `{"slot":str,"entries_removed":int}` |

### Administrator routes (loopback API, signed)

| Route | Does | Answers |
|---|---|---|
| `POST /api/v1/applications` | Approves. Body: `manifest` | `{"application":str,"state":"approved","image_id":str}` |
| `GET /api/v1/applications` | Lists | each with state, manifest and installation count |
| `POST /api/v1/applications/{id}/withdraw`, `/approve`, `/disable` | Transitions | `{"state":str}` |
| `GET /api/v1/installations` | Lists every installation: owner, application, state, key reasons, job counts by state, grant state. No result bodies | — |
| `POST /api/v1/members/{pk}/wipe-workspace` | `wipe_pending` → `free` | `{"slot":str,"entries_removed":int}` |
| `GET /api/v1/members/{pk}` | gains `authorisation`, `keys`, `work`, `workspace` (slot state, never contents) | — |

### Tenant routes (through the gate, signed by the member)

The gate forwards `/api/v1/catalogue` and `/api/v1/installations…` to `tenant.sock` after checking that the requester is an `active` member (403 `suspended` for a suspended one), with the 64 KiB body limit of admission routes. The controller verifies the signature itself and refuses any key that is not the installation's owner, the administrator's included.

| Route | Does | Answers |
|---|---|---|
| `GET /api/v1/catalogue` | Approved applications and their manifests | — |
| `POST /api/v1/installations` | Body: `application`, `schedule_secs`, `workspace` (no more than the manifest allows) | `{"installation":str,"app_did":did,"grant":{"turtle":str,"sha256":hex},"state":"pending_consent"}` |
| `POST /api/v1/installations/{id}/consent` | Body: `grant_sha256` (must equal the offered one), `read_back: true` | `{"state":"active"}` |
| `POST /api/v1/installations/{id}/run` | Body: `period` | `{"job":str,"state":str}` |
| `POST /api/v1/installations/{id}/withdraw` | | `{"state":"withdrawn","authorisation":"enforcing"}` |
| `POST /api/v1/installations/{id}/cleanup` | Body: `read_back: true` | `{"grant":"cleanup_reported"}` |
| `POST /api/v1/installations/{id}/resume` | Removes the `restore` reason only | `{"keys":str}` |
| `GET /api/v1/installations`, `GET /api/v1/installations/{id}`, `GET /api/v1/installations/{id}/jobs` | The owner's own; enforcement parts and grant state as above | — |

**New error codes:** `app_forbidden` 403, `lease_revoked` 403, `outside_grant` 403, `key_disabled` 403, `no_window` 403, `outside_pod` 403, `busy` 503, `rate_limited` 429 (signer), `application_unavailable` 409, `image_has_volumes` 409, `limits_not_applied` (job outcome), `workspace_present` 409, `image_absent` 409.

### Configuration added

`runner.max_concurrent_jobs` (default 4), `limits.job_max_cpus` (4), `limits.job_max_memory_bytes` (4 GiB), `limits.job_max_pids` (512), `limits.job_max_tmp_bytes` (1 GiB), `limits.job_max_timeout_secs` (3600), `storage.workspace_slots` (default `membership.max_tenants`), `limits.workspace_bytes_per_tenant` (default 10 GiB; must equal what root prepared, checked by the runner for images and by the trial for btrfs). Each changes the public configuration hash, as in Step 2. Host paths are not configuration of the node: the bridge directories and the workspace root are mounted by the Compose files.

### Store

Schema version 4 (Step 3a is 3). New tables: `application`, `installation`, `grant_record`, `app_key` (with its reason set and confirmed state), `job`, `lease`, `workspace_slot`. Each step of the migration writes its literal version, existing audit records are kept byte for byte, and one `store.migrated` entry is appended, as Step 3a requires. A Step 3a binary refuses a version 4 database without changing it.

## Gate decisions, changes to Step 3a's list

- Step 1, the allow-list: also `/api/v1/catalogue` and `/api/v1/installations` and below, forwarded to `tenant.sock` like admission routes, with the 64 KiB limit; a requester who is not an `active` member is 403 before forwarding.
- Step 6: an author that is a listed application key is admitted only on a pod route, only on its owner's pod, and only on a path that names no ACL; otherwise 403 `app_forbidden`. An application key's owner must be `active`; that is already a condition of being listed.
- Step 9, after the body, under the permit lock: an application author must still be listed.
- Nothing else changes. An application's request takes a write permit, an event in the replay cache and a share of the body budget like any other.

## Expectations

| ID | Expectation | Check |
|---|---|---|
| E3b.1 | The signer runs as its own process with no network and serves exactly the operations listed on each of its two sockets; an operation sent to the other socket is 404. It signs as an application key only within the stated checks, and builds the event itself. | Signer tests: a refusal table for a disabled key, no window, a window for another lease ended, another owner's pod, an ACL path, `../` and `%2e` in the path, another origin, a fifth method, a bad payload hash; each refused and nothing signed. A test that the event has exactly kind 27235 and the three tags and a `created_at` from the signer's clock. |
| E3b.2 | Disable is written and synced before the signer answers; a signer killed after answering still has the key disabled on restart. Windows do not survive a signer restart, and the controller reopens current leases' windows on seeing a new boot identifier. | Kill-point test at each write. Restart test with a lease running: signing refused until reopened, then accepted. |
| E3b.3 | `keymove` moves a version 1 keystore into `keys` as version 2, and a second run changes nothing; the controller refuses to start while a keystore is in `state`. A keystore of an unknown version is refused. | Tests on a fixture keystore, killed at each step. |
| E3b.4 | Backup asks the signer for the keystore export, encrypted to post-quantum recipients only; the controller never holds a key. `verify-restore` answers a challenge with the node key and every application key and prints every installation. After a restore every key carries the reason `restore`, every lease is expired, and only the owner's `resume` enables a key. | Backup and restore tests with two installations; a check that the controller's memory and logs never contain key bytes (the E1.12 secret search, extended to the signer's files). |
| E3b.5 | Approval refuses each manifest in the validation list and an image ID the runner does not report; it accepts a valid one. Withdraw, approve again and disable behave as the table says; disable revokes leases and adds the reason `application`. | Controller tests with a refusal table; end-to-end disable with a job running. |
| E3b.6 | Only the member can create, consent to, run, withdraw, clean up or resume an installation. The administrator's key is refused on another member's installation, and no administrator route does any of these. A suspended member's tenant routes are 403 `suspended`. | Controller tests with the administrator's key, another member's key, an application key and a suspended member; route inventory test listing every administrator route. |
| E3b.7 | `stratum app install` shows the diff, the owner, application, version and image ID; writes each container's ACL with the owner's control and the inherited authorisations retargeted; reads it back; and sends consent only if every read-back matches. A mismatch sends nothing and says which container. | Client tests with a stub pod; end-to-end against the real pod server with a pre-existing grant to another member on the pod root, which must survive the install. |
| E3b.8 | Through the real gate and pod server, an installation can read `reports-input/` and write `reports/`, cannot write `reports-input/`, cannot read the pod root or `profile/`, cannot read or write any ACL, and cannot reach another member's pod even where that member's ACL names the application key. | End-to-end with a direct-signing test harness that holds an application key (so the gate and pod server are tested without the proxy), and the same through the proxy. |
| E3b.9 | The gate admits an application key only as stated, and re-checks it after the body. A Step 3a gate refuses every application request 403 and keeps serving members. | Gate tests for each branch, both before and after the body; a compatibility test with a Step 3a gate fixture. |
| E3b.10 | The proxy refuses, without asking the signer: a missing or wrong token, a token from another lease's socket, a revoked lease, a path outside the grant or naming an ACL, an undeclared method, an oversize body, and a body slower than 60 s. It forwards only the stated fields, signs after the body, sends once, and relays only the stated response fields. | Proxy tests with a scripted signer and gate recording what they received. |
| E3b.11 | The proxy's budget, per-lease and total concurrency limits hold; beyond them it answers 503 `busy` before reading a body. Application traffic cannot take more than 16 connections or 128 MiB of the gate's budget while a member's write runs. | Proxy load test; end-to-end with a member writing during an application flood. |
| E3b.12 | The proxy's view is a lease: with the controller stopped, job requests continue until the view's lease runs out, then 503 `lease_expired`. A second proxy boot identifier is refused while the first is live. | Proxy and controller tests with a controlled clock. |
| E3b.13 | The runner creates exactly the fixed profile. For a started container, the daemon's inspect output matches an expected list exactly: user, `ReadonlyRootfs`, `CapDrop` and `CapAdd`, security options, `Privileged` false, no devices, `NetworkMode` `none`, mounts (only the lease directory read-only and, when allowed, the slot), tmpfs, `Memory`, `MemorySwap`, `PidsLimit`, `NanoCpus`, log driver `none`, restart policy. Any extra or missing entry fails. | Runner test against a fake backend; the same comparison against the real tenant daemon in the host trial. |
| E3b.14 | The runner refuses: an image ID that is not present, an extra environment name, a limit above its ceiling, a malformed lease ID, a slot not in its list, and a create received more than 30 s earlier. It acts only on containers with its node's label. | Runner tests; a test with two runners for two node DIDs on one fake daemon. |
| E3b.15 | Each limit is applied: in a started container `cpu.max`, `memory.max` and `pids.max` equal what was asked. A container whose limits are not applied is killed and its attempt fails `limits_not_applied`. On the target host: a process allocating past the memory limit is killed by the kernel; a fork loop stops at the PID limit; a busy loop is throttled (`nr_throttled` rises in `cpu.stat`); filling `/tmp` past its size fails with no space. Each with a positive control in the same run that stays under the limit. | Runner test with a backend that ignores limits; host trial with the probe image. |
| E3b.16 | From inside a job container: no network interface but loopback; no Docker socket anywhere; no mount but those listed; the other member's lease directory, workspace slot, the node's state, keys, control and pod data are absent. The probe's listing of `/proc/self/mountinfo` matches the expected list. | Host trial with a probe image run for A while B's job runs; combined with E3b.13's inspect comparison, not instead of it. |
| E3b.17 | A and B run the same image ID at once with distinct inputs, and each result lands in its own pod and nowhere else. | End-to-end; host trial. |
| E3b.18 | A crash at each point leaves exactly one result resource for the period and exactly one `job.succeeded` audit record: controller killed after the lease claim; after the proxy holds the lease; after the window opens; after the runner's create; after start; after the result `PUT` and before the result is reported; after the report reaches the controller and before it commits; runner killed with a container running; tenant daemon restarted; proxy restarted (the container reconnects on the same path); signer restarted. | Kill-point tests, one per point, with the real pod server and a fake runner backend; the daemon and proxy restarts in the host trial. |
| E3b.19 | A job gets at most 3 attempts, 30 s and 120 s apart; a container still running at its deadline is stopped and the lease expired; a 507 fails the job without another attempt; a 503 is retried by the job within the lease. | Controller tests with a controlled clock; report application tests against a scripted proxy. |
| E3b.20 | Periods are as defined. Several ended periods produce one job for the latest and `skipped` for the rest. A manual run for a period that has a job returns that job. | Scheduler tests with a controlled clock. |
| E3b.21 | Withdrawal while B's job is paused between its read and its write: B's write is refused 403 `lease_revoked` at the proxy and never reaches the gate; B's container is stopped; B's job is `cancelled`; A's concurrent job finishes and writes its result. Separately, timing: a probe sending a `HEAD` every 100 ms on B's lease socket, with A's requests succeeding throughout, is first refused under 2 s after the controller's commit on the target host. | End-to-end for the outcome; timed host run with the probe for the bound. The paused job is not used for timing, because its first refusal comes when its pause ends. A refusal of a request sent before the commit does not count. |
| E3b.22 | Withdrawal is `enforced` only when the four conditions hold. With the signer stopped it stays `enforcing` with `keys: "disabling"` and is reported so; requests are still refused at the proxy and gate. With the runner stopped it stays `work: "stopping"`. A poll after a restart counts only in the new epoch. | Controller tests with scripted gate, proxy, signer and runner and a controlled clock. |
| E3b.23 | A create racing a withdrawal or suspension never leaves a container running while `work` says `stopped`: either it is never created or it is stopped before `stopped` is reported. After a controller start, `stopped` is not reported before a list that began 30 s after the start. | Controller tests with a runner that delays creates at each point; restart test with a create queued at the runner. |
| E3b.24 | The ACL cleanup is shown as pending until the client reports it; `stratum app cleanup` finishes an interrupted withdrawal; the cleaned ACL keeps every other authorisation. | Client tests with an interruption between containers; end-to-end read-back. |
| E3b.25 | Suspending B while B's job runs: B's application requests are refused at the gate as soon as it holds the revision, before the signer acts; B's keys are disabled; B's containers are stopped; `enforced` waits for all of Step 3a's condition and these. A's work is unaffected. On the target host the time from commit to `work: "stopped"` is measured and recorded. | End-to-end; host trial. |
| E3b.26 | Resume enables the keys disabled only by that suspension. An installation withdrawn during the suspension stays withdrawn; an application disabled during it keeps its keys disabled; cancelled jobs stay cancelled; periods that ended during it are `skipped`. | Controller tests for each combination. |
| E3b.27 | Removal destroys the member's keys and marks their installations `removed`. A key re-admitted under the next generation has no installations, and requests signed by the old application keys are refused at the gate and by the signer. | End-to-end across suspend, remove, purge, wipe, rejoin. |
| E3b.28 | A member's workspace slot is assigned at their first job that allows it, mounted only into that member's containers, read-only unless the consent says write, and kept through suspension and removal. Writing past the limit fails inside the container with no space or quota exceeded, within the tolerance fixed after X5, while the other member's slot and the host are unaffected. With every slot taken, a job runs without `/workspace` and the installation says so. After a restore whose store disagrees with a slot's marker (a slot `free` in the store that holds data, or assigned to another owner), the slot is `quarantined` and mounted into nobody's container. | Controller and runner tests, including both restore cases; host trial with the filler image. |
| E3b.28a | An image whose configuration declares a volume is refused at approval and again at create. | Runner test with such an image. |
| E3b.29 | `wipe-workspace` is refused unless the slot is `wipe_pending`, or `quarantined` with the explicit option; it runs as container user 65532 in a one-off container with only that slot mounted; it empties the slot by descriptor, never following a link or crossing a mount, and can be run again after a crash. Re-admission is 409 `workspace_present` until it has run. | Runner tests with a symbolic link and a nested mount planted in the slot; kill-point test; end-to-end. |
| E3b.30 | Every transition in [Lifecycles](#lifecycles) is audited with actor, target, generation and operation. No audit record, log line or error contains a lease token, key material or a report body. | Store tests per transition; a secret search over the audit, the logs of every service and the error bodies across the end-to-end run. |
| E3b.31 | A Step 3a state database, a Step 2 and a Step 1 one upgrade in place to the same version 4 schema a fresh database has, with Step 3a's guarantees (rollback on failure, second open changes nothing, chain verifies from a checkpoint before the migration). A Step 3a binary refuses version 4 and leaves it unchanged. | Migration tests on committed fixtures. |
| E3b.32 | The new configuration fields have the stated defaults and ceilings, refuse values above a ceiling, and change the public configuration hash. | Configuration tests. |
| E3b.33 | Networks and mounts are as tabled: the signer, the runner and every job container have no network; the proxy is on `proxy-gate` only; no service but the controller mounts `signer-admin`, none but the proxy mounts `signer-app`, and the proxy does not mount `run`. | A test that reads both Compose files and asserts the table; `docker inspect` in the host trial. |
| E3b.34 | `stratum-runner` reaches Docker only through `RuntimeBackend`, with one Docker implementation on bollard and one fake for tests. The workspace builds at its declared `rust-version` with bollard included, and `cargo deny` and `cargo audit` pass over the new tree. | Build at the declared toolchain in CI; the existing supply-chain checks. If bollard 0.22.0 does not build at 1.89 the build lead chooses between an earlier bollard and raising the runner's own `rust-version`, and logs it. |
| E3b.35 | The published crates are released as `0.1.0-alpha.4` with the new wire types (manifest, installation, job, directory `app_keys`) in `stratum-node-core` and the new commands in `stratum-node-cli`, documented as Step 1 requires. `stratum-node-sdk`, `stratum-runner`, `stratum-pod-proxy` and `stratum-report` stay `publish = false`. | The Step 1 release checks; `cargo metadata` shows the four unpublished. |
| E3b.35a | `/readyz` reports whether the signer, the proxy and the runner are reachable, with the signer's and runner's boot identifiers and the tenant daemon's cgroup version; the node is `degraded` if any is unreachable. The gate's pod traffic for members does not depend on any of them. | Readiness tests with each stopped in turn. |
| E3b.11a | The signer refuses application signatures beyond 20 a second per key and 100 a second in all with 429 `rate_limited`; with application traffic at that limit, a member's signed requests are not refused for a full replay cache. | Signer test; gate test with the replay cache sized down in proportion. |
| E3b.36 | A read-only preflight on the target host records the cgroup version, the controllers delegated to `<tenant daemon user>`, the systemd version, the filesystem type under the workspace root, the subordinate ranges of both daemon users and the tenant daemon's `docker info`, before any change. | The preflight output in `docs/evidence/step-3/`. |
| E3b.37 | On the target host, as a second node project and a second tenant project beside the operator's node: two tenants; one application approved by image ID; both install it, consent and run it concurrently; E3b.13, E3b.15, E3b.16 and E3b.28 pass against the real tenant daemon; a crash after the result write recovers to one result; B withdraws mid-flight and A finishes; B is suspended with a job running and `enforced` is reached; B is resumed and runs again. Before and after, the operator's containers, their start times, volumes, networks and ports are unchanged, and the operator's gate answers as before. The trial's containers, volumes, networks, bridge subdirectories and slots are removed afterwards and the removal is listed. | Host trial, evidence in `docs/evidence/step-3/`. |

## Deployment

**Node project** (`deploy/compose.yml`) gains:

- `signer`: the node image, `stratum-signer` binary, no network, hardened as every service; volumes `keys`, `signer-admin`, `signer-app`.
- `proxy`: a new `stratum-pod-proxy` image; network `proxy-gate`; volumes `signer-app` (ro) and `proxy-run` (ro); a bind mount of the lease bridge directory (rw).
- `keymove`: profile-gated one-off, no network, mounts `state` and `keys`.
- The `node` service gains `signer-admin` (ro), `proxy-run` (rw) and a bind mount of the runner bridge directory (ro). The `restore` service gains `keys`.
- One new internal network, `proxy-gate`. No new published port.

**Tenant project** (`deploy/tenant-compose.yml`, new), started on the tenant daemon as `<tenant daemon user>`:

- `runner`: the `stratum-runner` image, as the container user 0, which is `<tenant daemon user>` on the host and the only identity the daemon's socket admits without a per-boot permission change; every capability dropped, `no-new-privileges`, read-only root, network `none`; mounts the daemon's socket, the runner bridge directory (rw) and the workspace root (rw). Its configuration names the node DID, the lease bridge directory as the daemon sees it, the workspace root and its slots, and its ceilings.

Both projects take a project name and their bridge subdirectories by variable, so a trial project runs beside the operator's without sharing a socket, a slot or a label.

Upgrade from Step 3a: take and verify a backup; upgrade the gate; stop the node; run `keymove`; start the signer; start the upgraded node (schema 4); start the proxy; prepare the host (once); start the tenant project. No downgrade except by restoring that backup with the Step 3a images.

## Host preparation

What root does on the target host, once, before the trial. Each item is marked **reversible** (undone by the command named, leaving the host as before), **reversible with care** (undone, but with a cost or a condition), or **not reversible**. Values in angle brackets are chosen by root and do not appear in the repository.

1. **Create `<tenant daemon user>`**, a system user with a home directory, no password and no SSH key. Reversible: `userdel -r` after item 4 is undone.
2. **Give it subordinate UID and GID ranges** of 65536 that overlap no other user's, in particular not the node daemon user's. Reversible with care: removing the range leaves files under the old numeric owners until they are deleted, and a range must never be reissued to another user while such files exist.
3. **Enable lingering** for it, so its daemon starts at boot. Reversible: `loginctl disable-linger`.
4. **Delegate the `cpu` controller** (and keep `memory` and `pids`) to that user only, with a drop-in in the per-user instance directory of `user@.service` naming `Delegate=cpu cpuset io memory pids`, then reload systemd and restart that user's manager. Reversible: remove the drop-in and reload. It touches no other user if placed in the per-instance directory; whether the target host's systemd honours a per-instance drop-in is part of **experiment X1**.
5. **Install rootless Docker for that user** with the setup tool run as that user, with the data root on the data disk in a directory that user owns. Reversible: the tool's `uninstall`, then remove the data root.
6. **Create the bridge directories** for each project: the runner bridge, owned by `<tenant daemon user>`, mode `0700`, with a POSIX ACL granting traverse to the host UID that the node daemon maps container UID 65532 to; the lease bridge, owned by that mapped UID, mode `0700`, with an ACL granting traverse to `<tenant daemon user>`. Reversible: remove the directories.
7. **Prepare the workspace slots**, by the mechanism the owner chooses:
   - btrfs: enable quotas on the filesystem holding the workspace root; create one subvolume per slot; set a quota group limit of `limits.workspace_bytes_per_tenant` on each; give each to the host UID that the tenant daemon maps container UID 65532 to. Reversible with care: quotas can be disabled again, but enabling them starts accounting on the whole filesystem, for every user of it, at once.
   - Disk images: in a directory with copy-on-write disabled, preallocate one file per slot, format each ext4 with no blocks reserved for root (`-m 0`, since container user 65532 could not use them) so that the usable space is the limit, write one mount unit per slot with `nodev`, `nosuid` and `noexec`, mount, and give each filesystem's root to that mapped UID. Reversible: stop and remove the units, delete the files; the space is held until then.
8. **Load the application images** into the tenant daemon as `<tenant daemon user>`. Reversible: remove the images.

Nothing in this list deletes data that exists before it runs. Anything written into a slot afterwards is tenant data: deleting it is not reversible.

## Owner decisions

| Decision | Recommendation | Alternative and its cost |
|---|---|---|
| **Workspace limit mechanism** | Disk images, one per slot. The effect stays inside a few files and mount units; the limit is exact, enforced by ext4 and visible to the runner as the filesystem's size; nothing about the host's filesystem changes. Cost: space is held up front (slots × limit; 8 × 10 GiB = 80 GiB with the defaults); each slot is a mount unit root writes; growing a slot means growing the file and the filesystem; shrinking needs it unmounted; a second filesystem layer costs some I/O | btrfs quota groups. No space held up front, slots grow and shrink with a command, no second filesystem. Cost: quotas are switched on for the whole filesystem, which brings accounting work on every change to every file on it, including the operator's own data, and a full rescan when switched on. These costs are known from btrfs's documentation, not from this repository, and the trial should measure them (**experiment X5**). The runner cannot read the limit unprivileged, so only a test can show it |
| **Running the host preparation** | Approve items 1 to 8 for the trial, on the understanding that they stay for Step 3b's acceptance | Prepare a separate test machine; the trial then proves nothing about the target host |
| **Application keys after a restore** | Restored disabled; the owner re-enables each with `resume` | Restored as the backup held them. Then a grant withdrawn after the backup works again at once, because the pod's ACLs come back too, until the owner withdraws it again |
| **Workspace deletion at departure** | Only by the administrator's explicit `wipe-workspace` after Step 3a's purge | Wipe as part of `purge`. Purge runs offline with the node stopped and cannot reach the runner, so this would need the runner reachable from the offline command, or a host script |
| **May a job get the workspace at all in 3b** | Yes, never by default: the manifest states the most an application may get, and the member chooses at install time | No workspace for jobs until Step 4b. Step 3b then proves the limit only with a test application |

The second Unix user and its daemon, the signer behind a socket and the SDK staying unpublished are already decided (Step 3a, "What Step 3b will add").

## Accepted limits

| Limit | Why it is accepted |
|---|---|
| Stopping containers has no time bound while the runner or the tenant daemon is down | The node cannot stop what it cannot reach. Authorisation is still bounded at 335 s, and a container with no network can reach no pod |
| A compromised proxy can sign as any key with an open window, within its grant | The proxy must ask for signatures. Windows narrow it to live leases; the gate narrows it to the owner's pod; the pod server narrows it to the grant |
| A compromised runner or tenant daemon can act as any installation with a live lease and read every workspace | Whoever holds a Docker socket controls what runs on it (facts §5.3). It holds nothing of the node's |
| The node cannot see or verify a grant | It holds no member key. Consent is the member's statement, as `active` is in Step 2 |
| A write admitted before enforcement can land up to 60 s after it | Step 3a's meaning of `enforced` |
| Partial output of a cancelled job stays in the pod | Only the owner can delete it |
| A restore brings back grants the member withdrew since | Step 3a's restore limit; disabled keys stop them taking effect |
| Workspaces are not backed up, and the administrator can read them | agent-runtime.md and D12 |
| A workspace limit is changed only by root | The node has no privilege on the host's filesystem |
| A deleted application key may survive in backups and on disk | As purge in Step 3a |
| Missed periods are skipped, not run | Avoids a burst after an outage; the owner can run a period by hand |

## Open questions

Each says what evidence would settle it. Those marked **experiment** need a run on the target host or against the pinned pod server; the contract does not rely on them until then.

| ID | Question | What settles it |
|---|---|---|
| X1 | Does the tenant daemon report cgroup v2 with the systemd driver; are `cpu`, `memory` and `pids` delegated after item 4 (and does a per-instance drop-in work); does the daemon refuse or silently accept `--cpus` without the `cpu` controller; can the runner read a container's `cpu.max`, `memory.max` and `pids.max` from inside its own container? | **Experiment** on the target host: `docker info`, the user manager's `cgroup.controllers` before and after item 4, a container started with each limit and its cgroup files read, once with and once without the drop-in |
| X2 | Can a job container on the tenant daemon connect to a socket the proxy made on the node daemon, through the lease bridge's modes and ACLs, mounted read-only; and can the controller reach `runner.sock` likewise? Does a rootless daemon resolve a bind source outside the user's home? | **Experiment**: a minimal pair of containers on the two daemons with the prepared directories |
| X3 | Does the runner, as container user 0 on the tenant daemon, reach that daemon's socket mounted from the user's runtime directory; and does `live-restore` stay off by default so a daemon restart stops containers? | **Experiment** on the target host |
| X4 | Does the pod server answer 412 to `PUT` with `If-None-Match: *` when the resource exists, through the gate? | **Experiment** against the pinned pod server, in the e2e suite |
| X5 | Under each workspace mechanism, does a write from a rootless container stop at the limit (within 2%) with an error the application sees; what does enabling btrfs quotas cost on the target host's filesystem (time to enable, effect on write latency); does `statfs` inside the container show the btrfs limit? | **Experiment** on the target host with the filler image |
| X6 | Does bollard 0.22.0 build at Rust 1.89 and pass `cargo deny`? Facts §5.5: no MSRV declared, not tried | Build in CI (E3b.34) |
| X7 | Does a container ACL naming an application key with `acl:default` give that key access to the container's children, with the owner's rule present and inherited rules copied in? | **Experiment** against the pinned pod server, in the e2e suite |
| X8 | How long does stopping a container take on the target host, and does SIGKILL of a container end every process in it under rootless cgroup v2? | **Experiment**, measured in the host trial (E3b.25) |
| X9 | Does the pod server honour `If-Match` and `If-None-Match: *` on a `PUT` of an `.acl` resource, answering 412 on a mismatch? | **Experiment** against the pinned pod server, in the e2e suite |
| O3 | How does the pod server's own NIP-98 replay guard behave when full (`SOLID_POD_NIP98_REPLAY_MAX_SIZE`; [solid-pod-rs-facts.md](../evidence/step-2/solid-pod-rs-facts.md)): refuse, or evict? If it evicts, a replay the gate also missed could pass | Reading its source at the pinned version, then a test |
| O1 | Exactly how the runner locates a container's cgroup directory from its own namespace | Settled by X1 |
| O2 | Whether 2 attempts or 3 suit the report application | Build lead, after the trial |

## Disposition of the Step 3 design questions

How each question in [design-facts.md](../evidence/step-3/design-facts.md) section 4 is answered here.

| Q | Answer | Where |
|---|---|---|
| Q1 | Two daemons, a second Unix user (decided in Step 3a) | Terms; Host preparation 1–5 |
| Q2 | Unix sockets in bridge directories prepared by root; experiment X2 | Processes and networks |
| Q3 | Separate process; the gate stays keyless | The pod proxy; Trust boundary |
| Q4 | The runner builds every create from fixed values and validates every field | Containers and limits |
| Q5 | Bind-mounted host directory, two mechanisms, owner decides | Workspace storage; Owner decisions |
| Q6 | Manifest declares, node ceilings cap, defaults stated; cgroup checked after start; `cpu` needs host delegation | Containers and limits; X1 |
| Q7 | Network mode `none` and a Unix socket: no egress by construction | Containers and limits |
| Q8 | `app_keys` in the directory, gate branch at decision 6 | The gate: application keys |
| Q9 | Keystore version 2, one file per key, `key_suite` per key kept from version 1's header | Custody |
| Q10 | Moves now (decided in Step 3a) | Custody |
| Q11 | The proxy asks the signer, which builds the NIP-98 event; the proxy hashes the body | Custody; The pod proxy |
| Q12 | Opaque token only; JWS to Step 4b | Left out; Terms |
| Q13 | Unpublished | Left out; E3b.35 |
| Q14 | Image ID on the tenant daemon, loaded by the administrator | Catalogue, manifest, consent |
| Q15 | Settled by Step 3a; 3b adds no member state | Step 3a |
| Q16 | Settled by Step 3a; 3b adds `workspace_present` | Workspace slot |
| Q17 | Settled by Step 3a for pods; workspaces by explicit wipe, owner decision | Workspace slot; Owner decisions |
| Q18 | Workspace in 3b, for jobs, opt-in | Workspace storage; Owner decisions |
| Q19 | The proxy refuses, the gate refuses a disabled key sent straight to it, the signer refuses | E3b.8, E3b.9, E3b.21 |
| Q20 | The node records cleanup as pending; the client retries; the client previews and reads back | Grant; Catalogue, manifest, consent |
| Q21 | One release, `0.1.0-alpha.4` | E3b.35 |
| Q22–Q26 | Settled by Step 3a | Step 3a |
| Q27 | Fixed interval from an anchor; manual run with a period | Schedule |
| Q28 | `reports/<installation>-<period>.json`, conditional create, identity in the body; X4 | The report application |
| Q29 | Enumerated | E3b.18 |
| Q30 | Container stopped, job `cancelled`, partial output left, period not retried | Withdrawal, step by step |
| Q31 | Deferred to each service's step | Left out |
| Q32 | Step 4b (Step 3a) | Left out |
| Q33 | JSON manifest submitted at approval; validation list | Catalogue, manifest, consent |
| Q34 | Upgrade and rollback to Step 4b | Left out |
| Q35 | Store tables back up with the store; keys through the signer's export; leases expire; keys restored disabled | Restore |

## Contradictions in the design documents

Found while writing this contract. None is resolved by editing those documents here; each is resolved for Step 3b as stated.

| Where | Says | Step 3b |
|---|---|---|
| scope.md:9, :91, :112 | The pod proxy is half of `stratum-gate` (or of the controller) and reaches the signer | A separate process; the gate keyless (Step 3a decision) |
| ADR D05; PRD R06 | A "per-lease" proxy | One process with one socket and one token per lease |
| agent-runtime.md, workspace volume | A named Docker volume with a size limit | A bind-mounted host directory: rootless volumes have no working size limit (facts §5.4, inferred) |
| PRD:47, scope.md:125 | The host runs rootful Docker | The node already runs rootless (facts Q1); the tenant daemon is a second rootless daemon |
| PRD:50, scope.md:88, ADR D01 | `stratum-node-sdk` is published and carries a JWS verifier | Unpublished, no JWS (Step 3a decision; Q12, Q13) |
| DDD:11 | A grant has a lifetime | WAC has no expiry; none in 3b |
| PRD R07 | "Record and retry incomplete external revocations" | The node records; only the member's client can retry |
| DDD:53 | "Archive follows a completed suspension and a verified owner LDP export" | Step 3a's archive is the administrator's copy |

## What this supersedes

| Earlier said | Step 3b says |
|---|---|
| The controller holds the node key in the `state` volume (Step 1) | The signer holds it in `keys`; the controller asks |
| Decision 6 refuses any author not in the member directory (Step 2) | A listed application key is admitted on its owner's pod |
| The gate forwards only admission routes to the controller (Step 2) | Also catalogue and installation routes |
| Suspension is a directory change (Step 3a) | Also disables keys and stops containers; `enforced` waits for both |
| `archive` needs the suspension `enforced` (Step 3a) | It needs the gate and proxy parts of it only, not `keys` or `work` |
| Re-admission needs only the pod data purged (Step 3a) | Also the workspace wiped |

## Proposed split

If the build lead splits the step, in this order. Each part ends with its own run and evidence.

| Part | Carries | Needs | Expectations |
|---|---|---|---|
| **3b-1 · Keys behind the signer** | The signer process and sockets, keystore version 2, `keymove`, backup and restore through the signer, `app_keys` in the directory, the gate's branch, a direct-signing test harness | No host change; the node daemon only | E3b.1–E3b.4, E3b.9, part of E3b.8, E3b.31–E3b.33 (signer parts) |
| **3b-2 · Isolated work** | Host items 1–6 and 8, the tenant daemon, the runner, the proxy, catalogue, installations, consent, jobs, leases, schedule, crash recovery, withdrawal, suspension's new steps, limits | 3b-1; the owner's approval of host items 1–6 and 8; experiments X1–X4, X6–X9 | E3b.5–E3b.27 (with E3b.11a), E3b.28a, E3b.30, E3b.34–E3b.37 (with E3b.35a) without the workspace |
| **3b-3 · Workspace storage** | Host item 7, slots, markers, mounting, wipe, quarantine, `workspace_present` | 3b-2; the owner's choice of mechanism; experiment X5 | E3b.28, E3b.29, the workspace parts of E3b.13, E3b.16 and E3b.37 |

3b-1 can start now. 3b-2 waits only on the owner approving the host preparation, not on the workspace choice. 3b-3 waits on that choice and does not block 3b-2.

## Contract changes

| Change | Why |
|---|---|
| Revision 0 | Architect's draft. |
