//! Memory grant routes on `tenant.sock` (Step 4e).
//!
//! | Route | Does |
//! |---|---|
//! | `POST /api/v1/memory/grants` | creates a grant from the member's signed request |
//! | `GET /api/v1/memory/grants` | the signer's own grants, newest first, at most 64 |
//! | `POST /api/v1/memory/grants/{grant_id}/revoke` | revokes one of the signer's grants |
//! | `POST /api/v1/memory/remote` | the asking node: carries the member's request to a peer, 202 |
//! | `GET /api/v1/memory/remote/{rumor_id}` | the asking node: `pending`, `answered` (shown once) or `expired` |
//!
//! **Who may call.** Every route verifies the signature over
//! `<canonical_origin><path>`. Creating, listing, asking and reading an
//! answer need an `active`
//! member (a `suspended` one is 403 `suspended`), checked before any
//! stored response is looked up (MG2). Revoking needs only a member: it
//! removes access, so a suspended member may still revoke, and the store
//! refuses a grant the signer did not make as unknown (MG6).
//!
//! **The grant.** Its identifier is the request's event ID and the
//! grantor is the signer, never a body member. The `Authorization` value
//! and the exact body are stored, so the grant can be verified again at
//! its own time (MG1). Without `--memory-grant-dir`, creation is 403
//! before anything is read from the body and no row is written (MG9).
//!
//! **Asking.** The member's body carries the grantee's signed header and
//! body for the granting node; this node checks their sizes, egress, that
//! the peer is trusted both ways for both memory kinds and 30 requests a
//! minute per member, not the inner signature, which only the granting
//! node can judge. The request is wrapped, queued and recorded `pending`
//! under its rumor ID in one store transaction. Only the member who asked
//! can read the answer; anyone else gets 404, as for an unknown rumor.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Extension, Router};
use stratum_node_core::{
    ErrorCode, EventId, FederationDirection, MemoryAnswer, MemoryGrantList, MemoryGrantRequest,
    MemoryGrantRevokeRequest, MemoryRequestEnvelope, PeerState, RemoteMemoryQueued,
    RemoteMemoryRequest, RemoteMemoryState, RemoteMemoryView, UnixTime, VerifiedRequest,
    MAX_FEDERATION_CONTENT_BYTES, MAX_MEMORY_GRANT_LIST, MEMORY_ANSWER_KIND,
    MEMORY_REMOTE_ANSWERED_SECS, MEMORY_REMOTE_PENDING_SECS, MEMORY_REQUEST_KIND,
};
use stratum_signer::wire::FederationWrapRequest;
use stratum_store::{
    FederationError, MemoryGrantError, MemoryRemoteState, Mutation, NewMemoryGrant,
    NewOutboxMessage, Store,
};

use super::context::{Mutating, RequestCtx};
use super::error::{from_stored, json, stored_json, ApiError};
use super::installations::require_active_member;
use super::lifecycle::check_node;
use super::{blocking, parse_body, Ctx};
use crate::server::App;

/// The refusal of grant creation on a node without grant sockets.
pub(crate) const GRANTS_DISABLED: &str = "memory grants are not enabled on this node";

/// The one refusal for an ineligible peer: unknown, withdrawn, not
/// `both`, or missing a memory kind (MG3).
pub(crate) const PEER_NOT_ELIGIBLE: &str = "the peer is not trusted for memory access";

pub(super) fn router() -> Router<App> {
    Router::new()
        .route("/api/v1/memory/grants", post(create_route).get(list_route))
        .route("/api/v1/memory/grants/{grant}/revoke", post(revoke_route))
        .route("/api/v1/memory/remote", post(remote_route))
        .route("/api/v1/memory/remote/{rumor}", get(remote_status_route))
}

async fn create_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    blocking(app, move |app, now| create(app, &ctx, now)).await
}

async fn list_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    blocking(app, move |app, now| list(app, &ctx, now)).await
}

async fn revoke_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    blocking(app, move |app, now| revoke(app, &ctx, now)).await
}

fn grant_error(err: MemoryGrantError) -> ApiError {
    match err {
        MemoryGrantError::MemberNotActive => ApiError::forbidden("signer is not an active member"),
        MemoryGrantError::InvalidGrant => ApiError::bad_request("the memory grant is not valid"),
        MemoryGrantError::PeerNotEligible => ApiError::forbidden(PEER_NOT_ELIGIBLE),
        MemoryGrantError::TooManyGrants => {
            ApiError::conflict("the member holds the maximum number of live memory grants")
        }
        MemoryGrantError::UnknownGrant => ApiError::not_found(),
        MemoryGrantError::AlreadyRevoked => ApiError::conflict("memory grant is already revoked"),
        MemoryGrantError::OperationConflict(_) => {
            ApiError::conflict("operation id was used for a different request")
        }
        other => ApiError::internal(&other),
    }
}

/// The `authorise` step of the revoke route: the signer is a member in any
/// state. Revoking only removes access; whose grant it is, the store
/// decides.
fn require_member(store: &Store, verified: &VerifiedRequest) -> Result<(), ApiError> {
    match store.member(verified.signer()) {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(ApiError::forbidden("signer is not a member")),
        Err(err) => Err(ApiError::internal(&err)),
    }
}

/// `POST /api/v1/memory/grants` (MG1 to MG5, MG9).
fn create(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let mut core = app.core();
    let verified = match ctx.authenticate_mutation(&core.store, now, require_active_member)? {
        Mutating::Stored(response) => return Ok(from_stored(response)),
        Mutating::Fresh(verified) => verified,
    };
    if app.memory.grant_dir().is_none() {
        return Err(ApiError::forbidden(GRANTS_DISABLED));
    }
    let request: MemoryGrantRequest = parse_body(ctx)?;
    check_node(app, &request.node)?;
    let namespaces = request
        .validate(verified.signer(), now)
        .map_err(|err| ApiError::bad_request(err.to_string()))?;
    let body = ctx.body.as_deref().unwrap_or_default();
    let request_body = std::str::from_utf8(body)
        .map_err(|_| ApiError::bad_request("request body is not UTF-8"))?
        .to_owned();
    let authorization = ctx
        .authorization
        .clone()
        .ok_or_else(|| ApiError::unauthorized("a signed request is required"))?;
    let mutation =
        Mutation::from_verified(&verified, now).with_operation_id(request.operation_id.clone());
    let new = NewMemoryGrant {
        peer: request.peer,
        grantee: request.grantee,
        namespaces,
        expires_at: request.expires_at,
        authorization,
        request_body,
    };
    let outcome = core
        .store
        .create_memory_grant(&mutation, &new, |grant| {
            stored_json(StatusCode::OK, &grant.view())
        })
        .map_err(grant_error)?;
    if let stratum_store::Outcome::Fresh { value, .. } = &outcome {
        tracing::info!(
            grant = %value.grant_id,
            grantor = %value.grantor,
            peer = %value.peer,
            "memory grant created"
        );
    }
    Ok(from_stored(outcome.response().clone()))
}

/// `GET /api/v1/memory/grants`: the signer's own grants.
fn list(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let core = app.core();
    let verified = ctx.authenticate(now)?;
    require_active_member(&core.store, &verified)?;
    let grants = core
        .store
        .memory_grants(verified.signer(), MAX_MEMORY_GRANT_LIST)
        .map_err(|err| ApiError::internal(&err))?;
    Ok(json(
        StatusCode::OK,
        &MemoryGrantList {
            grants: grants
                .iter()
                .map(stratum_store::MemoryGrant::view)
                .collect(),
        },
    ))
}

/// The grant identifier in `/api/v1/memory/grants/<id>/revoke`.
fn grant_in_path(path: &str) -> Result<EventId, ApiError> {
    path.strip_prefix("/api/v1/memory/grants/")
        .and_then(|rest| rest.strip_suffix("/revoke"))
        .and_then(|id| id.parse().ok())
        .ok_or_else(ApiError::not_found)
}

/// `POST /api/v1/memory/grants/{grant_id}/revoke` (MG6).
fn revoke(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let grant_id = grant_in_path(&ctx.path)?;
    let mut core = app.core();
    let verified = match ctx.authenticate_mutation(&core.store, now, require_member)? {
        Mutating::Stored(response) => return Ok(from_stored(response)),
        Mutating::Fresh(verified) => verified,
    };
    let request: MemoryGrantRevokeRequest = parse_body(ctx)?;
    check_node(app, &request.node)?;
    let mutation = Mutation::from_verified(&verified, now).with_operation_id(request.operation_id);
    let outcome = core
        .store
        .revoke_memory_grant(&mutation, grant_id, |grant| {
            stored_json(StatusCode::OK, &grant.view())
        })
        .map_err(grant_error)?;
    if let stratum_store::Outcome::Fresh { value, .. } = &outcome {
        tracing::info!(grant = %value.grant_id, grantor = %value.grantor, "memory grant revoked");
    }
    Ok(from_stored(outcome.response().clone()))
}

/// The one refusal for a peer this node cannot carry a memory request to:
/// unknown, withdrawn, not `both`, or missing a memory kind.
pub(crate) const PEER_NOT_ASKABLE: &str = "the peer is not trusted for memory requests";

async fn remote_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    blocking(app, move |app, now| ask_remote(app, &ctx, now)).await
}

async fn remote_status_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    blocking(app, move |app, now| remote_status(app, &ctx, now)).await
}

fn remote_error(err: FederationError) -> ApiError {
    match err {
        FederationError::UnknownPeer | FederationError::PeerNotTrusted => {
            ApiError::forbidden(PEER_NOT_ASKABLE)
        }
        FederationError::DuplicateOutbox => ApiError::conflict("rumor is already queued"),
        FederationError::OperationConflict(_) => {
            ApiError::conflict("operation id was used for a different request")
        }
        other => ApiError::internal(&other),
    }
}

/// Whether the envelope's content, as it sits in the rumor's JSON, is
/// within the federation content limit: escaped, not raw, or the double
/// gift wrap outgrows the signer's request bound.
fn envelope_fits(envelope: &MemoryRequestEnvelope) -> bool {
    serde_json::to_string(&envelope.to_content())
        .is_ok_and(|quoted| quoted.len().saturating_sub(2) <= MAX_FEDERATION_CONTENT_BYTES)
}

/// The checks of `POST /api/v1/memory/remote` that need `Core`: the
/// signature and an active member, the stored response, the body, egress,
/// the peer, the envelope's size and the member's rate.
fn remote_intent(
    app: &App,
    ctx: &RequestCtx,
    now: UnixTime,
) -> Result<Result<(VerifiedRequest, RemoteMemoryRequest), Response>, ApiError> {
    let core = app.core();
    let verified = match ctx.authenticate_mutation(&core.store, now, require_active_member)? {
        Mutating::Stored(response) => return Ok(Err(from_stored(response))),
        Mutating::Fresh(verified) => verified,
    };
    let request: RemoteMemoryRequest = parse_body(ctx)?;
    check_node(app, &request.node)?;
    let egress =
        !core.runtime.restored && core.runtime.running.config().federation_egress_enabled();
    if !egress {
        return Err(ApiError::forbidden(
            "federation egress is disabled (set federation.egress_enabled = true)",
        ));
    }
    let askable = core
        .store
        .federation_peer(request.peer)
        .map_err(|err| ApiError::internal(&err))?
        .is_some_and(|peer| {
            peer.state == PeerState::Trusted
                && peer.directions == FederationDirection::Both
                && peer.allowed_kinds.contains(&MEMORY_REQUEST_KIND)
                && peer.allowed_kinds.contains(&MEMORY_ANSWER_KIND)
        });
    if !askable {
        return Err(ApiError::forbidden(PEER_NOT_ASKABLE));
    }
    let envelope = request.envelope();
    envelope
        .check()
        .map_err(|err| ApiError::bad_request(err.to_string()))?;
    if !envelope_fits(&envelope) {
        return Err(ApiError::bad_request(
            "request content is over the federation content limit once encoded",
        ));
    }
    drop(core);
    if !app.memory.member_rate.admit(verified.signer(), now) {
        return Err(ApiError::coded(
            ErrorCode::RATE_LIMITED,
            "at most 30 remote memory requests a minute",
        ));
    }
    Ok(Ok((verified, request)))
}

/// `POST /api/v1/memory/remote` (MG29): carries a member's request to a
/// peer and records it as pending. 202 with the rumor ID.
fn ask_remote(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let (verified, request) = match remote_intent(app, ctx, now)? {
        Ok(intent) => intent,
        Err(stored) => return Ok(stored),
    };
    // The signer is called without `Core`.
    let wrapped = app
        .signer
        .wrap_federation(&FederationWrapRequest {
            peer: request.peer,
            kind: MEMORY_REQUEST_KIND,
            tags: vec![vec!["p".to_owned(), request.peer.to_hex()]],
            content: request.envelope().to_content(),
            created_at: now,
        })
        .map_err(|err| {
            tracing::warn!(error = %err, "signer wrap_federation failed");
            ApiError::internal(&err)
        })?;
    let wrap_json = serde_json::to_string(&wrapped.wrap).map_err(|err| ApiError::internal(&err))?;
    let msg = NewOutboxMessage {
        rumor_id: wrapped.rumor_id,
        peer: request.peer,
        kind: MEMORY_REQUEST_KIND,
        wrap_json,
    };
    let mutation = Mutation::from_verified(&verified, now).with_operation_id(request.operation_id);
    let outcome = app
        .core()
        .store
        .queue_memory_remote_request(&mutation, &msg, |entry| {
            stored_json(
                StatusCode::ACCEPTED,
                &RemoteMemoryQueued {
                    rumor_id: entry.rumor_id.clone(),
                    peer: entry.peer,
                },
            )
        })
        .map_err(remote_error)?;
    app.federation_wake.notify_waiters();
    Ok(from_stored(outcome.response().clone()))
}

/// The rumor ID in `/api/v1/memory/remote/<id>`: 64 lowercase hexadecimal
/// digits.
fn rumor_in_path(path: &str) -> Result<&str, ApiError> {
    path.strip_prefix("/api/v1/memory/remote/")
        .filter(|id| {
            id.len() == 64
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        .ok_or_else(ApiError::not_found)
}

/// `GET /api/v1/memory/remote/{rumor_id}` (MG29, MG30): where the signer's
/// own request stands. Another member's request is 404, as an unknown one
/// is. An answer is shown once and deleted; one unread for
/// [`MEMORY_REMOTE_ANSWERED_SECS`] is gone. A request pending for
/// [`MEMORY_REMOTE_PENDING_SECS`] reads `expired`.
fn remote_status(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let rumor = rumor_in_path(&ctx.path)?;
    let mut core = app.core();
    let verified = ctx.authenticate(now)?;
    require_active_member(&core.store, &verified)?;
    let row = core
        .store
        .memory_remote_request(rumor)
        .map_err(|err| ApiError::internal(&err))?
        .filter(|row| row.member == verified.signer())
        .ok_or_else(ApiError::not_found)?;
    let since = |at: UnixTime| now.as_secs().saturating_sub(at.as_secs());
    let (state, answer) = match row.state {
        MemoryRemoteState::Answered => {
            core.store
                .delete_memory_remote_request(rumor, verified.signer())
                .map_err(|err| ApiError::internal(&err))?;
            if since(row.updated_at) >= MEMORY_REMOTE_ANSWERED_SECS {
                return Err(ApiError::not_found());
            }
            let text = row
                .answer
                .as_deref()
                .ok_or_else(|| ApiError::internal(&"an answered row holds no answer"))?;
            let answer: MemoryAnswer =
                serde_json::from_str(text).map_err(|err| ApiError::internal(&err))?;
            (RemoteMemoryState::Answered, Some(answer))
        }
        MemoryRemoteState::Pending if since(row.created_at) < MEMORY_REMOTE_PENDING_SECS => {
            (RemoteMemoryState::Pending, None)
        }
        _ => (RemoteMemoryState::Expired, None),
    };
    Ok(json(
        StatusCode::OK,
        &RemoteMemoryView {
            rumor_id: row.rumor_id,
            peer: row.peer,
            state,
            answer,
        },
    ))
}

#[cfg(test)]
mod tests {
    use stratum_node_core::MemoryRequestEnvelope;

    use super::{envelope_fits, grant_in_path, rumor_in_path};

    #[test]
    fn the_grant_identifier_is_64_hex_digits_in_its_place() {
        let id = "ab".repeat(32);
        assert!(grant_in_path(&format!("/api/v1/memory/grants/{id}/revoke")).is_ok());
        for bad in [
            format!("/api/v1/memory/grants/{}/revoke", "ab".repeat(31)),
            format!("/api/v1/memory/grants/{}/revoke", "AB".repeat(32)),
            format!("/api/v1/memory/grants/{id}/revoked"),
            format!("/api/v1/memory/grants/{id}"),
        ] {
            assert!(grant_in_path(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_rumor_identifier_is_64_lowercase_hex_digits() {
        let id = "cd".repeat(32);
        assert_eq!(
            rumor_in_path(&format!("/api/v1/memory/remote/{id}")).ok(),
            Some(id.as_str())
        );
        for bad in [
            format!("/api/v1/memory/remote/{}", "CD".repeat(32)),
            format!("/api/v1/memory/remote/{}", "cd".repeat(31)),
            format!("/api/v1/memory/remote/{id}/x"),
        ] {
            assert!(rumor_in_path(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_envelope_fits_by_its_escaped_length() {
        let plain = MemoryRequestEnvelope::new("Nostr e30=".to_owned(), "x".repeat(1000));
        assert!(envelope_fits(&plain), "positive control");
        let escaped = MemoryRequestEnvelope::new("Nostr e30=".to_owned(), "\\".repeat(1024));
        assert!(escaped.check().is_ok(), "within the raw caps");
        assert!(!envelope_fits(&escaped));
    }
}
