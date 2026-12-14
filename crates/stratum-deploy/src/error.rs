//! The one error type of the flow, carrying the exit status it ends with.

use std::fmt;

/// Why the flow ended early, and the exit status that says so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeployError {
    exit: u8,
    message: String,
}

impl DeployError {
    /// A refusal before anything ran: no root, a container, a bad argument or
    /// a refused input. Exit status 2.
    #[must_use]
    pub fn refused(message: impl Into<String>) -> Self {
        Self {
            exit: 2,
            message: message.into(),
        }
    }

    /// A check or a command failed. Exit status 1.
    #[must_use]
    pub fn failed(message: impl Into<String>) -> Self {
        Self {
            exit: 1,
            message: message.into(),
        }
    }

    /// The flow stopped because nobody could answer: no terminal and no
    /// `--yes`, or a question `--yes` may not answer. Exit status 3.
    #[must_use]
    pub fn stopped(message: impl Into<String>) -> Self {
        Self {
            exit: 3,
            message: message.into(),
        }
    }

    /// The process exit status.
    #[must_use]
    pub fn exit_code(&self) -> u8 {
        self.exit
    }

    /// The message to print.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for DeployError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DeployError {}

impl From<std::io::Error> for DeployError {
    fn from(err: std::io::Error) -> Self {
        Self::failed(format!("input or output failed: {err}"))
    }
}
