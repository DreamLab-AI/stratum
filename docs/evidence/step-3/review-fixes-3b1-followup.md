# Step 3b-1 review fixes, follow-up: the cross-crate items (format 3 in the client, S07, S22 call sites, destroyed-key answers, S17 constant)

Date: 4 December 2026. Scope: `crates/stratum-node-cli`, `crates/stratum-signer`, `crates/stratum-controller` and `crates/stratum-store`, in the primary checkout. Nothing is staged or committed. The items are the ones the three earlier reports left for the lead ([signer](review-fixes-3b1-signer.md), [controller](review-fixes-3b1-controller.md), [store, gate and client](review-fixes-3b1-store-gate-cli.md)), as the lead decided them. The findings are in [step-3b1-code-review.md](../../expectations/step-3b1-code-review.md). The contract is [step-3b.md](../../expectations/step-3b.md), revision 1 (3b-1 parts), with [step-3a.md](../../expectations/step-3a.md), revision 5. `crates/stratum-e2e` and `deploy/` were not touched.

## Read first: what other crates see

- **`stratum backup` reads backup format 3 (S43 follow-up).** The client accepts `format_version` 3 with files exactly `stratum.db.age`, `stratum.toml.age`, `node-key.age`, then `pods.tar.zst.age` when the manifest carries `pod_archive`. In format 3 the pod archive is optional, so its presence follows `pod_archive`, not the version. Formats 1 and 2 are read as before. Any other version is refused with exit 7 and "this client reads versions 1, 2 and 3".
- **The backup manifest gains `keystore_recipients` (S07).** It is a list of the post-quantum `age` recipients' public values that the keystore export is encrypted to.
  - It is on `stratum_signer::wire::BackupManifest` and on the controller's `Manifest`, after `pod_archive`, with `#[serde(default, skip_serializing_if = "Vec::is_empty")]`.
  - The controller fills it from the export answer. Export is refused when no recipient is configured, so **every new backup's manifest carries a non-empty list**. Each value is a post-quantum recipient of about 2,000 characters.
  - A manifest without the field (formats 1 and 2, and every older backup) parses and signs exactly as before: an empty list is not serialised.
  - The client tolerates it in any format. `--json backup` adds `"keystore_recipients": [...]` to its report, and the text output adds the line "keystore sealed to N signer recipient(s)" (the count only, given the length).
- **`Store::mark_all_app_keys_restored` is removed (S22).** `mark_all_app_keys_restored_with_operation(now, operation_id)` is the only form left. Restore passes the restore's own identifier: the hex ID of the manifest event that its `node.restored` record already names.
- **Key destruction records name the removal's operation (S22).** After `remove`, the `key.destroyed` record written by the route's own sync carries the removal's `operation_id`. The reconcile that finishes a destroy-pending key later (after a restart, or after a failed sync) still writes none, since the store does not keep the removal's operation on the key. There is no schema change.
- **The controller treats the signer's destroyed-key answers as final (signer S09).** For a key the store holds as destroyed or pending destruction:
  - a destroy answered 409 `stale_revision` with state `destroyed`, or 404 `unknown_key`, confirms the destruction;
  - it is not retried, and no error or warning is logged;
  - no confirmation is recorded, since a refusal carries no boot identifier and a destroyed row needs none.

  Any other refusal stays an error. That includes a 404 with another code, and a 409 in another state. An enable or disable refused as stale in state `destroyed` is no longer retried at the signer's revision plus one, which could only meet 404. It is still returned as an error, and a live row is never marked destroyed.
- **New public constant `stratum_signer::KEYSTORE_HEADER_PREFIX` (S17).** It is `"stratum-keystore v"`, documented with a compiled example. It replaces the crate-private `HEADER_PREFIX` inside the signer (keystore, keymove, export) and the copied literal in the controller's `boot.rs`. Both name checks are unchanged.
- **Two untracked files I did not create were edited** (the controller engineer's new test files, inside my assigned crate):
  - `crates/stratum-controller/tests/step2/review_3b1.rs`: four new tests (`s09_a_stale_answer_in_state_destroyed_confirms_the_destruction`, `s09_an_unknown_key_answer_confirms_the_destruction`, `s09_any_other_refusal_of_a_destroy_is_not_final`, `s09_a_disable_meeting_a_destroyed_key_is_not_retried`) and three helpers (`remove_with`, `destroyed_records`, `suspended_key`) appended; imports widened; and an S22 assertion block appended to the end of the existing `s08_verify_restore_lists_a_destroyed_key_installation`. Nothing else in the file changed.
  - `crates/stratum-controller/tests/step2/relay.rs`: a new `Action::Answer` and `Relay::answer_next`, which answer in the signer's place with a fixed status and body without forwarding; the module doc says so. The existing drop and rewrite behaviour is unchanged.
- **No new dependency. No `unsafe`.** No wire answer of the signer changed. `stratum-e2e` compiles against all of this (`cargo check -p stratum-e2e --all-targets`, clean).

## Outcome

| Item | Verdict | Test (fails before, passes after) | Mutation or evidence |
|---|---|---|---|
| 1. Client reads format 3 | **Fixed** | `sign_audit_backup::backup_accepts_the_format_three_manifest_without_pods`, `…_with_pods`, `backup_refuses_a_format_three_manifest_with_a_wrong_file_list`, `backup_refuses_an_unknown_format_version`; formats 1 and 2 by the existing `backup_verifies_the_manifest_…`, `backup_accepts_the_format_two_manifest_…`, `backup_refuses_an_inconsistent_pods_manifest`. The controller's `acceptance::cli::stratum_client_drives_setup_apply_and_backup` now passes | Before (format 3 arm removed): the three format 3 tests fail with exit 7. Mutation "format 3 forbids pods": `…_with_pods` and the wrong-list test fail |
| 2. S07 recipients in the manifest | **Fixed** | `sockets::s07_the_backup_manifest_signs_the_export_recipients` (signer); `backup::e2_22_backup_with_pods` (controller, new assertion) | Before: the signer test does not compile (no field). Mutation "controller writes an empty list": e2_22 fails with "left: [] right: [\"age1pq1…\"]" |
| 3. S22 call sites | **Fixed** (restore, removal); the reconcile path writes none, as decided | `review_3b1::s08_verify_restore_lists_a_destroyed_key_installation` (new assertion); `review_3b1::s09_a_stale_answer_…`, `s09_an_unknown_key_answer_…` (removal's operation); `s09_any_other_refusal_…` (reconcile names none) | Mutation "restore passes `restore`": s08 fails with "left: Some(\"restore\") right: Some(\"5098…\")". Mutation "sync passes `None`": both s09 confirmation tests fail |
| 4. Destroyed-key answers final | **Fixed**. It was not handled before | `review_3b1::s09_a_stale_answer_in_state_destroyed_confirms_the_destruction` (409), `s09_an_unknown_key_answer_confirms_the_destruction` (404), `s09_any_other_refusal_of_a_destroy_is_not_final`, `s09_a_disable_meeting_a_destroyed_key_is_not_retried` | Four mutations, below; each caught by exactly the test meant for it |
| 5. S17 constant | **Done** | `keystore` doctest; the existing `e3b_3_*` and `review_3b1::s17_any_key_file_in_state_refuses_the_start` | A refactor: the same bytes. Covered by the existing start-check tests |

## Per item

### 1. The client reads backup format 3

- **Checked.** `check_manifest_content` matched the version to "pods or not" (1 = no, 2 = yes) and refused anything else. The controller now writes format 3 (S43), so `stratum backup` failed with exit 7 after the backup was taken. This was the controller's one failing acceptance test.
- **Fix** (`session.rs`, `wire.rs`):
  - New `BACKUP_FORMAT_VERSION_SEALED = 3` and `BACKUP_FILES_SEALED`.
  - Each version now maps to a pods rule and a file list:
    - 1: no pods, `BACKUP_FILES`;
    - 2: pods required, `BACKUP_FILES`;
    - 3: pods optional, `BACKUP_FILES_SEALED`.
  - The expected list is that file list plus `pods.tar.zst.age` exactly when `pod_archive` is present. So a format 3 manifest that describes an archive it does not list, or lists one it does not describe, is refused by the exact-list check.
  - `keystore_recipients` is parsed with a default, and shown as described above.
- **Tests.** The client's fake node gained six manifest kinds: `Sealed`, `SealedWithPods`, `SealedWithPlainFiles`, `SealedFactsWithoutArchiveFile`, `SealedArchiveFileWithoutFacts` and `FormatFour`.
- **Documentation.** The client README's `stratum backup` row now describes all three versions.

### 2. S07: the export recipients in the backup manifest

- **Fix.** The field was added as the controller report proposed, on both types, after `pod_archive`, so the signer's promise of the same field order holds. The controller copies `ExportResponse::recipients` into it.
- **Signature coverage.** The signer serialises the whole `BackupManifest` as the event content, and the event ID and signature are over the content.
  - The test signs a manifest with two recipients, verifies it, and reads them back from the signed content.
  - It changes one recipient inside the signed event's JSON and shows that `SignedEvent::from_json` refuses it.
  - It also shows that a manifest with an empty list signs content with no `keystore_recipients` member and ending at the file list, which is the same bytes as before the field existed.
- **Restore** reads the field through the controller's `Manifest` (`deny_unknown_fields`) without using it.
- **Not added:** the optional signer-side check that the list equals the signer's configured recipients. It is not trivial: the signer would have to read its recipients file while signing. The lead made it conditional.

### 3. S22: operation IDs on key records

- **Checked first.** The controller engineer had done none of this. Restore called `mark_all_app_keys_restored(now)`, and both `mark_app_key_destroyed` call sites passed `None`.
- **Restore** (`restore.rs`, `finish_staged_store`) passes `event.id().to_hex()`, the same value its `node.restored` record stores as `manifest_event`. The store takes the identifier as free text, with no format or length rule.
- **Removal.** `sync_owner_keys` takes `operation_id: Option<&str>`. The three lifecycle routes pass their `Mutation`'s operation ID. Only the destroy branch uses it: suspend and resume already record their operation on the key records the store writes.
- **Reconcile** passes `None`, with a comment saying why.
- **Store.** `mark_all_app_keys_restored` is deleted. Its rustdoc moved to the remaining method, so no intra-doc link is left dangling. `restore_app_keys` now takes `&str`, not `Option<&str>`. The one store test that called the old method (`app_keys.rs`) uses the new one.

### 4. The signer's answers for a destroyed key

- **Checked first.** This was not handled:
  - `sync_owner_keys` sent a destroy with `OnStale::Refuse`, so a 409 in state `destroyed` was an error, then a warning, then a worker retry.
  - Enable and disable retried at the signer's revision plus one and then met 404.
  - Reconcile phase 2 returned any refusal as an error.
- **Fix** (`signer_client.rs`):
  - `destroy_final` wraps the destroy for a destroyed or destroy-pending row. It maps 409 `stale_revision` with `current.state == destroyed`, and 404 with code `unknown_key`, to `Destroyed::AlreadyGone`.
  - `sync_owner_keys` (destroy branch) and reconcile phase 2 use it. On `AlreadyGone` they mark the row destroyed, with the removal's operation in the sync, and record no confirmation.
  - `change_checked` no longer retries a stale answer whose state is `destroyed`.
- **How the tests make the answers:**
  - **409.** After the suspension, the key is destroyed directly at the signer at the store's revision plus five. The removal's destroy at revision plus two is then below the tombstone, and the real signer answers 409 `stale_revision`, `destroyed`.
  - **404.** The relay answers the destroy with 404 `unknown_key`.
  - In both, the relay drops `GET /v1/keys`, so the key sync worker cannot settle the key. Only the inline handling can. Each test asserts that the row is destroyed when the removal returns, that exactly one destroy was sent, and that the `key.destroyed` record names the removal's operation ID.
- **The lead's "404 after a restart" does not occur for a destroy** with the signer as it stands.
  - `Custody::change_absent_key` acknowledges a destroy of a key it does not hold with no tombstone, at any revision. After a restart, the controller's destroy is answered 200 `destroyed` and handled as before.
  - 404 `unknown_key` is the answer to an enable or disable above the tombstone, or after a restart. The controller sends neither for a destroyed or destroy-pending row, because the route holds the core lock while it syncs.
  - The 404 branch is therefore defensive, and its test is synthetic, via the relay. The real signer's answers are also listed in the signer report's S09 table.
- **Mutations** (each reverted; the source was restored and checked by hash):
  - M1, 409 not mapped: `s09_a_stale_answer_…` fails.
  - M1b, 404 not mapped: `s09_an_unknown_key_answer_…` fails. (A first attempt at M1 wrote `false && A || B`, which left the 404 arm live; it was corrected and run again.)
  - M2, retry kept for state `destroyed`: `s09_a_disable_meeting_…` fails.
  - M3, the sync passes `None`: both confirmation tests fail on the operation ID.
  - M4, any 404 code is final: `s09_any_other_refusal_…` fails.

### 5. S17: the keystore header prefix

- The signer's `pub(crate) HEADER_PREFIX` is now `pub const KEYSTORE_HEADER_PREFIX`, re-exported at the crate root and documented with an example that compiles. The example also shows that the keys directory's marker (`stratum-keystore-dir v`) does not match.
- `export.rs`'s own copy of the literal now uses it too.
- `boot.rs` defines `KEYSTORE_HEADER_PREFIX: &[u8] = stratum_signer::KEYSTORE_HEADER_PREFIX.as_bytes()`. The comment that said the signer does not export it is replaced.
- Both scans, `legacy_key_material` and the controller's wider name rule, are unchanged.

## Checks

Run with a private target directory and the pinned pod server binary, on the four crates `stratum-node-cli`, `stratum-signer`, `stratum-controller` and `stratum-store`:

- `cargo fmt -- --check`: clean.
- `cargo clippy --all-targets --locked -- -D warnings`: clean. Two findings on the way were fixed: a redundant `clone`, and a redundant closure in a test.
- `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`: clean.
- `cargo test --no-fail-fast`: **760 passed, 0 failed, 1 ignored** (the ignored test is `e3a_purge`'s mount namespace test, ignored before this work because the build container refuses `unshare`).

| Crate | Passed | Of which doctests |
|---|---|---|
| `stratum-controller` | 238 (unit 55, acceptance 87, real_pod 2, step2 90 with 1 ignored) | 4 |
| `stratum-node-cli` | 230 (`sign_audit_backup` 15, 5 of them new) | 26 |
| `stratum-signer` | 142 (`sockets` 23, 1 new) | 10 (1 new) |
| `stratum-store` | 150 | 6 |

- `acceptance::cli::stratum_client_drives_setup_apply_and_backup`, the controller's one failing test in its report, **passes**.
- `cargo check -p stratum-e2e --all-targets`: compiles clean against these changes, in a separate target directory. The e2e tests themselves were not run: they need Docker, and that crate is another engineer's.

## Needs the lead

1. **Documentation outside these crates still describes the old behaviour** (not my paths):
   - `docs/diagrams/published/03-node-cli.md` (PUB-03.6 invariant) and `docs/diagrams/REGISTER.md` (I-40) say the client reads versions 1 and 2 and that `pod_archive` is present exactly when the version is 2. They now need "1, 2 and 3; in format 3 `pod_archive` is present exactly when the pod archive is listed". Their cited line numbers in `session.rs` have also moved.
   - `docs/crates/stratum-store.md` lists `mark_all_app_keys_restored`, which is removed. It should name `mark_all_app_keys_restored_with_operation`.
2. **For the e2e engineer.** Nothing must change for compilation. At run time:
   - `stratum backup` now accepts format 3, so the e2e tests the controller report listed as blocked by exit 7 (`backup.rs`, `restore3a.rs`, the E3b.4 test in `step3b1.rs`) should get past the backup step.
   - Every new manifest carries `keystore_recipients`. No e2e test reads backup manifest content strictly. The only manifest-content reads I found are of member archive manifests (`export.rs`, `removal.rs`).
   - A `--json backup` report has one more member, `keystore_recipients`.
3. **The 404 on a destroy is unreachable with today's signer** (item 4). If the lead wants the "after a restart" case to be a real one, the only way is the durable tombstone the signer report's "Needs the lead" 1 describes, which is a contract change.
