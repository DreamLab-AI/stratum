# stratum-store

The durable state of a Stratum node, in one SQLite file (`<state_dir>/stratum.db`). Internal to the node: it is not published to crates.io and is used only by `stratum-controller`.

Diagrams and the findings recorded against this crate: [NODE-01, the store](../diagrams/node/01-store.md).

## What it is for

Everything the node must remember across a restart is held here: the node DID, the digest of the single-use bootstrap token, outstanding bootstrap challenges, the administrator binding, every configuration revision as exact TOML text, which revision is active, a replay table of committed requests and their responses, and a hash-chained audit log. The store is authoritative. The `stratum.toml` file on disk is a projection the controller writes from it, so a missing or hand-edited file never changes the node's state.

The crate is a synchronous library with no clock, no network, no key material and no signature verification. The controller verifies a signed request with `stratum-node-core` and passes the verified facts in; every time is a parameter. Configuration text is opaque: the caller validates it before storing it.

## Public surface

- **`Store`**: a handle on one store file, one SQLite connection each. Several handles, in one process or several, may open the same file.
  - `open` creates or opens a store for reading and writing; `open_read_only` opens an existing one (for example a snapshot) for verification.
  - Node identity and bootstrap: `node_did`, `set_node_did_if_absent`, `install_bootstrap_token`, `has_bootstrap_token`, `administrator`.
  - Challenges: `create_challenge`, `challenge`, `outstanding_challenges`, `purge_expired_challenges`, `expire_all_challenges`.
  - Request-driven mutations: `claim` (binds the administrator and commits revision 1), `apply_config` (commits a new revision guarded by its base revision), `record_operation` (audits and makes replayable an operation whose effect lies outside the store, such as a backup).
  - Configuration reads and activation: `head_revision`, `config_text`, `active_revision`, `set_active_revision`.
  - Audit: `append_audit`, `audit_checkpoint`, `verify_audit`, `verify_audit_against`, `audit_entries`.
  - `stored_response` looks up the response recorded for an event ID; `snapshot_into` writes a consistent copy of the whole store.
- **`Mutation`**: the verified facts about one mutating request (event ID, signer, time, optional body digest and operation ID). Every mutating method takes one.
- **`Outcome`**: `Fresh` with the produced value and the stored response, or `Replayed` with the response stored when the request first committed. **`StoredResponse`** is an HTTP status and the exact body bytes.
- Receipts and records: `ClaimReceipt`, `AppliedRevision`, `Administrator`, `Challenge`, `NodeDidRecord`, `TokenInstall`, `Checkpoint` (an audit sequence number and its hash), `AuditEntry`, `AuditRecord`, `Actor`, `AuditDetail`, and the module `action` naming the store's own audit actions.
- One typed error per operation family (`OpenError`, `ClaimError`, `ApplyError`, `ChallengeError`, `ActivateError`, `OperationError`, `SnapshotError`, `TokenError`, `AuditError`, `AppendAuditError`), plus `DatabaseError` and `OperationConflictError`.
- Version and format constants: `DB_SCHEMA_VERSION`, `AUDIT_ENCODING_VERSION`, `AUDIT_HASH_DOMAIN`, `APPLICATION_ID`, `BUSY_TIMEOUT`, `MIN_BOOTSTRAP_TOKEN_LEN`, `AUDIT_ACTION_MAX_LEN`.

## Invariants it holds

- **One transaction per write.** Every write is an immediate SQLite transaction, so concurrent writers are serialised. Two racing claims yield one administrator; two racing applies on one base yield one new revision.
- **A fixed order inside every request-driven mutation:** the replay check, then the operation's own checks, then its writes, its audit record and its stored response. Any failure, including a failed audit insert, rolls everything back.
- **Retries are safe.** A request whose event ID was seen returns the stored response and executes nothing. A reused operation ID replays only for the same signer, the same body and the same action; any other reuse is a conflict. Refused requests are not recorded, and the replay table is never pruned, including on restore.
- **Single rows where there must be one.** At most one node DID, one bootstrap token digest, one administrator and one active-revision marker, enforced by the schema.
- **The claim commits only what was signed.** The administrator and the initial configuration are read back from the stored challenge, whose bytes must equal the claim body exactly. The bootstrap token is compared by digest in constant time and never stored.
- **Audit records are exact bytes.** Each record's hash is SHA-256 over `stratum.audit.v1`, the previous hash and the record bytes; the first record is a genesis record with no node DID. Verification detects an edited, removed, inserted or reordered record, and the node DID may be introduced only once, by the system. Callers cannot write the store's own action names.
- **Private files.** The database, its sidecar files and every snapshot are created owner-only, and opening refuses a file or sidecar that grants group or other access. A snapshot is refused into a directory open to group or others.
- **Versioned format.** A file recording another schema or audit encoding version, or a foreign SQLite file, is refused before anything is written.
- **Snapshots appear whole or not at all.** A snapshot is built under a private staging name, checked and synced, then published with a link that never replaces an existing file.

## What it deliberately does not do

- It does not verify signatures, read a clock, or touch the network; those are the controller's job.
- It does not validate configuration text; it stores what the caller has already validated.
- It does not make an external effect atomic with its record. For an operation such as a backup, the caller performs the effect first and records it afterwards; a crash between the two is reconciled at restart, not prevented.
- It does not activate a revision as part of a claim or an apply; activation is a separate call the controller makes.
- It does not key the audit chain. Someone who can rewrite the whole file can build a fresh valid chain; the defence is a checkpoint held elsewhere (in the signed backup manifest, or printed by `stratum audit checkpoint` for the operator to keep).
- It does not audit challenge creation or the purge of expired challenges, which are reachable without authentication.
