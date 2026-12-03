# stratum-controller and stratum-store: round 3 review fixes

Fixes for the round 3 cross-vendor review ([step-1-code-review-round-3.md](../../reviews/step-1-code-review-round-3.md)): controller findings A1, A11, A12, A20, A21, A22, A30, observations X1, X3 and X4; store findings C-A1, C-A2 and C-A3. A2 and A10 were accepted as they stand and were not changed; the A10 behaviour is now stated in the backup handler's rustdoc.

Only `crates/stratum-controller` and `crates/stratum-store` were edited. Nothing was committed or pushed, and no worktree was made. `stratum-node-cli`, `stratum-node-config` and `stratum-node-core` were being edited by other engineers during this work; the controller built against their state at each step and needed no change for them.

## Gates (workspace root, output read)

| Gate | Result |
|---|---|
| `cargo fmt -p stratum-controller -- --check` | exit 0 |
| `cargo fmt -p stratum-store -- --check` | exit 0 |
| `cargo clippy -p stratum-controller --all-targets -- -D warnings` | exit 0, no warnings |
| `cargo clippy -p stratum-store --all-targets -- -D warnings` | exit 0, no warnings |
| `cargo test -p stratum-controller` | 10 unit, 85 acceptance, 1 doctest passed, 0 failed |
| `cargo test -p stratum-store` | 6 unit, 83 acceptance, 1 + 1 (permissions, umask), 3 doctests passed, 0 failed |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-controller --no-deps` | exit 0, no warnings |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-store --no-deps` | exit 0, no warnings |
| `cargo test --workspace --no-fail-fast` | exit 0: 606 passed, 0 failed, across 47 test result lines |
| Controller acceptance suite, five consecutive runs | 85/85 passed each time (1.62 to 1.89 s per run) |

## Dependencies

No new crate enters the tree. `stratum-controller` now names `rustix.workspace = true` (already in `[workspace.dependencies]`, used by `stratum-signer`, same version) for `O_NOFOLLOW`/`O_NONBLOCK` opens (A20) and `geteuid` (A22). The root `Cargo.lock` gains only the line `"rustix"` in `stratum-controller`'s dependency list. (A second `"rustix"` line in `stratum-node-cli`'s list comes from the CLI engineer's concurrent work, not from this change.)

For A1 I did **not** add `hyper` or `hyper-util` as direct dependencies. Their header-read timeout would need the root `Cargo.toml` edited (outside my scope) and `axum::serve` replaced with a hand-written accept loop. The deadline and the connection limit are instead built from tokio primitives below hyper; see A1.

**Deployment lock file:** `deploy/Dockerfile` builds `stratumd` with `cargo build --locked` against `deploy/Cargo.lock`, which is not in the checkout yet. Whoever generates it must do so after this change, because the `stratum-controller` entry now lists `rustix`; a lock file made from the old manifest fails `--locked`.

## Per finding

"Failed before?" means: the new test was run against the old behaviour (the old file restored from `HEAD`, or the one changed line reverted) and failed; then the fix was restored and the test passed.

### A1: unbounded time and concurrency reading requests before authentication

**Verdict:** fixed.

**Fix.** New module `src/listener.rs`; three public constants with documented values, re-exported from the crate root:

| Constant | Value | Bounds |
|---|---|---|
| `MAX_CONNECTIONS` | 64 | Connections served at once. Each holds at most one request in flight, so this also bounds requests whose head or body is being read before authentication. Further clients wait in the kernel listen backlog. |
| `REQUEST_HEAD_TIMEOUT` | 10 s | Time to receive a complete request head, counted from accept or from the end of the previous response. A silent or idle kept-alive connection is closed at this deadline too. |
| `REQUEST_BODY_TIMEOUT` | 10 s | Time to receive the complete body once the head has arrived. On expiry the request gets **408 `request_timeout`**. |

How it works. `axum::serve` gives hyper no timer, so hyper's own `header_read_timeout` (30 s by default) never fires; I checked hyper 1.13 and axum 0.8.9 source to confirm this. The server therefore serves through a `Listener` wrapper (`Limited`):

- Before each `accept` it takes one of 64 semaphore permits. The permit sits inside the accepted stream and is released when hyper drops the connection.
- Each `GuardedStream` carries a `HeadGate`. While the gate is armed, a read still pending at the deadline fails with `TimedOut`, and hyper closes the connection. A `tokio::time::Sleep` wakes the pending read at the deadline.
- The gate is armed at accept. The request-policy middleware disarms it when a request reaches it (the head is complete) and re-arms it once the response is ready. It reaches the gate through a custom `ConnectInfo` type (`into_make_service_with_connect_info::<Connection>()`).
- The body is read under `tokio::time::timeout(REQUEST_BODY_TIMEOUT, to_bytes(..))` in `admit`.

`ServeOptions::with_read_timeouts(head, body)` replaces both deadlines; it exists for tests, and `stratumd` always uses the constants.

**Tests** (`tests/acceptance/limits.rs`, deadlines shortened to 600 ms):

| Test | Failed before? |
|---|---|
| `a1_incomplete_request_head_is_cut_off`: partial head, connection closed at the deadline | yes (server held it for the client's full 8 s patience) |
| `a1_silent_connection_is_cut_off`: connect and send nothing | yes |
| `a1_incomplete_body_gets_request_timeout`: 408, `request_timeout`, security headers present | yes |
| `a1_connections_beyond_the_limit_wait_for_a_free_slot`: with 64 connections held, a 65th is served only after one is released | yes (served at once) |
| `a1_keep_alive_requests_each_get_a_fresh_head_deadline`: three requests on one kept-alive connection, idle half a deadline before each | no, by design: guards against the gate not being re-armed |
| `a1_kept_alive_connection_idle_after_a_response_is_cut_off`: one complete request and response with keep-alive, then silence; closed at the deadline, not before. This is the cheap way to hold every slot, so the check matters: hyper polls the read again after writing a response, which registers the deadline. | not run against the old code (added in review; the old server had no deadline of any kind, so it would have held the connection) |

"Before" was simulated by passing an unbounded permit count and one-hour deadlines to the same code, which reproduces the old behaviour (no limit, no deadline).

**Contract and deployment impact.** A new error code and status, `request_timeout` 408, is not in the contract's error-code list; the contract's HTTP section should add it and state the three limits. An idle kept-alive connection is now closed after 10 s. Clients that reuse connections (browsers; `ureq` in the CLI) reconnect transparently, but this is a visible change.

### A2: GET/HEAD bodies bypass the body checks

Accepted as it stands; not changed.

### A10: backup built before the operation ID is admitted

Accepted as it stands; behaviour not changed. The rustdoc on `api::admin::backup` now states the order (signature, administrator, stored response, `node`, recipient check), that the directory is built and published **before** `record_operation` admits the operation ID, and what happens next. When the store answers with a stored response or refuses the operation ID, the surplus directory is removed and that answer returned. A crash between publishing and recording leaves one complete, valid but unrecorded backup, and a retry builds another (the store's A6 limit).

### A11: failed activation after a claim still installed the new running configuration

**Verdict:** fixed.

**Fix.** In `api::bootstrap::claim`, `runtime.running` becomes the claimed document only when `set_active_revision` succeeds. On failure, readiness reports `degraded` and memory keeps the configuration that matches the store's active marker (none, so the seed). The projection still mirrors the head revision. The next start activates the head (boot step 7) and heals. The handler's rustdoc states this.

**Test:** `bootstrap::a11_failed_activation_after_claim_keeps_memory_and_store_consistent`. A SQLite trigger on the live database makes `UPDATE config_state SET active_revision` abort, so the claim commits and activation fails. The claimed configuration names a backup recipient, so a backup shows which configuration is running. The test expects `/readyz` to report 503 `degraded` with head 1, active 0 and a null public hash, and the backup to be refused with 409 `backup_refused`. It then drops the trigger and restarts, and expects `ready`, active 1 and a successful backup. **Failed before: yes.** With the old unconditional assignment the backup was built (200).

I did not move activation into the claim transaction, as the reviewer preferred. That changes the store's claim API and audit order, and the brief asked for memory and store to stay consistent, which this does. A replayed claim still does not repair a failed activation; a restart does.

### A12: racing starts could leave a fresh bootstrap token file after binding

**Verdict:** fixed.

**Fix.** `token::ensure` delegates to a new `token::install`. When the store answers `TokenError::AlreadyBound` (another controller completed a claim after this one checked), it removes the token file and syncs the state directory before returning success.

**Test:** `token::tests::token_written_after_a_racing_claim_is_removed` (unit). The test binds an administrator by writing the row directly with foreign keys off, writes a fresh token file exclusively as the losing controller would, calls `install`, and expects no token file afterwards. **Failed before: yes.** With `AlreadyBound` treated as plain success, the file stayed. The two-process race itself is not staged; the test drives the state the race produces.

### A20: FIFO swapped in between the check and the open could hang restore and verify-restore

**Verdict:** fixed.

**Fix.** `fsutil::open_regular`, used by `read_regular`, `copy_regular`, the identity-file read, the backup-file copies and `verify-restore`'s manifest read, now opens once with `O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_NOCTTY | O_CLOEXEC` (`rustix::fs::open`). It then checks type, mode and size with `fstat` on that handle. Errors map as follows: `ENOENT` gives `Missing`, `ELOOP` gives `Symlink`, `ENXIO` (a socket) gives `NotRegularFile`. This is the `stratum-signer` keystore pattern. The `lstat`-then-open sequence is gone, and with it the `ReadFileError::Changed` variant, which can no longer occur (dead code deleted). `restore.rs` still reads `manifest.json`, `node-key.age` and `stratum.toml` with plain `fs::read`, deliberately: those reads are of the copies inside the restore's own `0700` staging directory, which `copy_regular` made from the backup with the checked open. No other user can replace them.

**Tests** (`fsutil::tests`, unit):

- `fifo_is_refused_without_blocking`: the open itself refuses a FIFO; it runs on a thread with a 5 s bound, so a block fails the test rather than hanging it.
- `symlinks_are_refused_by_the_open`: a symlink to a FIFO and a symlink to a regular file.
- `regular_file_rules_apply_on_the_handle`: length, `owner_only`, `TooLarge`, `Missing`, and a directory refused.

**Failed before: no, and no deterministic failing test is possible.** The defect is a race: the file has to be replaced between the `lstat` and the `open`. The old code's `lstat` refused a FIFO that was already in place, so a test that stages the FIFO beforehand passes either way. The new tests show that the open step alone, with no prior check, refuses without blocking. The old open step would block on a FIFO.

### A21: restore reported failure after the destination had been replaced

**Verdict:** fixed, by a distinct, documented outcome together with reordered syncs.

**Fix.** Before the install rename, the staged state directory, the staging directory and the destination's parent are synced, so a failure there leaves the destination untouched (ordinary `RestoreError::Io`). The rename is the commit point. A failed parent sync after it now returns **`RestoreError::InstalledUnconfirmed { report, source }`**, "restore installed the state directory, but its durability could not be confirmed". The variant carries the boxed `RestoreReport`, and its rustdoc tells the operator to run `sync`, check the destination with `verify-restore`, and restore again if it is missing. `RestoreError`'s type documentation and `restore`'s `# Errors` section now name this as the one case in which the destination has changed. The install step is the private `restore::install`, which takes the sync function as a parameter so that the failure can be injected.

`stratumd restore` then prints the usual three report lines on stdout and a warning on stderr, and exits with **status 3** (`EXIT_INSTALLED_UNCONFIRMED`). Status 1 remains "refused, destination untouched" and 2 remains clap's usage error.

**Tests** (`restore::tests`, unit):

- `sync_failure_after_rename_reports_installed`: an injected sync failure yields `Installed::Unconfirmed`, and the destination holds the restored file.
- `failed_rename_leaves_destination_untouched`: refused before the commit point, existing content kept.

**Failed before: not runnable.** The old code had no seam to inject an `fsync` failure, and an `fsync` error cannot be produced deterministically on a real filesystem. By reading the old code, the same sequence returned `Io { step: "parent sync" }`.

**Contract impact.** E1.16 says restore "leaves the destination untouched on failure". The contract should record the exception: after the commit rename, a sync failure is reported as installed-unconfirmed (exit 3), not as a refusal.

### A22: start-up clean-up removed every `.staging-*` entry

**Verdict:** fixed as the brief asked (exact name, a real directory, owned by the running user), plus a guard for the case those three checks cannot catch. The reviewer's attack has another local user rename one of the operator's own finished `backup-…` directories to a staging name. Such a directory is owned by the running user, so the owner check alone would still delete it. Clean-up is therefore skipped, with a `warn`, when the backup directory is not owned by the effective user or is writable by group or others; only there can another user perform that rename. The trust boundary already assigns the backup directory to the administrator. The guard makes start-up fail safe when that does not hold.

**Fix.** `boot::clean_backup_staging` removes an entry only when all three hold:

1. Its name is exactly what `backup::create` makes: `.staging-backup-<1–20 decimal digits>-<8 lowercase hex>` (`boot::is_backup_staging_name`). `backup.rs` now builds the name from the shared `BACKUP_DIR_PREFIX`.
2. `lstat` says it is a directory, not a symbolic link.
3. It is owned by the effective user (`geteuid`).

An entry that matches the name but fails 2 or 3 is logged at `warn` level and left in place. The `BACKUP_STAGING_PREFIX` documentation states the rule.

**Tests:**

- `boot::tests::staging_names_match_exactly` (unit): 3 names match, 13 near-misses do not.
- `backup::a22_no_clean_up_in_a_backup_directory_others_can_write` (acceptance): with the backup directory at `0777`, an exactly named staging directory survives a start. This test was added with the guard; the old code would have removed the directory.
- `backup::a22_start_up_removes_only_exact_staging_directories` (acceptance). The backup directory holds the exact staging directory and five decoys: `.staging-import/`, an uppercase-hex name, a 9-hex-digit name, a non-numeric time, a regular file with an exact name, and a symlink with an exact name pointing at a directory elsewhere. After a start, only the exact directory is gone; the decoys and their contents, and the symlink target, are kept. **Failed before: yes.** With the old prefix match and no ownership check, `.staging-import` and the others were deleted.

The existing `e1_15_stale_staging_is_removed_at_start` still passes. Foreign ownership cannot be tested without root. I added no lock between concurrent backups and start-up clean-up (the reviewer's further suggestion); two controllers on one backup directory remain outside Step 1's design.

### A30 and X1: the unauthenticated setup page showed the node name and the state directory

**Verdict:** fixed.

**Fix** (`api/setup.rs`):

- The `Name` row and every read of the running configuration are gone.
- `data-token-file` is now the bare name `bootstrap-token`, never the absolute path. While unbound, a row reads "Bootstrap token: `bootstrap-token` in the node's state directory (`stratumd serve --state-dir`)"; once bound the row is absent.
- The printed claim command uses a placeholder, `--token-file 'STATE_DIR/bootstrap-token'`, with a comment line explaining `STATE_DIR` and `ADMIN_KEY_FILE`.
- The page still shows the schema (field defaults, descriptions, apply classes), the node DID, the status and the head revision.

The module documentation states the rule. The schema defaults include the generic default paths `/var/lib/stratum/state` and `/var/lib/stratum/backups`. These are the schema's documented defaults, not this node's configuration, and the brief says to keep schema defaults.

**Test:** `setup_page::a30_setup_page_shows_no_configuration_and_no_absolute_path` replaces `setup_page_escapes_dynamic_text`, which asserted that the escaped node name *was* shown. Before and after binding with the node name `<b>a30-secret</b>&"'`, it expects:

- the name absent, raw or escaped;
- neither the state directory nor the volume path anywhere on the page;
- the configured backup directory absent;
- the node DID present;
- the token named relatively before binding, and no token row after;
- status `ready` and head revision 1 after binding;
- the `STATE_DIR` placeholder in the script;
- `Host` still shown only as validated.

**Failed before: yes.** Against the old `setup.rs` it failed on the absolute token path (`data-token-file="/…/state/bootstrap-token"`) and showed `<dt>Name</dt>`.

**Contract impact:** already recorded in "Contract changes" ("The setup page shows no current configuration and no absolute path"). The printed command's placeholder is new text the operator sees.

### X3: node DID in the start-up line

**Verdict:** fixed (follow-through).

The `tracing` line `stratumd listening` already carried `node = <did>` on stderr. The stdout line was `listening on http://<addr>` and is now **`listening on http://<addr> node did:nostr:<hex>`**.

**Test:** `identity::x3_serve_prints_the_node_did_at_start` spawns `stratumd serve --listen 127.0.0.1:0`, reads the first stdout line and checks that it ends with ` node <the DID the store recorded>`. **Failed before: yes.**

**Contract and deployment impact:** a log-line change. Anything that parses `listening on http://…` up to the end of the line must allow the suffix. Nothing in `deploy/` parses it.

### X4: stored-response lookup preceded the administrator check

**Verdict:** fixed.

**Fix.** `RequestCtx::authenticate_mutation` takes an `authorise` step and runs it between signature verification and the event-ID lookup. Config apply and backup pass `require_admin` and no longer call it afterwards, so the order is: signature, administrator (403), then stored response. In the clock-window path (a resend verified at its own `created_at`), the signer must also pass `authorise` before a stored response is returned. An unseen stale request still gets the freshness 401, as before. The claim passes `no_authorisation` and keeps its documented order: signature, then stored response, then (once bound) 403 for a non-administrator, then the store's token and already-bound checks. Both handlers' rustdoc state the order.

**Test:** `auth::x4_administrator_is_checked_before_the_stored_response`. A stored response `{"planted":true}` is planted in the `request` table under the event ID of a correctly signed apply, and of a correctly signed backup, from a non-administrator key. No real path stores one. Each request must get 403 `forbidden` and must not echo the planted bytes. **Failed before: yes.** With the old `context.rs`, `admin.rs` and `bootstrap.rs` restored from `HEAD`, the apply got 200 with the planted bytes. The order had no reachable impact before, as the review noted; the planted row makes it observable.

### C-A1 (store): the snapshot directory check allowed group and other read access

**Verdict:** fixed.

**Fix.** `snapshot::Target::resolve` refuses `mode & 0o077 != 0` (was `0o022`). The documentation of `SnapshotError::InsecureDirectory`, `Store::snapshot_into` and the comment in `Target::resolve` say so.

**Tests:**

- `snapshot::tests::directory_open_to_group_or_others_is_refused` (unit): modes 755, 750, 705, 710 and 701 refused, 700 accepted.
- `review_fixes::c_a1_snapshot_refuses_a_directory_others_can_read` (acceptance, via `snapshot_into`): 755, 750 and 711 refused with nothing written, 700 accepted.

**Failed before: yes** (both: `mode 755 refused`).

**Knock-on.** The store's test fixture directory came from `tempfile::tempdir()`, which is `0755` under this umask, so 14 existing snapshot tests were refused. `tests/acceptance/common.rs::fixture` now sets it to `0700`, as the contract requires of snapshot directories.

**Controller check.** Backups snapshot into `<backup_dir>/.staging-backup-…/`, which the controller creates with `fsutil::create_dir` at mode `0700` (`DIR_MODE`; a umask can only narrow it). The backup directory itself is made `0700` by `fsutil::create_dir_all`. The controller's backup tests (`e1_15_*`, the CLI interop test and the restore end-to-end tests) all pass. In `deploy/Dockerfile` the backup volume root is installed `0700` as well.

### C-A2 (store): snapshot published beside existing sidecar files

**Verdict:** fixed.

**Fix.** `Target::refuse_sidecars` checks `dest-wal`, `dest-shm` and `dest-journal` with `lstat`, both before staging and again just before the publishing `link`. If any exists, a new error **`SnapshotError::SidecarExists`** is returned and the file is left untouched for the owner to inspect. The variant and `snapshot_into` are documented.

**Tests:**

- `snapshot::tests::existing_destination_sidecar_is_refused_and_kept` (unit): each suffix.
- `review_fixes::c_a2_snapshot_refuses_an_existing_destination_sidecar` (acceptance): for each suffix, a `0644` leftover leads to a refusal, nothing published, no temporaries left, and the leftover unchanged.

**Failed before: yes** (`-wal: refused`). A sidecar created between the second check and the link is the directory owner's own doing (the directory is `0700` and owned by this user).

### C-A3 (store): audit verification adopted the node DID from any record

**Verdict:** fixed.

**Fix.** In `audit::semantics_hold`, a record may introduce the node DID only if it is a `node.did_recorded` record with actor `system`, its `node` set, and a detail of exactly `{"did": <that DID>}`. Other cases fail as `AuditError::Malformed`:

- a DID first appearing on any other record;
- `node.did_recorded` with a null node;
- `node.did_recorded` with a mismatched or extra detail;
- `node.did_recorded` with a non-system actor;
- a second `node.did_recorded`.

The documentation of `AuditError::Malformed`, `semantics_hold` and the crate-level rules says so.

**Test:** `review_fixes::c_a3_node_did_is_introduced_only_by_node_did_recorded`. It covers the five malformed introductions appended after genesis, a second `node.did_recorded` after the real one, and a well-formed hand-made introduction that verifies. **Failed before: yes** ("DID first appears on another action" verified `Ok`). Every existing store, controller and restore test still verifies, so stores written by the real writer pass.

## Changes the contract or deployment files should reflect

1. **HTTP:** error code `request_timeout` 408 (body not received within 10 s). Three limits: 64 connections, 10 s head deadline (idle kept-alive connections are closed at it), 10 s body deadline. The constants are `stratum_controller::{MAX_CONNECTIONS, REQUEST_HEAD_TIMEOUT, REQUEST_BODY_TIMEOUT}`.
2. **Order on mutating routes:** the code now matches the contract text (signature, administrator, stored response) on apply and backup; the claim keeps its own documented order. No contract text change is needed.
3. **Setup page:** no node name and no absolute path; the token is named `bootstrap-token` relative to the state directory, and the printed claim command uses the placeholder `STATE_DIR/bootstrap-token`. Already in "Contract changes".
4. **Log line:** stdout `listening on http://<addr> node <did>`. Supports the "node prints its DID at start" row in "Contract changes".
5. **Restore (E1.16):** new outcome `RestoreError::InstalledUnconfirmed`, with `stratumd restore` exit status 3. The destination has been replaced; only the final directory sync failed. E1.16's "destination untouched on failure" needs this exception.
6. **On-disk rules:**
   - Start-up clean-up removes only `.staging-backup-<digits>-<8 lowercase hex>` directories owned by the running user.
   - Snapshot directories must be `0700` or narrower; the contract's existing row already says "closed to group and others", so the code now matches it.
   - A snapshot is refused when a `-wal`, `-shm` or `-journal` file of the destination name exists.
   - Audit verification requires the node DID to be introduced by exactly one well-formed `node.did_recorded` record.
7. **Deployment:** `deploy/Cargo.lock` must be generated from the current manifests, since `stratum-controller` now depends on `rustix`. Nothing in `deploy/` needs changing for the other items. The backup volume root is already `0700`, and nothing parses the start-up line.

## Not fixed

Nothing in the brief is left unfixed. Accepted as they stand: A2, A10 (rustdoc added) and the store's A6 limit. Deliberately not done:

- moving activation into the claim transaction (A11, store API change);
- a lock between concurrent backups and start-up clean-up (A22, beyond the brief);
- a deterministic failing-before test for A20, which is a race that cannot be staged.
