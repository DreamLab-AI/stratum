//! The daily signed checkpoint of the audit log's end.
//!
//! A hash chain shows that no record inside it changed. It cannot show that
//! its last records were cut off, or that the whole log was written again,
//! to someone who has only the log. So once a day (UTC) the node signs the
//! log's latest position and writes it to a directory the operator chooses,
//! which is of use when that directory is on another machine.
//! `stratumd audit verify --checkpoint-file` holds a log to such a file.
//!
//! A file is written once and never replaced. A day the node did not run,
//! or could not reach the directory or the signer, has no file.

use std::path::Path;

use stratum_node_core::{SignedEvent, UnixTime};
use stratum_signer::wire;
use stratum_signer::{verify_audit_checkpoint, VerifyEventError};
use stratum_store::Checkpoint;

use crate::fsutil::{create_exclusive, Created};
use crate::server::App;

/// How often the worker looks whether today's checkpoint is written: a
/// failure is tried again after this long.
pub(crate) const CHECKPOINT_POLL: std::time::Duration = std::time::Duration::from_secs(600);
/// The most bytes a checkpoint file may hold.
pub(crate) const MAX_CHECKPOINT_BYTES: u64 = 16 * 1024;
const FORMAT_NAME: &str = "stratum-audit-checkpoint";
const FORMAT_VERSION: u32 = 1;

/// Why today's checkpoint was not written.
#[derive(Debug, thiserror::Error)]
enum WriteError {
    #[error("the audit log could not be read")]
    Store(#[source] stratum_store::AuditError),
    #[error("the signer did not sign the checkpoint")]
    Sign(#[source] stratum_signer::client::ClientError),
    #[error("the checkpoint file could not be written")]
    Io(#[source] std::io::Error),
    #[error("the clock is outside the calendar")]
    Clock,
}

/// Why a checkpoint file is not one of this node's.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CheckpointFileError {
    /// It is not one signed event, or its signature is wrong.
    #[error("it is not a signed event")]
    Signature,
    /// Another key signed it, or it is a statement of another kind.
    #[error("it is not an audit checkpoint signed by this node")]
    Purpose(#[source] VerifyEventError),
    /// The signed content is not a checkpoint this build reads.
    #[error("its content is not a checkpoint of a known format")]
    Format,
}

/// Runs until shutdown. Returns at once when no directory is configured.
pub(crate) async fn run(app: App) {
    if app.checkpoint_dir.is_none() {
        return;
    }
    let mut shutdown = app.shutdown.subscribe();
    while !*shutdown.borrow() {
        let writer = app.clone();
        // The directory may be a mount that hangs: shutdown does not wait.
        tokio::select! {
            _ = tokio::task::spawn_blocking(move || write_logged(&writer)) => {}
            _ = shutdown.changed() => return,
        }
        tokio::select! {
            () = tokio::time::sleep(app.checkpoint_poll) => {}
            _ = shutdown.changed() => {}
        }
    }
}

fn write_logged(app: &App) {
    let Some(dir) = app.checkpoint_dir.as_deref() else {
        return;
    };
    match write_today(app, dir) {
        Ok(Some(checkpoint)) => {
            tracing::info!(dir = %dir.display(), %checkpoint, "audit checkpoint written");
        }
        Ok(None) => {}
        Err(error) => tracing::error!(
            dir = %dir.display(),
            ?error,
            "today's audit checkpoint is not written; the node will try again"
        ),
    }
}

/// Writes the checkpoint of the clock's day, unless it is there already.
fn write_today(app: &App, dir: &Path) -> Result<Option<Checkpoint>, WriteError> {
    let now = app.clock.now();
    let name = file_name(now).ok_or(WriteError::Clock)?;
    if dir.join(&name).try_exists().map_err(WriteError::Io)? {
        return Ok(None);
    }
    let checkpoint = app
        .core()
        .store
        .audit_checkpoint()
        .map_err(WriteError::Store)?;
    let event = app
        .signer
        .sign_audit_checkpoint(wire::AuditCheckpoint {
            format: FORMAT_NAME.to_owned(),
            format_version: FORMAT_VERSION,
            node_did: app.node_did,
            created_at: now,
            checkpoint: checkpoint.to_string(),
        })
        .map_err(WriteError::Sign)?;
    match create_exclusive(dir, &name, event.to_json().as_bytes()).map_err(WriteError::Io)? {
        Created::Written => Ok(Some(checkpoint)),
        Created::AlreadyExists => Ok(None),
    }
}

/// `audit-checkpoint-<YYYY-MM-DD>.json` for the UTC day of `now`.
fn file_name(now: UnixTime) -> Option<String> {
    let secs = i64::try_from(now.as_secs()).ok()?;
    let date = time::OffsetDateTime::from_unix_timestamp(secs).ok()?.date();
    Some(format!(
        "audit-checkpoint-{:04}-{:02}-{:02}.json",
        date.year(),
        u8::from(date.month()),
        date.day()
    ))
}

/// Reads the bytes of a checkpoint file: the position in it, once its
/// signature by `node` holds.
pub(crate) fn parse(
    bytes: &[u8],
    node: &stratum_node_core::DidNostr,
) -> Result<Checkpoint, CheckpointFileError> {
    let event = SignedEvent::from_json(bytes).map_err(|_| CheckpointFileError::Signature)?;
    let content = verify_audit_checkpoint(&event, node).map_err(CheckpointFileError::Purpose)?;
    let content: wire::AuditCheckpoint =
        serde_json::from_str(content).map_err(|_| CheckpointFileError::Format)?;
    if content.format != FORMAT_NAME || content.format_version != FORMAT_VERSION {
        return Err(CheckpointFileError::Format);
    }
    content
        .checkpoint
        .parse()
        .map_err(|_| CheckpointFileError::Format)
}

#[cfg(test)]
mod tests {
    use stratum_node_core::UnixTime;

    use super::file_name;

    #[test]
    fn the_file_is_named_for_the_utc_day() {
        for (at, name) in [
            (0, "audit-checkpoint-1970-01-01.json"),
            (1_796_774_399, "audit-checkpoint-2026-12-08.json"),
            (1_796_774_400, "audit-checkpoint-2026-12-09.json"),
        ] {
            assert_eq!(file_name(UnixTime::from_secs(at)).as_deref(), Some(name));
        }
        assert_eq!(file_name(UnixTime::from_secs(u64::MAX)), None);
    }
}
