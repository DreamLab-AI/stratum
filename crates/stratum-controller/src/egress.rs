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
//! wins and a replaced one is refused with 409 (the last
//! [`REPLACED_REMEMBERED`] of them are remembered; beyond that the oldest is
//! forgotten and an error is logged, so a crash-looping service cannot
//! turn egress off until the controller restarts). The service *holds* a lease when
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

use std::collections::{HashSet, VecDeque};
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
/// beyond that the oldest is forgotten, with an error in the log. (A
/// forgotten boot that came back would take over again, which needs a
/// replaced service to outlive this many restarts of its successors.)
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
    /// The replaced boots, oldest first: what is forgotten at the bound.
    order: VecDeque<BootId>,
}

/// The egress service's tracker, held in `App`.
#[derive(Debug)]
pub(crate) struct EgressTracker {
    configured: bool,
    /// How many replaced boots are remembered.
    replaced_bound: usize,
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

    /// The same tracker remembering `bound` replaced boots, for a test.
    #[cfg(test)]
    fn with_replaced_bound(mut self, bound: usize) -> Self {
        self.replaced_bound = bound;
        self
    }

    /// A tracker for a node with no egress socket: it offers no egress.
    pub(crate) fn without_service() -> Self {
        Self {
            configured: false,
            replaced_bound: REPLACED_REMEMBERED,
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
        if state.replaced.contains(&boot) {
            return Err(Replaced);
        }
        if let Some(old) = state.tracked.take() {
            if state.replaced.insert(old.boot) {
                state.order.push_back(old.boot);
            }
            while state.order.len() > self.replaced_bound {
                if let Some(forgotten) = state.order.pop_front() {
                    state.replaced.remove(&forgotten);
                    tracing::error!(
                        remembered = self.replaced_bound,
                        "the egress service has restarted more often than the controller remembers: the oldest replaced boot is forgotten (is the service crash-looping?)"
                    );
                }
            }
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
        carried: input.bytes_so_far,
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

#[cfg(test)]
mod tests {
    use super::*;
    use stratum_node_config::{preview, schema, Change};
    use stratum_node_core::{DidNostr, EgressDestination, ManifestEgress};

    fn config(changes: &[Change]) -> Config {
        preview(&schema().seed_text(), changes)
            .expect("a preview")
            .into_document()
            .expect("a valid configuration")
            .config()
            .clone()
    }

    fn switched_on() -> Config {
        config(&[Change::new("egress.external_enabled", true)])
    }

    const YES: EgressApproval = EgressApproval { external: true };
    const NO: EgressApproval = EgressApproval { external: false };

    fn dest(host: &str) -> EgressDestination {
        EgressDestination::new(host, 443).expect("a destination")
    }

    fn manifest(max_bytes: Option<u64>) -> Manifest {
        let value = serde_json::json!({
            "name": "report",
            "version": "1.0.0",
            "image_id": format!("sha256:{}", "ab".repeat(32)),
            "profile": "job",
            "containers": [
                {"path": "reports/", "modes": ["Read"], "operations": ["GET"]}
            ],
            "workspace": "none",
            "max_body_bytes": 65536,
            "egress": {"external": [{"host": "a.example.org", "port": 443},
                                    {"host": "b.example.org", "port": 443}]}
        });
        let mut manifest: Manifest = serde_json::from_value(value).expect("a manifest");
        manifest.egress = Some(ManifestEgress {
            external: vec![dest("a.example.org"), dest("b.example.org")],
            max_bytes,
        });
        manifest
    }

    fn input(
        approval: EgressApproval,
        consented: Vec<EgressDestination>,
        so_far: u64,
    ) -> EgressLeaseInput {
        EgressLeaseInput {
            lease: "01".repeat(16),
            installation: "02".repeat(16),
            application: "03".repeat(16),
            owner: DidNostr::from_hex(
                "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
            )
            .expect("a DID"),
            deadline: UnixTime::from_secs(1_000),
            manifest_json: serde_json::to_string(&manifest(None)).expect("json"),
            approved_external: approval.external,
            consented,
            bytes_so_far: so_far,
        }
    }

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().expect("a directory");
        let store = Store::open(dir.path().join("stratum.db")).expect("a store");
        (dir, store)
    }

    /// SJ85: what a lease may reach is the manifest's list, the approval,
    /// the node's switch and the service, and the consented set, and never
    /// wider than any one of them.
    #[test]
    fn sj85_the_view_is_the_intersection_of_the_four() {
        let (_dir, store) = store();
        let on = switched_on();
        let off = config(&[]);
        let with_service = EgressTracker::with_service();
        let without_service = EgressTracker::without_service();
        let now = UnixTime::from_secs(900);
        let both = vec![dest("a.example.org"), dest("b.example.org")];
        let listed = |config: &Config, tracker: &EgressTracker, input: &EgressLeaseInput| {
            lease_view(&store, config, tracker, input, now)
                .map(|view| view.destinations)
                .unwrap_or_default()
        };

        assert_eq!(
            listed(&on, &with_service, &input(YES, both.clone(), 0)),
            both
        );
        // Each of the four, alone, empties it.
        assert!(
            listed(&off, &with_service, &input(YES, both.clone(), 0)).is_empty(),
            "the switch"
        );
        assert!(
            listed(&on, &without_service, &input(YES, both.clone(), 0)).is_empty(),
            "no service to enforce it"
        );
        assert!(
            listed(&on, &with_service, &input(NO, both.clone(), 0)).is_empty(),
            "the approval"
        );
        assert!(
            listed(&on, &with_service, &input(YES, Vec::new(), 0)).is_empty(),
            "the consent"
        );
        // The consent narrows, and a destination consented to that the
        // manifest does not list is not in force.
        assert_eq!(
            listed(
                &on,
                &with_service,
                &input(YES, vec![dest("a.example.org")], 0)
            ),
            vec![dest("a.example.org")]
        );
        assert!(
            listed(
                &on,
                &with_service,
                &input(YES, vec![dest("c.example.org")], 0)
            )
            .is_empty(),
            "not in the manifest"
        );
        // The entry carries the seconds left and what was already carried,
        // and no secret of any kind.
        let view =
            lease_view(&store, &on, &with_service, &input(YES, both, 700), now).expect("a view");
        assert_eq!(view.expires_in_secs, 100);
        assert_eq!(view.carried, 700);
        assert!(!format!("{view:?}").to_lowercase().contains("secret"));
        // A lease past its deadline is listed with no time left.
        let late = lease_view(
            &store,
            &on,
            &with_service,
            &input(YES, vec![dest("a.example.org")], 0),
            UnixTime::from_secs(2_000),
        )
        .expect("a view");
        assert_eq!(late.expires_in_secs, 0);
    }

    /// SJ93: the cap is the smallest of the manifest's ceiling, the node's
    /// per-lease limit and the day's remainder (counting what the lease
    /// already carried), and 0 when the day is spent.
    #[test]
    fn sj93_the_byte_cap_is_the_smallest_of_the_three_and_the_days_remainder() {
        let config = config(&[
            Change::new("limits.egress_bytes_per_lease", 1000),
            Change::new("limits.egress_bytes_per_tenant_day", 5000),
        ]);
        // Per-lease limit alone.
        assert_eq!(byte_cap(&manifest(None), &config, 0, 0), 1000);
        // The manifest asks for less, or for more.
        assert_eq!(byte_cap(&manifest(Some(400)), &config, 0, 0), 400);
        assert_eq!(byte_cap(&manifest(Some(9000)), &config, 0, 0), 1000);
        // The day has 300 left: the lease may carry 300 more than it has.
        assert_eq!(byte_cap(&manifest(None), &config, 100, 4700), 400);
        // The day is spent: the lease's cap is what it already carried.
        assert_eq!(byte_cap(&manifest(None), &config, 100, 5000), 100);
        assert_eq!(byte_cap(&manifest(None), &config, 0, 6000), 0);
        // Never above the per-lease limit.
        assert_eq!(byte_cap(&manifest(None), &config, 900, 0), 1000);
    }

    fn boot(n: u8) -> BootId {
        BootId::from_bytes([n; 16])
    }

    fn lease(n: u8) -> LeaseId {
        LeaseId::from_bytes([n; 16])
    }

    /// SJ96: the newest boot wins and a replaced one is refused, including
    /// one that comes back; a lease is held only while the tracked boot's
    /// last poll is under ten seconds old and reported its socket.
    #[test]
    fn sj96_the_newest_service_wins_and_a_stale_one_holds_nothing() {
        let tracker = EgressTracker::with_service();
        let t = |secs: u64| Duration::from_secs(secs);
        assert!(!tracker.holds(&lease(1), t(0)), "nothing before any poll");

        tracker.admit(boot(1), t(0)).expect("the first boot");
        tracker.report(boot(1), [lease(1)], t(0)).expect("tracked");
        assert!(tracker.holds(&lease(1), t(5)));
        assert!(!tracker.holds(&lease(2), t(5)), "only what was reported");
        assert!(tracker.holds(&lease(1), t(10)), "ten seconds old is fresh");
        assert!(!tracker.holds(&lease(1), t(11)), "eleven seconds is not");

        // A newer boot takes over; the old one is refused, and so is a
        // report it still had in flight. The new boot holds nothing until
        // it reports.
        tracker.admit(boot(2), t(20)).expect("a newer boot");
        assert!(!tracker.holds(&lease(1), t(20)));
        assert_eq!(tracker.admit(boot(1), t(21)), Err(Replaced));
        assert_eq!(tracker.report(boot(1), [lease(1)], t(21)), Err(Replaced));
        assert!(
            !tracker.holds(&lease(1), t(21)),
            "a refused report records nothing"
        );
        tracker
            .report(boot(2), [lease(1), lease(3)], t(22))
            .expect("tracked");
        assert!(tracker.holds(&lease(3), t(22)));
        // The replaced boot stays refused for the rest of the epoch, and a
        // boot never seen takes over again.
        assert_eq!(tracker.admit(boot(1), t(30)), Err(Replaced));
        tracker.admit(boot(3), t(31)).expect("a newer boot again");
        assert_eq!(tracker.admit(boot(2), t(32)), Err(Replaced));
    }

    /// SJ126: the bound on replaced boots does not turn egress off: past
    /// it the oldest is forgotten and a new service still takes over.
    #[test]
    fn sj126_a_crash_looping_service_does_not_turn_egress_off() {
        let tracker = EgressTracker::with_service().with_replaced_bound(4);
        let t = Duration::from_secs;
        for n in 1..=20u8 {
            tracker
                .admit(boot(n), t(u64::from(n)))
                .expect("a new boot takes over, however many came before");
            tracker
                .report(boot(n), [lease(1)], t(u64::from(n)))
                .expect("tracked");
            assert!(tracker.holds(&lease(1), t(u64::from(n))), "boot {n}");
        }
        // The newest of the replaced are still refused; the oldest are
        // forgotten.
        assert_eq!(tracker.admit(boot(19), t(30)), Err(Replaced));
        assert_eq!(tracker.admit(boot(16), t(30)), Err(Replaced));
        assert_eq!(tracker.state().replaced.len(), 4, "bounded");
        assert_eq!(tracker.state().order.len(), 4, "bounded");
    }

    /// A node without an egress socket offers no egress, whatever the
    /// switch says.
    #[test]
    fn a_node_without_a_service_offers_nothing() {
        let on = switched_on();
        assert!(node_egress(&on, &EgressTracker::with_service()).external);
        assert!(!node_egress(&on, &EgressTracker::without_service()).external);
        assert!(!node_egress(&config(&[]), &EgressTracker::with_service()).external);
    }
}
