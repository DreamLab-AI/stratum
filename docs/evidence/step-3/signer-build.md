# Step 3b-1, first slice: `stratum-signer` as its own process, build report

Contract: [step-3b.md](../../expectations/step-3b.md), revision 1. Scope: `crates/stratum-signer` only (library and a new binary). No other crate was changed; `Cargo.lock` changed only in the signer's own dependency list.

## Outcome

The signer runs as its own process, `stratum-signer serve`. It opens no network socket. It serves two Unix sockets with exactly the contract's routes, holds keystore version 2 in the `keys` directory, and signs as an application key only within the stated checks. Each signature carries a random nonce, and the payload tag is present exactly when the request has a body. Key changes are ordered by revision and written and synced before the answer. The export goes only to the recipients in the signer's own configuration. `keymove` and `signer-recipients` are subcommands of the same binary. Typed blocking clients for both sockets are in `stratum_signer::client` for the controller and proxy slices.

The in-process version 1 API (`NodeSigner`, `import_encrypted`, the archive streams) is unchanged, so the controller builds and passes as before until it is wired to the socket.

`cargo test -p stratum-signer --no-fail-fast`: 123 tests, 0 failed (63 of them new: 21 socket, 12 keystore v2, 8 keymove, 6 binary, 13 unit and 3 doctests). Clippy, fmt and rustdoc are clean. The workspace results are under [Check outputs](#check-outputs).

## What was built

| Module | Holds |
|---|---|
| `wire` (public) | Every request and answer shape of both sockets, the error codes, `LeaseId`, `BootId`, `KeyState`, and the node-purpose content schemas (`BackupManifest`, `ArchiveManifest`, `RestoreProofContent`) |
| `custody` | `Custody`: the node key, the application keys each behind its own lock, the in-memory windows, the boot identifier and a `Clock`. Every operation of both sockets, independent of HTTP |
| `keys` | Keystore version 2: the directory policy, record format, whole-file replacement, the start rules, the recipients file. `set_recipients` and `recipients` are public |
| `export` | The export plaintext (a `ustar` archive of the records) and `import_keystore` / `StagedKeystore` for a restore. Version 1 exports are accepted too |
| `keymove` | `keymove`, and `legacy_key_material` for the controller's start refusal |
| `http` | A strict blocking HTTP/1.1 reader and writer: one request per connection, total size and total deadline |
| `server` (public) | `bind_socket`, `Server`: two accept threads, at most 32 connections per socket, routing |
| `client` (public) | `AdminClient`, `AppClient`, `decode_ciphertext`, `confirms` |
| `main.rs` | The `stratum-signer` binary: `serve`, `recipients show|set`, `keymove` |

Wire types live in the signer crate, exported for the controller and the proxy, not in `stratum-node-core`. They are internal socket shapes between unpublished services. Putting them in node-core would make them part of the published crate's API.

No new dependency entered the tree. The signer now names `anyhow`, `base64`, `clap`, `serde`, `serde_json`, `tar`, `tokio`, `tracing` and `tracing-subscriber`, all workspace dependencies the controller and gate already use. Uses:

- `tar`: the export plaintext.
- `base64`: the export answer and the NIP-98 header.
- `tokio`: only to wait for SIGTERM/SIGINT in the binary; the server is std threads.
- `clap`, `anyhow`, `tracing`: the binary.

## Wire format

Both sockets speak HTTP/1.1, one request per connection. The request line must be `METHOD SP origin-form SP HTTP/1.1` with CRLF line endings. At most one `Content-Length` is allowed and no `Transfer-Encoding`. The body must be exactly `Content-Length` bytes. Head and body together are at most 16 KiB, and the whole request must arrive within 5 s, a total deadline that is not reset per read. Answers are `application/json` with `Connection: close`.

A method and path not listed for the socket is 404 `not_found`; there is no 405. A body on `GET` or `DELETE` is 400. Every JSON body is parsed with unknown members refused.

Error answer: `{"error":{"code":str,"message":str}}`. A `stale_revision` answer adds `"rev":int,"state":str` beside `error`. Public keys travel as 64 lower-case hex. Manifests inside `/v1/node/sign` keep the `did:nostr:` form the controller's manifests already use.

Bounds and transport refusals, on both sockets: 413 `payload_too_large`, 408 `request_timeout`, 400 `bad_request` (grammar or JSON shape), and 503 `busy` for a 33rd connection, answered without reading.

### `signer-admin.sock`

| Route | Body | 200 answer | Refusals |
|---|---|---|---|
| `POST /v1/keys` | `{"installation":str,"owner":hex,"generation":int,"origin":str}`. `installation`: 1 to 64 of `a-z0-9-`. `origin`: `http(s)://host[:port]`, lower-case, nothing after | `{"pk":hex,"rev":int,"boot":hex}`. A new key is disabled at rev 1. A repeat for the same installation with the same owner, generation and origin returns the existing key | 400 `bad_request`, 409 `installation_conflict`, 409 `too_many_keys` (4096) |
| `POST /v1/keys/{pk}/enable`, `/disable`, `/destroy` | `{"rev":int}` | `{"pk":hex,"state":"enabled"\|"disabled"\|"destroyed","rev":int,"boot":hex}`, after the record is synced (destroy: after unlink and directory sync). Disable and destroy close every window of the key | 404 `unknown_key` for enable or disable of an unknown key or the node key; 409 `stale_revision` with `rev` and `state` |
| `POST /v1/keys/{pk}/window` | `{"lease":hex32,"until":int}` (Unix seconds, signer's clock) | `{"boot":hex}`. Re-opening the same lease moves `until` | 404 `unknown_key` (node key included), 409 `key_not_enabled`, 400 `bad_window` (`until` not in the future or more than 86400 s ahead), 409 `too_many_windows` (16 per key) |
| `DELETE /v1/keys/{pk}/window/{lease}` | none | `{"boot":hex}`; closing a window that is not open succeeds | 404 `unknown_key` for the node key |
| `GET /v1/keys` | none | `{"boot":hex,"node":hex,"keys":[{"pk","installation","owner","generation","origin","state","rev","windows"}],"damaged":[str]}`, keys ordered by pk; `windows` counts unexpired windows | — |
| `POST /v1/node/sign` | `{"purpose":"backup_manifest"\|"archive_manifest"\|"restore_proof","content":{...}}`. Content is the schema in `wire` with unknown members refused; manifests must name this node in `node_did`; `restore_proof` content is `{"challenge":hex}` of 16 to 256 bytes | the signed event (NIP-01 JSON) | 400 `bad_request` (shape, unknown purpose, `kind`/`tags` members), 400 `content_schema` (another node), 400 `bad_challenge` |
| `POST /v1/challenge` | `{"pk":hex\|"node","challenge":hex}` | the restore-proof event signed by that key. An application key answers whatever its state, so a restored keystore's disabled keys can prove presence | 404 `unknown_key`, 400 `bad_challenge` |
| `POST /v1/export` | `{}`; any member, `recipients` included, is 400 | `{"ciphertext":base64,"recipients":[str],"node":hex,"keys":[{"pk","installation","owner","generation","origin","state","rev"}]}` | 409 `no_recipients` |

Revision rule (the contract says both "idempotent at the same revision" and "refused at or below"):

- A change at a revision above the key's is applied.
- The same target state at exactly the key's revision answers 200 with the current state, and nothing is written.
- Anything else at or below is 409 `stale_revision`.
- A confirmation counts only for the revision it names (`client::confirms`).
- Disable and destroy fail closed. The key stops signing and its windows close before the write. If the write fails, the answer is 500, the key stays refused in memory, and the revision stays where it was, so the controller's retry at the same revision applies. Only a failed enable is rolled back.
- A destroy of a pk the signer has not loaded still unlinks any file under that name (a record listed as damaged) before it answers.

### `signer-app.sock`

| Route | Body | 200 answer | Refusals |
|---|---|---|---|
| `POST /v1/nip98` | `{"pk":hex,"lease":hex32,"method":str,"url":str,"payload_sha256":hex}`, with `payload_sha256` present exactly for `PUT` (`null` counts as absent) | `{"authorization":"Nostr <base64>"}` | 400 `bad_method` (not `GET`/`HEAD`/`PUT`/`DELETE`, byte for byte); 400 `payload_rule` (malformed hash, present on `GET`/`HEAD`/`DELETE`, absent on `PUT`); 403 `key_disabled` (disabled, destroyed, unknown or the node key); 403 `outside_pod`; 403 `no_window` (none for this lease, or ended by the signer's clock) |

The `outside_pod` check strips the key's origin exactly from the URL, never by string prefix, so `https://h:80` does not match `https://h:8080/…`. The rest must then:

- start with `/pods/`;
- have no `?` or `#`;
- pass `PodPath::parse`, the gate's path grammar;
- lie in `/pods/<owner>/` of the key's owner;
- not be an ACL, meaning `acl_path()` is not `None`. That is exactly the contract's ACL test: the root ACL, or a non-container whose last segment ends in `.acl`.

State and window are checked under the key's lock at the moment of signing. The event is built by the signer:

- kind 27235;
- tags `u`, `method`, then `payload` when there is a body, then `["nonce", <32 lower-case hex from getrandom>]`;
- empty content;
- `created_at` from the signer's clock.

The repository's `verify_request` accepts it for `GET`, `HEAD` and `DELETE` with no body, and for `PUT` with an empty and a non-empty body (tested).

## Client API for later slices

```rust
use stratum_signer::client::{AdminClient, AppClient, ClientError, confirms, decode_ciphertext};

let admin = AdminClient::new(socket_path).with_timeout(Duration::from_secs(10));
admin.create_key(&CreateKeyRequest { installation, owner, generation, origin })?; // -> CreateKeyResponse
admin.enable(&pk, rev)? / admin.disable(&pk, rev)? / admin.destroy(&pk, rev)?;     // -> KeyStateResponse
admin.open_window(&pk, lease, until)?;  admin.close_window(&pk, lease)?;          // -> BootId
admin.list_keys()?;                                                               // -> KeyListResponse (boot, node, keys, damaged)
admin.sign_node(&NodeSignRequest::BackupManifest(m))?;                            // -> SignedEvent
admin.challenge(ChallengeKey::App(pk), &challenge_bytes)?;                        // -> SignedEvent
let export = admin.export()?; let bytes = decode_ciphertext(&export)?;

let app = AppClient::new(socket_path);
let authorization = app.sign(&pk, lease, "PUT", &url, Some(&Sha256Digest::of(&body)))?;
```

The clients are blocking and runtime-free; from tokio, call them in `spawn_blocking`. `ClientError::Refused { status, code, message, current }` carries the code; `current` is `Some` for `stale_revision`. Every admin answer that names `boot` lets the controller see a new signer boot on its next call.

## Keystore version 2 on disk

```text
keys/                      owned by the signer's user, no group/other write
  keystore                 "stratum-keystore-dir v2\n"         (marker; 0600)
  recipients               one age1pq1… per line, "\n"-ended   (0600; set by `recipients set`)
  <node pk hex>            stratum-keystore v1 secp256k1-bip340\n<64 hex>\n         (0600)
  <app pk hex>             stratum-keystore v1 secp256k1-bip340\n<64 hex>\n
                           installation <id>\nowner <64 hex>\ngeneration <n>\n
                           origin <origin>\nrev <n>\nstate enabled|disabled\n        (0600)
  .tmp-<pid>-<16 hex>      temporaries; removed at every start
```

The node key's file is byte-identical to a version 1 keystore, so `keymove` compares bytes. An application record is the version 1 lines followed by exactly six state lines (Custody, keystore version 2). Its values are validated at creation and again on load, so a newline cannot inject a line; a ninth line makes the record malformed.

Every write goes through the open directory handle:

1. Create a temporary with `O_CREAT|O_EXCL|O_NOFOLLOW`, `fchmod` it to 0600 and check the mode.
2. Write it and `fsync` it.
3. Rename it over the record (or hard-link it, for a new file, so nothing is clobbered).
4. `fsync` the directory.

Only then is the answer sent. Destroy unlinks the record and syncs the directory before answering.

Start rules (`Custody::open`):

1. Remove temporaries.
2. Check the marker's version; another version is refused.
3. Load every record. A record whose name is not its derived public key, that does not parse, or whose type, owner or mode is wrong is listed in `damaged` and never used. So is any unknown name.
4. A directory with nothing but a recipients file is a first start: write a fresh node key, then the marker.
5. A directory with no marker and exactly one node key and nothing else is an interrupted first start or keymove: write the marker.
6. Any other directory without a marker is refused (`NoMarker`). That covers an interrupted restore, which writes app keys, then the node key, then the marker. A marker with no node key, or more than one, is refused.

At rest the keystore is plaintext with mode 0600, as version 1 is (contract line 332). No envelope or wrapping is defined. The export is `age` (`age::pq`, ML-KEM-768 + X25519) to post-quantum recipients only, the same `PqRecipient` type the backups use. Its plaintext is a deterministic `ustar` archive of the marker and records. `import_keystore` reads it raw and strictly:

- regular files only;
- flat names, either `keystore` or a pk;
- no duplicates;
- marker v2;
- exactly one node key;
- each name matching its key;
- at most 4096 application keys.

The size bounds are derived from the key limit, so every export the signer makes can be imported again.

## Restore behaviour

`import_keystore(ciphertext, identity)` returns a `StagedKeystore` and accepts a version 2 export or a version 1 (Step 1 to 3a) one. `install_into(keys_dir)` refuses unless the directory is empty; a recipients file is allowed. It writes every application key **disabled at its revision plus one**, then the node key, then the marker, and returns the keys as installed. The controller's restore must record the same revision with the reason `restore`.

After a restore, `/v1/challenge` answers with the node key and with every application key, disabled ones included. The keys are enabled again only by an enable at a higher revision, which the controller sends on the owner's `resume`.

## `keymove`

`stratum-signer keymove --state <dir> --keys <dir>`, run with the controller stopped:

1. Check both directories.
2. Remove `.node-key.tmp-*` from `state` and sync it.
3. Scan `keys`, removing its temporaries. A damaged entry or an unknown marker version refuses the run.
4. Read the source with the version 1 rules, which refuse an unknown version.
5. If `keys` holds a different node key, or app keys and no node key, fail with `Conflict` and remove nothing.
6. Otherwise create `keys/<pk>` exclusively, with temporary, sync, link and directory sync.
7. Read it back and compare it byte for byte.
8. Write the marker, unlink the source, and sync both directories.

If both copies exist and are identical, it only removes the source (`SourceRemoved`). Run again after success it reports `AlreadyMoved` and changes nothing. It prints what it did.

`legacy_key_material(state_dir)` lists `node-key` and `.node-key.tmp-*`. The controller is to refuse to start while it is non-empty.

## Expectations and the tests that cover them

Tests are in `crates/stratum-signer/tests/`, and each name starts with its expectation ID.

| Expectation | Covered here by | Not covered here (later slice) |
|---|---|---|
| E3b.1 | `sockets.rs`: `e3b_1_route_inventory_each_route_is_404_on_the_other_socket`, `e3b_1_unknown_routes_are_404_on_both_sockets`, `e3b_1_refusal_table_each_refused_and_nothing_signed`, `e3b_1_event_shape_and_the_repository_verifier_accepts_it`, `e3b_1_identical_requests_in_one_second_are_distinct_events`. `binary.rs`: `e3b_1_the_signer_process_holds_only_unix_sockets`. The refusal table runs 22 rows: disabled, node and unknown key; no window; window for another lease; window ended; another owner's pod; three ACL forms; `../` twice; `%2e`; query; another origin; origin-prefix trick; another port; outside `/pods/`; fifth and lower-case method; payload on GET, HEAD, DELETE; none on PUT. It also checks three malformed hashes. The no-network test reads the live process's socket inodes against `/proc/<pid>/net/{unix,tcp,tcp6,udp,udp6,raw,raw6}`. | The Compose half of E3b.33 (deploy slice) |
| E3b.1a | `e3b_1a_purpose_separation_holds_for_the_three_node_purposes`, `e3b_1a_node_sign_refuses_content_outside_the_schema` | — |
| E3b.2 | `sockets.rs`: `e3b_2_disable_is_on_disk_when_answered_and_survives_a_restart`, `e3b_2_a_stale_enable_after_a_newer_disable_is_refused_and_changes_nothing`, `e3b_2_windows_do_not_survive_a_restart_and_reopening_restores_signing`, `e3b_2_disable_closes_every_window_and_a_disabled_key_opens_none`. `keystore_v2.rs`: one test per kill point (partial temporary, complete temporary not renamed, after rename), torn record, misnamed record, wrong mode and unknown name, and `e3b_2_a_disable_whose_write_fails_still_stops_signing_and_its_retry_applies` (keys directory made read-only: the disable answers 500 yet the key stops signing at once; the retry at the same revision applies and survives a restart). `binary.rs`: `e3b_2_a_signer_killed_after_answering_a_disable_has_the_key_disabled_on_restart` (SIGKILL) | The controller reopening windows on a new boot identifier |
| E3b.2a | `e3b_2a_administration_answers_within_1s_while_signing_is_saturated`: 64 threads signing flat out until the app socket answers 503 `busy`, then 5 rounds each of disable (another key) and window close (the flooded key), and finally a disable of the flooded key itself, each under 1 s. Also `e3b_2a_each_socket_has_its_own_connection_limit` and `e3b_2a_oversize_and_slow_requests_are_refused` (one byte per 400 ms gets 408 near 5 s) | — |
| E3b.3 | `keymove.rs`: all 8 tests, on a fixture made by `NodeSigner` (version 1). They cover the move, a second run changing nothing, identical copies with and without the marker, different copies, a planted `.node-key.tmp-`, a torn temporary in `keys`, unknown versions in either directory, and nothing to move. `binary.rs`: the one-off run twice | The controller's start refusal (helper `legacy_key_material` provided and tested) |
| E3b.4 | `e3b_4_export_takes_no_recipients_from_the_caller`, `e3b_4_export_goes_only_to_the_configured_recipients_read_afresh`, `e3b_4_e3b_30_no_answer_on_either_socket_holds_key_material`, `e3b_4_a_restored_keystore_has_every_application_key_disabled_at_the_next_revision`, `node_key_is_unreachable_through_application_key_routes`. `binary.rs`: the one-offs, including a refused classical recipient | Compose mounts and process identity; the backup containing the export; the reconcile before backup; `keys_inconsistent`; `verify-restore` printing; the search of the controller's memory |
| E3b.30 (key transitions, signer part) | `e3b_4_e3b_30_no_answer_on_either_socket_holds_key_material` (every route's answer and error bodies, searched for each secret as hex, upper-case hex and base64). `binary.rs` `e3b_30_logs_and_answers_of_the_binary_hold_no_key_material` (the binary's stderr) | Audit records (store slice) |
| E3b.33 (signer, `keymove`) | Process half: `e3b_1_the_signer_process_holds_only_unix_sockets` | The Compose-file test (deploy slice) |
| E3b.35a (signer) | `GET /v1/keys` answers `boot` and `node`. The restart tests show `boot` changes | `/readyz` (controller slice) |

Other tests: `create_is_idempotent_by_installation_and_validates_its_fields`, `destroy_unlinks_the_record_and_is_idempotent`, `destroy_unlinks_a_damaged_record_under_its_name`, `sigterm_stops_the_signer_cleanly`, `help_texts_describe_every_command`, `a_first_start_makes_the_node_key_then_the_marker`, `an_unknown_keystore_version_is_refused`, `two_node_keys_or_none_are_refused`, `files_without_a_marker_are_refused_unless_they_are_one_node_key`. Unit tests cover the origin and installation grammars, the record round trip and line injection, the HTTP grammar and bounds, the export plaintext round trip and the wire shapes.

A crash cannot be staged from inside the writing process. So the kill-point tests build the directory exactly as a kill at each write leaves it, and the binary test kills the real process with SIGKILL. A SIGKILL leaves the page cache intact, so that test proves the write and rename happened before the answer, not that the fsyncs reached the disk. The fsync order is in `keys.rs`.

### Mutations tried (each test can fail)

| Mutation | Result |
|---|---|
| Drop the `nonce` tag | 2 E3b.1 tests fail |
| `rev <= current` changed to `rev < current` | stale-enable test fails |
| Disable no longer clears windows | `e3b_2_disable_closes_every_window…` fails |
| ACL check disabled | refusal table fails |
| Payload rule loosened to "any hash, any method" | event-shape test fails |
| Record replacement skips the rename | `e3b_2_disable_is_on_disk…` fails |
| `deny_unknown_fields` removed from `ExportRequest` | `e3b_4_export_takes_no_recipients…` fails |
| App socket falls through to the admin router | route inventory fails |
| Restore install keeps the exported state | restore test fails |
| Read deadline reset per read instead of total | slow-request test fails |
| A failed disable rolls the key back to enabled | `e3b_2_a_disable_whose_write_fails…` fails |
| Destroy of a key not loaded skips the unlink | `destroy_unlinks_a_damaged_record_under_its_name` fails |
| Removing the `/pods/` prefix filter in `check_url` | survives: `PodPath::parse` enforces the same prefix; kept as defence in depth |
| keymove matching any node key in `keys` as "already" | survives: the byte comparison that follows refuses it with `Conflict`; kept for clarity |
| Skipping the final directory sync | survives: not observable without power loss (stated above) |

## Check outputs

All with `CARGO_TARGET_DIR` set to a scratch target directory.

- `cargo fmt -p stratum-signer -- --check`: no output, exit 0.
- `cargo clippy -p stratum-signer --all-targets --locked -- -D warnings`: no warnings, finished.
- `cargo test -p stratum-signer --no-fail-fast`: lib unit 17, main 0, backup 16, binary 6, keymove 8, keystore 19, keystore_v2 12, secrets 4, signing 10, sockets 21, umask 1, doctests 9: **123 passed, 0 failed** (final tree, commit after the advisor fixes).
- `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-signer --no-deps`: finished, no warnings.
- `cargo clippy --workspace --all-targets --locked -- -D warnings` and `cargo test --workspace --no-fail-fast` (with `STRATUM_TEST_POD_SERVER` set): see below.

- `cargo clippy --workspace --all-targets --locked -- -D warnings`: `Finished`, no warnings, on the final tree.
- `cargo test --workspace --no-fail-fast` with `STRATUM_TEST_POD_SERVER` set: 80 test binaries, **1206 passed, 0 failed, 1 ignored**. The ignored test is in the controller's acceptance binary, a crate this slice does not touch. This run was at commit `dcc754d`; the later commits change only `stratum-signer`, whose suite was rerun on the final tree above.

## Contract questions

Each was taken by the reading that fits the trust boundary.

1. **No health or identity route is listed**, and E3b.1 requires exactly the listed routes, so none was added. The brief asked for "health/identity route(s) the contract lists". `GET /v1/keys` gains a `node` member, and readiness uses it: it answers `boot` and `node` and needs no key. If the lead wants a separate `GET /v1/info`, it is one routing line and must be added to the contract's table and the inventory test.
2. **"Idempotent at the same revision" against "refused at or below it".** The rule taken: the same target state at exactly the current revision answers 200 and writes nothing; any other change at or below the current revision is 409 with `rev` and `state`.
3. **Destroy of a key the signer does not hold** answers 200 `destroyed`, with the requested revision, so a retried destroy whose answer was lost succeeds. Enable or disable of such a key is 404 `unknown_key`. A destroyed key's revision is not remembered: the record is gone.
4. **Refusal codes beyond the contract's four on `/v1/nip98`:**
   - a fifth method is 400 `bad_method`;
   - an unknown key and the node key are 403 `key_disabled`, which gives no oracle;
   - a query or fragment is 403 `outside_pod`, since the contract says origin "followed by a path";
   - `payload_sha256: null` counts as absent.
5. **`POST /v1/keys` is idempotent by installation**: the same installation, owner, generation and origin returns the existing key. Other attributes are 409 `installation_conflict`. The contract says nothing. Without this, a lost answer leaves an orphan for the key reconcile to destroy.
6. **Windows.** A window cannot be opened on a disabled key (409 `key_not_enabled`). `until` must be in the future and at most a day ahead. At most 16 windows per key. Disable and destroy close every window of the key, for E3b.22's "disabled and its windows closed".
7. **Who makes the node key on a fresh node.** `serve` makes it only on a `keys` directory holding nothing but, at most, a recipients file. If the signer is started before `keymove` on an upgrade, it mints a key: `keymove` then fails with `Conflict` and removes neither copy, and the controller's recorded-DID check also refuses. That is fail-closed, but it needs the minted file removed by hand. The alternative is an explicit `init` one-off, which would add a Compose step for fresh nodes. The lead can choose.
8. **The keystore version.** The contract says the signer "refuses a keystore version it does not know" but names no marker. A marker file `keystore` (`stratum-keystore-dir v2`) carries it. Records keep the version 1 header line, as the contract says ("the version 1 lines followed by its state lines").
9. **Export plaintext and answer.** The plaintext is a `ustar` archive of the marker and records, so no envelope is invented. The answer is JSON with base64 `ciphertext`, plus two additive members: `node`, and `keys`, the key set inside that export. The backup's comparison against the store snapshot can use the export's own list rather than a second call.
10. **Restore revision.** `install_into` writes every application key disabled at its exported revision plus one. The controller must store the same revision with the reason `restore`.
11. **Node signatures' `created_at`** comes from the signer's clock; the contract states this only for application signing. Manifest `node_did` must be this node.
12. **`/v1/challenge` answers for disabled application keys.** `verify-restore` must challenge every key, and after a restore all are disabled. It refuses destroyed and unknown keys, and the node key under `App(..)`.
13. **The ACL test.** The contract places one function in `stratum-node-core`, which is outside this slice. The signer uses `PodPath::acl_path().is_none()`, which is that definition exactly: the root ACL, or a non-container ending in `.acl`. The gate slice should add the named function and the signer can switch to it.
14. **Socket mode** is 0600: every node service runs as one UID, and access rests on which volume is mounted. The contract does not state it.
15. **Method case.** HTTP methods are case-sensitive and the verifier compares byte for byte, so `get` is refused.

## For the next slices

**Controller wiring:**
- Replace the in-process `NodeSigner` with `AdminClient`, called in `spawn_blocking`. Use `sign_node` for backup and archive manifests and restore proofs. The controller's `Manifest` and `ArchiveManifest` should become (or convert into) `stratum_signer::wire::{BackupManifest, ArchiveManifest}`, which are field-for-field identical, so there is one definition. Use `export` plus `decode_ciphertext` for the backup's keystore part; `keys` in the answer is the export's key set. Use `challenge` for `verify-restore`.
- Track the last `boot` seen. On any answer with a new boot, reopen the windows of `started` leases and re-list keys.
- Keep each key's revision in the store, and send every change at stored revision + 1. On `stale_revision`, read `current` and reconcile; do not retry blindly.
- At start, refuse while `stratum_signer::legacy_key_material(state_dir)` is non-empty.
- The restore service mounts `keys` and calls `import_keystore` then `StagedKeystore::install_into`. A Step 3a backup's version 1 export restores into keystore version 2 with no application keys.

**Store version 4:** the `app_key` row mirrors `KeyListEntry`: pk, installation, owner, generation, origin, revision, plus the reason set and the confirmed state, revision and boot. The signer has no reasons; it knows only enabled or disabled at a revision.

**Gate listener and the direct-signing harness (E3b.8a, E3b.9):** a test fixture can run `Custody` and `Server` in process, the way `tests/common/mod.rs` does, and sign through `AppClient`. The signed header passes `verify_request` / `verify_without_body` unchanged.

**Compose:**
- `signer` runs `stratum-signer serve` with no network, as UID 65532 and hardened. Defaults: `--keys /keys`, `--admin-socket /run/signer-admin/signer-admin.sock`, `--app-socket /run/signer-app/signer-app.sock`. Mount `keys` rw, `signer-admin` rw and `signer-app` rw.
- The `keys` directory must be owned by the signer's UID with no group or other write. That is the same check as the state directory, so the image must create `/keys` owned by 65532 with mode 0700 for a fresh named volume.
- `keymove` runs `stratum-signer keymove --state /state --keys /keys`.
- `signer-recipients` runs `stratum-signer recipients --keys /keys set <age1pq1…>…`; a running signer reads the file at its next export.
- The controller mounts `signer-admin` read-only and the proxy mounts `signer-app` read-only (connect works on a read-only mount).

## Not done in this slice

By the brief's scope: the controller, gate, store, client, e2e and deploy are untouched. The expectation parts that belong to those slices are listed in the table above. Nothing in the signer is stubbed.
