//! Conversions between the store's row and state types and the wire types
//! of `stratum-node-core` and `stratum-work-wire` (Step 3b-2), written once
//! so that engineers D, E and F never write their own.
//!
//! The store defines its own enums with the same names as node-core's
//! (`JobState`, `InstallationState`, …) and keeps identifiers as `String`.
//! Both sides are foreign to this crate, so the orphan rule forbids
//! `From`/`TryFrom` impls between them here; the conversions are the
//! [`ToWire`] trait and free functions instead. Both sides' enums are
//! `#[non_exhaustive]`, so every enum conversion goes **by name** (the
//! store's `as_str()` into node-core's `FromStr`) and is fallible: a
//! variant one side gains without the other is an [`Unmapped`] error, never
//! a silent wrong value. The tests walk every variant on both sides.
//!
//! Import the store's types under the `store` path (`use stratum_store as
//! store;`) beside node-core's of the same name.

use std::str::FromStr;

use stratum_node_core::{
    ApplicationId, ApplicationState, ApplicationView, CatalogueEntry, ContainerPath,
    EnforcementParts, GrantState, ImageId, InstallationId, InstallationState, InstallationView,
    JobCounts, JobId, JobOutcome, JobState, JobView, KeyReason, KeyStatus, LeaseState, Manifest,
    OfferedContainer, OfferedGrant, ScheduleView, Sha256Digest, WorkspaceMode, WorkspaceSlotState,
    WorkspaceView,
};
use stratum_store as store;
use stratum_work_wire::lease::LeaseId;
use stratum_work_wire::proxy::{Outcome, ResultReport, ViewLease, ViewLeaseState};

/// A stored value with no wire form: a name one side does not know, a
/// malformed identifier, or a stored manifest that does not parse. Each is
/// a broken invariant; answer it as an internal error. It never carries a
/// secret (no conversion here touches one).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("stored {what} {value:?} has no wire form")]
pub(crate) struct Unmapped {
    /// What was converted (`"job state"`, `"installation id"`, …).
    pub(crate) what: &'static str,
    /// The stored text.
    pub(crate) value: String,
}

impl Unmapped {
    pub(crate) fn new(what: &'static str, value: impl Into<String>) -> Self {
        Self {
            what,
            value: value.into(),
        }
    }
}

fn by_name<T: FromStr>(what: &'static str, name: &str) -> Result<T, Unmapped> {
    name.parse().map_err(|_| Unmapped::new(what, name))
}

/// A store value that has a wire form.
pub(crate) trait ToWire {
    /// The wire type.
    type Wire;

    /// Converts by name.
    ///
    /// # Errors
    ///
    /// [`Unmapped`] when the wire type has no value of that name.
    fn to_wire(&self) -> Result<Self::Wire, Unmapped>;
}

macro_rules! by_name_to_wire {
    ($store:ty => $wire:ty, $what:literal) => {
        impl ToWire for $store {
            type Wire = $wire;

            fn to_wire(&self) -> Result<$wire, Unmapped> {
                by_name($what, self.as_str())
            }
        }
    };
}

by_name_to_wire!(store::ApplicationState => ApplicationState, "application state");
by_name_to_wire!(store::InstallationState => InstallationState, "installation state");
by_name_to_wire!(store::GrantState => GrantState, "grant state");
by_name_to_wire!(store::WorkspaceMode => WorkspaceMode, "workspace mode");
by_name_to_wire!(store::JobState => JobState, "job state");
by_name_to_wire!(store::LeaseState => LeaseState, "lease state");
by_name_to_wire!(store::KeyDisableReason => KeyReason, "key reason");
by_name_to_wire!(store::ResultKind => JobOutcome, "job outcome");
by_name_to_wire!(store::SlotState => WorkspaceSlotState, "workspace slot state");

/// A slot row as a member's view shows it.
///
/// # Errors
///
/// [`Unmapped`] when the wire type has no state of the row's name.
pub(crate) fn workspace_view(row: &store::WorkspaceSlot) -> Result<WorkspaceView, Unmapped> {
    Ok(WorkspaceView {
        slot: row.slot().to_owned(),
        state: row.state().to_wire()?,
        usable_bytes: row.usable_bytes(),
    })
}

/// A request's workspace mode as the store keeps it.
///
/// # Errors
///
/// [`Unmapped`] when the store has no mode of that name.
pub(crate) fn store_workspace_mode(mode: WorkspaceMode) -> Result<store::WorkspaceMode, Unmapped> {
    let name = mode.as_str();
    [
        store::WorkspaceMode::None,
        store::WorkspaceMode::Read,
        store::WorkspaceMode::Write,
    ]
    .into_iter()
    .find(|candidate| candidate.as_str() == name)
    .ok_or_else(|| Unmapped::new("workspace mode", name))
}

/// A result outcome (the proxy's report) as the store keeps it.
///
/// # Errors
///
/// [`Unmapped`] when the store has no kind of that name.
pub(crate) fn store_result_kind(outcome: Outcome) -> Result<store::ResultKind, Unmapped> {
    let name = JobOutcome::from(outcome).as_str();
    store::ResultKind::REPORTED
        .into_iter()
        .find(|kind| kind.as_str() == name)
        .ok_or_else(|| Unmapped::new("result outcome", name))
}

/// The store's lease state as the proxy's lease view names it: only
/// `claimed`, `started` and `ended` appear in the view.
///
/// # Errors
///
/// [`Unmapped`] for `revoked`, `expired` or an unknown state.
pub(crate) fn view_lease_state(state: store::LeaseState) -> Result<ViewLeaseState, Unmapped> {
    [
        ViewLeaseState::Claimed,
        ViewLeaseState::Started,
        ViewLeaseState::Ended,
    ]
    .into_iter()
    .find(|listed| view_lease_state_name(*listed) == Some(state.as_str()))
    .ok_or_else(|| Unmapped::new("lease view state", state.as_str()))
}

/// The wire name of a lease view state (its serde name).
fn view_lease_state_name(state: ViewLeaseState) -> Option<&'static str> {
    match serde_json::to_value(state) {
        Ok(serde_json::Value::String(name)) => match name.as_str() {
            "claimed" => Some("claimed"),
            "started" => Some("started"),
            "ended" => Some("ended"),
            _ => None,
        },
        _ => None,
    }
}

/// A stored installation identifier.
///
/// # Errors
///
/// [`Unmapped`] when it is not 32 lower-case hexadecimal characters.
pub(crate) fn installation_id(id: &str) -> Result<InstallationId, Unmapped> {
    by_name("installation id", id)
}

/// A stored application identifier.
///
/// # Errors
///
/// [`Unmapped`] when it is not 32 lower-case hexadecimal characters.
pub(crate) fn application_id(id: &str) -> Result<ApplicationId, Unmapped> {
    by_name("application id", id)
}

/// A stored job identifier.
///
/// # Errors
///
/// [`Unmapped`] when it is not 32 lower-case hexadecimal characters.
pub(crate) fn job_id(id: &str) -> Result<JobId, Unmapped> {
    by_name("job id", id)
}

/// A stored lease identifier.
///
/// # Errors
///
/// [`Unmapped`] when it is not 32 lower-case hexadecimal characters.
pub(crate) fn lease_id(id: &str) -> Result<LeaseId, Unmapped> {
    by_name("lease id", id)
}

/// A stored image identifier.
///
/// # Errors
///
/// [`Unmapped`] when it is not `sha256:` and 64 lower-case hexadecimal
/// characters.
pub(crate) fn image_id(id: &str) -> Result<ImageId, Unmapped> {
    by_name("image id", id)
}

/// A stored container path.
///
/// # Errors
///
/// [`Unmapped`] when it fails the container path rule.
pub(crate) fn container_path(path: &str) -> Result<ContainerPath, Unmapped> {
    ContainerPath::parse(path).map_err(|_| Unmapped::new("container path", path))
}

/// A lease identifier as the signer's wire names it (the same 16 bytes).
pub(crate) fn signer_lease(lease: &LeaseId) -> stratum_signer::wire::LeaseId {
    stratum_signer::wire::LeaseId::from_bytes(*lease.as_bytes())
}

/// A stored SHA-256.
pub(crate) fn digest(bytes: [u8; 32]) -> Sha256Digest {
    Sha256Digest::from_bytes(bytes)
}

/// The job counts of a store summary.
pub(crate) fn job_counts(counts: &store::JobCounts) -> JobCounts {
    JobCounts {
        pending: counts.pending,
        running: counts.running,
        succeeded: counts.succeeded,
        failed: counts.failed,
        cancelled: counts.cancelled,
        conflict: counts.conflict,
        skipped: counts.skipped,
    }
}

/// A key's status for `ResumeInstallationResponse::keys`.
pub(crate) fn key_status(key: &store::AppKey) -> KeyStatus {
    if key.is_destroyed() {
        KeyStatus::Destroyed
    } else if key.is_enabled() {
        KeyStatus::Enabled
    } else {
        KeyStatus::Disabled
    }
}

/// A key's disable reasons, in the store's order.
///
/// # Errors
///
/// [`Unmapped`] for a reason node-core does not name.
pub(crate) fn key_reasons(key: &store::AppKey) -> Result<Vec<KeyReason>, Unmapped> {
    key.reasons().iter().map(ToWire::to_wire).collect()
}

/// One stored grant row as the offered container node-core renders.
///
/// # Errors
///
/// [`Unmapped`] when the stored path fails the container path rule.
pub(crate) fn offered_container(record: &store::GrantRecord) -> Result<OfferedContainer, Unmapped> {
    Ok(OfferedContainer {
        path: container_path(&record.container_path)?,
        turtle: record.offered_turtle.clone(),
        sha256: digest(record.offered_sha256),
    })
}

/// One offered container as `Store::attach_installation_key` takes it.
pub(crate) fn store_offered_container(offered: &OfferedContainer) -> store::OfferedContainer {
    store::OfferedContainer {
        path: offered.path.as_str().to_owned(),
        turtle: offered.turtle.clone(),
        sha256: *offered.sha256.as_bytes(),
    }
}

/// The combined offered hash of the stored rows (in manifest order), by
/// node-core's one definition ([`OfferedGrant::from_containers`]). This is
/// the `combine` closure for `Store::consent_installation`:
///
/// ```ignore
/// store.consent_installation(&mutation, id, &consent,
///     |rows| convert::consent_combine(rows, &consent.grant_sha256), respond)
/// ```
///
/// Fails closed: if a stored row does not convert, it returns a value that
/// differs from `presented` in every byte, so the store refuses the consent
/// as `GrantMismatch` and writes nothing.
pub(crate) fn consent_combine(records: &[store::GrantRecord], presented: &[u8; 32]) -> [u8; 32] {
    match records
        .iter()
        .map(offered_container)
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(containers) => *OfferedGrant::from_containers(containers).sha256.as_bytes(),
        Err(err) => {
            tracing::error!(error = %err, "a stored grant row does not convert; consent refused");
            presented.map(|byte| !byte)
        }
    }
}

/// One stored job as `GET …/{id}/jobs` lists it.
///
/// # Errors
///
/// [`Unmapped`] for a malformed identifier, an unknown state or outcome, or
/// an attempt count above `u32::MAX`.
pub(crate) fn job_view(job: &store::Job) -> Result<JobView, Unmapped> {
    Ok(JobView {
        job: job_id(job.id())?,
        period: job.period(),
        state: job.state().to_wire()?,
        attempts: u32::try_from(job.attempts())
            .map_err(|_| Unmapped::new("attempt count", job.attempts().to_string()))?,
        created_at: job.created_at(),
        next_eligible_at: job.next_eligible_at(),
        outcome: job.outcome().map(|kind| kind.to_wire()).transpose()?,
        resource: job.result_resource().map(str::to_owned),
        sha256: job.result_sha256().map(digest),
        length: job.result_length(),
        exit_code: job.exit_code(),
        scheduled_for: job.scheduled_for(),
    })
}

/// A stored installation's calendar schedule as its views show it; `None`
/// for a manual or interval installation.
pub(crate) fn schedule_view(installation: &store::Installation) -> Option<ScheduleView> {
    installation.calendar().map(|cron| ScheduleView {
        cron: cron.to_owned(),
        tz: installation.tz().to_owned(),
        missed: installation.missed(),
        paused: installation.schedule_paused(),
        rev: installation.schedule_rev(),
        not_before: installation.schedule_held_until(),
    })
}

/// One stored installation as the member's and the administrator's lists
/// show it. `enforcement` is computed by the caller (engineer F's parts);
/// pass `None` when neither a withdrawal nor an application disable
/// applies.
///
/// `grant` is the least advanced row state, so it is `withdrawn` while any
/// container's cleanup is pending; before the key (and so the grant rows)
/// exists it is `offered`.
///
/// # Errors
///
/// [`Unmapped`] for a malformed identifier or path, or an unknown name.
pub(crate) fn installation_view(
    summary: &store::InstallationSummary,
    enforcement: Option<EnforcementParts>,
) -> Result<InstallationView, Unmapped> {
    let installation = &summary.installation;
    let grant = match summary.grant_state() {
        Some(state) => state.to_wire()?,
        None => GrantState::Offered,
    };
    Ok(InstallationView {
        installation: installation_id(installation.id())?,
        application: application_id(installation.application_id())?,
        owner: installation.owner(),
        state: installation.state().to_wire()?,
        generation: installation.generation(),
        schedule_secs: installation.schedule_secs(),
        schedule: schedule_view(installation),
        workspace: installation.workspace_mode().to_wire()?,
        app_did: installation.app_pk(),
        created_at: installation.created_at(),
        activated_at: installation.activated_at(),
        withdrawn_at: installation.withdrawn_at(),
        key_reasons: summary
            .key
            .as_ref()
            .map(key_reasons)
            .transpose()?
            .unwrap_or_default(),
        grant,
        cleanup_pending: summary
            .cleanup_pending()
            .iter()
            .map(|path| container_path(path))
            .collect::<Result<_, _>>()?,
        enforcement,
        jobs: job_counts(&summary.jobs),
    })
}

/// A stored manifest (`Application::manifest_json`, written from
/// `ValidManifest::to_json`).
///
/// # Errors
///
/// [`Unmapped`] when it does not parse.
pub(crate) fn manifest(manifest_json: &str) -> Result<Manifest, Unmapped> {
    serde_json::from_str(manifest_json).map_err(|_| Unmapped::new("manifest", "(not shown)"))
}

/// One application in `GET /api/v1/applications`.
///
/// # Errors
///
/// [`Unmapped`] for a malformed identifier or manifest, or an unknown
/// state.
pub(crate) fn application_view(
    listing: &store::ApplicationListing,
) -> Result<ApplicationView, Unmapped> {
    let application = &listing.application;
    Ok(ApplicationView {
        application: application_id(application.id())?,
        state: application.state().to_wire()?,
        manifest: manifest(application.manifest_json())?,
        image_id: image_id(application.image_id())?,
        approved_at: application.approved_at(),
        installations: listing.installations,
        egress_approval: stratum_node_core::EgressApproval::default(),
    })
}

/// One application in `GET /api/v1/catalogue`.
///
/// # Errors
///
/// [`Unmapped`] for a malformed identifier or manifest.
pub(crate) fn catalogue_entry(
    application: &store::Application,
) -> Result<CatalogueEntry, Unmapped> {
    Ok(CatalogueEntry {
        application: application_id(application.id())?,
        manifest: manifest(application.manifest_json())?,
    })
}

/// One lease in the proxy's lease view. `max_pod_body_bytes` is the running
/// configuration's `limits.max_pod_body_bytes`; the view carries the
/// smaller of it and the manifest's `max_body_bytes`, because the proxy has
/// no configuration.
///
/// # Errors
///
/// [`Unmapped`] for a malformed identifier or manifest, or a lease state
/// the view never lists.
pub(crate) fn view_lease(
    entry: &store::LeaseViewEntry,
    max_pod_body_bytes: u64,
) -> Result<ViewLease, Unmapped> {
    let lease = &entry.lease;
    let manifest = manifest(&entry.manifest_json)?;
    Ok(ViewLease {
        lease: lease_id(lease.id())?,
        state: view_lease_state(lease.state())?,
        secret_sha256: digest(lease.secret_sha256()),
        installation: installation_id(lease.installation_id())?,
        app_pk: entry.app_pk,
        owner: lease.owner(),
        generation: lease.generation(),
        deadline: lease.deadline(),
        max_body_bytes: manifest.max_body_bytes.min(max_pod_body_bytes),
        containers: manifest.containers,
        secrets: manifest
            .secrets
            .into_iter()
            .map(|secret| secret.name)
            .collect(),
    })
}

/// A job's result report (the proxy's `POST /internal/v1/results`) as
/// `Store::record_result` takes it, without the lease.
///
/// # Errors
///
/// [`Unmapped`] when the store has no kind for the outcome.
pub(crate) fn job_result(report: &ResultReport) -> Result<store::JobResult, Unmapped> {
    Ok(store::JobResult {
        outcome: store_result_kind(report.outcome)?,
        resource: report.resource.clone(),
        sha256: report.sha256.map(|digest| *digest.as_bytes()),
        length: report.length,
    })
}

#[cfg(test)]
mod tests {
    use stratum_node_core::{
        ApplicationState, GrantState, InstallationState, JobOutcome, JobState, KeyReason,
        LeaseState, WorkspaceMode, WorkspaceSlotState,
    };
    use stratum_store as store;
    use stratum_work_wire::proxy::{Outcome, ViewLeaseState};

    use super::{
        consent_combine, store_result_kind, store_workspace_mode, view_lease_state, ToWire,
    };

    /// Every store variant converts to the node-core value of the same
    /// name, and the two sides have the same number of variants, so a
    /// variant added to either side fails here.
    fn same_names<S, W>(store_side: &[S], wire_side: &[W])
    where
        S: ToWire<Wire = W> + std::fmt::Debug,
        W: PartialEq + std::fmt::Debug + std::fmt::Display,
    {
        assert_eq!(
            store_side.len(),
            wire_side.len(),
            "both sides have every variant"
        );
        for value in store_side {
            let wire = value.to_wire().expect("every stored variant converts");
            assert!(wire_side.contains(&wire), "{value:?} → {wire}");
        }
    }

    #[test]
    fn every_store_state_converts_by_name_and_both_sides_have_the_same_variants() {
        same_names(
            &[
                store::ApplicationState::Approved,
                store::ApplicationState::Withdrawn,
                store::ApplicationState::Disabled,
            ],
            ApplicationState::ALL,
        );
        same_names(
            &[
                store::InstallationState::PendingConsent,
                store::InstallationState::Active,
                store::InstallationState::Withdrawn,
                store::InstallationState::Removed,
            ],
            InstallationState::ALL,
        );
        same_names(
            &[
                store::GrantState::Offered,
                store::GrantState::Consented,
                store::GrantState::Withdrawn,
                store::GrantState::CleanupReported,
            ],
            GrantState::ALL,
        );
        same_names(
            &[
                store::WorkspaceMode::None,
                store::WorkspaceMode::Read,
                store::WorkspaceMode::Write,
            ],
            &WorkspaceMode::ALL,
        );
        same_names(&store::SlotState::ALL, WorkspaceSlotState::ALL);
        same_names(&store::JobState::ALL, JobState::ALL);
        same_names(&store::LeaseState::ALL, LeaseState::ALL);
        same_names(
            &[
                store::KeyDisableReason::Suspension,
                store::KeyDisableReason::Application,
                store::KeyDisableReason::Withdrawal,
                store::KeyDisableReason::Restore,
            ],
            KeyReason::ALL,
        );
    }

    #[test]
    fn names_round_trip_where_the_store_keeps_them() {
        for state in store::JobState::ALL {
            assert_eq!(state.to_wire().expect("job").as_str(), state.as_str());
        }
        for mode in WorkspaceMode::ALL {
            let stored = store_workspace_mode(mode).expect("every request mode is stored");
            assert_eq!(stored.to_wire().expect("back"), mode);
        }
    }

    #[test]
    fn result_kinds_map_to_outcomes_both_ways() {
        let outcomes = [
            Outcome::Created,
            Outcome::Existing,
            Outcome::Conflict,
            Outcome::InsufficientStorage,
            Outcome::NotGranted,
        ];
        assert_eq!(outcomes.len(), store::ResultKind::REPORTED.len());
        for outcome in outcomes {
            let kind = store_result_kind(outcome).expect("every reported outcome is stored");
            assert!(kind.is_reported());
            assert_eq!(kind.to_wire().expect("back"), JobOutcome::from(outcome));
        }
        for kind in store::ResultKind::ALL {
            let wire = kind
                .to_wire()
                .expect("every stored outcome has a wire name");
            assert_eq!(
                wire.is_reportable(),
                kind.is_reported(),
                "{kind}: the controller's own outcomes are never reported by a job"
            );
        }
    }

    #[test]
    fn only_listed_lease_states_enter_the_view() {
        for state in store::LeaseState::ALL {
            let listed = view_lease_state(state);
            match state {
                store::LeaseState::Claimed
                | store::LeaseState::Started
                | store::LeaseState::Ended => {
                    assert_eq!(
                        serde_json::to_value(listed.expect("listed")).expect("name"),
                        serde_json::Value::from(state.as_str()),
                        "same name"
                    );
                }
                _ => assert!(listed.is_err(), "{state:?} is never in the view"),
            }
        }
        assert!(serde_json::from_value::<ViewLeaseState>("revoked".into()).is_err());
    }

    #[test]
    fn the_consent_combine_is_node_cores_hash_and_fails_closed() {
        let owner = stratum_node_core::NostrSecretKey::from_hex(&"11".repeat(32))
            .expect("key")
            .public();
        let app = stratum_node_core::NostrSecretKey::from_hex(&"22".repeat(32))
            .expect("key")
            .public();
        let grants: Vec<stratum_node_core::ContainerGrant> =
            serde_json::from_value(serde_json::json!([
                {"path": "data/", "modes": ["Read"], "operations": ["GET"]},
                {"path": "out/", "modes": ["Read", "Write"], "operations": ["GET", "PUT"]}
            ]))
            .expect("grants");
        let offered = stratum_node_core::render_offered(&app, &owner, &grants);
        let rows: Vec<store::GrantRecord> = offered
            .containers
            .iter()
            .map(|c| store::GrantRecord {
                container_path: c.path.as_str().to_owned(),
                offered_turtle: c.turtle.clone(),
                offered_sha256: *c.sha256.as_bytes(),
                state: store::GrantState::Offered,
                consented_at: None,
                withdrawn_at: None,
                cleanup_reported_at: None,
            })
            .collect();
        let presented = *offered.sha256.as_bytes();
        assert_eq!(consent_combine(&rows, &presented), presented, "matches");
        let mut broken = rows;
        broken[0].container_path = "/absolute/".to_owned();
        let refused = consent_combine(&broken, &presented);
        assert!(
            refused.iter().zip(presented).all(|(a, b)| *a != b),
            "differs in every byte"
        );
    }
}
