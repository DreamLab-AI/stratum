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
        && report.host != "-"
        && report
            .host
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.');
    // A LAN destination may be an IP literal in canonical text, and an IPv6
    // one holds `:`. The node's own LAN predicate keeps the untrusted service
    // from pushing any other address, a mapped form or a zone into the audit.
    let literal = report.host.parse::<std::net::IpAddr>().is_ok()
        && stratum_node_core::is_valid_lan_host(&report.host);
    if !(bucket || named || literal) || report.port == 0 {
        return None;
    }
    if !report.reason.is_empty() && !is_reason(&report.reason) {
        return None;
    }
    // One bad counter drops its row, never the poll: a value near the
    // integer limit would overflow the sums the byte caps are made from.
    if [report.tunnels, report.bytes_up, report.bytes_down]
        .iter()
        .any(|counter| *counter > stratum_store::MAX_REPORTED_COUNTER)
    {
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

#[cfg(test)]
mod tests {
    use stratum_work_wire::egress::UsageReport;
    use stratum_work_wire::lease::LeaseId;

    use super::{is_reason, usage_row};

    fn report(host: &str, port: u16, reason: &str) -> UsageReport {
        UsageReport {
            lease: LeaseId::from_bytes([1; 16]),
            host: host.to_owned(),
            port,
            reason: reason.to_owned(),
            tunnels: 1,
            bytes_up: 10,
            bytes_down: 20,
        }
    }

    /// SJ123: a well-formed row is kept, and a malformed one is dropped
    /// on its own: the host grammar, the port, the reason grammar and the
    /// refusal bucket.
    #[test]
    fn sj123_a_report_is_kept_only_in_the_grammar_the_store_keeps() {
        assert!(usage_row(report("api.example.org", 443, "")).is_some());
        assert!(usage_row(report("api.example.org", 443, "not_listed")).is_some());
        // The host-address refusals reach the record verbatim (SJ175).
        for reason in ["lan_host_address", "host_addresses_unset"] {
            let row = usage_row(report("192.168.10.7", 80, reason));
            assert!(row.is_some(), "{reason}");
            assert!(is_reason(reason), "{reason}");
        }
        assert!(
            usage_row(report("-", 1, "not_listed")).is_some(),
            "the bucket"
        );
        assert!(usage_row(report("a-b.c0.example", 8443, "")).is_some());
        // A canonical LAN IP literal, IPv6 included, is a destination.
        for literal in ["192.168.10.7", "fd12:3456::7", "fc00::1"] {
            assert!(
                usage_row(report(literal, 8080, "")).is_some(),
                "{literal}: its usage counts toward the day"
            );
        }
        for bad in [
            "FD12:3456::7",
            "::ffff:192.168.10.7",
            "fd12:3456::7%eth0",
            "[fd12:3456::7]",
            "2001:db8::1",
            "fd12:3456:0:0:0:0:0:7",
        ] {
            assert!(usage_row(report(bad, 8080, "")).is_none(), "{bad:?}");
        }

        assert!(
            usage_row(report("-", 1, "")).is_none(),
            "the bucket is a refusal"
        );
        assert!(usage_row(report("-", 2, "not_listed")).is_none());
        assert!(usage_row(report("", 443, "")).is_none(), "no host");
        assert!(
            usage_row(report("api.example.org", 0, "")).is_none(),
            "port 0"
        );
        assert!(
            usage_row(report(&"a".repeat(254), 443, "")).is_none(),
            "too long"
        );
        assert!(usage_row(report(&"a".repeat(253), 443, "")).is_some());
        for bad in [
            "API.example.org",
            "api.example.org\n",
            "api example",
            "api.example.org:443",
            "api_example.org",
            "api.exämple.org",
            "api.example.org\"}",
            "../etc",
            "api.example.org\0",
        ] {
            assert!(usage_row(report(bad, 443, "")).is_none(), "{bad:?}");
        }
        for bad in [
            "Not_Listed",
            "not listed",
            "not-listed",
            "not_listed\n",
            "x1",
            &"a".repeat(33),
        ] {
            assert!(
                usage_row(report("api.example.org", 443, bad)).is_none(),
                "{bad:?}"
            );
            assert!(!is_reason(bad), "{bad:?}");
        }
        assert!(is_reason("a"));
        assert!(is_reason(&"a".repeat(32)));
        assert!(!is_reason(""));
    }

    /// SJ123: one counter at the integer limit drops its row and nothing
    /// else; a counter at the ceiling is kept.
    #[test]
    fn sj123_a_counter_beyond_the_ceiling_drops_its_row() {
        let ceiling = stratum_store::MAX_REPORTED_COUNTER;
        let mut row = report("api.example.org", 443, "");
        row.bytes_up = ceiling;
        row.bytes_down = ceiling;
        row.tunnels = ceiling;
        assert!(usage_row(row).is_some(), "the ceiling itself");
        for field in 0..3 {
            let mut row = report("api.example.org", 443, "");
            match field {
                0 => row.bytes_up = u64::MAX,
                1 => row.bytes_down = ceiling + 1,
                _ => row.tunnels = u64::MAX,
            }
            assert!(usage_row(row).is_none(), "counter {field}");
        }
    }
}
