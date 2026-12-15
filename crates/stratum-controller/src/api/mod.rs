//! The loopback HTTP API: router, request policy and handlers.

use std::sync::Arc;

use axum::extract::{ConnectInfo, Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Router};
use serde::de::DeserializeOwned;
use stratum_node_core::UnixTime;

use crate::listener::Connection;
use crate::server::App;

mod admin;
mod backups;
mod bootstrap;
mod catalogue;
mod context;
mod egress;
mod error;
mod federation;
mod gate;
mod installations;
mod lifecycle;
mod members;
mod memory;
mod policy;
mod proxy;
mod public;
pub(crate) mod sessions;
mod setup;
mod steward;
mod tenant;
mod wire;
mod workspace;

pub use members::{
    INVITATION_REFUSED_ACTION, INVITATION_REVOKE_REFUSED_ACTION, MAX_INVITATION_TTL_SECS,
    MIN_INVITATION_TTL_SECS,
};
pub use tenant::{ADMISSION_OPERATION_PREFIX, TENANT_MAX_BODY};

pub use policy::{BOOTSTRAP_TOKEN_HEADER, CONTENT_SECURITY_POLICY};

pub(crate) use installations::finish_unkeyed;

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
handler!(audit_records, admin::audit_records);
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

/// The proxy socket's router (`proxy.sock`, Step 3b-2): the routes of
/// `api/proxy.rs` and nothing else. Every other path or method is 404, and
/// every response carries the security headers. The connection's head
/// deadline is paused while a request is handled (the lease view is a long
/// poll of up to 30 s) and restarted once the response is ready.
pub(crate) fn proxy_router(app: App) -> Router {
    proxy::router()
        .fallback(not_found)
        .method_not_allowed_fallback(not_found)
        .layer(axum::middleware::from_fn(internal_socket))
        .with_state(app)
}

/// The egress socket's router (`egress.sock`, Step 4f, slice 3): the one
/// route of `api/egress.rs` and nothing else, under the same internal
/// socket middleware as `proxy.sock`.
pub(crate) fn egress_router(app: App) -> Router {
    egress::router()
        .fallback(not_found)
        .method_not_allowed_fallback(not_found)
        .layer(axum::middleware::from_fn(internal_socket))
        .with_state(app)
}

/// The middleware of `proxy.sock`: pauses the head deadline while the
/// request is handled and adds the security headers to every response.
async fn internal_socket(request: Request, next: Next) -> Response {
    let connection = request
        .extensions()
        .get::<ConnectInfo<Connection>>()
        .map(|info| Arc::clone(&info.0 .0));
    if let Some(connection) = &connection {
        connection.disarm();
    }
    let mut response = next.run(request).await;
    policy::secure(&mut response);
    if let Some(connection) = &connection {
        connection.arm();
    }
    response
}

/// Builds the router with the request policy as the outermost layer, so
/// every response, refusals and unknown routes included, carries the
/// security headers. The administrator's catalogue and installation routes
/// (`api/catalogue.rs`, Step 3b-2) and workspace slot routes
/// (`api/workspace.rs`, Step 3b-3) are merged before the fallback and the
/// policy layer, so they sit inside the policy.
pub(crate) fn router(app: App) -> Router {
    Router::new()
        .route("/healthz", get(public::healthz))
        .route("/readyz", get(readyz))
        .route("/setup", get(setup_page))
        .route("/setup/setup.js", get(setup::script))
        .route("/setup/setup.css", get(setup::stylesheet))
        .route("/favicon.ico", get(setup::favicon))
        .route("/api/v1/config/schema", get(public::schema))
        .route("/api/v1/config/preview", post(preview))
        .route("/api/v1/bootstrap/challenge", post(challenge))
        .route("/api/v1/bootstrap/claim", post(claim))
        .route("/api/v1/config", get(config))
        .route("/api/v1/config/apply", post(apply))
        .route("/api/v1/audit/checkpoint", get(checkpoint))
        .route("/api/v1/audit/records", get(audit_records))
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
        .merge(catalogue::router())
        .merge(workspace::router())
        .merge(federation::router())
        .merge(backups::router())
        .fallback(not_found)
        .method_not_allowed_fallback(not_found)
        .layer(axum::middleware::from_fn_with_state(
            app.clone(),
            policy::enforce,
        ))
        .with_state(app)
}
