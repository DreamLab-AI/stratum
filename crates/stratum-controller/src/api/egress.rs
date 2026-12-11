//! The egress service's route on `egress.sock` (Step 4f, slice 3):
//! `POST /internal/v1/egress`.
//!
//! `api::egress_router` serves [`router`] **alone** on `egress.sock`, a
//! socket in its own directory that the egress service mounts and the pod
//! proxy does not, so the service can reach no secret-release route and
//! the proxy can reach no egress one. Never put these routes on the
//! loopback, tenant or proxy router.
//!
//! One poll does both jobs. The body names the service's boot, the leases
//! whose socket it holds and its cumulative usage; the answer lists every
//! lease it must serve, with the destinations, the seconds left and the
//! byte cap of each, built by [`crate::egress::build_view`] from rows the
//! controller holds. The usage goes to the store first, so the answer's
//! caps count it. The service is **not trusted** with the content of what
//! it reports: the store takes only growth, only for a lease of an
//! installation that consented to egress, and bounds the rows per lease.

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use stratum_store::EgressUsageRow;
use stratum_work_wire::egress::{
    EgressPoll, EGRESS_POLL_PATH, MAX_HELD, MAX_POLL_BYTES, MAX_USAGE_ROWS,
};

use super::error::{json_bytes, ApiError};
use crate::server::App;

/// The egress service's routes, without state, fallback or layers.
pub(super) fn router() -> Router<App> {
    Router::new().route(EGRESS_POLL_PATH, post(poll))
}

/// A refusal reason as the store keeps it: 1 to 32 lower-case letters and
/// underscores.
fn is_reason(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 32
        && text.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

/// A usage report as a store row, or `None` for one that is malformed: a
/// host that is not a lower-case name (`-` is the service's bucket for
/// refusals past its bound), a port of 0, or a reason outside the grammar.
fn usage_row(report: stratum_work_wire::egress::UsageReport) -> Option<EgressUsageRow> {
    let bucket = report.host == "-" && report.port == 1 && !report.reason.is_empty();
    let named = report.host.len() <= 253
        && !report.host.is_empty()
        && report
            .host
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.');
    if !(bucket || named) || report.port == 0 {
        return None;
    }
    if !report.reason.is_empty() && !is_reason(&report.reason) {
        return None;
    }
    Some(EgressUsageRow {
        lease: report.lease.to_hex(),
        host: report.host,
        port: report.port,
        reason: report.reason,
        tunnels: report.tunnels,
        bytes_up: report.bytes_up,
        bytes_down: report.bytes_down,
    })
}

/// `POST /internal/v1/egress`.
async fn poll(State(app): State<App>, request: Request) -> Response {
    let Ok(body) = axum::body::to_bytes(request.into_body(), MAX_POLL_BYTES).await else {
        return ApiError::payload_too_large().into_response();
    };
    let Ok(poll) = serde_json::from_slice::<EgressPoll>(&body) else {
        return ApiError::bad_request("the body is not an egress poll").into_response();
    };
    if poll.usage.len() > MAX_USAGE_ROWS || poll.held.len() > MAX_HELD {
        return ApiError::bad_request("the poll carries too many rows").into_response();
    }
    let tracker = app.egress();
    if tracker.admit(poll.boot, app.clock.monotonic()).is_err() {
        tracing::warn!("an egress poll from a replaced service was refused");
        return ApiError::conflict("a newer egress service has taken over").into_response();
    }
    let EgressPoll { boot, held, usage } = poll;
    let rows: Vec<EgressUsageRow> = usage.into_iter().filter_map(usage_row).collect();
    let worker = app.clone();
    let built = tokio::task::spawn_blocking(move || {
        let now = worker.clock.now();
        let mut core = worker.core();
        // With no rows it still writes the records of leases that have
        // ended since the last poll.
        core.store.record_egress_usage(now, &rows)?;
        let config = core.runtime.running.config();
        crate::egress::build_view(&core.store, config, worker.egress(), now)
    })
    .await;
    let view = match built {
        Ok(Ok(view)) => view,
        Ok(Err(err)) => return ApiError::internal(&err).into_response(),
        Err(err) => return ApiError::internal(&err).into_response(),
    };
    if tracker.report(boot, held, app.clock.monotonic()).is_err() {
        return ApiError::conflict("a newer egress service has taken over").into_response();
    }
    match serde_json::to_vec(&view) {
        Ok(bytes) => json_bytes(StatusCode::OK, bytes),
        Err(err) => ApiError::internal(&err).into_response(),
    }
}
