# Step 3b-1 review fixes: `stratum-signer` (S09 to S19, S31, S34, S35, S36, S38)

Date: 4 December 2026. Scope: `crates/stratum-signer` only, in the primary checkout. Nothing is staged or committed. The findings are in [step-3b1-code-review.md](../../expectations/step-3b1-code-review.md). The contract is [step-3b.md](../../expectations/step-3b.md), revision 1 (3b-1 parts), with [step-3a.md](../../expectations/step-3a.md), revision 5.

## Read first: what changed that other crates see

- **`legacy_key_material` has the same signature, and a wider rule (S17).** The controller's start check (`boot.rs`) calls it unchanged. It still returns `Vec<String>` (lossy UTF-8 names, sorted by raw name). An entry at the **top level** of `state` is listed when it is any one of these:
  1. named exactly `node-key`, whatever it holds;
  2. named `.node-key.tmp-` followed by anything, whatever it holds;
  3. any other **regular file**, symlinks not followed, whose first 18 bytes are `stratum-keystore v`. Every version 1 keystore and every keystore version 2 key record starts with that header. Only the header is read, never a secret.
  4. a regular file that cannot be opened for reading (`EACCES`/`EPERM`), since it cannot be shown not to be a key.

  Not listed: symlinks, directories, sockets, FIFOs, subdirectory contents, and files with any other content, such as `stratum.db`, the configuration and the bootstrap token. The keys directory's marker starts `stratum-keystore-dir v`, so it does not match. The controller calls this function and adds its own wider name rule on top (in progress in `boot.rs`); the union is compatible, and the differences are listed under "Needs the lead".
- **`keymove` refuses a key under another name (S17).** If `state` holds an entry of kind 3 or 4, `keymove` fails with the new `KeymoveError::OtherKeyMaterial { names }` and changes nothing. The operator moves the copy out and runs it again. `KeymoveError` is `#[non_exhaustive]`.
- **`keymove` copies the source file's own bytes (S18).** Before, it wrote a re-encoding. A canonical version 1 file is unchanged by this.
- **New `KeysError::TooManyEntries { max }` (S13).** A `keys` directory with more than `MAX_APP_KEYS + 64` entries is refused at start before any record is read. `KeysError` is `#[non_exhaustive]`.
- **New `Custody::nip98_signatures() -> u64` (S34).** It counts NIP-98 signatures at the signing step. It is documented and additive.
- **Wire behaviour, signer sockets:**
  - `"payload_sha256": null` on `POST /v1/nip98` is now 400 `payload_rule` (S16). `Nip98Request`'s own `Deserialize` refuses `null`.
  - A body on a route of the *other* socket, or on no route, is now 404, not 400 (S14).
  - A change to a key this process destroyed is now 409 `stale_revision` with `state: "destroyed"` and the destroy revision, when it is at or below that revision (S09).
  - A create that fails after its record is linked is still answered 500, but the key is now held and listed, and a retry returns it (S11).
  - After a failed disable or destroy write, `GET /v1/keys` and `stale_revision` answers report the last state known to be on disk, not the attempted one (S12).
- **Controller impact checked.** `stratum-controller` compiles against this crate (`cargo check -p stratum-controller --all-targets`, clean). Its `e3b_3_controller_refuses_legacy_key_material_in_state_dir` passes.
- **No new dependency. No `unsafe`.** The MSRV stays 1.89. Test-only seams are under `#[cfg(test)]` (new private module `testpoint`) and compile to nothing in the shipped binary.

## Outcome

| Finding | Verdict | Test (fails before, passes after) | Mutation or evidence |
|---|---|---|---|
| S09 | Confirmed, **fixed in memory**; durable part **needs the lead** | `custody::tests::a_destroyed_keys_revision_refuses_delayed_changes` | Before: `left: None, right: Some((409, "stale_revision", StaleRevision { rev: 5, state: Destroyed }))`. The destroy at 3 was acknowledged |
| S10 | Confirmed, **fixed** | `custody::tests::a_retried_destroy_syncs_before_it_answers` | With the old `ENOENT` branch restored: `left: None, right: Some(500)`. The retry was acknowledged without a sync |
| S11 | Confirmed, **fixed** | `custody::tests::a_create_that_fails_after_the_link_adopts_the_key` | Before: `left: 0, right: 1`. The linked key was not listed |
| S12 | Confirmed (reachable through the API), **fixed** | `custody::tests::a_failed_disable_fails_closed_without_claiming_the_old_revision` | Before: `left: Some((Disabled, 2)), right: Some((Enabled, 2))`. The listing claimed a state that was never written |
| S13 | Confirmed, **fixed** | `keys::tests::a_scan_is_bounded` | With the bound removed: "refused one past the bound" |
| S14 | Confirmed, **fixed** | `sockets::e3b_1_a_body_on_a_route_of_the_other_socket_is_404_not_400` | With the early check restored: `left: (400, "bad_request"), right: (404, "not_found")` |
| S15 | Confirmed, **fixed** (server and client) | `http::tests::a_huge_content_length_is_too_large_not_an_overflow`, `http::tests::a_huge_answer_length_is_refused_not_an_overflow` | Before: "panicked at http.rs:100:20: attempt to add with overflow"; the client: the same at http.rs:300:20 |
| S16 | Confirmed, **fixed** | `wire::tests::nip98_payload_null_is_not_absent`; four rows added to `sockets::e3b_1_refusal_table_each_refused_and_nothing_signed` | With null read as absent: "payload_sha256 null on GET, left: (200, ""), right: (400, "payload_rule")" |
| S17 | Confirmed, **fixed** (keymove side) | `keymove::e3b_3_key_material_under_other_names_is_listed_and_refuses_keymove` | With the name-only rule: "listed, left: ["node-key"]" |
| S18 | Confirmed, **fixed** | `keymove::e3b_3_the_source_files_own_bytes_are_compared` | With the re-encoded bytes: "different bytes are a conflict" fails (the `v01` source was removed) |
| S19 | Confirmed, **fixed** (in `keymove` and in the keys scan) | `keymove::e3b_3_a_temporary_with_a_non_utf8_name_is_removed` | With the lossy name and `ENOENT` counted: "the raw name is gone" fails |
| S31 | Confirmed, **tests repaired**: a real kill at each write boundary | `keymove::tests::e3b_3_killed_at_each_boundary_the_next_run_finishes`; `custody::tests::e3b_2_a_disable_killed_at_each_boundary_leaves_one_whole_record`, `…_create_killed_…`, `…_destroy_killed_…` | Source unlinked before the copy: "keys:temp-written: the key is whole somewhere". Old record unlinked before the new one is written: "keys:temp-written: one whole record, left: None" |
| S34 | Confirmed, **tests repaired** | `sockets::e3b_1_route_inventory_each_route_is_404_on_the_other_socket`; `sockets::e3b_1_refusal_table_each_refused_and_nothing_signed` | A route answering a different 404 on its own socket is caught; signing inside the no-window refusal: "no window: nothing was signed, left: 2, right: 1" |
| S35 | Confirmed, **tests repaired** | `sockets::e3b_2a_each_socket_has_its_own_connection_limit`; `sockets::e3b_2a_oversize_and_slow_requests_are_refused_on_each_socket`; saturation test | Admin socket unlimited: "one beyond the limit, left: (404, …)". App socket with no size limit: "one byte over 16 KiB, left: (400, …)". Admin socket without the deadline: "refused near 5 s, took 62.8 s" |
| S36 (signer part) | Confirmed, **test repaired** | `binary::e3b_30_logs_and_answers_of_the_binary_hold_no_key_material` | Application key secret logged while signing: the old test passes, the repaired one fails with "the log holds key material" |
| S38 | Confirmed, **repaired** | The same cases run as any user in `custody::tests::a_failed_*` (injected failure). The root branch of the chmod test still cannot make the write fail | Fail-closed check removed: both unit tests fail ("stops at once", "but stops signing") whatever the user |

Every mutation above is caught by a test in the suite. Each was reverted by restoring the saved file, and the final run of every check is green, so none remains.

## Per finding

### The test seam (used by S10, S11, S12, S31, S38)

- **Private module `testpoint`.** Named points sit at each write boundary of `KeysDir`: `keys:temp-written`, `keys:renamed`, `keys:linked`, `keys:unlinked` and `keys:sync`. There are three more in `keymove`: `keymove:temporaries-removed`, `keymove:copied` and `keymove:source-unlinked`.
- **In a normal build** `point` returns `Ok(())` and compiles away.
- **In the crate's unit tests** a point can fail with an injected I/O error. It is armed per thread, so tests running in parallel do not disturb each other.
- **A point can also kill the process.** The test re-executes its own binary for that one test with an environment variable naming the point; at that point the child sends itself `SIGKILL`. The parent asserts that the child died by `SIGKILL` (which proves the point was reached), then restarts and checks the directory. `SIGKILL` writes no core and is the signal the review's `binary.rs` pattern uses.
- **Limit.** As the header of `tests/binary.rs` already says for its SIGKILL test, a process kill leaves the page cache intact. These tests prove the order of the operations, not that a sync reached the disk.

### S09: a destroyed key's revision is forgotten. CONFIRMED, FIXED IN MEMORY

- **Checked.** After a destroy the entry left the key table. `change_key` then acknowledged any destroy at whatever revision was sent, and answered 404 to an enable or disable.
- **Fix.**
  - `Custody` keeps a tombstone map, `DidNostr → highest destroy revision`. The entry is recorded **before** the key leaves the table, under the key's lock, so no request can fall into a gap where neither exists.
  - One rule now applies to a key that is absent, and to one destroyed while a request waited for its lock:

    | Request | Answer |
    |---|---|
    | Destroy at the tombstone revision | Answered again (idempotent) |
    | Any change at or below the tombstone revision | 409 `stale_revision`, `{rev: tombstone, state: destroyed}` |
    | Destroy above the tombstone revision | Unlinks any record, syncs the directory, raises the tombstone |
    | Enable or disable above the tombstone revision | 404 `unknown_key` |

    404 is chosen for the last row because the controller's stale handler retries at the signer's revision plus one, which would keep bouncing on a 409.
  - **Bounded.** A tombstone is recorded only for a key the process held, a damaged record it actually unlinked, or a key that already has one. So it is bounded by what the process created or found at start. Destroys for random public keys add nothing.
- **What remains.** The tombstone does not survive a restart. After one, a key destroyed in an earlier boot is unknown again, and a delayed destroy at any revision is acknowledged, as before. Keystore version 2 has no place for a durable record; see "Needs the lead". The key is gone either way, as the review notes.

### S10: a retried destroy skipped the sync. CONFIRMED, FIXED

`KeysDir::remove` now syncs the directory whether the unlink succeeded or met `ENOENT`, and still reports which. The test makes every sync fail:
1. The destroy is 500.
2. The retry is still 500 (before the fix it was acknowledged).
3. Once the sync works, the destroy is answered.

### S11: a create that failed after the link lost track of the key. CONFIRMED, FIXED

- **Fix in `KeysDir`.** `create_linked` reports whether the record was linked under its final name before a later step failed (removing the temporary, or the directory sync).
- **Fix in `create_key`.** A linked record is adopted into the key table, and the answer is still 500.
- **The retry.** The idempotent path ("same installation, same attributes") now syncs the directory before it answers. So a retry returns the same key, durable, and never makes a second.
- **Test.** It runs once with the failure at `keys:linked` and once at `keys:sync`. Each run checks: one key file, the key listed, a retry whose sync fails is 500, the retry then answers the same public key, and the record is on disk after a restart.

### S12: a failed disable claimed the old revision. CONFIRMED, FIXED

- **Reachable through the API.** The steps: enable at 2; a disable at 3 fails its write; a disable at **2** was acknowledged without a write, and the listing said "disabled at 2" while the disk said "enabled at 2".
- **Fix.**
  - A new `AppKey::halted` flag holds the fail-closed effect. `record` holds only the state known to have been written.
  - `sign_nip98` and `open_window` refuse while the flag is set, and the windows are cleared as before.
  - A failed write puts the revision and state back. The next successful write clears the flag.
  - The same-revision shortcut and the `current` in `stale_revision` read the written state.
- **Rename done, sync failed.** If the rename happened but the directory sync failed, memory keeps the last record known to be durable. The controller's retry at the new revision applies either way, and after a restart the listing shows whichever record is on disk.
- **The kill test confirms the disk side.** Killed after `keys:temp-written` the key restarts at (Enabled, 2); after `keys:renamed` or `keys:sync`, at (Disabled, 3).

### S13: the start scan was unbounded. CONFIRMED, FIXED

- `KeysDir::names` stops with `TooManyEntries` as soon as it passes `MAX_DIR_ENTRIES` (`MAX_APP_KEYS + 64`: node key, marker, recipients, leftover temporaries, damaged entries).
- The scan stops with `TooManyKeys` at the first application record beyond `MAX_APP_KEYS`, instead of reading every record first.
- Test: exactly at the bound the scan succeeds and lists every junk entry; one more and the start is refused.

### S14: a body on GET or DELETE was judged before routing. CONFIRMED, FIXED

The body check moved into the two bodyless routes: `GET /v1/keys`, and `DELETE /v1/keys/{pk}/window/{lease}` after its segments parse. The test covers both routes:
- with a body on the application socket: 404 `not_found`;
- with a body on their own socket: 400 `bad_request`;
- a bodied `GET` or `DELETE` on no route: 404 on both sockets.

### S15: unchecked `end + body_len`. CONFIRMED, FIXED

- **Server.** `read_request` computes the request's total length once with `checked_add`. Overflow or more than 16 KiB is `ReadError::TooLarge`, so the answer is 413. The loop and the final check use that total, so the other two sums are gone.
- **Client.** The same unchecked sum was in `read_response` (http.rs:300). A signer answering a huge `Content-Length` would have panicked the controller's or proxy's client. It now uses `checked_add` and refuses the answer as too large.

### S16: `"payload_sha256": null` read as absent. CONFIRMED, FIXED

- **Fix.** The request is read through a private wire type that keeps three cases apart: absent, `null` and a string.
- **Code chosen: 400 `payload_rule`.** The contract says the signer "refuses a request that breaks this rule", and the member must be absent without a body.
- `Nip98Request`'s public `Deserialize` goes through the same type and refuses `null`. Its field type (`Option<String>`) is unchanged.
- The refusal table now covers `null` on `GET`, `HEAD`, `DELETE` and `PUT`, and checks that nothing was signed.

### S17: the start check and cleanup looked only for two names. CONFIRMED, FIXED (KEYMOVE SIDE)

- **The rule** is under "Read first" above. `legacy_key_material` implements it. The controller calls that function, so everything it lists the controller refuses; the controller's wider name rule is extra (see "Needs the lead").
- **`keymove`** lists `state` by the same rule first. If a key is there under another name, it fails with `OtherKeyMaterial` and changes nothing.
- **Unknown names are not listed.** The review's fix said "list unknown names", but `state` legitimately holds the database, the configuration and the token, so listing every unknown name would stop every start.
- **Test.** `state` holds:
  - a copy named `node-key.old`;
  - a file with a 64-hex name and record content;
  - a database, a configuration file whose text contains "stratum-keystore", an empty file, a subdirectory holding a `node-key`, and a symlink to a key outside.

  Only `node-key` and the two copies are listed. `keymove` is refused with the two copies named, and `state` and `keys` are unchanged. With the copies removed, the move succeeds.

### S18: compared against the re-encoded key. CONFIRMED, FIXED

- `keystore::read_with_bytes` returns the source file's bytes as read.
- `keymove` creates the copy from those bytes and compares the read-back copy with them, in both the fresh-copy and the both-copies-present cases.
- Test 1: a `v01` source with a canonical `v1` copy in `keys` is a conflict, and neither is removed.
- Test 2: alone, the `v01` source is moved byte for byte, and the signer opens it with the same node key.

### S19: non-UTF-8 temporary names. CONFIRMED, FIXED

- `keymove` lists entries by raw name and unlinks by raw name. It counts a removal only on `Ok`; `ENOENT` is skipped, not counted.
- **The same pattern was in the `keys` scan,** which unlinked leftover temporaries by lossy name and counted `ENOENT` as removed. It now does the same.
- Test: `.node-key.tmp-\xff\xfe` is listed, removed, counted once, and `state` is clean.

### S31: the kill points were planted files. CONFIRMED, TESTS REPAIRED

The existing planted-file tests stay. In addition, real kills at every write boundary:

- **`keymove`, six points.**
  - **Points:** after the temporaries are removed, temporary written, linked, the first directory sync, copy compared, source unlinked.
  - **Fixture:** a version 1 keystore and a planted temporary.
  - **After each kill:** the key is whole in at least one place, and never torn under its final name.
  - **Then:** the next run finishes, `state` holds no key material, `keys` holds the source's bytes, a third run reports `AlreadyMoved`, and the signer opens the moved key.
- **Disable, three points.** Temporary written, renamed, directory sync. After restart there is exactly one whole record (old or new as above), nothing damaged, no temporary left, and the retry applies.
- **Create, two points.** Killed before the link there is no key; after the link there is one key, disabled at revision 1. The retry by installation leaves exactly one record.
- **Destroy.** Killed after the unlink and before the sync, the key is gone after restart and the retry is answered.

### S34: the inventory accepted any 404; the refusal table did not check that nothing was signed. CONFIRMED, TESTS REPAIRED

- **Inventory.** Each administration route on its own socket must give an exact answer in sequence: a success with a named member (`pk`, `keys`, `state`, `boot`, `sig`), or a refusal with an exact status and code (`stale_revision`, `key_not_enabled`, `no_recipients`). Each was checked against the contract's table.
- **The application route on its own socket** must be 403 `key_disabled` with nothing signed; then, enabled with a window, it must sign exactly once.
- **Refusal table.** It asserts `Custody::nip98_signatures()` is unchanged after every refusal row, the malformed-hash rows, the `null` rows, the ended window and the disabled key.
- **Why a public counter.** The review asked for a counter at the signing step. It is public so the socket-level table can read it while running through the real server.

### S35: each limit on one socket only, after a sleep. CONFIRMED, TESTS REPAIRED

- **Connection limit on each socket.**
  - Hold 32 connections; a 33rd is 503 `busy`.
  - Every held connection was accepted, checked with a non-blocking read: there is no 503 waiting on it. This makes the limit exactly 32, not 31.
  - The other socket answers within 1 s.
  - Releasing one connection frees its slot (polled for up to 2 s).
  - **No sleep.** A socket accepts in arrival order and refuses an excess connection in its accept thread, so once the probe's answer arrives, every held connection has already been dealt with.
- **Size on each socket.** 16 KiB + 1 is 413; exactly 16 KiB is read.
- **Deadline on each socket.** A one-byte-per-400 ms trickle runs on both sockets at once; each is 408 between 4.5 s and 8 s.
- **Saturation test.** It no longer ignores unexpected errors. Every signing answer must be signed, `busy`, or `key_disabled` after the flooded key's own disable. Three consecutive runs passed.

### S36 (signer part): needles taken after the destroy. CONFIRMED, TEST REPAIRED

- The key secrets are now collected after create and enable, while the application key's file exists, and the test asserts that two are found.
- **Mutation:** log the application key's record while signing.
  - With the needles taken in the old place, the test still passes, because the application key's needle is gone by then.
  - With the repair, it fails with "the log holds key material".
- `sockets::e3b_4_e3b_30_no_answer_on_either_socket_holds_key_material` already took its needles with every key present (its destroy is stale), so it is unchanged.
- The store's audit half of S36 is not in this crate.

### S38: a test returned silently as root. CONFIRMED, REPAIRED

- **What repairs it** is the pair of unit tests `custody::tests::a_failed_disable_fails_closed_without_claiming_the_old_revision` and `custody::tests::a_failed_destroy_fails_closed_and_its_retry_applies`. They inject the failure at the same write boundaries and do not depend on the user, so the case is covered as root too. Removing the fail-closed check makes both fail.
- **The integration test.** As root, the chmod test in `tests/keystore_v2.rs` still cannot make the write fail, because root ignores the directory mode, so it returns early. It now prints a `SKIPPED …` line naming the unit tests above. The test harness captures that line from a passing test, so it shows only with `--nocapture`. The early return is no longer the only coverage of the case.
- This suite was run unprivileged.

## Checks

Run with this engineer's own target directory, and with the pinned pod server binary for the tests that need it.

| Check | Result |
|---|---|
| `cargo fmt -p stratum-signer -- --check` | clean, exit 0 |
| `cargo clippy -p stratum-signer --all-targets --locked -- -D warnings` | clean, exit 0, no warnings |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-signer --no-deps` | clean, exit 0 |
| `cargo test -p stratum-signer --no-fail-fast` | **140 passed, 0 failed**, exit 0 |
| `cargo check -p stratum-controller --all-targets` | clean against this crate |
| `cargo test -p stratum-controller --test step2 e3b_3_controller_refuses` | 1 passed |

**Side effect.** Before the switch to `SIGKILL`, the kill tests briefly used `abort()` (`SIGABRT`). This machine's kernel core pattern pipes to `systemd-coredump`, so those few runs may have left about a dozen test-binary core dumps in the host's coredump store. They are safe to delete. The tests now use `SIGKILL`, which writes no core.

Breakdown of the 140 signer tests:

| Target | Passed |
|---|---|
| Library unit tests | 30 |
| `backup` | 16 |
| `binary` | 6 |
| `keymove` | 11 |
| `keystore` | 19 |
| `keystore_v2` | 12 |
| `secrets` | 4 |
| `signing` | 10 |
| `sockets` | 22 |
| `umask` | 1 |
| Doc tests | 9 |
| Binary unit tests | 0 |

## Needs the lead

1. **S09, a durable destroyed-key record.** Keystore version 2, as the contract states it, unlinks the record on destroy and has no place to keep a revision. The code shows why a record cannot simply be left in place:
   - The start scan lists any unknown name as damaged.
   - A public-key-named file without a secret fails to parse, so it is damaged too.
   - The controller's reconcile destroys damaged public-key-named files at revision 1 (`signer_client.rs`, the orphan pass).
   - `keymove` refuses to run while anything is damaged.

   So the tombstone is in memory only, and after a signer restart a delayed destroy of a key destroyed in an earlier boot is acknowledged, as before. Making it durable needs a contract change; I did not change the on-disk format. Two possible routes:
   - a tombstone line format in the version 2 directory (for example `destroyed-<pk>` holding `rev <n>`), which the scan, the export and the controller's damaged-file handling would all have to know;
   - or a statement in the contract that a destroyed key's revision is remembered for the life of the signer process only.
2. **S17, controller side.** The controller calls `legacy_key_material`, which applies the rule above. The controller's test covers only `node-key` and `.node-key.tmp-*`. A case with a copy under another name (for example `node-key.old` holding a version 1 keystore) would pin the widened refusal end to end. That test is in the controller's crate, not mine.
3. **For the controller engineer: a new 409 answer for destroyed keys (S09).** A 409 `stale_revision` with `state: "destroyed"` is new. The controller's stale handler retries at the signer's revision plus one (`signer_client.rs`, `sync_owner_keys` and `reconcile_keys`). For an enable or disable that retry then gets 404 `unknown_key` and errors out. The handler should treat an answer with state `destroyed` as terminal: the key is gone, and its store row should be marked destroyed or left for the destroy path. A destroy that meets it is already answered idempotently at the same revision.
4. **For the controller engineer: S17, the two lists differ.** The controller's own `scan_state_for_keys` (`boot.rs`) adds the signer's list to a wider name rule of its own: any name starting `node-key` or `.node-key`, and any name of, or starting with, 64 lower-case hex digits (with or without a leading dot). The union is fail-closed and compatible. But `keymove` refuses only what the signer's rule lists, so a file such as `node-key.bak` with non-keystore content passes `keymove` and is then refused by the controller. That is acceptable, since the operator removes it, but the README's upgrade steps should say that the controller may name files that `keymove` did not. Also, the controller repeats the header `stratum-keystore v` as its own constant. The signer does not export it.
5. **S16, choice of code.** I answer `null` with 400 `payload_rule`, not `bad_request`, reading the contract's body rule as covering it. If the lead prefers `bad_request`, it is a one-line change in `server.rs`.
