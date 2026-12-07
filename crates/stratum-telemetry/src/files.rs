//! The files the daemon keeps in the telemetry directory, which workspaces
//! see read-only at `/run/telemetry`.
//!
//! - `<name>.json`: the host's latest probe frame. Its modification time is
//!   when the frame was taken, so a viewer can tell an old frame from a live one.
//! - `<name>.history.jsonl`: the host's recorded 150 s slots, one JSON row per line.
//!
//! Every write goes to a dot-named temporary beside the target and is renamed
//! over it, so a reader never sees half a file and the daemon never opens a
//! target file itself: an open of a target is always a viewer (see `demand`).

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::time::SystemTime;

use anyhow::{Context, Result};
use serde_json::Value;

use crate::wire;

/// Bytes read at most from a history file, from its end.
const READ_CAP: u64 = 4 * 1024 * 1024;

/// Recorded slots keyed by slot start, so merging is idempotent.
pub(crate) type Rows = BTreeMap<i64, Value>;

/// Write `bytes` to `dir/name` atomically, world-readable, with the given
/// modification time (now when `None`).
pub(crate) fn write_atomic(
    dir: &Path,
    name: &str,
    bytes: &[u8],
    mtime: Option<SystemTime>,
) -> Result<()> {
    let tmp = dir.join(format!(".{name}.tmp.{}", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o644)
        .open(&tmp)
        .with_context(|| format!("create {}", tmp.display()))?;
    file.write_all(bytes)?;
    file.set_permissions(fs::Permissions::from_mode(0o644))?;
    if let Some(mtime) = mtime {
        file.set_modified(mtime)?;
    }
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, dir.join(name)).with_context(|| format!("rename into {}", dir.display()))
}

/// Read recorded slots from a JSON-lines file. A missing file is empty; lines
/// that are not valid rows (a cut-off last line, a newer version) are skipped.
pub(crate) fn read_rows(path: &Path) -> Rows {
    let mut rows = Rows::new();
    let Ok(mut file) = fs::File::open(path) else {
        return rows;
    };
    let len = file.metadata().map_or(0, |m| m.len());
    let mut text = String::new();
    if len > READ_CAP {
        use std::io::Seek;
        if file.seek(std::io::SeekFrom::Start(len - READ_CAP)).is_err() {
            return rows;
        }
    }
    let mut bytes = Vec::new();
    if file.take(READ_CAP).read_to_end(&mut bytes).is_err() {
        return rows;
    }
    text.push_str(&String::from_utf8_lossy(&bytes));
    for line in text.lines() {
        if let Ok(row) = serde_json::from_str::<Value>(line) {
            if let (true, Some(t)) = (wire::valid_row(&row), wire::row_time(&row)) {
                rows.insert(t, row);
            }
        }
    }
    rows
}

/// Merge `incoming` into `rows`; returns whether anything was added or changed.
pub(crate) fn merge(rows: &mut Rows, incoming: impl IntoIterator<Item = Value>) -> bool {
    let mut changed = false;
    for row in incoming {
        let Some(t) = wire::row_time(&row).filter(|_| wire::valid_row(&row)) else {
            continue;
        };
        if rows.get(&t) != Some(&row) {
            rows.insert(t, row);
            changed = true;
        }
    }
    changed
}

/// Write the slots that opened at or after `keep_from` as `dir/name`.
pub(crate) fn write_rows(dir: &Path, name: &str, rows: &Rows, keep_from: i64) -> Result<()> {
    let mut text = String::new();
    for row in rows.range(keep_from..).map(|(_, row)| row) {
        text.push_str(&row.to_string());
        text.push('\n');
    }
    write_atomic(dir, name, text.as_bytes(), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn writes_are_atomic_world_readable_and_keep_the_given_time() {
        let dir = tempfile::tempdir().unwrap();
        let then = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_795_000_000);
        write_atomic(dir.path(), "peer-a.json", b"{}\n", Some(then)).unwrap();
        let meta = fs::metadata(dir.path().join("peer-a.json")).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o644);
        assert_eq!(meta.modified().unwrap(), then);
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(names, ["peer-a.json"], "no temporary left behind");
    }

    #[test]
    fn rows_merge_by_slot_and_old_ones_are_dropped_on_write() {
        let dir = tempfile::tempdir().unwrap();
        let row = |t: i64, w: f64| json!({"v": 1, "t": t, "secs": 150, "power_w": w});
        let mut rows = Rows::new();
        assert!(merge(
            &mut rows,
            [row(300, 1.0), row(150, 2.0), json!({"t": 1})]
        ));
        assert!(
            !merge(&mut rows, [row(300, 1.0)]),
            "the same row twice changes nothing"
        );
        assert!(
            merge(&mut rows, [row(300, 9.0)]),
            "a corrected slot replaces the old one"
        );
        write_rows(dir.path(), "peer-a.history.jsonl", &rows, 300).unwrap();
        let path = dir.path().join("peer-a.history.jsonl");
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{\"v\":1,\"t\":45")
            .unwrap();
        let back = read_rows(&path);
        assert_eq!(
            back.keys().copied().collect::<Vec<_>>(),
            [300],
            "older slot dropped, cut line skipped"
        );
        assert_eq!(back[&300]["power_w"], 9.0);
        assert!(read_rows(&dir.path().join("absent")).is_empty());
    }
}
