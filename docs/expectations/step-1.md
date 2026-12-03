# Step 1 expectations: unconfigured boot, setup, identity, minimal recovery

Source requirements: R01, R15 (bootstrap part) and R10 (minimal part) in [PRD](../design/PRD.md); decisions D08, D12 and D14 in [ADR](../design/ADR.md). This file is the contract the Step 1 crates are built and accepted against. An expectation is met only when its named check has been run and its output read.

Revision 2 (3 December 2026) incorporates a cross-vendor design review; the original findings and their dispositions are in [step-1-design-review.md](step-1-design-review.md).

## Status of this contract

This is a working draft that the build is distilling. Where two statements here disagree, or the code shows a statement cannot hold, the build lead resolves it by the trust boundary below and the simpler mechanism, changes the text, and logs it under [Contract changes](#contract-changes). Only choices that are irreversible or belong to the owner (licence, publication, anything on a host) go back to the owner.

## Trust boundary

Step 1 defends against other local processes on the host, malicious web pages in the operator's browser, replayed or forged requests, crashes at any write boundary, and tampering with a backup in transit or at rest. It does not defend against root on the host (ADR D12). Memory dumps and swap are outside what the secret-handling checks can prove.

## Scope

| Crate | Published | Step 1 content |
|---|---|---|
| `stratum-node-core` | yes | `DidNostr`, typed identifiers, the signed-request profile verifier (NIP-98) and bootstrap claim types. No I/O, no clock: time, expected method, trusted URL, body bytes and policy are all parameters. |
| `stratum-node-config` | yes | Versioned `stratum.toml` schema with a documented default for every field, comment-preserving patcher, semantic validator, apply classes, change preview, public-config hash. No network, no filesystem, no secret resolution. |
| `stratum-node-cli` | yes | The `stratum` binary, a client of the loopback API that holds the operator's key: `status`, `setup`, `sign-challenge`, `config`, `audit checkpoint`, `backup`. It depends only on the two published libraries, so it can be installed from crates.io on any machine. |
| `stratum-store` | no | SQLite: config revisions (authoritative), administrator binding, challenges, one request table (replay by event ID, operations by operation ID), hash-chained audit; `VACUUM INTO` snapshot. |
| `stratum-signer` | no | Node key generation, custody and purpose-specific signing as an in-process library behind a narrow interface. It moves behind a socket in Step 3; arriving now is a deliberate change from the original build order. |
| `stratum-controller` | no | The `stratumd` binary. `serve`: loopback HTTP API and setup page, readiness, bootstrap claim, config apply, backup. Offline commands that touch the state volume directly and so need the store and the node key: `restore`, `verify-restore`, `audit verify`. |

Out of scope for Step 1: pods, the gate, tenants, invitations, workers, federation, the public origin, capability tokens, administrator rotation. There is **no rebind path** in Step 1: a lost administrator key means restore or reinstall, and nothing may later reuse the bootstrap route as a recovery route.

## Fixed design choices

- **SQLite is authoritative.** Config revisions live in the store as exact TOML text. `stratum.toml` on disk is a projection written after commit (temporary file, fsync, rename) and reconciled from the store at boot. A missing, corrupt or hand-edited file never changes state and never reopens bootstrap.
- **Bootstrap needs entitlement as well as a key.** At first boot the controller writes a high-entropy single-use bootstrap token to a `0600` file in the state volume and never serves it over HTTP. Whoever can read that file is the owner.
- **One immutable claim body.** The server returns the exact bytes to sign. They bind the nonce, node DID, claimant DID, expiry, base revision and the SHA-256 of the initial config text. The client returns them verbatim. No unsigned field affects what is committed.
- **Signed-request profile** (stricter than NIP-98 requires): kind 27235; exactly one `u` and one `method` tag and at most one `payload` tag (duplicates rejected); `payload` mandatory for every request with a body and refused on a request without one; event ID and BIP-340 signature verified; `created_at` within ±60 s of server time; every mutating body carries `node` (this node's DID) and `operation_id` (the claim body carries its single-use challenge nonce in that role), so a request cannot be replayed against another installation. Event IDs are recorded durably: a repeat of the same event returns the stored result of that operation and executes nothing.
- **Loopback request policy.** `Host` must be a loopback literal (any address in `127.0.0.0/8`, `[::1]` or `localhost`) with any port, which defeats DNS rebinding and tolerates SSH forwarding to a different local port. The signed `u` must equal `http://<that Host><path>` exactly; `Forwarded` headers are ignored. A present `Origin` must match the same authority. No CORS. JSON content type required. Responses carry `Content-Security-Policy: default-src 'self'; frame-ancestors 'none'` and `X-Content-Type-Options: nosniff`. Bodies are capped at 256 KiB and outstanding challenges at 16.
- **Audit records** are stored as exact bytes. `hash = SHA-256("stratum.audit.v1" ‖ prev_hash ‖ record_bytes)`, with a sequence number, the node DID and a genesis record. The mutation and its audit record commit in one transaction; if the audit insert fails the mutation fails. The chain detects edits, removal and reordering. Against someone who can rewrite the whole database it only protects the prefix up to a checkpoint held elsewhere: the signed backup manifest and the value printed by `stratum audit checkpoint`, which the operator keeps.
- **Backups are authenticated.** The manifest is signed by the node key as a NIP-78 application-data event. `verify-restore` requires the expected node DID as an argument from the operator; a DID read only from the backup proves nothing. Because config and bindings live in the store, one `VACUUM INTO` is the whole snapshot boundary. The backup is a flat directory of fixed file names built in a staging directory and renamed into place.
- **Versioned formats.** The crate API, HTTP API (`/api/v1`), `stratum.toml` schema, database schema, audit encoding, public-config hash and backup format each carry their own version constant. Unknown config fields are rejected. A newer on-disk version than the binary supports refuses to start.

## Expectations

| ID | Expectation | Check |
|---|---|---|
| E1.1 | A fresh volume boots into `unconfigured` and serves on loopback only. A non-loopback bind address is refused at start-up unless `--bind-private-network` is given with `--listen` (for a container whose port is published on the host's loopback address only). Requests with a non-loopback `Host`, a foreign `Origin` or a non-JSON body are refused. | Integration tests for the bind refusal and each header case. |
| E1.2 | Every config field has a type, default, description and apply class (`live`, `restart`, `redeploy`); the schema endpoint, setup page and CLI read the same table. | Unit test walks the schema. |
| E1.3 | Preview returns a unified text diff of the TOML, a structured change list in schema order with secret references redacted (the text diff is faithful and shows the reference, which names a secret and is not one), each change's apply class, the strictest class overall, and every validation error. It writes no domain state and performs no filesystem, network or secret-resolution work. | Test: revision, file bytes and audit length are identical before and after; preview compiles without filesystem or network dependencies. |
| E1.4 | Apply is guarded by `base_revision`: stale gives 409, invalid gives 422, and in both the head revision is unchanged. Two applies racing on the same base produce exactly one new revision. | Tests for each, including the race. |
| E1.5 | A crash between store commit and file projection is repaired at next boot from the store. A corrupt or hand-edited file is overwritten from the store and noted in the audit log. Bootstrap stays closed whenever an administrator binding exists. | Tests that write the file wrongly or remove it, then boot. |
| E1.6 | Applying an edit preserves comments and key order. | Round-trip test with a commented seed. |
| E1.7 | Binding needs the bootstrap token and a valid signature over the claim body. Each of these fails and binds nothing: wrong or missing token, second claim, replayed event, expired challenge, wrong URL, wrong method, bad signature, altered body, body naming another node. Two concurrent valid claimants yield exactly one administrator. An invalid initial config does not consume the challenge. | One test per case; BIP-340 published vectors in `stratum-node-core`. |
| E1.8 | The claim, the first config revision, token consumption and the audit record commit together. Activating revision 1 is a separate step straight after the commit; if it fails the node reports `degraded` and the next start repairs it. A client whose response was lost can repeat the same signed request and receives the stored result. | Test repeats the identical request and compares responses and audit length. |
| E1.9 | After binding, every route except `/healthz`, `/readyz`, `/setup` and the schema needs a valid signed request from the bound administrator. | Table-driven test over every route, before and after binding, with no header, a second key and the administrator. |
| E1.10 | A mutating request replayed against a second installation with the same administrator and URL is refused. A request outside the ±60 s window is refused. | Two-instance test; clock-boundary tests with injected time. |
| E1.11 | The node key is created exclusively with mode `0600` and survives restart. If the store records a node DID and the keystore is missing or holds a different key, the controller refuses to start and generates nothing. Two controllers started together on one fresh volume produce one key. | Restart, mismatch and concurrent-start tests. |
| E1.12 | Secret bytes never appear in API responses, error bodies, `Debug` output, CLI output or captured `tracing` output, including on error paths. | Test drives every route and CLI command including failures and searches all captured output for the secret bytes in hex, bech32 and base64. |
| E1.13 | `/readyz` returns 200 with `ready`, 200 with `unconfigured`, and 503 with `degraded`, plus version, image digests (or `null` when the environment supplies none), head and active config revisions, public-config hash and node DID. The public hash is SHA-256 over the version line `stratum.public-config.v1` followed by the canonical TOML of the effective config with defaults filled and secret-reference fields removed; the canonical form is defined in `stratum-node-config`. | Field tests; a secret-reference change leaves the hash unchanged; a default-only change in a new schema version changes it. |
| E1.14 | Editing, removing or reordering an audit record is detected, and truncation is detected against a checkpoint. | Tamper tests on a copied database. |
| E1.15 | `stratum backup` produces the snapshot, the exported config, the `age`-encrypted keystore and a signed manifest of SHA-256 hashes with the audit tail hash taken from the snapshot itself. With no recipient configured it creates no backup artefacts and records the refusal once, as the stored result of that operation, so a repeated request returns the same refusal and adds nothing. An interrupted run leaves no partial backup directory. | Both paths; a kill during staging; a search of the archive for plaintext key bytes. |
| E1.16 | `stratumd restore` validates in staging, rejects unknown file names, symlinks, a hash mismatch or a bad manifest signature, and leaves the destination untouched on failure. One exception: if the final directory sync fails after the destination has been replaced, it exits with status 3 and says "installed, durability not confirmed". It expires every outstanding challenge and keeps the replay table. `verify-restore --expect-node-did` passes only if the restored key signs a fresh domain-separated challenge for that DID and the restored audit chain extends the manifest's checkpoint (the restore itself appends records, so equality would fail every valid restore). | End-to-end test; one failing test per rejection; a wrong expected DID fails. |
| E1.17 | The three published crates declare `rust-version`, build docs with no warnings, document every public item, keep invariant-carrying fields private with validated constructors and matching `Deserialize`, mark public enums and error types `#[non_exhaustive]`, and expose no dependency-specific crypto, TOML or HTTP type in a public signature. Sibling dependencies use exact `=` pre-release versions. | `cargo doc` with `RUSTDOCFLAGS=-D warnings`, `cargo test --doc`, `cargo package` build of each crate outside the workspace, and a review of `cargo public-api`-style output. |
| E1.18 | The HP image builds `stratum-node-core`, `stratum-node-config` and `stratum-node-cli` from crates.io with a committed lock file; only the unpublished internal crates come from the repository. Setup is driven only through the setup page or `stratum`. | The deployment lock file names `registry+https://github.com/rust-lang/crates.io-index` with checksums for the two libraries, and `deploy/stratum-node-cli.sha256` holds the checksum of the client's archive, which is installed with the lock file it ships; the acceptance transcript contains no hand-edited `stratum.toml`. |

## HTTP contract (loopback, Step 1)

All bodies are JSON. Errors use `{"error": {"code": "...", "message": "..."}}`; messages never echo request content as HTML.

| Method and path | Auth | Purpose |
|---|---|---|
| `GET /healthz` | none | Liveness. |
| `GET /readyz` | none | E1.13. |
| `GET /setup` | none | Setup page rendered from the schema. |
| `GET /setup/setup.js`, `GET /setup/setup.css` | none | The setup page's script and style, served same-origin so the fixed content security policy needs no nonce and the page carries no inline script or style. |
| `GET /api/v1/config/schema` | none | Field table. |
| `POST /api/v1/config/preview` | none before binding; administrator after | `{base_revision, changes: [{path, value}]}` → E1.3. Pure. |
| `POST /api/v1/bootstrap/challenge` | none; 409 once bound | `{did, base_revision, changes}` → `{challenge_id, claim_body, url, method, expires_at}`. Validates the initial config first. |
| `POST /api/v1/bootstrap/claim` | signed request by the claimed DID, plus the bootstrap token in the `Stratum-Bootstrap-Token` header | Body is `claim_body` verbatim. Binds the administrator and commits the first revision. |
| `GET /api/v1/config` | administrator | Public effective config, head and active revision, public hash. |
| `POST /api/v1/config/apply` | administrator | `{node, operation_id, base_revision, changes}` → new revision, or 409 / 422. |
| `GET /api/v1/audit/checkpoint` | administrator | Sequence number and tail hash. |
| `POST /api/v1/backup` | administrator | `{node, operation_id}` → signed manifest. |

## Rules for every crate

- Edition 2021, `unsafe_code = "deny"`, the workspace lint table, `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, warning-free docs.
- Cryptography comes from maintained crates only and is checked against published vectors. No bespoke token, envelope or key-wrapping format.
- Secrets have hand-written redacting `Debug`, are zeroised on drop, and do not implement `Clone` or `Serialize`.
- Library errors are typed (`thiserror`), `Send + Sync + 'static`, lowercase messages. Applications use `anyhow`.
- Every dependency is declared once in `[workspace.dependencies]`.

## Contract changes

| Change | Why |
|---|---|
| `payload` tag: "exactly one" became "at most one, mandatory with a body, refused without" | A request with no body has nothing to hash. |
| Public-config hash covers a version line as well as the canonical TOML | A later format change must not collide with an old hash. |
| Preview's text diff shows secret references; the structured change list redacts them | A reference names a secret and is not one; a diff that hides lines is not a diff. |
| `backup.age_recipients` accepts post-quantum recipients only | ADR D14 said so; the field description did not. Found by the cross-vendor code review. |
| Clock-skew window can be tightened by policy but never widened past 60 s | The profile fixes the window; a setter that widens it contradicts the profile. |
| The CLI is a client only; `restore`, `verify-restore` and `audit verify` moved to `stratumd` | A crate published to crates.io cannot depend on the unpublished store and signer, and those commands act on the state volume, not the API. |
| A crash during key creation can leave a `0600` temporary file holding a never-used key; it is never swept automatically and never enters a backup | A sweep could delete a concurrent creator's file. Backups export the keystore through the signer, not by copying the directory. `stratumd` reports such files at start. |
| `verify-restore` checks the restored chain extends the manifest checkpoint, not equals it | Restore appends its own audit records. |
| A refused backup is a recorded operation, not a bare audit append | Otherwise a retried request grows the log. |
| Unauthenticated actions (challenge creation, expiry purge) are not audited | Anyone local could grow the log; the challenge cap already bounds them. |
| Refused requests are not stored for replay | They change nothing and are refused again. |
| `Host` accepts any `127.0.0.0/8` literal, not only `127.0.0.1` | The schema allows any loopback listen address; a node on `127.0.0.2` would otherwise be unreachable. |
| `stratum-signer` arrives in Step 1, not Step 3 | Bootstrap binds a node DID and backups are signed, so the key must exist from first boot. |
| `backup.age_recipients` holds at most 32 recipients | Round 3 review: the signer refuses more, so a longer list validated and then failed every backup. |
| `stratum setup` takes an optional `--expect-node <did>`, and `sign-challenge` requires it; without it `setup` trusts whatever answers on the loopback port | Round 3 review: Step 1 has no TLS, so a local process holding the port while the node is down could collect the bootstrap token. The node prints its DID at start so the operator can pin it. |
| `stratum setup` recomputes the previewed configuration from the seed and refuses unless the node's preview matches byte for byte | Round 3 review: the operator was shown a diff but signed a hash of text supplied by the same untrusted response. The client and the daemon must therefore ship the same `stratum-node-config` version. |
| Request reads are bounded: 64 connections at once, 10 s for the request head, 10 s for the body, idle connections closed after 10 s | Round 3 review: a slow request could hold a connection open indefinitely before authentication. |
| `stratumd` prints `listening on http://<addr> node <did>` at start | So the operator can pin the node with `--expect-node`. |
| A document's line ending (LF or CRLF, decided by its first line break) is kept by every edit | Round 3 review: any edit to a CRLF document rewrote it with LF. |
| Activation of revision 1 is not inside the claim transaction | Folding it in would change the store's interface and the audit order; a failure between the two is reported as `degraded` and repaired at the next start. |
| The setup page shows no current configuration and no absolute path | Round 3 review: it is unauthenticated, and it showed the node name and the state directory. |
| `stratumd serve --bind-private-network` lets `--listen` take a non-loopback address | A daemon bound to loopback inside a container cannot be reached through a published port. The flag is the operator's statement that the network namespace is private and the port is published on the host's loopback address only. The `Host` and `Origin` rules are unchanged, and the configuration field stays loopback-only. |
| Two more unauthenticated routes, `/setup/setup.js` and `/setup/setup.css` | Keeps the content security policy fixed with no nonce and no inline script. |
| `/readyz` gains `restored` | ADR D08 needs a restored node to say so; deriving it from the audit log needs no new stored state. |
| `storage.state_dir` has no effect in Step 1; `--state-dir` is authoritative | The state directory must be known before the store holding the configuration can be opened. Step 2 either drops the field or checks it against the running directory at start. |
| A restored snapshot's tail must equal the manifest checkpoint; `verify-restore` checks the chain extends it | The backup is exactly that state; a running restored node then appends. |
| The state directory itself must be a real directory owned by the running user and closed to group and other writers; a symbolic link there refuses the start. Symbolic links in its parent path are followed | Round 2 review: key and database files were reachable through a path another local user could swap. The administrator owns the path that leads to the state directory. |
| The database, its sidecar files and snapshot directories must be closed to group and others, or the store refuses to open | Round 2 review: the audit log and replay table were world-readable under the usual umask. |
| An operation ID belongs to one action; reusing it for a different outcome is a 409 | Round 2 review: a replay matched on the ID alone. A backup refused for lack of a recipient and retried with the same explicit ID after one is configured therefore conflicts; `stratum` mints a fresh ID unless the operator passes one. |

## Wire shapes (`/api/v1`)

Field names are exact. DIDs are `did:nostr:<64 hex>`, digests and IDs are lowercase hex, times are Unix seconds, revisions are integers (0 means none). Authenticated requests carry `Authorization: Nostr <base64 event>` as produced by `NostrSecretKey::sign_request` in `stratum-node-core`. Unknown request fields are rejected.

| Route | Request body | 200 response body |
|---|---|---|
| `GET /healthz` | — | `{"status":"ok"}` |
| `GET /readyz` | — | `{"status":"ready"\|"unconfigured"\|"degraded","version":str,"image_digests":{..}\|null,"head_revision":int,"active_revision":int,"public_config_hash":hex\|null,"node_did":did,"api_version":1,"restored":bool}` |
| `GET /api/v1/config/schema` | — | the schema as serialised by `stratum-node-config` |
| `POST /api/v1/config/preview` | `{"base_revision":int,"changes":[{"path":str,"value":json}]}` | `{"base_revision":int,"text":str,"diff":str,"changes":[..],"strictest_apply_class":str\|null,"errors":[..]}` (members as serialised by `stratum-node-config`) |
| `POST /api/v1/bootstrap/challenge` | `{"did":did,"base_revision":int,"changes":[..]}` | `{"challenge_id":hex,"claim_body":str,"url":str,"method":"POST","expires_at":int}`; `claim_body` is the exact UTF-8 text to send back as the claim request body |
| `POST /api/v1/bootstrap/claim` | the `claim_body` bytes verbatim, `Content-Type: application/json`, header `Stratum-Bootstrap-Token: <token>` | `{"administrator":did,"node_did":did,"revision":int,"public_config_hash":hex}` |
| `GET /api/v1/config` | — | `{"head_revision":int,"active_revision":int,"public_config_hash":hex,"config":{..},"text":str}` (`config` is the public view; `text` is the head TOML) |
| `POST /api/v1/config/apply` | `{"node":did,"operation_id":str,"base_revision":int,"changes":[..]}` | `{"revision":int,"public_config_hash":hex,"strictest_apply_class":str\|null,"restart_required":bool}` |
| `GET /api/v1/audit/checkpoint` | — | `{"sequence":int,"tail_hash":hex,"checkpoint":"<seq>:<hex>","node_did":did}` |
| `POST /api/v1/backup` | `{"node":did,"operation_id":str}` | `{"directory":str,"manifest":{..signed event..},"checkpoint":"<seq>:<hex>"}` |

Errors are `{"error":{"code":str,"message":str}}` with these codes: `bad_request` 400, `unauthorized` 401, `forbidden` 403, `not_found` 404, `request_timeout` 408 (the request head or body did not arrive within 10 s), `conflict` 409 (stale revision, already bound, operation conflict), `payload_too_large` 413, `unsupported_media_type` 415, `invalid` 422 (adds `"errors":[..]`), `too_many_challenges` 429, `backup_refused` 409, `internal` 500.

Rules both sides rely on:

- The claim body's `config_sha256` is the SHA-256 of exactly the `text` that preview returns for the same base and changes.
- Preview echoes the requested `base_revision`, and is accepted signed or unsigned before binding.
- `/readyz` always carries `node_did` and `api_version`, including while `unconfigured`.
- `/readyz` `restored` is true from a restore until the next applied configuration. It is derived from the audit log (a `node.restored` record later than the last `config.applied`), so it survives restarts.
- An apply takes effect at once only when every field that differs from the running document is `live`; otherwise the response says `restart_required: true` and the head becomes active at the next start. The claim activates revision 1 straight after its commit, as a separate step.
- Order on every mutating route: verify the signature, check the administrator, look up the stored response by event ID, preview against the request's own `base_revision`, then let the store decide staleness. A request that is both stale and invalid gets 422.
- Challenge and claim after binding authenticate first (401 or 403) and answer 409 to the administrator.
- A challenge that has expired, and a `base_revision` ahead of the head, both get 409.
- The setup page never shows the current configuration: it is unauthenticated and the configuration route is not.
- A repeated signed request is matched by event ID before any token, freshness or already-bound check, so a resend after a lost response returns the stored result.
- The challenge response's `url` is exactly `http://<Host><claim path>`.
- In a 422, `errors` sits inside the `error` object.

The bootstrap token file is `<state_dir>/bootstrap-token` (mode `0600`, 64 lowercase hex characters and a newline), removed once the claim commits. The token is spent by the commit itself, which deletes its stored digest; removing the file is tidying, and a failure to remove it is logged, not fatal. The node key is `<state_dir>/node-key`, the database `<state_dir>/stratum.db`, the projected config `<state_dir>/stratum.toml`. A backup is the directory `<backup_dir>/backup-<unix time>-<8 hex>/` holding exactly `stratum.db`, `stratum.toml`, `node-key.age` and `manifest.json`.
