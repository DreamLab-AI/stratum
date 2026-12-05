//! The proxy's lease view tracker (Step 3b-2): one proxy, newest wins, a
//! per-epoch revision, "the proxy holds the lease", and enforcement by
//! proxy poll with the 310 s fallback. It follows `directory.rs`'s pattern
//! for the gate and is a separate module (plan §1: no refactor of
//! `directory.rs`).
//!
//! # Revisions
//!
//! The revision is a publication counter, held in memory and starting at 1
//! in each epoch. It is raised **after** every committed change the proxy
//! must see (a claim, a start, an end, an expiry, and every revocation the
//! work engine is woken for), or inside the committing transaction while
//! `Core` is held. An answer reads the revision **first**, releases this
//! tracker's lock, and only then takes `Core` to read the store. So an
//! answer at revision `r` was built from a store read made after `r` was
//! published, and holds at least everything committed before `r` was
//! published. This tracker's mutex is a leaf: `Core` is never taken while
//! it is held.
//!
//! A revision used as a floor is always one published after the change it
//! must cover: [`ProxyView::rev`] publishes a new revision and returns it;
//! [`ProxyView::publish_listing`] publishes the revision that first lists a
//! new lease.
//!
//! # Holding a lease
//!
//! The proxy creates a lease's socket before it sends the poll that reports
//! the revision listing it (contract revision 2). The proxy **holds** lease
//! `L` when the tracked proxy boot, in this epoch, has reported an applied
//! revision at or above the one [`publish_listing`](ProxyView::publish_listing)
//! recorded for `L`. Only the tracked boot's own reports count, and a
//! takeover starts the new boot from nothing; the replaced-proxy window of
//! enforcement does not apply here, so a restarted proxy unblocks launches
//! as soon as it has polled twice.
//!
//! # One proxy
//!
//! The newest boot identifier wins, as for the gate: a boot identifier
//! never seen takes over at once, the one it replaced (and every earlier
//! one) is refused for the rest of the epoch, including a parked poll of
//! its, which the takeover wakes. Up to [`REPLACED_PROXIES_REMEMBERED`]
//! replaced identifiers are remembered; beyond that a new identifier is
//! refused, so the bound fails closed.
//!
//! # Enforcement
//!
//! A scope dropped from the view at or before revision `floor` is
//! `enforced` once the proxy has polled, in this epoch, holding a revision
//! at or after `floor`, or once [`ENFORCEMENT_FALLBACK`] (310 s) has passed
//! since the later of this start and the last lease answer sent, with no
//! answer being built (an admitted poll holds the fallback off until its
//! answer is recorded as sent, as for the gate).
//!
//! After a takeover the replaced proxy's lease may still run for 310 s
//! after the last answer sent to it; until then polls do not raise what
//! counts as acknowledged (the floor stays at what was acknowledged when
//! the window opened). **After a controller restart the same window is open
//! from the start**: the previous process may have replaced a proxy whose
//! lease still runs, and nothing about it survives the restart. So nothing
//! counts as enforced by a poll until 310 s after start, and a restart
//! never shortens the replaced-proxy interval.
//!
//! # Reachability
//!
//! The proxy is reachable while a poll from it is parked, or one was
//! answered within the last [`REACHABLE_WITHIN`] (35 s).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use stratum_node_core::{DidNostr, Enforcement};
use stratum_work_wire::lease::LeaseId;
use stratum_work_wire::proxy::FALLBACK_SECS;
use stratum_work_wire::{BootId, Epoch};
use tokio::sync::watch;

/// How long after the later of the start and the last lease answer sent a
/// scope counts as enforced by the proxy: 310 s. The proxy's view runs
/// 300 s from the sending of the poll an answer replies to; 10 s more allow
/// for the two clocks running at different rates. It is also how long
/// after the last answer sent to a replaced proxy (and after a controller
/// start) polls do not raise what counts as acknowledged.
pub(crate) const ENFORCEMENT_FALLBACK: Duration = Duration::from_secs(FALLBACK_SECS);

/// How recently an answer must have been sent for the proxy to count as
/// reachable when no poll of its is parked: 35 s (a 30 s long poll plus
/// room for the reconnect).
pub(crate) const REACHABLE_WITHIN: Duration = Duration::from_secs(35);

/// How many replaced proxy boot identifiers one epoch remembers and
/// refuses; beyond that a new identifier is refused rather than taking
/// over, so the bound fails closed.
pub(crate) const REPLACED_PROXIES_REMEMBERED: usize = 65_536;

/// A poll from a proxy that a newer proxy has replaced.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a newer proxy has taken over from this one")]
pub(crate) struct Replaced;

/// What one poll reports, before it is admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProxyReport {
    /// The proxy's boot identifier.
    pub(crate) boot: BootId,
    /// The revision it holds in **this** epoch, if it named this epoch.
    pub(crate) applied: Option<u64>,
    /// Its cumulative `pod_auth_refused` count.
    pub(crate) pod_auth_refused: u64,
}

/// The tracked proxy.
#[derive(Debug)]
struct Tracked {
    boot: BootId,
    /// When it was last sent an answer.
    last_answer: Option<Duration>,
    /// The highest revision it reported holding in this epoch.
    applied: Option<u64>,
    /// Its last reported `pod_auth_refused` count.
    pod_auth_refused: u64,
}

/// The revision that first listed a suspension's revocations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SuspensionFloor {
    generation: u64,
    suspension: u64,
    rev: u64,
}

#[derive(Debug)]
struct State {
    /// The latest published revision.
    rev: u64,
    /// The revision published after each lease's claim committed.
    listed: HashMap<LeaseId, u64>,
    /// The floor of each member's current suspension, recorded once.
    suspensions: HashMap<DidNostr, SuspensionFloor>,
    /// When the last answer was sent, to any proxy.
    last_answer: Option<Duration>,
    /// Admitted polls whose answer is neither sent nor abandoned.
    pending: usize,
    tracked: Option<Tracked>,
    replaced: HashSet<BootId>,
    /// The latest answer sent to any replaced proxy; the start itself after
    /// a restart.
    replaced_answer: Option<Duration>,
    /// The highest revision the tracked proxies reported in this epoch.
    acknowledged: Option<u64>,
    /// What counted as acknowledged when the open window began.
    floor: Option<u64>,
}

impl State {
    fn window_open(&self, now: Duration) -> bool {
        self.replaced_answer
            .is_some_and(|at| now.saturating_sub(at) < ENFORCEMENT_FALLBACK)
    }

    fn effective_acknowledged(&self, now: Duration) -> Option<u64> {
        if self.window_open(now) {
            self.floor
        } else {
            self.acknowledged
        }
    }

    fn take_over(&mut self, boot: BootId, now: Duration) {
        if let Some(old) = self.tracked.take() {
            if !self.window_open(now) {
                self.floor = self.acknowledged;
            }
            if let Some(at) = old.last_answer {
                self.replaced_answer = Some(self.replaced_answer.map_or(at, |seen| seen.max(at)));
            }
            self.replaced.insert(old.boot);
        }
        self.tracked = Some(Tracked {
            boot,
            last_answer: None,
            applied: None,
            pod_auth_refused: 0,
        });
    }

    fn is_tracked(&self, boot: BootId) -> bool {
        self.tracked.as_ref().is_some_and(|t| t.boot == boot)
    }
}

/// The lease view tracker held in `App::proxy_view`.
#[derive(Debug)]
pub(crate) struct ProxyView {
    epoch: Epoch,
    started: Duration,
    state: Mutex<State>,
    /// The latest published revision; parked polls wait on it.
    revs: watch::Sender<u64>,
    /// Counts changes to what the tracked proxy holds; launches wait on it.
    acks: watch::Sender<u64>,
    /// Counts takeovers; a change wakes a replaced proxy's parked poll.
    takeovers: watch::Sender<u64>,
    /// Polls parked now.
    parked: AtomicUsize,
}

/// A poll counted as parked while this lives.
#[derive(Debug)]
pub(crate) struct Parked<'a>(&'a AtomicUsize);

impl Drop for Parked<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// An admitted poll from the tracked proxy. Until it is answered it holds
/// the enforcement fallback off; dropping it unanswered releases that.
#[derive(Debug)]
pub(crate) struct ProxyVisit<'a> {
    view: &'a ProxyView,
    boot: BootId,
    takeovers: watch::Receiver<u64>,
    settled: bool,
}

impl ProxyVisit<'_> {
    /// Records that an answer is being sent at `now`, the last step before
    /// its bytes go out.
    ///
    /// # Errors
    ///
    /// [`Replaced`] when another proxy took over since the poll was
    /// admitted; nothing is recorded and no answer may be sent.
    pub(crate) fn answered(mut self, now: Duration) -> Result<(), Replaced> {
        let mut state = self.view.state();
        self.settled = true;
        state.pending = state.pending.saturating_sub(1);
        let Some(tracked) = state.tracked.as_mut().filter(|t| t.boot == self.boot) else {
            return Err(Replaced);
        };
        tracked.last_answer = Some(now);
        state.last_answer = Some(now);
        Ok(())
    }

    /// Resolves when another proxy takes over after this poll was admitted.
    pub(crate) async fn replaced(&mut self) {
        if self.takeovers.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

impl Drop for ProxyVisit<'_> {
    fn drop(&mut self) {
        if !self.settled {
            let mut state = self.view.state();
            state.pending = state.pending.saturating_sub(1);
        }
    }
}

impl ProxyView {
    /// A tracker for a process that drew `epoch` at start and started at
    /// `started` on the controller's monotonic clock.
    pub(crate) fn new(epoch: Epoch, started: Duration) -> Self {
        Self {
            epoch,
            started,
            state: Mutex::new(State {
                rev: 1,
                listed: HashMap::new(),
                suspensions: HashMap::new(),
                last_answer: None,
                pending: 0,
                tracked: None,
                replaced: HashSet::new(),
                replaced_answer: Some(started),
                acknowledged: None,
                floor: None,
            }),
            revs: watch::Sender::new(1),
            acks: watch::Sender::new(0),
            takeovers: watch::Sender::new(0),
            parked: AtomicUsize::new(0),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// This start's epoch: a proxy holding another epoch gets the whole
    /// view at once.
    pub(crate) fn epoch(&self) -> Epoch {
        self.epoch
    }

    fn publish_locked(&self, state: &mut State) -> u64 {
        state.rev = state.rev.saturating_add(1);
        self.revs.send_replace(state.rev);
        state.rev
    }

    /// Publishes a new revision and returns it: a floor for every change
    /// committed before this call (or inside the transaction that holds
    /// `Core` while calling it). Every answer at or above the returned
    /// revision is built from a store read made after this call. Parked
    /// polls are woken.
    pub(crate) fn rev(&self) -> u64 {
        let mut state = self.state();
        self.publish_locked(&mut state)
    }

    /// The latest published revision, without publishing: what an answer
    /// carries. Read it before reading the store.
    pub(crate) fn current_rev(&self) -> u64 {
        self.state().rev
    }

    /// Announces a committed change the proxy must see (a start, an end, an
    /// expiry, a revocation); wakes parked polls.
    pub(crate) fn nudge(&self) {
        let _ = self.rev();
    }

    /// Announces the committed claim of `lease` and records the revision
    /// that first lists it; the proxy holds the lease once it reports that
    /// revision. Returns it.
    pub(crate) fn publish_listing(&self, lease: LeaseId) -> u64 {
        let mut state = self.state();
        let rev = self.publish_locked(&mut state);
        state.listed.insert(lease, rev);
        rev
    }

    /// Forgets the listing of `lease` once it is no longer current.
    pub(crate) fn forget_listing(&self, lease: &LeaseId) {
        self.state().listed.remove(lease);
    }

    /// Whether the tracked proxy holds `lease`: it reported, in this epoch,
    /// an applied revision at or above the one that first listed it.
    pub(crate) fn holds(&self, lease: &LeaseId) -> bool {
        let state = self.state();
        let Some(listed) = state.listed.get(lease) else {
            return false;
        };
        state
            .tracked
            .as_ref()
            .and_then(|t| t.applied)
            .is_some_and(|applied| applied >= *listed)
    }

    /// A receiver that changes whenever what the tracked proxy holds may
    /// have changed (a report raised its applied revision, or a takeover).
    pub(crate) fn acks(&self) -> watch::Receiver<u64> {
        self.acks.subscribe()
    }

    /// A receiver of the published revision.
    pub(crate) fn subscribe(&self) -> watch::Receiver<u64> {
        self.revs.subscribe()
    }

    /// Counts a long poll as parked until the guard is dropped.
    pub(crate) fn park(&self) -> Parked<'_> {
        self.parked.fetch_add(1, Ordering::SeqCst);
        Parked(&self.parked)
    }

    /// Admits or refuses one poll at monotonic time `now`, recording what
    /// it reports in the same step.
    ///
    /// # Errors
    ///
    /// [`Replaced`] for a replaced boot identifier, and for a new one once
    /// [`REPLACED_PROXIES_REMEMBERED`] proxies have been replaced.
    pub(crate) fn visit(
        &self,
        report: ProxyReport,
        now: Duration,
    ) -> Result<ProxyVisit<'_>, Replaced> {
        let mut state = self.state();
        if state.replaced.contains(&report.boot) {
            return Err(Replaced);
        }
        let mut changed = false;
        if !state.is_tracked(report.boot) {
            if state.tracked.is_some() && state.replaced.len() >= REPLACED_PROXIES_REMEMBERED {
                tracing::error!(
                    remembered = REPLACED_PROXIES_REMEMBERED,
                    "a new proxy was refused: this epoch has replaced the most proxies it remembers; restart the controller"
                );
                return Err(Replaced);
            }
            state.take_over(report.boot, now);
            self.takeovers
                .send_modify(|count| *count = count.wrapping_add(1));
            changed = true;
        }
        if let Some(tracked) = state.tracked.as_mut() {
            tracked.pod_auth_refused = report.pod_auth_refused;
            if let Some(rev) = report.applied {
                if tracked.applied.is_none_or(|seen| rev > seen) {
                    tracked.applied = Some(rev);
                    changed = true;
                }
            }
        }
        if let Some(rev) = report.applied {
            state.acknowledged = Some(state.acknowledged.map_or(rev, |seen| seen.max(rev)));
        }
        state.pending = state.pending.saturating_add(1);
        drop(state);
        if changed {
            self.acks
                .send_modify(|count| *count = count.wrapping_add(1));
        }
        Ok(ProxyVisit {
            view: self,
            boot: report.boot,
            takeovers: self.takeovers.subscribe(),
            settled: false,
        })
    }

    /// The proxy's part of an enforcement whose scope was dropped at or
    /// before revision `floor_rev`, at monotonic time `now`. See the module
    /// documentation.
    pub(crate) fn enforcement(&self, floor_rev: u64, now: Duration) -> Enforcement {
        let state = self.state();
        let acknowledged = state
            .effective_acknowledged(now)
            .is_some_and(|rev| rev >= floor_rev);
        let since = state
            .last_answer
            .map_or(self.started, |at| at.max(self.started));
        let fallback = state.pending == 0 && now.saturating_sub(since) >= ENFORCEMENT_FALLBACK;
        if acknowledged || fallback {
            Enforcement::Enforced
        } else {
            Enforcement::Enforcing
        }
    }

    /// The floor of `owner`'s suspension `(generation, suspension)`:
    /// recorded, by publishing a new revision, the first time it is asked
    /// for in this process, and the same value after. Call it only once the
    /// suspension is committed (the member reads `suspended`), so the
    /// revision is published after the transaction that revoked the
    /// member's leases.
    pub(crate) fn suspension_floor(
        &self,
        owner: DidNostr,
        generation: u64,
        suspension: u64,
    ) -> u64 {
        let mut state = self.state();
        if let Some(floor) = state
            .suspensions
            .get(&owner)
            .filter(|f| f.generation == generation && f.suspension == suspension)
        {
            return floor.rev;
        }
        let rev = self.publish_locked(&mut state);
        state.suspensions.insert(
            owner,
            SuspensionFloor {
                generation,
                suspension,
                rev,
            },
        );
        rev
    }

    /// Whether the proxy is reachable at monotonic time `now`: a poll of the
    /// tracked proxy is parked, or one was answered within
    /// [`REACHABLE_WITHIN`].
    pub(crate) fn reachable(&self, now: Duration) -> bool {
        if self.parked.load(Ordering::SeqCst) > 0 {
            return true;
        }
        self.state()
            .tracked
            .as_ref()
            .and_then(|t| t.last_answer)
            .is_some_and(|at| now.saturating_sub(at) <= REACHABLE_WITHIN)
    }

    /// The tracked proxy's last reported cumulative `pod_auth_refused`
    /// count; `None` until a proxy has polled in this process.
    pub(crate) fn pod_auth_refused(&self) -> Option<u64> {
        self.state().tracked.as_ref().map(|t| t.pod_auth_refused)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use stratum_node_core::{Enforcement, NostrSecretKey};
    use stratum_work_wire::lease::LeaseId;
    use stratum_work_wire::{BootId, Epoch};

    use super::{ProxyReport, ProxyView, Replaced, ENFORCEMENT_FALLBACK};

    fn at(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    fn boot(byte: u8) -> BootId {
        BootId::from_bytes([byte; 16])
    }

    fn view() -> ProxyView {
        ProxyView::new(Epoch::from_bytes([9; 16]), at(1_000))
    }

    fn report(byte: u8, applied: Option<u64>) -> ProxyReport {
        ProxyReport {
            boot: boot(byte),
            applied,
            pod_auth_refused: 0,
        }
    }

    /// One poll from `byte` holding `applied`, answered at `now`.
    fn poll(view: &ProxyView, byte: u8, applied: Option<u64>, now: Duration) {
        view.visit(report(byte, applied), now)
            .expect("admitted")
            .answered(now)
            .expect("answered");
    }

    #[test]
    fn e3b_12_the_newest_boot_wins_and_the_replaced_one_is_refused() {
        let view = view();
        poll(&view, 1, None, at(1_001));
        poll(&view, 2, None, at(1_002));
        assert_eq!(
            view.visit(report(1, None), at(1_003)).map(|_| ()),
            Err(Replaced),
            "the replaced boot is refused"
        );
        poll(&view, 2, None, at(1_004));
        poll(&view, 3, None, at(1_005));
        assert!(view.visit(report(2, None), at(1_006)).is_err());
        assert!(view.visit(report(1, None), at(1_006)).is_err());
    }

    #[test]
    fn e3b_12_a_takeover_refuses_an_answer_to_the_replaced_poll() {
        let view = view();
        let visit = view.visit(report(1, None), at(1_001)).expect("admitted");
        poll(&view, 2, None, at(1_002));
        assert_eq!(visit.answered(at(1_003)), Err(Replaced));
    }

    #[test]
    fn e3b_12_the_proxy_holds_a_lease_once_the_tracked_boot_reports_its_listing() {
        let view = view();
        let lease = LeaseId::from_bytes([7; 16]);
        poll(&view, 1, None, at(1_001));
        let listed = view.publish_listing(lease);
        assert!(!view.holds(&lease), "not before a poll reports it");
        poll(&view, 1, Some(listed - 1), at(1_002));
        assert!(!view.holds(&lease), "an earlier revision does not hold it");
        poll(&view, 1, Some(listed), at(1_003));
        assert!(view.holds(&lease));

        // A takeover starts the new boot from nothing; its own report counts
        // at once, without waiting out the replaced proxy's window.
        poll(&view, 2, None, at(1_004));
        assert!(!view.holds(&lease), "the new proxy has not bound it yet");
        poll(&view, 2, Some(listed), at(1_005));
        assert!(view.holds(&lease));
        view.forget_listing(&lease);
        assert!(!view.holds(&lease));
    }

    #[test]
    fn e3b_12_after_a_restart_no_poll_counts_until_310_s_after_start() {
        let view = view();
        let floor = view.rev();
        poll(&view, 1, None, at(1_001));
        poll(&view, 1, Some(floor), at(1_002));
        assert_eq!(
            view.enforcement(floor, at(1_002)),
            Enforcement::Enforcing,
            "a poll right after the start does not count"
        );
        poll(&view, 1, Some(floor), at(1_309));
        assert_eq!(view.enforcement(floor, at(1_309)), Enforcement::Enforcing);
        poll(&view, 1, Some(floor), at(1_310));
        assert_eq!(
            view.enforcement(floor, at(1_310)),
            Enforcement::Enforced,
            "the acknowledgement counts once the start's window has passed"
        );
    }

    #[test]
    fn e3b_12_a_replaced_proxys_window_holds_acknowledgement_back() {
        let view = view();
        // Past the start's window.
        poll(&view, 1, None, at(1_400));
        let early = view.rev();
        poll(&view, 1, Some(early), at(1_401));
        assert_eq!(view.enforcement(early, at(1_401)), Enforcement::Enforced);

        let late = view.rev();
        poll(&view, 2, None, at(1_500));
        poll(&view, 2, Some(late), at(1_501));
        assert_eq!(
            view.enforcement(late, at(1_501)),
            Enforcement::Enforcing,
            "boot 1's last answer at 1401 may still be live until 1711"
        );
        assert_eq!(
            view.enforcement(early, at(1_501)),
            Enforcement::Enforced,
            "what was acknowledged before the takeover stays enforced"
        );
        assert_eq!(view.enforcement(late, at(1_710)), Enforcement::Enforcing);
        assert_eq!(view.enforcement(late, at(1_711)), Enforcement::Enforced);
    }

    #[test]
    fn e3b_12_the_fallback_counts_from_the_last_answer_and_a_pending_poll_holds_it_off() {
        let view = view();
        let floor = view.rev();
        assert_eq!(view.enforcement(floor, at(1_309)), Enforcement::Enforcing);
        assert_eq!(
            view.enforcement(floor, at(1_000) + ENFORCEMENT_FALLBACK),
            Enforcement::Enforced,
            "no proxy has polled: 310 s after the start"
        );
        poll(&view, 1, None, at(1_400));
        assert_eq!(view.enforcement(floor, at(1_709)), Enforcement::Enforcing);
        assert_eq!(view.enforcement(floor, at(1_710)), Enforcement::Enforced);
        let pending = view.visit(report(1, None), at(1_800)).expect("admitted");
        assert_eq!(
            view.enforcement(floor, at(2_200)),
            Enforcement::Enforcing,
            "an answer being built holds the fallback off"
        );
        drop(pending);
        assert_eq!(view.enforcement(floor, at(2_200)), Enforcement::Enforced);
    }

    #[test]
    fn rev_publishes_and_a_suspension_floor_is_recorded_once() {
        let view = view();
        let first = view.rev();
        assert_eq!(view.current_rev(), first);
        assert!(view.rev() > first);
        let owner = NostrSecretKey::from_hex(&"11".repeat(32))
            .expect("key")
            .public();
        let floor = view.suspension_floor(owner, 1, 1);
        assert_eq!(view.suspension_floor(owner, 1, 1), floor, "recorded once");
        assert!(
            view.suspension_floor(owner, 1, 2) > floor,
            "a new suspension"
        );
    }

    #[test]
    fn e3b_35a_reachability_and_the_count() {
        let view = view();
        assert!(!view.reachable(at(1_001)));
        assert_eq!(view.pod_auth_refused(), None);
        let visit = view
            .visit(
                ProxyReport {
                    boot: boot(1),
                    applied: None,
                    pod_auth_refused: 4,
                },
                at(1_001),
            )
            .expect("admitted");
        assert_eq!(view.pod_auth_refused(), Some(4));
        {
            let _parked = view.park();
            assert!(view.reachable(at(5_000)), "a parked poll");
        }
        visit.answered(at(1_002)).expect("answered");
        assert!(view.reachable(at(1_037)));
        assert!(!view.reachable(at(1_038)));
    }
}
