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

/// A file-backed clock for debug end-to-end tests of the `stratumd` binary.
///
/// Compiled only when debug assertions are enabled; release builds never carry
/// it. On every read it parses the trimmed contents of its file in one of three
/// forms:
///
/// - `<unix_secs>`: both [`now`](Clock::now) and [`monotonic`](Clock::monotonic)
///   read `unix_secs` (matching [`ManualClock`]).
/// - `<unix_secs> <mono_secs>`: [`now`](Clock::now) reads `unix_secs` and
///   [`monotonic`](Clock::monotonic) reads `mono_secs` seconds.
/// - `real <mono_offset_secs>`: [`now`](Clock::now) reads [`SystemClock::now`]
///   and [`monotonic`](Clock::monotonic) reads [`SystemClock::monotonic`] plus
///   `mono_offset_secs` seconds, so tests can cross the 310 s enforcement
///   fallback while keeping real-time NIP-98 freshness with the client and gate.
///
/// If a transient read fails (for example during a non-atomic overwrite), the
/// last parsed mode is returned. Callers should still replace the file
/// atomically (write a sibling and rename).
#[cfg(debug_assertions)]
#[derive(Debug)]
pub struct FileClock {
    path: std::path::PathBuf,
    last: std::sync::Mutex<FileClockMode>,
}

#[cfg(debug_assertions)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileClockMode {
    Fixed { now: u64, mono: u64 },
    RealWall { mono_offset: u64 },
}

#[cfg(debug_assertions)]
impl FileClock {
    /// Opens and validates the clock file at `path`.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if the file cannot be read or its contents do not
    /// parse in one of the three supported forms.
    pub fn open(path: impl Into<std::path::PathBuf>) -> std::io::Result<Self> {
        let path = path.into();
        let text = std::fs::read_to_string(&path)?;
        let mode = parse_clock_file(&text).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("invalid test clock file contents in {}", path.display()),
            )
        })?;
        Ok(Self {
            path,
            last: std::sync::Mutex::new(mode),
        })
    }

    fn current_mode(&self) -> FileClockMode {
        if let Ok(text) = std::fs::read_to_string(&self.path) {
            if let Some(mode) = parse_clock_file(&text) {
                let mut guard = self
                    .last
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *guard = mode;
                return mode;
            }
        }
        *self
            .last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(debug_assertions)]
fn parse_clock_file(text: &str) -> Option<FileClockMode> {
    let mut parts = text.split_whitespace();
    let first = parts.next()?;
    if first == "real" {
        let offset: u64 = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        return Some(FileClockMode::RealWall {
            mono_offset: offset,
        });
    }
    let now: u64 = first.parse().ok()?;
    let mono = match parts.next() {
        Some(second) => {
            if parts.next().is_some() {
                return None;
            }
            second.parse().ok()?
        }
        None => now,
    };
    Some(FileClockMode::Fixed { now, mono })
}

#[cfg(debug_assertions)]
impl Clock for FileClock {
    fn now(&self) -> UnixTime {
        match self.current_mode() {
            FileClockMode::Fixed { now, .. } => UnixTime::from_secs(now),
            FileClockMode::RealWall { .. } => SystemClock.now(),
        }
    }

    fn monotonic(&self) -> Duration {
        match self.current_mode() {
            FileClockMode::Fixed { mono, .. } => Duration::from_secs(mono),
            FileClockMode::RealWall { mono_offset } => {
                SystemClock.monotonic() + Duration::from_secs(mono_offset)
            }
        }
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::{Clock, FileClock, SystemClock};

    #[test]
    fn file_clock_reads_single_dual_and_real_modes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("clock");
        std::fs::write(&path, "1700000000\n").expect("write");
        let clock = FileClock::open(&path).expect("open");
        assert_eq!(clock.now().as_secs(), 1_700_000_000);
        assert_eq!(clock.monotonic().as_secs(), 1_700_000_000);

        std::fs::write(&path, "1700000000 1700000315\n").expect("write");
        assert_eq!(clock.now().as_secs(), 1_700_000_000);
        assert_eq!(clock.monotonic().as_secs(), 1_700_000_315);

        std::fs::write(&path, "real 315\n").expect("write");
        let real_now = SystemClock.now().as_secs();
        assert!(clock.now().as_secs().abs_diff(real_now) <= 2);
        assert!(clock.monotonic().as_secs() >= 315);

        // Transient empty file keeps the previous valid reading.
        std::fs::write(&path, "").expect("write");
        assert!(clock.monotonic().as_secs() >= 315);
    }

    #[test]
    fn file_clock_refuses_invalid_initial_contents() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("clock");
        std::fs::write(&path, "not-a-timestamp\n").expect("write");
        assert!(FileClock::open(&path).is_err());
    }
}
