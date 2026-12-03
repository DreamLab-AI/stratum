# Cross-vendor review, round 2: stratum-store, stratum-signer, and the round-1 fixes

**Status:** complete. Reviewer's words are verbatim in each part; my own verdicts are only in "Checker notes" at the end. Nothing was fixed.

**Commit reviewed:** `c1f6908a106903eea46d904f0ab2881068ec2db6` (`git rev-parse HEAD` at review time). The session began at `65d7c77` with uncommitted edits to `crates/stratum-node-config/src/edit.rs` and `tests/review_fixes.rs`; another engineer committed those as `d509ea6` while the review ran. Between `65d7c77` and `c1f6908`, only `stratum-node-config/src/edit.rs`, `stratum-node-config/tests/review_fixes.rs` and the config fix report changed. `stratum-store` and `stratum-signer` are identical at both commits.

**Reviewer:** OpenAI Codex via `mcp__consultant-codex__consult`, model `gpt-6-astra`. `mcp__consultant-codex__health` returned `ok: true`. The tool recorded `verifier_family: openai`, `anti_fox_ok: true` for each consultation. DeepSeek was not needed.

**Consultation records**

| Part | Consultation URN | Tool task id |
|---|---|---|
| A (store) | `urn:agentbox:activity:11ed64225dd5e2c5e18f61ad43d5ad9272d08739d3a20dd25886197b0738663c:sha256-12-2fa7da317cab` | `kz1amxr3d` |
| B (signer) | `urn:agentbox:activity:11ed64225dd5e2c5e18f61ad43d5ad9272d08739d3a20dd25886197b0738663c:sha256-12-3c2afc541596` | `kl0g11bya` |
| C (fixes) | recorded in Part C below | |

## What was sent, and what was not

Redactions: no non-loopback IP address, host name, e-mail address or personal detail appears in the sources, so nothing needed replacing. The only addresses sent anywhere are synthetic examples that I wrote into the C3a question (`::ffff:1.2.3.4`, `fe80::1%eth0`) and documentation-range or example values in the earlier-findings text.

**Part A.** The contract's "Trust boundary" and "Fixed design choices" sections (condensed: the SQLite-authoritative, audit and backup bullets are shortened, the versioning bullet is one sentence, and the HTTP-profile bullets are summarised), plus the code of `crates/stratum-store/src/{lib,db,schema,error,mutation,audit,store}.rs`. **Abridged, not verbatim:** I removed all doc comments and compacted the formatting to save space; I told the reviewer so. In `lib.rs` I sent the `mod`/`pub use` lines and a prose summary of the crate documentation (the doctest was not sent). In `error.rs` I elided the per-variant `#[error("...")]` strings and doc comments and said so. Nothing was truncated mid-file, and no function body was altered. Not sent: `tests/`, `Cargo.toml`, the sibling crate `stratum-node-core` (described as validated newtypes).

**Part B.** The contract's trust-boundary sentence and the two backup/versioning bullets, plus the code of `crates/stratum-signer/src/{lib,keystore,signer,backup}.rs`. **Abridged, not verbatim:** I removed doc comments, doc examples (including the `compile_fail` Clone checks) and the unit-test module of `keystore.rs` (I described what the tests cover), and compacted formatting. `lib.rs` was sent as its `mod`/`pub use` lines plus a prose summary of the crate documentation. Not sent: `tests/`, `Cargo.toml`, `stratum-node-core`.

Worktrees: none were created. `git worktree list` showed only the main checkout at the end, and `HEAD` was still `c1f6908` with the four reviewed crates clean in `git status`.

Because the sources were abridged by me, any reviewer remark that depends on a doc comment or a test I removed should be read with that in mind. No reviewer finding below says it was limited by the abridgement.

## Part A: `stratum-store`, reviewer's findings, verbatim

> I’ll check the transaction paths, replay handling, audit verification and snapshot lifecycle, distinguishing store defects from guarantees that depend on the caller.
>
> I’m using the security-testing skill for this review. The claim and apply transactions appear sound: their state changes, audit records and replay rows commit together. The main issues so far concern snapshot file handling, cross-operation replay matching and audit-format validation.
>
> A focused SQLite probe confirmed that a `file:` destination can name a different file in SQLite than in `OpenOptions`; it also confirmed that `query_only` blocks `VACUUM INTO`. I found no SQL interpolation or secret-comparison defect. I’m separating ordinary transactional safety from the crash guarantees possible for operations with effects outside SQLite.
>
> The claim and apply transactions are structurally sound. The strongest concerns are snapshot filesystem handling, operation replay scope and incomplete format checks.
>
> This is a review of the supplied source, not a compiled-crate test. I also ran focused SQLite probes for URI filenames and `query_only`. All file references below are under `crates/stratum-store/src/`.
>
> 1. **High — Snapshot destination can be replaced after exclusive creation.**
>    **Location:** `store.rs`, `Store::snapshot_into`, `Store::write_snapshot`.
>
>    `create_new` protects only the initial creation. Its handle is immediately closed; SQLite subsequently opens the pathname, followed by another SQLite open and another filesystem open.
>
>    **Failure scenario:** A process with write access to the destination directory replaces the reserved file with a symlink to an empty file elsewhere. `VACUUM INTO` can write the snapshot there. Alternatively, replacement between vacuuming and reopening can make the function return success for the wrong file. Pre-existing non-empty databases are normally protected by VACUUM’s refusal to overwrite them; this is not an arbitrary non-empty-file overwrite.
>
>    **Fix:** Require a private, securely owned staging directory, with inaccessible/unmodifiable parent traversal for the attacker. Use fixed names, reject symlinks, and reopen without `CREATE`, checking file identity. Keeping the reservation handle open alone does not solve pathname replacement.
>
>    **Qualification:** The contract’s staging-directory design prevents this only if its permissions and ownership provide that protection; this crate does not enforce it.
>
> 2. **High — File confidentiality depends on ambient permissions.**
>    **Location:** `store.rs`, `Store::snapshot_into`; `schema.rs`, `open_read_write`.
>
>    Neither snapshot creation nor database creation explicitly establishes private permissions.
>
>    **Failure scenario:** With umask `022` and a traversable parent directory, a snapshot is created as `0644`, exposing exact configuration and stored responses to other local users. A permissive umask can also permit modification. Creating the bootstrap-token file as `0600` does not protect these other files.
>
>    **Fix:** Create snapshots with mode `0600` from the outset and use a `0700` state/staging directory. Establish and validate equivalent protections for the live database and SQLite sidecars. Handle ACLs appropriately on supported platforms.
>
>    **Qualification:** Exposure depends on deployment permissions; an enforced private parent directory substantially mitigates it.
>
> 3. **Medium — Filesystem paths and SQLite URI filenames can identify different destinations.**
>    **Location:** `store.rs`, `Store::snapshot_into`, `Store::write_snapshot`.
>
>    `OpenOptions` interprets `dest` literally, while SQLite can interpret a string beginning `file:` as a URI. Rusqlite’s documented default open flags enable URI handling. [Rusqlite flags](https://docs.rs/rusqlite/latest/rusqlite/struct.OpenFlags.html)
>
>    **Failure scenario:** For `dest = "file:actual.db"`, the exclusive create reserves the literal filename, but VACUUM writes `actual.db`. The final filesystem sync targets the literal, empty file. Cleanup similarly targets the wrong pathname. I reproduced the filename divergence with URI-enabled SQLite.
>
>    **Fix:** Convert accepted paths to unambiguous absolute filesystem paths before all operations, or correctly construct and consistently interpret escaped SQLite URIs. Reject URI-style inputs if they are outside the API contract. Parameter binding prevents SQL injection, but does not disable URI interpretation. [SQLite VACUUM documentation](https://www.sqlite.org/lang_vacuum.html)
>
> 4. **Medium — Failure cleanup deletes files it did not establish ownership of.**
>    **Location:** `store.rs`, `Store::snapshot_into`.
>
>    On any failure, cleanup unconditionally removes `dest-wal`, `dest-shm` and `dest-journal`, although only `dest` was exclusively created. It also does not verify that `dest` is still the file it created.
>
>    **Failure scenario:** A destination has an existing sidecar from a previous interrupted operation. VACUUM fails before creating any sidecar—for example, because the source connection is `query_only`—and cleanup deletes the existing file. A directory-writing attacker can also substitute files before cleanup.
>
>    **Fix:** Perform the operation in a newly created private staging directory whose contents belong entirely to this attempt. Avoid deleting arbitrary derived paths in caller-owned directories.
>
> 5. **Medium — Operation-ID replay ignores the operation’s action or endpoint.**
>    **Location:** `mutation.rs`, `check`; callers `Store::claim`, `Store::apply_config`, `Store::record_operation`.
>
>    Operation replay compares only actor and payload digest. Although `request.action` is stored, it is not checked. A payload digest does not bind the signed URL or method.
>
>    **Failure scenario:** An administrator sends identical body bytes and operation ID to two distinct operations accepting that body. The second request receives the first operation’s stored success response instead of an operation conflict. Its intended operation never executes.
>
>    **Fix:** Pass an expected operation kind into `check` and compare it. Where action names do not uniquely identify request semantics, retain and compare the relevant signed method/endpoint context too. Preserve deliberate cross-event retries only within the same operation.
>
> 6. **Medium — External effects cannot share the advertised atomicity of `record_operation`.**
>    **Location:** `store.rs`, `Store::record_operation`.
>
>    Its audit and replay rows are atomic with each other, but no protocol coordinates them with the external effect the method describes.
>
>    **Failure scenario:** A backup is published before `record_operation`, then the process crashes: the effect exists without its audit/replay record. Reversing the order creates the opposite window: a recorded success causes retries to skip a backup that was never published. Performing the effect inside `respond` still leaves it behind if the SQLite commit fails.
>
>    **Fix:** Use a durable operation state machine with recoverable intent and completion, plus an idempotent external effect keyed by operation ID. For backups, reconcile staged/published artefacts after restart.
>
>    **Qualification:** This is an integration limitation, not a demonstrated flaw in an omitted backup caller. The store method alone cannot provide exactly-once external execution.
>
> 7. **Medium — Unsupported audit encoding versions do not prevent opening or writing.**
>    **Location:** `schema.rs`, `probe`, `initialise`.
>
>    Initialisation stores `audit_encoding_version`, but probing checks only `schema_version`.
>
>    **Failure scenario:** A newer writer retains schema version 1 but uses audit encoding version 2. This binary opens the store and can append version-1 records. Explicit audit verification may subsequently reject the newer records, but startup has already accepted the unsupported format.
>
>    **Fix:** Require a present, supported audit encoding version during both probes, before WAL switching or mutation. Return a distinct unsupported-format error.
>
> 8. **Medium — “Fresh database” detection can adopt foreign databases.**
>    **Location:** `schema.rs`, `probe`.
>
>    The no-`meta` branch ignores `application_id`. Its object filter also uses `LIKE 'sqlite_%'`, where `_` matches any character rather than a literal underscore.
>
>    **Failure scenario:** A foreign database containing only a table named `sqliteX` is classified as fresh. Initialisation adds the Stratum schema and overwrites its application ID. An otherwise empty database carrying another application’s non-zero ID is also accepted.
>
>    **Fix:** Check application identity before classifying a database as fresh. Use a literal prefix test, such as `GLOB 'sqlite_*'`, and require that no foreign user objects exist.
>
> 9. **Medium — Snapshot completion is not independently crash-safe publication.**
>    **Location:** `store.rs`, `Store::snapshot_into`, `Store::write_snapshot`.
>
>    The requested destination becomes visible before it contains a complete snapshot. Cleanup runs only on returned errors, and syncing the file does not establish durability of its directory entry.
>
>    **Failure scenario:** Process termination during VACUUM leaves a partial file that a subsequent attempt refuses as `DestinationExists`. A power failure can lose the directory entry despite successful file syncing. SQLite explicitly allows incomplete VACUUM output after interrupted execution. [SQLite VACUUM documentation](https://www.sqlite.org/lang_vacuum.html)
>
>    **Fix:** Keep incomplete output in private staging; validate and sync it, publish atomically without replacement, and sync the relevant directories. Define restart cleanup for abandoned staging directories.
>
>    **Qualification:** The contract assigns staging and rename to the backup layer. If that layer implements these steps correctly, this is a limitation of `snapshot_into`, not an end-to-end backup defect.
>
> 10. **Low — Audit verification checks cryptographic structure but not required record semantics.**
>     **Location:** `audit.rs`, `decode_record`, `walk`, `append`.
>
>     Verification does not require sequence zero to be the specified genesis record, validate action syntax, or enforce node-identity consistency. Public append APIs also permit the reserved genesis action, which causes `append` to emit `node: null` at later sequences.
>
>     **Failure scenario:** A malformed producer emits a correctly hashed sequence-zero record with the wrong action, actor or timestamp; verification accepts it. A later record naming an unrelated node also passes if its hashes are consistent.
>
>     **Fix:** Validate genesis invariants, action syntax and the permitted node-identity transition. Restrict reserved actions to their intended internal operations.
>
>     This does **not** defeat an independently trusted checkpoint: altering a protected prefix still changes its hash. It is a semantic-validation gap, not a hash-chain forgery.
>
> 11. **Low — Re-signed retries are not recorded under their event IDs.**
>     **Location:** `mutation.rs`, `check`; replay branches in `store.rs`.
>
>     When a new event ID matches an existing operation ID, the stored response is returned without inserting an event alias.
>
>     **Failure scenario:** Event B successfully retries operation A, but `stored_response(B)` returns `None`; there is no durable record that B was accepted. Repeating B through the mutation API still finds A by operation ID, so this does not currently cause duplicate execution.
>
>     **Fix:** Separate operation results from event-ID aliases, and commit an alias for every accepted re-signed retry without repeating the mutation or its mutation audit.
>
> 12. **Low — Snapshotting a read-only `Store` is blocked by `query_only`.**
>     **Location:** `schema.rs`, `open_read_only`; `store.rs`, `Store::snapshot_into`.
>
>     `snapshot_into` is publicly available on either access mode, but the read-only connection sets `PRAGMA query_only = true`, which prevents VACUUM INTO.
>
>     **Failure scenario:** A caller opens the store read-only to export it safely; snapshot creation reserves the destination and then fails with a read-only error. I confirmed this SQLite behaviour in a focused probe.
>
>     **Fix:** Explicitly reject/document this access mode before creating the destination, or provide a snapshot mechanism compatible with read-only source access.
>
> 13. **Low — Snapshot journal-mode conversion does not check the returned mode.**
>     **Location:** `store.rs`, `Store::write_snapshot`.
>
>     `_mode` is discarded. SQLite documents that an unsuccessful mode change can return the original mode rather than the requested one. [SQLite PRAGMA documentation](https://www.sqlite.org/pragma.html#pragma_journal_mode)
>
>     **Failure scenario:** A conversion that returns another mode is treated as successful, violating the promise that the copy uses a rollback journal.
>
>     **Fix:** Require the returned mode to equal `delete`; otherwise fail. Validate the resulting standalone snapshot before publication. This is a missing postcondition check, not evidence that ordinary successful snapshots lose WAL contents.
>
> **Checked and found sound**
>
> - **Transaction atomicity:** No path found where `claim` or `apply_config` commits its database mutation without both the audit record and replay row. Errors and early returns drop the uncommitted transaction.
> - **Claim/apply races:** `BEGIN IMMEDIATE` serialises competing writers before replay, administrator and revision checks. Concurrent claims cannot both bind; concurrent applies against the same base cannot both succeed.
> - **Other writes:** Persistent internal state changes shown are audited transactionally. Challenge creation and expired-challenge purging are explicitly documented exceptions; internal maintenance methods do not inherently require request replay rows.
> - **Constant-time comparisons:** Bootstrap-token digests use `subtle::ConstantTimeEq` on fixed-size arrays. Ordinary comparisons of public IDs, claim bytes and public hashes are not secret-comparison defects.
> - **SQL injection:** No input-interpolated SQL found. Values, including the VACUUM destination, are bound parameters; the URI issue above is separate.
> - **Audit cryptography:** Domain separation, exact-byte hashing, sequence continuity, predecessor links and checkpoint matching are correctly implemented. Uncheckpointed tail removal and complete chain rewriting are acknowledged design limits.
> - **Snapshot consistency:** VACUUM INTO provides a consistent logical database snapshot, including committed WAL state; no source-WAL-copy omission found.
> - **Caller boundary:** Signature verification, binding supplied mutation arguments to signed bytes, mandatory operation IDs, node binding for apply requests, body limits and the fixed challenge cap remain caller obligations. The supplied crate alone cannot establish that those obligations are met.

Counts as ranked by the reviewer: **2 high, 7 medium, 4 low** (13 findings).

## Part B: `stratum-signer`, reviewer's findings, verbatim

> I’ll review the filesystem races and purpose checks, and check the `age::pq` source for version-dependent parsing and buffer behaviour.
>
> I’m applying the security-testing skill’s source-verification guidance. The main issue so far is that file checks never establish trust in the state directory; publication also looks up the temporary file by pathname after closing it.
>
> The purpose checks are strict: neither event type can pass the other’s verifier, and duplicate or extended tags are rejected. The decrypted-size limit also does not create a truncation bypass: an accepted payload must reach authenticated EOF. I’m checking crash durability and library-managed secret buffers next.
>
> The main weaknesses are filesystem custody and crash recovery. I found no cross-purpose signature acceptance or authenticated-truncation bypass.
>
> This is a static review of the supplied code. Dependency-specific observations below use released `age 0.13.0`; the actual lockfile and sibling crate were unavailable.
>
> 1. **High — Untrusted and unpinned state directory permits key substitution.**
>    **File/functions:** `keystore.rs`: `read`, `check_metadata`, `create_exclusive`.
>
>    **Defect:** Nothing checks the state directory’s ownership, permissions or symlink status. Every operation resolves its pathname again, including the final directory sync. File ownership is also unchecked; mode `0600` alone does not establish trust.
>
>    **Scenario:** Another user with write access to the directory—or a replaceable ancestor—renames the legitimate directory and substitutes another. Creation, linking and syncing can operate on different directories. `create_or_load` can adopt an attacker-selected key where access permissions permit it. `load_expecting` detects a different DID but cannot prevent denial of service.
>
>    **Fix:** Open and retain a trusted directory descriptor, validate ownership and permissions, and use descriptor-relative operations throughout. Resolve from a trusted ancestor with appropriate `openat2` restrictions or component-by-component checks. Check key-file ownership as well. Ordinary Unix permissions cannot isolate mutually hostile processes sharing the service UID.
>
> 2. **High — Publication can link a replacement temporary file.**
>    **File/function:** `keystore.rs`: `create_exclusive`.
>
>    **Defect:** After writing and syncing the temporary file, the code closes it and passes its pathname to `hard_link`. That pathname is no longer tied to the inode containing `material`.
>
>    **Scenario:** A process able to modify directory entries observes the temporary filename, removes it and installs its own regular file or symlink before `hard_link`. Publication succeeds, while the returned `NodeSigner` still holds the original key. The persisted key can therefore differ from the successfully returned signer.
>
>    **Fix:** Establish directory exclusivity as above. Prefer publishing the held inode using an appropriate Linux descriptor-based mechanism, such as a supported `O_TMPFILE`/`linkat` design. Merely adding another pathname metadata check leaves a race.
>
> 3. **Medium — Metadata checks happen too late to prevent dangerous opens.**
>    **File/function:** `keystore.rs`: `read`.
>
>    **Defect:** `File::open` follows symlinks and can block before the subsequent inode comparison. The comparison prevents accepting most substituted files, but does not prevent opening them.
>
>    **Scenario:** After `symlink_metadata` reports a regular file, a directory writer replaces it with a FIFO. The controller blocks indefinitely opening it. A replacement symlink pointing to the original inode also passes the device/inode comparison, contradicting the claimed symlink refusal.
>
>    **Fix:** Open relative to the trusted directory descriptor with `O_NOFOLLOW | O_NONBLOCK`, then validate the descriptor with `fstat` before reading. Apply equivalent restrictions to directory resolution.
>
> 4. **Medium — Restrictive umask can produce a successfully installed but unreadable key.**
>    **File/function:** `keystore.rs`: `create_exclusive`.
>
>    **Defect:** `.mode(0o600)` is filtered by umask. The code never ensures the resulting inode has owner-read permission.
>
>    **Scenario:** With umask `0400` or `0777`, creation can produce mode `0200` or `0000`. Writing through the already-open descriptor succeeds, and the signer is returned successfully. After restart, the service cannot load its key.
>
>    **Fix:** Set exact permissions through the newly created file descriptor before syncing and publishing; verify them. Avoid changing the process-global umask. The current creation mode does correctly prevent umask from *adding* group/world access.
>
> 5. **Medium — A reader can acknowledge a key before its directory entry is durable.**
>    **File/functions:** `signer.rs`: `NodeSigner::create_or_load`, `load_expecting`; `keystore.rs`: `read`, `create_exclusive`.
>
>    **Defect:** The creator syncs the directory after publication, but readers return without ensuring that publication has become durable.
>
>    **Scenario:** Process A links `node-key` and pauses before directory sync. Process B loads it and successfully returns, allowing the controller to record or advertise its DID. Power fails before A’s sync. The directory entry can disappear despite B’s successful operation.
>
>    **Fix:** Coordinate readers and creators through a publication lock, or ensure the pinned directory is synced before accepting a potentially newly published key. Also distinguish failures after publication from failures that leave no installed key: a directory-sync error currently returns an ordinary error even though `node-key` may already exist.
>
> 6. **Medium — The plaintext bound does not bound unauthenticated header processing.**
>    **File/function:** `backup.rs`: `import_encrypted`.
>
>    **Defect:** The 513-byte read limit applies only after header parsing and identity processing. There is no ciphertext-size or recipient-count bound.
>
>    **Scenario:** A substituted backup contains a huge header or many PQ recipient stanzas. Parsing allocates and repeatedly processes attacker-controlled data; identity matching can perform many decapsulations before rejecting the file. The small plaintext limit provides no protection here. This behaviour is visible in the inspected [`age` header parser](https://docs.rs/crate/age/0.13.0/source/src/format.rs).
>
>    **Fix:** Reject oversized ciphertext before constructing the decryptor. Define a supported recipient maximum and derive a generous encrypted-size limit from it. Enforce the corresponding input limit before the caller buffers the whole upload.
>
> 7. **Low — Temporary-file cleanup has ownership and crash-recovery defects.**
>    **File/functions:** `keystore.rs`: `create_exclusive`, `TempFile::remove`, `TempFile::drop`.
>
>    **Defect:** The cleanup guard is armed before successful creation. Conversely, `remove` disarms it before successful unlink. Destructors cannot handle process termination or power loss, and no stale-file recovery exists.
>
>    **Scenario:** A failed `create_new` on an existing candidate causes the guard to unlink a file this invocation never created. An unlink failure receives no destructor retry. A crash after writing leaves a plaintext temporary key indefinitely; after successful linking, a surviving temporary hard link can retain the key even if `node-key` is later deleted.
>
>    **Fix:** Arm cleanup only after successful creation, retain cleanup responsibility until unlink succeeds, and use the pinned directory. Add coordinated, ownership-checked stale-file recovery that cannot remove another active writer’s file. An unnamed temporary inode avoids several of these cases.
>
> 8. **Low, dependency-dependent — Decryption can leave an unwiped allocation containing plaintext.**
>    **File/function:** `backup.rs`: `import_encrypted`, through `age`’s stream reader.
>
>    **Defect:** In the inspected dependency combination, AEAD decryption produces a `Vec`, truncates away the authentication tag, then converts the plaintext into `SecretSlice`. That conversion uses `into_boxed_slice`, which may shrink by reallocating. The old plaintext allocation is not guaranteed to be wiped. The application’s `Zeroizing` destination cannot wipe this earlier copy. See [`age` stream handling](https://docs.rs/crate/age/0.13.0/source/src/primitives/stream.rs), [`aead 0.6.1`](https://docs.rs/crate/aead/0.6.1/source/src/lib.rs) and [`secrecy 0.10.3`](https://docs.rs/crate/secrecy/0.10.3/source/src/lib.rs).
>
>    **Scenario:** An allocator moves the shrinking buffer, leaving key text in freed heap memory accessible through a later memory-disclosure defect.
>
>    **Fix:** Verify the actual dependency graph and use an upstream fix that retains a zeroising allocation or explicitly wipes the source allocation after copying. This is a limited secret-handling finding, not a claim that memory dumps or swap are covered by the contract.
>
> Things checked and found sound:
>
> - **Purpose separation:** Exact author, kind, domain, tag order, arity and count checks reject duplicate-domain ambiguity and manifest/proof substitution. Restore verification also requires empty content and the exact lowercase challenge encoding.
> - **Freshness boundary:** `created_at` is signed but not freshness-checked. No defect follows from the stated API: restore freshness explicitly belongs to unpredictable, single-use caller-managed challenges. Challenge length alone does not establish entropy. Manifest JSON semantics and rollback policy likewise require caller validation.
> - **Age API and authentication:** The recipient iterator, single-identity iterator, `new_buffered(&amp;[u8])`, and explicit writer `finish()` are appropriate. Successful bounded reads reach authenticated EOF; oversized inputs are rejected even if their remaining stream is not authenticated.
> - **Parsing and case:** Typed PQ parsing prevents classical, plugin or tagged-recipient substitution. In inspected `age 0.13.0`, canonical HRP case is enforced; the wrapper’s case-folded prefix checks do not make parsing case-insensitive because it passes the original string onward. Mixed-case strings are not silently repaired. See the [PQ parser and case tests](https://docs.rs/crate/age/0.13.0/source/src/native/pq.rs).
> - **Direct secret exposure:** No secret-bearing `Debug`, `Display` or error was found in the supplied implementations. Application-owned key, encoding, decoding and auxiliary-randomness buffers are zeroising. The caller still owns—and must manage—the original identity string.
> - **Format and ordinary publication:** Future keystore versions are refused; malformed hex and invalid scalars are rejected. With a stable trusted directory, exclusive creation, no-overwrite linking, file-before-directory sync ordering and concurrent-winner loading are sound.
> - **Core dumps and swap:** No protection is implemented, but these are explicitly outside the supplied secret-handling assurance; I have not counted their absence as a defect.

(Recording note: the string `new_buffered(&amp;[u8])` appears with `&amp;` exactly as the tool returned it.)

Counts as ranked by the reviewer: **2 high, 4 medium, 2 low** (8 findings).

---

## Part C: fixes for the round-1 findings, what was sent

The first attempt to send all of Part C in one consultation (task `k0ua475ee`) failed on the tool side (`timed out after 180s`) and returned nothing. I split it into narrower consultations. Two of those also timed out at 180 s with no answer (`kxe08eade`, the array editor; `kltvtiq2j`, the rest of config) and were re-sent in shorter form. Only the four answers below exist.

| Sub-part | Content sent | Consultation URN | Task id |
|---|---|---|---|
| C1 core | earlier findings P1.1 to P1.6, P2.1, P2.2 (condensed, neutral wording); unified diff of core `encoding.rs`, `event.rs`, `lib.rs`, `request.rs`, `schnorr.rs`, `secret.rs` (code hunks only; doc-only hunks removed); a description of the `claim.rs` doc change; core `lib.rs` in full (docs removed) | `urn:agentbox:activity:11ed64225dd5e2c5e18f61ad43d5ad9272d08739d3a20dd25886197b0738663c:sha256-12-bdce9ae5d092` | `kxwqzgwue` |
| C2 array editor | `edit_array` and its five helpers, in full, with the stated `toml_edit` decoration facts and policy; a short note on the size limits. The question was narrowed to defects only after the first attempt timed out, so **P3.2 and N3 were not given an explicit "fixed / not fixed" line by the reviewer**; its defect list is the answer | `urn:agentbox:activity:11ed64225dd5e2c5e18f61ad43d5ad9272d08739d3a20dd25886197b0738663c:sha256-12-310fac4e0036` | `k6m8lg8mm` |
| C3a recipient and IPv6 | `recipient.rs` in full (docs removed) and the `canonical_origin` IPv6 hunk. Narrowed to defects only, so P3.1 and P3.3 have no explicit status line; the reviewer reported none found | `urn:agentbox:activity:11ed64225dd5e2c5e18f61ad43d5ad9272d08739d3a20dd25886197b0738663c:sha256-12-5e5b0e2b4fb0` | `kxx4qjjfs` |
| C3b unseen config files | config `lib.rs`, `config.rs`, `error.rs`, `seed.rs` in full (docs removed) | `urn:agentbox:activity:11ed64225dd5e2c5e18f61ad43d5ad9272d08739d3a20dd25886197b0738663c:sha256-12-28788fe853cd` | (returned inline) |

What was **not** sent for Part C, and what that means:
- The fix reports (`docs/evidence/step-1/stratum-pod-*-review-fixes.md`) and the round-1 review text were **not** sent, so the reviewer judged from the diff and my neutral list of earlier findings. I did this on purpose so it would not anchor on the developer's claims.
- Core `claim.rs`, `did.rs`, `id.rs`: no code hunks changed, so no diff was sent (claim.rs: a one-paragraph description of the documentation change). Config `public.rs`, `value.rs`, `schema.rs` (text only), and the unchanged remainder of `document.rs`, `edit.rs` (apart from `edit_array` and its helpers, the `set_value` match, and the size-limit hunks, which were sent in C2 in code or description), `rules.rs`: not sent as whole files.
- Tests, Cargo manifests and READMEs: not sent.
- The core `error.rs`-equivalent files are in `request.rs`, `event.rs`, `secret.rs`; only their changed hunks were sent, so the reviewer said it could not confirm `#[non_exhaustive]` on other error enums.
- Config `lib.rs`, `config.rs`, `error.rs`, `seed.rs`, `recipient.rs` and core `lib.rs` were sent whole (docs removed). Nothing was truncated.
- The `N1` and `N2` notes were described to the reviewer in C3a/C3b only through the diff of `parse_toml`, which was in the first, failed C3 request and not in the re-sent narrower ones. **The reviewer therefore gave no assessment of N1 or N2.** I probed them myself (see checker notes).

### C1 core: reviewer's answer, verbatim

> I’ll check the dependency behaviour behind the signing and parsing changes, then distinguish confirmed defects from questions the omitted code leaves open.
>
> I’m using the security-testing skill’s evidence rules for this review. The visible method and empty-tag changes address the reported cases; the signing adapter and generic Serde compatibility need a closer dependency check.
>
> k256 0.14.0 makes exactly one 32-byte randomness draw, so the new adapter is compatible with it. The bech32 helper also checks the intended padding without applying witness-version rules. The main regression is in generic Serde support: requiring a map can reject events previously encoded as positional structs by binary formats.
>
> The shown changes address all eight earlier findings on the relevant paths. I found one generic-Serde compatibility regression and one deliberate source-breaking API change. **No high-severity defect is established by the supplied code.** Publication readiness remains partly unjudgeable because most public definitions and the manifest are absent.
>
> **1. Earlier findings**
>
> | Finding | Status | Evidence |
> |---|---|---|
> | **P1.1 — medium: method binding** | **Fixed** | `request.rs::verify_request` replaces `eq_ignore_ascii_case` with `method != expected.method`. `secret.rs::sign_request` puts `request.method` into the tag verbatim. A signature for `POST` no longer verifies against `post`. |
> | **P1.2 — medium: widening freshness** | **Fixed in the shown setter** | `request.rs::RequestPolicy::with_max_clock_skew` rejects durations exceeding 60 seconds using exact nanosecond comparison, including 60.5 seconds. Complete enforcement requires the omitted policy fields, other constructors/setters, and timestamp arithmetic in `verify_request`. |
> | **P1.3 — low: positional JSON arrays** | **Fixed** | Both `SignedEvent::from_json` and its `Deserialize` implementation now call `deserialize_object`, which requests a map and provides no sequence visitor. JSON arrays are rejected. A separate cross-format regression is described below. |
> | **P1.4 — low: empty tags** | **Fixed on both shown paths** | `secret.rs::sign_event` checks `event.has_empty_tag()` before signing; `event.rs::SignedEvent::from_raw` checks `raw.tags` before accepting the event. Both return `EmptyTag`. Other public construction paths cannot be audited from the excerpts. |
> | **P1.5 — low: silently discarded randomness** | **Fixed** | `schnorr.rs::AuxRand` refuses unexpected draws, records permanent refusal, and leaves the destination untouched. `finish` rejects even a backend-produced signature when the state is `Fresh` or `Refused`. |
> | **P1.6 — low: uppercase error message** | **Fixed** | `request.rs::VerifyRequestError::InvalidScheme` now displays `"invalid authorization scheme"`. |
> | **P2.1 — medium: non-zero bech32 padding** | **Fixed** | `encoding.rs::decode_bech32` checks decoded length, then calls `validate_segwit_padding`, mapping padding failure to `Bech32Error::Invalid`. |
> | **P2.2 — low: overstated claim checking** | **Fixed as described** | The supplied summary says `claim.rs::ClaimBody` now documents the complete acceptance procedure and explicitly describes `check` as partial. That resolves the documentation finding; the actual prose was not supplied for independent wording review. |
>
> **2. Ranked new findings and regressions**
>
> **Medium — generic deserialisation no longer accepts previously supported positional struct encodings.**
> Location: `event.rs::SignedEvent::deserialize`, `deserialize_object`.
>
> The JSON fix also changes the Serde data-model request from a derived struct to a map. These are different representations in formats such as bincode.
>
> Concrete failure: take a valid event, encode its seven `RawEvent` fields using bincode’s derived-struct representation, and deserialize as `SignedEvent`. Previously, `RawEvent::deserialize` could read those positional fields. Now, `deserialize_map` interprets the initial bytes as a map length and subsequent bytes as keys and values, resulting in an error rather than the event. Bincode’s struct and map deserialisers explicitly use different layouts. [Bincode source](https://docs.rs/bincode/1.3.3/src/bincode/de/mod.rs.html)
>
> The omitted `SignedEvent::serialize` body prevents confirming whether the crate’s own binary round-trip is also broken.
>
> Suggested fix: decide the supported format contract before publication. If binary compatibility is intended, retain derived-struct deserialisation for non-human-readable formats and enforce object-only deserialisation for JSON/human-readable formats. Test the supported formats explicitly; `is_human_readable` is a useful policy distinction, not a universal format detector. Otherwise, document the restriction and make serialization consistently map-based.
>
> **Medium — the clock-skew setter is source-breaking.**
> Location: `request.rs::RequestPolicy::with_max_clock_skew`.
>
> Its return type changes from `Self` to `Result&lt;Self, RequestPolicyError&gt;`.
>
> Concrete failure:
>
> ```rust
> let policy: RequestPolicy =
>     RequestPolicy::default().with_max_clock_skew(Duration::from_secs(30));
> ```
>
> Previously this compiled; now it does not. Chained calls and existing constant initialisers can also require migration.
>
> Suggested fix: retain the fallible API if this is the first release, and update every consumer and example before publication. If a compatible release is promised, introduce a separately named fallible setter and choose an explicit migration strategy. The security restriction itself is justified.
>
> **No further confirmed runtime regression in the supplied hunks.**
>
> In particular, refusing a signature after an unexpected RNG interaction is intentional enforcement of the auxiliary-randomness contract. It is not evidence that normal signing fails with the stated dependency version.
>
> **3. Public-API hazards before publication**
>
> **Low — `ZeroNonce` claims more diagnostic precision than the backend supplies; this is pre-existing.**
> Locations: `schnorr.rs::sign`, `finish`; `secret.rs::SignError::ZeroNonce`.
>
> `sign` discards the backend error with `.ok()`. After a successful draw, every backend failure becomes `ZeroNonce`.
>
> Concrete scenario: the derived nonce is non-zero but the resulting signature scalar `s` is zero. k256 rejects that result too, so callers receive `ZeroNonce` despite a non-zero nonce. A debug-build verification failure also takes this route. Retrying with fresh auxiliary bytes remains appropriate for the scalar-zero case, but the error name is inaccurate. [k256 0.14.0 signing source](https://docs.rs/crate/k256/0.14.0/source/src/schnorr/signing.rs)
>
> Suggested fix: before stabilising the API, use a documented retryable-signing-failure variant whose meaning matches the available evidence. Preserve the downstream retry contract when migrating. Do not describe all backend failures as proven zero nonces.
>
> **Low — the new error variant’s fields remain exhaustively matchable.**
> Location: `request.rs::RequestPolicyError::ClockSkewTooWide`.
>
> The enum-level `#[non_exhaustive]` permits future variants, but does not independently make this variant’s fields non-exhaustive.
>
> Concrete scenario: a downstream caller matches:
>
> ```rust
> RequestPolicyError::ClockSkewTooWide { requested, max } =&gt; { /* ... */ }
> ```
>
> Adding another field later breaks that caller, even with an outer wildcard arm.
>
> Suggested fix: add variant-level `#[non_exhaustive]` now if field growth is intended. Otherwise, consciously freeze the two-field shape. This is an API evolution choice, not a current functional bug.
>
> Other requested publication checks:
>
> - **Error-enum attributes:** `RequestPolicyError` and `SignError` are confirmed non-exhaustive. The declarations of `ParseEventError`, `VerifyRequestError`, `CheckClaimError`, `ParseClaimError`, `ParseDidError`, `ParseIdError`, and `ParseKeyError` are insufficiently shown. A `pub use` in `lib.rs` cannot establish their attributes. Adding `EmptyTag` would break exhaustive matches if `ParseEventError` was previously exhaustive.
> - **Dependency types:** the changed inherent API exposes `std::time::Duration`, not an external dependency type. No new k256, bech32, or RNG type leaks through the shown API. Serde trait implementations necessarily mention Serde traits and associated errors; clarify that these integrations are an exception if “no dependency types in public signatures” is literal. The remaining inherent signatures are missing.
> - **Public constants:** none is demonstrably inappropriate from its name alone. `HTTP_AUTH_KIND` and wire-version constants can reasonably be public. Determine whether `OPERATION_ID_MAX_LEN` is a stable protocol limit or an implementation detail; make it private before publication if the latter. Removing exports later is breaking, and changing accepted limits can break behaviour.
> - **Panics:** none is established in the added code. The omitted buffer-copy loop in `decode_bech32` must be checked for an overlength guard before indexing `out`; a 33-byte decoded payload must return an error rather than panic. The new post-loop length check alone cannot establish this.
> - **Unsafe code:** none appears in the supplied code. Full-crate compliance cannot be established from excerpts. `#![forbid(unsafe_code)]` would enforce the project’s rule for its own code.
> - **Docs and package compatibility:** the removed documentation, README, manifest, feature matrix and MSRV are unavailable. Those are required to check stale setter examples, claimed format support, dependency constraints and remaining misleading public documentation.
>
> The intended behavioural changes also deserve release notes: method case is now preserved and matched exactly; arrays, empty tags and non-canonical padding are rejected.
>
> **4. What I checked and found sound**
>
> - **Signing and retries:** k256 0.14.0’s `sign_prehash_with_rng` makes exactly one 32-byte `try_fill_bytes` call, then calls `sign_raw`. Thus the normal path reaches `Drawn`; successful signing returns `Ok`, and a zero-nonce failure still becomes `SignError::ZeroNonce`. The downstream retry-on-`ZeroNonce` contract survives this diff. Unexpected dependency draw patterns become fatal `AuxRandNotUsed` instead of silently substituting randomness. [k256 source](https://docs.rs/crate/k256/0.14.0/source/src/schnorr/signing.rs)
>
> - **JSON visitor:** `MapAccessDeserializer` forwards the derived struct request to the existing map visitor; it neither recursively invokes `ObjectOnly` nor buffers entries into a map that would erase duplicates. Consequently, derived duplicate-field checks and `deny_unknown_fields` remain effective for direct JSON parsing. A preconstructed `serde_json::Value` may already have lost duplicate-key information before this code receives it; that is not introduced here. [Serde source](https://docs.rs/serde/latest/src/serde/core/de/value.rs.html)
>
> - **Trailing data:** `SignedEvent::from_json` explicitly calls `deserializer.end()`, rejecting a second value or trailing garbage while allowing whitespace. Generic `Deserialize` correctly leaves whole-stream completion to its caller.
>
> - **Tags:** `tags: []` remains allowed; `tags: [[]]` is rejected. A tag containing an empty string is not an empty tag. The ordering changes error precedence for multiply-invalid events but does not create acceptance.
>
> - **Clock skew:** `as_nanos()` uses `u128`, so the comparison cannot overflow for a `Duration`; it is usable in a `const fn`. The setter accepts 59.9 seconds and rejects 60.000000001 seconds. If the omitted verifier uses `skew.as_secs()`, 59.9 seconds becomes 59 seconds and 0.9 becomes zero, as documented. Its actual rounding, boundary inclusivity and timestamp-overflow handling cannot be verified here.
>
> - **Exact method binding:** verbatim signing and exact verification agree. Neither method normalisation nor case-insensitive acceptance remains in the shown paths.
>
> - **Bech32 padding:** a 32-byte key occupies 52 five-bit symbols, with four zero padding bits. The helper checks those bits directly; it does not remove a witness version or apply witness-program rules. Valid canonical npub/nsec encodings are therefore not rejected by this addition. Checking length first and mapping padding errors to `Invalid` is sound; mutating the private output buffer before returning an error is not itself an acceptance bug. [bech32 0.12.0 source](https://docs.rs/crate/bech32/0.12.0/source/src/primitives/decode.rs)
>
> This was source review of every supplied hunk plus the relevant upstream implementations. I did not compile the crate or run its tests; the reported vector results remain supplied evidence.

(Recording note: `Result&lt;Self, RequestPolicyError&gt;` and `=&gt;` appear with HTML entities exactly as the tool returned them.)

Counts as ranked by the reviewer for C1: **0 high, 2 medium, 2 low** (plus a list of limits it could not judge). Status of earlier findings per the reviewer: all eight fixed.

### C2 array editor: reviewer's answer, verbatim

> I’ll check the decoration handling against the pinned crate and test concrete edge cases.
>
> I’m using the Rust development skill to run a small reproduction harness, including checks for comment loss and invalid output.
>
> The harness confirms comment duplication when filling an empty array, and comment misattachment when removing an element eliminates a newline. The cases tested so far still produce valid TOML, so reparsing would not catch those defects.
>
> Verified with `toml_edit 0.25.21` and `similar 2.7.0`; the stated decoration facts are correct. Below, `\n` and `\t` represent literal newline and tab characters.
>
> **High: none found.** No indexing/slicing panic, invalid TOML, or swallowed values demonstrated.
>
> **Medium**
>
> 1. **Filling an empty array duplicates its comments.**
>    - Input: `a = [ # opening\n # closing\n]\n`
>    - New list: `["X"]`
>    - Produced: `a = [ # opening\n "X"\n # closing\n # opening\n # closing\n]\n`
>    - `clear()` preserves `trailing()`. The no-trailing-comma branch copies those comments into the last suffix without clearing the original trailing text.
>
> 2. **Deleting an element can attach surviving comments to the wrong element.**
>    - Input: `a = ["A", "B",\n# C head\n"C",\n]\n`
>    - New list: `["A", "C"]`
>    - Produced: `a = ["A",# C head\n"C",\n]\n`
>    - C’s preceding comment becomes A’s same-line comment because A’s saved tail contains no newline. A subsequent edit can consequently remove it with A.
>    - The same defect affects closing comments: input `a = ["A", "B", # bb\n# closing\n]\n`, edited to `["A"]`, produces `a = ["A",# closing\n]\n`.
>
> 3. **Reordering values loses comments on moved elements.**
>    - Input: `a = [\n "A", # aa\n "B", # bb\n]\n`
>    - New list: `["B", "A"]`
>    - Produced: `a = [\n "B",\n "A", # aa\n]\n`
>    - B remains in the requested list, but its comment disappears: Myers represents its move as deletion/insertion, and only `Equal` elements retain decoration. Duplicate matching does not resolve this limitation.
>
> 4. **Clearing can discard every comment**, contrary to the stated “clearing keeps a comment” policy.
>    - Input: `a = [\n "A", # only comment\n]\n`
>    - New list: `[]`
>    - Produced: `a = []\n`
>    - All element heads/tails are discarded; only opening and closing decoration survives.
>
> **Low**
>
> 5. **An unchanged list changes existing spacing and tabs.**
>    - Input: `a = [ "A",\t"B" ]\n`
>    - New list: `["A", "B"]`
>    - Produced: `a = ["A", "B" ]\n`
>    - Blank single-line heads are replaced with positional defaults, so an otherwise unchanged edit creates formatting churn.
>
> **Nit: none.**
>
> CPU/memory: the 256 KiB checks do **not** bound execution time or peak allocation; the replacement list and repeated indentation are allocated before the output-size check.
> Myers: **yes for the tested 2.7 implementation**—`O((N+M)D)` time can be quadratic, with `O(N+M)` diff workspace and no deadline here; the unspecified `similar` version matters.

Counts as ranked by the reviewer for C2: **0 high, 4 medium, 1 low.**

### C3a recipient and IPv6: reviewer's answer, verbatim

> I’ll check the bech32 0.12.0 source and Rust’s IPv6 formatting behaviour against the stated requirements.
>
> I’m using the Rust development skill to compile a small reproduction against the pinned dependency.
>
> The code compiles against bech32 0.12.0, and its parser uses the same last-`1` split. The caller also stops at the first invalid entry, so it cannot run checksum validation on thousands of oversized entries in one call. I’m finishing the padding and IPv6 checks.
>
> High: none.
> Medium: none.
> Low: none.
> Nit: none.
>
> Verified against bech32 **0.12.0**, including a compiled reproduction:
>
> - `Bech32Long` supplies every required trait item. `usize::MAX` works here; a valid **1959-character** recipient passes.
> - Both parsers split at the last ASCII `1`. Other HRP characters cannot bypass the exact HRP comparison; the library’s HRP restrictions permit `age1pq`.
> - Uppercase and mixed-case PQ strings return `NotLowercase`. No false accepts, false rejects, panics or entry-value disclosure found.
> - Wrong-length data with non-zero padding returns `Padding` before `Length`; five or more leftover bits return `Length`. Both reject correctly; no required error precedence was specified.
> - Oversized input costs linear time and constant auxiliary space. The caller stops at the first failure, so thousands of oversized entries do not all undergo validation.
>
> For IPv6, no canonical-origin regression found: `https://[::ffff:1.2.3.4]` passes because Rust preserves that dotted-decimal mapped form. `https://[::ffff:102:304]` is rejected as non-canonical. Zone identifiers such as `fe80::1%eth0` fail parsing **both before and after** this change. No non-canonical host spelling found that survives the equality check. See [Rust’s IPv6 implementation](https://doc.rust-lang.org/src/core/net/ip_addr.rs.html).

Counts as ranked by the reviewer for C3a: **none found.**

### C3b unseen config files: reviewer's answer, verbatim

> I’ll check the supplied code against the contract and distinguish confirmed defects from risks that depend on omitted code.
>
> **High:** None demonstrated in the supplied code.
>
> **Medium:** None demonstrated in the supplied code.
>
> **Low**
>
> - **`error.rs` — `ValidationErrors::from_non_empty`:** The non-empty invariant disappears in release builds. An internal caller passing `vec![]` produces an error displaying `invalid configuration (0 errors)` and serialising as `[]`; debug builds panic instead. Require a first error plus optional remaining errors, or return `Option<Self>` for an arbitrary vector. No external bypass is shown.
> - **`config.rs` — `Lookup::u32`:** Negative integers and integers above `u32::MAX` report `WrongType`, although their type is correct. This misclassifies failures for consumers matching `ValidationErrorKind`. Separate integer extraction from conversion; return `OutOfRange` for conversion failures.
> - **`config.rs` — `Lookup::get`:** A short values slice reports “field is not in the schema” even when the field exists. Internal schema/value misalignment therefore gets a misleading `UnknownKey` diagnosis. Separate schema lookup failure from missing indexed data.
>
> **Nit:** None.
>
> **Public-API decisions before publishing**
>
> - **`lib.rs` — `Value` re-export:** This publishes the library’s value representation. Removing it or changing variant payloads later breaks consumers. If extensibility is intended, make the enum non-exhaustive before release; if it is internal machinery, remove the export and revise public signatures exposing it. Its actual declaration was not supplied.
> - **`lib.rs` — `MAX_DOCUMENT_BYTES`:** Publishing this constant commits to its name and type and permits use in downstream const expressions. Keep it only if the limit is intentionally public policy; otherwise expose a query function. Changing its value also changes accepted-input behaviour.
> - **`error.rs` — `Serialize` implementations:** These expose Serde traits and associated dependency types. Under a *literal* “no dependency types in public signatures” contract, this needs an explicit Serde exception or removal. Serialised field names and enum spellings also become compatibility commitments.
> - **`error.rs` — error constructors:** Keeping `ValidationError` and `ValidationErrors` construction crate-internal is legitimate encapsulation, not a defect. Add public construction only if consumers need custom validation, preserving invariants. No supplied public trait requires sealing.
>
> **Checks that do not justify findings**
>
> `Config`’s derived `Debug` respects `SecretRef`’s redaction; age recipients are public keys. `SecretRef::as_str` deliberately exposes a reference name and does not itself leak it through diagnostics. No public validated-configuration bypass or input-triggered panic is established here. Both shown error enums are non-exhaustive, and all shown error types automatically implement `Send + Sync`.
>
> `ValidationError` passes its path and message unchanged into `Debug`, `Display` and serialisation. Thus secrecy and lowercase wording depend on omitted error-producing callers; sanitisation cannot be verified here. Structured changes are likewise outside the supplied code.
>
> `push_comment` safely handles newlines and `#`: whitespace is split and every output line starts with `#`. Seed validity still depends on omitted schema identifiers, defaults, canonical escaping and total output size. A parse-and-validate round-trip test should enforce the guarantee. No actual invalid seed or misleading removed doc comment can be established from these excerpts.

Counts as ranked by the reviewer for C3b: **0 high, 0 medium, 3 low**, plus four public-API decisions.

## Counts by severity as ranked by the reviewer

| Part | High | Medium | Low | Notes |
|---|---|---|---|---|
| A store | 2 | 7 | 4 | 13 findings |
| B signer | 2 | 4 | 2 | 8 findings |
| C1 core fixes | 0 | 2 | 2 | all eight earlier findings reported fixed |
| C2 array editor | 0 | 4 | 1 | P3.2 reopened in part |
| C3a recipient/IPv6 | 0 | 0 | 0 | |
| C3b unseen config files | 0 | 0 | 3 | plus four public-API decisions |
| **Part C total** | **0** | **6** | **6** | |

---

# Checker notes

Method: I re-read the code at `c1f6908` and wrote throwaway probes in a crate under the scratchpad directory (`probe2/`), which depends on `stratum-store`, `stratum-signer`, `stratum-node-core` and `stratum-node-config` by path and has its own `[workspace]` and lock file. Nothing inside the repository was edited except this file. Verdict words: **confirmed** (reproduced by a probe, or the quoted code makes it true), **confirmed by reading** (the code says so but I did not exercise it; usually a race or a deployment condition), **not confirmed**, **could not tell**. "Severity view" is my own and is only given where I differ from the reviewer.

The probe results quoted come from the final runs of `probe2`. Where a probe was edited between runs, the output quoted is from the run that contains that case.

## Part A

| # | Finding | Verdict | Evidence |
|---|---|---|---|
| A1 | Snapshot destination replaceable after `create_new` | **Confirmed by reading**; race not exercised | `store.rs` `snapshot_into`: `match OpenOptions::new().write(true).create_new(true).open(dest) { Ok(file) => drop(file), ...}` then `self.write_snapshot(dest, text)` which does `VACUUM INTO ?1` by path, then `Connection::open(dest)`, then `OpenOptions::new().read(true).open(dest)`. The path is looked up three more times and the handle is dropped. Exploiting it needs write access to the destination directory. Severity view: medium unless the backup layer leaves the staging directory writable by others; the reviewer's own qualification says the same. |
| A2 | File modes depend on ambient umask | **Confirmed** | Probe under `umask 022`: `A2 umask022: db mode 0644 snapshot mode 0644`. No mode is set in `schema.rs open_read_write` or `store.rs snapshot_into`. Whether it matters depends on the mode of the state directory, which is the caller's. Severity view: medium for a library, high only if the controller fails to create a `0700` state directory. |
| A3 | `file:` URI destination diverges between `OpenOptions` and SQLite | **Confirmed** | Probe, working directory a scratch directory, `snapshot_into("file:actual.db")`: `A3 result Ok(())`, `A3 file:actual.db: exists=true len=Some(0)`, `A3 actual.db: exists=true len=Some(57344)`. The empty literal file is what gets `sync_all`; the snapshot went to `actual.db`. An absolute `file:/…` path fails with an I/O error instead (probe earlier in the run), so the trap needs a relative or non-directory-prefixed name. |
| A4 | Failure cleanup deletes sidecars it did not create | **Confirmed** | Probe: pre-created `snap3.db-wal` (content `pre-existing sidecar`), then a failing `snapshot_into(snap3.db)` from a read-only handle: `A4 pre-existing snap3.db-wal survives failure=false`. Code: the `for suffix in ["-wal", "-shm", "-journal"]` loop in `snapshot_into` calls `fs::remove_file` unconditionally. |
| A5 | Operation-ID replay ignores the stored `action` | **Confirmed by reading** | `mutation.rs check`: `let same_actor = ...; let same_body = match (digest, mutation.request_sha256) {...}; if same_actor && same_body { Ok(ReplayCheck::Replayed(...)) } else { Err(Conflict) }`. The `action` column is written in `record` and selected nowhere in `check` (`SELECT actor, request_sha256, status, response FROM request WHERE operation_id = ?1`). Practical reach depends on whether two endpoints accept byte-identical bodies. |
| A6 | `record_operation` cannot make an external effect atomic | **Confirmed by reading**, a limitation rather than a code bug | `store.rs record_operation` writes audit and replay row in one transaction; nothing in the crate tracks the effect. The doc says "an administrator operation whose effect lies outside the store". Whether the controller handles the crash windows is outside this crate. |
| A7 | Audit-encoding version not checked at open | **Confirmed** | Probe: set `audit_encoding_version = 2`, then `Store::open`: `A7 open with audit_encoding_version=2: Ok(())`. `schema.rs probe` reads only `schema_version`. |
| A8 | "Fresh" detection adopts foreign databases | **Confirmed** (both cases) | Probe: a file holding only `CREATE TABLE sqliteX(a)` with `application_id=1234`: `A8 open foreign db with table sqliteX: Ok(())`. An empty file with `application_id=4321`, `user_version=7`: `A8b open empty db with foreign application_id: Ok(())`. Code: `SELECT count(*) FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'` (`_` is a wildcard) and no `application_id` check in the `!has_meta` branch. |
| A9 | Snapshot not crash-safe publication | **Confirmed by reading** | The destination exists (empty) before `VACUUM INTO` runs; cleanup runs only on a returned error; the sync is `file.sync_all()` on the file, none on the directory. A process kill mid-vacuum leaves a file that the next call refuses with `DestinationExists`. The contract says the backup layer builds in a staging directory, which would cover it. |
| A10 | Verification skips semantic checks; public append accepts the genesis action | **Confirmed** | Probe: `st.append_audit(now, Actor::Operator, "store.genesis", ...)` returned `A10 append_audit(store.genesis) ok seq 2`; `A10 node field of that record: None; verify_audit ok=true`. `validate_action` allows the string, and `append` sets `node = None` whenever `action == action::GENESIS`. Effect: a record with a null `node` at a later sequence. Verification still passes, as the reviewer said. |
| A11 | Re-signed retries not recorded under their event ID | **Confirmed by reading** | `mutation.rs check` returns `Replayed` from the operation-ID branch without any insert. `stored_response(new_event_id)` would then be `None`. Low impact, as the reviewer says. |
| A12 | Snapshot from a read-only handle fails after reserving the destination | **Confirmed** | Probe: `A12 read-only snapshot: Err("database error"); dest left behind=false`. It fails (the destination is created, then removed by cleanup), so the behaviour is a documented-nowhere failure, not a leak. |
| A13 | `journal_mode` result discarded | **Confirmed by reading**; effect **could not tell** | `store.rs write_snapshot`: `let _mode: String = copy.pragma_update_and_check(None, "journal_mode", "delete", |row| row.get(0))?;`. I did not find an input that makes SQLite answer something other than `delete`. |

Reviewer's "sound" statements for A that I spot-checked: the `BEGIN IMMEDIATE` transaction on every write (`store.rs write`: `transaction_with_behavior(TransactionBehavior::Immediate)`), the constant-time comparison of token digests (`stored.ct_eq(presented.as_bytes())`), and the absence of interpolated SQL (every statement text is a literal; destination and values are bound with `params!`). I did not independently test claim and apply races beyond reading.

## Part B

| # | Finding | Verdict | Evidence |
|---|---|---|---|
| B1 | State directory not validated or pinned | **Confirmed** | Probe: `B1 create_or_load in 0777 dir: Ok(())`; symlinked state directory: `B1b create_or_load via symlinked state dir: Ok(()); key landed in target: true`. `keystore.rs` never calls `metadata` on `state_dir`; every operation re-resolves `state_dir.join(...)`. The docs claim "refuses a symlink" for the key file only. Severity view: depends on how the controller creates the volume; an attacker needs write access to the directory or an ancestor. |
| B2 | Temporary file linked by path after it is closed | **Confirmed by reading**; race not exercised | `create_exclusive`: `drop(file);` then `fs::hard_link(&temp.path, &final_path)`. Needs a process with write access to the directory. |
| B3 | `File::open` follows symlinks and can block on a FIFO | **Confirmed by reading** for the open; the **swap scenarios were not exercised** | `read`: `File::open(&path)` with no flags. Probe: a symlink already in place is refused (`B3 symlink at path: Err("keystore path is a symbolic link")`), so it needs a swap in the window between `symlink_metadata` and `open`. The reviewer's second scenario (replacement symlink to the original inode passes the device/inode comparison) is **could not tell** without a race harness; it is plausible from the code. |
| B4 | Restrictive umask installs an unreadable key | **Confirmed** | Probe (state directory created first under normal umask, then umask changed): `B4 umask 0400: first Ok(()); file mode Some("0200"); reload Err("opening the keystore at …/node-key")`. For umask `0277` and `0377` the mode was `0400` and reload worked. So the failure needs a umask that removes owner read. |
| B5 | A reader can return before the creator syncs the directory; sync error after publication | **Confirmed by reading** | `read` has no directory sync; `create_exclusive` syncs the directory only after `hard_link` and `temp.remove()`. The error path: `File::open(state_dir).and_then(|dir| dir.sync_all()).map_err(...)? ` returns `Err` after the key is already linked. An earlier version of my probe hit exactly that by accident: with a state directory of mode `0300` (made by umask `0400`), `create_or_load` returned an error although `node-key` existed with mode `0200`. |
| B6 | No bound on ciphertext or recipient count before header parsing | **Confirmed by reading** | `backup.rs import_encrypted` calls `age::Decryptor::new_buffered(ciphertext)` on the whole slice with no length check; `read_bounded` applies only to the decrypted stream. Cost not measured. |
| B7 | Temp-file guard ownership and crash recovery | **Confirmed by reading**; the reviewer's concrete "unlinks a file it never created" scenario is **not realistic** | `TempFile { ..., armed: true }` is built before `create_new`, so a failed creation would unlink the path. The name is `.node-key.tmp-<pid>-<16 hex digits of getrandom>`, so a collision with a file the invocation did not create is negligible. `remove` sets `armed = false` before `remove_file`, so an unlink failure leaves the temp hard link (holding the key) behind with no retry: that part is true. No stale-temp recovery exists: true, by reading. |
| B8 | `age` stream decryption leaves an unwiped allocation | **Confirmed by reading** the code path; effect **could not tell** | `age-0.13.0/src/primitives/stream.rs`: `.decrypt(&self.nonce.to_bytes().into(), chunk).map(SecretSlice::from)`; `secrecy-0.10.3/src/lib.rs`: `fn from(vec: Vec<S>) -> Self { Self::from(vec.into_boxed_slice()) }`. `into_boxed_slice` may reallocate when capacity exceeds length. I did not observe a reallocation. The reviewer used the same files. |

Reviewer's "sound" statements for B that I checked by reading: `check_envelope` requires author, kind and `tags().first()` equal to exactly `["d", domain]`; `verify_backup_manifest` additionally requires `tags().len() == 1`; `verify_restore_proof` requires exactly two tags with the second `["challenge", hex(challenge)]` and empty content. A restore proof therefore cannot pass as a manifest (second tag) nor the reverse (tag count). I did not run a cross-purpose probe.

## Part C

### C1 core

| Item | Reviewer's verdict | My check |
|---|---|---|
| P1.1 | Fixed | **Confirmed fixed.** Code: `if method != expected.method {`. Fix report's tests also cover it; I did not re-run them. |
| P1.2 | Fixed in the shown setter | **Confirmed fixed.** Probe: `skew 60s+1ns: Err("clock skew 60.000000001s is wider than the 60s the profile allows")`; `skew 59.9s ok: true`. |
| P1.3 | Fixed | **Confirmed fixed for JSON.** Probe: `positional array: Err("malformed event json")`; the object form: `object ok: Ok(())`. |
| P1.4 | Fixed | **Confirmed fixed on the signing path.** Probe: `empty tag sign: Err("event has an empty tag")`. The parsing path was **not probed**; the code `if has_empty_tag(&raw.tags) { return Err(ParseEventError::EmptyTag); }` in `from_raw` is on the one route every parse takes. |
| P1.5 | Fixed | **Confirmed by reading** the quoted `finish` and `AuxRand` code. k256 0.14.0 `sign_prehash_with_rng` makes one `try_fill_bytes` into a 32-byte array and then `sign_raw` (read in the registry source), which matches the reviewer's compatibility claim. |
| P1.6 | Fixed | **Confirmed by reading**: `#[error("invalid authorization scheme")]`. |
| P2.1 | Fixed | **Confirmed fixed.** Probe: canonical `…vqpkge6d` gives `Ok(())`; the alias `…vpuquv8l` gives `Err("invalid bech32 public key")`. |
| P2.2 | Fixed (documentation) | **Confirmed fixed.** `claim.rs` has `# Accepting a claim`: "[`ClaimBody::check`] is only one step, and on its own it proves nothing about where a body came from … A client can write a body of its own with any nonce, a later expiry, another base revision or another configuration digest, sign it, and it will pass `check`", then five numbered steps (verify request and payload hash; parse the same bytes; look up the issued challenge by nonce and compare bytes; call `check`; consume the challenge and commit in one transaction). `check`'s own doc links to it. |
| New: cross-format regression of `SignedEvent: Deserialize` | Medium | **Confirmed by reading.** `deserialize_object` calls `deserializer.deserialize_map(ObjectOnly)` and `ObjectOnly` implements `visit_map` only. The developer's own fix report lists this as a behaviour change ("Formats that write structs as bare sequences (bincode, postcard) can no longer read an event back") and says no workspace crate uses such a format. So the reviewer's finding is a known, documented trade-off; I did not test bincode. |
| New: `with_max_clock_skew` signature change is source-breaking | Medium | **Confirmed.** `-> Result<Self, RequestPolicyError>`. Release-note matter only; the crate is unpublished. |
| Low: `ZeroNonce` covers any post-draw backend failure | Low | **Confirmed.** k256 `signing.rs` `sign_raw`: `let s = NonZeroScalar::new(s).into_option().ok_or_else(Error::new)?;` and, in debug builds, `self.verifying_key.verify_prehash(msg, &sig)?`; `schnorr.rs sign` does `.ok()`, so `finish(Drawn, None)` returns `ZeroNonce` for all of them. Probability negligible. |
| Low: `ClockSkewTooWide` fields not variant-level `non_exhaustive` | Low | **Confirmed by reading** (diff shows `#[non_exhaustive]` on the enum only). |

### C2 array editor (P3.2 and N3)

All five reviewer cases were run through the public `preview` API on a full seed document with the `age_recipients` line replaced by the array under test (real post-quantum recipients from `tests/data/age-pq-recipients.txt`, shown as `%A` to `%D`). `errors: 0` in every case: the output is valid TOML and validates, so `preview` does not catch these.

| # | Finding | Verdict | Probe output (escapes written as `\n`, `\t`) |
|---|---|---|---|
| C2.1 | Filling an empty array duplicates comments | **Confirmed** | in `[ # opening\n # closing\n]`, to `["%A"]`: out `age_recipients = [ # opening\n "%A"\n # closing\n # opening\n # closing\n]`. Both comments appear twice. |
| C2.2 | Deleting an element attaches a comment to the wrong element | **Confirmed** (both examples) | in `["%A", "%B",\n# C head\n"%C",\n]` to `["%A", "%C"]`: out `["%A",# C head\n"%C",\n]`. In `["%A", "%B", # bb\n# closing\n]` to `["%A"]`: out `["%A",# closing\n]`. A comment that stood on its own line now sits on A's line. |
| C2.3 | Reordering drops the moved element's comment | **Confirmed** | in `[\n "%A", # aa\n "%B", # bb\n]` to `["%B","%A"]`: out `[\n "%B",\n "%A", # aa\n]`. `# bb` is gone. This follows from the stated policy ("replacing counts as removing and inserting"), so it is a policy gap rather than an accident, but the effect is silent comment loss. |
| C2.4 | Clearing drops every comment | **Confirmed** | in `[\n "%A", # only comment\n]` to `[]`: out `age_recipients = []`. The documented policy says clearing "keeps a comment"; the comment kept is only one belonging to the array itself, which this input had none of. Whether the policy text or the behaviour should change is the developer's call. |
| C2.5 | Unchanged list reformats spacing | **Not confirmed as stated; a nearby case is confirmed** | in `[ "%A",\t"%B" ]` to the identical list: out `[ "%A",\t"%B" ]` (unchanged, because `preview` leaves the text alone when nothing changes). The reviewer's output `["A", "B" ]` does not occur through `preview`. But a changed list does reformat: in `[ "%A",\t"%B" ]` to `["%A","%B","%C"]`: out `["%A", "%B", "%C" ]` (leading space and the tab replaced). That is documented policy ("single-line arrays: a survivor's whitespace-only prefix is re-derived"). |
| C2 resources | Size limit does not bound CPU or memory; Myers can be quadratic | **Could not tell** | Not measured. The limit check on `text.len()` runs after `doc.to_string()`, as quoted in the diff, so the edited text is built before it is refused. I did not run a large-array input. `similar` 2.7.0 is the version the reviewer names. |

N3 itself (the size bound exists): **confirmed.** Probe: `N3 oversize: invalid configuration (1 error); document is larger than the 262144-byte limit`. The earlier "no bound" note is addressed for `parse`; for `preview` I read the two checks in the diff but did not run them.

P3.2 as an earlier finding ("comments inside an edited array are lost"): **partly fixed.** Survivors keep their comments and a replace or insert in the middle behaves as documented, but cases C2.1 to C2.4 show duplication, misattachment and loss that the fix report's tests do not cover (its own seven plus four tests concern replace, insert, remove, clear with an outer comment, trailing comma, single line, `[`-line comment, same-line comment).

### C3 recipient, IPv6, unseen config files

| Item | Reviewer's verdict | My check |
|---|---|---|
| P3.1 | no defect found | **Confirmed fixed.** Probe through `preview`: `age1x` → `entry 1 must be a post-quantum age recipient beginning with "age1pq1"`; classical `TEST_PK` → `entry 1 is a classical age recipient; …`; uppercased valid PQ recipient → `entry 1 must be lowercase`; a valid PQ recipient → accepted; first 100 characters of one → `…bad bech32 checksum`. No message contains the entry. |
| P3.3 | no defect found | **Confirmed fixed.** Probe: `https://[ABCD::1]` and `https://[2001:0db8::1]` → `must write the ipv6 address in canonical lowercase form (rfc 5952)`; `https://[2001:db8::1]` and `https://[::ffff:1.2.3.4]` accepted. |
| N1 | not assessed | **Confirmed addressed by documentation only.** `edit.rs` has `# Serialisation and redaction` on `Change` ("`Serialize` writes the same shape back with the value **verbatim**, a secret reference included … Do not log or persist the serialised form where secret references must not appear; build a [`FieldChange`] list through [`preview`] instead") and on `Preview` ("The serialised `text` and `diff` show secret-reference values exactly as they appear in the TOML … `Debug` shows only the change list, the strictest class and the errors, never the text or diff"). Behaviour is unchanged, as the note allowed. |
| N2 | not assessed | **Confirmed fixed.** Probe, unterminated `secrets.pod_admin_key_ref` string containing `SECRETMARKER`: `N2: invalid configuration (1 error); invalid toml at line 3, column 42`. The marker does not appear. |
| `from_non_empty` invariant vanishes in release | Low | **Confirmed by reading** (`debug_assert!(!errors.is_empty(), ...)`). No public path constructs one with an empty list as far as I read; I did not search every caller. |
| `Lookup::u32` reports `WrongType` for out-of-range integers | Low | **Confirmed by reading**: `.as_integer().and_then(|i| u32::try_from(i).ok()).ok_or_else(|| Self::mismatch(path, "an integer between 0 and 4294967295"))` — the failure carries `WrongType` and an "expected an integer between 0 and 4294967295" message. In practice `rules` probably rejects out-of-range before `Config::from_values` runs; I did not check that order. |
| `Lookup::get` says "not in the schema" for a short slice | Low | **Confirmed by reading**: `schema().index_of(path).and_then(|i| self.0.get(i)).ok_or_else(|| ValidationError::at(UnknownKey, path, "field is not in the schema"))`. Reachable only through an internal mismatch. |
| `Value`, `MAX_DOCUMENT_BYTES`, Serde exposure, constructors | API decisions | **Could not tell** (design questions for the lead, not defects I can prove or disprove). The seed text does round-trip: probe `seed round-trips: Ok(())`. |

## Things I did not check

- The reviewer's "sound" claims for A and C that I did not probe: claim and apply races, snapshot consistency with WAL content, the Myers cost bound, the bech32 behaviour on mixed-case and wrong-length strings, and `ParseEventError`/`VerifyRequestError` `#[non_exhaustive]` attributes.
- Anything in the sibling crates `stratum-controller` and `stratum-node-cli`, as instructed.
- `cargo test` was not run on any repository crate; the probes exercise the library APIs directly.
- Both consultations A and B were sent with doc comments removed and formatting compacted (stated above). A reviewer remark that depended on a doc I removed would be a distortion; I found none.

## Severity summary of confirmed items (my reading, for the lead)

- Confirmed with a probe or by quoted code, and I would act on before Step 1 closes: A2/A3/A4/A7/A8/A10 (store hygiene, all cheap), B1/B4 (keystore directory trust and umask), C2.1 to C2.4 (array comment handling), and the C1 cross-format Serde regression only if binary formats are in scope.
- Confirmed by reading only, and depending on the deployment or on an attacker with directory write access: A1, A5, A6, A9, B2, B3, B5, B6, B7, B8.
- Not confirmed: C2.5 as written (the identical-list case does not reformat; a changed list does, by documented policy).
