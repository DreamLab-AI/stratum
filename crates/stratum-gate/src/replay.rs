//! The replay cache (E2.13): every signed event the gate forwards is
//! reserved here, atomically, before the request goes upstream, and kept
//! until 60 seconds after its `created_at`.
//!
//! The cache is bounded. When it is full a new event is refused (503) and no
//! live entry is ever evicted, because evicting one would let its event be
//! spent a second time.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, PoisonError};

use stratum_node_core::{EventId, UnixTime};

/// How long after its `created_at` an event stays reserved: 60 seconds, the
/// signed-request window.
pub const REPLAY_RETENTION_SECS: u64 = 60;

/// How far ahead of the gate's clock a pod mutation may be dated: 5
/// seconds. Beside the signing skew (60 s, `stratum-node-core`'s default,
/// which the gate does not change) this is the allowance for a client clock
/// that runs fast, for mutations only. An event accepted before a restart is
/// dated at most this far past the gate's start, so after a restart the
/// gate refuses a mutation dated before its start plus this allowance for
/// [`REPLAY_RETENTION_SECS`] more seconds, which is as long as any such
/// event is fresh and its (forgotten) reservation could be spent again.
pub const MUTATION_FUTURE_ALLOWANCE_SECS: u64 = 5;

/// Default number of live events the cache holds: 65,536.
pub const DEFAULT_REPLAY_CAPACITY: usize = 65_536;

/// Why an event could not be reserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReserveError {
    /// The event is already reserved: 401.
    Duplicate,
    /// The cache is full of live entries: 503.
    Full,
    /// The event is already outside the window at the time it would be
    /// reserved: 401, as a stale request. Reserving it would insert an
    /// entry the next purge removes, so it could be spent again.
    Stale,
}

#[derive(Debug, Default)]
struct Inner {
    expiry: HashMap<EventId, u64>,
    by_expiry: BTreeSet<(u64, EventId)>,
    /// The time the last reservation was made at. Purging and the stale
    /// test use the caller's `now`, raised to this value but by at most one
    /// second: of two requests whose clock readings straddle a second, the
    /// one with the earlier reading cannot re-insert an entry the other has
    /// purged, while a clock that jumped ahead and came back does not leave
    /// the cache refusing fresh events.
    latest: u64,
}

/// A bounded set of reserved event IDs with expiry.
#[derive(Debug)]
pub(crate) struct ReplayCache {
    inner: Mutex<Inner>,
    capacity: usize,
}

impl ReplayCache {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            capacity,
        }
    }

    /// Reserves `id`, created at `created_at`, at time `now`. The check and
    /// the insert happen under one lock, so of two racing presentations of
    /// one event exactly one succeeds.
    ///
    /// `now` must be read just before the call, not when the request
    /// arrived: a request may spend minutes receiving its body, and an
    /// event that has left the window since then is refused as
    /// [`ReserveError::Stale`] rather than reserved by an old clock.
    pub(crate) fn reserve(
        &self,
        id: EventId,
        created_at: UnixTime,
        now: UnixTime,
    ) -> Result<(), ReserveError> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let now = now.as_secs();
        let now = now.max(inner.latest.min(now.saturating_add(1)));
        inner.latest = now;
        // An entry is live while now <= created_at + 60; purge the rest.
        while let Some(&(expires, old)) = inner.by_expiry.first() {
            if expires >= now {
                break;
            }
            inner.by_expiry.pop_first();
            inner.expiry.remove(&old);
        }
        if inner.expiry.contains_key(&id) {
            return Err(ReserveError::Duplicate);
        }
        let expires = created_at.as_secs().saturating_add(REPLAY_RETENTION_SECS);
        if expires < now {
            return Err(ReserveError::Stale);
        }
        if inner.expiry.len() >= self.capacity {
            return Err(ReserveError::Full);
        }
        inner.expiry.insert(id, expires);
        inner.by_expiry.insert((expires, id));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn id(n: u8) -> EventId {
        EventId::from([n; 32])
    }

    #[test]
    fn duplicate_refused_until_expiry() {
        let cache = ReplayCache::new(10);
        let t = UnixTime::from_secs;
        assert_eq!(cache.reserve(id(1), t(100), t(100)), Ok(()), "first");
        assert_eq!(
            cache.reserve(id(1), t(100), t(160)),
            Err(ReserveError::Duplicate),
            "kept at +60"
        );
        // After +60 the entry is purged, and the event is refused as stale,
        // never reserved again.
        assert_eq!(
            cache.reserve(id(1), t(100), t(161)),
            Err(ReserveError::Stale),
            "stale after +60"
        );
    }

    #[test]
    fn full_refuses_and_never_evicts_live_entries() {
        let cache = ReplayCache::new(2);
        let t = UnixTime::from_secs;
        assert_eq!(cache.reserve(id(1), t(100), t(100)), Ok(()), "one");
        assert_eq!(cache.reserve(id(2), t(100), t(100)), Ok(()), "two");
        assert_eq!(
            cache.reserve(id(3), t(100), t(100)),
            Err(ReserveError::Full),
            "full"
        );
        assert_eq!(
            cache.reserve(id(1), t(100), t(100)),
            Err(ReserveError::Duplicate),
            "still live"
        );
        assert_eq!(
            cache.reserve(id(3), t(101), t(161)),
            Ok(()),
            "room after expiry"
        );
    }

    /// K05: an event already outside the window by the clock it is reserved
    /// at is refused, so a slow request cannot re-insert an ID that another
    /// request has purged.
    #[test]
    fn stale_event_is_not_reinserted_after_purge() {
        let cache = ReplayCache::new(10);
        let t = UnixTime::from_secs;
        assert_eq!(cache.reserve(id(1), t(1000), t(1000)), Ok(()), "first");
        assert_eq!(
            cache.reserve(id(2), t(1061), t(1061)),
            Ok(()),
            "purges id 1"
        );
        assert_eq!(
            cache.reserve(id(1), t(1000), t(1062)),
            Err(ReserveError::Stale),
            "stale at 1062: must not be reserved again"
        );
        assert_eq!(
            cache.reserve(id(3), t(1002), t(1062)),
            Ok(()),
            "at created_at + 60 still inside"
        );
    }

    /// Of two requests whose clock readings straddle a second, the earlier
    /// reading cannot re-insert an entry the later one purged.
    #[test]
    fn an_earlier_clock_reading_cannot_reinsert_a_purged_entry() {
        let cache = ReplayCache::new(10);
        let t = UnixTime::from_secs;
        assert_eq!(cache.reserve(id(1), t(1000), t(1000)), Ok(()), "first");
        assert_eq!(
            cache.reserve(id(2), t(1061), t(1061)),
            Ok(()),
            "purges id 1"
        );
        assert_eq!(
            cache.reserve(id(1), t(1000), t(1060)),
            Err(ReserveError::Stale),
            "read 1060 before the purge at 1061; still refused"
        );
    }

    /// A clock that jumped ahead and came back does not leave the cache
    /// refusing every fresh event: the cache's own time trails a caller's
    /// reading by at most one second.
    #[test]
    fn a_clock_glitch_does_not_poison_the_cache() {
        let cache = ReplayCache::new(10);
        let t = UnixTime::from_secs;
        assert_eq!(cache.reserve(id(1), t(5000), t(5000)), Ok(()), "glitch");
        assert_eq!(
            cache.reserve(id(2), t(990), t(1000)),
            Ok(()),
            "fresh by the corrected clock"
        );
    }

    /// The retention is the signed-request window the gate verifies with.
    #[test]
    fn retention_is_the_signing_window() {
        assert_eq!(
            Duration::from_secs(REPLAY_RETENTION_SECS),
            stratum_node_core::RequestPolicy::DEFAULT_MAX_CLOCK_SKEW,
            "one window"
        );
    }

    /// The estate's NIP-98 conformance corpus, vendored beside the verifier
    /// in `stratum-node-core` (whose own test checks the copy against its
    /// manifest), run through the gate's composition: verify, then reserve
    /// the event last, so a refused presentation reserves nothing. Each
    /// vector starts with an empty cache.
    #[test]
    fn nip98_corpus_outcomes_with_the_gate_replay_cache() {
        use stratum_node_core::{
            verify_request, ExpectedRequest, ParseEventError, RequestPolicy, UnixTime,
            VerifyRequestError,
        };

        const VECTORS: &str =
            include_str!("../../stratum-node-core/tests/vectors/nip98/vectors.json");

        let corpus: serde_json::Value = serde_json::from_str(VECTORS).expect("corpus parses");
        let vectors = corpus["vectors"].as_array().expect("vectors");
        assert_eq!(vectors.len(), 17, "vector count");
        for vector in vectors {
            let case = vector["case"].as_str().expect("case");
            let text = |key: &str| vector["request"][key].as_str();
            let number = |key: &str| vector[key].as_u64().expect("number");
            let header = vector["authorization_header"].as_str().expect("header");
            let policy = RequestPolicy::new()
                .with_max_clock_skew(Duration::from_secs(number("max_age_secs")))
                .expect("age limit within the profile");
            let expected = ExpectedRequest::new(
                text("method").expect("method"),
                text("url").expect("url"),
                text("body_utf8").map(str::as_bytes),
            );
            let now = UnixTime::from_secs(number("now"));
            let cache = ReplayCache::new(DEFAULT_REPLAY_CAPACITY);
            let expect: Vec<&str> = vector["expect"]
                .as_array()
                .expect("expect")
                .iter()
                .map(|code| code.as_str().expect("code"))
                .collect();
            let got: Vec<&str> = expect
                .iter()
                .map(|_| match verify_request(header, &expected, now, &policy) {
                    Ok(checked) => {
                        match cache.reserve(checked.event_id(), checked.created_at(), now) {
                            Ok(()) => "ok",
                            Err(ReserveError::Duplicate) => "replayed",
                            Err(ReserveError::Stale) => "timestamp_expired",
                            Err(ReserveError::Full) => "replay_full",
                        }
                    }
                    Err(VerifyRequestError::UrlMismatch) => "url_mismatch",
                    Err(VerifyRequestError::MethodMismatch) => "method_mismatch",
                    Err(VerifyRequestError::PayloadMismatch) => "payload_mismatch",
                    Err(VerifyRequestError::MissingPayloadTag) => "missing_payload_tag",
                    Err(
                        VerifyRequestError::CreatedTooLongAgo { .. }
                        | VerifyRequestError::CreatedTooFarInFuture { .. },
                    ) => "timestamp_expired",
                    Err(VerifyRequestError::Event(
                        ParseEventError::IdMismatch | ParseEventError::BadSignature,
                    )) => "invalid_signature",
                    Err(VerifyRequestError::WrongKind { .. }) => "wrong_kind",
                    Err(_) => "unmapped",
                })
                .collect();
            assert_eq!(got, expect, "{case}");
        }
    }
}
