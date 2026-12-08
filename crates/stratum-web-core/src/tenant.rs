//! Answers of the tenant routes: the catalogue, installations and jobs.
//!
//! The types are `stratum-node-core`'s, the ones the controller serialises,
//! so there is no second description of the wire format to drift.

use std::fmt;

use serde::de::DeserializeOwned;
use stratum_node_core::{
    Catalogue, CatalogueEntry, DidNostr, InstallationId, InstallationList, InstallationView,
    JobList, JobView, RunResponse, WithdrawResponse,
};

/// Why a tenant route's answer is not used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseAnswerError {
    /// The body does not match the API contract.
    Shape,
    /// It describes another member's installation, or a different one from
    /// the one asked for.
    NotTheOneAsked,
}

impl ParseAnswerError {
    /// Returns the words used in a message.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Shape => "it does not match the API contract",
            Self::NotTheOneAsked => "it describes a different installation or member",
        }
    }
}

impl fmt::Display for ParseAnswerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::error::Error for ParseAnswerError {}

fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T, ParseAnswerError> {
    serde_json::from_slice(body).map_err(|_| ParseAnswerError::Shape)
}

/// Reads `GET /api/v1/catalogue`.
///
/// # Errors
///
/// Returns [`ParseAnswerError::Shape`] when the body is not a catalogue.
pub fn parse_catalogue(body: &[u8]) -> Result<Vec<CatalogueEntry>, ParseAnswerError> {
    parse::<Catalogue>(body).map(|catalogue| catalogue.applications)
}

/// Reads `GET /api/v1/installations` and keeps the installations `owner`
/// owns. The node lists only the signer's; one owned by anyone else makes
/// the whole answer unusable.
///
/// # Errors
///
/// Returns [`ParseAnswerError::Shape`] for a body that is not the list and
/// [`ParseAnswerError::NotTheOneAsked`] when it lists another member's.
pub fn parse_installations(
    body: &[u8],
    owner: &DidNostr,
) -> Result<Vec<InstallationView>, ParseAnswerError> {
    let list = parse::<InstallationList>(body)?.installations;
    if list.iter().any(|view| view.owner != *owner) {
        return Err(ParseAnswerError::NotTheOneAsked);
    }
    Ok(list)
}

/// Reads `GET /api/v1/installations/<id>`, which must describe `id` and
/// belong to `owner`, as the command-line client requires.
///
/// # Errors
///
/// Returns [`ParseAnswerError::Shape`] or
/// [`ParseAnswerError::NotTheOneAsked`].
pub fn parse_installation(
    body: &[u8],
    id: &InstallationId,
    owner: &DidNostr,
) -> Result<InstallationView, ParseAnswerError> {
    let view = parse::<InstallationView>(body)?;
    if view.installation != *id || view.owner != *owner {
        return Err(ParseAnswerError::NotTheOneAsked);
    }
    Ok(view)
}

/// Reads `GET /api/v1/installations/<id>/jobs`, which must be about `id`.
///
/// # Errors
///
/// Returns [`ParseAnswerError::Shape`] or
/// [`ParseAnswerError::NotTheOneAsked`].
pub fn parse_jobs(body: &[u8], id: &InstallationId) -> Result<Vec<JobView>, ParseAnswerError> {
    let list = parse::<JobList>(body)?;
    if list.installation != *id {
        return Err(ParseAnswerError::NotTheOneAsked);
    }
    Ok(list.jobs)
}

/// Reads the answer to `POST /api/v1/installations/<id>/run`.
///
/// # Errors
///
/// Returns [`ParseAnswerError::Shape`] when the body is not the answer.
pub fn parse_run(body: &[u8]) -> Result<RunResponse, ParseAnswerError> {
    parse(body)
}

/// Reads the answer to `POST /api/v1/installations/<id>/withdraw`.
///
/// # Errors
///
/// Returns [`ParseAnswerError::Shape`] when the body is not the answer.
pub fn parse_withdraw(body: &[u8]) -> Result<WithdrawResponse, ParseAnswerError> {
    parse(body)
}

#[cfg(test)]
mod tests {
    use stratum_node_core::{InstallationState, JobState};

    use super::*;

    const KEY: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
    const OTHER: &str = "c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5";

    fn owner() -> DidNostr {
        DidNostr::from_hex(KEY).expect("a valid key")
    }

    fn id(byte: u8) -> InstallationId {
        InstallationId::from_bytes([byte; 16])
    }

    /// One installation as the controller serialises it: built from the
    /// shared type, so the fixture cannot drift from the wire format.
    fn view(installation: InstallationId, owner_hex: &str) -> serde_json::Value {
        serde_json::json!({
            "installation": installation,
            "application": "07".repeat(16),
            "owner": format!("did:nostr:{owner_hex}"),
            "state": "active",
            "generation": 1,
            "schedule_secs": 3600,
            "workspace": "none",
            "app_did": format!("did:nostr:{OTHER}"),
            "created_at": 1_700_000_000,
            "activated_at": 1_700_000_100,
            "withdrawn_at": null,
            "key_reasons": [],
            "grant": "consented",
            "cleanup_pending": [],
            "enforcement": null,
            "jobs": {"pending": 0, "running": 1, "succeeded": 4, "failed": 0, "cancelled": 0, "conflict": 0, "skipped": 0},
        })
    }

    #[test]
    fn an_installation_view_round_trips_through_the_shared_type() {
        let body = view(id(1), KEY).to_string();
        let parsed = parse_installation(body.as_bytes(), &id(1), &owner()).expect("a view");
        assert_eq!(parsed.state, InstallationState::Active);
        assert_eq!(parsed.schedule_secs, 3600);
        assert_eq!(parsed.jobs.succeeded, 4);
        let again = serde_json::to_value(&parsed).expect("serialises");
        assert_eq!(again, view(id(1), KEY), "the fixture is the wire format");
    }

    #[test]
    fn an_answer_about_someone_or_something_else_is_refused() {
        let body = view(id(1), KEY).to_string();
        assert_eq!(
            parse_installation(body.as_bytes(), &id(2), &owner()),
            Err(ParseAnswerError::NotTheOneAsked)
        );
        let theirs = view(id(1), OTHER).to_string();
        assert_eq!(
            parse_installation(theirs.as_bytes(), &id(1), &owner()),
            Err(ParseAnswerError::NotTheOneAsked)
        );
        let list = serde_json::json!({"installations": [view(id(1), KEY), view(id(2), OTHER)]});
        assert_eq!(
            parse_installations(list.to_string().as_bytes(), &owner()),
            Err(ParseAnswerError::NotTheOneAsked)
        );
        let mine = serde_json::json!({"installations": [view(id(1), KEY)]});
        assert_eq!(
            parse_installations(mine.to_string().as_bytes(), &owner())
                .expect("a list")
                .len(),
            1
        );
    }

    #[test]
    fn jobs_and_action_answers_are_read() {
        let jobs = serde_json::json!({
            "installation": id(1),
            "jobs": [{
                "job": "0a".repeat(16), "period": 12, "state": "succeeded", "attempts": 1,
                "created_at": 1_700_000_000, "next_eligible_at": null, "outcome": "created",
                "resource": "reports/12.txt", "length": 42, "exit_code": 0,
            }],
        });
        let read = parse_jobs(jobs.to_string().as_bytes(), &id(1)).expect("jobs");
        assert_eq!(read[0].state, JobState::Succeeded);
        assert_eq!(read[0].length, Some(42));
        assert_eq!(
            parse_jobs(jobs.to_string().as_bytes(), &id(2)),
            Err(ParseAnswerError::NotTheOneAsked)
        );
        let run = format!(r#"{{"job":"{}","state":"pending"}}"#, "0a".repeat(16));
        assert_eq!(
            parse_run(run.as_bytes()).expect("a run").state,
            JobState::Pending
        );
        let withdrawn =
            br#"{"state":"withdrawn","authorisation":"enforcing","cleanup_pending":["reports/"]}"#;
        let answer = parse_withdraw(withdrawn).expect("a withdrawal");
        assert_eq!(answer.state, InstallationState::Withdrawn);
        assert_eq!(answer.cleanup_pending.len(), 1);
        assert_eq!(parse_catalogue(b"[]"), Err(ParseAnswerError::Shape));
        assert_eq!(parse_catalogue(br#"{"applications":[]}"#), Ok(Vec::new()));
    }
}
