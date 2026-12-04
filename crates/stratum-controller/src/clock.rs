//! Time sources: the system clock for production and a settable clock for
//! tests.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use stratum_node_core::UnixTime;

/// A source of the current time in whole Unix seconds.
///
/// The server reads the clock once per request and passes the value to every
/// time-dependent check (signed-request freshness, challenge expiry, audit
/// timestamps), so a test can pin it with [`ManualClock`].
pub trait Clock: Send + Sync + fmt::Debug {
    /// Returns the current time.
    fn now(&self) -> UnixTime;

    /// Returns a reading of a clock that never steps backwards or forwards
    /// with the wall clock, for measuring intervals.
    ///
    /// Only differences between two readings mean anything. The controller
    /// times the gate's lease with it (the 310 second enforcement fallback
    /// and the window after a replaced gate's last answer), so that setting
    /// the wall clock
    /// cannot make a suspension look enforced early.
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

    /// Time since the first reading in this process, from the operating
    /// system's monotonic clock.
    fn monotonic(&self) -> Duration {
        static ORIGIN: OnceLock<Instant> = OnceLock::new();
        ORIGIN.get_or_init(Instant::now).elapsed()
    }
}

/// A clock that only moves when told to; clones share one value.
///
/// Its [`monotonic`](Clock::monotonic) reading is the same value as a
/// duration, so a test that advances the clock also advances every interval
/// the controller measures. Setting it backwards makes intervals read as
/// zero, never negative.
///
/// # Examples
///
/// ```
/// use stratum_controller::{Clock, ManualClock};
///
/// let clock = ManualClock::new(1_700_000_000);
/// let shared = clock.clone();
/// clock.advance(61);
/// assert_eq!(shared.now().as_secs(), 1_700_000_061);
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
