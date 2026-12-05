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

use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use rustix::fs::{Mode, OFlags};
use serde::{Deserialize, Serialize};
use stratum_node_core::ImageId;
use stratum_work_wire::runner::{is_slot_name, SlotProblem};

use crate::wipe::CheckReport;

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
    /// The probe is not built yet (Step 3b-3 wave 1).
    #[error("the slot probe is not built in this binary")]
    NotBuilt,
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

impl SlotProbe for FsSlotProbe {
    /// Step 3b-3 wave 1 builds the `statx` and `fstatfs` reading. Until it
    /// lands every slot is refused [`SlotProbeError::NotBuilt`], which the
    /// runner reports as unreadable: no slot is reserved or mounted.
    fn inspect(&self, slot: &str) -> Result<SlotFacts, SlotProbeError> {
        if !is_slot_name(slot) {
            return Err(SlotProbeError::InvalidName);
        }
        Err(SlotProbeError::NotBuilt)
    }

    fn daemon_view_agrees(&self, facts: &SlotFacts, report: &CheckReport) -> bool {
        daemon_view_agrees(facts, report)
    }
}

/// A probe that reads each slot's facts from `<facts dir>/<slot>.json`
/// and always agrees with the daemon's view, because the fake engine runs
/// check containers on plain directories. A test edits the file to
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
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use stratum_node_core::ImageId;
    use stratum_work_wire::runner::SlotProblem;

    use super::{
        daemon_view_agrees, FakeSlotProbe, FsSlotProbe, RecordedFilesystem, SlotFacts, SlotProbe,
        SlotProbeError, SlotsConfig, SlotsConfigError, DEFAULT_WORKSPACE_ROOT, EXT4_MAGIC,
        SLOT_OWNER_UID,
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
                r#"{{"mount_point":true,"ext4":true,"root_uid":65532,"total_bytes":{TOTAL},"avail_bytes":{AVAIL},"fsid":"0123456789abcdef"}}"#
            ),
            "the facts file's shape"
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
    fn e3b_28_until_the_probe_lands_the_real_probe_reports_no_slot_as_healthy() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::create_dir(dir.path().join("slot0")).expect("slot");
        let probe = FsSlotProbe::open(dir.path()).expect("the root opens");
        assert!(
            matches!(probe.inspect("slot0"), Err(SlotProbeError::NotBuilt)),
            "not built: an error, never facts"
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
}
