# stratum-node-cli build report (Step 1)

Crate: `crates/stratum-node-cli`. It is meant for crates.io and builds the binary `stratum`. Nothing was committed, pushed or published, and no worktrees were created. I edited only `crates/stratum-node-cli/` and added one line, `ureq`, to root `[workspace.dependencies]`. `Cargo.lock` gained ureq's entries. It is shared with the controller engineer, whose own lines in the root manifest (`stratum-store`, `stratum-signer`) are not mine.

## What the CLI assumes of the server (each one breaks interop if `stratumd` differs)

1. The claim body's `config_sha256` is the SHA-256 of exactly the text that `POST /api/v1/config/preview` returns as `text` for the same base and changes. Otherwise every `stratum setup` stops with exit 7.
2. The preview response echoes the requested `base_revision`. Otherwise the CLI exits 5.
3. `/readyz` always carries `node_did` and `api_version: 1`, including while `unconfigured`. Status is 200 for `ready` and `unconfigured`, 503 for `degraded`.
4. The signed URL is rebuilt as `http://<Host header><path>`. The CLI always sends `Host: <host>:<port>` with the port explicit, `:80` included.
5. A *signed* preview is accepted before binding. The CLI signs `config preview` whenever `STRATUM_KEY_FILE` is set. Setup's own preview is always unsigned.
6. A repeated claim event is looked up by event ID **before** the token, freshness and already-bound checks, so a lost-response resend receives the stored result (E1.8). The resend carries the original token from the resume file.
7. The challenge response's `url` is exactly `http://<Host><claim path>` and `method` is `POST`. The CLI refuses anything else.
8. The backup manifest is a kind-30078 event authored by the readyz node DID.
9. The 422 `invalid` envelope may put `errors` inside `error` or beside it; the CLI reads both.

## Gate results (run from the workspace root, output read)

| Gate | Result |
|---|---|
| `cargo fmt -p stratum-node-cli -- --check` | exit 0 |
| `cargo clippy -p stratum-node-cli --all-targets -- -D warnings` | clean (rerun with `main.rs` and `lib.rs` touched after the last source edit) |
| `cargo test -p stratum-node-cli` | 65 integration tests passed in 7 files (config 14, key_files 12, secrets 2, setup 12, sign_audit_backup 9, status_and_errors 10, url 6). 9 doctests passed. 0 unit tests. 0 failed. 5 consecutive runs gave 74 passed, 0 failed each time. |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-node-cli --no-deps` | clean |
| `cargo package -p stratum-node-cli --allow-dirty --no-verify` | **fails**: "no matching package named `stratum-node-config` found, location searched: crates.io index". The package includes a lock file (the crate has a `[[bin]]`), which cargo resolves against crates.io even under `--no-verify`. |
| `cargo package -p stratum-node-cli --allow-dirty --no-verify --exclude-lockfile` | packaged 28 files, 243.8 KiB |
| `cargo package -p stratum-node-core -p stratum-node-config -p stratum-node-cli --allow-dirty` (with verify) | all three packaged. The CLI has 29 files including `Cargo.lock`. **All three verify builds finished** against cargo's local overlay of the sibling `.crate` files. This is the "build outside the workspace" check of E1.17, with the siblings coming from their packages rather than crates.io. |
| `cargo package --list -p stratum-node-cli --allow-dirty` | 29 entries: `.cargo_vcs_info.json`, `Cargo.lock`, `Cargo.toml`, `Cargo.toml.orig`, `LICENSE`, `README.md`, the 15 files under `src/`, and the 8 files under `tests/` including `tests/support/mod.rs` |
| `cargo build --release -p stratum-node-cli` | finished. `target/release/stratum` is 1,676,360 bytes. |

The plain verify build of the CLI alone (`cargo package -p stratum-node-cli`) cannot pass until `stratum-node-core` and `stratum-node-config` are on crates.io. Publish order: core, config, cli.

The multi-crate package run packaged `stratum-node-config` from the working tree as it stood. That tree has been changing under other engineers; this run is no statement about their uncommitted state.

Two mutation checks (each applied, run and reverted, source confirmed restored):

- Removing `.proxy(None)` made `proxy_environment_variables_are_ignored` fail.
- Disabling the `config_sha256` check made `setup_refuses_bad_claim_bodies_and_sends_no_claim` fail.

## Command surface

Global options: `--url` (env `STRATUM_URL`, default `http://127.0.0.1:7460`), `--key-file` (env `STRATUM_KEY_FILE`) and `--json`. All are `global = true`, so they work before or after the subcommand.

| Command | Network | Signed requests |
|---|---|---|
| `key generate --out <file>` | none | — |
| `key show` | none | — |
| `status` | `GET /readyz` | — |
| `config schema` | `GET /api/v1/config/schema` | — |
| `config show` | `GET /api/v1/config` | yes, no `payload` |
| `config preview --set … [--base-revision n]` | `GET /readyz` (skipped when `--base-revision` is given), `POST /api/v1/config/preview` | when a key file is given |
| `config apply --set … [--base-revision n] [--operation-id id] [--yes]` | readyz, preview, then `POST /api/v1/config/apply` on the same base | preview and apply |
| `setup --token-file <p> [--set …] [--resume-file <f>] [--yes]` | readyz, preview (unsigned), challenge (unsigned), claim | claim |
| `sign-challenge --claim-body-file <f> --url <claim url>` | none | prints the header |
| `audit checkpoint` | `GET /api/v1/audit/checkpoint` | yes |
| `backup [--operation-id id]` | readyz, `POST /api/v1/backup` | yes |

Exit codes:

| Code | Meaning |
|---|---|
| 0 | OK, or ready |
| 1 | Local failure |
| 2 | Unreachable |
| 3 | Unconfigured |
| 4 | Degraded |
| 5 | Protocol violation by the node (malformed body, missing envelope, body over the cap) |
| 6 | Not confirmed |
| 7 | Local check refused the node's answer |
| 10–20 | Server error codes, in contract order: `bad_request`, `unauthorized`, `forbidden`, `not_found`, `conflict`, `payload_too_large`, `unsupported_media_type`, `invalid`, `too_many_challenges`, `backup_refused`, `internal` |
| 21 | Unknown server error code |
| 64 | Usage |

clap's own usage-error code 2 would collide with "unreachable", so `main` uses `try_parse` and maps usage errors to 64, help and version to 0. The table appears in `--help` (`after_help`), in the `exit` module docs and in the README. Server errors print as `error: code: message`, followed by any `invalid` details as `  path: message`. Under `--json` an error is one JSON object on stderr: `{"error":{"code","message","details"},"exit_code"}`.

## Module layout

| File | Role |
|---|---|
| `lib.rs` | Crate docs, re-exports, `DEFAULT_URL`, the README doctest hook, and a `compile_error!` on non-Unix: key files rely on Unix mode bits |
| `url.rs` | `LoopbackUrl` and `ParseUrlError` |
| `key.rs` | `generate_key_file`, `load_key_file`, `KeyFileError` |
| `token.rs` | `BootstrapToken` (zeroising, redacting `Debug`, no `Clone`, `Display` or `Serialize`) and `TokenFileError` |
| `private_file.rs` | Exclusive `0600` create (file and parent directory fsync, removal on a partial write); checked read; `PrivateFileError` |
| `changes.rs` | `parse_changes` and `ParseChangeError`: `--set` typed by `stratum_node_config::schema()` |
| `client.rs` | Private ureq wrapper, response cap, error envelope mapping, signing helper |
| `wire.rs` | Private request and response structs (fixed field order out, tolerant in) |
| `session.rs` | `Session` with one method per command, plus `ApplyOptions`, `SetupOptions` and `Confirmation` |
| `setup.rs` | The bootstrap flow, as more `Session` methods |
| `resume.rs` | The private resume-file record |
| `output.rs` | `Output` and `OutputFormat`: the only terminal writer, plus `sanitize` for text from the node |
| `error.rs` | `CliError` (`thiserror`, `#[non_exhaustive]`) with `exit_code()`, `code()` and `details()` |
| `exit.rs` | Public exit-code constants and `for_server_code` |
| `main.rs` | clap derive types only, mapped onto `Session` |

The public signatures contain no type from ureq, clap or bech32. Errors are mapped by hand rather than through `#[from]` on foreign types. Every public enum and error type is `#[non_exhaustive]`. There is no `unsafe` and no `unwrap` outside tests, and the crate uses `[lints] workspace = true`.

## HTTP client: ureq 3, default features off

`ureq = { version = "3.5", default-features = false }`. The lock file resolves **3.5.2**. I first read the API from the downloaded 3.4.2 source. The lock had moved to 3.5.2, so everything was built and tested against 3.5.2, and the requirement was raised to `"3.5"` so that no untested 3.4.x can satisfy it. ureq 3.5.2 and ureq-proto 0.7.1 both declare `rust-version = "1.85"`, below the workspace's 1.89.

Why ureq: it is blocking (no async runtime in a CLI), maintained, and with default features off has no TLS, gzip, cookies or JSON. It reads the body with a byte limit (`with_config().limit()`), and it lets the caller set `Host`.

**Dependency count:** `cargo tree -p ureq -e normal --prefix none`, deduplicated and excluding ureq itself, lists 9 crates: base64 0.23.1, bytes 1.12.2, http 1.6.0, httparse 1.10.1, itoa 1.0.19, log 0.4.35, percent-encoding 2.3.2, ureq-proto 0.7.1, utf8-zero 0.8.1. base64 is already used by `stratum-node-core` and itoa by `serde_json`, so ureq adds **7 crates** to the build. Checked per crate with `cargo tree -p stratum-node-cli -e normal -i <crate>`: bytes, http, httparse, log, percent-encoding, ureq-proto and utf8-zero are reached only through ureq. The whole CLI has 83 unique normal dependencies by the same method.

The client is configured against ureq's defaults:

- `proxy(None)`: by default ureq reads `HTTP_PROXY` and similar. A test proves the CLI ignores them, and the mutation check above proves the test catches it.
- `max_redirects(0)`, `http_status_as_error(false)` (so 4xx/5xx bodies and the 503 `degraded` readyz can be read), `max_idle_connections(0)`, `timeout_global(30 s)`.
- Fixed `User-Agent: stratum/<version>` and `Accept: application/json`; `Accept-Encoding` is not sent.
- An explicit `Host: <host>:<port>`. ureq drops `:80` from the `Host` it writes, which would make the URL the node rebuilds differ from the signed `u`.
- Response bodies are capped at 4 MiB: a preview holds the text and its diff, each up to 256 KiB, plus JSON escaping. A larger body is a protocol error (exit 5).

## Dependencies added to the crate

- Normal: `stratum-node-core`, `stratum-node-config` (both exact `=0.1.0-alpha.1` through the workspace), `bech32`, `clap` (workspace, plus the `env` feature for `STRATUM_URL` and `STRATUM_KEY_FILE`), `getrandom`, `hex`, `serde`, `serde_json`, `thiserror`, `ureq`, `zeroize`.
- Dev: `base64`, `tempfile`.
- New in the workspace: `ureq` only.

**`anyhow` is not used.** The brief named it for `main`. Every failure is a `CliError` that carries its own exit code; converting it to `anyhow::Error` in `main` would discard that, so `main` matches on the `CliError` directly. This is a deliberate deviation.

## Decisions taken where the contract is silent or loose

1. **Canonical URL and allowed hosts.** Exactly `127.0.0.1`, `[::1]` and `localhost` (lowercase), the set the server accepts in `Host`. The port is always explicit in the signed URL (`80` when omitted). User information, queries, fragments, `%` and non-printables are refused, and API commands refuse a path.
   - **Contract gap:** `listen.address` in the schema allows all of `127.0.0.0/8`, but the loopback `Host` policy accepts only `127.0.0.1`. A node listening on `127.0.0.2` is unreachable by any client that obeys the Host policy. Either the schema should narrow to `127.0.0.1` and `[::1]`, or the Host policy should widen. I did not change either.
2. **`sign-challenge --url`.** `--url` is global, so `sign-challenge` reads the same option. A URL with a path is used verbatim as the claim URL; a bare origin gets `/api/v1/bootstrap/claim` appended. The file's bytes are signed exactly, with no trimming. Trailing whitespace triggers a warning. The command refuses a body naming another claimant or an expired one. It cannot check the node, because it has no network.
3. **Setup checks before signing.**
   - The node must report `status == "unconfigured"`.
   - The challenge must name `method == "POST"`, and its `url` must equal the client's own claim URL. The client always signs and sends to its own URL, never to one copied from the response.
   - The claim body must pass `ClaimBody::parse` and then `check(now, readyz.node_did, key DID)`.
   - `nonce == challenge_id`, `expires_at` must equal the challenge's, and `base_revision` must equal the base requested.
   - `config_sha256 == SHA-256(preview.text)`. A mismatch is fatal (exit 7). The contract does not say explicitly that the claim hashes the same text the preview returns. The store's `create_challenge(&ClaimBody, config_text, …)` and the claim-body docs imply it, and it binds the diff the operator approved to the body they sign. **The controller must produce its claim text exactly as preview does**, or every setup is refused.
4. **Resume file contents.** It holds the URL, the `Authorization` value, the claim body text and **the bootstrap token**: mode `0600`, created exclusively, JSON with a version field. The token has to be there because the node deletes its token file on commit, so after a lost response the identical request could not otherwise be rebuilt.
   - The default path is `<key file>.setup-resume`, and `--resume-file` overrides it. If the file exists, setup resends it byte for byte and ignores `--set`, saying so.
   - The resend is refused if the saved URL is not this `--url`'s claim URL, or if the saved claimant is not this key.
   - The file is kept after a transport error, a protocol error or a 5xx response. It is deleted after success or any 4xx, which the identical request can never turn into a success.
5. **Errors list location.** The contract says `invalid` "adds `errors`" without saying at which level. The client reads the list both inside `error` and next to it.
6. **Backup manifest.** The client requires a validly signed event (`SignedEvent` deserialisation verifies the ID and signature), authored by the readyz node DID and of kind 30078. It does not interpret the manifest's content: the contract does not fix its shape.
7. **`config preview` signing.** Preview is signed whenever a key file is configured, unsigned otherwise. Setup's preview is always unsigned, because it runs before binding.
8. **No-op apply.** If the preview's change list is empty, apply sends nothing and exits 0.
9. **API version.** Commands that need the node DID read `/readyz` and refuse `api_version != 1` (exit 5). `status` only displays it.
10. **Output channel.** Results go to stdout. Notes, prompts and the operation ID go to stderr in both modes; the operation ID also appears in the stdout JSON. Writes use `writeln!` on locked handles rather than `println!`, so a closed pipe is an error, not a panic. As a result `clippy::print_stdout` never fires, and no `#[expect]` is needed in `output.rs`. The one write outside `Output` is clap's own `err.print()` in `main`, which prints help, version and usage errors before any `Output` exists. Text from the node has control characters escaped before display.
11. **Unix only**, via `compile_error!` on other targets.

## Test list (65 integration tests, against an in-process fake node)

`tests/support/mod.rs` holds the fake node and the fixture:

- The node is a std `TcpListener` thread that parses HTTP/1.1, records the exact request line, headers and body, and answers with `Connection: close`.
- It implements every Step 1 route closely enough to drive the CLI: preview through `stratum_node_config::preview`, claim bodies through `ClaimBody::new`, and the manifest signed with the node key. It can tamper with challenges and manifests, drop a claim response after committing it, store results per event ID for replays, and force any route's response.
- It verifies every `Authorization` header with `stratum_node_core::verify_request`, against `http://<received Host><path>`, the method and the received body bytes.
- Every run of the built binary (`env!("CARGO_BIN_EXE_stratum")`) is checked for the operator secret (hex in both cases, `nsec` in both cases, the bech32 payload, base64 standard and URL-safe with and without padding) and for the token.

| File | Tests |
|---|---|
| `config.rs` | schema_is_an_unsigned_get; show_is_a_signed_get_without_payload; preview_sends_the_exact_body_signed_when_a_key_is_given; preview_without_a_key_is_unsigned_and_base_revision_skips_readyz; preview_with_validation_errors_exits_invalid; apply_with_yes_previews_then_applies_on_the_same_base; apply_generates_and_prints_an_operation_id; apply_without_confirmation_previews_and_applies_nothing; apply_with_an_invalid_preview_sends_no_apply; apply_on_a_stale_base_is_a_conflict; apply_that_changes_nothing_is_not_sent; list_values_by_comma_or_repetition; parse_changes_types_values_by_schema; secret_reference_values_are_not_echoed_in_errors |
| `key_files.rs` | generate_creates_a_0600_nsec_file_and_prints_only_did_and_npub; generate_json_output_has_did_npub_and_path_only; generate_refuses_to_overwrite_and_leaves_the_file_unchanged; generate_refuses_a_symlink_even_to_a_missing_target; show_prints_did_and_npub; show_accepts_key_file_after_the_subcommand; wide_modes_are_refused; narrower_modes_are_accepted; symlinked_key_files_are_refused; malformed_key_files_are_refused_without_echoing_them; a_missing_key_file_option_is_a_usage_error; library_round_trip_and_errors |
| `secrets.rs` | no_command_ever_prints_the_secret_or_the_token: a sweep of at least 60 runs over every command, success and failure, human and JSON. It covers tampered setups, lost-response resume, bad token, 5xx, every authenticated command, bad manifests, refused backup, forced errors, unreachable node, bad URL, key generation and overwrite, and a 0644 key file. debug_output_of_library_types_holds_no_secret |
| `setup.rs` | setup_claims_the_node_with_exact_requests; setup_refuses_bad_claim_bodies_and_sends_no_claim (other claimant, other node, expired, config hash, claim URL, nonce mismatch); setup_without_confirmation_claims_nothing; setup_refuses_a_configured_node; setup_with_an_invalid_initial_config_stops_after_preview; setup_with_a_bad_token_file_touches_nothing; a_lost_response_is_recovered_by_resending_the_identical_request; a_definitive_refusal_discards_the_resume_file; a_server_error_keeps_the_resume_file; an_explicit_resume_file_is_used_and_a_wide_one_refused; a_resume_file_for_another_url_is_refused; the_claim_body_hash_matches_the_previewed_text |
| `sign_audit_backup.rs` | sign_challenge_prints_a_header_that_verifies_offline; sign_challenge_json_and_trailing_newline_warning; sign_challenge_refuses_another_claimant_or_an_expired_body; audit_checkpoint_is_a_signed_get; audit_checkpoint_with_another_key_is_unauthorized; backup_verifies_the_manifest_and_prints_directory_and_checkpoint; backup_refuses_a_manifest_from_another_key_or_with_a_bad_signature; backup_refused_by_the_node_exits_19; backup_rejects_a_bad_operation_id_before_sending |
| `status_and_errors.rs` | status_exit_codes_follow_readiness; status_json_is_the_readyz_body; status_unreachable_is_exit_2; status_with_an_inconsistent_readyz_is_a_protocol_error; every_server_error_code_maps_to_its_exit_code (all 11 codes plus an unknown one, human and JSON); invalid_errors_show_their_details; error_bodies_without_the_envelope_are_protocol_errors; control_characters_from_the_node_are_escaped; oversized_response_bodies_are_refused; usage_errors_exit_64_and_help_exits_0 |
| `url.rs` | non_loopback_urls_are_refused_before_any_connection (15 forms); the_url_option_overrides_the_environment_and_is_validated; a_path_on_the_url_is_refused_for_api_commands; proxy_environment_variables_are_ignored; canonical_form_always_has_a_port; parse_errors_name_the_reason |

Doctests (9) cover the crate example (`no_run`), `LoopbackUrl`, `generate_key_file`, `BootstrapToken`, `parse_changes`, `Session`, `CliError::exit_code`, `exit::for_server_code` and the README library example.

## Left unproven

- **Interoperation with the real `stratumd`.** All of this runs against the fake node. Four points depend on the controller matching it:
  - Claim text identical to preview text (decision 3).
  - Preview accepting a signed request before binding, if a key file is configured.
  - `Host`-based URL rebuilding with an explicit `:port`.
  - Whether a resend after more than 60 s works. That requires the server to look up the event ID before checking freshness and the token. The resume path assumes a stored-result replay, as E1.8 says, but I cannot prove the server's ordering.
- **The interactive prompt.** Every test runs with stdin not a terminal, which exercises the refusal path (exit 6). The yes/no read on a real TTY was not exercised.
- **Memory hygiene.** Key and token bytes sit in `Zeroizing` buffers, but copies made inside `serde_json`, ureq's header map and the parent `String`s are outside that. Memory dumps and swap are out of scope, per the trust boundary.
- **crates.io.** Not published. `cargo install stratum-node-cli` and E1.18's registry lock-file check need the three crates to be published first, which is an owner action.
- **Public API review (E1.17).** Done by inspection of the module table above and of the re-exports in `lib.rs`. No `cargo public-api` tool was run.
- **Concurrent setup runs.** Two `stratum setup` processes against the same resume path race on exclusive creation. The loser fails with "already exists" and sends nothing, but there is no test for it.
