# Step 2 review fixes: controller and store

These fixes cover findings K01, K03, K04, K08, K10, K11, K12 and K17 from `docs/expectations/step-2-code-review.md`. That review was made at commit 9137098. These changes were made on top of 9fecb6b, and the line numbers were checked against that code.

Every claim was true in the current code. For each finding a test was written first, run, and seen to fail in the way the review describes; the fix came after that. Nothing is committed. Only files under `crates/stratum-controller` and `crates/stratum-store` were edited, plus this report.

## Wire, contract and API effects (read first)

| Finding | Effect visible to a caller |
|---|---|
| K01 | **New cause of 503 `gate_unavailable`** on `POST /api/v1/backup`. Status and code are unchanged from E2.23's set. The message is the reason, for example `the gate's boot identifier changed during the pause`, `the gate reported itself tainted` or `the gate stopped reporting itself drained`. The client needs no change. |
| K04 | **New refusal from `stratumd verify-restore`.** Without `--pod-data-dir` it exits non-zero and prints `stratumd: error: verify-restore failed: the backup has pods: pass --pod-data-dir with the restored pod data directory to verify them`. That line is put together from the code, not observed: `main.rs:313` prints `{err:#}`, which includes the cause after the `verify-restore failed` context, and the library test checks the cause text. The binary was not run against a pods backup. The e2e suite (`stratum-e2e/tests/e2e/backup.rs`) and `deploy/README.md` already pass the flag. New public variant `VerifyRestoreError::PodDataDirRequired`; the enum is `#[non_exhaustive]`, so the addition is additive. |
| K08 | **New 409 `conflict`** (`operation id was used for a different request`) when an operation ID already used for revoke, cancel or repair is reused against another invitation or member. Before the fix, that request got the first target's stored 200. A re-signed retry against the same target still replays. |
| K17 | `HEAD /internal/v1/directory` on `gate.sock` is now **405 `method_not_allowed` with `Allow: GET`**; before, it was 200 and recorded a report. The gate sends only `GET` (`stratum-gate/src/poller.rs:55`), so the gate is unaffected. Other methods on that path still get 404 from the existing fallback. |
| K10 | A pod archive with more than 10,240 bytes, or any non-zero byte, after the end of the tar stream is refused as `PodArchiveError::Malformed`. The archives this crate writes end in 1,024 zero bytes, so they are unaffected; the existing restore tests pass. |
| K03, K11, K12 | No wire change. A repair that waited behind a cancel now gets the 409 a cancelled member already got. |
| Test API | New `ServeOptions::with_backup_hook` (test-only, like `with_backup_fault`). New `BackupError::GateUnavailable(String)`; the enum is `#[non_exhaustive]`. |

No store schema change and no new dependencies.

## Per finding

### K01: gate re-checked after the archive (CONFIRMED)

**Claim.** In `api/admin.rs` `backup`, the gate identity that `wait_drained` returned was thrown away. Nothing looked at gate reports between the drain and `record_backup`. The claim is true.

**Test.** `tests/step2/backup.rs::k01_gate_change_after_the_drain_fails_the_backup`.
- The test drives gate A by hand on `gate.sock`: it polls, long-polls until the pause, then reports drained.
- At `BackupStage::Rename` (every file staged, before the rename), a backup hook sends one late report. There are three cases: a new boot id that reports tainted, gate A tainted, and gate A no longer drained.
- Each case must give 503 `gate_unavailable`, an empty backup directory (no staging directory left either), no new audit record, and `pod_writes` back to `open`.
- Before the fix, the first case returned 200 with a recorded backup, which is the review's scenario.
- The hook makes the test deterministic: the report arrives at a known point, not by racing the archive.

**Fix.**
- `Directory::still_drained(gate, paused_rev)` reads the latest report. It returns `GateChanged`, `Tainted` or the new `NoLongerDrained` unless the report comes from the gate that drained, has applied `paused_rev` or later, is drained and is not tainted.
- `backup::create` calls it through `Sources::still_quiet` after every file is staged and synced, and before the rename. A failure is `BackupError::GateUnavailable`, which `admin.rs` maps to 503 `gate_unavailable`.
- The staging guard removes the directory, so nothing is ever published under its final name. The alternative was to check after `create` and delete the published directory; it was not used, because it would briefly expose a complete backup.
- The pods half of `backup` moved into `backup_with_pods` to stay under the line limit.
- Unit test: `directory::tests::still_drained_checks_the_latest_report` (8 cases).

**Remaining window.** The re-check sees only reports that have already arrived. Suppose gate A drains and then dies during archiving, and its replacement has not yet polled when the check runs. The latest report is still A, drained and clean, and the backup is published. So what remains is a gate change that has not been reported by the time of the check.

The practical exposure is small:
- A reported drained, so it held no write permit and had no write in flight.
- A replacement's first directory answer is `pod_writes=paused`.

What the fix closes: every gate change or taint reported between the drain and the end of the archive. Those were the cases the review described: the replacement reports, or A reports tainted or not drained.

### K03: rollback for a failure after the pod renames (CONFIRMED)

**Claim.** `install_pods` ran `remove_dir(staged)` and `sync_dir(pods)` with `?` after every entry had moved, and `commit`'s `?` then skipped the rollback. The claim is true.

**Test.** `restore::tests::failure_after_the_pod_renames_rolls_back_the_pods`.
- The pod-directory sync fails through a new seam (`sync_pods`, separate from `sync_parent`, so the A21 test keeps its meaning).
- Before the fix, `.server` and `pods` were left in the destination.
- After the fix, the destination is empty, the state destination is untouched, and the state is still staged.

**Fix.**
- One helper, `roll_back_pods`, removes every installed entry and then syncs the destination, both best effort.
- It is used for a failed rename, for a failure in the tail (staging removal or sync), and for a failed state install in `commit`.
- A failed rename used to move entries back into staging. Now they are removed, like the other two paths. Staging is removed by its guard in every case, so nothing is lost.
- A retry starts from an empty destination (`check_pod_destination`).

### K04: `verify-restore` without `--pod-data-dir` (CONFIRMED)

**Claim.** With no `--pod-data-dir`, the member loop was skipped and `verified` was printed. The claim is true.

**Test.** `tests/step2/restore.rs::k04_verify_restore_without_the_pod_data_dir_is_refused`.
- It restores a backup with pods, deletes the pods, and runs verify without the directory.
- Before the fix this returned `Ok`, the review's scenario.
- After the fix it returns `PodDataDirRequired`, and the message names the flag. With the flag, `PodMissing` is reported.

**Decision.** The refusal uses both sources the command has. Without the flag, verify is refused if the backup manifest has a `pod_archive` (format 2) **or** the restored store holds a `provisioned` or `active` member.
- The manifest check covers a pods backup taken before any member was provisioned.
- The member check covers a store that has members whatever the manifest says.
- A Step 1 store (schema 1) reports no members, and Step 1 backups are format 1, so Step 1 verify is unchanged. The Step 1 acceptance suite passes.
- Only the manifest branch has an integration test. A format-1 backup with members is refused by restore (`PodArchiveMissing`), so that state cannot be built through the public API.

### K08: an operation ID is bound to its target (CONFIRMED)

**Claim.** `mutation::check` compared actor, body digest and action, but not the target in the path. The claim is true.

**Test.** `tests/acceptance/membership.rs::k08_operation_id_reused_on_another_target_is_a_conflict` (store level).
- It revokes I1 with operation ID `r1`, then revokes I2 with the same ID and body.
- Before the fix, the second call returned I1's stored response and I2 stayed `issued`.
- After the fix it is `OperationConflict`: I2 is still issued, no row is stored and nothing is audited. A re-signed retry against I1 still replays.
- The same checks are made for `cancel_member` (member A, then B) and for `repair_member`.

**Fix.**
- The target is folded into the existing digest, so the schema does not change.
- `revoke_invitation`, `cancel_member` and `repair_member` bind their own target internally (`invitation:<id>`, `member:<hex>`) through a crate-private `Mutation::bound_to`. The store therefore does not rely on the controller to pass the target.
- For a bound mutation, the replay table stores and compares SHA-256(`stratum-store/operation-target/v1\0` ‖ target ‖ NUL ‖ body digest) instead of the body digest. `check`'s comparison, `record`, and the re-signed-retry insert inside `check` all use the same `fingerprint()`.
- Mutations with no target store the body digest exactly as before, so every Step 1 row and every untargeted Step 2 row is unchanged. The `tests/fixtures/step1.db` upgrade test passes.
- The value is still 32 bytes, so the column `CHECK` holds.
- The audit record carries no digest, so it is unchanged.

**Why not a schema change.** A `target` column would need a migration, and old rows would hold `NULL`. That leaves the same question either way: treat `NULL` as a match, which keeps K08 open for old rows, or as a conflict, which gives the same upgrade behaviour as folding the target in. Folding does the same job with no migration.

**Upgrade note.** A revoke, cancel or repair stored by an earlier build and retried under the same operation ID after upgrading gets 409 instead of a replay. Step 2 is unreleased, so only development stores are affected.

### K10: bounded read after the tar (CONFIRMED)

**Claim.** `io::copy(rest, sink())` was unbounded. The claim is true.

**Test.** `podarchive::tests::trailing_data_after_the_tar_is_refused`.
- An empty tar extracts.
- An empty tar followed by 1 MiB of zeros in the same zstd frame returned `Ok(())` before the fix and is `Malformed` after it.
- An empty tar followed by one `x` byte is `Malformed`.

**Fix.**
- After the tar ends, at most `MAX_TRAILING_BYTES + 1` (10,241) bytes are read. More than 10,240 bytes (one tar record of padding), or any non-zero byte, is `Malformed`.
- Reading to the end of the decoder still makes age authenticate its last chunk.

### K11: symlink check before cleanup (CONFIRMED)

**Claim.** `remove_stale_pod_staging` ran `read_dir` and `remove_dir_all` before the symlink check. The claim is true.

**Test.** `restore::tests::symlinked_pod_destination_is_refused_before_cleanup`.
- The destination is a symlink to a directory that holds `.stratum-restore-0123456789abcdef`.
- Before the fix, that directory was deleted.
- After the fix, the restore is refused with `PodDestinationNotEmpty` and the directory survives.

**Fix.** `check_pod_destination` tests `symlink_metadata(pods)` first and refuses anything that is not a directory itself. Only then does it clean up and list.

### K12: re-read the member under the writer lock (CONFIRMED)

**Claim.** `pass` built `pending` before taking the lock, and `repair` read the member before `blocking_lock()`. Neither read it again. The claim is true.

**Tests** (`tests/step2/reconcile.rs`):

| Test | Setup | Before the fix | After the fix |
|---|---|---|---|
| `k12_repair_queued_behind_a_cancel_makes_no_pod_call` | A failing reconciler call is held at the stand-in for 1.5 s while it holds the lock. A cancel is queued, then a repair. | The repair called the pod server for the cancelled key (503 from the failing stand-in). | 409, no extra provisioning call for the key. |
| `k12_reconciler_skips_a_member_cancelled_while_it_waited` | Two members are reserved and the controller restarts; the first pass lists both. The member not being provisioned is cancelled while the first call runs. | The reconciler called the pod server for the cancelled key (2 calls against 1). | No call. No pod directory for the cancelled key. |

**Fix.**
- `pass` calls `still_reserved` under the lock and skips a member that is no longer `reserved`. A failed read marks the pass for retry.
- `repair` keeps its early refusal, reads the member again after `blocking_lock()`, and uses that read to decide whether to announce a directory change.
- Both tests passed 5 repeated runs. They depend on timing margins (1.5 s stand-in delay against a 300 ms gap).

### K17: HEAD on the directory route (PLAUSIBLE, now CONFIRMED)

**Claim.** In axum 0.8, `get(h)` also serves HEAD. The test confirms it: before the fix, HEAD got 200.

**Test.** `tests/step2/directory.rs::k17_head_on_the_directory_is_refused_and_not_recorded`.
- It asserts 405 and `Allow: GET`.
- It also shows, through a backup, that no report was recorded:
  1. Gate A's long poll is recorded.
  2. A HEAD names gate B.
  3. A backup is started and A reports drained.
- With the 405 assertions disabled, the pre-fix code failed this second half: the backup returned 503 `the gate's boot identifier changed during the pause`, because the HEAD had recorded B.
- After the fix the backup returns 200.
- The test waits 300 ms so that A's long poll is recorded before the HEAD.

**Fix.**
- `get(directory).head(head_refused)`. `head_refused` answers 405 `method_not_allowed` with `Allow: GET` and the usual security headers.
- New `ApiError::method_not_allowed`.
- The lead asked for 405. Other methods on that path still get 404 from `method_not_allowed_fallback(not_found)`. That inconsistency was left alone because the brief named HEAD only.

## K09 and K16: unchanged, observations only

- **K09 (provisioning timeout releases the lock).** Behaviour unchanged. A cheap mitigation would be to have the backup refuse with `gate_unavailable` if a provisioning call timed out in the last N seconds. That would be a controller-side counterpart of the gate's taint, using an `Instant` in `Pods` set by `provision_one` and `repair` on `PodError::Timeout`. It would not prove the pod server stopped, only widen the margin, so it is described here and not made.
- **K16 (dropped handler leaves the backup running).** Behaviour unchanged. I found no cheap fix that is clearly correct. Stopping the worker mid-archive would need cancellation checks inside `backup::create`. A backup that finishes and records after the administrator disconnects is consistent, and a resend returns it by event ID.

## Pre-existing behaviour noticed, not changed

- A re-signed retry of a **refused** revoke (stored under `invitation.revoke_refused`) gets 409, not the stored refusal. `revoke_invitation`'s check compares the action `invitation.revoked` first. A resend by event ID still gets the stored refusal.
- `repair` makes its pod call before the store's replay check. A re-signed retry of a finished repair therefore calls the pod server again; the call is idempotent. With K08, an operation ID reused against another member still causes one pod call for that member before the store refuses with 409. That call is an ordinary, idempotent provisioning of a member that holds a slot.

## Gates

All gates were run with `CARGO_TARGET_DIR=<target dir>` and `STRATUM_TEST_POD_SERVER=<pod server binary>`, for `-p stratum-controller -p stratum-store`:

| Gate | Result |
|---|---|
| `cargo fmt -p stratum-controller -p stratum-store -- --check` | clean |
| `cargo clippy -p stratum-controller -p stratum-store --all-targets --locked -- -D warnings` | clean |
| `cargo test -p stratum-controller -p stratum-store --locked --no-fail-fast` | exit 0 (counts below) |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-controller -p stratum-store --no-deps --locked` | clean |

Test counts:

| Suite | Passed |
|---|---|
| controller lib | 23 |
| controller acceptance | 85 |
| controller `real_pod` | 2 |
| controller `step2` | 37 |
| store lib | 9 |
| store acceptance | 96 |
| store permissions | 1 |
| doctests | 1 + 2 + 3 |

Not run, as instructed: workspace-wide commands and the `stratum-e2e` suite. The K04 change affects the e2e restore path only if the flag were missing, and the e2e restore passes `--pod-data-dir`.
