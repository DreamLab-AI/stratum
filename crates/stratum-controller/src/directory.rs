//! The member directory the gate long-polls on `gate.sock` (E2.14), the
//! write pause a backup installs (E2.22, E2.23) and the low-space flag
//! (E2.20).
//!
//! Each controller start draws a random 16-byte epoch. The revision starts
//! at 1 and is held in memory only; it counts every change the gate must
//! see: a member entering or leaving `provisioned` or `active`, a pause or
//! resume, a low-space change and any applied configuration (the limits
//! may have changed). A revision is always bumped after the change it
//! announces has been committed, and an answer reads the revision before
//! it reads the members, so a gate that holds revision `r` holds at least
//! the membership committed before `r` was announced.
//!
//! The gate reports, on every request, its boot identifier, whether it is
//! drained (writes paused and no write permit held) and whether it is
//! tainted. A backup waits on those reports.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::watch;

/// Seconds every directory answer renews the gate's lease for.
pub const DIRECTORY_LEASE_SECS: u64 = 300;

/// Longest long poll a gate may ask for, in seconds.
pub const MAX_DIRECTORY_WAIT_SECS: u64 = 30;

/// How long a backup waits for the paused gate to report itself drained.
pub const DRAIN_TIMEOUT: Duration = Duration::from_secs(90);

/// Whether the pod volume has enough free space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Space {
    /// At or above `limits.min_pod_free_bytes`, or the check is off.
    Enough,
    /// Below `limits.min_pod_free_bytes`.
    Low,
}

/// What one directory request reports, before it is numbered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReportedState {
    /// The gate's boot identifier.
    pub(crate) gate: String,
    /// The revision applied in this epoch, if the gate named this epoch.
    pub(crate) applied: Option<u64>,
    pub(crate) drained: bool,
    pub(crate) tainted: bool,
}

/// What the gate said on one directory request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GateReport {
    /// Increases with every report received, so a waiter can tell new
    /// reports from old.
    pub(crate) seq: u64,
    /// The gate's boot identifier.
    pub(crate) gate: String,
    /// The revision the gate has applied in this controller's epoch;
    /// `None` when it named another epoch or none.
    pub(crate) applied: Option<u64>,
    pub(crate) drained: bool,
    pub(crate) tainted: bool,
}

/// The parts of the directory that change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DirectoryState {
    pub(crate) rev: u64,
    pub(crate) paused: bool,
    pub(crate) low_space: bool,
}

impl DirectoryState {
    /// The `pod_writes` value: a pause wins over low space.
    pub(crate) fn pod_writes(self) -> &'static str {
        if self.paused {
            "paused"
        } else if self.low_space {
            "low_space"
        } else {
            "open"
        }
    }
}

/// Why a backup's wait for the gate failed (E2.23).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub(crate) enum DrainError {
    /// No report of a drained, untainted gate arrived in time.
    #[error("the gate did not report itself drained in time")]
    NotDrained,
    /// A gate with another boot identifier answered after the pause.
    #[error("the gate's boot identifier changed during the pause")]
    GateChanged,
    /// The paused gate reported itself tainted.
    #[error("the gate reported itself tainted")]
    Tainted,
    /// The gate that drained reported itself no longer drained.
    #[error("the gate stopped reporting itself drained")]
    NoLongerDrained,
    /// The server is shutting down.
    #[error("the server is shutting down")]
    ShuttingDown,
}

/// The directory's in-memory state, shared by the gate handler, the
/// backup, the reconciler and the free-space monitor.
#[derive(Debug)]
pub(crate) struct Directory {
    epoch: String,
    state: Mutex<DirectoryState>,
    changes: watch::Sender<DirectoryState>,
    reports: watch::Sender<Option<GateReport>>,
    report_seq: Mutex<u64>,
}

impl Directory {
    /// A directory with a fresh random epoch at revision 1.
    pub(crate) fn new() -> std::io::Result<Self> {
        let epoch = crate::fsutil::random_hex(16)?;
        let initial = DirectoryState {
            rev: 1,
            paused: false,
            low_space: false,
        };
        Ok(Self {
            epoch,
            state: Mutex::new(initial),
            changes: watch::Sender::new(initial),
            reports: watch::Sender::new(None),
            report_seq: Mutex::new(0),
        })
    }

    /// This start's epoch, 32 lowercase hex characters.
    pub(crate) fn epoch(&self) -> &str {
        &self.epoch
    }

    /// The current state.
    pub(crate) fn state(&self) -> DirectoryState {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update(&self, change: impl FnOnce(&mut DirectoryState) -> bool) -> DirectoryState {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if change(&mut state) {
            state.rev = state.rev.saturating_add(1);
            self.changes.send_replace(*state);
        }
        *state
    }

    /// Announces a committed change the gate must see.
    pub(crate) fn bump(&self) -> u64 {
        self.update(|_| true).rev
    }

    /// Pauses pod writes; returns the revision that carries the pause.
    pub(crate) fn pause(&self) -> u64 {
        self.update(|state| !std::mem::replace(&mut state.paused, true))
            .rev
    }

    /// Resumes pod writes; returns the revision that carries the change.
    pub(crate) fn resume(&self) -> u64 {
        self.update(|state| std::mem::replace(&mut state.paused, false))
            .rev
    }

    /// Records whether the pod volume is low on space.
    pub(crate) fn set_space(&self, space: Space) {
        let low = space == Space::Low;
        self.update(|state| std::mem::replace(&mut state.low_space, low) != low);
    }

    /// A receiver that sees every state change.
    pub(crate) fn subscribe(&self) -> watch::Receiver<DirectoryState> {
        self.changes.subscribe()
    }

    /// Wakes every long poll and drain wait without changing anything, for
    /// shutdown.
    pub(crate) fn wake_all(&self) {
        self.changes.send_modify(|_| {});
        self.reports.send_modify(|_| {});
    }

    /// Records one gate report.
    pub(crate) fn record_report(&self, report: ReportedState) {
        let seq = {
            let mut seq = self
                .report_seq
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *seq = seq.saturating_add(1);
            *seq
        };
        self.reports.send_replace(Some(GateReport {
            seq,
            gate: report.gate,
            applied: report.applied,
            drained: report.drained,
            tainted: report.tainted,
        }));
    }

    /// The last report received, if any.
    pub(crate) fn last_report(&self) -> Option<GateReport> {
        self.reports.borrow().clone()
    }

    /// Checks, after a drain, that the latest report still comes from
    /// `gate`, the gate that drained, applies `paused_rev` or later in this
    /// epoch, and is drained and untainted (E2.23). A backup calls this
    /// once its archive is built and before it publishes it.
    pub(crate) fn still_drained(&self, gate: &str, paused_rev: u64) -> Result<(), DrainError> {
        let Some(latest) = self.last_report() else {
            return Err(DrainError::NoLongerDrained);
        };
        if latest.gate != gate {
            return Err(DrainError::GateChanged);
        }
        if latest.tainted {
            return Err(DrainError::Tainted);
        }
        if !latest.drained || latest.applied.is_none_or(|rev| rev < paused_rev) {
            return Err(DrainError::NoLongerDrained);
        }
        Ok(())
    }

    /// Waits until the paused gate reports itself drained and untainted.
    ///
    /// `paused_rev` is the revision that carries the pause and `before` the
    /// last report received before it. The paused gate is the gate that
    /// reported last before the pause, or, if none had, the first gate to
    /// report having applied `paused_rev`. Only reports that apply
    /// `paused_rev` or later in this epoch count as being about the pause.
    /// The wait fails as soon as a gate with another boot identifier
    /// reports, or the paused gate reports itself tainted, and after
    /// `timeout` otherwise.
    pub(crate) async fn wait_drained(
        &self,
        paused_rev: u64,
        before: Option<GateReport>,
        timeout: Duration,
        mut shutdown: watch::Receiver<bool>,
    ) -> Result<String, DrainError> {
        let mut paused_gate = before.as_ref().map(|report| report.gate.clone());
        let start_seq = before.as_ref().map_or(0, |report| report.seq);
        let mut reports = self.reports.subscribe();
        let deadline = tokio::time::Instant::now() + timeout;
        let mut seen = start_seq;
        loop {
            if *shutdown.borrow() {
                return Err(DrainError::ShuttingDown);
            }
            let latest = reports.borrow_and_update().clone();
            if let Some(report) = latest.filter(|report| report.seq > seen) {
                seen = report.seq;
                match &paused_gate {
                    Some(gate) if *gate != report.gate => return Err(DrainError::GateChanged),
                    Some(_) => {}
                    None => {
                        if report.applied.is_some_and(|rev| rev >= paused_rev) {
                            paused_gate = Some(report.gate.clone());
                        }
                    }
                }
                let about_pause = report.applied.is_some_and(|rev| rev >= paused_rev);
                if paused_gate.as_deref() == Some(report.gate.as_str()) && about_pause {
                    if report.tainted {
                        return Err(DrainError::Tainted);
                    }
                    if report.drained {
                        return Ok(report.gate);
                    }
                }
            }
            tokio::select! {
                changed = reports.changed() => {
                    if changed.is_err() {
                        return Err(DrainError::ShuttingDown);
                    }
                }
                () = tokio::time::sleep_until(deadline) => return Err(DrainError::NotDrained),
                _ = shutdown.changed() => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Directory, DrainError, ReportedState};

    /// A drained, untainted report from `gate` having applied `applied`.
    fn report(gate: &str, applied: Option<u64>) -> ReportedState {
        ReportedState {
            gate: gate.to_owned(),
            applied,
            drained: true,
            tainted: false,
        }
    }

    /// K01: after the drain, the latest report must still come from the
    /// gate that drained, about the pause or later, drained and untainted.
    #[test]
    fn still_drained_checks_the_latest_report() {
        let directory = Directory::new().expect("directory");
        let (a, b) = ("a".repeat(32), "b".repeat(32));
        assert_eq!(
            directory.still_drained(&a, 5),
            Err(DrainError::NoLongerDrained),
            "no report at all"
        );
        let cases = [
            (report(&a, Some(5)), Ok(())),
            (report(&a, Some(6)), Ok(())),
            (
                ReportedState {
                    drained: false,
                    tainted: true,
                    ..report(&b, None)
                },
                Err(DrainError::GateChanged),
            ),
            (report(&b, Some(5)), Err(DrainError::GateChanged)),
            (
                ReportedState {
                    tainted: true,
                    ..report(&a, Some(5))
                },
                Err(DrainError::Tainted),
            ),
            (
                ReportedState {
                    drained: false,
                    ..report(&a, Some(5))
                },
                Err(DrainError::NoLongerDrained),
            ),
            (report(&a, None), Err(DrainError::NoLongerDrained)),
            (report(&a, Some(4)), Err(DrainError::NoLongerDrained)),
        ];
        for (latest, want) in cases {
            directory.record_report(latest.clone());
            assert_eq!(directory.still_drained(&a, 5), want, "{latest:?}");
        }
    }

    #[test]
    fn revision_counts_changes_and_pause_wins_over_low_space() {
        let directory = Directory::new().expect("directory");
        assert_eq!(directory.epoch().len(), 32, "16 bytes of hex");
        assert_eq!(directory.state().rev, 1, "starts at 1");
        assert_eq!(directory.state().pod_writes(), "open", "open");
        directory.set_space(super::Space::Low);
        assert_eq!(directory.state().rev, 2, "low space is a change");
        directory.set_space(super::Space::Low);
        assert_eq!(directory.state().rev, 2, "setting the same value is not");
        assert_eq!(directory.state().pod_writes(), "low_space", "low space");
        assert_eq!(directory.pause(), 3, "pause is a change");
        assert_eq!(directory.state().pod_writes(), "paused", "pause wins");
        assert_eq!(directory.bump(), 4, "membership change");
        let other = Directory::new().expect("directory");
        assert_ne!(other.epoch(), directory.epoch(), "fresh epoch per start");
    }
}
