# stratum-store

The durable state of a Stratum node, in one SQLite file (`<state_dir>/stratum.db`). Internal to the node: it is not published to crates.io and is used only by `stratum-controller`.

Diagrams and the findings recorded against this crate: [NODE-01, the store](../diagrams/node/01-store.md) · [Step 2 end to end](../diagrams/flows/03-step2-system.md) · [member lifecycle](../diagrams/flows/04-member-lifecycle.md) · [key custody](../diagrams/flows/05-key-custody.md) · [Step 3 system](../diagrams/flows/06-step3-system.md).

## What it is for

Everything the node must remember across a restart is held here: the node DID, the digest of the single-use bootstrap token, outstanding bootstrap challenges, the administrator binding, every configuration revision as exact TOML text, which revision is active, a replay table of committed requests and their responses, a hash-chained audit log, every invitation and membership with its generation, suspension, removal, purge progress and quota flag, and the application key records. Schema 4 also holds empty tables for applications, installations, grants, jobs, leases and workspace slots that later Step 3b work will use; nothing in the crate reads or writes them yet. The store is authoritative. The `stratum.toml` file on disk is a projection the controller writes from it, so a missing or hand-edited file never changes the node's state.

The crate is a synchronous library with no clock, no network, no key material and no signature verification. The controller verifies a signed request with `stratum-node-core` and passes the verified facts in; every time is a parameter. Configuration text is opaque: the caller validates it before storing it.

## Public surface

- **`Store`**: a handle on one store file, one SQLite connection each. Several handles, in one process or several, may open the same file.
  - `open` creates or opens a store for reading and writing, migrating a schema 1, 2 or 3 file to schema 4; `open_with_grace` does the same with a given grace for rows already `cancelled`; `open_read_only` opens an existing one (for example a snapshot) for verification and migrates nothing.
  - Node identity and bootstrap: `node_did`, `set_node_did_if_absent`, `install_bootstrap_token`, `has_bootstrap_token`, `administrator`.
  - Challenges: `create_challenge`, `challenge`, `outstanding_challenges`, `purge_expired_challenges`, `expire_all_challenges`.
  - Request-driven mutations: `claim` (binds the administrator and commits revision 1), `apply_config` (commits a new revision guarded by its base revision), `record_operation` (audits and makes replayable an operation whose effect lies outside the store, such as a backup).
  - Configuration reads and activation: `head_revision`, `config_text`, `active_revision`, `set_active_revision`.
  - Invitations and members (schema 2, extended in schema 3): `issue_invitation`, `revoke_invitation`, `invitations`, `invitation`; `redeem` (one transaction: suspended refusal, replay check, existing membership, intake, invitation, generation, pod data, capacity, then the writes; a removed or cancelled key returns under the next generation); `mark_provisioned`, `record_provision_failure`, `confirm_member`, `cancel_member`, `repair_member`; `members`, `member`, `slots_used`; `schema_version`.
  - Member lifecycle (schema 3): `suspend_member`, `resume_member`, `record_archive`, `remove_member`, `begin_purge`, `finish_purge`, `record_measurement`, and `member_operation_response`, a read-only replay lookup for routes that must answer a resend before doing disruptive work. Suspend, resume and remove also change the member's application keys in the same transaction.
  - Application keys (schema 4): `record_app_key`, `enable_app_key`, `disable_app_key`, `clear_app_key_disable_reason`, `mark_app_key_destroyed`, `record_app_key_confirmation`, `mark_all_app_keys_restored`, `app_key`, `app_keys`, `undestroyed_app_keys`, `directory_app_keys`.
  - Audit: `append_audit`, `audit_checkpoint`, `verify_audit`, `verify_audit_against`, `audit_entries`.
  - `stored_response` looks up the response recorded for an event ID; `snapshot_into` writes a consistent copy of the whole store.
- **`Mutation`**: the verified facts about one mutating request (event ID, signer, time, optional body digest and operation ID). Every mutating method takes one.
- **`Outcome`**: `Fresh` with the produced value and the stored response, or `Replayed` with the response stored when the request first committed. **`StoredResponse`** is an HTTP status and the exact body bytes.
- Lifecycle and key types: `Admission`, `Intake`, `Redemption`, `Provisioning`, `Confirmation`, `Member`, `Invitation`, `Removal`, `ArchivePolicy`, `NewArchive`, `ArchiveClaim`, `PurgeTicket`, `PurgeStart`, `PurgeProgress`, `Measurement`, `QuotaState`, `QuotaUpdate`, `PodData`, `AppKey`, `NewAppKey`, `KeyDisableReason`, `KeyConfirmation`, `DirectoryAppKey`.
- Receipts and records: `ClaimReceipt`, `AppliedRevision`, `Administrator`, `Challenge`, `NodeDidRecord`, `TokenInstall`, `Checkpoint` (an audit sequence number and its hash), `AuditEntry`, `AuditRecord`, `Actor`, `AuditDetail`, and the module `action` naming the store's own audit actions.
- One typed error per operation family (`OpenError`, `ClaimError`, `ApplyError`, `ChallengeError`, `ActivateError`, `OperationError`, `SnapshotError`, `TokenError`, `AuditError`, `AppendAuditError`, `InvitationError`, `RedeemError`, `MemberError`, `PurgeError`, `AppKeyError`), plus `DatabaseError` and `OperationConflictError`.
- Version and format constants: `DB_SCHEMA_VERSION`, `AUDIT_ENCODING_VERSION`, `AUDIT_HASH_DOMAIN`, `APPLICATION_ID`, `BUSY_TIMEOUT`, `MIN_BOOTSTRAP_TOKEN_LEN`, `AUDIT_ACTION_MAX_LEN`, `MIN_PURGE_GRACE`, `DEFAULT_REMOVAL_GRACE`.

## Invariants it holds

- **One transaction per write.** Every write is an immediate SQLite transaction, so concurrent writers are serialised. Two racing claims yield one administrator; two racing applies on one base yield one new revision.
- **A fixed order inside every request-driven mutation:** the replay check, then the operation's own checks, then its writes, its audit record and its stored response. Any failure, including a failed audit insert, rolls everything back.
- **Retries are safe.** A request whose event ID was seen returns the stored response and executes nothing. A reused operation ID replays only for the same signer, the same body and the same action, and for a revoke the same invitation, and for an invitation issue or any member operation the same member and generation; any other reuse is a conflict, and an operation recorded before generations existed conflicts instead of replaying. The target is folded into the stored request digest; there is no separate target column. Refused requests are not recorded, and the replay table is never pruned, including on restore.
- **Single rows where there must be one.** At most one node DID, one bootstrap token digest, one administrator and one active-revision marker, enforced by the schema.
- **The claim commits only what was signed.** The administrator and the initial configuration are read back from the stored challenge, whose bytes must equal the claim body exactly. The bootstrap token is compared by digest in constant time and never stored.
- **Audit records are exact bytes.** Each record's hash is SHA-256 over `stratum.audit.v1`, the previous hash and the record bytes; the first record is a genesis record with no node DID. Verification detects an edited, removed, inserted or reordered record, and the node DID may be introduced only once, by the system. Callers cannot write the store's own action names, which include the member, purge and key records. A membership record names its generation; older ones read as generation 1.
- **Private files.** The database, its sidecar files and every snapshot are created owner-only, and opening refuses a file or sidecar that grants group or other access. A snapshot is refused into a directory open to group or others.
- **Versioned format.** A schema 1, 2 or 3 file is migrated to schema 4 in one transaction that also appends one `store.migrated` audit record, or not at all, and each step writes its own literal version; a read-only open reads an older file as it is. A file recording any other schema or audit encoding version, or a foreign SQLite file, is refused before anything is written.
- **One membership per identity.** A member row is keyed by its DID, so an identity holds one row whatever its state; a removed or cancelled identity is admitted again only by reusing its row under the next generation, with an invitation that admits that generation and with no pod data left. A suspended member holds its slot. Racing redemptions for the last slot yield one membership, and the loser's invitation stays issued.
- **Only the allowed member transitions:** none to `reserved` by redemption, `reserved` to `provisioned` (reconciler or repair), `provisioned` to `active` (the owner), `reserved` to `cancelled` (the administrator), `provisioned` or `active` to `suspended` and back to the remembered state, `suspended` to `removed`, and `removed` or `cancelled` back to `reserved` under the next generation. A repeated provisioning result after a crash records nothing.
- **Member operations are conditional and audited.** Each is bound to its action, member, generation and request digest; a failed guard writes nothing; an archive counts for removal only for the suspension it was taken in; removal and cancellation fix the earliest purge time and revoke the key's unredeemed invitations; purge is bracketed by two audit records and can be resumed; a stale measurement cannot change the quota flag.
- **Application keys change by guarded transitions.** Each key carries a set of disable reasons and a revision that rises with every change; a transition whose guard fails writes no audit record; a key is listed for the gate only when enabled, free of reasons, confirmed by the signer at its current revision, owned by an active member of that generation and not of a disabled application.
- **Snapshots appear whole or not at all.** A snapshot is built under a private staging name, checked and synced, then published with a link that never replaces an existing file.

## What it deliberately does not do

- It does not verify signatures, read a clock, or touch the network; those are the controller's job.
- It does not validate configuration text; it stores what the caller has already validated.
- It does not make an external effect atomic with its record. For an operation such as a backup, the caller performs the effect first and records it afterwards; a crash between the two is reconciled at restart, not prevented.
- It does not activate a revision as part of a claim or an apply; activation is a separate call the controller makes.
- It does not key the audit chain. Someone who can rewrite the whole file can build a fresh valid chain; the defence is a checkpoint held elsewhere (in the signed backup manifest, or printed by `stratum audit checkpoint` for the operator to keep).
- It does not audit challenge creation or the purge of expired challenges, which are reachable without authentication.
- It does not read the filesystem, so whether pod data exists, and the deletion of it, are the caller's; it records only the begin and the end of a purge. It does not store the enforcement state of a suspension.
- It does not yet read or write the application, installation, grant, job, lease or workspace tables.
- It does not audit a provisioning failure; it keeps the last one on the member row, so a retrying reconciler cannot grow the log.
- It does not store an invitation's `expired` state; that is derived from its expiry when read.
