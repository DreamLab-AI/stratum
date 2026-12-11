//! Administrator application and installation routes on the loopback API
//! (Step 3b-2):
//!
//! | Route | Does |
//! |---|---|
//! | `POST /api/v1/applications` | approves a manifest whose image the runner reports present and without volumes |
//! | `GET /api/v1/applications` | every application with its state, manifest and installation count |
//! | `POST /api/v1/applications/{id}/withdraw` | `approved` → `withdrawn` |
//! | `POST /api/v1/applications/{id}/approve` | `withdrawn` → `approved`; touches no key |
//! | `POST /api/v1/applications/{id}/disable` | → `disabled`: keys gain `application`, leases revoked, jobs cancelled |
//! | `GET /api/v1/installations` | every installation: owner, application, state, key reasons, job counts, grant state |
//!
//! Wave 0 merged [`router`] into the loopback router in `api/mod.rs`, ahead
//! of its fallback and inside the loopback request policy, so every
//! handler here gets the policy, the security headers and the shared 404.
//! Every route authenticates the bound administrator. No route here
//! creates, consents to, runs, withdraws, cleans up or resumes an
//! installation: those are the member's, on `tenant.sock`
//! (`api/installations.rs`). The catalogue (`GET /api/v1/catalogue`) is a
//! tenant route only; the administrator lists applications here.
//!
//! Every `POST` follows the Step 1 order: signature, administrator, stored
//! response by event ID, body and `node` (403 `forbidden` when the signed
//! body is addressed to another node, before anything is read or stored),
//! then the store's replay lookup by operation ID, so a resend is answered
//! before the manifest is checked again or the runner asked again.

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Extension, Router};
use stratum_node_core::{
    ApplicationActionRequest, ApplicationEgressRequest, ApplicationEgressResponse, ApplicationList,
    ApplicationStateResponse, ApproveApplicationRequest, ApproveApplicationResponse, DidNostr,
    EgressApproval, ErrorCode, InstallationList, OperationId, UnixTime, ValidManifest,
};
use stratum_store as store;
use stratum_store::{action, ApplicationError, Mutation, Outcome, StoredResponse};

use super::context::{require_admin, Mutating, RequestCtx};
use super::error::{from_stored, json, stored_json, ApiError};
use super::installations::{random_id, serve, view_of, Answer, Refusal};
use super::lifecycle::check_node;
use super::parse_body;
use crate::convert::{self, ToWire};
use crate::server::App;
use crate::work::parts::views;
use crate::work::wake::WakeCause;

fn application_error(err: ApplicationError) -> Refusal {
    Refusal::from(match err {
        ApplicationError::NotBound => ApiError::forbidden("no administrator is bound"),
        ApplicationError::NotAdministrator => {
            ApiError::forbidden("signer is not the administrator")
        }
        ApplicationError::UnknownApplication => ApiError::not_found(),
        ApplicationError::InvalidId => ApiError::bad_request("application identifier is malformed"),
        ApplicationError::AlreadyExists => ApiError::conflict("application already exists"),
        ApplicationError::InvalidTransition { from } => {
            ApiError::conflict(format!("application is {}", from.as_str()))
        }
        ApplicationError::OperationConflict(_) => {
            ApiError::conflict("operation id was used for a different request")
        }
        other => ApiError::internal(&other),
    })
}

/// Authenticates an administrator `POST`, parses its body and refuses one
/// addressed to another node. `addressed` reads the body's node and
/// operation ID. `Err(Ok(stored))` is a stored response to send as it is.
fn admin_post<T: serde::de::DeserializeOwned>(
    app: &App,
    store: &store::Store,
    ctx: &RequestCtx,
    now: UnixTime,
    addressed: impl FnOnce(&T) -> (DidNostr, OperationId),
) -> Result<Result<(Mutation, T), StoredResponse>, Refusal> {
    let verified = match ctx.authenticate_mutation(store, now, require_admin)? {
        Mutating::Stored(stored) => return Ok(Err(stored)),
        Mutating::Fresh(verified) => verified,
    };
    let request: T = parse_body(ctx)?;
    let (node, operation_id) = addressed(&request);
    check_node(app, &node)?;
    let mutation = Mutation::from_verified(&verified, now).with_operation_id(operation_id);
    Ok(Ok((mutation, request)))
}

/// [`admin_post`] for the three transitions.
fn action_post(
    app: &App,
    store: &store::Store,
    ctx: &RequestCtx,
    now: UnixTime,
) -> Result<Result<(Mutation, ApplicationActionRequest), StoredResponse>, Refusal> {
    admin_post::<ApplicationActionRequest>(app, store, ctx, now, |r| {
        (r.node, r.operation_id.clone())
    })
}

/// The application identifier in `/api/v1/applications/<id><suffix>`.
fn application_in_path(ctx: &RequestCtx, suffix: &str) -> Result<String, Refusal> {
    let id = ctx
        .path
        .strip_prefix("/api/v1/applications/")
        .and_then(|rest| rest.strip_suffix(suffix))
        .filter(|id| {
            id.len() == 32
                && id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        .ok_or_else(ApiError::not_found)?;
    Ok(id.to_owned())
}

/// `POST /api/v1/applications` (E3b.5): validates the manifest against the
/// running job ceilings (400 `invalid`, `error.field` naming the member),
/// then asks the runner for the image (409 `image_absent` when it does not
/// report it, 409 `image_has_volumes` when its configuration declares a
/// volume; 503 `runner_unavailable` when there is no runner or it does not
/// answer), then records the approval. Nothing is stored on a refusal.
#[expect(
    clippy::too_many_lines,
    reason = "the approval is one ordered procedure: validate, ask the runner, check the egress approval, record"
)]
fn approve(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    // Read before `Core` is held: it takes `Core` itself.
    let ceilings = app.job_ceilings();
    let (mutation, request) = {
        let core = app.core();
        let (mutation, request) =
            match admin_post::<ApproveApplicationRequest>(app, &core.store, ctx, now, |r| {
                (r.node, r.operation_id.clone())
            })? {
                Ok(parts) => parts,
                Err(stored) => return Ok(from_stored(stored)),
            };
        if let Some(stored) = core
            .store
            .application_operation_response(&mutation, None, action::APPLICATION_APPROVED)
            .map_err(application_error)?
        {
            return Ok(from_stored(stored));
        }
        (mutation, request)
    };
    let valid = ValidManifest::from_value(&request.manifest, &ceilings)
        .map_err(|err| Refusal::invalid_manifest(&err))?;
    let manifest = valid.manifest();
    let image = manifest.image_id.clone();
    let runner = app
        .runner()
        .ok_or_else(|| Refusal::runner_unavailable("this node runs no work"))?;
    match runner.blocking().image(&image) {
        Ok(None) => {
            return Err(ApiError::coded(
                ErrorCode::IMAGE_ABSENT,
                "the runner does not report this image on the tenant daemon",
            )
            .into())
        }
        Ok(Some(facts)) if !facts.volumes.is_empty() => {
            return Err(ApiError::coded(
                ErrorCode::IMAGE_HAS_VOLUMES,
                "the image's configuration declares a volume",
            )
            .into())
        }
        Ok(Some(_)) => {}
        Err(err) => {
            tracing::warn!(error = %err, "the runner did not answer the image query");
            return Err(Refusal::runner_unavailable(
                "the runner did not answer the image query",
            ));
        }
    }
    let approval = request.egress_approval.unwrap_or_default();
    let declared = manifest.egress.as_ref();
    for (asked, declares, field) in [
        (
            approval.external,
            declared.is_some_and(|egress| !egress.external.is_empty()),
            "egress_approval.external is set, and the manifest declares no egress.external list",
        ),
        (
            approval.lan,
            declared.is_some_and(|egress| !egress.lan.is_empty()),
            "egress_approval.lan is set, and the manifest declares no egress.lan list",
        ),
        (
            approval.actuation,
            declared.is_some_and(|egress| egress.actuates),
            "egress_approval.actuation is set, and the manifest does not declare egress.actuates",
        ),
    ] {
        if asked && !declares {
            return Err(Refusal::from(ApiError::bad_request(field)));
        }
    }
    let new = store::NewApplication {
        egress: approval,
        id: random_id()?,
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        image_id: image.as_str().to_owned(),
        manifest_json: valid.to_json(),
    };
    let outcome = app
        .core()
        .store
        .approve_application(&mutation, &new, |approved| {
            match (
                convert::application_id(approved.id()),
                approved.state().to_wire(),
            ) {
                (Ok(application), Ok(state)) => stored_json(
                    StatusCode::OK,
                    &ApproveApplicationResponse {
                        application,
                        state,
                        image_id: image.clone(),
                    },
                ),
                (Err(err), _) | (_, Err(err)) => ApiError::internal(&err).stored(),
            }
        })
        .map_err(application_error)?;
    if let Outcome::Fresh { value, .. } = &outcome {
        tracing::info!(application = %value.id(), image = %value.image_id(), "application approved");
    }
    Ok(from_stored(outcome.into_response()))
}

/// `{"state":…}`, the answer to the three transitions.
fn state_body(application: &store::Application) -> StoredResponse {
    match application.state().to_wire() {
        Ok(state) => stored_json(StatusCode::OK, &ApplicationStateResponse { state }),
        Err(err) => ApiError::internal(&err).stored(),
    }
}

/// `POST /api/v1/applications/{id}/withdraw`: no new installations;
/// existing ones keep running.
fn withdraw(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let id = application_in_path(ctx, "/withdraw")?;
    let mut core = app.core();
    let (mutation, _) = match action_post(app, &core.store, ctx, now)? {
        Ok(parts) => parts,
        Err(stored) => return Ok(from_stored(stored)),
    };
    let outcome = core
        .store
        .withdraw_application(&mutation, &id, state_body)
        .map_err(application_error)?;
    Ok(from_stored(outcome.into_response()))
}

/// `POST /api/v1/applications/{id}/approve`: a `withdrawn` application is
/// approved again; no key changes.
fn reapprove(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let id = application_in_path(ctx, "/approve")?;
    let mut core = app.core();
    let (mutation, _) = match action_post(app, &core.store, ctx, now)? {
        Ok(parts) => parts,
        Err(stored) => return Ok(from_stored(stored)),
    };
    let outcome = core
        .store
        .reapprove_application(&mutation, &id, state_body)
        .map_err(application_error)?;
    Ok(from_stored(outcome.into_response()))
}

/// `POST /api/v1/applications/{id}/disable`: the emergency stop. One
/// transaction adds `application` to every key of its installations,
/// revokes every live lease and cancels every pending or running job; the
/// directory revision that drops the keys is published under the same
/// reservation, recorded as the application's floor, and the enforcement
/// worker is woken to disable the keys at the signer and stop the
/// containers.
fn disable(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let id = application_in_path(ctx, "/disable")?;
    let mut core = app.core();
    let (mutation, _) = match action_post(app, &core.store, ctx, now)? {
        Ok(parts) => parts,
        Err(stored) => return Ok(from_stored(stored)),
    };
    let reservation = app.pods.as_ref().map(|pods| pods.directory.reserve());
    let outcome = core
        .store
        .disable_application(&mutation, &id, |disabled| state_body(&disabled.application))
        .map_err(application_error)?;
    if let Outcome::Fresh { value, .. } = &outcome {
        let published = reservation.map(|reservation| {
            views::record_application_floor(app, &id, reservation.next_rev());
            reservation.publish()
        });
        let cause = WakeCause::Application(convert::application_id(&id)?);
        drop(core);
        tracing::info!(application = %id, rev = ?published, keys = value.keys.len(), revoked = value.revoked.len(), cancelled = value.cancelled.len(), "application disabled");
        app.signer.request_sync();
        app.work().wake(&cause);
    }
    Ok(from_stored(outcome.into_response()))
}

/// `POST /api/v1/applications/{id}/egress` (Step 4f, slice 3): the
/// administrator's approval of the application's external class, on or
/// off. Allowed in any application state. Narrowing takes effect at the
/// egress service's next poll (within seconds); widening reaches no
/// installation consented earlier, which keeps the set it consented to.
fn set_egress(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let id = application_in_path(ctx, "/egress")?;
    let mut core = app.core();
    let (mutation, request) =
        match admin_post::<ApplicationEgressRequest>(app, &core.store, ctx, now, |r| {
            (r.node, r.operation_id.clone())
        })? {
            Ok(parts) => parts,
            Err(stored) => return Ok(from_stored(stored)),
        };
    let outcome = core
        .store
        .set_application_egress(
            &mutation,
            &id,
            EgressApproval {
                external: request.external,
                lan: request.lan,
                actuation: request.actuation,
            },
            |egress_approval| {
                stored_json(
                    StatusCode::OK,
                    &ApplicationEgressResponse { egress_approval },
                )
            },
        )
        .map_err(application_error)?;
    if let Outcome::Fresh { value, .. } = &outcome {
        tracing::info!(application = %id, external = value.external, lan = value.lan, actuation = value.actuation, "egress approval set");
    }
    Ok(from_stored(outcome.into_response()))
}

/// `GET /api/v1/applications`.
fn list_applications(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let core = app.core();
    ctx.authenticate_admin(&core.store, now)?;
    let applications = core
        .store
        .applications()?
        .iter()
        .map(|listing| {
            let mut view = convert::application_view(listing)?;
            view.egress_approval = core
                .store
                .application_egress_approval(listing.application.id())
                .map_err(|err| convert::Unmapped::new("egress approval", err.to_string()))?;
            Ok::<_, convert::Unmapped>(view)
        })
        .collect::<Result<Vec<_>, _>>()?;
    drop(core);
    Ok(json(StatusCode::OK, &ApplicationList { applications }))
}

/// `GET /api/v1/installations` (administrator): every installation, with
/// owner, application, state, key reasons, job counts and grant state. No
/// result body is stored, so none is shown.
fn list_installations(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let core = app.core();
    ctx.authenticate_admin(&core.store, now)?;
    let installations = core
        .store
        .installation_summaries()?
        .iter()
        .map(|summary| view_of(app, &core.store, summary))
        .collect::<Result<Vec<_>, _>>()?;
    drop(core);
    Ok(json(StatusCode::OK, &InstallationList { installations }))
}

type Ctx = Extension<Arc<RequestCtx>>;

async fn approve_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, approve).await
}

async fn list_applications_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, list_applications).await
}

async fn set_egress_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, set_egress).await
}

async fn withdraw_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, withdraw).await
}

async fn reapprove_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, reapprove).await
}

async fn disable_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, disable).await
}

async fn list_installations_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, list_installations).await
}

/// The administrator's application and installation routes, without
/// state, fallback or layers: `api::router` merges them before adding
/// those.
pub(super) fn router() -> Router<App> {
    Router::new()
        .route(
            "/api/v1/applications",
            post(approve_route).get(list_applications_route),
        )
        .route("/api/v1/applications/{id}/egress", post(set_egress_route))
        .route("/api/v1/applications/{id}/withdraw", post(withdraw_route))
        .route("/api/v1/applications/{id}/approve", post(reapprove_route))
        .route("/api/v1/applications/{id}/disable", post(disable_route))
        .route("/api/v1/installations", get(list_installations_route))
}
