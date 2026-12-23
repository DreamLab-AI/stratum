//! `stratumd purge --member <did>` (E3a.18): the offline, explicit and
//! resumable deletion of a removed or cancelled member's pod data.
//!
//! Purge runs with the controller, the gate and the pod server stopped.
//! It holds the state directory's exclusive lock for its whole run, the
//! lock `serve` and `restore` also take, so none of them can start
//! meanwhile. In order:
//!
//! 1. [`PurgeRun::begin`] takes the lock, opens the store and asks it to
//!    begin the purge: the key must be `removed` or `cancelled`, its
//!    `purge_not_before` must have passed, and the clock must not be
//!    earlier than the last audit entry. The store appends `purge.begun`,
//!    or, if an earlier purge of this generation began and did not finish,
//!    resumes it and appends nothing.
//! 2. The caller prints [`PurgeRun::basis`]: the archive reference, the
//!    administrator's waiver, or that the membership was cancelled.
//! 3. [`PurgeRun::finish`] deletes the key's pod data
//!    ([`crate::poddata`]) relative to one opened `pods/` descriptor, never
//!    following a symbolic link and never crossing a mount point, syncs
//!    `pods/`, and appends `purge.done`. The pod server's owner record,
//!    `.server/pod-owners/<pk>/`, goes last, before the sync. Where the
//!    kernel reports no mount IDs, or an entry with a pod data name has
//!    another type, it refuses with nothing deleted. If anything that names
//!    the member is there after the sync, which takes a pod server that is
//!    still running, it fails, naming it, and does not append `purge.done`.
//!
//! A run killed between any two steps leaves `purge.begun` without
//! `purge.done`; the next run resumes and finishes. Purge deletes the live
//! copy only: backups and administrator archives keep what they hold.

use std::fmt;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use stratum_node_core::{DidNostr, UnixTime};
use stratum_store::{Actor, PurgeBasis, PurgeStart, PurgeTicket, Store};

use crate::boot::DATABASE_FILE_NAME;
use crate::poddata::{self, DeleteError, DeleteStage};
use crate::statelock::{StateLock, StateLockError};

/// A point in [`PurgeRun::finish`] at which a test can stop the purge, as a
/// crash would.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PurgeStage {
    /// `purge.begun` is recorded; nothing is deleted.
    Begun,
    /// `pods/` is open and the member's entries listed; nothing is
    /// deleted. A test may swap an entry for a link here.
    Listed,
    /// One top-level entry, named here relative to `pods/`, is deleted.
    Removed(String),
    /// Every entry and the owner record are deleted; `pods/` is not synced.
    Emptied,
    /// `pods/` is synced and nothing of the member's is left; `purge.done`
    /// is not recorded.
    Synced,
}

/// Why `stratumd purge` stopped. Nothing after the failing step happened.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PurgeError {
    /// Another `stratumd serve`, `restore` or `purge` holds the state
    /// directory's lock, or it could not be taken.
    #[error("state directory is locked")]
    StateLocked(#[source] StateLockError),
    /// The state directory holds no store.
    #[error("the state directory holds no store")]
    NoStore,
    /// The store could not be opened.
    #[error("store could not be opened")]
    Store(#[source] stratum_store::OpenError),
    /// The store refused to begin or finish the purge: the member's state,
    /// the grace, or a clock behind the audit log.
    #[error(transparent)]
    Refused(stratum_store::PurgeError),
    /// An entry is a mount point; nothing below it was touched.
    #[error("{0} is a mount point; purge does not cross mounts")]
    MountPoint(String),
    /// The kernel gives no mount ID for this entry (`.` for `pods/`
    /// itself), so a mount point there cannot be ruled out; purge refuses
    /// and nothing below it was touched. Purge needs `statx` with
    /// `STATX_MNT_ID`: Linux 5.8 or later, not refused by a seccomp
    /// profile.
    #[error(
        "the kernel gives no mount ID for {0}, so purge cannot rule out a mount point there and refuses; \
         purge needs statx with STATX_MNT_ID (Linux 5.8 or later, not refused by a seccomp profile)"
    )]
    MountUnknown(String),
    /// An entry has a pod data name but another type (a `<pk>` that is not
    /// a directory, a `<pk>.<suffix>` that is not a regular file); nothing
    /// was deleted. The message names it.
    #[error("{0}")]
    NotPodData(String),
    /// An entry changed while it was being deleted.
    #[error("{0} changed while it was being deleted; run purge again")]
    Changed(String),
    /// These entries, relative to the pod data root, name the member and
    /// were there after the deletion. `purge.done` was not recorded.
    #[error(
        "{} {} written for the member while purge ran: {}; stop the pod server, then run purge again",
        .0.len(),
        if .0.len() == 1 { "entry was" } else { "entries were" },
        .0.join(", ")
    )]
    Remains(Vec<String>),
    /// A filesystem call failed.
    #[error("pod data could not be deleted")]
    Io(#[source] std::io::Error),
    /// A test stopped the purge at this stage.
    #[error("stopped at {0:?}")]
    Stopped(PurgeStage),
}

/// What a purge rests on, as printed before anything is deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PurgeRestsOn(PurgeBasis);

impl PurgeRestsOn {
    /// The store's basis.
    pub fn basis(&self) -> PurgeBasis {
        self.0
    }
}

impl fmt::Display for PurgeRestsOn {
    /// `archive <reference>`, `archive waived by <did>`, or `cancelled while
    /// reserved; no archive applies`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            PurgeBasis::Archive(reference) => write!(f, "archive {reference}"),
            PurgeBasis::Waived { by } => write!(f, "archive waived by {by}"),
            PurgeBasis::Cancelled => f.write_str("cancelled while reserved; no archive applies"),
            _ => f.write_str("unrecognised basis"),
        }
    }
}

/// What a finished purge did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PurgeReport {
    /// The member whose pod data was deleted.
    pub did: DidNostr,
    /// The generation purged.
    pub generation: u64,
    /// The top-level entries this run deleted, relative to `pods/`; empty
    /// when an earlier, interrupted run had already deleted everything.
    pub deleted: Vec<String>,
    /// The pod server's owner record this run deleted, relative to the pod
    /// data root; `None` when there was none.
    pub owner_record: Option<String>,
}

/// A purge that has begun: the lock is held and `purge.begun` recorded.
#[derive(Debug)]
pub struct PurgeRun {
    _lock: StateLock,
    store: Store,
    ticket: PurgeTicket,
    resumed: bool,
    pod_data_dir: PathBuf,
}

impl PurgeRun {
    /// Takes the state directory's lock, opens the store and begins (or
    /// resumes) the purge of `member` at `now`, with the operator as actor.
    ///
    /// # Errors
    ///
    /// [`PurgeError::StateLocked`] while `serve`, `restore` or another
    /// `purge` runs; [`PurgeError::NoStore`] and [`PurgeError::Store`]; and
    /// [`PurgeError::Refused`] for a member that is not `removed` or
    /// `cancelled`, before its `purge_not_before`, or when `now` is earlier
    /// than the last audit entry. Nothing is recorded or deleted.
    pub fn begin(
        state_dir: &Path,
        pod_data_dir: &Path,
        member: &DidNostr,
        now: UnixTime,
    ) -> Result<Self, PurgeError> {
        let lock = StateLock::acquire(state_dir).map_err(PurgeError::StateLocked)?;
        let db = state_dir.join(DATABASE_FILE_NAME);
        if !db.is_file() {
            return Err(PurgeError::NoStore);
        }
        let mut store = Store::open(&db).map_err(PurgeError::Store)?;
        let start = store
            .begin_purge(*member, now, Actor::Operator)
            .map_err(PurgeError::Refused)?;
        Ok(Self {
            _lock: lock,
            store,
            ticket: start.ticket(),
            resumed: matches!(start, PurgeStart::Resumed(_)),
            pod_data_dir: pod_data_dir.to_path_buf(),
        })
    }

    /// What the purge rests on: print it before calling
    /// [`finish`](Self::finish).
    pub fn basis(&self) -> PurgeRestsOn {
        PurgeRestsOn(self.ticket.basis())
    }

    /// The generation being purged.
    pub fn generation(&self) -> u64 {
        self.ticket.generation()
    }

    /// Whether this run resumes an earlier purge that began and did not
    /// finish.
    pub fn is_resumed(&self) -> bool {
        self.resumed
    }

    /// Deletes the member's pod data, syncs `pods/` and records
    /// `purge.done` at `now`.
    ///
    /// # Errors
    ///
    /// [`PurgeError::MountPoint`], [`PurgeError::MountUnknown`],
    /// [`PurgeError::NotPodData`], [`PurgeError::Changed`],
    /// [`PurgeError::Remains`] and [`PurgeError::Io`] from the deletion, and [`PurgeError::Refused`] if
    /// the store will not record `purge.done`. `purge.begun` stays without
    /// `purge.done`; run purge again.
    pub fn finish(self, now: UnixTime) -> Result<PurgeReport, PurgeError> {
        self.finish_with(now, &mut |_| ControlFlow::Continue(()))
    }

    /// As [`finish`](Self::finish), calling `hook` at each [`PurgeStage`];
    /// `ControlFlow::Break` stops the purge there with
    /// [`PurgeError::Stopped`], as a crash at that point would. For the
    /// kill-point and link-swap tests.
    ///
    /// # Errors
    ///
    /// As for [`finish`](Self::finish), and [`PurgeError::Stopped`].
    pub fn finish_with(
        mut self,
        now: UnixTime,
        hook: &mut dyn FnMut(&PurgeStage) -> ControlFlow<()>,
    ) -> Result<PurgeReport, PurgeError> {
        let did = self.ticket.did();
        let mut stop_at = |stage: PurgeStage| match hook(&stage) {
            ControlFlow::Continue(()) => Ok(()),
            ControlFlow::Break(()) => Err(PurgeError::Stopped(stage)),
        };
        stop_at(PurgeStage::Begun)?;
        let mut on_delete = |stage: &DeleteStage| hook(&PurgeStage::from(stage));
        let deleted =
            poddata::delete(&self.pod_data_dir, &did, &mut on_delete).map_err(|err| match err {
                DeleteError::MountPoint(name) => PurgeError::MountPoint(name),
                DeleteError::MountUnknown(name) => PurgeError::MountUnknown(name),
                DeleteError::NotPodData(reason) => PurgeError::NotPodData(reason),
                DeleteError::Changed(name) => PurgeError::Changed(name),
                DeleteError::Remains(names) => PurgeError::Remains(names),
                DeleteError::Stopped(stage) => PurgeError::Stopped(PurgeStage::from(&stage)),
                DeleteError::Io(err) => PurgeError::Io(err),
            })?;
        let mut stop_at = |stage: PurgeStage| match hook(&stage) {
            ControlFlow::Continue(()) => Ok(()),
            ControlFlow::Break(()) => Err(PurgeError::Stopped(stage)),
        };
        stop_at(PurgeStage::Synced)?;
        self.store
            .finish_purge(did, self.ticket.generation(), now, Actor::Operator)
            .map_err(PurgeError::Refused)?;
        Ok(PurgeReport {
            did,
            generation: self.ticket.generation(),
            deleted: deleted
                .entries
                .iter()
                .map(|name| name.to_string_lossy().into_owned())
                .collect(),
            owner_record: deleted.owner_record,
        })
    }
}

impl From<&DeleteStage> for PurgeStage {
    fn from(stage: &DeleteStage) -> Self {
        match stage {
            DeleteStage::Listed => Self::Listed,
            DeleteStage::Removed(name) => Self::Removed(name.to_string_lossy().into_owned()),
            DeleteStage::Emptied => Self::Emptied,
        }
    }
}
