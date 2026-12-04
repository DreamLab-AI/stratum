# stratum-signer

Custody of every key a Stratum node holds: the node key and one application key per installation. Internal to the node: it is not published to crates.io and is used by `stratum-controller` and the end-to-end tests. Unix only (the target is Linux).

Diagrams and the findings recorded against this crate: [NODE-02, the signer](../diagrams/node/02-signer.md) for the crate itself, and [FLOW-05, key custody end to end](../diagrams/flows/05-key-custody.md) for how the controller, the store and the signer share custody. The backup and restore around it are in [FLOW-02](../diagrams/flows/02-backup-restore.md).

## What it is for

The node has one identity, a secp256k1 key whose public half is the node's `did:nostr`, and from Step 3b-1 each installation has its own application key. This crate holds all of them and signs with them only for named purposes. It has two shapes:

- **The signer process**, the `stratum-signer` binary. It has no network and serves two Unix sockets, each with mode `0600`: `signer-admin.sock` for the controller (create, enable, disable and destroy application keys, open and close signing windows, node signatures, restore challenges and the encrypted export) and `signer-app.sock` for the pod proxy (sign one NIP-98 request as an application key within a window). Every route of one socket is 404 on the other. Both speak HTTP/1.1 with JSON bodies, one request per connection. The keys live in keystore version 2, a directory in the `keys` volume that only the signer and its offline one-offs mount.
- **The in-process library of Steps 1 to 3a**, `NodeSigner` over a version 1 keystore file (`<state_dir>/node-key`). The controller does not use it; it stays for reading version 1 keystores during `keymove` and when a Step 1 to 3a backup is restored.

In Step 3b-1 nothing in the deployment calls `signer-app.sock` yet: its client, the pod proxy, arrives in Step 3b-2. Application keys are created only by a test fixture on the controller until installations arrive.

## Commands

The `stratum-signer` binary:

- `serve [--keys /keys] [--admin-socket /run/signer-admin/signer-admin.sock] [--app-socket /run/signer-app/signer-app.sock]`: run the signer. On an empty keys directory it makes a fresh node key; leftover temporary files are removed and unusable files listed as damaged. Stops on SIGTERM or SIGINT.
- `recipients [--keys /keys] show` and `recipients [--keys /keys] set <age1pq1…>…`: show or replace the post-quantum `age` recipients the export is encrypted to (1 to 32, distinct). This is the `signer-recipients` one-off; a running signer reads the file at its next export.
- `keymove --state <dir> [--keys /keys]`: move the version 1 keystore from the controller's state directory into the keys directory as keystore version 2. Run with the controller and signer stopped; running it again changes nothing.

## Public surface

- **`Custody`**: every key the signer holds and the operations on them, independent of any socket. `open(keys_dir)` / `open_with_clock`, `boot()`, `node_did()`, `create_key`, `change_key` (with **`KeyChange`** `Enable`, `Disable`, `Destroy` and a revision), `open_window`, `close_window`, `list_keys`, `sign_nip98`, `sign_node`, `answer_challenge`, `export`. Refusals are a **`Refusal`** with a status, a code and a fixed message. **`Clock`** and **`ManualClock`** supply time (the system clock, or one set by tests).
- **`server`**: `bind_socket(path)` and `Server::start(custody, admin, app)`, one accept loop per socket; `MAX_CONNECTIONS` (32).
- **`client`**: blocking typed clients, **`AdminClient`** for `signer-admin.sock` and **`AppClient`** for `signer-app.sock`, with `ClientError`, `decode_ciphertext` for an export answer, `confirms` for a key-state answer, and `DEFAULT_TIMEOUT`.
- **`wire`**: the socket names (`ADMIN_SOCKET_NAME`, `APP_SOCKET_NAME`), the error `codes`, and every request and answer shape: key creation and state, windows (`LeaseId`, `BootId`), the key list, node signing (`NodeSignRequest` with `BackupManifest`, `ArchiveManifest` and `RestoreProofContent`), challenges (`ChallengeKey`), the export (`ExportRequest`, `ExportResponse`, `ExportedKey`) and NIP-98 signing.
- **Keystore version 2**: `set_recipients(keys_dir, recipients)` and `recipients(keys_dir)`; **`import_keystore(archive, identity)`** decrypts an export (version 2, or a version 1 single node key) into memory as a **`StagedKeystore`**, whose `node_did()` and `keys()` the caller compares with what it expects and whose `install_into(keys_dir)` writes it into an empty keys directory with every application key disabled at its revision plus one.
- **`keymove(state_dir, keys_dir)`**, returning a `KeymoveReport` with a `KeymoveOutcome`, and **`legacy_key_material(state_dir)`**, which lists any version 1 key file or temporary left in a state directory.
- **`NodeSigner`** (version 1): `create_or_load(state_dir)`, `load_expecting(state_dir, did)`, `node_did()`, `sign_backup_manifest`, `sign_archive_manifest`, `sign_restore_proof`, `export_encrypted(recipients)`; **`import_encrypted(archive, identity)`** returns a **`StagedKey`** with `node_did()` and `install_into(state_dir)`.
- **`verify_backup_manifest(event, did)`**, **`verify_archive_manifest(event, did)`** and **`verify_restore_proof(event, did, challenge)`**: key-free checks that an event was signed by the expected key for that purpose.
- **`ArchiveWriter`** and **`ArchiveReader`**: stream a large backup part, such as the pod data archive, through `age` to and from post-quantum recipients without holding it in memory. The reader counts header stanzas under the same 32-recipient bound before `age` parses them.
- **`PqRecipient`** (`age1pq1…`) and **`PqIdentity`** (`AGE-SECRET-KEY-PQ-1…`): parse post-quantum hybrid `age` keys and nothing else.
- Errors: `KeysError`, `KeymoveError`, `KeystoreError`, `KeystoreFormatError`, `SignError`, `VerifyEventError`, `ExportError`, `ImportError`, `ParseRecipientError`, `ParseIdentityError`.
- Constants: `KEYS_FORMAT_VERSION` (2), `KEYS_MARKER_FILE`, `RECIPIENTS_FILE`, `MAX_APP_KEYS` (4096), `MAX_WINDOWS_PER_KEY` (16), `MAX_WINDOW_SECS` (one day), `MAX_REQUEST_BYTES` (16 KiB), `READ_DEADLINE` (5 s), `MAX_EXPORT_PLAINTEXT_LEN`, `MAX_EXPORT_CIPHERTEXT_LEN`, `KEYSTORE_FILE_NAME`, `KEYSTORE_FORMAT_VERSION`, `KEY_SUITE` (`secp256k1-bip340`), `APP_DATA_KIND` (30078), `BACKUP_MANIFEST_DOMAIN`, `ARCHIVE_MANIFEST_DOMAIN`, `RESTORE_PROOF_DOMAIN`, `MIN_CHALLENGE_LEN`, `MAX_CHALLENGE_LEN`, `MAX_BACKUP_RECIPIENTS` (32), `MAX_BACKUP_CIPHERTEXT_LEN`, `PQ_RECIPIENT_PREFIX`, `PQ_IDENTITY_PREFIX`.

## Invariants it holds

- **Two sockets, two purposes.** Each socket serves exactly its listed routes and answers 404 to the other's and to any unknown route. Each has its own accept loop, at most 32 connections (the next is 503 `busy`), a 16 KiB request and a 5 s read deadline, so administration never queues behind application signing. A socket is bound under a private name, set to mode `0600` and renamed into place.
- **No route returns a private key.** The export answer carries only ciphertext and public values.
- **One record per key, never half-written.** Keystore version 2 holds a version marker, a recipients file and one `0600` file per key named by its public key; an application key's file holds the key and its state together. Every write is a temporary file, sync, rename (or link for a new file) and directory sync, so a key and its state never disagree after a crash. At start leftover temporaries are removed, a file whose name is not the public key of its secret is listed as damaged and never used, and an unknown keystore version is refused.
- **Changes are ordered by revision.** Enable, disable and destroy carry a key revision and apply only above the key's own; the same change repeated at the current revision answers again, and any other at or below it is 409 `stale_revision` with the current revision and state. The record is written and synced before the answer. Disable and destroy stop the key signing and close its windows at once, even if the write fails.
- **Signing as an application is checked when it happens.** Only for an enabled key with an open window for the named lease, for `GET`, `HEAD`, `PUT` or `DELETE`, for a URL that is the key's origin followed by a non-ACL path in its owner's pod, with a payload hash exactly for `PUT`. State and window are checked under the key's lock at the moment of signing. The signer builds the event itself, kind 27235 with a random nonce tag and `created_at` from its own clock.
- **The node key is held apart.** No application key operation accepts it; it never signs a NIP-98 request.
- **Windows live in memory.** A restart closes every window and draws a new boot identifier, so a restarted signer signs nothing until windows are opened again.
- **Purpose separation.** There is no method or route that signs an arbitrary event. A backup manifest, an archive manifest and a restore proof each fix the event kind and a domain tag, each verifier demands exactly that kind and tag set, and the process builds node events from a fixed schema per purpose.
- **Export only to the signer's own recipients.** The export takes no recipients from the caller (a request with any member is refused); it is encrypted to the recipients in the signer's own file, read afresh at each export, and refused with 409 `no_recipients` when none is configured.
- **Post-quantum archives only.** Only post-quantum hybrid recipients can be constructed, so every exported archive is encrypted to ML-KEM-768 with X25519. Export refuses an empty list and more than 32 recipients. Import refuses an oversized archive, or one whose header names too many recipients, before `age` parses it.
- **Restore installs only into an empty keys directory**, every application key disabled at its revision plus one, and writes the node key and marker last, so an interrupted install is refused at the next start.
- **`keymove` never loses the key.** It copies, reads back and compares the bytes, writes the marker and only then unlinks the source; with differing copies it fails and removes neither. It removes leftover version 1 temporaries from the state directory.
- **One key per volume, version 1.** A version 1 key is written complete to a private temporary file with mode `0600`, synced, and linked to its final name with an operation that fails if the name exists; concurrent creators end up with the same single key, and `load_expecting` never creates a file.
- **A trusted directory.** The state directory and the keys directory are each opened without following a symbolic link at their final component and must be a real directory owned by the running user and not writable by group or others. Every key file must be a regular file owned by the running user with mode no wider than `0600`, opened without following links or blocking on a FIFO.
- **Secret hygiene.** `NodeSigner`, `StagedKey`, `StagedKeystore` and `PqIdentity` implement neither `Clone` nor `Serialize` and redact their `Debug` output; key material is zeroised on drop. No error or refusal carries secret bytes.

## What it deliberately does not do

- It does not protect keys from root or from other processes running as the same user; keys are plaintext at rest, protected by the volume and the file mode. Who may call a socket rests on which volume a service mounts.
- It does not decide what an application key should be doing. The store holds each key's desired state, disable reasons and revision; the signer knows only enabled or disabled at a revision, and the controller reconciles the two.
- It does not take export recipients from the controller, and it does not record them in the backup manifest.
- It does not remember a destroyed key's revision: the record is gone.
- It does not check a restore proof's timestamp. A proof is current only because the caller issues a fresh, single-use challenge.
- It does not make the identity post-quantum. The archives are protected against a future quantum computer; the secp256k1 Schnorr keys have no post-quantum form.
- It does not refuse to make a node key on an empty keys directory. Started before `keymove` on an upgrade, it mints a new identity, and `keymove` then refuses until that file is removed by hand.
- It does not hold the pod admin key, which lives in the controller's control directory and is never backed up.
- It does not know what a streamed archive holds; the controller builds and checks the pod archive's contents.
