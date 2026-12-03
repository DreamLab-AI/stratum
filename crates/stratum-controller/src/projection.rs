//! The `stratum.toml` projection: the head revision's exact text, written
//! after each commit and reconciled from the store at boot.

use std::io;
use std::path::Path;

use stratum_node_core::UnixTime;
use stratum_store::{Actor, AuditDetail, Store};

use crate::fsutil::{self, ReadFileError, ReadRules};

/// File name of the projected configuration inside the state directory.
pub const CONFIG_FILE_NAME: &str = "stratum.toml";

/// Audit action appended when boot finds the projection missing or
/// different from the head revision and rewrites it.
pub const PROJECTION_REPAIRED_ACTION: &str = "config.projection_repaired";

/// Why the projection could not be reconciled.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ProjectionError {
    /// The store could not be read.
    #[error("store could not be read")]
    Database(#[source] stratum_store::DatabaseError),
    /// The head revision named by the store has no text.
    #[error("head revision {0} has no stored text")]
    MissingRevision(u64),
    /// The file could not be written.
    #[error("projection could not be written")]
    Io(#[source] io::Error),
    /// The repair could not be audited.
    #[error("projection repair could not be audited")]
    Audit(#[source] stratum_store::AppendAuditError),
}

/// Writes `text` to `<state_dir>/stratum.toml` atomically.
pub(crate) fn write(state_dir: &Path, text: &str) -> io::Result<()> {
    fsutil::write_atomic(state_dir, CONFIG_FILE_NAME, text.as_bytes())
}

/// Compares the projection with the head revision and rewrites it when it is
/// missing or differs, appending a [`PROJECTION_REPAIRED_ACTION`] record.
/// Returns whether a repair was made. With no revision, does nothing.
pub(crate) fn reconcile(
    store: &mut Store,
    state_dir: &Path,
    now: UnixTime,
) -> Result<bool, ProjectionError> {
    let head = store.head_revision().map_err(ProjectionError::Database)?;
    if head.get() == 0 {
        return Ok(false);
    }
    let text = store
        .config_text(head)
        .map_err(ProjectionError::Database)?
        .ok_or(ProjectionError::MissingRevision(head.get()))?;
    let limit = u64::try_from(stratum_node_config::MAX_DOCUMENT_BYTES)
        .unwrap_or(u64::MAX)
        .saturating_mul(2);
    let rules = ReadRules {
        owner_only: false,
        max_len: limit,
    };
    let reason = match fsutil::read_regular(&state_dir.join(CONFIG_FILE_NAME), rules) {
        Ok(bytes) if bytes == text.as_bytes() => return Ok(false),
        Ok(_) | Err(ReadFileError::TooLarge { .. }) => "differs",
        Err(ReadFileError::Missing) => "missing",
        Err(_) => "unreadable",
    };
    write(state_dir, &text).map_err(ProjectionError::Io)?;
    let mut detail = AuditDetail::new();
    detail.insert("reason".to_owned(), reason.to_owned());
    detail.insert("revision".to_owned(), head.to_string());
    store
        .append_audit(now, Actor::System, PROJECTION_REPAIRED_ACTION, &detail)
        .map_err(ProjectionError::Audit)?;
    tracing::warn!(
        reason,
        revision = head.get(),
        "stratum.toml repaired from the store"
    );
    Ok(true)
}
