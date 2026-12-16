//! "Someone is watching": a read of a frame file in the telemetry directory.
//!
//! `systemscape --federation /run/telemetry` reads `<host>.json` every two
//! seconds while its tmux window is on screen, and not at all otherwise. The
//! directory is bind-mounted into workspaces, and inotify reports opens made
//! through any mount of it, so a watch on the host directory sees every viewer
//! without a writable channel back from the read-only mount.

use std::ffi::OsStr;
use std::path::Path;

use anyhow::{Context, Result};
use inotify::{EventMask, Inotify, WatchMask};

/// An inotify watch for opens in one directory.
pub(crate) struct Demand {
    inotify: Inotify,
    buffer: Vec<u8>,
    pub(crate) activity: bool,
}

impl Demand {
    /// Watch `dir` for file opens.
    pub(crate) fn watch(dir: &Path) -> Result<Self> {
        let inotify = Inotify::init().context("inotify init")?;
        inotify
            .watches()
            .add(dir, WatchMask::OPEN)
            .with_context(|| format!("watch {}", dir.display()))?;
        Ok(Self {
            inotify,
            activity: false,
            buffer: vec![0; 4096],
        })
    }

    /// Drain pending events without blocking; true when any was a viewer
    /// opening a frame file since the last call.
    pub(crate) fn seen(&mut self) -> Result<bool> {
        self.activity = false;
        let mut seen = false;
        loop {
            match self.inotify.read_events(&mut self.buffer) {
                Ok(events) => {
                    let mut any = false;
                    for event in events {
                        any = true;
                        self.activity |= event.name == Some(OsStr::new(".activity"));
                        seen |= !event.mask.contains(EventMask::ISDIR)
                            && event.name.is_some_and(is_frame_file);
                    }
                    if !any {
                        return Ok(seen);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(seen),
                Err(e) => return Err(e).context("read inotify events"),
            }
        }
    }
}

/// `<name>.json`, not a dot-named temporary and not a `.history.jsonl`.
pub(crate) fn is_frame_file(name: &OsStr) -> bool {
    let path = Path::new(name);
    name.to_str().is_some_and(|n| !n.starts_with('.'))
        && path.file_stem().is_some_and(|s| !s.is_empty())
        && path.extension() == Some(OsStr::new("json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_frame_files_count() {
        assert!(is_frame_file(OsStr::new("peer-a.json")));
        for name in [
            ".peer-a.json.tmp.42",
            "peer-a.history.jsonl",
            ".json",
            "notes.txt",
        ] {
            assert!(!is_frame_file(OsStr::new(name)), "{name}");
        }
    }

    #[test]
    fn a_read_is_seen_and_the_daemons_own_writes_are_not() {
        let dir = tempfile::tempdir().unwrap();
        let mut demand = Demand::watch(dir.path()).unwrap();
        assert!(!demand.seen().unwrap());
        // The daemon writes a temporary and renames it: no open of the target.
        crate::files::write_atomic(dir.path(), "peer-a.json", b"{}", None).unwrap();
        crate::files::write_atomic(dir.path(), "peer-a.history.jsonl", b"", None).unwrap();
        assert!(!demand.seen().unwrap(), "own writes are not demand");
        let _ = std::fs::read(dir.path().join("peer-a.history.jsonl")).unwrap();
        assert!(!demand.seen().unwrap(), "history reads are not demand");
        let _ = std::fs::read(dir.path().join("peer-a.json")).unwrap();
        assert!(demand.seen().unwrap(), "a viewer read");
        assert!(!demand.seen().unwrap(), "drained");
        assert!(!demand.activity);
        crate::files::write_atomic(dir.path(), ".activity", b"", None).unwrap();
        let _ = std::fs::read(dir.path().join(".activity")).unwrap();
        assert!(!demand.seen().unwrap());
        assert!(demand.activity);
        assert!(!demand.seen().unwrap());
        assert!(!demand.activity);
    }
}
