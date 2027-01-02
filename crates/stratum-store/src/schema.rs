//! Opening, version checks and first-time schema creation.

use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use stratum_node_core::UnixTime;

use crate::audit::{self, action, Actor, AuditDetail, AUDIT_ENCODING_VERSION};
use crate::db::DatabaseError;
use crate::error::OpenError;

/// The database schema version this crate reads and writes.
///
/// It is stored in the `meta` table. Version 1 is the Step 1 schema;
/// version 2 (Step 2) adds the `invitation` and `member` tables; version 3
/// (Step 3a) gives invitations a generation and rebuilds `member` with the
/// `suspended` and `removed` states, the generation, the suspension number
/// and the removal, archive, purge and quota columns; version 4 (Step 3b)
/// adds `application`, `installation`, `grant_record`, `app_key`, `job`,
/// `lease` and `workspace_slot`; version 5 (Step 4a) adds `federation_peer`,
/// `federation_outbox` and `federation_inbox`; version 6 (Step 4e) adds
/// `memory_grant`, `memory_request_seen` and `memory_remote_request`;
/// version 7 (Step 4f, slice 1) adds the calendar schedule columns of
/// `installation`, `job.scheduled_for`, and indexes on `lease` and `job`;
/// version 8 (Step 4f, slice 2) adds `installation_secret` and
/// `secret_release`; version 9 (Step 4f, slice 3) adds the tables of the
/// external egress class; version 10 (Step 4f, slice 4b) adds four columns to
/// the two egress tables of version 9 for the LAN class and actuation.
///
/// [`Store::open`](crate::Store::open) migrates a version 1 to 11 file to
/// this version in one immediate transaction, which also appends one
/// `store.migrated` audit record; a failure anywhere in it leaves the file
/// as it was. Each migration step writes its own target version, so the
/// chain cannot skip a step. [`Store::open_read_only`](crate::Store::open_read_only)
/// reads an older file as it is, without migrating it. Opening a
/// database with any other version fails with
/// [`OpenError::UnsupportedSchema`] and changes nothing; so does one whose
/// `audit_encoding_version` is not [`AUDIT_ENCODING_VERSION`]
/// ([`OpenError::UnsupportedAuditEncoding`]). There is no downgrade: a
/// Step 3a binary refuses a version 4 file without changing it, and a
/// binary that knows version 9 refuses a version 10 file. Version 11 adds
/// the nullable `installation.schedule_floor` (issue #46) and touches no
/// cursor; a binary that knows version 10 refuses a version 11 file, and the
/// way back is a restore of a schema 10 backup, which the new binary migrates
/// on open. Version 12 (D07) admits the outbox state `committed` and adds
/// `federation_inbox.receipt`; the same holds of it and a schema 11 backup.
pub const DB_SCHEMA_VERSION: u32 = 12;

/// The schema version that added the durable scheduler floor (issue #46).
pub(crate) const STEP11_SCHEMA_VERSION: u32 = 11;

/// The schema version Step 4f, slice 4b wrote: LAN egress and actuation.
pub(crate) const STEP10_SCHEMA_VERSION: u32 = 10;

/// The schema version Step 4f, slices 1 to 3, wrote at their last: the
/// external class of egress and the tables around it.
pub(crate) const STEP9_SCHEMA_VERSION: u32 = 9;

/// The schema version Step 4f, slice 2, wrote: secrets.
pub(crate) const STEP8_SCHEMA_VERSION: u32 = 8;

/// The schema version Step 4f, slice 1, wrote: calendar schedules and the
/// scheduler's indexes.
pub(crate) const STEP7_SCHEMA_VERSION: u32 = 7;

/// The schema version Step 4e wrote.
pub(crate) const STEP6_SCHEMA_VERSION: u32 = 6;

/// The schema version Step 4a wrote.
pub(crate) const STEP5_SCHEMA_VERSION: u32 = 5;

/// The schema version Step 3b wrote.
pub(crate) const STEP4_SCHEMA_VERSION: u32 = 4;

/// The schema version Step 3a wrote.
pub(crate) const STEP3_SCHEMA_VERSION: u32 = 3;

/// The schema version Step 2 wrote.
pub(crate) const STEP2_SCHEMA_VERSION: u32 = 2;

/// The schema version a new file is created at before the migrations run,
/// and the one its genesis record names.
///
/// A fresh file gets the version 1 schema and genesis record, then every
/// migration up to [`DB_SCHEMA_VERSION`], in the one transaction that
/// creates it, so a new file and a migrated Step 1 file hold the same
/// schema. A fresh file gets no `store.migrated` record: nothing existed to
/// migrate.
pub(crate) const BASE_SCHEMA_VERSION: u32 = 1;

/// The SQLite `application_id` header value stamped on every Stratum store:
/// the ASCII bytes `STRT`.
pub const APPLICATION_ID: i32 = 0x5354_5254;

/// The permission bits of every file the store creates: owner read and
/// write only.
pub(crate) const FILE_MODE: u32 = 0o600;

/// The sidecar files SQLite keeps beside a database.
pub(crate) const SIDECARS: [&str; 3] = ["-wal", "-shm", "-journal"];

/// How long a connection waits for another connection's write lock before
/// reporting the database as busy.
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(10);

/// The version 1 (Step 1) schema.
const SCHEMA: &str = "
CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value INTEGER NOT NULL
) STRICT;

CREATE TABLE node_identity (
    id          INTEGER PRIMARY KEY CHECK (id = 1),
    did         TEXT NOT NULL,
    recorded_at INTEGER NOT NULL
) STRICT;

CREATE TABLE bootstrap_token (
    id           INTEGER PRIMARY KEY CHECK (id = 1),
    sha256       BLOB NOT NULL CHECK (length(sha256) = 32),
    installed_at INTEGER NOT NULL
) STRICT;

CREATE TABLE config_revision (
    revision   INTEGER PRIMARY KEY CHECK (revision >= 1),
    text       TEXT NOT NULL,
    sha256     BLOB NOT NULL CHECK (length(sha256) = 32),
    created_at INTEGER NOT NULL,
    actor      TEXT NOT NULL,
    event_id   BLOB CHECK (event_id IS NULL OR length(event_id) = 32)
) STRICT;

CREATE TABLE config_state (
    id              INTEGER PRIMARY KEY CHECK (id = 1),
    active_revision INTEGER REFERENCES config_revision (revision)
) STRICT;

CREATE TABLE administrator (
    id       INTEGER PRIMARY KEY CHECK (id = 1),
    did      TEXT NOT NULL,
    bound_at INTEGER NOT NULL,
    revision INTEGER NOT NULL REFERENCES config_revision (revision)
) STRICT;

CREATE TABLE challenge (
    id          BLOB PRIMARY KEY CHECK (length(id) = 16),
    claimant    TEXT NOT NULL,
    claim_body  BLOB NOT NULL,
    config_text TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    expires_at  INTEGER NOT NULL
) STRICT;

CREATE TABLE request (
    event_id       BLOB PRIMARY KEY CHECK (length(event_id) = 32),
    operation_id   TEXT UNIQUE,
    actor          TEXT NOT NULL,
    request_sha256 BLOB CHECK (request_sha256 IS NULL OR length(request_sha256) = 32),
    action         TEXT NOT NULL,
    status         INTEGER NOT NULL,
    response       BLOB NOT NULL,
    recorded_at    INTEGER NOT NULL
) STRICT;

CREATE TABLE audit (
    seq       INTEGER PRIMARY KEY CHECK (seq >= 0),
    record    BLOB NOT NULL,
    prev_hash BLOB NOT NULL CHECK (length(prev_hash) = 32),
    hash      BLOB NOT NULL CHECK (length(hash) = 32)
) STRICT;
";

/// The migration from version 1 to version 2: invitations and members.
///
/// An invitation's stored state is `issued`, `redeemed` or `revoked`;
/// `expired` is derived from `expires_at` when it is read. A member row is
/// keyed by the member's DID, so an identity holds at most one membership,
/// and its `operation_id` is the provisioning operation the redemption
/// recorded.
const MIGRATION_V2: &str = "
CREATE TABLE invitation (
    id          BLOB PRIMARY KEY CHECK (length(id) = 16),
    subject     TEXT NOT NULL,
    issuer      TEXT NOT NULL,
    state       TEXT NOT NULL CHECK (state IN ('issued', 'redeemed', 'revoked')),
    issued_at   INTEGER NOT NULL,
    expires_at  INTEGER NOT NULL,
    closed_at   INTEGER
) STRICT;

CREATE TABLE member (
    did            TEXT PRIMARY KEY,
    state          TEXT NOT NULL
                   CHECK (state IN ('reserved', 'provisioned', 'active', 'cancelled')),
    invitation     BLOB NOT NULL UNIQUE REFERENCES invitation (id),
    operation_id   TEXT NOT NULL UNIQUE,
    pod_url        TEXT NOT NULL,
    reserved_at    INTEGER NOT NULL,
    provisioned_at INTEGER,
    activated_at   INTEGER,
    cancelled_at   INTEGER,
    last_error     TEXT
) STRICT;
";

/// The migration from version 2 to version 3 (Step 3a).
///
/// Invitations gain the generation they admit; every earlier invitation
/// admits generation 1. The member table is rebuilt, because its state
/// `CHECK` is a table constraint: the old table is renamed, the new one is
/// created under the final name and the rows are copied with generation 1,
/// suspension number 0 and `over_quota` false, then the old table is
/// dropped. A row already `cancelled` gets `purge_not_before` from its
/// cancellation time plus the grace given to the migration
/// ([`migrate_v2_to_v3`]).
///
/// The constraints say what the columns mean together:
///
/// - `suspended_from` and `suspended_at` are set exactly while `suspended`;
/// - `purge_not_before` is set exactly while `removed` or `cancelled`;
///   `removed_at` exactly while `removed`; `cancelled_at` exactly while
///   `cancelled`;
/// - a `removed` row records either the archive it relied on or who waived
///   it, never both, and no other row records either;
/// - the archive claim, the measurement and the purge progress are each
///   all set or all unset.
const MIGRATION_V3: &str = "
ALTER TABLE invitation ADD COLUMN generation INTEGER NOT NULL DEFAULT 1 CHECK (generation >= 1);

ALTER TABLE member RENAME TO member_v2;

CREATE TABLE member (
    did                 TEXT PRIMARY KEY,
    state               TEXT NOT NULL
                        CHECK (state IN ('reserved', 'provisioned', 'active', 'cancelled',
                                         'suspended', 'removed')),
    invitation          BLOB NOT NULL UNIQUE REFERENCES invitation (id),
    operation_id        TEXT NOT NULL UNIQUE,
    pod_url             TEXT NOT NULL,
    reserved_at         INTEGER NOT NULL,
    provisioned_at      INTEGER,
    activated_at        INTEGER,
    cancelled_at        INTEGER,
    last_error          TEXT,
    generation          INTEGER NOT NULL CHECK (generation >= 1),
    suspension          INTEGER NOT NULL CHECK (suspension >= 0),
    suspended_from      TEXT CHECK (suspended_from IN ('provisioned', 'active')),
    suspended_at        INTEGER,
    removed_at          INTEGER,
    purge_not_before    INTEGER,
    removal_archive     BLOB CHECK (removal_archive IS NULL OR length(removal_archive) = 32),
    removal_waived_by   TEXT,
    archive_event       BLOB CHECK (archive_event IS NULL OR length(archive_event) = 32),
    archive_generation  INTEGER,
    archive_suspension  INTEGER,
    archive_recorded_at INTEGER,
    purge_begun_at      INTEGER,
    purged_at           INTEGER,
    over_quota          INTEGER NOT NULL CHECK (over_quota IN (0, 1)),
    pod_bytes           INTEGER CHECK (pod_bytes IS NULL OR pod_bytes >= 0),
    measured_at         INTEGER,
    measurement_ms      INTEGER CHECK (measurement_ms IS NULL OR measurement_ms >= 0),
    measured_generation INTEGER,
    CHECK ((state = 'suspended') = (suspended_from IS NOT NULL)),
    CHECK ((suspended_from IS NULL) = (suspended_at IS NULL)),
    CHECK ((state IN ('removed', 'cancelled')) = (purge_not_before IS NOT NULL)),
    CHECK ((state = 'removed') = (removed_at IS NOT NULL)),
    CHECK ((state = 'cancelled') = (cancelled_at IS NOT NULL)),
    CHECK (state <> 'removed' OR ((removal_archive IS NULL) <> (removal_waived_by IS NULL))),
    CHECK (state = 'removed' OR (removal_archive IS NULL AND removal_waived_by IS NULL)),
    CHECK ((archive_event IS NULL) = (archive_generation IS NULL)
       AND (archive_event IS NULL) = (archive_suspension IS NULL)
       AND (archive_event IS NULL) = (archive_recorded_at IS NULL)),
    CHECK ((pod_bytes IS NULL) = (measured_at IS NULL)
       AND (pod_bytes IS NULL) = (measurement_ms IS NULL)
       AND (pod_bytes IS NULL) = (measured_generation IS NULL)),
    CHECK (purge_begun_at IS NOT NULL OR purged_at IS NULL),
    CHECK (state IN ('removed', 'cancelled') OR purge_begun_at IS NULL)
) STRICT;
";

/// The copy step of the version 3 migration; `:grace` is the cancelled
/// rows' grace in seconds.
const MIGRATION_V3_COPY: &str = "
INSERT INTO member (did, state, invitation, operation_id, pod_url, reserved_at, provisioned_at,
                    activated_at, cancelled_at, last_error, generation, suspension,
                    purge_not_before, over_quota)
SELECT did, state, invitation, operation_id, pod_url, reserved_at, provisioned_at,
       activated_at, cancelled_at, last_error, 1, 0,
       CASE WHEN state = 'cancelled' THEN cancelled_at + :grace END, 0
FROM member_v2
";

/// The last step of the version 3 migration.
const MIGRATION_V3_DROP: &str = "DROP TABLE member_v2;";

/// The migration from version 3 to version 4 (Step 3b).
///
/// All seven Step 3b tables are created in 3b-1 (E3b.31): `application`,
/// `installation`, `grant_record`, `app_key`, `job`, `lease` and
/// `workspace_slot`.
const MIGRATION_V4: &str = "
CREATE TABLE application (
    id            TEXT PRIMARY KEY,
    name          TEXT NOT NULL,
    version       TEXT NOT NULL,
    image_id      TEXT NOT NULL,
    manifest_json TEXT NOT NULL,
    state         TEXT NOT NULL CHECK (state IN ('approved', 'withdrawn', 'disabled')),
    approved_at   INTEGER NOT NULL,
    withdrawn_at  INTEGER,
    disabled_at   INTEGER,
    updated_at    INTEGER NOT NULL
) STRICT;

CREATE TABLE installation (
    id              TEXT PRIMARY KEY,
    application_id  TEXT NOT NULL REFERENCES application (id),
    owner           TEXT NOT NULL REFERENCES member (did),
    generation      INTEGER NOT NULL CHECK (generation >= 1),
    schedule_secs   INTEGER NOT NULL CHECK (schedule_secs >= 0),
    workspace_mode  TEXT NOT NULL CHECK (workspace_mode IN ('none', 'read', 'write')),
    state           TEXT NOT NULL CHECK (state IN ('pending_consent', 'active', 'withdrawn', 'removed')),
    app_pk          TEXT UNIQUE,
    consent_request BLOB,
    consent_event   BLOB,
    created_at      INTEGER NOT NULL,
    activated_at    INTEGER,
    withdrawn_at    INTEGER,
    removed_at      INTEGER
) STRICT;

CREATE TABLE grant_record (
    installation_id     TEXT NOT NULL REFERENCES installation (id),
    container_path      TEXT NOT NULL,
    offered_turtle      TEXT NOT NULL,
    offered_sha256      BLOB NOT NULL CHECK (length(offered_sha256) = 32),
    state               TEXT NOT NULL CHECK (state IN ('offered', 'consented', 'withdrawn', 'cleanup_reported')),
    consented_at        INTEGER,
    withdrawn_at        INTEGER,
    cleanup_reported_at INTEGER,
    cleanup_event       BLOB,
    PRIMARY KEY (installation_id, container_path)
) STRICT;

CREATE TABLE app_key (
    pk                  TEXT PRIMARY KEY,
    installation_id     TEXT NOT NULL UNIQUE,
    owner               TEXT NOT NULL REFERENCES member (did),
    generation          INTEGER NOT NULL CHECK (generation >= 1),
    origin              TEXT NOT NULL,
    key_rev             INTEGER NOT NULL CHECK (key_rev >= 1),
    enabled             INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
    reason_suspension   INTEGER NOT NULL DEFAULT 0 CHECK (reason_suspension IN (0, 1)),
    reason_application  INTEGER NOT NULL DEFAULT 0 CHECK (reason_application IN (0, 1)),
    reason_withdrawal   INTEGER NOT NULL DEFAULT 0 CHECK (reason_withdrawal IN (0, 1)),
    reason_restore      INTEGER NOT NULL DEFAULT 0 CHECK (reason_restore IN (0, 1)),
    destroyed           INTEGER NOT NULL DEFAULT 0 CHECK (destroyed IN (0, 1)),
    destroy_pending     INTEGER NOT NULL DEFAULT 0 CHECK (destroy_pending IN (0, 1)),
    confirmed_state     TEXT CHECK (confirmed_state IN ('enabled', 'disabled', 'destroyed')),
    confirmed_rev       INTEGER CHECK (confirmed_rev IS NULL OR confirmed_rev >= 1),
    confirmed_boot      TEXT,
    created_at          INTEGER NOT NULL,
    destroyed_at        INTEGER,
    CHECK ((destroyed = 1) = (destroyed_at IS NOT NULL)),
    CHECK (destroyed = 0 OR enabled = 0),
    CHECK ((reason_suspension = 0 AND reason_application = 0
        AND reason_withdrawal = 0 AND reason_restore = 0) OR enabled = 0),
    CHECK ((confirmed_state IS NULL) = (confirmed_rev IS NULL)
       AND (confirmed_state IS NULL) = (confirmed_boot IS NULL))
) STRICT;

CREATE TABLE job (
    id                 TEXT PRIMARY KEY,
    installation_id    TEXT NOT NULL REFERENCES installation (id),
    period             INTEGER NOT NULL,
    generation         INTEGER NOT NULL CHECK (generation >= 1),
    state              TEXT NOT NULL CHECK (state IN ('pending', 'running', 'succeeded', 'failed', 'cancelled', 'conflict', 'skipped')),
    attempts           INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    next_eligible_at   INTEGER,
    outcome            TEXT,
    result_resource    TEXT,
    result_sha256      BLOB CHECK (result_sha256 IS NULL OR length(result_sha256) = 32),
    result_length      INTEGER CHECK (result_length IS NULL OR result_length >= 0),
    result_body_sha256 BLOB CHECK (result_body_sha256 IS NULL OR length(result_body_sha256) = 32),
    exit_code          INTEGER,
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL,
    UNIQUE (installation_id, period)
) STRICT;

CREATE TABLE lease (
    id                 TEXT PRIMARY KEY,
    job_id             TEXT NOT NULL REFERENCES job (id),
    installation_id    TEXT NOT NULL REFERENCES installation (id),
    owner              TEXT NOT NULL REFERENCES member (did),
    generation         INTEGER NOT NULL CHECK (generation >= 1),
    attempt            INTEGER NOT NULL CHECK (attempt >= 1),
    state              TEXT NOT NULL CHECK (state IN ('claimed', 'started', 'ended', 'revoked', 'expired')),
    secret_sha256      BLOB NOT NULL CHECK (length(secret_sha256) = 32),
    deadline           INTEGER NOT NULL,
    container_name     TEXT,
    result_body_sha256 BLOB CHECK (result_body_sha256 IS NULL OR length(result_body_sha256) = 32),
    result_response    BLOB,
    claimed_at         INTEGER NOT NULL,
    started_at         INTEGER,
    ended_at           INTEGER
) STRICT;

CREATE TABLE workspace_slot (
    slot              TEXT PRIMARY KEY,
    state             TEXT NOT NULL CHECK (state IN ('free', 'reserved', 'assigned', 'wipe_pending', 'quarantined')),
    owner             TEXT REFERENCES member (did),
    generation        INTEGER CHECK (generation IS NULL OR generation >= 1),
    total_bytes       INTEGER CHECK (total_bytes IS NULL OR total_bytes >= 0),
    usable_bytes      INTEGER CHECK (usable_bytes IS NULL OR usable_bytes >= 0),
    wipe_begun_at     INTEGER,
    quarantine_reason TEXT,
    updated_at        INTEGER NOT NULL,
    CHECK ((owner IS NULL) = (generation IS NULL)),
    CHECK (state <> 'free' OR owner IS NULL),
    CHECK (state NOT IN ('reserved', 'assigned', 'wipe_pending') OR owner IS NOT NULL),
    UNIQUE (owner, generation)
) STRICT;
";

/// The version 5 (Step 4a) migration: federation peers, durable outbox and
/// deduplicated inbox.
const MIGRATION_V5: &str = "
CREATE TABLE federation_peer (
    peer          TEXT PRIMARY KEY,
    relay_url     TEXT NOT NULL,
    directions    TEXT NOT NULL CHECK (directions IN ('inbound', 'outbound', 'both')),
    allowed_kinds TEXT NOT NULL,
    state         TEXT NOT NULL CHECK (state IN ('trusted', 'withdrawn')),
    updated_at    INTEGER NOT NULL
) STRICT;

CREATE TABLE federation_outbox (
    rumor_id      TEXT PRIMARY KEY CHECK (length(rumor_id) = 64),
    peer          TEXT NOT NULL REFERENCES federation_peer (peer),
    kind          INTEGER NOT NULL,
    wrap_json     TEXT NOT NULL,
    state         TEXT NOT NULL CHECK (state IN ('queued', 'published', 'failed')),
    attempts      INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    relay_ok      INTEGER NOT NULL DEFAULT 0 CHECK (relay_ok IN (0, 1)),
    last_error    TEXT,
    next_retry_at INTEGER NOT NULL,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL
) STRICT;

CREATE INDEX federation_outbox_due ON federation_outbox (state, next_retry_at);

CREATE TABLE federation_inbox (
    sender           TEXT NOT NULL,
    recipient        TEXT NOT NULL,
    rumor_id         TEXT NOT NULL CHECK (length(rumor_id) = 64),
    kind             INTEGER NOT NULL,
    content          TEXT NOT NULL,
    recipient_member TEXT,
    created_at       INTEGER NOT NULL,
    received_at      INTEGER NOT NULL,
    PRIMARY KEY (sender, recipient, rumor_id)
) STRICT;
";

/// The version 6 (Step 4e) migration: memory grants, the granting side's
/// record of executed requests and the asking side's pending requests.
///
/// One live grant per grantor, peer and grantee, enforced by the partial
/// unique index. `authorization` and `request_body` are the signed request
/// that made the grant, kept so it can be verified again at its own time.
const MIGRATION_V6: &str = "
CREATE TABLE memory_grant (
    grant_id       TEXT PRIMARY KEY CHECK (length(grant_id) = 64),
    grantor        TEXT NOT NULL REFERENCES member (did),
    peer           TEXT NOT NULL REFERENCES federation_peer (peer),
    grantee        TEXT NOT NULL,
    namespaces     TEXT NOT NULL,
    access         TEXT NOT NULL CHECK (access IN ('read')),
    expires_at     INTEGER NOT NULL,
    state          TEXT NOT NULL CHECK (state IN ('active', 'revoked')),
    revoked_reason TEXT CHECK (revoked_reason IN
                       ('member', 'peer_withdrawn', 'member_removed', 'replaced')),
    authorization  TEXT NOT NULL,
    request_body   TEXT NOT NULL,
    created_at     INTEGER NOT NULL,
    updated_at     INTEGER NOT NULL,
    CHECK ((state = 'revoked') = (revoked_reason IS NOT NULL))
) STRICT;

CREATE UNIQUE INDEX memory_grant_live ON memory_grant (grantor, peer, grantee)
    WHERE state = 'active';
CREATE INDEX memory_grant_peer ON memory_grant (peer) WHERE state = 'active';

CREATE TABLE memory_request_seen (
    event_id    TEXT PRIMARY KEY CHECK (length(event_id) = 64),
    received_at INTEGER NOT NULL
) STRICT;

CREATE INDEX memory_request_seen_received ON memory_request_seen (received_at);

CREATE TABLE memory_remote_request (
    rumor_id    TEXT PRIMARY KEY CHECK (length(rumor_id) = 64),
    member      TEXT NOT NULL,
    peer        TEXT NOT NULL,
    state       TEXT NOT NULL CHECK (state IN ('pending', 'answered', 'expired')),
    answer      TEXT,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
) STRICT;

CREATE INDEX memory_remote_request_updated ON memory_remote_request (updated_at);
";

/// The version 7 (Step 4f, slice 1) migration: calendar schedules, and the
/// indexes the scheduler's per-second queries need.
///
/// Slice 1 (calendar schedules and fair limits) reads and writes
/// `installation.schedule_cron`, `schedule_missed`, `schedule_paused`,
/// `schedule_cursor`, `schedule_rev`, `schedule_changes_from` and
/// `schedule_changes`, and `job.scheduled_for`. `schedule_tz` holds the zone
/// the schedule is read in: the default `UTC` until slice 4 let a schedule
/// name an IANA zone, with no change to the schema. The
/// migration carries nothing for the later slices of Step 4f (secrets,
/// egress): each brings its own migration with the code that proves it.
///
/// An existing installation keeps its interval: `schedule_cron` is `NULL`,
/// the policy `run_latest`, not paused, revision 1. "Calendar and interval
/// are exclusive" is enforced by the store's code, not by a table
/// constraint, which would mean rebuilding `installation`.
///
/// The indexes exist because `lease` and `job` rows are never deleted,
/// while the scheduler asks every second which jobs wait and which leases
/// are current:
///
/// | Index | Serves |
/// |---|---|
/// | `lease_current_installation` (partial: current leases) | "does this installation hold a current lease" in the claim and in the list of jobs to claim; the node's count of current leases |
/// | `lease_current_owner` (partial: current leases) | a member's count of current leases, in the claim and in the list |
/// | `lease_job` | "has this job ever had a lease" (late jobs), and a job's leases |
/// | `lease_installation` | the installation's most recently claimed lease, which a claim waits to see settled |
/// | `job_pending` (partial: `pending` jobs) | the list of jobs to claim and the late jobs |
/// | `job_in_progress` (partial: `pending` or `running` jobs) | "is a job of this installation in progress" |
///
/// A partial index is used only by a query whose `WHERE` repeats the
/// index's own condition, so the statements that rely on one name it with
/// `INDEXED BY`: a statement edited out of step with its index then fails
/// instead of going back to a scan of the whole table.
/// Step 4f, slice 4: the LAN class and the actuation declaration. Four
/// columns on two tables of slice 3, none of which is read by any query of
/// an earlier step:
///
/// | Column | Holds |
/// |---|---|
/// | `application_egress.lan` | the administrator's approval of the LAN class |
/// | `application_egress.actuation` | the administrator's approval of the application's declaration that it acts on something outside the node |
/// | `installation_egress.lan_json` | the LAN destinations the member consented to (the node's own computation) |
/// | `installation_egress.actuates` | whether the consent covered that declaration |
///
/// Every existing row gets `0` and `[]`: an approval or consent given under
/// slice 3 covers the external class only, and stays exactly that.
const MIGRATION_V10: &str = "
ALTER TABLE application_egress ADD COLUMN lan INTEGER NOT NULL DEFAULT 0 CHECK (lan IN (0, 1));
ALTER TABLE application_egress ADD COLUMN actuation INTEGER NOT NULL DEFAULT 0 CHECK (actuation IN (0, 1));
ALTER TABLE installation_egress ADD COLUMN lan_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE installation_egress ADD COLUMN actuates INTEGER NOT NULL DEFAULT 0 CHECK (actuates IN (0, 1));
";

/// Durable per-installation scheduler floor (issue #46): a backward clock
/// step does not reset `schedule_cursor` below it. It is raised at consent,
/// at every schedule change (set, pause, resume), at a member's resume and
/// at the owner's resume after a restore, and protects only occurrences
/// that were passed over by one of those events. An occurrence that ran is
/// protected by its job, never by the floor. `schedule_hold_noted` holds the
/// end of the hold that was last recorded, so one hold episode writes one
/// audit record, across a restart too.
const MIGRATION_V11: &str = "
ALTER TABLE installation ADD COLUMN schedule_floor INTEGER;
ALTER TABLE installation ADD COLUMN schedule_hold_noted INTEGER;
UPDATE installation
   SET schedule_floor = activated_at
 WHERE schedule_cron IS NOT NULL AND activated_at IS NOT NULL;
";

/// Delivery receipts (D07). SQLite cannot widen a `CHECK`, so the outbox is
/// rebuilt with the same columns and rows, in the same order, to admit
/// `committed`; no table refers to it. `federation_inbox.receipt` says
/// whether a receipt is `due` for the row, was `sent` (is in the outbox), or
/// neither (`none`, which every row from before this version gets).
const MIGRATION_V12: &str = "
CREATE TABLE federation_outbox_v12 (
    rumor_id      TEXT PRIMARY KEY CHECK (length(rumor_id) = 64),
    peer          TEXT NOT NULL REFERENCES federation_peer (peer),
    kind          INTEGER NOT NULL,
    wrap_json     TEXT NOT NULL,
    state         TEXT NOT NULL CHECK (state IN ('queued', 'published', 'committed', 'failed')),
    attempts      INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    relay_ok      INTEGER NOT NULL DEFAULT 0 CHECK (relay_ok IN (0, 1)),
    last_error    TEXT,
    next_retry_at INTEGER NOT NULL,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL
) STRICT;

INSERT INTO federation_outbox_v12
       (rumor_id, peer, kind, wrap_json, state, attempts, relay_ok, last_error,
        next_retry_at, created_at, updated_at)
SELECT rumor_id, peer, kind, wrap_json, state, attempts, relay_ok, last_error,
       next_retry_at, created_at, updated_at
  FROM federation_outbox ORDER BY rowid;

DROP TABLE federation_outbox;
ALTER TABLE federation_outbox_v12 RENAME TO federation_outbox;
CREATE INDEX federation_outbox_due ON federation_outbox (state, next_retry_at);

ALTER TABLE federation_inbox ADD COLUMN receipt TEXT NOT NULL DEFAULT 'none'
    CHECK (receipt IN ('none', 'due', 'sent'));
CREATE INDEX federation_inbox_receipt_due ON federation_inbox (received_at)
    WHERE receipt = 'due';
";

/// Step 4f, slice 2: what the controller knows of each installation's
/// secrets. The signer holds the values; this table holds the names, the
/// state and the identifier of the request that set each, and never a
/// value, a ciphertext or a signature. `secret_release` holds one row per
/// lease and name already released, so that once per lease and name is kept
/// in the store.
/// Step 4f, slice 3: approved egress. Four tables, none of which touches
/// an existing one, so the installation and application selects of the
/// earlier steps stand:
///
/// | Table | Holds |
/// |---|---|
/// | `application_egress` | the administrator's approval of the external class, per application; no row is the same as off |
/// | `installation_egress` | what the member consented to: the node's own computation at consent (destinations and secret names) and its hash; never read from a request |
/// | `egress_usage` | the egress service's cumulative counts per lease, destination and reason (`''` for bytes carried, a reason for a refusal), and whether the audit record for it was written |
/// | `egress_day` | the bytes an owner's leases carried each UTC day |
const MIGRATION_V9: &str = "
CREATE TABLE application_egress (
    application_id TEXT NOT NULL PRIMARY KEY REFERENCES application (id),
    external       INTEGER NOT NULL CHECK (external IN (0, 1)),
    updated_at     INTEGER NOT NULL
) STRICT;

CREATE TABLE installation_egress (
    installation_id   TEXT NOT NULL PRIMARY KEY REFERENCES installation (id),
    terms_sha256      BLOB NOT NULL CHECK (length(terms_sha256) = 32),
    destinations_json TEXT NOT NULL,
    secrets_json      TEXT NOT NULL,
    consented_at      INTEGER NOT NULL
) STRICT;

CREATE TABLE egress_usage (
    lease_id   TEXT NOT NULL REFERENCES lease (id),
    host       TEXT NOT NULL,
    port       INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
    reason     TEXT NOT NULL,
    tunnels    INTEGER NOT NULL CHECK (tunnels >= 0),
    bytes_up   INTEGER NOT NULL CHECK (bytes_up >= 0),
    bytes_down INTEGER NOT NULL CHECK (bytes_down >= 0),
    audited    INTEGER NOT NULL DEFAULT 0 CHECK (audited IN (0, 1)),
    PRIMARY KEY (lease_id, host, port, reason)
) STRICT;

CREATE INDEX egress_usage_unaudited ON egress_usage (lease_id) WHERE audited = 0;

CREATE TABLE egress_day (
    owner TEXT NOT NULL REFERENCES member (did),
    day   INTEGER NOT NULL,
    bytes INTEGER NOT NULL CHECK (bytes >= 0),
    PRIMARY KEY (owner, day)
) STRICT;
";

const MIGRATION_V8: &str = "
CREATE TABLE installation_secret (
    installation_id TEXT NOT NULL REFERENCES installation (id),
    name            TEXT NOT NULL,
    state           TEXT NOT NULL CHECK (state IN ('set', 'missing', 'deleted')),
    event_id        TEXT CHECK (event_id IS NULL OR length(event_id) = 64),
    set_at          INTEGER,
    updated_at      INTEGER NOT NULL,
    PRIMARY KEY (installation_id, name)
) STRICT;

CREATE TABLE secret_release (
    lease_id    TEXT NOT NULL,
    name        TEXT NOT NULL,
    released_at INTEGER NOT NULL,
    PRIMARY KEY (lease_id, name)
) STRICT;
";

const MIGRATION_V7: &str = "
ALTER TABLE installation ADD COLUMN schedule_cron   TEXT;
ALTER TABLE installation ADD COLUMN schedule_tz     TEXT NOT NULL DEFAULT 'UTC';
ALTER TABLE installation ADD COLUMN schedule_missed TEXT NOT NULL DEFAULT 'run_latest'
    CHECK (schedule_missed IN ('run_latest', 'skip'));
ALTER TABLE installation ADD COLUMN schedule_paused INTEGER NOT NULL DEFAULT 0
    CHECK (schedule_paused IN (0, 1));
ALTER TABLE installation ADD COLUMN schedule_cursor INTEGER;
ALTER TABLE installation ADD COLUMN schedule_rev    INTEGER NOT NULL DEFAULT 1;
ALTER TABLE installation ADD COLUMN schedule_changes_from INTEGER;
ALTER TABLE installation ADD COLUMN schedule_changes INTEGER NOT NULL DEFAULT 0
    CHECK (schedule_changes >= 0);
ALTER TABLE job ADD COLUMN scheduled_for INTEGER;

CREATE INDEX lease_current_installation ON lease (installation_id)
    WHERE state IN ('claimed', 'started');
CREATE INDEX lease_current_owner ON lease (owner)
    WHERE state IN ('claimed', 'started');
CREATE INDEX lease_job ON lease (job_id);
CREATE INDEX lease_installation ON lease (installation_id);
CREATE INDEX job_pending ON job (installation_id, created_at, id)
    WHERE state = 'pending';
CREATE INDEX job_in_progress ON job (installation_id)
    WHERE state IN ('pending', 'running');
";

/// What an existing file holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Probe {
    /// No schema objects, application ID or user version: a new or empty
    /// file.
    Fresh,
    /// A Stratum store at version 1, which [`initialise`] migrates and a
    /// read-only handle reads as it is.
    Step1,
    /// A Stratum store at version 2, likewise.
    Step2,
    /// A Stratum store at version 3 (Step 3a), likewise.
    Step3,
    /// A Stratum store at version 4 (Step 3b), likewise.
    Step4,
    /// A Stratum store at version 5 (Step 4a), likewise.
    Step5,
    /// A Stratum store at version 6 (Step 4e), likewise.
    Step6,
    /// A Stratum store at version 7 (Step 4f, slice 1), likewise.
    Step7,
    /// A Stratum store at version 8 (Step 4f, slice 2), likewise.
    Step8,
    /// A Stratum store at version 9 (Step 4f, slice 3), likewise.
    Step9,
    /// A Stratum store at version 10 (Step 4f, slice 4b), likewise.
    Step10,
    /// A Stratum store at version 11 (issue #46), likewise.
    Step11,
    /// A Stratum store at the supported version.
    Current,
}

impl Probe {
    /// The schema version of a store file; `None` for a fresh one.
    pub(crate) fn version(self) -> Option<u32> {
        match self {
            Self::Fresh => None,
            Self::Step1 => Some(BASE_SCHEMA_VERSION),
            Self::Step2 => Some(STEP2_SCHEMA_VERSION),
            Self::Step3 => Some(STEP3_SCHEMA_VERSION),
            Self::Step4 => Some(STEP4_SCHEMA_VERSION),
            Self::Step5 => Some(STEP5_SCHEMA_VERSION),
            Self::Step6 => Some(STEP6_SCHEMA_VERSION),
            Self::Step7 => Some(STEP7_SCHEMA_VERSION),
            Self::Step8 => Some(STEP8_SCHEMA_VERSION),
            Self::Step9 => Some(STEP9_SCHEMA_VERSION),
            Self::Step10 => Some(STEP10_SCHEMA_VERSION),
            Self::Step11 => Some(STEP11_SCHEMA_VERSION),
            Self::Current => Some(DB_SCHEMA_VERSION),
        }
    }
}

/// Opens or creates a store for reading and writing, migrating a version 1
/// or 2 file with `migration`.
pub(crate) fn open_read_write(path: &Path, migration: Migration) -> Result<Connection, OpenError> {
    let path = prepare_file(path, IfMissing::Create)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(&path, flags).map_err(DatabaseError::from)?;
    conn.busy_timeout(BUSY_TIMEOUT)
        .map_err(DatabaseError::from)?;
    conn.pragma_update(None, "foreign_keys", true)
        .map_err(DatabaseError::from)?;
    // Refuse a foreign file or a newer format before anything is written,
    // including the journal-mode switch, which rewrites the file header.
    probe_consistently(&conn)?;
    switch_to_wal(&conn)?;
    conn.pragma_update(None, "synchronous", "FULL")
        .map_err(DatabaseError::from)?;
    // Deleted rows are overwritten with zeros rather than left in free
    // pages: the asking node holds a peer's memory answers in plaintext
    // until they are read or pruned. Old page images may still sit in the
    // write-ahead log until it is checkpointed and reused.
    conn.pragma_update(None, "secure_delete", true)
        .map_err(DatabaseError::from)?;
    initialise(conn, migration)
}

/// What the migration to version 3 needs from the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Migration {
    /// Seconds added to a `cancelled` row's cancellation time to give its
    /// `purge_not_before`; already floored at the minimum grace.
    pub(crate) cancelled_grace_secs: i64,
}

/// Opens an existing store read-only, for example a snapshot, and returns
/// its schema version. A version 1 file is read as it is.
pub(crate) fn open_read_only(path: &Path) -> Result<(Connection, u32), OpenError> {
    let path = prepare_file(path, IfMissing::LeaveToSqlite)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(&path, flags).map_err(DatabaseError::from)?;
    conn.busy_timeout(BUSY_TIMEOUT)
        .map_err(DatabaseError::from)?;
    conn.pragma_update(None, "query_only", true)
        .map_err(DatabaseError::from)?;
    match probe_consistently(&conn)?.version() {
        Some(version) => Ok((conn, version)),
        None => Err(OpenError::NotStratumDatabase),
    }
}

/// What [`prepare_file`] does when the database file does not exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IfMissing {
    /// Create it, empty and owner-only.
    Create,
    /// Leave it missing; SQLite reports the failure to open it.
    LeaveToSqlite,
}

/// Resolves `path`, creates the file owner-only when it is missing
/// and `missing` says so, and checks the file and any sidecar before SQLite
/// sees them.
///
/// The bundled SQLite is built with URI filenames enabled globally, so a
/// relative name such as `file:x.db` would name `x.db` to SQLite but
/// `file:x.db` to the filesystem. The path is resolved with
/// [`resolve_parent`], so it starts with `/` and is never reinterpreted,
/// and both see the same file.
///
/// A new file is created with `O_EXCL` (which refuses a symlink) and mode
/// `0600`, then set to `0600` explicitly so a umask that clears owner bits
/// cannot leave it unreadable. SQLite gives `-wal`, `-shm` and `-journal`
/// files the main file's mode.
fn prepare_file(path: &Path, missing: IfMissing) -> Result<PathBuf, OpenError> {
    let path = resolve_parent(path).map_err(|error| OpenError::Io(error.kind()))?;
    if missing == IfMissing::Create {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(FILE_MODE)
            .open(&path)
        {
            Ok(file) => file
                .set_permissions(fs::Permissions::from_mode(FILE_MODE))
                .map_err(|error| OpenError::Io(error.kind()))?,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(OpenError::Io(error.kind())),
        }
    }
    match check_private_file(&path) {
        // A missing file opened read-only is reported by SQLite, as before.
        Err(OpenError::Io(ErrorKind::NotFound)) if missing == IfMissing::LeaveToSqlite => {
            return Ok(path);
        }
        other => other?,
    }
    for suffix in SIDECARS {
        match check_private_file(&with_suffix(&path, suffix)) {
            Err(OpenError::Io(ErrorKind::NotFound)) => {}
            other => other?,
        }
    }
    Ok(path)
}

/// Returns `path` with its directory canonicalised: absolute, and free of
/// symbolic links and `.` or `..` components, with the final name kept as
/// given.
///
/// SQLite is opened with `SQLITE_OPEN_NOFOLLOW`, which refuses a symlink in
/// any component of the path. Resolving the directory here means a state or
/// backup directory reached through a symlink still works, while a symlink
/// as the file itself is still refused. The result starts with `/`, so
/// SQLite never reads it as a URI.
pub(crate) fn resolve_parent(path: &Path) -> std::io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let (Some(parent), Some(name)) = (absolute.parent(), absolute.file_name()) else {
        return Err(ErrorKind::InvalidInput.into());
    };
    Ok(fs::canonicalize(parent)?.join(name))
}

/// Refuses anything at `path` but a regular, owner-only file.
fn check_private_file(path: &Path) -> Result<(), OpenError> {
    let meta = fs::symlink_metadata(path).map_err(|error| OpenError::Io(error.kind()))?;
    if !meta.file_type().is_file() {
        return Err(OpenError::NotRegularFile);
    }
    let mode = meta.permissions().mode() & 0o7777;
    if mode & 0o077 != 0 {
        return Err(OpenError::InsecurePermissions { mode });
    }
    Ok(())
}

/// Returns `path` with `suffix` appended to its last component.
pub(crate) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Switches the file to write-ahead logging.
///
/// Two connections switching a rollback-journal file at once each hold a
/// shared lock and want an exclusive one. SQLite reports that deadlock as
/// `SQLITE_BUSY` at once, without calling the busy handler, so the loser
/// retries here, within [`BUSY_TIMEOUT`]. Once the file is in WAL mode the
/// switch is a no-op.
fn switch_to_wal(conn: &Connection) -> Result<(), OpenError> {
    let deadline = Instant::now() + BUSY_TIMEOUT;
    loop {
        match conn
            .pragma_update_and_check(None, "journal_mode", "wal", |row| row.get::<_, String>(0))
        {
            Ok(mode) if mode.eq_ignore_ascii_case("wal") => return Ok(()),
            Ok(_) => return Err(OpenError::WalUnavailable),
            Err(error) => {
                let error = DatabaseError::from(error);
                if !error.is_busy() || Instant::now() >= deadline {
                    return Err(error.into());
                }
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

/// Runs [`probe`] inside one read transaction, so its several statements
/// see a single snapshot even while another process creates the schema.
fn probe_consistently(conn: &Connection) -> Result<Probe, OpenError> {
    let tx = conn.unchecked_transaction().map_err(DatabaseError::from)?;
    let probe = probe(&tx)?;
    tx.finish().map_err(DatabaseError::from)?;
    Ok(probe)
}

/// Creates the schema and genesis record if the file is fresh, and
/// migrates a version 1 or 2 file. Runs in an immediate transaction and
/// probes again inside it, so two processes opening one file create or
/// migrate the schema exactly once; a failure at any step rolls all of it
/// back.
///
/// A fresh file is created at version 1 and taken through every migration,
/// so a new file and a migrated one hold the same schema text.
#[expect(
    clippy::too_many_lines,
    reason = "one arm per schema version, each a run of the later migrations"
)]
fn initialise(mut conn: Connection, migration: Migration) -> Result<Connection, OpenError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(DatabaseError::from)?;
    match probe(&tx)? {
        Probe::Fresh => {
            tx.execute_batch(SCHEMA).map_err(DatabaseError::from)?;
            tx.pragma_update(None, "application_id", APPLICATION_ID)
                .map_err(DatabaseError::from)?;
            tx.execute(
                "INSERT INTO meta (key, value) VALUES ('schema_version', ?1), ('audit_encoding_version', ?2)",
                params![BASE_SCHEMA_VERSION, AUDIT_ENCODING_VERSION],
            )
            .map_err(DatabaseError::from)?;
            tx.execute(
                "INSERT INTO config_state (id, active_revision) VALUES (1, NULL)",
                [],
            )
            .map_err(DatabaseError::from)?;
            audit::append(
                &tx,
                UnixTime::from_secs(0),
                Actor::System,
                action::GENESIS,
                &AuditDetail::from([(
                    "schema_version".to_owned(),
                    BASE_SCHEMA_VERSION.to_string(),
                )]),
            )?;
            migrate_v1_to_v2(&tx)?;
            migrate_v2_to_v3(&tx, migration)?;
            migrate_v3_to_v4(&tx)?;
            migrate_v4_to_v5(&tx)?;
            migrate_v5_to_v6(&tx)?;
            migrate_v6_to_v7(&tx)?;
            migrate_v7_to_v8(&tx)?;
            migrate_v8_to_v9(&tx)?;
            migrate_v9_to_v10(&tx)?;
            migrate_v10_to_v11(&tx)?;
            migrate_v11_to_v12(&tx)?;
        }
        Probe::Step1 => {
            migrate_v1_to_v2(&tx)?;
            migrate_v2_to_v3(&tx, migration)?;
            migrate_v3_to_v4(&tx)?;
            migrate_v4_to_v5(&tx)?;
            migrate_v5_to_v6(&tx)?;
            migrate_v6_to_v7(&tx)?;
            migrate_v7_to_v8(&tx)?;
            migrate_v8_to_v9(&tx)?;
            migrate_v9_to_v10(&tx)?;
            migrate_v10_to_v11(&tx)?;
            migrate_v11_to_v12(&tx)?;
            record_migration(&tx, BASE_SCHEMA_VERSION, migration)?;
        }
        Probe::Step2 => {
            migrate_v2_to_v3(&tx, migration)?;
            migrate_v3_to_v4(&tx)?;
            migrate_v4_to_v5(&tx)?;
            migrate_v5_to_v6(&tx)?;
            migrate_v6_to_v7(&tx)?;
            migrate_v7_to_v8(&tx)?;
            migrate_v8_to_v9(&tx)?;
            migrate_v9_to_v10(&tx)?;
            migrate_v10_to_v11(&tx)?;
            migrate_v11_to_v12(&tx)?;
            record_migration(&tx, STEP2_SCHEMA_VERSION, migration)?;
        }
        Probe::Step3 => {
            migrate_v3_to_v4(&tx)?;
            migrate_v4_to_v5(&tx)?;
            migrate_v5_to_v6(&tx)?;
            migrate_v6_to_v7(&tx)?;
            migrate_v7_to_v8(&tx)?;
            migrate_v8_to_v9(&tx)?;
            migrate_v9_to_v10(&tx)?;
            migrate_v10_to_v11(&tx)?;
            migrate_v11_to_v12(&tx)?;
            record_migration(&tx, STEP3_SCHEMA_VERSION, migration)?;
        }
        Probe::Step4 => {
            migrate_v4_to_v5(&tx)?;
            migrate_v5_to_v6(&tx)?;
            migrate_v6_to_v7(&tx)?;
            migrate_v7_to_v8(&tx)?;
            migrate_v8_to_v9(&tx)?;
            migrate_v9_to_v10(&tx)?;
            migrate_v10_to_v11(&tx)?;
            migrate_v11_to_v12(&tx)?;
            record_migration(&tx, STEP4_SCHEMA_VERSION, migration)?;
        }
        Probe::Step5 => {
            migrate_v5_to_v6(&tx)?;
            migrate_v6_to_v7(&tx)?;
            migrate_v7_to_v8(&tx)?;
            migrate_v8_to_v9(&tx)?;
            migrate_v9_to_v10(&tx)?;
            migrate_v10_to_v11(&tx)?;
            migrate_v11_to_v12(&tx)?;
            record_migration(&tx, STEP5_SCHEMA_VERSION, migration)?;
        }
        Probe::Step6 => {
            migrate_v6_to_v7(&tx)?;
            migrate_v7_to_v8(&tx)?;
            migrate_v8_to_v9(&tx)?;
            migrate_v9_to_v10(&tx)?;
            migrate_v10_to_v11(&tx)?;
            migrate_v11_to_v12(&tx)?;
            record_migration(&tx, STEP6_SCHEMA_VERSION, migration)?;
        }
        Probe::Step7 => {
            migrate_v7_to_v8(&tx)?;
            migrate_v8_to_v9(&tx)?;
            migrate_v9_to_v10(&tx)?;
            migrate_v10_to_v11(&tx)?;
            migrate_v11_to_v12(&tx)?;
            record_migration(&tx, STEP7_SCHEMA_VERSION, migration)?;
        }
        Probe::Step8 => {
            migrate_v8_to_v9(&tx)?;
            migrate_v9_to_v10(&tx)?;
            migrate_v10_to_v11(&tx)?;
            migrate_v11_to_v12(&tx)?;
            record_migration(&tx, STEP8_SCHEMA_VERSION, migration)?;
        }
        Probe::Step9 => {
            migrate_v9_to_v10(&tx)?;
            migrate_v10_to_v11(&tx)?;
            migrate_v11_to_v12(&tx)?;
            record_migration(&tx, STEP9_SCHEMA_VERSION, migration)?;
        }
        Probe::Step10 => {
            migrate_v10_to_v11(&tx)?;
            migrate_v11_to_v12(&tx)?;
            record_migration(&tx, STEP10_SCHEMA_VERSION, migration)?;
        }
        Probe::Step11 => {
            migrate_v11_to_v12(&tx)?;
            record_migration(&tx, STEP11_SCHEMA_VERSION, migration)?;
        }
        Probe::Current => {}
    }
    check_foreign_keys(&tx)?;
    tx.commit().map_err(DatabaseError::from)?;
    Ok(conn)
}

/// Appends the one `store.migrated` record of a migration from `from`.
fn record_migration(conn: &Connection, from: u32, migration: Migration) -> Result<(), OpenError> {
    audit::append(
        conn,
        migration_time(conn)?,
        Actor::System,
        action::STORE_MIGRATED,
        &AuditDetail::from([
            ("from".to_owned(), from.to_string()),
            ("to".to_owned(), DB_SCHEMA_VERSION.to_string()),
            (
                "cancelled_grace_secs".to_owned(),
                migration.cancelled_grace_secs.to_string(),
            ),
        ]),
    )?;
    Ok(())
}

/// Refuses to commit a schema change that left a dangling foreign key.
fn check_foreign_keys(conn: &Connection) -> Result<(), OpenError> {
    let dangling: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_foreign_key_check)",
            [],
            |row| row.get(0),
        )
        .map_err(DatabaseError::from)?;
    if dangling {
        return Err(DatabaseError::corrupt("foreign key").into());
    }
    Ok(())
}

/// Moves `meta.schema_version` from `from` to `to`, failing unless exactly
/// one row held `from`.
fn set_schema_version(conn: &Connection, from: u32, to: u32) -> Result<(), OpenError> {
    let changed = conn
        .execute(
            "UPDATE meta SET value = ?2 WHERE key = 'schema_version' AND value = ?1",
            params![from, to],
        )
        .map_err(DatabaseError::from)?;
    if changed != 1 {
        return Err(DatabaseError::corrupt("schema version").into());
    }
    Ok(())
}

/// Runs the version 2 migration inside the caller's transaction and
/// writes version 2.
fn migrate_v1_to_v2(conn: &Connection) -> Result<(), OpenError> {
    conn.execute_batch(MIGRATION_V2)
        .map_err(DatabaseError::from)?;
    // The literal versions of this step (contract, "Store"): it must not
    // move when a later step changes the current version.
    set_schema_version(conn, 1, 2)
}

/// Runs the version 3 migration inside the caller's transaction and
/// writes version 3. `migration` gives the grace for rows already
/// `cancelled`.
fn migrate_v2_to_v3(conn: &Connection, migration: Migration) -> Result<(), OpenError> {
    conn.execute_batch(MIGRATION_V3)
        .map_err(DatabaseError::from)?;
    conn.execute(
        MIGRATION_V3_COPY,
        rusqlite::named_params! { ":grace": migration.cancelled_grace_secs },
    )
    .map_err(DatabaseError::from)?;
    conn.execute_batch(MIGRATION_V3_DROP)
        .map_err(DatabaseError::from)?;
    // The literal versions of this step (contract, "Store"): it must not
    // move when a later step changes `DB_SCHEMA_VERSION`.
    set_schema_version(conn, 2, 3)
}

/// Runs the version 4 migration inside the caller's transaction and writes
/// version 4.
fn migrate_v3_to_v4(conn: &Connection) -> Result<(), OpenError> {
    conn.execute_batch(MIGRATION_V4)
        .map_err(DatabaseError::from)?;
    // The literal versions of this step (contract, "Store"): it must not
    // move when a later step changes `DB_SCHEMA_VERSION`.
    set_schema_version(conn, 3, 4)
}

/// Runs the version 5 migration inside the caller's transaction and writes
/// version 5.
fn migrate_v4_to_v5(conn: &Connection) -> Result<(), OpenError> {
    conn.execute_batch(MIGRATION_V5)
        .map_err(DatabaseError::from)?;
    set_schema_version(conn, 4, 5)
}

/// Runs the version 6 migration inside the caller's transaction and writes
/// version 6.
fn migrate_v5_to_v6(conn: &Connection) -> Result<(), OpenError> {
    conn.execute_batch(MIGRATION_V6)
        .map_err(DatabaseError::from)?;
    set_schema_version(conn, 5, 6)
}

/// Runs the version 7 migration inside the caller's transaction and writes
/// version 7.
fn migrate_v6_to_v7(conn: &Connection) -> Result<(), OpenError> {
    conn.execute_batch(MIGRATION_V7)
        .map_err(DatabaseError::from)?;
    set_schema_version(conn, 6, 7)
}

/// Runs the version 8 migration inside the caller's transaction and writes
/// version 8.
fn migrate_v7_to_v8(conn: &Connection) -> Result<(), OpenError> {
    conn.execute_batch(MIGRATION_V8)
        .map_err(DatabaseError::from)?;
    set_schema_version(conn, 7, 8)
}

/// Runs the version 9 migration inside the caller's transaction and writes
/// version 9.
fn migrate_v8_to_v9(conn: &Connection) -> Result<(), OpenError> {
    conn.execute_batch(MIGRATION_V9)
        .map_err(DatabaseError::from)?;
    set_schema_version(conn, 8, 9)
}

/// Runs the version 10 migration inside the caller's transaction and
/// writes version 10.
fn migrate_v9_to_v10(conn: &Connection) -> Result<(), OpenError> {
    conn.execute_batch(MIGRATION_V10)
        .map_err(DatabaseError::from)?;
    set_schema_version(conn, 9, 10)
}

/// Runs the version 11 migration inside the caller's transaction and
/// writes version 11.
fn migrate_v10_to_v11(conn: &Connection) -> Result<(), OpenError> {
    conn.execute_batch(MIGRATION_V11)
        .map_err(DatabaseError::from)?;
    set_schema_version(conn, 10, 11)
}

/// Runs the version 12 migration inside the caller's transaction and
/// writes version 12.
fn migrate_v11_to_v12(conn: &Connection) -> Result<(), OpenError> {
    conn.execute_batch(MIGRATION_V12)
        .map_err(DatabaseError::from)?;
    set_schema_version(conn, 11, 12)
}

/// The time stamped on the migration record: the store has no clock, so it
/// is the latest time already in the audit chain, which keeps the chain's
/// times non-decreasing.
fn migration_time(conn: &Connection) -> Result<UnixTime, OpenError> {
    let latest = audit::latest_time(conn)?;
    Ok(latest.unwrap_or(UnixTime::from_secs(0)))
}

/// Classifies the file without writing to it.
///
/// A file is fresh only when it is truly empty: no schema object of any
/// kind, and a zero `application_id` and `user_version`. Anything else
/// without the `meta` table belongs to someone else. A file with `meta` must
/// carry [`APPLICATION_ID`], [`DB_SCHEMA_VERSION`], version 2 or version 1,
/// and [`AUDIT_ENCODING_VERSION`].
fn probe(conn: &Connection) -> Result<Probe, OpenError> {
    let application_id: i32 = conn
        .query_row("PRAGMA application_id", [], |row| row.get(0))
        .map_err(DatabaseError::from)?;
    let has_meta: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'meta')",
            [],
            |row| row.get(0),
        )
        .map_err(DatabaseError::from)?;
    if !has_meta {
        let objects: i64 = conn
            .query_row("SELECT count(*) FROM sqlite_schema", [], |row| row.get(0))
            .map_err(DatabaseError::from)?;
        let user_version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(DatabaseError::from)?;
        return if objects == 0 && application_id == 0 && user_version == 0 {
            Ok(Probe::Fresh)
        } else {
            Err(OpenError::NotStratumDatabase)
        };
    }
    if application_id != APPLICATION_ID {
        return Err(OpenError::NotStratumDatabase);
    }
    let Some(version) = meta_value(conn, "schema_version")? else {
        return Err(OpenError::NotStratumDatabase);
    };
    let probe = if version == i64::from(DB_SCHEMA_VERSION) {
        Probe::Current
    } else if version == i64::from(STEP11_SCHEMA_VERSION) {
        Probe::Step11
    } else if version == i64::from(STEP10_SCHEMA_VERSION) {
        Probe::Step10
    } else if version == i64::from(STEP9_SCHEMA_VERSION) {
        Probe::Step9
    } else if version == i64::from(STEP8_SCHEMA_VERSION) {
        Probe::Step8
    } else if version == i64::from(STEP7_SCHEMA_VERSION) {
        Probe::Step7
    } else if version == i64::from(STEP6_SCHEMA_VERSION) {
        Probe::Step6
    } else if version == i64::from(STEP5_SCHEMA_VERSION) {
        Probe::Step5
    } else if version == i64::from(STEP4_SCHEMA_VERSION) {
        Probe::Step4
    } else if version == i64::from(STEP3_SCHEMA_VERSION) {
        Probe::Step3
    } else if version == i64::from(STEP2_SCHEMA_VERSION) {
        Probe::Step2
    } else if version == i64::from(BASE_SCHEMA_VERSION) {
        Probe::Step1
    } else {
        return Err(OpenError::UnsupportedSchema {
            found: version,
            supported: DB_SCHEMA_VERSION,
        });
    };
    let encoding = meta_value(conn, "audit_encoding_version")?;
    if encoding != Some(i64::from(AUDIT_ENCODING_VERSION)) {
        return Err(OpenError::UnsupportedAuditEncoding {
            found: encoding,
            supported: AUDIT_ENCODING_VERSION,
        });
    }
    Ok(probe)
}

fn meta_value(conn: &Connection, key: &str) -> Result<Option<i64>, OpenError> {
    Ok(conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
            row.get(0)
        })
        .optional()
        .map_err(DatabaseError::from)?)
}
