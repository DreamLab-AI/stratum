# Step 3b-3, wave 0, part 0b: the store

Date: 2026-12-05
Scope: plan §3.4 in `stratum-store`, with the store tests §7 names for 0b under E3b.28, E3b.29 and E3b.30.
Schema: unchanged (migration v4 as released).

Summary: §3.4 is built and tested. Four signatures differ from the plan's, each for a stated reason (see "Plan questions"); the controller engineer should read "What other crates see" before writing against the plan's text. The shared tree's controller does not compile at the moment, for one error that is not from this part (see "Check outputs").

---

## 1. What other crates see

Everything below is exported from `stratum_store`.

### 1.1 New types (`src/slot.rs`)

```rust
#[non_exhaustive] pub enum SlotState { Free, Reserved, Assigned, WipePending, Quarantined }
    // ALL: [Self; 5]; as_str() gives the schema's names; Display

#[non_exhaustive] pub enum QuarantineCause {
    MarkerUnrecorded, MarkerOnFreeSlot, MarkerMismatch, MarkerMissing, MarkerUnreadable, MarkerOtherNode,
    SlotMissing, NotMounted, NotExt4, WrongOwner, SizeChanged, NotEmpty, DaemonViewDiffers }
    // ALL: [Self; 13]; as_str() is the snake_case name; Display

pub struct MarkerIdentity { pub owner: DidNostr, pub generation: u64 }          // Copy
pub struct Quarantine { pub cause: QuarantineCause, pub marker: Option<MarkerIdentity> }  // Copy

pub struct WorkspaceSlot { /* private */ }
    // slot() -> &str, state() -> SlotState, owner() -> Option<DidNostr>, generation() -> Option<u64>,
    // total_bytes() -> Option<u64>, usable_bytes() -> Option<u64>, wipe_begun_at() -> Option<UnixTime>,
    // quarantine() -> Option<Quarantine>, updated_at() -> UnixTime

pub struct SlotSeen<'a> { pub slot: &'a str, pub marker: Option<MarkerIdentity>, pub any_marker: bool,
                          pub total_bytes: u64, pub usable_bytes: Option<u64> }

#[non_exhaustive] pub enum OwnerRecord { Clear, Keep }                           // replaces `keep_owner: bool`
pub struct QuarantineSlot<'a> { pub slot: &'a str, pub from: SlotState, pub owner: Option<(DidNostr, u64)>,
                                pub quarantine: Quarantine, pub owner_record: OwnerRecord }

#[non_exhaustive] pub enum WipeFrom { WipePending { owner: DidNostr }, Quarantined }
#[non_exhaustive] pub enum WipeStart { Started(WorkspaceSlot), Replayed(StoredResponse) }
#[non_exhaustive] pub enum WorkspaceEvidence { Absent, Present }

#[non_exhaustive] pub enum SlotError {
    NotBound, NotAdministrator, InvalidSlot, UnknownSlot, InvalidTransition { from: SlotState },
    OwnerMismatch, OperationConflict(OperationConflictError), Database(DatabaseError) }
```

### 1.2 New `Store` methods

| Method | Behaviour as built |
|---|---|
| `workspace_slots(&self) -> Result<Vec<WorkspaceSlot>, DatabaseError>` | Every row, by slot name |
| `workspace_slot(&self, slot: &str) -> Result<Option<WorkspaceSlot>, DatabaseError>` | One row |
| `workspace_slot_of(&self, owner: DidNostr, generation: u64) -> Result<Option<WorkspaceSlot>, DatabaseError>` | The row whose owner columns hold the pair, in any state. A quarantined slot whose owner was cleared is not found here |
| `workspace_slots_naming(&self, owner: DidNostr) -> Result<Vec<WorkspaceSlot>, DatabaseError>` | Rows naming the key in the owner column or in a quarantine's marker, any generation, **most recently changed first** |
| `record_slot_seen(&mut self, seen: &SlotSeen<'_>, now: UnixTime) -> Result<Option<WorkspaceSlot>, SlotError>` | Inserts a slot the store lacks: `free` with the total and usable sizes seen, or `quarantined` (`MarkerUnrecorded`, the marker's identity, owner NULL) when `any_marker` is true **or** `marker` is `Some`. `Ok(None)` when the row exists. `InvalidSlot` unless the name is `slot` plus one to three digits |
| `reserve_slot(&mut self, owner: DidNostr, generation: u64, slots: &[&str], now: UnixTime) -> Result<Option<WorkspaceSlot>, SlotError>` | Owner must be `active`, `provisioned` or `suspended` in `generation` with an `active` installation of that generation whose mode is not `none` (else `OwnerMismatch`); any row already holding the pair is `InvalidTransition { from: its state }`; `Ok(None)` when no candidate is free. Actor `system` |
| `assign_slot(&mut self, slot: &str, owner: DidNostr, generation: u64, total_bytes: u64, usable_bytes: u64, now: UnixTime) -> Result<WorkspaceSlot, SlotError>` | `reserved (owner, generation)` → `assigned` with the sizes. Already `assigned` to the same pair returns the row and writes nothing. Other pair: `OwnerMismatch`. Other state: `InvalidTransition` |
| `quarantine_slot(&mut self, request: &QuarantineSlot<'_>, actor: Actor, now: UnixTime) -> Result<WorkspaceSlot, SlotError>` | Guard: the row's state equals `from` and its owner pair equals `owner` (both as the caller read them). `OwnerRecord::Keep` only from `assigned`. Accepted from every state **including `quarantined`** (replaces the reason; used when a wipe is refused for its marker). Sizes and `wipe_begun_at` are left as they are |
| `begin_wipe(&mut self, mutation: &Mutation, slot: &str, from: WipeFrom) -> Result<WipeStart, SlotError>` | Replay check first (bound to `workspace.wipe.done` and the slot): a finished operation gives `WipeStart::Replayed(stored response)`. Then the signer must be the bound administrator; the slot `wipe_pending` for that owner, or `quarantined`. Sets `wipe_begun_at` if NULL. Stores nothing under the operation ID |
| `finish_wipe<F: FnOnce(&WorkspaceSlot) -> StoredResponse>(&mut self, mutation: &Mutation, slot: &str, entries_removed: u64, respond: F) -> Result<Outcome<WorkspaceSlot>, SlotError>` | Same binding. `wipe_pending` or `quarantined` with a wipe begun → `free`; owner, generation, both sizes, `wipe_begun_at` and the reason cleared; response stored |
| `reinstate_slot<F: FnOnce(&WorkspaceSlot) -> StoredResponse>(&mut self, mutation: &Mutation, slot: &str, seen: MarkerIdentity, total_bytes: u64, respond: F) -> Result<Outcome<WorkspaceSlot>, SlotError>` | Bound to `workspace.reinstated` and the slot. `quarantined`, no wipe begun; the kept owner pair, or when none was kept the quarantine's marker, equals `seen`; the member holds `seen.generation` in a state for which `MemberState::holds_slot()` is true; no other row holds the pair. → `assigned` to `seen` with `total_bytes`; `usable_bytes` stays as the row had it |
| `fail_job_workspace_unavailable(&mut self, job: &str, now: UnixTime) -> Result<Job, JobError>` | `pending` with no current lease → `failed`, outcome `ResultKind::WorkspaceUnavailable` |

The operation ID of `begin_wipe`, `finish_wipe` and `reinstate_slot` is bound to the slot (`workspace-slot:<slot>`): the same operation ID on another slot is `SlotError::OperationConflict`. Pass the **same request** (operation ID and body digest) to `begin_wipe` and `finish_wipe`.

### 1.3 Changed signatures and types

| Item | Change |
|---|---|
| `Store::consent_installation(&mut self, mutation, id, consent, slots: &[&str], combine, respond)` | New fifth argument, the candidate slot names. Ignored for mode `none`. For any other mode: the owner's `reserved` or `assigned` row of this generation is reused, else the first `free` row by name that is in `slots` is reserved; else `InstallationError::WorkspaceUnavailable` and nothing is committed. A `quarantined` or `wipe_pending` row for the pair also gives `WorkspaceUnavailable` |
| `Consented` | Gains `pub slot: Option<WorkspaceSlot>` |
| `NewInvitation`, `Admission` | Each gains `pub workspace: WorkspaceEvidence` |
| `InstallationError` | Gains `WorkspaceUnavailable` |
| `InvitationError`, `RedeemError` | Each gains `WorkspacePresent` |
| `ResultKind` | Gains `WorkspaceUnavailable` (`"workspace_unavailable"`); `ALL` is `[Self; 8]`; `is_reported()` is false; `job_state()` is `Failed` |
| `ExpiryCause` | Gains `WorkspaceRefused` (`cause = workspace_refused`): `claimed` lease only, attempt not counted, job `failed` at once with `WorkspaceUnavailable`, never requeued |
| `Store::finish_purge` | Signature unchanged. On the first call and on every repeat, each `reserved` or `assigned` row of `(did, generation)` becomes `wipe_pending` |
| `action` | Eight names: `WORKSPACE_RECORDED`, `WORKSPACE_RESERVED`, `WORKSPACE_ASSIGNED`, `WORKSPACE_WIPE_PENDING`, `WORKSPACE_WIPE_BEGUN`, `WORKSPACE_WIPE_DONE`, `WORKSPACE_QUARANTINED`, `WORKSPACE_REINSTATED`. All reserved: `append_audit` refuses them from a caller |

### 1.4 Re-admission rule as built

`issue_invitation`: checked after `pod_data`, only when the invitation would admit a new generation (the subject is `removed` or `cancelled`, or the store holds no such member). `redeem`: checked after `pod_data` and before capacity, for every redemption that reaches that point. Refused when the evidence is not `Absent`, or when a row names the key in the owner column or in `json_extract(quarantine_reason, '$.marker.owner')`, in `reserved`, `assigned`, `wipe_pending` or `quarantined`, or with `wipe_begun_at` set, whatever generation it names. A refusal writes nothing and leaves the invitation `issued`.

### 1.5 Audit records

Every `workspace.*` record has `target` (the slot) and `outcome`; `owner` and `generation` when the row held a pair; `from` for a transition. Detail keys used, and no others: `cause`, `entries_removed`, `event_id`, `from`, `generation`, `installation`, `marker_generation`, `marker_owner`, `operation_id`, `outcome`, `owner`, `owner_kept`, `target`, `total_bytes`, `usable_bytes`. No value is free text.

| Record | Actor | Operation ID |
|---|---|---|
| `workspace.recorded`, `workspace.assigned` | `system` | — |
| `workspace.reserved` | the member (consent) or `system` (`reserve_slot`) | the consent's, with `installation` |
| `workspace.quarantined` | the `actor` argument (`system` from `record_slot_seen`) | — |
| `workspace.wipe_pending` | the purge's actor | — |
| `workspace.wipe.begun`, `workspace.wipe.done`, `workspace.reinstated` | the administrator | yes |

### 1.6 Mechanical caller edits (for the controller engineer)

One line each; nothing else in these files was changed. Behaviour is as before: an empty candidate list and `WorkspaceEvidence::Absent`.

| File and line | Edit |
|---|---|
| `crates/stratum-controller/src/api/installations.rs:782` | `&[],` added as the `slots` argument of `consent_installation` |
| `crates/stratum-controller/src/api/members.rs:253` | `workspace: stratum_store::WorkspaceEvidence::Absent,` in `NewInvitation` |
| `crates/stratum-controller/src/api/tenant.rs:203` | `workspace: stratum_store::WorkspaceEvidence::Absent,` in `Admission` |
| `crates/stratum-controller/tests/step3b2/wiring.rs:398` | `&[],` in `consent_installation` |
| `crates/stratum-controller/tests/step3b2/enforce.rs:264` | `&[],` in `consent_installation` |
| `crates/stratum-controller/tests/step3b2/work.rs:254` | `&[],` in `consent_installation` |
| `crates/stratum-store/tests/acceptance/catalogue.rs:114, 638, 696, 705, 713, 745` | `&[],` in `consent_installation` |
| `crates/stratum-store/tests/acceptance/app_keys.rs:34, 56`; `membership.rs:48, 64, 151`; `lifecycle.rs:80, 95, 1500` | the `workspace` field in `NewInvitation` or `Admission` |

No other crate constructs these types or calls `consent_installation`.

---

## 2. Expectations and their tests

All in `crates/stratum-store/tests/acceptance/slots.rs` unless noted. Every refusal named below is asserted against a dump of every row of `application`, `installation`, `grant_record`, `app_key`, `job`, `lease`, `member`, `request`, `audit` and `workspace_slot` taken before and after.

### E3b.28

| Test (§7 name) | Shows |
|---|---|
| `e3b_28_two_owners_consenting_at_once_never_share_a_slot` | 24 rounds, two handles, a barrier. With two free slots each owner gets its own; with one, exactly one consent commits and the other is `WorkspaceUnavailable` with its installation still `pending_consent` and no row. One `workspace.reserved` per winner |
| `e3b_28_consent_with_no_free_slot_is_workspace_unavailable_and_commits_nothing` | No slot rows; no candidate; a candidate the store lacks; the only candidate taken; the owner's own slot `quarantined` or `wipe_pending`. Each commits nothing. Then the same consent with a free candidate commits, and a resend replays without reserving again |
| `e3b_28_consent_reuses_the_owners_slot_in_the_same_generation` | A second and third workspace installation reuse the `reserved`, then `assigned`, slot unchanged; a mode `none` installation gets none; one reservation record in all |
| `e3b_28_assign_needs_that_owners_reservation` | Unknown slot, free slot, other owner, other generation refused; the assign stores the sizes; a repeat returns the row and writes nothing |
| `e3b_28_suspension_and_removal_keep_the_slot_assigned` | The row is identical after suspend, resume, remove and a purge that has only begun; another owner's consent for it is refused |
| `e3b_28_quarantine_keeps_the_owner_only_for_a_filesystem_fault_of_an_assigned_slot` | `Keep` refused from `free` and `reserved`; the guard on state and owner pair; `Keep` from `assigned` keeps the pair and blocks a replacement; `Clear` clears it, keeps the marker's identity (found by `workspace_slots_naming` for a key the store does not hold) and lets the owner be reserved another slot |
| `e3b_28_every_slot_transition_is_audited_and_a_failed_guard_writes_nothing` | E3b.30, below |

Added, not named in §7, for the methods §3.4 adds:

| Test | Shows |
|---|---|
| `e3b_28_a_slot_first_seen_is_recorded_once_free_or_quarantined_with_its_marker` | `record_slot_seen`: free; quarantined with a named marker; quarantined with a marker that names no one; no second record; malformed names refused |
| `e3b_28_the_reconcile_reserves_only_for_an_owner_with_an_active_workspace_installation` | `reserve_slot`: every guard; `Ok(None)` with no free candidate; a suspended owner is still reserved for |
| `e3b_28_reinstate_needs_the_matching_marker_and_a_membership_in_that_generation` | `reinstate_slot`: administrator only; every guard by kept pair and by recorded marker; the replay; the operation ID bound to the slot; refused once a wipe has begun |
| `e3b_28_a_pending_job_without_a_slot_is_failed_workspace_unavailable` | `fail_job_workspace_unavailable`: once, no lease, `job.failed` with `reason = workspace_unavailable`; a job cannot report the outcome (`InvalidResult`) |
| `e3b_28_a_lease_refused_for_its_workspace_expires_uncounted_and_fails_the_job` | `ExpiryCause::WorkspaceRefused`: lease `expired`, `counted = false`, job `failed` with attempts left; refused for a `started` or `expired` lease |

### E3b.29

| Test (§7 name) | Shows |
|---|---|
| `e3b_29_wipe_is_refused_unless_wipe_pending_or_quarantined_with_the_option` | `begin_wipe` refused for free, reserved and assigned slots under both sources, for a `wipe_pending` slot with the quarantine option or another owner, for a quarantined slot without the option, and for a non-administrator; `finish_wipe` refused in every state when no wipe began. Then both accepted sources |
| `e3b_29_purge_moves_the_slot_to_wipe_pending` | An assigned and a reserved slot each move at their own owner's purge; a member's slot is untouched; a wrong generation moves nothing; a repeat of a finished purge moves a slot found assigned and writes no second `purge.done` |
| `e3b_29_readmission_is_workspace_present_at_issue_and_redemption` | At issue: assigned, reserved, `wipe_pending`, an unfinished wipe, a quarantine's marker with the owner column cleared, a quarantined slot that kept its owner (which purge does not move), and evidence `Present`. At redemption: each of those states, a marker of a generation the store never held, and evidence `Present`; the invitation stays `issued`. A key the store does not hold is refused both ways. Admitted once wiped. An invitation for a key that holds a membership is not refused |
| `e3b_29_a_finished_wipe_frees_the_slot_and_answers_a_replay` | One `workspace.wipe.begun` for a wipe begun three times; a half-wiped slot is neither reserved nor assigned; the finish clears the row; resends of the finished operation return the stored response from `begin_wipe` and `finish_wipe` and do not touch the slot's next owner; a quarantine during a wipe keeps `wipe_begun_at` |

### E3b.30 (slot transitions)

`e3b_28_every_slot_transition_is_audited_and_a_failed_guard_writes_nothing` runs every transition once and checks all twelve records for action, actor, target, generation and operation ID, that no detail key is outside the list in §1.5 and no value holds a `/` or white space, that seven failed guards add no record, and that `verify_audit` passes.

Unit tests in `src/slot.rs` (4): the reason's exact JSON and its round trip; a reason this module did not write does not decode (wrong version, unknown cause, bad owner, an extra field); causes and states round-trip by name; the slot-name grammar.

---

## 3. Check outputs

Run in the shared checkout with the target directory the brief names.

| Command | Result |
|---|---|
| `cargo fmt -p stratum-store -- --check` | exit 0, no output |
| `cargo clippy -p stratum-store --all-targets --locked -- -D warnings` | `Finished`, no warning |
| `cargo test -p stratum-store --locked --no-fail-fast` | unit 15 passed; acceptance **173 passed** (16 new in `slots`); `tests/permissions.rs` prints two result lines of 1 passed each; doc-tests 6 passed; 0 failed, 0 ignored |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-store --no-deps --locked` | `Generated`, no warning |
| `cargo check -p stratum-e2e --all-targets --locked` | compiles |
| `cargo check -p stratum-controller --all-targets --locked` | **fails with one error, not from this part**: `error[E0063]: missing field workspace_min_usable_bytes in initializer of CreateInstallationResponse`, at `crates/stratum-controller/src/api/installations.rs:687`. Part 0a added the field to the node-core type; the initialiser is in a file whose only permitted edit for this part is the consent call, so it was left alone |

To check the caller edits past that error, the tree was copied to a scratch directory outside the repository, `workspace_min_usable_bytes: None` was added there at that one initialiser, and in the copy: `cargo check -p stratum-controller --all-targets --locked` compiled; `cargo check -p stratum-e2e --all-targets --locked` compiled; `cargo test -p stratum-controller --locked --no-fail-fast` gave unit 100 passed, `acceptance` 87, `real_pod` 2, `step2` 90 (1 ignored), `step3b2` 54, `step3b3` 0, doc-tests 5 (1 ignored), 0 failed. The copy has been deleted. It was the tree as it stood at that moment, with the other engineers' edits in flight.

Not run: the workspace-wide clippy of the wave 0 exit criterion (it needs the controller to compile), and `stratum-e2e`'s tests.

---

## 4. Plan questions

Each is a place where the plan's text could not be built as written, or left a choice. The reading taken is stated; none changes the schema.

| # | Plan | As built | Why |
|---|---|---|---|
| 1 | `quarantine_slot(&mut self, slot, from, owner, quarantine, keep_owner: bool, actor, now)` | `quarantine_slot(&mut self, request: &QuarantineSlot<'_>, actor, now)`, with `owner_record: OwnerRecord` in place of the `bool` | The repository's `clippy.toml` sets `max-fn-params-bools = 0`, and eight parameters exceed `too_many_arguments`; both fail under `-D warnings`. The fields are the plan's |
| 2 | `begin_wipe(…) -> Result<Outcome<WorkspaceSlot>, SlotError>` | `-> Result<WipeStart, SlotError>` | `Outcome::Fresh` carries the response that was stored, and `begin_wipe` stores none and takes no `respond`. `WipeStart::Started(slot)` and `WipeStart::Replayed(response)` say what happened |
| 3 | `SlotError { UnknownSlot, InvalidTransition, OwnerMismatch, NoFreeSlot, OperationConflict, Database }` | `NoFreeSlot` left out; `NotBound`, `NotAdministrator` and `InvalidSlot` added | No method returns `NoFreeSlot` (`reserve_slot` answers `Ok(None)`, consent answers `InstallationError::WorkspaceUnavailable`). The administrator check is made in the store for `begin_wipe`, `finish_wipe` and `reinstate_slot`, as it is for every other administrator mutation; a wipe destroys data. The slot name is the only text a slot contributes to the audit, so `record_slot_seen` holds it to the host script's grammar |
| 4 | `quarantine_slot`: "Guard on state and owner pair" | Also accepted from `quarantined` | §3.6.5 has the controller quarantine a slot whose wipe the runner refused for its marker, and that slot may already be quarantined. The reason is replaced; `wipe_begun_at` is kept, so the slot stays recorded half-wiped |
| 5 | `record_slot_seen`: "`free` with `usable_bytes`" | A free row stores `total_bytes` as well | It is in `SlotSeen` and `stratum workspace list` shows it. `finish_wipe` clears both, as the plan says, so a slot freed by a wipe shows no sizes until it is assigned again |
| 6 | `reserve_slot`: "no row for `(owner, generation)`" | A row holding the pair is an error (`InvalidTransition` with its state), not a reuse | The plan lists it as a guard. The reconcile reads the row first, so it meets this only in a race |
| 7 | `reinstate_slot`: "the member holds a membership in that generation" | The member row has that generation and a state for which `holds_slot()` is true (`reserved`, `provisioned`, `active`, `suspended`) | A `removed` or `cancelled` key's slot must go to a wipe, not back to `assigned`, or re-admission would be blocked by a slot no purge will move |
| 8 | `reinstate_slot`: "→ `assigned` with `total_bytes`" | `usable_bytes` stays as the row had it, which can be NULL | No usable size is passed. It is NULL only for a slot that was freed by a wipe, reserved, and quarantined before it was ever assigned. `WorkspaceView.usable_bytes` is optional, so the view holds; if the controller wants it always set, the method needs one more argument |
| 9 | `fail_job_workspace_unavailable`: "`pending`, no current lease" | The update also requires that no lease of the job is `claimed` or `started`; `fail_job_above_ceiling` now shares the same code and so the same clause | A `pending` job never holds a current lease, so behaviour is unchanged; the clause states the plan's guard |
| 10 | Quarantine and re-admission by marker | A quarantine reason that is not this module's JSON makes the row unreadable (`DatabaseError`, corrupt), and makes `issue_invitation` and `redeem` fail rather than admit | Fails closed. Only `slot.rs` writes the column |

---

## 5. Needed from others

- **Part 0a or the lead:** `crates/stratum-controller/src/api/installations.rs:687` needs `workspace_min_usable_bytes` in its `CreateInstallationResponse` initialiser before the controller compiles. `None` keeps today's behaviour until the controller engineer builds §3.6.3.
- **Nothing is held inside the store for want of a node-core type.** `JobOutcome::WorkspaceUnavailable` is already in the tree, and the controller's by-name conversion from `ResultKind` passed its tests in the copy (`result_kinds_map_to_outcomes_both_ways`).
- **Controller engineer (wave 1):** the four signature differences in §4 rows 1 to 3; the three one-line placeholders in §1.6 are where the candidate list and the evidence go.

---

## 6. Unfinished

Nothing in §3.4 is left unbuilt, and there is no stub or placeholder in the store.

Two things were not possible here and are stated so nobody assumes them: the model-roles note asks for an advisor review of the full diff before a task is declared done, and no advisor was reachable from this session, so the diff has had no second reading; and the report could not be sent with the team's message tool, which was not available in this session, so it is delivered as this file and the session's final reply.
