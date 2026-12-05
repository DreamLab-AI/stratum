//! The marker beside each slot, and the report file of a one-off
//! container.
//!
//! A marker, `<workspace root>/markers/<slot>`, records who a slot belongs
//! to. Only the runner writes it, and it is never mounted into a job. The
//! runner refuses every act on a slot whose marker disagrees with the
//! request, so a restored store cannot hand one member's data to another.
//!
//! ```json
//! {"version":1,"node":"did:nostr:<64 hex>","slot":"slot0","owner":"<64 hex>","generation":3,
//!  "total_bytes":1182793728,"usable_bytes":1077936128,"assigned_at":1800000000,"wipe_begun_at":null,
//!  "fsid":"0123456789abcdef"}
//! ```
//!
//! `owner` and `generation` are both `null` only in a wipe-only marker,
//! written when a wipe starts on a slot without a readable marker of this
//! node; `wipe_begun_at` is then set. `fsid` is absent where the platform
//! gives no filesystem identity.
//!
//! [`MarkerDir`] holds a descriptor of `markers/` and one of
//! `markers/reports/`; every file is opened relative to one of them with
//! `O_NOFOLLOW`, never by an absolute path.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};

use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use stratum_node_core::DidNostr;
use stratum_work_wire::runner::{is_slot_name, SlotMarker};

use super::RecordedFilesystem;
use crate::wipe::{Report, ReportError, REPORT_MAX_BYTES};

/// The marker format's version.
pub const MARKER_VERSION: u32 = 1;

/// The most bytes of a marker file the runner reads.
pub const MARKER_MAX_BYTES: u64 = 4096;

/// The name of the markers directory in the workspace root.
pub const MARKERS_DIR: &str = "markers";

/// The name of the reports directory in the markers directory.
pub const REPORTS_DIR: &str = "reports";

/// The prefix of a marker's temporary file.
const TEMP_PREFIX: &str = ".tmp-";

/// The suffix of a report file.
const REPORT_SUFFIX: &str = ".json";

/// The owner as 64 hex digits, or `null`.
mod hex_owner {
    use serde::{Deserialize, Deserializer, Serializer};
    use stratum_node_core::DidNostr;

    #[expect(
        clippy::ref_option,
        reason = "serde's `with` passes a reference to the field's own type"
    )]
    pub(super) fn serialize<S: Serializer>(
        owner: &Option<DidNostr>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match owner {
            Some(owner) => serializer.serialize_some(&owner.to_hex()),
            None => serializer.serialize_none(),
        }
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<DidNostr>, D::Error> {
        let text: Option<String> = Option::deserialize(deserializer)?;
        text.map(|hex| DidNostr::from_hex(&hex).map_err(|_| serde::de::Error::custom("owner")))
            .transpose()
    }
}

/// A slot's marker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Marker {
    /// The format's version, [`MARKER_VERSION`].
    pub version: u32,
    /// The node whose runner wrote the marker.
    pub node: DidNostr,
    /// The slot; it must equal the file's name.
    pub slot: String,
    /// The owner, or `None` in a wipe-only marker.
    #[serde(with = "hex_owner")]
    pub owner: Option<DidNostr>,
    /// The owner's generation, or `None` in a wipe-only marker.
    pub generation: Option<u64>,
    /// The filesystem's size when the slot was reserved.
    pub total_bytes: u64,
    /// The bytes available to the job user when the slot was reserved,
    /// measured empty.
    pub usable_bytes: u64,
    /// When the marker was first written, Unix seconds.
    pub assigned_at: u64,
    /// When a wipe of the slot began, Unix seconds; `None` if none has.
    pub wipe_begun_at: Option<u64>,
    /// The filesystem's identity when the slot was reserved, when the
    /// platform gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fsid: Option<String>,
}

impl Marker {
    /// The owner and generation the marker names; `None` for a wipe-only
    /// marker.
    pub fn identity(&self) -> Option<SlotMarker> {
        match (self.owner, self.generation) {
            (Some(owner), Some(generation)) => Some(SlotMarker { owner, generation }),
            _ => None,
        }
    }

    /// The filesystem the marker recorded, for comparison at each use.
    /// `None` for a wipe-only marker, which records no reservation.
    pub fn recorded(&self) -> Option<RecordedFilesystem> {
        self.identity().map(|_| RecordedFilesystem {
            total_bytes: self.total_bytes,
            fsid: self.fsid.clone(),
        })
    }

    /// Whether the marker holds together: the version, the slot's name,
    /// an owner exactly when there is a generation, and a wipe begun in
    /// every marker that names nobody.
    fn is_coherent(&self, slot: &str) -> bool {
        self.version == MARKER_VERSION
            && self.slot == slot
            && self.owner.is_some() == self.generation.is_some()
            && (self.owner.is_some() || self.wipe_begun_at.is_some())
    }
}

/// What reading a slot's marker found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MarkerRead {
    /// There is no marker.
    Absent,
    /// A marker written by this node's runner.
    Present(Marker),
    /// Something is at the marker's name that cannot be read as a marker:
    /// not a regular file, too long, malformed or incoherent.
    Unreadable,
    /// A well-formed marker written by another node's runner.
    OtherNode,
}

impl MarkerRead {
    /// The marker, when one of this node was read.
    pub fn marker(&self) -> Option<&Marker> {
        match self {
            Self::Present(marker) => Some(marker),
            _ => None,
        }
    }

    /// The owner and generation named, if any.
    pub fn identity(&self) -> Option<SlotMarker> {
        self.marker().and_then(Marker::identity)
    }
}

/// A step of a marker write, announced to the write's observer before the
/// step is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum WriteStage {
    /// The temporary file exists and is empty.
    Created,
    /// Half of the marker's bytes are in the temporary file.
    HalfWritten,
    /// The temporary file is complete and synchronised; the rename is next.
    Synced,
    /// The rename is done; synchronising the directory is next.
    Renamed,
}

/// Why a report file gave no report.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ReportReadError {
    /// The file could not be opened or read, or is not a regular file.
    #[error("the report file could not be read")]
    Io(#[source] io::Error),
    /// The content is not a report.
    #[error("the report file holds no report")]
    Invalid(#[source] ReportError),
}

/// The markers directory and its reports directory, by descriptor.
#[derive(Debug)]
pub struct MarkerDir {
    markers: OwnedFd,
    reports: OwnedFd,
}

fn invalid_name() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "not a slot name")
}

fn open_dir(parent: impl AsFd, name: &str) -> io::Result<OwnedFd> {
    Ok(rustix::fs::openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?)
}

/// Removes `name` from `dir`; a name already gone is success.
fn unlink_quiet(dir: impl AsFd, name: &str) -> io::Result<()> {
    match rustix::fs::unlinkat(dir, name, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(err) => Err(err.into()),
    }
}

/// The names in `dir` for which `stale` is true.
fn names_where(dir: &OwnedFd, stale: impl Fn(&str) -> bool) -> io::Result<Vec<String>> {
    let mut found = Vec::new();
    for entry in Dir::read_from(dir)? {
        let entry = entry?;
        if let Ok(name) = entry.file_name().to_str() {
            if stale(name) {
                found.push(name.to_owned());
            }
        }
    }
    Ok(found)
}

impl MarkerDir {
    /// Opens `markers/` in the workspace root, makes `markers/reports/`
    /// (mode 0700) if it is missing, and opens it. Neither is followed if
    /// it is a symbolic link.
    ///
    /// # Errors
    ///
    /// The failing call's error: `markers/` is missing or is not a
    /// directory, or `reports/` cannot be made or opened.
    pub fn open(workspace_root: impl AsFd) -> io::Result<Self> {
        let markers = open_dir(workspace_root, MARKERS_DIR)?;
        match rustix::fs::mkdirat(&markers, REPORTS_DIR, Mode::from_raw_mode(0o700)) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(err) => return Err(err.into()),
        }
        let reports = open_dir(&markers, REPORTS_DIR)?;
        Ok(Self { markers, reports })
    }

    /// Removes what a stopped runner left behind: marker temporaries
    /// (`markers/.tmp-*`) and report files (`markers/reports/*.json`).
    /// Markers themselves are never touched.
    ///
    /// # Errors
    ///
    /// A listing or removal error.
    pub fn clear_scratch(&self) -> io::Result<()> {
        for name in names_where(&self.markers, |name| name.starts_with(TEMP_PREFIX))? {
            unlink_quiet(&self.markers, &name)?;
        }
        for name in names_where(&self.reports, |name| name.ends_with(REPORT_SUFFIX))? {
            unlink_quiet(&self.reports, &name)?;
        }
        Ok(())
    }

    /// Reads the marker of `slot` as the runner of `node`.
    ///
    /// The file is opened without following a link and must be a regular
    /// file of at most [`MARKER_MAX_BYTES`]. Anything else at the name,
    /// and any content that is not a coherent marker of this slot, is
    /// [`MarkerRead::Unreadable`]: never "no marker", so a damaged marker
    /// cannot make a slot look free.
    pub fn read(&self, slot: &str, node: &DidNostr) -> MarkerRead {
        if !is_slot_name(slot) {
            return MarkerRead::Unreadable;
        }
        let opened = rustix::fs::openat(
            &self.markers,
            slot,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        );
        let fd = match opened {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return MarkerRead::Absent,
            Err(_) => return MarkerRead::Unreadable,
        };
        let Ok(stat) = rustix::fs::fstat(&fd) else {
            return MarkerRead::Unreadable;
        };
        let regular = FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile;
        let size = u64::try_from(stat.st_size).unwrap_or(u64::MAX);
        if !regular || size > MARKER_MAX_BYTES {
            return MarkerRead::Unreadable;
        }
        let mut bytes = Vec::new();
        let read = File::from(fd)
            .take(MARKER_MAX_BYTES + 1)
            .read_to_end(&mut bytes);
        if read.is_err() || u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MARKER_MAX_BYTES {
            return MarkerRead::Unreadable;
        }
        let Ok(marker) = serde_json::from_slice::<Marker>(&bytes) else {
            return MarkerRead::Unreadable;
        };
        if !marker.is_coherent(slot) {
            return MarkerRead::Unreadable;
        }
        if marker.node != *node {
            return MarkerRead::OtherNode;
        }
        MarkerRead::Present(marker)
    }

    /// Writes `marker` as the marker of its slot, replacing any other.
    ///
    /// The bytes go to a new temporary file (`create_new`, mode 0600),
    /// which is synchronised and renamed onto the marker; then the
    /// directory is synchronised. A crash at any point leaves the old
    /// marker or the new one, never part of either.
    ///
    /// # Errors
    ///
    /// The failing call's error. The temporary file is removed; the old
    /// marker, if any, is still in place unless the rename had happened.
    pub fn write(&self, marker: &Marker) -> io::Result<()> {
        self.write_observed(marker, &mut |_| Ok(()))
    }

    /// [`MarkerDir::write`], announcing each [`WriteStage`] to `observer`
    /// before it is taken. An observer's error stops the write exactly
    /// there, with nothing tidied, as a crash would.
    ///
    /// # Errors
    ///
    /// The observer's error, or the failing call's.
    pub fn write_observed(
        &self,
        marker: &Marker,
        observer: &mut dyn FnMut(WriteStage) -> io::Result<()>,
    ) -> io::Result<()> {
        if !is_slot_name(&marker.slot) {
            return Err(invalid_name());
        }
        let bytes = serde_json::to_vec(marker)?;
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MARKER_MAX_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the marker is too long",
            ));
        }
        let mut random = [0_u8; 8];
        getrandom::fill(&mut random)
            .map_err(|_| io::Error::other("the random source is unavailable"))?;
        let temp = format!("{TEMP_PREFIX}{}-{}", marker.slot, hex::encode(random));
        let fd = rustix::fs::openat(
            &self.markers,
            temp.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )?;
        let mut file = File::from(fd);
        observer(WriteStage::Created)?;
        let (first, second) = bytes.split_at(bytes.len() / 2);
        let written = (|| {
            file.write_all(first)?;
            observer(WriteStage::HalfWritten).map_err(Stop::Observer)?;
            file.write_all(second)?;
            file.sync_all()?;
            drop(file);
            observer(WriteStage::Synced).map_err(Stop::Observer)?;
            rustix::fs::renameat(
                &self.markers,
                temp.as_str(),
                &self.markers,
                marker.slot.as_str(),
            )
            .map_err(io::Error::from)?;
            Ok::<(), Stop>(())
        })();
        match written {
            Ok(()) => {}
            Err(Stop::Observer(err)) => return Err(err),
            Err(Stop::Call(err)) => {
                // The rename did not happen: the temporary file is all
                // there is to tidy. A failure to remove it is repaired at
                // the next start.
                let _ = unlink_quiet(&self.markers, &temp);
                return Err(err);
            }
        }
        observer(WriteStage::Renamed)?;
        rustix::fs::fsync(&self.markers)?;
        Ok(())
    }

    /// Deletes the marker of `slot` and synchronises the directory. A
    /// marker already gone is success.
    ///
    /// # Errors
    ///
    /// The failing call's error.
    pub fn delete(&self, slot: &str) -> io::Result<()> {
        if !is_slot_name(slot) {
            return Err(invalid_name());
        }
        unlink_quiet(&self.markers, slot)?;
        rustix::fs::fsync(&self.markers)?;
        Ok(())
    }

    fn report_name(slot: &str) -> io::Result<String> {
        if is_slot_name(slot) {
            Ok(format!("{slot}{REPORT_SUFFIX}"))
        } else {
            Err(invalid_name())
        }
    }

    /// Makes a fresh, empty report file for `slot`: any earlier one is
    /// unlinked, the new one is made with `create_new` and its mode set to
    /// 0666, because the container writes it as the job user, which is
    /// "other" to the runner. It sits in a 0700 directory only the runner
    /// can reach.
    ///
    /// # Errors
    ///
    /// The failing call's error.
    pub fn prepare_report(&self, slot: &str) -> io::Result<()> {
        let name = Self::report_name(slot)?;
        unlink_quiet(&self.reports, &name)?;
        let fd = rustix::fs::openat(
            &self.reports,
            name.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )?;
        rustix::fs::fchmod(&fd, Mode::from_raw_mode(0o666))?;
        Ok(())
    }

    /// Reads the report a container left for `slot`, at most
    /// [`REPORT_MAX_BYTES`] of it without following a link, and removes
    /// the file whatever it held.
    ///
    /// # Errors
    ///
    /// [`ReportReadError`] when the file is missing, is not a regular
    /// file, or holds no valid report. No error quotes the content.
    pub fn take_report(&self, slot: &str) -> Result<Report, ReportReadError> {
        let name = Self::report_name(slot).map_err(ReportReadError::Io)?;
        let read = self.read_report(&name);
        // Whatever was read, the file is spent. A failure to remove it is
        // repaired by the next `prepare_report`.
        let _ = unlink_quiet(&self.reports, &name);
        Report::parse(&read?).map_err(ReportReadError::Invalid)
    }

    fn read_report(&self, name: &str) -> Result<Vec<u8>, ReportReadError> {
        let fd = rustix::fs::openat(
            &self.reports,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|err| ReportReadError::Io(err.into()))?;
        let stat = rustix::fs::fstat(&fd).map_err(|err| ReportReadError::Io(err.into()))?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(ReportReadError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                "the report is not a regular file",
            )));
        }
        // One byte past the limit, so a longer file is seen as too long
        // and never read whole.
        let limit = u64::try_from(REPORT_MAX_BYTES)
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        let mut bytes = Vec::new();
        File::from(fd)
            .take(limit)
            .read_to_end(&mut bytes)
            .map_err(ReportReadError::Io)?;
        Ok(bytes)
    }
}

/// Why a marker write stopped before the rename was done.
enum Stop {
    /// The observer said so: nothing is tidied.
    Observer(io::Error),
    /// A call failed: the temporary file is removed.
    Call(io::Error),
}

impl From<io::Error> for Stop {
    fn from(err: io::Error) -> Self {
        Self::Call(err)
    }
}
