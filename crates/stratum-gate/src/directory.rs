//! The member directory the controller pushes, its lease, and the write
//! state that shares its lock (E2.14, E2.20, E2.22, E2.23).
//!
//! One mutex guards the directory, the lease, the count of write permits and
//! the time of the last write that ended without an answer. The end of gate
//! decision 9 tests the lease and `pod_writes` and takes a permit under that
//! one lock, so neither a pause applied by the directory client nor the end
//! of the lease can fall between the test and the take (review C16, K02).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Deserialize;
use stratum_node_core::{DidNostr, MemberState, UnixTime};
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
    limits: AnswerLimits,
}

#[derive(Debug, Deserialize)]
struct AnswerMember {
    pk: String,
    state: MemberState,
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
    #[error("member state must be provisioned or active")]
    MemberState,
    #[error("member listed twice")]
    DuplicateMember,
}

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

/// One applied directory.
#[derive(Debug)]
pub(crate) struct Directory {
    pub(crate) epoch: String,
    pub(crate) rev: u64,
    pub(crate) origin: Origin,
    pub(crate) pod_writes: PodWrites,
    pub(crate) members: HashMap<DidNostr, MemberState>,
    pub(crate) max_pod_body_bytes: u64,
    pub(crate) admission_requests_per_minute: u32,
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
        let mut members = HashMap::with_capacity(answer.members.len());
        for member in answer.members {
            let pk = DidNostr::from_hex(&member.pk).map_err(|_| AnswerError::MemberKey)?;
            if pk.to_hex() != member.pk {
                return Err(AnswerError::MemberKey);
            }
            if !matches!(member.state, MemberState::Provisioned | MemberState::Active) {
                return Err(AnswerError::MemberState);
            }
            if members.insert(pk, member.state).is_some() {
                return Err(AnswerError::DuplicateMember);
            }
        }
        Ok(Self {
            epoch: answer.epoch,
            rev: answer.rev,
            origin,
            pod_writes: answer.pod_writes,
            members,
            max_pod_body_bytes: answer.limits.max_pod_body_bytes,
            admission_requests_per_minute: answer.limits.admission_requests_per_minute,
            lease_secs: answer.lease_secs.min(MAX_LEASE_SECS),
        })
    }

    /// The state of `pk`, if it is in the directory.
    pub(crate) fn state(&self, pk: &DidNostr) -> Option<MemberState> {
        self.members.get(pk).copied()
    }
}

/// The values the directory client reports on each request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Report {
    pub(crate) drained: bool,
    pub(crate) tainted: bool,
}

/// Why a write was not given a permit (decision 9, once the body is in).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WriteRefusal {
    /// The directory lease ran out while the body arrived: 503, the same
    /// answer as decision 3.
    LeaseExpired,
    /// Writes are paused: 503 with `Retry-After`.
    Paused,
    /// The pod volume is low: 507.
    LowSpace,
    /// No usable directory: 503.
    NoDirectory,
}

#[derive(Debug)]
struct Inner {
    directory: Option<Arc<Directory>>,
    lease_until: UnixTime,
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
                lease_until: UnixTime::from_secs(0),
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

    /// Whether a directory is held and its lease has not run out.
    pub(crate) fn lease_current(&self, now: UnixTime) -> bool {
        let inner = self.lock();
        inner.directory.is_some() && now < inner.lease_until
    }

    /// The epoch and revision held, for the next directory request.
    pub(crate) fn applied(&self) -> Option<(String, u64)> {
        self.lock()
            .directory
            .as_ref()
            .map(|d| (d.epoch.clone(), d.rev))
    }

    /// Applies an answer received at `now`. A different epoch replaces the
    /// directory whatever its revision; within one epoch an older revision
    /// is ignored. Returns whether the answer was applied.
    pub(crate) fn apply(&self, directory: Directory, now: UnixTime) -> bool {
        let mut inner = self.lock();
        let replace = match &inner.directory {
            None => true,
            Some(held) => held.epoch != directory.epoch || directory.rev >= held.rev,
        };
        if replace {
            inner.lease_until =
                UnixTime::from_secs(now.as_secs().saturating_add(directory.lease_secs));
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
    /// against `now` (the time the body finished arriving, which may be up
    /// to the body deadline after decision 3), then `pod_writes`, and takes
    /// a permit.
    pub(crate) fn take_permit(
        self: &Arc<Self>,
        now: UnixTime,
    ) -> Result<WritePermit, WriteRefusal> {
        let mut inner = self.lock();
        if inner.directory.is_some() && now >= inner.lease_until {
            return Err(WriteRefusal::LeaseExpired);
        }
        match inner.directory.as_ref().map(|d| d.pod_writes) {
            None => Err(WriteRefusal::NoDirectory),
            Some(PodWrites::Paused) => Err(WriteRefusal::Paused),
            Some(PodWrites::LowSpace) => Err(WriteRefusal::LowSpace),
            Some(PodWrites::Open) => {
                inner.permits += 1;
                Ok(WritePermit {
                    state: Arc::clone(self),
                })
            }
        }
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

    const PK_A: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";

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

    #[test]
    fn new_epoch_replaces_whatever_the_revision() {
        let state = State::new(UnixTime::from_secs(1000));
        assert!(
            state.apply(answer("aa", 50, "open"), UnixTime::from_secs(1000)),
            "first"
        );
        assert!(
            !state.apply(answer("aa", 49, "open"), UnixTime::from_secs(1001)),
            "older rev"
        );
        assert!(
            state.apply(answer("bb", 1, "open"), UnixTime::from_secs(1002)),
            "new epoch"
        );
        assert_eq!(state.applied(), Some(("bb".to_owned(), 1)), "replaced");
    }

    #[test]
    fn lease_runs_out() {
        let state = State::new(UnixTime::from_secs(1000));
        assert!(!state.lease_current(UnixTime::from_secs(1000)), "none yet");
        state.apply(answer("aa", 1, "open"), UnixTime::from_secs(1000));
        assert!(state.lease_current(UnixTime::from_secs(1299)), "inside");
        assert!(!state.lease_current(UnixTime::from_secs(1300)), "expired");
    }

    #[test]
    fn permits_drained_and_taint() {
        let state = Arc::new(State::new(UnixTime::from_secs(1000)));
        state.apply(answer("aa", 1, "open"), UnixTime::from_secs(1000));
        let permit = state.take_permit(UnixTime::from_secs(1000)).expect("open");
        assert_eq!(state.permits(), 1, "held");
        state.apply(answer("aa", 2, "paused"), UnixTime::from_secs(1001));
        assert_eq!(
            state.take_permit(UnixTime::from_secs(1001)).map(|_| ()),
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
        state.apply(answer("aa", 3, "low_space"), UnixTime::from_secs(1200));
        assert_eq!(
            state.take_permit(UnixTime::from_secs(1200)).map(|_| ()),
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
            state.take_permit(UnixTime::from_secs(1000)).map(|_| ()),
            Err(WriteRefusal::NoDirectory),
            "no directory"
        );
        state.apply(answer("aa", 1, "open"), UnixTime::from_secs(1000));
        let permit = state
            .take_permit(UnixTime::from_secs(1299))
            .expect("inside");
        drop(permit);
        assert_eq!(
            state.take_permit(UnixTime::from_secs(1300)).map(|_| ()),
            Err(WriteRefusal::LeaseExpired),
            "lease over"
        );
        state.apply(answer("aa", 2, "paused"), UnixTime::from_secs(1000));
        assert_eq!(
            state.take_permit(UnixTime::from_secs(1300)).map(|_| ()),
            Err(WriteRefusal::LeaseExpired),
            "lease before pause"
        );
        assert_eq!(state.permits(), 0, "none held");
    }
}
