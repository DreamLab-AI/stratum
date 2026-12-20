//! `runner.sock`: the HTTP/1.1 server in front of [`Runner`].
//!
//! The routes and bodies are `stratum_work_wire::runner`'s. Every error is
//! `{"error":{"code","message","field"?}}` with fixed text; a wipe that
//! stopped also lists the entry it stopped at in `error.blocked`. A request
//! body is never logged and never echoed.
//!
//! The socket is bound by [`bind_socket`]: a stale socket at the path is
//! replaced, any other file refuses, and the mode is set to 0660 after
//! `bind()`, because the kernel applies the process umask when it creates
//! a socket and a default ACL alone never makes it connectable (host
//! spike, X2).

use std::fs;
use std::future::Future;
use std::io;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::extract::{Path as UrlPath, RawQuery, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use hyper_util::rt::TokioIo;
use serde::de::DeserializeOwned;
use serde::Serialize;
use stratum_node_core::{DidNostr, ImageId};
use stratum_work_wire::lease::LeaseId;
use stratum_work_wire::runner::{
    attach_headers, is_slot_name, ReserveRequest, WipeRequest, WorkspaceEnsureRequest,
    RUNNER_PTY_UPGRADE,
};
use tokio::net::UnixListener;
use zeroize::Zeroizing;

use crate::backend::RuntimeBackend;
use crate::cgroup::CgroupReader;
use crate::refusal::Refusal;
use crate::service::Runner;
use crate::slots::ops::SlotRefusal;
use crate::validate::{parse_create, MAX_CREATE_BYTES};
use crate::workspaces::WorkspaceAttachArgs;

/// The largest body of a slot route the runner reads. A reserve or wipe
/// body is under 200 bytes.
pub const MAX_SLOT_BODY_BYTES: usize = 4096;

/// The socket's mode after `bind()`: the tenant daemon user and the
/// node-mapped 65532 (through the bridge's default ACL) may connect.
pub const SOCKET_MODE: u32 = 0o660;

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        (status, Json(self.to_wire())).into_response()
    }
}

impl IntoResponse for SlotRefusal {
    fn into_response(self) -> Response {
        let status =
            StatusCode::from_u16(self.refusal.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let body = self.refusal.to_wire().with_blocked(self.blocked);
        (status, Json(body)).into_response()
    }
}

/// Reads the body of a slot route. A body that is too large or is not
/// exactly the route's request is 400 `bad_request`, `field` `body`, with
/// fixed text.
async fn slot_body<T: DeserializeOwned>(body: Body) -> Result<T, Refusal> {
    let bytes = to_bytes(body, MAX_SLOT_BODY_BYTES)
        .await
        .map_err(|_| Refusal::bad_request("body", "the body is too large or unreadable"))?;
    serde_json::from_slice(&bytes)
        .map_err(|_| Refusal::bad_request("body", "the body is not this route's request"))
}

async fn reserve<B: RuntimeBackend, C: CgroupReader>(
    State(runner): State<Arc<Runner<B, C>>>,
    UrlPath(slot): UrlPath<String>,
    body: Body,
) -> Response {
    let request: ReserveRequest = match slot_body(body).await {
        Ok(request) => request,
        Err(refusal) => return refusal.into_response(),
    };
    let result = runner.reserve(&slot, &request).await;
    if let Err(refusal) = &result {
        tracing::info!(
            code = refusal.code,
            field = refusal.field,
            "reserve refused"
        );
    }
    answer(result)
}

async fn wipe<B: RuntimeBackend, C: CgroupReader>(
    State(runner): State<Arc<Runner<B, C>>>,
    UrlPath(slot): UrlPath<String>,
    body: Body,
) -> Response {
    let request: WipeRequest = match slot_body(body).await {
        Ok(request) => request,
        Err(refusal) => return refusal.into_response(),
    };
    match runner.wipe(&slot, &request).await {
        Ok(wiped) => (StatusCode::OK, Json(wiped)).into_response(),
        Err(refused) => {
            // The blocked entries are a tenant's file names: not logged.
            tracing::info!(
                code = refused.refusal.code,
                field = refused.refusal.field,
                "wipe refused"
            );
            refused.into_response()
        }
    }
}

fn answer<T: Serialize>(result: Result<T, Refusal>) -> Response {
    match result {
        Ok(body) => (StatusCode::OK, Json(body)).into_response(),
        Err(refusal) => refusal.into_response(),
    }
}

fn lease_param(text: &str) -> Result<LeaseId, Refusal> {
    text.parse::<LeaseId>()
        .map_err(|_| Refusal::bad_request("lease", "the lease is not 32 lower-case hex digits"))
}

async fn info<B: RuntimeBackend, C: CgroupReader>(
    State(runner): State<Arc<Runner<B, C>>>,
) -> Response {
    answer(runner.info().await)
}

async fn image<B: RuntimeBackend, C: CgroupReader>(
    State(runner): State<Arc<Runner<B, C>>>,
    UrlPath(id): UrlPath<String>,
) -> Response {
    let Ok(id) = id.parse::<ImageId>() else {
        return Refusal::bad_request("image_id", "the image ID is malformed").into_response();
    };
    answer(runner.image(&id).await)
}

async fn create<B: RuntimeBackend, C: CgroupReader>(
    State(runner): State<Arc<Runner<B, C>>>,
    body: Body,
) -> Response {
    let Ok(bytes) = to_bytes(body, MAX_CREATE_BYTES).await else {
        return Refusal::bad_request("body", "the body is too large or unreadable").into_response();
    };
    let bytes = Zeroizing::new(bytes.to_vec());
    let request = match parse_create(&bytes) {
        Ok(request) => request,
        Err(refusal) => {
            tracing::info!(field = refusal.field, "create refused: bad request");
            return refusal.into_response();
        }
    };
    drop(bytes);
    let lease = request.lease;
    let result = runner.create(request).await;
    if let Err(refusal) = &result {
        tracing::info!(%lease, code = refusal.code, field = refusal.field, "create refused");
    }
    answer(result)
}

async fn stop<B: RuntimeBackend, C: CgroupReader>(
    State(runner): State<Arc<Runner<B, C>>>,
    UrlPath(lease): UrlPath<String>,
) -> Response {
    match lease_param(&lease) {
        Ok(lease) => answer(runner.stop(&lease).await),
        Err(refusal) => refusal.into_response(),
    }
}

async fn release<B: RuntimeBackend, C: CgroupReader>(
    State(runner): State<Arc<Runner<B, C>>>,
    UrlPath(lease): UrlPath<String>,
) -> Response {
    match lease_param(&lease) {
        Ok(lease) => answer(runner.release(&lease).await),
        Err(refusal) => refusal.into_response(),
    }
}

async fn stop_owner<B: RuntimeBackend, C: CgroupReader>(
    State(runner): State<Arc<Runner<B, C>>>,
    UrlPath(owner): UrlPath<String>,
) -> Response {
    let Ok(owner) = DidNostr::from_hex(&owner) else {
        return Refusal::bad_request("owner", "the owner is not 64 lower-case hex digits")
            .into_response();
    };
    answer(runner.stop_owner(&owner).await)
}

async fn list<B: RuntimeBackend, C: CgroupReader>(
    State(runner): State<Arc<Runner<B, C>>>,
    RawQuery(query): RawQuery,
) -> Response {
    let owner = match query.as_deref() {
        None | Some("") => None,
        Some(query) => {
            let parsed = query
                .strip_prefix("owner=")
                .and_then(|hex| DidNostr::from_hex(hex).ok());
            match parsed {
                Some(owner) => Some(owner),
                None => {
                    return Refusal::bad_request(
                        "owner",
                        "the only query is owner=<64 lower-case hex digits>",
                    )
                    .into_response()
                }
            }
        }
    };
    answer(runner.list(owner.as_ref()).await)
}

async fn remove<B: RuntimeBackend, C: CgroupReader>(
    State(runner): State<Arc<Runner<B, C>>>,
    UrlPath(lease): UrlPath<String>,
) -> Response {
    match lease_param(&lease) {
        Ok(lease) => answer(runner.remove(&lease).await),
        Err(refusal) => refusal.into_response(),
    }
}

async fn prepare_egress<B: RuntimeBackend, C: CgroupReader>(
    State(runner): State<Arc<Runner<B, C>>>,
    UrlPath(lease): UrlPath<String>,
) -> Response {
    match lease_param(&lease) {
        Ok(lease) => answer(runner.prepare_egress(&lease)),
        Err(refusal) => refusal.into_response(),
    }
}

async fn no_route() -> Response {
    Refusal::not_found("no such route").into_response()
}

async fn wrong_method() -> Response {
    Refusal {
        status: 405,
        code: stratum_work_wire::runner::codes::BAD_REQUEST,
        message: "the route does not take this method",
        field: None,
    }
    .into_response()
}

async fn ensure_workspace<B: RuntimeBackend, C: CgroupReader>(
    State(runner): State<Arc<Runner<B, C>>>,
    body: Body,
) -> Response {
    let request: WorkspaceEnsureRequest = match slot_body(body).await {
        Ok(request) => request,
        Err(refusal) => return refusal.into_response(),
    };
    if !is_slot_name(&request.slot) {
        return Refusal::bad_request("slot", "the slot name is malformed").into_response();
    }
    let result = runner.ensure_workspace(&request).await;
    if let Err(refusal) = &result {
        tracing::info!(
            code = refusal.code,
            field = refusal.field,
            "workspace ensure refused"
        );
    }
    answer(result)
}

fn header_str<'a>(headers: &'a HeaderMap, name: &'static str) -> Result<&'a str, Refusal> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Refusal::bad_request(name, "required header is missing or malformed"))
}

async fn attach_workspace<B: RuntimeBackend, C: CgroupReader>(
    State(runner): State<Arc<Runner<B, C>>>,
    mut request: Request,
) -> Response {
    let upgrade_ok = request
        .headers()
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case(RUNNER_PTY_UPGRADE));
    if !upgrade_ok {
        return Refusal::bad_request("upgrade", "Upgrade: stratum-pty is required").into_response();
    }
    let args = match parse_attach_headers(request.headers()) {
        Ok(args) => args,
        Err(refusal) => return refusal.into_response(),
    };
    let (pty, mut windows) = match runner.open_workspace_pty(&args).await {
        Ok(pty) => pty,
        Err(refusal) => {
            tracing::info!(
                code = refusal.code,
                field = refusal.field,
                "workspace attach refused"
            );
            return refusal.into_response();
        }
    };
    let on_upgrade = hyper::upgrade::on(&mut request);
    let runner_for_task = Arc::clone(&runner);
    tokio::spawn(async move {
        if let Ok(upgraded) = on_upgrade.await {
            let io = TokioIo::new(upgraded);
            runner_for_task.relay_pty(io, pty, windows).await;
        } else {
            windows.release(&runner_for_task.backend, 0).await;
        }
    });
    match Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::CONNECTION, "upgrade")
        .header(header::UPGRADE, RUNNER_PTY_UPGRADE)
        .header(attach_headers::WINDOWS, "1")
        .body(Body::empty())
    {
        Ok(resp) => resp,
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

fn parse_attach_headers(headers: &HeaderMap) -> Result<WorkspaceAttachArgs, Refusal> {
    let owner_hex = header_str(headers, attach_headers::OWNER)?;
    let owner = DidNostr::from_hex(owner_hex)
        .map_err(|_| Refusal::bad_request("owner", "owner is not 64 lower-case hex digits"))?;
    let generation = header_str(headers, attach_headers::GENERATION)?
        .parse::<u64>()
        .map_err(|_| Refusal::bad_request("generation", "generation is not an integer"))?;
    let slot = header_str(headers, attach_headers::SLOT)?;
    if !is_slot_name(slot) {
        return Err(Refusal::bad_request("slot", "slot name is malformed"));
    }
    let session = header_str(headers, attach_headers::SESSION)?.to_owned();
    let cols = header_str(headers, attach_headers::COLS)?
        .parse::<u16>()
        .map_err(|_| Refusal::bad_request("cols", "cols is not a u16"))?;
    let rows = header_str(headers, attach_headers::ROWS)?
        .parse::<u16>()
        .map_err(|_| Refusal::bad_request("rows", "rows is not a u16"))?;
    Ok(WorkspaceAttachArgs {
        owner,
        generation,
        slot: slot.to_owned(),
        session,
        cols,
        rows,
    })
}

/// The `runner.sock` routes.
pub fn router<B: RuntimeBackend, C: CgroupReader>(runner: Arc<Runner<B, C>>) -> Router {
    Router::new()
        .route("/v1/info", get(info::<B, C>))
        .route("/v1/images/{image_id}", get(image::<B, C>))
        .route("/v1/containers", post(create::<B, C>).get(list::<B, C>))
        .route("/v1/containers/{lease}/stop", post(stop::<B, C>))
        .route("/v1/containers/{lease}/release", post(release::<B, C>))
        .route("/v1/egress/{lease}", post(prepare_egress::<B, C>))
        .route(
            "/v1/containers/{lease}",
            axum::routing::delete(remove::<B, C>),
        )
        .route("/v1/owners/{pk}/stop", post(stop_owner::<B, C>))
        .route("/v1/slots/{slot}/reserve", post(reserve::<B, C>))
        .route("/v1/slots/{slot}/wipe", post(wipe::<B, C>))
        .route("/v1/workspaces/ensure", post(ensure_workspace::<B, C>))
        .route("/v1/workspaces/attach", get(attach_workspace::<B, C>))
        .fallback(no_route)
        .method_not_allowed_fallback(wrong_method)
        .with_state(runner)
}

/// Binds the runner socket at `path`: a stale socket there is unlinked,
/// any other file refuses, and the mode is set to [`SOCKET_MODE`] after
/// `bind()`. Call it inside a tokio runtime.
///
/// # Errors
///
/// [`io::ErrorKind::AlreadyExists`] when a file that is not a socket is at
/// `path`; any error from `bind`, `chmod` or registering the listener.
pub fn bind_socket(path: &Path) -> io::Result<UnixListener> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => fs::remove_file(path)?,
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "a file that is not a socket is at the runner socket path",
            ))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let listener = std::os::unix::net::UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(SOCKET_MODE))?;
    listener.set_nonblocking(true)?;
    UnixListener::from_std(listener)
}

/// The device and inode of a bound socket file, taken right after
/// [`bind_socket`], so that [`unlink_if_ours`] removes only the file this
/// process made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SocketIdentity {
    dev: u64,
    ino: u64,
}

impl SocketIdentity {
    /// The identity of the socket at `path`.
    ///
    /// # Errors
    ///
    /// Any error from `symlink_metadata`, or [`io::ErrorKind::InvalidInput`]
    /// when the file at `path` is not a socket.
    pub fn of(path: &Path) -> io::Result<Self> {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(path)?;
        if !meta.file_type().is_socket() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a socket"));
        }
        Ok(Self {
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }
}

/// Removes the socket at `path` after a clean stop, but only when it is
/// still the file `ours` names: a runner that starts later binds a new
/// socket at the same path, and this one must not delete it. Returns whether
/// a file was removed. A runner that is killed leaves its socket behind; the
/// next [`bind_socket`] replaces it.
///
/// # Errors
///
/// Any error other than the file being gone, from reading or removing it.
pub fn unlink_if_ours(path: &Path, ours: SocketIdentity) -> io::Result<bool> {
    match SocketIdentity::of(path) {
        Ok(now) if now == ours => {
            fs::remove_file(path)?;
            Ok(true)
        }
        Ok(_) => Ok(false),
        Err(err)
            if err.kind() == io::ErrorKind::NotFound
                || err.kind() == io::ErrorKind::InvalidInput =>
        {
            Ok(false)
        }
        Err(err) => Err(err),
    }
}

/// Serves `runner` on `listener` until `shutdown` completes.
///
/// `shutdown` is first polled here, after the socket is bound. A caller that
/// stops on signals must therefore install its handlers before it binds and
/// pass a future that only waits on them, as `cli::run` does.
///
/// # Errors
///
/// An accept or serve error from the listener.
pub async fn serve<B: RuntimeBackend, C: CgroupReader>(
    listener: UnixListener,
    runner: Arc<Runner<B, C>>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    axum::serve(listener, router(runner))
        .with_graceful_shutdown(shutdown)
        .await
}
