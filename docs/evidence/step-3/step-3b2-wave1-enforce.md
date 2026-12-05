# Step 3b-2, wave 1, engineer F: enforcement, readiness, restore

Date: 2026-12-05. Contract: `docs/expectations/step-3b.md` revision 2 ("Enforcement of withdrawal and suspension", all three rules of "What stopped means", "Suspension, the steps it gains", "Withdrawal, step by step", Application disable, "Restore", `/readyz`). Plan: `docs/evidence/step-3/step-3b2-plan.md` §2.3, §3.12, Q16, §5.2 row F, §7 risks 3 and 4. Authorities on what exists: the wave-0 reports (wiring, store, types) and `step-3b2-wave1-runner.md`.

Scope: `crates/stratum-controller` only, in the files this part owns:
- `src/work/enforce.rs`, `src/work/parts.rs`, `src/readiness_work.rs`: written;
- `src/api/lifecycle.rs`: changed;
- `src/restore.rs` (the `verify-restore` report) and `src/main.rs` (its printing): changed;
- `src/api/public.rs`: the single readiness call;
- `tests/step3b2/enforce.rs`: written.

`src/api/members.rs` needed no change. No `Cargo.toml`, `Cargo.lock` or other file was edited.

Status: **not done.** Everything is built except the proxy half. That half blocks wave 2 until engineer E's lease view tracker exists (see "Not done" and "Needs the lead" 1). Every check below is clean.

---

## What other crates see

### The enforcement worker (`work::enforce::run(app)`)

The signature is unchanged and it still returns at once when `app.runner()` is `None`. With a runner configured:
- **At start, and whenever its queue overflowed**, it does a full pass. That queues every `suspended` member, every `withdrawn` or `removed` installation, and every installation of a `disabled` application.
- **Each round** drains `app.work().enforce.take()` and runs every queued item once.
- **Unproven work is retried** every `RETRY_INTERVAL` (5 s) for as long as its cause is current.
- **It ends at shutdown**, including in the middle of a round.

Each item takes the owner's lock (one owner at a time), re-checks its cause in the store, then acts:

| Cause | Current while | Effects |
|---|---|---|
| `Suspension { owner, suspension }` | the member is `suspended` with that number, or `removed` | `signer.request_sync()`; close the windows of the owner's non-current leases; `stop_owner(owner)` (every generation); `containers(Some(owner))`; judge rule 3 |
| `Installation { installation, owner }` | the installation is `withdrawn` or `removed`, or its application is `disabled` | `request_sync()`; record its revision floor; close the windows of its non-current leases; list the owner's containers, stop the installation's that may run by lease, list again; judge rule 3. For `withdrawn` only: destroy the key (below) |
| `Application(id)` | the application is `disabled` | as `Installation`, for each of its installations, one owner lock after another; no key destroyed |
| `Lease { lease, owner }` | the lease is not current | close its window; if `revoked` or `expired`, `stop(lease)` (404 counts as done) |
| `Jobs` | — | ignored |

- **Stops and the lists after them** use their own `RunnerClient::new(socket).with_timeout(parts::STOP_TIMEOUT)`, which is **30 s**, never the handle's 10 s.
- **Rule 3.** `list_began` is read before each list is sent.
- **Destroying a withdrawn key**, still under the owner lock. Each step needs the one before it:
  1. The store's confirmation is `disabled` at a revision at least the key's.
  2. `pods.writer.try_lock()` succeeds. A busy writer means retry later, so a backup never holds an owner lock up.
  3. `signer.list_keys()` shows the key `disabled` with `windows == 0`.
  4. `AdminClient::destroy(pk, max(key_rev, signer_rev) + 1)`. 404 `unknown_key` and `stale_revision` in state `destroyed` count as already gone.
  5. `record_app_key_confirmation(Destroyed)` and `mark_app_key_destroyed(System, …)`.

  If the signer no longer lists the key at all (a crash between its destroy and the store record), the store is marked destroyed.

### `work::parts` (pure parts and per-start state)

```rust
pub(crate) const STOP_TIMEOUT: Duration;                      // 30 s
pub(crate) enum Scope { Suspension { owner, generation, suspension }, Installation(String) }
pub(crate) struct Proof { pub(crate) list_began: MonoNanos }
pub(crate) enum FloorKey { Installation(String), Application(String) }
pub(crate) struct Floor { pub(crate) directory: u64 }
pub(crate) struct EnforceState;                               // proofs, floors; record_proof, record_seen, proof, forget_suspensions_of, floor
pub(crate) fn state(app: &App) -> Arc<EnforceState>;          // per server start, keyed by the proxy view's epoch
pub(crate) fn forget(app: &App);                              // the worker calls it at shutdown
pub(crate) fn judge_list(work: &mut OwnerWork, entries: &[ContainerEntry],
    in_scope: impl Fn(&ContainerEntry) -> bool, list_began: MonoNanos, process_started: MonoNanos) -> bool;
pub(crate) enum Signer { Reconciled, Unreconciled }          // Signer::of(app) reads SignerBridge::is_reconciled
pub(crate) fn keys_part(keys: &[AppKey], signer: Signer) -> KeysPart;
pub(crate) fn both(a: Enforcement, b: Enforcement) -> Enforcement;
pub(crate) fn conjunction(parts: EnforcementParts) -> Enforcement;
pub(crate) fn suspension_scope(member: &Member) -> Scope;
pub(crate) fn member_authorisation(app: &App, member: &Member) -> Option<Enforcement>;  // gate ∧ proxy; what archive waits for
pub(crate) fn member_parts(app: &App, store: &Store, member: &Member) -> Result<Option<EnforcementParts>, DatabaseError>;
pub(crate) fn installation_scope_key(store: &Store, installation: &store::Installation) -> Result<Option<FloorKey>, DatabaseError>;
pub(crate) fn touch_floor(app: &App, key: FloorKey) -> Floor;   // the worker only: it locks the directory state
// For engineer D (inner allow(dead_code) until D calls them):
pub(crate) mod views {
    pub(crate) fn installation_parts(app: &App, store: &Store, installation: &store::Installation)
        -> Result<Option<EnforcementParts>, DatabaseError>;   // pass to convert::installation_view
    pub(crate) fn withdrawal_authorisation(app: &App, installation: &str, rev: u64) -> Enforcement;
        // WithdrawResponse.authorisation; rev = the withdrawal's Reservation::next_rev(), recorded as the floor
    pub(crate) fn record_application_floor(app: &App, application: &str, rev: u64);
        // call in the application disable with its Reservation::next_rev()
}
```

- **No I/O and no directory lock.** None of the view functions does I/O or takes the directory's state lock, which a `Reservation` holds. Each may therefore run under the `Core` guard or with a reservation held, including inside a store transaction's `respond`.
- **`installation_parts` is `Some`** on a node with work for an installation that is `withdrawn` or `removed`, or whose application is `disabled`.
- **Its `authorisation` is `enforcing` until a floor is recorded**, by D's commit (the two functions above) or by the worker's first pass.
- **`keys` is `disabling`** while the scope has an undestroyed key and the signer is not reconciled for its current boot in this process.

### `GET /api/v1/members/{pk}` (`api/lifecycle.rs`)

- **On a node with work, for a `suspended` member**, the view fills `authorisation` (`enforcing`/`enforced`), `keys` (`disabling`/`disabled`) and `work` (`stopping`/`stopped`). `enforcement` is then their **conjunction**, so `stratum member suspend --wait` (which waits for `enforcement: enforced`) waits for every part, as E3b.25 asks.
- **Otherwise** the three parts are `null` and `enforcement` is Step 3a's. `workspace` is always `null`.
- **Archive** now requires `parts::member_authorisation == enforced`: the gate's Step 3a condition, plus the proxy's on a node with work. It never waits on `keys` or `work`. Remove follows archive as before.
- **The `POST …/suspend` answer** on a node with work is `enforcement: enforcing`, because no list has been taken yet. Without work it is unchanged.
- **Suspend, resume and remove** call `app.work().wake(&WakeCause::Suspension { owner, suspension })` after the commit, with `Core` released.
- **Resume** now takes `app.owners().blocking_lock(did)` before `Core`. Without it, a resume could land between a queued item's cause check and its stop.

### `/readyz` (`readiness_work.rs`; one call from `api/public.rs`)

`api/public.rs::readyz` ends with `crate::readiness_work::respond(app, http_status, &ReadyResponse { … }, core).map_err(…)`. That call releases `Core` before any probe.

A node without the work flags gets the **same bytes as before** (`serde_json::to_vec(&ready)`, the same headers). A node with work gains these members:

```json
"runner": { "reachable": bool, "boot": "<32 hex>"|null, "node_matches": bool|null,
            "cgroup_version": u32|null, "live_restore": bool|null },
"proxy":  { "reachable": bool, "pod_auth_refused": u64|null }
```

The node then answers `"status": "degraded"` with 503 when any of these holds:
- the runner is unreachable;
- the runner answers for another node;
- the proxy is not reachable.

```rust
pub(crate) fn probe_runner(runner: &RunnerHandle, node: DidNostr) -> RunnerStatus;
pub(crate) fn proxy_status(app: &App) -> ProxyStatus;                 // fails closed until E's tracker backs it (see Not done)
pub(crate) fn proxy_enforcement(app: &App) -> Enforcement;            // `enforcing` until E's tracker backs it (see Not done)
pub(crate) fn respond<T: Serialize>(app: &App, status: StatusCode, ready: &T, core: MutexGuard<'_, Core>)
    -> Result<Response, serde_json::Error>;
```

### `verify-restore`

- **Library.** `VerifyRestoreReport` gains `pub installation_records: Vec<RestoredInstallation>`. It covers every installation row, with or without a key, in installation order. Its fields are `installation_id`, `application` (`"<name> <version>"`), `owner`, `generation`, `state`, `key: Option<DidNostr>` and `reasons: Vec<String>`.
- **Printed output.** After the existing `installations N` key block, which is unchanged, `stratumd verify-restore` prints:

```
installation records <n>
installation-record <id> application <name> <version> owner <did> generation <g> state <state> key <did|none> reasons <r1,r2|none>
```

`RestoredInstallation` is reachable through the report but not yet re-exported from the crate root (see "Needs the lead" 3).

---

## Decisions I took

1. **The worker never enables or disables a key itself.** `keys` is computed from the store's confirmations: every key in scope is destroyed, or confirmed `disabled`/`destroyed` at a revision at or above its current one. A confirmation counts only once the bridge has reconciled with the signer's current boot in this process; one from the previous process is not the fresh query the contract asks for.
   - The worker calls `signer.request_sync()`; the key sync worker drives each key to the store's state.
   - A stale work item therefore cannot send an enable.
   - The signer refuses any change at or below its revision, and the store never overwrites a same-boot confirmation with a lower revision. A delayed enable can therefore neither undo a suspension nor make `keys` read `disabled`.
2. **`stopped` means no container of the scope that may run.** A `created` or `running` container keeps the part at `stopping`; an `exited` one is stopped.
   - The rule-3 conditions come from `OwnerWork::empty_list_proves_stopped`.
   - Containers shown in a list resolve their unknown creates. Unknown creates whose `not_after` passed before the list began are settled.
   - Nothing depends on engineer E's reconcile removing exited containers.
3. **Unknown creates are per owner**, so an installation scope also waits for the owner's other unknown creates. This is conservative.
4. **The worker's facts live in a process-wide map keyed by the proxy view's epoch**, which is random per start. `App` has no field this part owns. Two nodes in one test process never share an entry, and the worker removes its entry at shutdown. "Needs the lead" 2 asks for an `App` field instead.
5. **The gate floor of a withdrawal or an application disable** is the revision its commit publishes, when D passes it (`Reservation::next_rev()`).
   - Otherwise the floor is the directory revision current when the worker first handles the scope. The revision that dropped the key was published before that, so the floor errs towards `enforcing`. After a restart it is the new epoch's revision.
   - Views read only a recorded floor and never lock the directory state. Without a floor they answer `enforcing`.
   - Reason: `Reservation` holds the directory's state mutex. A view reading the current revision under `Core` would deadlock against a handler holding a reservation and waiting for `Core`, or against itself inside a withdrawal's `respond`.
6. **A suspension proof is keyed by (owner, generation, suspension number).** A later suspension starts at `stopping`. A stale `Suspension` item also forgets the owner's older proofs.
7. **A `removed` member still counts as a current `Suspension` cause**, because removal keeps the suspension number and still needs stops. The full pass does not queue removed members. E's 30 s reconcile stops any container whose lease is not current.
8. **Window closing.** For a scope's cause, the worker closes the windows of non-current leases whose deadline passed less than a day ago (a window's `until` is at most a day ahead). It does this once per cause and retries only if the signer did not answer.
   - Mutation M6 showed this matters. Without it, a signer restart after the resume reopens the revoked lease's window, because the bridge reopens every window it remembers.
9. **A `Lease` cause stops the container only for `revoked` and `expired` leases.** An `ended` lease has reported its result or exited; its window is still closed.
10. **The withdrawn-key destroy uses the signer's `AdminClient`** on the bridge's socket, because the bridge's destroy is private. It takes the writer lock only if it is free (owner, then writer, then `Core`). It treats a key missing from the signer's list as destroyed, which closes the crash gap between the signer's destroy and the store record.
11. **`/readyz` reports `runner.node_matches`** and degrades on `false` (plan §2.3, "the runner's node DID check… report it in readiness").
12. **The fresh suspend answer is `enforcing` on a node with work**, because no runner list exists yet for the new suspension number. The `--wait` client then polls the conjunction.
13. **`verify-restore`'s installation block is separate from the existing key block.** The Step 3b-1 tests read `installations 2` from the key block, and 3b-1 fixture keys have no installation rows.
14. **The worker retries every 5 s while work is unproven.** Each retry repeats the stop and the list, because the runner coming back, the 30 s margin or a passed `not_after` can each change the answer.
15. **The proxy's part fails closed until E's tracker exists.** The contract's fallback counts from the later of the start and the last lease answer sent. Wave 0's tracker cannot tell when that was, so `proxy_enforcement` answers `enforcing`. A fallback counted from the start alone would turn fail-open as soon as E's routes answer.

---

## Expectations

Every mutation below was **run**: applied to a file this part owns, the named test run and seen to fail, then reverted and checked by SHA-256 against a saved copy.

| ID | Tests (`tests/step3b2/enforce.rs` unless marked `lib`) | Mutation that fails them |
|---|---|---|
| E3b.25, risk 4 ("a container of an earlier generation is stopped") | `e3b_25_suspension_stops_every_generation_of_the_owners_containers_and_no_other` | **M3**: replacing `stop_owner` with stops by lease of the member's current-generation containers. Fails at "timed out waiting for both of A's containers stopped" |
| E3b.22 ("runner down stays `stopping`") | `e3b_22_an_unreachable_runner_keeps_work_stopping` (asserted 33 s after the start, then the runner comes back and the work is proven) | **M2**: judging a failed list as an empty one. Fails at "an unreachable runner is never evidence" (`work: stopped` while down) |
| E3b.22, risk 4 ("stale work after resume does nothing") | `e3b_22_enforcement_work_for_a_resumed_suspension_does_nothing` | **M1**: dropping the cause check in `suspension()`. Fails at "no stop or list for a resumed member" (three `StopOwner`/`List` calls) |
| E3b.26 ("a delayed enable does not undo a suspension") | `e3b_26_a_delayed_enable_does_not_undo_a_later_suspension` (the relay drops the resume's enable and the next suspension's disable; the late enable is then delivered; `keys` reads `disabling` until the key sync re-disables at a higher revision; the same late enable is then refused `stale_revision`) | **M4**: `keys_part` ignoring the revision (`c.rev >= key_rev`). Fails at "a confirmation below the key's revision is not a disable". Run again after the final `keys_part` change; it still fails |
| E3b.26 ("resume does not re-enable a withdrawn key"; also the application reason) | `e3b_26_resume_does_not_re_enable_a_withdrawn_or_application_disabled_key` | The guarantee is in the store (`resume_member_keys` removes `suspension` only), wave 0's file. The mutation "`resume_member_keys` clears every reason" would fail this test at "the withdrawn key stays disabled". **Not run**, because it is in a file this part may not edit |
| E3b.23 (`stopped` only 30 s after the start; a timed-out create), and `enforced` as the conjunction | `e3b_23_work_is_stopped_only_by_a_list_that_began_30_s_after_the_start`; `lib` `work::parts::tests::enforced_is_the_conjunction_of_the_three_parts`; `lib` `work::parts::tests::e3b_23_an_empty_list_within_30_s_of_the_start_proves_nothing`, `…_a_create_that_timed_out_holds_until_its_not_after_and_a_later_list`, `…_a_create_the_list_shows_is_resolved_but_must_still_be_stopped`, `…_a_running_container_of_any_generation_keeps_stopping`, `…_a_create_of_another_installation_still_holds_an_installation_scope` | **M8**: `judge_list` returning `!running` without rule 3. Fails the integration test at "stopped 850 ms after the start" and three of the unit tests |
| Stop timeout of at least 30 s (task 1) | `e3b_23_stops_and_lists_wait_at_least_30_s_for_the_runner` (every runner answer delayed 12 s) | **M7**: `STOP_TIMEOUT` = 10 s. Lists time out, the test times out waiting for `stopped` |
| E3b.22 (windows of revoked leases closed) | `e3b_22_a_revoked_leases_window_is_closed_and_not_reopened_after_resume` | **M6**: skipping `close_owner_windows`. Fails at "the revoked lease's window was not reopened" (1 window after a signer restart) |
| Withdrawal (destroy after a confirmed disable, no window) | `e3b_22_a_withdrawn_installations_key_is_destroyed_once_its_disable_is_confirmed` (the full pass after a restart finds the withdrawn installation) | Not run. Returning `Done` from `destroy_withdrawn_key` without destroying would fail it at "the withdrawn key destroyed" |
| E3b.22 (installation scope) | `lib` `work::parts::tests::e3b_22_an_installation_scope_ignores_the_owners_other_installations` | Not run. Ignoring `in_scope` fails it |
| E3b.35a (runner) | `e3b_35a_readyz_reports_the_runner_and_degrades_while_it_is_down` (boot, `node_matches`, cgroup version, `live_restore`; 503 `degraded` while down; no members without work); `lib` `readiness_work::tests::e3b_35a_an_unreachable_runner_or_another_nodes_runner_degrades` | Not run. Dropping `!self.reachable` from `degrades` fails both |
| Contract "Restore" (`verify-restore` prints installations; E3b.4a's printed half) | `e3b_4a_verify_restore_prints_every_installation_with_owner_state_and_reasons` (an `active` and a `withdrawn` installation, backup, restore; library records and CLI lines) | Not run. Leaving `installation_records` empty fails "both installations" |
| Work queue | `lib` `work::enforce::tests::jobs_wakes_are_not_enforcement_work`, `…_the_same_work_is_queued_once_whatever_its_progress`, `…_a_step_is_done_only_when_both_are`; `work::parts::tests::a_suspension_proof_belongs_to_one_suspension_and_a_resume_forgets_it`, `…_a_floor_is_recorded_once` | — |

---

## Check results

All runs used this part's own target directory, with `STRATUM_TEST_POD_SERVER` set to the pinned pod server.

| Check | Result |
|---|---|
| `cargo fmt -p stratum-controller -- --check` | clean |
| `cargo clippy -p stratum-controller --all-targets --locked -- -D warnings` | clean |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-controller --no-deps --locked` | clean |
| `cargo test -p stratum-controller --locked --no-fail-fast` | **288 passed, 0 failed, 2 ignored** in 7 suites: lib 82 (14 of them new to this part), acceptance 87, real_pod 2, step2 90 (1 ignored), step3b2 22 (11 of them this part's), doc-tests 5 (1 ignored). Every existing test passes unchanged. This is the run after the final changes |
| `tests/step3b2` `enforce::` alone | 11 passed, 0 failed (about 54 s; several tests wait out the real 30 s margin) |
| Mutations | 7 distinct mutations (M1–M4, M6, M7, M8) in 9 runs: M8 against the integration test and the unit tests, and M4 again after the final `keys_part` change. Each failed its named test; each was reverted and checked by SHA-256 |

---

## Not done

- **Blocking for wave 2: the proxy half of readiness and of the `authorisation` part** (E3b.35a proxy; condition 2 of "What `enforced` means"). Engineer E's lease view tracker (`proxyview.rs`) was unchanged from wave 0 throughout this work, and `step-3b2-wave1-work.md` did not exist. Every proxy read is isolated in two functions in `readiness_work.rs`, coded against wave 0's type, and both fail closed:
  - `proxy_status` answers `reachable: false, pod_auth_refused: null`. Until E's accessor lands, **every node with work reports `degraded`**. No healthcheck or `depends_on` in `deploy/compose.yml` or the e2e support gates on `/readyz`, so this cannot deadlock a start.
  - `proxy_enforcement` answers `enforcing`. Until E's accessor lands, a work node's suspension and withdrawal never reach `authorisation: enforced`, so **archive (and so remove with `require_archive`) is refused on nodes with work**. Nodes without work are unchanged.

  Both must be backed by E's tracker ("Needs the lead" 1). The parts already carry an `Option<Floor>` for the proxy's revision to join.
- **No test yet of "archive waits on `authorisation` only, not `keys` or `work`"** on a node with work. Its `authorisation` cannot be `enforced` until the proxy half exists. The code path is `parts::member_authorisation` in `archive`. The test belongs with the proxy half: archive succeeds with the runner down once the gate and the proxy have acknowledged.
- **The `Application` and `Installation` causes have no end-to-end test through a wake.** The routes that send them are engineer D's. The installation path is tested through the full pass after a restart, and its stop and scope logic through `judge_list`'s unit tests. The application path shares the installation code.
- **The `Lease` cause is untested here.** Engineer E's launch and expiry paths send it.

## Needs the lead

1. **Blocking for wave 2: engineer E's proxy accessor.** Please have E provide these on `ProxyView`, or equivalent:
   - `rev() -> u64`, the lease view's current revision;
   - `enforcement(floor_rev, now: Duration) -> Enforcement`: the current proxy holds a revision at or after `floor_rev` in this epoch, or 310 s have passed since the later of the start and the last lease answer sent, with the brief's restart rule;
   - `reachable(now) -> bool`;
   - `pod_auth_refused() -> Option<u64>`.

   I then add `proxy: u64` to `parts::Floor` and back `readiness_work::{proxy_status, proxy_enforcement}` with them. No other file of mine changes.
2. **An `App` field for the enforcement state.** `parts::state(app)` uses a process-wide map keyed by the proxy view's epoch, because `server.rs` is wave 0's. A field `enforce: work::parts::EnforceState` on `AppInner` would replace the map; only `parts::state` and `parts::forget` change.
3. **`src/lib.rs`: add `RestoredInstallation` to the `pub use restore::{…}` list**, so library users can name the type of `VerifyRestoreReport::installation_records`.
4. **Signer bridge and store, for the withdrawn-key destroy.**
   - A `pub(crate)` per-key destroy on `SignerBridge` would let the worker go through the bridge's checks and boot tracking instead of its own `AdminClient`.
   - A per-key destroy-pending setter in the store would make the destroy intent-first.

   The worker covers the crash gap meanwhile (Decision 10).
5. **Engineer D:**
   - pass `work::parts::views::installation_parts` to `convert::installation_view`;
   - use `views::withdrawal_authorisation` for `WithdrawResponse.authorisation`;
   - wake `Installation` after a withdrawal and `Application` after a disable.

   Once D calls them, remove the inner `allow(dead_code)` in `parts::views`.
6. **Engineer E:** wake `Lease { lease, owner }` after a lease is revoked, expired or ended, so its window is closed and its container stopped.
7. **Lock order between existing handlers and D's plan.** The existing `suspend`, `resume` and `remove` take `Core` and then the directory reservation. The wiring report has D's tenant routes take the reservation and then `Core`. Two handlers taking the two locks in opposite orders can deadlock. My views take no directory state lock, so they add nothing to this. The existing order is not mine to change.
8. **Existing behaviour, not changed here.** The suspend, resume and remove handlers call `signer.sync_owner_keys` while holding `Core`, so signer I/O runs under the store lock. That is Step 3b-1 code, left as it was.
