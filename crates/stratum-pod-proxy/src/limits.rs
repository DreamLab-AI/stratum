//! The proxy's own limits: per-key and all-keys token buckets (the gate's
//! [`TokenBucket`], taken all or nothing as the gate takes them), requests
//! in flight per lease and in all, and the total body budget.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use stratum_gate::wire::{
    TokenBucket, DEFAULT_APP_KEYS_BURST, DEFAULT_APP_KEYS_RATE, DEFAULT_PRINCIPAL_BURST,
    DEFAULT_PRINCIPAL_RATE,
};
use stratum_node_core::DidNostr;
use stratum_work_wire::lease::LeaseId;

/// The proxy's limits. [`Default`] gives the contract's figures; tests
/// replace them through
/// [`ProxyOptions::with_limits`](crate::ProxyOptions::with_limits).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProxyLimits {
    /// Requests in flight on one lease: 2.
    pub per_lease: usize,
    /// Requests in flight in all: 16.
    pub total: usize,
    /// Bytes of request bodies held at once, in all: 128 MiB.
    pub body_budget_bytes: u64,
    /// Signed requests a second for one application key: 10.
    pub key_rate: u32,
    /// The burst of one application key's bucket: 20.
    pub key_burst: u32,
    /// Signed requests a second for all application keys together: 20.
    pub all_rate: u32,
    /// The burst of the all-keys bucket: 20.
    pub all_burst: u32,
    /// Connections open at once on one lease socket, including those still
    /// sending their head; beyond it a new connection is closed unread: 16.
    pub connections_per_socket: usize,
}

impl Default for ProxyLimits {
    fn default() -> Self {
        Self {
            per_lease: 2,
            total: 16,
            body_budget_bytes: 128 * 1024 * 1024,
            key_rate: DEFAULT_PRINCIPAL_RATE,
            key_burst: DEFAULT_PRINCIPAL_BURST,
            all_rate: DEFAULT_APP_KEYS_RATE,
            all_burst: DEFAULT_APP_KEYS_BURST,
            connections_per_socket: 16,
        }
    }
}

#[derive(Debug, Default)]
struct State {
    in_flight: HashMap<LeaseId, usize>,
    total: usize,
    bytes: u64,
    keys: HashMap<DidNostr, TokenBucket>,
    all: Option<TokenBucket>,
}

/// The limits' state, behind one short lock.
#[derive(Debug)]
pub(crate) struct Limiter {
    limits: ProxyLimits,
    state: Mutex<State>,
}

impl Limiter {
    pub(crate) fn new(limits: ProxyLimits) -> Self {
        Self {
            limits,
            state: Mutex::new(State::default()),
        }
    }

    pub(crate) fn limits(&self) -> ProxyLimits {
        self.limits
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes one token from `key`'s bucket and one from the all-keys
    /// bucket at monotonic `now`, or neither. `Err` carries the
    /// `Retry-After` in whole seconds (at least 1).
    pub(crate) fn take_tokens(&self, key: &DidNostr, now: Duration) -> Result<(), u64> {
        let limits = self.limits;
        let mut state = self.lock();
        let state = &mut *state;
        let key_bucket = state
            .keys
            .entry(*key)
            .or_insert_with(|| TokenBucket::new(limits.key_rate, limits.key_burst, now));
        let all_bucket = state
            .all
            .get_or_insert_with(|| TokenBucket::new(limits.all_rate, limits.all_burst, now));
        let wait = key_bucket.wait_secs(now).max(all_bucket.wait_secs(now));
        if wait > 0 {
            return Err(wait);
        }
        // Both hold a token at this same `now`, so neither take can fail.
        let taken = key_bucket.try_take(now).and(all_bucket.try_take(now));
        taken.map_err(|retry| retry.max(1))
    }

    /// Forgets the buckets of keys no longer in the view. A key that comes
    /// back starts with a full bucket, as a new key does.
    pub(crate) fn retain_keys(&self, keys: &HashSet<DidNostr>) {
        self.lock().keys.retain(|key, _| keys.contains(key));
    }

    /// Reserves one request slot on `lease` and `bytes` of the body budget,
    /// or nothing. The reservation is released when the guard drops.
    pub(crate) fn reserve(self: &Arc<Self>, lease: LeaseId, bytes: u64) -> Option<Reservation> {
        let mut state = self.lock();
        let on_lease = state.in_flight.get(&lease).copied().unwrap_or(0);
        let fits = on_lease < self.limits.per_lease
            && state.total < self.limits.total
            && state
                .bytes
                .checked_add(bytes)
                .is_some_and(|b| b <= self.limits.body_budget_bytes);
        if !fits {
            return None;
        }
        state.in_flight.insert(lease, on_lease + 1);
        state.total += 1;
        state.bytes += bytes;
        Some(Reservation {
            limiter: Arc::clone(self),
            lease,
            bytes,
        })
    }

    #[cfg(test)]
    fn in_use(&self) -> (usize, u64) {
        let state = self.lock();
        (state.total, state.bytes)
    }
}

/// One request's slot and body bytes, held until the exchange with the
/// gate (or the controller) has ended and the answer is relayed.
#[derive(Debug)]
pub(crate) struct Reservation {
    limiter: Arc<Limiter>,
    lease: LeaseId,
    bytes: u64,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut state = self.limiter.lock();
        state.total = state.total.saturating_sub(1);
        state.bytes = state.bytes.saturating_sub(self.bytes);
        if let Some(count) = state.in_flight.get_mut(&self.lease) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                state.in_flight.remove(&self.lease);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(hex: &str) -> DidNostr {
        DidNostr::from_hex(hex).expect("valid key")
    }

    #[test]
    fn e3b_11_reservations_hold_per_lease_total_and_budget() {
        let limiter = Arc::new(Limiter::new(ProxyLimits {
            per_lease: 2,
            total: 3,
            body_budget_bytes: 100,
            ..ProxyLimits::default()
        }));
        let a = LeaseId::from_bytes([1; 16]);
        let b = LeaseId::from_bytes([2; 16]);
        let first = limiter.reserve(a, 10).expect("first on a");
        let second = limiter.reserve(a, 10).expect("second on a");
        assert!(
            limiter.reserve(a, 0).is_none(),
            "a third on one lease is busy"
        );
        let third = limiter.reserve(b, 80).expect("first on b");
        assert!(limiter.reserve(b, 0).is_none(), "the total is reached");
        drop(third);
        assert!(
            limiter.reserve(b, 81).is_none(),
            "81 bytes would pass the 100-byte budget"
        );
        let fits = limiter.reserve(b, 80).expect("80 fits");
        drop((first, second, fits));
        assert_eq!(limiter.in_use(), (0, 0), "every reservation released");
    }

    #[test]
    fn e3b_11b_per_key_and_all_keys_buckets_are_taken_together() {
        let limiter = Limiter::new(ProxyLimits {
            key_rate: 10,
            key_burst: 2,
            all_rate: 20,
            all_burst: 3,
            ..ProxyLimits::default()
        });
        let now = Duration::from_secs(100);
        let k0 = key("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798");
        let k1 = key("c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5");
        assert_eq!(limiter.take_tokens(&k0, now), Ok(()), "k0 first");
        assert_eq!(limiter.take_tokens(&k0, now), Ok(()), "k0 second");
        assert_eq!(limiter.take_tokens(&k0, now), Err(1), "k0 bucket empty");
        assert_eq!(
            limiter.take_tokens(&k1, now),
            Ok(()),
            "all-keys holds one more"
        );
        assert_eq!(
            limiter.take_tokens(&k1, now),
            Err(1),
            "the all-keys bucket is empty although k1 has a token"
        );
        let later = now + Duration::from_millis(100);
        assert_eq!(limiter.take_tokens(&k1, later), Ok(()), "refilled");
    }
}
