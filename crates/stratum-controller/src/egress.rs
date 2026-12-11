//! Approved egress for jobs (Step 4f, slice 3): the egress service's
//! tracker and the one place that works out what a lease may reach.
//!
//! # What a lease may reach
//!
//! [`lease_view`] is the only function that turns rows into the view the
//! egress service enforces. It starts from [`stratum_node_core::egress_offered`]
//! (the manifest's list, if the node's switch is on and the administrator
//! approved the class), narrows it to what the member consented to
//! ([`stratum_node_core::egress_in_force`]) and sets the lease's byte cap.
//! Nothing a request says is read: the consent was stored from the node's
//! own computation, the approval and the manifest are rows, and the switch
//! is the running configuration.
//!
//! The switch counts only if the node has an egress service to enforce it:
//! a node started without an egress socket offers no egress, so it never
//! lists a lease and never makes a member consent to a destination nothing
//! would serve.
//!
//! # The tracker
//!
//! One service at a time, as for the proxy: the newest boot identifier
//! wins and a replaced one is refused with 409 for the rest of the epoch
//! (up to [`REPLACED_REMEMBERED`] of them, beyond which a new identifier
//! is refused, so the bound fails closed). The service *holds* a lease when
//! the tracked boot's last poll, no more than
//! [`HOLD_FRESH_SECS`](stratum_work_wire::egress::HOLD_FRESH_SECS) ago,
//! reported its socket. A launch waits for that before the container is
//! created, so a job never starts with a mount whose socket does not exist.
//!
//! The poll is a plain request and answer once a second, not a long poll:
//! there is no revision to keep, and a change reaches the service within a
//! second. A lease dropped from the view (revoked, ended, narrowed) is
//! closed by the service at its next poll, and the service refuses every
//! tunnel after 300 s without an answer.

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use stratum_node_config::Config;
use stratum_node_core::{
    egress_in_force, egress_offered, EgressApproval, EgressDestination, EgressTerms, Manifest,
    UnixTime,
};
use stratum_store::{EgressLeaseInput, Store};
use stratum_work_wire::egress::{EgressLeaseView, EgressView, HOLD_FRESH_SECS, VIEW_FRESH_SECS};
use stratum_work_wire::lease::LeaseId;
use stratum_work_wire::BootId;
use tokio::sync::watch;

/// How many replaced service boot identifiers are remembered and refused;
/// beyond that a new identifier is refused rather than taking over.
pub(crate) const REPLACED_REMEMBERED: usize = 65_536;

/// A poll from a service that a newer one has replaced.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a newer egress service has taken over from this one")]
pub(crate) struct Replaced;

#[derive(Debug)]
struct Tracked {
    boot: BootId,
    last_poll: Duration,
    held: HashSet<LeaseId>,
}

#[derive(Debug, Default)]
struct State {
    tracked: Option<Tracked>,
    replaced: HashSet<BootId>,
}

/// The egress service's tracker, held in `App`.
#[derive(Debug)]
pub(crate) struct EgressTracker {
    configured: bool,
    state: Mutex<State>,
    /// Counts changes to what the tracked service holds; launches wait on it.
    acks: watch::Sender<u64>,
}

impl EgressTracker {
    /// A tracker for a node that has an egress socket, and so an egress
    /// service to enforce what it offers.
    pub(crate) fn with_service() -> Self {
        let mut tracker = Self::without_service();
        tracker.configured = true;
        tracker
    }

    /// A tracker for a node with no egress socket: it offers no egress.
    pub(crate) fn without_service() -> Self {
        Self {
            configured: false,
            state: Mutex::new(State::default()),
            acks: watch::channel(0).0,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the node has an egress socket, and so an egress service to
    /// enforce what it offers.
    pub(crate) fn is_configured(&self) -> bool {
        self.configured
    }

    /// Admits a poll: the newest boot takes over from the tracked one; a
    /// replaced boot is refused.
    ///
    /// # Errors
    ///
    /// [`Replaced`] for a boot a newer one replaced, or a new one beyond
    /// the remembered bound.
    pub(crate) fn admit(&self, boot: BootId, now: Duration) -> Result<(), Replaced> {
        let mut state = self.state();
        if state.tracked.as_ref().is_some_and(|t| t.boot == boot) {
            return Ok(());
        }
        if state.replaced.contains(&boot) || state.replaced.len() >= REPLACED_REMEMBERED {
            return Err(Replaced);
        }
        if let Some(old) = state.tracked.take() {
            state.replaced.insert(old.boot);
        }
        state.tracked = Some(Tracked {
            boot,
            last_poll: now,
            held: HashSet::new(),
        });
        drop(state);
        self.acks.send_modify(|n| *n = n.wrapping_add(1));
        Ok(())
    }

    /// Records what the tracked service reported holding at `now`.
    ///
    /// # Errors
    ///
    /// [`Replaced`] when another service took over since the poll was
    /// admitted: nothing is recorded.
    pub(crate) fn report(
        &self,
        boot: BootId,
        held: impl IntoIterator<Item = LeaseId>,
        now: Duration,
    ) -> Result<(), Replaced> {
        let mut state = self.state();
        match state.tracked.as_mut() {
            Some(tracked) if tracked.boot == boot => {
                tracked.last_poll = now;
                tracked.held = held.into_iter().collect();
            }
            _ => return Err(Replaced),
        }
        drop(state);
        self.acks.send_modify(|n| *n = n.wrapping_add(1));
        Ok(())
    }

    /// Whether the tracked service holds `lease`: its last poll, within
    /// [`HOLD_FRESH_SECS`], reported the lease's socket.
    pub(crate) fn holds(&self, lease: &LeaseId, now: Duration) -> bool {
        let state = self.state();
        state.tracked.as_ref().is_some_and(|tracked| {
            now.saturating_sub(tracked.last_poll) <= Duration::from_secs(HOLD_FRESH_SECS)
                && tracked.held.contains(lease)
        })
    }

    /// A receiver that changes whenever what the tracked service holds may
    /// have.
    pub(crate) fn acks(&self) -> watch::Receiver<u64> {
        self.acks.subscribe()
    }
}

/// What the node itself offers: the switch is on **and** an egress service
/// is configured to enforce it. In the shape of the administrator's
/// approval, so the two are applied by the same function.
pub(crate) fn node_egress(config: &Config, tracker: &EgressTracker) -> EgressApproval {
    EgressApproval {
        external: config.egress_external_enabled() && tracker.is_configured(),
    }
}

/// What an application could offer a member now: the manifest's list when
/// the node offers egress and the class is approved.
pub(crate) fn offered(
    manifest: &Manifest,
    approval: EgressApproval,
    node: EgressApproval,
) -> Vec<EgressDestination> {
    egress_offered(manifest.egress.as_ref(), approval, node)
}

/// The terms the node offers a member for `installation` of
/// `application`, computed from the manifest, the approval and the node's
/// switch: what a consent must have been shown.
pub(crate) fn terms_from(
    manifest: &Manifest,
    approval: EgressApproval,
    node: EgressApproval,
    installation: stratum_node_core::InstallationId,
    application: stratum_node_core::ApplicationId,
) -> EgressTerms {
    EgressTerms::new(
        installation,
        application,
        offered(manifest, approval, node),
        manifest
            .secrets
            .iter()
            .map(|secret| secret.name.clone())
            .collect(),
    )
}

/// The byte cap of a lease: the smaller of the manifest's ceiling and the
/// node's per-lease limit, and what the owner's day leaves, counting what
/// the lease itself has already carried.
pub(crate) fn byte_cap(
    manifest: &Manifest,
    config: &Config,
    bytes_so_far: u64,
    day_used: u64,
) -> u64 {
    let day_left = config
        .egress_bytes_per_tenant_day()
        .saturating_sub(day_used);
    let mut cap = config
        .egress_bytes_per_lease()
        .min(bytes_so_far.saturating_add(day_left));
    if let Some(ceiling) = manifest.egress.as_ref().and_then(|e| e.max_bytes) {
        cap = cap.min(ceiling);
    }
    cap
}

/// The egress view entry of one lease, or `None` when it may reach
/// nothing: the one function that turns rows into what the service
/// enforces.
pub(crate) fn lease_view(
    store: &Store,
    config: &Config,
    tracker: &EgressTracker,
    input: &EgressLeaseInput,
    now: UnixTime,
) -> Option<EgressLeaseView> {
    let manifest = crate::convert::manifest(&input.manifest_json).ok()?;
    let offered = offered(
        &manifest,
        EgressApproval {
            external: input.approved_external,
        },
        node_egress(config, tracker),
    );
    let destinations = egress_in_force(&offered, &input.consented);
    if destinations.is_empty() {
        return None;
    }
    let day = now.as_secs() / stratum_store::SECS_PER_DAY;
    let day_used = store.egress_day_bytes(input.owner, day).ok()?;
    let lease = input.lease.parse::<LeaseId>().ok()?;
    Some(EgressLeaseView {
        lease,
        expires_in_secs: input.deadline.as_secs().saturating_sub(now.as_secs()),
        destinations,
        max_bytes: byte_cap(&manifest, config, input.bytes_so_far, day_used),
    })
}

/// The view for every current lease with something to reach.
pub(crate) fn build_view(
    store: &Store,
    config: &Config,
    tracker: &EgressTracker,
    now: UnixTime,
) -> Result<EgressView, stratum_store::DatabaseError> {
    let inputs = store.egress_lease_inputs()?;
    let mut leases: Vec<EgressLeaseView> = inputs
        .iter()
        .filter_map(|input| lease_view(store, config, tracker, input, now))
        .collect();
    leases.sort_by(|a, b| a.lease.as_bytes().cmp(b.lease.as_bytes()));
    Ok(EgressView {
        fresh_secs: VIEW_FRESH_SECS,
        leases,
    })
}

/// Whether a claimed lease has egress to wait for: the launch's question.
pub(crate) fn lease_has_egress(
    store: &Store,
    config: &Config,
    tracker: &EgressTracker,
    lease: &str,
    now: UnixTime,
) -> bool {
    store
        .egress_lease_input(lease)
        .ok()
        .flatten()
        .and_then(|input| lease_view(store, config, tracker, &input, now))
        .is_some()
}
