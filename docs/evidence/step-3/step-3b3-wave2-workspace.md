# Step 3b-3 wave 2, engineer E1: workspace slots end to end

Date: 2026-12-05. Plan: [`step-3b3-plan.md`](step-3b3-plan.md) §6.3 and §7. File: `crates/stratum-e2e/tests/e2e/step3b3_workspace.rs`. Checks use `CARGO_TARGET_DIR=<tmp>/target-E1`.

Status in one paragraph. Eight end-to-end tests are written against the real binaries and pass. After the last change to the tests of the first seven, five full runs passed 8 of 8 (with two further attempts between them that printed no test output and were not investigated: see §3), and after the final edit (E3b.16 assertions added to the E3b.13 test) that test passed 3 of 3 alone and the whole file passed 8 of 8 once. `cargo fmt -p stratum-e2e -- --check` and `cargo clippy -p stratum-e2e --all-targets --locked -- -D warnings` are clean for the whole crate. No product defect was found. One flake in my own tests was found and fixed (§3); client exit 49 is not reachable here (§2.3); the in-container half of E3b.16 belongs to the host trial (§2.2).

---

## 1. What other crates see

Nothing in a product crate changed. In the e2e support, one file of mine changed, and E2 shares it:

- **`support/work.rs`: `impl Drop for Workspace`** restores owner access (`u+rwx`) on every directory inside the workspace's own temporary directory, never following a link, before the `TempDir` is removed. Reason: `workspace-plant` makes directories and a file with mode `000`, and a test that dies between planting and wiping would otherwise leave a directory `TempDir` cannot remove (plan §10). It touches nothing outside the workspace's own directory. It does not change what any caller sees.
- **`support/work.rs`: the `#[expect(dead_code)]` on `WorkStack::on_restored_with_workspace` is deleted.** E2's `step3b3_restore.rs` now calls it, and clippy failed the build with "this lint expectation is unfulfilled", as the attribute's own note says it would.

My file defines its own exit-code constants (39 is not used; 42, 45, 47, 48, 50) because `support/mod.rs` is not mine.

## 2. Expectations and tests

Eight tests, all in `step3b3_workspace.rs`. Each starts its own node: `stratumd`, gate, signer, pod server, proxy, `stratum-runner-fake-slots`, `stratum-fake-docker`, the `stratum` client, and `stratum-probe` as the job (plan mode: the plan is a file in the member's pod, each step's outcome is read back from the pod). Every node is set to `limits.workspace_bytes_per_tenant=1073741824` and `membership.removal_grace_days=0`. The manifest is the shipped probe manifest copied with `"workspace": "write"`; `manifests/probe.json` is untouched. Each test waits until every slot is listed `free` with the runner read before it acts, so a create is never refused for want of slot rows and an invitation is never answered 503 for want of marker evidence.

| Test | What it shows |
|---|---|
| `e3b_28_end_to_end_reserve_assign_mount_quarantine_and_reinstate` | The size (`workspace_min_usable_bytes` 1073741824, the "not backed up" statement) is in the client's report, and in the text the client prints, before the slot line. Two members get two different slots; each shows the measured usable size after consent, `assigned`, a marker naming its own key and generation, and `member show` shows it. A's job writes `a.txt`; B's job lists B's slot and sees nothing; A's own list shows only `a.txt`; on disk A's slot holds exactly that and B's is empty. Every create the runner sent the engine for A mounts A's slot read-write, every one for B mounts B's slot read-only, there is at least one of each, and no create mounts the other member's slot (a count is not asserted: a job can be created again after its 30 s retry backoff). The slot is then "unmounted" (facts file): a job fails `workspace_unavailable` and mounts nothing, the slot is `quarantined` with the **owner kept** and cause `not_mounted`, the marker is still there. `workspace reinstate` is refused with **exit 50** while the fault stands; after the mount is back it is accepted (one `workspace.reinstated` audit record), and the next job lists A's `a.txt` again |
| `e3b_28_consent_with_no_free_slot_is_409_and_stores_nothing` | One slot, taken. The second member's install fails **exit 42 `consent_refused`** with the node's reason `workspace_unavailable` in the message, and the client says what the run wrote was removed. The slot is still the first member's, with its marker; the second member has no slot and no active installation; the count of `consent.recorded` and `workspace.reserved` audit records did not move |
| `e3b_28_a_job_reads_back_what_an_earlier_job_wrote` | Persistence across jobs of one installation: period 0 reads a file (absent), writes it; period 1 reads it back with the body |
| `e3b_13_e3b_16_the_slot_is_the_only_bind_added_and_each_job_gets_only_its_own` | The E3b.13 and E3b.16 rerun with a slot, the recorded-create half (plan §7). Jobs of three installations (write, read, no workspace). Every create has the lease directory once, read-only, **and it is that job's own lease's directory**; the slot is the only other mount (`ReadOnly` false for write, true for read, none without a workspace) **and it is that installation's owner's slot, not another's**; no `Binds`, not privileged, network `none`, read-only root. Checked per installation, not by a count of jobs |
| `e3b_29_end_to_end_wipe_after_purge_with_planted_entries` | The probe plants 58 entries (a link to `/etc/hostname`, two mode-`000` entries, a 50-deep chain). B is suspended, removed, and: before the purge an invitation is exit 36 `pod_data_present` and the slot is still `assigned`. After the purge (controller stopped for it) the slot is `wipe_pending`, keeps its marker and its files; an invitation is **exit 47 `workspace_present`**. `member wipe-workspace` answers **58 entries removed**; the slot is `free`, owner cleared, marker gone, directory empty, `/etc/hostname` intact, one `workspace.wipe.begun` and one `workspace.wipe.done`; a second wipe request is refused `conflict`; the key is admitted again |
| `e3b_29_rejoin_is_refused_until_the_wipe_is_done` | Exit 47 after the purge; a container of B exists, so the wipe is refused **exit 48 `workspace_in_use`**, the slot shows `wipe_begun` (intent recorded first) and the invitation is still exit 47; with the container gone the wipe runs, the slot is `free`, and B is admitted and `active` |
| `e3b_29_a_wipe_is_refused_while_a_container_of_the_owner_exists` | A container carrying the node and owner labels but no lease (so the controller's reconcile neither lists nor reaps it) is exit 48 with the error code `workspace_in_use`, nothing is deleted, the container is left alone, the slot stays `wipe_pending`; after it is removed the same request wipes 58 entries |
| `e3b_29_a_wipe_stopped_mid_way_completes_on_the_rerun` | `inject_env("-wipe-", STRATUM_WIPE_STOP_AFTER=2)`: the wipe container exits 137 without a report, the client exits **45**, the slot is `wipe_pending` with the wipe begun, the marker records `wipe_begun_at`, entries are left, an invitation is still exit 47. The rerun finishes: `entries_removed` is **56** (58 less the two the stopped run removed), then `free`, no marker, empty, key admitted |

### 2.1 Where the plan and the code differ, as the tests found them

- **A refused consent is exit 42 `consent_refused`, not 39.** The client wraps the node's 409 `workspace_unavailable` at consent in `consent_refused` and puts the reason in the message. Exit 39 is what a *create* answers when the node has no slot rows at all. This is existing client behaviour, not a regression; the test asserts the real mapping.
- **Exit 45 is reachable without an unreachable runner:** a wipe container that dies without a report is `wipe_failed` at the runner, 503 `runner_unavailable` at the controller, exit 45 at the client.
- **Suspension of a member whose job has run only reaches `enforced` after the test clock crosses 310 s**, as in the 3b-2 tests (`real 0`, then `real 315`). The wipe scenarios run `stratumd` on the file-backed clock for that reason.

### 2.2 "A member with mode `read` cannot write"

Not shown by a refused write, and not claimable here: the job runs on a plain host directory as the test's own user, so a write by B would succeed. It is shown where it is decided, in the create the runner sent the engine: B's slot is mounted `ReadOnly: true` and A's `false` (tests 1 and 4). `EROFS` from the real filesystem belongs to the host trial (plan §8, step 4). **A successful write from B in this harness is not a product defect.**

**E3b.16's in-container half is not covered here.** What a job sees from inside (its `/proc/self/mountinfo`, no other lease directory, no other slot, `EROFS`) needs a real mount namespace; the plan puts it in the host trial (§8, step 4). The recorded create is what is compared here.

### 2.3 Not covered, and why

- **Client exit 49 (`workspace_wipe_incomplete`) is not reachable here.** A wipe blocks only for `mount_point`, `mount_id_unavailable`, `not_owned`, `changed`, `repair_unavailable`, `sync_failed` or `io_error`; each needs a second user, a real mount, or a failing disk, and nothing here has root. Covered below the e2e level by `stratum-runner`'s walk tests, the controller's `e3b_29_in_use_is_409_and_changes_nothing` (checks the `error.errors` list) and the client's tests; the host trial (plan §8, step 9) plants a real mount. No test here pretends otherwise.
- The slot is a directory: no ext4, no mount, no `ENOSPC`, no 65532 ownership. The wipe and check are the real code on real files.
- The 30 s slot tick is waited for (up to 60 s) where a quarantine is not caused by a launch. I did not use a clock to speed it.
- The secret search (E3b.30) and the canary file name in a slot (plan risk 10) are not part of these eight tests.

## 3. Check outputs

| Check | Result |
|---|---|
| `rustfmt --edition 2021 crates/stratum-e2e/tests/e2e/step3b3_workspace.rs` | run on my file only (workspace edition is 2021) |
| `cargo fmt -p stratum-e2e -- --check` | clean |
| `cargo clippy -p stratum-e2e --all-targets --locked -- -D warnings` | clean for the whole crate (E2's file included, as it stood when I ran it) |
| `cargo test -p stratum-e2e --locked --no-fail-fast step3b3_workspace`, five runs after the flake fix | **8 passed, 0 failed in each of five runs** (168, 138, 133, 146, 132 s). In that series the loop's runs 4 and 5 printed no test output at all (my filter showed no result, no FAILED and no panic); most likely the crate did not compile at that moment, but **I did not check**. I ran two more by hand, which passed, and count those as the series' fourth and fifth |
| After the E3b.16 assertions were added | `e3b_13_e3b_16_…` alone: 3 runs, 1 passed each (20 to 22 s). Whole file: 1 run, 8 passed, 0 failed, 134 s. These are separate from the five |

**One flake, found and fixed.** In the third series of runs (the first after the checkout built again) run 4 failed two tests while eight scenarios and a build shared the machine: `e3b_28_end_to_end_…` at its mount assertion and `e3b_13_…` in `wait_job`. Cause, in my tests and not the product: a probe job exits 0 without a result, so the node sends it back for a retry after 30 s; under load a job was created a second time, which broke an exact count of creates, and made `wait_job`'s `attempts == 1` never true in the other (it had reached 2). I read this from the line numbers and the retry rule, and did not capture the failing output; the fix removes both assumptions and the later runs did not fail. Fixed: a plan job is waited for as `pending` with at least one attempt; the mount checks are "every create for this slot is read-write / read-only, and none mounts the other slot", and the E3b.13 test groups creates by installation label. The retry itself is the 3b-2 behaviour (E3b.19) and is not a defect.

**Runs that do not count: build failures in other engineers' files.** The shared checkout did not compile at times, so the helper binaries were not built and every test panicked in `support/binaries.rs` within seconds: three runs in the first series (`stratum-runner`, `wipe/walk.rs`), three in the second (the same file, then `stratum-controller`), and the run attempts after the E3b.16 edit until the build recovered. They are build failures, not test results. I touched none of those files. Earlier, before the flake, three full runs of 8 passed; those are not among the five either.

**Leftovers.** One of my own test loops was stopped with a signal part way through a run, so its four stacks were orphaned. I killed only the processes whose executable was under my target directory (20) and removed the twelve temporary directories they named (`ws*`, `w*`, `e2e*`), after restoring owner access on them. Nothing else under `.tmp` was touched. `pgrep` for my executables finds none now.

Each full run takes about two minutes because the removal grace floor makes each wipe scenario wait about 120 s for `purge_not_before`; the four wipe scenarios run in parallel.

## 4. Plan questions

1. **Exit 39 against 42 at consent** (§2.1). The plan's §3.7 and the brief say "409 `workspace_unavailable`"; the node does answer 409 and the client's exit code is 42 for a refused consent. Read as the node's answer being the 409 and the client's mapping being `consent_refused`.
2. **"Mode `read` cannot write"** read as the engine mount's `ReadOnly` flag (§2.2).
3. **A leftover container for the in-use test is made with only the node and owner labels.** A container with a lease label would be reaped by the controller's reconcile within 30 s (an unknown lease is stopped and removed), which would make the test race. One without a lease label is invisible to the controller's list and still counts as "a container of the owner" to the runner's check, which is what the test needs. It tests the runner's rule as written (`org.stratum.owner` label, any state), not a job container left by a real lease.

## 5. Needed from others

- **E2:** nothing outstanding from me. `step3b3_restore.rs` shares `support/work.rs`; I deleted the `#[expect(dead_code)]` its first call made unfulfilled and added the `Drop` for `Workspace` (§1).
- **The lead:** the checkout stopped compiling for several minutes at a time while others edited `stratum-runner` and `stratum-controller`; run the final gates once all engineers are done.

## 6. Unfinished

- Exit 49 end to end (§2.3), by nature of the harness.
- The secret search (E3b.30) over these scenarios, and a canary file name planted in a slot (plan risk 10), are not part of the eight tests.
- The tests are not committed or staged; no branch or worktree was made.
