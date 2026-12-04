# Step 3a, wave 2: controller build report

Date: 4 December 2026. Scope: `crates/stratum-controller` (binary `stratumd`) only. Contract: [step-3a.md](../../expectations/step-3a.md), revision 3. Nothing is committed or staged. No shared crate (`stratum-node-core`, `stratum-node-config`, `stratum-store`, `stratum-signer`), no other engineer's crate, nothing under `deploy/` or `stratum-e2e`, and no document other than this report was edited.

## Outcome

- All eleven items of my brief are built, each with named tests. The items are the administrator routes, the directory and the one gate, enforcement, the quota measurer, the single pod-data definition, archive with `verify-archive`, offline `purge` with the shared state lock, restore output, the repair and reconciler refusals, the removal output, and the docs.
- The four gates pass on my crate (output below): `fmt --check`, `clippy --all-targets --locked -D warnings`, `test` with `STRATUM_TEST_POD_SERVER` set (183 passed, 0 failed, 1 ignored), and `doc --no-deps` with `-D warnings`.
- The Step 3a tests are 27 integration tests in `tests/step2/e3a_*.rs`, which share the Step 2 harness, plus 8 unit tests.
- Seven Step 1 and Step 2 tests were changed. Each change is tied below to the Step 3a rule that supersedes the old assertion.
- No new dependency, no `unsafe`, no cryptography written. Archive encryption reuses Step 2's `age` writer and reader through `stratum-signer`; hashes use `sha2`.
- One test is `#[ignore]`d: the nested-mount purge test needs `unshare -rm`, which this container forbids. It fails rather than passing where namespaces are not allowed, and must be run on the target host with `--ignored`. A unit test covers the same refusal against `/proc` (see "Unfinished").

## What was built

### Administrator routes ([api/lifecycle.rs](../../../crates/stratum-controller/src/api/lifecycle.rs))

| Route | Order and behaviour |
|---|---|
| `POST /api/v1/members/{pk}/suspend` | Signature, administrator, stored response by event ID, body (`MemberActionRequest`), `node`. The directory lock is then taken and the next revision read, and the store transaction runs with the stored response naming that revision. On a fresh commit the revision is published. Answer: `SuspendResponse {state, enforcement, directory_rev, suspension}`. |
| `POST /api/v1/members/{pk}/resume` | Same order. A fresh commit publishes a revision and forgets the suspension's enforcement record. Answer: `{state}`. |
| `POST /api/v1/members/{pk}/remove` | `RemoveRequest`. `require_archive` maps to `ArchivePolicy::Required` or `Waived`, and the grace is `membership.removal_grace_days` as configured now. A fresh commit publishes and forgets the record. Answer: see "Wire behaviour". |
| `POST /api/v1/members/{pk}/archive` | Order: stored response by event ID; then `member_operation_response(…, member.archived)`, so a re-signed resend is answered before any precondition or work; suspended (409 `conflict`); enforced (409 `conflict`); a recipient configured (409 `backup_refused`, not recorded); the shared backup/archive flag (409 `conflict`). Then the writer lock, pause, `wait_drained` (503 `gate_unavailable`), read only this member's pod data, `still_drained`, resume, and `record_archive` bound to the generation and suspension number read before the pause. On `Replayed` or any refusal the new archive directory is removed. |
| `GET /api/v1/members/{pk}` | Signature and administrator. Never stored. Returns `MemberView` with the enforcement current at the time of the request. |

All four `POST` routes need a node with pods (503 `pod_unavailable`); a member cannot exist without one.

New error mapping ([api/error.rs](../../../crates/stratum-controller/src/api/error.rs), [api/members.rs](../../../crates/stratum-controller/src/api/members.rs), [api/tenant.rs](../../../crates/stratum-controller/src/api/tenant.rs)). Wave 1 returned each of these as 500:

| Store error | Wire |
|---|---|
| `MemberError::Suspended`, `RedeemError::Suspended` | 403 `suspended` |
| `MemberError::ArchiveRequired` | 409 `archive_required` |
| `InvitationError::PodDataPresent`, `RedeemError::PodDataPresent` | 409 `pod_data_present` |
| `MemberError::ArchiveMismatch`, `GraceOutOfRange`, `WrongOperation`, `InvalidTransition` from `suspended` or `removed` | 409 `conflict` |
| `RedeemError::WrongGeneration` | 403 `invitation_refused` ("invitation was issued for an earlier membership") |

**D07 on `redeem` and `confirm`.** Before the stored-response lookup, `refuse_suspended` verifies the request (freshness aside) and refuses a signer who is a `suspended` member with 403 `suspended`. `RequestCtx::verified_signer` verifies at the event's own `created_at` when only freshness fails, so a stale resend by a suspended key is also 403 `suspended`, not 401. The administrator routes keep Step 2's order. `operation` stays open to a suspended key.

### Directory, the one gate, enforcement ([directory.rs](../../../crates/stratum-controller/src/directory.rs), [api/gate.rs](../../../crates/stratum-controller/src/api/gate.rs))

- `members[]` lists `provisioned`, `active` and `suspended` (`MemberState::is_listed`), each as `{pk, state, over_quota}`.
- **Revision in the same step.** `Directory::reserve()` takes the directory-state mutex before the store transaction (lock order: core, then directory). `next_rev()` is read inside the `respond` closure, and the revision is published after the commit while the mutex is still held. Every other bump (pause, low space, provisioning, configuration) takes the same mutex, so no answer can carry a revision at or above a suspension's listing revision before the suspension has committed. Suspend, resume, remove and every `QuotaUpdate::Changed` publish this way.
- **One gate.** `Directory::visit` admits the tracked boot identifier, or makes a new one tracked when the old one is not live. "Live" means a request in progress (a parked long poll counts) or an answer sent less than `ENFORCEMENT_FALLBACK` (310 s) ago. Any other boot identifier is refused with 409 `conflict`.
  - A refused request is still recorded as a report, marked `accepted: false`. A drain in progress therefore fails at once with `GateChanged`.
  - A refused request never becomes the tracked gate. It is never the report the next pause starts from (`last_accepted_report`), and it acknowledges nothing.
- **Enforcement.** Each suspension made in this epoch gets a listing record (did, generation, suspension, rev). A suspension in the store at start has no record and counts as listed by revision 1. It is `enforced` when either of these holds:
  - the tracked gate has reported holding a revision at or above that listing revision in this epoch (its `after`);
  - the clock's monotonic reading is at least 310 s past the later of the start and the last answer sent.

  Resume and removal delete the record, so a poll after a resume cannot mark the ended suspension, and a later suspension starts at `enforcing`. Nothing is stored. The time an answer is sent is recorded when the answer is built. That is at or after the poll's arrival, so no lease outlives it by more than 300 s.
- `Clock` gains `monotonic()`. `SystemClock` uses `Instant`. `ManualClock` returns its seconds as a duration, so tests control the fallback, and it saturates if set backwards.

### Quota measurer ([quota.rs](../../../crates/stratum-controller/src/quota.rs))

- One task measures one pod at a time. It reads (did, generation) under the core lock, walks with no lock held on a `spawn_blocking` worker, then records under the core lock and the directory reservation.
- Rounds cover every listed member, and the next round starts `MEASURE_INTERVAL` (60 s) after the previous one ended. A queue measures a pod right after the reconciler provisions it or a repair succeeds.
- A walk over 90 s logs a warning. A failed walk records nothing. A walk under way at shutdown stops, which is also a failure and records nothing.
- `over_quota` comes from `Config::is_over_quota`. A flag change publishes a revision; the store audits it.
- `ServeOptions::with_measure_interval` exists for tests.

### Pod data, one definition ([poddata.rs](../../../crates/stratum-controller/src/poddata.rs))

- `is_pod_entry(name, pk)` matches exactly `pk`, or `pk` followed by `.` and a non-empty suffix.
- Every use opens `<root>/pods` once (`O_NOFOLLOW | O_DIRECTORY`) and works relative to descriptors with `statx`/`openat`/`unlinkat`, never following a link:
  - `presence` (the `pod_data_present` test) fails closed: an unreadable root or `pods/` counts as `Present`, as does an entry of any type with a matching name;
  - `measure` sums regular files only, and counts a file with `nlink > 1` once by (dev, ino);
  - `delete` (purge) removes trees by descriptor. It refuses to cross a mount, comparing the `statx` mount ID and falling back to the device. It checks the opened directory's (dev, ino) against what it examined, and unlinks a link that was swapped in rather than following it.
  - `entry_names` (archive) lists the member's top-level entries.
- `invite` and `redeem` now call `presence`, replacing wave 1's fail-closed `PodData::Present`. A node without pods passes `Absent`, since no pod data can exist there.

### Archive and `verify-archive` ([archive.rs](../../../crates/stratum-controller/src/archive.rs), [podarchive.rs](../../../crates/stratum-controller/src/podarchive.rs))

- The archive is `<backup_dir>/archive-<unix time>-<8 hex>/`, staged in `.staging-archive-…`. Boot's stale-staging cleanup now accepts that prefix too. It holds exactly two files:
  - `pod.tar.zst.age`: `podarchive::write_member`, the same tar, zstd and `age` code a backup uses, holding `pods/` and the member's entries;
  - `manifest.json`: a NIP-78 event signed by the node, whose content is an `ArchiveManifest {format: "stratum-member-archive", format_version: 1, node_did, member, generation, suspension, created_at, entries, bytes, archive: {name, sha256, size}}` with `deny_unknown_fields`.
- The reference is the manifest event's ID.
- `podarchive::extract_into` generalises extraction with a `Sink` (a directory, or `Discard`) and a `Scope` (`Whole`, or `Member(pk)`, which refuses any entry outside `pods/` and the member's pod data).
- `verify_archive`, run by `stratumd verify-archive --archive --identity-file --expect-node-did [--member]`, checks in order:
  1. the listing is exactly the two files;
  2. the manifest's signer and format, and the member if one is named;
  3. one read of the ciphertext through a hashing reader into `extract_into(Discard, Member)`, which checks a complete authenticated stream, Step 2's limits and the counts;
  4. that the file's length equals the manifest's size, and that every byte of it passed through the decryption with the manifest's SHA-256, so nothing appended after the `age` stream goes unchecked.

  Nothing is written to disk.

### Purge and the shared state lock ([purge.rs](../../../crates/stratum-controller/src/purge.rs), [statelock.rs](../../../crates/stratum-controller/src/statelock.rs))

- **The lock.** `StateLock` takes a non-blocking exclusive `flock` on `<parent>/.<state dir name>.lock`, created `0600` with `O_NOFOLLOW` and never removed. Three commands hold it:
  - `serve` takes it before boot touches anything (after the E1.1 loopback refusal) and holds it until `ServerHandle::wait` has seen every listener and background task stop (`BootError::StateLocked`);
  - `restore` takes it before the destination check (`RestoreError::StateLocked`);
  - `purge` takes it for its whole run (`PurgeError::StateLocked`).
- **Purge.** `PurgeRun::begin` takes the lock, opens the store and calls `begin_purge(did, now, Operator)`. The store checks the state, the grace and the clock against the audit log, then appends `purge.begun` or resumes. `basis()` is what `stratumd purge` prints before deleting. `finish` runs `poddata::delete`, which syncs `pods/` after the last unlink, then `finish_purge`, which appends `purge.done`. `finish_with` takes a `ControlFlow` hook at five stages (`Begun`, `Listed`, `Removed(name)`, `Emptied`, `Synced`) for the kill-point and link-swap tests.
- **The command.** `stratumd purge --state-dir --pod-data-dir --member <did>` prints these lines:
  - `purge <did> generation <n>`, with ` (resuming an interrupted purge)` when resuming;
  - `rests on archive <ref>`, `rests on archive waived by <did>`, or `rests on cancelled while reserved; no archive applies`;
  - one `deleted pods/<entry>` per entry;
  - `purged …; backups and archives still hold their copies`.

### Restore ([restore.rs](../../../crates/stratum-controller/src/restore.rs))

- `RestoreReport` and `VerifyRestoreReport` gain `members: Vec<MemberSummary>` (did, state, generation), sorted by key.
- `stratumd restore` and `verify-restore` print:
  - `members <n>`;
  - one `member <did> <state> generation <n>` per member;
  - `membership is as the backup held it: re-apply any later suspension or removal before starting the gate`.
- `verify_restore_with_pods` checks the pods of every listed member, `suspended` included.

### Repair and the reconciler

Repair refuses `!may_provision()` (`cancelled`, `suspended`, `removed`) with 409 before the writer lock and again under it, so no pod call is made. The reconciler acts only on `reserved` members, and the store refuses to mark a suspended or removed member provisioned.

## Wire behaviour other crates depend on

- **Directory answer** (gate engineer): `members: [{"pk": "<64 hex>", "state": "provisioned"|"active"|"suspended", "over_quota": false|true}]`. `over_quota` is always serialised. No `removed`, `cancelled` or `reserved` members. No other field changed.
- **Second gate**: `GET /internal/v1/directory` from a boot identifier other than the tracked one, while that gate is live, is `409 {"error":{"code":"conflict","message":"another gate is connected to this node"}}`. No lease is renewed. The Step 2 gate treats any non-200 as a protocol failure and backs off, so it needs no change.
- **`suspend`**: `{"state":"suspended","enforcement":"enforcing"|"enforced","directory_rev":<n>,"suspension":<n>}`. The core type, unchanged.
- **`resume`**: `{"state":"provisioned"|"active"}`.
- **`archive`**: `{"directory":"<absolute path>","entries":<n>,"bytes":<n>,"manifest":"<64 hex event id>"}`.
- **`remove`** (client engineer, brief item 10): `{"did":"did:nostr:<hex>","state":"removed","purge_not_before":<unix>,"archive":"<64 hex>"|"waived","other_members_grants":"untouched"}`.
  - This is the core `RemoveResponse` with two extra members, `did` and `other_members_grants`. `RemoveResponse` ignores unknown members, so it still parses.
  - The client can print "other members' grants to <did> are untouched" from these fields.
- **`GET /api/v1/members/{pk}`**: `MemberView`. `enforcement` is `null` unless the member is suspended. `archive` is the claim of the current suspension; after removal it is the archive the removal relied on.
- **Error codes**: 403 `suspended` on `redeem` and `confirm`; 409 `pod_data_present` on invite and redeem; 409 `archive_required` on remove.

## Expectations and their tests

Test files: lifecycle [e3a_lifecycle.rs](../../../crates/stratum-controller/tests/step2/e3a_lifecycle.rs), quota [e3a_quota.rs](../../../crates/stratum-controller/tests/step2/e3a_quota.rs), archive [e3a_archive.rs](../../../crates/stratum-controller/tests/step2/e3a_archive.rs), purge [e3a_purge.rs](../../../crates/stratum-controller/tests/step2/e3a_purge.rs), restore [e3a_restore.rs](../../../crates/stratum-controller/tests/step2/e3a_restore.rs). Unit tests are in the modules named.

| ID | Controller part | Tests |
|---|---|---|
| E3a.1 | Suspend from every state. Audit of actor, target, generation, operation and the remembered state. The revision is published at once and lists the member as suspended. Refusals record nothing. | `e3a_1_suspend_from_every_state`. The audits of resume, remove, archive and quota changes are asserted in the E3a.7, E3a.17, E3a.16 and E3a.21 tests; purge records in E3a.18. |
| E3a.2 | Acknowledgement, the ended suspension, the second suspension, the second gate, the fallback, the delayed answer with a parked poll, and restart after commit before any poll. | `e3a_2_enforcement_with_a_scripted_gate`, `e3a_2_delayed_answer_and_a_parked_poll`, `e3a_2_restart_after_commit_before_any_poll`; unit tests `e3a_2_a_second_gate_is_refused_while_the_first_is_live`, `e3a_2_enforcement_follows_acknowledgement_or_the_fallback`, `e3a_2_after_a_restart_enforcement_waits_for_a_poll_in_the_new_epoch` (directory.rs). |
| E3a.3 | The admission routes: an exact resend, a stale resend and a fresh request by a suspended key are 403 `suspended`; `operation` stays readable. | `e3a_3_admission_routes_refuse_a_suspended_key_first`. A mutation check (the check disabled) makes it fail with the stored 200. |
| E3a.7 | Resume to `active` and to `provisioned`, audited, published, the number kept. | `e3a_7_resume_returns_to_the_remembered_state` |
| E3a.8 | Restart, and three restore fixtures (suspended; resumed to `provisioned`; resumed to `active`), each checking the printed members, the first directory and the pod data. | `e3a_2_restart_after_commit_before_any_poll`, `e3a_8_suspension_and_resumption_survive_backup_and_restore` |
| E3a.9 | A backup from before a suspension, a removal and a purge restores exactly; restore and `stratumd verify-restore` print every member. | `e3a_9_restore_reinstates_the_membership_the_backup_held` |
| E3a.10 | A suspended member holds its slot; removing one frees it. | `e3a_10_a_suspended_member_holds_its_slot`. The store engineer's race test covers the store side. |
| E3a.16 | Refused unless suspended and enforced; 409 during a backup and during another archive (a backup is 409 during an archive); a write held across the pause delays it; exactly two files; only that member's data; `verify-archive` and its refusals (a changed byte, truncation, bytes appended after the stream, another signer, another member, an extra file); an archive manifest is not a backup manifest; the archive staging name is cleaned at boot. | `e3a_16_archive_of_an_enforced_suspension`, `e3a_16_archive_is_refused_while_enforcing_or_quiescing`, `e3a_16_verify_archive_refusals`; unit tests `a_member_scope_admits_only_that_members_pod_data` (podarchive.rs), `an_archive_manifest_is_not_a_backup_manifest` (restore.rs), `staging_names_match_exactly` extended (boot.rs) |
| E3a.17 | `archive_required`, the waiver audited, `purge_not_before`, invitations revoked, the grants statement, dropped from the directory, data kept; archive, resume, write, suspend, remove is refused. | `e3a_17_remove_needs_an_archive_or_a_waiver`, `e3a_17_an_archive_from_an_earlier_suspension_does_not_count` |
| E3a.18 | Deletes exactly that key (directory, `.acl`, `.meta.json`) and not B's or the name neighbours `<pk>x/` and `<pk>0.acl`. Refuses a suspended member, an unknown key, a time inside the grace (also after the grace was set to 0 after removal), a clock behind the audit log, and while `serve` holds the lock; while purge holds it, `serve` and `restore` are refused. Each kill point finishes on rerun with one `begun` and one `done`. A swapped-in link and an inner link are not followed. Mounts are not crossed. The command's output. | `e3a_18_purge_deletes_exactly_that_key`, `e3a_18_purge_refusals_and_the_shared_lock`, `e3a_18_purge_refuses_a_clock_behind_the_audit_log`, `e3a_18_each_kill_point_finishes_when_run_again`, `e3a_18_a_symlink_swapped_in_is_not_followed`, `e3a_18_a_nested_mount_is_not_crossed` (ignored here, see below), `e3a_18_the_purge_command`; unit tests `deletion_stops_at_a_mount_point`, `pod_entry_names_match_exactly` (poddata.rs), `the_lock_has_one_holder` (statelock.rs) |
| E3a.19 | A removed member's data is intact after the grace with no purge run. Repair refuses suspended and removed members with no pod call. The writers of the pod data path are reviewed below. | `e3a_18_purge_deletes_exactly_that_key` (first assertion), `e3a_19_repair_refuses_suspended_and_removed_before_the_pod_call` |
| E3a.20 | 409 `pod_data_present` before purge; re-admitted afterwards under generation 2 with an empty pod; a generation 1 operation ID is 409 in generation 2; data appearing between issue and redemption is 409; a cancelled key with no pod data is admitted without a purge. | `e3a_20_readmission_after_purge` |
| E3a.21 | Size with a hard link, an outside link, a hidden file, a metadata sibling and prefix neighbours; over the limit, then published and audited; the other tenant unaffected; a failed walk does not clear the flag; deletion clears it; a limit of 0 never sets it; a restart keeps it; a pod is measured right after provisioning. | `e3a_21_measurement_and_the_over_quota_flag`, `e3a_21_a_pod_is_measured_right_after_provisioning`. A stale generation is store-level (wave 1's `lifecycle.rs`); the controller reads the generation before the walk. |
| E3a.25 | Unsigned 401 and stranger 403 on every new route; an exact resend and a re-signed resend return the same bytes and record nothing; another action, member or body is 409; the read is never stored and is current; the archive resend is answered before the work. Another generation is in E3a.20. | `e3a_25_routes_need_the_administrator_and_bind_operation_ids`, `e3a_25_an_archive_resend_is_answered_before_the_work` |

Not mine: E3a.4 to E3a.6 and E3a.11 to E3a.15 are the gate, the client and end to end. E3a.22 and E3a.28 are host trials, not run. E3a.23, E3a.24, E3a.26 and E3a.27 belong to the shared crates or the gate.

**E3a.19, every writer of the pod data path in this crate.** Only two code paths write under the pod data root:

- `restore`, which installs into an empty destination;
- `poddata::delete`, called only by `PurgeRun::finish`, which holds the state lock with the node stopped.

The measurer, archive, backup, `presence` and `verify-restore` only read. The reconciler and repair write only through the pod server's provisioning route. No background task deletes anything.

## Review findings for this crate

| Finding | Answer |
|---|---|
| D01 | One tracked gate, any other refused while it is live; the second gate acknowledges nothing (`e3a_2_enforcement_with_a_scripted_gate`, unit test). |
| D02 | The fallback counts from the sending of the last answer, on the monotonic clock (`e3a_2_delayed_answer_and_a_parked_poll`). |
| D03 | After a restart, every stored suspension counts as listed by revision 1: `enforcing` until a poll naming the new epoch, or 310 s from the start (`e3a_2_restart_after_commit_before_any_poll`). |
| D04 | Accepted limit: restore reinstates exactly what the backup held and prints every member (`e3a_9_…`). |
| D06 | Records are keyed by (did, generation, suspension) and dropped on resume and removal. |
| D07 | `redeem` and `confirm` refuse a suspended key before the stored-response lookup, stale resends included (`e3a_3_…`). |
| D09, D10 | Archive does not rely on `enforced` alone: it also pauses, waits for drained and untainted, and checks again after reading (`e3a_16_…`, held write). The gate's re-test after the body is the gate engineer's. |
| D22 | Purge is offline under the one lock `serve`, `restore` and `purge` share (`e3a_18_purge_refusals_and_the_shared_lock`). |
| D23 | Deletion by descriptor relative to one opened `pods/`, no link followed, no mount crossed, the opened directory checked against what was examined (`e3a_18_a_symlink_swapped_in_is_not_followed`, `deletion_stops_at_a_mount_point`). |
| D24 | `purge.begun` before and `purge.done` after the sync; resumable at every kill point (`e3a_18_each_kill_point_finishes_when_run_again`). |
| D25 | The grace is fixed at removal by the store; setting it to 0 later does not shorten it (`e3a_18_purge_refusals_and_the_shared_lock`). |
| D26 | The archive is bound to the generation and suspension read before the pause; a stale one is refused (`e3a_17_an_archive_from_an_earlier_suspension_does_not_count`). |
| D27 | The manifest holds counts, bytes and the ciphertext hash and size; `verify-archive` checks them all, with no per-entry hash, as the contract settles. |
| D28 | The waiver is stored and audited with who waived it; purge prints it first (`e3a_17_remove_…`, `e3a_18_the_purge_command`). |
| D29 | Repair refuses suspended and removed members before any pod call. A tenant's own `DELETE` is the gate's. |
| D35 | `pod_data_present` is tested at issue and again at redemption, under the core lock that serialises every membership change (`e3a_20_…`). |
| D36, D37, D48 | Store-level (wave 1); the controller tests assert the generation in audit records and the slot rule. |
| D38 to D41 | The quota is soft; one walk at a time, with no lock held, the interval counted from the end of a round; the one size definition; the generation read before the walk, failures recording nothing, the flag kept over a restart (`e3a_21_…`). E3a.22's million-file host trial is not run. |
| D42, D43, D45 | The gate's side. The controller publishes `over_quota`. |
| D44 | Not adopted, as the contract settles. |
| D52 | Three restore fixtures (`e3a_8_…`). |
| D53 | The client's. |
| D54 | The read is never stored and is current (`e3a_25_…`). |
| D55 | Audits of every act asserted (see E3a.1). |

## Step 1 and Step 2 tests changed

| Test | Change | Why |
|---|---|---|
| `acceptance/identity.rs` `e1_11_concurrent_start_agrees_on_one_key` | Exactly one of two simultaneous starts wins; the other is `BootError::StateLocked` and created nothing; after the winner stops, the other starts with the same DID and the claim works. | E3a.18: `serve`, `restore` and `purge` share one exclusive lock. Two `serve` processes on one state directory can no longer run together. The E1.11 guarantee (one key, one DID, one token) is still asserted. |
| `acceptance/config.rs` `e1_4_racing_applies_across_two_servers_produce_one_revision` → `e1_4_a_second_controller_on_one_volume_is_refused` | The second server is refused with `StateLocked`, creates nothing, and the first still applies. | The same rule. Racing applies on one server is the test above it, unchanged; the store's serialisation across handles is tested in `stratum-store`. |
| `step2/directory.rs` `e2_14_epoch_immediate_answer_and_long_poll`, `e2_14_restart_gives_a_new_epoch`, `directory_lists_provisioned_and_active_members_only` | Each listed member now also has `"over_quota": false`. | Wire shapes, Directory: "Each member carries `over_quota`". |
| `step2/directory.rs` `e2_14_long_poll_and_kept_alive_connection_outlive_the_head_deadline` | Uses the boot identifier of the gate that polled first, not a second one. | E3a.2: one gate; a second while the first is live is refused. |
| `step2/backup.rs` `k01_gate_change_after_the_drain_fails_the_backup` | The late report from a restarted gate (another boot identifier) is now answered 409, not 200. The backup still fails 503 `gate_unavailable`, as before. | E3a.2. A refused report still fails the drain, so the K01 guarantee holds. |

## Contract questions

Each is decided by the trust boundary and the simpler mechanism, and implemented as described.

1. **What "live" means for the gate, and the status of a refusal.** Live means a request in progress, or an answer sent less than 310 s ago: the same window as the fallback, so a gate whose lease might still run is never replaced. A refusal is 409 `conflict`. **Consequence: a gate that restarts with a new boot identifier is refused for up to 310 s after the old one's last answer**, and answers 503 `lease_expired` meanwhile. The alternative, accepting the new gate at once, would let enforcement be claimed while the old gate might still hold a lease. The lead may prefer a shorter window, at the cost of D01's guarantee.
2. **Where the state lock lives.** `<parent>/.<state dir name>.lock`, beside the state directory, because a restore needs the directory itself absent or empty and renames onto it. In the deployment the state directory is `/var/lib/stratum/state` on the `state` volume mounted at `/var/lib/stratum`, so the lock is on that volume in every container. Deploy must keep that layout for `purge` and `restore` (see below).
3. **The extent of "pod data".** Presence and purge count an entry of any type whose name matches: a link or directory named `<pk>.x` is pod data, removed as a link or a tree and never followed. The measurement counts regular files only. The contract says "regular files"; counting every matching name is the fail-closed reading for presence, and purge must remove what blocks re-admission.
4. **Archive manifest signing.** The signer offers only the backup-manifest purpose (`stratum/backup-manifest/v1`). The archive manifest is signed with it and distinguished by `format: "stratum-member-archive"` and its own `deny_unknown_fields` fields; a unit test shows restore refuses it. A dedicated purpose is listed under "Needed from shared crates".
5. **Where archives go.** `<storage.backup_dir>/archive-<time>-<8 hex>/`, beside backups, staged and cleaned like them. The contract names no place.
6. **The archive's refusal codes.**
   - Not suspended, and not enforced: both 409 `conflict`.
   - No recipient: 409 `backup_refused`, not recorded, because the archive has no refusal operation.
   - Backup or archive running: 409 `conflict`.
   - Drain failed: 503 `gate_unavailable`.
7. **The `remove` answer** adds `did` and `"other_members_grants": "untouched"` to the core `RemoveResponse` (brief item 10).
8. **The lifecycle routes need pods** (503 `pod_unavailable` otherwise). On a node without pods, `GET` reports a suspension as `enforced`, because no gate exists to admit anyone.
9. **The time an answer is "sent"** is recorded when the answer is built. That is no earlier than the poll's arrival, so the 300 s + 10 s derivation holds.
10. **When purge prints.** It prints after the store has appended `purge.begun` and before deleting. The store decides the refusals and the begin in one transaction, so nothing is printed for a refused purge.
11. **The archive reference in `MemberView`** is the current suspension's claim, or after removal the archive the removal relied on.
12. **`Clock::monotonic`** is a new required method on the controller's public `Clock` trait (unpublished crate; no implementation outside it).
13. **A measurement under way at shutdown stops** and records nothing, so a long walk does not hold up `ServerHandle::wait`.
14. **When `serve` releases the lock.** It is released explicitly when `ServerHandle::wait` returns, after every listener and background task has stopped, rather than when the last reference to the server state is dropped. A full run once found the lock still held just after a test node stopped; with the explicit release, five further runs of both integration suites were clean.

## Needed from shared crates and other owners

- **`stratum-signer`:** a signing purpose for archive manifests distinct from backup manifests (for example `stratum/member-archive/v1`), with its verifier. Until then the format string separates them (question 4).
- **`deploy/` (image and Compose):** the lock file is created in the state volume's root, `/var/lib/stratum`. In `deploy/Dockerfile` the node image copies `/vol/state` to `/var/lib/stratum` with `--chown=65532:65532`, and a named volume takes that ownership on first use, so UID 65532 can create the file and no change is needed. A volume created some other way (a bind mount, or one made before this image) must have its root owned by 65532, or `serve`, `restore` and `purge` refuse to start. Deploy also needs the `purge` service the contract describes. Run `stratumd purge --state-dir /var/lib/stratum/state --pod-data-dir /var/lib/stratum-pods --member <did>`, with the `state` volume at `/var/lib/stratum` (so it shares the lock file with `serve` and `restore`) and the pod data volume read-write, without network. The controller's pod data mount stays read-only.
- **Gate:** read `over_quota` as `#[serde(default)]` and `state` as `DirectoryMemberState`. A 409 on the directory is a second-gate refusal, retried with backoff.
- **Client:** the `remove` fields above; exit codes for `suspended`, `archive_required` and `pod_data_present`.

## Test counts

`STRATUM_TEST_POD_SERVER` was set to the pinned pod server binary for all runs.

| Target | Passed | Failed | Ignored |
|---|---|---|---|
| unit tests (`src/lib.rs`) | 31 | 0 | 0 |
| `stratumd` unit tests (`src/main.rs`) | 0 | 0 | 0 |
| `acceptance` (Step 1) | 85 | 0 | 0 |
| `real_pod` | 2 | 0 | 0 |
| `step2` (Step 2 and Step 3a) | 63 | 0 | 1 |
| doc tests | 2 | 0 | 0 |
| **Total** | **183** | **0** | **1** |

The Step 3a tests within those counts: 27 integration tests (lifecycle 10, quota 2, archive 5, purge 8 of which 1 ignored, restore 2) and 8 unit tests (directory 3, poddata 2, statelock 1, podarchive 1, restore 1), plus archive names added to boot's staging-name test. The `step2` and `acceptance` suites were run five times in a row after the last code change with no failure. One race in my own archive test (sleep-based timing) was replaced by waiting for the gate to see the pause. A mutation check (D07's suspended-key check disabled) made `e3a_3_…` fail with the stored 200, as it should.

## Gate output (final run, read)

Run after the last edit, with `CARGO_TARGET_DIR=<controller target>` and `STRATUM_TEST_POD_SERVER` set to the pinned pod server binary.

`cargo fmt -p stratum-controller -- --check`: exit 0, no output.

`cargo clippy -p stratum-controller --all-targets --locked -- -D warnings`: exit 0.

```
    Checking stratum-controller v0.1.0-alpha.3 (…/crates/stratum-controller)
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 2.56s
```

`cargo test -p stratum-controller --no-fail-fast`: exit 0.

```
     Running unittests src/lib.rs
test result: ok. 31 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.32s
     Running unittests src/main.rs
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
     Running tests/acceptance/main.rs
test result: ok. 85 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 2.50s
     Running tests/real_pod/main.rs
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.83s
     Running tests/step2/main.rs
test result: ok. 63 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 4.64s
   Doc-tests stratum_controller
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.71s
```

`RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-controller --no-deps`: exit 0.

```
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 1.88s
   Generated …/doc/stratum_controller/index.html and 1 other file
```

`stratumd purge --help` and `stratumd verify-archive --help` were read. Their long text sits in clap strings, so it shows without markdown, in the style of the existing commands.

## Unfinished

- `e3a_18_a_nested_mount_is_not_crossed` runs the `stratumd purge` binary inside `unshare -rm` with a tmpfs mounted in the pod. **This container forbids `unshare -rm`, so the test is `#[ignore]`d and was not run.** Run it on the target host with `cargo test -p stratum-controller --test step2 -- --ignored e3a_18_a_nested_mount`; it fails, not skips, where namespaces are forbidden. Here the mount refusal is covered by the unit test `deletion_stops_at_a_mount_point`, which drives the same `remove_entry` against `/proc`.
- Host trials E3a.22 (a million-file pod measured during a suspension) and E3a.28 were not run, as instructed.
- No `cargo package`, Docker or SSH.
