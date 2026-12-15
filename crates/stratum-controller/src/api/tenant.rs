//! `tenant.sock`: the four admission routes (E2.2 to E2.8), the tenant
//! routes merged from their own modules, and the steward route of the
//! forum tier (`steward.rs`).
//!
//! The gate forwards `/api/v1/admission/…` here after its grammar, `Host`,
//! `Origin`, rate and size checks; this socket authenticates every request
//! itself. Signed URLs are verified against
//! `<node.canonical_origin><path>`, whatever `Host` the request carries.
//! While no canonical origin is configured every route answers 503
//! `pod_unavailable`.
//!
//! Redemption order (E2.5, amended by E3a.3): verify the signature; refuse a
//! signer who is a `suspended` member with 403 `suspended`; return a stored
//! response for the event ID if there is one (even outside the clock
//! window); then the freshness, claim, invitation, pod data and capacity
//! checks. `confirm` refuses a suspended signer at the same point. A
//! suspended key may still read `operation`. Invitation
//! refusals are one status and body to anyone but the invited identity
//! (E2.3); the invited identity is told whether the invitation expired, was
//! revoked or was used.

use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Router};
use serde::{Deserialize, Serialize};
use stratum_node_core::{
    admission_notice_v1_sha256, AdmissionClaim, CheckAdmissionError, DidNostr, MemberState,
    OperationId, UnixTime, ADMISSION_NOTICE_V1,
};
use stratum_store::{
    Admission, Confirmation, Intake, Member, MemberError, Mutation, PodData, RedeemError,
    Redemption,
};

use super::context::{no_authorisation, Mutating, RequestCtx};
use super::error::{from_stored, json, stored_json, ApiError};
use super::policy::secure;
use super::{blocking, parse_body};
use crate::listener::Connection;
use crate::pod::pod_url;
use crate::server::App;

/// Largest request body on the tenant socket: 64 KiB, the gate's admission
/// limit.
pub const TENANT_MAX_BODY: usize = 64 * 1024;

/// Prefix of every provisioning operation ID; the rest is the invitation
/// identifier, so each redemption has its own and none can collide with an
/// administrator's operation ID by accident.
pub const ADMISSION_OPERATION_PREFIX: &str = "admission-";

#[derive(Debug, Serialize)]
struct NoticeResponse<'a> {
    node: DidNostr,
    origin: &'a str,
    notice: &'static str,
    notice_sha256: String,
}

#[derive(Debug, Serialize)]
struct RedeemResponse<'a> {
    operation_id: &'a str,
    did: DidNostr,
    state: MemberState,
    pod_url: &'a str,
}

#[derive(Debug, Serialize)]
struct OperationResponse<'a> {
    operation_id: &'a str,
    did: DidNostr,
    state: MemberState,
    pod_url: &'a str,
    last_error: Option<&'a str>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfirmRequest {
    node: DidNostr,
    operation_id: OperationId,
}

#[derive(Debug, Serialize)]
struct ConfirmResponse<'a> {
    did: DidNostr,
    state: MemberState,
    pod_url: &'a str,
}

fn redeem_body(member: &Member) -> RedeemResponse<'_> {
    RedeemResponse {
        operation_id: member.operation_id().as_str(),
        did: member.did(),
        state: member.state(),
        pod_url: member.pod_url(),
    }
}

/// `GET /api/v1/admission/notice`: static, creates no state.
fn notice(app: &App, ctx: &RequestCtx) -> Response {
    json(
        StatusCode::OK,
        &NoticeResponse {
            node: app.node_did,
            origin: &ctx.origin,
            notice: ADMISSION_NOTICE_V1,
            notice_sha256: admission_notice_v1_sha256().to_hex(),
        },
    )
}

fn claim_refusal(err: CheckAdmissionError) -> ApiError {
    match err {
        CheckAdmissionError::NodeMismatch => ApiError::forbidden("claim names another node"),
        CheckAdmissionError::SubjectMismatch => {
            ApiError::forbidden("claim subject is not the request signer")
        }
        CheckAdmissionError::NoticeMismatch => {
            ApiError::forbidden("claim does not acknowledge this node's notice")
        }
        _ => ApiError::forbidden("claim is not acceptable"),
    }
}

fn redeem_refusal(err: RedeemError) -> ApiError {
    match err {
        RedeemError::InvitationsDisabled => ApiError::invitations_disabled(),
        RedeemError::UnknownInvitation | RedeemError::NotInvited => {
            ApiError::invitation_refused_uniform()
        }
        RedeemError::Expired => ApiError::invitation_refused("invitation has expired"),
        RedeemError::Revoked => ApiError::invitation_refused("invitation was revoked"),
        RedeemError::AlreadyRedeemed => ApiError::invitation_refused("invitation was already used"),
        RedeemError::CapacityExhausted { .. } => ApiError::capacity_exhausted(),
        RedeemError::Suspended => ApiError::suspended(),
        RedeemError::PodDataPresent => ApiError::pod_data_present(),
        RedeemError::WorkspacePresent => super::members::workspace_present(),
        RedeemError::WrongGeneration { .. } => {
            ApiError::invitation_refused("invitation was issued for an earlier membership")
        }
        other => ApiError::internal(&other),
    }
}

/// Refuses, with 403 `suspended`, a request whose signature verifies and
/// whose signer is a `suspended` member. Runs before the stored-response
/// lookup on `redeem` and `confirm` (E3a.3, review D07); a request that does
/// not verify is left to the normal authentication, which refuses it.
fn refuse_suspended(
    store: &stratum_store::Store,
    ctx: &RequestCtx,
    now: UnixTime,
) -> Result<(), ApiError> {
    let Some(signer) = ctx.verified_signer(now) else {
        return Ok(());
    };
    let member = store.member(signer).map_err(|e| ApiError::internal(&e))?;
    if member.is_some_and(|m| m.state() == MemberState::Suspended) {
        return Err(ApiError::suspended());
    }
    Ok(())
}

/// `POST /api/v1/admission/redeem` (E2.2 to E2.5).
fn redeem(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let mut core = app.core();
    refuse_suspended(&core.store, ctx, now)?;
    let verified = match ctx.authenticate_mutation(&core.store, now, no_authorisation)? {
        Mutating::Stored(response) => return Ok(from_stored(response)),
        Mutating::Fresh(verified) => verified,
    };
    let body = ctx.body.as_deref().unwrap_or_default();
    let claim = AdmissionClaim::parse(body)
        .map_err(|_| ApiError::bad_request("body is not an admission claim"))?;
    claim
        .check(
            &app.node_did,
            &verified.signer(),
            &admission_notice_v1_sha256(),
        )
        .map_err(claim_refusal)?;
    let workspace = super::members::workspace_evidence(app, &core.store, verified.signer())?;
    let admission = Admission {
        invitation: claim.invitation(),
        pod_url: pod_url(&ctx.origin, &verified.signer()),
        operation_id: format!("{ADMISSION_OPERATION_PREFIX}{}", claim.invitation())
            .parse()
            .map_err(|e| ApiError::internal(&e))?,
        max_tenants: core.runtime.max_tenants(),
        intake: if core.runtime.invitations_enabled() {
            Intake::Open
        } else {
            Intake::Closed
        },
        pod_data: app.pods.as_ref().map_or(PodData::Absent, |pods| {
            crate::poddata::presence(&pods.pod_data_dir, &verified.signer())
        }),
        workspace,
    };
    let mutation = Mutation::from_verified(&verified, now);
    let outcome = core
        .store
        .redeem(&mutation, &admission, |member| {
            stored_json(StatusCode::OK, &redeem_body(member))
        })
        .map_err(redeem_refusal)?;
    drop(core);
    match outcome {
        Redemption::Admitted { member, response } => {
            tracing::info!(member = %member.did(), "invitation redeemed; member reserved");
            if let Some(pods) = &app.pods {
                pods.reconcile.notify_one();
            }
            Ok(from_stored(response))
        }
        Redemption::Replayed(response) => Ok(from_stored(response)),
        Redemption::AlreadyMember(member) => Ok(json(StatusCode::OK, &redeem_body(&member))),
        _ => Err(ApiError::internal(&"unknown redemption outcome")),
    }
}

/// `GET /api/v1/admission/operation`: the signer's own membership.
fn operation(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let core = app.core();
    let verified = ctx.authenticate(now)?;
    let member = core
        .store
        .member(verified.signer())
        .map_err(|e| ApiError::internal(&e))?
        .ok_or_else(|| ApiError::forbidden("signer holds no membership"))?;
    Ok(json(
        StatusCode::OK,
        &OperationResponse {
            operation_id: member.operation_id().as_str(),
            did: member.did(),
            state: member.state(),
            pod_url: member.pod_url(),
            last_error: member.last_error(),
        },
    ))
}

fn confirm_refusal(err: MemberError) -> ApiError {
    match err {
        MemberError::UnknownMember => ApiError::forbidden("signer holds no membership"),
        MemberError::WrongOperation => {
            ApiError::conflict("operation id is not this membership's operation")
        }
        MemberError::InvalidTransition { .. } => {
            ApiError::conflict("membership is not provisioned")
        }
        MemberError::Suspended => ApiError::suspended(),
        other => ApiError::internal(&other),
    }
}

/// `POST /api/v1/admission/confirm` (E2.8).
fn confirm(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let mut core = app.core();
    refuse_suspended(&core.store, ctx, now)?;
    let verified = match ctx.authenticate_mutation(&core.store, now, no_authorisation)? {
        Mutating::Stored(response) => return Ok(from_stored(response)),
        Mutating::Fresh(verified) => verified,
    };
    let request: ConfirmRequest = parse_body(ctx)?;
    if request.node != app.node_did {
        return Err(ApiError::forbidden("request names another node"));
    }
    let mutation = Mutation::from_verified(&verified, now);
    let respond = |member: &Member| {
        stored_json(
            StatusCode::OK,
            &ConfirmResponse {
                did: member.did(),
                state: member.state(),
                pod_url: member.pod_url(),
            },
        )
    };
    let outcome = core
        .store
        .confirm_member(&mutation, &request.operation_id, respond)
        .map_err(confirm_refusal)?;
    if matches!(&outcome, Confirmation::Activated { .. }) {
        app.directory_changed();
    }
    drop(core);
    match outcome {
        Confirmation::Activated { member, response } => {
            tracing::info!(member = %member.did(), "member confirmed; active");
            Ok(from_stored(response))
        }
        Confirmation::Replayed(response) => Ok(from_stored(response)),
        Confirmation::AlreadyActive(member) => Ok(from_stored(respond(&member))),
        _ => Err(ApiError::internal(&"unknown confirmation outcome")),
    }
}

type Ctx = Extension<Arc<RequestCtx>>;

async fn notice_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    blocking(app, move |app, _now| Ok(notice(app, &ctx))).await
}

async fn redeem_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    blocking(app, move |app, now| redeem(app, &ctx, now)).await
}

async fn operation_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    blocking(app, move |app, now| operation(app, &ctx, now)).await
}

async fn confirm_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    blocking(app, move |app, now| confirm(app, &ctx, now)).await
}

async fn not_found() -> Response {
    ApiError::not_found().into_response()
}

/// The tenant socket's router: four routes, everything else 404.
pub(crate) fn router(app: App) -> Router {
    Router::new()
        .route("/api/v1/admission/notice", get(notice_route))
        .route("/api/v1/admission/redeem", post(redeem_route))
        .route("/api/v1/admission/operation", get(operation_route))
        .route("/api/v1/admission/confirm", post(confirm_route))
        .merge(super::installations::router())
        .merge(super::sessions::router())
        .merge(super::memory::router())
        .merge(super::steward::router())
        .fallback(not_found)
        .method_not_allowed_fallback(not_found)
        .layer(axum::middleware::from_fn_with_state(app.clone(), enforce))
        .with_state(app)
}

fn single_text(headers: &HeaderMap, name: &header::HeaderName) -> Result<Option<String>, ApiError> {
    let mut values = headers.get_all(name).iter();
    let first = values.next();
    if values.next().is_some() {
        return Err(ApiError::bad_request("a header appears more than once"));
    }
    first
        .map(|value| {
            value
                .to_str()
                .map(str::to_owned)
                .map_err(|_| ApiError::bad_request("header is not valid text"))
        })
        .transpose()
}

async fn admit(app: &App, request: Request) -> Result<Request, ApiError> {
    let (mut parts, body) = request.into_parts();
    let origin = app
        .canonical_origin()
        .ok_or_else(|| ApiError::pod_unavailable("the node has no canonical origin yet"))?;
    let host = single_text(&parts.headers, &header::HOST)?.unwrap_or_default();
    let authorization = single_text(&parts.headers, &header::AUTHORIZATION)?;
    let body = if parts.method == Method::POST {
        let content_type = single_text(&parts.headers, &header::CONTENT_TYPE)?;
        let is_json = content_type.is_some_and(|text| {
            text.split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .eq_ignore_ascii_case("application/json")
        });
        if !is_json {
            return Err(ApiError::unsupported_media_type());
        }
        match tokio::time::timeout(app.body_timeout, to_bytes(body, TENANT_MAX_BODY)).await {
            Ok(Ok(bytes)) => Some(bytes),
            Ok(Err(_)) => return Err(ApiError::payload_too_large()),
            Err(_) => return Err(ApiError::request_timeout()),
        }
    } else {
        None
    };
    let ctx = RequestCtx {
        host,
        origin,
        method: parts.method.clone(),
        path: parts.uri.path().to_owned(),
        query: parts.uri.query().map(str::to_owned),
        body,
        authorization,
        bootstrap_token: None,
    };
    parts.extensions.insert(Arc::new(ctx));
    Ok(Request::from_parts(parts, Body::empty()))
}

/// The tenant socket's policy: canonical origin set, single credential
/// headers, and for `POST` a JSON body of at most [`TENANT_MAX_BODY`] read
/// within the body deadline (other methods carry no body and reach the
/// router, which answers 404 for anything it does not serve); then the
/// security headers on every response.
async fn enforce(State(app): State<App>, request: Request, next: Next) -> Response {
    let gate = request
        .extensions()
        .get::<ConnectInfo<Connection>>()
        .map(|info| Arc::clone(&info.0 .0));
    if let Some(gate) = &gate {
        gate.disarm();
    }
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let mut response = match admit(&app, request).await {
        Ok(request) => next.run(request).await,
        Err(err) => err.into_response(),
    };
    secure(&mut response);
    tracing::info!(%method, %path, status = response.status().as_u16(), "tenant request");
    if response.status() != StatusCode::SWITCHING_PROTOCOLS {
        if let Some(gate) = &gate {
            gate.arm();
        }
    }
    response
}
