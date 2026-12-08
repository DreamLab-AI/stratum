//! Memory grant routes on `tenant.sock` (Step 4e).
//!
//! | Route | Does |
//! |---|---|
//! | `POST /api/v1/memory/grants` | creates a grant from the member's signed request |
//! | `GET /api/v1/memory/grants` | the signer's own grants, newest first, at most 64 |
//! | `POST /api/v1/memory/grants/{grant_id}/revoke` | revokes one of the signer's grants |
//!
//! **Who may call.** Every route verifies the signature over
//! `<canonical_origin><path>`. Creating and listing need an `active`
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

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use axum::{Extension, Router};
use stratum_node_core::{
    EventId, MemoryGrantList, MemoryGrantRequest, MemoryGrantRevokeRequest, UnixTime,
    VerifiedRequest, MAX_MEMORY_GRANT_LIST,
};
use stratum_store::{MemoryGrantError, Mutation, NewMemoryGrant, Store};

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

#[cfg(test)]
mod tests {
    use super::grant_in_path;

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
}
