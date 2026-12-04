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

/// Default number of live events the cache holds: 65,536.
pub const DEFAULT_REPLAY_CAPACITY: usize = 65_536;

/// Why an event could not be reserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReserveError {
    /// The event is already reserved: 401.
    Duplicate,
    /// The cache is full of live entries: 503.
    Full,
}

#[derive(Debug, Default)]
struct Inner {
    expiry: HashMap<EventId, u64>,
    by_expiry: BTreeSet<(u64, EventId)>,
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
    pub(crate) fn reserve(
        &self,
        id: EventId,
        created_at: UnixTime,
        now: UnixTime,
    ) -> Result<(), ReserveError> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        // An entry is live while now <= created_at + 60; purge the rest.
        while let Some(&(expires, old)) = inner.by_expiry.first() {
            if expires >= now.as_secs() {
                break;
            }
            inner.by_expiry.pop_first();
            inner.expiry.remove(&old);
        }
        if inner.expiry.contains_key(&id) {
            return Err(ReserveError::Duplicate);
        }
        if inner.expiry.len() >= self.capacity {
            return Err(ReserveError::Full);
        }
        let expires = created_at.as_secs().saturating_add(REPLAY_RETENTION_SECS);
        inner.expiry.insert(id, expires);
        inner.by_expiry.insert((expires, id));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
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
        assert_eq!(
            cache.reserve(id(1), t(100), t(161)),
            Ok(()),
            "gone after +60"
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
            cache.reserve(id(3), t(100), t(161)),
            Ok(()),
            "room after expiry"
        );
    }
}
