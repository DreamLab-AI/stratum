# Step 3b-3 code review: correctness (commits `7edb798`, `8e8f415`)

Independent, read-only review of `git diff 99714cf..8e8f415`, limited to the
workspace slot state machine (store), the controller's slot reconcile,
consent, scheduler, launch, wipe and reinstate routes, the client's consent
resend and exit codes, and the runner-wire additions. Against: plan §2,
§3.4, §3.6, §3.7, §4.1, §11; wave reports 0 (store) and 1 (controller,
client); contract "Workspace slot", E3b.28, E3b.29, E3b.30.

Nothing was built or run for this review. Every finding comes from reading
the code paths named. A finding labelled CONFIRMED survived a pass that
assumed it was wrong. PLAUSIBLE means the path could not be traced to the
end.

**Headline.** I found no sequence in which a slot holding one owner's data
is mounted into another owner's container, or marked `free` while it holds
data. Three independent guards stop that:

- the `free`-only reservation in an immediate transaction;
- candidates taken only from slots the runner shows unmarked and sound;
- the runner's own marker check on reserve and on create
  (`stratum-runner/src/slots/ops.rs` `workspace_for`, `reserve`).

The real defects are of another kind:

- **Recovery:** an owner's data can end up in a quarantine that names
  nobody, or that can never be reinstated, so the only exit is a wipe.
- **E3b.29:** re-admission can slip past a quarantined slot that the key's
  earlier generation still holds.
- **Smaller issues:** shutdown time, lock hold time and audit details.

---

## Findings

### F1. High: a runner blip right after a refused create clears the owner, so the only exit is wiping the member's data (CONFIRMED)

**Where.** `crates/stratum-controller/src/work/launch.rs:353-386`
(`refused_quarantine`, the `_` arm at :373) and `:388`
(`quarantine_refused`).

**Sequence.**

1. Slot `slot1` is `assigned` to (o, g) with marker (o, g). Host root
   briefly unmounts it, or the mount is late after a reboot.
2. A job of o is claimed and its create is refused 409
   `workspace_mismatch`, field `not_mounted`.
3. In `quarantine_refused`, `runner.info()` fails (timeout, or the runner
   is restarting), so `seen` is `None`.
4. `refused_quarantine` reaches the `_` arm and quarantines with cause
   `MarkerMismatch`, `marker: None` and `OwnerRecord::Clear`. The row now
   names nobody.
5. In the same or the next slot pass, `reserve_on_demand`
   (`work/slots.rs:783`) finds no row for (o, g) and gives o a fresh slot.
6. Root remounts slot1, and the runner shows marker (o, g) with no
   problem.
   - The reinstate route answers 409: "the slot's quarantine names no
     owner; it can only be wiped" (`api/workspace.rs:612-619`).
   - Even with a marker in the reason, reinstate would be refused because
     (o, g) now holds another slot (F2).

**Result.** One failed `info` call turns a host fault into "wipe the
member's data", which is exactly what plan §4.1 row 5 says reinstate exists
to prevent. The unit test
`e3b_28_a_refused_slot_keeps_its_owner_only_for_a_filesystem_fault_under_its_own_marker`
fixes this behaviour (`(Some("not_mounted"), None, MarkerMismatch)` →
`Clear`), so it is not an accident of the code, but its consequence is not
acknowledged anywhere.

**Smallest fix.** When the re-read fails (`seen` is `None`), do not
quarantine from launch at all:

- leave the row `assigned` and still expire the lease `WorkspaceRefused`;
- the runner refuses every mount anyway, and the next reconcile applies the
  matrix with a fresh reading (assigned, own marker, `NotMounted` →
  quarantine with the owner kept).

### F2. Medium: a replacement slot blocks reinstating the original forever; no route can leave this state (CONFIRMED)

**Where.**

- `crates/stratum-store/src/slot.rs:1232-1235`: `reinstate_slot` refuses
  when the pair holds another slot.
- `crates/stratum-controller/src/work/slots.rs:783-841`
  (`reserve_on_demand`) and `:469` (the fallback in `finish_reservation`):
  they reserve for (o, g) whenever no row's owner column holds the pair.

**Sequence (restore).** It needs three slots.

1. Live history:
   - B's consent reserves slot1.
   - The runner refuses slot1 as `not_empty`, so slot1 is quarantined.
   - The fallback reserves and assigns slot2, and the marker (B, g) goes on
     slot2.
   - B writes data to slot2.
2. The store is restored from a backup taken before step 1 finished. In
   that backup slot1 is `reserved` (B, g) and slot2 is `free`.
3. After the restart, the first slot pass walks the rows by name:
   - slot1 is `reserved` with no marker → `Finish` → the runner says
     `not_empty` → quarantine → the fallback `reserve_slot` picks the
     first candidate. slot2 is marked, so it is not a candidate; slot3 is
     → slot3 is reserved and assigned to (B, g).
   - slot2 is `free` with marker (B, g) → quarantined
     `marker_on_free_slot`, owner cleared, marker (B, g) kept.
4. The administrator runs `workspace reinstate slot2`. The store returns
   `OwnerMismatch` because (B, g) holds slot3, and the answer is 409
   `workspace_mismatch`.
5. slot3 is `assigned`. No route wipes, releases or quarantines an
   `assigned` slot, so B's data in slot2 can only be wiped.

F1 reaches the same end state. Any cleared-owner quarantine whose marker
names the owner's current generation does too, while the owner has an
active workspace installation.

**Test gap.** `e3b_28_reinstate_returns_a_matching_slot_to_assigned`
(`tests/step3b3/slots.rs:1091`) reinstates a cleared-owner slot only for a
member B who has *no* workspace installation, so `reserve_on_demand` never
competes. Its doc comment claims more than that.

**Smallest fix.** In `reserve_on_demand` and in `finish_reservation`'s
fallback, skip (o, g) while any of these names exactly (o, g):

- a non-wiped `quarantined` row, by kept owner or by reason marker;
- a slot marker in the current `SlotView`.

The owner then stays without a slot until the administrator reinstates or
wipes, which is what the quarantine is for.

Also order the pass: apply every quarantine first, then finish
reservations. Otherwise, in the sequence above, slot1's fallback runs
before slot2 is quarantined. The `SlotView` check covers that case anyway.

### F3. Medium: an unreadable marker on an assigned slot lets the key back in while its earlier-generation slot is quarantined (E3b.29) (CONFIRMED)

**Where.**

- `crates/stratum-controller/src/work/slots.rs:523-530, 564-565`: `plan`
  clears with `seen.marker`, which is `None` for `MarkerUnreadable`.
- `crates/stratum-store/src/slot.rs:575-585` (`names_key`) and `:642-652`
  (`mark_wipe_pending` moves only rows whose owner column holds the pair).
- `work/slots.rs:135` (`evidence_for` looks at `slot.marker` only).

**Sequence.**

1. slot1 is `assigned` to (o, 1). Its marker becomes unreadable (for
   example a permissions change by host root, or a damaged file).
2. The reconcile quarantines it as `MarkerUnreadable`, owner cleared, with
   `"marker":null` in the reason. That is also the store's only record of
   whose data this is, and it is gone.
3. o is removed and purged. `mark_wipe_pending` finds no row with owner o,
   so nothing becomes `wipe_pending`.
4. `invite create` for o:
   - `evidence_for(o)` is `Absent`, because the runner reports
     `marker: None` with a problem;
   - `names_key(o)` is false.

   The invitation is issued and the redemption admits o in generation 2.
   E3b.29 requires 409 `workspace_present` while "a slot of an earlier
   generation is … `quarantined`".

The same thing happens when a `wipe_pending` row's wipe is refused for
`marker_unreadable` or `marker_other_node`, and when a `reserved` row meets
an unreadable marker: `refused_wipe` at `api/workspace.rs:450-468`, and
`plan`'s reserved arm.

The data is not exposed, because the slot is quarantined. But the
contract's re-admission rule is broken, and the owner's identity is lost
for any later reinstate.

**Smallest fix.**

1. When a quarantine clears a row that held a pair and the runner gives no
   readable identity, keep the former holder in the reason. Either add a
   `held` field (reason v2; `decode_reason` must accept v1 and v2), or set
   `marker` to the former pair.
2. Have `names_key` and `workspace_slots_naming` match it.
3. Reinstate keeps its safety, because it still requires the runner to
   *show* that marker. This change also gives F1 a reinstate path.

### F4. Low–medium: shutdown can wait several minutes, and the pass holds owner and slot locks over a 90 s `info` call (CONFIRMED)

**Where.**

- `crates/stratum-controller/src/work/slots.rs:613` (`settle`), `:373-479`
  (`finish_reservation`) and `:705-714` (`act_on_row`).
- `server.rs:785-795`: `wait` joins the background tasks with no timeout.

**What happens.**

- `settle` says it "waits for at most the runner call in flight". In fact:
  - `finish_reservation` loops up to `MAX_RESERVE_TRIES` and never checks
    `app.shutdown`. Each try is a `reserve` (up to 90 s) plus a `refresh`,
    which uses the same 90 s `reserve_client`.
  - With N free slots that the runner refuses one after another (or stops
    answering mid-sequence), shutdown waits about N × 180 s. With 3 slots
    that is about 9 minutes.
  - `stratumd` stop, and therefore `restore`, waits that long.
- `act_on_row` calls `refresh(app, client)` with the 90 s client while
  holding the row owner's lock and the slot lock. Plan §3.6.5 bounds an
  `info` call under these locks at 10 s. For that time:
  - every consent of that owner and every slot route block on the slot
    lock;
  - a launch of that owner blocks on the owner lock.

**Smallest fix.**

- Check `*app.shutdown.borrow()` at the top of `finish_reservation`'s loop
  and before `act_on_row`'s runner call.
- Read `info` with the runner's default (10 s) client
  (`runner.blocking()`); keep `RESERVE_TIMEOUT` for `reserve` only.

### F5. Low: audit records of administrator-caused quarantines and of purge's `wipe_pending` lack the operation (E3b.30) (CONFIRMED)

**Where.**

- `crates/stratum-store/src/slot.rs:1013`: `quarantine_slot` builds its
  detail from `AuditDetail::new()`.
- `slot.rs:666`: `mark_wipe_pending` does the same.
- `api/workspace.rs:459-466`: `refused_wipe` quarantines with
  `Actor::Principal(admin)`, but the operation ID never reaches the record.

Plan §3.4 says: "Every record carries … the operation ID (for
administrator acts)."

**Smallest fix.** Give `QuarantineSlot` an optional
`base: Option<&AuditDetail>`, filled from `mutation_detail(&bound)`, and
pass the purge's detail into `mark_wipe_pending`.

### F6. Low: before the first pass after a restore, a consent can answer with a slot whose marker names someone else (CONFIRMED; no exposure)

**Where.** `work/slots.rs:389-390`: `finish_reservation` returns
`Assigned` for a row that is already `assigned`, without consulting the
view.

**Sequence.** The restored store holds `assigned` (o, g) on slot1, while
slot1's marker now names o2. Between start and the first slot pass:

- o resends a consent (`Held`);
- the answer is `{"slot":"slot1", usable_bytes}`;
- the client prints "workspace slot1: N bytes usable".

The runner refuses every create (`workspace_for`), and the pass then
quarantines the slot. Nothing is mounted, but the answer is wrong.

**Fix.** In the `Assigned` arm, return `Finished::Pending` when the view
lists the slot with a marker other than (o, g). The consent then answers
503, and the resend gets the right answer after the pass.

### F7. Low: tests that assert less than their names claim

- `e3b_28_a_free_slot_with_a_marker_is_quarantined` (`tests/step3b3/slots.rs:953`).
  - Its doc says the slot "is never offered to a consent". The consent is
    tried only *after* the quarantine, when it would be refused in any
    case.
  - The window this guards (between start and the first slot pass, with
    the view known and the row still `free`) is not exercised.
  - Neither restore test restarts the controller on a restored store. Both
    change the fake runner's markers while the process runs, so the "view
    `None` → 503" start path is never combined with a restore.
- `e3b_28_reinstate_returns_a_matching_slot_to_assigned`: see F2.
- Restore case 2 relies on the runner refusing the create. The controller
  tests use a `ScriptedRunner` that does not check markers. Only the
  runner's unit tests show that the guard holds, and no controller or e2e
  test shows a job launched in the window being refused.

---

## Checked and found sound

- **Concurrent consent.**
  - `reserve_for` (`slot.rs:592-636`) runs inside the consent's immediate
    transaction, with `UPDATE … WHERE state='free' AND owner IS NULL AND
    wipe_begun_at IS NULL` and `UNIQUE (owner, generation)`.
  - A refusal drops the transaction, so the consent, its audit record and
    the stored response roll back together.
  - The barrier test (`tests/acceptance/slots.rs:434`, 24 rounds) asserts
    that the slot is unique, that the loser holds nothing and stays
    `pending_consent`, and that there is one `workspace.reserved` record
    per winner.
- **The window between start and the first slot pass, for `free` →
  `reserved`.**
  - The view is `None` until the first `check_node`, and consent answers
    503 with nothing committed until then (`installations.rs:794-799`).
  - `check_node` updates the view before the pass is spawned.
  - Candidates exclude any slot with a marker, a wipe begun or a problem
    (`slots.rs:155-171`); a slot the store lacks has no `free` row.
  - The runner's `reserve` refuses any foreign marker and writes nothing
    when it refuses. A restored `free` row over another owner's marker
    cannot be reserved.
- **Restore case 2.**
  - The scheduler sends only an `assigned` row of the job's own owner and
    generation (`scheduler.rs` `workspace_of`).
  - The runner's create compares the marker identity with the request's
    owner and generation, and refuses a wipe begun or running
    (`ops.rs` `workspace_for`).
  - `quarantine_refused` touches only the owner's own `assigned` row, so
    it never quarantines a slot that was reassigned meanwhile.
- **`free` with data in it.**
  - Only `finish_wipe` writes `free`, and only after the runner reports
    the slot emptied: synced (A3) and the marker deleted.
  - `record_slot_seen` inserts `free` only when the slot has no marker of
    any kind (`slots.rs:674-679`).
  - A marker-less slot that does hold data is caught by the reserve's
    emptiness check (`not_empty` → quarantine).
- **Wipe.**
  - Intent comes first: `begin_wipe` sets `wipe_begun_at` under the owner
    and slot locks.
  - The slot joins `wiping` and is removed by a drop guard on every path.
  - No lock is held over the runner call.
  - The reconcile skips slots in `wiping`, and reinstate refuses them.
  - A crash after the runner emptied the slot and before `finish_wipe` can
    be recovered: the runner accepts an absent marker with `expect`
    (`ops.rs` `check_wipe_marker`).
  - Replays are bound to `workspace-slot:<slot>`. A reused operation ID on
    another slot is `OperationConflict`, because the fingerprint includes
    the target.
  - `replay_without_slot` writes nothing on a miss. Purge is offline only,
    behind the state lock, so no row can turn `wipe_pending` mid-loop.
- **Guards passed twice.**
  - `workspace.wipe.begun` is written once per wipe.
  - `assign_slot` on an already `assigned` pair writes nothing.
  - `finish_wipe` and `reinstate_slot` replay their stored response.
  - `reserve_slot` refuses a pair that already has a row.
  - Every refusal I traced writes no audit record.
- **Lock order.** Every path takes the owner lock before the slot lock:
  - consent (`workspace_answer`, with `Core` dropped in `confirmed` first);
  - the reconcile (`act_on_row`, `reserve_on_demand`);
  - launch (`quarantine_refused`, which awaits the slot lock while holding
    the owner guard);
  - wipe steps 1 and 3, and reinstate.

  Free and cleared rows take only the slot lock. `Core` is never held over
  a runner call: every `app.core()` near one is a temporary that ends
  before the call. `wiping` and `SlotView` are leaf mutexes. I found no
  cycle.
- **Shutdown join.** `reconcile::run` calls `settle` after the worker
  returns, and `ServerHandle::wait` awaits that task, so the pass is
  joined. Only its duration is wrong (F4).
- **Consent commit-then-finish.**
  - The stored response says `workspace: null`.
  - A resend with the derived operation ID (`app.rs`
    `consent_operation_id`, deterministic body) reaches
    `installation_operation_response` → `confirmed` → `workspace_answer`.
  - An event-ID replay carries the same NIP-98 URL, so the path `id` is
    the original one. A replay therefore cannot answer for another
    caller's installation.
- **`refusal_counts` excluding `conflict`.**
  - The runner's create returns `conflict` only through `BUSY`
    (`ops.rs:98`), for a reserve of the slot that is running.
  - Its other `conflict` sources are `remove` and `own_oneoff`, which are
    not create paths.
  - So a non-workspace create cannot loop uncounted.
- **Job and lease.** `WorkspaceRefused` is accepted from `claimed` only,
  is not counted, and fails the job. `fail_pending_job` now also guards
  against a current lease.
- **Client.**
  - After a 503 at consent, the client reads the installation and never
    removes the ACLs. Only a definite 4xx removes what was written.
  - Exit codes 45 to 50 map as the plan says.
  - The wipe uses a 40-minute timeout and checks the answered slot.
- **Wire.**
  - `ReserveRequest` and `WipeRequest` deny unknown fields, and `expect`
    is required-but-nullable.
  - `SlotInfo`'s new fields default, so older answers still parse.
  - `ClientError::Blocked` is treated as a known refusal by
    `outcome_unknown`.

## Could not check

- The runner's wipe walk and check container (`wipe/walk.rs`,
  `wipe/check.rs`), its marker atomicity, and the probe's `fsid`
  comparison. I read only the create, reserve and wipe preconditions in
  `slots/ops.rs`.
- The e2e suites, the fake engine, and the host trial (E3b.36a, E3b.37a).
- Whether a marker file can realistically become unreadable on the target
  host. F3's trigger depends on it; its effect does not.
- I did not run `cargo test`. Every finding is from reading the code paths
  named, with the falsification pass described at the top.
