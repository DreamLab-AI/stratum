# stratum-store: fixes for the round-2 cross-vendor review (Part A)

**Scope.** Findings A1 to A13 in `docs/reviews/step-1-code-review-round-2.md`, Part A. Only `crates/stratum-store` was edited. No commit, push, publish or worktree. Formatting: `cargo fmt -p stratum-store` only.

**Method.** I wrote the regression tests first and ran them against the unfixed code. The red run had 18 failing tests in `tests/acceptance/review_fixes.rs`, plus the umask test in `tests/permissions.rs` (database mode 0644, expected 0600). The new error variants were added before the logic changes, so these are behavioural failures, not compile errors. The A3 red run reproduced the checker's probe exactly: an empty literal `file:stratum-a3-<pid>.db` and a 57,344-byte snapshot at `stratum-a3-<pid>.db` in the crate directory. I deleted those stray files. Two tests already passed on the old code and are kept as guards: `a8_stratum_application_id_alone_does_not_make_a_store` and `a9_snapshot_refuses_a_dangling_symlink_destination`.

## Public API changes

**No existing public signature changed.** Every change is additive, on enums that are already `#[non_exhaustive]`:

| Enum | New variants |
|---|---|
| `OpenError` | `UnsupportedAuditEncoding { found: Option<i64>, supported: u32 }`, `InsecurePermissions { mode: u32 }`, `NotRegularFile`, `Io(std::io::ErrorKind)` (`ErrorKind`, not `io::Error`, so `OpenError` keeps `Clone + PartialEq + Eq`) |
| `SnapshotError` | `InvalidDestination`, `InsecureDirectory`, `ReadOnlyStore`, `JournalMode` |

`InvalidActionError` is still a unit struct. Its message now also mentions reserved names.

### Behaviour changes the controller must know about

1. **Lax-mode files are refused.** `Store::open` and `Store::open_read_only` refuse a database, or an existing `-wal`, `-shm` or `-journal` sidecar, whose mode has any group or other bit set, with `InsecurePermissions`. They refuse a symlink as the file itself with `NotRegularFile`. Symlinks in the directory part of the path are still followed: the directory is canonicalised before SQLite sees the path, because `SQLITE_OPEN_NOFOLLOW` would otherwise refuse a symlink in any component (SQLite code 1550, found by `symlinked_parent_directory_is_followed` during the final review). A file created by `rusqlite` or `fs::write` under umask 022 is 0644 and will now be refused. The controller writes files with `FILE_MODE = 0o600`, so its own paths are unaffected.
2. **Snapshot destination directory must be private.** `snapshot_into` refuses one that is group- or other-writable (sticky or not), or owned by a user other than the caller or root, with `InsecureDirectory`. The controller's staging directories are 0700.
3. **Snapshot from a read-only handle fails immediately** with `ReadOnlyStore`. Before, it failed with a database error after creating and then removing the destination.
4. **URI-shaped destinations are refused.** `file:…` (any case), `:memory:`, the empty path and paths containing NUL fail with `InvalidDestination`.
5. **Operation-ID reuse across actions is a conflict.** A reused ID now replays only when the action matches too.
   - Consequence in `api/admin.rs`: the same signed backup body and operation ID, first answered `backup.refused` (no recipient) and later retried after a recipient is configured, is now `OperationConflict` on the `backup.created` call. It used to replay the refusal.
   - In both versions the caller discards the backup directory it built. A retry with the same action (E1.15's "repeated request returns the same refusal") still replays.
6. **A re-signed retry now commits a replay row** under its new event ID, with a NULL operation ID and no audit record. The replay row count grows by one per such retry.
7. **Reserved action names are refused for callers.** `append_audit` and `record_operation` refuse every name in `action::*` (`store.genesis`, `config.applied` and so on). The controller writes only its own names (`config.projection_repaired`, `node.restored`, `backup.*`).
8. **The snapshot's staging name** is a `.stratum-snapshot-<pid>-<16 hex>.tmp` file in the destination directory while the call runs. A crash can leave one behind, never a partial file at the destination.

For information only (I did not edit the controller): `cargo test -p stratum-controller` builds and passes against the changed store (71 + 3 + 1 tests).

## Findings

| # | Sev. | Verdict | Fix | Regression tests |
|---|---|---|---|---|
| A1 | High | Accepted | Snapshot rebuilt (see below); destination directory must be private | `a1_snapshot_refuses_a_directory_other_users_can_write`; unit `snapshot::tests::publish_never_replaces_an_existing_destination`, `dropped_staging_leaves_a_replaced_file_alone` |
| A2 | High | Accepted | Owner-only creation and mode checks on open | `symlinked_parent_directory_is_followed` (guard for the `NOFOLLOW` change), `a2_database_and_sidecars_are_created_owner_only`, `a2_snapshot_is_created_owner_only`, `a2_open_refuses_a_database_other_users_can_read`, `a2_open_refuses_a_sidecar_other_users_can_read`, `a2_open_refuses_a_symlinked_database`, `permissions::files_are_owner_only_under_a_permissive_umask`, unit `staging_file_is_owner_only` |
| A3 | Medium | Accepted | Refuse URI forms; absolute paths everywhere | `a3_snapshot_refuses_sqlite_uri_and_special_destinations` |
| A4 | Medium | Accepted | Cleanup removes only the staging file and its sidecars | `a4_a12_failed_snapshot_keeps_files_it_did_not_create`; unit `dropped_staging_removes_only_its_own_files` |
| A5 | Medium | Accepted | Replay compares the stored action | `a5_operation_id_reused_for_another_action_is_a_conflict` |
| A6 | Medium | Accepted as a documentation limitation | `record_operation` docs, new `# External effects` section | None (documentation) |
| A7 | Medium | Accepted | `probe` requires `audit_encoding_version` | `a7_unknown_audit_encoding_version_is_refused_unchanged` |
| A8 | Medium | Accepted | Fresh means truly empty | `a8_foreign_table_named_like_an_internal_one_is_refused`, `a8_empty_database_with_foreign_identity_is_refused`, `a8_stratum_application_id_alone_does_not_make_a_store` |
| A9 | Medium | Accepted | Private staging name, sync, no-replace link, directory sync | `a9_snapshot_leaves_only_the_published_file`, `a9_snapshot_refuses_a_dangling_symlink_destination`, unit tests above |
| A10 | Low | Accepted (small) | Reserved actions; semantic checks in `verify_audit` | `a10_callers_cannot_write_reserved_actions`, `a10_verification_rejects_a_wrong_genesis`, `a10_verification_rejects_a_later_genesis_record`, `a10_verification_rejects_a_node_change_or_loss`, `a10_verification_rejects_a_bad_action_name` |
| A11 | Low | Accepted (small) | Alias row for a re-signed retry | `a11_resigned_retry_is_recorded_under_its_event_id`; `apply::operation_id_retry_and_conflict` updated |
| A12 | Low | Accepted | Refuse before touching the filesystem | `a4_a12_failed_snapshot_keeps_files_it_did_not_create` |
| A13 | Low | Accepted | The returned journal mode must be `delete` | No test: I found no input that makes SQLite return another mode (the checker could not find one either). The check is in `snapshot::fill`. |

All named tests are in `crates/stratum-store/tests/acceptance/review_fixes.rs`, except the `permissions::` test (`tests/permissions.rs`) and the `snapshot::tests::` unit tests (`src/snapshot.rs`).

### A2: owner-only files (`src/schema.rs`)

- **Resolve the path first.** `prepare_file` canonicalises the directory part of the path and keeps the final name as given (`schema::resolve_parent`), before anything else (see A3).
- **New file.** A missing database is created with `O_CREAT|O_EXCL` (`create_new`), which refuses a symlink, with mode 0600. Then `fchmod(0600)` runs on the handle, so a umask that clears owner bits cannot leave the file unreadable.
- **Sidecars.** SQLite's unix VFS gives `-wal`, `-shm` and `-journal` the main file's mode. The umask-000 child-process test confirms 0600 for all of them and for the snapshot, rather than assuming it.
- **Checks before SQLite opens anything.** The path and every existing sidecar must be regular files (`lstat`), with `mode & 0o077 == 0`. Otherwise the open fails with `NotRegularFile` or `InsecurePermissions { mode }`, and the file is unchanged (the test compares bytes).
- **SQLite flags.** The read-write open drops `SQLITE_OPEN_CREATE`, because the file is pre-created, and both opens add `SQLITE_OPEN_NOFOLLOW`. `NOFOLLOW` refuses a symlink in *any* path component, so the directory is canonicalised first. A state or backup directory reached through a symlink still works (test `symlinked_parent_directory_is_followed`); a symlinked file is refused.
- **Residual risk.** A user who can write the state directory can still swap files between checks. The `open` docs state that the directory must be private (0700). ACLs are not inspected.

### A3: URI forms

- **Why a flag change is not enough.** The bundled `libsqlite3-sys` is built with `-DSQLITE_USE_URI`, which enables URI filenames globally, so leaving `SQLITE_OPEN_URI` out of the open flags does not help. `VACUUM INTO` follows the same global setting.
- **Snapshot refusals.** `snapshot_into` refuses a destination beginning `file:` (any case), `:memory:`, the empty path, and any path containing NUL (SQLite stops at NUL) with `InvalidDestination`.
- **Resolved paths.** Every remaining path, and the database path in both opens, goes through `resolve_parent`: `std::path::absolute`, then `fs::canonicalize` of the directory, then the final name rejoined. It then starts with `/`, which SQLite never reinterprets. `Store::path()` still returns the path as given.

### A1, A4, A9, A12, A13: snapshot (new private module `src/snapshot.rs`)

1. **Read-only handle:** refused with `ReadOnlyStore` before any filesystem access (A12).
2. **Validate the destination** (A3). Its directory is canonicalised and must be a directory with no group or other write bit; otherwise `InsecureDirectory`.
3. **Early existence check:** anything at the destination, including a dangling symlink, gives `DestinationExists`. Step 7 is the authoritative check.
4. **Staging file:** `.stratum-snapshot-<pid>-<nonce>.tmp` in the destination directory, created with `O_EXCL`, mode 0600 and an explicit `fchmod`.
   - The handle stays open until publication. Its `dev`, `ino` and `uid` are recorded.
   - A candidate name is skipped if any `-wal`, `-shm` or `-journal` sidecar of it already exists, so every sidecar found later was made by SQLite for this call.
   - The directory owner must be the staging file's owner (this process's effective user) or root, otherwise `InsecureDirectory`.
   - The nonce comes from `RandomState`, a counter and the time. Uniqueness comes from `O_EXCL`, so no new dependency was needed.
5. **Fill:** `VACUUM INTO <absolute staging path>`.
   - Check that the staging path is still our inode.
   - Reopen it with `READ_WRITE | NO_MUTEX | NOFOLLOW` and no `CREATE`.
   - Set `journal_mode=delete`. A returned mode other than `delete` gives `JournalMode` (A13).
   - Run `PRAGMA quick_check` and require `ok`, then close.
6. **Sync:** check identity again, then `sync_all` through the held handle. The bytes synced are the inode's bytes, and that inode is what is linked in the next step.
7. **Publish:** `hard_link(staging, dest)`, which never replaces an existing file; `EEXIST` gives `DestinationExists`.
   - Check that `dest` is our inode, unlink the staging name, then `fsync` the directory.
   - If any step after the link fails, `dest` is unlinked again, but only if it is still our inode. A failed call therefore leaves nothing at the destination (A9).
8. **Cleanup** (A4): on failure, `Drop` removes the staging file (only if it is still our inode) and any regular-file sidecar of the staging name. Nothing derived from the caller's destination name is ever removed.
9. **Residual risk:**
   - A crash can leave a `.stratum-snapshot-*.tmp` file that no process sweeps automatically. The controller's backup staging directory, which it removes on failure, contains it.
   - Hard links need a filesystem that supports them; Linux local filesystems do.

### A5: operation replay binds the action (`src/mutation.rs`)

`check` now takes the expected action. `claim` and `apply_config` pass their fixed constants; `record_operation` passes the caller's action. A reused operation ID replays only when the signer, the body digest and the action all match; anything else is `OperationConflict`.

The reviewer also suggested binding the signed method and URL. That is not done. Every store method that takes a `Mutation` corresponds to exactly one action, and the controller binds the URL and method when it verifies the request. The action is therefore the store-side identity of the operation.

### A6: documented limitation

`record_operation` has a new `# External effects` section. It states:

- the guarantee: the audit record and the stored response commit together, and a repeat replays without calling `respond`;
- the non-guarantee, with both crash windows (effect first, or record first);
- the required order: perform the effect first, completely and durably; make it idempotent or recognisable by operation ID; only then call; discard or reconcile on `Err` or `Replayed`; never perform the effect inside `respond`; reconcile crash leftovers at restart.

This is the order the controller's backup path already follows: build and publish, then record, then discard on a replay or an error.

### A7: audit encoding version (`src/schema.rs`, `probe`)

After the schema version check, `probe` requires `meta.audit_encoding_version == AUDIT_ENCODING_VERSION`. A missing or other value gives `UnsupportedAuditEncoding`. This happens in the first, read-only probe, before the WAL switch or any write. Both open modes refuse, and the test compares file bytes to confirm nothing changed.

### A8: foreign databases (`probe`)

Without a `meta` table, a file is `Fresh` only if `sqlite_schema` has no rows at all and `application_id` and `user_version` are both 0. Anything else gives `NotStratumDatabase`. The `LIKE 'sqlite_%'` filter is gone. With `meta`, `application_id` must be `APPLICATION_ID`, as before.

### A10: audit semantics (`src/audit.rs`)

- **Reserved names.** `action::RESERVED` (crate-private) lists the seven store action names. The public `append_audit` and `record_operation` refuse them with `InvalidActionError`. This also stops a caller forging a `config.applied` record, which the controller's boot path scans for.
- **Verification rules.** `verify_audit` (and `verify_audit_against`) now enforce:
  - sequence 0 is `store.genesis` with actor `system`, no node and time 0;
  - no later record is genesis;
  - every action name passes the syntax check;
  - once a node DID appears, every later record carries the same DID. Records before the first node DID may have `null`.
- **Failure and scope.** A violation gives `AuditError::Malformed { sequence }`. `audit_entries` stays a lenient reader.

### A11: re-signed retries (`src/mutation.rs`)

When a new event ID replays an existing operation, `check` inserts a replay row for that event ID with a NULL operation ID and the same response, and the caller commits it. No mutation and no audit record are repeated. `stored_response(new_event_id)` now returns the response.

`apply::operation_id_retry_and_conflict` previously asserted that the replay row count was unchanged after a retry. It now expects exactly one more row, the alias. I changed that assertion on purpose.

### Other test adjustment

`open::foreign_sqlite_file_is_refused` now sets its foreign file to 0600 first. Otherwise the new mode check fires before foreign-content detection and the test would pass for the wrong reason.

## Gates (run from the workspace root)

| Gate | Result |
|---|---|
| `cargo fmt -p stratum-store -- --check` | exit 0 |
| `cargo clippy -p stratum-store --all-targets -- -D warnings` | `Finished`, no warnings |
| `cargo test -p stratum-store` | unit 4 passed; acceptance 80 passed; permissions 1 passed (its umask-000 child also passed); doc tests 3 passed; 0 failed |
| `cargo test -p stratum-store` ×10 (includes the race tests in `open`, `identity`, `claim` and `apply`) | 10 of 10 runs identical: 4 / 80 / 1 / 3 passed, 0 failed |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-store --no-deps` | `Finished`, no warnings |

## Files touched

- Modified: `src/{audit,error,lib,mutation,schema,store}.rs`, `tests/acceptance/{apply,main,open}.rs`.
- New: `src/snapshot.rs`, `tests/acceptance/review_fixes.rs`, `tests/permissions.rs`.
- No change to `Cargo.toml` or `Cargo.lock`.
