//! The member directory the controller pushes, its lease, and the write
//! state that shares its lock (E2.14, E2.20, E2.22, E2.23; E3a.2, E3a.6,
//! E3a.21, E3a.24).
//!
//! One mutex guards the directory, the lease, the count of write permits and
//! the time of the last write that ended without an answer. The end of gate
//! decision 9 tests the lease, the membership of both ends, the owner's
//! quota and `pod_writes`, and takes a permit, under that one lock, so
//! neither a pause nor a suspension applied by the directory client nor the
//! end of the lease can fall between the test and the take (review C16,
//! K02; Step 3a review D09, D42).
//!
//! The lease is measured on the monotonic clock from the moment the poll
//! that an answer replies to was sent, not from when the answer was applied
//! (Step 3a review D02, Step 3b review F11).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Deserialize;
use stratum_node_core::{
    check_browser_origins, DidNostr, DirectoryMemberState, MemberState, UnixTime,
};

use crate::clock::Clock;
use crate::ratelimit::PodRateLimiter;
use tokio::sync::watch;

/// Longest lease the gate grants a directory answer: 300 seconds. An answer
/// naming a longer lease is held for this long.
pub const MAX_LEASE_SECS: u64 = 300;

/// How long a gate counts as tainted after it starts and after a forwarded
/// write ends without an answer from the pod server: 60 seconds.
pub const TAINT_SECS: u64 = 60;

/// Whether the controller lets pod writes through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PodWrites {
    Open,
    Paused,
    LowSpace,
}

/// A directory answer as the controller sends it.
#[derive(Debug, Deserialize)]
struct Answer {
    epoch: String,
    rev: u64,
    lease_secs: u64,
    canonical_origin: String,
    pod_writes: PodWrites,
    members: Vec<AnswerMember>,
    #[serde(default)]
    app_keys: Vec<AnswerAppKey>,
    /// `node.browser_origins`; absent (an alpha.13 controller) means none.
    #[serde(default)]
    browser_origins: Vec<String>,
    /// `node.session_browser_origins` (D28); absent means none.
    #[serde(default)]
    session_browser_origins: Vec<String>,
    /// `membership.stewards` in force; absent (an alpha.13 controller)
    /// means none.
    #[serde(default)]
    stewards: Vec<String>,
    limits: AnswerLimits,
}

/// One listed application key: an enabled key and its active owner.
#[derive(Debug, Deserialize)]
struct AnswerAppKey {
    pk: String,
    owner: String,
}

/// One listed member. `state` is read tolerantly: a name this build does
/// not know is kept as [`DirectoryMemberState::Unknown`] and that member
/// alone is refused. `over_quota` absent means `false`.
#[derive(Debug, Deserialize)]
struct AnswerMember {
    pk: String,
    state: DirectoryMemberState,
    #[serde(default)]
    over_quota: bool,
}

#[derive(Debug, Deserialize)]
struct AnswerLimits {
    max_pod_body_bytes: u64,
    admission_requests_per_minute: u32,
}

/// Why a directory answer was refused. The gate keeps what it held.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum AnswerError {
    #[error("directory answer is not valid json of the expected shape")]
    Shape,
    #[error("directory epoch is not lowercase hex")]
    Epoch,
    #[error("canonical origin is not an http or https origin")]
    Origin,
    #[error("member key is not a valid public key in lowercase hex")]
    MemberKey,
    #[error(
        "member state must be provisioned, active, suspended or a state this gate does not know"
    )]
    MemberState,
    #[error("member listed twice")]
    DuplicateMember,
    #[error("application key or owner is not a valid public key in lowercase hex")]
    AppKey,
    #[error("application key listed twice")]
    DuplicateAppKey,
    #[error("browser origins are not a valid node.browser_origins list for the canonical origin")]
    BrowserOrigin,
    #[error("steward is not a valid public key in lowercase hex, is listed twice, or more than 4 are listed")]
    Steward,
}

/// Most stewards a directory may list: 4, as `membership.stewards` allows.
/// An answer listing more is refused whole.
const MAX_STEWARDS: usize = 4;

/// The canonical origin, split for the `Host` and `Origin` checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Origin {
    /// `scheme://authority`, exactly as the controller sent it.
    pub(crate) origin: String,
    /// The authority alone, which `Host` must equal (ASCII case-insensitive).
    pub(crate) authority: String,
}

impl Origin {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let authority = text
            .strip_prefix("https://")
            .or_else(|| text.strip_prefix("http://"))?;
        let valid = !authority.is_empty()
            && authority
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-.:[]".contains(&b));
        valid.then(|| Self {
            origin: text.to_owned(),
            authority: authority.to_owned(),
        })
    }
}

/// What the directory says about one listed member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Listed {
    pub(crate) state: DirectoryMemberState,
    pub(crate) over_quota: bool,
}

/// How the membership rule judges one end of a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Standing {
    /// Admitted in this role.
    Admitted,
    /// `suspended`.
    Suspended,
    /// A state this gate does not know: refused in both roles.
    Unknown,
    /// Anything else that is refused: not listed, or `provisioned` where
    /// only the member themselves is admitted.
    Refused,
}

/// Which kind of request reached the end of decision 9.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    /// `GET` or `HEAD`: no permit.
    Read,
    /// `PUT`: a write, refused for an owner over quota.
    Put,
    /// `DELETE`: a write that quota does not refuse.
    Delete,
}

/// Which listener accepted a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListenerKind {
    /// The member-facing listener (admits member keys, never application keys).
    Member,
    /// The internal `proxy-gate` listener (admits listed application keys only,
    /// never member keys).
    Proxy,
}

/// The two ends of a request, judged again once its body is in.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Ends<'a> {
    pub(crate) requester: &'a DidNostr,
    pub(crate) owner: &'a DidNostr,
    pub(crate) access: Access,
    pub(crate) listener: ListenerKind,
    pub(crate) is_acl: bool,
}

/// One applied directory.
#[derive(Debug)]
pub(crate) struct Directory {
    pub(crate) epoch: String,
    pub(crate) rev: u64,
    pub(crate) origin: Origin,
    pub(crate) pod_writes: PodWrites,
    pub(crate) members: HashMap<DidNostr, Listed>,
    pub(crate) app_keys: HashMap<DidNostr, DidNostr>,
    /// Keys listed in both `members` and `app_keys`: refused in both roles
    /// while the rest of the directory is kept (E3b.9).
    pub(crate) conflicted: HashSet<DidNostr>,
    pub(crate) max_pod_body_bytes: u64,
    pub(crate) admission_requests_per_minute: u32,
    /// The listed browser origins (forum tier); empty when the feature is
    /// off, and then the gate answers as alpha.13.
    pub(crate) browser_origins: Vec<String>,
    /// The listed browser origins authorised to attach to interactive
    /// workspace sessions (D28); kept separate from `browser_origins` so
    /// pod access never implicitly grants shell access.
    pub(crate) session_browser_origins: Vec<String>,
    /// The stewards in force (forum tier): the only keys whose verified
    /// requests the steward route forwards and counts. Empty while none
    /// is listed.
    pub(crate) stewards: HashSet<DidNostr>,
    lease_secs: u64,
}

impl Directory {
    /// Parses and validates an answer body.
    pub(crate) fn parse(body: &[u8]) -> Result<Self, AnswerError> {
        let answer: Answer = serde_json::from_slice(body).map_err(|_| AnswerError::Shape)?;
        if answer.epoch.is_empty()
            || answer.epoch.len() > 128
            || !answer
                .epoch
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(AnswerError::Epoch);
        }
        let origin = Origin::parse(&answer.canonical_origin).ok_or(AnswerError::Origin)?;
        // The configuration validator's own rule (review FT-1, L3): an
        // entry the controller would refuse refuses the answer whole.
        check_browser_origins(Some(&answer.canonical_origin), &answer.browser_origins)
            .map_err(|_| AnswerError::BrowserOrigin)?;
        check_browser_origins(
            Some(&answer.canonical_origin),
            &answer.session_browser_origins,
        )
        .map_err(|_| AnswerError::BrowserOrigin)?;
        if answer.stewards.len() > MAX_STEWARDS {
            return Err(AnswerError::Steward);
        }
        let mut stewards = HashSet::with_capacity(answer.stewards.len());
        for hex in &answer.stewards {
            let pk = DidNostr::from_hex(hex).map_err(|_| AnswerError::Steward)?;
            if pk.to_hex() != *hex || !stewards.insert(pk) {
                return Err(AnswerError::Steward);
            }
        }
        let mut members = HashMap::with_capacity(answer.members.len());
        for member in answer.members {
            let pk = DidNostr::from_hex(&member.pk).map_err(|_| AnswerError::MemberKey)?;
            if pk.to_hex() != member.pk {
                return Err(AnswerError::MemberKey);
            }
            // A known state that is never listed (reserved, cancelled,
            // removed) means the answer is wrong, and it is refused whole,
            // as in Step 2. Only a name this gate does not know is kept,
            // and that member is refused in both roles.
            let listed = match member.state {
                DirectoryMemberState::Known(state) if state.is_listed() => true,
                DirectoryMemberState::Known(_) => false,
                _ => true,
            };
            if !listed {
                return Err(AnswerError::MemberState);
            }
            let entry = Listed {
                state: member.state,
                over_quota: member.over_quota,
            };
            if members.insert(pk, entry).is_some() {
                return Err(AnswerError::DuplicateMember);
            }
        }
        let mut app_keys = HashMap::with_capacity(answer.app_keys.len());
        let mut conflicted = HashSet::new();
        for entry in answer.app_keys {
            let pk = DidNostr::from_hex(&entry.pk).map_err(|_| AnswerError::AppKey)?;
            if pk.to_hex() != entry.pk {
                return Err(AnswerError::AppKey);
            }
            let owner = DidNostr::from_hex(&entry.owner).map_err(|_| AnswerError::AppKey)?;
            if owner.to_hex() != entry.owner {
                return Err(AnswerError::AppKey);
            }
            if app_keys.insert(pk, owner).is_some() {
                return Err(AnswerError::DuplicateAppKey);
            }
        }
        // `app_keys` and `members` are disjoint: any key listed in both is
        // refused in both roles while the rest of the directory is kept.
        for (&pk, member) in &mut members {
            if app_keys.remove(&pk).is_some() {
                conflicted.insert(pk);
                member.state = DirectoryMemberState::Unknown;
            }
        }
        Ok(Self {
            epoch: answer.epoch,
            rev: answer.rev,
            origin,
            pod_writes: answer.pod_writes,
            members,
            app_keys,
            conflicted,
            max_pod_body_bytes: answer.limits.max_pod_body_bytes,
            admission_requests_per_minute: answer.limits.admission_requests_per_minute,
            browser_origins: answer.browser_origins,
            session_browser_origins: answer.session_browser_origins,
            stewards,
            lease_secs: answer.lease_secs.min(MAX_LEASE_SECS),
        })
    }

    /// Returns the active owner of a listed application key, or `None` if
    /// `pk` is not a listed application key, is conflicted, or its owner is
    /// not `active`.
    pub(crate) fn app_owner(&self, pk: &DidNostr) -> Option<DidNostr> {
        if self.conflicted.contains(pk) {
            return None;
        }
        let owner = *self.app_keys.get(pk)?;
        if self.conflicted.contains(&owner) {
            return None;
        }
        match self.state(&owner) {
            Some(DirectoryMemberState::Known(MemberState::Active)) => Some(owner),
            _ => None,
        }
    }

    /// Returns `true` when `pk` is listed as an application key (even if its
    /// owner is no longer active). Used on the member listener so application
    /// keys receive 403 `app_forbidden`.
    pub(crate) fn is_app_key(&self, pk: &DidNostr) -> bool {
        self.app_keys.contains_key(pk)
    }

    /// Returns `true` when `pk` was listed in both `members` and `app_keys`.
    pub(crate) fn is_conflicted(&self, pk: &DidNostr) -> bool {
        self.conflicted.contains(pk)
    }

    /// Whether `origin` is, byte for byte, one of the listed browser
    /// origins. Never true while none is listed.
    pub(crate) fn lists_browser_origin(&self, origin: &str) -> bool {
        self.browser_origins.iter().any(|o| o == origin)
    }

    /// Whether `origin` is, byte for byte, one of the listed browser session
    /// origins. Never true while none is listed.
    pub(crate) fn lists_session_browser_origin(&self, origin: &str) -> bool {
        self.session_browser_origins.iter().any(|o| o == origin)
    }

    /// Whether `pk` is a steward in force.
    pub(crate) fn is_steward(&self, pk: &DidNostr) -> bool {
        self.stewards.contains(pk)
    }

    /// The state of `pk`, if it is in the directory.
    pub(crate) fn state(&self, pk: &DidNostr) -> Option<DirectoryMemberState> {
        self.members.get(pk).map(|m| m.state)
    }

    /// Whether the owner `pk` is over quota. Absent means not.
    pub(crate) fn over_quota(&self, pk: &DidNostr) -> bool {
        self.members.get(pk).is_some_and(|m| m.over_quota)
    }

    /// Decision 6 (and its re-test after the body): an `active` member, or
    /// a `provisioned` one addressing their own pod, may make a request.
    pub(crate) fn requester(&self, requester: &DidNostr, owner: &DidNostr) -> Standing {
        match self.state(requester) {
            Some(DirectoryMemberState::Known(MemberState::Active)) => Standing::Admitted,
            Some(DirectoryMemberState::Known(MemberState::Provisioned)) if requester == owner => {
                Standing::Admitted
            }
            Some(DirectoryMemberState::Known(MemberState::Suspended)) => Standing::Suspended,
            Some(DirectoryMemberState::Known(_)) | None => Standing::Refused,
            Some(_) => Standing::Unknown,
        }
    }

    /// Decision 8 (and its re-test after the body): a `suspended` owner is
    /// refused whoever asks; an `active` owner, or a `provisioned` owner who
    /// is the verified requester, is admitted; any other owner is not.
    pub(crate) fn owner(&self, owner: &DidNostr, requester: &DidNostr) -> Standing {
        match self.state(owner) {
            Some(DirectoryMemberState::Known(MemberState::Suspended)) => Standing::Suspended,
            Some(DirectoryMemberState::Known(MemberState::Active)) => Standing::Admitted,
            Some(DirectoryMemberState::Known(MemberState::Provisioned)) if owner == requester => {
                Standing::Admitted
            }
            Some(DirectoryMemberState::Known(_)) | None => Standing::Refused,
            Some(_) => Standing::Unknown,
        }
    }

    /// Whether the unsigned profile read may be forwarded for `owner`: the
    /// owner is `provisioned`, `active` or `suspended`.
    pub(crate) fn serves_profile(&self, owner: &DidNostr) -> bool {
        self.state(owner)
            .and_then(DirectoryMemberState::known)
            .is_some_and(MemberState::is_listed)
    }

    /// The membership and quota part of decision 9's re-test, against this
    /// directory: on the proxy listener the requester must still be a listed
    /// application key for `owner` on a non-ACL path; on the member listener
    /// `suspended` or unknown at either end is refused first, then whatever
    /// decisions 6 and 8 would refuse now; then a `PUT` to an owner over
    /// quota.
    fn recheck(&self, ends: Ends<'_>) -> Result<(), WriteRefusal> {
        match ends.listener {
            ListenerKind::Proxy => {
                if ends.is_acl || self.app_owner(ends.requester) != Some(*ends.owner) {
                    return Err(WriteRefusal::AppForbidden);
                }
            }
            ListenerKind::Member => {
                if self.is_app_key(ends.requester) && !self.is_conflicted(ends.requester) {
                    return Err(WriteRefusal::AppForbidden);
                }
                let requester = self.requester(ends.requester, ends.owner);
                let owner = self.owner(ends.owner, ends.requester);
                let blocked = |s: Standing| matches!(s, Standing::Suspended | Standing::Unknown);
                if blocked(requester) || blocked(owner) {
                    return Err(WriteRefusal::Suspended);
                }
                if requester != Standing::Admitted {
                    return Err(WriteRefusal::NotMember);
                }
                if owner != Standing::Admitted {
                    return Err(WriteRefusal::OwnerNotMember);
                }
            }
        }
        if ends.access == Access::Put && self.over_quota(ends.owner) {
            return Err(WriteRefusal::OverQuota);
        }
        Ok(())
    }
}

/// The values the directory client reports on each request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Report {
    pub(crate) drained: bool,
    pub(crate) tainted: bool,
}

/// Why a request was refused at the end of decision 9, once its body is
/// in (a write was not given a permit, or a read was not forwarded).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WriteRefusal {
    /// The directory lease ran out while the body arrived: 503, the same
    /// answer as decision 3.
    LeaseExpired,
    /// The requester or the owner is now `suspended`, or in a state this
    /// gate does not know: 403 `suspended`.
    Suspended,
    /// The requester is no longer admitted (decision 6's 403).
    NotMember,
    /// An application key is no longer listed, its owner is no longer active,
    /// or it used the wrong listener/pod/ACL: 403 `app_forbidden`.
    AppForbidden,
    /// The owner is no longer admitted (decision 8's 404).
    OwnerNotMember,
    /// A `PUT` to an owner now over quota: 507.
    OverQuota,
    /// Writes are paused: 503 with `Retry-After`.
    Paused,
    /// The pod volume is low: 507.
    LowSpace,
    /// Signed pod-request rate limit exceeded: 429 `rate_limited` with
    /// `Retry-After` in seconds.
    RateLimited(u64),
    /// No usable directory: 503.
    NoDirectory,
}

/// Why the unsigned profile read is refused by [`State::profile_check`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProfileRefusal {
    /// No directory: 503, as decision 3.
    NoDirectory,
    /// The lease has run out: 503, as decision 3.
    LeaseExpired,
    /// The owner is not `provisioned`, `active` or `suspended` in the
    /// directory held now: the same 404 as a private or missing card.
    NotServed,
}

#[derive(Debug)]
struct Inner {
    directory: Option<Arc<Directory>>,
    /// End of the lease on the monotonic clock.
    lease_until: Duration,
    permits: usize,
    /// When the last forwarded write ended without an upstream answer.
    unanswered_at: Option<UnixTime>,
}

/// The shared directory and write state.
#[derive(Debug)]
pub(crate) struct State {
    inner: Mutex<Inner>,
    started_at: UnixTime,
    /// Bumped whenever something the directory client reports may have
    /// changed, so it can re-send at once.
    changed: watch::Sender<u64>,
}

impl State {
    pub(crate) fn new(started_at: UnixTime) -> Self {
        Self {
            inner: Mutex::new(Inner {
                directory: None,
                lease_until: Duration::ZERO,
                permits: 0,
                unanswered_at: None,
            }),
            started_at,
            changed: watch::Sender::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // Every critical section leaves the fields consistent before any
        // operation that could panic, so a poisoned lock is taken over.
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn bump(&self) {
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// A receiver that wakes when the report may have changed.
    pub(crate) fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    /// The directory last applied, whether or not its lease is current.
    pub(crate) fn directory(&self) -> Option<Arc<Directory>> {
        self.lock().directory.clone()
    }

    /// Whether a directory is held and its lease has not run out, by
    /// `clock`'s monotonic reading taken once the lock is held.
    pub(crate) fn lease_current(&self, clock: &dyn Clock) -> bool {
        let inner = self.lock();
        // Read after the lock is taken, so a wait for it cannot carry an
        // old reading past the end of the lease.
        let now = clock.monotonic();
        inner.directory.is_some() && now < inner.lease_until
    }

    /// The unsigned profile read's test, under one lock and by a clock read
    /// once the lock is held: a directory is held, its lease is current,
    /// and `owner` is `provisioned`, `active` or `suspended` in the
    /// directory held now. The handler runs it before forwarding and again
    /// once the answer is in, before writing it.
    pub(crate) fn profile_check(
        &self,
        clock: &dyn Clock,
        owner: &DidNostr,
    ) -> Result<(), ProfileRefusal> {
        let inner = self.lock();
        let now = clock.monotonic();
        let Some(directory) = inner.directory.as_ref() else {
            return Err(ProfileRefusal::NoDirectory);
        };
        if now >= inner.lease_until {
            return Err(ProfileRefusal::LeaseExpired);
        }
        if !directory.serves_profile(owner) {
            return Err(ProfileRefusal::NotServed);
        }
        Ok(())
    }

    /// The epoch and revision held, for the next directory request.
    pub(crate) fn applied(&self) -> Option<(String, u64)> {
        self.lock()
            .directory
            .as_ref()
            .map(|d| (d.epoch.clone(), d.rev))
    }

    /// Applies an answer to a poll sent at the monotonic reading `sent`.
    /// The lease runs from `sent`, however long the answer took, so no
    /// lease outlives the answer's sending by more than its length. A
    /// different epoch replaces the directory whatever its revision; within
    /// one epoch an older revision is ignored. Returns whether the answer
    /// was applied.
    pub(crate) fn apply(&self, directory: Directory, sent: Duration) -> bool {
        let mut inner = self.lock();
        let replace = match &inner.directory {
            None => true,
            Some(held) => held.epoch != directory.epoch || directory.rev >= held.rev,
        };
        if replace {
            inner.lease_until = sent.saturating_add(Duration::from_secs(directory.lease_secs));
            inner.directory = Some(Arc::new(directory));
        }
        drop(inner);
        if replace {
            self.bump();
        }
        replace
    }

    /// The values to report now.
    pub(crate) fn report(&self, now: UnixTime) -> Report {
        let inner = self.lock();
        let paused = inner
            .directory
            .as_ref()
            .is_some_and(|d| d.pod_writes == PodWrites::Paused);
        let within = |at: UnixTime| now.as_secs() < at.as_secs().saturating_add(TAINT_SECS);
        Report {
            drained: paused && inner.permits == 0,
            tainted: within(self.started_at) || inner.unanswered_at.is_some_and(within),
        }
    }

    /// The last step of decision 9: under one lock, tests the lease
    /// against `clock`'s monotonic reading, taken once the lock is held
    /// (after the body has arrived, which may be up to the body deadline
    /// after decision 3);
    /// then, against the directory held now, the membership of both ends
    /// and, for a `PUT`, the owner's quota; then, for a write, `pod_writes`;
    /// and takes a permit for a write. A read takes none and gets `None`.
    pub(crate) fn take_permit_with_rate_limit(
        self: &Arc<Self>,
        clock: &dyn Clock,
        ends: Ends<'_>,
        pod_limiter: Option<&PodRateLimiter>,
    ) -> Result<Option<WritePermit>, WriteRefusal> {
        let mut inner = self.lock();
        // Read after the lock is taken (review R13).
        let now = clock.monotonic();
        let Some(directory) = inner.directory.as_ref() else {
            return Err(WriteRefusal::NoDirectory);
        };
        if now >= inner.lease_until {
            return Err(WriteRefusal::LeaseExpired);
        }
        directory.recheck(ends)?;
        if ends.access != Access::Read {
            match directory.pod_writes {
                PodWrites::Paused => return Err(WriteRefusal::Paused),
                PodWrites::LowSpace => return Err(WriteRefusal::LowSpace),
                PodWrites::Open => {}
            }
        }
        if let Some(limiter) = pod_limiter {
            if let Err(retry) = limiter.try_take(now, ends.requester, ends.listener) {
                return Err(WriteRefusal::RateLimited(retry));
            }
        }
        if ends.access == Access::Read {
            return Ok(None);
        }
        inner.permits += 1;
        Ok(Some(WritePermit {
            state: Arc::clone(self),
        }))
    }

    #[cfg(test)]
    pub(crate) fn take_permit(
        self: &Arc<Self>,
        clock: &dyn Clock,
        ends: Ends<'_>,
    ) -> Result<Option<WritePermit>, WriteRefusal> {
        self.take_permit_with_rate_limit(clock, ends, None)
    }

    /// Records that a forwarded write ended at `now` without an answer.
    pub(crate) fn mark_unanswered(&self, now: UnixTime) {
        self.lock().unanswered_at = Some(now);
        self.bump();
    }

    #[cfg(test)]
    pub(crate) fn permits(&self) -> usize {
        self.lock().permits
    }
}

/// A write permit: held from once a write's body is in memory until the pod
/// server has answered (or the exchange has failed, or the event was refused
/// as a replay). Dropping it releases it.
#[derive(Debug)]
pub(crate) struct WritePermit {
    state: Arc<State>,
}

impl Drop for WritePermit {
    fn drop(&mut self) {
        let mut inner = self.state.lock();
        inner.permits = inner.permits.saturating_sub(1);
        drop(inner);
        self.state.bump();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;

    /// A clock reading `secs` on both scales.
    fn at(secs: u64) -> ManualClock {
        ManualClock::new(secs)
    }

    const PK_A: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";

    static A: std::sync::LazyLock<DidNostr> =
        std::sync::LazyLock::new(|| DidNostr::from_hex(PK_A).expect("valid key"));

    /// A's `PUT` to A's own pod, for the permit tests.
    fn put() -> Ends<'static> {
        Ends {
            requester: &A,
            owner: &A,
            access: Access::Put,
            listener: ListenerKind::Member,
            is_acl: false,
        }
    }

    fn answer(epoch: &str, rev: u64, pod_writes: &str) -> Directory {
        let body = format!(
            r#"{{"epoch":"{epoch}","rev":{rev},"lease_secs":300,"canonical_origin":"https://stratum.test","pod_writes":"{pod_writes}","members":[{{"pk":"{PK_A}","state":"active"}}],"limits":{{"max_pod_body_bytes":1024,"admission_requests_per_minute":30}}}}"#
        );
        Directory::parse(body.as_bytes()).expect("valid answer")
    }

    #[test]
    fn parses_an_answer() {
        let d = answer("ab", 3, "open");
        assert_eq!(d.origin.authority, "stratum.test", "authority");
        assert_eq!(d.members.len(), 1, "one member");
        assert_eq!(d.pod_writes, PodWrites::Open, "open");
    }

    #[test]
    fn refuses_bad_answers() {
        let bad = [
            (r#"{"epoch":"AB"}"#, AnswerError::Shape),
            (
                r#"{"epoch":"AB","rev":1,"lease_secs":300,"canonical_origin":"https://x","pod_writes":"open","members":[],"limits":{"max_pod_body_bytes":1,"admission_requests_per_minute":1}}"#,
                AnswerError::Epoch,
            ),
            (
                r#"{"epoch":"ab","rev":1,"lease_secs":300,"canonical_origin":"https://x/y","pod_writes":"open","members":[],"limits":{"max_pod_body_bytes":1,"admission_requests_per_minute":1}}"#,
                AnswerError::Origin,
            ),
            (
                r#"{"epoch":"ab","rev":1,"lease_secs":300,"canonical_origin":"https://x","pod_writes":"open","members":[{"pk":"00","state":"active"}],"limits":{"max_pod_body_bytes":1,"admission_requests_per_minute":1}}"#,
                AnswerError::MemberKey,
            ),
        ];
        for (body, expected) in bad {
            assert_eq!(
                Directory::parse(body.as_bytes()).map(|_| ()),
                Err(expected),
                "{body}"
            );
        }
        let reserved = format!(
            r#"{{"epoch":"ab","rev":1,"lease_secs":300,"canonical_origin":"https://x","pod_writes":"open","members":[{{"pk":"{PK_A}","state":"reserved"}}],"limits":{{"max_pod_body_bytes":1,"admission_requests_per_minute":1}}}}"#
        );
        assert_eq!(
            Directory::parse(reserved.as_bytes()).map(|_| ()),
            Err(AnswerError::MemberState),
            "reserved is never sent"
        );
    }

    /// FT7: `browser_origins` absent is an empty list; each entry must be
    /// a lower-case `https://` origin, at most eight, or the whole answer
    /// is refused.
    #[test]
    fn ft7_browser_origins_are_read_tolerantly_and_refused_whole_when_malformed() {
        let with = |origins: &str| {
            format!(
                r#"{{"epoch":"ab","rev":1,"lease_secs":300,"canonical_origin":"https://stratum.test","pod_writes":"open","members":[],"browser_origins":{origins},"limits":{{"max_pod_body_bytes":1,"admission_requests_per_minute":1}}}}"#
            )
        };
        let absent = answer("ab", 1, "open");
        assert!(absent.browser_origins.is_empty(), "absent means none");
        assert!(!absent.lists_browser_origin(""), "nothing listed");
        let listed = Directory::parse(
            with(r#"["https://forum.example","https://forum.example:8443"]"#).as_bytes(),
        )
        .expect("valid");
        assert!(listed.lists_browser_origin("https://forum.example"));
        assert!(listed.lists_browser_origin("https://forum.example:8443"));
        assert!(!listed.lists_browser_origin("https://forum.example/"));
        assert!(!listed.lists_browser_origin("https://FORUM.example"));
        let nine: Vec<String> = (0..9)
            .map(|i| format!(r#""https://f{i}.example""#))
            .collect();
        for bad in [
            r#"["http://forum.example"]"#.to_owned(),
            r#"["null"]"#.to_owned(),
            r#"["*"]"#.to_owned(),
            r#"[""]"#.to_owned(),
            r#"["https://Forum.example"]"#.to_owned(),
            r#"["https://forum.example/"]"#.to_owned(),
            r#"["https://forum.example","https://*.forum.example"]"#.to_owned(),
            r#""https://forum.example""#.to_owned(),
            format!("[{}]", nine.join(",")),
        ] {
            assert_eq!(
                Directory::parse(with(&bad).as_bytes()).map(|_| ()),
                Err(if bad.starts_with('[') {
                    AnswerError::BrowserOrigin
                } else {
                    AnswerError::Shape
                }),
                "{bad}"
            );
        }
    }

    /// FT7, review FT-1 L3: the gate refuses exactly what the controller's
    /// configuration rule refuses, by the same function: an empty port,
    /// the default port, a trailing dot, a bracket out of place, a host
    /// that is not a DNS name, a repeated entry, or the canonical origin
    /// itself each refuse the answer whole.
    #[test]
    fn ft7_the_gate_refuses_what_the_configuration_rule_refuses() {
        let with = |origins: &str| {
            format!(
                r#"{{"epoch":"ab","rev":1,"lease_secs":300,"canonical_origin":"https://stratum.test","pod_writes":"open","members":[],"browser_origins":{origins},"limits":{{"max_pod_body_bytes":1,"admission_requests_per_minute":1}}}}"#
            )
        };
        for bad in [
            "https://forum.example:",
            "https://forum.example:443",
            "https://forum.example.",
            "https://forum.example:08443",
            "https://forum.example:65536",
            "https://fo[rum].example",
            "https://[::1",
            "https://[0:0:0:0:0:0:0:1]",
            "https://-forum.example",
            "https://forum..example",
            "https://stratum.test",
        ] {
            assert_eq!(
                Directory::parse(with(&format!(r#"["{bad}"]"#)).as_bytes()).map(|_| ()),
                Err(AnswerError::BrowserOrigin),
                "{bad}"
            );
        }
        assert_eq!(
            Directory::parse(
                with(r#"["https://forum.example","https://forum.example"]"#).as_bytes()
            )
            .map(|_| ()),
            Err(AnswerError::BrowserOrigin),
            "repeated"
        );
        for good in [
            "https://[::1]:8443",
            "https://192.0.2.7",
            "https://xn--frum-1qa.example",
        ] {
            assert!(
                Directory::parse(with(&format!(r#"["{good}"]"#)).as_bytes()).is_ok(),
                "{good}"
            );
        }
    }

    /// FT75: `stewards` absent is an empty list; each entry must be a
    /// valid public key in lowercase hex, listed once, at most four, or
    /// the answer is refused whole.
    #[test]
    fn ft75_stewards_are_read_tolerantly_and_refused_whole_when_malformed() {
        let with = |stewards: &str| {
            format!(
                r#"{{"epoch":"ab","rev":1,"lease_secs":300,"canonical_origin":"https://stratum.test","pod_writes":"open","members":[],"stewards":{stewards},"limits":{{"max_pod_body_bytes":1,"admission_requests_per_minute":1}}}}"#
            )
        };
        let pk = |n: u8| {
            stratum_node_core::NostrSecretKey::from_hex(&format!("{n:02x}").repeat(32))
                .expect("key")
                .public()
        };
        let absent = answer("ab", 1, "open");
        assert!(absent.stewards.is_empty(), "absent means none");
        let listed = Directory::parse(
            with(&format!(r#"["{}","{}"]"#, pk(1).to_hex(), pk(2).to_hex())).as_bytes(),
        )
        .expect("valid");
        assert!(listed.is_steward(&pk(1)) && listed.is_steward(&pk(2)));
        assert!(!listed.is_steward(&pk(3)), "only the listed");
        let five: Vec<String> = (1..=5)
            .map(|n| format!(r#""{}""#, pk(n).to_hex()))
            .collect();
        for bad in [
            format!(r#"["{}"]"#, pk(1).to_hex().to_uppercase()),
            format!(r#"["did:nostr:{}"]"#, pk(1).to_hex()),
            format!(r#"["{}","{}"]"#, pk(1).to_hex(), pk(1).to_hex()),
            r#"["abc"]"#.to_owned(),
            format!(r#"["{}"]"#, "f".repeat(64)),
            format!("[{}]", five.join(",")),
        ] {
            assert_eq!(
                Directory::parse(with(&bad).as_bytes()).map(|_| ()),
                Err(AnswerError::Steward),
                "{bad}"
            );
        }
    }

    #[test]
    fn new_epoch_replaces_whatever_the_revision() {
        let state = State::new(UnixTime::from_secs(1000));
        assert!(
            state.apply(answer("aa", 50, "open"), Duration::from_secs(1000)),
            "first"
        );
        assert!(
            !state.apply(answer("aa", 49, "open"), Duration::from_secs(1001)),
            "older rev"
        );
        assert!(
            state.apply(answer("bb", 1, "open"), Duration::from_secs(1002)),
            "new epoch"
        );
        assert_eq!(state.applied(), Some(("bb".to_owned(), 1)), "replaced");
    }

    #[test]
    fn lease_runs_out() {
        let state = State::new(UnixTime::from_secs(1000));
        assert!(!state.lease_current(&at(1000)), "none yet");
        state.apply(answer("aa", 1, "open"), Duration::from_secs(1000));
        assert!(state.lease_current(&at(1299)), "inside");
        assert!(!state.lease_current(&at(1300)), "expired");
    }

    #[test]
    fn permits_drained_and_taint() {
        let state = Arc::new(State::new(UnixTime::from_secs(1000)));
        state.apply(answer("aa", 1, "open"), Duration::from_secs(1000));
        let permit = state.take_permit(&at(1000), put()).expect("open");
        assert_eq!(state.permits(), 1, "held");
        state.apply(answer("aa", 2, "paused"), Duration::from_secs(1001));
        assert_eq!(
            state.take_permit(&at(1001), put()).map(|_| ()),
            Err(WriteRefusal::Paused),
            "paused"
        );
        assert!(
            !state.report(UnixTime::from_secs(1001)).drained,
            "permit held"
        );
        drop(permit);
        let report = state.report(UnixTime::from_secs(1001));
        assert!(report.drained, "drained");
        assert!(report.tainted, "start window");
        assert!(
            !state.report(UnixTime::from_secs(1060)).tainted,
            "start window over"
        );
        state.mark_unanswered(UnixTime::from_secs(1100));
        assert!(
            state.report(UnixTime::from_secs(1159)).tainted,
            "unanswered write"
        );
        assert!(!state.report(UnixTime::from_secs(1160)).tainted, "over");
        state.apply(answer("aa", 3, "low_space"), Duration::from_secs(1200));
        assert_eq!(
            state.take_permit(&at(1200), put()).map(|_| ()),
            Err(WriteRefusal::LowSpace),
            "low"
        );
        assert!(
            !state.report(UnixTime::from_secs(1200)).drained,
            "low space is not paused"
        );
    }

    /// K02: the permit re-tests the lease against the time it is asked
    /// for, so a write whose body arrived after the lease ran out is
    /// refused, and the lease is tested before the pause.
    #[test]
    fn permit_tests_the_lease_at_the_time_it_is_taken() {
        let state = Arc::new(State::new(UnixTime::from_secs(1000)));
        assert_eq!(
            state.take_permit(&at(1000), put()).map(|_| ()),
            Err(WriteRefusal::NoDirectory),
            "no directory"
        );
        state.apply(answer("aa", 1, "open"), Duration::from_secs(1000));
        let permit = state.take_permit(&at(1299), put()).expect("inside");
        drop(permit);
        assert_eq!(
            state.take_permit(&at(1300), put()).map(|_| ()),
            Err(WriteRefusal::LeaseExpired),
            "lease over"
        );
        state.apply(answer("aa", 2, "paused"), Duration::from_secs(1000));
        assert_eq!(
            state.take_permit(&at(1300), put()).map(|_| ()),
            Err(WriteRefusal::LeaseExpired),
            "lease before pause"
        );
        assert_eq!(state.permits(), 0, "none held");
    }

    const PK_B: &str = "c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5";
    const PK_C: &str = "f9308a019258c31049344f85f89d5229b531c845836f99b08601f113bce036f9";

    fn with_members(members: &str) -> Result<Directory, AnswerError> {
        let body = format!(
            r#"{{"epoch":"ab","rev":1,"lease_secs":300,"canonical_origin":"https://stratum.test","pod_writes":"open","members":[{members}],"limits":{{"max_pod_body_bytes":1024,"admission_requests_per_minute":30}}}}"#
        );
        Directory::parse(body.as_bytes())
    }

    fn did(hex: &str) -> DidNostr {
        DidNostr::from_hex(hex).expect("valid key")
    }

    /// E3a.24 and the Step 3a directory shape: `suspended` is read,
    /// `over_quota` is read and absent means false, and a state this gate
    /// does not know is kept for that member alone.
    #[test]
    fn e3a_24_reads_suspended_over_quota_and_unknown_states() {
        let d = with_members(&format!(
            r#"{{"pk":"{PK_A}","state":"active"}},{{"pk":"{PK_B}","state":"suspended","over_quota":true}},{{"pk":"{PK_C}","state":"frozen","over_quota":false}}"#
        ))
        .expect("parsed");
        let (a, b, c) = (did(PK_A), did(PK_B), did(PK_C));
        assert_eq!(
            d.state(&a),
            Some(DirectoryMemberState::Known(MemberState::Active)),
            "a"
        );
        assert!(!d.over_quota(&a), "absent over_quota is false");
        assert_eq!(
            d.state(&b),
            Some(DirectoryMemberState::Known(MemberState::Suspended)),
            "b"
        );
        assert!(d.over_quota(&b), "b over quota");
        assert_eq!(d.state(&c), Some(DirectoryMemberState::Unknown), "c kept");
        assert_eq!(d.requester(&a, &a), Standing::Admitted, "a requester");
        assert_eq!(d.owner(&a, &b), Standing::Admitted, "a owner");
        assert_eq!(d.requester(&c, &a), Standing::Unknown, "c requester");
        assert_eq!(d.owner(&c, &a), Standing::Unknown, "c owner");
        assert_eq!(d.requester(&b, &b), Standing::Suspended, "b requester");
        assert_eq!(d.owner(&b, &b), Standing::Suspended, "b owner, own pod");
        assert!(d.serves_profile(&a) && d.serves_profile(&b), "profile");
        assert!(!d.serves_profile(&c), "unknown owner has no profile");
        // `null`, a number, or a non-string state refuses the whole answer.
        for bad in [
            format!(r#"{{"pk":"{PK_A}","state":"active","over_quota":null}}"#),
            format!(r#"{{"pk":"{PK_A}","state":"active","over_quota":1}}"#),
            format!(r#"{{"pk":"{PK_A}","state":7}}"#),
        ] {
            assert_eq!(
                with_members(&bad).map(|_| ()),
                Err(AnswerError::Shape),
                "{bad}"
            );
        }
        // Known states that are never listed still refuse the whole answer.
        for state in ["reserved", "cancelled", "removed"] {
            assert_eq!(
                with_members(&format!(r#"{{"pk":"{PK_A}","state":"{state}"}}"#)).map(|_| ()),
                Err(AnswerError::MemberState),
                "{state}"
            );
        }
    }

    /// Decisions 6 and 8 for each state, in both roles.
    #[test]
    fn standing_for_every_state() {
        let d = with_members(&format!(
            r#"{{"pk":"{PK_A}","state":"provisioned"}},{{"pk":"{PK_B}","state":"active"}}"#
        ))
        .expect("parsed");
        let (a, b, c) = (did(PK_A), did(PK_B), did(PK_C));
        assert_eq!(
            d.requester(&a, &a),
            Standing::Admitted,
            "provisioned, own pod"
        );
        assert_eq!(
            d.requester(&a, &b),
            Standing::Refused,
            "provisioned elsewhere"
        );
        assert_eq!(
            d.owner(&a, &a),
            Standing::Admitted,
            "provisioned owner, self"
        );
        assert_eq!(
            d.owner(&a, &b),
            Standing::Refused,
            "provisioned owner, other"
        );
        assert_eq!(d.requester(&c, &b), Standing::Refused, "not listed");
        assert_eq!(d.owner(&c, &b), Standing::Refused, "owner not listed");
        assert!(d.serves_profile(&a), "provisioned owner has a profile");
        assert!(!d.serves_profile(&c), "not listed");
    }

    /// E3a.2: the lease runs from the sending of the poll. An answer
    /// applied 200 s after its poll was sent leaves 100 s of lease.
    #[test]
    fn e3a_2_lease_runs_from_the_sending_of_the_poll() {
        let state = State::new(UnixTime::from_secs(0));
        let sent = Duration::from_secs(1000);
        assert!(state.apply(answer("aa", 1, "open"), sent), "applied late");
        assert!(state.lease_current(&at(1299)), "inside");
        assert!(!state.lease_current(&at(1300)), "300 s after sending");
    }

    /// E3a.6 and E3a.21 at the lock: the re-test reads the directory held
    /// now, refuses a suspended or unknown end with `Suspended`, a `PUT`
    /// to an owner over quota with `OverQuota`, and takes no permit; the
    /// lease is tested first and the pause last.
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one sequence of directories walked through the re-test"
    )]
    fn e3a_6_recheck_under_the_permit_lock() {
        let state = Arc::new(State::new(UnixTime::from_secs(1000)));
        let (a, b) = (did(PK_A), did(PK_B));
        let apply = |rev: u64, members: String, writes: &str| {
            let body = format!(
                r#"{{"epoch":"ab","rev":{rev},"lease_secs":300,"canonical_origin":"https://stratum.test","pod_writes":"{writes}","members":[{members}],"limits":{{"max_pod_body_bytes":1024,"admission_requests_per_minute":30}}}}"#
            );
            state.apply(
                Directory::parse(body.as_bytes()).expect("valid"),
                Duration::from_secs(1000),
            );
        };
        let ends = |requester, owner, access| Ends {
            requester,
            owner,
            access,
            listener: ListenerKind::Member,
            is_acl: false,
        };
        let now = at(1000);
        apply(
            1,
            format!(r#"{{"pk":"{PK_A}","state":"active"}},{{"pk":"{PK_B}","state":"active"}}"#),
            "open",
        );
        let permit = state
            .take_permit(&now, ends(&a, &b, Access::Put))
            .expect("admitted");
        assert!(permit.is_some(), "a write takes a permit");
        drop(permit);
        assert!(
            state
                .take_permit(&now, ends(&a, &b, Access::Read))
                .expect("read")
                .is_none(),
            "a read takes none"
        );
        // B suspended: A's upload into B's pod and B's own are refused.
        apply(
            2,
            format!(
                r#"{{"pk":"{PK_A}","state":"active"}},{{"pk":"{PK_B}","state":"suspended","over_quota":true}}"#
            ),
            "paused",
        );
        for (r, o, access) in [
            (&a, &b, Access::Put),
            (&b, &b, Access::Put),
            (&b, &a, Access::Delete),
            (&a, &b, Access::Read),
        ] {
            assert_eq!(
                state.take_permit(&now, ends(r, o, access)).map(|_| ()),
                Err(WriteRefusal::Suspended),
                "suspension before quota and pause"
            );
        }
        // Unknown is refused like suspended once the body is in.
        apply(
            3,
            format!(r#"{{"pk":"{PK_A}","state":"active"}},{{"pk":"{PK_B}","state":"frozen"}}"#),
            "open",
        );
        assert_eq!(
            state
                .take_permit(&now, ends(&a, &b, Access::Put))
                .map(|_| ()),
            Err(WriteRefusal::Suspended),
            "unknown owner"
        );
        assert_eq!(
            state
                .take_permit(&now, ends(&b, &a, Access::Put))
                .map(|_| ()),
            Err(WriteRefusal::Suspended),
            "unknown requester"
        );
        // Over quota: PUT refused, DELETE and reads not.
        apply(
            4,
            format!(
                r#"{{"pk":"{PK_A}","state":"active"}},{{"pk":"{PK_B}","state":"active","over_quota":true}}"#
            ),
            "open",
        );
        assert_eq!(
            state
                .take_permit(&now, ends(&a, &b, Access::Put))
                .map(|_| ()),
            Err(WriteRefusal::OverQuota),
            "put over quota"
        );
        assert!(
            state
                .take_permit(&now, ends(&b, &b, Access::Delete))
                .is_ok(),
            "delete over quota"
        );
        assert!(
            state.take_permit(&now, ends(&a, &a, Access::Put)).is_ok(),
            "another tenant unaffected"
        );
        // B removed (no longer listed): Step 2's refusals for each role.
        apply(5, format!(r#"{{"pk":"{PK_A}","state":"active"}}"#), "open");
        assert_eq!(
            state
                .take_permit(&now, ends(&a, &b, Access::Put))
                .map(|_| ()),
            Err(WriteRefusal::OwnerNotMember),
            "owner gone"
        );
        assert_eq!(
            state
                .take_permit(&now, ends(&b, &a, Access::Put))
                .map(|_| ()),
            Err(WriteRefusal::NotMember),
            "requester gone"
        );
        // The lease is tested before the membership.
        assert_eq!(
            state
                .take_permit(&at(1300), ends(&b, &a, Access::Put))
                .map(|_| ()),
            Err(WriteRefusal::LeaseExpired),
            "lease first"
        );
        assert_eq!(state.permits(), 0, "none held");
    }

    /// A clock that records, each time it is read, whether the state's
    /// lock was held at that moment.
    #[derive(Debug)]
    struct ProbeClock {
        state: Arc<State>,
        secs: u64,
        under_lock: Mutex<Vec<bool>>,
    }

    impl Clock for ProbeClock {
        fn now(&self) -> UnixTime {
            UnixTime::from_secs(self.secs)
        }

        fn monotonic(&self) -> Duration {
            let held = matches!(
                self.state.inner.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            );
            self.under_lock.lock().expect("probe lock").push(held);
            Duration::from_secs(self.secs)
        }
    }

    /// Review R13: the lease is tested against a clock read after the
    /// state's lock is taken, so a wait for the lock cannot carry an old
    /// reading past the end of the lease. Holds for the permit test after
    /// the body and for decision 3.
    #[test]
    fn r13_the_lease_clock_is_read_under_the_lock() {
        let state = Arc::new(State::new(UnixTime::from_secs(1000)));
        state.apply(answer("aa", 1, "open"), Duration::from_secs(1000));
        let probe = ProbeClock {
            state: Arc::clone(&state),
            secs: 1100,
            under_lock: Mutex::new(Vec::new()),
        };
        assert!(state.lease_current(&probe), "inside the lease");
        let permit = state.take_permit(&probe, put()).expect("inside the lease");
        drop(permit);
        let readings = probe.under_lock.lock().expect("probe lock").clone();
        assert_eq!(
            readings,
            [true, true],
            "each reading taken with the lock held"
        );
    }
}
