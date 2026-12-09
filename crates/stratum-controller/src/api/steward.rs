//! `POST /api/v1/steward/invitations` on `tenant.sock` (forum tier, S2):
//! a steward, a key listed in `membership.stewards`, issues an invitation
//! within the node's free capacity.
//!
//! The gate forwards the route after its grammar, `Host`, `Origin`, lease,
//! application-key, steward-list, signature, size and per-steward rate
//! checks (it reads the stewards in force from the directory); this socket
//! authenticates it again, as it does the admission routes, and decides
//! it. The order:
//!
//! 1. the signature over `<canonical origin>/api/v1/steward/invitations`,
//!    method `POST`, with a `payload` tag that is the body's SHA-256 (401);
//! 2. a signer whose signature verifies, freshness aside, and who is not
//!    in `membership.stewards` (the administrator included, unless listed):
//!    403 `forbidden`, one body for every such signer, before any stored
//!    response is looked up and with nothing written;
//! 3. the stored response for the event ID, even outside the signing
//!    window, and for a re-signed retry of the same operation and body;
//! 4. the body, `{node, operation_id, subject, expires_in?}`, with any
//!    other member refused (400); `node` other than this node, 400;
//! 5. `membership.invitations_enabled` false: 403 `invitations_disabled`;
//! 6. `expires_in` outside 60 to `membership.steward_invitation_ttl_secs`:
//!    400. Omitted, the invitation lives that long;
//! 7. in one store transaction, with nothing written on any refusal: the
//!    subject, which must not be the steward's own key (403
//!    `self_invitation`), a key whose membership the administrator ended,
//!    removed or cancelled, whatever pod data is left (409
//!    `subject_removed`: only the administrator admits it again), or a key
//!    that is a member in any other state (409 `subject_is_member`); the
//!    free capacity (409 `no_capacity`); the workspace check of the
//!    administrator's issue (409 `workspace_present`); then the invitation,
//!    with the steward as its issuer, and an `invitation.issued` audit
//!    record naming the steward as actor with `via: steward`.
//!
//! The answer is 201 `{invitation, subject, expires_at, origin, node,
//! join_url}`, where `join_url` is `<origin>/#/join/<invitation>`, and is
//! stored, so the same request again answers the same. A steward can do
//! nothing else through this socket: it cannot revoke, list, suspend or
//! remove. Redemption is the admission routes' and does not look at who
//! issued an invitation.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use axum::{Extension, Router};
use serde::{Deserialize, Serialize};
use stratum_node_core::{DidNostr, InvitationId, OperationId, UnixTime};
use stratum_store::{InvitationError, Mutation, NewInvitation, PodData};

use super::context::{no_authorisation, Mutating, RequestCtx};
use super::error::{from_stored, stored_json, ApiError};
use super::members::{workspace_evidence, workspace_present, MIN_INVITATION_TTL_SECS};
use super::{blocking, parse_body, Ctx};
use crate::server::App;

/// The steward route's path, exactly.
pub(super) const STEWARD_INVITATIONS_PATH: &str = "/api/v1/steward/invitations";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct IssueRequest {
    node: DidNostr,
    operation_id: OperationId,
    subject: DidNostr,
    expires_in: Option<u64>,
}

#[derive(Debug, Serialize)]
struct IssueResponse {
    invitation: InvitationId,
    subject: DidNostr,
    expires_at: u64,
    origin: String,
    node: DidNostr,
    join_url: String,
}

/// The one refusal every signer that is not a steward gets.
fn not_a_steward() -> ApiError {
    ApiError::forbidden("signer is not a steward of this node")
}

fn refusal(err: InvitationError) -> ApiError {
    match err {
        InvitationError::SelfInvitation => ApiError::self_invitation(),
        InvitationError::SubjectRemoved => ApiError::subject_removed(),
        InvitationError::SubjectIsMember => ApiError::subject_is_member(),
        InvitationError::NoCapacity { .. } => ApiError::no_capacity(),
        InvitationError::WorkspacePresent => workspace_present(),
        InvitationError::OperationConflict(_) => {
            ApiError::conflict("operation id was used for a different request")
        }
        other => ApiError::internal(&other),
    }
}

/// The steward route, for the tenant socket's router.
pub(super) fn router() -> Router<App> {
    Router::new().route(STEWARD_INVITATIONS_PATH, post(issue_route))
}

async fn issue_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    blocking(app, move |app, now| issue(app, &ctx, now)).await
}

/// `POST /api/v1/steward/invitations`, in the order of the module docs.
fn issue(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let mut core = app.core();
    // 2, ahead of 3: a stored response is never shown to a signer the
    // running configuration does not list, and a refusal writes nothing.
    // A request that does not verify is left to step 1's 401.
    let is_steward = |signer: DidNostr| core.runtime.is_steward(&signer.to_hex());
    if let Some(signer) = ctx.verified_signer(now) {
        if !is_steward(signer) {
            return Err(not_a_steward());
        }
    }
    let verified = match ctx.authenticate_mutation(&core.store, now, no_authorisation)? {
        Mutating::Stored(response) => return Ok(from_stored(response)),
        Mutating::Fresh(verified) => verified,
    };
    if !is_steward(verified.signer()) {
        return Err(not_a_steward());
    }
    let request: IssueRequest = parse_body(ctx)?;
    if request.node != app.node_did {
        return Err(ApiError::bad_request("request names another node"));
    }
    let config = core.runtime.running.config();
    if !config.invitations_enabled() {
        return Err(ApiError::invitations_disabled());
    }
    let longest = u64::from(config.steward_invitation_ttl_secs());
    let ttl = request.expires_in.unwrap_or(longest);
    if !(MIN_INVITATION_TTL_SECS..=longest).contains(&ttl) {
        return Err(ApiError::bad_request(format!(
            "expires_in must be between {MIN_INVITATION_TTL_SECS} and {longest} seconds \
             (membership.steward_invitation_ttl_secs)"
        )));
    }
    let max_tenants = config.max_tenants();
    let origin = ctx.origin.clone();
    let workspace = workspace_evidence(app, &core.store, request.subject)?;
    let mut raw = [0u8; 16];
    getrandom::fill(&mut raw).map_err(|_| ApiError::internal(&"random source failed"))?;
    let new = NewInvitation {
        id: InvitationId::from_bytes(raw),
        subject: request.subject,
        expires_at: UnixTime::from_secs(now.as_secs().saturating_add(ttl)),
        pod_data: app.pods.as_ref().map_or(PodData::Absent, |pods| {
            crate::poddata::presence(&pods.pod_data_dir, &request.subject)
        }),
        workspace,
    };
    let mutation = Mutation::from_verified(&verified, now).with_operation_id(request.operation_id);
    let node = app.node_did;
    let outcome = core
        .store
        .issue_steward_invitation(&mutation, &new, max_tenants, |issued| {
            stored_json(
                StatusCode::CREATED,
                &IssueResponse {
                    invitation: issued.id(),
                    subject: issued.subject(),
                    expires_at: issued.expires_at().as_secs(),
                    join_url: format!("{origin}/#/join/{}", issued.id()),
                    origin: origin.clone(),
                    node,
                },
            )
        })
        .map_err(refusal)?;
    Ok(from_stored(outcome.into_response()))
}
