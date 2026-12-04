# Step 3b-1 review fixes: `stratum-controller` (S01 to S08, S17, S32, S43, D1, D2)

Date: 4 December 2026. Scope: `crates/stratum-controller` only, in the primary checkout. Nothing is staged or committed. The findings are in [step-3b1-code-review.md](../../expectations/step-3b1-code-review.md). The contract is [step-3b.md](../../expectations/step-3b.md), revision 1 (3b-1 parts), with [step-3a.md](../../expectations/step-3a.md), revision 5.

## Read first: what other crates see

- **Restore now needs both identity files (D1).** `stratumd restore` requires `--identity-file` and `--signer-identity-file`. The first is the backup recipients' identity and decrypts the store, the configuration and the pod archive. The second is the signer's export identity and decrypts the keystore. Both are required, even when they are the same file. Without the second, clap exits with status 2 and nothing is written.
  - **Compose (`deploy/compose.yml`, `restore` service).** The command must gain `--signer-identity-file /restore/signer-identity`, and the input directory must hold that file (mode 0600, UID 65532). If the operator uses one identity for both, the same path can be given twice.
  - **`deploy/README.md`** describes the flag as optional. It is now required.
  - **The e2e harness** (`stratum-e2e`, `support/offline.rs`) already passes both flags in the checkout as it stands (another engineer's edit).
- **The backup format is now 3 (S43).** A new backup directory holds exactly:
  - `stratum.db.age` (the store snapshot, `age` to the backup recipients);
  - `stratum.toml.age` (the head configuration, `age` to the backup recipients);
  - `node-key.age` (the signer's export to its own recipients);
  - `manifest.json`;
  - `pods.tar.zst.age`, on a node with pods.

  In the signed manifest, `format_version` is 3 and `files` lists those names in that order. `pod_archive` is present exactly when the pod archive is. Restore still reads formats 1 and 2. The signer's `backup_manifest` purpose needed no change: it does not check versions or names.
  - **`stratum backup` (`stratum-node-cli`) refuses every format 3 manifest**, with exit 7 and "this client reads versions 1 and 2". `check_manifest_content` must accept version 3 with the names above, and `pod_archive` optional. Until it does, these fail:
    - the controller's acceptance test `cli::stratum_client_drives_setup_apply_and_backup`, the one failing test in this crate;
    - every e2e test that runs `stratum backup`: `backup.rs`, `restore3a.rs` (twice) and the E3b.4 test in `step3b1.rs`.
  - **The state volume needs room for one more store copy while a backup runs.** The plaintext snapshot is now staged beside the live database, not in the backup volume, and removed once encrypted. Peak use of the state volume roughly doubles the store's size during a backup.
- **A controller can now start while the signer is down (S02).** This holds only when the store already names the node. `/readyz` is then 503 `degraded` with `signer.reachable = false`. A first start still needs the signer. A different node key at the signer is still a refusal. An e2e test that expects `stratumd serve` to refuse with an existing store and a stopped signer would now see it serve.
- **No `/readyz` field was added or changed.**
- **`verify-restore` now also lists installations whose key was destroyed (S08).** Its `installations N` count includes them. The e2e E3b.4 test's "installations 2" still holds, because its flow destroys no key before the backup.
- **Dependents still compile.** `cargo check -p stratum-e2e -p stratum-node-cli --all-targets --locked` finished clean against this crate. `RestoreError` is `#[non_exhaustive]`, so its new variants break no match.
- **`BootError::LegacyKeyMaterial` lists more names (S17).** See S17 below.
- **New public items, all additive and documented:**
  - `AppKeyFault`, `SIGNER_RETRY_BASE`;
  - `ServeOptions::with_signer_retry_base`, `ServeOptions::with_app_key_fault`;
  - `ServerHandle::signer_reconciled`;
  - `BACKUP_FORMAT_VERSION_SEALED`, `BACKUP_DATABASE_SEALED`, `BACKUP_CONFIG_SEALED`, `BACKUP_FILES_SEALED`;
  - `RestoreError::SealedDecrypt`, `RestoreError::SealedTooLarge`;
  - `SignerBridgeError::InjectedFault`, `SignerBridgeError::UnexpectedAnswer`;
  - the field `RestoredKeySummary::destroyed`. No crate constructs that struct.
- **No new dependency.** The encryption of the store and the configuration uses `stratum-signer`'s `ArchiveWriter` and `ArchiveReader`, the `age` stream code the pod archive already uses. There is no new envelope. No `unsafe`.

## Outcome

| Finding | Verdict | Test (fails before, passes after) | Mutation or evidence |
|---|---|---|---|
| S01 | Confirmed, **fixed** | `review_3b1::s01_failed_key_sync_is_retried_without_a_boot_change` | Worker not spawned: "timed out waiting for: the signer disables the key" |
| S02 | Confirmed, **fixed** | `review_3b1::s02_controller_starts_degraded_while_the_signer_is_down`; `identity::e1_11_removed_key_refuses_start_and_creates_nothing` (rewritten) | Degraded branch disabled: "node start: Signer(...)" |
| S03 | Plausible, reproduced, **needs the lead** | Scratch test only (below) | Store `key_rev` 2, confirmation `Enabled` at 8, not listed |
| S04 | Confirmed, **fixed** | `review_3b1::d2_a_window_call_that_sees_a_new_boot_leads_to_a_reconcile` | With D2's mutation: the planted orphan survives |
| S05 | Confirmed, **fixed** | `review_3b1::s05_a_reconcile_that_lists_a_key_raises_the_directory_revision` | `directory_changed` dropped from the reconcile: the "listed at revision N, above N" assertion fails |
| S06 | Confirmed, **fixed** | `review_3b1::s06_an_answer_in_another_state_is_not_recorded` | Answer check always passes: the first assertion fails (a confirmation at the key's revision) |
| S07 | Confirmed, **needs the lead** | None | The signed content is the signer's `wire::BackupManifest` (`deny_unknown_fields`) |
| S08 | Plausible, reproduced, **fixed in part** | `review_3b1::s08_verify_restore_lists_a_destroyed_key_installation` | Undestroyed keys only: "left: [\"inst-kept\"] right: [\"inst-gone\", \"inst-kept\"]" |
| S17 (controller) | Confirmed, **fixed** | `review_3b1::s17_any_key_file_in_state_refuses_the_start` | Scan results ignored: `node-key.old` starts the node |
| S32 | Plausible, confirmed, **tests repaired** | `review_3b1::s32_crash_after_key_creation_then_backup`; `review_3b1::s32_secret_search_and_corrupted_challenge` | Orphan destroy removed: key survives restart. App-key challenge loop skipped: `verify-restore` passes a corrupted proof |
| S43 | Confirmed, the contract requires it, **fixed** | `backup::e1_15_backup_succeeds_and_holds_no_plaintext_key` (extended); `restore::s43_wrong_backup_identity_is_refused`; `review_3b1::s43_a_leftover_plaintext_snapshot_is_removed_at_start` | Plaintext written under the `.age` names: "holds no plaintext configuration" fails. Start-up cleanup call removed: the leftover snapshot stays |
| D1 | Confirmed, **fixed** | `restore::d1_restore_requires_both_identities` | Flag given a default: exit 1 "identity file refused", not 2 |
| D2 | Confirmed, **fixed** | `review_3b1::d2_a_window_call_that_sees_a_new_boot_leads_to_a_reconcile` | `is_reconciled` back to "ever reconciled": "the reconcile the window call led to destroyed the orphan" fails |

**How "fails before" was shown.** Each mutation reverts one fix in a copy of the workspace outside the checkout. Each was run against the named test, which failed with the message shown, and was then reverted. The shared checkout was never mutated. What each mutation does:

- **S01:** the key sync worker is not spawned, which leaves the pre-fix code path.
- **S02:** the degraded branch is disabled, which gives the pre-fix refusal.
- **D1:** the flag is optional through a default, not through the old fallback to `--identity-file`. With the old fallback the restore would have succeeded; the test refuses both.
- **S43:** the store and configuration are written in plaintext under the new `.age` names. The old code used the old names, which the file-set assertion also refuses.
- **Every other finding:** the mutation removes the one line or check the fix added.

## Per finding

### S01: failed signer sync after suspend, resume or remove not retried. CONFIRMED, FIXED

- **Checked.** `lifecycle.rs` logged "deferred" and nothing retried. `readyz` reconciled only on a boot change or before the first reconcile.
- **Fix: a key sync worker** (`keysync.rs`, spawned for every node, joined at shutdown before the state lock is released).
  - It runs a reconcile while the bridge is not reconciled for the signer's current boot, or while any undestroyed key is unsettled. A key is unsettled when it is pending destruction, never confirmed, confirmed in another state than the store wants, or confirmed below `key_rev`. The test is `<`, not `!=`, so a signer that is ahead (S03) does not loop for ever.
  - A failed suspend, resume or remove sync wakes it at once (`request_sync`).
  - After a failure it waits with a doubling delay from `SIGNER_RETRY_BASE` (1 s) up to 30 s.
  - **"Bounded" is read as a bounded delay, not a bounded number of attempts.** The contract says the controller "retries the signer until it answers", so the attempts are not counted. The bound is the 30 s cap between them.
  - Every failed attempt is logged at `warn` with its number, the next delay and the reason. `signer` stays in the readiness `degraded` set while a reconcile has failed or found the keystore and the store disagreeing.
  - It probes the signer before taking any lock. It takes the writer lock before the core lock: keys are destroyed only under the writer lock (contract, Restore), and every other holder takes it in that order. Readiness only tries the writer lock, so a running backup never stalls `/readyz`.
- **Test.** The relay drops the first `/disable` after a suspension; the signer's boot does not change. The worker resends it, the signer reports the key disabled, and the store records the confirmation at `key_rev`. The same is done for `/enable` after the resume, and the key reaches `app_keys`. No `/readyz` call is made.

### S02: no start while the signer is down. CONFIRMED, FIXED

- `boot` now reads the stored node DID first. If the signer cannot be reached (or the start's reconcile fails) and the store names the node, it starts with a bridge that has no boot identifier and `signer` degraded. `NodeDidConflict` and `WrongNode` stay fatal. With no stored DID, the start is refused as before.
- **Test.** A first start with no signer is refused (`BootError::Signer`). Then, with a stored DID and the signer stopped:
  - the node starts and `/readyz` is 503 `degraded`, `signer.reachable = false`, `boot` null;
  - the gate's directory answers and lists the active member;
  - a backup is 409 `keys_inconsistent` and writes nothing;
  - after the signer starts, readiness returns to 200 and the backup succeeds.
- **E1.11 test rewritten.** `e1_11_removed_key_refuses_start_and_creates_nothing` asserted that a stopped signer refuses every start, which contradicts E3b.35a. It now asserts the first-start refusal. With a stored DID it asserts the degraded start and the recovery. The secret search test (E1.12) was changed the same way: its refused `serve` now uses a never-started state directory, and its degraded restored node's `/readyz` answer is searched too.

### S03: a signer ahead of the store's revision is never listed. PLAUSIBLE, REPRODUCED, NEEDS THE LEAD

- **Reproduced in a scratch test, not added to the repository** (it would fail until the store changes).
  1. Create and enable a key; it is listed.
  2. Disable it at the signer directly at `key_rev + 5`, then enable it at `key_rev + 6`.
  3. Reconcile. The store keeps `key_rev` 2 and records `Enabled` at revision 8. `directory_app_keys` requires `confirmed_rev = key_rev`, so the key is never listed again.
- **No store function exists to raise `key_rev`** to an answered revision with an audit record. The controller cannot fix this alone. The worker treats such a key as settled, so it does not retry it for ever (the S01 predicate).

### S04: a window call that sees a new boot does not reconcile; confirmations stamped with the listing's boot. CONFIRMED, FIXED

- **One method for every answer that carries a boot.** Every answer passes through `observe_boot`: listing, enable, disable, destroy, window open and window close.
  - A new boot moves `last_boot`, which un-reconciles the bridge (D2), and wakes the worker.
  - The fixture's `open_app_window` and `close_app_window` reconcile before returning when their answer brought a new boot.
  - `open_window` no longer reopens other windows itself. The reconcile does that, for enabled keys only. It reopens all of them the first time it runs for a boot, and elsewhere wherever the signer reports none.
- **Per-answer boots.** Each confirmation that results from a change records the boot of that answer. A pass in which any answer carried another boot than the listing's does not count as reconciled.
- **Test.** This is D2's test: a signer restart, then a window call as the first call to see the new boot.
  - A key planted at the restarted signer with no store row is destroyed before the call returns.
  - The other remembered window works again for signing.
  - The stored confirmation names the new boot.
- **The stamping half is checked by reading only.** It cannot be told from the old code by this test, because both listing and answer carry the new boot there. Staging a restart between a listing and a change needs the relay to fake a boot mid-pass; the result is overwritten by the next pass, so it was not observable.

### S05: a readiness reconcile changes `app_keys` without a new revision. CONFIRMED, FIXED

- Every reconcile now runs through `keysync::reconcile_held`: readiness, the worker, the fixture's reconcile and the backup's pre-check. It compares `directory_app_keys()` before and after, and the caller announces a directory change only when the list differs.
- **Test.** Every enable after a resume is dropped until the revision after the resume has been read. Then the relay stops interfering. The key appears in `app_keys` only at a higher revision.

### S06: the confirmation records the requested state, not the answered one. CONFIRMED, FIXED

- `change_checked` checks every answer before anything is recorded, in `sync_owner_keys` and in `reconcile_keys`, including the stale-revision retry.
  - The answer must name the same key and the requested state.
  - For enable and disable it must also name the requested revision. A destroy of an already destroyed key answers the signer's own revision, so only key and state are checked there.
  - A mismatch is `SignerBridgeError::UnexpectedAnswer`, and nothing is recorded. The recorded state is the answer's.
- **Test.** Every `/disable` answer is rewritten to `enabled`, and the signer's listing is withheld.
  - After the suspension, nothing is recorded at the key's revision. The old code recorded `Disabled` there; the mutated check records `Enabled`.
  - Once the relay stops, the worker confirms the key `Disabled` at `key_rev`.

### S07: the manifest does not record the export recipients. CONFIRMED, NEEDS THE LEAD

- The signed content is `stratum_signer::wire::BackupManifest`, re-serialised by the signer field by field, with `deny_unknown_fields`. The controller's `Manifest` mirrors it, also with `deny_unknown_fields`. Any field the controller added would be refused by the signer or dropped from the signed bytes. See "Needs the lead" for the field.

### S08: `verify-restore` omits destroyed keys' installations. PLAUSIBLE, REPRODUCED, FIXED IN PART

- **Reproduced.** Two members each hold a key; the second member is removed (its key destroyed) before the backup. `verify-restore` listed only the kept installation.
- **Fix.** The report is built from every key row. `RestoredKeySummary` gains `destroyed`, and its line prints `state destroyed`. The challenge still covers undestroyed keys only, as the contract says.
- **Not fixed: the installation's own state** (`pending_consent`, `active`, `withdrawn`, `removed`). The store has an `installation` table but no reader, and no 3b-1 flow fills it. The "state" printed is still the key's. See "Needs the lead".

### S17 (controller side): the start check looks only for `node-key` and `.node-key.tmp-*`. CONFIRMED, FIXED

- At start, the controller now also scans the top level of the state directory itself and refuses:
  - any name beginning `node-key` or `.node-key`;
  - any name beginning with 64 lower-case hex digits, or with a dot and 64 such digits (a version 2 key file or its temporary);
  - any regular file whose first bytes are the keystore header `stratum-keystore v`;
  - a file it cannot read.
- Files are opened as `fsutil::open_regular` opens them (no symbolic link followed, no blocking on a FIFO, checks on the handle). Only the header's length is read, and content is never logged. Names are compared as bytes; a name that is not UTF-8 is listed lossily but cannot slip past.
- Names the controller does not write are logged at `warn` and not refused. The plaintext snapshot scratch file of S43 is removed before the scan.
- The header prefix is repeated here because `stratum-signer` does not export it.
- **Test.** Each of `node-key.old`, a 64-hex name, `.<64 hex>.tmp-1`, `notes.txt` holding a keystore, and `node-key` refuses the start and is named. An unrelated `operator-notes.txt` starts the node and appears in the log.
- Subdirectories are not scanned. The state volume holds none of its own.

### S32: controller test gaps. PLAUSIBLE, CONFIRMED, TESTS REPAIRED

- **Crash between creation and record.** `ServeOptions::with_app_key_fault(AppKeyFault::AfterSignerCreate)` stops the key fixture after the signer creates the key and before the store records it.
  - While the controller runs, the backup refuses `keys_inconsistent`.
  - After the restart (the crash), the start's reconcile destroys the key, and the backup succeeds.
  - Mutation: the orphan destroy removed from the reconcile. The key survives the restart and the test fails.
- **Secret search extended to the signer's files.** The test has two application keys, a backup, a restore and `verify-restore`. Then:
  - no file in either volume outside the signer's `keys` directories holds any of four encodings (raw, lower and upper hex, base64) of the node key or either application key;
  - the captured log holds none of them;
  - inside each `keys` directory every secret is only in its own key file.
  - **Not done here: controller memory.** In this test harness the controller and the signer share one process, so a memory search cannot tell a controller copy from the signer's own. It belongs in the e2e suite, where they are separate processes.
- **`verify-restore` challenge failure.** A relay in front of the restored signer changes one hex digit of the signature in the second challenge answer (the first application key's; the node's comes first). `verify-restore` must fail.
  - Mutation: the application-key challenge loop skipped. The test then fails at "a corrupted application key challenge fails verify-restore".
- **The relay** (`tests/step2/relay.rs`) is a Unix socket fixture. It forwards to the signer and can drop a matching request or rewrite the JSON of its answer, for the nth match or for the next N matches. S01, S05, S06 and S32 use it.

### S43: store and configuration written unencrypted. CONFIRMED; THE CONTRACT REQUIRES IT; FIXED

- **Why the contract requires it.** Contract, Restore: "The keystore export is encrypted to the signer's recipients; the store, configuration and pod data to the backup recipients (Step 2). … Restore takes an identity for each and refuses to start without both." Step 1's E1.15 listed a plaintext snapshot and configuration. 3b names the store and configuration among what goes to the backup recipients. Without that, a node with no pods would need no backup identity at restore, which "refuses to start without both" rules out. The contract's change tables do not list the format change; that is a gap in the tables, not a reason to read the bullet differently.
- **Backup.**
  - The `VACUUM INTO` snapshot is taken beside the live database, as `.backup-snapshot-<hex>` in the state directory, so the backup volume never holds a plaintext store.
  - The snapshot is read back and checked as before, then streamed through `ArchiveWriter` to the backup recipients into `stratum.db.age`, synced, and the plaintext removed. A guard removes it on any error, and the next start removes one a crash left (`review_3b1::s43_a_leftover_plaintext_snapshot_is_removed_at_start`).
  - The configuration text goes to `stratum.toml.age` the same way.
  - The manifest is format 3 and lists the encrypted names.
- **Restore.**
  - The listing must be one format's exact set; a mix is refused.
  - The manifest's version must match the listing (version 3 for encrypted names), and hashes and sizes are of the encrypted files.
  - After the keystore decrypts with the signer identity, the two files are decrypted with the backup identity into staging. Output is bounded: at most the database limit (64 GiB) and the configuration document limit. Encrypted sizes are bounded by the same plus `age` overhead.
  - An authentication failure is `SealedDecrypt`; too much plaintext is `SealedTooLarge`. The rest of restore is unchanged.
- **Formats 1 and 2** (Step 1 to 3a) are still restored. That is the documented upgrade path (`import_keystore` reads a version 1 export for the same reason), so it is not dead code.
- **Tests.**
  - E1.15 now asserts the format 3 file set and version.
  - No published file contains `SQLite format 3` or the configuration text.
  - The decrypted snapshot's audit tail is the manifest checkpoint, and the decrypted configuration is the head text.
  - No scratch snapshot is left behind.
  - A restore with the right signer identity and a wrong backup identity is refused with "stratum.db.age could not be decrypted", and nothing is written.
  - The Step 1, 2 and 3a backup and restore tests were moved to the new names; they decrypt where they used to read plaintext.

### D1: restore accepted a missing signer identity. CONFIRMED, FIXED

- `--signer-identity-file` is now a required `PathBuf`, and the fallback to `--identity-file` is deleted. The library functions already required both.
- **Test.** Without the flag, the exit status is 2 and the message names the flag. Neither destination exists afterwards.

### D2: `is_reconciled` true after any reconcile. CONFIRMED, FIXED

- `is_reconciled()` is now `reconciled_boot.is_some() && reconciled_boot == last_boot`, and every answer updates `last_boot` (S04). The backup's reconcile gate, readiness and the worker all use it.
- **Test.** See S04.

## Checks

Run with this crate's own target directory and the pinned pod server binary (0.5.0-alpha.26).

| Check | Result |
|---|---|
| `cargo fmt -p stratum-controller -- --check` | clean |
| `cargo clippy -p stratum-controller --all-targets --locked -- -D warnings` | clean |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-controller --no-deps --locked` | clean |
| `cargo test -p stratum-controller --no-fail-fast --locked` | unit 55 passed; `acceptance` 86 passed, 1 failed; `real_pod` 2 passed; `step2` 86 passed, 1 ignored (needs `unshare -rm`, as before); doc tests 4 passed |

The one failure is `acceptance::cli::stratum_client_drives_setup_apply_and_backup`. It drives the `stratum` client binary, which refuses the format 3 manifest (exit 7). It passes once `stratum-node-cli` accepts format 3; see "Needs the lead".

## Needs the lead

1. **`stratum-node-cli`: accept backup format 3 (S43).** `check_manifest_content` (in `session.rs`) and the constants in `wire.rs` must accept `format_version` 3 with files exactly `stratum.db.age`, `stratum.toml.age`, `node-key.age`, then `pods.tar.zst.age` when `pod_archive` is present (optional in format 3). Keep 1 and 2 readable.
2. **Compose, README and e2e: pass `--signer-identity-file` to `stratumd restore` (D1).**
   - Compose: the `restore` service command gains `--signer-identity-file /restore/signer-identity`, and the comment block lists the file.
   - `deploy/README.md`: the flag is required, not optional.
   - `stratum-e2e` `support/offline.rs`: pass it.
3. **`stratum-signer`: the export recipients in the manifest (S07).**
   - Add `#[serde(default, skip_serializing_if = "Vec::is_empty")] pub keystore_recipients: Vec<String>` to `wire::BackupManifest`, after `pod_archive`.
   - The controller then mirrors it in `Manifest` and copies `ExportResponse::recipients` into it. That is two lines, ready once the field exists.
   - Optionally the signer could check, when signing, that the list equals its own configured recipients.
4. **`stratum-store`: raise `key_rev` to a signer revision that is ahead (S03).**
   - Something like `adopt_app_key_revision(pk, rev, state, boot, now)`. It sets `key_rev = rev` only when `rev > key_rev` and the answered state is the state the store wants, records the confirmation in the same transaction, and audits it (a `key.revision_adopted` record or a `key.enabled` / `key.disabled` detail).
   - The controller would call it from `reconcile_keys` where it now records a confirmation above `key_rev`.
   - It also needs a ruling on how the signer can get ahead at all; the review could not show a path.
5. **`stratum-store`: an installation reader (S08).** A `Store::installations()` returning id, owner, generation and state lets `verify-restore` print the installation's state beside the key's. Until 3b-2 fills the table there is nothing to print.
6. **`stratum-signer`: export the keystore header prefix (S17).** A public constant would replace the copy of `stratum-keystore v` in `boot.rs`. A `legacy_key_material` that matched the broader rules would make the controller's own scan redundant.
7. **Controller memory in the E1.12 search (S32).** This needs separate processes, so it belongs in the e2e suite.
