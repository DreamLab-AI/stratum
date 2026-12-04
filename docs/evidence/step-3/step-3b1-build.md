# Step 3b-1 build report — Keys behind the signer

Date: 2026-12-04  
Branch: `main`  
Contract: [`docs/expectations/step-3b.md`](../../expectations/step-3b.md) (Revision 1, Part **3b-1 · Keys behind the signer**)

## Summary

All of Step 3b-1 is built on `main` across every workspace crate and deployment manifest, with all four quality gates green against the pinned upstream pod server (`solid-pod-rs-server 0.5.0-alpha.26`):

- `cargo fmt --all -- --check`: **pass** (exit 0)
- `cargo clippy --workspace --all-targets --locked -- -D warnings`: **pass** (exit 0)
- `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`: **pass** (exit 0)
- `STRATUM_TEST_POD_SERVER=/home/devuser/workspace/solid-pod-rs/target/debug/solid-pod-rs-server cargo test --workspace --no-fail-fast`: **1,288 passed, 0 failed, 1 ignored** across 80 test and doctest suites (the 1 ignored test is pre-existing in `stratum-controller`)

## Commits

1. `de18df9..83ba2c7` — `stratum-signer`: keystore v2, `Custody`, `signer-admin.sock` / `signer-app.sock`, typed `AdminClient` / `AppClient`, `keymove`, `recipients`, `stratum-signer` binary, and [`signer-build.md`](signer-build.md).
2. `b2ce16d` — `stratum-node-core` & `stratum-store`: shared byte-exact `.acl` path check (`is_acl_path`, `PodPath::is_acl`), `ErrorCode::APP_FORBIDDEN` / `ErrorCode::RATE_LIMITED`, committed Step 3a fixture (`crates/stratum-store/tests/fixtures/step3.db`), SQLite schema version 4 migration, and conditional/audited `app_key` lifecycle transitions + hooks in `suspend_member`, `resume_member`, `remove_member`.
3. `dd1f55f` — `stratum-gate` & `stratum-node-cli`: `app_keys` directory parsing with disjointness checks, dedicated `proxy-gate` listener (`--proxy-listen`, 16-connection / 128 MiB budget caps), ACL & cross-pod confinement (`403 app_forbidden`), integer-nanotoken signed-pod rate limits (`10/s` burst 20 per principal, `20/s` burst 20 all app keys, `40/s` burst 40 node; `429 Retry-After`), and CLI fresh-nonce 429 retry (up to 5 attempts).
4. `2e27e2e` — `stratum-controller`: `SignerBridge` over `signer-admin.sock`, boot legacy-key refusal (`node-key` / `.node-key.tmp-*`), startup & boot-change key reconciliation and window reopening, signer-backed backup/archive signing and encrypted export consistency checks (`409 keys_inconsistent`), v2 keystore restore with keys installed disabled (`reason = restore`), `verify-restore` challenging node + every application key, directory `app_keys`, lifecycle key sync, and `/readyz` signer reachability + boot ID.
5. `b81caa3` — `deploy/` & `stratum-e2e`: `deploy/Dockerfile` (`stratum-signer` binary + `/keys`, `/run/signer-admin`, `/run/signer-app` mount points), `deploy/compose.yml` (`signer`, `signer-recipients`, `keymove`, `proxy-gate`, `--proxy-listen`, `--signer-admin-socket`, `--keys-dir`), and real-binary Step 3b-1 end-to-end scenarios.
6. Final polish commit — `cargo fmt`, `README.md`, `deploy/README.md`, and this evidence report.

## Expectation traceability (Step 3b-1)

| Expectation | Scope in 3b-1 | Verification |
|---|---|---|
| **E3b.1** | Two-socket isolation (`signer-admin.sock`, `signer-app.sock`), route inventories, bounds, purpose-bound node signing, non-blocking lock/confinement, ACL refusal, payload rules | `stratum-signer` suite (123 tests, see [`signer-build.md`](signer-build.md)) |
| **E3b.1a** | `stratum-signer recipients` (`show` / `set`), export encrypted solely to signer's configured PQ recipients, refused with `backup_refused` when absent | `stratum-signer` suite + `stratum-controller::step2::e3b1_signer::e3b_4_orphan_reconcile_consistency_check_and_missing_signer_recipients` |
| **E3b.2** | Durable key revisions (`enable`/`disable`/`destroy`), fail-closed disable, in-memory windows cleared on signer restart, boot ID rotation, controller reopening live windows on boot change | `stratum-signer` suite + `stratum-controller::step2::e3b1_signer::e3b_2_signer_restart_boot_change_reopens_live_window` |
| **E3b.2a** | Shared byte-exact `.acl` path check used across `stratum-node-core`, `stratum-signer`, `stratum-gate` | `stratum-node-core::pod_path` tests + `stratum-gate::app_keys` + `stratum-e2e::step3b1::e3b_8a_direct_signing_app_key_grants_and_gate_confinement` |
| **E3b.3** | `stratum-signer keymove` (v1 -> v2, idempotent), `stratumd` refuses to start while `node-key` or `.node-key.tmp-*` remains in `state_dir` | `stratum-signer` keymove tests + `stratum-controller::step2::e3b1_signer::e3b_3_controller_refuses_legacy_key_material_in_state_dir` + `stratum-e2e::step3b1::e3b_3_keymove_and_legacy_refusal_real_binaries` |
| **E3b.4** | Startup orphan-key reconcile before backup; backup aborts `409 keys_inconsistent` on signer/store mismatch; backup/restore/verify-restore with 2 application keys; restored keys disabled with reason `restore` and omitted from `app_keys`; `verify-restore` challenges node + all app keys and prints installations | `stratum-controller::step2::e3b1_signer::e3b_4_orphan_reconcile_consistency_check_and_missing_signer_recipients`, `e3b_4_backup_restore_verify_and_lifecycle_with_two_app_keys`, `stratum-e2e::step3b1::e3b_30_secret_search_across_real_binaries_and_audit_with_app_keys` |
| **E3b.8a** | Direct-signing harness (`AppClient` -> `stratum-gate` proxy listener -> real `solid-pod-rs-server`): Read grant, Read-only write refusal (403), Read+Write round-trip, outside-grant & pod-root refusal (403), ACL & cross-pod refusal (`403 app_forbidden`) even when the other member's ACL names the app key | `stratum-e2e::step3b1::e3b_8a_direct_signing_app_key_grants_and_gate_confinement` |
| **E3b.9** | Gate `app_keys` parsing & disjointness, dedicated `proxy-gate` listener (`16` connections, `128 MiB` body budget), role/listener confinement (`403 app_forbidden`), Step 3a gate compatibility (ignores `app_keys`, serves members, refuses app key as `not_member`) | `stratum-gate::app_keys` (5 integration tests) + `stratum-e2e::step3b1::e3b_8a_direct_signing_app_key_grants_and_gate_confinement` |
| **E3b.11a** | Signed-pod token-bucket rate limits (`10/s` burst 20 per principal, `20/s` burst 20 all app keys, `40/s` burst 40 node), `429 Retry-After`, CLI fresh-nonce retry (up to 5), scaled 1/10th load test against real `solid-pod-rs-server` (`SOLID_POD_NIP98_REPLAY_MAX_SIZE=1000`) with negative control proving 401 without limits and zero 401s + 429s with limits | `stratum-gate::ratelimit` unit tests + `stratum-gate::app_keys` + `stratum-node-cli::tenant::e3b_11a_pod_429_retries_with_fresh_nonce_up_to_five_times` + `stratum-e2e::step3b1::e3b_11a_rate_limits_prevent_replay_cache_exhaustion_against_real_pod_server` |
| **E3b.30** | Conditional, audited `app_key` lifecycle transitions; failed guards write nothing; secret search over `stratum-signer`, `stratumd`, `stratum-gate` logs, offline outputs and audit log with node key + 2 app keys | `stratum-store::acceptance::app_keys` + `stratum-e2e::step3b1::e3b_30_secret_search_across_real_binaries_and_audit_with_app_keys` |
| **E3b.31** | In-place migration from Step 1, Step 2 and Step 3a (`fixtures/step3.db`) to schema version 4; rollback on failure; idempotent second open; audit chain extends pre-migration checkpoint; Step 3a open refuses schema 4 | `stratum-store::acceptance::migration_v4` (and updated `migration`, `migration_v3`) |
| **E3b.33** | `deploy/compose.yml` networks, mounts, ports and profiles for `signer`, `signer-recipients`, `keymove`, `node`, `gate`, `restore`, `purge` | `stratum-e2e::step3b1::e3b_33_compose_networks_and_mounts_match_contract` |
| **E3b.35a** | `/readyz` reports `signer: { reachable, boot }` and returns `503 degraded` when signer stops; `stratum-gate` keeps serving member pod reads and writes unaffected | `stratum-controller::step2::e3b1_signer::e3b_35a_readyz_reports_signer_status_and_degrades_when_stopped` + `stratum-e2e::step3b1::e3b_35a_signer_stop_degrades_readyz_but_gate_keeps_serving_members` |

## What waits on owner approval

Per [`docs/expectations/step-3b.md`](../../expectations/step-3b.md):

- **Step 3b-2 · Isolated work** (`stratum-pod-proxy`, `stratum-runner`, rootless tenant daemon and `deploy/host/` preparation) waits on owner approval of host items 1–6 and 8.
- **Step 3b-3 · Workspace slots** waits on Step 3b-2 and owner decision on slot count and size.
