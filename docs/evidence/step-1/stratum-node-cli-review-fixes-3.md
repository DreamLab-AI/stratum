# stratum-node-cli: round-3 review fixes

Scope: findings B1–B8, X2 and D1 of [`docs/reviews/step-1-code-review-round-3.md`](../../reviews/step-1-code-review-round-3.md), for `crates/stratum-node-cli` (binary `stratum`, to be published as 0.1.0-alpha.1). Nothing was committed, pushed or published, and no worktree was created.

**Files edited:** only under `crates/stratum-node-cli/`. Root `Cargo.toml` is unchanged. `Cargo.lock` gains one line: `rustix` in the dependency list of `stratum-node-cli`. `rustix` was already in `[workspace.dependencies]` (`1.1`, `std`/`fs`/`process`) and in the lock file through the store and controller, so no new crate enters the lock. `base64`, already a workspace dependency, moved from the CLI's dev-dependencies to its normal ones. Nothing under another crate was touched. The working tree also holds uncommitted edits to `stratum-node-config`, `stratum-node-core` and `stratum-controller` made by the other engineers; every gate below ran against that tree as it stood.

## Summary

| ID | Verdict | Fix | Regression test (in `tests/round3.rs` unless stated) | Failed before the fix? |
|---|---|---|---|---|
| B8 | fixed | `setup` calls `parse_changes` directly; no `--set` sends `"changes":[]` and claims the seed configuration. Server checked first: it accepts an empty list | `b8_setup_without_set_claims_with_the_seed_configuration` | **yes**: exit 64, "give at least one --set" |
| B7 | fixed | Any IPv4 address in `127.0.0.0/8`, in canonical dotted-decimal form only | `b7_any_127_8_literal_is_accepted`, `b7_non_canonical_and_non_loopback_ipv4_forms_are_still_refused` | **yes** for the first (exit 64 on `127.0.0.2`); the second passed before, by design |
| B4 | fixed | `localhost` is dialled as `127.0.0.1` with no name lookup; `Host` and the signed URL keep `localhost` | unit tests `client::tests::*` (3); integration test `b4_localhost_is_dialled_on_127_0_0_1_and_keeps_its_host_header` | **no**: on a normal host `localhost` already resolves to loopback, so no honest test can fail before the fix. The unit tests pin the mapping |
| B1 | fixed | `sign-challenge` **requires** `--expect-node <did>` and checks the body against it; the URL path must be `/api/v1/bootstrap/claim` | `b1_sign_challenge_needs_an_expected_node`, `b1_sign_challenge_refuses_a_claim_for_another_node`, `b1_sign_challenge_signs_only_for_the_claim_route` | **yes** (all three) |
| X2 / B2 | fixed (X2 to the extent Step 1 allows, see below) | `setup --expect-node` (fresh and resume paths) and `backup --expect-node`. Setup works out the initial configuration itself from the `stratum-node-config` seed, requires the node's preview to match it byte for byte, hashes and displays its own text; `--show-text` prints that text | `x2_setup_with_another_expected_node_sends_no_token`, `x2_setup_with_the_right_expected_node_claims`, `x2_resume_with_another_expected_node_resends_nothing`, `x2_backup_with_another_expected_node_sends_nothing`, `b2_setup_refuses_a_preview_whose_text_differs_from_the_local_derivation`, `b2_show_text_prints_exactly_the_hashed_text` | **yes** (all six) |
| B3 | fixed | Process-wide redaction: the token is registered when read, and every string `Output` writes (stdout, stderr, JSON, error reports, prompts) has it replaced by `<redacted>`. The claim result is built from its checked fields, not the raw response | `b3_a_token_reflected_in_an_error_is_redacted`, `b3_a_token_reflected_in_a_success_response_is_not_echoed`, `b3_a_token_quoted_by_a_decoding_error_is_redacted`, `b3_a_token_reflected_to_a_resent_claim_is_redacted`; unit tests `redact::tests::*` (2) | **yes** for the first three (all printed the token). The resend test was added after the fix and was not run against the old source |
| B5 | fixed | Manifest content checked against controller decision 12: `format`, `format_version`, `node_did`, `audit_checkpoint` equal to the printed checkpoint, the three file names in order | `b5_backup_checks_the_signed_manifest_content` (four defects), `b5_backup_prints_the_manifest_facts` | **yes** (both) |
| B6 | fixed | Single open with `O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC` via `rustix::fs::open`; type, mode and owner (not under root) checked on the descriptor; the check made before opening is gone | `b6_a_fifo_is_refused_without_blocking` (with a 5 s watchdog) | **no**: the old code's check before opening caught a FIFO that was already there; the race itself cannot be driven deterministically from a test |
| D1 | fixed | `include = ["src/**", "Cargo.toml", "README.md", "LICENSE"]` | `cargo package --list` (below) | the old list had 29 entries with 8 under `tests/`; the new one has 22 and none |

"Failed before" means I ran it against the unfixed source. The output of that run is in the session scratchpad (`round3-before.txt`, `round3-before-b3.txt`). The first B3 run was masked by B8, because those tests used no `--set`. I gave them a `--set` and reran them against the old source, and all three then failed because the token appeared in the output.

## Per finding

### B8: `setup` with no `--set`

- **Server side (read-only check):** `api/bootstrap.rs::challenge` deserialises `changes: Vec<WireChange>` with no minimum. `stratum_node_config::preview(base, &[])` returns the base text unchanged (`list.is_empty()` → `base_text.to_owned()`), and the challenge is issued over that text. The store's `create_challenge` has no emptiness check. **The server accepts an empty change list.**
- **Fix:** `fresh_setup` calls `parse_changes` itself. `changes_from`, which still requires at least one `--set`, is kept for `config preview` and `config apply`, where an empty change has no purpose. The request always carries `"changes":[]` (the controller's `ChallengeRequest` has no serde default, so leaving the field out would get a 400).
- **Real-node check:** against a real `stratumd serve` on `127.0.0.2`, `stratum setup --token-file … --yes --expect-node <did> --show-text` with no `--set` exited 0, printed `revision: 1`, and the token file was consumed.

### B7: `127.0.0.0/8`

`LoopbackUrl` now stores the host as a `String`, and `host()` still returns `&str`. A host is accepted if it is `[::1]`, `localhost`, or text that parses as an `Ipv4Addr` which `is_loopback()` and whose own rendering equals the input. That accepts exactly what the controller's `is_loopback_authority` accepts, minus forms the CLI could not reproduce faithfully. `127.1`, `127.0.0.01`, `0177.0.0.1` and `127.0.0.1.` are refused (exit 64) rather than rewritten, because `Host` and the signed `u` carry the text exactly as given. `ParseUrlError::NotLoopback`'s message, `--url` help, crate docs and README updated.

Two existing tests changed on purpose: `url.rs::non_loopback_urls_are_refused_before_any_connection` listed `127.0.0.2` as refused (now `128.0.0.1` and `127.1`), and `parse_errors_name_the_reason` used `127.0.0.3` as its not-loopback example (now `128.0.0.3`).

### B4: `localhost` and the resolver

Choice: **connect `localhost` to the loopback literal directly**. ureq 3.5's only hook for a custom resolver is `ureq::unversioned::resolver::Resolver` with `Agent::with_parts`. That module is explicitly outside ureq's semver promise, and the crate depends on `ureq = "3.5"`, so a later 3.x could break `cargo install`. The stable route is simpler:

- `LoopbackUrl::connect_host()` (new, public, documented with a doctest) returns the host, except that `localhost` becomes `127.0.0.1`.
- `Client` hands ureq `http://<connect host>:<port><path>`. ureq's default resolver turns an IP literal into its address through `ToSocketAddrs` without a lookup.
- `Host: localhost:<port>` and the signed URL `http://localhost:<port>/…` are unchanged, so the node's rebuilt URL still equals the signed `u`.
- `post_raw`, which takes the claim URL from a resume file, maps it the same way and refuses a URL that is not on this origin. A remainder after the origin must start with `/`, so `http://localhost:7460` cannot be read as a prefix of `http://localhost:74601/…`.
- Consequence: a node that listens only on `[::1]` must be addressed as `[::1]`, not `localhost`. This is documented in `--url` help and the README.
- The integration test asserts that exactly one `Host` header arrives (the controller refuses a duplicated one). Against a real `stratumd serve --listen 127.0.0.1:47462`, with `STRATUM_URL=http://localhost:47462`: `status` exit 3, `setup --expect-node <did>` exit 0, `audit checkpoint` exit 0 (signed GET), and `config apply --set node.name=lh --yes` exit 0 (signed POST). The real node accepts `Host: localhost:<port>` against the signed `localhost` URL.

### B1: offline `sign-challenge`

Choice: **require `--expect-node <did>`** rather than documenting that offline signing trusts the file. Reasons:

- The finding is about a substituted claim file. Only an input that does not come from the file can catch that.
- The operator has the DID: `stratumd` logs it when it starts listening (`server.rs:257`: `stratumd listening addr=… node=did:nostr:…`), and `stratum status` prints it.
- The crate is unpublished and nothing else calls the command; the controller's acceptance test does not use it.

The self-comparison is gone: `body.check(now, expect_node, &key.public())`. The URL is restricted as the reviewer asked: a bare origin gets `/api/v1/bootstrap/claim` appended, and a URL with any other path is a usage error (exit 64). The reviewer also asked for expected base revision and config hash inputs. These are **not added**, and the help and README say so plainly: offline signing cannot check the configuration hash or base revision; it signs them as the node issued them, and `stratum setup` is the command that checks them. Adding `--expect-config-sha256` would make the operator compute a hash of text they do not have offline, which buys little.

`Session::sign_challenge` gained a parameter: `sign_challenge(&self, claim_body_file: &Path, expect_node: &DidNostr)`.

### X2: pinning the node

- `SetupOptions` gains `expect_node: Option<DidNostr>` and `show_text: bool`. `main` exposes `--expect-node <did>` and `--show-text`.
- **Fresh setup:** the pin is checked immediately after `GET /readyz`, before the preview, challenge or claim. The test asserts that the only request sent is `GET /readyz` and that no request carries `Stratum-Bootstrap-Token`.
- **Resume path:** it never called `/readyz` and sent the token straight from the file. With `--expect-node`, the saved claim body must name the pinned node, and `/readyz` must report it, before the saved request is resent. Without the pin the resume path behaves as before.
- **`backup --expect-node`** (new, optional) refuses before any signed request when `/readyz` reports another DID. `Session::backup` gained the parameter: `backup(&self, operation_id: Option<&str>, expect_node: Option<&DidNostr>)`.
- **Limit, stated in the README and help:** `/readyz` is unsigned. The pin stops a wrong URL, or a responder that does not know the node's DID. It does not stop an impostor that has learned the DID (it is printed at start and served on `/readyz`). Step 1 has no TLS and no node-signed `/readyz`. Without `--expect-node`, setup trusts whatever answers on the loopback port; the README says this in bold.
- **Real-node check:** against `stratumd` on `127.0.0.2`, a wrong pin gave `error: refused: the node at this url reports did:nostr:579c…, not the expected did:nostr:abab…`, exit 7, and the token file stayed in place.

### B2: what the config hash covers

Fixed outright, not only documented. Revision 0's text is `stratum_node_config::schema().seed_text()`: the controller's `configs::revision_text` returns exactly that for revision 0, and both crates pin the same `=0.1.0-alpha.1`. `setup` therefore:

1. requires an unconfigured node to report `head_revision == 0` (anything else is refused, exit 7);
2. computes `stratum_node_config::preview(&seed_text, &changes)` locally;
3. asks the node for its preview of the same changes, and refuses (exit 7, nothing signed) unless the node's `text` **and** `diff` equal the local ones byte for byte;
4. displays the **local** diff and change list. They come from the same `Preview`, serialised and read back through the same `PreviewResponse` type, so the display code is shared;
5. checks `config_sha256 == SHA-256(local text)`.

The hash therefore covers exactly the text the client derived and showed. `--show-text` prints that whole text with its SHA-256 (human mode; under `--json` it is already in `preview.text`).

### B3: token redaction

- `src/redact.rs` (new, private) holds a process-wide `Mutex<Vec<Zeroizing<String>>>` of needles. Each needle is matched ASCII-case-insensitively.
- `BootstrapToken::parse`, the only constructor, registers the token on construction. Both `read_file` and the resume file (`resume.rs:83`) build the token through it, and `b3_a_token_reflected_to_a_resent_claim_is_redacted` covers the resend: the token file is deleted, the token comes only from the resume file, and the node reflects it. The forms registered are: the hex text in any case, and the standard and URL-safe base64, with and without padding, of both the hex text and the 32 decoded bytes. That is a superset of what the E1.12 sweep searches for (the token in lower and upper case).
- `Output::line`, `value_line`, `json`, `note`, `confirm` and the public `Output::error` all redact the final string before writing. JSON stays valid because every needle is made of hex or base64 characters inside a JSON string.
- The claim result under `--json` is now built from the checked `ClaimResponse` fields only, so an extra member such as `"echo": "<token>"` is dropped rather than redacted.
- **The secret key is not registered.** It is never sent to the node, so the node cannot reflect it, and the existing tests already prove it is never formatted. That is stated in the module docs and the README.
- **Mutation check:** removing the redaction from `Output::error` made `b3_a_token_reflected_in_an_error_is_redacted` and `b3_a_token_quoted_by_a_decoding_error_is_redacted` fail. Removing it from `write_line` made **no** test fail. In the setup flow every piece of node-supplied text that can carry the token reaches the terminal through `Output::error`, or through the checked claim fields. `write_line`'s redaction is defence in depth, not exercised by an integration test. Both mutations were reverted.

### B5: backup manifest content

New private wire type `BackupManifest` (`deny_unknown_fields`, as in the controller's `Manifest`). After the existing signature, author and kind checks, `check_manifest_content` requires:

- `format == "stratum-backup"`; any other content gives "the signed event is not a stratum backup manifest";
- `format_version == 1`; any other version is refused with that version named;
- `node_did` equal to the `/readyz` DID, which is also the event author;
- `audit_checkpoint` equal to the response's `checkpoint`;
- `files` named exactly `stratum.db`, `stratum.toml`, `node-key.age`, in that order.

**Server check before adding the equality:** the response's `checkpoint` is `created.checkpoint` (`api/admin.rs:209`). That is `facts.checkpoint`, read from the snapshot (`backup.rs:167`), the same value written into the manifest's `audit_checkpoint` (`backup.rs:237`). The equality therefore holds for every real backup. The controller's acceptance test `cli::stratum_client_drives_setup_apply_and_backup` passed with the check in place.

Human output adds `config revision: <n>` from the signed manifest; JSON output adds `config_revision` and `created_at`. The fake node's manifest now follows decision 12. Before, its content was `{"files":{}}`.

### B6: private-file reads

- `libc` is in the dependency tree (through `getrandom`), and its `O_NOFOLLOW`/`O_NONBLOCK` constants could have gone through `OpenOptionsExt::custom_flags`. But the owner check needs the effective uid, and `libc::geteuid` is an `unsafe fn`, which the workspace's `unsafe_code = "deny"` forbids. Using `libc` would also have meant adding it to root `[workspace.dependencies]`.
- I used **`rustix`** (already a workspace dependency, no root change): `rustix::fs::open(path, RDONLY | NOFOLLOW | NONBLOCK | CLOEXEC, Mode::empty())`, then `File::from(OwnedFd)`, `fstat` through `File::metadata`, and `rustix::process::geteuid()`. All of it is safe code.
- `ELOOP` maps to `PrivateFileError::Symlink`, so the symbolic-link tests and messages are unchanged.
- A non-regular file (FIFO, directory, device) is refused after a non-blocking open. A FIFO open with `O_NONBLOCK` for reading returns at once.
- Under `ModePolicy::OwnerOnly` (key file, resume file) the mode must be `0600` or narrower, and the owner must be the effective user (new variant `PrivateFileError::WrongOwner { uid }`). **The owner is not compared when the effective uid is 0.** The README's own walk-through runs `sudo -E stratum setup` with a key file the operator created unprivileged. Without the exemption that documented command would fail with exit 1, which is the same class of failure as B8. Root can read the file anyway, and the trust boundary excludes root (ADR D12). A resume file written under `sudo` belongs to root, so a non-root rerun refuses it; the README says to rerun with `sudo`. **Not tested as root here.** The dead `is_symlink()` check after `fstat` (fstat never reports a symlink; `ELOOP` already maps to `Symlink`) was removed. The token file is still read under `ModePolicy::Any`, because it belongs to the node, possibly as another user. The same goes for the claim body file.
- The public variant `PrivateFileError::Replaced` was removed: with one open there is nothing left to be replaced, and dead code is not kept. The enum is `#[non_exhaustive]` and the crate unpublished.
- The owner check and its root exemption have no test: one needs a file owned by another user, the other a root run, and this unprivileged test environment has neither.

### D1: package contents

`cargo package --list -p stratum-node-cli --allow-dirty` now lists 22 entries: `.cargo_vcs_info.json`, `Cargo.lock`, `Cargo.toml`, `Cargo.toml.orig`, `LICENSE`, `README.md`, and the 16 files under `src/` (now including `redact.rs`). Nothing under `tests/`. The README stays in because `lib.rs` compiles its examples with `include_str!("../README.md")`. I did not re-run the `cargo package` verify build: the CLI's verify still needs the sibling crates on crates.io or packaged alongside, and the sibling crates are being edited by the other engineers right now.

## Behaviour and flag changes that the server side or the root README must know about

1. **New interop rule (setup):** an unconfigured node must report `head_revision: 0`, and its preview `text` and `diff` for revision 0 must equal `stratum_node_config::preview(&schema().seed_text(), changes)` from the CLI's own copy of `stratum-node-config`. Version skew between the CLI's and `stratumd`'s `stratum-node-config` (for example a change to the seed, the patcher or the diff format) makes every `stratum setup` stop with exit 7, and nothing is signed. The two must be released in step. This tightens the existing "`config_sha256` is the SHA-256 of exactly the preview `text`" rule; it does not replace it. **Note for the config engineer:** the uncommitted CRLF fix in `edit.rs` (C-C1) is safe as long as CLI and controller ship the same version; the seed text is LF-only.
2. **`sign-challenge` now requires `--expect-node <did>`** (exit 64 without it) and refuses any `--url` path other than `/api/v1/bootstrap/claim`. The contract row added for round 3 says `sign-challenge` "takes" `--expect-node`; here it is mandatory, not optional.
3. **`setup` gains `--expect-node <did>` and `--show-text`; `backup` gains `--expect-node <did>`.** Both `--expect-node` options are optional.
4. **`--set` is optional for `setup`** (as the README and help already said). Without it, the challenge carries `"changes":[]`.
5. **`--url` accepts any canonical `127.0.0.0/8` IPv4 literal.** `localhost` is dialled as `127.0.0.1` (never `[::1]`) with `Host: localhost:<port>`.
6. **The backup response's `checkpoint` must equal the signed manifest's `audit_checkpoint`,** and the manifest content must follow controller decision 12 exactly (`deny_unknown_fields`, `format_version` 1). A new manifest field or version would make `stratum backup` refuse the response with exit 7.
7. **Root:** key and resume files must belong to the user running `stratum`, except under root (`sudo -E stratum setup` keeps working with the operator's key file).
8. **Output:** the token is printed as `<redacted>` wherever a node echoes it. The JSON `result` of `setup` holds exactly `administrator`, `node_did`, `revision` and `public_config_hash`, with no extra members. `backup` prints and emits `config revision` / `config_revision` and `created_at`.
9. **Library API changes** (crate unpublished, alpha): `Session::sign_challenge` and `Session::backup` gained parameters; `SetupOptions` gained two public fields; `LoopbackUrl::connect_host` added; `PrivateFileError::Replaced` removed and `PrivateFileError::WrongOwner` added; the `ParseUrlError::NotLoopback` message changed.
10. **Root README:** the claims "setup trusts whatever answers on the loopback port without `--expect-node`" and "`stratumd` prints its node DID at start" are in the crate README. If the root README describes the bootstrap or `sign-challenge`, it needs the `--expect-node` argument.

## Gates (run from the workspace root; output read)

| Gate | Result |
|---|---|
| `cargo fmt -p stratum-node-cli -- --check` | exit 0 |
| `cargo clippy -p stratum-node-cli --all-targets -- -D warnings` | clean (`Finished`, no warnings) |
| `cargo test -p stratum-node-cli` | 100 passed, 0 failed: 5 unit tests (3 client, 2 redact); integration tests config 14, key_files 12, round3 20, secrets 2, setup 12, sign_audit_backup 9, status_and_errors 10, url 6 (85); 10 doctests |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-node-cli --no-deps` | clean |
| `cargo test -p stratum-controller --test acceptance cli::` | `cli::stratum_client_drives_setup_apply_and_backup ... ok`, 1 passed. This is the real `stratumd`: the B2 local derivation matched its preview, and the B5 manifest checks accepted its backup |
| `cargo package --list -p stratum-node-cli --allow-dirty` | 22 entries, none under `tests/` |
| Manual run against a real `stratumd serve --listen 127.0.0.1:47462` via `--url http://localhost:47462` | `status` 3, `setup` 0, `audit checkpoint` 0, `config apply` 0 (see B4) |
| Manual run against a real `stratumd serve --listen 127.0.0.2:47461` (scratchpad state directory, process stopped afterwards) | `status` exit 3 on `127.0.0.2`; `setup --expect-node <wrong>` exit 7, token file kept; `setup` with no `--set`, the right `--expect-node` and `--show-text`: exit 0, `revision: 1`, token file consumed; `--url http://localhost:47461 status` exit 2 (dialled `127.0.0.1`, where nothing listened) |

## Not done, and why

- **B1:** no `--expect-config-sha256` or `--expect-base-revision` for offline signing. The limit is documented instead (see B1).
- **X2:** the pin cannot authenticate the node; Step 1 has no TLS and no signed `/readyz`. The residual risk is documented.
- **B6:** no test for the owner check or the root exemption, and no deterministic test of the race (see B6).
- **B3:** no integration test exercises `write_line`'s redaction (see the mutation result above).
