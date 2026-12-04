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
/// version 2 adds the `invitation` and `member` tables.
///
/// [`Store::open`](crate::Store::open) migrates a version 1 file to this
/// version in one immediate transaction, which also appends a
/// `store.migrated` audit record; a failure anywhere in it leaves the file
/// at version 1. [`Store::open_read_only`](crate::Store::open_read_only)
/// reads a version 1 file as it is, without migrating it. Opening a
/// database with any other version fails with
/// [`OpenError::UnsupportedSchema`] and changes nothing; so does one whose
/// `audit_encoding_version` is not [`AUDIT_ENCODING_VERSION`]
/// ([`OpenError::UnsupportedAuditEncoding`]).
pub const DB_SCHEMA_VERSION: u32 = 2;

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

/// What an existing file holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Probe {
    /// No schema objects, application ID or user version: a new or empty
    /// file.
    Fresh,
    /// A Stratum store at version 1, which [`initialise`] migrates and a
    /// read-only handle reads as it is.
    Step1,
    /// A Stratum store at the supported version.
    Current,
}

impl Probe {
    /// The schema version of a store file; `None` for a fresh one.
    pub(crate) fn version(self) -> Option<u32> {
        match self {
            Self::Fresh => None,
            Self::Step1 => Some(1),
            Self::Current => Some(DB_SCHEMA_VERSION),
        }
    }
}

/// Opens or creates a store for reading and writing, migrating a version 1
/// file.
pub(crate) fn open_read_write(path: &Path) -> Result<Connection, OpenError> {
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
    initialise(conn)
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
/// migrates a version 1 file. Runs in an immediate transaction and probes
/// again inside it, so two processes opening one file create or migrate the
/// schema exactly once; a failure at any step rolls all of it back.
fn initialise(mut conn: Connection) -> Result<Connection, OpenError> {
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
        }
        Probe::Step1 => {
            migrate_v1_to_v2(&tx)?;
            audit::append(
                &tx,
                migration_time(&tx)?,
                Actor::System,
                action::STORE_MIGRATED,
                &AuditDetail::from([
                    ("from".to_owned(), BASE_SCHEMA_VERSION.to_string()),
                    ("to".to_owned(), DB_SCHEMA_VERSION.to_string()),
                ]),
            )?;
        }
        Probe::Current => {}
    }
    tx.commit().map_err(DatabaseError::from)?;
    Ok(conn)
}

/// Runs the version 2 migration inside the caller's transaction.
fn migrate_v1_to_v2(conn: &Connection) -> Result<(), OpenError> {
    conn.execute_batch(MIGRATION_V2)
        .map_err(DatabaseError::from)?;
    let changed = conn
        .execute(
            "UPDATE meta SET value = ?1 WHERE key = 'schema_version' AND value = 1",
            params![DB_SCHEMA_VERSION],
        )
        .map_err(DatabaseError::from)?;
    if changed != 1 {
        return Err(DatabaseError::corrupt("schema version").into());
    }
    Ok(())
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
/// carry [`APPLICATION_ID`], [`DB_SCHEMA_VERSION`] or version 1, and
/// [`AUDIT_ENCODING_VERSION`].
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
