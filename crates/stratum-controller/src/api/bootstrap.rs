//! Bootstrap: challenge issue and claim (E1.7, E1.8).

use std::time::Duration;

use axum::http::StatusCode;
use axum::response::Response;
use stratum_node_config::preview as preview_changes;
use stratum_node_core::{ChallengeId, ClaimBody, ClaimFields, Sha256Digest, UnixTime};
use stratum_store::{Actor, ChallengeError, ClaimError, Mutation, Outcome};

use super::context::{no_authorisation, Mutating, RequestCtx};
use super::error::{from_stored, json, stored_json, ApiError};
use super::parse_body;
use super::wire::{self, ChallengeRequest, ChallengeResponse, ClaimResponse};
use crate::configs;
use crate::server::{App, Core};
use crate::{projection, token};

/// How long an issued challenge can be claimed.
pub(crate) const CHALLENGE_TTL: Duration = Duration::from_secs(300);

/// The claim route's path, used to build the URL the client must sign.
const CLAIM_PATH: &str = "/api/v1/bootstrap/claim";

fn challenge_error(err: ChallengeError) -> ApiError {
    match err {
        ChallengeError::AlreadyBound => ApiError::conflict("an administrator is already bound"),
        ChallengeError::StaleBase { .. } => ApiError::conflict("base revision is not the head"),
        ChallengeError::TooManyOutstanding { .. } => ApiError::too_many_challenges(),
        other => ApiError::internal(&other),
    }
}

fn claim_error(err: ClaimError) -> ApiError {
    match err {
        ClaimError::AlreadyBound => ApiError::conflict("an administrator is already bound"),
        ClaimError::TokenMissing => ApiError::unauthorized("bootstrap token is required"),
        ClaimError::TokenRejected => ApiError::forbidden("bootstrap token is not valid"),
        ClaimError::UnknownChallenge => {
            ApiError::forbidden("challenge was not issued or is consumed")
        }
        ClaimError::ChallengeExpired => ApiError::conflict("challenge has expired"),
        ClaimError::BodyMismatch => ApiError::forbidden("claim body differs from the issued body"),
        ClaimError::ClaimantMismatch => ApiError::forbidden("signer is not the claimant"),
        ClaimError::NodeMismatch => ApiError::forbidden("claim names another node"),
        ClaimError::StaleBase { .. } => ApiError::conflict("base revision is not the head"),
        ClaimError::OperationConflict(_) => ApiError::conflict("operation conflict"),
        other => ApiError::internal(&other),
    }
}

/// `POST /api/v1/bootstrap/challenge`.
pub(super) fn challenge(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let mut core = app.core();
    let Core { store, runtime } = &mut *core;
    if store
        .administrator()
        .map_err(|e| ApiError::internal(&e))?
        .is_some()
    {
        ctx.authenticate_admin(store, now)?;
        return Err(ApiError::conflict("an administrator is already bound"));
    }
    let request: ChallengeRequest = parse_body(ctx)?;
    let head = store.head_revision().map_err(|e| ApiError::internal(&e))?;
    if request.base_revision != head {
        return Err(ApiError::conflict("base revision is not the head"));
    }
    let base_text = configs::revision_text(store, head)
        .map_err(|e| ApiError::internal(&e))?
        .ok_or_else(|| ApiError::conflict("base revision does not exist"))?;
    let changes = wire::changes(request.changes);
    let result = preview_changes(&base_text, &changes)
        .map_err(|err| ApiError::invalid(wire::preview_error_list(&err)))?;
    if !result.is_valid() {
        return Err(ApiError::invalid(wire::validation_error_list(
            result.errors(),
        )));
    }
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|e| ApiError::internal(&e))?;
    let expires_at = now
        .checked_add(CHALLENGE_TTL)
        .ok_or_else(|| ApiError::internal(&"clock overflow"))?;
    let body = ClaimBody::new(ClaimFields {
        nonce: ChallengeId::from_bytes(nonce),
        node: app.node_did,
        claimant: request.did,
        expires_at,
        base_revision: head,
        config_sha256: Sha256Digest::of(result.text().as_bytes()),
    });
    let max = usize::try_from(runtime.running.config().max_outstanding_challenges())
        .unwrap_or(usize::MAX);
    store
        .create_challenge(&body, result.text(), now, max)
        .map_err(challenge_error)?;
    let claim_body =
        String::from_utf8(body.as_bytes().to_vec()).map_err(|e| ApiError::internal(&e))?;
    Ok(json(
        StatusCode::OK,
        &ChallengeResponse {
            challenge_id: body.nonce().to_hex(),
            claim_body,
            url: format!("http://{}{CLAIM_PATH}", ctx.host),
            method: "POST",
            expires_at: expires_at.as_secs(),
        },
    ))
}

/// `POST /api/v1/bootstrap/claim`.
///
/// Order (the claim's own, documented in the contract): signature, then the
/// stored response by event ID (so a resend after a lost response gets the
/// stored result before any token, freshness or already-bound check), then,
/// once bound, 403 for a signer who is not the administrator, then the
/// store's claim checks.
///
/// After the claim commits, revision 1 is activated. Only when activation
/// succeeds does the running configuration in memory become revision 1; if
/// it fails, readiness reports `degraded` and the process keeps running
/// the configuration that matches the store's active marker (round 3
/// review A11), until the next start activates the head. The projection
/// mirrors the head revision either way.
pub(super) fn claim(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let mut core = app.core();
    let Core { store, runtime } = &mut *core;
    let verified = match ctx.authenticate_mutation(store, now, no_authorisation)? {
        Mutating::Stored(response) => return Ok(from_stored(response)),
        Mutating::Fresh(verified) => verified,
    };
    if let Some(admin) = store.administrator().map_err(|e| ApiError::internal(&e))? {
        if admin.did() != verified.signer() {
            return Err(ApiError::forbidden("signer is not the administrator"));
        }
    }
    let body = ClaimBody::parse(ctx.body.as_deref().unwrap_or_default())
        .map_err(|_| ApiError::bad_request("request body is not a claim body"))?;
    let initial = store
        .challenge(body.nonce())
        .map_err(|e| ApiError::internal(&e))?
        .and_then(|c| configs::parse_stored(c.config_text()));
    // The first configuration is held to the same rule as an applied one:
    // no LAN range may cover an address the node host holds.
    if let Some(index) = initial.as_ref().and_then(|doc| {
        stratum_node_core::first_overlap(doc.config().egress_lan_cidrs(), &app.host_addresses)
    }) {
        return Err(ApiError::invalid(serde_json::json!([{
            "kind": "conflict",
            "path": "egress.lan_cidrs",
            "message": format!("entry {} holds an address of the node's host", index + 1),
        }])));
    }
    let hash = initial
        .as_ref()
        .map(|doc| doc.public_hash().to_hex())
        .unwrap_or_default();
    let mutation = Mutation::from_verified(&verified, now);
    let token = ctx.bootstrap_token.as_deref().map(Vec::as_slice);
    let outcome = store
        .claim(&mutation, &body, token, |receipt| {
            stored_json(
                StatusCode::OK,
                &ClaimResponse {
                    administrator: receipt.administrator(),
                    node_did: app.node_did,
                    revision: receipt.revision(),
                    public_config_hash: hash.clone(),
                },
            )
        })
        .map_err(claim_error)?;
    match outcome {
        Outcome::Fresh { value, response } => {
            tracing::info!(administrator = %value.administrator(), "administrator bound");
            if let Err(err) = token::remove(&app.state_dir) {
                tracing::error!(error = %err, "bootstrap token file could not be removed");
            }
            let activated = match store.set_active_revision(
                value.revision(),
                now,
                Actor::Principal(value.administrator()),
            ) {
                Ok(()) => true,
                Err(err) => {
                    tracing::error!(error = %err, "first revision could not be activated");
                    runtime.degraded.insert("activation");
                    false
                }
            };
            if let Some(doc) = initial {
                project(app, runtime, doc.text());
                if activated {
                    runtime.run(doc);
                }
            }
            Ok(from_stored(response))
        }
        Outcome::Replayed(response) => Ok(from_stored(response)),
        _ => Err(ApiError::internal(&"unknown store outcome")),
    }
}

/// Writes the projection after a commit; a failure degrades readiness and a
/// later success clears it.
///
/// On a node with pods it also writes `canonical-origin` in the control
/// directory when the committed text sets a non-empty origin (a failure
/// degrades readiness as `control`), and announces the change to the gate:
/// the directory's limits may have changed.
pub(super) fn project(app: &App, runtime: &mut crate::boot::Runtime, text: &str) {
    match projection::write(&app.state_dir, text) {
        Ok(()) => {
            runtime.degraded.remove("projection");
        }
        Err(err) => {
            tracing::error!(error = %err, "stratum.toml projection failed after commit");
            runtime.degraded.insert("projection");
        }
    }
    if let Some(pods) = &app.pods {
        let origin = crate::configs::parse_stored(text)
            .and_then(|doc| doc.config().canonical_origin().map(str::to_owned));
        if let Some(origin) = origin {
            match crate::control::write_canonical_origin(&pods.control_dir, &origin) {
                Ok(()) => {
                    runtime.degraded.remove("control");
                }
                Err(err) => {
                    tracing::error!(error = %err, "canonical-origin could not be written");
                    runtime.degraded.insert("control");
                }
            }
        }
        pods.directory.bump();
    }
}
