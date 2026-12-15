//! The `--debug-log` file of `stratum tui` (TU13).
//!
//! One line per request the client makes: when, method, path, status or
//! error class, and how long it took. No header value is ever written; a
//! request that carried an `Authorization` header or the bootstrap token is
//! marked `<redacted>` and nothing more. Every line also passes through the
//! client's redaction and sanitiser, so a secret registered anywhere in the
//! process cannot reach the file by another route.
//!
//! The file is checked before it is opened (an existing path must be a
//! regular file, not a link, pipe or device), opened without following a
//! link, checked again on the open descriptor (regular, owner-only, ours),
//! and capped: at 8 MiB it gets one last line saying so and nothing more.

use std::fs::{self, File};
use std::io::{self, Write as _};
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;

use crate::client::{RequestOutcome, RequestRecord};
use crate::error::CliError;
use crate::tui::safe_text;

/// The size at which the log stops growing (8 MiB).
pub(crate) const MAX_LOG_BYTES: u64 = 8 * 1024 * 1024;

/// The last line of a full log.
const FULL_NOTICE: &str = "-- log limit reached; no further lines are written\n";

/// The longest line written, in characters.
const MAX_LINE_CHARS: usize = 400;

/// An open, capped debug log, shared between the threads that make requests.
#[derive(Debug)]
pub(crate) struct DebugLog {
    state: Mutex<State>,
}

#[derive(Debug)]
struct State {
    file: File,
    written: u64,
    limit: u64,
    full: bool,
}

impl DebugLog {
    /// Opens and validates `path` (appending, mode 0600 when created).
    pub(crate) fn open(path: &Path) -> Result<Self, CliError> {
        Self::open_with_limit(path, MAX_LOG_BYTES)
    }

    /// As [`open`](Self::open) with a cap of `limit` bytes.
    pub(crate) fn open_with_limit(path: &Path, limit: u64) -> Result<Self, CliError> {
        // Look before opening: opening a pipe or a device can block or act.
        if let Ok(meta) = fs::symlink_metadata(path) {
            if meta.file_type().is_symlink() {
                return Err(CliError::Refused(format!(
                    "debug log {} is a symbolic link; refusing to open",
                    path.display()
                )));
            }
            if !meta.is_file() {
                return Err(CliError::Refused(format!(
                    "debug log {} is not a regular file",
                    path.display()
                )));
            }
        }
        let flags = OFlags::WRONLY
            | OFlags::CREATE
            | OFlags::APPEND
            | OFlags::NOFOLLOW
            | OFlags::NONBLOCK
            | OFlags::CLOEXEC;
        let fd = rustix::fs::open(path, flags, Mode::RUSR | Mode::WUSR).map_err(|errno| {
            if errno == Errno::LOOP {
                CliError::Refused(format!(
                    "debug log {} is a symbolic link; refusing to open",
                    path.display()
                ))
            } else {
                CliError::Local(format!(
                    "cannot open debug log {}: {}",
                    path.display(),
                    io::Error::from(errno)
                ))
            }
        })?;
        let file = File::from(fd);
        let meta = file
            .metadata()
            .map_err(|e| CliError::Local(format!("cannot stat debug log: {e}")))?;
        check_descriptor(path, &meta)?;
        Ok(Self {
            state: Mutex::new(State {
                file,
                written: meta.len(),
                limit,
                // A log that is already at its cap has said so; say nothing more.
                full: meta.len() >= limit,
            }),
        })
    }

    /// Appends one free-text line (redacted and sanitised).
    pub(crate) fn line(&self, message: &str) {
        self.append(&safe_text(message, MAX_LINE_CHARS));
    }

    /// Appends the line for one request. The header values are not in
    /// [`RequestRecord`]; the markers say only that a header was sent.
    pub(crate) fn request(&self, record: &RequestRecord) {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let outcome = match &record.outcome {
            RequestOutcome::Status(status) => status.to_string(),
            RequestOutcome::Failed(class) => format!("error: {class}"),
        };
        let mut text = format!(
            "{secs} {} {} {outcome} {}ms",
            record.method,
            record.path,
            record.elapsed.as_millis()
        );
        if record.signed {
            text.push_str(" authorization=<redacted>");
        }
        if record.bootstrap_token {
            text.push_str(" bootstrap-token=<redacted>");
        }
        self.append(&safe_text(&text, MAX_LINE_CHARS));
    }

    fn append(&self, text: &str) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if state.full {
            return;
        }
        let line = format!("{text}\n");
        let needed = u64::try_from(line.len())
            .unwrap_or(u64::MAX)
            .saturating_add(u64::try_from(FULL_NOTICE.len()).unwrap_or(u64::MAX));
        if state.written.saturating_add(needed) > state.limit {
            let _ = state.file.write_all(FULL_NOTICE.as_bytes());
            state.full = true;
            return;
        }
        if state.file.write_all(line.as_bytes()).is_ok() {
            state.written = state
                .written
                .saturating_add(u64::try_from(line.len()).unwrap_or(u64::MAX));
        }
    }
}

/// Checks the open descriptor: a regular file, no group or other access, one
/// name only (a link into a shared directory is refused), ours.
fn check_descriptor(path: &Path, meta: &fs::Metadata) -> Result<(), CliError> {
    if !meta.is_file() {
        return Err(CliError::Refused(format!(
            "debug log {} is not a regular file",
            path.display()
        )));
    }
    let perm = meta.mode() & 0o7777;
    if perm & 0o077 != 0 {
        return Err(CliError::Refused(format!(
            "debug log {} has mode {perm:04o}; tighten to 0600",
            path.display()
        )));
    }
    if meta.nlink() != 1 {
        return Err(CliError::Refused(format!(
            "debug log {} has {} hard links; it must have exactly one",
            path.display(),
            meta.nlink()
        )));
    }
    let euid = rustix::process::geteuid();
    if !euid.is_root() && meta.uid() != euid.as_raw() {
        return Err(CliError::Refused(format!(
            "debug log {} is owned by uid {}, not the current user",
            path.display(),
            meta.uid()
        )));
    }
    Ok(())
}
