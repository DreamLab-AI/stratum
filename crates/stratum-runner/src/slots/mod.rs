//! Workspace slots as the runner sees them (Step 3b-3): the configuration
//! from the `serve` flags, the facts the runner reads about a slot's
//! filesystem, and the probe that reads them.
//!
//! A slot is an ext4 filesystem the host mounted at `<workspace root>/<slot>`,
//! its root owned by the job user with mode 0700. The runner is container
//! UID 0 with every capability dropped, so it can `statx` and `statfs` a
//! slot but cannot read inside it. Before every use of a slot it checks,
//! through a [`SlotProbe`], that the slot is a mount point, is ext4, has
//! the right owner, and is the filesystem its marker recorded
//! ([`SlotFacts::problem`]); otherwise a job could write to the host
//! filesystem beneath an unmounted slot, or to another filesystem mounted
//! in its place.
//!
//! [`FsSlotProbe`] reads the real filesystem. `FakeSlotProbe` (tests and
//! the `fake` feature) reads the facts from a file per slot, so a test can
//! unmount or resize a slot by editing the file.
//!
//! [`SlotStore`] is what a serving runner holds: the configuration, the
//! probe, the markers directory ([`marker`]), the image of one-off
//! containers and the per-slot busy flag. The behaviour behind the two
//! slot routes, `/v1/info`'s slot list and a create's workspace mount is
//! in [`ops`].

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use rustix::fs::{AtFlags, FileType, Mode, OFlags, StatxFlags};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use stratum_node_core::ImageId;
use stratum_work_wire::runner::{is_slot_name, SlotProblem, WIPE_TIMEOUT};

use crate::wipe::{CheckReport, WipeReport};

pub mod marker;
pub mod ops;

use marker::{MarkerDir, MARKERS_DIR};

/// The owner of every slot's root: the job user, tenant-mapped 65532, as
/// the runner's user namespace shows it.
pub const SLOT_OWNER_UID: u32 = 65532;

/// ext4's `f_type`.
pub const EXT4_MAGIC: u64 = 0xEF53;

/// The workspace root as the runner sees it, unless `--workspace-root`
/// says otherwise.
pub const DEFAULT_WORKSPACE_ROOT: &str = "/run/workspaces";

/// The most slots a runner is configured with: the three-digit grammar
/// allows a thousand names.
pub const MAX_SLOTS: usize = 1000;

/// The workspace slots a runner is started with: `--slots`,
/// `--workspace-root`, `--workspace-source` and `--wipe-image`.
///
/// [`SlotsConfig::none`] is a runner without slots, which behaves exactly
/// as before Step 3b-3: `/v1/info` lists no slot and a create that asks
/// for a workspace is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotsConfig {
    slots: Vec<String>,
    workspace_root: PathBuf,
    workspace_source: Option<String>,
    wipe_image: Option<ImageId>,
}

/// Why the slot flags are refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SlotsConfigError {
    /// A name in `--slots` is not `slot` followed by one to three digits.
    #[error("--slots: {0:?} is not a slot name (slot followed by one to three digits)")]
    InvalidName(String),
    /// A name appears twice in `--slots`.
    #[error("--slots: {0} is named twice")]
    Duplicate(String),
    /// `--slots` names more than [`MAX_SLOTS`] slots.
    #[error("--slots names too many slots")]
    TooMany,
    /// `--slots` names a slot and `--workspace-source` is absent.
    #[error("--workspace-source is required when --slots names a slot")]
    SourceMissing,
    /// `--workspace-source` or `--workspace-root` is not an absolute path
    /// without `.`, `..`, empty or repeated components.
    #[error("{0} must be an absolute path without `.` or `..` components")]
    PathNotNormalised(&'static str),
}

/// Returns `true` for an absolute path whose components are all plain
/// names: no `.`, no `..`, no empty component, no trailing slash, and
/// nothing a Docker bind source would read as an option (`:`).
fn is_plain_absolute(path: &str) -> bool {
    path.strip_prefix('/').is_some_and(|rest| {
        !rest.is_empty()
            && rest.split('/').all(|part| {
                !part.is_empty() && part != "." && part != ".." && !part.contains([':', '\0'])
            })
    })
}

impl SlotsConfig {
    /// A runner without slots.
    pub fn none() -> Self {
        Self {
            slots: Vec::new(),
            workspace_root: PathBuf::from(DEFAULT_WORKSPACE_ROOT),
            workspace_source: None,
            wipe_image: None,
        }
    }

    /// Reads the slot flags.
    ///
    /// `slots` is the value of `--slots`: names separated by commas, or
    /// empty for none. `workspace_root` is the workspace root as the
    /// runner sees it; `workspace_source` is the same directory as the
    /// tenant daemon resolves it, which the runner never opens and uses
    /// only to build bind sources; `wipe_image` is the image of wipe and
    /// check containers, or `None` for the runner's own.
    ///
    /// # Errors
    ///
    /// [`SlotsConfigError`] for a malformed or repeated slot name, too
    /// many names, a missing source when a slot is named, or a path that
    /// is not absolute and normalised.
    pub fn from_flags(
        slots: &str,
        workspace_root: &Path,
        workspace_source: Option<&str>,
        wipe_image: Option<ImageId>,
    ) -> Result<Self, SlotsConfigError> {
        let mut names: Vec<String> = Vec::new();
        for name in slots.split(',').filter(|name| !name.is_empty()) {
            if !is_slot_name(name) {
                return Err(SlotsConfigError::InvalidName(name.to_owned()));
            }
            if names.iter().any(|known| known == name) {
                return Err(SlotsConfigError::Duplicate(name.to_owned()));
            }
            if names.len() == MAX_SLOTS {
                return Err(SlotsConfigError::TooMany);
            }
            names.push(name.to_owned());
        }
        names.sort();
        if !workspace_root.to_str().is_some_and(is_plain_absolute) {
            return Err(SlotsConfigError::PathNotNormalised("--workspace-root"));
        }
        if let Some(source) = workspace_source {
            if !is_plain_absolute(source) {
                return Err(SlotsConfigError::PathNotNormalised("--workspace-source"));
            }
        }
        if !names.is_empty() && workspace_source.is_none() {
            return Err(SlotsConfigError::SourceMissing);
        }
        Ok(Self {
            slots: names,
            workspace_root: workspace_root.to_path_buf(),
            workspace_source: workspace_source.map(str::to_owned),
            wipe_image,
        })
    }

    /// Returns the configured slots, sorted by name.
    pub fn slots(&self) -> &[String] {
        &self.slots
    }

    /// Returns `true` when no slot is configured.
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Returns `true` when `slot` is configured.
    pub fn has(&self, slot: &str) -> bool {
        self.slots.iter().any(|known| known == slot)
    }

    /// Returns the workspace root as the runner sees it: every check,
    /// marker and report file is under it.
    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    /// Returns the image of wipe and check containers, when the flags
    /// name one; otherwise the runner uses its own image.
    pub fn wipe_image(&self) -> Option<&ImageId> {
        self.wipe_image.as_ref()
    }

    /// Returns the bind source of a configured slot, as the tenant daemon
    /// resolves it: `<source>/<slot>`. `None` for a slot that is not
    /// configured.
    pub fn slot_source(&self, slot: &str) -> Option<String> {
        let source = self.workspace_source.as_deref()?;
        self.has(slot).then(|| format!("{source}/{slot}"))
    }

    /// Returns the bind source of a configured slot's report file, as the
    /// tenant daemon resolves it: `<source>/markers/reports/<slot>.json`.
    /// `None` for a slot that is not configured.
    pub fn report_source(&self, slot: &str) -> Option<String> {
        let source = self.workspace_source.as_deref()?;
        self.has(slot)
            .then(|| format!("{source}/markers/reports/{slot}.json"))
    }
}

/// What the runner reads about one slot's filesystem, without reading
/// inside it.
///
/// It is also the content of a `FakeSlotProbe` facts file,
/// `<facts dir>/<slot>.json`, for example:
///
/// ```json
/// {"mount_point":true,"ext4":true,"root_uid":65532,"total_bytes":1182793728,"avail_bytes":1077936128,"fsid":"0123456789abcdef"}
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlotFacts {
    /// Whether the slot's directory is a mount point: its mount ID, or its
    /// device, differs from the workspace root's. `false` when the kernel
    /// gives no mount ID and the device is the same.
    pub mount_point: bool,
    /// Whether the filesystem's `f_type` is [`EXT4_MAGIC`].
    pub ext4: bool,
    /// The owner of the slot's root.
    pub root_uid: u32,
    /// The filesystem's size in bytes, `f_blocks × f_frsize`.
    pub total_bytes: u64,
    /// The bytes available to the job user, `f_bavail × f_frsize`.
    pub avail_bytes: u64,
    /// The filesystem's identity: the two words of `f_fsid` as 16 hex
    /// digits. `None` when the platform does not give it.
    #[serde(default)]
    pub fsid: Option<String>,
    /// The mount ID of the slot's directory as the runner sees it, which
    /// changes whenever the slot is mounted again. `None` when the kernel
    /// gives none. It is not compared with a marker: it only tells the
    /// runner that its view of the slot is no longer the one the tenant
    /// daemon's view was last compared with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount_id: Option<u64>,
}

/// What a slot's marker recorded about its filesystem when the slot was
/// reserved, for comparison at every later use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedFilesystem {
    /// The filesystem's size in bytes.
    pub total_bytes: u64,
    /// The filesystem's identity, when the marker recorded one.
    pub fsid: Option<String>,
}

impl SlotFacts {
    /// Returns what is wrong with the slot's filesystem, if anything: the
    /// first of not mounted, not ext4, wrong owner and then, against a
    /// marker's record, size changed and filesystem changed.
    ///
    /// A marker that recorded an identity requires the slot to show the
    /// same one: a slot that shows another, or none, is
    /// [`SlotProblem::FilesystemChanged`]. A marker that recorded none
    /// (written where the platform gives none) compares the size alone.
    pub fn problem(&self, recorded: Option<&RecordedFilesystem>) -> Option<SlotProblem> {
        if !self.mount_point {
            return Some(SlotProblem::NotMounted);
        }
        if !self.ext4 {
            return Some(SlotProblem::NotExt4);
        }
        if self.root_uid != SLOT_OWNER_UID {
            return Some(SlotProblem::WrongOwner);
        }
        let recorded = recorded?;
        if self.total_bytes != recorded.total_bytes {
            return Some(SlotProblem::SizeChanged);
        }
        if recorded.fsid.is_some() && self.fsid != recorded.fsid {
            return Some(SlotProblem::FilesystemChanged);
        }
        None
    }
}

/// Returns `true` when a check container's report, which shows the slot as
/// the tenant daemon resolved it, agrees with the runner's own view: the
/// report's filesystem is ext4, has the same size and, when both views
/// give an identity, the same identity.
///
/// A difference means the runner's mount namespace and the daemon's
/// disagree about what is mounted at the slot, and a job would not write
/// where the runner checked.
pub fn daemon_view_agrees(facts: &SlotFacts, report: &CheckReport) -> bool {
    report.f_type == EXT4_MAGIC
        && report.total_bytes == facts.total_bytes
        && match (&facts.fsid, &report.fsid) {
            (Some(ours), Some(theirs)) => ours == theirs,
            _ => true,
        }
}

/// Returns `true` when a wipe container's report names the filesystem the
/// runner itself sees at the slot: ext4, and the identity in `facts`.
///
/// Stricter than [`daemon_view_agrees`], because a slot's marker is
/// deleted on the strength of it: where the runner sees an identity, a
/// report that names none, or another, does not agree. Only where the
/// platform gives the runner no identity is the type alone compared.
///
/// # Examples
///
/// ```
/// use stratum_runner::slots::{wipe_view_agrees, SlotFacts, EXT4_MAGIC};
/// use stratum_runner::wipe::{Filesystem, WipeReport};
///
/// let facts: SlotFacts = serde_json::from_str(
///     r#"{"mount_point":true,"ext4":true,"root_uid":65532,"total_bytes":1,"avail_bytes":1,"fsid":"0123456789abcdef"}"#,
/// )?;
/// let on = |fsid: &str| WipeReport::emptied(0).on(Filesystem { f_type: EXT4_MAGIC, fsid: Some(fsid.to_owned()) });
/// assert!(wipe_view_agrees(&facts, &on("0123456789abcdef")));
/// assert!(!wipe_view_agrees(&facts, &on("fedcba9876543210")));
/// assert!(!wipe_view_agrees(&facts, &WipeReport::emptied(0)));
/// # Ok::<(), serde_json::Error>(())
/// ```
pub fn wipe_view_agrees(facts: &SlotFacts, report: &WipeReport) -> bool {
    report.f_type == Some(EXT4_MAGIC)
        && match (&facts.fsid, &report.fsid) {
            (Some(ours), Some(theirs)) => ours == theirs,
            (Some(_), None) => false,
            (None, _) => true,
        }
}

/// Why a slot's facts could not be read. The runner reports any of them as
/// [`SlotProblem::Unreadable`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SlotProbeError {
    /// The name is not a slot name.
    #[error("not a slot name")]
    InvalidName,
    /// A system call on the slot failed.
    #[error("the slot could not be examined")]
    Io(#[source] io::Error),
    /// The facts could not be read as facts (a fake's file).
    #[error("the slot's facts are malformed")]
    Malformed,
}

/// A filesystem's identity as 16 lower-case hex digits: the form of
/// [`SlotFacts::fsid`] and of [`CheckReport::fsid`], which must be written
/// the same way to compare.
///
/// `fsid` is `f_fsid` as `rustix::fs::fstatvfs` gives it: the two words
/// of the kernel's `f_fsid` in one number, the first word in the low
/// half. (`fstatfs`'s own `f_fsid` cannot be read without `unsafe`;
/// `fstatvfs`'s can.) The text is the first word, then the second, each
/// as eight digits, which is how `check-slot` writes it.
///
/// # Examples
///
/// ```
/// use stratum_runner::slots::fsid_hex;
///
/// assert_eq!(fsid_hex(0x89ab_cdef_0123_4567), "0123456789abcdef");
/// assert_eq!(fsid_hex(1), "0000000100000000");
/// ```
pub fn fsid_hex(fsid: u64) -> String {
    format!("{:08x}{:08x}", fsid & 0xffff_ffff, fsid >> 32)
}

/// Reads a slot's filesystem facts and compares them with a check
/// container's report.
pub trait SlotProbe: Send + Sync + 'static {
    /// The runner's view of `<workspace root>/<slot>`.
    ///
    /// # Errors
    ///
    /// [`SlotProbeError`] when the slot cannot be examined.
    fn inspect(&self, slot: &str) -> Result<SlotFacts, SlotProbeError>;

    /// Whether a check container's report (the slot as the tenant daemon
    /// resolved it) agrees with `facts`.
    fn daemon_view_agrees(&self, facts: &SlotFacts, report: &CheckReport) -> bool;

    /// Whether a wipe container's report names the filesystem in `facts`:
    /// what was emptied is the slot the runner sees.
    fn wipe_view_agrees(&self, facts: &SlotFacts, report: &WipeReport) -> bool;
}

/// The probe of the real filesystem. It holds a descriptor of the
/// workspace root and examines each slot relative to it, never by an
/// absolute path, and never reads inside a slot.
#[derive(Debug)]
pub struct FsSlotProbe {
    root: OwnedFd,
}

impl FsSlotProbe {
    /// Opens the workspace root.
    ///
    /// # Errors
    ///
    /// The open's error: the root is missing, is not a directory, or is a
    /// symbolic link.
    pub fn open(workspace_root: &Path) -> io::Result<Self> {
        let root = rustix::fs::open(
            workspace_root,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(Self { root })
    }

    /// The descriptor of the workspace root.
    pub fn root(&self) -> &OwnedFd {
        &self.root
    }
}

/// What `statx` (or `fstat`) says about one opened directory.
struct Opened {
    /// The mount ID, when the kernel gives one.
    mount: Option<u64>,
    /// The device.
    dev: u64,
    /// The owner.
    uid: u32,
}

/// Reads the mount, device and owner of the directory `fd` is open on.
fn opened(fd: impl AsFd) -> io::Result<Opened> {
    let fd = fd.as_fd();
    let wanted = StatxFlags::UID | StatxFlags::MNT_ID;
    match rustix::fs::statx(fd, "", AtFlags::EMPTY_PATH, wanted) {
        Ok(stat) => {
            let has_mount = stat.stx_mask & StatxFlags::MNT_ID.bits() != 0;
            Ok(Opened {
                mount: has_mount.then_some(stat.stx_mnt_id),
                dev: rustix::fs::makedev(stat.stx_dev_major, stat.stx_dev_minor),
                uid: stat.stx_uid,
            })
        }
        // An old kernel, or a seccomp profile without `statx`: no mount ID,
        // so only another device shows a mount.
        Err(Errno::NOSYS | Errno::PERM) => {
            let stat = rustix::fs::fstat(fd)?;
            Ok(Opened {
                mount: None,
                dev: stat.st_dev,
                uid: stat.st_uid,
            })
        }
        Err(err) => Err(err.into()),
    }
}

impl FsSlotProbe {
    /// Examines the directory `name` in the workspace root. Every fact is
    /// read from one descriptor, opened with `O_PATH | O_DIRECTORY |
    /// O_NOFOLLOW`, which needs no permission on the directory itself and
    /// never follows a link at the name.
    fn examine(&self, name: &str) -> io::Result<SlotFacts> {
        let slot = rustix::fs::openat(
            &self.root,
            name,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let above = opened(&self.root)?;
        let here = opened(&slot)?;
        // Another mount ID or another device is a mount point. Without
        // mount IDs a bind mount of the same filesystem cannot be told
        // from a plain directory, and reads as not mounted.
        let mount_point = match (above.mount, here.mount) {
            (Some(root), Some(slot)) => root != slot || above.dev != here.dev,
            _ => above.dev != here.dev,
        };
        // The type comes from `fstatfs`; the sizes and the identity from
        // `fstatvfs`, which gives `f_frsize` already defaulted and
        // `f_fsid` as one number. Both read the same descriptor.
        let kind = rustix::fs::fstatfs(&slot)?.f_type;
        let fs = rustix::fs::fstatvfs(&slot)?;
        Ok(SlotFacts {
            mount_point,
            ext4: u64::try_from(kind).is_ok_and(|kind| kind == EXT4_MAGIC),
            root_uid: here.uid,
            total_bytes: fs.f_blocks.saturating_mul(fs.f_frsize),
            avail_bytes: fs.f_bavail.saturating_mul(fs.f_frsize),
            fsid: Some(fsid_hex(fs.f_fsid)),
            mount_id: here.mount,
        })
    }
}

impl SlotProbe for FsSlotProbe {
    fn inspect(&self, slot: &str) -> Result<SlotFacts, SlotProbeError> {
        if !is_slot_name(slot) {
            return Err(SlotProbeError::InvalidName);
        }
        self.examine(slot).map_err(SlotProbeError::Io)
    }

    fn daemon_view_agrees(&self, facts: &SlotFacts, report: &CheckReport) -> bool {
        daemon_view_agrees(facts, report)
    }

    fn wipe_view_agrees(&self, facts: &SlotFacts, report: &WipeReport) -> bool {
        wipe_view_agrees(facts, report)
    }
}

/// A probe that reads each slot's facts from `<facts dir>/<slot>.json`
/// and always agrees with the daemon's view and with a wipe's, because the
/// fake engine runs check and wipe containers on plain directories. A test edits the file to
/// unmount, resize or replace a slot.
///
/// Compiled only for this crate's tests and with the `fake` feature; never
/// in a shipped binary.
#[cfg(any(test, feature = "fake"))]
#[derive(Debug, Clone)]
pub struct FakeSlotProbe {
    facts_dir: PathBuf,
}

#[cfg(any(test, feature = "fake"))]
impl FakeSlotProbe {
    /// A probe reading facts files in `facts_dir`.
    pub fn new(facts_dir: impl Into<PathBuf>) -> Self {
        Self {
            facts_dir: facts_dir.into(),
        }
    }

    /// The facts file of `slot`.
    pub fn facts_path(&self, slot: &str) -> PathBuf {
        self.facts_dir.join(format!("{slot}.json"))
    }
}

#[cfg(any(test, feature = "fake"))]
impl SlotProbe for FakeSlotProbe {
    fn inspect(&self, slot: &str) -> Result<SlotFacts, SlotProbeError> {
        if !is_slot_name(slot) {
            return Err(SlotProbeError::InvalidName);
        }
        let bytes = std::fs::read(self.facts_path(slot)).map_err(SlotProbeError::Io)?;
        serde_json::from_slice(&bytes).map_err(|_| SlotProbeError::Malformed)
    }

    fn daemon_view_agrees(&self, _facts: &SlotFacts, _report: &CheckReport) -> bool {
        true
    }

    fn wipe_view_agrees(&self, _facts: &SlotFacts, _report: &WipeReport) -> bool {
        true
    }
}

/// How long the runner waits for its one-off containers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotTimings {
    /// The pause between two looks at a running one-off container.
    pub poll: Duration,
    /// The longest wait for a check container; after it the container is
    /// killed and the reserve fails. Well inside the controller's
    /// [`stratum_work_wire::runner::RESERVE_TIMEOUT`].
    pub check_wait: Duration,
    /// The longest one wipe call waits for a wipe container; after it the
    /// call answers `wipe_running` and the container is left running.
    pub wipe_wait: Duration,
}

impl Default for SlotTimings {
    fn default() -> Self {
        Self {
            poll: Duration::from_millis(250),
            check_wait: Duration::from_secs(60),
            wipe_wait: WIPE_TIMEOUT,
        }
    }
}

/// Why a runner configured with slots refuses to start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SlotsStartError {
    /// The workspace root is missing, is not a directory or is a link.
    #[error("the workspace root is not a directory")]
    RootNotDirectory,
    /// `markers/` is missing, is not a directory, is a link, belongs to
    /// another user or has a mode other than 0700.
    #[error("markers/ in the workspace root must be a directory owned by the runner's user with mode 0700: {0}")]
    Markers(&'static str),
    /// A configured slot's directory is missing, is not a directory or is
    /// a link. (A slot that is a directory and not mounted starts, and is
    /// reported as a problem.)
    #[error("{0} in the workspace root is not a directory")]
    SlotNotDirectory(String),
    /// `markers/reports/` could not be made, or stale scratch files could
    /// not be removed.
    #[error("the runner's files under markers/ could not be prepared: {0}")]
    Scratch(io::ErrorKind),
    /// The image of one-off containers is not on the tenant daemon.
    #[error("the wipe image is not on the tenant daemon")]
    WipeImageAbsent,
    /// The image of one-off containers declares a volume.
    #[error("the wipe image's configuration declares a volume")]
    WipeImageHasVolumes,
    /// The runner could not find its own image.
    #[error("the runner could not find its own image: {0}")]
    OwnImage(&'static str),
}

/// What a slot is busy with. A busy slot is never reserved, wiped or
/// mounted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Activity {
    /// A reserve is checking the slot.
    Reserve,
    /// A wipe has passed its checks and is deleting.
    Wipe,
    /// A create is comparing the tenant daemon's view of the slot with
    /// the runner's, before its job mounts the slot.
    Check,
}

/// The runner's view of a slot when the tenant daemon's view was last
/// shown to agree with it. While the runner's view is still this one, a
/// job is given the slot without another check container.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AgreedView {
    fsid: Option<String>,
    total_bytes: u64,
    mount_id: Option<u64>,
}

impl AgreedView {
    fn of(facts: &SlotFacts) -> Self {
        Self {
            fsid: facts.fsid.clone(),
            total_bytes: facts.total_bytes,
            mount_id: facts.mount_id,
        }
    }
}

/// A slot's busy flag, cleared when dropped.
#[derive(Debug)]
pub(crate) struct Busy<'store> {
    store: &'store SlotStore,
    slot: String,
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.store
            .busy
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.slot);
    }
}

/// The slots of a serving runner: the configuration, the probe, the
/// markers directory, the image of one-off containers and which slots are
/// busy.
pub struct SlotStore {
    config: SlotsConfig,
    probe: Box<dyn SlotProbe>,
    markers: MarkerDir,
    wipe_image: ImageId,
    timings: SlotTimings,
    /// The busy slots. Never held across an `.await`.
    busy: Mutex<HashMap<String, Activity>>,
    /// Per slot, the runner's view the tenant daemon's was last shown to
    /// agree with. Kept in memory only, so the first job to mount a slot
    /// after the runner starts has the views compared again.
    agreed: Mutex<HashMap<String, AgreedView>>,
}

impl fmt::Debug for SlotStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SlotStore")
            .field("config", &self.config)
            .field("wipe_image", &self.wipe_image)
            .field("timings", &self.timings)
            .finish_non_exhaustive()
    }
}

impl SlotStore {
    /// Checks the workspace root and opens the markers directory.
    ///
    /// The runner refuses to start unless the workspace root is a
    /// directory; `markers/` in it is a directory, not a link, owned by
    /// the runner's own user with mode 0700; and every configured slot's
    /// directory exists and is a directory, not a link. It then makes
    /// `markers/reports/` (mode 0700) if it is missing and removes stale
    /// marker temporaries and report files. `wipe_image` is the image of
    /// one-off containers; [`crate::service::Runner::start_with_slots`]
    /// checks it against the daemon.
    ///
    /// # Errors
    ///
    /// The first [`SlotsStartError`] that applies.
    pub fn open(
        config: SlotsConfig,
        probe: Box<dyn SlotProbe>,
        wipe_image: ImageId,
    ) -> Result<Self, SlotsStartError> {
        let root = rustix::fs::open(
            config.workspace_root(),
            OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| SlotsStartError::RootNotDirectory)?;
        let stat = rustix::fs::statat(&root, MARKERS_DIR, AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|_| SlotsStartError::Markers("it is missing"))?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
            return Err(SlotsStartError::Markers("it is not a directory"));
        }
        if stat.st_uid != rustix::process::getuid().as_raw() {
            return Err(SlotsStartError::Markers("it belongs to another user"));
        }
        if stat.st_mode & 0o7777 != 0o700 {
            return Err(SlotsStartError::Markers("its mode is not 0700"));
        }
        for slot in config.slots() {
            let is_dir = rustix::fs::statat(&root, slot.as_str(), AtFlags::SYMLINK_NOFOLLOW)
                .is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::Directory);
            if !is_dir {
                return Err(SlotsStartError::SlotNotDirectory(slot.clone()));
            }
        }
        let markers = MarkerDir::open(&root).map_err(|err| SlotsStartError::Scratch(err.kind()))?;
        markers
            .clear_scratch()
            .map_err(|err| SlotsStartError::Scratch(err.kind()))?;
        Ok(Self {
            config,
            probe,
            markers,
            wipe_image,
            timings: SlotTimings::default(),
            busy: Mutex::default(),
            agreed: Mutex::default(),
        })
    }

    /// The same store with other waits.
    #[must_use]
    pub fn with_timings(mut self, timings: SlotTimings) -> Self {
        self.timings = timings;
        self
    }

    /// The slot flags.
    pub fn config(&self) -> &SlotsConfig {
        &self.config
    }

    /// The markers directory.
    pub fn markers(&self) -> &MarkerDir {
        &self.markers
    }

    /// The image of one-off containers.
    pub fn wipe_image(&self) -> &ImageId {
        &self.wipe_image
    }

    /// The waits for one-off containers.
    pub fn timings(&self) -> SlotTimings {
        self.timings
    }

    /// The probe.
    pub(crate) fn probe(&self) -> &dyn SlotProbe {
        self.probe.as_ref()
    }

    /// Marks `slot` busy with `activity`, unless it is busy already.
    pub(crate) fn begin(&self, slot: &str, activity: Activity) -> Option<Busy<'_>> {
        let mut busy = self.busy.lock().unwrap_or_else(PoisonError::into_inner);
        if busy.contains_key(slot) {
            return None;
        }
        busy.insert(slot.to_owned(), activity);
        Some(Busy {
            store: self,
            slot: slot.to_owned(),
        })
    }

    /// Whether the tenant daemon's view of `slot` has been shown to agree
    /// with the runner's view `facts`, since the runner started and since
    /// the runner's view last changed (another filesystem, another size,
    /// or the slot mounted again).
    pub(crate) fn view_agreed(&self, slot: &str, facts: &SlotFacts) -> bool {
        self.agreed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(slot)
            .is_some_and(|agreed| *agreed == AgreedView::of(facts))
    }

    /// Records that a check container's report agreed with `facts`.
    pub(crate) fn record_view_agreed(&self, slot: &str, facts: &SlotFacts) {
        self.agreed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(slot.to_owned(), AgreedView::of(facts));
    }

    /// What `slot` is busy with, if anything.
    pub(crate) fn activity(&self, slot: &str) -> Option<Activity> {
        self.busy
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(slot)
            .copied()
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use stratum_node_core::ImageId;
    use stratum_work_wire::runner::SlotProblem;

    use super::{
        daemon_view_agrees, fsid_hex, FakeSlotProbe, FsSlotProbe, RecordedFilesystem, SlotFacts,
        SlotProbe, SlotProbeError, SlotsConfig, SlotsConfigError, DEFAULT_WORKSPACE_ROOT,
        EXT4_MAGIC, SLOT_OWNER_UID,
    };
    use crate::wipe::{CheckReport, REPORT_VERSION};

    const SOURCE: &str = "/srv/stratum/workspaces";
    const TOTAL: u64 = 1_182_793_728;
    const AVAIL: u64 = 1_077_936_128;

    fn root() -> &'static Path {
        Path::new(DEFAULT_WORKSPACE_ROOT)
    }

    fn healthy() -> SlotFacts {
        SlotFacts {
            mount_point: true,
            ext4: true,
            root_uid: SLOT_OWNER_UID,
            total_bytes: TOTAL,
            avail_bytes: AVAIL,
            fsid: Some("0123456789abcdef".to_owned()),
            mount_id: Some(41),
        }
    }

    fn recorded() -> RecordedFilesystem {
        RecordedFilesystem {
            total_bytes: TOTAL,
            fsid: Some("0123456789abcdef".to_owned()),
        }
    }

    fn report() -> CheckReport {
        CheckReport {
            version: REPORT_VERSION,
            entries: Some(0),
            root_uid: SLOT_OWNER_UID,
            root_mode: 0o700,
            f_type: EXT4_MAGIC,
            total_bytes: TOTAL,
            avail_bytes: AVAIL,
            fsid: Some("0123456789abcdef".to_owned()),
            root_attributes: Some(0),
            root_flags: Some(0),
            directories: Vec::new(),
        }
    }

    #[test]
    fn e3b_28_the_slot_flags_give_sorted_slots_and_the_bind_sources() {
        let image = ImageId::from_digest([7; 32]);
        let config = SlotsConfig::from_flags(
            "slot2,slot0,slot10",
            root(),
            Some(SOURCE),
            Some(image.clone()),
        )
        .expect("valid flags");
        assert_eq!(
            config.slots(),
            ["slot0", "slot10", "slot2"],
            "sorted by name"
        );
        assert!(!config.is_empty(), "three slots");
        assert!(config.has("slot10"), "configured");
        assert!(!config.has("slot1"), "not configured");
        assert_eq!(config.workspace_root(), root(), "the runner's view");
        assert_eq!(config.wipe_image(), Some(&image), "the wipe image");
        assert_eq!(
            config.slot_source("slot2").as_deref(),
            Some("/srv/stratum/workspaces/slot2"),
            "the slot's bind source is under the daemon's view"
        );
        assert_eq!(
            config.report_source("slot2").as_deref(),
            Some("/srv/stratum/workspaces/markers/reports/slot2.json"),
            "the report's bind source"
        );
        assert_eq!(
            config.slot_source("slot1"),
            None,
            "no source for another slot"
        );
        assert_eq!(config.report_source("slot1"), None, "nor a report source");
        assert_eq!(
            config.slot_source("markers"),
            None,
            "never the markers directory"
        );
    }

    #[test]
    fn e3b_28_no_slots_is_a_runner_as_before() {
        for empty in ["", ",", ",,"] {
            let config = SlotsConfig::from_flags(empty, root(), None, None).expect("no slots");
            assert!(config.is_empty(), "{empty:?} names no slot");
            assert_eq!(config, SlotsConfig::none(), "{empty:?} equals none");
            assert_eq!(config.slot_source("slot0"), None, "no source");
        }
        // A source without slots is accepted: the override may be in place
        // before any slot is added.
        let config = SlotsConfig::from_flags("", root(), Some(SOURCE), None).expect("source only");
        assert!(config.is_empty(), "still no slot");
    }

    #[test]
    fn e3b_28_malformed_slot_flags_are_refused() {
        let refused = |slots: &str, root: &str, source: Option<&str>| {
            SlotsConfig::from_flags(slots, Path::new(root), source, None)
                .expect_err("the flags are refused")
        };
        for name in [
            "markers", "slot", "slot1000", "slot-1", "../slot1", "slot1/x", " slot1",
        ] {
            assert_eq!(
                refused(name, DEFAULT_WORKSPACE_ROOT, Some(SOURCE)),
                SlotsConfigError::InvalidName(name.to_owned()),
                "{name:?}"
            );
        }
        assert_eq!(
            refused("slot0,reports", DEFAULT_WORKSPACE_ROOT, Some(SOURCE)),
            SlotsConfigError::InvalidName("reports".to_owned()),
            "one bad name refuses the list"
        );
        assert_eq!(
            refused("slot1,slot0,slot1", DEFAULT_WORKSPACE_ROOT, Some(SOURCE)),
            SlotsConfigError::Duplicate("slot1".to_owned()),
            "a repeated name"
        );
        assert_eq!(
            refused("slot0", DEFAULT_WORKSPACE_ROOT, None),
            SlotsConfigError::SourceMissing,
            "a slot without the daemon's view of the root"
        );
        for source in [
            "srv/workspaces",
            "/",
            "",
            "/srv/../etc",
            "/srv/./workspaces",
            "/srv//workspaces",
            "/srv/workspaces/",
            "/srv/work:ro",
        ] {
            assert_eq!(
                refused("slot0", DEFAULT_WORKSPACE_ROOT, Some(source)),
                SlotsConfigError::PathNotNormalised("--workspace-source"),
                "{source:?}"
            );
        }
        for root in ["run/workspaces", "/run/../workspaces", "/"] {
            assert_eq!(
                refused("slot0", root, Some(SOURCE)),
                SlotsConfigError::PathNotNormalised("--workspace-root"),
                "{root:?}"
            );
        }
    }

    #[test]
    fn e3b_28_slot_problems_are_reported_in_the_fixed_order() {
        assert_eq!(healthy().problem(None), None, "healthy and unmarked");
        assert_eq!(
            healthy().problem(Some(&recorded())),
            None,
            "healthy and marked"
        );

        // Everything wrong at once: the first in the order is reported,
        // then the next as each is put right.
        let mut facts = SlotFacts {
            mount_point: false,
            ext4: false,
            root_uid: 0,
            total_bytes: TOTAL + 4096,
            avail_bytes: AVAIL,
            fsid: Some("ffffffffffffffff".to_owned()),
            mount_id: None,
        };
        let marker = recorded();
        assert_eq!(
            facts.problem(Some(&marker)),
            Some(SlotProblem::NotMounted),
            "first"
        );
        facts.mount_point = true;
        assert_eq!(
            facts.problem(Some(&marker)),
            Some(SlotProblem::NotExt4),
            "second"
        );
        facts.ext4 = true;
        assert_eq!(
            facts.problem(Some(&marker)),
            Some(SlotProblem::WrongOwner),
            "third"
        );
        facts.root_uid = SLOT_OWNER_UID;
        assert_eq!(
            facts.problem(Some(&marker)),
            Some(SlotProblem::SizeChanged),
            "fourth"
        );
        assert_eq!(
            facts.problem(None),
            None,
            "size and identity are compared only against a marker"
        );
        facts.total_bytes = TOTAL;
        assert_eq!(
            facts.problem(Some(&marker)),
            Some(SlotProblem::FilesystemChanged),
            "another filesystem of the same size"
        );
        facts.fsid = None;
        assert_eq!(
            facts.problem(Some(&marker)),
            Some(SlotProblem::FilesystemChanged),
            "a marker that recorded an identity requires one"
        );
        let unrecorded = RecordedFilesystem {
            total_bytes: TOTAL,
            fsid: None,
        };
        assert_eq!(
            facts.problem(Some(&unrecorded)),
            None,
            "a marker without an identity compares the size alone"
        );
        facts.fsid = marker.fsid.clone();
        assert_eq!(facts.problem(Some(&marker)), None, "all put right");
    }

    #[test]
    fn e3b_28_the_daemon_view_agrees_only_for_the_same_ext4_filesystem() {
        let facts = healthy();
        assert!(daemon_view_agrees(&facts, &report()), "the same filesystem");
        let mut other_type = report();
        other_type.f_type = 0x0102_1994; // tmpfs
        assert!(!daemon_view_agrees(&facts, &other_type), "not ext4");
        let mut other_size = report();
        other_size.total_bytes += 4096;
        assert!(!daemon_view_agrees(&facts, &other_size), "another size");
        let mut other_fsid = report();
        other_fsid.fsid = Some("ffffffffffffffff".to_owned());
        assert!(!daemon_view_agrees(&facts, &other_fsid), "another identity");
        let mut no_fsid = report();
        no_fsid.fsid = None;
        assert!(
            daemon_view_agrees(&facts, &no_fsid),
            "an identity is compared only when both views give one"
        );
        // Emptiness and the root's owner are the reserve's own checks, not
        // part of the view comparison.
        let mut not_empty = report();
        not_empty.entries = Some(3);
        assert!(
            daemon_view_agrees(&facts, &not_empty),
            "entries are not compared"
        );
    }

    #[test]
    fn e3b_28_slot_facts_round_trip_and_deny_unknown_members() {
        let facts = healthy();
        let text = serde_json::to_string(&facts).expect("serialise");
        assert_eq!(
            text,
            format!(
                r#"{{"mount_point":true,"ext4":true,"root_uid":65532,"total_bytes":{TOTAL},"avail_bytes":{AVAIL},"fsid":"0123456789abcdef","mount_id":41}}"#
            ),
            "the facts file's shape"
        );
        // A facts file written before the mount ID existed reads as it
        // did, and facts without one are written as they were.
        let earlier = format!(
            r#"{{"mount_point":true,"ext4":true,"root_uid":65532,"total_bytes":{TOTAL},"avail_bytes":{AVAIL},"fsid":"0123456789abcdef"}}"#
        );
        let read: SlotFacts = serde_json::from_str(&earlier).expect("the earlier shape");
        assert_eq!(read.mount_id, None, "no mount ID");
        assert_eq!(
            serde_json::to_string(&read).expect("serialise"),
            earlier,
            "the earlier shape, unchanged"
        );
        assert_eq!(
            serde_json::from_str::<SlotFacts>(&text).expect("parse"),
            facts,
            "round trip"
        );
        let without: SlotFacts = serde_json::from_str(
            r#"{"mount_point":true,"ext4":true,"root_uid":65532,"total_bytes":1,"avail_bytes":1}"#,
        )
        .expect("without an identity");
        assert_eq!(without.fsid, None, "the identity is optional");
        assert!(
            serde_json::from_str::<SlotFacts>(
                r#"{"mount_point":true,"ext4":true,"root_uid":65532,"total_bytes":1,"avail_bytes":1,"mounted":true}"#
            )
            .is_err(),
            "an unknown member is refused"
        );
    }

    #[test]
    fn e3b_28_the_fake_probe_reads_a_facts_file_per_slot() {
        let dir = tempfile::tempdir().expect("dir");
        let probe = FakeSlotProbe::new(dir.path());
        assert_eq!(
            probe.facts_path("slot0"),
            dir.path().join("slot0.json"),
            "the facts file"
        );
        assert!(
            matches!(probe.inspect("slot0"), Err(SlotProbeError::Io(_))),
            "no file yet"
        );
        std::fs::write(
            probe.facts_path("slot0"),
            serde_json::to_vec(&healthy()).expect("serialise"),
        )
        .expect("write");
        assert_eq!(
            probe.inspect("slot0").expect("facts"),
            healthy(),
            "read back"
        );

        // Unmount it by editing the file.
        let mut unmounted = healthy();
        unmounted.mount_point = false;
        std::fs::write(
            probe.facts_path("slot0"),
            serde_json::to_vec(&unmounted).expect("serialise"),
        )
        .expect("write");
        assert_eq!(
            probe.inspect("slot0").expect("facts").problem(None),
            Some(SlotProblem::NotMounted),
            "the edit is seen at the next inspect"
        );
        std::fs::write(probe.facts_path("slot0"), b"{").expect("write");
        assert!(
            matches!(probe.inspect("slot0"), Err(SlotProbeError::Malformed)),
            "a torn file"
        );
        for name in ["../slot0", "slot0/..", "markers", ""] {
            assert!(
                matches!(probe.inspect(name), Err(SlotProbeError::InvalidName)),
                "{name:?} never reaches the filesystem"
            );
        }
        let mut differs = report();
        differs.total_bytes = 1;
        assert!(
            probe.daemon_view_agrees(&healthy(), &differs),
            "the fake always agrees with the daemon's view"
        );
    }

    #[test]
    fn e3b_28_the_real_probe_reads_a_plain_directory_as_not_mounted_and_never_follows_a_link() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::create_dir(dir.path().join("slot0")).expect("slot");
        let probe = FsSlotProbe::open(dir.path()).expect("the root opens");
        let facts = probe.inspect("slot0").expect("a directory is examined");
        assert!(
            !facts.mount_point,
            "a directory in the root's own filesystem is not a mount point: {facts:?}"
        );
        assert_eq!(
            facts.problem(None),
            Some(SlotProblem::NotMounted),
            "so the slot is never reserved or mounted"
        );
        assert_eq!(
            facts.root_uid,
            rustix::process::getuid().as_raw(),
            "the owner is read from the directory"
        );
        assert!(facts.total_bytes > 0, "the filesystem's size: {facts:?}");
        assert_eq!(
            facts.fsid.as_deref().map(str::len),
            Some(16),
            "the identity is 16 hex digits: {facts:?}"
        );
        assert_eq!(
            probe.inspect("slot0").expect("again").fsid,
            facts.fsid,
            "and is the same at every read"
        );

        // The mode of the slot's root is the job user's, 0700, and the
        // runner is another user: no permission on the directory is needed.
        let closed = dir.path().join("slot1");
        std::fs::create_dir(&closed).expect("slot");
        let restore = Unlock(closed.clone());
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).expect("chmod");
        assert!(
            probe.inspect("slot1").is_ok(),
            "a directory with no permission bits is still examined"
        );
        drop(restore);

        assert!(
            matches!(probe.inspect("slot2"), Err(SlotProbeError::Io(_))),
            "a missing slot is an error, never facts"
        );
        std::os::unix::fs::symlink(dir.path().join("slot0"), dir.path().join("slot3"))
            .expect("link");
        assert!(
            matches!(probe.inspect("slot3"), Err(SlotProbeError::Io(_))),
            "a symbolic link at a slot's name is not followed"
        );
        std::fs::write(dir.path().join("slot4"), b"x").expect("file");
        assert!(
            matches!(probe.inspect("slot4"), Err(SlotProbeError::Io(_))),
            "a file at a slot's name is not a slot"
        );
        assert!(
            matches!(probe.inspect("../x"), Err(SlotProbeError::InvalidName)),
            "a malformed name is refused first"
        );
        assert!(
            probe.daemon_view_agrees(&healthy(), &report()),
            "the view comparison is the shared one"
        );
        assert!(
            FsSlotProbe::open(&dir.path().join("missing")).is_err(),
            "a missing root does not open"
        );
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(dir.path().join("slot0"), &link).expect("link");
        assert!(
            FsSlotProbe::open(&link).is_err(),
            "a symbolic link is not followed"
        );
    }

    /// Restores a directory's permissions so the temporary directory can
    /// be removed even if the test fails.
    struct Unlock(std::path::PathBuf);

    impl Drop for Unlock {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
        }
    }

    #[test]
    fn e3b_28_the_real_probe_sees_proc_as_a_mount_point_that_is_not_ext4() {
        // Read-only: `/proc` is examined, never opened for reading and
        // never walked.
        let probe = FsSlotProbe::open(Path::new("/")).expect("the root opens");
        let facts = probe.examine("proc").expect("proc is examined");
        assert!(facts.mount_point, "proc is its own mount: {facts:?}");
        assert!(!facts.ext4, "and is not ext4: {facts:?}");
        assert_eq!(
            facts.problem(None),
            Some(SlotProblem::NotExt4),
            "a mount of another filesystem is refused as such"
        );
    }

    #[test]
    fn e3b_28_the_filesystem_identity_is_sixteen_hex_digits() {
        assert_eq!(fsid_hex(0), "0000000000000000", "zero is padded");
        assert_eq!(fsid_hex(u64::MAX), "ffffffffffffffff", "both words");
        assert_eq!(
            fsid_hex(0x0000_0002_0000_0001),
            "0000000100000002",
            "the first word, the low half, is written first"
        );
    }
}
