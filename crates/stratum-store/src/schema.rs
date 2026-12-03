//! Opening, version checks and first-time schema creation.

use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use stratum_node_core::UnixTime;

use crate::audit::{self, action, Actor, AuditDetail, AUDIT_ENCODING_VERSION};
use crate::db::DatabaseError;
use crate::error::OpenError;

/// The database schema version this crate reads and writes.
///
/// It is stored in the `meta` table. Opening a database with any other
/// version fails with [`OpenError::UnsupportedSchema`] and changes nothing.
pub const DB_SCHEMA_VERSION: u32 = 1;

/// The SQLite `application_id` header value stamped on every Stratum store:
/// the ASCII bytes `STRT`.
pub const APPLICATION_ID: i32 = 0x5354_5254;

/// How long a connection waits for another connection's write lock before
/// reporting the database as busy.
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(10);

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

/// What an existing file holds.
enum Probe {
    /// No tables at all: a new or empty file.
    Fresh,
    /// A Stratum store at the supported version.
    Current,
}

/// Opens or creates a store for reading and writing.
pub(crate) fn open_read_write(path: &Path) -> Result<Connection, OpenError> {
    let conn = Connection::open(path).map_err(DatabaseError::from)?;
    conn.busy_timeout(BUSY_TIMEOUT)
        .map_err(DatabaseError::from)?;
    conn.pragma_update(None, "foreign_keys", true)
        .map_err(DatabaseError::from)?;
    // Refuse a foreign file or a newer schema before anything is written,
    // including the journal-mode switch, which rewrites the file header.
    probe_consistently(&conn)?;
    switch_to_wal(&conn)?;
    conn.pragma_update(None, "synchronous", "FULL")
        .map_err(DatabaseError::from)?;
    initialise(conn)
}

/// Opens an existing store read-only, for example a snapshot.
pub(crate) fn open_read_only(path: &Path) -> Result<Connection, OpenError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags).map_err(DatabaseError::from)?;
    conn.busy_timeout(BUSY_TIMEOUT)
        .map_err(DatabaseError::from)?;
    conn.pragma_update(None, "query_only", true)
        .map_err(DatabaseError::from)?;
    match probe_consistently(&conn)? {
        Probe::Current => Ok(conn),
        Probe::Fresh => Err(OpenError::NotStratumDatabase),
    }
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

/// Creates the schema and genesis record if the file is fresh. Runs in an
/// immediate transaction and probes again inside it, so two processes
/// opening one fresh file create the schema exactly once.
fn initialise(mut conn: Connection) -> Result<Connection, OpenError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(DatabaseError::from)?;
    if let Probe::Fresh = probe(&tx)? {
        tx.execute_batch(SCHEMA).map_err(DatabaseError::from)?;
        tx.pragma_update(None, "application_id", APPLICATION_ID)
            .map_err(DatabaseError::from)?;
        tx.execute(
            "INSERT INTO meta (key, value) VALUES ('schema_version', ?1), ('audit_encoding_version', ?2)",
            params![DB_SCHEMA_VERSION, AUDIT_ENCODING_VERSION],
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
            &AuditDetail::from([("schema_version".to_owned(), DB_SCHEMA_VERSION.to_string())]),
        )?;
    }
    tx.commit().map_err(DatabaseError::from)?;
    Ok(conn)
}

/// Classifies the file without writing to it.
fn probe(conn: &Connection) -> Result<Probe, OpenError> {
    let has_meta: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'meta')",
            [],
            |row| row.get(0),
        )
        .map_err(DatabaseError::from)?;
    if !has_meta {
        let user_objects: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'",
                [],
                |row| row.get(0),
            )
            .map_err(DatabaseError::from)?;
        return if user_objects == 0 {
            Ok(Probe::Fresh)
        } else {
            Err(OpenError::NotStratumDatabase)
        };
    }
    let application_id: i32 = conn
        .query_row("PRAGMA application_id", [], |row| row.get(0))
        .map_err(DatabaseError::from)?;
    if application_id != APPLICATION_ID {
        return Err(OpenError::NotStratumDatabase);
    }
    let version: Option<i64> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(DatabaseError::from)?;
    let Some(version) = version else {
        return Err(OpenError::NotStratumDatabase);
    };
    if version == i64::from(DB_SCHEMA_VERSION) {
        Ok(Probe::Current)
    } else {
        Err(OpenError::UnsupportedSchema {
            found: version,
            supported: DB_SCHEMA_VERSION,
        })
    }
}
