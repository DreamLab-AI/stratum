# Step 3b-3, wave 1, engineer B: the controller

Date: 2026-12-05. Baseline: wave 0 as committed (`7edb798`).
Scope: plan §3.6 in `stratum-controller`, with the tests §7 assigns to B under E3b.28 and E3b.29.

Summary. §3.6 is built and tested against `ScriptedRunner`. The crate formats, lints, tests and documents clean; the earlier suites (Steps 1, 2, 3a, 3b-1, 3b-2) still pass. Five things differ from the plan's text, each listed under "Plan questions" with its reason; the one that matters most is that the slot reconcile runs on its own thread and is joined at shutdown, instead of being awaited inside the container reconcile. Nothing outside `crates/stratum-controller` was edited.

---

## 1. What other crates see

### 1.1 Routes on the loopback API (administrator only)

Every route verifies the signature and the bound administrator; a member's signature is 403 `forbidden`. None exists on the tenant socket (404). Every `POST` binds its operation ID to the slot through the store.

| Route | Body | 200 answer |
|---|---|---|
| `GET /api/v1/workspace/slots` | — | `SlotListResponse` |
| `POST /api/v1/members/{pk}/wipe-workspace` | `WipeWorkspaceRequest` | `WipeWorkspaceResponse` |
| `POST /api/v1/workspace/slots/{slot}/wipe` | `WipeWorkspaceRequest` with `quarantined: true` | `WipeWorkspaceResponse` |
| `POST /api/v1/workspace/slots/{slot}/reinstate` | `ReinstateSlotRequest` | `ReinstateSlotResponse` |

**List.** One entry per store row, by slot name. `runner` is `null` until the runner has been read since this start. For a slot the runner does not list, `runner` is `{"marker": null, "wiping": false, "problem": "not_listed"}`; `not_listed` is the controller's own word, not a `SlotProblem`. `quarantine.marker.owner` and `runner.marker.owner` are 64 hex digits; the row's `owner` is `did:nostr:` text. The route reads memory and the store; it never calls the runner.

**Wipe by member.**

| Request | Row found | Answer |
|---|---|---|
| no `quarantined`, no `slot` | the member's `wipe_pending` slot | wipes it |
| no `quarantined`, `slot` given | the member's `wipe_pending` slot is another | 409 `conflict` |
| no `quarantined` | the member has no `wipe_pending` slot | a finished operation sent again gets its stored answer; otherwise 409 `conflict` |
| no `quarantined`, `slot` given | that slot is `quarantined` | 409 `conflict` (the option is needed) |
| `quarantined: true`, no `slot` | — | 400 `bad_request` |
| `quarantined: true`, `slot` given | `quarantined`, and its kept owner or its quarantine's marker names `pk` | wipes it |
| `quarantined: true`, `slot` given | `quarantined`, naming someone else or no one | 409 `conflict` |
| `slot` not `^slot[0-9]{1,3}$` | — | 400 `bad_request` |

**Wipe by slot.** `quarantined` must be `true` (400 otherwise); `slot` in the body, if given, must equal the path's (400). An unknown slot is 404; a slot that is not `quarantined` is 409 `conflict`.

**What the runner's answer to a wipe becomes** (both wipe routes):

| Runner | Store | Administrator |
|---|---|---|
| 200 | `→ free`; answer stored | 200 `{"slot","entries_removed"}` |
| 409 `workspace_in_use` | unchanged (`wipe_begun_at` stays set) | 409 `workspace_in_use` |
| 409 `workspace_mismatch` | quarantined, owner cleared, cause from the refusal's `field`, the runner's current marker in the reason | 409 `workspace_mismatch` |
| 409 `workspace_wipe_incomplete` | unchanged | 409 `workspace_wipe_incomplete`, `error.errors` = `[{"path","reason"}, …]` |
| `wipe_running`, `wipe_failed`, `conflict`, `not_found`, any 5xx, no answer | unchanged | 503 `runner_unavailable` |
| (node has no runner) | unchanged, nothing begun | 503 `runner_unavailable` |

A wipe of a slot whose wipe is already running in this process is 409 `conflict`. If the server begins to stop while the runner works, nothing more is recorded and the answer is 503; the same request after the next start finishes it.

**Reinstate.** 200 `{"slot","state":"assigned","owner","generation"}`. 409 `workspace_mismatch` when: the quarantine names no owner; the runner does not list the slot, reports a problem or a wipe begun, or shows another marker; the member no longer holds that generation or holds another slot in it. 409 `conflict` when the slot is not `quarantined`, or a wipe has begun on it. 503 `runner_unavailable` when the runner does not answer. A finished operation sent again gets its stored answer.

### 1.2 Tenant routes (changed behaviour)

| Route | Change |
|---|---|
| `POST /api/v1/installations` | A workspace other than `none` is 409 `workspace_unavailable` when the node has no runner or the store holds no slot row; otherwise accepted, and nothing is reserved. The answer carries `workspace_min_usable_bytes` (the running `limits.workspace_bytes_per_tenant`) when the installation asks for a workspace, and omits the member otherwise |
| `POST /api/v1/installations/{id}/consent` | For a workspace installation: 503 `runner_unavailable` with **nothing committed** when the runner has not been read since start; 409 `workspace_unavailable` with nothing committed when no slot is free or the owner's slot is `quarantined` or `wipe_pending`. After the commit: 200 with `workspace: {"slot","usable_bytes"}` once assigned; 503 `runner_unavailable` with the consent **recorded** while the slot is still `reserved`; 200 with `workspace: null` when every candidate failed its check. The stored answer is always `{"state":"active","workspace":null}`; the slot is added from the row on every send, so a resend after assignment shows the slot |
| `POST /api/v1/invitations`, `POST /api/v1/admission/redeem` | 409 `workspace_present` while a slot row or a marker names the key; 503 `runner_unavailable`, nothing stored, when the store holds slot rows and the runner has not been read since start |
| `GET /api/v1/members/{pk}` | `workspace` is the member's row in its current generation, in any state (`reserved` included), else the most recently changed non-free row naming the key, else `null` |
| `GET /api/v1/installations/{id}/jobs` | A job may show `state: failed`, `outcome: workspace_unavailable` |

A client cannot tell the two 503s at consent apart by the code alone; as plan §3.7 says, it reads `GET /api/v1/installations/{id}`: `pending_consent` means nothing was committed, `active` means the consent is recorded.

### 1.3 What the runner sees from the controller

- `POST /v1/slots/{slot}/reserve` with `{owner, generation, min_usable_bytes}`, the minimum being the running `limits.workspace_bytes_per_tenant`, on a client with `RESERVE_TIMEOUT`. Sent from consent's finishing step and from the slot reconcile, always under the owner's lock and the slot lock.
- `POST /v1/slots/{slot}/wipe` on a client with `WIPE_TIMEOUT`, with no controller lock held: `{expect: {owner, generation}, quarantined: false}` for a slot that waits for a wipe, `{expect: null, quarantined: true}` for a quarantined slot.
- `POST /v1/containers` carries `workspace: {slot, mode}` only for the job owner's own `assigned` row, with the mode of the job's installation; otherwise `workspace: null`.
- `GET /v1/info` after every reserve and wipe answer, and before every quarantine the reconcile makes.

### 1.4 Inside the crate

```rust
// work/runner.rs
pub(crate) async fn check_node(app: &App, runner: &RunnerHandle) -> Result<Info, NodeCheck>;  // was Result<(), _>; updates App::slots

// work/slots.rs
pub(crate) fn reconcile(app: &App, runner: &RunnerHandle, info: &Info);   // not async: see Plan questions, 1
pub(crate) async fn settle(app: &App);                                    // waits for the running slot pass
pub(crate) enum Finished { Assigned(WorkspaceSlot), Pending, NoSlot }
pub(crate) fn finish_reservation(app: &App, client: &RunnerClient, owner: DidNostr, generation: u64) -> Finished;
pub(crate) enum Act { Keep, Finish, Assign { total_bytes, usable_bytes }, Quarantine { cause, marker, owner_record } }
pub(crate) fn plan(state: SlotState, holder: Option<(DidNostr, u64)>, seen: Option<&SlotInfo>) -> Act;
pub(crate) fn cause_of_problem(problem: SlotProblem) -> QuarantineCause;
pub(crate) fn cause_of_field(field: Option<&str>) -> QuarantineCause;
pub(crate) fn refresh(app: &App, client: &RunnerClient) -> Option<Info>;
impl App { pub(crate) fn is_wiping(&self, slot: &str) -> bool; }

// convert.rs
impl ToWire for store::SlotState { type Wire = WorkspaceSlotState; }
pub(crate) fn workspace_view(row: &store::WorkspaceSlot) -> Result<WorkspaceView, Unmapped>;
```

`runner_client.rs` is unchanged.

### 1.5 Timing, for the end-to-end tests

The slot pass starts after each **full** pass of the container reconcile that reached the runner: at start (retried every 2 s until the runner answers), at least every 30 s, and on any wake of the workers. Anything that calls `WorkHandles::wake` therefore starts one: a consent, a `run`, a suspension or resumption, a finished wipe, a reinstate. The controller tests suspend and resume a spare member for this.

---

## 2. Expectations and their tests

Integration tests are in `crates/stratum-controller/tests/step3b3/`: a real `stratumd` with pods and work, the in-process signer, `ScriptedRunner` and the manual clock. Applications, installations, consents, runs, wipes and reinstates go through the routes; the store is read, and written only to record a purge as `stratumd purge` does.

### E3b.28 (`slots.rs`, 18 tests)

| Test | Shows |
|---|---|
| `e3b_28_consent_reserves_and_assigns_a_slot` | The create answer's `workspace_min_usable_bytes`, absent without a workspace; a create reserves nothing; consent answers the slot and size; row `assigned` with the runner's sizes; the marker written; one reserve carrying the minimum; a resend asks the runner nothing; the owner's second installation reuses the slot; another owner gets another slot; the member view; two `workspace.reserved` and two `workspace.assigned` |
| `e3b_28_consent_answers_runner_unavailable_until_the_slot_is_assigned` | Runner unreachable: 503, installation `active`, row `reserved`, member view `reserved`; a job stays `pending` with no lease; the resend finishes; reserved once, consented once |
| `e3b_28_a_crash_between_reservation_and_marker_is_finished_by_the_reconcile` | A `reserved` row whose marker exists is recorded `assigned` with the marker's sizes while the runner answers no reserve at all; a `reserved` row without a marker waits, and is finished at the runner once it answers |
| `e3b_28_a_failed_emptiness_check_quarantines_and_reserves_the_next_slot` | A refused slot is quarantined with its owner cleared and the runner's marker in the reason, and the next slot is given in the same request; with every slot `not_empty` the consent stands with `workspace: null` and cause `not_empty`; after the administrator wipes a slot, the reconcile assigns it to the installation that had none |
| `e3b_28_a_job_gets_only_its_owners_assigned_slot_in_its_installations_mode` | Three creates: A's slot read-write for A, B's slot read-only for B, no mount for an installation without a workspace; all three leases start |
| `e3b_28_a_job_without_an_assigned_slot_fails_workspace_unavailable` | Two jobs fail `workspace_unavailable` with no lease, no attempt and no create; the member's job list shows the outcome |
| `e3b_28_an_unmounted_slot_is_quarantined_and_mounted_into_nobody` | Quarantined with the owner kept, cause `not_mounted`; the member view; the job fails and no create is sent; the owner is not given a second slot; a further consent is 409 |
| `e3b_28_a_create_refused_for_its_workspace_quarantines_the_slot_and_fails_the_job_uncounted` | The runner refuses the create `workspace_mismatch`: one create, lease `expired`, job `failed` `workspace_unavailable` with no attempt counted, slot quarantined with the owner cleared and the marker in the reason |
| `e3b_28_a_free_slot_with_a_marker_is_quarantined` | Restore case 1: `marker_on_free_slot`, no owner, the marker's identity kept, the marker untouched; a slot first seen with a marker is `marker_unrecorded`; a consent is 409 |
| `e3b_28_an_assigned_slot_whose_marker_names_another_owner_is_quarantined` | Restore case 2: owner cleared, `marker_mismatch`, the other owner named; a marker gone is `marker_missing`; a slot the runner no longer lists keeps its owner, `slot_missing` |
| `e3b_28_reinstate_returns_a_matching_slot_to_assigned` | Refused for an assigned slot; 409 `workspace_mismatch` while unmounted; 403 for a member; refusals write nothing; then 200, the resend, one `workspace.reinstated`, and the owner's job mounts the slot again; a slot quarantined with no owner is reinstated to the owner its marker names |
| `e3b_28_reinstate_refuses_a_marker_of_a_generation_the_member_does_not_hold` | 409 `workspace_mismatch`; the slot stays quarantined |
| `e3b_28_no_free_slot_at_consent_is_409` | 409, installation still `pending_consent`, no audit record, no reserve call; a slot below the minimum is neither reserved nor quarantined |
| `e3b_28_a_reserved_slot_the_runner_finds_too_small_is_quarantined_not_assigned` | Plan question 4 |
| `e3b_28_a_create_refused_conflict_is_retried_and_never_quarantines`, `e3b_28_a_reservation_that_keeps_failing_is_retried_and_logged_as_an_error_from_the_third`, `e3b_28_a_reservation_refused_for_a_changed_filesystem_quarantines_as_size_changed` | §7, points 4, 5 and 6 |
| `e3b_28_consent_before_the_runner_is_read_is_503_and_commits_nothing` | After a restart with the runner down: 503, no audit record, slot still `free`; once the runner answers the same installation is consented |

Unit tests (`src/work/slots.rs`, `src/work/launch.rs`, 8 new):

| Test | Shows |
|---|---|
| `e3b_28_a_free_row_is_quarantined_only_for_a_marker_and_keeps_every_other_reading`, `e3b_28_a_reserved_row_is_finished_assigned_kept_or_quarantined_by_what_the_runner_shows`, `e3b_28_an_assigned_row_keeps_its_owner_only_when_its_own_marker_is_there`, `e3b_28_rows_that_wait_for_a_wipe_or_are_quarantined_are_never_touched` | Every cell of the §3.6.2 matrix, with each kind of "other marker" (another owner, another generation, a wipe begun with and without a marker, unreadable, another node) |
| `e3b_28_a_refusals_field_names_the_quarantine_cause` | The `field` of a `workspace_mismatch` to its cause |
| `e3b_28_a_refused_slot_keeps_its_owner_only_for_a_filesystem_fault_under_its_own_marker` | The launch's keep-or-clear decision: kept only for a filesystem problem with the runner showing this owner's marker and no wipe; cleared in nine other cases, including a runner that does not answer again |
| `e3b_28_a_refused_workspace_never_counts_the_attempt` | `refusal_counts`: `workspace_mismatch`, `create_expired` and `conflict` do not count; `image_absent`, `bad_request` and `container_identity_conflict` do |
| `e3b_28_reservations_that_come_to_nothing_are_counted_per_slot_until_one_is_decided` | The per-slot count behind the error log of §7, item 5 |

Also changed: `e3b_23_an_unreachable_runner_or_a_daemon_failure_leaves_the_outcome_unknown` gains the `Blocked` refusal; `every_store_state_converts_by_name_and_both_sides_have_the_same_variants` gains the slot states.

### E3b.29 (`api.rs`, 8 tests)

| Test | Shows |
|---|---|
| `e3b_29_wipe_route_refuses_unless_wipe_pending` | An assigned slot is not wiped, by name or without; malformed names and unknown members are 400; the runner is never asked and nothing is recorded. After a purge: 403 for a member, 409 through another member's route, then the wipe with `expect` naming the purged owner and generation; the slot `free` and naming nobody; the resend (without its slot) gets the same answer and wipes nothing; one `workspace.wipe.begun`, one `workspace.wipe.done`; the member view clear |
| `e3b_29_a_quarantined_slot_needs_the_option` | Refused by member without the option, by slot without it (400), with the option and no slot (400), for a member the slot does not name, for a free slot, for an unknown slot (404); none reaches the runner or the audit. Then both routes wipe with `{expect: null, quarantined: true}` |
| `e3b_29_in_use_is_409_and_changes_nothing` | `workspace_in_use`, `workspace_wipe_incomplete` with the entry in `error.errors`, and a running wipe (503) each leave state and owner as they were with `wipe_begun_at` set; the list shows the unfinished wipe; begun once; the slot is given to nobody meanwhile; the same request then finishes it |
| `e3b_29_a_wrong_marker_quarantines_the_slot` | 409 `workspace_mismatch`; quarantined, owner cleared, the runner's marker in the reason, `wipe_begun_at` kept; the member's route no longer reaches it and the slot route frees it |
| `e3b_29_invitation_is_workspace_present_while_a_marker_names_the_key` | A key named only by the runner's marker is refused at issue; a key named only by a store row is refused at issue; a redemption of an invitation issued earlier is refused and the key is not admitted; refusals write nothing; once the marker moves on or the slot is wiped, the invitation and the same redemption go through |
| `e3b_29_no_runner_read_with_slot_rows_refuses_invitations_503` | After a restart with the runner down: issue and redemption are 503, nothing stored, the list says `runner: null`; once the runner answers both go through |
| `e3b_29_the_slot_route_takes_its_slot_from_the_path` | The slot route wipes a quarantined slot naming a key the store never held; the body's `slot` absent, `null` and equal to the path's are each 200; another slot is 400 |
| `e3b_29_the_slot_list_joins_each_row_with_the_runners_last_report` | The whole list body for a cleared and a kept quarantine; `not_listed`; 403 for a member; 404 on the tenant socket |

### E3b.6 route inventory (`tests/step3b2/api.rs`)

`e3b_6_the_workspace_slot_routes_are_the_administrators_on_the_loopback_api_alone` (new): the four routes are 404 on the tenant socket whoever signs, and 403 `forbidden` on the loopback API for a member, with no audit record.

---

## 3. Check outputs

Run on the final tree with the target directory and pod server the brief names.

| Command | Result |
|---|---|
| `cargo fmt -p stratum-controller -- --check` | exit 0, no output |
| `cargo clippy -p stratum-controller --all-targets --locked -- -D warnings` | `Finished`, no warning |
| `cargo test -p stratum-controller --locked --no-fail-fast` | unit **108 passed**; `acceptance` 87; `real_pod` 2; `step2` 90 passed, 1 ignored (the nested-mount test this container cannot run, as before); `step3b2` **55** (54 before, plus the route inventory); `step3b3` **26**; doc-tests 5 passed, 1 ignored. 0 failed. This is the run made last, after the changes of §7 |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-controller --no-deps --locked` | `Generated`, no warning |
| `cargo test -p stratum-controller --test step3b3`, repeated | Eight runs in a row of the final 26 tests: 26 passed each time. Earlier repeats found two flaky tests, both corrected (§7) |

Before any of this work the same suite gave unit 100, `acceptance` 87, `real_pod` 2, `step2` 90, `step3b2` 54, `step3b3` 0.

Not run: any other crate's checks, and `stratum-e2e`. Other engineers were editing the runner, the fake engine, the client and the e2e support while this was built.

---

## 4. Plan questions

Each is the reading taken, with the reason.

1. **The slot reconcile is not awaited inside the container reconcile (§3.6.2).** The plan has `async fn reconcile`, awaited on every full pass, taking the slot lock with `try_lock`. Awaited there, a pass that finishes a reservation holds the container reconcile, the exit poll and the second half of lease expiry for one runner `reserve`, up to 90 s, which is what the plan's own sentence says must not happen. As built: `reconcile` records the reading and starts the slot work on a blocking thread, and returns. One slot pass runs at a time; a call made while one runs only records the reading. The pass takes the locks by waiting, in the fixed order, since nothing waits on it. To keep that thread from writing to the store after the server reports its background tasks stopped, the reconcile worker now waits for the running pass before it returns (`slots::settle`). **This is more than "the call line" in `work/reconcile.rs`:** `run` became a two-line wrapper over the old loop (renamed `worker`) plus the wait. A stop can therefore wait for one runner call in flight; a pass looks at the shutdown flag between rows.
2. **Every change the reconcile makes follows a second reading of the runner (not in the plan).** The `info` a pass starts with is old by the time it acts: a consent may have reserved and assigned a slot in between, and the old reading would then show an assigned row with no marker and quarantine a healthy slot. So for any row the first reading wants changed, the pass takes the owner lock and the slot lock, reads the row again, asks the runner again and decides from that. Every marker this controller writes is written under the slot lock, so the second reading agrees with the row.
3. **Causes for "any other marker" (§3.6.2, last column).** The plan writes `marker_mismatch` for all of them. The store has `marker_unreadable` and `marker_other_node`, so those two problems are recorded under their own names; another owner, another generation and a wipe begun are `marker_mismatch`. On a free row all are `marker_on_free_slot`, as the plan says.
4. **A reserved slot the runner then finds too small.** The store has no way back from `reserved` to `free`. Left alone, the owner's reservation would hold for ever, the consent would answer 503 for ever and the owner's jobs would wait for ever. As built it is quarantined with its owner cleared, cause `size_changed`, and the next candidate is tried. This is reachable only when the controller's reading offered the slot and the runner then measured less (a stale reading, or the minimum raised between the two). It departs from §4.1 row 13 in the letter (that row is about `free` slots, which are still never quarantined). See "Needed from others", 1.
5. **Problems the store has no cause for.** `SlotProblem::FilesystemChanged` (§11 A4) is recorded as `size_changed`: both say the filesystem is not the one the marker recorded. `SlotProblem::Unreadable` under a matching marker is recorded as `slot_missing` with the owner kept. The runner's own word still shows in the list's `runner.problem`. See "Needed from others", 1.
6. **A reserved row whose marker matches but whose slot shows a problem.** The matrix has one cell: assign. It is assigned from the marker's sizes; the next pass then meets an assigned row with a problem and quarantines it with the owner kept. Two steps, no separate rule.
7. **The launch clears the owner when the runner cannot be read again.** §3.6.4 keeps the owner when the refusal names a filesystem problem "and the marker matched (the controller re-reads `info()` to decide)". If that second read fails, nothing shows whose data the slot holds, so the owner is cleared.
8. **A wipe's replay without its slot.** The store binds a wipe's operation ID to the slot. A member's wipe sent again without `slot`, after the slot was freed, no longer finds a slot by the member. The route then asks the store about each row in turn; it does this only when no row waits for that member's wipe, so nothing can start. A read-only lookup in the store would be cleaner ("Needed from others", 2).
9. **A wipe refused for its marker uses the cause the runner's `field` names**, not always `marker_mismatch` (§3.6.5): a wipe refused because the slot is not mounted is recorded `not_mounted`. The owner is cleared in every case, as the plan says, and the marker the runner reports stays in the reason, so re-admission stays refused.
10. **Wipe answers the plan's table does not list.** The runner's `wipe_failed` (500), `conflict` (it is busy with the slot) and `not_found` (the slot is not configured) are all 503 `runner_unavailable` with nothing changed, as "unreachable" is: the runner's own codes are not passed on, and the same request can be sent again.
11. **Unknown evidence on a node without a runner.** A node that holds slot rows (a restored store) and has no runner configured refuses every invitation with 503 until it has one. That follows §3.6.6 as written and fails closed; it is stated here because nothing but adding the runner clears it.
12. **`SlotView::evidence_for` runs for every invitation and redemption**, not only those that would admit a new generation, so the 503 of §3.6.6 also meets an invitation for a key that already holds a membership during the seconds before the first runner read.
13. **Readiness.** The plan names no readiness change for B and `readiness_work.rs` is not in B's files; nothing was changed there.

---

## 5. Needed from others

1. **Store (0b's files), not blocking:** a quarantine cause for a slot found too small at reservation, one for a changed filesystem identity, and one for a slot the runner cannot read; or a `reserved → free` release for the first. Until then the three are recorded as questions 4 and 5 say.
2. **Store, not blocking:** a read-only lookup of a slot operation's stored response by operation ID alone, so the member's wipe route need not ask row by row (question 8), and so a resend whose slot has since been quarantined again is answered from the store rather than refused.
3. **`ScriptedRunner` (0a's file), not blocking:** reserve and wipe behaviour is one setting for every slot. A test of "the first slot fails its emptiness check, the second passes" needs it per slot; the test here reaches the same control flow through a marker the controller's reading does not yet show, and tests the `not_empty` cause separately.
4. **C (client):** the consent's two 503s share the code `runner_unavailable`; §1.2 says how to tell them apart. `runner.problem` in the list can be `not_listed`.
5. **Wave 2 (e2e):** §1.5 for when a slot pass runs.
6. **The lead:** `work/reconcile.rs` holds more than a call line (question 1). The contract rows of §4.1 that questions 3, 4, 5 and 9 touch are 1 and 13.

---

## 6. Unfinished and untested

Nothing in §3.6 is left unbuilt, and there is no stub or placeholder.

Not tested, stated so nobody assumes it:

- The wait for the slot pass at shutdown (`slots::settle`), and a wipe answered 503 because the server began to stop. Both are short and read by eye only.
- The launch's "owner kept" quarantine through a real launch: a wake starts the slot pass as well as the scheduler, so which of the two quarantines an unmounted slot first is not fixed. The decision itself is unit-tested, and the reconcile's kept quarantine is tested end to end.
- The wipe routes on a node without a runner.
- Two wipes of one slot at the same time (the 409 `conflict` from `App::wiping`), and a reinstate racing a wipe.
- A real runner: everything here is against `ScriptedRunner`.

Not done:

- The advisor review the workspace notes ask for before a plan is locked and before a task is declared done was not held: no advisor tool was available in this session. The full diff has had no second reading.
- The report could not be sent with the team's message tool, which was not available in this session; it is delivered as this file and the session's final reply.
- Nothing was committed, staged or stashed; no branch or worktree was made; no `Cargo.toml` or `Cargo.lock` was touched.

---

## 7. Lead's six points

Each point, whether it needed a change, and the test that shows it. All tests are in `crates/stratum-controller`; "integration" means `tests/step3b3/`, against a real `stratumd` and `ScriptedRunner`.

| # | Point | Change | Test |
|---|---|---|---|
| 1 | A consent sent again with the same operation ID and bytes is answered 200 once the installation is `active`, including after the first attempt committed and answered 503 | None: it held | Integration, `slots::e3b_28_consent_answers_runner_unavailable_until_the_slot_is_assigned`: 503 with the consent committed; the same ID and bytes again while the runner is still down, 503; again once it answers, 200 with the slot; one `consent.recorded`, one `workspace.reserved`. `slots::e3b_28_consent_reserves_and_assigns_a_slot`: the same ID and bytes after assignment give the same 200 and no further reserve |
| 2 | A blocked wipe puts `{path, reason}` objects in `error.errors` | None: it held | Integration, `api::e3b_29_in_use_is_409_and_changes_nothing`: 409 `workspace_wipe_incomplete` with `error.errors` equal to `[{"path":"a/b","reason":"mount_point"}]` |
| 3 | The member wipe route accepts `"slot": null` | None: it held; the tests now send it | Integration, `api::e3b_29_wipe_route_refuses_unless_wipe_pending`: the member's wipe that succeeds, and its resend, carry `"slot": null, "quarantined": false` (the bytes the client signs for an unset slot). The slot route: `api::e3b_29_the_slot_route_takes_its_slot_from_the_path` (absent, `null`, the path's own slot: 200; another slot: 400) |
| 4 | A launch refused 409 `conflict` (a reserve of the slot is running) is retried and never quarantines | **Changed**: it never quarantined, but it counted the attempt, so three in a row would have failed the job. The lease now expires uncounted, as for `create_expired` | Integration, `slots::e3b_28_a_create_refused_conflict_is_retried_and_never_quarantines`: lease `expired`, job not failed, no attempt counted, no outcome, slot still `assigned`, no `workspace.quarantined`; once the runner accepts, the same job starts on a later lease with the same slot. Unit, `work::launch::tests::e3b_28_a_refused_workspace_never_counts_the_attempt` |
| 5 | A reservation refused 502 `daemon_error` is retried, and from the third consecutive failure for one slot an error is logged | Retry: none, it held. **The count and the error log are new** | Integration, `slots::e3b_28_a_reservation_that_keeps_failing_is_retried_and_logged_as_an_error_from_the_third`: four failures in a row leave the row `reserved` and the log holds the error line naming this test's own member; a reserve answered 502 `daemon_error` is 503 to the member, the row still `reserved`, nothing quarantined; the next resend is 200 with the slot. Unit, `work::slots::tests::e3b_28_reservations_that_come_to_nothing_are_counted_per_slot_until_one_is_decided`: the count is per slot, in a row only, and the third is where the error starts |
| 6 | A wipe or reserve refused for `size_changed` or `filesystem_changed` maps as the other mismatch causes | None: it held | Reserve, integration, `slots::e3b_28_a_reservation_refused_for_a_changed_filesystem_quarantines_as_size_changed`: for each of the two, the slot is quarantined with its owner cleared, cause `size_changed`, and the consent stands with `workspace: null`. Wipe, unit only, `work::slots::tests::e3b_28_a_refusals_field_names_the_quarantine_cause`: the wipe route takes its cause from the refusal's `field` through the same function |

What these do not show, and three things to know:

- **Point 5, the threshold.** The integration test shows the error line is present after four failures. It does not show it is absent after two: a slot pass woken by the consent also tries the reservation, so the count at any moment is not fixed. That the error starts at exactly the third is shown by the unit test only.
- **Point 5, where it counts.** The count is kept in the step that finishes a reservation, which consent and the reconcile share, so a consent's failed reserve counts too. Any reserve that neither finishes nor refuses the slot for what it holds counts: 502, the runner unreachable, 409 `conflict`, 404. It is cleared when the reservation is finished or the slot quarantined, and is kept in memory only, so a restart starts it again. The error line names the slot, the owner, the generation and the count. Nothing is quarantined on it; the runner report leaves "quarantine after N failures" open and so does this.
- **Point 6, the wipe half** has no integration test: the scripted runner's wipe mismatch always names `marker`.
- **Point 4 differs from the runner report's own note**, which calls a counted refusal "the wanted effect". The lead's instruction is followed. This controller cannot cause the case itself: a job is given a mount only for an `assigned` row, and an assigned row is never reserved again.
- **Two tests were flaky while this was built and were corrected.** The first form of the point 5 test asserted that the error line was absent after one failure; the log capture is shared by every test in the binary and another test's node can log the same line, so it failed once in seven runs. It now looks for the line by its own member and asserts presence only. `e3b_28_a_crash_between_reservation_and_marker_is_finished_by_the_reconcile` counted reserve calls for a slot and failed once in six runs, because a slot pass still running from the consents can send one more; it now shows the same thing without counting (the marked slot is assigned while the runner answers no reserve at all). Neither was a fault in the controller. After both corrections the `step3b3` suite passed eight runs in a row, then once more in the full run of §3.
- **The retry in the point 4 test takes about 31 s of real time**: a job's next attempt waits until its earlier lease is settled, which a list can prove only 30 s after the controller started. The `step3b3` suite now takes about 32 s for that reason.
