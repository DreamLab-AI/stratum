# Step 3b-2 Wave 2 completion and Wave 4 independent review

Sanitised record of Wave 2 end-to-end completion, handoff defect resolution, and the Wave 4 independent code review and fixes ahead of the `0.1.0-alpha.4` release (Wave 5) and host trial (Wave 3).

## 1. Handoff defects and flakes resolved

| Area | Symptom | Root cause | Fix |
|---|---|---|---|
| Controller directory revision (`keysync.rs`, `api/admin.rs`, `reconcile.rs`, `api/installations.rs`, `api/members.rs`, `api/tenant.rs`, `server.rs`) | CI failure on `review_3b1::s05` (`listed at revision 7, above 7 held after the resume`) and intermittent `403 forbidden` on `join` probe under load | `app.directory_changed()` ran after `drop(core)`, allowing a directory reader or client to observe committed SQLite state before the revision bumped; `join` also sent its initial probe without retrying transient gate propagation lag | Moved `directory_changed()` inside the `Core` lock across all remaining call sites; added a bounded retry on `403 forbidden` during the initial `join` probe `PUT` in `stratum-node-cli` |
| State lock purge flake (`statelock.rs`) | Intermittent `e3a_18_purge_refusals_and_the_shared_lock` failure under parallel test execution | `StateLock` relied only on `close(2)` in `File::drop`; on Linux `flock(2)` remains held across sibling threads' `fork()` until `exec()` completes | Added `impl Drop for StateLock` calling `rustix::fs::flock(&self.file, FlockOperation::Unlock)` |
| Scripted runner drop hang (`work-wire/testing.rs`, `tests/step3b2/enforce.rs`) | `e3b_22` hung on panic when destructuring `WorkNode` | Destructuring reversed drop order so `volume` deleted `runner.sock` before `ScriptedRunner::drop` woke its blocking `listener.incoming()` loop | Switched `ScriptedRunner::accept_loop` to non-blocking accept with 10 ms sleep on `WouldBlock` and preserved drop order in `enforce.rs` |
| Runner cross-owner serialisation (`runner/service.rs`) | Unscoped `list(None)` acquired a global write lock blocking other owners' `create` calls | Global `RwLock<()>` held around `list(None)` | Replaced global lock with `OwnerLocks::snapshot()` draining only in-flight owner turns; split controller 2 s reconcile exit polls to per-active-owner lists (`PassScope::ActiveOwners`) |
| Contract-vs-code tensions | Proxy `503 busy` burned rate-limit tokens; `app run` accepted disabled applications; mid-job signer restarts did not trigger boot probe while leases were live; stale doc comments | Order of checks in `pod-proxy/handler.rs`, missing `ApplicationState::Disabled` check in `store/job.rs`, no signer poll during active leases in `work/reconcile.rs` | Checked `reserve` before `take_tokens` in proxy; rejected `Disabled` applications in `require_runnable` (`409 application_unavailable`); added active-lease signer boot probe and positive-proof `mark_settled` in `work/reconcile.rs`; updated `docs/expectations/step-3b.md` and doc comments |

## 2. Wave 2 end-to-end suites completed

- Added a debug-only file-backed test clock (`--test-clock-file`, gated behind `#[cfg(debug_assertions)]`) to `stratumd` supporting fixed wall/monotonic timestamps and `real <mono_offset_secs>` mode so NIP-98 signatures remain fresh while monotonic fallback windows advance cleanly.
- `crates/stratum-e2e/tests/e2e/step3b2_work.rs`: un-ignored and migrated `e3b_20` scheduled period test to the test clock; added `e3b_19` three-attempt backoff failure test and `e3b_23` slow-start cross-member isolation test.
- `crates/stratum-e2e/tests/e2e/step3b2_enforce.rs`: added 10 end-to-end scenarios covering E3b.5, E3b.10 (plan-mode proxy refusals), E3b.11, E3b.11b, E3b.21, E3b.22 (three-place refusal and stopped runner), E3b.24, E3b.25, E3b.27, and E3b.35a.
- `crates/stratum-e2e/tests/e2e/step3b2_restore.rs`: added 8 end-to-end scenarios covering E3b.4a (backup, restore, verify-restore, resume) and 7 E3b.18 crash/restart points (controller after lease socket, controller after runner start, runner killed, daemon restart, proxy restart, signer restart, controller killed after result write yielding `412 existing`).

## 3. Wave 4 independent code review findings and fixes

An independent cross-vendor static review (4 HIGH, 5 MEDIUM) and an internal security/correctness audit (2 HIGH, 3 MEDIUM) were completed against the Step 3b contract.

| Severity | Component | Finding | Resolution |
|---|---|---|---|
| HIGH | `deploy/host/stratum-host.sh` | Root installed and removed files under tenant-controlled home directories without rejecting symlinks or dropping privileges | Added symlink refusal checks on tenant home/bin/docker paths, moved tenant-home installs/links/deletes under `as_tenant`, and guarded dry-run post-checks in `do_undo` |
| HIGH | `stratum-controller` (`work/enforce.rs`) | Enforcement `stop`/`list` did not verify the runner's `node_did`, risking stopping jobs or accepting empty lists from a runner pointed at another node | Added `Worker::check_runner_node` (via the 30 s runner client) before every enforcement stop or list; mismatches keep enforcement pending and discard list proof |
| HIGH | `stratum-node-cli` (`app.rs`) | `write_container` recorded the read-back ETag before verifying statements, allowing rollback `If-Match` to delete or overwrite a concurrent editor's ACL | Moved `written.push(...)` after `parse`, `same_statements`, and `check_no_app_control`; mismatched ACLs are left in place and named; updated `e3b_7` client test and README |
| HIGH | `stratum-controller` (`work/enforce.rs`) | Crash or queue overflow after result commit skipped closing signing windows for non-current leases of active installations | Extended `Worker::full_pass` to enqueue `Work::Lease` for non-current leases with unexpired signing deadlines |
| HIGH | `stratum-controller` (`signer_client.rs`, `api/lifecycle.rs`, `api/installations.rs`) | `sync_owner_keys` destroyed `destroy_pending` keys without holding `Pods::writer`, racing with backup/archive | Added `DestroyKeys::{Allow, Defer}` so interactive paths defer destruction to `keysync` unless `pods.writer.try_lock()` succeeds after dropping `Core` |
| MEDIUM | `stratum-controller` (`work/enforce.rs`, `work/parts.rs`) | Stale suspension cleanup called `forget_suspensions_of(owner)`, wiping proof for a newer suspension | Added `EnforceState::forget_suspension(owner, suspension)` and regression test |
| MEDIUM | `stratum-controller` (`work/reconcile.rs`) | Expiring pre-crash `Claimed` leases before listing the runner lost attempt accounting if the container had already started; transient store errors discarded exited containers | Split expiry into `ExpireFilter::StartedOnly` before list and `ExpireFilter::All` after list; `end_started` returns `bool` to retain unrecorded exits |
| MEDIUM | `stratum-store` (`lease.rs`) | `Store::record_result` omitted the lease deadline check, allowing a fresh result at or after the deadline before the expiry pass ran | Rejected fresh results when `now >= found.deadline` (after identical stored-ack replay); added regression test `a_fresh_result_at_or_after_the_deadline_is_refused` |
| MEDIUM | `stratum-controller` (`work/launch.rs`) | Launch opened a signing window when `limits_verified` was true even if the container had already exited (`ContainerState::Exited`) | Required `created.state == ContainerState::Running` alongside `limits_verified`; fast-exited containers count the attempt without opening a window |
| MEDIUM | `stratum-runner` (`docker.rs`) | Container creation inherited any image `HEALTHCHECK`, which receives container environment variables (`STRATUM_LEASE_SECRET`) and stores output in inspect history | Explicitly disabled `HEALTHCHECK` (`Test: ["NONE"]`) in `create_body` and asserted it in `e3b_13` unit test |
| MEDIUM | `deploy/refresh-lock.sh` | Version-staleness check covered `deploy/compose.yml` but omitted `deploy/tenant-compose.yml` | Extended the check to both Compose files |

### Deferred / accepted observations

- **Capacity slot release before container exit (`work/scheduler.rs`):** A job that commits a result while its container lingers frees its lease slot slightly before `reconcile` stops the container on `WakeCause::Lease` (within 2 s). Tracked as low impact; container stop is woken immediately on result commit.
- **Minor `--json` envelope variations in `stratum-node-cli`:** Preserved to avoid breaking established CLI schemas ahead of the alpha release.

## 4. Verification gates

All workspace quality gates passed cleanly after all Wave 4 fixes:

- `cargo fmt --all -- --check`: passed
- `cargo clippy --workspace --all-targets --locked -- -D warnings`: passed
- `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked`: passed
- `cargo test --workspace --locked --no-fail-fast`: **122 test targets, 1,919 passed, 0 failed, 3 ignored** (the 3 ignored tests are pre-existing non-3b2 items: `e3a_18_a_nested_mount_is_not_crossed` requiring host `unshare -rm`, `e3b_11a_rate_limits_hold_for_the_specified_200_s` 7-minute load test, and `convert::consent_combine` doctest)
- `node docs/diagrams/tools/diagram-index-gen.cjs docs/diagrams --check --cite-check --strict-citations`: passed (0 citation warnings)
