//! Job results: `POST /internal/v1/results` through `Store::record_result`.
//!
//! The idempotency key is the lease and the SHA-256 of the canonical body
//! (`stratum_work_wire::proxy::canonical_body_sha256`, which re-serialises
//! the parsed report, so the layout the proxy sent does not matter). The
//! store holds it with the stored acknowledgement, in the transaction that
//! ends the lease and moves the job:
//!
//! - first result for a `started` lease: recorded, the job moves to its
//!   final state, exactly one `job.succeeded` (or `job.conflict` /
//!   `job.failed`) record;
//! - the identical body again (the job retrying after a lost answer, or the
//!   proxy restarted): the stored acknowledgement byte for byte, nothing
//!   written;
//! - a different body for a lease with a result, a result for a lease that
//!   is not current, or an unknown lease: 409, nothing written.
//!
//! A job is not trusted. The `resource` it reports is accepted only when
//! it is a pod path of at most 1024 bytes naming a resource in the lease
//! owner's pod, inside a container the lease's grant allows writing: one
//! the application's manifest grants with write access ([`writable`])
//! and the member consented to (the store checks that, with the rest of
//! the rule, in `Store::record_result`). Anything else is 400, the
//! refusal for a result whose fields do not fit, and nothing of it is
//! stored, audited or logged. The store decides from a read and opens a
//! write transaction only for a result it will record, so a job that
//! repeats or invents results cannot hold the write lock.
//!
//! After a fresh record the lease is no longer current: the proxy view is
//! announced and the workers are woken with `WakeCause::Lease`, so its
//! window is closed and its container stopped.

use stratum_store::{JobError, ResultOutcome, Store};
use stratum_work_wire::proxy::{canonical_body_sha256, ResultReport};

use super::runner::with_store;
use super::wake::WakeCause;
use crate::server::App;

/// What the route answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Recorded {
    /// 200 with these acknowledgement bytes (fresh or stored).
    Ack(Vec<u8>),
    /// 409: not current, a different result, or an unknown lease.
    Conflict,
}

/// Why a result could not be judged.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub(crate) enum RecordError {
    /// The result's fields do not fit its outcome, the outcome is not
    /// known to this node, or its resource is not somewhere the lease may
    /// write: 400.
    #[error("the result's fields do not fit its outcome")]
    Invalid,
    /// The store failed: 500.
    #[error("the store failed: {0}")]
    Store(String),
}

/// The acknowledgement for `job`: `{"job":"<id>","state":"<state>"}`, the
/// shape of `ResultAck`.
fn ack(job: &stratum_store::Job) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "job": job.id(),
        "state": job.state().as_str(),
    }))
    .unwrap_or_default()
}

/// The containers, relative to the pod root, that `lease`'s grant allows
/// writing: those the manifest of its installation's application grants
/// with write access. Empty when the lease, its installation, its
/// application or a manifest that parses is missing, so a result naming a
/// resource is then refused.
fn writable(store: &Store, lease: &str) -> Vec<String> {
    let manifest = store
        .lease(lease)
        .ok()
        .flatten()
        .and_then(|lease| store.installation(lease.installation_id()).ok().flatten())
        .and_then(|installation| {
            store
                .application(installation.application_id())
                .ok()
                .flatten()
        })
        .and_then(|application| crate::convert::manifest(application.manifest_json()).ok());
    manifest.map_or_else(Vec::new, |manifest| {
        manifest
            .containers
            .iter()
            .filter(|grant| grant.writes())
            .map(|grant| grant.path.as_str().to_owned())
            .collect()
    })
}

/// Records `report` for its lease.
///
/// # Errors
///
/// [`RecordError`]: a result whose fields do not fit its outcome, or a
/// store failure.
pub(crate) async fn record(app: &App, report: ResultReport) -> Result<Recorded, RecordError> {
    let body_sha256 = *canonical_body_sha256(&report).as_bytes();
    let result = crate::convert::job_result(&report).map_err(|_| RecordError::Invalid)?;
    let lease = report.lease;
    let lease_hex = lease.to_hex();
    let outcome = with_store(app, move |store, now| {
        let containers = writable(store, &lease_hex);
        let names: Vec<&str> = containers.iter().map(String::as_str).collect();
        let outcome = store.record_result(&lease_hex, &result, body_sha256, now, &names, ack);
        let owner = store.lease(&lease_hex).ok().flatten().map(|l| l.owner());
        (outcome, owner)
    })
    .await
    .ok_or_else(|| RecordError::Store("the store task did not complete".to_owned()))?;
    match outcome {
        (Ok(ResultOutcome::Recorded { ack, .. }), owner) => {
            let view = app.proxy_view();
            view.forget_listing(&lease);
            view.nudge();
            if let Some(owner) = owner {
                app.work().wake(&WakeCause::Lease { lease, owner });
            }
            Ok(Recorded::Ack(ack))
        }
        (Ok(ResultOutcome::Identical(ack)), _) => Ok(Recorded::Ack(ack)),
        (Ok(_) | Err(JobError::UnknownLease), _) => Ok(Recorded::Conflict),
        (Err(JobError::InvalidResult), _) => Err(RecordError::Invalid),
        (Err(err), _) => Err(RecordError::Store(err.to_string())),
    }
}
