//! Errors the launcher can stop with, and the exit status for each.

use std::io;
use std::path::PathBuf;

use crate::admin_key::AdminKeyError;
use crate::origin::OriginError;

/// Exit status when a control file is refused or cannot be read.
pub const EXIT_REFUSED: u8 = 1;
/// Exit status when a setting is invalid (clap uses the same for a bad flag).
pub const EXIT_USAGE: u8 = 2;
/// Exit status when `--wait-secs` runs out before both files are ready.
pub const EXIT_TIMED_OUT: u8 = 3;
/// Exit status when the pod server cannot be executed, after the shell
/// convention for a command that was found but could not run.
pub const EXIT_EXEC_FAILED: u8 = 126;

/// Why the launcher stopped instead of becoming the pod server.
///
/// No message built from this type contains the admin key or any part of
/// either control file's contents.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LaunchError {
    /// A control file exists but may not be used.
    #[error("refusing {file}: {reason}")]
    Refused {
        /// The control file's name.
        file: &'static str,
        /// What is wrong with it.
        #[source]
        reason: FileRefusal,
    },
    /// A control file could not be opened or read.
    #[error("cannot read {file}: {source}")]
    Read {
        /// The control file's name.
        file: &'static str,
        /// The underlying error.
        #[source]
        source: io::Error,
    },
    /// `--wait-secs` ran out before both control files were ready.
    #[error("gave up after {secs} s waiting for {} in {}", .missing.join(" and "), .dir.display())]
    TimedOut {
        /// The configured wait, in seconds.
        secs: u64,
        /// The control directory.
        dir: PathBuf,
        /// The files still absent or empty when the wait ended.
        missing: Vec<&'static str>,
    },
    /// A command-line setting is invalid.
    #[error("invalid setting: {0}")]
    Setting(#[from] SettingError),
    /// The pod server could not be executed.
    #[error("cannot execute the pod server {}: {source}", .server.display())]
    Exec {
        /// The executable named by `--server`.
        server: PathBuf,
        /// The error `execve` reported.
        #[source]
        source: io::Error,
    },
}

impl LaunchError {
    /// The process exit status for this error: [`EXIT_REFUSED`],
    /// [`EXIT_USAGE`], [`EXIT_TIMED_OUT`] or [`EXIT_EXEC_FAILED`].
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Refused { .. } | Self::Read { .. } => EXIT_REFUSED,
            Self::Setting(_) => EXIT_USAGE,
            Self::TimedOut { .. } => EXIT_TIMED_OUT,
            Self::Exec { .. } => EXIT_EXEC_FAILED,
        }
    }
}

/// What is wrong with a control file that exists.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FileRefusal {
    /// The path is a symbolic link.
    #[error("it is a symbolic link")]
    Symlink,
    /// The path is not a regular file (a directory, FIFO, socket or device).
    #[error("it is not a regular file")]
    NotRegularFile,
    /// The admin key file grants some permission to group or other.
    #[error("its mode {mode:04o} grants access to group or other; it must be 0600 or stricter")]
    GroupOrOtherAccess {
        /// The permission bits found.
        mode: u32,
    },
    /// The file is larger than any valid control file.
    #[error("it is larger than {limit} bytes")]
    TooLarge {
        /// The size limit, in bytes.
        limit: u64,
    },
    /// The file stayed empty for longer than a writer could need.
    #[error("it stayed empty for {secs} s")]
    StayedEmpty {
        /// How long it was seen empty, in seconds.
        secs: u64,
    },
    /// The `canonical-origin` contents are not a canonical origin.
    #[error(transparent)]
    Origin(#[from] OriginError),
    /// The `admin-key` contents are not a valid key.
    #[error(transparent)]
    AdminKey(#[from] AdminKeyError),
}

/// A command-line setting the launcher will not start with.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SettingError {
    /// `--listen-port` is 0.
    #[error("--listen-port must be 1 to 65535")]
    PortZero,
    /// `--pod-root` is not an absolute path.
    #[error("--pod-root must be an absolute path")]
    PodRootNotAbsolute,
    /// `--pod-root` is not valid UTF-8, so it cannot be passed as text.
    #[error("--pod-root must be valid UTF-8")]
    PodRootNotUtf8,
    /// `--server` is not an absolute path. The server starts with no `PATH`,
    /// so nothing is looked up.
    #[error("--server must be an absolute path")]
    ServerNotAbsolute,
}
