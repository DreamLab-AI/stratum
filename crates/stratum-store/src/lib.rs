//! The durable state of a Stratum node, in one SQLite file.
//!
//! This is an internal crate of the Stratum controller. It is a synchronous
//! library with no clock, no network, no key material and no signature
//! verification: the controller verifies signed requests with
//! `stratum-node-core` and passes the verified facts in as a [`Mutation`],
//! and every time is a [`UnixTime`](stratum_node_core::UnixTime) parameter.
//! Config text is opaque: the caller validates it before storing it.
//!
//! The read-write connection runs with `secure_delete` on, so a deleted
//! row is overwritten in the file rather than left in a free page: the
//! asking node holds a peer's memory answers in plaintext until they are
//! read or pruned. Page images written before the delete may survive in
//! the write-ahead log until it is checkpointed and reused.
//!
//! # Tables
//!
//! | Table | Holds |
//! |---|---|
//! | `installation_secret` | One row per installation and secret name: its state (`set`, `missing`, `deleted`), the identifier of the request that set it and when. Never a value, a ciphertext or a signature (Step 4f, slice 2). |
//! | `secret_release` | One row per lease and secret name already released: when. It keeps "once per lease and name" across a signer restart (Step 4f, slice 2). |
//! | `meta` | `schema_version` ([`DB_SCHEMA_VERSION`]) and `audit_encoding_version` ([`AUDIT_ENCODING_VERSION`]). The file header's `application_id` is [`APPLICATION_ID`]. |
//! | `node_identity` | At most one row: the node DID, recorded once. |
//! | `bootstrap_token` | At most one row: the SHA-256 of the single-use bootstrap token. Never the token. Deleted when a claim commits. |
//! | `challenge` | Outstanding bootstrap challenges: the exact claim body bytes and the exact initial config text each commits to. |
//! | `administrator` | At most one row: the bound administrator DID. The single-row constraint makes a second binding impossible. |
//! | `config_revision` | Every config revision from 1, as exact TOML text with its SHA-256. The highest is the head; revision 0 means none. |
//! | `config_state` | One row: the active-revision marker, set separately from the head. |
//! | `request` | The replay table: each committed request's event ID and optional operation ID, mapped to the stored response status and body. Never pruned, including on restore. |
//! | `audit` | The hash-chained audit log, one row per record. |
//! | `invitation` | Since schema 2. Invitations: identifier, the one subject DID that may redeem it, issuer, stored state (`issued`, `redeemed`, `revoked`; `expired` is derived), issue and expiry times, and (since schema 3) the generation it admits. |
//! | `member` | Since schema 2, rebuilt in schema 3. One row per member DID: state (`reserved`, `provisioned`, `active`, `cancelled`, `suspended`, `removed`), the invitation consumed, the provisioning operation ID, the promised pod URL, the transition times and the last provisioning failure; since schema 3 the generation, the suspension number and remembered state, the earliest purge time, the removal's archive or waiver, the current archive claim, the purge progress, the `over_quota` flag and the last measurement. |
//! | `application`, `installation`, `grant_record`, `app_key`, `job`, `lease` | Since schema 4 (Step 3b). The catalogue, installations with their grant record and application keys, jobs and their leases. See [Step 3b-2](#step-3b-2-applications-installations-jobs-and-leases). |
//! | `workspace_slot` | Since schema 4; used since Step 3b-3. One row per workspace slot the runner has reported: its state, the owner and generation it is reserved for or assigned to, its sizes, the start of an unfinished wipe and why it is quarantined. See [Step 3b-3](#step-3b-3-workspace-slots). |
//! | `federation_peer`, `federation_outbox`, `federation_inbox` | Since schema 5 (Step 4a). Trusted peer nodes, the durable outbox of wrapped messages and the inbox, deduplicated by sender, recipient and rumor ID. Since schema 12 (D07) an outbox message can be `committed` and an inbox row says whether a delivery receipt is due for it. |
//! | `memory_grant` | Since schema 6 (Step 4e). A member's grant of read access to named memory namespaces for one principal on one trusted peer, with the signed request that made it; at most one `active` row per grantor, peer and grantee. See [Step 4e](#step-4e-memory-grants). |
//! | `memory_request_seen`, `memory_remote_request` | Since schema 6. The event IDs of federated memory requests already executed, and the requests this node's members have sent with their answers. Both are pruned. |
//! | `installation` (schedule columns), `job.scheduled_for` | Since schema 7 (Step 4f, slice 1). A calendar schedule's five fields, its missed-run policy, pause flag, cursor and revision, and the window its changes are counted in; and the occurrence a scheduled job was made for. See [`Store::consider_calendar`]. Schema 7 also indexes the current leases, a job's leases, an installation's leases, and the jobs that are `pending` or in progress, which the scheduler reads every second. |
//!
//! # Schema versions
//!
//! Version 1 is the Step 1 schema; version 2 adds invitations and members;
//! version 3 adds generations, suspension, removal, purge and the quota flag;
//! version 4 adds the Step 3b catalogue, installations, grants, application
//! keys, jobs, leases and workspace slots; version 5 adds federation peers,
//! the outbox and the inbox; version 6 adds memory grants; version 7 adds
//! calendar schedules and the scheduler's indexes; version 8 adds
//! `installation_secret`, the names and states of the secrets the signer
//! holds (never a value), and `secret_release`, the leases and names
//! already released; version 9 adds approved
//! egress (Step 4f, slice 3): `application_egress`, `installation_egress`
//! (what a member consented to, as the node computed it), `egress_usage`
//! and `egress_day`, and changes no existing table; version 10 adds the LAN
//! and actuation columns of the two egress tables; version 11
//! adds `installation.schedule_floor`, the durable
//! floor under a calendar schedule's cursor (issue #46), and
//! `installation.schedule_hold_noted`, the end of the hold that was last
//! recorded, so a hold episode writes one audit record and not one per pass,
//! across a restart too. A binary that
//! knows version 10 refuses a version 11 file. Version 12
//! ([`DB_SCHEMA_VERSION`]) rebuilds `federation_outbox` to admit the state
//! `committed` and adds `federation_inbox.receipt`, for delivery receipts
//! (D07). [`Store::open`]
//! (or [`Store::open_with_grace`]) migrates an older file in one immediate
//! transaction that also appends one `store.migrated` audit record, leaving
//! every earlier audit
//! record as it was; a newer file is refused unchanged.
//! [`Store::open_read_only`] reads a version 1 or 2 file without migrating
//! it.
//!
//! # Membership
//!
//! Transitions: `reserved` → `provisioned` → `active`; `reserved` →
//! `cancelled`; `provisioned` or `active` → `suspended` → back, or →
//! `removed`; `removed` or `cancelled` → `reserved` under the next
//! generation once the caller reports no pod data ([`PodData`]). Capacity
//! counts the states for which
//! [`MemberState::holds_slot`](stratum_node_core::MemberState::holds_slot)
//! is true, in SQL built from that one definition. Every member operation
//! ID is bound to the action, the member, its generation and the request
//! digest; every membership audit record names the generation. Removal
//! and cancellation fix `purge_not_before` and revoke the key's unredeemed
//! invitations. The store never reads the filesystem or a clock: pod data
//! presence, the time, the grace and the quota decision are parameters.
//!
//! # Step 4e: memory grants
//!
//! An `active` member creates a grant with their own signed request
//! ([`Store::create_memory_grant`]) and revokes it
//! ([`Store::revoke_memory_grant`]). A second grant for the same grantor,
//! peer and grantee replaces the first in one transaction, and a member
//! holds at most 32 live grants. Withdrawing the peer
//! ([`Store::withdraw_federation_peer`]) and archiving or removing the
//! grantor ([`Store::record_archive`], [`Store::remove_member`]) revoke the
//! grants inside those transactions; suspension revokes nothing. Expiry is
//! not stored as a state: [`Store::live_memory_grant`] compares it.
//!
//! A federated request is answered through
//! [`Store::record_memory_request_seen`] (one execution per signed
//! request), [`Store::queue_memory_answer`] (the grant checked again in
//! the transaction that queues the answer and audits the read) and
//! [`Store::record_memory_refusal`], with [`Store::record_memory_refusal_tally`]
//! and [`Store::queue_memory_status_answer`] for refusals before any grant
//! is identified. The node queues its answers with
//! [`Store::queue_federation_system_message`]. The inbox keeps no content
//! for the two memory kinds. The asking side keeps its pending requests
//! with [`Store::queue_memory_remote_request`] and
//! [`Store::record_memory_remote_answer`], and [`Store::prune_memory`]
//! bounds both tables.
//!
//! # Step 3b-2: applications, installations, jobs and leases
//!
//! The administrator approves, withdraws, approves again and disables
//! applications ([`Store::approve_application`] and its siblings). A
//! member creates an installation ([`Store::create_installation`]); the
//! controller records the key the signer made and the offered grant
//! ([`Store::attach_installation_key`]); the member consents, withdraws,
//! reports cleanup and resumes after a restore. The scheduler and the
//! member create jobs ([`Store::consider_interval`],
//! [`Store::consider_calendar`], [`Store::run_installation`]);
//! the controller claims, starts, ends and expires leases and records
//! results ([`Store::claim_lease`], [`Store::start_lease`],
//! [`Store::record_result`], [`Store::end_lease_without_result`],
//! [`Store::expire_lease`], [`Store::expire_lease_with_exit_code`]). Suspension, removal, withdrawal and
//! application disable revoke current leases and cancel jobs in their own
//! transactions.
//!
//! Every transition is one immediate transaction guarded by the row's
//! current state, its identifier and the generation it was made in, and
//! appends its audit record in the same transaction; a failed guard
//! changes nothing and writes no record (E3b.30). Administrator and member
//! transitions take a [`Mutation`] and a `respond` closure and return
//! [`Outcome`], with the operation ID bound to the action and the object;
//! the controller's own transitions return a plain `Result` and act as
//! [`Actor::System`]. Identifiers are 32 lower-case hexadecimal characters
//! drawn by the caller: the store has no random source. The lease secret
//! never reaches the store; a lease holds its SHA-256.
//!
//! # Step 3b-3: workspace slots
//!
//! An installation that asks for a workspace gets its owner's slot at
//! consent: [`Store::consent_installation`] reserves a `free` slot in the
//! consent's own transaction, so two owners never share one, and
//! [`Store::assign_slot`] records it `assigned` once the runner has checked
//! it empty and written its marker. The controller's reconcile records the
//! slots the runner reports ([`Store::record_slot_seen`]), reserves for an
//! owner left without a slot ([`Store::reserve_slot`]) and quarantines a
//! slot whose marker or filesystem disagrees with its row
//! ([`Store::quarantine_slot`]); the administrator reinstates a
//! quarantined slot ([`Store::reinstate_slot`]) or wipes it. Suspension and
//! removal leave a slot as it is; [`Store::finish_purge`] moves it to
//! `wipe_pending`, and [`Store::begin_wipe`] and [`Store::finish_wipe`]
//! bracket the runner's deletion and return it to `free`. Until then
//! [`Store::issue_invitation`] and [`Store::redeem`] refuse to admit the
//! key again. A job whose owner has no slot to mount is failed with
//! [`ResultKind::WorkspaceUnavailable`]
//! ([`Store::fail_job_workspace_unavailable`],
//! [`ExpiryCause::WorkspaceRefused`]).
//!
//! The store never reads a slot or a marker: what the runner saw is a
//! parameter. No audit record holds a file name from a slot.
//!
//! # Transactions
//!
//! Every write is one `BEGIN IMMEDIATE` transaction, so concurrent writers
//! from any number of handles or processes are serialised and each sees the
//! last committed state; the second of two racing claims finds an
//! administrator bound, and the second of two racing applies on one base
//! finds its base stale. Each request-driven mutation ([`Store::claim`],
//! [`Store::apply_config`], [`Store::record_operation`], and the
//! administrator's membership operations) runs, inside its one transaction:
//!
//! 1. the replay check: a seen event ID returns [`Outcome::Replayed`] with
//!    the stored response and executes nothing; a seen operation ID does the
//!    same when signer, body digest and action all match (and records the
//!    retry's event ID against the same response), and is
//!    [`OperationConflictError`] otherwise;
//! 2. its own checks;
//! 3. its writes, its audit record and the stored response.
//!
//! A failure at any step, including the audit insert or the response insert,
//! rolls everything back. A refused request is not recorded in the replay
//! table: it changed nothing, and repeating it is refused again for the same
//! reason or a stronger one.
//!
//! Other writes ([`Store::set_node_did_if_absent`],
//! [`Store::install_bootstrap_token`], [`Store::set_active_revision`],
//! [`Store::expire_all_challenges`], [`Store::append_audit`]) also append
//! their audit record in the same transaction. Challenge creation and
//! expired-challenge purging are not audited, because they are reachable
//! without authentication.
//!
//! # Audit chain
//!
//! Each record is stored as the exact bytes that were hashed: compact JSON
//! with the fields, in this order, `v` ([`AUDIT_ENCODING_VERSION`]), `seq`,
//! `time`, `node` (the node DID or `null`), `actor` (`"system"`,
//! `"operator"` or a `did:nostr`), `action` and `detail` (a string map with
//! keys in byte order). Its hash is
//! `SHA-256("stratum.audit.v1" ‖ prev_hash ‖ record_bytes)`, where
//! `prev_hash` is the previous record's hash, or 32 zero bytes for the
//! genesis record at sequence 0. Genesis is written when the file is created,
//! before any node DID exists, so its `node` is `null` and its `time` is 0.
//!
//! [`Store::verify_audit`] recomputes every hash from the stored bytes and
//! checks the links, the contiguous sequence and each record's own `seq`, so
//! it detects an edited, removed, inserted or reordered record. It cannot
//! detect records removed from the end, and the chain is unkeyed: anyone who
//! can rewrite the whole file can build a fresh valid chain. Against that it
//! protects only the prefix up to a [`Checkpoint`] held elsewhere (the signed
//! backup manifest, or the value an operator keeps from
//! `stratum audit checkpoint`), which [`Store::verify_audit_against`] checks.
//! The chain records what the controller reported; it does not prove the
//! controller told the truth.
//!
//! [`Store::verify_audit`] also checks the chain's rules: sequence 0 is the
//! genesis record and no other record is, action names are well-formed, the
//! node DID is introduced only by a single `node.did_recorded` record (by
//! `system`, with exactly that DID in its detail), and every later record
//! carries the same DID. The
//! action names in [`action`] are reserved for the store's own operations.
//!
//! # Files
//!
//! The database, its sidecars and every snapshot are owner-only (`0600`)
//! regardless of umask, and opening refuses a file that grants group or
//! other access. The directories holding them should be private as well;
//! [`Store::snapshot_into`] refuses a destination directory that is not.
//!
//! # Snapshots
//!
//! [`Store::snapshot_into`] writes the whole store with `VACUUM INTO`, which
//! is a consistent point-in-time copy and the entire backup boundary, since
//! config and bindings live here. The copy is built under a private staging
//! name and published with a no-replace link only once complete and synced.
//! [`Store::open_read_only`] opens a snapshot for verification.
//!
//! # Example
//!
//! ```
//! use stratum_node_core::{
//!     ChallengeId, ClaimBody, ClaimFields, EventId, NostrSecretKey, Revision, Sha256Digest,
//!     UnixTime,
//! };
//! use stratum_store::{Mutation, Outcome, StoredResponse, Store};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let dir = tempfile::tempdir()?;
//! let mut store = Store::open(dir.path().join("stratum.db"))?;
//! let now = UnixTime::from_secs(1_700_000_000);
//! let node = NostrSecretKey::from_hex(&"06".repeat(32))?.public();
//! let admin = NostrSecretKey::from_hex(&"07".repeat(32))?.public();
//!
//! store.set_node_did_if_absent(node, now)?;
//! store.install_bootstrap_token(b"a-high-entropy-bootstrap-token", now)?;
//!
//! let config = "[node]\nname = \"pod\"\n";
//! let body = ClaimBody::new(ClaimFields {
//!     nonce: ChallengeId::from_bytes([9; 16]),
//!     node,
//!     claimant: admin,
//!     expires_at: UnixTime::from_secs(1_700_000_300),
//!     base_revision: Revision::new(0),
//!     config_sha256: Sha256Digest::of(config.as_bytes()),
//! });
//! store.create_challenge(&body, config, now, 16)?;
//!
//! // The controller has verified the signed claim request.
//! let mutation = Mutation::new(EventId::from_bytes([1; 32]), admin, now)
//!     .with_request_sha256(body.sha256());
//! let token = Some(&b"a-high-entropy-bootstrap-token"[..]);
//! let first = store.claim(&mutation, &body, token, |receipt| {
//!     StoredResponse::new(200, format!("{{\"revision\":{}}}", receipt.revision()).into_bytes())
//! })?;
//! assert!(matches!(first, Outcome::Fresh { .. }));
//!
//! // A repeat of the same request returns the stored response.
//! let again = store.claim(&mutation, &body, None, |_| unreachable!())?;
//! assert!(again.is_replayed());
//! assert_eq!(again.response(), first.response());
//! assert_eq!(store.config_text(Revision::new(1))?.as_deref(), Some(config));
//! # Ok(())
//! # }
//! ```

mod app_key;
mod application;
mod audit;
mod backup_record;
pub use backup_record::{BackupDeletion, BackupTaken};
mod db;
mod egress;
mod error;
mod federation;
mod installation;
mod job;
mod lease;
mod lifecycle;
mod membership;
mod memory;
mod mutation;
#[cfg(test)]
mod plans;
mod receipt;
mod schedule;
mod schema;
mod secret;
mod slot;
mod snapshot;
mod store;

pub use app_key::{
    AppKey, AppKeyError, ConfirmedKeyState, DirectoryAppKey, KeyConfirmation, KeyDisableReason,
    NewAppKey,
};
pub use application::{
    Application, ApplicationDisabled, ApplicationListing, ApplicationState, NewApplication,
};
pub use installation::{
    CleanupRecorded, CleanupReport, Consent, Consented, GrantRecord, GrantState, InstallBounds,
    Installation, InstallationKey, InstallationState, InstallationSummary, InstallationTarget,
    KeyAttached, NewCalendar, NewInstallation, OfferedContainer, Resumed, ScheduleBounds,
    ScheduleChange, SidecarOperation, Withdrawn, WorkspaceMode, MAX_GRANT_CONTAINERS,
    MAX_SCHEDULE_SECS, MIN_SCHEDULE_SECS, SCHEDULE_CHANGES_PER_HOUR, SCHEDULE_CHANGE_WINDOW_SECS,
};
pub use job::{
    Job, JobCounts, JobCreate, JobRef, JobState, NewJob, ResultKind, FIRST_RETRY_DELAY,
    MAX_ATTEMPTS, SECOND_RETRY_DELAY,
};
pub use lease::{
    ClaimArgs, ExpiryCause, JobResult, Lease, LeaseRef, LeaseState, LeaseViewEntry, ResultOutcome,
    MAX_RESULT_RESOURCE_BYTES,
};

pub use audit::{
    action, Actor, AppendAuditError, AuditDetail, AuditEntry, AuditError, AuditRecord, Checkpoint,
    InvalidActionError, ParseCheckpointError, AUDIT_ACTION_MAX_LEN, AUDIT_ENCODING_VERSION,
    AUDIT_HASH_DOMAIN,
};
pub use db::DatabaseError;
pub use egress::{
    EgressConsentRecord, EgressInputs, EgressLeaseInput, EgressOffer, EgressRecorded,
    EgressUsageRow, MAX_REFUSALS_PER_LEASE, MAX_REPORTED_COUNTER, MAX_USAGE_DESTINATIONS_PER_LEASE,
    SECS_PER_DAY,
};
pub use error::{
    ActivateError, ApplicationError, ApplyError, BackupDeleteError, ChallengeError, ClaimError,
    FederationError, InstallationError, InvitationError, JobError, MemberError, MemoryGrantError,
    OpenError, OperationError, PurgeError, RedeemError, SlotError, SnapshotError, TokenError,
};
pub use federation::{
    FederationPeer, InboxCommit, InboxEntry, NamedRecipient, NewInboxMessage, NewOutboxMessage,
    NewPeer, OutboxEntry, RestoreHold, RestoreRecord, RESTORE_HOLD_KEY, RESTORE_HOLD_UNTIL_RELEASE,
};
pub use lifecycle::{
    ArchiveClaim, ArchivePolicy, Measurement, NewArchive, PodData, PurgeBasis, PurgeProgress,
    PurgeStart, PurgeTicket, QuotaState, QuotaUpdate, Removal, RemovalBasis, DEFAULT_REMOVAL_GRACE,
    MIN_PURGE_GRACE,
};
pub use membership::{
    Admission, Confirmation, Intake, Invitation, InvitationState, Member, MemberRows,
    NewInvitation, Provisioning, Redemption, MAX_LAST_ERROR_LEN,
};
pub use memory::{
    MemoryAnswerCommit, MemoryGrant, MemoryRead, MemoryRefusal, MemoryRefusalTally,
    MemoryRemoteRequest, MemoryRemoteState, NewMemoryGrant,
};
pub use mutation::{Mutation, OperationConflictError, Outcome, StoredResponse};
pub use receipt::{DueReceipt, ReceiptCommit};
pub use schedule::{CalendarPass, IntervalPass, MissedReason, MissedRun, CLOCK_STEP_SLACK_SECS};
pub use schema::{APPLICATION_ID, BUSY_TIMEOUT, DB_SCHEMA_VERSION};
pub use secret::{
    HeldSecret, SecretChange, SecretRecord, SecretRecordState, SecretReleaseError,
    SecretsReconciled,
};
pub use slot::{
    MarkerIdentity, OwnerRecord, Quarantine, QuarantineCause, QuarantineSlot, Released, SlotSeen,
    SlotState, WipeFrom, WipeStart, WorkspaceEvidence, WorkspaceSlot,
};
pub use store::{
    Administrator, AppliedRevision, Challenge, ClaimReceipt, NodeDidRecord, Store, TokenInstall,
    MIN_BOOTSTRAP_TOKEN_LEN,
};
