# Step 3b-3: review fixes in the controller and the store

Date: 2026-12-05. Scope: `crates/stratum-controller/**` and `crates/stratum-store/**` only.
Inputs: the correctness review (`docs/expectations/step-3b3-code-review-correctness.md`, F1 to F7) and two older findings the lead confirmed (signer calls under `Core`; results from a hostile job).

Summary. All seven review findings and both older findings are fixed, each with a test named for it. Both crates format, lint, test and document clean. No route, request or response shape, error code or audit event name changed; no `Cargo.toml`, `Cargo.lock` or schema change. Three things are left open and four behaviours changed in ways the end-to-end engineers should know (§1). One statement in the brief does not match the code: `remove` does still call the signer while holding `Core` (§6, item 1).

---

## 1. What other crates see

### 1.1 Behaviour on the wire (shapes unchanged)

| Where | Before | Now |
|---|---|---|
| `quarantine.marker` in `GET /api/v1/workspace/slots`, and the store's `Quarantine::marker` | Always what the runner's marker named; `null` when the runner showed none | What the runner's marker names; **when the runner shows no marker it can read and the slot was its owner's, the owner and generation the row held**. So `marker_missing`, `marker_unreadable`, `marker_other_node`, a wipe begun with no marker, and a wipe refused with no readable marker now carry an identity. Still `null` for a free slot and for a reserve the runner refused (`not_empty`, `size_changed`, `daemon_view_differs`, too small) |
| An owner whose slot is quarantined with its owner cleared | Was reserved a replacement slot by the next slot pass, or at consent | **No slot is reserved for an owner while a quarantined slot (kept owner or reason) or a marker the runner shows names that owner's exact generation.** A consent in that state is 409 `workspace_unavailable` with nothing committed; a consent already recorded answers 200 `workspace: null`; jobs fail `workspace_unavailable`. The administrator reinstates or wipes the naming slot; after a wipe, reserve on demand gives a slot as before |
| A create refused `workspace_mismatch` when the runner cannot be read again (no answer, another node's answer, or the slot not listed) | Slot quarantined at once, owner cleared, `marker: null` | **Slot left `assigned`.** The job still fails `workspace_unavailable` uncounted and the lease expires `workspace_refused`. The next slot pass that reads the runner applies the matrix (own marker with a filesystem problem: quarantined with the owner kept) |
| `POST /api/v1/installations/{id}/consent`, resend of a recorded consent whose slot is `assigned` | 200 with the slot, from the row alone | 200 with the slot only when the runner's last reading since this start shows the slot sound under this owner's marker; otherwise 503 `runner_unavailable` ("consent recorded"), as for an unreachable runner. In practice: 503 for the first seconds after a start, until the runner has been read |
| Consent while another reserve of the same slot is in flight | Waited for it (up to 90 s), then answered | 503 `runner_unavailable` ("consent recorded") at once; the resend answers once the reserve is done |
| `POST /internal/v1/results` | Any `resource` text was stored and audited | 400 (the existing refusal for a result whose fields do not fit) unless `resource` is a pod path of at most 1024 bytes, naming a resource (not a container, not an ACL), in the lease owner's pod, inside a container the manifest grants with write access and the member consented to. Nothing is stored or audited for a refusal. **A relative path such as `reports/x.json` is now refused**; `stratum-report` already sends the full pod path |
| `workspace.quarantined` written when a wipe is refused for its marker | Actor the administrator, no operation | Also carries `operation_id` and `event_id` of the wipe request |
| `POST /api/v1/members/{pk}/resume` | One directory revision, published after the signer confirmed the keys | The revision that lists the member as resumed is published first, without its application keys; a further revision is published when the signer's confirmation is recorded and first lists the key. The answer still returns after the signer has been asked |
| Shutdown | Waited for a runner `reserve` in flight, up to 90 s per slot tried | Does not wait for a reserve; waits for at most one `info` read (10 s) |

### 1.2 `stratum-store` public API

| Item | Change |
|---|---|
| `Store::record_result(lease, result, body_sha256, now, writable: &[&str], respond)` | New fifth argument: the containers, relative to the pod root, the installation's manifest grants with write access (the store holds the manifest as opaque text). Decides from a read; opens a write transaction only for a result it will record, and decides again inside it |
| `MAX_RESULT_RESOURCE_BYTES` | New constant, 1024 |
| `Store::quarantine_slot_by(mutation, request, now)` | New. As `quarantine_slot`, for a quarantine an administrator's signed request led to: the signer must be the bound administrator; the record carries the operation ID and event ID. Stores nothing under the operation ID |
| `Store::consent_installation`, `Store::reserve_slot` | Also refuse (`WorkspaceUnavailable`; `InvalidTransition { from: Quarantined }`) while a quarantined slot's reason names exactly the owner and generation |
| `Quarantine::marker` | Meaning widened as in §1.1; the stored JSON is unchanged (version 1) |

No other crate calls these; `cargo check -p stratum-e2e --all-targets --locked` compiles.

### 1.3 Inside the controller

```rust
// work/slots.rs
pub(crate) fn finish_reservation(app: &App, runner: &RunnerHandle, owner: DidNostr, generation: u64) -> Finished;
    // the caller now holds NEITHER the owner's lock NOR the slot lock
pub(crate) fn named_in_quarantine(seen: Option<SlotMarker>, held: Option<(DidNostr, u64)>) -> Option<MarkerIdentity>;
pub(crate) fn named_elsewhere(store: &Store, view: &SlotView, owner: DidNostr, generation: u64) -> bool;
impl App { pub(crate) fn is_reserving(&self, slot: &str) -> bool; }
// keysync.rs
pub(crate) fn sync_owner_released(app: &App, owner: DidNostr, generation: u64);
// signer_client.rs
impl SignerBridge { pub(crate) fn settle_key(&self, key: &AppKey) -> Result<KeyConfirmation, SignerBridgeError>; }
```

---

## 2. Findings, changes and tests

"Failed before" means the test was run against the committed sources of both crates (a copy outside the repository, since deleted) and failed with the message quoted.

### Part 1: the review

| Finding | Change | Test | Failed before |
|---|---|---|---|
| **F1** a failed re-read after a refused create cleared the owner and the marker | `work/launch.rs`: a quarantine is decided only from a reading of the slot (`slot_reading`). No reading: nothing is quarantined, the row stays `assigned`, the lease still expires `workspace_refused` | Controller `review::e3b_28_f1_a_refused_create_with_the_runner_unreadable_leaves_the_slot_assigned`: create refused `not_mounted` while `info` answers for another node; row still `assigned`, no `workspace.quarantined`, no second slot; then the reconcile quarantines with the owner kept, and reinstate returns it. Unit `launch::tests::e3b_28_f1_a_failed_reread_after_a_refused_create_gives_nothing_to_quarantine_from` (timeout, interrupted, other node, not listed) | "left: (Quarantined, None, Some(MarkerMismatch))" |
| **F2** a replacement slot barred reinstate for ever | Store `reserve_for`: nothing reserved while a quarantined slot's reason names the pair. Controller `named_elsewhere`, used by reserve on demand, the fallback after a refused reserve, and consent: also covers a marker the runner shows. The pass applies quarantines and assignments before it finishes reservations | Controller `review::e3b_28_f2_no_replacement_is_reserved_while_a_marker_names_the_owner_and_reinstate_works` (the review's three-slot restore sequence, with a restart on the restored store). Unit `slots::tests::e3b_28_f2_a_pair_is_named_elsewhere_by_a_quarantine_reason_or_a_marker_the_runner_shows`. Store `slots::e3b_28_f2_no_slot_is_reserved_while_a_quarantine_names_the_owners_generation` | Controller: "slot3 was never reserved for B: left (Quarantined, None, Some(NotEmpty))". Store (guard disabled): "the reconcile reserves nothing: left Ok(Some(slot1 Reserved))" |
| **F3** an unreadable marker's quarantine named nobody; the key could be admitted again | Controller records the former holder in the reason (`named_in_quarantine`) in `plan` (reserved and assigned rows), the launch, and a refused wipe (`api/workspace.rs`, falling back to the identity the row already named). The store's re-admission check and `workspace_slots_naming` read it unchanged. Purge still moves only `reserved` and `assigned` rows; the quarantined slot goes on naming the key | Controller `review::e3b_29_f3_an_unreadable_marker_keeps_the_former_owner_and_the_key_is_not_readmitted` (invitation 409 `workspace_present` after remove and purge; 200 once wiped). Unit `slots::tests::e3b_29_f3_a_cleared_quarantine_names_the_former_holder_when_no_marker_can_be_read`. Store `slots::e3b_29_f3_a_key_named_only_by_a_cleared_quarantine_is_not_readmitted_after_its_purge` (issue and redemption) | "the reason names the owner and generation the row held: left None" |
| **F4** shutdown waited minutes; locks held over 90 s calls | `reserve` is made with neither lock held: the slot is put in a set of slots being reserved (the `wiping` pattern), the reconcile skips it, a second finish answers `Pending`, and the row is read again under the locks before the answer is applied. The wait for the answer ends when shutdown begins. Every `info` read under the locks uses the 10 s client. Shutdown is checked before every row, before the runner call in `act_on_row`, at the top of `finish_reservation`'s loop and before reserve on demand | Controller `review::e3b_28_f4_shutdown_returns_promptly_while_a_reserve_is_outstanding` and `review::e3b_28_f4_no_lock_is_held_while_a_reserve_is_outstanding`, against a runner that answers `info` and never answers a reserve | "shutdown waited 93.470601935s"; the second: the slot route never answered |
| **F5** audit records without the operation | `Store::quarantine_slot_by`; the wipe route uses it | Controller `review::e3b_30_f5_a_quarantine_from_a_refused_wipe_is_recorded_with_the_wipes_operation`. Store `slots::e3b_30_f5_an_administrators_quarantine_is_recorded_with_its_operation` (also: a non-administrator is refused and nothing written) | "the record carries the wipe's operation: left None, right Some(\"wipe-11\")" |
| **F6** a consent answered with a slot before the runner was read | `finish_reservation` answers `Assigned` for an already assigned row only when the last reading since start shows it sound under the owner's marker | Controller `review::e3b_28_f6_a_consent_resend_before_the_first_read_since_start_answers_no_slot`; also the 503 in the F2 test's window | "left: (200, \"\"), right: (503, \"runner_unavailable\")" |
| **F7** tests claiming more than they assert | New: restart on a restored store and reinstate in the F2 case (the F2 test); a job launched before the reconcile sees another owner's marker, `review::e3b_28_f7_a_job_launched_before_the_reconcile_sees_another_owners_marker_is_refused`. The doc comments of the three tests the review names now say what they show and name these | as listed | The F7 test passes before and after: the guard held, the test was missing. `ScriptedRunner`'s create does compare the marker, so the controller suite can show this |

### Part 2: older findings

| Finding | Change | Test | Failed before |
|---|---|---|---|
| **Signer calls under `Core`** (`suspend`, `resume`) | Each commits, publishes and releases `Core`, the directory lock and (resume) the owner's lock, then asks the signer through `keysync::sync_owner_released`, which takes `Core` only to read the keys and to record each confirmation. A confirmation is recorded only if the key's revision and wanted state are unchanged and nobody settled it meanwhile. Guarantees kept by the store's own reads: the directory lists a key only at a confirmation for its current revision, which a resumption raises; the suspension's `keys` part needs the confirmation at the key's revision | Controller `step2` `review_3b1::a_stalled_signer_during_suspend_and_resume_blocks_neither_readyz_nor_another_member`: with the signer call held 6 s, `/readyz`, another member's view, another member's suspend and resume, and the directory each answer in under 2 s; the key is not listed until confirmed and is listed after | "during a stalled suspend: /readyz waited 6.02532457s" |
| **Results from a hostile job** | Store `record_result`: the resource rule (§1.1) and the read-first decision. Controller `work/results.rs`: reads the write-granted containers from the manifest | Controller `step3b2` `work::e3b_18_a_result_naming_a_resource_the_lease_may_not_write_is_400_and_stores_nothing`. Store `jobs::e3b_18_a_result_whose_resource_is_outside_the_leases_write_grant_is_refused_and_stores_nothing` (14 refusals, the 1024-byte bound inclusive) and `jobs::e3b_18_a_repeated_or_stale_result_takes_no_write_lock` (answers while another connection holds the write lock) | Controller: "not a pod path: ResultAck { state: Succeeded }" |

Existing tests changed: the store and `step3b2` result helpers now report a full pod path; the store's reinstate test builds its "owner holds another slot" row directly, since the store no longer produces it; four unit expectations in `work/slots.rs` and one table in `work/launch.rs` follow F1 and F3; the signer relay gained a rule that holds a request.

---

## 3. Check outputs

Run on the final tree with the target directory and pod server the brief names.

| Command | Result |
|---|---|
| `cargo fmt -p stratum-store -- --check`, `cargo fmt -p stratum-controller -- --check` | exit 0, no output |
| `cargo clippy -p stratum-store -p stratum-controller --all-targets --locked -- -D warnings` | `Finished`, no warning |
| `cargo test -p stratum-store --locked --no-fail-fast` | unit 15; acceptance **178** (173 before); `permissions` 1 and 1; doc-tests 6. 0 failed |
| `cargo test -p stratum-controller --locked --no-fail-fast` | unit **111** (108 before); `acceptance` 87; `real_pod` 2; `step2` **91** passed, 1 ignored (90 before); `step3b2` **56** (55 before); `step3b3` **34** (26 before); doc-tests 5 passed, 1 ignored. 0 failed |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-store -p stratum-controller --no-deps --locked` | `Generated`, no warning |
| `cargo test -p stratum-controller --locked --test step3b3`, five times | 34 passed each time (31 to 37 s) |
| The stalled-signer test alone, three times | passed each time |
| `cargo check -p stratum-e2e --all-targets --locked` | compiles |

Not run: `stratum-e2e`'s tests, and any other crate's checks.

---

## 4. Plan questions

Each is the reading taken, with its reason.

1. **F3: the former holder goes in the reason's existing `marker` field, not a new `held` field.** The review allows either. Reusing it needs no reason version 2, shows the identity in the slot list (whose shape may not change), and lets reinstate, the member's wipe route, the re-admission check and `workspace_slots_naming` work as they are. The cost is that `marker` no longer always means "what the marker file said"; the cause says which (`marker_missing` with an identity is the former holder).
2. **F3: which quarantines record the former holder.** Every owner-clearing quarantine of a `reserved` or `assigned` row the reconcile makes, the launch's, and a refused wipe's, when the runner shows no readable marker. That includes `marker_missing`, which the review's sequence does not name but E3b.29 ("a slot of an earlier generation is quarantined") does. **Not** a reserve the runner refused: that slot never became the owner's, and recording the owner there would stop the plan's "quarantine and reserve the next slot" (§3.6.2).
3. **F2 with F3: an owner whose slot is quarantined `marker_missing` no longer gets a replacement by itself.** The reason names the owner, so no slot is reserved until the administrator wipes (or reinstates) it. This follows the lead's rule for F2 and the review's "the owner then stays without a slot until the administrator reinstates or wipes". It narrows contract change row 2 of plan §4.1 ("the reconcile also reserves a slot for an owner … with no slot"): that now holds once nothing names the owner. The lead may want the contract row to say so.
4. **F5: purge's `workspace.wipe_pending` record carries no operation ID, because none exists.** `stratumd purge` is the operator's offline command: `finish_purge` takes an actor and no signed request, and `purge.begun` and `purge.done` carry none either. The record names the operator as actor, the slot, owner and generation. Inventing an identifier would be worse than its absence. The store test asserts the actor and the absence.
5. **F4: `reserve` is called without the locks (the lead's first option), and it is sound** for the reasons in the `work/slots.rs` module documentation: nothing else moves a `reserved` row while the call is out; the slot is in the set of slots being reserved; the runner refuses a second reserve of a busy slot; the row is read again before the answer is applied. This departs from plan §3.6.5's sentence that consent's finishing step holds both locks over one reserve.
6. **F4: at shutdown the reserve is left to finish on its own thread** and its answer is dropped. If the runner then writes the marker, the store still says `reserved`, which is the crash case the reconcile already finishes at the next start (`reserved` with its own marker: assign).
7. **F6 is stricter than the review's fix.** The review asks for `Pending` when the view lists another marker. As built, an already assigned row is answered with its slot only when a reading shows the slot sound under the owner's marker, so no reading yet, a slot not listed, a wipe begun and a problem also answer 503. The lead's wording ("before the first reconcile pass … has read the runner … answers as the runner-unreachable case does") asks for the first of those.
8. **Part 2: two settlers can now ask the signer about one key** (the request, and the key reconcile that `/readyz` or the worker starts, which no longer waits behind `Core`). The first confirmation recorded stands; the second answer is not recorded when the key is already settled. The signer may then be one revision ahead of the store, which the existing "signer ahead" handling already covers.
9. **Results: the write check is split.** The store cannot read a manifest, so the controller passes the write-granted containers and the store requires each to be a `consented` grant of the lease's installation, and checks the path. A lease whose installation, application or manifest cannot be read has no writable container, so a result naming a resource is refused.
10. **Results: the resource rule is applied before the lease's state is looked at**, as the existing consistency check is, so a bad resource is 400 even for a lease that is no longer current.

---

## 5. Needed from others

1. **End-to-end engineers:** §1.1. In particular a job's result must name a full pod path inside a write-granted container; a consent's resend can be 503 for the first seconds after a start; an owner whose slot is quarantined with an identity gets no second slot.
2. **The lead:** the contract's "Workspace slot" text for what a quarantine's marker names (question 1) and contract change row 2 (question 3).
3. **`ScriptedRunner` (not mine), not blocking:** reserve behaviour is still one setting for every slot, and no call can be delayed by route. The F2 test therefore refuses every reserve `not_empty` rather than only slot1's, and the F4 tests use a small runner of their own.

---

## 6. Left open

1. **Closed in Part 3 (§3.2, item B).** As it stood after Part 2: **`remove` still asks the signer while holding `Core`.** The brief says `remove` already avoids this. It releases the directory lock and its first `Core` guard, but then takes the writer lock, takes `Core` again and calls `sync_owner_keys(&mut core.store, …)` under it (it destroys keys, which must happen under the writer lock). The same is true of `installations.rs`: a consent's key step (`confirmed`) and `POST /api/v1/installations/{id}/resume`. All three stall `/readyz` behind a slow signer exactly as suspend and resume did. They were outside the two functions the brief named and were left alone; `settle_key` and the record-if-unchanged step would serve them, with a destroy variant for `remove`.
2. **F5, purge:** question 4.
3. **F6's limit:** the answer is as fresh as the last `info` read. A marker changed since that read is not seen until the next one; the runner refuses the mount meanwhile.
4. **Evidence gaps.** Run against the old code: every controller test of F1 to F6 and both older findings, and the store's F2 test (with its guard disabled). **Not** run against the old code: the store's F5 and result tests (the old store does not have the method and the signature they call) and the unit tests. The store's F3 test uses only behaviour the store already had (the fix is in what the controller records), so it passes before and after: it pins the store half that the controller's fix relies on.
5. **Not tested:** a real runner (everything is against `ScriptedRunner` or the test's own stalling runner); two consents racing one reserve; `sync_owner_released` when a key changes during the signer call (the guard is read by eye and exercised only by the concurrent-settler case in the stalled-signer test).
6. **Not done:** the advisor review the workspace notes ask for before a plan is locked and before a task is declared done. No advisor tool was available in this session, so the diff has had no second reading. The team's message tool was not available either; this report and the session's final reply are the delivery.
7. Nothing was committed, staged or stashed; no branch or worktree was made; no `Cargo.toml`, `Cargo.lock` or schema file was touched. The copy of the tree used for the "failed before" runs was outside the repository and has been deleted.

---

## Part 3: requests bound to the node, and the remaining signer calls under `Core`

Second brief from the lead. Files changed beyond Parts 1 and 2: in `stratum-node-core`, `src/installations.rs` and `src/workspace.rs`; in `stratum-node-cli`, `src/application.rs`, `src/workspace.rs`, `tests/app.rs` and `tests/workspace.rs`; in the controller, `src/api/{catalogue,workspace,lifecycle,installations}.rs`, `src/keysync.rs`, `src/signer_client.rs` and the tests named below. The store is unchanged in this part.

### 3.1 What other crates see

1. **Wire shape change (asked for):** `ApproveApplicationRequest`, `ApplicationActionRequest`, `WipeWorkspaceRequest` and `ReinstateSlotRequest` each have a required first member `node` (`did:nostr:…`). A body without it is 400 (it no longer parses); a body naming another node is 403 `forbidden`, "request names another node", the refusal `suspend` and `remove` already give. The check comes after the signature, the administrator check and the stored response by event ID, and before the replay lookup by operation ID, any store read of the target and any runner call.
2. **Seven routes take these bodies,** not six: approve, withdraw, approve again and disable an application; the member's wipe; the slot's wipe; reinstate. All seven are checked and tested.
3. **The client reads `/readyz` first** in `application add`, `application withdraw|approve|disable`, `member wipe-workspace` and `workspace reinstate`, and addresses the body to the node it names, as `member suspend` does. One more unsigned `GET` per command, before the confirmation question.
4. **`/readyz` during a removal:** while a removal's key destroy is outstanding at the signer, `/readyz` now answers at once, and its answer is 503 `degraded` (a key waits to be destroyed and the writer lock is held, which readiness has always reported so beside a backup). Before, it waited for the signer and then answered 200.
5. **Inside the controller:** `SignerBridge::sync_owner_keys` and `DestroyKeys` are gone (no caller is left). `keysync::sync_owner_released` takes `PendingKeys`: `Defer`, or `Destroy` with the caller's writer-lock guard, the operation ID and the time. `SignerBridge::destroy_key` is the signer half of a destroy. `api::lifecycle::check_node` is shared by the catalogue and workspace routes.

### 3.2 Changes and tests

| Item | Change | Test | Before the fix |
|---|---|---|---|
| A. node in the four bodies | `node: DidNostr` first in each type; rustdoc examples and unit tests show it required and unknown members still refused | core doc tests of the four types; `the_wipe_request_denies_unknown_members_and_defaults_the_optional_ones`, `the_reinstate_request_denies_unknown_members_and_its_answer_round_trips` | n/a (type change) |
| A. the seven routes refuse another node | `admin_post` in `api/catalogue.rs` and `api/workspace.rs` reads the body's node and calls `check_node` | `step3b3::review::a_request_addressed_to_another_node_is_refused_and_stores_nothing`: two nodes with one administrator; each of the seven requests is signed for node A (A's URL, A's DID) and sent to node B under A's `Host`; B holds an image, an approved application, a slot waiting for a wipe and a matching quarantined slot. Each answer is 403 `forbidden`; B's audit length, application list, runner call count and both slot rows are unchanged. The same requests addressed to B are then accepted. `e3b_29_wipe_route_refuses_unless_wipe_pending` also covers a body with no node (400) | with `check_node` made to pass (a one-line change, reverted): the first replay is accepted, "approve an application replayed on the other node: {"application":…,"state":"approved"…}", 200 for 403 |
| A. the client sends it | `readyz` then `node: ready.node_did` in the four commands | `tests/app.rs`: `application_add_and_list_address_the_node_and_send_the_manifest_as_given`, `application_commands_move_an_application_between_states`, `application_add_maps_each_refusal_to_its_exit_code`; `tests/workspace.rs`: the three wipe and reinstate tests compare the exact bytes sent, node first | the old tests asserted the bodies without `node` |
| B. `remove` | commits, publishes, releases `Core`, wakes the enforcement worker, then destroys the member's keys holding the writer lock alone; `Core` is taken per key only to record the signer's answer, after reading the key again | `step2::review_3b1::a_stalled_signer_during_remove_blocks_neither_readyz_nor_another_member` | "during a stalled remove: /readyz waited 6.902338746s" |
| B. consent key step | `confirmed` reads the key, releases `Core` and the owner's lock, then settles the key; it reads the key again and answers 503 `signer_unavailable` while it is not settled, for the request and for every resend | `step3b2::api::a_stalled_signer_during_consent_blocks_neither_readyz_nor_another_member`; the existing 503 and resend tests still pass | "during a stalled consent: /readyz waited 5.945234899s" |
| B. installation `resume` | commits and publishes, releases `Core`, the directory lock and the owner's lock, then settles the key | `step3b2::api::a_stalled_signer_during_an_installations_resume_blocks_neither_readyz_nor_another_member` | "during a stalled resume: /readyz waited 5.92981705s" |

Each stalled-signer test holds one signer call for 6 s and requires, while it is held: the change already committed in the store, the key not listed in the directory (or, for `remove`, not yet recorded destroyed), `/readyz` answered within 2 s, and another member's request answered within 2 s (for the two tenant routes, another member's whole install and consent, which itself needs the signer).

**Why the guarantees hold.** A consent and an installation's resumption raise the key's revision when they enable it, and the directory lists a key only when the store holds the signer's confirmation `enabled` at the key's own revision. So the revision published with the commit cannot list the key; the revision that first does is announced, under `Core`, when the confirmation is recorded. A confirmation is recorded only if the key has not changed since it was read. A key is recorded destroyed only after the signer has answered, only if it still waits for destruction, and only while the caller holds the writer lock (the `Destroy` variant cannot be built without the guard).

### 3.3 Check outputs (Part 3)

Run on the final sources, with the test pod server set as in Parts 1 and 2.

| Check | `stratum-controller` | `stratum-store` | `stratum-node-core` | `stratum-node-cli` |
|---|---|---|---|---|
| `cargo fmt -p … -- --check` | exit 0 | exit 0 | exit 0 | exit 0 |
| `cargo clippy -p … --all-targets -- -D warnings` | exit 0 | exit 0 | exit 0 | exit 0 |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p … --no-deps` | exit 0 | exit 0 | exit 0 | exit 0 |
| `cargo test -p … --no-fail-fast` | exit 0 | exit 0 | exit 0 | exit 0 |

Test counts, all with 0 failed:

- **controller:** unit 111; acceptance 87; real_pod 2; step2 92 (1 ignored, as before); step3b2 58; step3b3 35; doc 5 (1 ignored, as before). New in this part: step2 +1, step3b2 +2, step3b3 +1.
- **store:** 201 across its targets (unchanged from Part 2).
- **node-core:** 319 across its targets, doc tests included.
- **node-cli:** unit 51; `tests/app.rs` 27 (was 25: one test became three); `tests/workspace.rs` 17; the other test files unchanged; doc 39.
- **step3b3 five times in a row:** 35 passed each time. The four stalled-signer tests three more times each: passed each time.
- `cargo check -p stratum-e2e --all-targets` compiles. Its tests were not run.

**One failure on the way, caused by this part and fixed.** The first full run failed `step3b3::slots::e3b_28_a_failed_emptiness_check_quarantines_and_reserves_the_next_slot`, six times out of six when run alone: the consent answered `workspace: null` where the test expects the next slot. With the owner's lock released before the signer was asked, the slot reconcile (woken by the consent) had a signer call's length in which to take the owner's reservation over; it finished it, but the consent's own slot step then found nothing to finish. The consent now runs its slot step straight after releasing the locks and asks the signer afterwards, which is the order of events it had before; an unconfirmed key's 503 still takes precedence over the slot step's answer. The narrow window between releasing the owner's lock and the slot step's own locking is as Part 2 left it.

### 3.4 Files I do not own that build these requests

1. **`crates/stratum-node-cli/tests/support/mod.rs`, `fn applications` (the fake node):** it answers 400 "unexpected body members" to any application body that has a `node` member, and to an approval whose body has not exactly two members. With the client now sending `node`, every application command against that handler fails. I did not edit the file. The three application tests in `tests/app.rs` force each route's answer instead (`FakeNode::force`) and read the recorded bodies, so they do not go through the handler. The handler needs two lines changed (require `node`; three members for an approval), after which `application_bodies` and `refuse_approval` are usable again; nothing else uses them today.
2. **No other file.** The end-to-end crate reaches all seven routes through the client (`application add`, `application disable`, `member wipe-workspace`, `workspace reinstate`), so it picks the change up from the client; I did not run its tests. `crates/stratum-gate/tests/gate/tenant.rs` only checks that `/api/v1/applications` is not a tenant route. I found no script, example or document outside `docs/evidence` that writes these bodies by hand.
3. `crates/stratum-node-cli/README.md` describes the four commands without their bodies and needed no change (it is being edited by someone else).

### 3.5 Questions and what is left open

1. **Published crates:** adding a required field to four public structs is a breaking change to `stratum-node-core` (struct literals and old bodies stop working). No `Cargo.toml` was touched, so the version is as it was; the lead decides the bump.
2. **A consent's slot step now comes before its signer step** (§3.3, the failure on the way). A consent whose key the signer does not confirm has therefore already finished its slot at the runner when it answers 503 `signer_unavailable`; the resend answers from the slot row.
2a. **The owner's lock is released too,** in the consent key step and the installation's resumption, as it was for the member's resumption in Part 2. A withdrawal by the same member can therefore land while the signer is asked. The confirmation is then not recorded (the key changed), the consent answers 503, and its resend answers the stored 200 without waiting for a key that is no longer wanted enabled.
3. **`remove` wakes the enforcement worker before the key destroy,** not after, so stopping the member's containers does not wait for the signer.
4. **`remove` holds the writer lock across the destroy,** up to the signer timeout per key, as the key sync worker does. A backup or an archive that starts in that window waits for it. That is the cost of destroying keys only under the writer lock without `Core`.
5. **Not tested:** a key changed in the store during the signer call of a consent or an installation's resumption (the guard is the one Part 2 added); a removal whose `try_lock` of the writer lock fails (unchanged path: the key sync worker destroys the keys).
6. **Not run:** the end-to-end tests. **Not done:** an advisor review of this diff (no advisor tool in this session).
7. Nothing was committed, staged or stashed. `crates/stratum-node-cli/src/app.rs`, the gate, the proxy, the runner and the fake Docker crates were not touched.

