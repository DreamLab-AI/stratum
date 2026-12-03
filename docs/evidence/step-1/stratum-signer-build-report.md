# stratum-signer build report (Step 1)

Crate: `crates/stratum-signer` (internal, `publish = false`, Unix only).
Carries E1.11, the secret-handling half of E1.12, the encrypted keystore and
signed manifest parts of E1.15, and the key-proof part of E1.16. Nothing is
committed.

## Public API

### Opening the keystore (three modes)

| Entry point | When | Behaviour |
|---|---|---|
| `NodeSigner::create_or_load(state_dir)` | No node DID recorded yet | Loads the key if present, else generates one. Concurrent callers on one empty directory all return the same single key. |
| `NodeSigner::load_expecting(state_dir, &DidNostr)` | Node DID recorded | `KeystoreError::Missing` if no file, `KeystoreError::KeyMismatch { expected, found }` if another key. Never creates or modifies anything. |
| `import_encrypted(ciphertext, &PqIdentity) -> StagedKey`, then `StagedKey::install_into(state_dir) -> NodeSigner` | Restore | Decrypts into memory only; `StagedKey::node_did()` can be compared with the manifest first. Install uses the same exclusive creation and returns `KeystoreError::AlreadyExists` rather than replace a keystore. |

Loading refuses a symlink (`Symlink`, including a dangling one, never
followed), a non-regular file (`NotRegularFile`), a mode wider than `0600`
(`InsecureMode { mode }`; `0400` is accepted), and a file swapped between
`lstat` and `open` (`ChangedDuringOpen`, by comparing device and inode).

### Purpose-specific signing

`NodeSigner` exposes `node_did()` and exactly two signing operations. There is
no general "sign an arbitrary event" method. Only constructors take a path.

| Operation | Kind | Tags (exact set) | Content | Verifier |
|---|---|---|---|---|
| `sign_backup_manifest(manifest_json, created_at)` | 30078 (NIP-78) | `["d","stratum/backup-manifest/v1"]` | manifest JSON | `verify_backup_manifest(&SignedEvent, &DidNostr) -> Result<&str, _>` |
| `sign_restore_proof(challenge, created_at)` | 30078 | `["d","stratum/restore-proof/v1"]`, `["challenge", <lowercase hex>]` | empty | `verify_restore_proof(&SignedEvent, &DidNostr, challenge) -> Result<(), _>` |

Verifiers are pure and need no key. They check the author, the kind, the
first tag (`d` domain) and the full tag set, so extra tags are refused. A
restore proof also needs empty content and the exact challenge.
`VerifyEventError` variants: `WrongSigner { expected, found }`,
`WrongKind { found }`, `WrongPurpose`, `ChallengeMismatch`. A restore proof
fails as a manifest, and a manifest fails as a restore proof, with
`WrongPurpose`.

Signing goes through `stratum_pod_core::NostrSecretKey::sign_event` (BIP-340
via `k256`). The 32 bytes of auxiliary randomness come from `getrandom` into a
`Zeroizing` buffer, with one retry on the negligible `ZeroNonce` case.
Challenges must be `MIN_CHALLENGE_LEN` (16) to `MAX_CHALLENGE_LEN` (256)
bytes; anything outside that range gives `SignError::ChallengeLength(len)`.

Public constants: `APP_DATA_KIND`, `BACKUP_MANIFEST_DOMAIN`,
`RESTORE_PROOF_DOMAIN`, `MIN_CHALLENGE_LEN`, `MAX_CHALLENGE_LEN`,
`KEYSTORE_FILE_NAME`, `KEYSTORE_FORMAT_VERSION`, `KEY_SUITE`,
`PQ_RECIPIENT_PREFIX`, `PQ_IDENTITY_PREFIX`.

### Encrypted export and import

- `PqRecipient`: `FromStr`, `Display`, `Clone`, `Eq`. Parsing is the only
  constructor and accepts only `age1pq1…`. Classical X25519 (`age1…`), tagged
  (`age1tag1…`, `age1tagpq1…`) and plugin (`age1<name>1…`) recipients give
  `ParseRecipientError::NotPostQuantum`; anything else gives `Invalid`. The
  prefix check ignores case. This is the validator for the config layer and
  CLI.
- `PqIdentity`: `FromStr` from `AGE-SECRET-KEY-PQ-1…`, `recipient()`. It is
  not `Clone`, has a redacted `Debug`, and the inner `age` key zeroises on
  drop (via x-wing's `DecapsulationKey`). A classical `AGE-SECRET-KEY-1…`
  gives `ParseIdentityError::NotPostQuantum`.
- `NodeSigner::export_encrypted(&[PqRecipient]) -> Result<Vec<u8>, ExportError>`:
  a binary `age` file of the keystore file content. An empty list gives
  `ExportError::NoRecipients` and encrypts nothing.
- `import_encrypted`: `ImportError::WrongIdentity` (age `NoMatchingKeys`),
  `Corrupt` (not an intact age file), or `Format(KeystoreFormatError)` (the
  decrypted content is not a keystore).

### Secret hygiene

`NodeSigner`, `StagedKey` and `PqIdentity` implement neither `Clone` nor
`Serialize`. `compile_fail` doctests prove the absence of `Clone`; the crate
has no `serde` dependency at all. `Debug` shows only the DID, or
`<redacted>` for the identity. Raw key bytes live in `Zeroizing<[u8; 32]>`
beside the core `NostrSecretKey`. Encoded keystore text, read buffers and
decrypted plaintext are `Zeroizing`. Bounded reads use a pre-allocated buffer
so `read_to_end` never reallocates and leaves a copy behind. No error variant
carries secret bytes; paths and DIDs are public.

## Keystore file format

File `node-key` in the caller's state directory, exactly two lines with a
trailing newline:

```
stratum-keystore v1 secp256k1-bip340
<64 lowercase hex digits>
```

- `KEYSTORE_FORMAT_VERSION = 1`. A higher version gives
  `KeystoreFormatError::UnsupportedVersion { found }`. Version 0, uppercase
  hex, a missing or extra newline, or a wrong length gives `Malformed`.
- A suite other than `secp256k1-bip340` gives `UnsupportedKeySuite`. A zero
  or out-of-range scalar gives `InvalidKey`.
- Files over 512 bytes are refused as `Malformed`.
- Creation steps:
  1. Draw 32 bytes from `getrandom`, redrawing up to 16 times while the
     value is out of range.
  2. Open a temporary `.node-key.tmp-<pid>-<16 random hex>` with
     `create_new` and mode `0600`; the mode is set at creation, never by a
     later chmod.
  3. Write it and `sync_all`.
  4. `hard_link` it to `node-key`; this fails if the name already exists.
  5. Remove the temporary (a drop guard also removes it on every error
     path) and `sync_all` the directory.

  The loser of a race gets `AlreadyExists` from the link and loads the
  winner's complete file.

## `age` API and features

- Version 0.13.0, `default-features = false`. **No features enabled**: not
  `legacy`, `plugin`, `armor` or `ssh`. No `[workspace.dependencies]` line
  was changed.
- Library calls:
  - `age::pq::Recipient` (`FromStr`, `Display`)
  - `age::pq::Identity` (`FromStr`, `to_public`)
  - `age::Encryptor::with_recipients`, `wrap_output`, `StreamWriter::finish`
  - `age::Decryptor::new_buffered`, `decrypt`
  - `age::DecryptError::NoMatchingKeys`
  - the `age::Recipient` and `age::Identity` traits
- Tests only: `age::pq::Identity::generate`, `age::encrypt`,
  `age::secrecy::ExposeSecret`.
- The API was read from the downloaded source (`age-0.13.0/src/native/pq.rs`,
  `protocol.rs`, `simple.rs`), not from memory.
- Crate `Cargo.toml` changes: dependencies `age`, `getrandom`, `hex`,
  `stratum-pod-core`, `thiserror`, `zeroize`; dev-dependencies `base64`,
  `bech32`, `tempfile`. All use `workspace = true`.

## Gate results (real workspace root)

| Gate | Result |
|---|---|
| `cargo fmt -p stratum-signer -- --check` | clean (exit 0) |
| `cargo clippy -p stratum-signer --all-targets -- -D warnings` | clean, no warnings |
| `cargo test -p stratum-signer` | 43 passed, 0 failed: unit 2, `tests/backup.rs` 11, `tests/keystore.rs` 12, `tests/secrets.rs` 4, `tests/signing.rs` 9, doctests 5 |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-signer --no-deps` | clean |
| `cargo tree -p stratum-signer -e normal --prefix none \| sort -u \| wc -l` | 205 |
| C compiler | Not needed. `cargo tree -p stratum-signer -e normal,build --prefix none \| grep -E '^(cc\|cmake\|pkg-config\|bindgen) v\|-sys v'` prints nothing. |
| MSRV | The newest `rust-version` declared anywhere in the dependency tree is 1.88 (sha2 0.11.3), within the workspace's 1.89. Not compiled with a 1.89 toolchain: rustup is not installed here. |

## Acceptance tests mapped to the brief

| Brief requirement | Test |
|---|---|
| Created file is 0600, reloads with same DID, no leftover temporary | `keystore::created_file_is_0600_and_reloads_with_the_same_did` |
| `load_expecting` with a missing file fails, creates nothing (listing asserted) | `keystore::load_expecting_missing_fails_and_creates_nothing` |
| `load_expecting` with a different key fails, changes nothing | `keystore::load_expecting_other_key_fails_and_changes_nothing` |
| Concurrent `create_or_load` yields one DID | `keystore::concurrent_create_or_load_yields_one_did` (16 threads behind a barrier, 5 rounds, directory holds exactly `node-key`) |
| Wide mode refused | `keystore::wide_modes_are_refused` (0640, 0604, 0644, 0700, 0666); `owner_read_only_is_accepted` (0400) |
| Symlink refused | `keystore::symlinked_keystore_is_refused`, `dangling_symlink_is_refused_not_followed` |
| Newer format version is a typed error | `keystore::newer_format_version_is_a_typed_error`, unit `decode_rejects_variants` |
| PQ age round trip (unconditional) | `backup::round_trip_with_fresh_pq_identity` (fresh `age::pq` identity; export, decrypt, same DID, installed file byte-identical); `multiple_recipients_each_decrypt` |
| Ciphertext has no key bytes (raw, hex, nsec, base64) | `backup::ciphertext_contains_no_key_encoding` (also every 8-byte raw window and every 16-digit hex window) |
| Non-PQ recipient and empty list refused | `backup::non_pq_recipients_are_refused`, `empty_recipient_list_is_refused`, `non_pq_identities_are_refused` |
| Wrong identity fails | `backup::wrong_identity_fails_to_decrypt`; also `tampered_or_garbage_ciphertext_is_corrupt`, `backup_of_a_non_keystore_is_a_format_error` |
| Restore over an existing keystore refused | `backup::install_over_existing_keystore_is_refused` |
| Manifest and restore-proof verify for the right DID, fail for another | `signing::manifest_verifies_for_the_node_did`, `manifest_fails_for_another_did`, `restore_proof_verifies_for_the_node_did_and_challenge`, `restore_proof_fails_for_another_did_or_challenge` |
| Purposes do not cross-verify | `signing::purposes_do_not_cross_verify`, `events_from_the_same_key_with_other_shapes_are_refused` |
| `Debug` of every secret type has no key bytes | `secrets::node_signer_debug_is_redacted`, `staged_key_and_identity_debug_are_redacted` |
| No secret bytes in errors | `secrets::error_paths_do_not_leak_key_bytes`, `identity_parse_errors_do_not_echo_input` |

The ciphertext tests also assert that every key-carrying stanza in the age
header is `mlkem768x25519`, one per recipient. This anticipates D14's Step 2
acceptance item.

## Departures from the brief, and why

- **Both purposes use kind 30078.** They are separated by the `d` domain plus
  an exact tag-set check. Kind 22242 (NIP-42 relay auth) and 27235 (NIP-98)
  were avoided because a restore proof could otherwise be replayed as relay
  or HTTP authentication.
- **Challenge length is bounded to 16–256 bytes.** This stops trivially
  guessable proofs and unbounded tags.
- **"Three entry points":** the brief names two. The third is the restore
  path, `import_encrypted` then `install_into`, and the crate docs describe
  all three.
- **Concurrency test uses threads, not processes.** Exclusivity comes from
  `link(2)` failing on an existing name, which behaves the same across
  processes. Temporary names include the PID plus 8 random bytes, so threads
  sharing a PID do not collide.
- **Case-insensitive prefix classification.** For example, an uppercase
  `AGE1PQ1…` is classed as a post-quantum candidate and then validated by
  `age`.
- **No `serde`/`serde_json` dependency.** The manifest is passed through as a
  string; the caller owns its JSON schema.

## Contract points that looked wrong or need wording changes

1. **D14 is out of date.** It says "0.13.0 lists no such feature", but
   `age::pq` is present and unconditional with default features off, so the
   reference-binary fallback is not needed.
2. **D14 Step 2 acceptance wording.** "The keystore archive lists only
   post-quantum recipient stanzas" will fail a literal check. `age` 0.13
   appends one random "grease" stanza (tag `<random>-grease`, random body,
   wraps no file key) to every non-passphrase file
   (`age-0.13.0/src/format.rs`, `grease_the_joint`). Suggested wording: "only
   post-quantum key-carrying stanzas (ignoring `age`'s `*-grease` stanza)".
3. **Crash residue.** A crash between creating the temporary and linking it
   can leave `.node-key.tmp-*` (mode 0600, holding a never-used key) in the
   state directory. It is not swept automatically, because a sweep could
   delete a concurrent creator's in-flight file. Backup and restore scoping
   (E1.15/E1.16 "rejects unknown file names") should exclude or account for
   these files; an operator-run cleanup is safe while no controller runs.

## Dependencies

- The normal dependency tree is 205 unique lines. Most of the weight is
  `age`'s translation (i18n-embed/fluent) stack, which is not optional in
  0.13.
- Real version duplicates: `getrandom` 0.3.4 and 0.4.3 (age's `rand`
  `SysRng`), `thiserror` 1 and 2, `syn` 2 and 3. Same-version repeats in
  `cargo tree -d` are feature variants, not duplicates.

## Workspace notes

- `Cargo.lock` changed (age 0.13, hpke, x-wing, ml-kem and related crates)
  and may conflict with concurrent lock changes from the `stratum-store`
  work.
- `crates/stratum-store` was briefly unparseable during this build, which
  stopped `cargo` for the whole workspace. Interim gates ran in a scratch
  workspace that symlinked only `stratum-pod-core` and `stratum-signer`; it
  has been deleted. All results above are from the real workspace root.
  `crates/stratum-store` was not touched; `cargo fmt` was only ever run with
  `-p stratum-signer`.
- `docs/design/agent-runtime.md` shows as modified in `git status`; not by
  this work.
- No commits, pushes, publishes or worktrees.
