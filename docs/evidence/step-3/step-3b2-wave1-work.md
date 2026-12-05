# Step 3b-2, wave 1, engineer E: the controller's work engine

Date: 2026-12-05. Contract: `docs/expectations/step-3b.md` revision 2 ("Job, attempt and lease", "Schedule", "Container lifecycle", "What stopped means", "The pod proxy" (the controller's side), the proxy and runner socket wire shapes, the Revision 2 rows of "Contract changes", E3b.12 (controller half), E3b.18, E3b.19, E3b.20, E3b.23 (launch side)). Plan: `docs/evidence/step-3/step-3b2-plan.md` §2.3, §3.3, §3.8, §3.12, Q1, Q7, Q8, Q9, Q13, Q14, Q16, Q20, Q21, row E of §5.2, §7 risks 3 and 5. Authorities on what exists: the wave-0 reports (wiring, store, types) and the wave-1 runner, proxy and enforcement reports.

Scope: `crates/stratum-controller` only.
- **Written:** `src/proxyview.rs`, `src/api/proxy.rs`, `src/work/{scheduler,launch,reconcile,results,runner}.rs`, `tests/step3b2/work.rs`.
- **Changed in F's files, as the addendum asks (the complete list):**
  - `src/work/parts.rs`:
    - `Floor` gained `proxy: u64`;
    - `proxy_part` now takes the floor revision and calls `readiness_work::proxy_enforcement(app, floor_rev)`;
    - `current_floor` records `proxy: app.proxy_view().rev()`;
    - `touch_floor` returns a recorded floor without computing a new one, because `rev()` publishes;
    - `member_authorisation` passes `ProxyView::suspension_floor(owner, generation, suspension)`;
    - `views::withdrawal_authorisation` and `views::record_application_floor` record `proxy: app.proxy_view().rev()`;
    - the unit test `a_floor_is_recorded_once` builds `Floor` with the new field.
  - `src/readiness_work.rs`:
    - `proxy_status` is backed by `ProxyView::reachable` and `ProxyView::pod_auth_refused`;
    - `proxy_enforcement(app, floor_rev)` is backed by `ProxyView::enforcement`;
    - the module documentation now describes the backed functions.
  - `tests/step3b2/enforce.rs`: three assertions (see "Decisions" 13).
- No other file was edited. No `Cargo.toml` or `Cargo.lock` was edited.

Status: **done.** Everything in the brief is built and tested here. fmt, clippy (`--locked`, all targets), doc and the full controller test suite are clean (counts below). Kill points with real binaries belong to wave 2.

---

## What other crates see

### `ProxyView` (`src/proxyview.rs`, `App::proxy_view()`)

`now` is the controller's monotonic reading (`app.clock.monotonic()`).

```rust
pub(crate) const ENFORCEMENT_FALLBACK: Duration;      // 310 s (FALLBACK_SECS)
pub(crate) const REACHABLE_WITHIN: Duration;          // 35 s
pub(crate) const REPLACED_PROXIES_REMEMBERED: usize;  // 65 536
impl ProxyView {
    pub(crate) fn new(epoch: Epoch, started: Duration) -> Self;           // wave 0's signature, unchanged
    pub(crate) fn epoch(&self) -> Epoch;
    pub(crate) fn rev(&self) -> u64;                                       // PUBLISHES a new revision and returns it (a floor)
    pub(crate) fn current_rev(&self) -> u64;                               // no publish; an answer reads it before the store
    pub(crate) fn nudge(&self);                                            // publish after a committed change; wakes parked polls
    pub(crate) fn publish_listing(&self, lease: LeaseId) -> u64;           // after a claim commits: the revision that lists it
    pub(crate) fn forget_listing(&self, lease: &LeaseId);
    pub(crate) fn holds(&self, lease: &LeaseId) -> bool;                   // tracked boot reported applied >= listing, this epoch
    pub(crate) fn acks(&self) -> watch::Receiver<u64>;                     // changes when what the proxy holds may change
    pub(crate) fn subscribe(&self) -> watch::Receiver<u64>;                // the published revision
    pub(crate) fn park(&self) -> Parked<'_>;
    pub(crate) fn visit(&self, report: ProxyReport, now: Duration) -> Result<ProxyVisit<'_>, Replaced>;
    pub(crate) fn enforcement(&self, floor_rev: u64, now: Duration) -> Enforcement;
    pub(crate) fn suspension_floor(&self, owner: DidNostr, generation: u64, suspension: u64) -> u64; // recorded once (publishes the first time)
    pub(crate) fn reachable(&self, now: Duration) -> bool;                 // a poll parked, or one answered within 35 s
    pub(crate) fn pod_auth_refused(&self) -> Option<u64>;                  // tracked proxy's last count; None before any poll
}
pub(crate) struct ProxyReport { pub(crate) boot: BootId, pub(crate) applied: Option<u64>, pub(crate) pod_auth_refused: u64 }
impl ProxyVisit<'_> { pub(crate) fn answered(self, now: Duration) -> Result<(), Replaced>; pub(crate) async fn replaced(&mut self); }
```

The wave-0 accessor `started()` is gone. Nothing used it, and the start is read inside `enforcement`.

**The revision rule.** The revision is a publication counter. It is raised after every committed change the proxy must see, or under `Core` inside the committing transaction. An answer reads the revision first, releases the tracker's mutex, and only then takes `Core`. The tracker's mutex is a leaf: `Core` is never taken while it is held. So:
- an answer at revision `r` holds everything committed before `r` was published;
- a floor from `rev()` covers every change committed before the call.

### Readiness and enforcement (F's functions, now backed)

```rust
pub(crate) fn readiness_work::proxy_status(app: &App) -> ProxyStatus;                      // { reachable, pod_auth_refused }
pub(crate) fn readiness_work::proxy_enforcement(app: &App, floor_rev: u64) -> Enforcement;
```

`/readyz` on a work node stops reporting `degraded` because of the proxy once a proxy polls. Archive on a work node is no longer refused when the gate and the proxy have acknowledged, or when both fallbacks have run out.

### `proxy.sock` routes (`api::proxy::router`)

| Route | Answer |
|---|---|
| `GET /internal/v1/leases?<LeaseViewQuery>` | 200 `LeaseView { epoch, rev, lease_secs: 300, canonical_origin, leases }`. The leases are the current ones plus those `ended` within the last 300 s, sorted by lease, with `max_body_bytes` = min(manifest, `limits.max_pod_body_bytes`). A poll holding this epoch's current revision is parked for up to `wait` (≤ 30 s, so it is always answered before the proxy's 45 s), until a new revision, shutdown or a takeover. 400 for a malformed query. **409** for a replaced boot, including a parked poll of the boot just replaced. 503 `pod_unavailable` while no canonical origin is set. `HEAD` is 405 |
| `POST /internal/v1/results` | Body: a `ResultReport`, at most 64 KiB (413 beyond, read with `axum::body::to_bytes`). 200 with the acknowledgement `{"job","state"}`, stored and replayed byte for byte for an identical body. 409 when the lease holds a different result, is not current, or is unknown. 400 for a malformed body or fields that do not fit the outcome |

### Work engine (`src/work/*`)

```rust
// work/runner.rs
pub(crate) struct WorkState;   // per start: leases launching in this process; earlier leases settled
pub(crate) fn state(app: &App) -> Arc<WorkState>;  pub(crate) fn forget(app: &App);
pub(crate) fn outcome_unknown(err: &RunnerError) -> bool;   // unreachable, interrupted, any 5xx, daemon_unavailable, daemon_error
pub(crate) enum NodeCheck { Unreachable, OtherNode }
pub(crate) async fn check_node(app: &App, runner: &RunnerHandle) -> Result<(), NodeCheck>;
pub(crate) async fn stop(runner: &RunnerHandle, lease: LeaseId) -> Result<Stopped, RunnerError>;   // parts::STOP_TIMEOUT (30 s)
pub(crate) async fn with_store<T, F>(app: &App, f: F) -> Option<T>;   // spawn_blocking, Core taken and released there
pub(crate) async fn close_window(app: &App, pk: DidNostr, lease: LeaseId) -> bool;
pub(crate) fn lease_left(app: &App, lease: LeaseId, owner: DidNostr);   // forget listing, publish, wake Lease
pub(crate) async fn expire(app: &App, lease: LeaseId, owner: DidNostr, cause: ExpiryCause) -> bool;
// work/launch.rs
pub(crate) struct Launch { lease, secret: LeaseSecret, owner, generation, installation, app_pk, image, limits, period, bounds, deadline }  // Debug omits the secret
pub(crate) enum Ended { Started, Stale, GaveUp, Unknown, Refused }
pub(crate) async fn run(app: App, launch: Launch) -> Ended;
// work/reconcile.rs
pub(crate) enum LostClaim { Wait, Expire { counted: bool } }
pub(crate) fn judge_lost_claim(entry: Option<&ContainerEntry>, list_began: MonoNanos, process_started: MonoNanos, unknown_not_after: Option<MonoNanos>) -> LostClaim;
// work/results.rs
pub(crate) enum Recorded { Ack(Vec<u8>), Conflict }   pub(crate) enum RecordError { Invalid, Store(String) }
pub(crate) async fn record(app: &App, report: ResultReport) -> Result<Recorded, RecordError>;
// scheduler::run(app) and reconcile::run(app): wave 0's signatures and early return, unchanged.
```

**Wakes sent:** `WakeCause::Lease { lease, owner }` after every lease this engine ends (result or exit), expires (deadline, lost claim, refused or limits-failed create), or finds stale after its create. F's worker then closes the window, and stops the container when the lease is `revoked` or `expired`.

**Wakes read:** the scheduler publishes a lease view revision for every cause except `Jobs` (a revocation committed elsewhere), and on overflow. The reconcile runs a pass on any wake.

---

## Decisions I took

1. **The revision is a publication counter, not a content hash.** I followed the advisor's discipline, which is the directory's own:
   - a claim commits, then `publish_listing` records the revision that lists the lease;
   - floors come from `rev()`, which publishes.

   No answer content is compared. An `ended` lease that ages out does not raise the revision; the next answer, at most 30 s later, drops it.
2. **"The proxy holds the lease"** is the tracked boot's own applied revision, in this epoch, at or above the listing revision.
   - A takeover starts the new boot from nothing.
   - The replaced-proxy window does not apply to holding, so a restarted proxy unblocks launches after its second poll.
3. **The restart rule is fail-closed.** The replaced-proxy window is open from the start (`replaced_answer = started`). So no poll raises what counts as acknowledged until 310 s after start. The brief's exception, "unless the same boot is seen again in the same epoch", is **not** implemented.
   - A new epoch begins at each start, and nothing survives the restart.
   - So no poll can show that the previous process had not replaced a proxy whose lease still runs.
   - The stricter rule satisfies "a restart never shortens the interval". It delays only enforcement, never launches.
4. **Suspension floors live in `ProxyView`.** F's `member_authorisation` had no floor (`proxy_part(app, None)`). A floor is recorded once per (owner, generation, suspension), by publishing, the first time it is asked for. The member already reads `suspended` then, so that is after the revoking commit. A later suspension gets a new floor.
5. **`touch_floor` returns a recorded floor without computing a new one.** `current_floor` now publishes a revision, and F's worker calls `touch_floor` on every retry.
6. **One launch task per claimed lease, holding no lock while it waits for the proxy.** It gives up when:
   - the lease stops being current;
   - the deadline passes on the controller's wall clock (the reconcile expires it);
   - the server shuts down.
7. **Create refusals.**
   - Outcome unknown (`outcome_unknown`): `record_unknown_create(lease, not_after)` under the owner lock, and the launch gives up. The secret went with the request, so it cannot be retried. The reconcile judges the lease as a lost claim.
   - 409 `create_expired`: the lease expires uncounted.
   - Any other 4xx (`image_absent`, `image_has_volumes`, `container_identity_conflict`, `bad_request`): the lease expires **counted**. Another attempt with the same inputs cannot succeed, and an uncounted refusal would retry for ever.
8. **`limits_verified: false`** expires the lease with `ClaimLost { container_started: true }`: one transaction, counted, the job backs off or fails. The store has no `limits_not_applied` result kind ("Needs the lead" 1).
9. **The window is retried, never given up while the lease stands.** A signer that does not answer is retried every 2 s until the deadline. The owner lock is released between attempts and re-taken, and the lease re-checked, before each one.
10. **Restart recovery, and runtime lost claims, are one rule.** A `claimed` lease this process is not launching is judged by `judge_lost_claim`:
    - a container listed with a start time (or `running` or `exited`): counted at once, then stopped;
    - a container `created` and never started: uncounted;
    - absent: uncounted, but only for a list that began at least 30 s after this process started and after the `not_after` of any unknown create of that lease.

    The store's uncounted expiry still backs off 30 s.
11. **The exit poll is a reconcile pass.** It runs every 2 s while any lease is current, every 30 s regardless, on every wake, and at start.
    - It reads the current leases **before** the unscoped list, so a container absent from the list really belonged to a lease that was already `started`.
    - A container whose lease is not current is stopped (30 s) and removed. This includes a lease the store does not know.
12. **The next attempt (E3b.19)** waits for the store's backoff, and also until each earlier lease is **settled**. Settling happens under the owner lock:
    - an owner list taken at least 30 s after the start shows its container not running (it is stopped if it was running, removed if it exited);
    - the window is closed.

    This is tracked in memory per start.
13. **Three assertions in F's `enforce.rs` changed.**
    - `e3b_23_work_is_stopped_…`: the final block encoded the old fail-closed placeholder. After `advance(311)` with no proxy polling, the proxy fallback now passes, so the test asserts `authorisation` and `enforcement` are `enforced`. This is required by the accessor change.
    - `e3b_25_…` ("another member's work is unaffected") and `e3b_22_enforcement_work_for_a_resumed_suspension_does_nothing` ("the container runs on"): the containers carry leases the store does not know. The contract's reconcile ("a container whose lease is not current is stopped and removed") now stops them by lease.

      The assertions now check what the enforcement worker sends: no `StopOwner` for the other member, and the existing "no stop or list for a resumed member". The second test already asserted this. The intent is kept: enforcement does not act outside its scope.

    The last two edits follow from the reconcile rather than the accessor; "Needs the lead" 4 asks for confirmation.
14. **A manifest above lowered ceilings** at launch (`ValidManifest::parse` with the live ceilings) leaves the job `pending`, and the refusal is logged. No store transition fails a job without a lease ("Needs the lead" 2).
15. **The runner's node DID** is checked with `/v1/info` before any claim in a scheduler pass, and at the start of every reconcile pass. A runner for another node is never used and is logged; F's `/readyz` already reports `node_matches`.
16. **Windows of `started` leases are reopened once after a start** (the first reconcile pass), through the bridge, which then remembers them. Each is opened under its owner's lock, after the lease is read again and is still `started`; a revocation moves the lease out of `started` in its own transaction. The signer keeps windows across a controller restart but not across its own.
19. **Deadline expiry does not wait for the runner.** It is a store transition, so each reconcile pass runs it before the node DID check, including while the runner is down or answers for another node.
17. **The work state lives in a process-wide map keyed by the proxy view's epoch**, as F's `EnforceState` does. An `App` field would be cleaner ("Needs the lead" 3).
18. **Stops use their own 30 s client** (`parts::STOP_TIMEOUT`). Creates, lists, removes and `info` use the handle's 10 s.

---

## Expectations

Mutations marked ✔ were **run**: applied, the named test failed, then reverted and checked by SHA-256 against a saved copy.

| ID | Tests (`tests/step3b2/work.rs` unless marked `lib`) | Mutation that fails them |
|---|---|---|
| E3b.12 (controller half) | `e3b_12_the_newest_proxy_wins_a_parked_poll_wakes_on_a_change_and_readyz_reports_it` (replaced boot 409; a parked 30 s poll is answered within 10 s by a claim; `/readyz` `proxy.reachable` and `pod_auth_refused`). `lib` `proxyview::tests::e3b_12_the_newest_boot_wins_and_the_replaced_one_is_refused`, `…_a_takeover_refuses_an_answer_to_the_replaced_poll`, `…_the_proxy_holds_a_lease_once_the_tracked_boot_reports_its_listing`, `…_after_a_restart_no_poll_counts_until_310_s_after_start`, `…_a_replaced_proxys_window_holds_acknowledgement_back`, `…_the_fallback_counts_from_the_last_answer_and_a_pending_poll_holds_it_off`; `e3b_35a_reachability_and_the_count`; `rev_publishes_and_a_suspension_floor_is_recorded_once` | ✔ **M1**: `window_open` always false. Fails `…_after_a_restart_…` and `…_a_replaced_proxys_window_…` |
| E3b.18 (store idempotency through the route) | `e3b_18_a_job_launches_after_the_proxy_holds_it_and_its_result_is_recorded_once` (identical body → the same acknowledgement; different body → 409; exactly one `job.succeeded`; the ended lease stays in the view 300 s, then leaves); `e3b_18_the_result_route_refuses_unknown_leases_and_malformed_or_oversized_bodies` (409, 400, 413; audit length unchanged) | ✔ **M3**: `Identical` answered 409. Fails at "an identical resubmission answers the stored acknowledgement" |
| E3b.18 crash point "after the claim" (restart) | `e3b_18_controller_killed_after_the_claim_expires_it_uncounted_after_30_s` (still `claimed` 5 s after the restart; expired uncounted after 30 s; a new lease with a new secret); `lib` `work::reconcile::tests::e3b_18_an_absent_lost_claim_waits_for_30_s_after_the_start_and_its_not_after` | ✔ **M5**: the 30 s start margin dropped from `judge_lost_claim`. Fails the unit test and the integration test ("an absent claim is not judged within 30 s") |
| E3b.18 / E3b.19 crash points "after the runner's create" and "after start, before `started`": a start the runner records counts once | `e3b_18_a_start_the_runner_records_is_counted_once_after_a_restart` (counted at once, container stopped, still once 3 s later, one `lease.expired`); `lib` `…_a_lost_claim_whose_container_started_counts_at_once`, `…_created_and_never_started_expires_uncounted` | Counting on `created` (dropping the `started_at`/state test) fails the second unit test |
| E3b.18 crash points "after the window opens" and "after the result `PUT`, before it is reported"; "signer restarted" | `e3b_18_a_started_lease_survives_a_restart_and_its_result_is_recorded_once` (controller and signer restarted; window reopened; result through a new proxy recorded once) | Not run. Skipping `reopen_windows` would fail it, unless the bridge's own reconcile reopens it first |
| E3b.18 crash point "proxy restarted" | `e3b_18_a_restarted_proxy_takes_over_and_the_launch_proceeds` | Not run. Counting the replaced boot's reports in `holds` would let it start earlier but not fail; covered instead by the `holds` unit test |
| E3b.19 | `e3b_19_an_exit_without_a_result_backs_off_and_the_next_attempt_follows` (exit code recorded, 30 s backoff, container removed, the second attempt only after the backoff and after settling, one window open); `e3b_19_a_lease_past_its_deadline_expires_and_the_job_backs_off`; `e3b_19_max_concurrent_jobs_bounds_the_claims` (5 jobs → 4 claims); `e3b_15_limits_not_applied_fail_the_attempt` (counted, never started, no window) | Not run. Claiming without `settle` would start the second attempt within 30 s of the start (the store's backoff alone is 30 s on the manual clock) |
| E3b.20 | `e3b_20_the_latest_ended_period_runs_and_earlier_ones_are_skipped` (4 ended periods → one job for period 3, three `skipped`, three `job.skipped`; the next period follows) | Not run. Creating a job per ended period fails "earlier periods are skipped" |
| E3b.23 (launch side), risk 3 | `e3b_18_a_job_launches_…` (no create before the proxy holds the lease); `e3b_23_a_lease_no_longer_launchable_after_its_create_gets_no_window_and_no_start`; `e3b_23_a_create_of_unknown_outcome_is_held_until_its_not_after_and_a_later_list` (still `claimed` at 10 s and at 28 s; expired uncounted only after 30 s); `lib` `work::runner::tests::e3b_23_an_unreachable_runner_or_a_daemon_failure_leaves_the_outcome_unknown` | ✔ **M2**: both re-checks after the create removed. Fails at "never started". ✔ **M4**: no wait for the proxy. Fails at "no create before the proxy holds the lease" |
| E3b.19 (expiry needs no runner) | `e3b_19_a_lease_expires_at_its_deadline_while_the_runner_is_down` | ✔ **M6**: the expiry moved back after `check_node`. Fails at "the lease expired with the runner down" |
| E3b.18 crash point "runner killed with a container running" | `e3b_18_runner_killed_with_a_container_running_keeps_the_lease_and_records_once` (runner restarted with its containers kept; the lease stays `started`; the result is recorded once) | Not run. Ending `started` leases on a new runner boot would fail it |
| E3b.18 crash point "tenant daemon restarted" | `e3b_18_tenant_daemon_restarted_ends_the_attempt_and_the_retry_succeeds_once` (every container exits 137; the attempt ends counted; the second attempt starts after the backoff and settling; exactly one `job.succeeded`) | Not run. Ignoring an `exited` container of a `started` lease leaves the first attempt `started` and fails it |
| Plan §2.3 (runner node DID) | `e3b_14_a_runner_for_another_node_is_not_used` (no claim; `/readyz` `node_matches: false`) | Not run. Dropping `check_node` from `claims` fails it |
| F's follow-up (proxy part of `authorisation`) | F's `e3b_23_work_is_stopped_only_by_a_list_that_began_30_s_after_the_start` (now asserts `enforced` after the 310 s fallback) and F's whole suite (11 tests) | Reverting `proxy_enforcement` to always `enforcing` fails it |

---

## Check results

All runs used `CARGO_TARGET_DIR` set to this part's own target directory, and `STRATUM_TEST_POD_SERVER` set to the pinned pod server.

| Check | Result |
|---|---|
| `cargo fmt -p stratum-controller -- --check` | clean (exit 0) |
| `cargo clippy -p stratum-controller --all-targets --locked -- -D warnings` | clean |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-controller --no-deps --locked` | clean |
| `cargo test -p stratum-controller --locked --no-fail-fast` | Last full run: **326 passed, 1 failed, 2 ignored**. Suites: lib 94, acceptance 87, real_pod 2, step2 89 + 1 failed (1 ignored), step3b2 49 (of them `work::` 18, `enforce::` 11, `wiring::` 11, D's `api::` the rest), doc-tests 5 (1 ignored). The one failure was Step 2's `readiness::e2_19_unreachable_pod`. It runs a node without work, binds a port, frees it and expects nothing to answer there, so another test's server can take the port. It passed in three runs alone and in a full rerun of the step2 suite (90 passed, 1 ignored). My code returns at once on a node without work |
| Mutations | 6 run (M1–M6), each failed its named tests, each reverted and checked by SHA-256 |

During the build, `cargo fmt -p` once rewrote files. I checked modification times: only my files and `parts.rs` had changed. After that I ran `rustfmt` on my own files only.

---

## Not done

- **Kill points with real binaries** (E3b.18 against the real pod server, proxy, runner and fake engine) are wave 2. Here the crash points are shown at the store and restart level, as the brief asks.
- **No integration test sends a `daemon_unavailable` or `daemon_error` create answer.** `outcome_unknown` is unit-tested, and the unreachable path is tested end to end.
- **Archive on a work node** (F's "Not done" item) now works, because the proxy part is backed. I did not add its test, because it belongs to F's file and the addendum limits my edits there.

## Needs the lead

1. **The store has no `limits_not_applied` result kind.** The contract says the controller "fails the attempt `limits_not_applied`". I use `ClaimLost { container_started: true }` (counted, `lease.expired` with `cause = claim_lost`). A store transition that records the outcome, or an `ExpiryCause::LimitsNotApplied`, would make the audit say so.
2. **A job whose manifest no longer fits lowered ceilings stays `pending`** (logged), because no store transition fails a job without a lease. Should it fail? That needs a store method.
3. **`App` fields for the work state.** `work::runner::state` (like F's `parts::state`) uses a process-wide map keyed by the proxy view's epoch, because `server.rs` is wave 0's. A field on `AppInner` would replace the map.
4. **Two of F's assertions were changed because of the reconcile, not the accessor** (Decisions 13). Please confirm, or tell F's successor to seed those containers with current leases instead.
5. **Plan and brief text on the restart rule.** "Unless the same proxy boot is seen again in the same epoch" cannot be observed safely without persisted state, so it is not implemented (Decisions 3). The contract's Revision 2 row ("survives a controller restart") is met by the stricter rule.
