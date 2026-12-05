# Step 3b-2 integration

Date: 2026-12-05. Contract: `docs/expectations/step-3b.md` revision 2. Plan: `docs/evidence/step-3/step-3b2-plan.md`. Inputs: the wave reports `step-3b2-wave1-{work,api,enforce,client}.md`.

Status: **all ten items done**, item 7 by a route that stays inside my files (below). Checks at the end.

Files changed (all in my list, plus the two edits item 9 allows):
- `crates/stratum-store`: `src/job.rs`, `src/lease.rs`, `src/app_key.rs`, `tests/acceptance/jobs.rs`, `tests/acceptance/app_keys.rs`.
- `crates/stratum-node-core`: `src/error_code.rs`, `src/installations.rs`, `tests/members.rs`.
- `crates/stratum-node-cli`: `src/exit.rs`, `src/error.rs`, `src/main.rs`, `README.md`, `tests/lifecycle.rs`, `tests/app.rs`.
- `crates/stratum-controller`: `src/server.rs`, `src/api/mod.rs`, `src/api/installations.rs`, `src/lib.rs`, `src/convert.rs`, `src/runner_client.rs`, `src/work/{enforce,launch,owners,parts,runner,scheduler,wake}.rs`, `tests/step3b2/{main,work,integration}.rs` (`integration.rs` is new).
- Item 9: `crates/stratum-gate/src/{poller,wire}.rs`; `crates/stratum-pod-proxy/{Cargo.toml,src/lib.rs}`; `Cargo.lock` (seven removed lines only).
- Not mine, seen in the tree: the e2e engineer's three-line fix in `src/readiness_work.rs` (`respond`: an unreachable proxy no longer degrades an `unconfigured` node), reported in `step-3b2-wave2-work.md`. I read it, agree with it, and left it as it is.

---

## What other crates see

```rust
// stratum-store
pub enum ResultKind { Created, Existing, Conflict, InsufficientStorage, NotGranted,
                      LimitsNotApplied, LimitAboveCeiling }            // #[non_exhaustive]
impl ResultKind {
    pub const ALL: [Self; 7];
    pub const REPORTED: [Self; 5];            // what a job may report
    pub const fn is_reported(self) -> bool;
}
pub enum ExpiryCause { Deadline, ClaimLost { container_started: bool }, LimitsNotApplied }
impl Store {
    pub fn fail_job_above_ceiling(&mut self, job: &str, now: UnixTime) -> Result<Job, JobError>;
    pub fn mark_app_key_destroy_pending(&mut self, pk: DidNostr, generation: u64) -> Result<AppKey, AppKeyError>;
}
// Store::record_result refuses a ResultKind that is not reported (JobError::InvalidResult).
// Every requeue (exit, expiry, restore) now writes job.outcome: NULL, or limits_not_applied.
// A revocation clears job.outcome for a job that was running.

// stratum-node-core (published)
impl ErrorCode { pub const RUNNER_UNAVAILABLE: Self; /* 503 */ pub const SIGNER_UNAVAILABLE: Self; /* 503 */ }
// ErrorCode::ALL has 23.
JobOutcome::LimitAboveCeiling   // "limit_above_ceiling"; is_reportable() == false

// stratum-node-cli (published)
pub const exit::RUNNER_UNAVAILABLE: u8 = 45;
pub const exit::SIGNER_UNAVAILABLE: u8 = 46;
// CliError::hint covers both codes.

// stratum-controller
pub use restore::RestoredInstallation;                  // crate root
pub(crate) use api::installations::finish_unkeyed;      // api/mod.rs
AppInner::{work_state: Arc<WorkState>, enforce_state: Arc<EnforceState>}

// stratum-gate
pub use crate::poller::POLL_DEADLINE;   // stratum_gate::wire::POLL_DEADLINE, 45 s
```

| Surface | Change |
|---|---|
| `GET /api/v1/installations/{id}/jobs` | `outcome` can be `limits_not_applied` (the attempt the runner killed) or `limit_above_ceiling` (the job, failed without a launch) |
| Audit | `lease.expired` with `cause = limits_not_applied`, `counted = true`. `job.failed` with `reason = limit_above_ceiling` |
| 503 bodies | `runner_unavailable` and `signer_unavailable` are built from node-core's constants (`ApiError::coded`). Same bytes as before |

---

## Items

### 1. `limits_not_applied` has its own outcome (no schema change)

- **Columns.** `job.outcome` is `TEXT` with no `CHECK`, so the existing column carries the outcome.
- **Store.** `ExpiryCause::LimitsNotApplied` applies to a `claimed` lease only. In one transaction:
  - the attempt counts;
  - `job.outcome` becomes `limits_not_applied`;
  - `lease.expired` records `cause = limits_not_applied`.

  The job then backs off, or is `failed` after three attempts, with the outcome kept.
- **Clearing.** Every other exit, expiry or restore requeue sets `outcome = NULL`. A revocation clears it for a job that was `running`, whose last attempt was then cancelled, and keeps it for a `pending` job, whose last attempt did end that way. So the outcome names the last attempt.
- **What a job can report.**
  - The proxy's wire `Outcome` cannot carry the new values.
  - `convert::store_result_kind` maps over `ResultKind::REPORTED` only.
  - `record_result` refuses a non-reported kind.
- **Controller.** `work/launch.rs` expires the lease with `ExpiryCause::LimitsNotApplied` on `limits_verified: false`.

### 2. A pending job above lowered ceilings fails `limit_above_ceiling`

- **Contract.** "Containers and limits" says that approval refuses a value above the ceiling, "and so does launch, in case the ceiling was lowered since". So launch refuses the job: it becomes `failed`, and the owner sees why.
- **Store.** `fail_job_above_ceiling` moves the job `pending → failed`:
  - outcome `limit_above_ceiling`, no next attempt;
  - writes `job.failed` with `reason = limit_above_ceiling`;
  - guarded on `state = 'pending'`.
- **Controller.** `work/scheduler.rs::candidates` calls it when `ValidManifest::parse` refuses with `ManifestRule::LimitAboveCeiling`. Any other refusal still leaves the job pending and logged.
- **Before.** Such jobs stayed `pending` for ever. They also took places in the `eligible_jobs(now, room × 2)` window.

### 3. No process-wide maps

- **Removed.** The `LazyLock<Mutex<HashMap<epoch, …>>>` registries are gone from `work/runner.rs` and `work/parts.rs`, along with both `forget` functions and their callers in `scheduler::run` and `enforce::run`.
- **Replacement.** `AppInner` holds `work_state` and `enforce_state`, made at each start. `state(app)` clones the field's `Arc`.
- **Docs.** The module docs no longer describe a map.

### 4. Keyless installations finished at start

- **The call.** `server.rs::spawn_background` pushes `spawn_finish_unkeyed(app)`. It is one `spawn_blocking` task that calls `api::finish_unkeyed(&app, None, &origin, now)`.
  - It does nothing without pods or without a canonical origin.
  - Its handle joins the other background tasks, so the state lock is held until it ends.
- **Order.** Boot (`boot.rs`) already reconciles keys before the server state exists, so this runs after the first key reconcile. It takes each owner lock and then the writer lock, as the routes do.
- **Signer still down.** A row the signer cannot finish yet is left for its member's create resend, list or show, as before.
- **Re-export.** `api/mod.rs` re-exports `finish_unkeyed`.

### 5. `runner_unavailable`, `signer_unavailable`

- **node-core.** `ErrorCode::RUNNER_UNAVAILABLE` and `ErrorCode::SIGNER_UNAVAILABLE`, each with rustdoc and a doctest. `tests/members.rs` checks their statuses.
- **Client.** It treats them like the other availability codes, each with its own exit code (`gate_unavailable` 26, `pod_unavailable` 38).
  - Exit codes 45 and 46: `for_server_code`, the `exit` module table and constants, `--help`, the README table, and "39 to 46 in Step 3b".
  - A hint each.
  - `the_new_error_codes_map_to_their_exit_codes_with_a_hint` covers both; `no_step_3a_error_code_is_unknown_to_the_client` now counts 11 person-facing codes; `the_help_lists_the_new_exit_codes` checks 45 and 46.
- **Consent.** The client's consent handling is unchanged: a 503 other than `gate_unavailable` leaves the outcome unknown and the ACLs in place, which is right for `signer_unavailable` because the commit stays.
- **The hint.** It says what the CLI can actually do, which differs for a create and a consent:
  - **After an install's create.** Nothing retries in the background; only a create resend, the member's list or show, or the next start finish the row. The person has no installation ID yet, so the hint points at `stratum app install` again with the same `--operation-id`, or `stratum app list`.
  - **After a consent.** The commit stands, and the key sync worker keeps trying to confirm the enable, so the hint points at `stratum app show`.

  Re-running the install does not re-send a consent.

### 6. `RestoredInstallation` re-exported

`lib.rs` adds it to `pub use restore::{…}`. The test `restored_installation_is_named_at_the_crate_root` does not compile without the re-export.

### 7. The withdrawn-key destroy goes through the signer bridge

- **The report's reasoning holds.** The worker's own `AdminClient::destroy` skipped two things the bridge does:
  - `change_checked`'s `observe_boot`, which notices a signer restart, invalidates the reconciled state and wakes the key sync;
  - `check_answer`.
- **The obvious route was outside my files.** Calling the bridge's `destroy_final` directly needs it, and its `Destroyed` enum, made `pub(crate)` in `signer_client.rs`, which is not mine.
- **The route I took stays inside my files.** `SignerBridge::reconcile_keys` already destroys every destroy-pending key through `destroy_final` and records it destroyed, and `key_unsettled` treats a destroy-pending key as unsettled. So:
  - **Store.** `Store::mark_app_key_destroy_pending(pk, generation)` records the intent on one disabled, undestroyed key. It leaves the revision unchanged, so the confirmed disable still counts for `keys`. It is idempotent and writes no audit record; `key.destroyed` is the record.
  - **Worker** (`work/enforce.rs::destroy_key`). The checks are unchanged:
    - the withdrawal reason;
    - the disable confirmed at the key's revision;
    - the signer lists the key disabled with no open window.

    Then it marks the key destroy-pending. Then `keysync::reconcile_now(app, now, WriterLock::TryOnly)` destroys it through the bridge, taking the writer lock only if it is free, because the owner lock is held. The worker is done once the store says destroyed.
  - **Removed.** The worker's own `AdminClient`, its answer and refusal handling, `mark_destroyed` and `SIGNER_TIMEOUT`.
  - **Gain.** The destroy is now intent-first, which the enforcement report's "Needs the lead" 4 asked for. If the writer lock is busy, the signer is down or the process crashes, the intent stays, and the key sync worker finishes it.

### 8. `dead_code` allows removed

- **Allows.** The four `#![allow(dead_code, …)]` in `runner_client.rs`, `work/owners.rs`, `work/wake.rs` and `convert.rs` are removed. No other `dead_code`, `unused` allow or expect remains under `src`.
- **Deleted as unused:**
  - `RunnerHandle::{image, stop, stop_owner}`. Approval uses the blocking client; stops use 30 s clients.
  - `OwnerLocks::try_lock`. It was used only by unit tests, which now probe `entry(..).try_lock_owned()`.
  - `OwnerWork::{create_finished, last_create_finished}` and the field behind them, which was written and never read, with their two calls in `launch.rs` and a unit-test assertion.
  - `App::max_pod_body_bytes`. The proxy route reads the config under `Core`.

### 9. `POLL_DEADLINE` shared; proxy dependencies trimmed

- **The gate's constant.** `stratum_gate::wire::POLL_DEADLINE` re-exports the gate's own constant, now `pub` in `poller.rs`, with a "Long polls" line in the module doc.
- **The proxy's copy.** `stratum-pod-proxy` drops its copy, uses the gate's in `ProxyTimeouts::default`, and asserts at compile time that its 30 s wait plus 15 equals the gate's deadline. Same value (45 s) and same meaning: the whole-poll deadline, head and body.
- **Dependencies.** The proxy loses `anyhow`, `getrandom`, `hex`, `sha2`, `subtle`, `zeroize` and the dev `base64`. `rustix` moves to dev-dependencies, where only `tests/umask.rs` uses it. It already depended on `stratum-gate`.
- **`Cargo.lock`.** Updated offline, without `--locked`. The diff is seven removed lines in the proxy's dependency list, with no version change.

### 10. Client and routes reconciled

The client report's eight interpretations, checked against the handlers and the API report's table:

| G's item | Verdict |
|---|---|
| 1. Manifest from the catalogue | Matches. An application's manifest never changes |
| 2. A withdrawn view keeps `app_did` | Matches. `null` only for a row whose key was never made, which has no offered containers to clean |
| 3. One container per cleanup call | Matches: `withdrawn` with the rest pending, then `cleanup_reported` |
| 4. Consent: fresh operation ID, no automatic retry | Safe, not a mismatch. On 503 `signer_unavailable` the commit stands, the client keeps the ACLs and says to check `app show`, and the key sync worker confirms the enable. The new hint for 46 says the same |
| 5. Views name the installation and owner asked for | Matches. The tenant list is the signer's own, current generation |
| 6. Error bodies are the envelope | Matches. The two 503s are now built by `ApiError::coded` from node-core codes |
| 7. No `JOB_ONLY_CODES` reach a person | Matches. Approval maps every runner refusal to `runner_unavailable` |
| 8. Exit 41 covers two codes | No change |

**Mismatches found and fixed:**

1. **The controller answered `runner_unavailable` and `signer_unavailable`; node-core and the client knew neither** (the client exited 21 with no hint). The contract's "New error codes" list does not name them either. They are node-only availability answers, so node-core gains them and the client maps them (item 5). Controller test: `client_reconciliation_runner_and_signer_unavailable_are_node_core_codes`.
2. **The client documented `invalid` as HTTP 422; plan Q6 (d) has a refused manifest answered 400 `invalid` with `error.field`.** The client was wrong. Its exit followed the code, so only the documentation changes:
   - the `exit::INVALID` rustdoc;
   - the README row 17.

   Controller test: `client_reconciliation_a_refused_manifest_is_400_invalid_with_its_field`.

---

## Decisions I took

1. **`limit_above_ceiling` is a job outcome the owner sees.** `JobView.outcome` is the member view's only slot for a cause, so the cause is a new `JobOutcome` value in published node-core. The enum is `#[non_exhaustive]`; the value mirrors `ManifestRule::LimitAboveCeiling`'s name.
   - A client built against an earlier node-core would fail to parse a job list containing it. The workspace client uses this node-core.
   - It needs a contract row ("Needs the lead" 1).
2. **Only `ManifestRule::LimitAboveCeiling` fails a job at launch.** Any other refusal means a manifest the approval accepted no longer parses, which a ceiling change cannot cause.
3. **The ceilings are read once per scheduler pass, before the store transaction**, as before. A ceiling raised in between can fail a job that would fit a moment later. The owner runs the period again.
4. **`limits_not_applied` lives in `ResultKind` rather than in a separate column.** `Job::outcome()` parses through `ResultKind`, so any value written to `job.outcome` must be a variant there, or every read of the job would be `corrupt`. `REPORTED` and `is_reported()` keep the two kinds the controller records out of the result path.
5. **No audit record for destroy-pending.** The store writes no record for the member-removal flow's destroy-pending either; `key.destroyed` follows within the same pass, or the next.
6. **The restart test stops the controller with the signer down rather than killing it.** That leaves the store exactly as a kill between the row commit and the key does: a row without a key, and no key on the signer. An in-process kill cannot be made at that line. The test then observes only through the store and the signer. Create resend, list and show also finish rows, so a test using them would pass without the start-up call.

---

## Expectations and mutations

Each mutation marked ✔ was run: applied, the named test seen to fail, reverted, and the file checked by SHA-256 against a saved copy.

| Item | Tests | Mutation |
|---|---|---|
| 1 (store) | `stratum-store` `acceptance::jobs::e3b_15_limits_not_applied_fails_the_attempt_with_its_own_outcome`: counted; the outcome; the audit cause; a started lease refused with nothing written; a reported `limits_not_applied` refused with nothing written; the next attempt clears the outcome; the last attempt fails the job with it; a revocation clears a running job's outcome and keeps a pending job's | ✔ **S1** the `is_reported()` check dropped from `JobResult::is_consistent`: fails at the `InvalidResult` assertion. ✔ **S2** the requeue keeping the old outcome (`coalesce`): fails at "the outcome names the last attempt". ✔ **S3** the revocation keeping a running job's outcome: fails at "the running attempt was cancelled" |
| 1 (controller) | `step3b2::work::e3b_15_limits_not_applied_fail_the_attempt`, now also checking the stored outcome, the `lease.expired` cause and the member's jobs view | ✔ launch back to `ClaimLost { container_started: true }`: fails at the outcome assertion |
| 1 (mapping) | `lib` `convert::tests::result_kinds_map_to_outcomes_both_ways`: every stored kind has a wire name, and "reportable" agrees on both sides | — |
| 2 (store) | `acceptance::jobs::a_pending_job_above_a_lowered_ceiling_fails_with_its_cause`: failed; outcome; `job.failed` reason; never eligible; a failed, running or unknown job refused with nothing written | ✔ **S4** both pending guards removed (the early return and the SQL `state = 'pending'`): fails at "a failed job is not failed again" |
| 2 (controller) | `step3b2::work::a_job_above_a_lowered_ceiling_fails_limit_above_ceiling_and_never_launches`. The live configuration lowers `limits.job_max_memory_bytes` below the manifest's 256 MiB. The test then checks: failed, outcome, never claimed or created, `job.failed` reason, the member's view. Raised again, a new job is claimed | ✔ the scheduler treating the ceiling refusal as `Other`: times out at "the job failed" |
| 3 | Covered by the existing restart tests (`work::e3b_18_*`, `enforce::e3b_22_a_withdrawn_*`), which start a new `App` on the same volume and rely on fresh facts | Not run (a refactor with no new behaviour) |
| 4 | `step3b2::integration::a_controller_stopped_between_the_row_and_the_key_finishes_it_at_the_next_start` | ✔ start-up call not pushed: times out at "the row finished at start" |
| 5 (node-core) | `tests/members.rs::error_codes_have_the_contract_statuses`; doctests on both constants | — |
| 5 (client) | `tests/lifecycle.rs::the_new_error_codes_map_to_their_exit_codes_with_a_hint`, `::no_step_3a_error_code_is_unknown_to_the_client`; `tests/app.rs::the_help_lists_the_new_exit_codes`; the `for_server_code` doctest | ✔ `signer_unavailable` arm removed: both `lifecycle` tests fail |
| 6 | `step3b2::integration::restored_installation_is_named_at_the_crate_root` (compile-level) | ✔ the re-export removed: `step3b2` does not compile (E0425 `RestoredInstallation`) |
| 7 (store) | `acceptance::app_keys::a_disabled_key_is_marked_destroy_pending_before_its_destroy`: revision unchanged, no audit record, idempotent; another generation, an unknown key, an enabled key and a destroyed key refused, with nothing written for the enabled one | ✔ **S5** the enabled-key guard removed (check and SQL): fails at "an enabled key" |
| 7 (controller) | `step3b2::enforce::e3b_22_a_withdrawn_installations_key_is_destroyed_once_its_disable_is_confirmed`: destroyed in the store, absent on the signer | ✔ the intent never recorded: the test never passes (see "Needs the lead" 3 on how it fails). A first attempt that still wrote the intent but returned an error passed, because the key sync worker finished the destroy on its own. That shows the intent-first path works |
| 9 | Compile-time assert in `stratum-pod-proxy`; gate and proxy suites | ✔ the proxy's `POLL_WAIT_SECS` set to 31: the proxy does not compile ("the lease-view poll asks for the gate's wait") |
| 10 | `step3b2::integration::client_reconciliation_runner_and_signer_unavailable_are_node_core_codes`, `…_a_refused_manifest_is_400_invalid_with_its_field` | ✔ `signer_unavailable` built as `ErrorCode::BUSY`, and the manifest refusal at 422: both tests fail |

---

## Not done

Nothing in the ten items.

---

## Needs the lead

1. **Contract rows for three node-only values.** `docs/expectations/step-3b.md`, "New error codes" and "Contract changes", should name:
   - `runner_unavailable` 503 and `signer_unavailable` 503. The controller has sent both since wave 1; node-core and the client now define them.
   - The job outcome `limit_above_ceiling`, beside `limits_not_applied`.
   - The job table's row "job `pending` → `failed` at launch, manifest above a lowered ceiling, `job.failed`".
2. **The withdrawn-key destroy, if you want it called directly.** Item 7 routes through `SignerBridge::reconcile_keys`, a whole-store pass. A narrower call would make `crates/stratum-controller/src/signer_client.rs::SignerBridge::destroy_final` and `enum Destroyed` `pub(crate)`, which is not my file. The current route is correct and intent-first; the change would only make it cheaper.
3. **A failing `tests/step3b2/enforce.rs` test hangs instead of failing.**
   - **What I saw.** When `e3b_22_a_withdrawn_installations_key_is_destroyed_once_its_disable_is_confirmed` fails its 20 s wait, the test does not end: it was still running after 4 minutes.
   - **What I ruled out.** It reproduces with my code unmutated and an impossible wait condition. It still reproduces with the wave-1 `enforce.rs` restored, and still without the new start-up task. My other changes (items 3 and 8, the store) were in place for every run, so I have not shown that the hang predates them. I could not build the committed tree beside mine: the disk was full.
   - **What narrows it.** Deliberately failing tests elsewhere ended cleanly: `work::e3b_15_…` and `work::a_job_above_…` failed in about 21.5 s, and `integration::a_controller_stopped_…` in 21.4 s. So the hang belongs to this `enforce.rs` path: a node restarted on the same volume, then the enforcement worker's withdrawn-key work, then a panic, then teardown during unwinding (the `Node` drop's `handle.shutdown()` or a double).
   - **What it means.** A regression on that path shows up as a hung run, not a red test.
4. **The disk is full.** The volume holding the build directories was at 100% (0 MB free) during this work. I freed only my own target directory's incremental cache (12 GB). Other engineers' builds can fail with "No space left on device", which looks like a code failure.

---

## Checks

All runs used my own target directory, `CARGO_INCREMENTAL=0` after the disk filled, and the pinned pod server.

| Command | Result |
|---|---|
| `cargo fmt -p stratum-controller -p stratum-store -p stratum-node-core -p stratum-node-cli -p stratum-work-wire -p stratum-gate -p stratum-pod-proxy -- --check` | clean |
| `cargo clippy -p <the seven> --all-targets --locked -- -D warnings` | clean (exit 0) |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p <the seven> --no-deps --locked` | clean (exit 0) |
| `cargo check --workspace --all-targets --locked` (after every change; e2e and the other consumers compile) | clean (exit 0) |
| `cargo test -p stratum-controller -p stratum-store -p stratum-node-core -p stratum-node-cli -p stratum-work-wire -p stratum-gate -p stratum-pod-proxy --locked --no-fail-fast` | **exit 0: 1303 passed, 0 failed, 2 ignored** |

Per crate, from that run:

| Crate | Suites (passed) |
|---|---|
| stratum-controller | lib 94, acceptance 87, real_pod 2, step2 90 (1 ignored), **step3b2 54** (5 of them new in `integration`, 1 new in `work`), doctests 5 (1 ignored) |
| stratum-store | lib 11, **acceptance 156** (3 new), permissions 1 + 1, doctests 6 |
| stratum-node-core | lib 22, 15 integration suites 164 (`members` 5), doctests 112 |
| stratum-node-cli | lib 46, 15 integration suites 193 (`app` 25, `lifecycle` 18), doctests 29 |
| stratum-work-wire | boundary 1, lease 6, proxy 4, runner 5, scripted_proxy 1, doctests 20 |
| stratum-gate | lib 35, bin 1, gate 101, real_pod 3, wire 5, doctests 7. Gate's `s24` now passes: someone fixed it since the API report |
| stratum-pod-proxy | lib 9, bin 1, canary 1, proxy 29, umask 1, doctests 1 |

These are from the final run, made after every change in this report: the store's revocation clearing, the corrected `signer_unavailable` hint and the tidied scheduler log call. It used the same command and gave the same totals as the run before it.
