//! The opaque database error and small conversion helpers shared by every
//! module.

use std::fmt;

use rusqlite::Connection;
use stratum_node_core::{DidNostr, Revision, UnixTime};

/// A failure in the underlying database, or stored data that does not decode.
///
/// The error is deliberately opaque. SQLite messages can quote SQL text, so
/// neither [`Display`](fmt::Display) nor [`Debug`] includes them; only the
/// SQLite result code is kept, which is enough to tell a busy database from a
/// read-only one or a full disk.
#[derive(Clone, PartialEq, Eq)]
pub struct DatabaseError {
    kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    /// SQLite reported a failure with this extended result code.
    Sqlite { code: i32 },
    /// The driver failed without an SQLite result code (for example a type
    /// conversion, or a path that is not valid UTF-8).
    Driver,
    /// A stored value does not decode as the type the schema promises.
    Corrupt {
        what: &'static str,
        row_id: Option<String>,
    },
    /// A value is too large to store in an SQLite integer.
    OutOfRange,
}

impl DatabaseError {
    pub(crate) fn corrupt(what: &'static str) -> Self {
        Self {
            kind: Kind::Corrupt { what, row_id: None },
        }
    }

    /// Attaches a sanitized, bounded row identifier (such as a member DID) to
    /// a `Corrupt` error so operators can locate the damaged row in logs while
    /// preserving fail-closed behaviour.
    pub(crate) fn with_row_id(mut self, id: &str) -> Self {
        if let Kind::Corrupt { row_id, .. } = &mut self.kind {
            if row_id.is_none() {
                let safe: String = id.chars().filter(char::is_ascii_graphic).take(96).collect();
                if !safe.is_empty() {
                    *row_id = Some(safe);
                }
            }
        }
        self
    }

    /// Whether the error is about one row's contents: a value that does not
    /// decode, or a column whose type or text encoding is wrong. Narrower
    /// than [`is_corrupt`](Self::is_corrupt): a failure SQLite reported with
    /// a result code (a busy, unreadable or damaged file) and any other
    /// driver failure (a column index that does not exist) are not, since
    /// they say nothing about which rows are sound.
    pub(crate) fn is_row_decode(&self) -> bool {
        matches!(self.kind, Kind::Corrupt { .. })
    }

    pub(crate) fn out_of_range() -> Self {
        Self {
            kind: Kind::OutOfRange,
        }
    }

    /// Returns the SQLite extended result code, when SQLite reported one.
    pub fn sqlite_code(&self) -> Option<i32> {
        match self.kind {
            Kind::Sqlite { code } => Some(code),
            _ => None,
        }
    }

    /// Returns `true` when the database was locked by another connection for
    /// longer than the busy timeout.
    pub fn is_busy(&self) -> bool {
        self.primary_code() == Some(rusqlite::ffi::SQLITE_BUSY)
    }

    /// Returns `true` when a write was attempted on a read-only handle or
    /// file.
    pub fn is_read_only(&self) -> bool {
        self.primary_code() == Some(rusqlite::ffi::SQLITE_READONLY)
    }

    /// Returns `true` when stored data failed to decode, which indicates
    /// corruption or tampering rather than a transient failure.
    pub fn is_corrupt(&self) -> bool {
        matches!(self.kind, Kind::Corrupt { .. })
            || self.primary_code() == Some(rusqlite::ffi::SQLITE_CORRUPT)
    }

    fn primary_code(&self) -> Option<i32> {
        self.sqlite_code().map(|code| code & 0xff)
    }
}

impl fmt::Display for DatabaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            Kind::Sqlite { code } => write!(f, "database error (sqlite code {code})"),
            Kind::Driver => f.write_str("database driver error"),
            Kind::Corrupt {
                what,
                row_id: Some(id),
            } => write!(f, "stored {what} (row {id}) does not decode"),
            Kind::Corrupt { what, row_id: None } => {
                write!(f, "stored {what} does not decode")
            }
            Kind::OutOfRange => f.write_str("value out of range for storage"),
        }
    }
}

impl fmt::Debug for DatabaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DatabaseError")
            .field("kind", &self.kind)
            .finish()
    }
}

impl std::error::Error for DatabaseError {}

impl From<rusqlite::Error> for DatabaseError {
    fn from(error: rusqlite::Error) -> Self {
        let kind = match error.sqlite_error_code() {
            Some(_) => match &error {
                rusqlite::Error::SqliteFailure(inner, _) => Kind::Sqlite {
                    code: inner.extended_code,
                },
                _ => Kind::Driver,
            },
            None => match &error {
                rusqlite::Error::FromSqlConversionFailure(..)
                | rusqlite::Error::IntegralValueOutOfRange(..)
                | rusqlite::Error::InvalidColumnType(..)
                | rusqlite::Error::Utf8Error(..) => Kind::Corrupt {
                    what: "column value",
                    row_id: None,
                },
                _ => Kind::Driver,
            },
        };
        Self { kind }
    }
}

/// Converts a `u64` to the `i64` SQLite stores.
pub(crate) fn to_sql_int(value: u64) -> Result<i64, DatabaseError> {
    i64::try_from(value).map_err(|_| DatabaseError::out_of_range())
}

/// Converts a stored `i64` back to `u64`.
pub(crate) fn from_sql_int(value: i64, what: &'static str) -> Result<u64, DatabaseError> {
    u64::try_from(value).map_err(|_| DatabaseError::corrupt(what))
}

pub(crate) fn time_to_sql(time: UnixTime) -> Result<i64, DatabaseError> {
    to_sql_int(time.as_secs())
}

pub(crate) fn time_from_sql(value: i64) -> Result<UnixTime, DatabaseError> {
    from_sql_int(value, "timestamp").map(UnixTime::from_secs)
}

pub(crate) fn revision_to_sql(revision: Revision) -> Result<i64, DatabaseError> {
    to_sql_int(revision.get())
}

pub(crate) fn revision_from_sql(value: i64) -> Result<Revision, DatabaseError> {
    from_sql_int(value, "revision").map(Revision::new)
}

pub(crate) fn did_from_sql(text: &str) -> Result<DidNostr, DatabaseError> {
    text.parse().map_err(|_| DatabaseError::corrupt("did"))
}

pub(crate) fn bytes32_from_sql(
    bytes: &[u8],
    what: &'static str,
) -> Result<[u8; 32], DatabaseError> {
    <[u8; 32]>::try_from(bytes).map_err(|_| DatabaseError::corrupt(what))
}

/// Reads the recorded node DID, if any, on any connection or transaction.
pub(crate) fn node_did(conn: &Connection) -> Result<Option<DidNostr>, DatabaseError> {
    let mut statement = conn.prepare_cached("SELECT did FROM node_identity WHERE id = 1")?;
    let mut rows = statement.query([])?;
    match rows.next()? {
        Some(row) => {
            let text: String = row.get(0)?;
            Ok(Some(did_from_sql(&text)?))
        }
        None => Ok(None),
    }
}
