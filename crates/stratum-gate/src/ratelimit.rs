//! Gate rate limits:
//!
//! 1. The admission rate limits (E2.15), counted for the whole gate: at
//!    most `limits.admission_requests_per_minute` requests in each
//!    60-second window on `redeem`, and as many again on `notice`; and a
//!    token bucket ([`ADMISSION_SIGNED_RATE`], [`ADMISSION_SIGNED_BURST`])
//!    shared by `operation` and `confirm`, which a joining client polls.
//! 2. The signed pod-request token buckets (E3b.11a): per principal (10/s,
//!    burst 20), all application keys together (20/s, burst 20), and the
//!    whole node (40/s, burst 40). They keep the pod server's NIP-98 replay
//!    guard from filling: it holds 65,536 live ids, each for at most 121 s,
//!    so at most 40 + 40 × 121 = 4,880 come through this gate. To the pod
//!    server the gate is one unforwarded peer, so of its shares only the one
//!    per signing key (1,024 ids) applies to a member.
//! 3. The tenant-route token buckets ([`TENANT_RATE_LIMITS`]): per verified
//!    member and for the whole node, taken once the signature has been
//!    verified and before anything is forwarded to the controller.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use stratum_node_core::{DidNostr, EventId, UnixTime};

use crate::directory::ListenerKind;

const WINDOW_SECS: u64 = 60;

/// Nanotokens per whole token (`10^9` nanos per second, so `rate` tokens/sec
/// equals `rate` nanotokens per nanosecond).
const SCALE: u128 = 1_000_000_000;

/// Default sustained rate for one principal (member or application key):
/// 10 requests a second.
pub const DEFAULT_PRINCIPAL_RATE: u32 = 10;

/// Default burst for one principal: 20 requests.
pub const DEFAULT_PRINCIPAL_BURST: u32 = 20;

/// Default sustained rate for all application keys together: 20 requests a
/// second.
pub const DEFAULT_APP_KEYS_RATE: u32 = 20;

/// Default burst for all application keys together: 20 requests.
pub const DEFAULT_APP_KEYS_BURST: u32 = 20;

/// Default sustained rate for the whole node: 40 requests a second.
pub const DEFAULT_NODE_RATE: u32 = 40;

/// Default burst for the whole node: 40 requests.
pub const DEFAULT_NODE_BURST: u32 = 40;

/// Sustained rate of `operation` and `confirm` together, for the whole
/// gate: 10 requests a second.
///
/// The directory publishes no figure for these two routes, and
/// `limits.admission_requests_per_minute` (30 by default) cannot serve: one
/// joining client polls `operation` every 2 s for up to two minutes, which
/// is that whole allowance. Ten a second carries some twenty clients
/// joining at once and still bounds what the controller is asked.
pub const ADMISSION_SIGNED_RATE: u32 = 10;

/// Burst of the bucket `operation` and `confirm` share: 20 requests.
pub const ADMISSION_SIGNED_BURST: u32 = 20;

/// The limits on tenant routes: 30 requests a second per verified member
/// with a burst of 60, and 60 a second for the whole node with a burst of
/// 120.
///
/// These are constants of the gate, as the pod limits are: the directory
/// publishes no figure for tenant routes. The `stratum` client sends at
/// most three tenant requests for one command, so a script that runs a
/// command every 100 ms stays inside one member's allowance; the node-wide
/// figure bounds what the controller, which verifies each request and
/// reads its store, is asked in all. The application-key figures are not
/// used: an application key is never admitted on a tenant route.
pub const TENANT_RATE_LIMITS: PodRateLimits = PodRateLimits {
    per_principal_rate: 30,
    per_principal_burst: 60,
    app_keys_rate: 60,
    app_keys_burst: 120,
    node_rate: 60,
    node_burst: 120,
};

/// Token-bucket limits for signed pod requests (E3b.11a).
///
/// The gate's binary always uses [`PodRateLimits::default`]. Tests may pass
/// scaled limits (or disable them as a negative control) through
/// [`GateOptions::with_pod_rate_limits`](crate::GateOptions::with_pod_rate_limits).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PodRateLimits {
    /// Sustained requests per second per principal (member or application key).
    pub per_principal_rate: u32,
    /// Burst capacity per principal.
    pub per_principal_burst: u32,
    /// Sustained requests per second for all application keys combined.
    pub app_keys_rate: u32,
    /// Burst capacity for all application keys combined.
    pub app_keys_burst: u32,
    /// Sustained requests per second for the whole node.
    pub node_rate: u32,
    /// Burst capacity for the whole node.
    pub node_burst: u32,
}

impl Default for PodRateLimits {
    fn default() -> Self {
        Self {
            per_principal_rate: DEFAULT_PRINCIPAL_RATE,
            per_principal_burst: DEFAULT_PRINCIPAL_BURST,
            app_keys_rate: DEFAULT_APP_KEYS_RATE,
            app_keys_burst: DEFAULT_APP_KEYS_BURST,
            node_rate: DEFAULT_NODE_RATE,
            node_burst: DEFAULT_NODE_BURST,
        }
    }
}

/// One token bucket on a monotonic clock: `rate` tokens a second, holding
/// at most `burst`, starting full. The gate's signed pod-request limits are
/// built from these, and the pod proxy builds its own from the same type.
///
/// The bucket never reads a clock itself: every call takes `now`, a
/// monotonic reading such as [`Clock::monotonic`](crate::Clock::monotonic)
/// (or a [`ManualClock`](crate::ManualClock)'s in a test). A reading earlier
/// than the last one adds nothing. Tokens are counted in billionths, so a
/// fraction of a second refills exactly.
///
/// To take from several buckets all or nothing (the gate's rule: a refusal
/// takes no token from any bucket), ask each one
/// [`wait_secs`](Self::wait_secs) at the same `now`; only if every answer
/// is 0, [`try_take`](Self::try_take) from each, which then cannot fail.
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use stratum_gate::wire::TokenBucket;
///
/// let start = Duration::from_secs(100);
/// let mut bucket = TokenBucket::new(10, 20, start);
/// for _ in 0..20 {
///     assert!(bucket.try_take(start).is_ok(), "the burst is admitted");
/// }
/// assert_eq!(bucket.try_take(start), Err(1), "empty: retry after 1 s");
/// // A tenth of a second later one token has returned.
/// let later = start + Duration::from_millis(100);
/// assert_eq!(bucket.wait_secs(later), 0, "a token is back");
/// assert!(bucket.try_take(later).is_ok(), "and is taken");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenBucket {
    rate: u32,
    burst: u32,
    tokens: u128,
    last: Duration,
}

impl TokenBucket {
    /// A full bucket of `burst` tokens refilling at `rate` a second, as of
    /// `now`. With `burst` 0 it never admits anything.
    pub fn new(rate: u32, burst: u32, now: Duration) -> Self {
        Self {
            rate,
            burst,
            tokens: u128::from(burst) * SCALE,
            last: now,
        }
    }

    /// Refills the bucket up to `now` and returns 0 if it holds a whole
    /// token, or else how long until it will, in whole seconds rounded up
    /// and at least 1 (the `Retry-After` value). Takes nothing.
    pub fn wait_secs(&mut self, now: Duration) -> u64 {
        self.refill(now);
        self.retry_after_secs()
    }

    /// Refills the bucket up to `now` and takes one token.
    ///
    /// # Errors
    ///
    /// The [`wait_secs`](Self::wait_secs) figure when the bucket holds no
    /// whole token; nothing is taken then.
    pub fn try_take(&mut self, now: Duration) -> Result<(), u64> {
        let wait = self.wait_secs(now);
        if wait > 0 {
            return Err(wait);
        }
        self.tokens -= SCALE;
        Ok(())
    }

    fn refill(&mut self, now: Duration) {
        let cap = u128::from(self.burst) * SCALE;
        if now > self.last {
            let elapsed_ns = now.saturating_sub(self.last).as_nanos();
            let added = elapsed_ns.saturating_mul(u128::from(self.rate));
            self.tokens = self.tokens.saturating_add(added).min(cap);
            self.last = now;
        }
    }

    fn retry_after_secs(&self) -> u64 {
        if self.tokens >= SCALE {
            return 0;
        }
        let deficit = SCALE - self.tokens;
        let rate_u128 = u128::from(self.rate.max(1));
        let nanos = deficit.div_ceil(rate_u128);
        let secs = nanos.div_ceil(SCALE);
        u64::try_from(secs).unwrap_or(u64::MAX).max(1)
    }

    fn is_full(&self) -> bool {
        self.tokens >= u128::from(self.burst) * SCALE
    }
}

#[derive(Debug)]
struct PodBuckets {
    principals: HashMap<DidNostr, TokenBucket>,
    app_keys: Option<TokenBucket>,
    node: Option<TokenBucket>,
}

/// Monotonic token-bucket rate limiter for signed pod requests, and, as a
/// second instance with its own limits, for tenant routes.
#[derive(Debug)]
pub(crate) struct PodRateLimiter {
    limits: PodRateLimits,
    buckets: Mutex<PodBuckets>,
}

impl PodRateLimiter {
    pub(crate) fn new(limits: PodRateLimits) -> Self {
        Self {
            limits,
            buckets: Mutex::new(PodBuckets {
                principals: HashMap::new(),
                app_keys: None,
                node: None,
            }),
        }
    }

    /// Checks whether every applicable bucket currently holds at least one
    /// token, without consuming any token. Used at the request head so a
    /// client does not upload a body only to be refused 429.
    pub(crate) fn peek_available(
        &self,
        now: Duration,
        principal: &DidNostr,
        listener: ListenerKind,
    ) -> Result<(), u64> {
        let mut guard = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        let wait = self.refill_and_wait(&mut guard, now, principal, listener);
        if wait == 0 {
            Ok(())
        } else {
            Err(wait)
        }
    }

    /// Atomically checks that every applicable bucket holds at least one token
    /// and takes one from each. If any bucket is short, takes nothing and
    /// returns the longest `Retry-After` in whole seconds (at least 1).
    pub(crate) fn try_take(
        &self,
        now: Duration,
        principal: &DidNostr,
        listener: ListenerKind,
    ) -> Result<(), u64> {
        let mut guard = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        let wait = self.refill_and_wait(&mut guard, now, principal, listener);
        if wait > 0 {
            return Err(wait);
        }
        // All applicable buckets hold >= SCALE; take one from each.
        let limits = self.limits;
        let p_bucket = guard.principals.entry(*principal).or_insert_with(|| {
            TokenBucket::new(limits.per_principal_rate, limits.per_principal_burst, now)
        });
        p_bucket.tokens -= SCALE;
        if listener == ListenerKind::Proxy {
            let a_bucket = guard.app_keys.get_or_insert_with(|| {
                TokenBucket::new(limits.app_keys_rate, limits.app_keys_burst, now)
            });
            a_bucket.tokens -= SCALE;
        }
        let n_bucket = guard
            .node
            .get_or_insert_with(|| TokenBucket::new(limits.node_rate, limits.node_burst, now));
        n_bucket.tokens -= SCALE;
        // Periodically drop fully refilled per-principal entries so memory
        // stays bounded to active principals.
        if guard.principals.len() > 256 {
            guard.principals.retain(|key, bucket| {
                if key == principal {
                    return true;
                }
                bucket.refill(now);
                !bucket.is_full()
            });
        }
        Ok(())
    }

    fn refill_and_wait(
        &self,
        guard: &mut PodBuckets,
        now: Duration,
        principal: &DidNostr,
        listener: ListenerKind,
    ) -> u64 {
        let mut wait = 0u64;
        if let Some(bucket) = guard.principals.get_mut(principal) {
            wait = wait.max(bucket.wait_secs(now));
        } else if self.limits.per_principal_burst == 0 {
            wait = wait.max(1);
        }
        if listener == ListenerKind::Proxy {
            if let Some(bucket) = guard.app_keys.as_mut() {
                wait = wait.max(bucket.wait_secs(now));
            } else if self.limits.app_keys_burst == 0 {
                wait = wait.max(1);
            }
        }
        if let Some(bucket) = guard.node.as_mut() {
            wait = wait.max(bucket.wait_secs(now));
        } else if self.limits.node_burst == 0 {
            wait = wait.max(1);
        }
        wait
    }
}

#[derive(Debug, Default)]
struct Window {
    start: u64,
    count: u32,
}

/// A fixed-window counter on the injected clock: one admission route's
/// requests in the current minute.
#[derive(Debug, Default)]
pub(crate) struct RateLimiter {
    window: Mutex<Window>,
}

impl RateLimiter {
    /// Counts one request at `now` against `limit` per minute. `Err` carries
    /// the seconds until the window ends, for `Retry-After` (at least 1).
    pub(crate) fn check(&self, now: UnixTime, limit: u32) -> Result<(), u64> {
        self.window
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .count(now, limit)
    }
}

impl Window {
    /// Counts one request at `now` against `limit` per minute, as
    /// [`RateLimiter::check`] does.
    fn count(&mut self, now: UnixTime, limit: u32) -> Result<(), u64> {
        let window = self;
        let now = now.as_secs();
        if now >= window.start.saturating_add(WINDOW_SECS) || now < window.start {
            window.start = now;
            window.count = 0;
        }
        if window.count < limit {
            window.count += 1;
            Ok(())
        } else {
            Err(window
                .start
                .saturating_add(WINDOW_SECS)
                .saturating_sub(now)
                .max(1))
        }
    }
}

/// An admission route the controller serves. Any other name under
/// `/api/v1/admission/` is not a route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AdmissionRoute {
    /// `notice`: unsigned, static.
    Notice,
    /// `redeem`: signed by the invited identity, who is not yet a member.
    Redeem,
    /// `operation`: signed by a member, polled while a pod is provisioned.
    Operation,
    /// `confirm`: signed by a member.
    Confirm,
}

impl AdmissionRoute {
    /// The route `name` is, if the controller serves it.
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        match name {
            "notice" => Some(Self::Notice),
            "redeem" => Some(Self::Redeem),
            "operation" => Some(Self::Operation),
            "confirm" => Some(Self::Confirm),
            _ => None,
        }
    }
}

/// The admission routes' limits, each counted for the whole gate: the gate
/// verifies no signature on these routes, so there is no principal to
/// count by. The steward route is the exception: it is counted per
/// steward, after the signature verifies.
#[derive(Debug, Default)]
pub(crate) struct AdmissionLimiter {
    notice: RateLimiter,
    redeem: RateLimiter,
    signed: Mutex<Option<TokenBucket>>,
    /// The steward route's windows (forum tier), one per steward, apart
    /// from `redeem`'s so that a flood on one cannot starve the other. Only
    /// a listed steward's verified new event is counted, so no one else
    /// can spend a steward's window (review FT-1, L1; FT-2, N2).
    stewards: Mutex<HashMap<DidNostr, StewardWindow>>,
    /// The steward route's resends, for the whole gate: a steward's event
    /// that its window has counted already, or that is stale (review
    /// FT-2, N2). A resend can only fetch the controller's stored answer.
    steward_resends: RateLimiter,
    /// The steward route's signature checks, for the whole gate, drawn on
    /// by every request whatever key it claims (review FT-2, N3; FT-3,
    /// F1): once spent, a claimed key that is no steward is refused
    /// unchecked, which bounds the Schnorr verifications forced for such
    /// keys.
    steward_strangers: RateLimiter,
    /// Browser WebSocket session-ticket upgrades (D28), counted per minute
    /// across the gate before forwarding to `tenant.sock`.
    browser_sessions: RateLimiter,
}

/// One steward's window, and the events it has counted that are still
/// fresh, each with the last second it is fresh. An event is counted once:
/// the same event again is a resend.
#[derive(Debug, Default)]
struct StewardWindow {
    window: Window,
    counted: HashMap<EventId, u64>,
}

/// A steward's request, verified, as the steward route counts it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StewardEvent {
    /// The listed steward that signed it.
    pub(crate) steward: DidNostr,
    /// Its event ID.
    pub(crate) id: EventId,
    /// The last second its event passes the freshness check, or `None`
    /// when it is stale now and verified only freshness aside.
    pub(crate) fresh_until: Option<UnixTime>,
}

impl AdmissionLimiter {
    /// Counts one request on `route`: `notice` and `redeem` each against
    /// `per_minute` in their own window at `now`; `operation` and `confirm`
    /// against their shared bucket at `monotonic`. `Err` carries the
    /// `Retry-After` in seconds (at least 1).
    pub(crate) fn check(
        &self,
        route: AdmissionRoute,
        now: UnixTime,
        monotonic: Duration,
        per_minute: u32,
    ) -> Result<(), u64> {
        match route {
            AdmissionRoute::Notice => self.notice.check(now, per_minute),
            AdmissionRoute::Redeem => self.redeem.check(now, per_minute),
            AdmissionRoute::Operation | AdmissionRoute::Confirm => self
                .signed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_or_insert_with(|| {
                    TokenBucket::new(ADMISSION_SIGNED_RATE, ADMISSION_SIGNED_BURST, monotonic)
                })
                .try_take(monotonic),
        }
    }

    /// Counts one verified request by a steward, one of the `listed`, at
    /// `now`, each window at `per_minute`. A fresh event that the
    /// steward's window has not counted is counted there, once. Any other,
    /// the same event again or a stale one, is a resend, which only the
    /// gate-wide resend window counts: whoever holds a copy of a steward's
    /// request can spend that window, never the steward's own (review
    /// FT-2, N2). The windows of keys no longer listed are dropped, and an
    /// event is forgotten once it is stale, so a steward's window holds at
    /// most the events counted in three windows (an event is fresh for at
    /// most twice the clock skew, two minutes). `Err` carries the
    /// `Retry-After` in seconds.
    pub(crate) fn check_steward(
        &self,
        event: StewardEvent,
        listed: &HashSet<DidNostr>,
        now: UnixTime,
        per_minute: u32,
    ) -> Result<(), u64> {
        {
            let mut windows = self.stewards.lock().unwrap_or_else(PoisonError::into_inner);
            windows.retain(|key, _| listed.contains(key));
            let own = windows.entry(event.steward).or_default();
            own.counted.retain(|_, until| *until >= now.as_secs());
            if let Some(until) = event.fresh_until {
                if !own.counted.contains_key(&event.id) {
                    own.window.count(now, per_minute)?;
                    own.counted.insert(event.id, until.as_secs());
                    return Ok(());
                }
            }
        }
        self.steward_resends.check(now, per_minute)
    }

    /// Counts one signature check on the steward route, whatever key the
    /// request claims, against `per_minute` for the whole gate at `now`.
    /// `Err` means the budget is spent: the route then answers a claimed
    /// key that is no steward as a request that does not verify, without
    /// checking it, and still checks a steward's.
    pub(crate) fn check_steward_stranger(&self, now: UnixTime, per_minute: u32) -> Result<(), u64> {
        self.steward_strangers.check(now, per_minute)
    }

    /// Counts one browser WebSocket ticket upgrade on `/api/v1/sessions/stream`
    /// against `per_minute` for the gate at `now`.
    pub(crate) fn check_browser_session(&self, now: UnixTime, per_minute: u32) -> Result<(), u64> {
        self.browser_sessions.check(now, per_minute)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stratum_node_core::NostrSecretKey;

    /// Each admission route is limited; `notice` and `redeem` have their
    /// own windows, and `operation` and `confirm` share one bucket.
    /// FT42: the steward route's window is its own: exhausting it leaves
    /// `redeem` unaffected, and the reverse.
    #[test]
    fn ft42_the_steward_window_is_apart_from_redeems() {
        let limiter = AdmissionLimiter::default();
        let (now, mono) = (UnixTime::from_secs(1000), Duration::from_secs(7));
        let (one, two) = (key(1), key(2));
        let listed: HashSet<DidNostr> = [one, two].into_iter().collect();
        let steward = |who, at| limiter.check_steward(fresh(who), &listed, at, 1);
        assert_eq!(steward(one, now), Ok(()), "steward 1");
        assert_eq!(steward(one, now), Err(60), "steward 2");
        // FT75: each steward has its own window.
        assert_eq!(steward(two, now), Ok(()), "another steward");
        assert_eq!(
            limiter.check(AdmissionRoute::Redeem, now, mono, 1),
            Ok(()),
            "redeem unaffected"
        );
        assert_eq!(
            limiter.check(AdmissionRoute::Redeem, now, mono, 1),
            Err(60),
            "redeem now empty"
        );
        let later = UnixTime::from_secs(1060);
        assert_eq!(steward(one, later), Ok(()), "a new window");
        // A key no longer listed loses its window.
        let only_two: HashSet<DidNostr> = [two].into_iter().collect();
        assert_eq!(
            limiter.check_steward(fresh(two), &only_two, later, 1),
            Ok(())
        );
        assert_eq!(
            limiter
                .stewards
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .len(),
            1,
            "the unlisted window is dropped"
        );
        for name in ["steward", "invitations", "steward/invitations"] {
            assert!(AdmissionRoute::from_name(name).is_none(), "{name}");
        }
    }

    #[test]
    fn e2_15_every_admission_route_has_a_limit() {
        let limiter = AdmissionLimiter::default();
        let (now, mono) = (UnixTime::from_secs(1000), Duration::from_secs(7));
        for route in [AdmissionRoute::Notice, AdmissionRoute::Redeem] {
            assert_eq!(limiter.check(route, now, mono, 2), Ok(()), "{route:?} 1");
            assert_eq!(limiter.check(route, now, mono, 2), Ok(()), "{route:?} 2");
            assert_eq!(limiter.check(route, now, mono, 2), Err(60), "{route:?} 3");
        }
        for n in 0..ADMISSION_SIGNED_BURST {
            let route = if n % 2 == 0 {
                AdmissionRoute::Operation
            } else {
                AdmissionRoute::Confirm
            };
            assert_eq!(limiter.check(route, now, mono, 0), Ok(()), "signed {n}");
        }
        assert_eq!(
            limiter.check(AdmissionRoute::Operation, now, mono, 0),
            Err(1),
            "the shared bucket is empty"
        );
        assert_eq!(
            limiter.check(AdmissionRoute::Confirm, now, mono, 0),
            Err(1),
            "for confirm too"
        );
        let later = mono + Duration::from_millis(100);
        assert_eq!(
            limiter.check(AdmissionRoute::Confirm, now, later, 0),
            Ok(()),
            "one returned after a tenth of a second"
        );
        for name in ["notice", "redeem", "operation", "confirm"] {
            assert!(AdmissionRoute::from_name(name).is_some(), "{name}");
        }
        for name in ["status", "redeem2", "", "Notice"] {
            assert!(AdmissionRoute::from_name(name).is_none(), "{name:?}");
        }
    }

    /// A fresh, new event by `steward`.
    fn fresh(steward: DidNostr) -> StewardEvent {
        static NEXT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        StewardEvent {
            steward,
            id: EventId::from_bytes([n; 32]),
            fresh_until: Some(UnixTime::from_secs(u64::MAX)),
        }
    }

    /// FT75 (review FT-2, N2): an event is counted in its steward's window
    /// once; the same event again, or a stale one, is counted in the
    /// gate-wide resend window only, and is forgotten once it is stale.
    #[test]
    fn ft75_a_steward_event_is_counted_once_and_resends_apart() {
        let limiter = AdmissionLimiter::default();
        let now = UnixTime::from_secs(1000);
        let (one, two) = (key(1), key(2));
        let listed: HashSet<DidNostr> = [one, two].into_iter().collect();
        let event = StewardEvent {
            steward: one,
            id: EventId::from_bytes([0xee; 32]),
            fresh_until: Some(UnixTime::from_secs(1059)),
        };
        let check = |e, at| limiter.check_steward(e, &listed, at, 2);
        assert_eq!(check(event, now), Ok(()), "counted");
        assert_eq!(check(event, now), Ok(()), "a resend");
        assert_eq!(check(event, now), Ok(()), "a resend");
        assert_eq!(check(event, now), Err(60), "the resend window is spent");
        let stale = StewardEvent {
            fresh_until: None,
            ..fresh(two)
        };
        assert_eq!(check(stale, now), Err(60), "stale: a resend too");
        assert_eq!(check(fresh(one), now), Ok(()), "steward one's own window");
        assert_eq!(check(fresh(two), now), Ok(()), "steward two's, untouched");
        let windows = limiter
            .stewards
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        assert_eq!(windows[&one].counted.len(), 2, "two events remembered");
        drop(windows);
        // Past its last fresh second the event is forgotten.
        let later = UnixTime::from_secs(1060);
        assert_eq!(check(fresh(one), later), Ok(()), "a new window");
        let windows = limiter
            .stewards
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        assert!(!windows[&one].counted.contains_key(&event.id), "forgotten");
    }

    fn key(byte: u8) -> DidNostr {
        NostrSecretKey::from_bytes(&[byte; 32])
            .expect("valid key")
            .public()
    }

    #[test]
    fn limits_within_a_window() {
        let limiter = RateLimiter::default();
        let t = UnixTime::from_secs;
        assert_eq!(limiter.check(t(1000), 2), Ok(()), "first");
        assert_eq!(limiter.check(t(1010), 2), Ok(()), "second");
        assert_eq!(
            limiter.check(t(1020), 2),
            Err(40),
            "over, retry after the window"
        );
        assert_eq!(limiter.check(t(1060), 2), Ok(()), "new window");
    }

    /// E3b.11a: one principal forwards at most `20 + 10 * T` in `T` seconds,
    /// all app keys at most `20 + 20 * T`, and the node at most `40 + 40 * T`.
    #[test]
    fn e3b_11a_token_buckets_enforce_exact_bounds() {
        let limiter = PodRateLimiter::new(PodRateLimits::default());
        let alice = key(1);
        let mut admitted = 0u64;
        // Run for 10 seconds in 10 ms steps = 1000 ticks, trying 5 per tick.
        for step in 0..=1000u64 {
            let now = Duration::from_millis(step * 10);
            for _ in 0..5 {
                if limiter.try_take(now, &alice, ListenerKind::Member).is_ok() {
                    admitted += 1;
                }
            }
        }
        assert_eq!(admitted, 20 + 10 * 10, "principal bound 20 + 10*T");

        // All app keys together: 4 distinct app keys over 5 seconds -> 20 + 20*5 = 120.
        let limiter = PodRateLimiter::new(PodRateLimits::default());
        let apps = [key(10), key(11), key(12), key(13)];
        let mut admitted = 0u64;
        for step in 0..=500u64 {
            let now = Duration::from_millis(step * 10);
            for app in &apps {
                if limiter.try_take(now, app, ListenerKind::Proxy).is_ok() {
                    admitted += 1;
                }
            }
        }
        assert_eq!(admitted, 20 + 20 * 5, "app_keys bound 20 + 20*T");

        // Whole node: 6 members over 5 seconds -> 40 + 40*5 = 240.
        let limiter = PodRateLimiter::new(PodRateLimits::default());
        let members = [key(20), key(21), key(22), key(23), key(24), key(25)];
        let mut admitted = 0u64;
        for step in 0..=500u64 {
            let now = Duration::from_millis(step * 10);
            for member in &members {
                if limiter.try_take(now, member, ListenerKind::Member).is_ok() {
                    admitted += 1;
                }
            }
        }
        assert_eq!(admitted, 40 + 40 * 5, "node bound 40 + 40*T");
    }

    #[test]
    fn peek_consumes_nothing_and_refusal_is_atomic() {
        let limiter = PodRateLimiter::new(PodRateLimits {
            per_principal_rate: 1,
            per_principal_burst: 5,
            app_keys_rate: 1,
            app_keys_burst: 2,
            node_rate: 1,
            node_burst: 2,
        });
        let a = key(31);
        let b = key(32);
        let t0 = Duration::ZERO;
        // Peek never consumes tokens.
        for _ in 0..10 {
            assert_eq!(
                limiter.peek_available(t0, &a, ListenerKind::Member),
                Ok(()),
                "peek ok"
            );
        }
        // Exhaust node bucket with a (2 tokens).
        assert_eq!(limiter.try_take(t0, &a, ListenerKind::Member), Ok(()), "1");
        assert_eq!(limiter.try_take(t0, &a, ListenerKind::Member), Ok(()), "2");
        // Now b is refused by node bucket with Retry-After >= 1, and b's
        // principal bucket is NOT decremented.
        let retry = limiter
            .try_take(t0, &b, ListenerKind::Member)
            .expect_err("node empty");
        assert!(retry >= 1, "retry >= 1");
        assert_eq!(
            limiter.peek_available(t0, &b, ListenerKind::Member),
            Err(retry),
            "peek matches"
        );
    }

    /// Whole tokens left in `principal`'s bucket, the application keys'
    /// bucket and the node's bucket (`None`: not created yet, so full).
    fn balances(
        limiter: &PodRateLimiter,
        principal: &DidNostr,
    ) -> (Option<u128>, Option<u128>, Option<u128>) {
        let guard = limiter.buckets.lock().expect("lock");
        (
            guard.principals.get(principal).map(|b| b.tokens / SCALE),
            guard.app_keys.map(|b| b.tokens / SCALE),
            guard.node.map(|b| b.tokens / SCALE),
        )
    }

    /// S37 / E3b.11a: a refusal by any one bucket takes nothing from any
    /// bucket, and the balances that survive are exactly those left by the
    /// admitted requests. One case per refusing bucket, at a fixed instant
    /// so no refill blurs the counts.
    #[test]
    fn e3b_11a_a_refusal_leaves_every_balance_unchanged() {
        let t0 = Duration::from_secs(5);

        // The node bucket refuses: b's principal bucket is not charged, a's
        // keeps what a's own requests left.
        let limiter = PodRateLimiter::new(PodRateLimits {
            per_principal_rate: 1,
            per_principal_burst: 5,
            app_keys_rate: 1,
            app_keys_burst: 5,
            node_rate: 1,
            node_burst: 2,
        });
        let (alice, bob) = (key(41), key(42));
        for _ in 0..2 {
            assert_eq!(limiter.try_take(t0, &alice, ListenerKind::Member), Ok(()));
        }
        assert_eq!(
            balances(&limiter, &alice),
            (Some(3), None, Some(0)),
            "a: 5-2, node 2-2"
        );
        assert!(
            limiter.try_take(t0, &bob, ListenerKind::Member).is_err(),
            "node empty"
        );
        assert!(
            limiter.try_take(t0, &alice, ListenerKind::Member).is_err(),
            "node empty"
        );
        assert_eq!(
            balances(&limiter, &bob),
            (None, None, Some(0)),
            "b never charged"
        );
        assert_eq!(
            balances(&limiter, &alice),
            (Some(3), None, Some(0)),
            "a unchanged"
        );

        // The principal bucket refuses: the node bucket is not charged.
        let limiter = PodRateLimiter::new(PodRateLimits {
            per_principal_rate: 1,
            per_principal_burst: 1,
            app_keys_rate: 1,
            app_keys_burst: 5,
            node_rate: 1,
            node_burst: 10,
        });
        assert_eq!(limiter.try_take(t0, &alice, ListenerKind::Member), Ok(()));
        assert!(
            limiter.try_take(t0, &alice, ListenerKind::Member).is_err(),
            "a empty"
        );
        assert_eq!(
            balances(&limiter, &alice),
            (Some(0), None, Some(9)),
            "node 10-1 only"
        );

        // The application keys' bucket refuses: neither y's principal bucket
        // nor the node's is charged, and a member, whom that bucket does not
        // govern, is still admitted.
        let limiter = PodRateLimiter::new(PodRateLimits {
            per_principal_rate: 1,
            per_principal_burst: 5,
            app_keys_rate: 1,
            app_keys_burst: 1,
            node_rate: 1,
            node_burst: 10,
        });
        let (app_x, app_y, member) = (key(43), key(44), key(45));
        assert_eq!(limiter.try_take(t0, &app_x, ListenerKind::Proxy), Ok(()));
        assert_eq!(
            balances(&limiter, &app_x),
            (Some(4), Some(0), Some(9)),
            "x took one of each"
        );
        assert!(
            limiter.try_take(t0, &app_y, ListenerKind::Proxy).is_err(),
            "app keys empty"
        );
        assert_eq!(
            balances(&limiter, &app_y),
            (None, Some(0), Some(9)),
            "y and node uncharged"
        );
        assert_eq!(
            limiter.try_take(t0, &member, ListenerKind::Member),
            Ok(()),
            "member admitted"
        );
        assert_eq!(
            balances(&limiter, &member),
            (Some(4), Some(0), Some(8)),
            "member charged"
        );
        assert_eq!(
            balances(&limiter, &app_x),
            (Some(4), Some(0), Some(8)),
            "x unchanged"
        );
    }
}
