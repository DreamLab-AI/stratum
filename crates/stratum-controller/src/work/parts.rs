//! Enforcement parts: the `authorisation`, `keys` and `work` parts of a
//! suspension, a withdrawal and an application disable, and rule 3 of
//! "What stopped means" through `OwnerWork`.
//!
//! **Owner: engineer F (Step 3b-2 wave 1).**
//!
//! Enforcement is not stored (contract, "What `enforced` means"). Each part
//! is recomputed after a start from new polls, a fresh query of the signer
//! and a runner list taken under the rules of "What stopped means":
//!
//! | Part | `enforced` / `disabled` / `stopped` when | Read from |
//! |---|---|---|
//! | `authorisation` | the gate **and** the proxy each hold a revision at or after the one that dropped the scope, or each one's 310 s fallback has run out | [`Directory`](crate::directory::Directory) and [`ProxyView`](crate::proxyview::ProxyView) |
//! | `keys` | every key of the scope is destroyed, or the signer has confirmed it disabled at the key's current revision (a disable closes its windows) | the store's confirmations, which only checked signer answers write |
//! | `work` | the enforcement worker holds a [`Proof`] for the scope: a runner list for the owner, taken under the owner lock, showed no container of the scope that may run, and rule 3 held for it | [`EnforceState`] |
//!
//! `enforced` is the conjunction of the three. Archive and remove wait on
//! `authorisation` alone ([`member_authorisation`]).
//!
//! # State
//!
//! The worker's proofs and the revision floors live in an [`EnforceState`]
//! per server start, reached through [`state`]. It is a field of the
//! server's state (`AppInner::enforce_state`), made at each start, so two
//! nodes in one test process never share it and a restart never inherits
//! it.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use stratum_node_core::{DidNostr, Enforcement, EnforcementParts, KeysPart, MemberState, WorkPart};
use stratum_store as store;
use stratum_store::{AppKey, ApplicationState, ConfirmedKeyState, InstallationState, Member};
use stratum_work_wire::lease::MonoNanos;
use stratum_work_wire::runner::ContainerEntry;

use super::owners::OwnerWork;
use crate::directory::SuspensionId;
use crate::server::App;

/// The runner client timeout for stops and the lists that follow them: at
/// least 30 s, never the wire crate's 10 s default, because a stop of a
/// container that ignores SIGTERM takes the runner's 10 s grace plus the
/// kill, and an owner stop ends several containers.
pub(crate) const STOP_TIMEOUT: Duration = Duration::from_secs(30);

/// What a proof of `stopped` covers.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Scope {
    /// Every container of the owner, of every generation, for one
    /// suspension. A later suspension is another scope, so a proof never
    /// outlives the suspension it was taken for.
    Suspension {
        /// The member.
        owner: DidNostr,
        /// The member's generation when the proof was taken.
        generation: u64,
        /// The suspension number the proof was taken for.
        suspension: u64,
    },
    /// Every container of one installation (withdrawal, removal or an
    /// application disable). These states are terminal, so a proof stays
    /// true: no new container of the installation can be created.
    Installation(String),
}

/// A proof that a scope's work stopped: when the list that showed it began.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Proof {
    /// When the list began, on `CLOCK_MONOTONIC`.
    pub(crate) list_began: MonoNanos,
}

/// Keys for the revision floors of [`EnforceState::floor`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum FloorKey {
    /// A withdrawn or removed installation.
    Installation(String),
    /// A disabled application.
    Application(String),
}

/// The floors one scope records: the gate directory's revision when the
/// scope was first seen in this process, and the proxy lease view's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Floor {
    /// The directory revision current then. The revision that dropped the
    /// scope's key was published before, so a gate holding this one holds
    /// that one: the floor errs towards `enforcing`.
    pub(crate) directory: u64,
    /// A lease view revision published after the scope's leases were
    /// revoked ([`ProxyView::rev`](crate::proxyview::ProxyView::rev)): every
    /// answer at or above it was read after the revocation.
    pub(crate) proxy: u64,
}

#[derive(Debug, Default)]
struct Facts {
    proofs: HashMap<Scope, Proof>,
    floors: HashMap<FloorKey, Floor>,
    /// Scopes the worker has handled at least once in this process.
    seen: HashSet<Scope>,
}

/// The enforcement worker's facts for one server start: proofs of
/// `stopped` and revision floors. Held in memory only.
#[derive(Debug, Default)]
pub(crate) struct EnforceState {
    facts: Mutex<Facts>,
    /// Full scans a test makes fail before reads succeed again.
    scan_failures: Mutex<u32>,
}

impl EnforceState {
    /// A state whose first `count` full scans fail (for tests; 0 otherwise).
    pub(crate) fn failing_scans(count: u32) -> Self {
        Self {
            facts: Mutex::default(),
            scan_failures: Mutex::new(count),
        }
    }

    /// Whether this full scan is to fail by injection; consumes one failure.
    pub(crate) fn take_scan_failure(&self) -> bool {
        let mut left = self
            .scan_failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match left.checked_sub(1) {
            Some(rest) => {
                *left = rest;
                true
            }
            None => false,
        }
    }

    fn facts(&self) -> std::sync::MutexGuard<'_, Facts> {
        self.facts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records that `scope` is proven stopped.
    pub(crate) fn record_proof(&self, scope: Scope, proof: Proof) {
        let mut facts = self.facts();
        facts.seen.insert(scope.clone());
        facts.proofs.entry(scope).or_insert(proof);
    }

    /// Records that the worker handled `scope` without proving it stopped.
    pub(crate) fn record_seen(&self, scope: Scope) {
        self.facts().seen.insert(scope);
    }

    /// The proof for `scope`, if any.
    pub(crate) fn proof(&self, scope: &Scope) -> Option<Proof> {
        self.facts().proofs.get(scope).copied()
    }

    /// Forgets every suspension proof of `owner` (after a resume): its
    /// suspension has ended, and a later one starts again at `stopping`.
    pub(crate) fn forget_suspensions_of(&self, owner: DidNostr) {
        let mut facts = self.facts();
        facts
            .proofs
            .retain(|scope, _| !matches!(scope, Scope::Suspension { owner: o, .. } if *o == owner));
        facts
            .seen
            .retain(|scope| !matches!(scope, Scope::Suspension { owner: o, .. } if *o == owner));
    }

    /// Forgets only a single stale suspension number for `owner`, leaving any
    /// newer suspension's proof intact.
    pub(crate) fn forget_suspension(&self, owner: DidNostr, suspension: u64) {
        let mut facts = self.facts();
        facts.proofs.retain(|scope, _| {
            !matches!(
                scope,
                Scope::Suspension {
                    owner: o,
                    suspension: s,
                    ..
                } if *o == owner && *s == suspension
            )
        });
        facts.seen.retain(|scope| {
            !matches!(
                scope,
                Scope::Suspension {
                    owner: o,
                    suspension: s,
                    ..
                } if *o == owner && *s == suspension
            )
        });
    }

    /// The floor recorded for `key`, if any.
    pub(crate) fn recorded_floor(&self, key: &FloorKey) -> Option<Floor> {
        self.facts().floors.get(key).copied()
    }

    /// The floor for `key`, recording `current` the first time it is asked
    /// for in this process.
    pub(crate) fn floor(&self, key: FloorKey, current: Floor) -> Floor {
        *self.facts().floors.entry(key).or_insert(current)
    }
}

/// The enforcement state of `app`'s server start.
pub(crate) fn state(app: &App) -> Arc<EnforceState> {
    Arc::clone(&app.enforce_state)
}

/// Judges one runner list for rule 3 of "What stopped means", under the
/// owner lock, and updates the owner's record of creates of unknown
/// outcome. Returns whether the list proves the scope stopped.
///
/// - Every container the list shows, in any state, resolves its lease's
///   unknown create: the create landed, so its outcome is known.
/// - Every unknown create whose `not_after` had passed when the list began
///   is forgotten: the runner can no longer begin it, and the list shows it
///   did not land.
/// - The scope is stopped only if no container of the scope may run
///   (`created` or `running`; an `exited` container is stopped), the list
///   began at least 30 s after this process started, and it began after
///   the `not_after` of every unknown create still recorded.
///
/// `in_scope` picks the scope's containers out of the owner's list.
pub(crate) fn judge_list(
    work: &mut OwnerWork,
    entries: &[ContainerEntry],
    in_scope: impl Fn(&ContainerEntry) -> bool,
    list_began: MonoNanos,
    process_started: MonoNanos,
) -> bool {
    for entry in entries {
        work.resolve_create(&entry.lease);
    }
    work.settle_after_empty_list(list_began);
    let running = entries
        .iter()
        .any(|entry| in_scope(entry) && entry.state.may_run());
    !running && work.empty_list_proves_stopped(list_began, process_started)
}

/// The `keys` part over the scope's keys: `disabled` when every key is
/// destroyed, or confirmed by the signer as disabled (or destroyed) at a
/// revision at or above its current one. A scope with no key is
/// `disabled`: nothing can sign for it.
///
/// Until the signer is [`Signer::Reconciled`], a confirmation in the store
/// may be the previous process's, not a fresh query of the signer, so a
/// scope with an undestroyed key is `disabling`.
pub(crate) fn keys_part(keys: &[AppKey], signer: Signer) -> KeysPart {
    if signer == Signer::Unreconciled && keys.iter().any(|key| !key.is_destroyed()) {
        return KeysPart::Disabling;
    }
    let settled = keys.iter().all(|key| {
        key.is_destroyed()
            || key
                .confirmed()
                .is_some_and(|c| c.state != ConfirmedKeyState::Enabled && c.rev >= key.key_rev())
    });
    if settled {
        KeysPart::Disabled
    } else {
        KeysPart::Disabling
    }
}

/// Whether the signer's keys have been listed and reconciled for its
/// current boot in this process (`SignerBridge::is_reconciled`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Signer {
    /// A clean reconcile has run for the signer's current boot.
    Reconciled,
    /// Not yet, or the signer has restarted since.
    Unreconciled,
}

impl Signer {
    /// The bridge's state now.
    pub(crate) fn of(app: &App) -> Self {
        if app.signer.is_reconciled() {
            Self::Reconciled
        } else {
            Self::Unreconciled
        }
    }
}

/// `enforced` when both are.
pub(crate) fn both(a: Enforcement, b: Enforcement) -> Enforcement {
    if a == Enforcement::Enforced && b == Enforcement::Enforced {
        Enforcement::Enforced
    } else {
        Enforcement::Enforcing
    }
}

/// The conjunction of the parts: `enforced` when all three are done.
pub(crate) fn conjunction(parts: EnforcementParts) -> Enforcement {
    if parts.is_complete() {
        Enforcement::Enforced
    } else {
        Enforcement::Enforcing
    }
}

/// The proxy's part for a scope whose leases left the lease view at or
/// before revision `floor_rev`.
fn proxy_part(app: &App, floor_rev: u64) -> Enforcement {
    crate::readiness_work::proxy_enforcement(app, floor_rev)
}

/// The gate's part for a scope dropped at or before directory revision
/// `rev`. A node without pods has no gate.
fn gate_part(app: &App, rev: u64) -> Enforcement {
    app.pods.as_ref().map_or(Enforcement::Enforced, |pods| {
        pods.directory
            .enforcement_of_new(rev, app.clock.monotonic())
    })
}

/// The directory revision current now (1 on a node without pods).
///
/// It locks the directory's state, which a `Reservation` holds, so it is
/// called only by the worker, which holds neither `Core` nor a
/// reservation; never from a handler or a view.
fn current_floor(app: &App) -> Floor {
    Floor {
        directory: app
            .pods
            .as_ref()
            .map_or(1, |pods| pods.directory.state().rev),
        proxy: app.proxy_view().rev(),
    }
}

/// The gate part of `member`'s current suspension (Step 3a's condition).
fn suspension_gate(app: &App, member: &Member) -> Enforcement {
    app.pods.as_ref().map_or(Enforcement::Enforced, |pods| {
        pods.directory.enforcement(
            SuspensionId {
                did: member.did(),
                generation: member.generation(),
                suspension: member.suspension(),
            },
            app.clock.monotonic(),
        )
    })
}

/// The suspension scope of `member`.
pub(crate) fn suspension_scope(member: &Member) -> Scope {
    Scope::Suspension {
        owner: member.did(),
        generation: member.generation(),
        suspension: member.suspension(),
    }
}

/// The `authorisation` part of `member`'s suspension: Step 3a's gate
/// condition and, on a node with work, the proxy's. This is what archive
/// and remove wait for (contract: "Archive and remove wait for
/// authorisation only"). `None` unless the member is `suspended`.
pub(crate) fn member_authorisation(app: &App, member: &Member) -> Option<Enforcement> {
    if member.state() != MemberState::Suspended {
        return None;
    }
    let gate = suspension_gate(app, member);
    if app.runner().is_none() {
        return Some(gate);
    }
    let floor =
        app.proxy_view()
            .suspension_floor(member.did(), member.generation(), member.suspension());
    Some(both(gate, proxy_part(app, floor)))
}

/// Every key of `member`'s current generation, destroyed ones included.
fn member_keys(store: &store::Store, member: &Member) -> Result<Vec<AppKey>, store::DatabaseError> {
    Ok(store
        .app_keys()?
        .into_iter()
        .filter(|k| k.owner() == member.did() && k.generation() == member.generation())
        .collect())
}

/// The parts of `member`'s suspension on a node with work; `None` unless
/// the member is `suspended` and the node runs work. Reads only the store,
/// the directory, the proxy view and this start's [`EnforceState`]: no
/// I/O, so it may run under the `Core` guard.
///
/// # Errors
///
/// A store read failure.
pub(crate) fn member_parts(
    app: &App,
    store: &store::Store,
    member: &Member,
) -> Result<Option<EnforcementParts>, store::DatabaseError> {
    if member.state() != MemberState::Suspended || app.runner().is_none() {
        return Ok(None);
    }
    let authorisation = member_authorisation(app, member).unwrap_or(Enforcement::Enforcing);
    let keys = keys_part(&member_keys(store, member)?, Signer::of(app));
    let work = if state(app).proof(&suspension_scope(member)).is_some() {
        WorkPart::Stopped
    } else {
        WorkPart::Stopping
    };
    Ok(Some(EnforcementParts {
        authorisation,
        keys,
        work,
    }))
}

/// Whether `installation` is in an enforcement scope: withdrawn, removed,
/// or of a disabled application. Returns the floor key that names it.
pub(crate) fn installation_scope_key(
    store: &store::Store,
    installation: &store::Installation,
) -> Result<Option<FloorKey>, store::DatabaseError> {
    match installation.state() {
        InstallationState::Withdrawn | InstallationState::Removed => {
            return Ok(Some(FloorKey::Installation(installation.id().to_owned())));
        }
        _ => {}
    }
    let disabled = store
        .application(installation.application_id())?
        .is_some_and(|a| a.state() == ApplicationState::Disabled);
    Ok(disabled.then(|| FloorKey::Application(installation.application_id().to_owned())))
}

/// The floor of `key`, recorded now if this is the first time. For the
/// worker only (see [`current_floor`]).
pub(crate) fn touch_floor(app: &App, key: FloorKey) -> Floor {
    let enforce = state(app);
    // A recorded floor is returned as it is: `current_floor` publishes a
    // lease view revision, which only the first handling needs.
    if let Some(floor) = enforce.recorded_floor(&key) {
        return floor;
    }
    enforce.floor(key, current_floor(app))
}

/// What engineer D's installation views and withdrawal answer read
/// (`convert::installation_view(summary, enforcement)` and
/// `WithdrawResponse.authorisation`).
pub(crate) mod views {
    use stratum_node_core::{Enforcement, EnforcementParts, KeysPart, MemberState, WorkPart};
    use stratum_store as store;

    use super::{
        both, gate_part, installation_scope_key, keys_part, proxy_part, state, suspension_scope,
        Floor, FloorKey, Scope, Signer,
    };
    use crate::server::App;

    /// The parts of a withdrawn or removed installation, or of an installation
    /// of a disabled application, on a node with work; `None` otherwise (and
    /// on a node without work). For `GET /api/v1/installations[/{id}]`
    /// through `convert::installation_view`. Reads no I/O and takes no
    /// directory lock, so it may run under the `Core` guard or a
    /// reservation.
    ///
    /// `authorisation` is `enforcing` until a floor is recorded for the
    /// scope: by [`withdrawal_authorisation`] or
    /// [`record_application_floor`] at the commit, or by the worker when it
    /// first handles the scope.
    ///
    /// # Errors
    ///
    /// A store read failure.
    pub(crate) fn installation_parts(
        app: &App,
        store: &store::Store,
        installation: &store::Installation,
    ) -> Result<Option<EnforcementParts>, store::DatabaseError> {
        if app.runner().is_none() {
            return Ok(None);
        }
        let Some(key) = installation_scope_key(store, installation)? else {
            return Ok(None);
        };
        let enforce = state(app);
        let authorisation = enforce
            .recorded_floor(&key)
            .map_or(Enforcement::Enforcing, |floor| {
                both(
                    gate_part(app, floor.directory),
                    proxy_part(app, floor.proxy),
                )
            });
        let keys = match installation.app_pk() {
            Some(pk) => keys_part(
                &store.app_key(pk)?.into_iter().collect::<Vec<_>>(),
                Signer::of(app),
            ),
            None => KeysPart::Disabled,
        };
        let work = if enforce
            .proof(&Scope::Installation(installation.id().to_owned()))
            .is_some()
            || owner_suspension_proven(app, store, installation)?
        {
            WorkPart::Stopped
        } else {
            WorkPart::Stopping
        };
        Ok(Some(EnforcementParts {
            authorisation,
            keys,
            work,
        }))
    }

    /// Whether the installation's owner is suspended (or removed) and its
    /// current suspension is proven stopped: that covers every container of
    /// the owner.
    fn owner_suspension_proven(
        app: &App,
        store: &store::Store,
        installation: &store::Installation,
    ) -> Result<bool, store::DatabaseError> {
        let Some(member) = store.member(installation.owner())? else {
            return Ok(false);
        };
        if !matches!(
            member.state(),
            MemberState::Suspended | MemberState::Removed
        ) {
            return Ok(false);
        }
        Ok(state(app).proof(&suspension_scope(&member)).is_some())
    }

    /// The `authorisation` a fresh withdrawal answers, recording `rev` (the
    /// revision the withdrawal publishes: `Reservation::next_rev`) as the
    /// installation's floor. Call it inside the withdrawal's `respond`, with
    /// the reservation held; it takes no directory state lock.
    pub(crate) fn withdrawal_authorisation(app: &App, installation: &str, rev: u64) -> Enforcement {
        let floor = state(app).floor(
            FloorKey::Installation(installation.to_owned()),
            Floor {
                directory: rev,
                proxy: app.proxy_view().rev(),
            },
        );
        both(
            gate_part(app, floor.directory),
            proxy_part(app, floor.proxy),
        )
    }

    /// Records `rev` (the revision an application disable publishes:
    /// `Reservation::next_rev`) as the application's floor, so its
    /// installations' `authorisation` is judged against it. Takes no
    /// directory state lock.
    pub(crate) fn record_application_floor(app: &App, application: &str, rev: u64) {
        state(app).floor(
            FloorKey::Application(application.to_owned()),
            Floor {
                directory: rev,
                proxy: app.proxy_view().rev(),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use stratum_node_core::{DidNostr, InstallationId, KeysPart, NostrSecretKey};
    use stratum_work_wire::lease::{LeaseId, MonoNanos};
    use stratum_work_wire::runner::{ContainerEntry, ContainerState};

    use super::{judge_list, EnforceState, Floor, FloorKey, Proof, Scope};
    use crate::work::owners::OwnerWork;

    const SEC: u64 = 1_000_000_000;

    fn owner(byte: u8) -> DidNostr {
        NostrSecretKey::from_hex(&format!("{byte:02x}").repeat(32))
            .expect("fixed test key")
            .public()
    }

    fn entry(
        lease: u8,
        generation: u64,
        installation: u8,
        state: ContainerState,
    ) -> ContainerEntry {
        ContainerEntry {
            lease: LeaseId::from_bytes([lease; 16]),
            owner: owner(1),
            generation,
            installation: InstallationId::from_bytes([installation; 16]),
            state,
            started_at: None,
            exit_code: None,
            slot: None,
            held: false,
        }
    }

    fn all(_: &ContainerEntry) -> bool {
        true
    }

    fn at(secs: u64) -> MonoNanos {
        MonoNanos::new(1_000 * SEC + secs * SEC)
    }

    const STARTED: u64 = 0;

    #[test]
    fn e3b_23_an_empty_list_within_30_s_of_the_start_proves_nothing() {
        let mut work = OwnerWork::default();
        assert!(!judge_list(&mut work, &[], all, at(30), at(STARTED)));
        assert!(judge_list(&mut work, &[], all, at(31), at(STARTED)));
    }

    #[test]
    fn e3b_23_a_running_container_of_any_generation_keeps_stopping() {
        let mut work = OwnerWork::default();
        let list = [
            entry(1, 2, 7, ContainerState::Exited),
            entry(2, 1, 7, ContainerState::Running),
        ];
        assert!(!judge_list(&mut work, &list, all, at(100), at(STARTED)));
        let created = [entry(3, 1, 7, ContainerState::Created)];
        assert!(!judge_list(&mut work, &created, all, at(100), at(STARTED)));
        let exited = [
            entry(1, 2, 7, ContainerState::Exited),
            entry(2, 1, 7, ContainerState::Exited),
        ];
        assert!(judge_list(&mut work, &exited, all, at(100), at(STARTED)));
    }

    #[test]
    fn e3b_23_a_create_that_timed_out_holds_until_its_not_after_and_a_later_list() {
        let mut work = OwnerWork::default();
        work.record_unknown_create(LeaseId::from_bytes([9; 16]), at(130));
        // A list that began before the create's not_after proves nothing,
        // even empty, and keeps the create recorded.
        assert!(!judge_list(&mut work, &[], all, at(120), at(STARTED)));
        assert!(!judge_list(&mut work, &[], all, at(130), at(STARTED)));
        assert_eq!(work.unknown_creates().len(), 1);
        // One that began after it proves the scope stopped and forgets it.
        assert!(judge_list(&mut work, &[], all, at(131), at(STARTED)));
        assert_eq!(work.unknown_creates(), [], "the empty list settled it");
    }

    #[test]
    fn e3b_23_a_create_the_list_shows_is_resolved_but_must_still_be_stopped() {
        let mut work = OwnerWork::default();
        work.record_unknown_create(LeaseId::from_bytes([9; 16]), at(130));
        let landed = [entry(9, 1, 7, ContainerState::Running)];
        assert!(!judge_list(&mut work, &landed, all, at(110), at(STARTED)));
        assert_eq!(work.unknown_creates(), [], "the list resolved it");
        let stopped = [entry(9, 1, 7, ContainerState::Exited)];
        assert!(judge_list(&mut work, &stopped, all, at(111), at(STARTED)));
    }

    #[test]
    fn e3b_22_an_installation_scope_ignores_the_owners_other_installations() {
        let mut work = OwnerWork::default();
        let installation = InstallationId::from_bytes([7; 16]);
        let list = [
            entry(1, 1, 7, ContainerState::Exited),
            entry(2, 1, 8, ContainerState::Running),
        ];
        let mine = |e: &ContainerEntry| e.installation == installation;
        assert!(judge_list(&mut work, &list, mine, at(100), at(STARTED)));
        let running = [entry(1, 1, 7, ContainerState::Running)];
        assert!(!judge_list(&mut work, &running, mine, at(100), at(STARTED)));
    }

    #[test]
    fn e3b_23_a_create_of_another_installation_still_holds_an_installation_scope() {
        // Unknown creates are recorded per owner, not per installation; a
        // scope inside the owner waits for all of them.
        let mut work = OwnerWork::default();
        work.record_unknown_create(LeaseId::from_bytes([5; 16]), at(200));
        let installation = InstallationId::from_bytes([7; 16]);
        let mine = |e: &ContainerEntry| e.installation == installation;
        assert!(!judge_list(&mut work, &[], mine, at(150), at(STARTED)));
    }

    #[test]
    fn e3b_22_keys_are_disabled_only_when_confirmed_at_the_current_revision() {
        // The rule over confirmations is exercised end to end in
        // tests/step3b2/enforce.rs; here the empty scope, which nothing can
        // sign for, before and after the reconcile.
        assert_eq!(
            super::keys_part(&[], super::Signer::Reconciled),
            KeysPart::Disabled,
            "no key"
        );
        assert_eq!(
            super::keys_part(&[], super::Signer::Unreconciled),
            KeysPart::Disabled,
            "no key"
        );
    }

    #[test]
    fn enforced_is_the_conjunction_of_the_three_parts() {
        use stratum_node_core::{Enforcement, EnforcementParts, WorkPart};
        let done = EnforcementParts {
            authorisation: Enforcement::Enforced,
            keys: KeysPart::Disabled,
            work: WorkPart::Stopped,
        };
        assert_eq!(super::conjunction(done), Enforcement::Enforced, "all done");
        for parts in [
            EnforcementParts {
                authorisation: Enforcement::Enforcing,
                ..done
            },
            EnforcementParts {
                keys: KeysPart::Disabling,
                ..done
            },
            EnforcementParts {
                work: WorkPart::Stopping,
                ..done
            },
        ] {
            assert_eq!(
                super::conjunction(parts),
                Enforcement::Enforcing,
                "one part not done: {parts:?}"
            );
        }
    }

    #[test]
    fn a_suspension_proof_belongs_to_one_suspension_and_a_resume_forgets_it() {
        let state = EnforceState::default();
        let first = Scope::Suspension {
            owner: owner(1),
            generation: 1,
            suspension: 1,
        };
        let second = Scope::Suspension {
            owner: owner(1),
            generation: 1,
            suspension: 2,
        };
        state.record_proof(first.clone(), Proof { list_began: at(40) });
        state.record_proof(second.clone(), Proof { list_began: at(50) });
        assert!(state.proof(&first).is_some());
        assert!(state.proof(&second).is_some());
        state.forget_suspension(owner(1), 1);
        assert!(state.proof(&first).is_none());
        assert!(state.proof(&second).is_some());
        state.forget_suspensions_of(owner(1));
        assert!(state.proof(&second).is_none());
    }

    #[test]
    fn a_floor_is_recorded_once() {
        let state = EnforceState::default();
        let key = FloorKey::Installation("a".repeat(32));
        assert_eq!(
            state
                .floor(
                    key.clone(),
                    Floor {
                        directory: 5,
                        proxy: 3
                    }
                )
                .directory,
            5
        );
        assert_eq!(
            state
                .floor(
                    key,
                    Floor {
                        directory: 9,
                        proxy: 8
                    }
                )
                .directory,
            5
        );
    }

    /// One answered gate poll holding `applied` in this epoch.
    fn gate_poll(
        directory: &crate::directory::Directory,
        applied: Option<u64>,
        now: std::time::Duration,
    ) {
        directory
            .visit(gate_report(applied), now)
            .expect("admitted")
            .answered(now)
            .expect("answered");
    }

    fn gate_report(applied: Option<u64>) -> crate::directory::ReportedState {
        crate::directory::ReportedState {
            gate: "ab".repeat(16),
            applied,
            drained: false,
            tainted: false,
        }
    }

    /// One answered proxy poll holding `applied` in this epoch.
    fn proxy_poll(
        view: &crate::proxyview::ProxyView,
        applied: Option<u64>,
        now: std::time::Duration,
    ) {
        view.visit(
            crate::proxyview::ProxyReport {
                boot: stratum_work_wire::BootId::from_bytes([7; 16]),
                applied,
                pod_auth_refused: 0,
            },
            now,
        )
        .expect("admitted")
        .answered(now)
        .expect("answered");
    }

    /// A controller started at 1000 s with a suspension already in the
    /// store (the directory listed it at revision 1), and the proxy's floor
    /// for it.
    fn restarted() -> (
        crate::directory::Directory,
        crate::proxyview::ProxyView,
        crate::directory::SuspensionId,
        u64,
    ) {
        let start = std::time::Duration::from_secs(1_000);
        let directory = crate::directory::Directory::new(start).expect("directory");
        let view =
            crate::proxyview::ProxyView::new(stratum_work_wire::Epoch::from_bytes([9; 16]), start);
        let old = crate::directory::SuspensionId {
            did: owner(3),
            generation: 1,
            suspension: 2,
        };
        let floor = view.suspension_floor(old.did, old.generation, old.suspension);
        (directory, view, old, floor)
    }

    /// Issue #89: a suspension's `authorisation` part after a controller
    /// restart, composed as [`super::member_authorisation`] composes it.
    ///
    /// The invariant: `authorisation` is `enforced` only once the gate has
    /// polled in this epoch holding the revision that lists the suspension
    /// (or its fallback has passed with no answer pending) **and** the
    /// proxy's part is enforced, which after a restart is never before
    /// 310 s from the start (E3b.12). The gate confirming at once does not
    /// make it `enforced`.
    #[test]
    fn issue_89_after_a_restart_authorisation_waits_for_the_proxy_window() {
        use std::time::Duration;

        use stratum_node_core::Enforcement;

        let at = Duration::from_secs;
        let (directory, view, old, floor) = restarted();
        gate_poll(&directory, None, at(1_001));
        gate_poll(&directory, Some(1), at(1_002));
        proxy_poll(&view, None, at(1_001));
        proxy_poll(&view, Some(floor), at(1_002));
        let authorisation = |now: Duration| {
            super::both(
                directory.enforcement(old, now),
                view.enforcement(floor, now),
            )
        };
        assert_eq!(
            directory.enforcement(old, at(1_002)),
            Enforcement::Enforced,
            "the gate's part is enforced on its first poll in the new epoch"
        );
        assert_eq!(
            authorisation(at(1_002)),
            Enforcement::Enforcing,
            "the proxy's window after the start holds authorisation back"
        );
        proxy_poll(&view, Some(floor), at(1_309));
        gate_poll(&directory, Some(1), at(1_309));
        assert_eq!(authorisation(at(1_309)), Enforcement::Enforcing, "309 s");
        proxy_poll(&view, Some(floor), at(1_310));
        assert_eq!(
            authorisation(at(1_310)),
            Enforcement::Enforced,
            "310 s after the start, with both confirmed"
        );
    }

    /// Issue #89, the other half of the invariant: after a restart, a gate
    /// that has NOT fetched the new state keeps `authorisation` `enforcing`
    /// once the proxy's window has passed and the proxy has confirmed. The
    /// gate reconnects late; its first poll names the old epoch and is
    /// answered, which is not an acknowledgement. Only its next poll
    /// holding the new revision (or its own fallback, 310 s after that
    /// answer with none pending) makes it `enforced`.
    #[test]
    fn issue_89_after_a_restart_a_gate_without_the_new_state_keeps_it_enforcing() {
        use std::time::Duration;

        use stratum_node_core::Enforcement;

        let at = Duration::from_secs;
        let (directory, view, old, floor) = restarted();
        gate_poll(&directory, None, at(1_305));
        proxy_poll(&view, Some(floor), at(1_311));
        let authorisation = |now: Duration| {
            super::both(
                directory.enforcement(old, now),
                view.enforcement(floor, now),
            )
        };
        assert_eq!(view.enforcement(floor, at(1_312)), Enforcement::Enforced);
        assert_eq!(
            authorisation(at(1_312)),
            Enforcement::Enforcing,
            "the gate has not confirmed the new state"
        );
        let pending = directory
            .visit(gate_report(None), at(1_400))
            .expect("admitted");
        assert_eq!(
            authorisation(at(1_700)),
            Enforcement::Enforcing,
            "an answer being built for the gate holds its fallback off"
        );
        drop(pending);
        gate_poll(&directory, Some(1), at(1_701));
        assert_eq!(
            authorisation(at(1_701)),
            Enforcement::Enforced,
            "the gate now holds the revision"
        );
    }
}
