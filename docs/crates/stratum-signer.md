# stratum-signer

Custody of a Stratum node's signing key. Internal to the node: it is not published to crates.io and is used only by `stratum-controller`. Unix only (the target is Linux).

Diagrams and the findings recorded against this crate: [NODE-02, the signer](../diagrams/node/02-signer.md).

## What it is for

The node has one identity, a secp256k1 key whose public half is the node's `did:nostr`. This crate generates that key, keeps it in one file (`<state_dir>/node-key`), signs with it only for named purposes, and lets it leave the machine only as an `age` archive encrypted to post-quantum recipients. It is an in-process library with a deliberately small interface so that it can move behind a socket later: only the constructors take a path, never the signing calls. It has no HTTP, async runtime or database.

## Public surface

- **`NodeSigner`**: the loaded node key.
  - `create_or_load(state_dir)`: for a volume with no recorded node DID. Loads the key if present, otherwise creates one.
  - `load_expecting(state_dir, did)`: for a volume that records a node DID. Fails if the keystore is missing or holds another key; never creates anything.
  - `node_did()`, `sign_backup_manifest(json, time)`, `sign_restore_proof(challenge, time)`, `export_encrypted(recipients)`.
- **`import_encrypted(archive, identity)`** decrypts a backup into memory as a **`StagedKey`**; `StagedKey::node_did()` lets the caller compare it with what it expects, and `StagedKey::install_into(state_dir)` writes it as the keystore.
- **`verify_backup_manifest(event, did)`** and **`verify_restore_proof(event, did, challenge)`**: key-free checks that an event was signed by the expected node for that purpose.
- **`ArchiveWriter`** and **`ArchiveReader`**: stream a large backup part, such as the pod data archive, through `age` to and from the same post-quantum recipients, without holding it in memory. The reader counts header stanzas under the same 32-recipient bound before `age` parses them. The format is plain binary `age` v1.
- **`PqRecipient`** (`age1pq1…`) and **`PqIdentity`** (`AGE-SECRET-KEY-PQ-1…`): parse post-quantum hybrid `age` keys and nothing else.
- Errors: `KeystoreError`, `KeystoreFormatError`, `SignError`, `VerifyEventError`, `ExportError`, `ImportError`, `ParseRecipientError`, `ParseIdentityError`.
- Constants: `KEYSTORE_FILE_NAME`, `KEYSTORE_FORMAT_VERSION`, `KEY_SUITE` (`secp256k1-bip340`), `APP_DATA_KIND` (30078), `BACKUP_MANIFEST_DOMAIN`, `RESTORE_PROOF_DOMAIN`, `MIN_CHALLENGE_LEN`, `MAX_CHALLENGE_LEN`, `MAX_BACKUP_RECIPIENTS` (32), `MAX_BACKUP_CIPHERTEXT_LEN`, `PQ_RECIPIENT_PREFIX`, `PQ_IDENTITY_PREFIX`.

## Invariants it holds

- **One key per volume.** A key is written complete to a private temporary file with mode `0600`, synced, and linked to its final name with an operation that fails if the name exists. Concurrent creators on one empty directory end up with the same single key. A constructor returns only once the key and its directory are synced, so a returned key is durable and its DID may be recorded.
- **No silent replacement.** `load_expecting` never creates a file, and a restored key is installed with the same exclusive creation, so an existing keystore is never overwritten.
- **A trusted state directory.** Every constructor opens the state directory without following a symbolic link at its final component and requires a real directory owned by the running user and not writable by group or others; it then works only relative to that open handle. The key file must be a regular file owned by the running user with mode no wider than `0600`, opened without following links or blocking on a FIFO.
- **Purpose separation.** There is no method that signs an arbitrary event. A backup manifest and a restore proof each fix the event kind and a domain tag, and each verifier demands exactly that kind and tag set, so a signature made for one purpose never verifies as the other.
- **Post-quantum archives only.** Only post-quantum hybrid recipients can be constructed, so every exported archive is encrypted to ML-KEM-768 with X25519. Export refuses an empty recipient list and more than 32 recipients. Import refuses an oversized archive, or one whose header names too many recipients, before `age` parses it.
- **Versioned keystore.** The keystore file names its format version and key suite; a newer version or another suite is refused rather than guessed at.
- **Secret hygiene.** `NodeSigner`, `StagedKey` and `PqIdentity` implement neither `Clone` nor `Serialize`, redact their `Debug` output and zeroise on drop. No error carries secret bytes.

## What it deliberately does not do

- It does not protect the key from root or from other processes running as the same user; the protection is against other users.
- It does not sweep temporary key files left by a crash during creation. Such a file holds a key that was never used; the controller reports it at start and the operator removes it while no controller runs, because a sweep could delete a concurrent creator's file. It never enters a backup.
- It does not decide which constructor to call. The caller chooses by what its store records.
- It does not make the identity post-quantum. The archive is protected against a future quantum computer; the secp256k1 Schnorr key itself has no post-quantum form.
- It does not check a restore proof's timestamp. A proof is current only because the caller issues a fresh, single-use challenge.
- It does not hold tenant keys, application keys, the pod admin key or any key other than the node key. The pod admin key lives in the controller's control directory and is never backed up.
- It does not know what a streamed archive holds; the controller builds and checks the pod archive's contents.
