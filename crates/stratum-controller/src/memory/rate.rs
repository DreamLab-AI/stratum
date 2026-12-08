//! In-memory rate limits for memory requests (Step 4e).
//!
//! A sliding window of one minute: a key may be admitted at most `limit`
//! times in any 60 seconds. The counters are lost on restart; they bound
//! load and are not a quota.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::sync::Mutex;

use stratum_node_core::UnixTime;

/// The window every limit is counted over: one minute.
pub(crate) const WINDOW_SECS: u64 = 60;

/// Requests a minute one peer may send before the rest are dropped
/// unanswered.
pub(crate) const PEER_LIMIT: usize = 120;

/// Requests a minute one grant may be read under before the rest are
/// answered `busy`.
pub(crate) const GRANT_LIMIT: usize = 30;

/// Requests a minute one member may ask their node to carry to a peer.
pub(crate) const MEMBER_LIMIT: usize = 30;

/// Keys with no admission in the last window are forgotten once the map
/// holds this many, so a stream of distinct keys cannot grow it without
/// bound.
const SWEEP_AT: usize = 1024;

/// A per-key sliding-window limit.
#[derive(Debug)]
pub(crate) struct RateLimit<K> {
    limit: usize,
    seen: Mutex<HashMap<K, VecDeque<u64>>>,
}

impl<K: Eq + Hash + Copy> RateLimit<K> {
    /// At most `limit` admissions per key in any [`WINDOW_SECS`].
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            seen: Mutex::new(HashMap::new()),
        }
    }

    /// Admits `key` at `now` and returns `true`, or returns `false` when
    /// the key was already admitted `limit` times in the last window. A
    /// refusal is not counted.
    pub(crate) fn admit(&self, key: K, now: UnixTime) -> bool {
        let now = now.as_secs();
        let start = now.saturating_sub(WINDOW_SECS);
        let mut seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if seen.len() >= SWEEP_AT {
            seen.retain(|_, times| times.back().is_some_and(|&last| last > start));
        }
        let times = seen.entry(key).or_default();
        while times.front().is_some_and(|&first| first <= start) {
            times.pop_front();
        }
        if times.len() >= self.limit {
            return false;
        }
        times.push_back(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use stratum_node_core::UnixTime;

    use super::{RateLimit, GRANT_LIMIT, PEER_LIMIT, WINDOW_SECS};

    const T: u64 = 1_800_000_000;

    /// MG19: the 31st request in a minute on one grant is refused, another
    /// grant is unaffected, and the window slides.
    #[test]
    fn mg19_the_31st_request_on_one_grant_in_a_minute_is_refused() {
        let limit = RateLimit::new(GRANT_LIMIT);
        for i in 0..30 {
            assert!(limit.admit(1u8, UnixTime::from_secs(T + i)), "request {i}");
        }
        assert!(!limit.admit(1, UnixTime::from_secs(T + 30)), "the 31st");
        assert!(limit.admit(2, UnixTime::from_secs(T + 30)), "another grant");
        assert!(
            !limit.admit(1, UnixTime::from_secs(T + WINDOW_SECS - 1)),
            "still inside the first request's minute"
        );
        assert!(
            limit.admit(1, UnixTime::from_secs(T + WINDOW_SECS)),
            "the first request has left the window"
        );
        assert!(
            !limit.admit(1, UnixTime::from_secs(T + WINDOW_SECS)),
            "and only the first"
        );
    }

    /// MG19: the 121st request from one peer in a minute is refused.
    #[test]
    fn mg19_the_121st_request_from_one_peer_in_a_minute_is_refused() {
        let limit = RateLimit::new(PEER_LIMIT);
        let now = UnixTime::from_secs(T);
        for i in 0..120 {
            assert!(limit.admit("peer", now), "request {i}");
        }
        assert!(!limit.admit("peer", now), "the 121st");
        assert!(limit.admit("other", now), "another peer");
    }

    #[test]
    fn stale_keys_are_swept_once_the_map_is_large() {
        let limit = RateLimit::new(1);
        for key in 0..2000u32 {
            assert!(limit.admit(key, UnixTime::from_secs(T)));
        }
        let later = UnixTime::from_secs(T + WINDOW_SECS + 1);
        assert!(limit.admit(5000, later));
        let size = limit.seen.lock().expect("lock").len();
        assert!(size < 2000, "swept to {size}");
        assert!(limit.admit(0, later), "a swept key starts again");
    }
}
