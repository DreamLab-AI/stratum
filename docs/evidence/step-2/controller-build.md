# Step 2 controller, store and signer: build report

Date: 4 December 2026. Scope: `crates/stratum-controller`, `crates/stratum-store`, `crates/stratum-signer`. Nothing is committed. No other crate was edited.

## Outcome

- Every expectation in my brief is implemented and has a named test: E2.1 to E2.8 (E2.8's controller half), E2.14's controller half, E2.18 to E2.20, and E2.22 to E2.26.
- All four gates pass for the three crates: `fmt --check`, `clippy --all-targets -D warnings`, `test` with `STRATUM_TEST_POD_SERVER` set (308 passed, 0 failed), and `doc --no-deps` with `-D warnings`.
- `real_pod` passes against the real `solid-pod-rs-server`, and fails (does not skip) when the variable is unset.
- No Step 1 test was edited. The Step 1 suites pass unchanged: controller `acceptance` 85, store `acceptance` (Step 1 modules) and signer.
- No `unsafe`. No `unwrap` outside tests. No hand-rolled cryptography or archive parsing.
- The Step 1 database fixture `crates/stratum-store/tests/fixtures/step1.db` is in the tree but **untracked**, because I was told not to commit. Git does not keep its `0600` mode, so the test copies it into a private directory and sets `0600` before opening it. Its SHA-256 (`a14fa530…`) and audit checkpoint (`6:2056409b…`) are pinned in the test. It was written by the Step 1 store code before the schema changed, through a temporary generator test that was then deleted.

## What was built

### `stratum-store`

- **Schema 2 and migration (E2.26).**
  - New tables `invitation` and `member`. `DB_SCHEMA_VERSION` is now 2.
  - `Store::open` migrates a version 1 file in the one immediate transaction it already used for creation. The migration also appends a reserved `store.migrated` audit record, stamped with the latest time already in the chain, because the store has no clock.
  - Any failure rolls the whole migration back.
  - A newer file is still refused, unchanged.
  - `Store::open_read_only` reads a version 1 file without migrating it (`schema_version()` reports 1, and the membership reads return nothing). This lets `restore` check a Step 1 snapshot, and stops `audit verify` writing to the state directory.
  - A fresh file is created as schema 1 plus genesis, then migrated in the same transaction with no migration record. The Step 1 genesis bytes and audit lengths are therefore unchanged.
- **Invitations.** `issue_invitation` and `revoke_invitation`, with the replay check, the administrator check, the audit record (target, subject, expiry, operation ID, outcome) and the stored response, all in one transaction. `invitations()` and `invitation()` read them back. `expired` is derived from `expires_at` when read, never stored.
- **Members.** `member.did` is the primary key, so an identity holds at most one membership. Only the allowed transitions exist:
  - `redeem`: none → `reserved`;
  - `mark_provisioned` (reconciler, idempotent, one audit record) and `repair_member`: `reserved` → `provisioned`;
  - `confirm_member`: `provisioned` → `active`;
  - `cancel_member`: `reserved` → `cancelled`.
  - `record_provision_failure` keeps the last error and is not audited, because otherwise retries would grow the log without bound.
- **Redemption (E2.2, E2.4, E2.5)** is one `BEGIN IMMEDIATE` transaction, in this order:
  1. stored response by event ID;
  2. an existing membership in any state returns that membership and consumes nothing;
  3. the intake switch;
  4. the invitation exists and names the signer, then is issued, not expired, revoked or used;
  5. capacity, counting `reserved`, `provisioned` and `active`;
  6. the writes: invitation consumed, member `reserved` with its operation ID and pod URL, `member.reserved` audit record, and the response stored under the event ID with no operation ID.

  A refusal rolls everything back. Concurrent redemptions are serialised by SQLite, so the capacity count cannot be overtaken.
- New reserved audit actions: `store.migrated`, `invitation.issued`, `invitation.revoked`, `member.reserved`, `member.provisioned`, `member.activated`, `member.cancelled`, `member.repaired`. Callers cannot forge them through `append_audit` or `record_operation`.
- New typed errors: `InvitationError`, `RedeemError`, `MemberError`.

### `stratum-signer`

- `ArchiveWriter` and `ArchiveReader` stream large backup parts through plain `age` v1 to and from the existing `PqRecipient` list. The reader counts header stanzas before `age` parses the header, under the same `MAX_BACKUP_RECIPIENTS` bound as `import_encrypted`.
- No new format and no new primitive.

### `stratum-controller`

- **Options and flags.** `ServeOptions::with_pods(PodOptions)` and `stratumd serve --run-dir --control-dir --pod-upstream --pod-data-dir`.
  - All four flags or none; a partial set is refused by clap and by `main`.
  - Without them the node behaves as in Step 1.
  - Test hooks: `with_free_space`, `with_free_space_interval`, `with_drain_timeout`, `with_provision_retry_base` and `with_provision_fault`.
- **Control directory (E2.18).**
  - `admin-key` holds 32 bytes from `getrandom` as 64 lowercase hex, no newline, mode `0600`. It is created exclusively (temporary file, then link), never rewritten, and a malformed key refuses the start. It is held in a redacting, zeroising type.
  - `canonical-origin` holds the origin and a newline, written atomically at start and after every claim or apply whose committed text sets a non-empty origin.
  - A control directory inside the pod data directory or the backup directory refuses the start.
- **Sockets.** `tenant.sock` and `gate.sock` are bound under a temporary name, set to `0600` and renamed into place. A leftover socket file is replaced; any other file refuses the start. Each socket has its own router with a 404 fallback, and uses the same bounded listener (`Limited`, now generic over TCP and Unix: 64 connections, head deadline) and the same security headers.
- **Tenant routes (E2.2 to E2.8).**
  - `notice`, `redeem`, `operation` and `confirm`. Signed URLs are `<node.canonical_origin><path>`, whatever `Host` says.
  - `POST` bodies must be JSON of at most 64 KiB, read within the body deadline.
  - With no canonical origin every route answers 503 `pod_unavailable`.
  - Redemption follows E2.5 exactly, reusing the Step 1 `authenticate_mutation`: signature, then stored response (re-verified at the event's own time when it is outside the window), then freshness, claim, invitation and capacity.
  - Invitation refusals are uniform (403 `invitation_refused`, "invitation cannot be redeemed") to anyone but the invitee, who is told "expired", "revoked" or "used".
- **Administrator routes (E2.1, E2.6, E2.25)** on the loopback API, in the Step 1 order:
  - `POST/GET /api/v1/invitations`;
  - `POST /api/v1/invitations/{id}/revoke`;
  - `GET /api/v1/members`;
  - `POST /api/v1/members/{pk}/repair`;
  - `POST /api/v1/members/{pk}/cancel`.

  Repair and cancel take the writer lock after authenticating.

  The administrator's refusals on invitations are recorded once per operation through `record_operation`, as Step 1 records `backup.refused`. The refusal is stored as the operation's result and audited with actor, target, operation ID, `outcome: "refused"` and the reason:
  - `invitation.refused`: issuing while invitations are disabled;
  - `invitation.revoke_refused`: revoking an invitation that is no longer issued.
- **Pod client.** `ureq`, plain HTTP, with no proxy, no redirects, no pooled connection, status read directly, a capped body and explicit timeouts. It calls only `POST /_admin/provision/<lowercase pk>` with `x-pod-admin-key`, and `GET /.well-known/nodeinfo/2.1`, once per call.
- **Reconciler (E2.6, E2.7).**
  - Runs at start and on every redemption.
  - Takes the writer lock for each call.
  - Checks the returned `podUrl` is exactly `<origin>/pods/<pk>/`.
  - Records success (one audit record) or the last failure.
  - Backs off from 1 s, doubling to a 60 s cap.
  - `ProvisionFault::AfterPodCall` stops it between the pod call and the store write, as a crash would.
- **Directory (E2.14, E2.20).**
  - A random 16-byte epoch per start, and an in-memory revision from 1.
  - The revision is bumped after the commit of every change the gate must see: a provisioned, active or repaired member, any applied configuration, a pause or resume, and a low-space change.
  - An answer reads the revision before the members.
  - It answers at once for an absent or other epoch, or when `rev > after`; otherwise it long-polls up to `wait`.
  - The head deadline covers only the wait for each request head. It is stopped while a request (a long poll included) is handled and restarted after the response, so a gate may keep its connection open across polls.
  - The query is parsed strictly. `gate`, `drained` and `tainted` are recorded on every request.
  - A monitor reads free space (`rustix::fs::statvfs`, or an injected reading) and publishes `low_space`.
- **`/readyz` (E2.19).**
  - Gains `pod`: `null` without pods, otherwise reachable, version, open registrations and free bytes.
  - Gains `build`: `{"version", "lock_sha256"}`, read through `option_env!("STRATUM_BUILD_LOCK_SHA256")`.
  - The node is `degraded` on open registration, or on a reachable server whose version is not `0.5.0-alpha.26`.
- **Backup with pods (E2.22, E2.23).**
  1. Authenticate, check `node`, check the recipient (the Step 1 refusal path is unchanged).
  2. Refuse a second concurrent backup with 409.
  3. Take the writer lock.
  4. Pause pod writes.
  5. Wait, up to 90 s, for the gate that was paused to report `drained=true, tainted=false` having applied the pause. Any report from another boot identifier, or a tainted report, fails at once.
  6. Snapshot the store, holding the core lock only for the `VACUUM INTO`.
  7. Archive the whole pod data directory as `pods.tar.zst.age` (tar, zstd, `age` to the recipients). More than 1,000,000 entries fails the backup, so no archive is written that restore would refuse.
  8. Record the operation.

  A failure in steps 2 to 5 is 503 `gate_unavailable`, with nothing written. Writes are resumed on every path by a drop guard. The manifest becomes format 2: it covers the archive's name, size and SHA-256, and states its entry and byte counts (`pod_archive`).
- **Restore (E2.24).**
  - `restore_with_pods` and `stratumd restore --pod-data-dir`.
  - Every part is validated in staging before anything is installed. The pod archive is copied, hash-checked against the signed manifest, then decrypted and unpacked into a staging directory **inside** the empty pod data directory, so installing it is a rename even when that directory is a mount point.
  - The archive is refused for: a non-regular, non-directory entry (symbolic link, hard link, FIFO, device, sparse, global PAX); an absolute path, `.` or `..` component; a repeated name; more entries than `min(manifest, 1,000,000)`; more bytes than the manifest states; or a stream the `age` reader rejects. The zstd window is capped at 2^27.
  - The commit renames the staged pod entries into place, then the state directory. If the state rename fails, the pod entries are removed again.
  - A staging directory left in the pod data directory by an interrupted restore is removed first: only entries named exactly `.stratum-restore-<16 hex>` that are directories owned by the running user. The emptiness check runs after that.
  - A backup with a pod archive needs `--pod-data-dir`. A backup without one restores only if its snapshot holds no members.
  - `verify_restore_with_pods` checks `pods/<pk>/` and `pods/<pk>.acl` for every `provisioned` or `active` member.

## Expectations and their tests

Unless noted, tests are in `crates/stratum-controller/tests/step2/`. "Store" means `crates/stratum-store/tests/acceptance/`.

| ID | Tests |
|---|---|
| E2.1 | `admission::e2_1_invitation_routes`: issue, 7-day default, 30-day maximum, list states including `expired` and `revoked`, revoke, second revoke 409 audited as `invitation.revoke_refused`, audit actor, target, operation ID and outcome, disabled refuses issue (audited as `invitation.refused` with outcome and reason) and redeem with no effect. Store: `membership::e2_1_issue_list_revoke`. |
| E2.2 | `admission::e2_2_redemption_six_effects`: all six effects after one redemption, none after a refused one. Store: `membership::e2_2_redemption_effects`. |
| E2.3 | `admission::e2_3_refusals_table`: 13 cases. Uniform status and body to non-invitees; specific to the invitee; store, audit, replay rows and slots unchanged after each. Store: `membership::e2_3_invitation_refusals_change_nothing`. |
| E2.4 | `admission::e2_4_capacity_race_through_the_socket` (15 rounds, loser 409 `capacity_exhausted`, invitation still issued). Store: `membership::e2_4_capacity_race_between_handles` (40 rounds, two `Store` handles on two threads; this is the test that exercises the transaction, because the socket path serialises on one in-process lock). |
| E2.5 | `admission::e2_5_resend_after_window_and_second_redemption`: resend 120 s later returns identical bytes and appends nothing; a second invitation for a member consumes nothing. Store: `membership::e2_5_resend_and_second_redemption`, including a resend after invitations are disabled. |
| E2.6 | `reconcile::e2_6_fails_then_succeeds` (lowercase key, admin key header, failure cleared), `e2_6_failure_is_shown` (administrator and tenant see `last_error`), `e2_6_wrong_pod_url_is_refused`, `e2_6_cancel_then_redeem_by_another`. Unit: `reconcile::tests::backoff_doubles_and_is_capped_at_sixty_seconds`. Store: `membership::e2_6_e2_7_provisioning_and_cancel`. Real server: `real_pod::e2_6_real_pod_provisions`. |
| E2.7 | `reconcile::e2_7_kill_between_pod_call_and_store_write`: the pod exists and the store says `reserved`; after restart, `provisioned`, a second pod call, and exactly one `member.provisioned` record. |
| E2.8 (controller half) | `admission::e2_8_confirm_and_operation`: 409 before provisioned, activation, second confirm harmless (one record), own operation only, another member's operation refused. Store: `membership::e2_8_confirm`. |
| E2.14 (controller half) | `directory::e2_14_epoch_immediate_answer_and_long_poll` (immediate without an epoch, full wait when current, woken by a change, immediate for another epoch); `directory::e2_14_restart_gives_a_new_epoch` (new epoch, lower revision, answered at once); `directory::e2_14_long_poll_and_kept_alive_connection_outlive_the_head_deadline` (a 2 s poll under a 300 ms head deadline, then a second request on the same kept-alive connection; with the fix removed this test fails with the connection closed mid-poll); `directory::directory_lists_provisioned_and_active_members_only`. Unit: `directory::tests`, `api::gate::tests::directory_query_is_strict`. |
| E2.18 | `readiness::e2_18_admin_key_custody` (64 hex, `0600`, not rewritten after restart, absent from every response and from captured logs, canonical origin written); `backup::e2_22_backup_with_pods` (absent from every backup file and from the decrypted pod archive). Unit: `control::tests` (created once, malformed refused and left untouched, redacted `Debug`). |
| E2.19 | `readiness::e2_19_no_pods_reports_null`, `e2_19_pod_states` (ready; open registration degraded; other version degraded; recovers), `e2_19_unreachable_pod`. Also against the real server in `real_pod::e2_6_real_pod_provisions`. |
| E2.20 | `directory::e2_20_low_space_is_published`: below the minimum, a waiting poll is woken with `low_space` and a newer revision; `/readyz` shows free bytes; writes reopen when space returns. |
| E2.22 | `backup::e2_22_backup_with_pods` (a write held 1.5 s across the pause, a redemption during it, archive contents and manifest coverage, encrypted at rest, writes resumed, provisioning after), `e2_22_provisioning_in_flight_finishes_first`, `e2_22_one_backup_at_a_time`. |
| E2.23 | `backup::e2_23_backup_fails_unless_the_same_gate_drains_cleanly`: never drained, boot identifier changed mid-pause, tainted, and no gate at all. Each gives 503 `gate_unavailable`, no directory, no audit record, writes open. |
| E2.24 | `restore::e2_24_restore_with_pods_and_verify` (byte-identical pod tree; `verify-restore` passes, then fails with a root ACL removed), `e2_24_destination_rules`, `e2_24_hostile_archives` (symbolic link, hard link, FIFO, character device, absolute path, `..`, repeated name, too many entries, too many bytes; each archive is authentic, re-signed with the node key, and both destinations stay untouched), `e2_24_no_pod_archive_with_members_is_refused`, `e2_24_altered_archive_is_refused`, `e2_24_stale_pod_staging_is_cleared`. Unit: `restore::tests::failed_state_install_rolls_back_the_pods` (failure after staging), `podarchive::tests`. |
| E2.25 | `real_pod::e2_25_real_pod_repair` (owner deletes the root ACL, is locked out, repair restores it, owner reads; owner narrows to Control only, repair leaves the file byte-identical, owner widens it back and reads). Store: `membership::repair_transitions`. |
| E2.26 | Store: `migration::e2_26_step1_database_is_migrated`, `e2_26_failed_migration_changes_nothing` (a colliding table makes the migration fail and the file stays version 1 with 7 audit records), `e2_26_newer_database_is_refused_unchanged`, `fresh_store_is_current_without_a_migration_record`. |
| Socket confinement | `admission::sockets_serve_only_their_routes`; unit `sockets::tests`. |
| Signer archive | `stratum-signer/tests/backup.rs::archive_streams_round_trip_and_detect_damage`, plus the `ArchiveWriter` doctest. |

## Decisions the contract did not settle

1. **The admission operation ID** is `admission-<invitation hex>`. It is stored on the member row, not in `request.operation_id`, so it cannot collide with an administrator's IDs or trip the replay conflict rule.
2. **`confirm`'s `operation_id`** is that admission operation ID; a different one is 409. A second confirm by an `active` member writes nothing and returns the same body.
3. **A cancelled identity is not admitted again.** The contract allows no `cancelled` → `reserved` transition, so a later redemption by that identity returns its cancelled membership (200, state `cancelled`) and consumes nothing.
4. **The order inside a redemption** is: stored response, existing membership, `invitations_enabled`, invitation, capacity. So a resend gets its stored response even after invitations are disabled.
5. **`pod_unavailable` (503) is a new error code**, for three cases: a node without pods asked to repair, no canonical origin yet, and a failed or mismatched provisioning call during repair. A failed repair records `last_error` and is neither audited nor stored, so it can be retried.
6. **Which refusals are audited.** The administrator's invitation refusals (disabled, not issued) are recorded once per operation with `outcome: "refused"`, following Step 1's `backup.refused`, because E2.1 asks for outcome on every invitation action. Tenant refusals are not audited (Step 1 rule: anyone with a key could grow the log), and neither are member repair and cancel refusals; those return typed errors.
7. **`expires_in` is optional**, defaulting to `membership.invitation_ttl_secs`, and must be between 60 and 2,592,000 seconds (400 otherwise).
8. **A directory `wait` above 30 is treated as 30**, not refused. `epoch` and `after` must come together. Unknown or repeated query parameters are 400.
9. **E2.23 "tainted"**: any report from the paused gate that has applied the pause and says `tainted=true` fails the backup at once. The paused gate is the gate that reported last before the pause, or, if none had, the first gate to apply it.
10. **A second backup is refused (409)** rather than queued behind a 90 s drain.
11. **The pod archive is the whole data directory**, `.server/` and `.solid-pod-locks/` included, as the contract says. A non-regular entry fails the backup (500), so no backup is written that restore would refuse. Files are archived at `0600` and directories at `0700`. A file that shrinks while it is read fails the backup.
12. **The manifest states the pod archive's entry and byte counts.** The ciphertext size cannot bound the unpacked size (compression), so "the size the manifest states" is the stated byte count. Restore stops at that or at 1,000,000 entries, whichever comes first. A pods backup is format 2; a node without pods still writes format 1, byte-compatible with Step 1.
13. **`admin-key` holds 64 hex characters with no newline.** The reader accepts one trailing newline.
14. **`canonical-origin` is written from the committed head** after a claim or apply. The field is `redeploy`, so the running controller keeps its old origin until restart.
15. **Restore stages pod data inside `--pod-data-dir`.** It renames the staged pod entries first and the state directory second, and rolls the pods back if the second rename fails.
16. **Lock order**: the writer lock is always taken before the core lock. A backup holds the core lock only for the snapshot and the record, so the directory keeps answering the gate during the drain wait.
17. **The tenant socket does not check `Host`**, because the gate does. It verifies signatures over the canonical origin only.

## Contract problems found

1. **E2.3 "used, told to the invitee" cannot be reached through the socket.** An invitation names one subject, so an invitee whose invitation is used holds the membership that used it, and E2.5's second-redemption rule answers first (200 with that membership). The store does return the typed `AlreadyRedeemed`, and its test covers it. The text should say the invitee gets their membership.
2. **E2.19 leaves an unreachable pod server `ready`.** Only open registration or a wrong version degrade the node, so `"reachable": false` is reported but the status stays `ready`. I implemented it as written; the lead may want unreachable to degrade.
3. **E2.24's "the size the manifest states" was not defined.** It has to be the unpacked byte count, which the manifest now carries (decision 12).
4. **The error-code list has no code for a failed pod call or a missing origin.** I added `pod_unavailable` (decision 5).
5. **Deployment note for `stratumd restore`.** The Step 1 restore renames the staged state directory onto `--state-dir`, so `--state-dir` must not itself be a volume's mount point (renaming onto a mount point fails). Pod data does not have this problem (decision 15). In the Compose file, the state directory should be a subdirectory of the state volume.
6. **Admission routes are verified over `<origin><path>` with no query**, as the wire table says. If the gate ever forwards a query on an admission route, the signatures will not match. Today no admission route takes one.

## Dependencies

No line was added to the root `[workspace.dependencies]`.

- `tar` 0.4 and `zstd` 0.14 were already there (added by the CLI engineer). `ureq` 3.5 was already there.
- `stratum-controller` now uses `tar`, `zstd` and `ureq` from the workspace.
- `stratum-store` gains `hex` as a dev-dependency, for the fixture digest.
- `rustix` `statvfs` comes from the existing `fs` feature.

## Step 1 tests edited

None. `crates/stratum-store/tests/acceptance/main.rs` gains two `mod` lines and a sentence in its header. `crates/stratum-signer/tests/backup.rs` gains one new test at the end; no existing test changed.

## Test counts

`cargo test -p stratum-controller -p stratum-store -p stratum-signer` with `STRATUM_TEST_POD_SERVER` set: **308 passed, 0 failed**, across 19 binaries and 3 doctest runs.

| Crate | Target | Tests |
|---|---|---|
| controller | unit | 19 |
| controller | `acceptance` (Step 1) | 85 |
| controller | `step2` | 32 |
| controller | `real_pod` | 2 |
| controller | doctests | 2 |
| signer | unit + 5 targets + doctests | 59 |
| store | unit + `acceptance` + `permissions` + doctests | 109 |

## Gate output (final lines, read)

All gates were run with `CARGO_TARGET_DIR=/home/devuser/workspace/.tmp/target-controller` and `-p stratum-controller -p stratum-store -p stratum-signer`.

`cargo fmt … -- --check`:
```
exit 0
```

`cargo clippy … --all-targets -- -D warnings`:
```
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.63s
```

`STRATUM_TEST_POD_SERVER=/home/devuser/workspace/solid-pod-rs/target/debug/solid-pod-rs-server cargo test …`:
```
     Running tests/real_pod/main.rs (…/real_pod-1f85a9afb9ad4f52)
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.62s
     Running tests/step2/main.rs (…/step2-25ba7062cd25857f)
test result: ok. 32 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.23s
   Doc-tests stratum_store
test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.39s
```

The same `real_pod` target with the variable unset fails:
```
STRATUM_TEST_POD_SERVER must name the solid-pod-rs-server binary; this target does not skip
```

`RUSTDOCFLAGS="-D warnings" cargo doc … --no-deps`:
```
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 1.36s
   Generated /home/devuser/workspace/.tmp/target-controller/doc/stratum_controller/index.html and 3 other files
```

## Found in the final review and fixed

- **The gate socket kept the head deadline armed for the life of a connection.** A kept-alive gate connection would have been closed about 10 s after accept, and a long poll could have been cut. The other two routers already stopped the deadline in their policy layer; `gate.sock` now does the same. The new E2.14 test fails without the fix.
- The administrator's invitation refusals are now audited with their outcome (decision 6).
- Backups refuse a pod directory over 1,000,000 entries, matching the restore limit. This is not tested: a million files is impractical in a unit test.
- Restore removes a staging directory an interrupted restore left in the pod data directory.

## Not covered here

These belong to the gate engineer's crate or to the deployment:

- E2.8 through a real gate.
- E2.14's gate half.
- E2.22's "reads continue" (a gate behaviour).

The held-open write in E2.22 and every E2.23 cause are simulated by the stand-in gate in test code, which speaks the directory protocol.
