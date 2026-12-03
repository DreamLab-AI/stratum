# stratum-controller build report (Step 1)

Crate: `crates/stratum-controller` (internal, `publish = false`), library `stratum_controller` plus the binary `stratumd`. Nothing committed, pushed or published; no worktrees.

## Gate results (workspace root, output read; final run after the "Rules both sides rely on" changes)

| Gate | Result |
|---|---|
| `cargo fmt -p stratum-controller -- --check` | exit 0 |
| `cargo clippy -p stratum-controller --all-targets -- -D warnings` | **exit 101, but none of the errors is in this crate.** Clippy also lints the workspace path dependencies, and `stratum-node-config/src/edit.rs` (being edited by another engineer) currently fails a clippy lint there. `cargo clippy -p stratum-controller --all-targets --no-deps -- -D warnings`, which lints this crate only, exits 0 with no warnings. Re-run the full command once `stratum-node-config` settles. |
| `cargo test -p stratum-controller` | 3 unit tests, 71 integration tests and 1 doctest passed, 0 failed. The acceptance suite passed 3 consecutive runs after the last change (and 15 before it). |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-controller --no-deps` | exit 0, clean |
| `cargo build --release -p stratum-controller` | exit 0, no warnings |
| `cargo test --workspace --no-fail-fast` (nothing excluded) | **517 passed, 0 failed** across 43 test binaries |
| Release smoke and CLI interop | as below; interop is now also an automated test (`cli::stratum_client_drives_setup_apply_and_backup`) |

One transient run, while `stratum-signer` was being changed under the build, failed every backup and restore test. They all passed when re-run alone and in three later full runs, with no change on my side.

## Changes for "Rules both sides rely on"

| Rule | Status |
|---|---|
| Claim body `config_sha256` is the SHA-256 of exactly the preview `text` | Already held: challenge and preview run the same `preview` on the same base text. Exercised by the CLI test (the CLI checks it locally). |
| Preview echoes `base_revision`; accepted signed or unsigned before binding | Already held (`config::e1_3_preview_writes_nothing`, `auth::e1_9_route_authorisation_table`). |
| `/readyz` always carries `node_did` and `api_version` | Already held (`readiness::e1_13_unconfigured`). |
| A repeated signed request is matched by event ID before any token, freshness or already-bound check | **Changed.** Previously the ±60 s check ran first, so a resend after the window got 401. Claim, apply and backup now go through `RequestCtx::authenticate_mutation`. A request outside the window is re-verified at its own `created_at` (signature, URL, method and payload still checked); if its event ID has a stored response, that response is returned, otherwise 401. The administrator check now runs only for fresh requests. Test: `bootstrap::e1_8_resend_after_the_clock_window_returns_stored_result` (claim and apply resent an hour later get identical bytes with no audit growth; an unseen stale request and an altered resend are both refused). |
| Challenge `url` is exactly `http://<Host><claim path>` | Already held (`bootstrap::issue` asserts it). |
| In a 422, `errors` sits inside `error` | Already held. |
| `Host` accepts any 127.0.0.0/8 literal, `[::1]` or `localhost` | **Changed.** It used to accept `127.0.0.1` only; now it accepts any dotted-decimal IPv4 address in 127.0.0.0/8 (strict `Ipv4Addr` parsing, so `127.1` and `127.0.0.01` are refused). `Origin` must still equal `http://<Host>` exactly. Test: `policy::e1_1_host_header_cases` (adds `127.0.0.2`, `127.255.255.254:port`; refuses `128.0.0.1`, `127.1`, `127.0.0.01`, `[::1`). |

## Interop with `stratum-node-cli`

`cargo build -p stratum-node-cli` (unmodified), then the real `stratum` binary against release `stratumd serve --state-dir <scratch> --listen 127.0.0.1:<port>`:

| Command | Outcome |
|---|---|
| `stratum key generate --out admin.nsec` | DID and npub printed, exit 0 |
| `stratum status` (before claim) | `status: unconfigured`, head 0, active 0, hash none; exit 3 |
| `stratum --key-file admin.nsec setup --token-file <state>/bootstrap-token --set storage.backup_dir=… --set 'node.name=interop node' --set limits.max_outstanding_challenges=8 --yes` | preview diff and change list shown, claim body checked locally, administrator bound, revision 1, hash; exit 0 |
| `stratum status` | `status: ready`, head 1, active 1; exit 0 |
| `stratum config show` | head text with every seed comment; exit 0 |
| `stratum config apply --set node.name=renamed --set federation.egress_enabled=true --yes` | revision 2, `live`; exit 0 |
| `stratum config apply --set limits.max_body_bytes=5 --yes` | `invalid: limits.max_body_bytes: must be between 1024 and 1048576`; exit 17 |
| `stratum audit checkpoint` | `6:<hex>` and node; exit 0 |
| `stratum backup` (no recipient) | `backup_refused: no backup recipient is configured`; exit 19 |
| `stratum config apply --set backup.age_recipients=<age1pq1… from the config crate's test data> --yes`, then `stratum backup` | revision 3 (`live`); backup directory created with the four files, and the CLI verified the manifest as signed by the node; exit 0 |

No field-name or envelope mismatch was found. The same flow is now automated as `cli::stratum_client_drives_setup_apply_and_backup`. It builds `stratum` with `cargo build -p stratum-node-cli` into the test's target directory and starts the server on the system clock, since the client signs with wall-clock time. It then runs `key generate`, `status` (exit 3), `setup` with two `--set`s, `status` (exit 0), `config apply` (0), an invalid apply (17), `backup` with no recipient (19), a recipient apply, `backup` (0) and `audit checkpoint`. Finally it runs `stratumd restore` and `stratumd verify-restore` on the resulting backup. The setup page's command lines use this same `--set path=value` syntax and these flags, with `ADMIN_KEY_FILE` as a placeholder.

## Module layout

| Module | Content |
|---|---|
| `lib.rs` | Crate docs (state directory, boot order, request pipeline, backup, restore, secrets) and re-exports. |
| `clock.rs` | `Clock` trait, `SystemClock`, `ManualClock` (shared settable clock for tests). |
| `boot.rs` | `BootError`, boot sequence (loopback check, store, key settle per E1.11, audit verify, token, projection reconcile, activation, listen address, stale backup staging cleanup, key-temporary warning), restored-flag derivation from the audit log. |
| `token.rs` | Bootstrap token file: exclusive creation (temp + `link`), re-install from an existing well-formed `0600` file, removal after claim or when bound. Token type has redacting `Debug` and zeroises. |
| `projection.rs` | Atomic write of `stratum.toml` and boot reconciliation with a `config.projection_repaired` audit record. |
| `configs.rs` | Revision → text (revision 0 is the seed), strictest apply class between two documents. |
| `fsutil.rs` | Atomic replace, exclusive create, directory fsync, lstat-open-fstat race-checked reads and copies, staging-directory drop guard. |
| `server.rs` | `ServeOptions` (state dir, listen override, clock, image digests, backup fault hook), `start`, `ServerHandle` (`local_addr`, `node_did`, `shutdown`, `wait`), shared state (`Mutex` over store plus runtime state). |
| `api/policy.rs` | Loopback policy middleware (outermost layer) and the security headers on every response. |
| `api/context.rs` | `RequestCtx` (validated Host, method, path, buffered body, credentials; redacting `Debug`), authentication and administrator check. |
| `api/error.rs` | Error envelope, status/code mapping, stored-response helpers. |
| `api/wire.rs` | Request/response structs with the exact contract field names; requests `deny_unknown_fields`. |
| `api/public.rs`, `api/bootstrap.rs`, `api/admin.rs` | Route handlers (`healthz`, `readyz`, schema, preview; challenge, claim; config, apply, checkpoint, backup). |
| `api/setup.rs` | `GET /setup` page plus `/setup/setup.js` and `/setup/setup.css`. |
| `backup.rs` | `Manifest` format, `BackupStage`, `BackupError`, staged backup build. |
| `restore.rs` | `restore`, `verify_restore`, `audit_verify` and their typed errors. |
| `main.rs` | `stratumd serve | restore | verify-restore | audit verify` (clap + anyhow), SIGINT/SIGTERM shutdown, `STRATUM_IMAGE_DIGESTS` env (JSON object) for `/readyz`. |

Tests: one binary, `tests/acceptance/` (`common.rs` harness: in-process server on its own runtime at `127.0.0.1:0`, raw HTTP/1.1 client over `std::net::TcpStream` so `Host`/`Origin` are fully controlled, BIP-340 vector secret keys 1–3 as fixed test keys, a global TRACE-level tracing capture, `stratumd` run via `CARGO_BIN_EXE_stratumd`, fresh `age::pq` identity per backup test).

## Expectation → test

| ID | Tests |
|---|---|
| Interop | `cli::stratum_client_drives_setup_apply_and_backup` |
| E1.1 | `policy::e1_1_fresh_volume_boots_unconfigured_on_loopback`, `e1_1_non_loopback_bind_is_refused` (library; state dir not created), `e1_1_binary_refuses_non_loopback_listen`, `e1_1_host_header_cases` (6 accepted, 11 refused, missing, duplicated), `e1_1_origin_header_cases`, `e1_1_content_type_body_cap_and_cors` (415 ×3, charset accepted, 413, OPTIONS, 404 headers, `Forwarded`/`X-Forwarded-Host` ignored) |
| E1.2 (controller side) | `setup_page::e1_2_schema_endpoint_is_the_library_table`, `e1_2_setup_page_renders_every_field`, `setup_page_escapes_dynamic_text` |
| E1.3 | `config::e1_3_preview_writes_nothing` (revision, file bytes, audit length before/after, unbound and bound; diff shows the reference, change list redacts it, schema order, strictest class, errors) |
| E1.4 | `config::e1_4_stale_gives_409_and_invalid_gives_422` (also restart-class activation deferral and live-on-pending-restart), `e1_4_racing_applies_produce_one_revision` (5 rounds), `e1_4_racing_applies_across_two_servers_produce_one_revision` |
| E1.5 | `projection::e1_5_removed_file_is_repaired`, `e1_5_corrupted_file_is_overwritten`, `e1_5_hand_edited_file_is_overwritten`, `e1_5_intact_file_is_not_rewritten`. Each asserts bytes, one audit record, head unchanged, no token file, bootstrap 401/409. |
| E1.6 | `config::e1_6_commented_seed_survives_apply` (every seed comment kept; exactly one line differs) |
| E1.7 | `bootstrap::e1_7_valid_claim_binds_the_administrator`, `e1_7_wrong_or_missing_token_binds_nothing`, `e1_7_second_claim_binds_nothing`, `e1_7_e1_8_replayed_claim_returns_stored_result`, `e1_7_expired_challenge_binds_nothing` (exact boundary and one second earlier), `e1_7_wrong_url_method_or_signature_binds_nothing`, `e1_7_altered_body_or_other_node_binds_nothing`, `e1_7_two_concurrent_claimants_yield_one_administrator` (5 rounds), `e1_7_invalid_initial_config_does_not_consume_the_challenge`; also `challenge_cap_gives_429` |
| E1.8 | `bootstrap::e1_7_e1_8_replayed_claim_returns_stored_result`, `e1_8_repeated_apply_returns_stored_result` (same bytes, same audit length, operation-ID retry), `e1_8_resend_after_the_clock_window_returns_stored_result` |
| E1.9 | `auth::e1_9_route_authorisation_table` (every route including the setup assets × {no header, second key, administrator} × {before, after}), `e1_9_unrelated_key_is_refused_after_binding` |
| E1.10 | `auth::e1_10_replay_against_second_installation_is_refused` (apply and backup; B's head and audit unchanged), `e1_10_clock_window_boundaries` (GET and apply at −61/−60/0/+60/+61 s) |
| E1.11 | `identity::e1_11_restart_keeps_the_node_did` (0600, same bytes), `e1_11_removed_key_refuses_start_and_creates_nothing` (unbound and bound), `e1_11_swapped_key_refuses_start`, `e1_11_concurrent_start_agrees_on_one_key` (5 rounds; one key, one token, no temporaries, claim works) |
| E1.12 | `secrets::e1_12_secrets_never_appear_in_output`: every route in success and failure forms, the claim and its replay, every offline command succeeding and failing, and `serve` refusals. It also captures the `Debug` and `Display` text of real failure values in-process: `BootError` for a missing key and for a `0644` token file, `RestoreError` for a wrong identity and a tampered manifest, `VerifyRestoreError` for a wrong DID, `AuditVerifyError` for a truncated copy, `ServerHandle` and `ServeOptions`. Searched: response headers and bodies, binary stdout/stderr, that `Debug` text, and TRACE-level captured tracing. Needles: key raw/hex/HEX/`nsec`/base64/base64url/base64-of-hex; both nodes' tokens as text, upper case and base64, plus encodings of their decoded bytes; the age identity string. Unit tests `token::tests::token_debug_is_redacted` and `api::context::tests::request_context_debug_hides_credentials` cover the only two types that hold the token or an `Authorization` value. |
| E1.13 | `readiness::e1_13_unconfigured`, `e1_13_ready_with_digests`, `e1_13_degraded_when_projection_fails`, `e1_13_degraded_when_audit_fails`, `e1_13_secret_reference_change_keeps_the_hash` |
| E1.14 | `audit::e1_14_intact_chain_verifies` (also asserts the database bytes are unchanged by verification), `e1_14_edited_record_is_detected`, `e1_14_removed_record_is_detected`, `e1_14_reordered_records_are_detected`, `e1_14_truncation_is_detected_against_a_checkpoint`, `e1_14_malformed_checkpoint_is_refused`. All through `stratumd audit verify` on a copied database. |
| E1.15 | `backup::e1_15_no_recipient_refuses_once`, `e1_15_backup_succeeds_and_holds_no_plaintext_key` (four files, manifest verified, hashes, sizes, checkpoint equals snapshot tail, every file searched for key encodings, repeat and op-ID retry leave one directory), `e1_15_failure_during_staging_leaves_nothing` (5 stages), `e1_15_stale_staging_is_removed_at_start`, `e1_15_recipient_applied_live` |
| E1.16 | `restore::e1_16_backup_restore_verify_end_to_end` (restore, verify-restore, challenges expired, restore record last, restored node ready with `restored: true`, pre-backup request replays from the kept replay table with identical bytes and no audit growth, apply clears the flag), `e1_16_empty_destination_is_accepted`; one per rejection: `rejects_non_empty_destination`, `rejects_unknown_file`, `rejects_symlink`, `rejects_non_regular_file`, `rejects_missing_file`, `rejects_hash_mismatch`, `rejects_size_mismatch`, `rejects_bad_manifest_signature`, `rejects_manifest_signed_by_another_did`, `rejects_wrong_identity`, `rejects_insecure_identity_file`; `e1_16_wrong_expected_did_fails` (restore and verify-restore); `e1_16_verify_restore_failures` (truncated chain, missing key). Each refusal asserts the destination is absent and no staging remains. |

## HTTP status per outcome (for the CLI)

| Situation | Status, code |
|---|---|
| Host absent or duplicated; duplicated `Authorization` or token header; body not the route's schema; claim body unparseable | 400 `bad_request` (message gives line/column only) |
| Missing or failing signature (any `verify_request` error, including the clock window) | 401 `unauthorized` |
| Claim without `Stratum-Bootstrap-Token` | 401 `unauthorized` |
| Non-loopback `Host`, foreign `Origin` | 403 `forbidden` |
| Signer is not the administrator, or none is bound (admin routes) | 403 `forbidden` |
| Body `node` is not this node | 403 `forbidden` |
| Wrong token; unknown/consumed challenge; claim body differs from the issued body; signer not the claimant; claim names another node | 403 `forbidden` |
| Unknown route or wrong method | 404 `not_found` |
| Stale or non-existent `base_revision`; already bound (challenge, claim); expired challenge; operation ID reused with another body | 409 `conflict` |
| Backup with no recipient | 409 `backup_refused` (stored; repeats return the same bytes) |
| Body over `limits.max_body_bytes` | 413 `payload_too_large` |
| Mutating request without `application/json` | 415 `unsupported_media_type` |
| Invalid changes (`preview` error or validation errors) on challenge or apply | 422 `invalid`, with `errors` **inside** the `error` object; entries are `{kind, path, message}` |
| Outstanding challenges at the cap | 429 `too_many_challenges` |
| Anything else (cause logged, not returned) | 500 `internal` |

Preview itself returns 200 with a non-empty `errors` array for an invalid result. It returns 422 only when the change list cannot be applied at all (unknown path, duplicate path, base syntax).

## Dependencies

- Root `[workspace.dependencies]`: added `stratum-store = { version = "=0.1.0-alpha.1", path = "crates/stratum-store" }` and `stratum-signer = { version = "=0.1.0-alpha.1", path = "crates/stratum-signer" }`. These are path entries for existing internal crates; no new external crate was added.
- Crate dependencies (all `workspace = true`, all already declared): `anyhow`, `axum`, `clap`, `getrandom`, `hex`, `serde`, `serde_json`, `sha2`, `stratum-node-config`, `stratum-node-core`, `stratum-signer`, `stratum-store`, `thiserror`, `tokio`, `tracing`, `tracing-subscriber`, `zeroize`. Dev: `age`, `base64`, `bech32`, `hex`, `rusqlite` (tamper tests), `sha2`, `tempfile`.
- `Cargo.lock` gained axum 0.8.9, hyper 1.x and their dependencies.

## Edits outside the crate

- Root `Cargo.toml`: the two lines above.
- `Cargo.lock` (resolver output).
- No source change to any other crate. `crates/stratum-node-cli` was only read, to align wire assumptions and the setup page's command lines. `cargo fmt` was only run with `-p stratum-controller`. The pre-existing modification to `crates/stratum-node-config/tests/review_fixes.rs` is not mine.

## Decisions and contract points

1. **Setup page assets are separate same-origin routes.** The page loads `/setup/setup.js` and `/setup/setup.css`, so the fixed CSP `default-src 'self'; frame-ancestors 'none'` needs no nonce and stays exactly as written. The page has no inline script or style and no `on*` attributes; the script writes with `textContent` only. Both assets are unauthenticated, like `/setup`, and sit in the E1.9 table. This adds two routes to the HTTP contract.
2. **The setup page never shows the current configuration.** It is unauthenticated, while `GET /api/v1/config` needs the administrator. It shows schema defaults, node DID, node name (escaped), status and head revision. After binding, its preview button gets 401 and points the user at the CLI.
3. **`/readyz` carries one extra field, `"restored": bool`**, always present (ADR D08). The flag is derived from the audit log: a `node.restored` record later than the last `config.applied`. So it needs no store change and survives restarts. A fresh apply clears it in memory. `GET /api/v1/config` reports the stored configuration unchanged rather than forcing `federation.egress_enabled` to false, so its `public_config_hash` stays consistent with its `config`. No federation code exists in Step 1 to act on the flag.
4. **Activation rule.** An apply activates the new revision immediately only when every field differing from the *running* (active) document is `live`. Otherwise it reports `restart_required: true`, and the head becomes active at next start. A live apply on top of a pending restart revision does not activate it (tested). The claim activates revision 1 immediately: an unconfigured node has no configuration to protect. Its restart-class values that are fixed at process start (`listen.address`, `limits.max_body_bytes`) take effect at the next start.
5. **Live values are read from the running document at request time:** `backup.age_recipients`, `storage.backup_dir`, `limits.max_outstanding_challenges`. `storage.backup_dir` is restart-class but is still read from the active document, which is consistent because the active document only changes on activation.
6. **Replay and idempotency ordering.** Every mutating route does the following, in order:
   1. Verify the signature.
   2. Check the administrator.
   3. Look up `stored_response(event_id)`.
   4. Preview on the text of the request's *own* `base_revision`.
   5. Leave staleness and operation-ID retries to the store.

   A retry after the head has moved therefore still gets its stored result. A request that is both stale and invalid gets 422, not 409.
7. **Claim nonce as operation ID.** The store treats the claim nonce as the claim's operation ID. The same administrator re-signing the same claim body (new event) receives the stored result; that is idempotency, not a second binding. With a different body it gets 409. The test for "second claim" checks both.
8. **Challenge and claim after binding** authenticate first (401/403), then answer 409 for the administrator. This reconciles "409 once bound" with E1.9.
9. **Concurrent claim loser:** 409 (store `AlreadyBound`), or 403 if the winner committed before the loser's administrator check. Both bind nothing.
10. **The bootstrap token file is the source of truth while unbound.** A well-formed `0600` file is (re)installed. A missing file gets a fresh token, created exclusively. This makes concurrent starts and crashes converge. A malformed or wide-mode file refuses the start. The header value is the file's 64 hex characters, without the newline.
11. **Backup is renamed into place before it is recorded.** After `record_operation`, a replay or failure deletes the new directory. A crash between rename and record leaves one complete, valid but unrecorded backup directory; it is never a partial one. The manifest's revision, head text, node and checkpoint are read from the snapshot opened read-only, not from the live store. `directory` in the response is the full path.
12. **Manifest format** (content of the NIP-78 event, `deny_unknown_fields`): `{"format":"stratum-backup","format_version":1,"node_did","created_at","config_revision","audit_checkpoint":"<seq>:<hex>","files":[{"name","sha256","size"}×3]}`, with files in the order `stratum.db`, `stratum.toml`, `node-key.age`.
13. **Restore** stages in `<parent of destination>/.stratum-restore-<16 hex>/`. Final placement uses `rename(2)`, which replaces an empty directory atomically. The snapshot's tail must *equal* the manifest checkpoint (the backup is exactly that state). `verify-restore` checks that the chain *extends* it. The identity file may contain `#` comment lines; the first other line is the identity.
14. **Read-only opens of a restored WAL database.** `verify-restore` and `audit verify` try `Store::open_read_only` first and fall back to `Store::open` on an existing file. `e1_14_intact_chain_verifies` observes that the database bytes are identical before and after `stratumd audit verify` on a closed copy.
15. **`/readyz` `public_config_hash`** is the active document's hash, or `null` while nothing is active. `degraded` reasons are `audit`, `projection` and `activation`; they are logged but not exposed in the body, which has no field for them.
16. **Body cap** is the running configuration's `limits.max_body_bytes`, read at start (256 KiB by default, as the contract says). Any body-read failure is answered 413.
17. **`storage.state_dir` is not used by the controller.** `--state-dir` is authoritative, because the state directory must be known before the store holding the configuration can be opened. The configuration's state/backup non-overlap rule therefore compares only the two configuration fields, not the real `--state-dir`. The setup page still lists `storage.state_dir` as a restart-class field, but setting it has no effect in Step 1. A later step should either drop the field or check it against the running directory at boot.
18. **Challenge expiry on restore is vacuous for any real backup.** A backup needs a bound administrator, and binding deletes every challenge, so a restorable snapshot never holds one. The restore still calls `expire_all_challenges` and the test checks its audit record. The store crate's snapshot test exercises expiry with outstanding challenges.
19. **Forwarded headers** are never read. The trusted URL is `http://<Host header><path>`; the query is not part of it.

## Left unproven or outside this crate

- **A real kill during staging is not exercised.** The guarantee is shown with five injected failures plus start-up removal of a planted stale staging directory.
- **E1.13: "a default-only change in a new schema version changes the hash"** can't be tested here: there is only one schema version. It belongs to `stratum-node-config`.
- **E1.3: "preview compiles without filesystem or network dependencies"** is a property of `stratum-node-config`, not checked here.
- **E1.12: memory dumps and swap** are out of scope (trust boundary).
- **The setup page was not loaded in a real browser** (CSP enforcement, fetch with `Origin`); only its markup and assets were checked over HTTP. The command syntax it prints was exercised through the real CLI (see Interop), but not by copying from a rendered page.
- **`stratum.db` is created with mode `0644`** by `stratum-store` (process umask), unlike the `0600` key and token files. The state directory is `0700`, so other users cannot reach it, but the store crate might want to create its file `0600` itself.
- **MSRV 1.89** not compiled; the toolchain here is 1.99.

## Private-network bind flag

**Why.** E1.1 refuses any non-loopback listen address. Inside a container that makes the daemon unreachable, because a published port is forwarded to the container's own interface and never to its loopback. `deploy/Dockerfile` starts `stratumd serve --state-dir /var/lib/stratum/state --listen 0.0.0.0:7460 --bind-private-network`, and `deploy/compose.yml` publishes the port on `127.0.0.1` only. This matches the row already in [Contract changes](../../expectations/step-1.md#contract-changes). Neither deploy file nor the expectations were edited.

### What changed (only `crates/stratum-controller`)

- **`stratumd serve --bind-private-network`**: a boolean flag, off by default, declared with `requires = "listen"`. Its `--help` text explains:
  - it is for containers;
  - giving it states that the network namespace is private and the port is published only on the host's loopback address;
  - it must only be used where the port cannot be reached from other machines;
  - requests must still name a loopback `Host`, and nothing else is relaxed.
- **`ServeOptions::with_bind_private_network()`**: a documented builder method that takes no argument, because the workspace lint `fn_params_excessive_bools` forbids bool parameters. Internally it sets a crate-private `OverrideScope::{LoopbackOnly, PrivateNetwork}`, which `boot::boot` receives in place of a bool.
- **`boot::boot`**:
  - An override under `LoopbackOnly` is refused before anything is touched, as before. `BootError::NonLoopbackListen` and its message are unchanged.
  - Under `PrivateNetwork` the override is accepted.
  - With no override, the configured `listen.address` is always checked for loopback, whatever the scope. `stratum-node-config` is untouched, and its schema still allows loopback only.
- **`start()`**: after binding, if the bound address is not loopback, one `warn` line is logged with the address: `listening on a non-loopback address; the caller has asserted that the network is private and the port is published only on the host's loopback address addr=0.0.0.0:7460`. It contains no secrets.
- **Unchanged**: the request policy (`Host` must be a loopback name or a 127.0.0.0/8 literal, `Origin` must match it, CSP and security headers, body cap, authentication). `api/policy.rs` has no diff.
- **Docs updated**: `lib.rs` boot order (steps 1 and 8), the `main.rs` module doc and `--listen` help, the `ServeOptions::with_listen` and `start()` rustdoc, and the `BootError::NonLoopbackListen` rustdoc.

### Decision: the flag without `--listen`

- **Binary**: it is an argument error. `clap` rejects it with exit code 2, names `--listen`, and creates nothing. The flag only exempts the override, so on its own it would mean nothing, and a silent no-op would hide a mistaken command line.
- **Library**: `with_bind_private_network()` without `with_listen` has no effect, and the configured address is still required to be loopback. The rustdoc says so. A library refusal would add an error variant for a case the CLI already makes unreachable.

### Tests (`tests/acceptance/policy.rs`)

1. **Refusal without the flag**: `e1_1_non_loopback_bind_is_refused` (library: `0.0.0.0:0`, `192.0.2.1:7460`, `[::]:0`, nothing created) and `e1_1_binary_refuses_non_loopback_listen` (binary). Both pass unchanged.
2. **`e1_1_private_network_flag_binds_non_loopback`**:
   - binds `0.0.0.0:0` with the flag and asserts the bound IP is the unspecified address;
   - connects over `127.0.0.1:<port>` and gets 200 `unconfigured` from `/readyz`, with `Host: 127.0.0.1:<port>` and with `Host: localhost:<port>`, security headers present;
   - asserts that a captured `WARN` line names the bound address.
3. **`e1_1_private_network_flag_keeps_host_policy`**:
   - same server; the `Host` values `172.17.0.2:7460`, `172.17.0.2:<port>`, `0.0.0.0:<port>`, `192.0.2.1` and `evil.example:7460` each get 403 `forbidden` with the security headers;
   - a foreign `Origin` (`http://172.17.0.2:7460`) gets 403.
4. **`e1_1_private_network_flag_requires_listen`**: `stratumd serve --state-dir … --bind-private-network` exits 2, the output names `--listen`, and the state directory is not created.

**Test 3 catches a broken check.** I inserted `if !authority.is_empty() { return true; }` at the top of `is_loopback_authority` and ran `cargo test -p stratum-controller --test acceptance e1_1_private_network_flag_keeps_host_policy`:

```
panicked at crates/stratum-controller/tests/acceptance/policy.rs:143:9:
assertion `left == right` failed: host 172.17.0.2:7460 refused
  left: 200
 right: 403
test result: FAILED. 0 passed; 1 failed; ...
```

I then restored it with `git checkout -- src/api/policy.rs`; `git diff --quiet` passes. I ran this on the final code (and earlier on the first draft).

**Manual binary check (final build).** No automated test covers the binary's success path with the flag, which is the Dockerfile `CMD`. I ran `stratumd serve --listen 0.0.0.0:17461 --bind-private-network` on a scratch volume:
- stdout: `listening on http://0.0.0.0:17461`
- the `WARN` line above appeared on stderr
- `curl http://127.0.0.1:17461/readyz` gave 200
- the same request with `-H 'Host: 172.17.0.2:17461'` gave 403

Pitfall: the bite run's test build relinks `target/debug/stratumd` with the broken check, and restoring the source does not rebuild the binary. A first probe after the bite run therefore got 200 for the foreign host from that stale binary. After `cargo build` it got 403. The final check above ran on a freshly built binary, and no `stratumd` process was left running.

### Gate results (workspace root, output read)

| Gate | Result |
|---|---|
| `cargo fmt -p stratum-controller -- --check` | clean (exit 0) |
| `cargo clippy -p stratum-controller --all-targets -- -D warnings` | clean (exit 0). A first run failed on `fn_params_excessive_bools` (bool parameters on `boot` and the builder) and on clippy's match-to-`if let` lint; both are fixed by the enum refactor. |
| `cargo test -p stratum-controller` | lib unit 3, `stratumd` bin unit 0, acceptance 74 (71 before, plus the 3 new tests), doc-tests 1: 78 passed, 0 failed |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-controller --no-deps` | clean (exit 0) |
| `cargo test --workspace --no-fail-fast` | exit 0: 535 passed, 0 failed across 44 test binaries |

The workspace `README.md` still says `stratum-controller` has 75 tests; it now has 78. I didn't change it because it is outside this task's edit scope.
