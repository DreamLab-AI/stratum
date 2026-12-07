//! The local `systemscape --probe` child: one JSON frame per line, and with
//! `--record` the host's 150 s slots appended to its state directory.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Seconds between sensor polls.
const INTERVAL: &str = "5";
/// Seconds between `nvidia-smi` queries.
const GPU_INTERVAL: &str = "15";
const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// The newest frame the probe printed, and when.
pub(crate) type Latest = Option<(Instant, String)>;

/// Whether the probe records this host's slots for catch-up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) enum Recording {
    /// Record all the time; the probe never stops.
    On,
    /// No recording; the probe runs only while frames are needed.
    Off,
}

/// A supervised probe process.
pub(crate) struct Probe {
    bin: PathBuf,
    state_dir: PathBuf,
    recording: Recording,
    child: Option<Child>,
    latest: Arc<Mutex<Latest>>,
    retry_at: Option<Instant>,
    backoff: Duration,
}

impl Probe {
    /// A probe that is not running yet. With `record`, it writes slots under
    /// `state_dir/systemscape/telemetry.jsonl` (owner-only).
    pub(crate) fn new(bin: PathBuf, state_dir: PathBuf, recording: Recording) -> Self {
        Self {
            bin,
            state_dir,
            recording,
            child: None,
            latest: Arc::new(Mutex::new(None)),
            retry_at: None,
            backoff: Duration::from_secs(5),
        }
    }

    /// Where the probe records slots.
    pub(crate) fn record_path(&self) -> Option<PathBuf> {
        (self.recording == Recording::On)
            .then(|| self.state_dir.join("systemscape").join("telemetry.jsonl"))
    }

    /// The newest frame line.
    pub(crate) fn latest(&self) -> Latest {
        self.latest.lock().ok().and_then(|l| l.clone())
    }

    /// Keep the probe running, restarting it with backoff when it exits.
    /// Returns a line to log when something happened.
    pub(crate) fn ensure_running(&mut self, now: Instant) -> Option<String> {
        if let Some(child) = &mut self.child {
            match child.try_wait() {
                Ok(None) => return None,
                Ok(Some(status)) => {
                    self.child = None;
                    self.retry_at = Some(now + self.backoff);
                    self.backoff = (self.backoff * 2).min(MAX_BACKOFF);
                    return Some(format!("probe exited ({status}); retrying"));
                }
                Err(e) => return Some(format!("probe wait: {e}")),
            }
        }
        if self.retry_at.is_some_and(|at| now < at) {
            return None;
        }
        let mut command = Command::new(&self.bin);
        command
            .args([
                "--probe",
                "--interval",
                INTERVAL,
                "--gpu-interval",
                GPU_INTERVAL,
            ])
            .env("XDG_STATE_HOME", &self.state_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        if self.recording == Recording::On {
            command.arg("--record");
        }
        match command.spawn() {
            Ok(mut child) => {
                if let Some(stdout) = child.stdout.take() {
                    let latest = Arc::clone(&self.latest);
                    std::thread::spawn(move || {
                        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                            if crate::wire::valid_frame(&line) {
                                if let Ok(mut held) = latest.lock() {
                                    *held = Some((Instant::now(), line));
                                }
                            }
                        }
                    });
                }
                self.child = Some(child);
                self.retry_at = None;
                Some(format!("probe started (recording {:?})", self.recording))
            }
            Err(e) => {
                self.retry_at = Some(now + self.backoff);
                self.backoff = (self.backoff * 2).min(MAX_BACKOFF);
                Some(format!("cannot start {}: {e}", self.bin.display()))
            }
        }
    }

    /// Stop the probe if it runs. Returns a line to log when it did.
    pub(crate) fn stop(&mut self) -> Option<String> {
        let mut child = self.child.take()?;
        let _ = child.kill();
        let _ = child.wait();
        self.backoff = Duration::from_secs(5);
        Some("probe stopped: nobody is watching and recording is off".into())
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
