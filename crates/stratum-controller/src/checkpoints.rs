//! The daily signed checkpoint of the audit log's end.
//!
//! A hash chain shows that no record inside it changed. It cannot show that
//! its last records were cut off, or that the whole log was written again,
//! to someone who has only the log. So once a day (UTC) the node signs the
//! log's latest position and writes it to a directory the operator chooses,
//! which is of use when that directory is on another machine.
//! `stratumd audit verify --checkpoint-file` holds a log to such a file.
//!
//! A file is written once and never replaced. A day the node did not run,
//! or could not reach the directory or the signer, has no file. Each is
//! numbered and names the one written before it, so a file that is taken
//! away leaves a link to nothing. The number and the link say the order they
//! were written in; the day is only what the clock said, and a clock can be
//! set back. The node keeps its own copy of the last one it wrote, in the
//! state directory, to link the next to.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use stratum_node_core::{DidNostr, EventId, SignedEvent, UnixTime};
use stratum_signer::wire;
use stratum_signer::{verify_audit_checkpoint, VerifyEventError};
use stratum_store::{Checkpoint, Store};
use time::Date;
use tokio::sync::watch;

use crate::fsutil::{create_exclusive, read_regular, write_atomic, Created};
use crate::fsutil::{ReadFileError, ReadRules};
use crate::server::App;

/// How often the worker looks whether today's checkpoint is written: a
/// failure is tried again after this long.
pub(crate) const CHECKPOINT_POLL: Duration = Duration::from_secs(600);
/// How long shutdown waits for a write that has begun. The directory may be
/// a mount that hangs.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(5);
/// The node's own copy of the last checkpoint it wrote, in its state
/// directory. It is not part of a backup.
const LAST_FILE: &str = "audit-checkpoint-last.json";
const FILE_PREFIX: &str = "audit-checkpoint-";
const FORMAT_NAME: &str = "stratum-audit-checkpoint";
const FORMAT_VERSION: u32 = 1;
const READ_RULES: ReadRules = ReadRules {
    owner_only: false,
    max_len: 16 * 1024,
};

/// Why today's checkpoint was not written.
#[derive(Debug, thiserror::Error)]
enum WriteError {
    #[error("the audit log could not be read")]
    Store(#[source] stratum_store::AuditError),
    #[error("the signer did not sign the checkpoint")]
    Sign(#[source] stratum_signer::client::ClientError),
    #[error("the checkpoint file could not be written")]
    Io(#[source] std::io::Error),
    #[error("the clock is outside the calendar")]
    Clock,
    #[error("another file has the name of today's checkpoint: {0}")]
    Occupied(#[source] CheckpointFileError),
}

/// Why a checkpoint file is not one of this node's.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CheckpointFileError {
    /// It could not be read.
    #[error("it could not be read")]
    Read(#[source] ReadFileError),
    /// It is not one signed event, or its signature is wrong.
    #[error("it is not a signed event")]
    Signature,
    /// Another key signed it, or it is a statement of another kind.
    #[error("it is not an audit checkpoint signed by this node")]
    Purpose(#[source] VerifyEventError),
    /// The signed content is not a checkpoint this build reads.
    #[error("its content is not a checkpoint of a known format")]
    Format,
    /// It was signed for another day than its name says.
    #[error("it was signed for {signed} and its name is not that day's")]
    Date {
        /// The day in the signed content.
        signed: Date,
    },
}

/// What a checkpoint file says, once its signature and its name hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SignedCheckpoint {
    /// The id of the signed event, which the next checkpoint names.
    pub id: EventId,
    /// Its place in the order the node wrote them in, from 1.
    pub number: u64,
    /// The UTC day it was signed for, by the node's clock.
    pub date: Date,
    /// The position the audit log had reached.
    pub position: Checkpoint,
    /// The checkpoint the node wrote before this one.
    pub previous: Option<EventId>,
}

/// Runs until shutdown. Returns at once when no directory is configured.
pub(crate) async fn run(app: App) {
    if app.checkpoint_dir.is_none() {
        return;
    }
    let shutdown = app.shutdown.subscribe();
    let poll = app.checkpoint_poll;
    repeat(
        shutdown,
        poll,
        SHUTDOWN_WAIT,
        Arc::new(move || write_logged(&app)),
    )
    .await;
}

/// Runs `work` now and every `poll` until shutdown, then waits at most
/// `patience` for a run in progress.
///
/// Each run has a thread of its own, not one of the runtime's: a runtime
/// waits without limit for its blocking threads when it ends, so one stuck
/// on a mount would hold the process. This one is left behind and ends with
/// the process.
async fn repeat(
    mut shutdown: watch::Receiver<bool>,
    poll: Duration,
    patience: Duration,
    work: Arc<dyn Fn() + Send + Sync>,
) {
    while !*shutdown.borrow() {
        let (done, mut finished) = tokio::sync::oneshot::channel::<()>();
        let run = Arc::clone(&work);
        let started = std::thread::Builder::new()
            .name("audit-checkpoint".to_owned())
            .spawn(move || {
                run();
                drop(done);
            });
        if let Err(error) = started {
            tracing::error!(%error, "no thread to write the audit checkpoint; the node will try again");
        }
        // Either end of the channel closing means the run is over.
        tokio::select! {
            _ = &mut finished => {}
            _ = shutdown.changed() => {
                if tokio::time::timeout(patience, finished).await.is_err() {
                    tracing::error!(
                        "the audit checkpoint directory does not answer; stopping without it"
                    );
                }
                return;
            }
        }
        tokio::select! {
            () = tokio::time::sleep(poll) => {}
            _ = shutdown.changed() => {}
        }
    }
}

fn write_logged(app: &App) {
    let Some(dir) = app.checkpoint_dir.as_deref() else {
        return;
    };
    match write_today(app, dir) {
        Ok(Some(checkpoint)) => {
            tracing::info!(dir = %dir.display(), %checkpoint, "audit checkpoint written");
        }
        Ok(None) => {}
        Err(error) => tracing::error!(
            dir = %dir.display(),
            ?error,
            "today's audit checkpoint is not written: {error}; the node will try again"
        ),
    }
}

/// Writes the checkpoint of the clock's day, unless this node's is there
/// already. Any other file of that name is an error, never a reason to be
/// silent: it would hide a day.
fn write_today(app: &App, dir: &Path) -> Result<Option<Checkpoint>, WriteError> {
    let now = app.clock.now();
    let today = day_of(now).ok_or(WriteError::Clock)?;
    let name = file_name(today);
    if let Some(there) = existing(dir, &name, &app.node_did)? {
        remember_later(app, dir, &name, &there);
        return Ok(None);
    }
    let checkpoint = app
        .core()
        .store
        .audit_checkpoint()
        .map_err(WriteError::Store)?;
    let previous = previous(app, dir);
    let event = app
        .signer
        .sign_audit_checkpoint(wire::AuditCheckpoint {
            format: FORMAT_NAME.to_owned(),
            format_version: FORMAT_VERSION,
            node_did: app.node_did,
            created_at: now,
            checkpoint: checkpoint.to_string(),
            number: previous.map_or(1, |last| last.number.saturating_add(1)),
            previous: previous.map(|last| last.id),
        })
        .map_err(WriteError::Sign)?;
    let bytes = event.to_json();
    match create_exclusive(dir, &name, bytes.as_bytes()).map_err(WriteError::Io)? {
        Created::Written => {
            remember(app, bytes.as_bytes());
            Ok(Some(checkpoint))
        }
        Created::AlreadyExists => existing(dir, &name, &app.node_did).map(|_| None),
    }
}

/// This node's checkpoint in the file `name`, or `None` when there is no
/// such file.
fn existing(
    dir: &Path,
    name: &str,
    node: &DidNostr,
) -> Result<Option<SignedCheckpoint>, WriteError> {
    match read_file(&dir.join(name), node) {
        Ok(there) => Ok(Some(there)),
        Err(CheckpointFileError::Read(ReadFileError::Missing)) => Ok(None),
        Err(error) => Err(WriteError::Occupied(error)),
    }
}

/// The checkpoint the next one follows: of the node's own copy of its last
/// and its files in `dir`, the one written last. The copy may be behind (the
/// node stopped before it was written) or gone (a restored node).
fn previous(app: &App, dir: &Path) -> Option<SignedCheckpoint> {
    let copy = last_written(&app.state_dir, &app.node_did).unwrap_or_else(|error| {
        tracing::error!(
            ?error,
            "the node's copy of its last audit checkpoint is not usable: {error}"
        );
        None
    });
    let names = file_names(dir).unwrap_or_else(|error| {
        tracing::error!(%error, "the audit checkpoint directory could not be listed");
        Vec::new()
    });
    // Of two with one number the copy stands: `max_by_key` takes the last.
    names
        .iter()
        .filter_map(|name| read_file(&dir.join(name), &app.node_did).ok())
        .chain(copy)
        .max_by_key(|signed| signed.number)
}

/// The node's own copy of the last checkpoint it wrote.
fn last_written(
    state_dir: &Path,
    node: &DidNostr,
) -> Result<Option<SignedCheckpoint>, CheckpointFileError> {
    match read_regular(&state_dir.join(LAST_FILE), READ_RULES) {
        Ok(bytes) => parse(&bytes, node).map(Some),
        Err(ReadFileError::Missing) => Ok(None),
        Err(error) => Err(CheckpointFileError::Read(error)),
    }
}

fn remember(app: &App, bytes: &[u8]) {
    if let Err(error) = write_atomic(&app.state_dir, LAST_FILE, bytes) {
        tracing::error!(%error, "the node's copy of its last audit checkpoint was not written");
    }
}

/// Takes up `there`, found under `name`, as the last checkpoint written if
/// it was written after the copy: the node stopped between writing the two.
/// Its number says so, never its day.
fn remember_later(app: &App, dir: &Path, name: &str, there: &SignedCheckpoint) {
    let known = last_written(&app.state_dir, &app.node_did);
    if matches!(&known, Ok(Some(last)) if last.number >= there.number) {
        return;
    }
    if let Ok(bytes) = read_regular(&dir.join(name), READ_RULES) {
        remember(app, &bytes);
    }
}

/// The UTC day of `now`.
fn day_of(now: UnixTime) -> Option<Date> {
    let secs = i64::try_from(now.as_secs()).ok()?;
    Some(time::OffsetDateTime::from_unix_timestamp(secs).ok()?.date())
}

/// `audit-checkpoint-<YYYY-MM-DD>.json`.
fn file_name(day: Date) -> String {
    format!(
        "{FILE_PREFIX}{:04}-{:02}-{:02}.json",
        day.year(),
        u8::from(day.month()),
        day.day()
    )
}

/// The names in `dir` that a checkpoint may have, oldest first.
fn file_names(dir: &Path) -> std::io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        if let Ok(name) = entry?.file_name().into_string() {
            let is_json = Path::new(&name).extension() == Some("json".as_ref());
            if name.starts_with(FILE_PREFIX) && is_json && name != LAST_FILE {
                names.push(name);
            }
        }
    }
    names.sort_unstable();
    Ok(names)
}

/// Reads a checkpoint file, whose signature must be by `node` and whose name
/// must be that of the day it was signed for.
pub(crate) fn read_file(
    path: &Path,
    node: &DidNostr,
) -> Result<SignedCheckpoint, CheckpointFileError> {
    let bytes = read_regular(path, READ_RULES).map_err(CheckpointFileError::Read)?;
    let signed = parse(&bytes, node)?;
    if path.file_name() != Some(file_name(signed.date).as_ref()) {
        return Err(CheckpointFileError::Date {
            signed: signed.date,
        });
    }
    Ok(signed)
}

fn parse(bytes: &[u8], node: &DidNostr) -> Result<SignedCheckpoint, CheckpointFileError> {
    let event = SignedEvent::from_json(bytes).map_err(|_| CheckpointFileError::Signature)?;
    let content = verify_audit_checkpoint(&event, node).map_err(CheckpointFileError::Purpose)?;
    let content: wire::AuditCheckpoint =
        serde_json::from_str(content).map_err(|_| CheckpointFileError::Format)?;
    if content.format != FORMAT_NAME || content.format_version != FORMAT_VERSION
        // Number 1 is the first, and only the first follows none.
        || content.number == 0
        || (content.number == 1) != content.previous.is_none()
    {
        return Err(CheckpointFileError::Format);
    }
    Ok(SignedCheckpoint {
        id: event.id(),
        date: day_of(content.created_at).ok_or(CheckpointFileError::Format)?,
        position: content
            .checkpoint
            .parse()
            .map_err(|_| CheckpointFileError::Format)?,
        previous: content.previous,
        number: content.number,
    })
}

/// What a directory of checkpoints shows of a log and of itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct CheckpointDirReport {
    /// The files this node signed, in the order it wrote them.
    pub checkpoints: Vec<SignedCheckpoint>,
    /// What is wrong: a file that is not this node's checkpoint for its day,
    /// a position the log does not hold, a checkpoint that is missing.
    pub problems: Vec<String>,
    /// Two checkpoints of one number: the node's history was carried on
    /// twice from one point, which one node with one state never does.
    pub forks: Vec<String>,
    /// A checkpoint dated before the one written before it: the node's clock
    /// was set back. The order of writing holds, so nothing is wrong.
    pub clock: Vec<String>,
    /// Days between the first and the last file for which the node wrote
    /// none, one line for each run of them; and where the files begin, when
    /// that is not at the node's first.
    pub gaps: Vec<String>,
}

/// Holds the log in `store`, whose chain must be verified already, and the
/// files in `dir` to each other.
pub(crate) fn check_dir(
    store: &Store,
    state_dir: &Path,
    dir: &Path,
    node: &DidNostr,
) -> std::io::Result<CheckpointDirReport> {
    let mut report = CheckpointDirReport::default();
    for name in file_names(dir)? {
        match read_file(&dir.join(&name), node) {
            Ok(signed) => {
                if let Err(why) = held(store, signed.position) {
                    report.problems.push(format!("{name}: {why}"));
                }
                report.checkpoints.push(signed);
            }
            Err(error) => report.problems.push(format!("{name}: {error}")),
        }
    }
    match last_written(state_dir, node) {
        Ok(Some(last)) if !report.checkpoints.iter().any(|c| c.id == last.id) => {
            report.problems.push(format!(
                "the last checkpoint the node wrote, of {}, is missing",
                last.date
            ));
        }
        Ok(_) => {}
        Err(error) => report
            .problems
            .push(format!("the node's copy of its last checkpoint: {error}")),
    }
    report.check_order();
    Ok(report)
}

/// Whether the log holds `position` unchanged.
fn held(store: &Store, position: Checkpoint) -> Result<(), String> {
    let found = store
        .audit_entries(position.sequence(), 1)
        .map_err(|error| error.to_string())?;
    match found.first() {
        Some(entry) if entry.sequence() == position.sequence() => {
            if entry.hash() == position.tail_hash() {
                Ok(())
            } else {
                Err(format!("the log diverges from the checkpoint {position}"))
            }
        }
        _ => Err(format!("the log ends before checkpoint {position}")),
    }
}

impl CheckpointDirReport {
    /// Holds the checkpoints to each other, in the order of writing.
    fn check_order(&mut self) {
        self.checkpoints
            .sort_by_key(|signed| (signed.number, signed.date));
        self.check_links();
        self.note_clock();
        self.note_missing_days();
    }

    /// Every checkpoint but the first here must follow one that is here, by
    /// its id and with the next number, and no two may have one number.
    fn check_links(&mut self) {
        let numbers: BTreeMap<EventId, u64> = self
            .checkpoints
            .iter()
            .map(|signed| (signed.id, signed.number))
            .collect();
        let first = self.checkpoints.first().map(|signed| signed.number);
        for signed in &self.checkpoints {
            let SignedCheckpoint { number, date, .. } = signed;
            let Some(previous) = signed.previous else {
                continue;
            };
            match numbers.get(&previous) {
                Some(before) if before.checked_add(1) == Some(*number) => {}
                Some(before) => self.problems.push(format!(
                    "number {number}, of {date}, follows number {before}"
                )),
                None if Some(*number) == first => self.gaps.push(format!(
                    "the first file, number {number}, of {date}, follows a checkpoint {previous} \
                     that is not here"
                )),
                None => self.problems.push(format!(
                    "number {number}, of {date}, follows a checkpoint {previous} that is missing"
                )),
            }
        }
        for pair in self.checkpoints.windows(2) {
            if let [one, other] = pair {
                if one.number == other.number {
                    self.forks.push(format!(
                        "the checkpoints of {} and {} are both number {}",
                        one.date, other.date, one.number
                    ));
                }
            }
        }
    }

    fn note_clock(&mut self) {
        for pair in self.checkpoints.windows(2) {
            if let [before, after] = pair {
                if after.number > before.number && after.date < before.date {
                    self.clock.push(format!(
                        "number {}, of {}, was written after number {}, of {}",
                        after.number, after.date, before.number, before.date
                    ));
                }
            }
        }
    }

    fn note_missing_days(&mut self) {
        let days: BTreeSet<Date> = self.checkpoints.iter().map(|signed| signed.date).collect();
        for (before, after) in days.iter().zip(days.iter().skip(1)) {
            let (Some(first), Some(last)) = (before.next_day(), after.previous_day()) else {
                continue;
            };
            if first == last {
                self.gaps.push(format!("no checkpoint for {first}"));
            } else if first < last {
                self.gaps
                    .push(format!("no checkpoint from {first} to {last}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use stratum_node_core::{EventId, NostrSecretKey, UnixTime, UnsignedEvent};
    use stratum_signer::{APP_DATA_KIND, AUDIT_CHECKPOINT_DOMAIN};
    use stratum_store::Checkpoint;

    use super::{
        day_of, file_name, parse, read_file, repeat, CheckpointDirReport, CheckpointFileError,
        SignedCheckpoint,
    };

    #[test]
    fn the_file_is_named_for_the_utc_day() {
        for (at, name) in [
            (0, "audit-checkpoint-1970-01-01.json"),
            (1_796_774_399, "audit-checkpoint-2026-12-08.json"),
            (1_796_774_400, "audit-checkpoint-2026-12-09.json"),
        ] {
            let day = day_of(UnixTime::from_secs(at)).expect("a day");
            assert_eq!(file_name(day), name);
        }
        assert_eq!(day_of(UnixTime::from_secs(u64::MAX)), None);
    }

    /// A run stuck on a mount that hangs holds neither the shutdown nor the
    /// end of the runtime, which the process waits for.
    #[test]
    fn a_hung_directory_does_not_hold_the_process() {
        let started = Instant::now();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        runtime.block_on(async {
            let (stop, stopping) = tokio::sync::watch::channel(false);
            let (entered, mut inside) = tokio::sync::mpsc::unbounded_channel();
            let task = tokio::spawn(repeat(
                stopping,
                Duration::from_secs(600),
                Duration::from_millis(50),
                Arc::new(move || {
                    let _ = entered.send(());
                    std::thread::sleep(Duration::from_secs(40));
                }),
            ));
            inside.recv().await.expect("the work began");
            stop.send_replace(true);
            task.await.expect("the worker returns");
        });
        drop(runtime);
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "held for {:?}",
            started.elapsed()
        );
    }

    fn signed(node: &NostrSecretKey, change: &[(&str, serde_json::Value)]) -> Vec<u8> {
        let mut content = serde_json::json!({
            "format": "stratum-audit-checkpoint",
            "format_version": 1,
            "node_did": node.public().to_string(),
            "created_at": 1_796_774_399,
            "checkpoint": format!("7:{}", "ab".repeat(32)),
            "number": 1,
            "previous": null,
        });
        for (name, value) in change {
            content[*name] = value.clone();
        }
        let event = UnsignedEvent::new(APP_DATA_KIND, UnixTime::from_secs(5))
            .with_tag(["d", AUDIT_CHECKPOINT_DOMAIN])
            .with_content(content.to_string());
        let event = node.sign_event(&event, &[7; 32]).expect("sign");
        event.to_json().into_bytes()
    }

    /// Number 0 is refused on its own account, not for want of a predecessor.
    #[test]
    fn a_checkpoint_has_a_number_from_one() {
        let node = NostrSecretKey::from_hex(&"11".repeat(32)).expect("a key");
        let read = |number: u64| {
            let previous = serde_json::json!("ab".repeat(32));
            let number = serde_json::json!(number);
            parse(
                &signed(&node, &[("number", number), ("previous", previous)]),
                &node.public(),
            )
        };
        assert_eq!(read(2).expect("the second").number, 2);
        assert!(matches!(read(0), Err(CheckpointFileError::Format)));
    }

    #[test]
    fn a_file_is_read_only_in_its_format_and_under_its_own_day() {
        let node = NostrSecretKey::from_hex(&"11".repeat(32)).expect("a key");
        let did = node.public();
        let good = signed(&node, &[]);
        let read = parse(&good, &did).expect("a checkpoint");
        assert_eq!(read.position.sequence(), 7);
        for change in [
            ("format", serde_json::json!("another")),
            ("format_version", serde_json::json!(2)),
            ("checkpoint", serde_json::json!("7")),
            ("more", serde_json::json!(1)),
            ("number", serde_json::json!(0)),
            ("number", serde_json::json!(2)),
            ("previous", serde_json::json!("ab".repeat(32))),
        ] {
            let what = change.0;
            assert!(
                matches!(
                    parse(&signed(&node, &[change]), &did),
                    Err(CheckpointFileError::Format)
                ),
                "{what}"
            );
        }
        let dir = tempfile::tempdir().expect("scratch");
        let right = dir.path().join("audit-checkpoint-2026-12-08.json");
        let wrong = dir.path().join("audit-checkpoint-2026-12-09.json");
        std::fs::write(&right, &good).expect("write");
        std::fs::write(&wrong, &good).expect("write");
        assert_eq!(read_file(&right, &did).expect("its own day"), read);
        assert!(matches!(
            read_file(&wrong, &did),
            Err(CheckpointFileError::Date { signed }) if signed == read.date
        ));
    }

    /// A report of checkpoints `(day of December, number, id, previous)`.
    fn links(of: &[(u64, u64, u8, Option<u8>)]) -> CheckpointDirReport {
        let id = |byte: u8| EventId::from_bytes([byte; 32]);
        let position: Checkpoint = format!("1:{}", "ab".repeat(32))
            .parse()
            .expect("a position");
        let mut report = CheckpointDirReport::default();
        for (day, number, own, previous) in of {
            let noon = 1_796_083_200 + 86_400 * day;
            report.checkpoints.push(SignedCheckpoint {
                id: id(*own),
                number: *number,
                date: day_of(UnixTime::from_secs(noon)).expect("a day"),
                position,
                previous: previous.map(id),
            });
        }
        report.check_order();
        report
    }

    #[test]
    fn a_deleted_checkpoint_and_a_missed_day_are_told_apart() {
        let whole = links(&[(1, 1, 1, None), (2, 2, 2, Some(1)), (3, 3, 3, Some(2))]);
        assert_eq!((whole.problems, whole.gaps), (vec![], vec![]));

        let missed = links(&[(1, 1, 1, None), (3, 2, 3, Some(1)), (7, 3, 7, Some(3))]);
        assert_eq!(missed.problems, Vec::<String>::new());
        assert_eq!(missed.gaps.len(), 2, "{:?}", missed.gaps);
        assert!(missed.gaps[0].starts_with("no checkpoint for 2026-12-0"));
        assert!(missed.gaps[1].starts_with("no checkpoint from 2026-12-0"));

        let deleted = links(&[(1, 1, 1, None), (3, 3, 3, Some(2))]);
        assert_eq!(deleted.problems.len(), 1, "{:?}", deleted.problems);
        assert!(deleted.problems[0].contains("missing"));
        assert_eq!(deleted.gaps.len(), 1, "and the day is named");

        let pruned = links(&[(2, 2, 2, Some(1)), (3, 3, 3, Some(2))]);
        assert_eq!((pruned.problems.len(), pruned.gaps.len()), (0, 1));

        let misnumbered = links(&[(1, 1, 1, None), (2, 3, 2, Some(1))]);
        assert_eq!(misnumbered.problems.len(), 1);
    }

    /// A clock set back is a note; a history carried on twice is a fork; and
    /// neither is taken for the other.
    #[test]
    fn a_fork_and_a_clock_set_back_are_told_apart() {
        let back = links(&[(10, 1, 1, None), (8, 2, 2, Some(1)), (11, 3, 3, Some(2))]);
        assert_eq!((back.problems, back.forks), (vec![], vec![]));
        assert_eq!(back.clock.len(), 1, "{:?}", back.clock);

        let forked = links(&[(1, 1, 1, None), (2, 2, 2, Some(1)), (3, 2, 3, Some(1))]);
        assert_eq!((forked.problems, forked.clock), (vec![], vec![]));
        assert_eq!(forked.forks.len(), 1, "{:?}", forked.forks);

        let begun_again = links(&[(1, 1, 1, None), (2, 1, 2, None)]);
        assert_eq!(begun_again.forks.len(), 1);
    }
}
