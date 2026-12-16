//! The proxy's routes on `proxy.sock` (Step 3b-2):
//! `GET /internal/v1/leases` (the lease view long poll, query
//! `stratum_work_wire::proxy::LeaseViewQuery`) and
//! `POST /internal/v1/results` (a job's result, at most
//! `stratum_work_wire::proxy::MAX_RESULT_BYTES`).
//!
//! `api::proxy_router` serves [`router`] **alone** on `proxy.sock`, adding
//! the 404 fallback, the security headers and the head-deadline pause the
//! long poll needs. Never put these routes on the loopback or tenant
//! router.
//!
//! # The lease view
//!
//! A poll names the proxy's boot identifier, the epoch and revision it has
//! applied, how long it may wait (at most 30 s) and its cumulative
//! `pod_auth_refused` count. The newest boot identifier wins; a replaced
//! one is refused with 409, which the proxy treats as a failed poll. A poll
//! holding the current revision of this epoch is parked until the revision
//! changes, the wait runs out, the server shuts down, or another proxy
//! takes over (then it is refused). The answer reads the revision before it
//! reads the store (see [`crate::proxyview`]): the current leases and those
//! ended within the last 300 s, each with `max_body_bytes` already the
//! smaller of the manifest's and `limits.max_pod_body_bytes`. The answer is
//! recorded as sent just before its bytes go out.
//!
//! # Results
//!
//! The body is a `ResultReport`; the proxy sends the canonical
//! serialisation. Idempotency is by lease and the SHA-256 of the canonical
//! body (`canonical_body_sha256`), held by the store: an identical
//! resubmission answers the stored acknowledgement byte for byte and
//! changes nothing; a different body for a lease with a result, or any
//! result for a lease that is not current, is 409.

use std::time::Duration;

use axum::extract::{RawQuery, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use stratum_node_core::UnixTime;
use stratum_work_wire::proxy::{
    LeaseView, LeaseViewQuery, ResultReport, SecretReleaseRequest, ViewLease, ENDED_RETENTION_SECS,
    LEASES_PATH, LEASE_SECS, MAX_RESULT_BYTES, RESULTS_PATH, SECRET_RELEASE_PATH,
};

use super::error::{json_bytes, ApiError};
use crate::proxyview::{ProxyReport, Replaced};
use crate::server::App;
use crate::work::results::{self, RecordError, Recorded};

/// The proxy's routes, without state, fallback or layers:
/// `api::proxy_router` adds those.
pub(super) fn router() -> Router<App> {
    Router::new()
        .route(LEASES_PATH, get(leases).head(method_not_allowed))
        .route(stratum_work_wire::proxy::EXCHANGE_PATH, post(exchange))
        .route(RESULTS_PATH, post(result))
        .route(SECRET_RELEASE_PATH, post(secret_release))
}

/// `HEAD` on the lease view: 405, so axum does not answer it with the
/// `GET` handler (which records a proxy report).
async fn method_not_allowed() -> Response {
    ApiError::method_not_allowed().into_response()
}

/// `GET /internal/v1/leases`: the long poll.
async fn leases(State(app): State<App>, RawQuery(raw): RawQuery) -> Response {
    let Ok(query) = LeaseViewQuery::parse(raw.as_deref().unwrap_or_default()) else {
        return ApiError::bad_request("the lease view query is malformed").into_response();
    };
    let view = app.proxy_view();
    let epoch = view.epoch();
    let applied = query
        .applied
        .filter(|applied| applied.epoch == epoch)
        .map(|applied| applied.rev);
    let report = ProxyReport {
        boot: query.proxy,
        applied,
        pod_auth_refused: query.pod_auth_refused,
    };
    let mut visit = match view.visit(report, app.clock.monotonic()) {
        Ok(visit) => visit,
        Err(err) => return refused(&err),
    };
    let mut revs = view.subscribe();
    let current = *revs.borrow_and_update();
    if let Some(after) = applied {
        if current <= after && query.wait > 0 {
            let mut shutdown = app.shutdown.subscribe();
            let parked = view.park();
            let _ = tokio::time::timeout(Duration::from_secs(query.wait), async {
                tokio::select! {
                    _ = revs.wait_for(|rev| *rev > after) => {}
                    _ = shutdown.wait_for(|stopping| *stopping) => {}
                    () = visit.replaced() => {}
                }
            })
            .await;
            drop(parked);
        }
    }
    // The revision first, then the store.
    let rev = view.current_rev();
    let builder = app.clone();
    let built = tokio::task::spawn_blocking(move || build(&builder)).await;
    let (canonical_origin, leases) = match built {
        Ok(Ok(Some(parts))) => parts,
        Ok(Ok(None)) => {
            return ApiError::pod_unavailable("the node has no canonical origin yet")
                .into_response()
        }
        Ok(Err(err)) => return err.into_response(),
        Err(err) => return ApiError::internal(&err).into_response(),
    };
    let body = LeaseView {
        epoch,
        rev,
        lease_secs: LEASE_SECS,
        canonical_origin,
        leases,
    };
    let bytes = match serde_json::to_vec(&body) {
        Ok(bytes) => bytes,
        Err(err) => return ApiError::internal(&err).into_response(),
    };
    match visit.answered(app.clock.monotonic()) {
        Ok(()) => json_bytes(StatusCode::OK, bytes),
        Err(err) => refused(&err),
    }
}

/// Reads the canonical origin and the lease view under `Core`. `None` while
/// no canonical origin is set (the proxy cannot sign without one).
fn build(app: &App) -> Result<Option<(String, Vec<ViewLease>)>, ApiError> {
    let now = app.clock.now();
    let core = app.core();
    let config = core.runtime.running.config();
    let Some(origin) = config.canonical_origin().map(str::to_owned) else {
        return Ok(None);
    };
    let max_body = u64::from(config.max_pod_body_bytes());
    let since = UnixTime::from_secs(now.as_secs().saturating_sub(ENDED_RETENTION_SECS));
    let entries = core
        .store
        .lease_view(since)
        .map_err(|err| ApiError::internal(&err))?;
    drop(core);
    let mut leases = Vec::with_capacity(entries.len());
    for entry in &entries {
        match crate::convert::view_lease(entry, max_body) {
            Ok(lease) => leases.push(lease),
            // A lease whose stored row does not convert is left out: the
            // proxy then refuses its job, which fails closed.
            Err(unmapped) => tracing::error!(
                lease = entry.lease.id(),
                what = unmapped.what,
                "a lease was left out of the proxy's view"
            ),
        }
    }
    leases.sort_by(|a, b| a.lease.as_bytes().cmp(b.lease.as_bytes()));
    Ok(Some((origin, leases)))
}

/// The 409 for a replaced proxy.
fn refused(err: &Replaced) -> Response {
    tracing::warn!("lease view poll from a replaced proxy refused");
    ApiError::conflict(err.to_string()).into_response()
}

/// `POST /internal/v1/results`.
async fn result(State(app): State<App>, request: Request) -> Response {
    let Ok(body) = axum::body::to_bytes(request.into_body(), MAX_RESULT_BYTES).await else {
        return ApiError::payload_too_large().into_response();
    };
    let report: ResultReport = match serde_json::from_slice(&body) {
        Ok(report) => report,
        Err(_) => return ApiError::bad_request("the body is not a result report").into_response(),
    };
    match results::record(&app, report).await {
        Ok(Recorded::Ack(ack)) => json_bytes(StatusCode::OK, ack),
        Ok(Recorded::Conflict) => {
            ApiError::conflict("the lease is not current, or holds a different result")
                .into_response()
        }
        Err(RecordError::Invalid) => {
            ApiError::bad_request("the result's fields do not fit its outcome").into_response()
        }
        Err(err) => ApiError::internal(&err).into_response(),
    }
}

/// The largest body of `POST /internal/v1/secrets/release`: a lease and a
/// name.
const MAX_SECRET_RELEASE_BYTES: usize = 1024;

/// `POST /internal/v1/secrets/release`: the proxy asks whether a secret
/// may be released to a lease (Step 4f, slice 2).
///
/// The controller re-checks, in one store transaction, that the lease is
/// `started` and still allowed (its job running, its installation and
/// owner `active` in the lease's generation, its key enabled, its
/// application not disabled, its deadline not past) and that the
/// application's manifest declares the name, and writes `secret.released`
/// **before** it answers 200: the proxy asks the signer only after that,
/// so the log can say a secret was released that the signer then refused,
/// and never the other way. 409 `conflict` for a lease that may not be
/// given a secret, 404 for a name the manifest does not declare, and 409
/// `secret_released` when a release is already recorded for that lease and
/// name (once per lease and name is kept in the store, so it holds across a
/// signer restart and a window that opens again, and a job that keeps
/// asking writes no more records). The answer carries no value: the value
/// never passes through the controller.
async fn secret_release(State(app): State<App>, request: Request) -> Response {
    let Ok(body) = axum::body::to_bytes(request.into_body(), MAX_SECRET_RELEASE_BYTES).await else {
        return ApiError::payload_too_large().into_response();
    };
    let Ok(asked) = serde_json::from_slice::<SecretReleaseRequest>(&body) else {
        return ApiError::bad_request("the body is not a secret release request").into_response();
    };
    let worker = app.clone();
    let done = tokio::task::spawn_blocking(move || {
        let now = worker.clock.now();
        let mut core = worker.core();
        core.store
            .record_secret_release(&asked.lease.to_string(), &asked.name, now, |manifest| {
                crate::convert::manifest(manifest).is_ok_and(|manifest| {
                    manifest
                        .secrets
                        .iter()
                        .any(|declared| declared.name == asked.name)
                })
            })
    })
    .await;
    match done {
        Ok(Ok(())) => json_bytes(StatusCode::OK, b"{}".to_vec()),
        Ok(Err(stratum_store::SecretReleaseError::LeaseNotCurrent)) => {
            ApiError::conflict("the lease may not be given a secret").into_response()
        }
        Ok(Err(stratum_store::SecretReleaseError::NotDeclared)) => {
            ApiError::not_found().into_response()
        }
        Ok(Err(stratum_store::SecretReleaseError::AlreadyReleased)) => {
            ApiError::secret_released().into_response()
        }
        Ok(Err(err)) => ApiError::internal(&err).into_response(),
        Err(err) => ApiError::internal(&err).into_response(),
    }
}

async fn exchange(State(app): State<App>, request: Request) -> Response {
    use stratum_work_wire::proxy::{WorkerExchange, MAX_EXCHANGE_BYTES};
    let Ok(bytes) = axum::body::to_bytes(request.into_body(), MAX_EXCHANGE_BYTES + 256).await
    else {
        return ApiError::payload_too_large().into_response();
    };
    let Ok(req) = serde_json::from_slice::<WorkerExchange>(&bytes) else {
        return ApiError::bad_request("bad exchange").into_response();
    };
    super::installations::run(app, move |app, now| {
        let lease_id = req.lease.to_string();
        let core = app.core();
        let lease = core
            .store
            .lease(&lease_id)?
            .ok_or_else(ApiError::not_found)?;
        if lease.deadline() <= now || !core.store.lease_serving(&lease_id)? {
            return Err(ApiError::conflict("inactive lease").into());
        }
        let installation = core
            .store
            .installation(lease.installation_id())?
            .ok_or_else(ApiError::not_found)?;
        let package = core
            .store
            .application(installation.application_id())?
            .ok_or_else(ApiError::not_found)?;
        let manifest = crate::convert::manifest(package.manifest_json())?;
        if manifest.profile != stratum_node_core::ManifestProfile::Sidecar
            || installation.schedule_paused()
        {
            return Err(ApiError::forbidden("not a serving sidecar").into());
        }
        let next = app.work().broker.exchange(lease_id, req.exchange);
        Ok(super::error::json(StatusCode::OK, &next))
    })
    .await
}
