//! `gate.sock`: `GET /internal/v1/directory`, and nothing else (E2.14).
//!
//! The query carries `gate` (32 lowercase hex), `epoch` and `after` (both
//! or neither), `drained` and `tainted` (`true` or `false`, absent meaning
//! `false`) and `wait` (seconds; values above 30 are treated as 30). Any
//! other parameter, a repeated one or a malformed value is 400. The report
//! is recorded before the answer is decided.
//!
//! The node serves one gate, and the newest wins (E3a.2). A request from a
//! boot identifier never seen before takes over at once and is answered
//! normally. A request from a replaced identifier is recorded as a report
//! (so a drain in progress fails) and refused with 409 `conflict`; it
//! renews no lease. A long poll parked when its gate is replaced is woken
//! and refused the same way, and so is any request whose gate is replaced
//! while its answer is being built. See [`crate::directory`].
//!
//! The answer is immediate when `epoch` is absent or not this start's, or
//! when the current revision is greater than `after`; otherwise it waits up
//! to `wait` seconds for a change. The revision is read before the members,
//! so the members are never older than the revision they are sent with. The
//! time each answer is sent is recorded for the enforcement fallback.
//!
//! `members` lists every `provisioned`, `active` and `suspended` member as
//! `{"pk", "state", "over_quota"}`, `over_quota` always present.

use axum::extract::{ConnectInfo, RawQuery, Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde::Serialize;
use stratum_node_core::MemberState;

use super::error::{json, ApiError};
use super::policy::secure;
use crate::directory::{
    DirectoryState, Replaced, ReportedState, DIRECTORY_LEASE_SECS, MAX_DIRECTORY_WAIT_SECS,
};
use crate::listener::Connection;
use crate::server::App;

/// The parsed query of one directory request.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DirectoryQuery {
    gate: String,
    applied: Option<(String, u64)>,
    drained: bool,
    tainted: bool,
    wait: u64,
}

fn is_hex32(text: &str) -> bool {
    text.len() == 32
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn flag(text: &str) -> Result<bool, ApiError> {
    match text {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(ApiError::bad_request("flag must be true or false")),
    }
}

fn number(text: &str) -> Result<u64, ApiError> {
    if text.is_empty() || text.len() > 20 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ApiError::bad_request("expected a decimal number"));
    }
    text.parse()
        .map_err(|_| ApiError::bad_request("expected a decimal number"))
}

fn parse_query(raw: Option<&str>) -> Result<DirectoryQuery, ApiError> {
    let mut gate = None;
    let mut epoch = None;
    let mut after = None;
    let mut drained = None;
    let mut tainted = None;
    let mut wait = None;
    for pair in raw.unwrap_or_default().split('&').filter(|p| !p.is_empty()) {
        let (key, value) = pair
            .split_once('=')
            .ok_or_else(|| ApiError::bad_request("query parameter without a value"))?;
        let slot = match key {
            "gate" => &mut gate,
            "epoch" => &mut epoch,
            "after" => &mut after,
            "drained" => &mut drained,
            "tainted" => &mut tainted,
            "wait" => &mut wait,
            _ => return Err(ApiError::bad_request("unknown query parameter")),
        };
        if slot.replace(value).is_some() {
            return Err(ApiError::bad_request("repeated query parameter"));
        }
    }
    let gate = gate
        .filter(|g| is_hex32(g))
        .ok_or_else(|| ApiError::bad_request("gate must be 32 lowercase hex characters"))?;
    let applied = match (epoch, after) {
        (Some(epoch), Some(after)) if is_hex32(epoch) => Some((epoch.to_owned(), number(after)?)),
        (None, None) => None,
        _ => {
            return Err(ApiError::bad_request(
                "epoch and after must be given together, epoch as 32 hex characters",
            ))
        }
    };
    Ok(DirectoryQuery {
        gate: gate.to_owned(),
        applied,
        drained: drained.map(flag).transpose()?.unwrap_or(false),
        tainted: tainted.map(flag).transpose()?.unwrap_or(false),
        wait: wait
            .map(number)
            .transpose()?
            .unwrap_or(0)
            .min(MAX_DIRECTORY_WAIT_SECS),
    })
}

#[derive(Debug, Serialize)]
struct DirectoryMember {
    pk: String,
    state: MemberState,
    over_quota: bool,
}

#[derive(Debug, Serialize)]
struct DirectoryAppKey {
    pk: String,
    owner: String,
}

#[derive(Debug, Serialize)]
struct Limits {
    max_pod_body_bytes: u32,
    admission_requests_per_minute: u32,
}

#[derive(Debug, Serialize)]
struct DirectoryResponse {
    epoch: String,
    rev: u64,
    lease_secs: u64,
    canonical_origin: String,
    /// `node.browser_origins` (forum tier): the browser origins whose pages
    /// the gate lets call pod, admission and steward routes. Always sent,
    /// empty when the feature is off; a gate that predates the field
    /// ignores it.
    browser_origins: Vec<String>,
    /// `node.session_browser_origins` (D28): the browser origins whose pages
    /// the gate lets attach to interactive workspace sessions. Kept separate
    /// from `browser_origins` so pod access never implies shell access.
    session_browser_origins: Vec<String>,
    /// `membership.stewards` in force (forum tier): the keys the gate lets
    /// spend the steward route's window once their signature verifies.
    /// Always sent, empty when no steward is listed. Like
    /// `browser_origins`, a removal held beside a restart-class change is
    /// already left out (FT74).
    stewards: Vec<String>,
    pod_writes: &'static str,
    members: Vec<DirectoryMember>,
    app_keys: Vec<DirectoryAppKey>,
    limits: Limits,
}

/// Builds the answer for `state`, reading members, application keys and limits
/// after it.
fn answer(app: &App, epoch: &str, state: DirectoryState) -> Result<Response, ApiError> {
    let core = app.core();
    let config = core.runtime.running.config();
    // Issue #99: a member row that does not decode is left out and reported,
    // so the directory keeps moving for every other member. Left out is
    // refused: the gate admits only an owner the directory lists.
    let rows = core
        .store
        .members_lenient()
        .map_err(|e| ApiError::internal(&e))?;
    for err in rows.undecodable() {
        tracing::error!(error = %err, "a member row does not decode; the member is left out of the gate's directory and refused until the row is repaired");
    }
    let members = rows
        .into_members()
        .into_iter()
        .filter(|m| m.state().is_listed())
        .map(|m| DirectoryMember {
            pk: m.did().to_hex(),
            state: m.state(),
            over_quota: m.over_quota(),
        })
        .collect();
    let app_keys = core
        .store
        .directory_app_keys()
        .map_err(|e| ApiError::internal(&e))?
        .into_iter()
        .map(|k| DirectoryAppKey {
            pk: k.pk.to_hex(),
            owner: k.owner.to_hex(),
        })
        .collect();
    Ok(json(
        StatusCode::OK,
        &DirectoryResponse {
            epoch: epoch.to_owned(),
            rev: state.rev,
            lease_secs: DIRECTORY_LEASE_SECS,
            canonical_origin: config.canonical_origin().unwrap_or_default().to_owned(),
            browser_origins: core.runtime.browser_origins(),
            session_browser_origins: core.runtime.session_browser_origins(),
            stewards: core.runtime.stewards(),
            pod_writes: state.pod_writes(),
            members,
            app_keys,
            limits: Limits {
                max_pod_body_bytes: config.max_pod_body_bytes(),
                admission_requests_per_minute: core.runtime.admission_requests_per_minute(),
            },
        },
    ))
}

async fn directory(State(app): State<App>, RawQuery(raw): RawQuery) -> Response {
    let query = match parse_query(raw.as_deref()) {
        Ok(query) => query,
        Err(err) => return err.into_response(),
    };
    let Some(pods) = app.pods.as_ref() else {
        return ApiError::not_found().into_response();
    };
    let directory = &pods.directory;
    let epoch = directory.epoch().to_owned();
    let applied = query
        .applied
        .as_ref()
        .filter(|(their_epoch, _)| *their_epoch == epoch)
        .map(|(_, after)| *after);
    let report = ReportedState {
        gate: query.gate.clone(),
        applied,
        drained: query.drained,
        tainted: query.tainted,
    };
    let mut visit = match directory.visit(report, app.clock.monotonic()) {
        Ok(visit) => visit,
        Err(err) => return refused(&query.gate, &err),
    };
    let mut changes = directory.subscribe();
    let mut state = *changes.borrow_and_update();
    if let Some(after) = applied {
        if state.rev <= after && query.wait > 0 {
            let mut shutdown = app.shutdown.subscribe();
            let wait = std::time::Duration::from_secs(query.wait);
            let parked = directory.park();
            let waited = tokio::time::timeout(wait, async {
                tokio::select! {
                    newer = changes.wait_for(|s| s.rev > after) => newer.map(|s| *s).ok(),
                    _ = shutdown.wait_for(|stopping| *stopping) => None,
                    () = visit.replaced() => None,
                }
            })
            .await;
            drop(parked);
            if let Ok(Some(newer)) = waited {
                state = newer;
            } else {
                state = directory.state();
            }
        }
    }
    let responder = app.clone();
    let mut response =
        match tokio::task::spawn_blocking(move || answer(&responder, &epoch, state)).await {
            Ok(Ok(response)) => match visit.answered(app.clock.monotonic()) {
                Ok(()) => response,
                Err(err) => return refused(&query.gate, &err),
            },
            Ok(Err(err)) => err.into_response(),
            Err(err) => ApiError::internal(&err).into_response(),
        };
    secure(&mut response);
    response
}

/// The 409 for a replaced gate.
fn refused(gate: &str, err: &Replaced) -> Response {
    tracing::warn!(gate = %gate, "directory request from a replaced gate refused");
    let mut response = ApiError::conflict(err.to_string()).into_response();
    secure(&mut response);
    response
}

/// `HEAD` on the directory route: 405 with `Allow: GET`. Without this
/// route axum would answer `HEAD` with the `GET` handler, which records a
/// gate report.
async fn head_refused() -> Response {
    let mut response = ApiError::method_not_allowed().into_response();
    response.headers_mut().insert(
        axum::http::header::ALLOW,
        axum::http::HeaderValue::from_static("GET"),
    );
    secure(&mut response);
    response
}

async fn not_found() -> Response {
    let mut response = ApiError::not_found().into_response();
    secure(&mut response);
    response
}

/// The gate socket's router: one route answering `GET` only; `HEAD` on it
/// is 405 and everything else 404.
pub(crate) fn router(app: App) -> Router {
    Router::new()
        .route("/internal/v1/directory", get(directory).head(head_refused))
        .fallback(not_found)
        .method_not_allowed_fallback(not_found)
        .layer(axum::middleware::from_fn(head_deadline))
        .with_state(app)
}

/// Stops the connection's head deadline while a request is handled (a long
/// poll may last 30 s) and restarts it once the response is ready, so a
/// kept-alive gate connection gets a fresh deadline for its next request.
async fn head_deadline(request: Request, next: Next) -> Response {
    let gate = request
        .extensions()
        .get::<ConnectInfo<Connection>>()
        .map(|info| std::sync::Arc::clone(&info.0 .0));
    if let Some(gate) = &gate {
        gate.disarm();
    }
    let response = next.run(request).await;
    if let Some(gate) = &gate {
        gate.arm();
    }
    response
}

#[cfg(test)]
mod tests {
    use super::parse_query;

    const GATE: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn directory_query_is_strict() {
        let first = parse_query(Some(&format!("gate={GATE}"))).expect("first request");
        assert_eq!(first.applied, None, "no epoch");
        assert!(!first.drained && !first.tainted, "flags default to false");
        let later = parse_query(Some(&format!(
            "gate={GATE}&epoch={GATE}&after=7&drained=true&tainted=false&wait=99"
        )))
        .expect("later request");
        assert_eq!(later.applied, Some((GATE.to_owned(), 7)), "applied");
        assert!(later.drained, "drained");
        assert_eq!(later.wait, 30, "wait is capped at 30");
        for bad in [
            String::new(),
            "gate=XYZ".to_owned(),
            format!("gate={GATE}&gate={GATE}"),
            format!("gate={GATE}&epoch={GATE}"),
            format!("gate={GATE}&after=1"),
            format!("gate={GATE}&drained=yes"),
            format!("gate={GATE}&extra=1"),
            format!("gate={GATE}&wait=-1"),
            format!("gate={}", GATE.to_uppercase()),
        ] {
            assert!(parse_query(Some(&bad)).is_err(), "refused: {bad:?}");
        }
    }
}
