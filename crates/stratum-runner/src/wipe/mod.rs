//! `wipe-slot` and `check-slot`: the code that runs inside a one-off
//! container on one workspace slot, and the report file it leaves.
//!
//! The runner cannot read inside a slot (its root belongs to the job user,
//! mode 0700), so anything that must look inside runs from the runner's own
//! image as that user, with only the slot (at `/workspace`) and one report
//! file mounted:
//!
//! - [`check_main`] (`stratum-runner check-slot`) counts the slot's entries
//!   and reads its filesystem, changing nothing, and writes a
//!   [`CheckReport`];
//! - [`wipe_main`] (`stratum-runner wipe-slot`) deletes every entry and
//!   writes a [`WipeReport`].
//!
//! Logging is off in those containers, so the report file is the only way
//! out. The runner creates it before the container starts, reads at most
//! [`REPORT_MAX_BYTES`] of it afterwards with [`Report::parse`], and
//! removes it. A report is JSON, one of:
//!
//! ```json
//! {"mode":"check","version":1,"entries":0,"root_uid":65532,"root_mode":448,"f_type":61267,"total_bytes":1182793728,"avail_bytes":1077936128,"fsid":"0123456789abcdef","root_attributes":0,"root_flags":0}
//! {"mode":"wipe","version":1,"outcome":"emptied","entries_removed":1234,"blocked":[],"f_type":61267,"fsid":"0123456789abcdef"}
//! {"mode":"wipe","version":1,"outcome":"blocked","entries_removed":17,"blocked":[{"path":"a/b","reason":"mount_point"}],"f_type":61267,"fsid":"0123456789abcdef"}
//! ```
//!
//! `fsid`, `f_type`, `root_attributes` and `root_flags` may be absent: a
//! report without them still reads, and the runner then treats the slot's
//! filesystem as not shown and its root as not shown clean.
//!
//! # Member directories
//!
//! A slot's member may also have directories kept outside the slot's
//! filesystem ([`MemberDir`]: harness credentials, a cache, the member
//! skill store). The runner mounts the ones it is configured with at fixed
//! paths and names them with `--member-dirs`; `wipe-slot` then empties each
//! by the same walk as the slot, and `check-slot` counts each, and the
//! report gains one member, `directories`, with a result for each name
//! asked for:
//!
//! ```json
//! {"mode":"wipe","version":1,"outcome":"emptied","entries_removed":3,"blocked":[],"f_type":61267,"fsid":"0123456789abcdef","directories":[{"name":"auth","outcome":"emptied","entries_removed":7,"blocked":[]},{"name":"cache","outcome":"blocked","entries_removed":2,"blocked":[{"path":"a/b","reason":"not_owned"}]}]}
//! {"mode":"check","version":1,"entries":0,"root_uid":65532,"root_mode":448,"f_type":61267,"total_bytes":1,"avail_bytes":1,"directories":[{"name":"auth","entries":0,"root_mode":448,"root_attributes":0,"root_flags":0}]}
//! ```
//!
//! The top-level members still describe the slot alone. `directories` is
//! written only when at least one directory was asked for, so a run that
//! was asked for none writes the report of before, byte for byte, and a
//! reader that does not know the member never meets it: only a runner
//! that mounts member directories asks for them. A directory is kept; its
//! entries go, and its own inode is cleaned as a slot's root is.
//!
//! The service that starts the containers reads [`Report`]; the code that
//! runs inside them writes it. Both sides use the types and
//! [`Report::to_json`] / [`Report::parse`] here and nothing else.
//!
//! # What a wipe does and does not touch
//!
//! The wipe works by descriptor from the slot's root. It removes a
//! symbolic link and never what the link points to; it never leaves the
//! root's mount, and deletes nothing where the kernel reports no mount
//! IDs; it restores the permissions of a directory its owner made
//! unreadable through a descriptor checked to be that directory, never by
//! name; and it holds a fixed number of descriptors and a bounded amount
//! of memory, whatever the width or depth of the tree: it keeps no list of
//! a directory's names, and it is never inside more than a fixed number of
//! directories at once (one found deeper is first moved to the slot's
//! root, under a name beginning `.stratum-wipe-hoisted-`). It stops at the
//! first entry it cannot remove and names it, with one of the fixed
//! [`reasons`]. A root-level `lost+found` directory of another owner (the
//! one `mkfs.ext4` makes) is kept, and neither wiped nor counted.
//!
//! The slot's root is the one inode of the previous owner's that stays.
//! Before a slot is reported `emptied` the root loses every extended
//! attribute and inode flag its owner could set (`user.*` attributes,
//! POSIX access and default ACLs) and gets mode 0700 exactly; `check-slot`
//! reports any that a root carries, and the runner reserves no slot whose
//! root carries one.
//!
//! A path in a report is printable ASCII and text only: bytes that are not
//! UTF-8, control characters, invisible and direction-changing characters
//! and the backslash are written `\xNN`.
//!
//! A slot is reported `emptied` only after the filesystem has been
//! synchronised, so the deletions are on disk before the runner removes
//! the slot's marker. Every removal is one system call, so a wipe killed
//! at any point leaves a slot that a second run empties.

mod check;
mod walk;

use std::fmt::Display;
use std::fs::File;
use std::io::{self, Write};
use std::ops::ControlFlow;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rustix::fs::{Mode, OFlags};
use serde::{Deserialize, Serialize};
use stratum_work_wire::runner::{BlockedEntry, WIPE_REPORT_TARGET, WORKSPACE_TARGET};

pub use check::filesystem_id;
pub(crate) use walk::printable;

/// The report format's version.
pub const REPORT_VERSION: u32 = 1;

/// The most bytes of a report file the runner reads: 64 KiB. A wipe stops
/// at its first blocked entry and a path is cut at 1024 bytes, so a valid
/// report is far below it.
pub const REPORT_MAX_BYTES: usize = 64 * 1024;

/// The exit code of `wipe-slot` and `check-slot` when no report could be
/// written. Every run that wrote a report exits 0, whatever the report
/// says.
pub const EXIT_NO_REPORT: u8 = 2;

/// The exit code of a `wipe-slot` stopped by [`STOP_AFTER_ENV`]: the code
/// of a process ended by SIGKILL, as a killed container reports. No report
/// is written.
pub const EXIT_STOPPED: u8 = 137;

/// The environment variable that stops a `wipe-slot` after that many
/// removals, in a build with the `fake` feature only: the end-to-end
/// tests' stand-in for killing the wipe container part way. The shipped
/// binary never reads it.
pub const STOP_AFTER_ENV: &str = "STRATUM_WIPE_STOP_AFTER";

/// The fixed reasons a wipe gives for the entry it stopped at
/// ([`BlockedEntry::reason`]).
pub mod reasons {
    /// The entry is on another mount, or is a bind mount of the same
    /// filesystem: the wipe never crosses a mount.
    pub const MOUNT_POINT: &str = "mount_point";
    /// The kernel gave no mount ID, so a mount could not be ruled out.
    /// Nothing beneath is deleted.
    pub const MOUNT_ID_UNAVAILABLE: &str = "mount_id_unavailable";
    /// A directory that is not empty and belongs to another user; or, for
    /// the slot's root (`.`), a root that is not this user's.
    pub const NOT_OWNED: &str = "not_owned";
    /// The entry changed between being examined and being opened, or a
    /// directory did not hold what removing it said it held; or, for the
    /// slot's root (`.`), the root is not a directory.
    pub const CHANGED: &str = "changed";
    /// A directory's permissions needed repair and `/proc/self/fd` could
    /// not be used to reach it by descriptor. There is no repair by name.
    pub const REPAIR_UNAVAILABLE: &str = "repair_unavailable";
    /// The slot was emptied but the filesystem could not be synchronised,
    /// so the deletions are not known to be on disk.
    pub const SYNC_FAILED: &str = "sync_failed";
    /// A filesystem call on the entry failed for a reason none of the
    /// others names (a read error, an immutable file). The cause is
    /// written to the container's standard error only.
    pub const IO_ERROR: &str = "io_error";
    /// Every entry is gone, but the slot's root (`.`) still carries an
    /// extended attribute, an ACL or an inode flag its previous owner
    /// set, or could not be given mode 0700. The slot is not called
    /// emptied while its root carries anything of its previous owner's.
    pub const ROOT_METADATA: &str = "root_metadata";
}

/// The mode of a fresh slot's root, and of the root of a slot a wipe
/// reported emptied: 0700, the owner's alone.
pub const SLOT_ROOT_MODE: u32 = walk::SLOT_ROOT_MODE;

/// Which filesystem a descriptor is on, as a report names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filesystem {
    /// The filesystem's type, `f_type` (ext4 is 0xEF53, 61267).
    pub f_type: u64,
    /// The filesystem's identity, as [`filesystem_id`] writes it.
    pub fsid: Option<String>,
}

impl Filesystem {
    /// Reads the filesystem `fd` is on; `None` when it cannot be read.
    ///
    /// ```
    /// let here = std::fs::File::open(".")?;
    /// let filesystem = stratum_runner::wipe::Filesystem::of(&here).expect("a filesystem");
    /// assert_eq!(filesystem.fsid, stratum_runner::wipe::filesystem_id(&here));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn of<Fd: AsFd>(fd: Fd) -> Option<Self> {
        let fd = fd.as_fd();
        let f_type = u64::try_from(rustix::fs::fstatfs(fd).ok()?.f_type).ok()?;
        Some(Self {
            f_type,
            fsid: filesystem_id(fd),
        })
    }
}

/// A directory of one slot's member that is kept on the host outside the
/// slot's filesystem, one per slot under a root the operator names.
///
/// A workspace worker mounts its own slot's; a wipe of the slot empties
/// them, so a slot handed to another member carries nothing of the
/// previous one's.
///
/// ```
/// use stratum_runner::wipe::MemberDir;
///
/// assert_eq!(MemberDir::MemberSkills.name(), "member-skills");
/// assert_eq!(MemberDir::Auth.target(), "/run/stratum-wipe/member/auth");
/// ```
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    clap::ValueEnum,
)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum MemberDir {
    /// Harness credentials (`--workspace-auth-root`).
    Auth,
    /// Package and build caches (`--workspace-cache-root`).
    Cache,
    /// Member-made, unreviewed skills (`--workspace-member-skills-root`).
    MemberSkills,
}

impl MemberDir {
    /// Every member directory, in the order a report lists them.
    pub const ALL: [Self; 3] = [Self::Auth, Self::Cache, Self::MemberSkills];

    /// The name in `--member-dirs` and in a report's `directories`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Auth => "auth",
            Self::Cache => "cache",
            Self::MemberSkills => "member-skills",
        }
    }

    /// Where the runner mounts the directory in a wipe or check container.
    pub const fn target(self) -> &'static str {
        match self {
            Self::Auth => "/run/stratum-wipe/member/auth",
            Self::Cache => "/run/stratum-wipe/member/cache",
            Self::MemberSkills => "/run/stratum-wipe/member/member-skills",
        }
    }
}

/// The member directories `wipe-slot` and `check-slot` act on as well as
/// the slot. With no `--member-dirs` they act on the slot alone, whatever
/// the paths say.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct MemberDirArgs {
    /// The member directories to act on, by name, separated by commas.
    /// Only a directory named here is opened.
    #[arg(long, value_enum, value_delimiter = ',')]
    pub member_dirs: Vec<MemberDir>,
    /// The credential directory, when `auth` is named.
    #[arg(long, default_value = MemberDir::Auth.target())]
    pub auth_dir: PathBuf,
    /// The cache directory, when `cache` is named.
    #[arg(long, default_value = MemberDir::Cache.target())]
    pub cache_dir: PathBuf,
    /// The member skill store, when `member-skills` is named.
    #[arg(long, default_value = MemberDir::MemberSkills.target())]
    pub member_skills_dir: PathBuf,
}

impl Default for MemberDirArgs {
    /// No directory named, and each path at its mount target: what the
    /// subcommand alone parses to.
    fn default() -> Self {
        Self {
            member_dirs: Vec::new(),
            auth_dir: MemberDir::Auth.target().into(),
            cache_dir: MemberDir::Cache.target().into(),
            member_skills_dir: MemberDir::MemberSkills.target().into(),
        }
    }
}

impl MemberDirArgs {
    /// The directories named, each once, in [`MemberDir::ALL`]'s order,
    /// with the path of each.
    fn named(&self) -> Vec<(MemberDir, &Path)> {
        MemberDir::ALL
            .into_iter()
            .filter(|dir| self.member_dirs.contains(dir))
            .map(|dir| {
                let path = match dir {
                    MemberDir::Auth => &self.auth_dir,
                    MemberDir::Cache => &self.cache_dir,
                    MemberDir::MemberSkills => &self.member_skills_dir,
                };
                (dir, path.as_path())
            })
            .collect()
    }
}

/// The paths `wipe-slot` and `check-slot` act on. The defaults are the
/// mount targets the runner gives its one-off containers, so the container
/// command is the subcommand alone, or the subcommand and `--member-dirs`.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct SlotArgs {
    /// The slot's root directory.
    #[arg(long, default_value = WORKSPACE_TARGET)]
    pub workspace_dir: PathBuf,
    /// The report file to write. It must exist already: the runner creates
    /// it and mounts it.
    #[arg(long, default_value = WIPE_REPORT_TARGET)]
    pub report: PathBuf,
    /// The member directories to act on as well.
    #[command(flatten)]
    pub member: MemberDirArgs,
}

/// What `check-slot` found in one member directory. It changed nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectoryCheck {
    /// Which directory.
    pub name: MemberDir,
    /// The entries in the directory, counted as a slot's are. `None` when
    /// it could not be read, which the runner treats as not empty.
    pub entries: Option<u64>,
    /// The permission bits of the directory itself.
    pub root_mode: u32,
    /// As [`CheckReport::root_attributes`], for the directory itself.
    pub root_attributes: Option<u64>,
    /// As [`CheckReport::root_flags`], for the directory itself.
    pub root_flags: Option<u32>,
}

impl DirectoryCheck {
    /// Returns `true` when the directory is shown to hold nothing of a
    /// previous member's: no entry, mode [`SLOT_ROOT_MODE`] exactly, and
    /// no extended attribute, ACL or inode flag its owner could set. A
    /// result that does not say reads as not empty.
    ///
    /// ```
    /// use stratum_runner::wipe::{DirectoryCheck, MemberDir};
    ///
    /// let mut found = DirectoryCheck {
    ///     name: MemberDir::Cache,
    ///     entries: Some(0),
    ///     root_mode: 0o700,
    ///     root_attributes: Some(0),
    ///     root_flags: Some(0),
    /// };
    /// assert!(found.carries_nothing());
    /// found.entries = Some(1);
    /// assert!(!found.carries_nothing());
    /// found.entries = None;
    /// assert!(!found.carries_nothing());
    /// ```
    pub fn carries_nothing(&self) -> bool {
        self.entries == Some(0)
            && self.root_mode == SLOT_ROOT_MODE
            && self.root_attributes == Some(0)
            && self.root_flags == Some(0)
    }
}

/// What `wipe-slot` did in one member directory.
///
/// [`Report::parse`] holds it to the rule a [`WipeReport`] is held to:
/// `emptied` with no blocked entry, `blocked` with at least one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectoryWipe {
    /// Which directory.
    pub name: MemberDir,
    /// How emptying it ended.
    pub outcome: WipeOutcome,
    /// The entries this run removed from it.
    pub entries_removed: u64,
    /// The entry the walk stopped at, relative to the directory; empty
    /// when `emptied`.
    pub blocked: Vec<BlockedEntry>,
}

impl DirectoryWipe {
    /// The result of a walk that emptied the directory.
    pub fn emptied(name: MemberDir, entries_removed: u64) -> Self {
        Self {
            name,
            outcome: WipeOutcome::Emptied,
            entries_removed,
            blocked: Vec::new(),
        }
    }

    /// The result of a walk that stopped at `entry`.
    pub fn blocked(name: MemberDir, entries_removed: u64, entry: BlockedEntry) -> Self {
        Self {
            name,
            outcome: WipeOutcome::Blocked,
            entries_removed,
            blocked: vec![entry],
        }
    }

    /// Whether the outcome and the blocked entries agree.
    fn is_consistent(&self) -> bool {
        match self.outcome {
            WipeOutcome::Emptied => self.blocked.is_empty(),
            WipeOutcome::Blocked => !self.blocked.is_empty(),
        }
    }
}

/// Whether every name in `names` appears once.
fn each_once(names: impl Iterator<Item = MemberDir>) -> bool {
    let mut seen = Vec::new();
    for name in names {
        if seen.contains(&name) {
            return false;
        }
        seen.push(name);
    }
    true
}

/// What `check-slot` found. It changed nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckReport {
    /// The format's version, [`REPORT_VERSION`].
    pub version: u32,
    /// The entries in the slot's root, not counting a root-level
    /// `lost+found` directory that belongs to another user. `None` when
    /// the root could not be read, which the runner treats as not empty.
    pub entries: Option<u64>,
    /// The owner of the slot's root, as the container sees it.
    pub root_uid: u32,
    /// The permission bits of the slot's root (0o700 is 448).
    pub root_mode: u32,
    /// The filesystem's type, `f_type` (ext4 is 0xEF53, 61267).
    pub f_type: u64,
    /// The filesystem's size in bytes, `f_blocks × f_frsize`.
    pub total_bytes: u64,
    /// The bytes available to the job user, `f_bavail × f_frsize`.
    pub avail_bytes: u64,
    /// The filesystem's identity, the two words of `f_fsid` as 16 hex
    /// digits; `None` when the platform does not give it.
    #[serde(default)]
    pub fsid: Option<String>,
    /// How many extended attributes the slot's root carries that its
    /// owner could have set: `user.*` names and POSIX ACLs. `None` when
    /// they could not be listed, which the runner treats as not clean.
    #[serde(default)]
    pub root_attributes: Option<u64>,
    /// The inode flags set on the slot's root that its owner could have
    /// set, as `FS_IOC_GETFLAGS` numbers them; 0 on a filesystem without
    /// inode flags. `None` when they could not be read, which the runner
    /// treats as not clean.
    #[serde(default)]
    pub root_flags: Option<u32>,
    /// What each member directory asked for holds; absent from the file
    /// when none was asked for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub directories: Vec<DirectoryCheck>,
}

impl CheckReport {
    /// Returns `true` when the slot's root is shown to carry nothing of a
    /// previous owner's: mode [`SLOT_ROOT_MODE`] exactly, no extended
    /// attribute or ACL its owner could set, and no such inode flag. A
    /// report that does not say reads as not clean.
    ///
    /// ```
    /// use stratum_runner::wipe::Report;
    ///
    /// let clean = br#"{"mode":"check","version":1,"entries":0,"root_uid":65532,"root_mode":448,"f_type":61267,"total_bytes":1,"avail_bytes":1,"root_attributes":0,"root_flags":0}"#;
    /// let Ok(Report::Check(report)) = Report::parse(clean) else { panic!("a check report") };
    /// assert!(report.root_is_clean());
    ///
    /// let silent = br#"{"mode":"check","version":1,"entries":0,"root_uid":65532,"root_mode":448,"f_type":61267,"total_bytes":1,"avail_bytes":1}"#;
    /// let Ok(Report::Check(report)) = Report::parse(silent) else { panic!("a check report") };
    /// assert!(!report.root_is_clean());
    /// ```
    pub fn root_is_clean(&self) -> bool {
        self.root_mode == SLOT_ROOT_MODE
            && self.root_attributes == Some(0)
            && self.root_flags == Some(0)
    }
}

/// How a wipe ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum WipeOutcome {
    /// Every entry is gone and the filesystem was synchronised. Only this
    /// lets the runner remove the slot's marker.
    Emptied,
    /// The wipe stopped at an entry it could not remove.
    Blocked,
}

/// What `wipe-slot` did.
///
/// [`Report::parse`] accepts `emptied` only with no blocked entry and
/// `blocked` only with at least one, so a reader never has to decide what
/// a contradictory report means.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WipeReport {
    /// The format's version, [`REPORT_VERSION`].
    pub version: u32,
    /// How the wipe ended.
    pub outcome: WipeOutcome,
    /// The entries this run removed.
    pub entries_removed: u64,
    /// The entry the wipe stopped at; empty when `emptied`.
    pub blocked: Vec<BlockedEntry>,
    /// The type of the filesystem the wipe worked on, `f_type`, read from
    /// the descriptor of the slot's root it removed everything through.
    /// `None` when the root was never opened.
    #[serde(default)]
    pub f_type: Option<u64>,
    /// That filesystem's identity, as [`CheckReport::fsid`] is written.
    /// The runner deletes a slot's marker only when this is the
    /// filesystem it sees at the slot itself.
    #[serde(default)]
    pub fsid: Option<String>,
    /// What was done in each member directory asked for; absent from the
    /// file when none was asked for. `outcome`, `entries_removed` and
    /// `blocked` above describe the slot alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub directories: Vec<DirectoryWipe>,
}

impl WipeReport {
    /// The report of a wipe that emptied the slot. It names no
    /// filesystem; see [`on`](Self::on).
    pub fn emptied(entries_removed: u64) -> Self {
        Self {
            version: REPORT_VERSION,
            outcome: WipeOutcome::Emptied,
            entries_removed,
            blocked: Vec::new(),
            f_type: None,
            fsid: None,
            directories: Vec::new(),
        }
    }

    /// The report of a wipe that stopped at `entry`. It names no
    /// filesystem; see [`on`](Self::on).
    pub fn blocked(entries_removed: u64, entry: BlockedEntry) -> Self {
        Self {
            version: REPORT_VERSION,
            outcome: WipeOutcome::Blocked,
            entries_removed,
            blocked: vec![entry],
            f_type: None,
            fsid: None,
            directories: Vec::new(),
        }
    }

    /// The same report, naming the filesystem the wipe worked on.
    ///
    /// ```
    /// use stratum_runner::wipe::{Filesystem, WipeReport};
    ///
    /// let filesystem = Filesystem { f_type: 0xEF53, fsid: Some("0123456789abcdef".to_owned()) };
    /// let report = WipeReport::emptied(3).on(filesystem);
    /// assert_eq!(report.f_type, Some(0xEF53));
    /// assert_eq!(report.fsid.as_deref(), Some("0123456789abcdef"));
    /// ```
    #[must_use]
    pub fn on(mut self, filesystem: Filesystem) -> Self {
        self.f_type = Some(filesystem.f_type);
        self.fsid = filesystem.fsid;
        self
    }
}

/// A report file's content: the `mode` member says which.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Report {
    /// Written by `check-slot`.
    Check(CheckReport),
    /// Written by `wipe-slot`.
    Wipe(WipeReport),
}

/// Why a report file's content is not a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ReportError {
    /// The file is empty: the container wrote nothing.
    #[error("the report is empty")]
    Empty,
    /// The file is longer than [`REPORT_MAX_BYTES`].
    #[error("the report is too long")]
    TooLong,
    /// The content is not a report's JSON shape, or has an unknown member.
    #[error("the report is malformed")]
    Malformed,
    /// The report's version is not [`REPORT_VERSION`].
    #[error("the report has an unknown version")]
    Version,
    /// A wipe report says `emptied` and names a blocked entry, or says
    /// `blocked` and names none, for the slot or for a member directory;
    /// or a report names one member directory twice.
    #[error("the wipe report contradicts itself")]
    Inconsistent,
}

impl Report {
    /// Returns the report as the bytes of its file.
    pub fn to_json(&self) -> Vec<u8> {
        // Every member is a number, a string, a list or a fixed name, so
        // serialisation cannot fail; an empty file reads as no report.
        serde_json::to_vec(self).unwrap_or_default()
    }

    /// Reads a report file's content.
    ///
    /// # Errors
    ///
    /// [`ReportError`] when the content is empty, longer than
    /// [`REPORT_MAX_BYTES`], not a report, of another version, or a
    /// report that contradicts itself. No error quotes the content.
    pub fn parse(bytes: &[u8]) -> Result<Self, ReportError> {
        if bytes.is_empty() {
            return Err(ReportError::Empty);
        }
        if bytes.len() > REPORT_MAX_BYTES {
            return Err(ReportError::TooLong);
        }
        let report: Self = serde_json::from_slice(bytes).map_err(|_| ReportError::Malformed)?;
        let version = match &report {
            Self::Check(check) => check.version,
            Self::Wipe(wipe) => wipe.version,
        };
        if version != REPORT_VERSION {
            return Err(ReportError::Version);
        }
        let consistent = match &report {
            Self::Check(check) => each_once(check.directories.iter().map(|found| found.name)),
            Self::Wipe(wipe) => {
                let slot = match wipe.outcome {
                    WipeOutcome::Emptied => wipe.blocked.is_empty(),
                    WipeOutcome::Blocked => !wipe.blocked.is_empty(),
                };
                slot && wipe.directories.iter().all(DirectoryWipe::is_consistent)
                    && each_once(wipe.directories.iter().map(|done| done.name))
            }
        };
        if !consistent {
            return Err(ReportError::Inconsistent);
        }
        Ok(report)
    }
}

/// Says on standard error why a subcommand wrote no report, and returns
/// the exit code of such a run.
fn no_report(subcommand: &str, why: impl Display) -> ExitCode {
    // A failed write to standard error changes nothing: the exit code is
    // the answer.
    let _ = writeln!(
        io::stderr(),
        "stratum-runner {subcommand}: no report was written: {why}"
    );
    ExitCode::from(EXIT_NO_REPORT)
}

/// The report file, open for writing before anything else is done.
#[derive(Debug)]
struct ReportFile(File);

impl ReportFile {
    /// Opens the report file the runner made. It is never created here,
    /// and a symbolic link at its name is refused.
    fn open(path: &Path) -> io::Result<Self> {
        let fd = rustix::fs::open(
            path,
            OFlags::WRONLY | OFlags::TRUNC | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(Self(File::from(fd)))
    }

    /// Writes `report` as the file's whole content.
    fn write(mut self, report: &Report) -> io::Result<()> {
        self.0.write_all(&report.to_json())?;
        // The runner reads the file as soon as the container has exited,
        // so it need not survive a crash: after one the wipe runs again.
        let _ = self.0.sync_all();
        Ok(())
    }
}

/// How many removals a `wipe-slot` stops after, from [`STOP_AFTER_ENV`].
/// Only a build with the `fake` feature has this function: the shipped
/// binary never reads the variable.
///
/// # Errors
///
/// The variable is set to something that is not a number: running the
/// whole wipe then would not be what the test asked for.
#[cfg(feature = "fake")]
fn stop_after_from_env() -> Result<Option<u64>, String> {
    let Some(value) = std::env::var_os(STOP_AFTER_ENV) else {
        return Ok(None);
    };
    value
        .to_str()
        .and_then(|text| text.parse().ok())
        .map(Some)
        .ok_or_else(|| format!("{STOP_AFTER_ENV} is not a number of removals"))
}

/// `wipe-slot` with the stop point given: `Some(n)` stops the walk once
/// `n` entries are gone (at once for 0), writes no report and returns
/// [`EXIT_STOPPED`].
fn run_wipe(args: &SlotArgs, stop_after: Option<u64>) -> ExitCode {
    // Before anything is deleted: a wipe that could not report would
    // leave the runner unable to tell what it did.
    let report = match ReportFile::open(&args.report) {
        Ok(report) => report,
        Err(err) => return no_report("wipe-slot", err),
    };
    let mut hook = |stage: walk::Stage| {
        let removed = match stage {
            walk::Stage::Opened => 0,
            walk::Stage::Removed(removed) => removed,
            // A move to the root removes nothing.
            walk::Stage::Hoisted(_) | walk::Stage::Emptied => return ControlFlow::Continue(()),
        };
        if stop_after == Some(removed) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let walked = walk::wipe(&args.workspace_dir, &mut hook);
    let outcome = match walked.end {
        walk::WalkEnd::Emptied => WipeReport::emptied(walked.removed),
        walk::WalkEnd::Blocked(entry) => WipeReport::blocked(walked.removed, entry.into()),
        walk::WalkEnd::Stopped => return ExitCode::from(EXIT_STOPPED),
    };
    // The filesystem of the root the walk opened and checked, so the
    // runner can tell that what was emptied is the slot it sees.
    let mut outcome = match walked.filesystem {
        Some(filesystem) => outcome.on(filesystem),
        None => outcome,
    };
    // After the slot, and whatever the slot's walk found: each tree stops
    // at its own first entry that cannot be removed, and the rest of what
    // the wipe was authorised to delete still goes.
    for (name, path) in args.member.named() {
        let walked = walk::wipe(path, &mut |_| ControlFlow::Continue(()));
        outcome.directories.push(match walked.end {
            walk::WalkEnd::Emptied => DirectoryWipe::emptied(name, walked.removed),
            walk::WalkEnd::Blocked(entry) => {
                DirectoryWipe::blocked(name, walked.removed, entry.into())
            }
            // The hook above never stops a walk; if one stopped, nothing
            // is known about the directory, so nothing is reported.
            walk::WalkEnd::Stopped => return ExitCode::from(EXIT_STOPPED),
        });
    }
    match report.write(&Report::Wipe(outcome)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => no_report("wipe-slot", err),
    }
}

/// `stratum-runner wipe-slot`: deletes every entry in the slot at
/// `args.workspace_dir`, then every entry in each member directory named
/// in `args.member`, and writes a [`WipeReport`] to `args.report`. A
/// member directory is emptied by the slot's own walk, under its rules:
/// it must belong to this user, a link in it is removed and never
/// followed, nothing on another mount is touched, and the directory
/// itself stays, with mode 0700 and nothing its owner could have set on
/// its inode.
///
/// Returns success whenever a report was written, whether it says
/// `emptied` or `blocked`, and [`EXIT_NO_REPORT`] only when none could be:
/// the report file is opened before anything is deleted, so a run that
/// cannot report deletes nothing. The file must exist; it is never
/// created here.
///
/// Built with the `fake` feature, and only then, it stops once the number
/// of removals in the environment variable [`STOP_AFTER_ENV`] is reached
/// and exits [`EXIT_STOPPED`] without a report, as a killed container
/// does.
pub fn wipe_main(args: &SlotArgs) -> ExitCode {
    #[cfg(feature = "fake")]
    let stop_after = match stop_after_from_env() {
        Ok(stop_after) => stop_after,
        Err(why) => return no_report("wipe-slot", why),
    };
    #[cfg(not(feature = "fake"))]
    let stop_after = None;
    run_wipe(args, stop_after)
}

/// `stratum-runner check-slot`: counts the entries of the slot at
/// `args.workspace_dir`, reads its filesystem and writes a [`CheckReport`]
/// to `args.report`, with the count of each member directory named in
/// `args.member`. It modifies nothing, and repairs no permissions: a root
/// it cannot list is reported with `entries` absent.
///
/// Returns success whenever a report was written and [`EXIT_NO_REPORT`]
/// only when none could be: the report file is missing, or the slot's
/// root or a named member directory is not a directory that can be
/// examined.
pub fn check_main(args: &SlotArgs) -> ExitCode {
    let report = match ReportFile::open(&args.report) {
        Ok(report) => report,
        Err(err) => return no_report("check-slot", err),
    };
    let mut checked = match check::check(&args.workspace_dir) {
        Ok(checked) => checked,
        Err(err) => return no_report("check-slot", err),
    };
    for (name, path) in args.member.named() {
        // A member directory that cannot be examined says nothing about
        // what it holds, as a slot's root that cannot be.
        let found = match check::check(path) {
            Ok(found) => found,
            Err(err) => return no_report("check-slot", err),
        };
        checked.directories.push(DirectoryCheck {
            name,
            entries: found.entries,
            root_mode: found.root_mode,
            root_attributes: found.root_attributes,
            root_flags: found.root_flags,
        });
    }
    match report.write(&Report::Check(checked)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => no_report("check-slot", err),
    }
}

#[cfg(test)]
mod tests {
    use stratum_work_wire::runner::BlockedEntry;

    use super::{
        reasons, CheckReport, DirectoryCheck, DirectoryWipe, MemberDir, Report, ReportError,
        WipeOutcome, WipeReport, REPORT_MAX_BYTES, REPORT_VERSION,
    };

    fn check() -> CheckReport {
        CheckReport {
            version: REPORT_VERSION,
            entries: Some(0),
            root_uid: 65532,
            root_mode: 0o700,
            f_type: 0xEF53,
            total_bytes: 1_182_793_728,
            avail_bytes: 1_077_936_128,
            fsid: Some("0123456789abcdef".to_owned()),
            root_attributes: Some(0),
            root_flags: Some(0),
            directories: Vec::new(),
        }
    }

    fn entry() -> BlockedEntry {
        BlockedEntry {
            path: "a/b".to_owned(),
            reason: reasons::MOUNT_POINT.to_owned(),
        }
    }

    #[test]
    fn e3b_29_a_check_report_round_trips_and_reads_the_plans_shape() {
        let report = Report::Check(check());
        assert_eq!(Report::parse(&report.to_json()), Ok(report), "round trip");
        // The shape in the plan, member order as written there, without
        // the filesystem identity.
        let plan = br#"{"version":1,"mode":"check","entries":0,"root_uid":65532,"root_mode":448,"f_type":61267,"total_bytes":1182793728,"avail_bytes":1077936128}"#;
        let mut expected = check();
        expected.fsid = None;
        expected.root_attributes = None;
        expected.root_flags = None;
        assert_eq!(
            Report::parse(plan),
            Ok(Report::Check(expected)),
            "the plan's shape"
        );
        // An unreadable root.
        let unreadable = br#"{"version":1,"mode":"check","entries":null,"root_uid":0,"root_mode":0,"f_type":61267,"total_bytes":1,"avail_bytes":1}"#;
        match Report::parse(unreadable) {
            Ok(Report::Check(check)) => assert_eq!(check.entries, None, "unreadable root"),
            other => panic!("expected a check report, got {other:?}"),
        }
    }

    #[test]
    fn e3b_29_a_wipe_report_round_trips_and_reads_the_plans_shapes() {
        for report in [
            Report::Wipe(WipeReport::emptied(1234)),
            Report::Wipe(WipeReport::blocked(17, entry())),
        ] {
            assert_eq!(
                Report::parse(&report.to_json()),
                Ok(report.clone()),
                "round trip of {report:?}"
            );
        }
        assert_eq!(
            Report::parse(
                br#"{"version":1,"mode":"wipe","outcome":"emptied","entries_removed":1234,"blocked":[]}"#
            ),
            Ok(Report::Wipe(WipeReport::emptied(1234))),
            "the plan's emptied shape"
        );
        assert_eq!(
            Report::parse(
                br#"{"version":1,"mode":"wipe","outcome":"blocked","entries_removed":17,"blocked":[{"path":"a/b","reason":"mount_point"}]}"#
            ),
            Ok(Report::Wipe(WipeReport::blocked(17, entry()))),
            "the plan's blocked shape"
        );
        assert_eq!(
            WipeReport::emptied(0).outcome,
            WipeOutcome::Emptied,
            "emptied"
        );
        assert_eq!(
            WipeReport::blocked(0, entry()).blocked,
            vec![entry()],
            "blocked names its entry"
        );
    }

    #[test]
    fn e3b_29_a_report_that_is_not_a_report_is_never_read_as_emptied() {
        let long = vec![b' '; REPORT_MAX_BYTES + 1];
        let cases: [(&[u8], ReportError); 13] = [
            (b"", ReportError::Empty),
            (&long, ReportError::TooLong),
            (b"not json", ReportError::Malformed),
            (b"{}", ReportError::Malformed),
            (b"[]", ReportError::Malformed),
            // A truncated file, as a killed container leaves.
            (
                br#"{"version":1,"mode":"wipe","outcome":"emptied","entries_rem"#,
                ReportError::Malformed,
            ),
            // No mode, an unknown mode, an unknown outcome.
            (
                br#"{"version":1,"outcome":"emptied","entries_removed":1,"blocked":[]}"#,
                ReportError::Malformed,
            ),
            (
                br#"{"version":1,"mode":"purge","outcome":"emptied","entries_removed":1,"blocked":[]}"#,
                ReportError::Malformed,
            ),
            (
                br#"{"version":1,"mode":"wipe","outcome":"done","entries_removed":1,"blocked":[]}"#,
                ReportError::Malformed,
            ),
            // An unknown member, and a missing one.
            (
                br#"{"version":1,"mode":"wipe","outcome":"emptied","entries_removed":1,"blocked":[],"extra":1}"#,
                ReportError::Malformed,
            ),
            (
                br#"{"version":1,"mode":"wipe","outcome":"emptied","blocked":[]}"#,
                ReportError::Malformed,
            ),
            // Another version.
            (
                br#"{"version":2,"mode":"wipe","outcome":"emptied","entries_removed":1,"blocked":[]}"#,
                ReportError::Version,
            ),
            // `emptied` that names a blocked entry.
            (
                br#"{"version":1,"mode":"wipe","outcome":"emptied","entries_removed":1,"blocked":[{"path":"a","reason":"not_owned"}]}"#,
                ReportError::Inconsistent,
            ),
        ];
        for (bytes, expected) in cases {
            assert_eq!(
                Report::parse(bytes),
                Err(expected),
                "{}",
                String::from_utf8_lossy(&bytes[..bytes.len().min(120)])
            );
        }
        assert_eq!(
            Report::parse(
                br#"{"version":1,"mode":"wipe","outcome":"blocked","entries_removed":1,"blocked":[]}"#
            ),
            Err(ReportError::Inconsistent),
            "blocked that names no entry"
        );
        assert_eq!(
            Report::parse(
                br#"{"version":1,"mode":"check","entries":0,"root_uid":1,"root_mode":448,"f_type":1,"total_bytes":1,"avail_bytes":1,"note":"x"}"#
            ),
            Err(ReportError::Malformed),
            "an unknown member in a check report"
        );
    }
    /// A report that was asked for no member directory is the file of
    /// before: these bytes were written by the runner before the member
    /// existed, so a reader that does not know it still reads them.
    #[test]
    fn a_report_without_member_directories_is_byte_for_byte_the_report_of_before() {
        assert_eq!(
            String::from_utf8(Report::Wipe(WipeReport::emptied(3)).to_json()).expect("text"),
            r#"{"mode":"wipe","version":1,"outcome":"emptied","entries_removed":3,"blocked":[],"f_type":null,"fsid":null}"#,
            "a wipe report"
        );
        assert_eq!(
            String::from_utf8(Report::Wipe(WipeReport::blocked(17, entry())).to_json())
                .expect("text"),
            r#"{"mode":"wipe","version":1,"outcome":"blocked","entries_removed":17,"blocked":[{"path":"a/b","reason":"mount_point"}],"f_type":null,"fsid":null}"#,
            "a blocked wipe report"
        );
        assert_eq!(
            String::from_utf8(Report::Check(check()).to_json()).expect("text"),
            r#"{"mode":"check","version":1,"entries":0,"root_uid":65532,"root_mode":448,"f_type":61267,"total_bytes":1182793728,"avail_bytes":1077936128,"fsid":"0123456789abcdef","root_attributes":0,"root_flags":0}"#,
            "a check report"
        );
    }

    #[test]
    fn a_report_with_member_directories_round_trips_and_reads_the_documented_shape() {
        let mut wipe = WipeReport::emptied(3);
        wipe.directories = vec![
            DirectoryWipe::emptied(MemberDir::Auth, 7),
            DirectoryWipe::blocked(
                MemberDir::Cache,
                2,
                BlockedEntry {
                    path: "a/b".to_owned(),
                    reason: reasons::NOT_OWNED.to_owned(),
                },
            ),
        ];
        let mut checked = check();
        checked.directories = vec![DirectoryCheck {
            name: MemberDir::MemberSkills,
            entries: Some(4),
            root_mode: 0o700,
            root_attributes: Some(0),
            root_flags: Some(0),
        }];
        for report in [Report::Wipe(wipe.clone()), Report::Check(checked)] {
            assert_eq!(
                Report::parse(&report.to_json()),
                Ok(report.clone()),
                "round trip of {report:?}"
            );
        }
        // The shape in the module's documentation. The slot's own outcome
        // is `emptied` while a directory's is `blocked`: the two are told
        // apart, and the runner frees the slot on neither alone.
        assert_eq!(
            Report::parse(
                br#"{"mode":"wipe","version":1,"outcome":"emptied","entries_removed":3,"blocked":[],"directories":[{"name":"auth","outcome":"emptied","entries_removed":7,"blocked":[]},{"name":"cache","outcome":"blocked","entries_removed":2,"blocked":[{"path":"a/b","reason":"not_owned"}]}]}"#
            ),
            Ok(Report::Wipe(wipe)),
            "the documented wipe shape"
        );
        match Report::parse(
            br#"{"mode":"check","version":1,"entries":0,"root_uid":65532,"root_mode":448,"f_type":61267,"total_bytes":1,"avail_bytes":1,"directories":[{"name":"member-skills","entries":null,"root_mode":448,"root_attributes":null,"root_flags":null}]}"#,
        ) {
            Ok(Report::Check(report)) => {
                assert_eq!(report.directories.len(), 1, "one directory");
                assert_eq!(report.directories[0].name, MemberDir::MemberSkills);
                assert!(
                    !report.directories[0].carries_nothing(),
                    "a directory that could not be read is not shown empty"
                );
            }
            other => panic!("expected a check report, got {other:?}"),
        }
    }

    #[test]
    fn a_report_whose_member_directories_do_not_hold_together_is_never_read() {
        let cases: [(&[u8], ReportError, &str); 6] = [
            (
                br#"{"mode":"wipe","version":1,"outcome":"emptied","entries_removed":1,"blocked":[],"directories":[{"name":"auth","outcome":"emptied","entries_removed":1,"blocked":[{"path":"a","reason":"not_owned"}]}]}"#,
                ReportError::Inconsistent,
                "a directory emptied that names a blocked entry",
            ),
            (
                br#"{"mode":"wipe","version":1,"outcome":"emptied","entries_removed":1,"blocked":[],"directories":[{"name":"auth","outcome":"blocked","entries_removed":1,"blocked":[]}]}"#,
                ReportError::Inconsistent,
                "a directory blocked that names no entry",
            ),
            (
                br#"{"mode":"wipe","version":1,"outcome":"emptied","entries_removed":1,"blocked":[],"directories":[{"name":"auth","outcome":"emptied","entries_removed":1,"blocked":[]},{"name":"auth","outcome":"emptied","entries_removed":0,"blocked":[]}]}"#,
                ReportError::Inconsistent,
                "one directory twice in a wipe report",
            ),
            (
                br#"{"mode":"check","version":1,"entries":0,"root_uid":1,"root_mode":448,"f_type":1,"total_bytes":1,"avail_bytes":1,"directories":[{"name":"cache","entries":0,"root_mode":448,"root_attributes":0,"root_flags":0},{"name":"cache","entries":9,"root_mode":448,"root_attributes":0,"root_flags":0}]}"#,
                ReportError::Inconsistent,
                "one directory twice in a check report",
            ),
            (
                br#"{"mode":"wipe","version":1,"outcome":"emptied","entries_removed":1,"blocked":[],"directories":[{"name":"home","outcome":"emptied","entries_removed":1,"blocked":[]}]}"#,
                ReportError::Malformed,
                "a directory the runner has no name for",
            ),
            (
                br#"{"mode":"wipe","version":1,"outcome":"emptied","entries_removed":1,"blocked":[],"directories":[{"name":"auth","outcome":"emptied","entries_removed":1,"blocked":[],"extra":1}]}"#,
                ReportError::Malformed,
                "an unknown member in a directory's result",
            ),
        ];
        for (bytes, expected, what) in cases {
            assert_eq!(Report::parse(bytes), Err(expected), "{what}");
        }
    }
}
