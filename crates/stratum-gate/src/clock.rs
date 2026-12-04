//! Time sources: the system clock for production and a settable clock for
//! tests, read the same way as in `stratum-controller`.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use stratum_node_core::UnixTime;

/// A source of the current time: wall time in whole Unix seconds, and a
/// monotonic reading.
///
/// Every time-dependent rule in the gate reads this clock. Signed-request
/// freshness, the replay cache's retention, the start-up window, the taint
/// window and the admission rate limit use [`now`](Self::now); the
/// directory lease uses [`monotonic`](Self::monotonic), so a step of the
/// wall clock can neither lengthen nor shorten it. A test pins both with
/// [`ManualClock`] instead of sleeping.
pub trait Clock: Send + Sync + fmt::Debug {
    /// Returns the current wall time.
    fn now(&self) -> UnixTime;

    /// Returns the time elapsed since a fixed origin on a clock that never
    /// goes backwards and is not stepped with the wall clock. Only
    /// differences between two readings mean anything.
    fn monotonic(&self) -> Duration;
}

/// The operating system's wall clock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> UnixTime {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        UnixTime::from_secs(secs)
    }

    /// Time since the first monotonic reading taken in this process.
    fn monotonic(&self) -> Duration {
        static ORIGIN: OnceLock<Instant> = OnceLock::new();
        ORIGIN.get_or_init(Instant::now).elapsed()
    }
}

/// A clock that only moves when told to; clones share one value.
///
/// Its monotonic reading is the same value as a [`Duration`] since the
/// Unix epoch, so moving it forward moves the directory lease too. Setting
/// it backwards is allowed for tests and moves both readings back.
///
/// # Examples
///
/// ```
/// use stratum_gate::{Clock, ManualClock};
///
/// let clock = ManualClock::new(1_700_000_000);
/// let shared = clock.clone();
/// clock.advance(61);
/// assert_eq!(shared.now().as_secs(), 1_700_000_061);
/// assert_eq!(shared.monotonic().as_secs(), 1_700_000_061);
/// ```
#[derive(Debug, Clone)]
pub struct ManualClock(Arc<AtomicU64>);

impl ManualClock {
    /// Creates a clock reading `secs`.
    pub fn new(secs: u64) -> Self {
        Self(Arc::new(AtomicU64::new(secs)))
    }

    /// Sets the time to `secs`.
    pub fn set(&self, secs: u64) {
        self.0.store(secs, Ordering::SeqCst);
    }

    /// Moves the time forward by `secs`.
    pub fn advance(&self, secs: u64) {
        self.0.fetch_add(secs, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now(&self) -> UnixTime {
        UnixTime::from_secs(self.0.load(Ordering::SeqCst))
    }

    fn monotonic(&self) -> Duration {
        Duration::from_secs(self.0.load(Ordering::SeqCst))
    }
}
