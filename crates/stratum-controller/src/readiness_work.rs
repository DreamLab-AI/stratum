//! Readiness for work: the `/readyz` runner and proxy fields (E3b.35a),
//! and the proxy facts the enforcement parts read.
//!
//! **Owner: engineer F (Step 3b-2 wave 1).**
//!
//! On a node started with `--runner-socket` and `--proxy-socket-dir`,
//! `/readyz` gains two members:
//!
//! ```json
//! "runner": { "reachable": true, "boot": "<32 hex>", "node_matches": true,
//!             "cgroup_version": 2, "live_restore": false },
//! "proxy":  { "reachable": true, "pod_auth_refused": 0 }
//! ```
//!
//! and is `degraded` (503) when the runner is unreachable or answers for
//! another node, or the proxy is not reachable. `boot`, `cgroup_version`
//! and `live_restore` are `null` while the runner does not answer;
//! `pod_auth_refused` is `null` while no proxy has reported a count. A node
//! started without the work flags answers exactly as before: the same
//! members, the same bytes.
//!
//! The runner is probed with `GET /v1/info` after the `Core` guard is
//! released, so a slow runner never holds the store.
//!
//! # The proxy facts
//!
//! [`proxy_enforcement`] and [`proxy_status`] are the only places that read
//! the proxy's lease view tracker ([`ProxyView`](crate::proxyview::ProxyView),
//! engineer E's): its reachability (a poll parked, or one answered within
//! 35 s), the `pod_auth_refused` count the tracked proxy last reported, and
//! the proxy's part of an enforcement against a lease view revision floor
//! (a poll in this epoch holding the floor, or the 310 s fallback, with the
//! replaced-proxy and restart windows; see `proxyview`).

use std::sync::MutexGuard;

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use stratum_node_core::{DidNostr, Enforcement};

use crate::runner_client::RunnerHandle;
use crate::server::{App, Core};

/// The runner as `/readyz` reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct RunnerStatus {
    /// Whether `GET /v1/info` answered.
    pub(crate) reachable: bool,
    /// The runner's boot identifier, 32 hex.
    pub(crate) boot: Option<String>,
    /// Whether the runner answers for this node's DID; `null` while it does
    /// not answer. A runner for another node is never used.
    pub(crate) node_matches: Option<bool>,
    /// The tenant daemon's cgroup version.
    pub(crate) cgroup_version: Option<u32>,
    /// Whether the tenant daemon has `live-restore` on.
    pub(crate) live_restore: Option<bool>,
}

impl RunnerStatus {
    /// Whether this degrades the node: unreachable, or another node's.
    pub(crate) fn degrades(&self) -> bool {
        !self.reachable || self.node_matches != Some(true)
    }
}

/// The proxy as `/readyz` reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ProxyStatus {
    /// Whether the current proxy has polled the lease view and been
    /// answered recently.
    pub(crate) reachable: bool,
    /// The count of `pod_auth_refused` the proxy last reported.
    pub(crate) pod_auth_refused: Option<u64>,
}

/// Asks the runner for `/v1/info` (on the blocking thread `/readyz` runs
/// on) and reports it for `node`.
pub(crate) fn probe_runner(runner: &RunnerHandle, node: DidNostr) -> RunnerStatus {
    match runner.blocking().info() {
        Ok(info) => RunnerStatus {
            reachable: true,
            boot: Some(info.boot.to_hex()),
            node_matches: Some(info.node == node),
            cgroup_version: Some(info.daemon.cgroup_version),
            live_restore: Some(info.daemon.live_restore),
        },
        Err(err) => {
            tracing::warn!(error = %err, "runner health check failed");
            RunnerStatus {
                reachable: false,
                boot: None,
                node_matches: None,
                cgroup_version: None,
                live_restore: None,
            }
        }
    }
}

/// The proxy's reachability and its `pod_auth_refused` count, from the
/// lease view tracker.
pub(crate) fn proxy_status(app: &App) -> ProxyStatus {
    let view = app.proxy_view();
    ProxyStatus {
        reachable: view.reachable(app.clock.monotonic()),
        pod_auth_refused: view.pod_auth_refused(),
    }
}

/// The proxy's part of an enforcement whose scope left the lease view at
/// or before revision `floor_rev`: `enforced` once the proxy has polled in
/// this epoch holding a revision at or after it, or once its 310 s fallback
/// has passed since the later of the controller's start and its last lease
/// answer (a controller restart never shortens the replaced-proxy window).
pub(crate) fn proxy_enforcement(app: &App, floor_rev: u64) -> Enforcement {
    app.proxy_view()
        .enforcement(floor_rev, app.clock.monotonic())
}

/// The work members `/readyz` adds.
#[derive(Debug, Serialize)]
struct WorkReadiness {
    runner: RunnerStatus,
    proxy: ProxyStatus,
}

/// Builds the `/readyz` answer from the Step 3b-1 body `ready`, whose
/// HTTP status is `status`, releasing the `Core` guard `core` first.
///
/// Without work it answers `ready` as it is. With work it probes the
/// runner, reads the proxy facts, adds `runner` and `proxy`, and answers
/// `degraded` with 503 when either is unreachable (or the runner is
/// another node's). Neither degrades an `unconfigured` node: see
/// [`degraded`].
///
/// # Errors
///
/// When `ready` cannot be serialised.
pub(crate) fn respond<T: Serialize>(
    app: &App,
    status: StatusCode,
    ready: &T,
    core: MutexGuard<'_, Core>,
) -> Result<Response, serde_json::Error> {
    drop(core);
    let Some(runner) = app.runner() else {
        return Ok(json_bytes(status, serde_json::to_vec(ready)?));
    };
    let work = WorkReadiness {
        runner: probe_runner(runner, app.node_did),
        proxy: proxy_status(app),
    };
    let mut body = serde_json::to_value(ready)?;
    let mut status = status;
    let node_status = body.get("status").and_then(serde_json::Value::as_str);
    if degraded(node_status, &work) {
        status = StatusCode::SERVICE_UNAVAILABLE;
        if let Some(object) = body.as_object_mut() {
            object.insert("status".to_owned(), "degraded".into());
        }
    }
    if let Some(object) = body.as_object_mut() {
        object.insert("runner".to_owned(), serde_json::to_value(&work.runner)?);
        object.insert("proxy".to_owned(), serde_json::to_value(&work.proxy)?);
    }
    Ok(json_bytes(status, serde_json::to_vec(&body)?))
}

/// Whether the work services turn the answer into `degraded`.
///
/// Never for an `unconfigured` node. `stratum setup` claims only a node
/// that reports `unconfigured`, and before the claim neither service can
/// be expected: the controller itself refuses the proxy's polls (it has no
/// canonical origin to sign for), and the tenant project, which needs the
/// node's DID, is started after the node project. A node that reported
/// `degraded` for either could never be claimed in the documented start
/// order (found in the 3b-2 host trial). Both are still reported in the
/// body.
fn degraded(node_status: Option<&str>, work: &WorkReadiness) -> bool {
    node_status != Some("unconfigured") && (work.runner.degrades() || !work.proxy.reachable)
}

/// A JSON response, as the API's own helper builds it.
fn json_bytes(status: StatusCode, body: Vec<u8>) -> Response {
    let mut response = (status, body).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::{degraded, ProxyStatus, RunnerStatus, WorkReadiness};

    #[test]
    fn e3b_35a_an_unreachable_runner_or_another_nodes_runner_degrades() {
        let good = RunnerStatus {
            reachable: true,
            boot: Some("00".repeat(16)),
            node_matches: Some(true),
            cgroup_version: Some(2),
            live_restore: Some(false),
        };
        assert!(!good.degrades(), "a reachable runner for this node");
        let other = RunnerStatus {
            node_matches: Some(false),
            ..good
        };
        assert!(other.degrades());
        let down = RunnerStatus {
            reachable: false,
            boot: None,
            node_matches: None,
            cgroup_version: None,
            live_restore: None,
        };
        assert!(down.degrades());
    }

    #[test]
    fn e3b_35a_an_unconfigured_node_is_never_degraded_by_the_work_services() {
        let down = WorkReadiness {
            runner: RunnerStatus {
                reachable: false,
                boot: None,
                node_matches: None,
                cgroup_version: None,
                live_restore: None,
            },
            proxy: ProxyStatus {
                reachable: false,
                pod_auth_refused: None,
            },
        };
        assert!(
            !degraded(Some("unconfigured"), &down),
            "it must stay claimable"
        );
        assert!(degraded(Some("ready"), &down));
        let proxy_only = WorkReadiness {
            runner: RunnerStatus {
                reachable: true,
                boot: Some("00".repeat(16)),
                node_matches: Some(true),
                cgroup_version: Some(2),
                live_restore: Some(false),
            },
            proxy: ProxyStatus {
                reachable: false,
                pod_auth_refused: None,
            },
        };
        assert!(!degraded(Some("unconfigured"), &proxy_only));
        assert!(degraded(Some("ready"), &proxy_only));
    }
}
