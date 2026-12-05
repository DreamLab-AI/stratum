//! The proxy's own limits: per-key and all-keys token buckets (the gate's
//! [`TokenBucket`], taken all or nothing as the gate takes them), requests
//! in flight per lease and in all, the total body budget, and the result
//! route's own bucket and answer cache for each lease.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use stratum_gate::wire::{
    TokenBucket, DEFAULT_APP_KEYS_BURST, DEFAULT_APP_KEYS_RATE, DEFAULT_PRINCIPAL_BURST,
    DEFAULT_PRINCIPAL_RATE,
};
use stratum_node_core::{DidNostr, Sha256Digest};
use stratum_work_wire::lease::LeaseId;

/// The burst of one lease's result bucket: 5 results at once.
///
/// A job reports one result, and sends it again only after an answer it
/// did not receive (a 502, a 504 or a broken connection), so a handful
/// covers every honest job with room to spare. Raising it lets a hostile
/// job reach the controller that many more times at once.
pub const RESULT_BURST: u32 = 5;

/// The result bucket's refill: one more result every 10 s.
///
/// A job's retries after an outage are seconds apart at the fastest, and
/// the bucket outlives the lease by the 300 s for which an ended lease
/// keeps its result route, so the most one lease can send the controller
/// in that time is `RESULT_BURST + 300 / 10` results.
pub const RESULT_REFILL_SECS: u32 = 10;

/// The most answers the proxy remembers for one lease: the recorded
/// result and a few conflicting ones. A job that invents more bodies than
/// this is answered by the controller for the rest, at the bucket's rate.
pub const MAX_CACHED_RESULTS_PER_LEASE: usize = 4;

/// The largest controller answer the proxy remembers, in bytes. An
/// acknowledgement or an error envelope is under 200 bytes; a longer
/// answer is relayed and not remembered.
pub const MAX_CACHED_ANSWER_BYTES: usize = 4096;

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
    results: HashMap<LeaseId, LeaseResults>,
}

/// One lease's result route: its bucket and the controller's final
/// answers, by the result's canonical hash.
#[derive(Debug)]
struct LeaseResults {
    bucket: TokenBucket,
    answers: Vec<(Sha256Digest, Arc<CachedAnswer>)>,
}

/// A final answer of the controller to one result on one lease, kept to
/// answer an identical repeat without asking again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CachedAnswer {
    pub(crate) status: u16,
    pub(crate) content_type: String,
    pub(crate) body: Vec<u8>,
}

/// The monotonic reading the result bucket is given: real time divided by
/// [`RESULT_REFILL_SECS`], so that the gate's bucket at one token a
/// second refills one token in that many real seconds.
fn result_clock(now: Duration) -> Duration {
    now / RESULT_REFILL_SECS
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

    /// Takes one token from `lease`'s result bucket at monotonic `now`.
    /// `Err` carries the `Retry-After` in seconds: the wait rounded up to
    /// a whole number of [`RESULT_REFILL_SECS`], so never too short.
    pub(crate) fn take_result_token(&self, lease: LeaseId, now: Duration) -> Result<(), u64> {
        let scaled = result_clock(now);
        let mut state = self.lock();
        let entry = state.results.entry(lease).or_insert_with(|| LeaseResults {
            bucket: TokenBucket::new(1, RESULT_BURST, scaled),
            answers: Vec::new(),
        });
        entry
            .bucket
            .try_take(scaled)
            .map_err(|wait| wait.saturating_mul(u64::from(RESULT_REFILL_SECS)).max(1))
    }

    /// The controller's final answer to the result with canonical hash
    /// `result` on `lease`, if the proxy holds it.
    pub(crate) fn cached_result(
        &self,
        lease: &LeaseId,
        result: &Sha256Digest,
    ) -> Option<Arc<CachedAnswer>> {
        let state = self.lock();
        let entry = state.results.get(lease)?;
        entry
            .answers
            .iter()
            .find(|(hash, _)| hash == result)
            .map(|(_, answer)| Arc::clone(answer))
    }

    /// Remembers the controller's final `answer` to the result with
    /// canonical hash `result` on `lease`. Nothing is kept for a lease
    /// that has left the view, past [`MAX_CACHED_RESULTS_PER_LEASE`], or
    /// for a result already held.
    pub(crate) fn cache_result(&self, lease: &LeaseId, result: Sha256Digest, answer: CachedAnswer) {
        let mut state = self.lock();
        let Some(entry) = state.results.get_mut(lease) else {
            return;
        };
        let held = entry.answers.iter().any(|(hash, _)| *hash == result);
        if !held && entry.answers.len() < MAX_CACHED_RESULTS_PER_LEASE {
            entry.answers.push((result, Arc::new(answer)));
        }
    }

    /// Forgets the result buckets and answers of leases no longer in the
    /// view: such a lease has no socket, so nothing more arrives for it.
    pub(crate) fn retain_leases(&self, leases: &HashSet<LeaseId>) {
        self.lock()
            .results
            .retain(|lease, _| leases.contains(lease));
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
    fn e3b_11_a_leases_result_bucket_admits_five_then_one_every_ten_seconds() {
        let limiter = Limiter::new(ProxyLimits::default());
        let a = LeaseId::from_bytes([1; 16]);
        let b = LeaseId::from_bytes([2; 16]);
        let start = Duration::from_secs(1000);
        for n in 0..RESULT_BURST {
            assert_eq!(limiter.take_result_token(a, start), Ok(()), "burst {n}");
        }
        assert_eq!(
            limiter.take_result_token(a, start),
            Err(10),
            "empty: one returns in 10 s"
        );
        assert_eq!(
            limiter.take_result_token(a, start + Duration::from_secs(4)),
            Err(10),
            "4 s later 6 s remain, stated as a whole period: never too short"
        );
        assert_eq!(
            limiter.take_result_token(b, start),
            Ok(()),
            "another lease has its own bucket"
        );
        let later = start + Duration::from_secs(10);
        assert_eq!(limiter.take_result_token(a, later), Ok(()), "one returned");
        assert_eq!(limiter.take_result_token(a, later), Err(10), "only one");
        // Over the 300 s an ended lease keeps its route: the burst, then one
        // every 10 s, however often the job asks.
        let limiter = Limiter::new(ProxyLimits::default());
        let mut admitted = 0_u32;
        for tenth in 0..=3000_u64 {
            let now = start + Duration::from_millis(tenth * 100);
            if limiter.take_result_token(a, now).is_ok() {
                admitted += 1;
            }
        }
        assert_eq!(
            admitted,
            RESULT_BURST + 300 / RESULT_REFILL_SECS,
            "the bound"
        );
    }

    #[test]
    fn e3b_11_cached_results_are_per_lease_bounded_and_dropped_with_the_lease() {
        let limiter = Limiter::new(ProxyLimits::default());
        let a = LeaseId::from_bytes([1; 16]);
        let b = LeaseId::from_bytes([2; 16]);
        let now = Duration::from_secs(1);
        let answer = |status| CachedAnswer {
            status,
            content_type: "application/json".to_owned(),
            body: b"{}".to_vec(),
        };
        let hash = |n: u8| Sha256Digest::of(&[n]);
        limiter.cache_result(&a, hash(0), answer(200));
        assert_eq!(
            limiter.cached_result(&a, &hash(0)),
            None,
            "nothing is kept for a lease that never asked"
        );
        limiter.take_result_token(a, now).expect("a token");
        limiter.take_result_token(b, now).expect("a token");
        limiter.cache_result(&a, hash(0), answer(200));
        limiter.cache_result(&a, hash(0), answer(409));
        assert_eq!(
            limiter.cached_result(&a, &hash(0)).map(|c| c.status),
            Some(200),
            "the first answer stands"
        );
        assert_eq!(limiter.cached_result(&b, &hash(0)), None, "per lease");
        for n in 1..=10 {
            limiter.cache_result(&a, hash(n), answer(409));
        }
        let held = (0..=10)
            .filter(|n| limiter.cached_result(&a, &hash(*n)).is_some())
            .count();
        assert_eq!(held, MAX_CACHED_RESULTS_PER_LEASE, "bounded");
        limiter.retain_leases(&HashSet::from([b]));
        assert_eq!(limiter.cached_result(&a, &hash(0)), None, "dropped with a");
        for n in 0..RESULT_BURST {
            assert_eq!(
                limiter.take_result_token(a, now),
                Ok(()),
                "a fresh bucket {n}"
            );
        }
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
