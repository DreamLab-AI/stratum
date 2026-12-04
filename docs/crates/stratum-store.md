# stratum-store

The durable state of a Stratum node, in one SQLite file (`<state_dir>/stratum.db`). Internal to the node: it is not published to crates.io and is used only by `stratum-controller`.

Diagrams and the findings recorded against this crate: [NODE-01, the store](../diagrams/node/01-store.md) · [Step 2 end to end](../diagrams/flows/03-step2-system.md).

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
  - Invitations and members (schema 2): `issue_invitation`, `revoke_invitation`, `invitations`, `invitation`; `redeem` (one transaction: replay check, existing membership, intake, invitation, capacity, then the writes); `mark_provisioned`, `record_provision_failure`, `confirm_member`, `cancel_member`, `repair_member`; `members`, `member`, `slots_used`; `schema_version`.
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
- **Retries are safe.** A request whose event ID was seen returns the stored response and executes nothing. A reused operation ID replays only for the same signer, the same body and the same action, and for a revoke, cancel or repair the same invitation or member; any other reuse is a conflict. The target is folded into the stored request digest; there is no separate target column. Refused requests are not recorded, and the replay table is never pruned, including on restore.
- **Single rows where there must be one.** At most one node DID, one bootstrap token digest, one administrator and one active-revision marker, enforced by the schema.
- **The claim commits only what was signed.** The administrator and the initial configuration are read back from the stored challenge, whose bytes must equal the claim body exactly. The bootstrap token is compared by digest in constant time and never stored.
- **Audit records are exact bytes.** Each record's hash is SHA-256 over `stratum.audit.v1`, the previous hash and the record bytes; the first record is a genesis record with no node DID. Verification detects an edited, removed, inserted or reordered record, and the node DID may be introduced only once, by the system. Callers cannot write the store's own action names.
- **Private files.** The database, its sidecar files and every snapshot are created owner-only, and opening refuses a file or sidecar that grants group or other access. A snapshot is refused into a directory open to group or others.
- **Versioned format.** A schema 1 (Step 1) file is migrated to schema 2 in one transaction that also appends a `store.migrated` audit record, or not at all; a read-only open reads it as it is. A file recording any other schema or audit encoding version, or a foreign SQLite file, is refused before anything is written.
- **One membership per identity.** A member row is keyed by its DID and consumes one invitation, so a cancelled identity cannot be admitted again in Step 2. Racing redemptions for the last slot yield one membership, and the loser's invitation stays issued.
- **Only the allowed member transitions:** none to `reserved` by redemption, `reserved` to `provisioned` (reconciler or repair), `provisioned` to `active` (the owner), `reserved` to `cancelled` (the administrator). A repeated provisioning result after a crash records nothing; nothing leaves `cancelled`.
- **Snapshots appear whole or not at all.** A snapshot is built under a private staging name, checked and synced, then published with a link that never replaces an existing file.

## What it deliberately does not do

- It does not verify signatures, read a clock, or touch the network; those are the controller's job.
- It does not validate configuration text; it stores what the caller has already validated.
- It does not make an external effect atomic with its record. For an operation such as a backup, the caller performs the effect first and records it afterwards; a crash between the two is reconciled at restart, not prevented.
- It does not activate a revision as part of a claim or an apply; activation is a separate call the controller makes.
- It does not key the audit chain. Someone who can rewrite the whole file can build a fresh valid chain; the defence is a checkpoint held elsewhere (in the signed backup manifest, or printed by `stratum audit checkpoint` for the operator to keep).
- It does not audit challenge creation or the purge of expired challenges, which are reachable without authentication.
- It does not audit a provisioning failure; it keeps the last one on the member row, so a retrying reconciler cannot grow the log.
- It does not store an invitation's `expired` state; that is derived from its expiry when read.
