# Step 3b-2 build plan: isolated work

Date: 2026-12-05
Contract: [`docs/expectations/step-3b.md`](../../expectations/step-3b.md), revision 1, part **3b-2 · Isolated work** ("The split").
Baseline: `main` at release `0.1.0-alpha.3` (3b-1 built and reviewed).
Status: plan for the build lead. Nothing here changes the contract. Where the contract is silent or ambiguous, the gap is a numbered question in [§4](#4-open-questions) with a recommended answer. The lead decides each one and logs the decision under "Contract changes".

How to read this. §1 lists what the code already provides. §2 is the inventory and who owns each contract part. §3 fixes every interface before any parallel work starts. §4 lists the questions. §5 is the wave plan, §6 maps expectations to waves and to where each check can run, §7 lists the risks, and §8 gives the sizes. Code is cited as `path:line` at the commit above.

---

## 1. What exists today (checked against the code)

| Area | What is there | Where | What 3b-2 must add |
|---|---|---|---|
| Store schema v4 | All seven Step 3b tables exist: `application`, `installation`, `grant_record`, `app_key`, `job`, `lease`, `workspace_slot`, with state `CHECK`s and `UNIQUE (installation_id, period)` on `job` | `crates/stratum-store/src/schema.rs:269-391` | Only `app_key` has methods. **No method reads or writes `application`, `installation`, `grant_record`, `job`, `lease` or `workspace_slot`** (no SQL outside `schema.rs` names them). Wave 0 writes all of them |
| `app_key` lifecycle | `record_app_key`, `enable_app_key`, `disable_app_key`, `clear_app_key_disable_reason` (refuses `withdrawal` and `application`), `mark_app_key_destroyed`, `record_app_key_confirmation`, `mark_all_app_keys_restored_with_operation`, `directory_app_keys` (enabled, confirmed, owner `active`) | `crates/stratum-store/src/app_key.rs:487-937` | Add the `application` reason path (disable or approve an application) and the withdrawal path. `app_key.installation_id` has **no foreign key** to `installation` (`schema.rs:314`), because the 3b-1 fixture writes keys without installations. Keep it that way: the migration is shipped |
| Suspend, resume, remove hooks | `suspend_member` calls `suspend_member_keys`, `resume_member` calls `resume_member_keys`, `remove_member` calls `mark_member_keys_destroy_pending`, each inside the member transaction | `lifecycle.rs:487`, `:565`, `:743`; `app_key.rs:354`, `:407`, `:462` | The same transactions must also revoke every current lease, cancel every `pending` job, and (on remove) mark installations `removed` (contract "Suspension, the steps it gains"; Installation table) |
| Signer | Both sockets, every route in the wire table, `AdminClient` and `AppClient` (blocking, `std::os::unix::net::UnixStream`). `LeaseId` is 16 bytes written as 32 hex characters. A window's `until` is Unix seconds, at most one day ahead | `crates/stratum-signer/src/client.rs:141-406`, `wire.rs:96`, `custody.rs:35,651-684` | Nothing in the signer. The proxy calls `AppClient::sign` through `spawn_blocking` |
| Controller ↔ signer | `SignerBridge`: create, enable, disable and destroy at a revision, open and close a window (it remembers open windows and reopens them after a new boot), reconcile at start and on a new boot, `sync_owner_keys`. A key sync worker retries until each key is confirmed | `crates/stratum-controller/src/signer_client.rs:224-741`, `keysync.rs` | Calls from the installation, consent, withdrawal, application-disable and launch paths. The bridge already provides every call those paths need |
| Gate | `app_keys` parsing and disjointness, the proxy listener (16 connections, 128 MiB), decision 6's application branch, rate limits. Tenant route paths are recognised but **never forwarded**: 404 for members, 403 `app_forbidden` on the proxy listener or for an application key | `crates/stratum-gate/src/handler.rs:42-52,440-449,537-569` | Forward the tenant routes to `tenant.sock` with the method table, the 64 KiB limit and the `active`-member check (E3b.6) |
| Gate HTTP grammar | A strict HTTP/1.1 reader and writer, an upstream exchange over TCP or Unix, and token buckets. All `pub(crate)` | `crates/stratum-gate/src/http.rs:42-714`, `upstream.rs:20-304`, `ratelimit.rs:128-260` | The proxy needs the same grammar and buckets ([Q2](#q2)) |
| Controller directory | One gate, newest wins, a per-epoch revision, enforcement with the 310 s fallback. The `Gates` tracker is private and specific to the gate | `crates/stratum-controller/src/directory.rs:1-114,235-600` | The proxy's lease view needs its own tracker on the same pattern. Write a new module and do not generalise `directory.rs` (one owner, no refactor) |
| Controller locks | One `std::sync::Mutex<Core>` holding the store; a `tokio::sync::Mutex` writer lock. **No per-owner lifecycle lock** | `crates/stratum-controller/src/server.rs:366-434,892` | A per-owner async lock map ("What stopped means", rule 1) |
| Controller sockets | `tenant.sock` and `gate.sock` in the run directory, mode 0600 | `crates/stratum-controller/src/sockets.rs:17-23` | `proxy.sock` in the `proxy-run` volume, bound the same way |
| Client | Exit codes 0–36 and 38; 37 was freed by review; 64 is usage. `app_forbidden` maps to 12 and `rate_limited` to 27. `pod acl get/put` exists. A Turtle parser (`oxttl`) is a **dev-dependency only** | `crates/stratum-node-cli/src/exit.rs:50-206`, `main.rs:390-427`, `Cargo.toml` | The `stratum app` and catalogue commands, ACL preview and materialisation, cleanup |
| `ErrorCode` | `suspended`, `archive_required`, `pod_data_present`, `app_forbidden`, `rate_limited` (`ALL` has 5) | `crates/stratum-node-core/src/error_code.rs:41-100` | Every 3b-2 wire code ([§3.2](#32-stratum-node-core-published-new-modules)) |
| ACL test | `is_acl_path`, `PodPath::is_acl` | `crates/stratum-node-core/src/pod_path.rs:166,214` | Nothing. The manifest validator and the proxy call it |
| Host installer | `deploy/host/stratum-host.sh` with `check`, `prepare`, `add-slots` and `undo`. `check` already records the cgroup controllers, systemd version, `docker info` (version, cgroup version and driver, `live-restore`, security options), unit enabled, lingering, subordinate ranges and overlap, and bridge ACLs | `deploy/host/stratum-host.sh:425-850` | Only running it on the target host (E3b.36), in the host wave |
| Deploy | The `signer` image stage, `proxy-gate` network, `--proxy-listen gate-proxy-listener:7462`. `registry-workspace.sh` copies a **fixed list** of internal crates into the image workspace | `deploy/compose.yml:52-160,343-353`; `deploy/registry-workspace.sh` (`internal=...`) | Proxy, runner and report image stages; the new crates in `internal=`; `deploy/tenant-compose.yml`; bollard in `deploy/Cargo.lock` |

---

## 2. Inventory and ownership

### 2.1 New crates

All new crates are `publish = false` (E3b.35). Each one has an invariant its boundary protects.

| Crate | Kind | Purpose | Boundary invariant | Contract sections | Expectations |
|---|---|---|---|---|---|
| `stratum-work-wire` (new, [Q3](#q3)) | lib | Wire types and blocking clients for `runner.sock` and `proxy.sock`; `LeaseId` re-export, `LeaseSecret`, monotonic `not_after` | **The controller never links bollard or the Docker API**; the lease secret has one type whose `Debug` and `Display` redact it | Wire shapes: proxy socket, runner socket; Job, attempt and lease (secret) | E3b.30 (secret redaction unit), supports E3b.13–14, E3b.18–19 |
| `stratum-pod-proxy` | lib + bin `stratum-pod-proxy` | Lease view poller, lease sockets, request checks, signing through the signer, forwarding to the gate's proxy listener, results relay | Containers are hostile: every byte on a lease socket is parsed by the gate's grammar; the secret is compared only against its own socket's lease, in constant time | The pod proxy; What a job sees (proxy rows); Enforcement (proxy row) | E3b.10, E3b.11, E3b.11b, E3b.12 (proxy half), E3b.33 (proxy), E3b.35a (proxy) |
| `stratum-runner` | lib + bin `stratum-runner` | `runner.sock` server, validation, fixed profile, `RuntimeBackend` (bollard) and its fake, cgroup verification, per-owner serialisation | It never relays a Docker API call; it acts only on containers labelled with its own node DID | Containers and limits; Container lifecycle; What stopped means (rule 2); Processes and networks (runner row) | E3b.13, E3b.14, E3b.15, E3b.28a (runner half), E3b.34 |
| `stratum-node-sdk` | lib | The job side of a lease: environment, lease socket client (blocking), retry table, result report | Retries only the answers listed under "What a job sees", never after the 60 s cut-off; one request per signature | What a job sees | E3b.19 (job retry half), E3b.11b (SDK half) |
| `stratum-report` | bin `stratum-report` (+ bin `stratum-probe`, [Q23](#q23)) | The report application and the test probe image | Never overwrites a resource: `If-None-Match: *` only | The report application | E3b.8b, E3b.17, E3b.18, E3b.21 (images) |
| `stratum-fake-docker` | bin, test support | An out-of-process fake of the Docker Engine API subset bollard uses, on a Unix socket; spawns the job image as a host process | Test-only; never in an image or the deployment workspace | — | Lets E3b.13 (normalised profile), E3b.14, E3b.15 (limits ignored), E3b.18, E3b.21–E3b.27 run here without Docker ([§3.13](#313-the-runtime-boundary)) |

### 2.2 Existing crates that change

| Crate | Change | Contract sections | Expectations |
|---|---|---|---|
| `stratum-node-core` (published) | `manifest`, `catalogue` (application, installation, job, grant and enforcement wire types), `schedule`, `grant` (Turtle rendering of the offered authorisation), directory `app_keys` entry type, new `ErrorCode`s | The manifest; ACL test (reused); Tenant and administrator routes; Schedule; New error codes | E3b.5 (validation), E3b.20 (period maths), E3b.35 |
| `stratum-node-config` (published) | `runner.max_concurrent_jobs`, `limits.job_max_{cpus,memory_bytes,pids,tmp_bytes,timeout_secs}` | Configuration added | E3b.32 (job limits) |
| `stratum-store` | Methods for six tables; lease revocation and job cancellation in suspend and remove; application disable; restore expiry; audit action names | Lifecycles (all tables but `workspace_slot`); Store | E3b.30 (the rest), parts of E3b.18–E3b.27 |
| `stratum-gate` | Tenant route forwarding; HTTP grammar and buckets made reusable ([Q2](#q2)) | Tenant routes; Gate decisions step 1 | E3b.6 (gate half) |
| `stratum-controller` | Catalogue, installations, consent, withdrawal, cleanup and resume routes; scheduler; claim-to-started sequence; `proxy.sock` and the lease view; results; container reconcile; enforcement parts; readiness; restore lease expiry | Most of the contract | E3b.4a, E3b.5, E3b.6, E3b.12, E3b.18–E3b.27, E3b.28a, E3b.35a |
| `stratum-node-cli` (published) | `stratum app …`, `stratum application …`, `stratum installations`; ACL preview, materialisation, conditional write, read-back, cleanup; exit codes | Catalogue, manifest, consent (the client); Withdrawal; Grant cleanup | E3b.7, E3b.24, E3b.35 |
| `stratum-e2e` | Stack support for the proxy, runner, fake Docker and report; 3b-2 scenarios; Compose tests for `deploy/tenant-compose.yml` | — | E3b.8b, E3b.17, E3b.18, E3b.21–E3b.27, E3b.30, E3b.33 (proxy, runner, jobs) |
| `deploy/` | Proxy, runner, report and probe image stages; `proxy` service; the `node` service's `proxy-run` and runner-bridge mounts; `tenant-compose.yml`; `registry-workspace.sh` internal list; README upgrade steps | Deployment; Host preparation | E3b.33, E3b.36, E3b.37 |

### 2.3 Contract parts with no clear owner (resolved here or in §4)

| Part | Gap | Proposed owner |
|---|---|---|
| Removing lease bridge directories | The contract says the proxy creates `<lease>/` and keeps it for 300 s after the lease ends; it does not say who removes it, or what happens at proxy start | Proxy: remove 300 s after the lease leaves the view; at start, remove only directories absent from the first view answer ([Q13](#q13)) |
| Approval's volume check | "Approval reads the image's configuration through the runner", but the runner table has no route that returns an image's volumes | Runner route `GET /v1/images/{image_id}` ([Q12](#q12)) |
| `pod_auth_refused` count at `/readyz` | The proxy counts it; no wire carries it to the controller | Poll query parameter ([Q7](#q7)) |
| The proxy's `lease_expired` | Used on the wire, absent from `ErrorCode` and the new-codes line (3b-1 review, `review-fixes-3b1-store-gate-cli.md` item 7) | Wave 0, node-core ([Q6](#q6)) |
| The runner's node DID check | `/v1/info` reports `node`; nothing says the controller checks it | Controller work engine: refuse to use a runner whose `node` differs, and report it in readiness |
| `verify-restore` installation state | It prints keys today; the contract has it print "every installation with its owner, state and key reasons" | Controller enforcement and restore engineer (store read from wave 0) |
| `GET /api/v1/members/{pk}` `workspace` | 3b-3 field | 3b-2 always answers `"workspace": null`; the 3b-3 seam ([§5.6](#56-seams-left-for-3b-3)) |
| `POST /api/v1/members/{pk}/wipe-workspace` | Listed among the administrator routes; it belongs to 3b-3 (E3b.29) | **Not built in 3b-2.** E3b.6's route inventory lists 3b-2's routes, and the test names this route as deferred |
| E3b.30 secret search over the proxy, runner and trial evidence | The 3b-1 search covers the signer, controller and gate | e2e wave and host wave ([§7](#7-risks)) |
| The upgrade from 3b-1 | "Deployment" lists the order for Step 3a; from 3b-1 only the proxy, the installer and the tenant project are new | Deploy engineer, `deploy/README.md` |

---

## 3. Interfaces fixed up front

Wave 0 lands everything in this section as compiled, documented and tested code: types, store methods, the lock map and the controller wiring. Wave 1 engineers then build against it without editing each other's files. In this section, **"Contract:"** quotes or points at the contract, and **"Plan:"** marks what the plan adds where the contract leaves it open (each such choice is also a question in §4).

### 3.1 Crate dependency graph

```
stratum-node-core ─┬─ stratum-node-config
                   ├─ stratum-store ──────────────┐
                   ├─ stratum-signer (lib) ───────┤
                   ├─ stratum-work-wire ──────────┼─ stratum-controller
                   │        ├──────────────────── stratum-pod-proxy ── stratum-gate (lib: grammar, buckets; Q2)
                   │        │                        └─ stratum-signer (lib: AppClient)
                   │        ├──────────────────── stratum-runner ── bollard (only here)
                   │        └── stratum-node-sdk ── stratum-report (bins: stratum-report, stratum-probe)
                   └─ stratum-node-cli
stratum-fake-docker: axum, tokio, serde_json only (test support)
```

Invariants this enforces:

- **bollard is a dependency of `stratum-runner` alone.** E3b.34 requires this, and a CI check is cheap: `cargo tree -e normal -i bollard --workspace` must show `stratum-runner` as the only dependent (normal edges only, so a test-only use elsewhere would also be caught by review, and none is planned).
- **The SDK does not link the signer, the store or `age`.** The report image stays small, and a job library cannot reach custody code.
- **The internal wire types are not published.** Publishing them in `stratum-node-core` would freeze an internal protocol, and E3b.35 names only the tenant-visible types for publication.

### 3.2 `stratum-node-core` (published): new modules

These are the tenant-visible types E3b.35 lists ("manifest, installation, job, directory `app_keys`, the ACL test"). Every enum is `#[non_exhaustive]`, because the `exhaustive_enums` lint is a warning and CI runs with `-D warnings`.

| Module | Items | Rules it carries |
|---|---|---|
| `manifest` | `Manifest { name, version, image_id: ImageId, profile: Profile, containers: Vec<ContainerGrant>, workspace: WorkspaceMode, max_body_bytes: u64, limits: ManifestLimits }`; `ContainerGrant { path, modes: Vec<AclMode>, operations: Vec<PodMethod> }`; `ManifestLimits { cpus: Option<MilliCpus>, memory_bytes, pids, tmp_bytes, timeout_secs: Option<u64> }`; `JobCeilings`; `ValidManifest` (defaults applied); `ManifestError` (one variant per row of the validation list, so E3b.5's refusal table names its case); `ImageId` (`sha256:` + 64 lower-case hex) | Contract "The manifest": JSON with unknown members refused (`#[serde(deny_unknown_fields)]` on every struct); 1–8 containers; modes `Read` or `Read`+`Write`; operations within `GET`, `HEAD`, `PUT`, `DELETE`; `PUT` and `DELETE` only with `Write`; no duplicate path; the path rule, applied through `PodPath::parse` on `/pods/<owner>/<path>` with `is_container()`, `!is_acl()` and first segment not `profile`; limits above zero and at or below the ceiling; `tmp_bytes < memory_bytes`; `timeout_secs >= 240`. Defaults are "1 CPU, 512 MiB, 128 processes, 64 MiB scratch, 600 s". `cpus` is a decimal number held as millicpus ([Q15](#q15)); `max_body_bytes` is required ([Q15](#q15)) |
| `grant` | `render_offered(app: &DidNostr, owner: &DidNostr, containers: &[ContainerGrant]) -> OfferedGrant { turtle, sha256, containers: Vec<OfferedContainer { path, turtle, sha256 }> }` | Contract "The offered grant": one `acl:default <C>` authorisation per container, agent the key's `did:nostr`, the manifest's modes. Byte-for-byte identical in the controller and the client, so the hash is checkable ([Q11](#q11)) |
| `schedule` | `Schedule::new(schedule_secs, activated_at)`, `period_bounds(n)`, `ended_periods(last_seen, now)`, `latest_ended(now)` | Contract "Schedule": 0 or 300–604800; the anchor is the activation time rounded down to a multiple of the interval; period `n` covers `[anchor + n·i, anchor + (n+1)·i)` |
| `installations` (wire, like `members.rs`) | `ApplicationId`, `InstallationId`, `JobId` (32 lower-case hex, [Q19](#q19)); `ApplicationState`, `InstallationState`, `GrantState`, `JobState`, `KeyReason`; `Enforcement { authorisation, keys, work }` with `Authorisation::{Enforcing, Enforced}`, `KeysPart::{Disabling, Disabled}`, `WorkPart::{Stopping, Stopped}`; the request and response bodies of every administrator and tenant route in [§3.6](#36-controller-administrator-and-tenant-routes), each `POST` body carrying `operation_id` as `MemberActionRequest` does (`members.rs:101`) | Contract "Wire shapes", tenant and administrator tables |
| `members` (changed) | `MemberView` gains `authorisation`, `keys`, `work` and `workspace: Option<WorkspaceView>` (always `None` in 3b-2) | Contract: "`GET /api/v1/members/{pk}` gains `authorisation`, `keys`, `work`, `workspace`" |
| `directory` (new; the gate keeps its own parser) | `DirectoryAppKey { pk, owner }` wire entry | Contract "Directory (`gate.sock`), changes". The controller already emits it (3b-1); this only gives it a published type |
| `error_code` (changed) | `LEASE_REVOKED` 403, `OUTSIDE_GRANT` 403, `LEASE_STARTING` 503, `LEASE_EXPIRED` 503 ([Q6](#q6)), `BUSY` 503, `POD_AUTH_REFUSED` 503, `KEY_DISABLED` 403, `NO_WINDOW` 403, `OUTSIDE_POD` 403, `PAYLOAD_RULE` 400, `APPLICATION_UNAVAILABLE` 409, `IMAGE_HAS_VOLUMES` 409, `IMAGE_ABSENT` 409, `WORKSPACE_UNAVAILABLE` 409, `CONTAINER_IDENTITY_CONFLICT` 409; `ALL` extended. `WORKSPACE_PRESENT` and `WORKSPACE_IN_USE` belong to 3b-3 and are added then | Contract "New error codes" |

### 3.3 `stratum-work-wire` (new, unpublished): the internal sockets

Dependencies: `stratum-node-core`, `serde`, `serde_json`, `hex`, `sha2`, `subtle`, `getrandom`, `zeroize`, `rustix` (the workspace entry gains the `time` feature for `clock_gettime(Monotonic)`).

**`lease` module**

- `LeaseId([u8; 16])` (32 lower-case hex). It converts to and from `stratum_signer::wire::LeaseId` by bytes; the conversion lives in the controller and the proxy, so the SDK never links the signer.
- `LeaseSecret`: 32 bytes from `getrandom`, `Zeroize` on drop.
  - `Debug` and `Display` print `LeaseSecret(<redacted>)`.
  - `expose_hex()` is the one way to read it.
  - `sha256()` returns `[u8; 32]`.
  - `LeaseSecret::verify_presented(presented: &str, stored: &[u8; 32]) -> bool` refuses anything but 64 lower-case hex before it hashes, then compares with `subtle::ConstantTimeEq`.
  - Serialisation is hand-written and exists only inside `runner::CreateRequest`'s `JobEnv`.
  - Contract: "compared in constant time … A secret that is not 64 lower-case hex characters is refused before hashing. Nothing about the secret is logged."
- `MonoNanos(u64)` and `mono_now()`, from `CLOCK_MONOTONIC`. Contract: "`not_after`: the controller's `CLOCK_MONOTONIC` reading plus 30 s … containers on both daemons share one time namespace".

**`runner` module (`runner.sock`, HTTP/1.1 + JSON)**

Contract: "Runner socket" table. Plan additions are marked ⊕.

| Route | Request | Answer | Refusals |
|---|---|---|---|
| `GET /v1/info` | — | `Info { boot, node, daemon: DaemonInfo { version, cgroup_version, cgroup_driver, live_restore, security_options }, images: Vec<ImageId>, slots: Vec<SlotInfo> }`, `slots` empty in 3b-2 | — |
| ⊕ `GET /v1/images/{image_id}` ([Q12](#q12)) | — | `ImageFacts { image_id, volumes: Vec<String> }` | 404 `image_absent` |
| `POST /v1/containers` | `CreateRequest { lease, owner, generation, installation, image_id, limits: RunLimits { cpus_milli, memory_bytes, pids, tmp_bytes }, env: JobEnv, workspace: Option<WorkspaceMount>, not_after: MonoNanos }` ([Q14](#q14)). `JobEnv` is a struct with exactly the five upper-case names, `deny_unknown_fields` (an extra name is refused by the parser; a duplicate is refused by serde), plus the optional names of [Q4](#q4) | `Created { name, id, state, limits_verified }`. `limits_verified: false` means the runner has already killed it; the controller fails the attempt `limits_not_applied` | 400 `bad_request` (field named, never echoing a value); 409 `image_absent`, `image_has_volumes`, `container_identity_conflict`; ⊕ 409 `create_expired` (past `not_after`, [Q14](#q14)) |
| `POST /v1/containers/{lease}/stop` | — | `Stopped { state, exit_code }` | 404 `not_found` (no container of this node for that lease) |
| `POST /v1/owners/{pk}/stop` | — | `{ remaining: [{ lease, state }] }` | — |
| `GET /v1/containers?owner=<pk>` (⊕ `owner` optional, [Q8](#q8)) | — | `{ containers: [ContainerEntry { lease, owner, generation, installation, state, started_at, exit_code, slot }] }` | — |
| `DELETE /v1/containers/{lease}` | — | `{}`. Refused while the container is running | 409 `conflict` |

- Labels ([Q14](#q14)): `org.stratum.node` (node DID), `org.stratum.owner`, `org.stratum.generation`, `org.stratum.installation`, `org.stratum.lease`, `org.stratum.profile` (`job/1`, the versioned profile).
- Name: `stratum-<first 16 hex of the node key>-<lease>`.
- `RunnerClient`: blocking, Unix socket, a 10 s default timeout per call, modelled on `stratum-signer/src/client.rs:75-140` (copied, since that one is crate-private). It is called from `spawn_blocking`, as the controller calls the signer today.

**`proxy` module (`proxy.sock` and lease sockets)**

- `LeaseViewQuery { proxy: BootId, epoch, after, wait, pod_auth_refused: u64 }` (⊕ the count, [Q7](#q7)).
- `LeaseView { epoch, rev, lease_secs: 300, canonical_origin, leases: Vec<ViewLease> }`.
- `ViewLease { lease, state: ViewLeaseState::{Claimed, Started, Ended ⊕ (Q13)}, secret_sha256, installation, app_pk, owner, generation, deadline, max_body_bytes, containers }`, exactly as the contract's route table, with `ended` added.
- `ResultReport { lease, outcome: Outcome::{Created, Existing, Conflict, InsufficientStorage, NotGranted}, resource, sha256, length }` and `ResultAck { job, state }`.
- `JobResult`: the same as `ResultReport` without `lease`, for `POST /_lease/v1/result`.
- `canonical_body_sha256(&ResultReport)`: the idempotency key. It hashes the body re-serialised with sorted keys and no whitespace, so that the controller and the proxy agree.
- Types only. The `proxy.sock` client lives in `stratum-pod-proxy`, its only caller, built on the gate's upstream exchange ([Q2](#q2)), so `stratum-work-wire` (and the SDK above it) links neither tokio nor the gate.

### 3.4 Signer: used as built

- The proxy calls `AppClient::sign(pk, lease, method, url, payload)` (`client.rs:382`).
- The controller calls `SignerBridge::{create_key, open_window, close_window}` (`signer_client.rs:390-430`) and the existing enable, disable and destroy sync.
- A window's `until` is the lease deadline in Unix seconds, and the signer refuses more than a day ahead (`custody.rs:35`, `:669`). The 3600 s timeout ceiling is far inside that.

### 3.5 Gate

- **Tenant forwarding** (`handler.rs:537-569`, E3b.6).
  - Paths: exactly `GET /api/v1/catalogue`; `GET` and `POST /api/v1/installations`; `GET` and `POST` on `/api/v1/installations/<id>` and `/api/v1/installations/<id>/<action>`. The grammar exists in `is_tenant_route` (`handler.rs:52`); the method table is new.
  - Refusals before forwarding: an application key, 403 `app_forbidden`; a suspended member, 403 `suspended`; anyone else not `active`, 403.
  - The body limit is 64 KiB, and requests go to `tenant.sock` (`lib.rs:351`).
  - Not on the proxy listener, which keeps 3b-1's 403.
- **Reuse surface for the proxy** ([Q2](#q2)): a new `pub mod wire` in `stratum-gate/src/lib.rs` re-exporting, with documentation:
  - `parse_request_head`, `RequestHead`, `GrammarError`, `Conn`;
  - `parse_response_head`, `response_framing`, `reason`;
  - `upstream::{exchange, Target, Outgoing, Answer, relay, read_limited}`;
  - `ratelimit::TokenBucket` (extracted from `PodRateLimiter` without changing its behaviour).

  Wave 0 does this, so no wave-1 engineer edits these files.

### 3.6 Controller: administrator and tenant routes

Contract tables "Administrator routes" and "Tenant routes" are used verbatim. Additions the engineers must know:

- **Authentication.** Tenant routes arrive on `tenant.sock` (`api/tenant.rs:326`, which gains routes). The controller verifies the signature against `<canonical_origin><path>` (`RequestCtx::authenticate_mutation`, `api/context.rs:99`) and refuses any signer that is not the installation's owner, the administrator included (E3b.6). Administrator routes use `authenticate_admin` (`context.rs:154`).
- **Operation IDs.** Every `POST` binds `operation_id` to action, target, generation and body through `Mutation::with_operation_id`, as `api/lifecycle.rs:101` does.
- **Status codes.** `application_unavailable` 409 when the application is not `approved` at install. `workspace_unavailable` 409 for any workspace mode other than `none` (always, in 3b-2; E3b.28a). An invalid manifest is 400 `invalid` with `error.field`, and `image_absent` or `image_has_volumes` is 409 ([Q6](#q6)).
- **Consent stores the request verbatim:** the body bytes and the NIP-98 `Authorization` event, in `installation.consent_request` and `installation.consent_event` (`schema.rs:291-292`).
- **Order of effects** (D06, intent first):

| Route | Under which locks | Commit, effect, record |
|---|---|---|
| `POST /installations` | writer, owner | commit the row with no key and the grant rows `offered`, then signer `create_key`, then record the public key on the installation and in `app_key` in one transaction. A restart finishes a row with no key, and the orphan reconcile stays safe because creation holds the writer lock (contract, Restore) |
| `/consent` | owner | commit `active` with the key desired enabled (raises `key_rev`), then signer enable, then the confirmation, then the answer. A crash before the confirmation is finished by the key sync worker (`keysync.rs`) |
| `/withdraw` | owner, directory reservation | commit everything listed in "Withdrawal, step by step" step 1 and publish the revision, answer `enforcing`, then wake the enforcement worker |
| `/run` | owner | `create_job` returns the existing job for that period |
| `/cleanup` | owner | per container, `withdrawn` → `cleanup_reported` |
| `/resume` | owner, directory reservation | removes `restore` only, under the Restore rule |

### 3.7 Store methods

**Existing (used as built).** `record_app_key`, `enable_app_key`, `disable_app_key`, `clear_app_key_disable_reason`, `mark_app_key_destroyed`, `record_app_key_confirmation`, `mark_all_app_keys_restored_with_operation`, `app_key(s)`, `undestroyed_app_keys`, `directory_app_keys` (`app_key.rs:487-937`); `suspend_member`, `resume_member`, `remove_member` (`lifecycle.rs:435`, `:521`, `:686`); `record_operation`, `stored_response`, `append_audit` (`store.rs:956-1041`).

**Missing (wave 0 writes all of them).** Each method is one immediate transaction, guarded by source state and generation. A failed guard changes nothing and writes no record (E3b.30).

| Group | Method | Audit actions |
|---|---|---|
| Application | `approve_application(NewApplication, &Mutation)`; `withdraw_application(id, &Mutation)`; `reapprove_application(id, &Mutation)`; `disable_application(id, &Mutation) -> Disabled { keys, revoked: Vec<LeaseRef> }` (adds `application` to every installation's key, revokes current leases and cancels their jobs, in one transaction); `application(id)`; `applications() -> Vec<(Application, installation_count)>` | `application.approved`, `application.withdrawn`, `application.disabled`, `key.disabled`, `lease.revoked`, `job.cancelled` |
| Installation | `create_installation(NewInstallation { id, application, owner, generation, schedule_secs, workspace_mode, offered: OfferedGrant }, &Mutation)`; `attach_installation_key(id, NewAppKey)` (sets `installation.app_pk` and inserts `app_key` in one transaction); `installations_without_key()`; `consent_installation(id, owner, generation, grant_sha256, request, event, &Mutation)`; `withdraw_installation(id, owner, generation, &Mutation) -> Withdrawn { cleanup_pending, revoked, cancelled }`; `report_cleanup(id, containers, event, &Mutation)`; `resume_installation_after_restore(id, owner, generation, &Mutation)`; `installation(id)`; `installations_of(owner)`; `installation_summaries()` (key reasons, job counts by state, grant state); `grant_records(id)` | `installation.created`, `key.created`, `consent.recorded`, `key.enabled`, `installation.withdrawn`, `key.disabled`, `grant.cleanup_reported`, `installation.removed` |
| Job and lease | `create_job(installation, period, generation, Actor) -> JobCreate::{Created, Existing}`; `skip_periods(installation, periods)`; `eligible_jobs(now, limit)`; `claim_lease(job, ClaimArgs { lease, secret_sha256, deadline, now }) -> Result<Lease, ClaimRefused>` (reads member, installation, key and application in the same transaction); `start_lease(lease, container_name, now)` (counts the attempt); `count_started_attempt(lease)` (recovery, when the runner lists a start); `record_result(lease, &ResultReport, body_sha256, ack_bytes) -> ResultOutcome::{Recorded, Identical(ack), Conflict}`; `end_lease_without_result(lease, exit_code, now)` (sets `next_eligible_at` to +30 s or +120 s, or `failed`); `expire_lease(lease, now)`; `expire_leases_after_restore()`; `current_leases()`; `current_leases_of(owner)`; `recently_ended_leases(since)` ([Q13](#q13)); `lease(id)`; `jobs_of(installation)`; `last_period(installation)` | `job.created`, `job.skipped`, `lease.claimed`, `lease.started`, `job.succeeded`, `job.conflict`, `lease.ended`, `job.failed`, `lease.expired` |
| Changes to existing | `suspend_member` and `remove_member` gain lease revocation and pending-job cancellation in their transaction (`lifecycle.rs:487`, `:743`); `remove_member` marks every installation `removed` | `lease.revoked`, `job.cancelled`, `installation.removed` |

- No method touches `workspace_slot` in 3b-2 (the 3b-3 seam).
- No schema change ([Q16](#q16)). Facts not in v4 (container shown stopped, window closed, creates of unknown outcome) are held in memory and recomputed after a restart from the runner list and the signer's `GET /v1/keys`.

### 3.8 Sockets: paths, modes and ownership

Paths inside containers are fixed by the image and the Compose file. Host paths are Compose variables, never node configuration (contract "Configuration added").

| Socket | Made by | Path in the maker | Mode | Reached by (mount, path) | Separation rests on |
|---|---|---|---|---|---|
| `signer-app.sock` | signer (exists) | `/run/signer-app/signer-app.sock` | as built | proxy: `signer-app:/run/signer-app:ro` | Only the proxy mounts `signer-app` (E3b.33) |
| `proxy.sock` | controller | `/run/proxy/proxy.sock`, bound like `sockets.rs` (temporary name, mode 0600, rename; a stale socket is replaced, any other file refuses) | 0600 (both are node-mapped 65532) | proxy: `proxy-run:/run/proxy:ro` | Only the proxy and the controller mount `proxy-run` |
| `runner.sock` | runner | `/run/runner/runner.sock`; unlink a stale socket only, `bind`, then **`chmod 0660`** | 0660 | controller: runner bridge bind, read-only, at `/run/runner` | The bridge ACL (only the tenant daemon user can create it); only the controller mounts the bridge |
| `<lease>/pod.sock` | proxy | `/run/leases/<lease>/` created with mode **0750**, then `pod.sock` bound and **`chmod 0660`**; recreated at the same path after a proxy restart | 0660 | job: host `<lease bridge>/<lease>` bind (`HostConfig.Mounts`, `type: bind`, read-only) at `/run/stratum`, so `/run/stratum/pod.sock` | The directory mount, plus the lease secret |
| Tenant daemon socket | tenant daemon | host `<tenant runtime dir>/docker.sock` | daemon's | runner: `/var/run/docker.sock` | Only the runner mounts it |
| Cgroup slice (read-only) | systemd | host `<tenant user manager's container slice>` | — | runner: `/sys/fs/cgroup-tenant:ro` (flag `--cgroup-root`) | Read-only mount (host spike, X1) |

- The `chmod` after `bind()` is a code requirement (contract, "Processes and networks"), and each binary has a unit test that asserts the mode after bind under a restrictive umask (`umask 077`).
- **Compose must use the long bind syntax with `bind.create_host_path: false`** for both bridges and the cgroup slice. The short `src:dst` form creates a missing host directory, the same fault the contract forbids in the runner's own `Mounts` (host spike, X2).

### 3.9 Command-line flags of each new binary

| Binary | Flags (defaults) |
|---|---|
| `stratum-pod-proxy` | `--controller-socket /run/proxy/proxy.sock`, `--signer-socket /run/signer-app/signer-app.sock`, `--gate gate-proxy-listener:7462` (resolved at each connect, because a restarted gate can change address), `--lease-dir /run/leases`. Clocks and limits are replaced only through a test constructor, as the gate does (`ratelimit.rs` `PodRateLimits`) |
| `stratum-runner serve` | `--socket /run/runner/runner.sock`, `--docker-socket /var/run/docker.sock`, `--node <did:nostr>`, `--lease-bridge <host path as the tenant daemon sees it>`, `--cgroup-root /sys/fs/cgroup-tenant`, `--max-cpus 4`, `--max-memory-bytes 4294967296`, `--max-pids 512`, `--max-tmp-bytes 1073741824` ([Q21](#q21)). 3b-3 adds `--workspace-root` and the slots |
| `stratum-runner normalise-profile` | Reads `docker inspect` JSON on stdin and prints the normalised profile ([§3.13](#313-the-runtime-boundary)), **with `Config.Env` dropped**. The host trial uses it for E3b.13 and E3b.16, so no evidence file can carry a lease secret |
| `stratumd serve` (gains) | `--proxy-socket-dir /run/proxy`, `--runner-socket /run/runner/runner.sock` |
| `stratum-report` | none in the image. `--lease-dir <path>` (default `/run/stratum`) for the fake engine, which appends it; the real runner sets no command ([Q4](#q4)) |
| `stratum-probe` | A subcommand per probe: `mountinfo`, `net`, `limits-memory`, `limits-pids`, `limits-cpu`, `limits-tmp`, `head-loop` (250 ms, E3b.21), `flood` (E3b.11), `exit-with <code>`. Same `--lease-dir` |
| `stratum-fake-docker` | `--socket`, `--state-dir`, `--cgroup-root`, `--image <id>=<binary>[,volume=<path>]` (repeatable). Behaviour switches (create delay, create timeout, ignore limits, daemon restart) through a control route `/_fake/v1/…` on the same socket |

### 3.10 Compose

- **Node project (`deploy/compose.yml`):**
  - `node` gains `proxy-run:/run/proxy` (rw) and the runner bridge (long bind, read-only) at `/run/runner`, plus the two flags above.
  - A new `proxy` service on the new `proxy` image stage: `<<: *hardening`, network `proxy-gate` only, `signer-app:/run/signer-app:ro`, `proxy-run:/run/proxy:ro`, the lease bridge (long bind, rw) at `/run/leases`, `restart: unless-stopped`. It does not mount `run` (contract).
  - New volume `proxy-run`.
- **Tenant project (`deploy/tenant-compose.yml`, new):** one `runner` service.
  - `user: "0:0"`, `network_mode: none`, `cap_drop: [ALL]`, `security_opt: [no-new-privileges:true]`, `read_only: true`, `restart: unless-stopped`.
  - Mounts: the daemon socket, the runner bridge (rw), the cgroup slice (read-only), each a long bind with `create_host_path: false`.
  - Flags from variables: `STRATUM_NODE_DID`, `STRATUM_LEASE_BRIDGE`, `STRATUM_RUNNER_BRIDGE`, `STRATUM_TENANT_DOCKER_SOCKET`, `STRATUM_TENANT_CGROUP_SLICE`. The project name is a variable too, so a trial project runs beside the operator's (contract "Deployment").
- **Images:** new stages `proxy`, `runner`, `report` and `probe` on the same distroless base as the `gate` stage (`deploy/Dockerfile:146`), each declaring **no `VOLUME`**. The report and probe images are loaded into the tenant daemon by the administrator (contract Q14), so the deploy README documents saving them on the node daemon and loading them as the tenant daemon user.
- **`deploy/registry-workspace.sh`:** `internal=` gains `stratum-work-wire stratum-pod-proxy stratum-runner stratum-node-sdk stratum-report`, never `stratum-fake-docker`. bollard then enters `deploy/Cargo.lock` at the release refresh (wave 5).

### 3.11 Client commands and exit codes

Names proposed in [Q6](#q6). Each command signs as today and honours `--json`.

| Command | Route(s) | Notes |
|---|---|---|
| `stratum app catalogue` | `GET /api/v1/catalogue` | |
| `stratum app install <application> [--schedule <secs>] [--workspace none\|read\|write] [--yes]` | `POST /installations`, pod ACL reads and writes, `POST …/consent` | Preview as in "The client previews": the diff, owner, application, version, image ID and the D12 statement. Writes are conditional with the reread before each; read back and compare parsed statements; check `pending_consent` before each write; remove what was written on refusal |
| `stratum app list`, `stratum app show <id>`, `stratum app jobs <id>` | the `GET` routes | Every `app` command shows a withdrawn grant without a cleanup report (contract "Grant") |
| `stratum app run <id> --period <n>` | `POST …/run` | |
| `stratum app withdraw <id>` | `POST …/withdraw`, then the cleanup | |
| `stratum app cleanup <id>` | ACL edits with `If-Match`, read back, `POST …/cleanup` | |
| `stratum app resume <id>` | `POST …/resume` | |
| `stratum application add <manifest.json>` / `list` / `withdraw <id>` / `approve <id>` / `disable <id>` | the administrator application routes | |
| `stratum installations` | `GET /api/v1/installations` | |

Exit codes: 37 stays unassigned (freed by review). New codes from 39: `workspace_unavailable` 39, `application_unavailable` 40, `image_absent` and `image_has_volumes` 41, a read-back mismatch or refused consent 42, cleanup still pending 43, an ACL statement the client does not evaluate 44 ([Q6](#q6)). Codes only a job ever sees (`lease_*`, `outside_grant`, `busy`, `pod_auth_refused`) fall to 21 as unknown.

### 3.12 Controller locks and shared wiring

**Lock order**, never reversed. *As built, the owner lock is taken first, then `Core.writer`, then the `Core` mutex (the lead's brief, after the plan's review; see `step-3b2-wave0-wiring.md`, Decisions 1). The numbering below and the "writer, owner" order in §3.6 are superseded by that. The directory reservation is taken inside the `Core` mutex, never before it: `quota.rs`, the lifecycle handlers and `Directory::reserve` all hold `Core` first, and the wave 1 routes follow them (`step-3b2-wave1-api.md`). The full order is owner lock, writer lock, `Core`, reservation.*

1. `Core.writer` (`tokio::Mutex`, `server.rs:379`): key create and destroy, and backup.
2. **The owner lock**: new `work/owners.rs` holds `OwnerLocks: std::Mutex<HashMap<DidNostr, Arc<tokio::Mutex<OwnerWork>>>>`.
3. The directory `Reservation`.
4. `Core` (`std::Mutex`, `server.rs:401`). It is **never held across an `.await`**: every store call runs in `spawn_blocking` or in a short synchronous section.
5. The `SignerBridge` internal mutex.

`OwnerWork` holds `unknown_creates: Vec<(LeaseId, MonoNanos not_after)>` and `last_create_finished`. It is the one structure both the launch path and the enforcement worker read for "What stopped means" rule 3, so it is written and tested in wave 0.

**Shared files with one owner each.** `server.rs` (App fields, socket binding), `api/mod.rs` (loopback route table, `readyz`), `api/tenant.rs` (the merge line only), `main.rs` (flags) and `lib.rs` (`ServeOptions`) are edited in wave 0 only. The same rule covers every file that declares modules or test targets. Wave 0 creates each one with its final `mod` lines, and each declared file holds module documentation only:
- `crates/stratum-controller/tests/step3b2/main.rs` (a new auto-discovered test target, like `tests/step2/main.rs`; no `Cargo.toml` edit), declaring `api`, `work` and `enforce`;
- `crates/stratum-gate/tests/gate/main.rs`, gaining `mod tenant;`;
- `crates/stratum-e2e/tests/e2e/main.rs`, gaining `mod step3b2_work; mod step3b2_enforce; mod step3b2_restore;`;
- `crates/stratum-e2e/tests/e2e/support/mod.rs`, gaining `pub mod work;`.

- Wave 0 adds the App fields: `runner: RunnerClient`, `owners: OwnerLocks`, `proxy_view: ProxyView`, `work: WorkHandles`.
- It adds the two flags and the router wiring. The controller has **one router per socket** (`api/mod.rs:103-115`, bound at `server.rs:794`, `:848`, `:857`), so:
  - `api::catalogue::router` (administrator routes) merges into the loopback `api::router` in `api/mod.rs`;
  - `api::installations::router` (tenant routes) merges into `tenant::router` in `api/tenant.rs:326`, a one-line edit wave 0 owns;
  - `api::proxy::router` gets a new `api::proxy_router` and is bound **alone** on `proxy.sock` in `server.rs`, as `gate.sock` is.

  Never put tenant or proxy routes on the loopback router: `tenant.sock` would answer the gate's forwards with 404, and the two `GET /api/v1/installations` routes (administrator and tenant) would collide in one axum router, which panics at construction.
- It spawns `work::scheduler::run`, `work::reconcile::run` and `work::enforce::run`.
- Each named function exists in wave 0 with its final signature and its real first behaviour: the routers serve their routes' 404 until wave 1 adds handlers, and the workers return at once when the node has no runner configured.
- After wave 0, a wave-1 engineer who needs a shared-file change asks the wave-0 owner, who makes it.

### 3.13 The runtime boundary

In `stratum-runner/src/backend.rs`:

```rust
pub trait RuntimeBackend: Send + Sync + 'static {
    fn info(&self) -> impl Future<Output = Result<DaemonInfo, BackendError>> + Send;
    fn image(&self, id: &ImageId) -> impl Future<Output = Result<Option<ImageFacts>, BackendError>> + Send;
    fn images(&self) -> impl Future<Output = Result<Vec<ImageId>, BackendError>> + Send;
    fn create(&self, spec: &ContainerSpec) -> impl Future<Output = Result<ContainerHandle, BackendError>> + Send;
    fn start(&self, id: &ContainerId) -> impl Future<Output = Result<(), BackendError>> + Send;
    fn inspect(&self, name: &str) -> impl Future<Output = Result<Option<ContainerFacts>, BackendError>> + Send;
    fn list(&self, node: &DidNostr) -> impl Future<Output = Result<Vec<ContainerFacts>, BackendError>> + Send;
    fn stop(&self, id: &ContainerId, grace: Duration) -> impl Future<Output = Result<(), BackendError>> + Send;
    fn kill(&self, id: &ContainerId) -> impl Future<Output = Result<(), BackendError>> + Send;
    fn remove(&self, id: &ContainerId) -> impl Future<Output = Result<(), BackendError>> + Send;
}
pub trait CgroupReader: Send + Sync + 'static {
    fn read(&self, full_id: &ContainerId) -> Result<CgroupLimits, CgroupError>; // cpu.max, memory.max, memory.swap.max, pids.max
}
```

- **The runner builds `ContainerSpec` from the fixed profile** (`profile.rs`); the backend only translates it.
  - `DockerBackend` (bollard) writes `HostConfig.Mounts` with `type: bind` and never `Binds`, never `StorageOpt`, `LogConfig { type: "none" }`, `NetworkMode: "none"` and the rest of "The profile is fixed in the runner's code".
  - `FsCgroupReader` reads `<cgroup-root>/docker-<full id>.scope/…`.
  - The server is generic over `B: RuntimeBackend, C: CgroupReader` (static dispatch; return-position `impl Trait` in traits is stable since Rust 1.75).
- **`profile::expected(&ContainerSpec)` and `profile::normalise(&serde_json::Value)`** produce one `NormalisedProfile` (versioned, `job/1`). It holds the fields E3b.13 lists, with runtime mounts listed separately and `Config.Env` never included.
  - The identity check for `container_identity_conflict` uses it.
  - Unit tests compare `expected` with the fake's recorded spec.
  - The host trial compares it with `docker inspect` through `normalise-profile`.
- **Three test shapes:**

| Shape | Where | What it proves |
|---|---|---|
| `FakeBackend` (in-process, `#[cfg(any(test, feature = "fake"))]`) with `FakeCgroup` | runner unit and server tests | Validation (E3b.14), the identity conflict, per-owner ordering (rule 2), `not_after`, a cgroup that is missing or wrong → kill and `limits_not_applied` (E3b.15), two runners for two node DIDs on one fake daemon (E3b.14) |
| `stratum-fake-docker` (out of process, Docker Engine API subset on a Unix socket), driving the **real `DockerBackend`** | runner integration tests; every e2e scenario here | bollard's request building (`Mounts`, no `Binds`, no `StorageOpt`, `LogConfig none`), recorded and compared with the expected profile (E3b.13 here). Jobs run as host child processes (`stratum-report`, `stratum-probe`) in their own process group (`CommandExt::process_group(0)`, safe), so they **outlive a killed runner** (E3b.18). It writes the cgroup files from the create request under `--cgroup-root`, or withholds them in ignore-limits mode (E3b.15). It supports delayed and timed-out creates (E3b.23), images that declare volumes (E3b.28a), a "daemon restart" that exits everything with 137 (E3b.18), and label filters (E3b.14) |
| Real tenant daemon | host trial only | E3b.13, E3b.15 and E3b.16 against the real daemon; namespaces, `mountinfo` and network |

The Docker API subset the fake serves is pinned by the bollard calls `DockerBackend` makes. The runner engineer writes that list in the fake's module documentation, and the fake answers 501 to anything else, so an unexpected call fails loudly.

### 3.14 bollard and the MSRV

The contract leaves this open (X6, E3b.34: "If bollard 0.22.0 does not build at 1.89 the build lead chooses between an earlier bollard and raising the runner's own `rust-version`").

1. **Read before adding.** `cargo info bollard@0.22.0` prints the declared `rust-version` (facts §5.5 say none is declared), the feature list and the dependencies. Pick a Unix-socket-only feature set with no TLS stack (`default-features = false` plus the Unix-socket feature the listing names; do not guess the name), then run `cargo info` on its heavier dependencies (`hyper`, `hyper-util`, `hyperlocal` or its replacement, `tower-service`, `serde_with` if present) for their `rust-version`. This narrows the question but cannot settle it.
2. **The settling check.** Run `cargo +1.89 build -p stratum-runner --locked` in wave 0, then `cargo deny check` and `cargo audit`. The image builds with Rust 1.99 (`deploy/Dockerfile:39`), so the image build will not catch an MSRV failure; CI must run the 1.89 build explicitly.
3. **Resolver.** The workspace uses resolver 2 (`Cargo.toml:2`), which does not consider `rust-version`. Setting `resolver.incompatible-rust-versions = "fallback"` in `.cargo/config.toml` makes `cargo update` prefer versions compatible with 1.89. This is a lead decision ([Q22](#q22)), because it changes how the whole lockfile moves.
4. **If 1.89 fails,** try in order: an earlier bollard minor that builds; raising only `stratum-runner`'s `rust-version` (it is unpublished and alone in its image). Log the choice.

---

## 4. Open questions

Each question gives the recommended answer first, then the reason. The lead decides each one and, where it changes the contract text, logs it under "Contract changes". **Any question that changes a type in §3.2–§3.3, a socket route, or the Cargo configuration blocks wave 0:** Q1, Q2, Q3, Q4 (`JobEnv` names), Q6 (`LEASE_EXPIRED`), Q7 (query parameter), Q8 (optional owner), Q11, Q12 (images route), Q13, Q14, Q15 (millicpus, `max_body_bytes`), Q19 (ID types) and Q22 (`.cargo/config.toml`). The rest (Q5, Q9, Q10, Q16, Q17, Q18, Q20, Q21, Q23) can be settled during wave 1.

<a id="q1"></a>**Q1. Which proxy boot identifier wins?** The contract says "the controller accepts exactly one proxy boot identifier while one is live, as Step 3a does for the gate". E3b.12 says "A second proxy boot identifier is refused while the first is live". But Step 3a's rule as built is **newest wins**: the replaced identifier is refused from then on (`step-3a.md:65`; `directory.rs:20-33`).
*Recommend:* newest wins, the replaced identifier is refused, and no lease counts as enforced by a poll until 310 s after the last answer to the replaced proxy (the gate's rule, reused). Reword E3b.12's check to "a replaced proxy boot identifier is refused".
*Why:* E3b.18's crash point "proxy restarted (the container reconnects on the same path)" needs a restarted proxy to be served at once. Under refuse-while-live it would wait up to 300 s, and every job meanwhile would time out at `lease_expired`. The newest-wins rule keeps the security property, because only one proxy holds a live view.

<a id="q2"></a>**Q2. How does the proxy reuse the gate's HTTP grammar and buckets?** The contract says the proxy "runs Step 2's request grammar"; the code is `pub(crate)` in `stratum-gate`.
*Recommend:* wave 0 exposes a documented `stratum_gate::wire` module ([§3.5](#35-gate)), and the proxy depends on the `stratum-gate` library. Do not move the files.
*Why:* this uses the boundary that already exists. A move into a new crate would collide with the gate's tenant-forwarding change in wave 1 and would rewrite reviewed code. The cost is that the proxy links the gate's library code, which is unpublished and has light dependencies (tokio, serde).

<a id="q3"></a>**Q3. Where do the internal wire types live?**
*Recommend:* a new unpublished crate, `stratum-work-wire` ([§3.3](#33-stratum-work-wire-new-unpublished-the-internal-sockets)).
*Why:* in the runner crate they would make the controller link bollard. In `stratum-node-core` they would publish an internal protocol. In the controller, the proxy and the SDK would depend on the controller. The signer's pattern (wire types in the server's own crate) works only because the signer's dependencies are light.

<a id="q4"></a>**Q4. The report needs the period's start and end, but the job's environment carries only the period number.** The fixed environment has five names (contract "Containers and limits"), and the runner refuses any other. A manual-only installation (`schedule_secs` 0) has no interval.
*Recommend:* add two optional names, `STRATUM_PERIOD_START` and `STRATUM_PERIOD_END` (Unix seconds), set only when `schedule_secs > 0`. The report writes `null` for both on a manual installation. The SDK's lease socket path is `/run/stratum/pod.sock` unless the process is started with `--lease-dir`, which only the fake engine passes: the real runner sets no command.
*Why:* the alternative, having the job ask the proxy for the period bounds, adds a route to a socket the contract keeps minimal.

<a id="q5"></a>**Q5. What is in `STRATUM_POD`?** The format is undefined.
*Recommend:* the pod's root path, `/pods/<owner hex>/`. The job speaks origin-form targets to its lease socket and never needs the origin.
*Why:* a URL would invite the job to use the origin, and it has no network.

<a id="q6"></a>**Q6. New codes, exit codes and command names.**
- (a) `lease_expired` (the proxy's 503) is in neither `ErrorCode` nor the new-codes line. *Recommend:* add it to both.
- (b) No exit codes are given. *Recommend:* the table in [§3.11](#311-client-commands-and-exit-codes), starting at 39, with 37 left unassigned.
- (c) No command names are given. *Recommend:* `stratum app …` for the member and `stratum application …` and `stratum installations` for the administrator ([§3.11](#311-client-commands-and-exit-codes)).
- (d) No code is given for an invalid manifest. *Recommend:* 400 `invalid` (Step 1's code) with `error.field` naming the failed rule.

<a id="q7"></a>**Q7. How does the controller learn that the proxy holds a lease, and how do the proxy's counters reach `/readyz`?** The contract has `started` follow "after the proxy holds the lease", and readiness report "the count of `pod_auth_refused`".
*Recommend:*
- **Holding a lease.** The proxy creates `<lease>/pod.sock` before it sends its next poll, and that poll carries `after=<rev>`. A poll in the current epoch with `after` at or above the revision that listed the lease means the proxy holds it. The controller records, per lease, the view revision that listed it.
- **The counter.** The proxy reports the cumulative count as the query parameter `pod_auth_refused=<n>`, as the gate reports `drained` and `tainted`.
- **Reachability.** The proxy counts as "reachable" while a poll from the tracked boot is parked, or one was answered within the last 35 s.

<a id="q8"></a>**Q8. Can the runner list every owner's containers?** Reconcile "lists the runner's containers", but the route shows only `?owner=`.
*Recommend:* `owner` is optional. Without it, the runner lists every container carrying its node label.

<a id="q9"></a>**Q9. How does the controller learn that a container exited?** The runner has no push.
*Recommend:* the work engine polls `GET /v1/containers` every 2 s while any lease is `started`, on top of the 30 s reconcile. When it reads an exit code, it records it, then deletes the container.
*Why:* this is simple and bounded. A 2 s poll adds at most 2 s to the next attempt's eligibility, inside the 30 s backoff.

<a id="q10"></a>**Q10. Can the published client parse Turtle in production?** The client must parse arbitrary governing ACLs in order to refuse statements it does not evaluate (E3b.7). `oxttl` is a dev-dependency today.
*Recommend:* make `oxttl` a normal dependency of `stratum-node-cli`, and of nothing else, if `cargo info oxttl` shows a `rust-version` at or below 1.89 and `cargo deny` passes. Otherwise write a restricted parser that refuses anything outside the WAC subset.
*Why:* a hand-written Turtle parser is a security-relevant liability. A refusal-only subset parser is acceptable only as the fallback.

<a id="q11"></a>**Q11. The node offers one grant hash, but grants are written per container.** The store keeps `offered_turtle` and `offered_sha256` per container (`schema.rs:299-310`), while the tenant answer has one `grant: { turtle, sha256 }` and consent sends one `grant_sha256`.
*Recommend:* the combined `turtle` is the per-container blocks in manifest order, joined by one blank line, and `sha256` is its hash. The answer gains an additive `containers: [{ path, turtle, sha256 }]`, so the client writes each container's rule without re-parsing. Consent compares the combined hash, recomputed from the rows.

<a id="q12"></a>**Q12. How does approval read an image's volumes?** The runner table has no route that does.
*Recommend:* add `GET /v1/images/{image_id}` → `{ image_id, volumes }`, or 404 `image_absent`.

<a id="q13"></a>**Q13. What happens to the result-only receipt across a proxy restart, and who removes lease directories?** The contract keeps the socket and hash "for 300 s after a lease ends", but a restarted proxy has no hash for an ended lease.
*Recommend:* the lease view also lists leases ended within the last 300 s, with `"state": "ended"`, and the proxy serves only the result route on them. The proxy removes `<lease>/` once a lease has left the view. At start it removes only directories absent from its first successful answer.
*Why:* without this, a result resubmitted after a proxy restart is refused 404 at the proxy, even though the controller would return the stored acknowledgement.

<a id="q14"></a>**Q14. The runner's create body, labels and refusal code are not fully specified.**
*Recommend:* the shape in [§3.3](#33-stratum-work-wire-new-unpublished-the-internal-sockets):
- `not_after` as `CLOCK_MONOTONIC` nanoseconds;
- the `org.stratum.*` labels;
- 409 `create_expired` for a create received past its `not_after`;
- `limits_verified: false` meaning the runner has already killed the container.

<a id="q15"></a>**Q15. How are `cpus` and `max_body_bytes` represented?** `cpus` must give `cpu.max` exactly (`<cpus × 100000> 100000`). `max_body_bytes` has no default.
*Recommend:* accept a JSON number with at most three decimal places and hold it as millicpus (`u32`). The expected `cpu.max` is then `<millicpus × 100> 100000` and `NanoCpus` is millicpus × 10⁶, with no floating point anywhere after parsing. `max_body_bytes` is required, at least 1; the proxy applies `min(max_body_bytes, limits.max_pod_body_bytes)`.

<a id="q16"></a>**Q16. Is there a schema change?**
*Recommend:* no. Schema v4 is shipped, and E3b.31 accepted "All version 4 tables are created in 3b-1". The facts v4 lacks are held in memory and recomputed after a restart:
- "container shown stopped" from the runner list;
- "window closed" from the controller's close calls and, after a restart, from `GET /v1/keys` `windows`, with idempotent closes for every non-current lease of a key that reports open windows;
- creates of unknown outcome, which after a restart are all unknown by rule 3.

<a id="q17"></a>**Q17. What about query strings on lease socket pod routes?** The contract dispatches "on the exact target".
*Recommend:* refuse any query with 400. The report application needs none, and a query would have to pass the signer's path checks too.

<a id="q18"></a>**Q18. Which owner validates a manifest path?** Validation prefixes `/pods/<owner>/`, but at approval there is no owner.
*Recommend:* the node's own DID as a stand-in. The path rule is independent of the owner segment.

<a id="q19"></a>**Q19. What format do the IDs take?**
*Recommend:* application, installation and job IDs are 32 lower-case hex characters from the operating system's generator. They fit the tenant segment grammar, and the report's resource name `reports/<installation>-<period>.json` passes the path rule.

<a id="q20"></a>**Q20. What are the lease deadline and the window's `until`?**
*Recommend:* deadline = claim time + `timeout_secs`; the window's `until` = the deadline; `STRATUM_LEASE_DEADLINE` = the deadline. The time from claim to start counts against the timeout.
*Why:* the 240 s minimum and the 60 s cut-off were derived from "an attempt's retry window, from its start", and claim to start is seconds. A separate start allowance would be one more number to defend.

<a id="q21"></a>**Q21. Where do ceilings and concurrency live?**
*Recommend:* the runner's ceilings are its own flags, with the contract's defaults, and the controller checks against node configuration. `runner.max_concurrent_jobs` is enforced by the controller, counting current leases at claim. The runner refuses creates beyond the configured ceilings only.
*Why:* the contract has both sides refuse a limit above "its own configured ceiling". Concurrency needs the store's view.

<a id="q22"></a>**Q22. Should the resolver fall back to MSRV-compatible versions?** See [§3.14](#314-bollard-and-the-msrv).
*Recommend:* yes, set `incompatible-rust-versions = "fallback"` in `.cargo/config.toml`, and log it.

<a id="q23"></a>**Q23. Where does the probe image live, and how is it approved?**
*Recommend:* a second binary, `stratum-probe`, in `stratum-report`, with its own manifest approved in the tests and the trial. It holds `Read` on `reports-input/` and `Read`, `Write` on `probe/`, so that E3b.8b's outside-grant, read-only and ACL refusals each have a target.
*Why:* a separate crate would cost another unpublished crate for no gain.

---

## 5. Waves

The waves are 0 (shared foundations), 1 (eight parallel engineers), 2 (end to end here, with no Docker), 3 (host trial), 4 (review and fixes) and 5 (release, lead only). Each wave-1 engineer owns whole files; no file has two owners in one wave.

### 5.1 Wave 0: shared foundations

**The lead asked for one engineer; I recommend two** (0a and 0b, disjoint crates, no shared file). Wave 0 is about 9,000 lines with tests ([§8](#8-size-estimate)), and it is the critical path. With one engineer, 0a lands first, because wave-1 crates compile against it.

| Part | Owns (files) | Delivers |
|---|---|---|
| **0a: types, wiring, dependencies** | `Cargo.toml`, `Cargo.lock`, `.cargo/config.toml` ([Q22](#q22)); `crates/stratum-node-core/src/{manifest,grant,schedule,installations,directory}.rs` (new), `error_code.rs`, `members.rs`, `lib.rs`; `crates/stratum-node-config/src/{schema,config}.rs`; `crates/stratum-work-wire/**` (new); `crates/stratum-gate/src/{lib,http,upstream,ratelimit}.rs` (exposure only, no behaviour change); controller `server.rs`, `api/mod.rs`, `api/tenant.rs` (merge line), `main.rs`, `lib.rs`, `work/mod.rs`, `work/owners.rs` (new); the module- and test-declaring files listed in [§3.12](#312-controller-locks-and-shared-wiring) (`tests/step3b2/main.rs`, gate `tests/gate/main.rs`, e2e `tests/e2e/main.rs` and `support/mod.rs`); a `Cargo.toml` plus a `lib.rs` holding crate documentation only, for each of `stratum-pod-proxy`, `stratum-runner`, `stratum-node-sdk`, `stratum-report` and `stratum-fake-docker`, **with every dependency each will need declared now** | Everything in [§3.2](#32-stratum-node-core-published-new-modules), [§3.3](#33-stratum-work-wire-new-unpublished-the-internal-sockets), [§3.5](#35-gate) (exposure) and [§3.12](#312-controller-locks-and-shared-wiring); the `testing` feature of `stratum-work-wire` (a `ScriptedRunner` `runner.sock` server and a `ScriptedProxy` poller, so the controller engineers never wait for the runner or the proxy); the bollard MSRV build ([§3.14](#314-bollard-and-the-msrv)); E3b.32 (job limits) |
| **0b: store** | `crates/stratum-store/src/{application,installation,job}.rs` (new), `lifecycle.rs`, `audit.rs` (action names), `lib.rs`; `crates/stratum-store/tests/acceptance/{catalogue,jobs}.rs` (new) | Every method in [§3.7](#37-store-methods), with a per-transition test that a failed guard writes no record (E3b.30, the store half) |

**Exit criterion:** `cargo clippy --workspace --all-targets --locked -- -D warnings` and `cargo test -p stratum-node-core -p stratum-node-config -p stratum-store -p stratum-work-wire` pass, and `cargo +1.89 build -p stratum-runner --locked` has been run and its result logged.

### 5.2 Wave 1: eight engineers in parallel

| Engineer | Owns (files) | Builds | Tests alone, with | Waits for integration |
|---|---|---|---|---|
| **A: runner** | `crates/stratum-runner/**` (adds `[[bin]]`) | `RuntimeBackend`, `DockerBackend` (bollard), `FakeBackend`, `CgroupReader`, `profile.rs` (expected and normalise), validation, per-owner serialisation (rule 2), `not_after`, startup refusals (`live_restore`, cgroup v2 with the systemd driver, `seccomp`), the `runner.sock` server (axum on a `UnixListener`), `normalise-profile` | `FakeBackend` and `FakeCgroup`; once B lands, the real `DockerBackend` against `stratum-fake-docker` | Real daemon: wave 3 |
| **B: fake engine and e2e support** | `crates/stratum-fake-docker/**`; `crates/stratum-e2e/tests/e2e/support/{work.rs (new), binaries.rs}` | The Docker API subset ([§3.13](#313-the-runtime-boundary)), processes in their own group, cgroup file emulation, behaviour switches; the e2e `WorkStack` (node stack plus proxy, runner, fake engine and report images) Plain HTTP requests recorded against the fake (no bollard here); then A's real `DockerBackend` | — |
| **C: proxy** | `crates/stratum-pod-proxy/**` | Lease view poller (newest-wins boot, 300 s lease from the sending of the poll, a late answer renews nothing), lease directories and sockets (0750 and 0660), secret check, grammar and dispatch, the two lease checks, buckets, budget and concurrency, 60 s body deadline, signer call, one-shot forwarding, response relay, the two kinds of 401, the 10 s read stall, result relay, `ended` receipts ([Q13](#q13)), the counter ([Q7](#q7)) | A scripted signer socket, a scripted gate (TCP) and a scripted `proxy.sock`, each recording what it received; `ManualClock` | Real signer, gate and pod server: wave 2 |
| **D: controller API and gate tenant routes** | controller `api/catalogue.rs`, `api/installations.rs` (new); `crates/stratum-gate/src/handler.rs`; `crates/stratum-gate/tests/gate/tenant.rs` (new); controller `tests/step3b2/api.rs` (new) | Administrator application routes and the installation list; tenant routes: create (with key creation under the writer lock), consent (with enable confirmed), run, withdraw, cleanup, resume; refusals; application disable (wakes F); E3b.28a's controller half; the gate's tenant forwarding | Real signer binary (as the 3b-1 tests do), `ScriptedRunner` (`/v1/info`, `/v1/images`) | — |
| **E: controller work engine** | controller `api/proxy.rs`, `proxyview.rs`, `work/{scheduler,launch,reconcile,results,runner}.rs` (new); `tests/step3b2/work.rs` (new) | Scheduler (latest period, the rest `skipped`); claim → proxy holds → runner create (owner lock, `unknown_creates`) → limits verified → window open → `started`; the exit poll ([Q9](#q9)); end, expire and backoff; result route idempotency; container reconcile every 30 s; restart recovery (counting a start the runner records; expiring a `claimed` lease without counting it); `max_concurrent_jobs`; the runner node DID check | `ScriptedRunner`, `ScriptedProxy`, real signer, `ManualClock` | Kill points with real binaries: wave 2 |
| **F: controller enforcement, readiness, restore** | controller `work/{enforce,parts}.rs` (new), `api/members.rs`, `api/lifecycle.rs`, `restore.rs`, `readiness_work.rs` (new); `tests/step3b2/enforce.rs` (new) | The enforcement worker with cause checks (a suspension number, an installation); signer disable and destroy after no window is open; owner and lease stops; the `authorisation`, `keys` and `work` parts and rule 3; archive and remove waiting on the gate and proxy parts only; resume semantics; restore expiring leases at first start; `verify-restore` printing installations; `/readyz` runner and proxy fields | `ScriptedRunner` (delays, timeouts, down), scripted signer delays (the existing `tests/step2/relay.rs`), `ManualClock` | Three-place refusal: wave 2 |
| **G: client** | `crates/stratum-node-cli/src/{app.rs, application.rs, acl.rs (new)}`, `main.rs`, `exit.rs`, `lib.rs`; `crates/stratum-node-cli/tests/app.rs` (new) | Commands and exit codes ([§3.11](#311-client-commands-and-exit-codes)); ACL preview and materialisation (`acl:default` on the ancestor only; refuse what it cannot evaluate); conditional write with the reread; read-back by parsed statements; cleanup by edit; the pending display | Stub pod and scripted controller (`tests/support`) | Real pod server: wave 2 |
| **H: SDK, report, probe, deploy** | `crates/stratum-node-sdk/**`, `crates/stratum-report/**`; `deploy/Dockerfile`, `deploy/compose.yml`, `deploy/tenant-compose.yml` (new), `deploy/registry-workspace.sh`, `deploy/README.md`; `crates/stratum-e2e/tests/e2e/compose.rs` | The SDK (blocking: environment, lease client, retry table and cut-off, result report); the report (the idempotency path and the pause file); the probe subcommands; image stages with no `VOLUME`; services and long binds; Compose tests for both files (E3b.33, static half) | A scripted lease socket (a recorded HTTP server) and `ManualClock` for the retry table | Images on a real daemon: wave 3 |

Engineers D, E and F all work in the controller. Their files are disjoint, and they meet only through wave 0's `OwnerLocks`, `WorkHandles::wake(cause)` and the store methods.

### 5.3 Wave 2: end to end here (no Docker)

Two or three engineers. Each owns one new scenario file in `crates/stratum-e2e/tests/e2e/`: `step3b2_work.rs`, `step3b2_enforce.rs` and `step3b2_restore.rs`. They use only B's `WorkStack`, and any change it needs goes through B.

The stack is real binaries, `stratumd`, `stratum-gate`, `stratum-signer`, the pod server (`STRATUM_TEST_POD_SERVER`), `stratum-pod-proxy` and `stratum-runner`, with the runner talking to `stratum-fake-docker`, which runs `stratum-report` and `stratum-probe` as host processes.

What this proves and does not prove: it proves routing, authorisation, recovery and enforcement. It does **not** prove isolation (namespaces, network, mounts), which is wave 3.

### 5.4 Wave 3: host trial (real tenant daemon)

One engineer and the operator, from the host shell, after the owner's approval of host items 1–6 and 8. The installer's `check` runs before any change (E3b.36), then `prepare`, then a second node project and a tenant project beside the operator's node (E3b.37).

Order of work:

1. Record the operator's containers, start times, volumes, networks and ports.
2. Run E3b.13, E3b.15 and E3b.16 with the probe.
3. Run two tenants concurrently (E3b.17).
4. Run the crash points: after the result write, a tenant daemon restart, a proxy restart (E3b.18).
5. Run the withdrawal timing with the `HEAD` probe (E3b.21) and the suspension measurement (E3b.25).
6. Check `docker inspect` mounts and networks (E3b.33).
7. Run the secret search over every evidence file.
8. Tear down, list what was removed, and re-record the operator's state.

Evidence goes to `docs/evidence/step-3/`, with placeholders for hosts, users, UIDs and paths.

### 5.5 Waves 4 and 5

- **Wave 4: review and fixes.** An independent code review, as for 3b-1 (`docs/expectations/step-3b1-code-review.md`), and one fix brief per crate.
- **Wave 5: release, lead only.**
  1. Bump the workspace version to `0.1.0-alpha.4`.
  2. Publish `stratum-node-core`, `stratum-node-config` and `stratum-node-cli`.
  3. Run `deploy/refresh-lock.sh` (bollard enters `deploy/Cargo.lock`).
  4. Run E3b.35's checks (`cargo metadata` shows the new crates unpublished).

### 5.6 Seams left for 3b-3

The contract keeps E3b.28, E3b.29, E3b.32 (`workspace_bytes_per_tenant`), E3b.36a and E3b.37a in 3b-3, and E3b.13 and E3b.16 are run again with a slot in E3b.37a. 3b-2 leaves the following in place.

| Seam | In 3b-2 | 3b-3 fills |
|---|---|---|
| `CreateRequest.workspace: Option<WorkspaceMount>` | Always `None`; `Some` is refused 400 (slot not in the list) | Mount at `/workspace` from a marker-checked slot |
| `Info.slots` | Empty | Slots, markers, usable size |
| Consent's slot step (D) | One call site asks the runner's slots and refuses `workspace_unavailable` | Reservation under the unique constraint |
| `NormalisedProfile` (`job/1`) | Has an optional slot mount, absent | Present |
| `workspace_slot` table | Untouched | Methods |
| `MemberView.workspace` | `None` | The slot view |
| `wipe-workspace`, `workspace_present`, `workspace_in_use` | Not built; the E3b.6 inventory marks the route deferred | Built |
| Runner flags | No `--workspace-root` | Added, with the runner's own image ID for the wipe container |

---

## 6. Expectations: wave and where each check runs

"Here" means the build container: real binaries, a fake Docker engine, no Docker. "Host" means the target host with two daemons. "Unit" means crate tests with fakes.

| ID | Wave | Unit | Here (e2e) | Host |
|---|---|---|---|---|
| E3b.4a | 1F, 2 | ✓ resume rules | ✓ restore with two installations, one withdrawn | — |
| E3b.5 | 0a (validation), 1D, 2 | ✓ refusal table | ✓ disable with a job running | — |
| E3b.6 | 1D | ✓ controller and gate | — | — |
| E3b.7 | 1G, 2 | ✓ stub pod | ✓ real pod, pre-existing `acl:default` | — |
| E3b.8b | 2 | — | ✓ report and probe through the proxy | (re-run in E3b.37) |
| E3b.10 | 1C, 2 | ✓ scripted signer and gate | ✓ | — |
| E3b.11 | 1C, 2 | ✓ load | ✓ member write during a flood | — |
| E3b.11b | 1C, 1H, 2 | ✓ clock | ✓ two jobs flat out | — |
| E3b.12 | 1C, 1E | ✓ both halves | — | — |
| E3b.13 | 1A, 3 | ✓ fake spec and fake engine | — | ✓ real inspect |
| E3b.14 | 1A | ✓ incl. two node DIDs | — | — |
| E3b.15 | 1A, 3 | ✓ limits ignored | — | ✓ attribution with controls |
| E3b.16 | 3 | — | — | ✓ only |
| E3b.17 | 2, 3 | — | ✓ routing | ✓ isolation |
| E3b.18 | 1E, 2, 3 | ✓ store idempotency | ✓ every kill point (daemon restart emulated) | ✓ daemon and proxy restarts |
| E3b.19 | 1E, 1H | ✓ clock; report against a scripted proxy | — | — |
| E3b.20 | 0a, 1E | ✓ | — | — |
| E3b.21 | 2, 3 | — | ✓ outcome | ✓ timing under 2 s |
| E3b.22 | 1F, 2 | ✓ | ✓ three-place refusal | — |
| E3b.23 | 1F, 1E | ✓ delayed and timed-out creates, restart | — | — |
| E3b.24 | 1G, 1D, 2 | ✓ | ✓ restart between withdraw and cleanup | — |
| E3b.25 | 1F, 2, 3 | ✓ | ✓ outcome | ✓ measured |
| E3b.26 | 1F | ✓ delayed answers | — | — |
| E3b.27 | 0b, 1F, 2 | ✓ | ✓ suspend, remove, purge, rejoin | — |
| E3b.28a | 1A, 1D | ✓ both halves | — | — |
| E3b.30 (rest) | 0b, 2, 3 | ✓ guards and redaction | ✓ secret search | ✓ evidence search |
| E3b.32 (jobs) | 0a | ✓ | — | — |
| E3b.33 (proxy, runner, jobs) | 1H, 3 | ✓ Compose test | — | ✓ `docker inspect` |
| E3b.34 | 0a, CI | ✓ 1.89 build, `cargo tree`, deny, audit | — | — |
| E3b.35 | 5 | — | — | — |
| E3b.35a (proxy, runner) | 1F, 2 | ✓ | ✓ each stopped in turn | — |
| E3b.36 | 3 | — | — | ✓ `check` output |
| E3b.37 | 3 | — | — | ✓ |

---

## 7. Risks

Security risks come first. Each one names the test that catches it.

| # | Risk | How it goes wrong | Test that catches it |
|---|---|---|---|
| 1 | **A lease secret leaks** | A derived `Debug` on `CreateRequest`; a `tracing` field; a runner 400 that echoes the bad value; bollard logging through a `log` bridge; `docker inspect` (which holds `Config.Env`) pasted into E3b.13 or E3b.16 evidence; a panic message | `LeaseSecret`'s `Debug` and `Display` redaction unit test; a runner test that sends a malformed environment carrying a canary and searches the answer and logs; `normalise-profile` drops `Env` (unit test); E3b.30's secret search extended to proxy, runner and fake-engine logs, the audit, error bodies (wave 2) and every host evidence file (wave 3). Rule: no `tracing-log` bridge in the runner |
| 2 | **Socket permissions and mounts across the daemons** | No `chmod` after `bind()` (the socket is unreachable, which hides other faults); a lease directory more open than 0750; the runner mounting the bridge root rather than `<lease>/`, or using `Binds` (the daemon creates an empty directory and the job runs without a socket); Compose short binds creating a missing bridge; a node service mounting the runner bridge | Mode-after-bind unit tests under `umask 077` (proxy and runner); a runner spec test that the only host-sourced mount is `<lease-bridge>/<lease>`, type `bind`, read-only; the fake engine refuses `Binds` and missing sources, as the rootless daemon does; a proxy test with lease A's secret on lease B's socket; the Compose test asserts long binds with `create_host_path: false`; the host trial connects from tenant-mapped 65532 and compares E3b.16's `mountinfo` |
| 3 | **A create racing a withdrawal or suspension** | A create lands after the stop and the list, so `work` says `stopped` while a container runs; a window opens after revocation; the proxy checks only at the head | E3b.23 with a runner that delays at each point and one that times out; a launch test that the window open re-checks the lease under the owner lock; the proxy's revoke between head and body (E3b.10); E3b.21 end to end |
| 4 | **Suspension does not stop work** | Stale enforcement work acting after a resume; a container of an earlier generation missed by a list; a delayed enable undoing a later suspension; resume re-enabling a withdrawn key; a runner that is down being reported `stopped` | E3b.26 with delayed signer answers; E3b.22 with the runner stopped (stays `stopping`); an owner-stop test with containers of two generations; E3b.25 end to end; a cause-check test (suspend, resume, then the queued work does nothing) |
| 5 | **Crash recovery of jobs** | Two `job.succeeded` records; an overwritten resource; a start lost or counted twice; a `claimed` lease resumed after a restart (its secret is gone); a job left `running` forever | E3b.18, one kill point per test, each asserting one resource with the right installation, period and listing hash, and exactly one `job.succeeded`; the store test that `record_result` returns the stored acknowledgement for an identical body; E3b.19 with a controlled clock, including a start the runner records |

**Also watch:** bollard's MSRV and its dependency tree (§3.14); the lock order (a `Core` guard held across `.await` deadlocks under load; `clippy::await_holding_lock` is already on through `clippy::all`, so keep `-D warnings` and never `allow` it); and the runner's `live_restore` assumption on the target host (E3b.36 records it).

---

## 8. Size estimate

The figures are rough: source and test lines are new or changed.

| Wave / engineer | Files | Source lines | Test lines |
|---|---|---|---|
| 0a types, wiring, dependencies | ~22 | ~3,400 | ~1,800 |
| 0b store | ~7 | ~2,200 | ~1,600 |
| 1A runner | ~12 | ~3,000 | ~1,800 |
| 1B fake engine and e2e support | ~7 | ~1,800 | ~400 |
| 1C proxy | ~10 | ~2,600 | ~1,800 |
| 1D controller API and gate | ~6 | ~1,800 | ~1,500 |
| 1E controller work engine | ~8 | ~2,400 | ~2,000 |
| 1F enforcement, readiness, restore | ~7 | ~1,600 | ~1,600 |
| 1G client | ~6 | ~2,200 | ~1,500 |
| 1H SDK, report, probe, deploy | ~12 | ~2,000 | ~700 |
| 2 end to end (2–3 engineers) | ~3 | — | ~2,500 |
| 3 host trial | evidence and trial notes | ~300 | — |
| 4 review fixes | — | ~10–15% of the above | — |
| 5 release | — | lead | — |

Wave 1's critical path is E (work engine), then wave 2's kill points. A and C are the next largest, and both are self-contained.

---

## 9. Rules for one shared checkout

- Each engineer builds with their own `CARGO_TARGET_DIR` (for example `target/<engineer>`), because a shared `target/` serialises builds behind one lock.
- Build and test with `-p <crate>` only. Run whole-workspace builds at wave ends only.
- **Only the wave-0 owner edits `Cargo.toml` or `Cargo.lock`.** Every dependency of every new crate is declared in wave 0. A late need goes through the lead.
- Each brief repeats the lints that fail under `-D warnings`: `missing_docs`, `missing_debug_implementations`, `exhaustive_enums` (use `#[non_exhaustive]`), `unreachable_pub`, `unwrap_used`, `print_stdout`, `as_conversions`. `unsafe_code` is denied.
- Name each test after its expectation (`e3b_18_…`), as 3b-1 does.
- Each engineer's report opens with "what other crates see", as the 3b-1 fix reports did.
- No engineer writes to git. The lead commits at wave ends.
