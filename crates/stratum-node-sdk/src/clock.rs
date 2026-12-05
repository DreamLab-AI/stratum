//! The clock the retry table reads and sleeps on.
//!
//! A job measures the lease deadline against its own wall clock (contract,
//! "What a job sees": "the job measures against its own, and the 60 s
//! margin absorbs skew"). Tests replace the clock with [`ManualClock`], whose
//! sleeps advance time at once and are recorded.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A wall clock and a way to wait on it.
pub trait Clock: Send + Sync + fmt::Debug {
    /// The time since the Unix epoch.
    fn now(&self) -> Duration;

    /// Waits for `duration`.
    fn sleep(&self, duration: Duration);
}

/// The system's wall clock and `std::thread::sleep`.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        // A clock set before 1970 reads as the epoch: every deadline is then
        // far ahead, and the proxy still enforces the real one.
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or(Duration::ZERO)
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// A clock that moves only when told to, or when slept on.
///
/// Clones share one time, so a test can hand one clone to the code under
/// test and keep another to read the sleeps.
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use stratum_node_sdk::clock::{Clock, ManualClock};
///
/// let clock = ManualClock::at(Duration::from_secs(1_000));
/// let seen = clock.clone();
/// clock.sleep(Duration::from_secs(4));
/// assert_eq!(seen.now(), Duration::from_secs(1_004));
/// assert_eq!(seen.sleeps(), vec![Duration::from_secs(4)]);
/// ```
#[derive(Debug, Clone)]
pub struct ManualClock {
    state: Arc<Mutex<ManualState>>,
}

#[derive(Debug)]
struct ManualState {
    now: Duration,
    sleeps: Vec<Duration>,
}

impl ManualClock {
    /// A clock reading `now` since the Unix epoch.
    pub fn at(now: Duration) -> Self {
        Self {
            state: Arc::new(Mutex::new(ManualState {
                now,
                sleeps: Vec::new(),
            })),
        }
    }

    /// Moves the clock forward without recording a sleep.
    pub fn advance(&self, by: Duration) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.now = state.now.saturating_add(by);
    }

    /// Every sleep so far, in order.
    pub fn sleeps(&self) -> Vec<Duration> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .sleeps
            .clone()
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Duration {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .now
    }

    fn sleep(&self, duration: Duration) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.now = state.now.saturating_add(duration);
        state.sleeps.push(duration);
    }
}
