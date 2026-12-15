//! Request and response bodies of `/api/v1`, field names exactly as in the
//! contract.

use serde::{Deserialize, Serialize};
use stratum_node_config::{ApplyClass, Change, FieldChange, PreviewError, ValidationError, Value};
use stratum_node_core::{DidNostr, OperationId, Revision, SignedEvent};

/// One requested change, `{"path","value"}`; unknown fields are refused.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WireChange {
    path: String,
    value: Value,
}

/// Converts wire changes to library changes.
pub(crate) fn changes(wire: Vec<WireChange>) -> Vec<Change> {
    wire.into_iter()
        .map(|c| Change::new(c.path, c.value))
        .collect()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PreviewRequest {
    pub(crate) base_revision: Revision,
    pub(crate) changes: Vec<WireChange>,
}

#[derive(Debug, Serialize)]
pub(crate) struct PreviewResponse<'a> {
    pub(crate) base_revision: Revision,
    pub(crate) text: &'a str,
    pub(crate) diff: &'a str,
    pub(crate) changes: &'a [FieldChange],
    pub(crate) strictest_apply_class: Option<ApplyClass>,
    pub(crate) errors: &'a [ValidationError],
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChallengeRequest {
    pub(crate) did: DidNostr,
    pub(crate) base_revision: Revision,
    pub(crate) changes: Vec<WireChange>,
}

#[derive(Debug, Serialize)]
pub(crate) struct ChallengeResponse {
    pub(crate) challenge_id: String,
    pub(crate) claim_body: String,
    pub(crate) url: String,
    pub(crate) method: &'static str,
    pub(crate) expires_at: u64,
}

#[derive(Debug, Serialize)]
pub(crate) struct ClaimResponse {
    pub(crate) administrator: DidNostr,
    pub(crate) node_did: DidNostr,
    pub(crate) revision: Revision,
    pub(crate) public_config_hash: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct ConfigResponse {
    pub(crate) head_revision: Revision,
    pub(crate) active_revision: Revision,
    pub(crate) public_config_hash: String,
    pub(crate) config: stratum_node_config::PublicConfig,
    pub(crate) text: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ApplyRequest {
    pub(crate) node: DidNostr,
    pub(crate) operation_id: OperationId,
    pub(crate) base_revision: Revision,
    pub(crate) changes: Vec<WireChange>,
}

#[derive(Debug, Serialize)]
pub(crate) struct ApplyResponse {
    pub(crate) revision: Revision,
    pub(crate) public_config_hash: String,
    pub(crate) strictest_apply_class: Option<ApplyClass>,
    pub(crate) restart_required: bool,
}

#[derive(Debug, Serialize)]
pub(crate) struct CheckpointResponse {
    pub(crate) sequence: u64,
    pub(crate) tail_hash: String,
    pub(crate) checkpoint: String,
    pub(crate) node_did: DidNostr,
}

#[derive(Debug, Serialize)]
pub(crate) struct AuditRecordView {
    pub(crate) sequence: u64,
    pub(crate) time: u64,
    pub(crate) kind: String,
    pub(crate) actor: String,
    pub(crate) subject: Option<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct AuditRecordsResponse {
    pub(crate) node_did: DidNostr,
    pub(crate) latest_sequence: u64,
    pub(crate) has_more: bool,
    pub(crate) records: Vec<AuditRecordView>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BackupRequest {
    pub(crate) node: DidNostr,
    pub(crate) operation_id: OperationId,
}

#[derive(Debug, Serialize)]
pub(crate) struct BackupResponse<'a> {
    pub(crate) directory: String,
    pub(crate) manifest: &'a SignedEvent,
    pub(crate) checkpoint: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct ReadyResponse<'a> {
    pub(crate) status: &'static str,
    pub(crate) version: &'static str,
    pub(crate) image_digests: Option<&'a std::collections::BTreeMap<String, String>>,
    pub(crate) head_revision: Revision,
    pub(crate) active_revision: Revision,
    pub(crate) public_config_hash: Option<String>,
    pub(crate) node_did: DidNostr,
    pub(crate) api_version: u32,
    pub(crate) restored: bool,
    /// `null` when the node runs without pods (E2.19).
    pub(crate) pod: Option<PodStatus>,
    /// The signer process as `/readyz` reports it (E3b.35a).
    pub(crate) signer: SignerStatus,
    pub(crate) build: BuildInfo,
}

/// The signer process as `/readyz` reports it (E3b.35a).
#[derive(Debug, Serialize)]
pub(crate) struct SignerStatus {
    pub(crate) reachable: bool,
    pub(crate) boot: Option<String>,
}

/// The pod server as `/readyz` reports it (E2.19).
#[derive(Debug, Serialize)]
pub(crate) struct PodStatus {
    pub(crate) reachable: bool,
    pub(crate) version: Option<String>,
    pub(crate) open_registrations: Option<bool>,
    pub(crate) free_bytes: Option<u64>,
}

/// What the binary was built from (E2.19).
#[derive(Debug, Serialize)]
pub(crate) struct BuildInfo {
    pub(crate) version: &'static str,
    /// SHA-256 of the lock file, from `STRATUM_BUILD_LOCK_SHA256` at build
    /// time; `null` when the build did not supply it.
    pub(crate) lock_sha256: Option<&'static str>,
}

/// One entry of the `errors` array of a 422 built from a [`PreviewError`],
/// shaped like a serialised [`ValidationError`].
#[derive(Debug, Serialize)]
struct PreviewProblem<'a> {
    kind: &'static str,
    path: Option<&'a str>,
    message: &'static str,
}

/// The `errors` array for a change list `preview` could not apply.
pub(crate) fn preview_error_list(err: &PreviewError) -> serde_json::Value {
    let value = match err {
        PreviewError::Syntax(inner) => serde_json::to_value([inner]),
        PreviewError::TooLarge { .. } => serde_json::to_value([PreviewProblem {
            kind: "too_large",
            path: None,
            message: "document is larger than the size limit",
        }]),
        PreviewError::UnknownPath { path } => serde_json::to_value([PreviewProblem {
            kind: "unknown_key",
            path: Some(path),
            message: "unknown configuration path",
        }]),
        PreviewError::DuplicatePath { path } => serde_json::to_value([PreviewProblem {
            kind: "conflict",
            path: Some(path),
            message: "more than one change for this path",
        }]),
        PreviewError::NotEditable { path } => serde_json::to_value([PreviewProblem {
            kind: "wrong_type",
            path: Some(path),
            message: "the base document does not hold a table or value here",
        }]),
        _ => serde_json::to_value([PreviewProblem {
            kind: "invalid_value",
            path: None,
            message: "the changes could not be previewed",
        }]),
    };
    value.unwrap_or(serde_json::Value::Array(Vec::new()))
}

/// The `errors` array for validation errors.
pub(crate) fn validation_error_list(errors: &[ValidationError]) -> serde_json::Value {
    serde_json::to_value(errors).unwrap_or(serde_json::Value::Array(Vec::new()))
}
