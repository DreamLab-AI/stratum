//! The loopback HTTP API: router, request policy and handlers.

use std::sync::Arc;

use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Router};
use serde::de::DeserializeOwned;
use stratum_node_core::UnixTime;

use crate::server::App;

mod admin;
mod bootstrap;
mod context;
mod error;
mod gate;
mod lifecycle;
mod members;
mod policy;
mod public;
mod setup;
mod tenant;
mod wire;

pub use members::{
    INVITATION_REFUSED_ACTION, INVITATION_REVOKE_REFUSED_ACTION, MAX_INVITATION_TTL_SECS,
    MIN_INVITATION_TTL_SECS,
};
pub use tenant::{ADMISSION_OPERATION_PREFIX, TENANT_MAX_BODY};

pub use policy::{BOOTSTRAP_TOKEN_HEADER, CONTENT_SECURITY_POLICY};

use context::RequestCtx;
use error::ApiError;

/// Runs `f` on a blocking thread with the request time read once, and turns
/// its result into a response.
async fn blocking<F>(app: App, f: F) -> Response
where
    F: FnOnce(&App, UnixTime) -> Result<Response, ApiError> + Send + 'static,
{
    let task = tokio::task::spawn_blocking(move || {
        let now = app.clock.now();
        f(&app, now)
    });
    match task.await {
        Ok(Ok(response)) => response,
        Ok(Err(err)) => err.into_response(),
        Err(err) => ApiError::internal(&err).into_response(),
    }
}

/// Parses a JSON request body. Errors never quote the body.
fn parse_body<T: DeserializeOwned>(ctx: &RequestCtx) -> Result<T, ApiError> {
    let body = ctx.body.as_deref().unwrap_or_default();
    serde_json::from_slice(body).map_err(|err| {
        ApiError::bad_request(format!(
            "request body does not match this route's schema (line {}, column {})",
            err.line(),
            err.column()
        ))
    })
}

async fn not_found() -> Response {
    ApiError::not_found().into_response()
}

type Ctx = Extension<Arc<RequestCtx>>;

macro_rules! handler {
    ($name:ident, $module:ident :: $func:ident) => {
        async fn $name(State(app): State<App>, Extension(ctx): Ctx) -> Response {
            blocking(app, move |app, now| $module::$func(app, &ctx, now)).await
        }
    };
}

handler!(readyz, public::readyz);
handler!(setup_page, setup::page);
handler!(preview, public::preview);
handler!(challenge, bootstrap::challenge);
handler!(claim, bootstrap::claim);
handler!(config, admin::config);
handler!(apply, admin::apply);
handler!(checkpoint, admin::checkpoint);
handler!(backup, admin::backup);
handler!(issue_invitation, members::issue);
handler!(list_invitations, members::list_invitations);
handler!(revoke_invitation, members::revoke);
handler!(list_members, members::list_members);
handler!(repair_member, members::repair);
handler!(cancel_member, members::cancel);
handler!(show_member, lifecycle::show);
handler!(suspend_member, lifecycle::suspend);
handler!(resume_member, lifecycle::resume);
handler!(archive_member, lifecycle::archive);
handler!(remove_member, lifecycle::remove);

/// The tenant socket's router (`tenant.sock`).
pub(crate) fn tenant_router(app: App) -> Router {
    tenant::router(app)
}

/// The gate socket's router (`gate.sock`).
pub(crate) fn gate_router(app: App) -> Router {
    gate::router(app)
}

/// Builds the router with the request policy as the outermost layer, so
/// every response, refusals and unknown routes included, carries the
/// security headers.
pub(crate) fn router(app: App) -> Router {
    Router::new()
        .route("/healthz", get(public::healthz))
        .route("/readyz", get(readyz))
        .route("/setup", get(setup_page))
        .route("/setup/setup.js", get(setup::script))
        .route("/setup/setup.css", get(setup::stylesheet))
        .route("/api/v1/config/schema", get(public::schema))
        .route("/api/v1/config/preview", post(preview))
        .route("/api/v1/bootstrap/challenge", post(challenge))
        .route("/api/v1/bootstrap/claim", post(claim))
        .route("/api/v1/config", get(config))
        .route("/api/v1/config/apply", post(apply))
        .route("/api/v1/audit/checkpoint", get(checkpoint))
        .route("/api/v1/backup", post(backup))
        .route(
            "/api/v1/invitations",
            post(issue_invitation).get(list_invitations),
        )
        .route(
            "/api/v1/invitations/{invitation}/revoke",
            post(revoke_invitation),
        )
        .route("/api/v1/members", get(list_members))
        .route("/api/v1/members/{pk}/repair", post(repair_member))
        .route("/api/v1/members/{pk}/cancel", post(cancel_member))
        .route("/api/v1/members/{pk}", get(show_member))
        .route("/api/v1/members/{pk}/suspend", post(suspend_member))
        .route("/api/v1/members/{pk}/resume", post(resume_member))
        .route("/api/v1/members/{pk}/archive", post(archive_member))
        .route("/api/v1/members/{pk}/remove", post(remove_member))
        .fallback(not_found)
        .method_not_allowed_fallback(not_found)
        .layer(axum::middleware::from_fn_with_state(
            app.clone(),
            policy::enforce,
        ))
        .with_state(app)
}
