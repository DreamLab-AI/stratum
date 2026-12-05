//! The runner's refusals, as they appear on `runner.sock`.
//!
//! Every message and field name is a `&'static str`, so a refusal can never
//! echo a value from the request (a lease secret, above all).

use stratum_node_core::ErrorCode;
use stratum_work_wire::runner::{codes, WireError};

/// A refusal: an HTTP status and a `{"error":{"code","message","field"?}}`
/// body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusal {
    /// The HTTP status.
    pub status: u16,
    /// The `error.code`.
    pub code: &'static str,
    /// The `error.message`, fixed text.
    pub message: &'static str,
    /// The `error.field` for `bad_request`: the member that failed.
    pub field: Option<&'static str>,
}

/// Code of a refusal when the tenant daemon cannot be reached (503).
pub const DAEMON_UNAVAILABLE: &str = codes::DAEMON_UNAVAILABLE;
/// Code of a refusal when the tenant daemon refused a call or answered
/// something the runner cannot read (502).
pub const DAEMON_ERROR: &str = codes::DAEMON_ERROR;

impl Refusal {
    /// 400 `bad_request` naming `field`.
    pub const fn bad_request(field: &'static str, message: &'static str) -> Self {
        Self {
            status: 400,
            code: codes::BAD_REQUEST,
            message,
            field: Some(field),
        }
    }

    /// 404 `not_found`.
    pub const fn not_found(message: &'static str) -> Self {
        Self {
            status: 404,
            code: codes::NOT_FOUND,
            message,
            field: None,
        }
    }

    /// 409 `conflict`.
    pub const fn conflict(message: &'static str) -> Self {
        Self {
            status: 409,
            code: codes::CONFLICT,
            message,
            field: None,
        }
    }

    /// A refusal with a shared error code at its own status.
    pub const fn code(code: ErrorCode, message: &'static str) -> Self {
        Self {
            status: code.status(),
            code: code.as_str(),
            message,
            field: None,
        }
    }

    /// The same refusal at another status (the images route answers
    /// `image_absent` with 404).
    #[must_use]
    pub const fn with_status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }

    /// The wire body.
    pub fn to_wire(&self) -> WireError {
        WireError::new(self.code, self.message, self.field)
    }
}

impl From<crate::backend::BackendError> for Refusal {
    fn from(err: crate::backend::BackendError) -> Self {
        match err {
            crate::backend::BackendError::Unreachable => Self {
                status: 503,
                code: DAEMON_UNAVAILABLE,
                message: "the tenant daemon is unreachable; the outcome is unknown",
                field: None,
            },
            _ => Self {
                status: 502,
                code: DAEMON_ERROR,
                message: "the tenant daemon refused the call",
                field: None,
            },
        }
    }
}
