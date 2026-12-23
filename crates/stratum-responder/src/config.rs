//! Activation (AR1).

use std::path::PathBuf;

use serde::Deserialize;

/// How the responder runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Mode {
    /// The only accepted value: a request says `SIMULATION` to its approver.
    #[default]
    Simulation,
    /// Named so that it is refused as `live_not_available`, not as a typo.
    Live,
}

/// The responder's configuration. The default is disabled.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Nothing is built unless this is `true`.
    pub enabled: bool,
    /// See [`Mode`].
    pub mode: Mode,
    /// The agent this responder is: its public key, 64 lower-case hex digits.
    pub agent: String,
    /// The oldest intent that is still acted on, in seconds (AR5).
    pub max_intent_age_secs: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: Mode::Simulation,
            agent: String::new(),
            max_intent_age_secs: 3600,
        }
    }
}

/// Why [`Responder::new`](crate::Responder::new) built nothing.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ActivationError {
    /// `enabled` is not `true`.
    #[error("the responder is not enabled")]
    Disabled,
    /// `mode` is `live`.
    #[error("there is no live mode")]
    LiveNotAvailable,
    /// `agent` is not a public key.
    #[error("`agent` is not 64 lower-case hex digits")]
    BadAgent,
    /// Another responder, in this process or another, has the state file open.
    #[error("{0} is open in another responder")]
    StateInUse(PathBuf),
    /// The state file cannot be opened.
    #[error("{path}: {reason}")]
    State {
        /// The state file.
        path: PathBuf,
        /// What went wrong.
        reason: String,
    },
}

impl ActivationError {
    /// The stable code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::LiveNotAvailable => "live_not_available",
            Self::BadAgent => "bad_agent",
            Self::StateInUse(_) => "state_in_use",
            Self::State { .. } => "unavailable",
        }
    }
}
