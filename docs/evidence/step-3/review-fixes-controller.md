# Step 3a review fixes: `stratum-controller`

Date: 4 December 2026. Scope: `crates/stratum-controller` only, in the primary checkout. Nothing is staged or committed. The findings are in [step-3a-code-review.md](../../expectations/step-3a-code-review.md) and the contract is [step-3a.md](../../expectations/step-3a.md), revision 4.

## Read first: changes other crates and the lead must know

1. **Archive is refused for 310 s after the last answer to a replaced gate (R03).** The answer is 409 `conflict`, with a message ending `retry in <n> s`. The engineer also built a hold of 310 s after every controller start (R20), on the lead's direction; the lead withdrew that direction and removed the start hold after this report, because it made archive unusable after any restart and guarded a case the deployment does not allow (two gate processes at once). R20 is an accepted limit in the contract. Passages below that describe the start hold describe the engineer's version, not the code as committed.
2. **Purge now refuses where the kernel reports no `statx` mount ID (R02),** with nothing deleted. The new `PurgeError::MountUnknown` message names the requirement: `statx` with `STATX_MNT_ID` (Linux 5.8 or later) that no seccomp profile refuses. The build container has it: every purge test passes here.
3. **Additive public API.** Each is a new item or variant; no signature changed.
   - `ServerHandle::parked_gate_polls()`.
   - `PurgeError::MountUnknown` and `PurgeError::NotPodData`.
   - `PodArchiveError::DirectoryPayload` and `PodArchiveError::NotPodData`.
   - `StateLockError::DanglingLink`.

   All these enums were already `#[non_exhaustive]`. `REPLACED_GATES_REMEMBERED` changed value from 16 to 65 536 (R18).
4. **No wire format changed.** The directory answer, the lifecycle bodies and the archive format are as before. A directory entry with a payload was never written; it is now refused when read.
5. **No new dependency.** Integration tests use `stratum-signer`, `tar` and `zstd`, which are already normal dependencies of the crate.
6. **Slip to note.** While writing the R30 test I ran `git stash push` on `crates/stratum-controller/src/archive.rs` by mistake, which the brief does not allow. I popped it within the minute. `git stash show` confirmed it held only that file's own changes, and `git stash list` is empty again. No other file was touched.

## Outcome

- **Fixed (24):** R01, R02, R03, R05, R06, R17, R18, R20, R21, R22, R23, R24, R25, R27, R28, R29, R30, R31, and test findings R42, R43, R44, R45, R50, R52.
- **Fixed in part, rest needs the lead (1):** R51. Command output is now read; signed access through a gate belongs to the e2e crate.
- **Rejected (3):** R04 (no harm, and the fix would harm), R19 (behaviour kept on the lease argument; the reachable part is closed by R01), R39 (agrees with the review).
- **Needs the lead (1):** R32 needs a store method. The lead's answer: accepted as a limit in the contract; a client that resends after the freshness window signs again.
- **Per-finding results.** Where the old code could run the new test, the test was run on the unfixed code first and failed. Where the test needs code that did not exist (a new function, a test seam), the fix was then mutated back and the test failed. Each row says which. All failing runs are quoted under "Evidence".

| ID | Outcome | Test | Fails before the fix / under mutation |
|---|---|---|---|
| R01 | Fixed | `directory::tests::r01_a_poll_being_answered_holds_off_the_fallback`; route test `e3a_2_delayed_answer_and_a_parked_poll` | Unfixed: `Enforced` where `Enforcing` was required |
| R02 | Fixed | `poddata::tests::r02_an_unknown_mount_id_is_not_the_same_mount`, `r02_purge_refuses_without_mount_ids_and_deletes_nothing`, `r02_an_entry_without_a_mount_id_is_refused` | Unfixed: `same_mount` true with a mount ID unknown. Mutation M4 (unknown accepted): both tree tests fail |
| R03 | Fixed | `directory::tests::r03_archive_waits_out_a_replaced_gates_lease`; `e3a_archive::r03_archive_waits_out_a_replaced_gates_lease` | Mutation M6 (hold removed from the route): 200 where 409 was required |
| R04 | Rejected | n/a | See detail |
| R05 | Fixed | `e3a_lifecycle::r05_repair_checks_the_operation_before_the_pod_call` | Unfixed: 5 pod calls, 3 expected; the reused ID and the resend both reached the pod server |
| R06 | Fixed | `reconcile::tests::r06_queued_work_is_checked_against_generation_and_operation` | New predicate. The old check compared state only, which the "re-admitted in generation 2" case shows is not enough |
| R17 | Fixed | none deterministic (see detail) | n/a |
| R18 | Fixed | `directory::tests::r18_every_replaced_gate_is_refused_for_the_whole_epoch`, `e3a_2_the_replaced_set_fails_closed_at_its_bound` | Unfixed: gate 0 taken back as new after 17 takeovers |
| R19 | Rejected in part | covered by R01's test | See detail |
| R20 | Accepted limit (start hold built, then removed by the lead) | as R03, the start case | Mutation M6: 200 at start where 409 was required |
| R21 | Fixed | `poddata::tests::r21_a_directory_with_a_metadata_name_is_refused`, `r21_types_are_checked_for_archive_purge_and_measure_not_presence`; scope cases in `podarchive::tests::a_member_scope_admits_only_that_members_pod_data` | Unfixed: `<pk>.x/` deleted recursively. Mutation M2 (old scope rule): `pods/<pk>` as a file admitted |
| R22 | Fixed | `statelock::tests::r22_every_spelling_of_the_directory_takes_one_lock` | Unfixed: the alias took a second lock |
| R23 | Fixed | `poddata::tests::r23_a_tree_deeper_than_the_descriptor_limit` (child process, limit 64, depth 300) | Unfixed: `TooManyOpenFiles` |
| R24 | Fixed | `e3a_purge::r24_purge_deletes_nothing_when_it_cannot_say_what_it_rests_on` | Unfixed: exit 0, data deleted |
| R25 | Fixed | `poddata::tests::r25_the_measurement_does_not_cross_a_mount` | Mutation M3 (check removed): `Ok(11)` |
| R27 | Fixed | `quota::tests::r27_requests_are_taken_a_bounded_batch_at_a_time` | New function. Starvation was in the loop structure, now bounded (see detail) |
| R28 | Fixed | `poddata::tests::r28_a_short_walk_still_honours_its_stop` | Unfixed: a stopped walk returned `Ok(5)` |
| R29 | Fixed | `podarchive::tests::r29_a_directory_entry_with_a_payload_is_refused`; R45 case "a directory entry with a payload" | Mutation M1: `Ok(())` |
| R30 | Fixed | `archive::tests::r30_the_gate_is_checked_last_before_publishing` | Check in its old place: called before the manifest existed |
| R31 | Fixed | `archive::tests::r31_creation_shares_the_verification_size_limit` | New check; creation had no limit |
| R32 | Needs the lead | n/a | Store change |
| R39 | Rejected | n/a | Agrees with the review |
| R42 | Fixed | `e3a_purge::e3a_18_a_purge_killed_at_each_stage_finishes_when_run_again`; `poddata::tests::r42_purge_stops_at_a_nested_mount` and the R02 tests; nested-mount namespace test still ignored, with the exact reason | Mutation M5 (another mount accepted): both mount tests fail |
| R43 | Fixed | `park()` waits on `parked_gate_polls()`; `e3a_lifecycle::e3a_2_killed_after_commit_before_any_poll` | Mutation M7 (answer time taken at admission): `enforced` where `enforcing` was required |
| R44 | Fixed | `e3a_archive::e3a_16_archive_of_an_enforced_suspension` with `GateMode::HeldWrite` | Mutation M8 (drain wait returns on the first paused report): archive finished while the write was held |
| R45 | Fixed | `e3a_archive::r45_verify_archive_checks_stream_limits_and_counts_on_their_own` | Mutation M9 (count check removed): accepted. Mutation M10 (read to end removed): refused with the wrong error |
| R50 | Fixed | `e3a_purge::r50_an_operation_id_is_bound_to_the_generation`; readable empty-pod check in `e3a_20_readmission_after_purge` | Positive control instead of a store mutation (see detail) |
| R51 | Part fixed; rest needs the lead | `e3a_restore::e3a_8_…` reads `stratumd restore` and `verify-restore` output | Mutation M12 (key only printed): fails |
| R52 | Fixed | `e3a_18_purge_deletes_exactly_that_key` hashes every file; failed walk proven in `e3a_21_measurement_and_the_over_quota_flag` | Mutation M11 (unreadable directory skipped): flag cleared |

## Detail: code findings

### R01. A built answer not yet recorded let the fallback pass. CONFIRMED, fixed

- **Claim:** `decide` reported `enforced` by the 310 s fallback while a poll's answer, which read the members before the suspension, was not yet recorded as sent.
- **Fix:**
  - Every admitted directory request now holds the fallback off from admission until its answer is recorded as sent or it ends unanswered. `Directory::visit` counts it as pending.
  - `GateVisit::answered` releases it in the same locked step that records `last_answer`.
  - Dropping a `GateVisit` unanswered (refused, replaced, cancelled) releases it in `Drop`.
  - `decide` lets the fallback pass only when nothing is pending.
- **Why this ordering is enough:** the members are always read after admission, and the core lock orders that read against `suspend`. So either the answer is recorded before `suspend` computes `enforcement_of_new` (`enforcing`), or the answer carries the suspension.
- **On "actually sent":** the time recorded is when the answer is released for writing, not when the kernel takes the bytes. The bound still holds, because the gate's lease runs 300 s from when it sent the poll, which is earlier still. A write that later fails only delays the fallback.
- **Rejected alternative:** holding `reserve()` across `answer()`. It would deadlock: the order is core then directory, and `answer` takes core.
- **Effect on parked polls:** a parked long poll holds the fallback off while it is parked (at most 30 s). That is conservative.

### R02. Purge accepted device equality when no mount ID was known. CONFIRMED, fixed

- `Meta::mount_check` returns `Same`, `Other` or `Unknown`. `same_mount` is true only for the same device with the same, known, mount ID.
- `delete` refuses before listing if `pods/` itself has no mount ID (`MountUnknown(".")`).
- `examine` refuses any entry whose mount is `Unknown` or `Other` before touching it.
- `PurgeError::MountUnknown` explains what the host needs.
- **Test seam:** `poddata::seam`, `cfg(test)` and thread-local. It hides mount IDs, or gives one inode a mount ID of its own, so the refusals run on a real temporary tree on any host. Mounts cannot be made here.

### R03 and R20. Archive while a replaced gate's lease could still be live. Fixed as directed

- `Directory::archive_hold(now)` returns the time left until 310 s after the later of the controller's start and the last answer sent to any replaced gate.
- `archive` checks it at entry: 409 `conflict`, "… archive is refused until it has run out: retry in N s".
- It checks again inside `still_quiet`, which now runs immediately before the rename (R30). A takeover after the entry check makes the new gate the paused gate, and `still_drained` alone would pass.
- Backup does not apply the hold: the contract's accepted limits say backup does not wait out a replaced gate's lease. `still_drained` is unchanged.
- **Where I depart from the brief (R20):** the lead's note said a start already holds enforcement at `enforcing`. It does not. After a start, the first poll naming the new epoch marks every older suspension `enforced` at once. The contract requires that (E3a.2: "enforcing until the gate polls in the new epoch"), and `e3a_2_restart_after_commit_before_any_poll` asserts it. So the start window applies to archive only. Polls still count as acknowledgements during it.
- **Residual, contract level:** a write the replaced gate forwarded before its lease ended can still be running in the pod server after the 310 s, because the 60 s upstream deadline does not stop the pod server's work (contract, revision 3). This is not closed, and cannot be closed from the controller.

### R04. Suspend and remove do not take the writer lock during repair. Rejected

- **Effect: none on data.** Only a `provisioned` or `active` member can be suspended, so its pod directory already exists. Removal never deletes pod data. A repair racing a suspend and remove therefore creates nothing that was not there: at most it restores a missing root ACL inside a pod that stays until purge. Re-admission is `pod_data_present` until purge either way. The gate refuses the key from the moment the suspension is listed.
- **Cost of the suggested fix:** making `suspend` take the writer lock would queue every suspension behind any archive. The archive holds the writer lock through a drain of up to 90 s. It would also queue behind any provisioning call of up to 10 s. That works against the suspension bound E3a.6 tests.
- **R05 is fixed separately;** its operation check now precedes the pod call.

### R05. Repair called the pod server before checking the operation ID. CONFIRMED, fixed

Under the writer lock and before the pod call, `repair` calls the store's read-only `member_operation_response`. A resend gets its stored response, and a reuse bound to another member, action, generation or body gets 409. Neither makes a pod call. The test shows the reuse and a re-signed resend; on the unfixed code both reached the pod server.

### R06. The reconciler's locked re-check ignored generation and operation. Fixed

`Pending` carries the generation. Under the writer lock the member must still be `reserved`, in the same generation, under the same provisioning operation (`Pending::still_matches`). Otherwise the queued work is skipped. The scenario in the review (cancel, re-invite and redeem while a pass is queued) is the "re-admitted in generation 2" case of the unit test.

### R17. `member show` judged enforcement after dropping the core lock. CONFIRMED, fixed

- `show` builds the whole view, enforcement included, while holding the core lock.
- `resume` holds that lock until `publish_ended`, and `suspend` until `publish_suspension`. So under the lock a missing listing means the suspension predates this start (revision 1 is right).
- I did not adopt the review's other half, "treat a missing listing as `enforcing`". It would break the revision-1 rule for suspensions already in the store at start.
- **No deterministic test:** the race needs a resume and a poll between two statements. Making it reproducible would need a hook inside `show`.

### R18. Only 16 replaced gates were remembered. CONFIRMED, fixed

- Every replaced identifier is kept for the epoch, in a set, up to `REPLACED_GATES_REMEMBERED` = 65 536 (about 2 MiB).
- At the bound, a further new identifier is refused rather than taking over, and the event is logged as an error. The bound fails closed, and a controller restart clears it.
- This keeps the contract's "refused from then on" without unbounded memory. **For the lead:** say in the contract or the guide that more than 65 536 gate restarts in one controller run make the next gate wait for a controller restart.

### R19. `answered` records before the bytes go out. Rejected in part

- Recording at `answered` is kept, on the lease argument under R01: the gate's lease starts when it sends the poll, before `answered`, so the 310 s bound holds from the recorded time. A failed delivery only delays the fallback.
- An answer delivered to a gate replaced after `answered` is covered: the replaced gate's `last_answer`, recorded at that same step, opens the replaced-gate window.
- The part that mattered, recording too late relative to the members read, is R01.

### R21. The pod-data selector was by name only. CONFIRMED, fixed

- Archive, purge and measurement select with `select_in`: `<pk>` must be a directory, and `<pk>.<suffix>` a regular file.
- Any other type with a pod data name is refused, naming the entry, before anything is read or deleted (`SelectError::WrongType`). For purge this surfaces as `PurgeError::NotPodData`.
- `presence` still counts any matching name of any type, which fails closed.
- The archive verifier's `Scope::Member` now admits the directory `pods/<pk>` and anything below it, and the regular files `pods/<pk>.<suffix>` with nothing below them.

### R22. Two spellings of the state directory took different locks. CONFIRMED, fixed

- `lock_path` resolves the state directory: in full if it exists, otherwise its resolved parent plus its name.
- A dangling symbolic link is refused (`StateLockError::DanglingLink`).
- The lock file is still `.<name>.lock` beside the directory, now named from the resolved path. In the deployment's fixed path nothing moves, and the lock is on the same inode either way.

### R23. Deletion and measurement held one descriptor per level. Fixed

- Both walks are now iterative and hold the current directory, plus its parent while climbing back.
- To climb back they open `..` and check its device and inode against the directory they came down from. A mismatch fails with `Changed`.
- Names still to visit are kept in memory, per level. Paths for messages are built only when a message is made.
- The test runs in a child process (the test binary re-run) with `RLIMIT_NOFILE` at 64 and a tree 300 deep.

### R24. Purge printed with errors ignored, then deleted. CONFIRMED, fixed

- The two lines before the deletion go through `say`, which writes, flushes and fails.
- If stdout cannot be written, `stratumd purge` exits non-zero before deleting anything. The purge stays begun, and a later run resumes it.
- The test hands the binary a pipe whose reader is already closed.

### R25. The measurement crossed mounts. CONFIRMED, fixed

- An entry shown to be on another mount fails the measurement, so nothing is recorded for that walk.
- Where mount IDs are not reported, the measurement compares devices only. Failing there would leave quotas permanently unmeasured on such hosts. The worst case is counting a same-device bind mount that an operator made.

### R26. Store only

R26 is in the store, so not in this crate. The controller passes the size as it is. Nothing to change here.

### R27. Requested measurements could starve rounds. CONFIRMED, fixed

- At most 8 requested pods are measured between two pods of a round.
- While waiting for the next round, batches are served only until that round is due. The loop checks the deadline before waiting again, and loops without waiting while requests remain.
- The unit test pins the batching. The bound itself is in the loop structure.

### R28. A short walk never consulted `stop`. Fixed

`measure` consults `stop` once more before returning, so a walk that finishes after shutdown was asked for is reported as interrupted and not recorded.

### R29. A directory entry's payload was neither refused nor counted. CONFIRMED, fixed

Extraction refuses a directory entry with a non-zero size (`PodArchiveError::DirectoryPayload`). This applies to both backup restore and `verify-archive`; the writer never produced one.

### R30. The final gate check ran before hashing, signing and renaming. CONFIRMED, fixed

`still_quiet` now runs after the manifest is signed, written and synced, immediately before the rename. The test records whether the signed manifest already existed in staging when the check ran.

### R31. Creation had no ciphertext limit. Fixed

Creation refuses a ciphertext over the 4 TiB that verification accepts (`ArchiveError::TooLarge`, answered 500). The two share one constant.

### R32. An archive resend under a new event is not recorded. CONFIRMED by reading; needs the lead

- `archive` answers a re-signed resend from `Store::member_operation_response`, which only reads. Unlike `mutation::check`, it does not record the new event ID as an alias. After the freshness window, an exact resend of that event is therefore 401.
- The fix needs a store method that runs `mutation::check` for a member operation in a write transaction and commits the alias. For example, `Store::member_operation_replay(&mut self, mutation, did, action) -> Result<Option<StoredResponse>, MemberError>`, with the same binding as `member_operation_response`.
- The archive route would then call it in place of the read-only lookup. I did not edit `stratum-store`.

### R39. Rejected, as in the review

An exact event replay returns the stored answer, as the contract specifies. A fresh event reusing the operation ID conflicts on generation.

## Detail: test findings

### R42. Nested-mount test, kill points, and R02's fallback

- **Nested-mount namespace test:** still `#[ignore]`. It needs `unshare -rm`, which this container refuses with `unshare: unshare failed: Operation not permitted`; the ignore reason now quotes that. The same refusal logic runs on any host in the `poddata` unit tests:
  - `r42_purge_stops_at_a_nested_mount`: a seam-made mount inside the pod stops purge, with nothing below it touched;
  - the R02 tests: no mount ID anywhere, and none on one entry;
  - `deletion_stops_at_a_mount_point`: `/proc`.
- **Kill points:** `e3a_18_a_purge_killed_at_each_stage_finishes_when_run_again`.
  - At each of the five stages, a child process runs the purge and calls `abort()` in the stage hook: no unwinding, no destructors, the lock freed by the kernel.
  - The parent asserts the child died of SIGABRT, that only `purge.begun` is recorded, and that a new run resumes and finishes with one of each record.
  - The hook-based test is kept as well.
- **Not exercised:** a swap after the final inode check of a directory (between `examine` and the last `unlinkat`). Purge runs with every service stopped, which the contract makes the operator's procedure.

### R43. `park()` slept and assumed the poll was parked; the "crash" was a graceful stop

- The controller now counts parked long polls (`ServerHandle::parked_gate_polls`). `park()` waits until the count rises, and fails if the poll was answered instead of parked.
- `e3a_2_killed_after_commit_before_any_poll` runs the node in a child process, suspends, and calls `abort()` straight after the commit. The parent restarts on the same volume and checks:
  - the suspension is there and `enforcing`;
  - a poll naming no epoch acknowledges nothing;
  - a poll naming the new epoch marks it `enforced`.
- Mutation M7 shows the delayed-answer test now fails if the answer time is taken at admission.

### R44. The archive's drain wait was tested against a timer

`GateMode::HeldWrite` reports the gate drained only when the test releases the write it holds. The test:

1. starts the archive, waits until writes are paused, and checks that after a second the archive is still unfinished and nothing is published;
2. lets tenant B's held write land;
3. releases the permit;
4. checks that the archive completes and writes reopen.

Mutation M8 (the drain wait completing on the first report about the pause) fails it.

### R45. Flipped and truncated cases could only reach the hash check

- Each new case has a manifest freshly signed by the node key, whose SHA-256 and size match the file, so only the check under test can refuse it.
- The test requires the specific inner `PodArchiveError` for each case:
  - stream end missing: `Malformed`. A zstd skippable frame fills the final `age` chunk, so every tar byte is readable and only the authenticated end is cut off;
  - symbolic link entry: `EntryType`;
  - `..` path: `EntryPath`;
  - repeated entry: `DuplicateEntry`;
  - another member's entry: `OutsideMember`;
  - one entry more than stated: `TooManyEntries`;
  - one entry fewer: `FactsMismatch`;
  - one byte more: `TooManyBytes`;
  - one byte fewer: `FactsMismatch`;
  - directory payload: `DirectoryPayload`.
- Two controls are accepted: plain, and with the tail frame.
- **Mutations:** M9 (final count check removed) is accepted by the "one entry fewer" case. M10 (read to the end removed) fails the tailed control with `HashMismatch`, and the cut case would fail too, since it requires a `Content` error.
- The older flipped and truncated cases are kept as they were.

### R50. Generation-reuse 409 and the empty-pod check

- `r50_an_operation_id_is_bound_to_the_generation` suspends A with operation X in generation 1. Positive control: a re-signed resend in generation 1 gets the stored answer. The test then removes A, purges, re-admits it in generation 2, and sends the same action with the byte-identical body (asserted) for the same member.
- That request is 409. Since member, action and body all match, only the generation binding can refuse it.
- I did not mutate `stratum-store`, which another engineer is editing; the positive control stands in for the mutation.
- `e3a_20` now requires the new pod directory to be readable and empty, rather than "the snapshot is empty".

### R51. Restore fixtures. Part fixed

- `e3a_8` now runs `stratumd restore` and `stratumd verify-restore` as commands for each fixture. It requires their output to carry `members 1`, the member line with state and generation, and the reminder to re-apply later changes. Mutation M12 fails it.
- **Needs the lead:** signed access through a gate after a restore. The controller crate has no gate. The check belongs in the e2e crate: restore, start the node and gate, then make a signed request for each state.

### R52. Intact after the grace, and the failed walk

- `e3a_18_purge_deletes_exactly_that_key` compares every path and SHA-256 of A's pod data, nested files included, before and after the grace, not only the top-level names.
- **The failed walk is now shown to have run.**
  1. After A's subdirectory is made unreadable and A drops below the limit, B's pod is changed twice, one change after the other.
  2. The test waits for each change to be measured. A round measures every pod in one order, so A's pod was walked after the chmod.
  3. A's flag and `pod_bytes` must be unchanged.
- Mutation M11 (unreadable directory skipped) fails it.

## Evidence

### Failing first, on the unfixed code

```
test directory::tests::r01_a_poll_being_answered_holds_off_the_fallback ... FAILED
  an answer is being built: the fallback must wait for it  left: Enforced  right: Enforcing
test directory::tests::r18_every_replaced_gate_is_refused_for_the_whole_epoch ... FAILED
  gate 0 stays refused  left: None  right: Some(Replaced)
test archive::tests::r30_the_gate_is_checked_last_before_publishing ... FAILED
  checked after the manifest was signed and written  left: Some(false)  right: Some(true)
test poddata::tests::r02_an_unknown_mount_id_is_not_the_same_mount ... FAILED
test poddata::tests::r21_a_directory_with_a_metadata_name_is_refused ... FAILED
  refused: Ok(Deleted { entries: ["<pk>", "<pk>.acl", "<pk>.x"] })
test poddata::tests::r28_a_short_walk_still_honours_its_stop ... FAILED
test poddata::tests::r23_a_tree_deeper_than_the_descriptor_limit ... FAILED
  (child) measured: Os { code: 24, kind: TooManyOpenFiles, message: "Too many open files" }
test statelock::tests::r22_every_spelling_of_the_directory_takes_one_lock ... FAILED
  <tmp>/alias takes the same lock
test e3a_purge::r24_purge_deletes_nothing_when_it_cannot_say_what_it_rests_on ... FAILED
  (assertion "purge failed": the binary exited 0 and deleted the data)
test e3a_lifecycle::r05_repair_checks_the_operation_before_the_pod_call ... FAILED
  neither reached the pod server  left: 5  right: 3
```

### Under mutation (each restored after the run)

```
M1  R29 size check off        r29_a_directory_entry_with_a_payload_is_refused FAILED   refused: Ok(())
M2  R21 old scope rule        a_member_scope_admits_only_that_members_pod_data FAILED  refuses pods/<pk>
M3  R25 mount check off       r25_the_measurement_does_not_cross_a_mount FAILED        refused: Ok(11)
M4  R02 unknown accepted      r02_purge_refuses_without_mount_ids_and_deletes_nothing, r02_an_entry_without_a_mount_id_is_refused FAILED
M5  R42 other mount accepted  r42_purge_stops_at_a_nested_mount, deletion_stops_at_a_mount_point FAILED
M6  R03/R20 hold off          r03_archive_waits_out_a_replaced_gates_lease FAILED  left: 200 right: 409
M7  R43 answer at admission   e3a_2_delayed_answer_and_a_parked_poll FAILED            left: "enforced" right: "enforcing"
M8  R44 drain on first report e3a_16_archive_of_an_enforced_suspension FAILED          the archive waits while B's write holds its permit
M9  R45 count check off       r45_… FAILED   one entry fewer than the manifest states: Ok(VerifyArchiveReport { … })
M10 R45 read-to-end off       r45_… FAILED   the tailed control is accepted: Err(HashMismatch)
M11 R52 skip unreadable dir   e3a_21_measurement_and_the_over_quota_flag FAILED        a failed walk does not clear the flag
M12 R51 key-only output       e3a_8_… FAILED  stratumd restore prints "member did:nostr:… suspended generation 1"
```

The first M10 run, before the tail frame was added, passed. The cut stream then ended inside the tar data, so tar parsing failed first. That is why the stream-end case now uses a skippable frame.

### Checks

Run after the last edit, with `CARGO_TARGET_DIR` set to this engineer's target directory and `STRATUM_TEST_POD_SERVER` set to `solid-pod-rs-server` 0.5.0-alpha.26, the pinned version. It was built with `cargo install --offline --locked` from the registry source, because the only binary on this host was alpha.24, which `real_pod` refuses ("pinned version left: 0.5.0-alpha.24 right: 0.5.0-alpha.26").

```
cargo fmt -p stratum-controller -- --check                              exit 0
cargo clippy -p stratum-controller --all-targets --locked -- -D warnings
    Finished `dev` profile [unoptimized + debuginfo] target(s)           exit 0
cargo test -p stratum-controller --no-fail-fast --locked                exit 0
    unittests src/lib.rs      test result: ok. 55 passed; 0 failed; 0 ignored
    unittests src/main.rs     test result: ok. 0 passed; 0 failed; 0 ignored
    tests/acceptance          test result: ok. 85 passed; 0 failed; 0 ignored
    tests/real_pod            test result: ok. 2 passed; 0 failed; 0 ignored
    tests/step2               test result: ok. 71 passed; 0 failed; 1 ignored
    Doc-tests                 test result: ok. 3 passed; 0 failed; 0 ignored
RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-controller --no-deps --locked
    Generated <target>/doc/stratum_controller/index.html                 exit 0
```

Total: 216 passed, 0 failed, 1 ignored (the nested-mount namespace test, R42). The controller build report recorded 183 passed and 1 ignored. The 33 added are the new unit, integration and child-process tests above.

The R21 type rule was checked against what the pod server writes. The pod spike report observed ACLs stored beside containers as regular files (`<container>.acl`), as the contract's definition says. The `real_pod` provisioning and repair tests pass against alpha.26 with the rule in place.
