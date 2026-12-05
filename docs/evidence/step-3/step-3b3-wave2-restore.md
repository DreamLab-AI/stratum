# Step 3b-3, wave 2, engineer E2: restore and faults, end to end

Date: 2026-12-05. Plan: [`step-3b3-plan.md`](step-3b3-plan.md) §2, §3.6.2, §6.3, §7, §11. File: `crates/stratum-e2e/tests/e2e/step3b3_restore.rs` (the only file I edited).

Status in one paragraph. Nine tests, real binaries throughout (`stratumd`, gate, signer, pod server, proxy, `stratum-runner-fake-slots`, `stratum-fake-docker`, the `stratum` client, the probe as the job). **Eight pass, five runs out of five. One fails, every run, for the same reason: a product defect in the client (§3, D1).** I left that test asserting what the client's own message promises, so it shows the defect. Clippy is clean for the crate; `cargo fmt --check` is clean for my file and reports 29 diffs in E1's `step3b3_workspace.rs` (not mine, not touched).

---

## 1. What other crates see

Nothing: this is a test file. No product code, no support file, no `Cargo.toml` changed. It uses these existing helpers from `support/work.rs`: `WorkStack::{fresh_with_slots, on_restored_with_workspace, take_workspace, workspace, stop_all, stop, start, kill}`, `Workspace::{set_fact, marker, marker_path, slot_dir, root}`, `FakeDocker::{creates, requests, job_output}`. `on_restored_with_workspace` carried `#[expect(dead_code)]` ("delete this attribute with the first caller"). My first build, with my file as its first caller, warned `unfulfilled_lint_expectations` there, as expected. By my later runs the attribute had been removed from `support/work.rs` (not by me), and clippy is clean. Nothing is needed from anyone on this point.

## 2. Expectations and their tests

Each test is named for the expectation. All use `limits.workspace_bytes_per_tenant=1073741824` (a fake slot is a little over 1 GiB usable; the default 10 GiB would offer no slot) and an approved copy of the probe's manifest with `"workspace": "write"`. `manifests/probe.json` is untouched.

| Brief item | Test | What it shows | Result |
|---|---|---|---|
| Restore, free slot holding a marker | `e3b_28_restore_quarantines_a_free_slot_holding_a_marker` | Two slots; backup with `slot1` free; afterwards B is given `slot1` and a job writes `kept.txt`. The restored store (read directly, before the node starts) shows `slot1` `free` and the marker names B. After start: `slot1` `quarantined`, owner null, cause `marker_on_free_slot`, `quarantine.marker.owner` is B's key; A's `slot0` (marker matches) stays `assigned`. A resumes and runs: its job mounts `slot0` once and `slot1` never. A third member's install is refused at consent `workspace_unavailable` (exit 42). `member wipe-workspace --slot slot1 --quarantined --yes` (no DID: B is not in the restored store) answers "wiped slot1", the slot is `free`, the marker and B's file are gone | pass 5/5 |
| Assigned to another owner than the marker names | `e3b_28_restore_quarantines_a_slot_assigned_to_another_owner` | As the marker-gone case, but the marker's `owner` is rewritten by hand to another key (simulated: the rest of the marker is as the runner wrote it). The restored store says `assigned` to A; after start the slot is `quarantined`, owner null, cause `marker_mismatch`, `quarantine.marker.owner` is the other key; A resumes, her job fails `workspace_unavailable`, nothing mounts the slot | pass 5/5 |
| The reverse: assigned, marker gone | `e3b_28_restore_quarantines_an_assigned_slot_whose_marker_is_gone` | Backup with `slot0` assigned to A. Between the stop and the restore the marker is deleted and the slot emptied by hand (see §4, simulated). The restored store still says `assigned`. After start: `quarantined`, owner null, cause `marker_missing`; A resumes, her job is `failed` with outcome `workspace_unavailable`, and nothing mounted the slot | pass 5/5 |
| Slot fault while assigned | `e3b_28_a_slot_fault_while_assigned_is_quarantined_and_reinstated_with_its_data` | (The writer ran exactly once, so the later read shows the file survived and was not rewritten.) A writer job puts `kept.txt` in the slot. The slot's facts say `mount_point: false`: within one reconcile it is `quarantined`, owner **kept** (A), cause `not_mounted`. The next job fails `workspace_unavailable`; no job container mounted the slot. The fact is restored, `stratum workspace reinstate slot0 --yes` returns it to `assigned` with A as owner, and a reader job (a second installation of A's, which reuses her slot) prints `kept.txt`'s body | pass 5/5 |
| Controller restart between reservation and marker | `e3b_28_a_controller_restart_between_reservation_and_marker_is_finished_by_the_reconcile` | The runner is stopped after the controller's first read; the install commits the consent and the reservation (`reserved`, no marker, client exit 45). The controller is killed; the runner and then the controller are started. With no request from the member the slot becomes `assigned`, the marker names A, a job mounts the slot and writes its file | pass 5/5 |
| Runner down: committed, 503, exit 45 | `e3b_28_a_runner_down_at_consent_records_it_and_the_node_finishes_it_when_the_runner_returns` | Exit 45, the text says "consent recorded", the installation is `active`, the slot is `reserved` for A; with the runner back the reconcile makes it `assigned`, and there is still one installation | pass 5/5 |
| Runner down: rerun with the same operation ID | `e3b_28_the_same_operation_id_completes_the_install_after_a_runner_down_at_consent` | Same start; after the runner is back, the same command with the same `--operation-id` must exit 0 and print the slot | **fail 5/5: product defect D1** |
| Slot above `workspace_bytes_per_tenant` | `e3b_28_a_slot_below_the_configured_minimum_is_never_offered` | `slot1`'s available bytes are set to 512 MiB. A gets `slot0`; B's install is refused at consent `workspace_unavailable`. `slot1` stays `free` (not quarantined), no marker, and the engine never saw a `check-slot1` container or any create naming `slot1`'s directory. A positive control (`check-slot0` is seen) shows the engine records those names | pass 5/5 |
| No workspace data in a backup | `e3b_4a_a_restored_node_holds_no_workspace_data` | A canary and the writer's body are in the slot at backup time; neither occurs in any file of the restored state, keys or pods directories. A positive control: the same search finds the canary in the workspace root | pass 5/5 |

**E3b.4a's workspace half.** `docs/expectations/step-3b.md` (row E3b.4a) and the plan's §7 name no workspace half, so the last test is a check on top of the contract, not one of its rows.

## 3. Product defects found

### D1. After exit 45 at consent, the client's own advice (rerun with the same operation ID) cannot be followed (client, `stratum-node-cli/src/app.rs:909-914`)

- **Evidence**, identical in all five runs:

```
$ stratum --json app install <app> --yes --workspace write --operation-id <id>     (runner down)
exit 45  "consent recorded; …run `stratum app install` again with the same operation ID"
$ <the same command, runner back>
exit 7   {"error":{"code":"refused", … "message":"refused: the node reports installation <id> as active, not pending_consent"},"exit_code":7}
```

- **Cause, from the code.** The rerun posts the create again; the node's replay path (`stratum-controller/src/api/installations.rs`, `create`: "a resend, by event ID or by operation ID, finishes a row still without a key and answers from the rows") answers with the installation's present state, `active`. The client (`app.rs:909-914`) requires `pending_consent` after every create and refuses. By the controller's own documented design, then, it is the client's check that is out of line; the client's report says its tests pass against a scripted node that behaves otherwise.
- **Which side to change** is the lead's call: the client should accept `active` after a replayed create and go on to the consent (which is itself idempotent), or the node's replay must change.
- **What is not affected:** the node recovers by itself, as the sibling test shows. Nothing is lost; only the message's instruction fails.
- The test is left asserting the correct behaviour (exit 0, slot printed, one installation). I did not weaken it.

## 4. Checks run

`CARGO_TARGET_DIR=<tmp>/target-E2`, `STRATUM_TEST_POD_SERVER` as briefed, last run after my final edit.

| Command | Result |
|---|---|
| `cargo fmt -p stratum-e2e -- --check` | exit 0 at the end (E1's file had 29 diffs earlier and has since been formatted; none were ever in my file). My file was formatted with `rustfmt --edition 2021` (workspace edition is 2021) |
| `cargo clippy -p stratum-e2e --all-targets --locked -- -D warnings` | **Clean for the crate before the last five-run loop** (`Finished`, no warning; my file with the final tests was in it). My last retries, after another engineer began editing `stratum-store`, fail **in their file, not mine**: `crates/stratum-store/src/lease.rs:298`, `clippy::large_enum_variant` on `enum ResultDecision` (the variant holds a `Lease`; clippy suggests `lease: Box<Lease>`). It persisted over six retries across four minutes. Nothing in `stratum-e2e` is reported |
| `cargo test -p stratum-e2e --locked --no-fail-fast step3b3_restore`, five consecutive runs | each: 8 passed, 1 failed (`…the_same_operation_id_completes…`, D1), 138 filtered out; 78 to 151 s per run (the slow ones overlapped others' builds). The eight passes are the same eight each time; the one failure has the same message each time |

Not run: `cargo doc` (a test file has none to build); the rest of the e2e suite (not mine).

## 5. Plan questions and readings taken

1. **A workspace install before the controller's first slot reconcile is refused at create (409, exit 39).** The plan says create is refused when "the store has no slot rows", which a fresh node has until its first reconcile. Every test waits for `workspace list` to show a runner view for each slot before installing (`slot_stack`). A member who installs in the first seconds of a node's life is refused, which is the plan's rule applied literally.
2. **A consent refused `workspace_unavailable` shows as exit 42 `consent_refused`**, not 39, since the client removes what it wrote on a 4xx at consent. The tests assert on exit 42 and the text `workspace_unavailable`.
3. **The slot list's `owner` is `did:nostr:…` text** and `quarantine.marker.owner` is 64 hex, as the controller report says; the tests compare each against the matching form of the tenant (`did`, `pk`).

## 6. What I did not cover

- **Simulated, not real:** the wipe that removes the marker in the second restore test is done by hand (delete the marker, empty the directory) between the stop and the restore. The real purge-and-wipe path is another engineer's test (E1).
- Not mounts, ext4, `ENOSPC`, or a second user's `markers/`: wave 3.
- The restored node starts its runner after the store; the quarantine therefore waits for the 30 s reconcile, and the tests allow up to 120 s (`eventually`, no fixed sleeps).

## 7. Needed from others

- **`support/work.rs`:** nothing required. Helpers I kept private in my file that could move into support if E1 wants them: `slot_entry`/`slots_of`/`wait_slot` (the list read), `wait_runner_read`, `slot_stack`, `creates_mentioning` (a job-only count that excludes the runner's role-labelled containers), `stored_slot_states`, `tree_holds`, `approve_with_workspace`.
- **E1:** `step3b3_workspace.rs` needs `cargo fmt` (29 diffs). I did not touch it.
- **The lead:** D1.

## 8. Housekeeping

`SendMessage` was not among my tools (as for the wave-1 engineers), so this file and my final reply are the whole report.

No commit, stage, stash, branch or worktree made (`git worktree list` shows the primary checkout only). No Docker. Test runs leave their temporary directories under the shared `.tmp`, which the harness removes on drop.
