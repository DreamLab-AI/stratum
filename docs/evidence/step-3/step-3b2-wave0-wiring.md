# Step 3b-2, wave 0, part 0d: controller wiring

Date: 2026-12-05. Contract: `docs/expectations/step-3b.md` revision 2 (3b-2 parts). Plan: `docs/evidence/step-3/step-3b2-plan.md` §1, §3.6, §3.8, §3.9, §3.12, §5.1, §5.2 rows D–F, §5.6, §9. Authorities on what exists: the wave-0 reports `step-3b2-wave0-types.md`, `step-3b2-wave0-store.md` and `step-3b2-wave0-gate.md`.

Scope: `crates/stratum-controller` only. No `Cargo.toml` or `Cargo.lock` was edited, and no other crate was touched.

Files:
- **Changed:** `src/server.rs`, `src/main.rs`, `src/lib.rs`, `src/sockets.rs`, `src/api/mod.rs`, `src/api/tenant.rs` (the merge line only) and `src/restore.rs` (the one call only).
- **New, owned by wave 0:** `src/work/mod.rs` (documentation and `mod` lines only), `src/work/owners.rs`, `src/work/wake.rs`, `src/runner_client.rs` and `src/convert.rs`.
- **New, handed to their wave-1 owner:** `src/work/{scheduler,reconcile,enforce,launch,results,runner,parts}.rs`, `src/api/{catalogue,installations,proxy}.rs`, `src/proxyview.rs` and `src/readiness_work.rs`.
- **New tests:** `tests/step3b2/{main,support/mod,wiring,api,work,enforce}.rs`.

No other controller source file needed a change to compile. `api/lifecycle.rs::member_view` already sets the four new `MemberView` fields to `None`. **Filling them is engineer F's job.**

---

## What other crates see

### Shared by D, E and F

#### Lock order

The order is documented at the top of `src/work/mod.rs`. Take locks in this order and never the reverse:

1. **Owner lock.** `app.owners()` returns `&OwnerLocks`. Hold **at most one owner at a time**. A path that concerns several owners, such as an application disable, takes them one after another.
2. **Writer lock.** `app.pods.as_ref().map(|p| &p.writer)`: `Arc<tokio::sync::Mutex<()>>`.
3. **Directory reservation.**
4. **`Core`.** `app.core()` (`std::sync::Mutex`). Never hold it across an `.await`, and never silence `clippy::await_holding_lock`.
5. **`SignerBridge` internal mutex.** Internal to the bridge.

Two more rules:
- Never hold an owner lock while waiting on something that needs the same owner's lock. Wake the worker instead.
- A launch re-checks `Store::lease_launchable` under the owner lock before it opens a window and again before `started`.

#### `src/work/owners.rs` (wave 0; use it, do not edit it)

```rust
pub(crate) type OwnerGuard = tokio::sync::OwnedMutexGuard<OwnerWork>;   // Send + 'static; derefs to OwnerWork
impl OwnerLocks {
    pub(crate) async fn lock(&self, owner: DidNostr) -> OwnerGuard;      // async code
    pub(crate) fn blocking_lock(&self, owner: DidNostr) -> OwnerGuard;   // inside api::blocking / spawn_blocking only (panics in an async task)
    pub(crate) fn try_lock(&self, owner: DidNostr) -> Option<OwnerGuard>;
    pub(crate) fn started(&self) -> MonoNanos;                           // this process's start, CLOCK_MONOTONIC
}
pub(crate) struct UnknownCreate { pub(crate) lease: LeaseId, pub(crate) not_after: MonoNanos }
impl OwnerWork {                                                          // what the owner lock protects (rule 3)
    pub(crate) fn record_unknown_create(&mut self, lease: LeaseId, not_after: MonoNanos);
    pub(crate) fn create_finished(&mut self, at: MonoNanos);
    pub(crate) fn last_create_finished(&self) -> Option<MonoNanos>;
    pub(crate) fn resolve_create(&mut self, lease: &LeaseId) -> bool;    // a list showed it, or stop+list ordered after it
    pub(crate) fn unknown_creates(&self) -> &[UnknownCreate];
    pub(crate) fn empty_list_proves_stopped(&self, list_began: MonoNanos, process_started: MonoNanos) -> bool;
    pub(crate) fn settle_after_empty_list(&mut self, list_began: MonoNanos) -> usize;
}
```

- `LeaseId` and `MonoNanos` are `stratum_work_wire::lease`'s types.
- `empty_list_proves_stopped` is true only if both hold:
  - the list **began** more than 30 s (`NOT_AFTER_MARGIN`) after `process_started`;
  - the list began after the `not_after` of every unknown create still recorded.
- Map entries are never removed, so an owner's `OwnerWork` outlives every guard.

#### `src/work/wake.rs` (wave 0; import from `crate::work::wake`)

```rust
pub(crate) enum WakeCause {
    Suspension { owner: DidNostr, suspension: u64 },
    Installation { installation: InstallationId, owner: DidNostr },
    Application(ApplicationId),
    Lease { lease: LeaseId, owner: DidNostr },
    Jobs,                                   // eligible jobs may have changed
}
impl WorkHandles { pub(crate) fn wake(&self, cause: &WakeCause); }   // sync, never blocks, never loses a wake
pub(crate) struct WorkHandles { pub(crate) scheduler: Wakeups, pub(crate) reconcile: Wakeups, pub(crate) enforce: Wakeups }
impl Wakeups {
    pub(crate) fn take(&self) -> Taken;                      // Taken { causes: Vec<WakeCause> (oldest first, each once), overflowed: bool }
    pub(crate) async fn woken(&self);                        // a wake before the wait leaves a permit
}
pub(crate) const MAX_QUEUED_CAUSES: usize = 1024;            // beyond it: overflowed = true, do a full pass
pub(crate) fn job_ceilings(config: &stratum_node_config::Config) -> JobCeilings;   // for code already holding Core
impl App {
    pub(crate) fn owners(&self) -> &OwnerLocks;
    pub(crate) fn work(&self) -> &WorkHandles;
    pub(crate) fn proxy_view(&self) -> &crate::proxyview::ProxyView;
    pub(crate) fn runner(&self) -> Option<&RunnerHandle>;    // None: the node runs no work
    pub(crate) fn job_ceilings(&self) -> JobCeilings;        // live; takes Core briefly
    pub(crate) fn max_concurrent_jobs(&self) -> u32;         // live; takes Core briefly
    pub(crate) fn max_pod_body_bytes(&self) -> u64;          // live; takes Core briefly
}
```

- `crate::work` re-exports `OwnerLocks` and `WorkHandles`. Everything else in this block is at `crate::work::wake::…` (for example `use crate::work::wake::WakeCause;`).
- `wake` queues the cause for **all three** workers. Each worker acts on the causes it handles and ignores the rest.
- Call `wake` after the commit it describes and without holding `Core`. It is synchronous, so it works inside `api::blocking`.
- The three `App` configuration methods each lock `Core`. **Never call them while holding the guard**: use `job_ceilings(core.runtime.running.config())` instead.

#### `src/runner_client.rs` (wave 0)

```rust
pub(crate) struct RunnerHandle;   // Clone; wraps Arc<stratum_work_wire::runner::RunnerClient>
impl RunnerHandle {
    pub(crate) fn socket(&self) -> &Path;
    pub(crate) fn blocking(&self) -> &RunnerClient;      // only on a blocking thread
    pub(crate) async fn call<T, F>(&self, f: F) -> Result<T, RunnerError>;   // F: FnOnce(&RunnerClient) -> Result<T, ClientError>, on spawn_blocking
    pub(crate) async fn info(&self) -> Result<Info, RunnerError>;
    pub(crate) async fn image(&self, image: ImageId) -> Result<Option<ImageFacts>, RunnerError>;
    pub(crate) async fn create(&self, request: CreateRequest) -> Result<Created, RunnerError>;  // the request (and secret) moves to the blocking thread
    pub(crate) async fn stop(&self, lease: LeaseId) -> Result<Stopped, RunnerError>;
    pub(crate) async fn stop_owner(&self, owner: DidNostr) -> Result<OwnerStopped, RunnerError>;
    pub(crate) async fn containers(&self, owner: Option<DidNostr>) -> Result<ContainerList, RunnerError>;
    pub(crate) async fn remove(&self, lease: LeaseId) -> Result<(), RunnerError>;
}
pub enum RunnerError { Client(ClientError), Interrupted }   // public, re-exported
impl RunnerError { pub fn is_unreachable(&self) -> bool; pub fn code(&self) -> Option<&str>; }
```

- `is_unreachable()` is true for `Io`, `Protocol` and `Interrupted`. Such a failure is **never** evidence that work stopped.
- After a `create` that is unreachable, call `OwnerWork::record_unknown_create` before releasing the owner lock.
- The handle uses the wire crate's default 10 s timeout.

#### `src/convert.rs` (wave 0): every store ↔ wire conversion

Write `use stratum_store as store;` so the store's types sit beside node-core's types of the same names.

```rust
pub(crate) struct Unmapped { pub(crate) what: &'static str, pub(crate) value: String }   // answer as an internal error
pub(crate) trait ToWire { type Wire; fn to_wire(&self) -> Result<Self::Wire, Unmapped>; }
// impls: store::ApplicationState → ApplicationState, store::InstallationState → InstallationState,
//        store::GrantState → GrantState, store::WorkspaceMode → WorkspaceMode, store::JobState → JobState,
//        store::LeaseState → LeaseState, store::KeyDisableReason → KeyReason, store::ResultKind → JobOutcome
pub(crate) fn store_workspace_mode(WorkspaceMode) -> Result<store::WorkspaceMode, Unmapped>;
pub(crate) fn store_result_kind(Outcome) -> Result<store::ResultKind, Unmapped>;
pub(crate) fn view_lease_state(store::LeaseState) -> Result<ViewLeaseState, Unmapped>;   // revoked/expired → Err
pub(crate) fn installation_id(&str) / application_id / job_id / lease_id / image_id / container_path -> Result<_, Unmapped>;
pub(crate) fn signer_lease(&LeaseId) -> stratum_signer::wire::LeaseId;
pub(crate) fn digest([u8; 32]) -> Sha256Digest;
pub(crate) fn job_counts(&store::JobCounts) -> JobCounts;
pub(crate) fn key_status(&store::AppKey) -> KeyStatus;                 // ResumeInstallationResponse.keys
pub(crate) fn key_reasons(&store::AppKey) -> Result<Vec<KeyReason>, Unmapped>;
pub(crate) fn offered_container(&store::GrantRecord) -> Result<OfferedContainer, Unmapped>;
pub(crate) fn store_offered_container(&OfferedContainer) -> store::OfferedContainer;   // for attach_installation_key
pub(crate) fn consent_combine(&[store::GrantRecord], presented: &[u8; 32]) -> [u8; 32];
pub(crate) fn job_view(&store::Job) -> Result<JobView, Unmapped>;
pub(crate) fn installation_view(&store::InstallationSummary, enforcement: Option<EnforcementParts>) -> Result<InstallationView, Unmapped>;
pub(crate) fn manifest(manifest_json: &str) -> Result<Manifest, Unmapped>;
pub(crate) fn application_view(&store::ApplicationListing) -> Result<ApplicationView, Unmapped>;
pub(crate) fn catalogue_entry(&store::Application) -> Result<CatalogueEntry, Unmapped>;
pub(crate) fn view_lease(&store::LeaseViewEntry, max_pod_body_bytes: u64) -> Result<ViewLease, Unmapped>;   // max_body_bytes = min(manifest, config)
pub(crate) fn job_result(&ResultReport) -> Result<store::JobResult, Unmapped>;
```

- **`consent_combine`** is the `combine` closure for `Store::consent_installation`: `|rows| convert::consent_combine(rows, &consent.grant_sha256)`. It uses node-core's `OfferedGrant::from_containers`. If a stored row does not convert, it returns a value that differs from `presented` in every byte, so the store refuses with `GrantMismatch` and writes nothing.
- **`installation_view`** sets `grant` to the least advanced row state, so it reads `withdrawn` while any cleanup is pending. Before the grant rows exist it reads `offered`.

#### Test support: `tests/step3b2/` (wave 0)

`main.rs` declares the following modules:
- `common` is `tests/step2/common.rs`, included unchanged with `#[path]`. It provides `Volume`, `Node`, `Start`, `PodStandIn`, `GateSim`, `active`, `tenant_a`, `admin`, `sign`, `send_unix`, `send_tcp` and the rest.
- `support` and `wiring` belong to wave 0.
- `api` belongs to D, `work` to E and `enforce` to F. Each holds module documentation only.

`support/mod.rs` provides:

```rust
pub(crate) struct WorkNode { pub(crate) node: Node, pub(crate) runner: ScriptedRunner, pub(crate) pod: PodStandIn, pub(crate) volume: Volume }
impl WorkNode {
    pub(crate) fn start() -> Self;                                                     // bound node with pods and work; runner answers for node.did
    pub(crate) fn start_with(tune: impl FnOnce(ServeOptions) -> ServeOptions) -> Self; // tune applied after the pod and work options
    pub(crate) fn proxy_socket(&self) -> PathBuf;
    pub(crate) fn scripted_proxy(&self, boot: u8) -> ScriptedProxy;                    // BootId = [boot; 16]
    pub(crate) fn runner_socket(&self) -> &Path;
}
pub(crate) fn runner_socket(&Volume) -> PathBuf;  pub(crate) fn proxy_dir(&Volume) -> PathBuf;
pub(crate) fn work_options(&Volume) -> WorkOptions;  pub(crate) fn pods_with_work(&Volume, upstream: String) -> PodOptions;
pub(crate) fn block_on<F: Future>(F) -> F::Output;   // a fresh current-thread runtime, for ServerHandle's async diagnostics
```

- The signer is the in-process `stratum-signer` server, as in the Step 2 tests.
- The clock is `work.node.clock`, the controller's `ManualClock`. It also drives `Clock::monotonic`, and therefore the 310 s fallbacks.
- **It does not drive `MonoNanos::now()`**, the real `CLOCK_MONOTONIC` that `not_after`, `OwnerLocks::started` and `ScriptedRunner`'s `create_expired` check use. A test of rule 3 against the 30 s margin therefore either waits in real time or exercises `OwnerWork`'s pure functions directly.

#### Public surface (crate root)

```rust
pub struct WorkOptions;   // WorkOptions::new(runner_socket, proxy_socket_dir); runner_socket(); proxy_socket_dir()
impl PodOptions { pub fn with_work(self, WorkOptions) -> Self; pub fn work(&self) -> Option<&WorkOptions>; }
impl ServerHandle {
    pub fn runner_socket(&self) -> Option<&Path>;
    pub async fn runner_info(&self) -> Option<Result<stratum_work_wire::runner::Info, RunnerError>>;
}
pub use runner_client::RunnerError;
pub const PROXY_SOCKET_NAME: &str = "proxy.sock";
```

`stratumd serve` gains two flags:
- `--runner-socket <path>` and `--proxy-socket-dir <dir>`.
- **They have no defaults.** The plan's paths, `/run/runner/runner.sock` and `/run/proxy`, are the Compose values.
- They go together and need the four pod flags. clap refuses any other combination with exit 2.
- Without them, the node starts exactly as before.

#### Sockets

`proxy.sock` is `<proxy-socket-dir>/proxy.sock`:
- It is bound by the same function as `tenant.sock` and `gate.sock`: a temporary name, mode `0600`, then a rename. A stale socket is replaced; any other file at that path refuses the start.
- The directory is created if it is missing.
- The start is refused with `BootError::Socket(InvalidInput)` when the directory is, holds, or lies inside the run, control or state directory.
- The socket serves `api::proxy_router` alone.
- The runner socket need not exist at start. An unreachable runner never refuses the start.

#### Workers

`work::scheduler::run`, `work::reconcile::run` and `work::enforce::run` each have the signature `pub(crate) async fn run(app: App)`.
- They are spawned once at start on every node.
- They return at once when `app.runner()` is `None`.
- Otherwise they wait for shutdown (wave 0).
- All three end at shutdown, which a test checks.

### Engineer D: API routes

**Your files:** `src/api/catalogue.rs`, `src/api/installations.rs` and `tests/step3b2/api.rs`. Gate files as the plan gives them.

**What you fill:**
- `api::catalogue::router() -> Router<App>`: the administrator routes, i.e. applications, the catalogue, and the administrator's `GET /api/v1/installations`.
  - It is merged into the loopback `api::router` **before** the fallback and the `policy::enforce` layer, so your routes get the loopback policy, the security headers and the shared 404.
  - The `handler!` macro of `api/mod.rs` is **not** visible in your files: it is defined after the `mod` lines and resolves its names at the call site. Write route functions as `tenant.rs` does: `async fn x(State(app): State<App>, Extension(ctx): Extension<Arc<RequestCtx>>) -> Response { super::blocking(app, move |app, now| …).await }`, importing `super::{blocking, parse_body}`, `super::context::RequestCtx` and `super::error::ApiError`. Authenticate with `RequestCtx::authenticate_admin`.
- `api::installations::router() -> Router<App>`: the tenant routes.
  - It is merged into `tenant::router` before its fallback and inside `tenant::enforce`, which handles the canonical origin, single credential headers and JSON bodies of at most 64 KiB.
  - Authenticate with `RequestCtx::authenticate_mutation` and refuse a signer who is not the owner.
  - **Never add these routes to the loopback router.**
- Return `Router::new().route(…)` with no fallback, layers or state. A fallback in a merged router panics.

**State you receive:**
- `App` (`super::App` via `crate::server::App`) and `app.core()` for the store.
- `app.runner()`: use `.blocking().info()` and `.blocking().image(&id)` inside `blocking` for `image_absent` / `image_has_volumes`.
- `app.job_ceilings()` for `ValidManifest::parse`.
- `app.work().wake(&WakeCause::…)` (`crate::work::wake::WakeCause`):
  - `Application(id)` after a disable;
  - `Installation { installation, owner }` after a withdrawal or consent;
  - `Jobs` after `run` or consent.
- `app.signer` for key create and enable.
- `crate::convert::*` for every view and identifier.
- `app.directory_changed()` after commits that publish a revision.

**Locks:**
- `POST /installations` takes `app.owners().blocking_lock(owner)` **first**, then the writer lock (`pods.writer.blocking_lock()`), then `app.core()`.
- This is the order of the common brief. The plan's §3.6 row says "writer, owner"; follow the brief (see "Needs the lead" 1).
- Consent, withdraw, run, cleanup and resume take the owner lock, then the directory reservation where §3.6 says so, then `Core`.

### Engineer E: work engine

**Your files:**
- `src/api/proxy.rs` and `src/proxyview.rs`;
- `src/work/{scheduler,launch,reconcile,results,runner}.rs`;
- `tests/step3b2/work.rs`.

**What you fill:**
- `api::proxy::router() -> Router<App>`: `GET /internal/v1/leases` and `POST /internal/v1/results`.
  - `api::proxy_router` serves it alone on `proxy.sock`. It adds the 404 fallback, the security headers, and the head-deadline pause (disarm/arm) your long poll needs.
  - Return routes only.
  - Enforce `MAX_RESULT_BYTES` yourself, because the proxy socket has no body policy layer.
- `proxyview.rs`: `ProxyView` exists with `new(epoch: Epoch, started: Duration)`, `epoch()` and `started()`. The server constructs it with a fresh `Epoch` and `options.clock.monotonic()`.
  - Add the tracker's state, such as a `Mutex` field, behind it **without changing `new`'s signature**.
  - The `#![allow(dead_code)]` at its top is yours to remove.
- `work::scheduler::run(app)` and `work::reconcile::run(app)`: keep the signature and the early return when `app.runner()` is `None`, and replace the wait with your passes:

```rust
loop {
    select! {
        woken = app.work().scheduler.woken() => …,
        timer => …,
        shutdown => return,
    }
}
```

  Use `app.work().scheduler.take()` and `app.work().reconcile.take()`.
- `launch.rs`, `results.rs` and `runner.rs`: currently documentation only.

**State you receive:**
- `app.runner()` (`RunnerHandle`) and `app.owners()`, together with the `OwnerWork` methods for unknown creates.
- `app.max_concurrent_jobs()` for `ClaimArgs::max_current`.
- `app.max_pod_body_bytes()`, or `convert::view_lease(entry, max)` directly.
- `app.job_ceilings()` for the launch re-check.
- `convert::{lease_id, signer_lease, job_result, view_lease_state}`.
- `app.signer` for windows.
- `app.clock` for wall time.
- `app.proxy_view()`.

**Locks:**
- Launch: `app.owners().lock(owner).await`, then the `Store::lease_launchable` re-check, then the runner `create`. On an unreachable runner, call `record_unknown_create(lease, not_after)`; on an answer, call `create_finished(MonoNanos::now())`. Then the window, the re-check again, and `start_lease`. Release the owner lock last.
- Every store call runs in `spawn_blocking` or a short sync section. Never hold `Core` across `.await`.

### Engineer F: enforcement, readiness, restore

**Your files:**
- `src/work/{enforce,parts}.rs` and `src/readiness_work.rs`;
- `src/api/members.rs`, `src/api/lifecycle.rs` and `src/restore.rs`;
- `tests/step3b2/enforce.rs`.

**What you fill:**
- `work::enforce::run(app)`: keep the signature and the early return. Drain `app.work().enforce.take()` and act on `Suspension`, `Installation`, `Application` and `Lease` causes after re-checking each against the store. On `overflowed`, do a full pass.
- `parts.rs` and `readiness_work.rs`: currently documentation only.
- `api/lifecycle.rs::member_view`: fill `MemberView`'s `authorisation`, `keys` and `work`. They are hard-coded `None` today, which is your item. `workspace` stays `None` in 3b-2.
- Wake the enforcement worker from suspend, resume and remove: `app.work().wake(&WakeCause::Suspension { owner, suspension })`.
- `restore.rs`: the lease expiry call is already in `finish_staged_store`, right after `mark_all_app_keys_restored_with_operation`, using the same restore identifier. A test covers it (below). Leave the call in place.

**State you receive:**
- `app.owners()` (stop and list under the owner lock).
- `OwnerWork::empty_list_proves_stopped(list_began, app.owners().started())`, `settle_after_empty_list` and `resolve_create`.
- `app.runner()`: `stop`, `stop_owner` and `containers`. `RunnerError::is_unreachable()` means the part stays `stopping`.
- `app.signer`: an unreachable signer means `disabling`.
- `app.proxy_view()` and the gate `Directory`, for the `authorisation` part.
- `convert::{installation_view, key_reasons, key_status}`.

**Locks:** take the owner lock, then (for destroy) the writer lock, then `Core`. Never take an owner lock inside another owner's lock.

---

## Decisions I took

1. **Lock order follows the common brief: owner, writer, reservation, `Core`, then the bridge.** Plan §3.12 puts the writer first, and the brief binds over the plan. The code supports the brief's order: a window opened under the owner lock can reconcile with the signer, and that waits on the writer lock (`keysync::reconcile_now`, `WriterLock::Wait`). The reverse order could therefore deadlock.
2. **Conversions are a local trait (`ToWire`) plus free functions, not `From`/`TryFrom`.** Both sides are foreign crates, so the orphan rule forbids the impls. The enums on both sides are `#[non_exhaustive]`, so every enum conversion goes by name (`as_str()` → `FromStr`) and is fallible. A variant one side gains becomes `Unmapped` instead of a silent wrong value.
3. **The work options live on `PodOptions` (`PodOptions::with_work`).** Work without pods cannot be represented. The two flags go together, need the pod flags, and have no defaults, so a deployment without them starts unchanged.
4. **The proxy socket directory must stand apart from the run, control and state directories.** The proxy mounts that directory, so it must not see `gate.sock`, `tenant.sock`, the pod admin key or the store. The contract says the proxy does not mount `run`.
5. **`wake` broadcasts every cause to all three workers' queues.** Each queue is bounded at 1024 with an overflow flag and de-duplicates. With no per-cause routing, no shared file has to change when a worker starts caring about a new cause. I added a fifth cause, `Jobs` ("eligible jobs may have changed"), for `run` and consent.
6. **With a runner configured, the wave-0 workers wait for shutdown and do nothing else.** The queues are not drained until wave 1. The bound makes this safe.
7. **Owner map entries are never removed.** `OwnerWork` must outlive every guard, and there is at most one entry per owner the node has run work for.
8. **Rule 3 is written as pure functions on `OwnerWork`, over `MonoNanos`.** These are real `CLOCK_MONOTONIC` readings, because `not_after` is compared with the runner's clock on the same kernel. `OwnerLocks::started` is read at server start.
9. **`consent_combine` fails closed.** If a stored grant row does not convert, the function returns a hash that cannot equal the presented one, so the store refuses the consent and writes nothing.
10. **Dead-code handling for the wave-1 surface.** The five wave-0 handoff modules (`work/wake.rs`, `work/owners.rs`, `runner_client.rs`, `convert.rs`, `proxyview.rs`) carry an inner `#![allow(dead_code, reason = …)]`.
    - Each allow covers its own file only. `work/mod.rs` carries none, so E's and F's seven `work/*.rs` files keep full dead-code checks (checked: an unused function added to `work/scheduler.rs` failed clippy, and was removed).
    - Clippy's `allow_attributes` does not flag inner attributes, and the repository already uses inner allows in shared test support.
    - An `#[expect(dead_code)]` would have become unfulfilled the moment D, E or F used an item, which would break their builds in a file they cannot edit.
    - The allows only switch off a warning, so they can stay through wave 1 safely. Remove them at the wave end ("Needs the lead" 4).
11. **The test harness reuses step2's `common.rs` through `#[path]`** instead of copying its roughly 1,200 lines. The module carries `#[expect(dead_code)]`, which stays fulfilled because each module uses part of the harness.
12. **`start` was split into helpers (`work_state`, `spawn_background`, `serve_socket`)** to stay under clippy's 100-line limit. The order of effects is unchanged. `main.rs` gained `pod_options` for the same reason.

---

## Expectations

| ID | Tests | Mutation that fails them |
|---|---|---|
| Contract "Restore" (Q35), E3b.18 restore half | `wiring::e3b_18_a_restored_store_has_no_live_lease`. It runs a real backup of a node whose store holds a `started` lease (key made by the signer) and a restore with pods. It then checks: no current lease, the lease `expired`, the job `pending` with 1 attempt | ✔ Replacing the `expire_leases_after_restore` call with a no-op fails it at "no lease is live after a restore" (reverted) |
| §3.8 proxy socket separation | `wiring::e3b2_wiring_a_proxy_directory_beside_a_private_directory_refuses_the_start` (run directory itself, inside control, holding state); `…_proxy_sock_is_owner_only_and_alone_in_its_directory` (socket, `0600`, alone) | ✔ Disabling the `starts_with` check fails it at "the run directory itself: the start was not refused" (reverted) |
| §3.12 one router per socket | `wiring::e3b2_wiring_each_socket_serves_only_its_own_routes`: `proxy.sock` answers 404 with security headers for gate, tenant, admin and health paths; loopback and `tenant.sock` answer 404 for the proxy's paths | Merging `proxy::router()` into `api::router` or `tenant::router` makes those paths answer something else as soon as E adds handlers. Not run, because the wave-0 routers are empty |
| E3b.23 rule 3 (pure part) | `work::owners::tests::e3b_23_an_empty_list_proves_stopped_only_30_s_after_start_and_after_every_unknown_not_after`, `…_a_resolved_create_no_longer_holds_the_scope` | Dropping `NOT_AFTER_MARGIN` from `empty_list_proves_stopped` fails the first assertion (29 s). Not run |
| Rule 1 (owner lock) | `work::owners::tests::two_owners_are_held_at_once_and_one_owner_excludes_a_second_holder`, `owner_work_survives_between_guards`, `blocking_lock_works_from_a_blocking_thread` | One shared mutex for all owners fails the "independent" timeout. Not run |
| Wake-ups | `work::wake::tests::a_wake_before_the_wait_is_not_lost_and_reaches_every_worker`, `a_full_queue_records_an_overflow` | Using `notify_waiters` (no permit) fails the first. Not run |
| Conversions | `convert::tests::every_store_state_converts_by_name_and_both_sides_have_the_same_variants`, `names_round_trip_where_the_store_keeps_them`, `result_kinds_map_to_outcomes_both_ways`, `only_listed_lease_states_enter_the_view`, `the_consent_combine_is_node_cores_hash_and_fails_closed` | A variant added on either side fails the count check, and a renamed wire name fails the conversion |
| Job ceilings | `work::wake::tests::default_configuration_gives_the_contract_ceilings` | Multiplying CPUs by 100 fails it |
| Doubles (one each) | `wiring::e3b2_harness_scripted_runner_answers_through_the_controllers_runner_handle` (ScriptedRunner, through the controller's handle; down means unreachable), `…_scripted_proxy_reaches_the_controller_on_proxy_sock` (ScriptedProxy), `…_manual_clock_drives_the_controllers_time` (ManualClock) | — |
| Unchanged behaviour | `wiring::e3b2_wiring_a_node_without_work_is_unchanged`, `…_a_node_with_work_keeps_the_step_2_sockets`, `…_a_node_with_work_shuts_down`, `…_work_flags_go_together_and_need_the_pod_flags`; every existing controller and e2e test | — |

---

## Check results

Every check ran with this part's own target directory.

| Check | Result |
|---|---|
| `cargo fmt -p stratum-controller -- --check` | clean |
| `cargo clippy -p stratum-controller --all-targets --locked -- -D warnings` | clean |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-controller --no-deps --locked` | clean |
| `cargo test -p stratum-controller --no-fail-fast --locked` | 263 passed, 0 failed, 2 ignored (7 suites; the new `step3b2` target has 11, the lib's unit tests include 13 new) |
| `cargo test -p stratum-e2e --locked --no-fail-fast` | 77 passed, 0 failed, 2 ignored (3 suites), with the pinned pod server |

---

## Not done

- No mutation was run for the router separation, because the wave-0 routers are empty. It becomes testable once E and D add handlers; the existing 404 test then guards it.
- I did not add a `umask 077` unit test for `proxy.sock`. The mode is set explicitly by `set_permissions` after `bind`, as for the existing sockets, so the umask does not affect it, and changing the process umask in a threaded test run would affect other tests. The integration test checks the mode, `0600`.
- Nothing else in my part is unfinished.

## Needs the lead

1. **The lock order conflicts with the plan.** Plan §3.12 ("1. `Core.writer` … 2. The owner lock") and §3.6's `POST /installations` row ("writer, owner") contradict the common brief. I followed the brief, owner first, for the deadlock reason in "Decisions" 1. Please correct the plan text, or tell D otherwise.
2. **Missing `mod` lines in files I do not own (plan §3.12).**
   - `crates/stratum-gate/tests/gate/main.rs` lacks `mod tenant;`.
   - `crates/stratum-e2e/tests/e2e/main.rs` lacks `mod step3b2_work; mod step3b2_enforce; mod step3b2_restore;`.
   - `crates/stratum-e2e/tests/e2e/support/mod.rs` lacks `pub mod work;` (B's `binaries.rs` already has work binaries).
3. **The readiness call site has no owner.** F's `/readyz` runner and proxy fields need a call from `api/public.rs::readyz` into `readiness_work.rs`, and no part owns `api/public.rs`. Either F gets that one line, or I add it once F's function exists.
4. **Remove the inner `#![allow(dead_code)]` at the end of wave 1** from `work/wake.rs`, `work/owners.rs`, `runner_client.rs` and `convert.rs` (wave 0's), and from `proxyview.rs` (E may remove it sooner). Items still unused then should be deleted.
5. **`MonoNanos::now()` cannot be driven by `ManualClock`.** E's and F's tests of the 30 s margin must use real time or `OwnerWork`'s pure functions. If the lead wants injectable monotonic time for rule 3, that is a change to `stratum-work-wire` (0a's crate).
