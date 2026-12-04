//! The admission rate limit (E2.15): at most
//! `limits.admission_requests_per_minute` redemption requests in each
//! 60-second window, counted for the whole gate.

use std::sync::{Mutex, PoisonError};

use stratum_node_core::UnixTime;

const WINDOW_SECS: u64 = 60;

#[derive(Debug, Default)]
struct Window {
    start: u64,
    count: u32,
}

/// A fixed-window counter on the injected clock.
#[derive(Debug, Default)]
pub(crate) struct RateLimiter {
    window: Mutex<Window>,
}

impl RateLimiter {
    /// Counts one request at `now` against `limit` per minute. `Err` carries
    /// the seconds until the window ends, for `Retry-After` (at least 1).
    pub(crate) fn check(&self, now: UnixTime, limit: u32) -> Result<(), u64> {
        let mut window = self.window.lock().unwrap_or_else(PoisonError::into_inner);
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
