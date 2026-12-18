//! Host project directories bound into one member's workspace worker (D17).
//!
//! The host operator lists, in a file only they write, host directories to
//! bind into a named member's `workspace/1` container. The runner reads the
//! file once at start ([`ProjectMounts::load`]) and refuses to start on any
//! fault, naming the entry; it never runs with part of a file. Which host
//! paths a workspace sees is a host decision: nothing in node policy, the
//! admin API or a member's request reaches this file.
//!
//! ```toml
//! version = 1
//!
//! [[mount]]
//! member = "did:nostr:<64 lower-case hex>"
//! source = "/srv/projects/example"
//! # destination = "/srv/projects/example"   (the default: the source)
//! # mode = "ro"                              (the default; or "rw")
//! ```
//!
//! An entry is applied only when that member's workspace worker is created
//! ([`ProjectMounts::bind_mounts`], used by
//! [`crate::profile::workspace_spec`] through
//! [`crate::profile::WorkspaceSockets`]): never in a job, a wipe or check
//! container, or another member's workspace. Each becomes one bind, private
//! and non-recursive ([`BindOptions::PrivateNonRecursive`]), read-only
//! unless the entry says `rw`.
//!
//! The runner runs in a container and cannot see host paths, so at start
//! it checks the form of each path and its relation to the paths it knows
//! of. Whether a source exists, is a directory, has no symbolic link in any
//! component and is its own canonical path is checked by
//! [`ProjectMounts::check_sources`], which `stratum-runner
//! check-project-mounts` runs on the host.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::Path;

use serde::Deserialize;
use stratum_node_core::DidNostr;

use crate::backend::{BindMount, BindOptions};

/// The most a project mounts file may hold. A list of a few dozen entries
/// is a few KiB; the cap only bounds what a mistaken path makes the runner
/// read.
pub const MAX_FILE_BYTES: u64 = 64 * 1024;

/// The most entries one member may have. Every entry is a mount in that
/// member's workspace; the bound keeps a typing slip from adding hundreds.
pub const MAX_PER_MEMBER: usize = 32;

/// Limit applied to version 1 files without an operator override.
pub const DEFAULT_PER_MEMBER: usize = 16;

/// The one file version this runner reads.
pub const FILE_VERSION: u32 = 1;

/// Host trees a source may not lie under: the kernel's views, the host's
/// configuration and system software, and the places container engines and
/// runtimes keep their state (`/var`, `/run`).
pub const SOURCE_SYSTEM_ROOTS: [&str; 17] = [
    "/proc", "/sys", "/dev", "/run", "/etc", "/boot", "/root", "/usr", "/bin", "/sbin", "/lib",
    "/lib32", "/lib64", "/libx32", "/var", "/opt", "/tmp",
];

/// Destinations a project mount may not equal, lie under or contain: the
/// slot, the worker's tmpfs mounts, every fixed mount's target and the
/// image's system directories.
pub const RESERVED_DESTINATIONS: [&str; 20] = [
    "/workspace",
    "/tmp",
    "/home/stratum",
    "/cache",
    "/run",
    "/etc",
    "/proc",
    "/sys",
    "/dev",
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib32",
    "/lib64",
    "/libx32",
    "/var",
    "/opt",
    "/boot",
    "/root",
];

/// Whether a project mount is read-only or read-write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
#[non_exhaustive]
pub enum ProjectMode {
    /// `ro`, the default: the bind is mounted read-only.
    #[default]
    ReadOnly,
    /// `rw`: the member may write.
    ReadWrite,
}

impl ProjectMode {
    /// The file's spelling: `ro` or `rw`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "ro",
            Self::ReadWrite => "rw",
        }
    }
}

impl fmt::Display for ProjectMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One checked entry: a host directory, where it appears in the workspace,
/// and its mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectMount {
    member: DidNostr,
    source: String,
    destination: String,
    mode: ProjectMode,
}

impl ProjectMount {
    /// The member whose workspace gets this mount.
    pub fn member(&self) -> &DidNostr {
        &self.member
    }

    /// The host directory, as the tenant daemon resolves it.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The path in the workspace.
    pub fn destination(&self) -> &str {
        &self.destination
    }

    /// Read-only or read-write.
    pub fn mode(&self) -> ProjectMode {
        self.mode
    }

    /// The bind mount a workspace worker gets for this entry.
    pub fn bind_mount(&self) -> BindMount {
        BindMount {
            source: self.source.clone(),
            target: self.destination.clone(),
            read_only: self.mode == ProjectMode::ReadOnly,
            options: BindOptions::PrivateNonRecursive,
        }
    }
}

/// A host path the runner is configured with, which no source may equal,
/// lie under or contain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtectedPath {
    what: &'static str,
    path: String,
}

impl ProtectedPath {
    /// Names `path` (absolute; a trailing `/` is ignored) as `what`, the
    /// flag or role it has, for messages.
    pub fn new(what: &'static str, path: &str) -> Self {
        let trimmed = path.trim_end_matches('/');
        Self {
            what,
            path: if trimmed.is_empty() {
                "/".to_owned()
            } else {
                trimmed.to_owned()
            },
        }
    }

    /// The path, without a trailing `/`.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// What the path is, for messages.
    pub fn what(&self) -> &'static str {
        self.what
    }
}

/// The file's own host path and its directory, which no source may equal,
/// lie under or contain: through a writable bind of either, a member could
/// rewrite the list the next start reads.
///
/// ```
/// use stratum_runner::projects::file_protected;
///
/// let paths = file_protected("/srv/stratum/project-mounts.toml");
/// let paths: Vec<&str> = paths.iter().map(|p| p.path()).collect();
/// assert_eq!(paths, ["/srv/stratum/project-mounts.toml", "/srv/stratum"]);
/// ```
pub fn file_protected(host_file: &str) -> Vec<ProtectedPath> {
    let mut paths = vec![ProtectedPath::new("the project mounts file", host_file)];
    if let Some(parent) = Path::new(host_file.trim_end_matches('/')).parent() {
        let parent = parent.to_string_lossy();
        if parent.len() > 1 {
            paths.push(ProtectedPath::new(
                "the directory of the project mounts file",
                &parent,
            ));
        }
    }
    paths
}

/// The tenant daemon's data root, as its info call reports it
/// (`DockerRootDir`), as a protected path. Nothing for no answer, an empty
/// one, `/` or a relative path: none of these names a data root to keep
/// sources clear of, and `/` would refuse every source.
///
/// A data root at a rootless daemon's default place,
/// `<home>/.local/share/docker`, also names the tenant user's home, which
/// is protected too: an `rw` source in it (`~/bin`, `~/.bashrc` through
/// its parent) runs code as the tenant user, who controls the daemon. This
/// is a heuristic, the runner's only view of the home; a data root moved
/// elsewhere protects no home here, and the host check's `--tenant-home`
/// is the reliable route.
///
/// ```
/// use stratum_runner::projects::data_root_protected;
///
/// assert_eq!(data_root_protected(Some("/srv/docker"))[0].path(), "/srv/docker");
/// assert!(data_root_protected(Some("/")).is_empty());
/// let rootless = data_root_protected(Some("/srv/tenant/.local/share/docker"));
/// assert_eq!(rootless[1].path(), "/srv/tenant");
/// ```
pub fn data_root_protected(root: Option<&str>) -> Vec<ProtectedPath> {
    let Some(root) = root.map(|root| root.trim_end_matches('/')) else {
        return Vec::new();
    };
    if !root.starts_with('/') {
        return Vec::new();
    }
    let mut paths = vec![ProtectedPath::new("the tenant daemon's data root", root)];
    if let Some(home) = root.strip_suffix(ROOTLESS_DATA_ROOT) {
        if home.len() > 1 && home.starts_with('/') {
            paths.push(ProtectedPath::new("the tenant user's home", home));
        }
    }
    paths
}

/// Where a rootless daemon keeps its data, under its user's home, unless
/// told otherwise.
const ROOTLESS_DATA_ROOT: &str = "/.local/share/docker";

/// The tenant user's home, as the host check is given it
/// (`--tenant-home`), as a protected path: an `rw` source in it runs code
/// as the tenant user, who controls the tenant daemon. Nothing for a path
/// that is not absolute, or `/`.
///
/// ```
/// use stratum_runner::projects::tenant_home_protected;
///
/// assert_eq!(tenant_home_protected("/srv/tenant")[0].path(), "/srv/tenant");
/// assert!(tenant_home_protected("").is_empty());
/// ```
pub fn tenant_home_protected(home: &str) -> Vec<ProtectedPath> {
    let home = home.trim_end_matches('/');
    if home.starts_with('/') {
        vec![ProtectedPath::new("the tenant user's home", home)]
    } else {
        Vec::new()
    }
}

/// The host daemon's configuration file, read by the host check for its
/// `data-root`.
pub const HOST_DAEMON_JSON: &str = "/etc/docker/daemon.json";

/// The `data-root` of a Docker daemon configuration file's text, if it
/// names one.
///
/// ```
/// use stratum_runner::projects::daemon_json_data_root;
///
/// assert_eq!(
///     daemon_json_data_root(r#"{"data-root": "/srv/docker"}"#).as_deref(),
///     Some("/srv/docker")
/// );
/// assert_eq!(daemon_json_data_root("{}"), None);
/// ```
pub fn daemon_json_data_root(text: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    value.get("data-root")?.as_str().map(str::to_owned)
}

/// The host daemons' state the host check keeps sources clear of: the
/// default Docker and containerd roots, named explicitly although `/var`
/// covers them, and the `data-root` of [`HOST_DAEMON_JSON`] if it sets
/// one. The tenant daemon's own root is the runner's to protect
/// ([`data_root_protected`]): only that daemon can report it.
pub fn host_daemon_protected() -> Vec<ProtectedPath> {
    let mut paths = vec![
        ProtectedPath::new("the default Docker data root", "/var/lib/docker"),
        ProtectedPath::new("the default containerd root", "/var/lib/containerd"),
    ];
    if let Some(root) = std::fs::read_to_string(HOST_DAEMON_JSON)
        .ok()
        .as_deref()
        .and_then(daemon_json_data_root)
    {
        if root.starts_with('/') && !root.trim_end_matches('/').is_empty() {
            paths.push(ProtectedPath::new(
                "the data-root of /etc/docker/daemon.json",
                &root,
            ));
        }
    }
    paths
}

/// Why a project mounts file is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Problem {
    /// The file could not be read.
    #[error("cannot be read ({0})")]
    Unreadable(String),
    /// The file is a symbolic link.
    #[error("is a symlink; name the file itself")]
    Symlink,
    /// The file is not a regular file.
    #[error("is not a regular file")]
    NotRegular,
    /// The file is over [`MAX_FILE_BYTES`].
    #[error("is {0} bytes, over the 64 KiB limit")]
    TooLarge(u64),
    /// The file is writable by group or others.
    #[error("is writable by group or others; run chmod go-w on it")]
    Writable,
    /// The file is not owned by root: on the host, any uid but 0; in the
    /// runner, a uid host root cannot show as ([`check_seen_owner`]).
    #[error("is owned by uid {0}, which is not root as this process sees it")]
    NotRootOwned(u32),
    /// An ancestor directory of the file is not owned by root, or is
    /// writable by group or others (checked on the host only).
    #[error("has the ancestor directory {0}, which is not root's alone to write")]
    AncestorNotRootOnly(String),
    /// The file is not UTF-8.
    #[error("is not UTF-8")]
    NotUtf8,
    /// The file is not valid TOML of the expected shape (an unknown key, a
    /// missing member, a wrong type).
    #[error("{0}")]
    Syntax(String),
    /// `version` is not [`FILE_VERSION`].
    #[error("version {0} is not supported; this runner reads version 1")]
    Version(i64),
    /// `member` is not `did:nostr:` and 64 lower-case hex digits.
    #[error("member must be did:nostr: and 64 lower-case hex digits")]
    Member,
    /// `mode` is neither `ro` nor `rw`.
    #[error("mode {0:?} is neither \"ro\" nor \"rw\"")]
    Mode(String),
    /// The configured per-member bound is outside the supported range.
    #[error("max_per_member must be between 1 and {MAX_PER_MEMBER}")]
    InvalidLimit,
    /// A member exceeds the operator's configured limit.
    #[error("the member has more than {0} entries")]
    TooMany(usize),
    /// The source is not an absolute, normalised path.
    #[error("source {0}")]
    SourceForm(&'static str),
    /// The source has a single component.
    #[error("source has a single component; name a directory below the top level")]
    SourceTopLevel,
    /// The source is a home directory itself.
    #[error("source is a home directory itself; name a directory within it")]
    SourceHome,
    /// The source lies under a host system tree.
    #[error("source lies under {0}, a host system directory")]
    SourceSystem(&'static str),
    /// A component of the source begins with `.`.
    #[error("source has a component that begins with \".\"")]
    SourceHidden,
    /// The source equals, lies under or contains a path the runner uses.
    #[error("source {relation} {path} ({what}), which the runner uses")]
    SourceProtected {
        /// `is`, `lies under` or `contains`.
        relation: &'static str,
        /// The protected path.
        path: String,
        /// What it is.
        what: &'static str,
    },
    /// The destination is not an absolute, normalised path.
    #[error("destination {0}")]
    DestinationForm(&'static str),
    /// The destination equals, lies under or contains a reserved path.
    #[error("destination {relation} {path}, which the workspace reserves")]
    DestinationReserved {
        /// `is`, `lies under` or `contains`.
        relation: &'static str,
        /// The reserved path.
        path: &'static str,
    },
    /// Another entry of the member has the same destination.
    #[error("destination is also entry {0}'s")]
    DuplicateDestination(usize),
    /// The destination lies under or contains another entry's of the member.
    #[error("destination is nested with entry {0}'s")]
    NestedDestination(usize),
    /// Another entry of the member has the same source.
    #[error("source is also entry {0}'s for the same member")]
    DuplicateSource(usize),
    /// The source lies under or contains another entry's source.
    #[error("source is nested with entry {0}'s source")]
    NestedSource(usize),
    /// Another member's entry has the same source, and one of the two is
    /// `rw`.
    #[error(
        "source is also entry {0}'s, of another member, and one of the two is rw; \
         a writable checkout is one member's"
    )]
    SharedReadWrite(usize),
    /// A component of the source does not exist (host check).
    #[error("source component {0} does not exist")]
    Missing(String),
    /// A component of the source could not be examined (host check).
    #[error("source component {path} cannot be examined ({error})")]
    Unexaminable {
        /// The component.
        path: String,
        /// The error kind.
        error: String,
    },
    /// A component of the source is a symbolic link (host check).
    #[error("source component {0} is a symlink")]
    SymlinkComponent(String),
    /// The source is not a directory (host check).
    #[error("source is not a directory")]
    NotDirectory,
    /// The source is not its own canonical path (host check).
    #[error("source resolves to {0}")]
    NotCanonical(String),
}

/// One refusal of a project mounts file: the file, the entry if the fault
/// is in one, and the [`Problem`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectMountsError(Box<ErrorDetail>);

/// What a [`ProjectMountsError`] holds, boxed so the error stays small.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ErrorDetail {
    file: String,
    entry: Option<EntryRef>,
    problem: Problem,
}

/// Which entry a refusal concerns, as the operator wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct EntryRef {
    /// From 1, in file order.
    number: usize,
    /// The member, shortened, or as written if malformed.
    member: String,
    /// The source, as written.
    source: String,
}

impl ProjectMountsError {
    fn new(detail: ErrorDetail) -> Self {
        Self(Box::new(detail))
    }

    /// What is wrong.
    pub fn problem(&self) -> &Problem {
        &self.0.problem
    }

    /// The entry's number, from 1, if the fault is in one entry.
    pub fn entry(&self) -> Option<usize> {
        self.0.entry.as_ref().map(|entry| entry.number)
    }
}

impl fmt::Display for ProjectMountsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "project mounts file {}: ", self.0.file)?;
        if let Some(entry) = &self.0.entry {
            write!(
                f,
                "entry {} (member {}, source {:?}): ",
                entry.number, entry.member, entry.source
            )?;
        }
        write!(f, "{}", self.0.problem)
    }
}

impl std::error::Error for ProjectMountsError {}

/// The file as written. Unknown keys are refused at every level.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    version: i64,
    max_per_member: Option<usize>,
    #[serde(default, rename = "mount")]
    mounts: Vec<RawEntry>,
}

/// One `[[mount]]` table as written.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    member: String,
    source: String,
    destination: Option<String>,
    mode: Option<String>,
}

/// The checked project mounts of every member. Built only by
/// [`ProjectMounts::parse`] or [`ProjectMounts::load`], so every entry has
/// passed every check; [`ProjectMounts::default`] has none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectMounts {
    file: String,
    entries: Vec<ProjectMount>,
}

impl ProjectMounts {
    /// Reads and checks the file at `path`, as the runner sees it.
    ///
    /// The file must be a regular file (a symbolic link is refused where
    /// the runner examines the path directly; through a bind mount it sees
    /// the target), at most [`MAX_FILE_BYTES`], not writable by group or
    /// others, and UTF-8. Then [`ProjectMounts::parse`].
    ///
    /// # Errors
    ///
    /// The first fault, naming the file and, for a fault in one entry, that
    /// entry.
    pub fn load(path: &Path, protected: &[ProtectedPath]) -> Result<Self, ProjectMountsError> {
        let file = path.display().to_string();
        let text = read_file(path).map_err(|problem| {
            ProjectMountsError::new(ErrorDetail {
                file: file.clone(),
                entry: None,
                problem,
            })
        })?;
        Self::parse(&text, &file, protected)
    }

    /// Checks the text of a project mounts file; `file` names it in
    /// messages. `protected` lists the host paths the runner is configured
    /// with, which no source may equal, lie under or contain.
    ///
    /// # Errors
    ///
    /// The first fault, in file order: the file's shape, then each entry's
    /// own fields, then its relation to earlier entries.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_runner::projects::{ProjectMode, ProjectMounts};
    ///
    /// # let member = "did:nostr:c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5";
    /// let text = format!(r#"
    ///     version = 1
    ///     [[mount]]
    ///     member = "{member}"
    ///     source = "/srv/projects/example"
    /// "#);
    /// let mounts = ProjectMounts::parse(&text, "example.toml", &[])?;
    /// let entry = &mounts.entries()[0];
    /// assert_eq!(entry.destination(), "/srv/projects/example");
    /// assert_eq!(entry.mode(), ProjectMode::ReadOnly);
    ///
    /// let refused = ProjectMounts::parse(&text.replace("/srv/projects", "/etc"), "example.toml", &[]);
    /// assert!(refused.is_err());
    /// # Ok::<(), stratum_runner::projects::ProjectMountsError>(())
    /// ```
    pub fn parse(
        text: &str,
        file: &str,
        protected: &[ProtectedPath],
    ) -> Result<Self, ProjectMountsError> {
        let whole = |problem| {
            ProjectMountsError::new(ErrorDetail {
                file: file.to_owned(),
                entry: None,
                problem,
            })
        };
        let raw: RawFile =
            toml::from_str(text).map_err(|err| whole(Problem::Syntax(err.message().to_owned())))?;
        if raw.version != i64::from(FILE_VERSION) {
            return Err(whole(Problem::Version(raw.version)));
        }
        let limit = raw.max_per_member.unwrap_or(DEFAULT_PER_MEMBER);
        if !(1..=MAX_PER_MEMBER).contains(&limit) {
            return Err(whole(Problem::InvalidLimit));
        }
        let mut entries: Vec<ProjectMount> = Vec::with_capacity(raw.mounts.len());
        let mut counts: BTreeMap<DidNostr, usize> = BTreeMap::new();
        for (index, entry) in raw.mounts.iter().enumerate() {
            let at = |problem| {
                ProjectMountsError::new(ErrorDetail {
                    file: file.to_owned(),
                    entry: Some(EntryRef {
                        number: index + 1,
                        member: shown_member(&entry.member),
                        source: entry.source.clone(),
                    }),
                    problem,
                })
            };
            let checked = check_entry(entry, protected).map_err(at)?;
            let count = counts.entry(checked.member).or_default();
            *count += 1;
            if *count > limit {
                return Err(at(Problem::TooMany(limit)));
            }
            check_against(&checked, &entries).map_err(at)?;
            entries.push(checked);
        }
        Ok(Self {
            file: file.to_owned(),
            entries,
        })
    }

    /// Every entry, in file order.
    pub fn entries(&self) -> &[ProjectMount] {
        &self.entries
    }

    /// The number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether there are no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The number of members with at least one entry.
    pub fn member_count(&self) -> usize {
        let mut members: Vec<&DidNostr> = self.entries.iter().map(ProjectMount::member).collect();
        members.sort();
        members.dedup();
        members.len()
    }

    /// The bind mounts of `member`'s workspace worker, in file order; empty
    /// for a member with no entry.
    pub fn bind_mounts(&self, member: &DidNostr) -> Vec<BindMount> {
        self.entries
            .iter()
            .filter(|entry| entry.member == *member)
            .map(ProjectMount::bind_mount)
            .collect()
    }

    /// Checks each source against `protected`, as [`ProjectMounts::parse`]
    /// does: for paths learnt after the file was read, such as the tenant
    /// daemon's data root.
    ///
    /// # Errors
    ///
    /// The first entry whose source equals, lies under or contains one of
    /// `protected`.
    pub fn check_protected(&self, protected: &[ProtectedPath]) -> Result<(), ProjectMountsError> {
        for (index, entry) in self.entries.iter().enumerate() {
            check_protected_source(&entry.source, protected).map_err(|problem| {
                ProjectMountsError::new(ErrorDetail {
                    file: self.file.clone(),
                    entry: Some(EntryRef {
                        number: index + 1,
                        member: shown_member_did(&entry.member),
                        source: entry.source.clone(),
                    }),
                    problem,
                })
            })?;
        }
        Ok(())
    }

    /// Checks each source on the filesystem this process sees, which must
    /// be the host's: every component exists and is not a symbolic link,
    /// the source is a directory, and it is its own canonical path.
    ///
    /// # Errors
    ///
    /// The first fault, naming the entry.
    pub fn check_sources(&self) -> Result<(), ProjectMountsError> {
        for (index, entry) in self.entries.iter().enumerate() {
            check_source_on_disk(&entry.source).map_err(|problem| {
                ProjectMountsError::new(ErrorDetail {
                    file: self.file.clone(),
                    entry: Some(EntryRef {
                        number: index + 1,
                        member: shown_member_did(&entry.member),
                        source: entry.source.clone(),
                    }),
                    problem,
                })
            })?;
        }
        Ok(())
    }
}

/// Reads the file after checking its metadata.
fn read_file(path: &Path) -> Result<String, Problem> {
    let meta = std::fs::symlink_metadata(path).map_err(|err| io_problem(&err))?;
    if meta.file_type().is_symlink() {
        return Err(Problem::Symlink);
    }
    if !meta.is_file() {
        return Err(Problem::NotRegular);
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(Problem::TooLarge(meta.len()));
    }
    if meta.permissions().mode() & 0o022 != 0 {
        return Err(Problem::Writable);
    }
    let bytes = std::fs::read(path).map_err(|err| io_problem(&err))?;
    // The length was checked before the read; a file grown since is refused.
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_FILE_BYTES {
        return Err(Problem::TooLarge(
            u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        ));
    }
    String::from_utf8(bytes).map_err(|_| Problem::NotUtf8)
}

/// Refuses a file not owned by root. Only meaningful on the host: through a
/// rootless bind mount, root's files show as the overflow uid.
///
/// # Errors
///
/// [`Problem::NotRootOwned`], or the file cannot be examined.
pub fn check_root_owned(path: &Path) -> Result<(), ProjectMountsError> {
    let refuse = |problem| {
        ProjectMountsError::new(ErrorDetail {
            file: path.display().to_string(),
            entry: None,
            problem,
        })
    };
    let meta = std::fs::symlink_metadata(path).map_err(|err| refuse(io_problem(&err)))?;
    if meta.uid() != 0 {
        return Err(refuse(Problem::NotRootOwned(meta.uid())));
    }
    Ok(())
}

/// Whether a file owned by `uid`, as this process sees it, may be host
/// root's. `uid_map` is the text of `/proc/self/uid_map`; `overflow_uid`
/// that of `/proc/sys/kernel/overflowuid`, the uid an unmapped owner shows
/// as.
///
/// - **No user namespace** (exactly the identity map): only uid 0, which
///   is root.
/// - **In a user namespace**, as under a rootless daemon, or when the map
///   is empty because it could not be read: only the overflow uid. Host
///   root is never mapped there, so its files show as the overflow uid.
///   Uid 0 there is the tenant user, and any other uid a subordinate uid a
///   container (a member's workspace among them) may run as.
///
/// This cannot tell host root from another unmapped host user, and the
/// overflow uid from a subordinate uid mapped at the same number: the host
/// check ([`check_root_owned`]) is the authority.
///
/// # Errors
///
/// [`Problem::NotRootOwned`].
///
/// # Examples
///
/// ```
/// use stratum_runner::projects::check_seen_owner;
///
/// let rootless = "0 1000 1\n1 100000 65536\n";
/// assert!(check_seen_owner(65534, rootless, 65534).is_ok());
/// assert!(check_seen_owner(0, rootless, 65534).is_err());
/// assert!(check_seen_owner(0, "0 0 4294967295\n", 65534).is_ok());
/// // An unreadable map, read as empty, never accepts uid 0.
/// assert!(check_seen_owner(0, "", 65534).is_err());
/// ```
pub fn check_seen_owner(uid: u32, uid_map: &str, overflow_uid: u32) -> Result<(), Problem> {
    let accepted = if is_identity_map(uid_map) {
        0
    } else {
        overflow_uid
    };
    if uid == accepted {
        Ok(())
    } else {
        Err(Problem::NotRootOwned(uid))
    }
}

/// Whether `uid_map` maps every uid to itself: no user namespace. An
/// empty map (one that could not be read) is not the identity map, so it
/// fails closed to the stricter rule.
fn is_identity_map(uid_map: &str) -> bool {
    let lines: Vec<Vec<&str>> = uid_map
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .filter(|fields| !fields.is_empty())
        .collect();
    match lines.as_slice() {
        [only] => only.as_slice() == ["0", "0", "4294967295"],
        _ => false,
    }
}

/// [`check_seen_owner`] for the file at `path`, as this process sees it.
///
/// # Errors
///
/// [`Problem::NotRootOwned`], or the file cannot be examined.
pub fn check_file_seen_owner(
    path: &Path,
    uid_map: &str,
    overflow_uid: u32,
) -> Result<(), ProjectMountsError> {
    let refuse = |problem| {
        ProjectMountsError::new(ErrorDetail {
            file: path.display().to_string(),
            entry: None,
            problem,
        })
    };
    let meta = std::fs::metadata(path).map_err(|err| refuse(io_problem(&err)))?;
    check_seen_owner(meta.uid(), uid_map, overflow_uid).map_err(refuse)
}

/// Refuses a file with an ancestor directory that is not root's, or is
/// writable by group or others: whoever can write a directory on the path
/// can replace the file. Both the path as given and its canonical path are
/// walked, so a link on the way is no way round. Only meaningful on the
/// host.
///
/// # Errors
///
/// [`Problem::AncestorNotRootOnly`] naming the first such directory, or a
/// directory cannot be examined.
pub fn check_ancestors(path: &Path) -> Result<(), ProjectMountsError> {
    let refuse = |problem| {
        ProjectMountsError::new(ErrorDetail {
            file: path.display().to_string(),
            entry: None,
            problem,
        })
    };
    let canonical = std::fs::canonicalize(path).map_err(|err| refuse(io_problem(&err)))?;
    for dir in path
        .ancestors()
        .skip(1)
        .chain(canonical.ancestors().skip(1))
    {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let meta = std::fs::metadata(dir).map_err(|err| refuse(io_problem(&err)))?;
        if meta.uid() != 0 || meta.permissions().mode() & 0o022 != 0 {
            return Err(refuse(Problem::AncestorNotRootOnly(
                dir.display().to_string(),
            )));
        }
    }
    Ok(())
}

fn io_problem(err: &io::Error) -> Problem {
    Problem::Unreadable(err.kind().to_string())
}

/// A member as a message shows it: `did:nostr:` and the first 16 hex digits
/// when well formed, else what was written, escaped and cut to 80 bytes.
fn shown_member(text: &str) -> String {
    if let Ok(did) = text.parse::<DidNostr>() {
        shown_member_did(&did)
    } else {
        let cut: String = text.chars().take(80).collect();
        format!("{cut:?}")
    }
}

fn shown_member_did(did: &DidNostr) -> String {
    format!("did:nostr:{}…", &did.to_hex()[..16])
}

/// Checks one entry's own fields.
fn check_entry(entry: &RawEntry, protected: &[ProtectedPath]) -> Result<ProjectMount, Problem> {
    let member: DidNostr = entry.member.parse().map_err(|_| Problem::Member)?;
    let mode = match entry.mode.as_deref() {
        None | Some("ro") => ProjectMode::ReadOnly,
        Some("rw") => ProjectMode::ReadWrite,
        Some(other) => return Err(Problem::Mode(other.to_owned())),
    };
    check_source(&entry.source, protected)?;
    let destination = entry
        .destination
        .clone()
        .unwrap_or_else(|| entry.source.clone());
    check_destination(&destination)?;
    Ok(ProjectMount {
        member,
        source: entry.source.clone(),
        destination,
        mode,
    })
}

/// Checks that `path` is absolute and normalised, and returns its
/// components.
fn path_form(path: &str) -> Result<Vec<&str>, &'static str> {
    if path.is_empty() {
        return Err("is empty");
    }
    if !path.starts_with('/') {
        return Err("is not absolute");
    }
    if path == "/" {
        return Err("is the root directory");
    }
    if path.chars().any(char::is_control) {
        return Err("contains a control character");
    }
    if path.ends_with('/') {
        return Err("ends with /");
    }
    let components: Vec<&str> = path[1..].split('/').collect();
    for component in &components {
        match *component {
            "" => return Err("has an empty component"),
            "." | ".." => return Err("has a . or .. component"),
            _ => {}
        }
    }
    Ok(components)
}

/// Whether `path` is `root` or lies under it. Both are normalised.
fn within(path: &str, root: &str) -> bool {
    root == "/"
        || path == root
        || (path.len() > root.len()
            && path.starts_with(root)
            && path.as_bytes()[root.len()] == b'/')
}

/// How `path` relates to `other`: `is`, `lies under`, `contains`, or none.
fn relation(path: &str, other: &str) -> Option<&'static str> {
    if path == other {
        Some("is")
    } else if within(path, other) {
        Some("lies under")
    } else if within(other, path) {
        Some("contains")
    } else {
        None
    }
}

fn check_source(source: &str, protected: &[ProtectedPath]) -> Result<(), Problem> {
    let components = path_form(source).map_err(Problem::SourceForm)?;
    if components.len() < 2 {
        return Err(Problem::SourceTopLevel);
    }
    if components.len() == 2 && components[0] == "home" {
        return Err(Problem::SourceHome);
    }
    if let Some(root) = SOURCE_SYSTEM_ROOTS.iter().find(|root| within(source, root)) {
        return Err(Problem::SourceSystem(root));
    }
    if components
        .iter()
        .any(|component| component.starts_with('.'))
    {
        return Err(Problem::SourceHidden);
    }
    check_protected_source(source, protected)
}

fn check_protected_source(source: &str, protected: &[ProtectedPath]) -> Result<(), Problem> {
    for guarded in protected {
        if let Some(relation) = relation(source, &guarded.path) {
            return Err(Problem::SourceProtected {
                relation,
                path: guarded.path.clone(),
                what: guarded.what,
            });
        }
    }
    Ok(())
}

fn check_destination(destination: &str) -> Result<(), Problem> {
    path_form(destination).map_err(Problem::DestinationForm)?;
    for reserved in RESERVED_DESTINATIONS {
        if let Some(relation) = relation(destination, reserved) {
            return Err(Problem::DestinationReserved {
                relation,
                path: reserved,
            });
        }
    }
    Ok(())
}

/// Checks a new entry against the entries before it.
fn check_against(entry: &ProjectMount, earlier: &[ProjectMount]) -> Result<(), Problem> {
    for (index, other) in earlier.iter().enumerate() {
        let number = index + 1;
        if other.member == entry.member {
            if other.destination == entry.destination {
                return Err(Problem::DuplicateDestination(number));
            }
            if relation(&entry.destination, &other.destination).is_some() {
                return Err(Problem::NestedDestination(number));
            }
            if other.source == entry.source {
                return Err(Problem::DuplicateSource(number));
            }
        }
        // Across members too: through a read-write outer source, one member
        // could replace a component of the inner source with a link and so
        // redirect the inner bind the next time it is made.
        if other.source != entry.source && relation(&entry.source, &other.source).is_some() {
            return Err(Problem::NestedSource(number));
        }
        // A writable checkout shared by two members lets either plant a
        // git hook or build script that runs in the other's workspace, with
        // the other's slot, credentials and sockets.
        if other.member != entry.member
            && other.source == entry.source
            && (other.mode == ProjectMode::ReadWrite || entry.mode == ProjectMode::ReadWrite)
        {
            return Err(Problem::SharedReadWrite(number));
        }
    }
    Ok(())
}

/// The host check of one source.
pub(crate) fn check_source_on_disk(source: &str) -> Result<(), Problem> {
    let mut prefix = String::new();
    for component in source[1..].split('/') {
        prefix.push('/');
        prefix.push_str(component);
        let meta = match std::fs::symlink_metadata(&prefix) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Err(Problem::Missing(prefix))
            }
            Err(err) => {
                return Err(Problem::Unexaminable {
                    path: prefix,
                    error: err.kind().to_string(),
                })
            }
        };
        if meta.file_type().is_symlink() {
            return Err(Problem::SymlinkComponent(prefix));
        }
    }
    let meta = std::fs::metadata(source).map_err(|err| Problem::Unexaminable {
        path: source.to_owned(),
        error: err.kind().to_string(),
    })?;
    if !meta.is_dir() {
        return Err(Problem::NotDirectory);
    }
    let canonical = std::fs::canonicalize(source).map_err(|err| Problem::Unexaminable {
        path: source.to_owned(),
        error: err.kind().to_string(),
    })?;
    if canonical != Path::new(source) {
        return Err(Problem::NotCanonical(canonical.display().to_string()));
    }
    Ok(())
}
