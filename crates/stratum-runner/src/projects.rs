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
pub const MAX_PER_MEMBER: usize = 16;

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
    /// The file is not owned by root (checked on the host only).
    #[error("is owned by uid {0}, not root")]
    NotRootOwned(u32),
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
    /// The member has more than [`MAX_PER_MEMBER`] entries.
    #[error("the member has more than 16 entries")]
    TooMany,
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
    /// let text = r#"
    ///     version = 1
    ///     [[mount]]
    ///     member = "did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
    ///     source = "/srv/projects/example"
    /// "#;
    /// let mounts = ProjectMounts::parse(text, "example.toml", &[])?;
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
            if *count > MAX_PER_MEMBER {
                return Err(at(Problem::TooMany));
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
