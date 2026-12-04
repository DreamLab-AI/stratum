# Step 3a: controller fix report: the newest gate wins; the archive-manifest purpose

Date: 4 December 2026. Scope: `crates/stratum-controller` and `crates/stratum-signer`. Contract: [step-3a.md](../../expectations/step-3a.md), revision 4, "Suspension" ("Exactly one gate, and the newest wins") and "Removal, archive, purge, re-admission". Nothing is committed or staged. No other crate, nothing under `deploy/` or `stratum-e2e`, and no document other than this report was edited. No new dependency, no `unsafe`, no cryptography written.

## Outcome

- **The newest gate wins.** A poll from a boot identifier never seen before takes over at once and is answered normally. The identifiers it replaced are refused with 409. A long poll that is parked when its gate is replaced is woken and refused. A gate restart is no longer a five-minute outage.
- **Archive manifests have their own signing purpose**, `stratum/archive-manifest/v1`, in `stratum-signer`. The controller's archive code and `verify-archive` use it. A backup manifest and an archive manifest do not verify as each other, and restore refuses an archive manifest by its purpose.
- **Checks.** `fmt --check`, `clippy --all-targets --locked -D warnings`, `test` and `doc --no-deps` with `-D warnings` all pass on both crates. The figures are under "Check results".
- **Tests.** Signer: 60 passed. Controller: 190 passed, 0 failed, 1 ignored. The ignored test is the nested-mount purge test from the previous report, which needs `unshare -rm`.

## 1. One gate, and the newest wins

### What changed ([directory.rs](../../../crates/stratum-controller/src/directory.rs), [api/gate.rs](../../../crates/stratum-controller/src/api/gate.rs))

- **Takeover.** `Directory::visit` now takes the whole report. Under one lock it decides whether to admit or refuse the request and records the report, so reports are numbered in the order admission was decided.
  - A boot identifier that is neither tracked nor remembered as replaced becomes the tracked gate.
  - The gate it replaces goes into a bounded set of replaced identifiers.
  - A `watch` counter of takeovers is bumped.
  - The "live" test (a request in progress, or an answer less than 310 s ago) and the per-gate request count are gone.
- **Refusal.** An identifier in the replaced set gets 409 `conflict` ("a newer gate has taken over from this one"). Its report is still recorded, marked not accepted, and it renews no lease.
  - The set holds at most `REPLACED_GATES_REMEMBERED` (16) identifiers, the oldest dropped first.
  - **An identifier that falls out of the set and appears again is treated as new and takes over.** That is acceptable: boot identifiers are random per process, so this needs 17 restarts in between and a surviving process from before them.
- **A parked poll.** Each admitted request holds a receiver on the takeover counter, subscribed under the lock after its own takeover. The long-poll `select!` also waits on `GateVisit::replaced()`, so a takeover wakes a parked poll of the replaced gate at once.
- **No answer to a replaced gate.** `GateVisit::answered` is now the last step before the bytes go out, and it fails with `Replaced` if the gate is no longer tracked. The handler then answers 409 instead. This covers a woken parked poll, and also a request whose answer was being built at the moment of the takeover. A refused request records no answer time, so no answer is ever sent to a gate after it has been replaced.
- **Enforcement after a takeover.** `Gates` now records:
  - `replaced_answer`: the latest answer sent to any gate since replaced, the maximum over all of them, not only the most recent;
  - `floor`: what counted as acknowledged when the first takeover of an open window happened.

  While `now - replaced_answer < 310 s`, the acknowledgement that counts is `floor`. Polls during the window are recorded but raise nothing. After the window, the maximum of every recorded acknowledgement counts. The fallback is unchanged: 310 s after the later of the start and the last answer sent to any gate.
- **The old gate's acknowledgement is kept across a takeover.** A suspension that gate A acknowledged before it was replaced stays `enforced`. This is sound: A held that revision, and the new gate's first answer is built after A's acknowledgement was recorded, so it holds that revision or a later one. Clearing it would turn `enforced` suspensions back to `enforcing` for 310 s on every routine restart, contradicting earlier `suspend` answers and blocking archive.
- **An acknowledgement made during the window counts when the window ends**, with no further poll. After the window no replaced gate can hold a live lease, and the current gate held that revision. The lead's text ("after that window, polls mark enforcement as before") is met. A poll made during the window is not discarded; it simply has no effect until the window closes.

### Backup's and archive's pause

- `wait_drained` was already failing as soon as a gate other than the paused gate reported. A takeover is such a report, because the new gate's first poll is recorded as accepted, so **a takeover during a pause fails the pause with `GateChanged`**: 503 `gate_unavailable`, writes resumed, nothing written.
- New checks make sure a replaced gate's report can never complete a pause:
  - `wait_drained` returns success only for an accepted report from the gate that is tracked when the report is examined;
  - `still_drained`, run after the data is read and before the result is published, also requires that the latest report is accepted and that the drained gate is still the tracked one.
- `before`, where a pause starts, is `last_accepted_report()`. It is never a refused report, and because reports are now recorded under the admission lock, an accepted report from a gate cannot be recorded after the takeover that replaced it.

### Tests

Unit tests in `directory.rs`:

| Test | What it shows |
|---|---|
| `e3a_2_a_new_gate_takes_over_at_once_and_the_replaced_one_is_refused` | B takes over 1 s after A's answer, with an A request in progress. A's answer being built is refused. A stays refused long after its lease. After C takes over, A and B are both refused. A refused report is recorded as not accepted and is never the pause's starting report. |
| `e3a_2_a_parked_poll_of_the_replaced_gate_is_woken_and_refused` | A parked visit is woken by the takeover (not by a directory change, and within 5 s), and `answered` then fails. |
| `e3a_2_a_restart_just_before_a_suspension` | A answered at T. B takes over at T+100, the suspension is listed, and B acknowledges it at T+101. The suspension is `enforcing` at T+309 and `enforced` at T+310 with no further poll. The fallback alone would come at T+411, so the acknowledgement path is what is tested. |
| `e3a_2_a_restart_just_after_a_suspension` | A suspension A acknowledged stays `enforced` straight after B takes over. A suspension made after the takeover and acknowledged by B is `enforcing` at T+309 and `enforced` at T+310 (T is A's last answer). After the window, B's poll marks a third suspension at once. |
| `e3a_2_two_takeovers_in_one_window` | A→B→C. The window runs from B's later answer, not A's: still `enforcing` at A+310 and `enforced` at B+310. |
| `e3a_2_the_replaced_set_is_bounded` | Eighteen gates in turn. Sixteen are remembered and refused. The forgotten first one takes over as new, and the one it replaced is refused. |
| `e3a_2_a_takeover_during_a_pause_fails_the_drain` | A takeover while the pause waits for A fails with `GateChanged`. A replaced gate's drained report under the pause revision is refused and fails the wait. A takeover after A drained fails `still_drained`. |

The existing unit tests were moved to the new `visit` signature. `still_drained_checks_the_latest_report` now runs each case on its own directory: a report from B is a takeover, after which A could never report again.

Integration tests:

| Test | Change |
|---|---|
| `e3a_lifecycle::e3a_2_enforcement_with_a_scripted_gate` | **Replaced** the 409-while-live tail. 100 s after A's last answer, B polls holding the second suspension's revision and gets 200 (answered normally), and A gets 409 `conflict`. The suspension stays `enforcing` at A+309 and becomes `enforced` at A+310, before the fallback at A+410. |
| `e3a_lifecycle::e3a_2_delayed_answer_and_a_parked_poll` | The second-gate assertion is removed. The delayed-answer fallback is unchanged. |
| `e3a_lifecycle::e3a_2_a_takeover_wakes_and_refuses_the_parked_poll` | **New.** A parked A poll is refused with 409 `conflict` within 10 s of B's takeover, not after its 30 s wait. B gets 200. |
| `backup::e2_23_backup_fails_unless_the_same_gate_drains_cleanly` | The "boot identifier changed" case (the gate restarts during the pause; a takeover during a backup pause) still fails with 503. It now runs after every case that starts gate A, because A is refused for good afterwards. The "writes resumed" check reads the directory as the current gate. |
| `backup::k01_gate_change_after_the_drain_fails_the_backup` | The restarted gate's late report is now answered 200 (a takeover) and the backup is still 503. The case runs last, for the same reason. |

The `HEAD` test `k17` and the E2.14 tests still pass unchanged.

### Wire behaviour

- `GET /internal/v1/directory` from a new boot identifier: 200 at once, whatever the previous gate's state.
- From a replaced identifier, including a parked long poll at takeover: `409 {"error":{"code":"conflict","message":"a newer gate has taken over from this one"}}`.
- The gate crate needs no change. This was checked in `stratum-gate`, not taken from the earlier report:
  - the boot identifier is drawn once per process, at start (`lib.rs`), so a surviving old gate does not draw a fresh identifier after its 409 and take over again;
  - the poller treats any non-200 answer as a failure (`poller.rs`);
  - nothing outside this crate matches on the old message text.

## 2. The archive-manifest signing purpose

### `stratum-signer`

- [signer.rs](../../../crates/stratum-signer/src/signer.rs) adds three items:
  - `ARCHIVE_MANIFEST_DOMAIN = "stratum/archive-manifest/v1"`;
  - `NodeSigner::sign_archive_manifest`: kind 30078, the only tag `["d", ARCHIVE_MANIFEST_DOMAIN]`, the content unchanged;
  - `verify_archive_manifest`: the same `check_envelope` and exactly-one-tag rule as `verify_backup_manifest`.

  This is the same signed-event machinery with a different domain tag; nothing new is cryptographic. All three are re-exported, and the "Purpose separation" table in `lib.rs` gains the row. The doc comments on the other two verifiers now name an archive manifest among what they refuse.
- Tests in [tests/signing.rs](../../../crates/stratum-signer/tests/signing.rs):
  - `archive_manifest_verifies_for_the_node_did_only`: the tags, a JSON round trip, the wrong DID, a control character;
  - `purposes_do_not_cross_verify`, extended to all three purposes in both directions;
  - `events_from_the_same_key_with_other_shapes_are_refused`, which gains an archive manifest with an extra tag and one of kind 1.

### Controller

- [archive.rs](../../../crates/stratum-controller/src/archive.rs) signs with `sign_archive_manifest`, and `verify-archive` checks with `verify_archive_manifest`. A wrong purpose is `VerifyArchiveError::ManifestSignature`, as before. The module documentation is rewritten.
- Restore is unchanged. Its `verify_backup_manifest` now refuses an archive manifest by purpose (`RestoreError::ManifestPurpose`), before the content is parsed.
- Tests:
  - `restore::tests::an_archive_manifest_is_not_a_backup_manifest` (unit). An archive manifest signed with the archive purpose is `ManifestPurpose`. The same JSON signed with the backup purpose is still `ManifestFormat`, so the content check stands on its own as well.
  - `e3a_archive::e3a_16_verify_archive_refusals` gains two cases. A real backup's `manifest.json` put into a copy of an archive is refused by `verify_archive` with `ManifestSignature`. A copy of a real backup with the archive's manifest in place of its own is refused by `restore_with_pods` with `ManifestPurpose`.

## Check results

Run with `CARGO_TARGET_DIR` set to this engineer's own target directory and `STRATUM_TEST_POD_SERVER` set to the pod server binary.

| Check | `stratum-signer` | `stratum-controller` |
|---|---|---|
| `cargo fmt -p <crate> -- --check` | exit 0 | exit 0 |
| `cargo clippy -p <crate> --all-targets --locked -- -D warnings` | exit 0 | exit 0 |
| `cargo test -p <crate> --no-fail-fast` | exit 0; 60 passed (4 + 16 + 19 + 4 + 10 + 1 + 6) | exit 0; 190 passed, 1 ignored (lib 37, acceptance 85, real_pod 2, step2 64 + 1 ignored, doc 2) |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p <crate> --no-deps` | exit 0 | exit 0 |

The first controller clippy run failed on `clippy::fn_params_excessive_bools`, because the private `record_report` took a `bool`. It now takes a two-variant `Admission` enum, and the rerun passed.

End to end: `cargo test -p stratum-e2e --no-fail-fast -- backup_without_a_gate`. The result is below.

- `test backup::backup_without_a_gate_fails_and_leaves_writes_open ... ok`. The result line was `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 20 filtered out; finished in 108.48s`, and the command exited 0.
- The other engineer's work in progress in `stratum-e2e` compiled at the time of the run.

## Contract questions

Revision 4 was checked for Suspension, Wire shapes, the E3a.2 and E3a.16 rows, and Contract changes. It does not fix the refusal's code or message, the domain tag string, or what a pause does on a takeover. The E3a.2 row's named checks ("a gate restart just before and just after a suspension") are the tests of those names above.

1. **A takeover during a pause fails the pause; the pause does not switch to waiting for the new gate.** The lead's brief says the new gate "must itself report drained and untainted under the pause's revision". The simpler mechanism that fits the trust boundary is to fail with `GateChanged` (503, writes resumed) and let the administrator retry. A replaced gate that never applied the pause revision may still hold an *open* directory on a lease of up to 310 s, so the new gate reporting drained proves nothing about writes still going through the old one. If the lead prefers switching, it is safe only when every gate that reported since the pause had itself drained under the pause revision; that is more state for a rare case.
2. **A backup started within 310 s after a takeover can complete on the new gate's drained report while the replaced gate's lease may still be running.** This is reported, not fixed. Archive is covered, because it requires `enforced`, which waits out the window. Backup has no such precondition. Closing the gap would mean refusing a backup, or waiting, while the replaced-gate window is open. That adds a refusal the end-to-end backup flows would meet after every gate restart, so it needs the lead's decision. A "somehow survived" old gate is the case the contract already describes as failing closed once its lease ends.
3. **The window delays, it does not discard.** An acknowledgement the current gate made during the window counts once the window has passed, with no further poll. See "Enforcement after a takeover" above.
4. **The old gate's acknowledgement survives the takeover** (see above). The contract says only that no suspension is marked `enforced` *by a poll* during the window. A suspension already `enforced` stays so.
5. **The previous report's contract question 1** (a restarted gate refused for up to 310 s) is withdrawn by revision 4, and its **question 4** (no archive purpose in the signer) is resolved. **Consequence: archives created before this change, signed with the backup purpose, no longer pass `verify-archive`.** None exist outside test runs, because Step 3a has not shipped.

## Needed from shared crates

Nothing. `stratum-signer` was in scope for this task.

## Unfinished

Nothing from the brief. The nested-mount purge test stays `#[ignore]`d, as in the previous report.
