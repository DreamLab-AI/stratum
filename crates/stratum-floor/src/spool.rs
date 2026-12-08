//! The spool: the member's own directory of floor records.
//!
//! Each record is three facts, each a file:
//!
//! - `<stem>.json`, the record, written once and never changed;
//! - `<stem>.stored`, empty, made when the memory store has confirmed it;
//! - `<stem>.read`, empty, made when the member has been shown it.
//!
//! A change of state only ever creates a file, so two hooks that finish at
//! once never read, change and write back the same one. A record's files
//! are removed when both marks exist, and at no other time.
//!
//! The directory is mode 0700 and every file 0600. A record is written to a
//! temporary name, synced and renamed, so a reader sees a whole record or
//! none.

use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{bail, Context, Result};

use crate::record::Record;

/// The most bytes read from one spool file. A record holds at most
/// [`crate::record::WORDS_MAX_BYTES`] of words, which JSON escaping can
/// multiply by six; a file over this was not written by the recorder.
const RECORD_FILE_MAX_BYTES: u64 = 4 * 1024 * 1024;

/// The log's size at which it is set aside as `recorder.log.1` and begun
/// again, so a fault repeated on every turn cannot fill the directory.
const LOG_MAX_BYTES: u64 = 256 * 1024;

/// How old a leftover temporary file must be before [`Spool::tidy`] takes
/// it for abandoned: far longer than any write takes.
const STALE_TEMP_AGE: Duration = Duration::from_secs(3600);

/// The file whose modification time is when the store last failed to
/// answer. Its name is not a record's, so nothing lists it as one.
const UNREACHABLE_NAME: &str = "store-unreachable";

const LOG_NAME: &str = "recorder.log";
const TEMP_PREFIX: &str = ".tmp-";

/// The two marks a record can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mark {
    /// The memory store confirmed the record.
    Stored,
    /// The member was shown the record.
    Read,
}

impl Mark {
    const fn extension(self) -> &'static str {
        match self {
            Self::Stored => "stored",
            Self::Read => "read",
        }
    }
}

/// One record file found in the spool.
#[derive(Debug)]
pub(crate) struct Entry {
    /// The file stem the record and its marks share.
    pub(crate) stem: String,
    /// The record file's path.
    pub(crate) path: PathBuf,
    /// The record, or why the file could not be read as one.
    pub(crate) record: Result<Record, String>,
    /// Whether the memory store has confirmed it.
    pub(crate) stored: bool,
    /// Whether the member has been shown it.
    pub(crate) read: bool,
}

/// The spool directory.
#[derive(Debug)]
pub(crate) struct Spool {
    dir: PathBuf,
}

impl Spool {
    /// Opens the spool at `dir`, creating it (mode 0700) if absent and
    /// tightening a looser mode.
    ///
    /// # Errors
    ///
    /// When the directory cannot be created or its mode cannot be set.
    pub(crate) fn open(dir: &Path) -> Result<Self> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .with_context(|| format!("create {}", dir.display()))?;
        let mode = fs::metadata(dir)
            .with_context(|| format!("examine {}", dir.display()))?
            .permissions()
            .mode();
        if mode & 0o777 != 0o700 {
            fs::set_permissions(dir, Permissions::from_mode(0o700))
                .with_context(|| format!("make {} private", dir.display()))?;
        }
        Ok(Self {
            dir: dir.to_owned(),
        })
    }

    /// Opens the spool only if its directory already exists, so that a hook
    /// with nothing to record creates nothing.
    ///
    /// # Errors
    ///
    /// As [`Spool::open`].
    pub(crate) fn existing(dir: &Path) -> Result<Option<Self>> {
        if dir.is_dir() {
            Self::open(dir).map(Some)
        } else {
            Ok(None)
        }
    }

    /// The directory.
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    fn record_path(&self, stem: &str) -> PathBuf {
        self.dir.join(format!("{stem}.json"))
    }

    fn mark_path(&self, stem: &str, mark: Mark) -> PathBuf {
        self.dir.join(format!("{stem}.{}", mark.extension()))
    }

    /// Keeps `record`: written, synced and renamed into place before this
    /// returns. A record already in the spool under the same key is left as
    /// it is and becomes unread again, since the same words were said again.
    ///
    /// # Errors
    ///
    /// When the file cannot be written or synced; nothing is left behind.
    pub(crate) fn keep(&self, record: &Record) -> Result<()> {
        let stem = record.stem();
        let path = self.record_path(&stem);
        if path.exists() {
            match fs::remove_file(self.mark_path(&stem, Mark::Read)) {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                    return Err(err).context("clear the read mark of a repeated record");
                }
                _ => return Ok(()),
            }
        }
        let mut body = serde_json::to_vec_pretty(record).context("encode the record")?;
        body.push(b'\n');
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let temp = self
            .dir
            .join(format!("{TEMP_PREFIX}{}-{nanos}", std::process::id()));
        let written = write_new(&temp, &body).and_then(|()| {
            fs::rename(&temp, &path).with_context(|| format!("rename to {}", path.display()))
        });
        if written.is_err() {
            // Best effort: the error being returned is the one that matters.
            let _ = fs::remove_file(&temp);
        }
        written?;
        self.sync_dir()
    }

    /// Sets `mark` on the record `stem`, then removes the record's files if
    /// it now carries both marks.
    ///
    /// # Errors
    ///
    /// When the mark cannot be created or the directory cannot be synced.
    pub(crate) fn mark(&self, stem: &str, mark: Mark) -> Result<()> {
        let path = self.mark_path(stem, mark);
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .with_context(|| format!("create {}", path.display()))?;
        self.sync_dir()?;
        if self.mark_path(stem, Mark::Stored).exists() && self.mark_path(stem, Mark::Read).exists()
        {
            self.remove(stem)?;
        }
        Ok(())
    }

    /// Removes a record's files, the record first: a crash part-way leaves
    /// marks without a record, which [`Spool::tidy`] clears, and never a
    /// record that has lost a mark it had.
    fn remove(&self, stem: &str) -> Result<()> {
        for path in [
            self.record_path(stem),
            self.mark_path(stem, Mark::Stored),
            self.mark_path(stem, Mark::Read),
        ] {
            match fs::remove_file(&path) {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                    return Err(err).with_context(|| format!("remove {}", path.display()));
                }
                _ => {}
            }
        }
        self.sync_dir()
    }

    /// Every record file in the spool, oldest first; a file that cannot be
    /// read as a record is included with the reason and sorts first.
    ///
    /// # Errors
    ///
    /// When the directory cannot be listed.
    pub(crate) fn entries(&self) -> Result<Vec<Entry>> {
        let mut entries = Vec::new();
        for dirent in self.list()? {
            let Some(stem) = dirent.strip_suffix(".json") else {
                continue;
            };
            if !is_stem(stem) {
                continue;
            }
            let path = self.record_path(stem);
            entries.push(Entry {
                stem: stem.to_owned(),
                record: read_record(&path),
                stored: self.mark_path(stem, Mark::Stored).exists(),
                read: self.mark_path(stem, Mark::Read).exists(),
                path,
            });
        }
        entries.sort_by(|a, b| {
            let when = |e: &Entry| e.record.as_ref().map_or("", |r| r.when.as_str()).to_owned();
            (when(a), &a.stem).cmp(&(when(b), &b.stem))
        });
        Ok(entries)
    }

    /// Clears what an interrupted run can leave: marks whose record is gone
    /// and temporary files older than [`STALE_TEMP_AGE`]. Records are never
    /// touched.
    ///
    /// # Errors
    ///
    /// When the directory cannot be listed.
    pub(crate) fn tidy(&self) -> Result<()> {
        for name in self.list()? {
            let path = self.dir.join(&name);
            let orphan_mark = [Mark::Stored, Mark::Read].into_iter().any(|mark| {
                name.strip_suffix(mark.extension())
                    .and_then(|rest| rest.strip_suffix('.'))
                    .is_some_and(|stem| is_stem(stem) && !self.record_path(stem).exists())
            });
            let stale_temp = name.starts_with(TEMP_PREFIX)
                && fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|at| at.elapsed().ok())
                    .is_some_and(|age| age > STALE_TEMP_AGE);
            if orphan_mark || stale_temp {
                // Best effort: a file that stays is tried again next time.
                let _ = fs::remove_file(&path);
            }
        }
        Ok(())
    }

    /// Notes that the store did not answer just now. Best effort.
    pub(crate) fn note_unreachable(&self) {
        let opened = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(self.dir.join(UNREACHABLE_NAME));
        if let Ok(file) = opened {
            let _ = file.set_modified(SystemTime::now());
        }
    }

    /// Forgets that the store did not answer: it has answered since.
    pub(crate) fn clear_unreachable(&self) {
        let _ = fs::remove_file(self.dir.join(UNREACHABLE_NAME));
    }

    /// Did the store fail to answer within the last `window`?
    pub(crate) fn unreachable_within(&self, window: Duration) -> bool {
        fs::metadata(self.dir.join(UNREACHABLE_NAME))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age < window)
    }

    /// Appends one line to the recorder's log. Best effort: a log that
    /// cannot be written must not stop a record from being kept.
    pub(crate) fn log(&self, when: &str, message: &str) {
        let path = self.dir.join(LOG_NAME);
        if fs::metadata(&path).is_ok_and(|m| m.len() > LOG_MAX_BYTES) {
            let _ = fs::rename(&path, self.dir.join(format!("{LOG_NAME}.1")));
        }
        let opened = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(&path);
        if let Ok(mut file) = opened {
            let _ = writeln!(file, "{when} {}", message.replace('\n', " "));
        }
    }

    fn list(&self) -> Result<Vec<String>> {
        let mut names = Vec::new();
        let dir =
            fs::read_dir(&self.dir).with_context(|| format!("list {}", self.dir.display()))?;
        for dirent in dir {
            let dirent = dirent.with_context(|| format!("list {}", self.dir.display()))?;
            if let Ok(name) = dirent.file_name().into_string() {
                names.push(name);
            }
        }
        Ok(names)
    }

    fn sync_dir(&self) -> Result<()> {
        File::open(&self.dir)
            .and_then(|dir| dir.sync_all())
            .with_context(|| format!("sync {}", self.dir.display()))
    }
}

/// Is `stem` a name the recorder gives a record (`[a-z0-9-]`, not empty)?
fn is_stem(stem: &str) -> bool {
    !stem.is_empty()
        && stem
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Creates `path` (mode 0600, never over an existing file), writes `body`
/// and syncs it.
fn write_new(path: &Path, body: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("create {}", path.display()))?;
    file.write_all(body)
        .and_then(|()| file.sync_all())
        .with_context(|| format!("write {}", path.display()))
}

/// Reads one record file, or says why it is not one.
fn read_record(path: &Path) -> Result<Record, String> {
    let read = || -> Result<Record> {
        let file = File::open(path)?;
        let mut text = String::new();
        file.take(RECORD_FILE_MAX_BYTES + 1)
            .read_to_string(&mut text)?;
        if u64::try_from(text.len()).unwrap_or(u64::MAX) > RECORD_FILE_MAX_BYTES {
            bail!("over {RECORD_FILE_MAX_BYTES} bytes");
        }
        Ok(serde_json::from_str(&text)?)
    };
    read().map_err(|err| format!("{err:#}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use time::OffsetDateTime;

    use super::*;
    use crate::detect::{Event, Marker};

    fn record(text: &str, at: i64) -> Record {
        let now = OffsetDateTime::from_unix_timestamp(1_800_000_000 + at).expect("a valid time");
        Record::build(
            &json!({"session_id": "s"}),
            Event::Stop,
            text,
            Marker::Declined,
            now,
        )
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).expect("metadata").permissions().mode() & 0o777
    }

    #[test]
    fn d4_a_record_is_private_and_whole() {
        let root = tempfile::tempdir().expect("temp dir");
        let dir = root.path().join("auth/floor");
        let spool = Spool::open(&dir).expect("open");
        assert_eq!(mode(&dir), 0o700, "directory mode");
        let rec = record("DECLINED: one\n", 0);
        spool.keep(&rec).expect("keep");
        let entries = spool.entries().expect("entries");
        assert_eq!(entries.len(), 1, "one record");
        assert_eq!(mode(&entries[0].path), 0o600, "file mode");
        assert_eq!(entries[0].record.as_ref().expect("readable"), &rec);
        assert!(!entries[0].stored && !entries[0].read, "no marks yet");
        let names = spool.list().expect("list");
        assert!(
            names.iter().all(|n| !n.starts_with(TEMP_PREFIX)),
            "no temporary file left: {names:?}"
        );
    }

    #[test]
    fn a_loose_directory_is_tightened() {
        let root = tempfile::tempdir().expect("temp dir");
        let dir = root.path().join("floor");
        fs::create_dir(&dir).expect("create");
        fs::set_permissions(&dir, Permissions::from_mode(0o755)).expect("chmod");
        Spool::open(&dir).expect("open");
        assert_eq!(mode(&dir), 0o700, "tightened");
    }

    #[test]
    fn existing_creates_nothing() {
        let root = tempfile::tempdir().expect("temp dir");
        let dir = root.path().join("floor");
        assert!(Spool::existing(&dir).expect("ok").is_none());
        assert!(!dir.exists(), "not created");
    }

    #[test]
    fn d9_a_record_leaves_only_when_read_and_stored() {
        for order in [[Mark::Read, Mark::Stored], [Mark::Stored, Mark::Read]] {
            let root = tempfile::tempdir().expect("temp dir");
            let spool = Spool::open(root.path()).expect("open");
            let rec = record("DECLINED: one", 0);
            spool.keep(&rec).expect("keep");
            spool.mark(&rec.stem(), order[0]).expect("first mark");
            let entries = spool.entries().expect("entries");
            assert_eq!(entries.len(), 1, "still kept after {:?}", order[0]);
            assert_eq!(entries[0].read, order[0] == Mark::Read);
            assert_eq!(entries[0].stored, order[0] == Mark::Stored);
            spool.mark(&rec.stem(), order[1]).expect("second mark");
            assert_eq!(spool.list().expect("list"), Vec::<String>::new(), "gone");
        }
    }

    #[test]
    fn the_same_words_again_become_unread_again() {
        let root = tempfile::tempdir().expect("temp dir");
        let spool = Spool::open(root.path()).expect("open");
        let rec = record("DECLINED: one", 0);
        spool.keep(&rec).expect("keep");
        spool.mark(&rec.stem(), Mark::Read).expect("read");
        spool.keep(&record("DECLINED: one", 5)).expect("keep again");
        let entries = spool.entries().expect("entries");
        assert_eq!(entries.len(), 1, "one file for one key");
        assert!(!entries[0].read, "unread again");
        assert_eq!(
            entries[0].record.as_ref().expect("readable").when,
            rec.when,
            "the first record is the one kept"
        );
    }

    #[test]
    fn d12_a_file_that_is_not_a_record_is_reported_and_left() {
        let root = tempfile::tempdir().expect("temp dir");
        let spool = Spool::open(root.path()).expect("open");
        let torn = root.path().join("declined-2026-12-08-aaaaaaaaaaaa.json");
        fs::write(&torn, "{\"schema\": \"stratum-floor-rec").expect("write");
        spool.keep(&record("DECLINED: fine", 0)).expect("keep");
        let entries = spool.entries().expect("entries");
        assert_eq!(entries.len(), 2, "both listed");
        assert!(entries[0].record.is_err(), "the torn file sorts first");
        spool.tidy().expect("tidy");
        assert!(torn.exists(), "never deleted");
    }

    #[test]
    fn entries_are_oldest_first_and_other_files_are_ignored() {
        let root = tempfile::tempdir().expect("temp dir");
        let spool = Spool::open(root.path()).expect("open");
        spool.keep(&record("DECLINED: later", 60)).expect("keep");
        spool.keep(&record("DECLINED: sooner", 0)).expect("keep");
        fs::write(root.path().join("Notes.json"), "{}").expect("write");
        spool.log("t", "a line");
        let words: Vec<String> = spool
            .entries()
            .expect("entries")
            .into_iter()
            .map(|e| e.record.expect("readable").words)
            .collect();
        assert_eq!(words, ["DECLINED: sooner", "DECLINED: later"]);
    }

    #[test]
    fn tidy_clears_marks_without_a_record_and_keeps_fresh_temporaries() {
        let root = tempfile::tempdir().expect("temp dir");
        let spool = Spool::open(root.path()).expect("open");
        let orphan = root.path().join("floor-2026-12-08-bbbbbbbbbbbb.stored");
        let fresh = root.path().join(".tmp-1-2");
        fs::write(&orphan, "").expect("write");
        fs::write(&fresh, "").expect("write");
        let rec = record("DECLINED: kept", 0);
        spool.keep(&rec).expect("keep");
        spool.mark(&rec.stem(), Mark::Stored).expect("mark");
        spool.tidy().expect("tidy");
        assert!(!orphan.exists(), "the orphan mark goes");
        assert!(fresh.exists(), "a fresh temporary may be another run's");
        assert!(
            spool.entries().expect("entries")[0].stored,
            "a record's own mark stays"
        );
    }

    #[test]
    fn d7_an_unanswered_store_is_remembered_until_it_answers() {
        let root = tempfile::tempdir().expect("temp dir");
        let spool = Spool::open(root.path()).expect("open");
        let minute = Duration::from_secs(60);
        assert!(!spool.unreachable_within(minute), "nothing noted yet");
        spool.note_unreachable();
        assert!(spool.unreachable_within(minute), "noted");
        assert!(
            !spool.unreachable_within(Duration::ZERO),
            "outside the window"
        );
        assert_eq!(mode(&root.path().join(UNREACHABLE_NAME)), 0o600, "private");
        assert_eq!(spool.entries().expect("entries").len(), 0, "not a record");
        spool.clear_unreachable();
        assert!(!spool.unreachable_within(minute), "forgotten");
    }

    #[test]
    fn the_log_is_private_and_starts_again_when_large() {
        let root = tempfile::tempdir().expect("temp dir");
        let spool = Spool::open(root.path()).expect("open");
        let path = root.path().join(LOG_NAME);
        spool.log("2026-12-08T00:00:00Z", "first\nline");
        assert_eq!(mode(&path), 0o600, "log mode");
        assert_eq!(
            fs::read_to_string(&path).expect("read"),
            "2026-12-08T00:00:00Z first line\n"
        );
        let big = usize::try_from(LOG_MAX_BYTES).expect("fits") + 1;
        fs::write(&path, vec![b'x'; big]).expect("grow");
        spool.log("t", "after");
        assert_eq!(fs::read_to_string(&path).expect("read"), "t after\n");
        assert!(root.path().join("recorder.log.1").exists(), "set aside");
    }
}
