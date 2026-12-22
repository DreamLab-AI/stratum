//! The one definition of a member's pod data on disk (Step 3a, "a pod on
//! disk is a fixed set of names"), and the three things done with it here:
//! testing whether any exists, measuring it, and deleting it.
//!
//! The pod server keeps a container's ACL and metadata beside the
//! directory, not inside it. One member's pod data is therefore every entry
//! of `<pod data root>/pods/` whose name is exactly the member's key in
//! lowercase hex (the pod directory), or the key followed by a dot and a
//! non-empty suffix (`<pk>.acl`, `<pk>.meta.json`, `<pk>.acl.meta.json`).
//! [`is_pod_entry`] is that rule; archive, purge, the quota measurement and
//! the `pod_data_present` test all go through it, so a key that is a name
//! prefix of another entry (`<pk>x`, `<pk>0.acl`) never matches.
//!
//! Purge alone also removes two things that name the member and are not pod
//! data, so nothing else counts or copies them:
//!
//! - the pod server's record of who owns the pod, the directory
//!   `.server/pod-owners/<pk>/`, which it writes when it provisions one
//!   (`solid-pod-rs-server` 0.5.0-alpha.29 and later);
//! - `pods/.<pk>.<suffix>.solid-pod-tmp-<id>`, the temporary file left when
//!   the pod server is killed while it writes `<pk>.<suffix>`.
//!
//! The names alone decide presence: any entry with a matching name, of any
//! type, makes the data present, which fails closed. Archive, purge and
//! the quota measurement also require each type: `<pk>` must be a
//! directory and `<pk>.<suffix>` a regular file. An entry with a pod data
//! name and another type is not pod data; they refuse it, naming it,
//! before reading or deleting anything ([`SelectError::WrongType`],
//! review R21).
//!
//! Every operation works on descriptors: `pods/` is opened once, without
//! following a symbolic link, and each entry below it is reached with
//! `openat`/`statx` relative to its parent's descriptor, never following a
//! link. A walk holds a fixed number of descriptors however deep the tree
//! is: it keeps the current directory open, and returns to the parent by
//! opening `..` and checking that it is the directory it came from by
//! device and inode (review R23).
//!
//! Neither deletion nor measurement crosses a mount point. Two entries are
//! on one mount only when their devices match and `statx` reports the same
//! mount ID for both. Deletion fails closed: where the kernel gives no
//! mount ID (an old kernel, or `statx` refused by a seccomp profile), purge
//! refuses with nothing deleted, since a bind mount of the same filesystem
//! cannot be told apart from an ordinary directory by device number
//! (review R02). The measurement stops with an error at an entry it can
//! show is on another mount (review R25); where mount IDs are not
//! reported it compares devices only, which can at worst count a
//! same-device bind mount, because a measurement that never succeeded
//! would leave the quota unenforced on such a host.

use std::collections::HashSet;
use std::ffi::{CStr, CString, OsStr, OsString};
use std::io;
use std::ops::ControlFlow;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::Path;

use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, StatxFlags, CWD};
use rustix::io::Errno;
use stratum_node_core::DidNostr;
use stratum_store::PodData;

/// The directory under the pod data root that holds every pod.
pub(crate) const PODS_DIR: &str = "pods";

/// Whether `name`, an entry of `pods/`, belongs to the member whose key is
/// `pk` (64 lowercase hex characters): exactly `pk`, or `pk`, a dot and a
/// non-empty suffix.
pub(crate) fn is_pod_entry(name: &[u8], pk: &str) -> bool {
    match name.strip_prefix(pk.as_bytes()) {
        Some([]) => true,
        Some([b'.', suffix @ ..]) => !suffix.is_empty(),
        _ => false,
    }
}

/// Whether `name`, an entry of `pods/`, is what an interrupted write of one
/// of the member's metadata files left: `.<pk>.<suffix>.solid-pod-tmp-<id>`.
fn is_interrupted_write(name: &[u8], pk: &str) -> bool {
    const MARK: &[u8] = b".solid-pod-tmp-";
    name.strip_prefix(b".")
        .and_then(|rest| rest.strip_prefix(pk.as_bytes()))
        .is_some_and(|rest| {
            // From the third byte: a dot and a suffix of one byte or more.
            rest.starts_with(b".") && rest.windows(MARK.len()).skip(2).any(|part| part == MARK)
        })
}

/// What `statx` (or `fstatat`) says about one entry, never following a
/// link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Meta {
    kind: FileType,
    /// The mount ID, where the kernel reports one.
    mount: Option<u64>,
    dev: u64,
    ino: u64,
    size: u64,
    nlink: u64,
}

/// Whether two entries are on one mount.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MountCheck {
    /// Same device and same mount ID.
    Same,
    /// Another device, or another mount ID.
    Other,
    /// Same device, but a mount ID is unknown.
    Unknown,
}

impl Meta {
    /// How `other`'s mount compares with `self`'s.
    fn mount_check(&self, other: &Meta) -> MountCheck {
        if self.dev != other.dev {
            return MountCheck::Other;
        }
        match (self.mount, other.mount) {
            (Some(a), Some(b)) if a == b => MountCheck::Same,
            (Some(_), Some(_)) => MountCheck::Other,
            _ => MountCheck::Unknown,
        }
    }

    /// Whether `other` is shown to be on the same mount as `self`: the
    /// same device and the same, known, mount ID.
    fn same_mount(&self, other: &Meta) -> bool {
        self.mount_check(other) == MountCheck::Same
    }

    /// The device and inode, which name one directory while it exists.
    fn id(&self) -> (u64, u64) {
        (self.dev, self.ino)
    }
}

/// Reads the metadata of `name` relative to `dir` (or of `dir` itself when
/// `name` is empty), without following a symbolic link.
fn meta_at(dir: BorrowedFd<'_>, name: &CStr) -> io::Result<Meta> {
    let flags = if name.is_empty() {
        AtFlags::SYMLINK_NOFOLLOW | AtFlags::EMPTY_PATH
    } else {
        AtFlags::SYMLINK_NOFOLLOW
    };
    let wanted = StatxFlags::TYPE
        | StatxFlags::MODE
        | StatxFlags::INO
        | StatxFlags::SIZE
        | StatxFlags::NLINK
        | StatxFlags::MNT_ID;
    let meta = match rustix::fs::statx(dir, name, flags, wanted) {
        Ok(stat) => {
            let has_mount = stat.stx_mask & StatxFlags::MNT_ID.bits() != 0;
            Meta {
                kind: FileType::from_raw_mode(u32::from(stat.stx_mode)),
                mount: has_mount.then_some(stat.stx_mnt_id),
                dev: rustix::fs::makedev(stat.stx_dev_major, stat.stx_dev_minor),
                ino: stat.stx_ino,
                size: stat.stx_size,
                nlink: u64::from(stat.stx_nlink),
            }
        }
        Err(Errno::NOSYS | Errno::PERM) => {
            let stat = rustix::fs::statat(dir, name, flags)?;
            Meta {
                kind: FileType::from_raw_mode(stat.st_mode),
                mount: None,
                dev: stat.st_dev,
                ino: stat.st_ino,
                size: u64::try_from(stat.st_size).unwrap_or(0),
                nlink: widen(stat.st_nlink),
            }
        }
        Err(err) => return Err(err.into()),
    };
    #[cfg(test)]
    let meta = seam::adjust(meta);
    Ok(meta)
}

/// Widens a link count to `u64`. `st_nlink` is a `u64` on x86-64 and a `u32`
/// on aarch64, so the conversion goes through a generic bound that is lossless
/// on both and a lint-clean no-op on the first.
fn widen(count: impl Into<u64>) -> u64 {
    count.into()
}

/// Opens the directory `name` relative to `dir` without following a link at
/// that name; a link or a non-directory fails with `ELOOP` or `ENOTDIR`.
fn open_dir_at(dir: BorrowedFd<'_>, name: &CStr) -> rustix::io::Result<OwnedFd> {
    rustix::fs::openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
}

/// Opens `<pod_data_dir>/pods`. The root itself is the operator's path; the
/// `pods` component is never followed if it is a link. `Ok(None)` when
/// `pods/` does not exist (no pod was ever created).
fn open_pods(pod_data_dir: &Path) -> io::Result<Option<OwnedFd>> {
    let root = rustix::fs::openat(
        CWD,
        pod_data_dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let name = CString::new(PODS_DIR).map_err(io::Error::other)?;
    match open_dir_at(root.as_fd(), &name) {
        Ok(fd) => Ok(Some(fd)),
        Err(Errno::NOENT) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

/// The directory of the pod server's owner records, relative to the pod data
/// root.
const OWNERS_DIR: &str = ".server/pod-owners";

/// Opens `<pod_data_dir>/.server/pod-owners`, following no link below the
/// root. `Ok(None)` when it does not exist: a pod server before
/// 0.5.0-alpha.29 kept no owner record.
fn open_owners(pod_data_dir: &Path) -> Result<Option<OwnedFd>, SelectError> {
    let mut dir = rustix::fs::openat(
        CWD,
        pod_data_dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io::Error::from)?;
    let mut shown = String::new();
    for part in OWNERS_DIR.split('/') {
        if !shown.is_empty() {
            shown.push('/');
        }
        shown.push_str(part);
        let name = CString::new(part).map_err(io::Error::other)?;
        dir = match open_dir_at(dir.as_fd(), &name) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(None),
            Err(Errno::LOOP | Errno::NOTDIR) => {
                return Err(SelectError::WrongType {
                    name: shown,
                    found: kind_name(meta_at(dir.as_fd(), &name)?.kind),
                    wanted: kind_name(FileType::Directory),
                })
            }
            Err(err) => return Err(io::Error::from(err).into()),
        };
    }
    Ok(Some(dir))
}

/// `did`'s owner record in the open `.server/pod-owners`, checked to be a
/// directory; `None` when there is none.
fn owner_record(owners: BorrowedFd<'_>, did: &DidNostr) -> Result<Option<CString>, SelectError> {
    let name = CString::new(did.to_hex()).map_err(io::Error::other)?;
    match meta_at(owners, &name) {
        Ok(meta) if meta.kind == FileType::Directory => Ok(Some(name)),
        Ok(meta) => Err(SelectError::WrongType {
            name: format!("{OWNERS_DIR}/{}", display(&name)),
            found: kind_name(meta.kind),
            wanted: kind_name(FileType::Directory),
        }),
        Err(err) if err.raw_os_error() == Some(Errno::NOENT.raw_os_error()) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

/// The names in `dir`, without `.` and `..`.
fn list(dir: BorrowedFd<'_>) -> io::Result<Vec<CString>> {
    let mut names = Vec::new();
    for entry in Dir::read_from(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name != c"." && name != c".." {
            names.push(name.to_owned());
        }
    }
    Ok(names)
}

/// The names of `did`'s pod data entries in the open `pods/`, sorted, of
/// any type.
fn entries_in(pods: BorrowedFd<'_>, did: &DidNostr) -> io::Result<Vec<CString>> {
    let pk = did.to_hex();
    let mut names: Vec<CString> = list(pods)?
        .into_iter()
        .filter(|name| is_pod_entry(name.to_bytes(), &pk))
        .collect();
    names.sort();
    Ok(names)
}

/// Why `did`'s pod data could not be selected for archive, purge or
/// measurement.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub(crate) enum SelectError {
    /// An entry has a pod data name but not the type pod data has: `<pk>`
    /// that is not a directory, or `<pk>.<suffix>` that is not a regular
    /// file. It is not pod data; nothing was read or deleted.
    #[error("{name} is a {found}, not a {wanted}: it is not pod data; move it away by hand")]
    WrongType {
        /// The entry, relative to the pod data root.
        name: String,
        /// What it is.
        found: &'static str,
        /// What pod data of that name is.
        wanted: &'static str,
    },
    /// Opening, listing or reading an entry's metadata failed.
    #[error("pod data could not be listed")]
    Io(#[from] io::Error),
}

impl From<SelectError> for io::Error {
    fn from(err: SelectError) -> Self {
        match err {
            SelectError::Io(err) => err,
            wrong @ SelectError::WrongType { .. } => {
                io::Error::new(io::ErrorKind::InvalidData, wrong.to_string())
            }
        }
    }
}

fn kind_name(kind: FileType) -> &'static str {
    match kind {
        FileType::RegularFile => "regular file",
        FileType::Directory => "directory",
        FileType::Symlink => "symbolic link",
        FileType::Fifo => "FIFO",
        FileType::Socket => "socket",
        FileType::CharacterDevice => "character device",
        FileType::BlockDevice => "block device",
        FileType::Unknown => "file of unknown type",
    }
}

/// `did`'s pod data entries in the open `pods/`, sorted, each checked to
/// have the type its name calls for, with their metadata.
fn select_in(pods: BorrowedFd<'_>, did: &DidNostr) -> Result<Vec<(CString, Meta)>, SelectError> {
    let pk = did.to_hex();
    let mut selected = Vec::new();
    for name in entries_in(pods, did)? {
        let meta = meta_at(pods, &name)?;
        let wanted = if name.as_bytes() == pk.as_bytes() {
            FileType::Directory
        } else {
            FileType::RegularFile
        };
        if meta.kind != wanted {
            return Err(SelectError::WrongType {
                name: format!("{PODS_DIR}/{}", display(&name)),
                found: kind_name(meta.kind),
                wanted: kind_name(wanted),
            });
        }
        selected.push((name, meta));
    }
    Ok(selected)
}

/// What purge removes from the open `pods/`: [`select_in`]'s entries and the
/// files interrupted writes of them left.
fn select_for_purge(
    pods: BorrowedFd<'_>,
    did: &DidNostr,
) -> Result<Vec<(CString, Meta)>, SelectError> {
    let pk = did.to_hex();
    let mut selected = Vec::new();
    for name in list(pods)? {
        if is_interrupted_write(name.to_bytes(), &pk) {
            let meta = meta_at(pods, &name)?;
            if meta.kind != FileType::RegularFile {
                return Err(SelectError::WrongType {
                    name: format!("{PODS_DIR}/{}", display(&name)),
                    found: kind_name(meta.kind),
                    wanted: kind_name(FileType::RegularFile),
                });
            }
            selected.push((name, meta));
        }
    }
    selected.sort_by(|(a, _), (b, _)| a.cmp(b));
    selected.extend(select_in(pods, did)?);
    Ok(selected)
}

/// Every name, relative to the pod data root, that purge would remove for
/// `did`, of any type; the root is opened afresh.
fn remaining(pod_data_dir: &Path, did: &DidNostr) -> Result<Vec<String>, SelectError> {
    let pk = did.to_hex();
    let mut names = Vec::new();
    if let Some(pods) = open_pods(pod_data_dir)? {
        for name in list(pods.as_fd())? {
            if is_pod_entry(name.to_bytes(), &pk) || is_interrupted_write(name.to_bytes(), &pk) {
                names.push(format!("{PODS_DIR}/{}", display(&name)));
            }
        }
    }
    if let Some(owners) = open_owners(pod_data_dir)? {
        if list(owners.as_fd())?
            .iter()
            .any(|name| name.to_bytes() == pk.as_bytes())
        {
            names.push(format!("{OWNERS_DIR}/{pk}"));
        }
    }
    names.sort();
    Ok(names)
}

/// The names of `did`'s pod data entries in `<pod_data_dir>/pods`, sorted,
/// each of the type its name calls for; empty when `pods/` does not exist.
/// What an archive takes.
///
/// # Errors
///
/// [`SelectError::WrongType`] for an entry with a pod data name and
/// another type; [`SelectError::Io`] when the pod data root or `pods/`
/// cannot be opened or listed.
pub(crate) fn entry_names(
    pod_data_dir: &Path,
    did: &DidNostr,
) -> Result<Vec<OsString>, SelectError> {
    let Some(pods) = open_pods(pod_data_dir)? else {
        return Ok(Vec::new());
    };
    Ok(select_in(pods.as_fd(), did)?
        .into_iter()
        .map(|(name, _)| OsString::from_vec(name.into_bytes()))
        .collect())
}

/// Whether any of `did`'s pod data exists, for the `pod_data_present` test
/// at invitation and at redemption. Fails closed: when the pod data root or
/// `pods/` cannot be read the answer is [`PodData::Present`]. An entry of
/// any type with a matching name counts.
pub(crate) fn presence(pod_data_dir: &Path, did: &DidNostr) -> PodData {
    let names = open_pods(pod_data_dir).and_then(|pods| match pods {
        Some(pods) => entries_in(pods.as_fd(), did),
        None => Ok(Vec::new()),
    });
    match names {
        Ok(names) if names.is_empty() => PodData::Absent,
        Ok(_) => PodData::Present,
        Err(err) => {
            tracing::warn!(member = %did, error = %err, "pod data could not be listed; treating it as present");
            PodData::Present
        }
    }
}

/// How many entries a walk visits between checks of its stop condition.
const STOP_CHECK_EVERY: u32 = 256;

/// One open directory of a walk: how it was reached and what is left.
struct Frame {
    /// Its name in its parent.
    name: CString,
    /// Its device and inode, checked when the walk climbs back to it.
    id: (u64, u64),
    /// The entries in it still to visit.
    pending: Vec<CString>,
}

/// The path of `name` below the walk's frames, relative to `pods/`, for a
/// message.
fn path_of(frames: &[Frame], name: &CStr) -> String {
    let mut path = String::new();
    for frame in frames {
        path.push_str(&display(&frame.name));
        path.push('/');
    }
    path.push_str(&display(name));
    path
}

/// Opens `..` of `dir` and checks it is the directory `id` names; a
/// directory moved during the walk fails with `Changed`.
fn climb(dir: BorrowedFd<'_>, id: (u64, u64)) -> Result<OwnedFd, Climb> {
    let up = open_dir_at(dir, c"..").map_err(|err| Climb::Io(err.into()))?;
    let meta = meta_at(up.as_fd(), c"").map_err(Climb::Io)?;
    if meta.id() == id {
        Ok(up)
    } else {
        Err(Climb::Changed)
    }
}

/// Why a walk could not return to a parent.
enum Climb {
    Io(io::Error),
    Changed,
}

/// Sums the lengths of the regular files in `did`'s pod data (E3a.21).
///
/// Directories are walked by descriptor, holding a fixed number open;
/// symbolic links are not followed and count nothing; a file with several
/// hard links counts once. An entry shown to be on another mount than
/// `pods/` fails the measurement, as does an entry with a pod data name
/// and the wrong type. A failure anywhere fails the whole measurement, so
/// the caller records nothing for it. `stop` is consulted as the walk goes
/// (for shutdown) and once more at the end, so a walk that finishes after
/// it turned `true` is not reported; the walk then ends with an
/// `Interrupted` error.
///
/// # Errors
///
/// Any error opening, listing or reading the metadata of an entry; an
/// `InvalidData` error naming an entry on another mount or of the wrong
/// type; and `Interrupted` when `stop` asked for it.
pub(crate) fn measure(
    pod_data_dir: &Path,
    did: &DidNostr,
    stop: &dyn Fn() -> bool,
) -> io::Result<u64> {
    let interrupted = || io::Error::new(io::ErrorKind::Interrupted, "measurement stopped");
    let Some(pods) = open_pods(pod_data_dir)? else {
        return if stop() { Err(interrupted()) } else { Ok(0) };
    };
    let root = meta_at(pods.as_fd(), c"")?;
    let other_mount = |shown: String| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("pods/{shown} is on another mount; the measurement does not cross mounts"),
        )
    };
    let mut total: u64 = 0;
    let mut linked: HashSet<(u64, u64)> = HashSet::new();
    let mut count = |meta: &Meta| {
        if meta.nlink <= 1 || linked.insert(meta.id()) {
            total = total.saturating_add(meta.size);
        }
    };
    let mut visited: u32 = 0;
    for (name, meta) in select_in(pods.as_fd(), did)? {
        if root.mount_check(&meta) == MountCheck::Other {
            return Err(other_mount(display(&name)));
        }
        if meta.kind == FileType::RegularFile {
            count(&meta);
            continue;
        }
        let mut current = open_dir_at(pods.as_fd(), &name)?;
        if meta_at(current.as_fd(), c"")?.id() != meta.id() {
            return Err(io::Error::other(format!(
                "pods/{} changed while it was measured",
                display(&name)
            )));
        }
        let pending = list(current.as_fd())?;
        let mut frames = vec![Frame {
            name,
            id: meta.id(),
            pending,
        }];
        loop {
            visited = visited.wrapping_add(1);
            if visited.is_multiple_of(STOP_CHECK_EVERY) && stop() {
                return Err(interrupted());
            }
            let next = frames.last_mut().and_then(|frame| frame.pending.pop());
            let Some(child) = next else {
                frames.pop();
                let Some(parent) = frames.last() else {
                    break;
                };
                current = match climb(current.as_fd(), parent.id) {
                    Ok(up) => up,
                    Err(Climb::Io(err)) => return Err(err),
                    Err(Climb::Changed) => {
                        return Err(io::Error::other(
                            "a directory changed while it was measured",
                        ))
                    }
                };
                continue;
            };
            let meta = meta_at(current.as_fd(), &child)?;
            if root.mount_check(&meta) == MountCheck::Other {
                return Err(other_mount(path_of(&frames, &child)));
            }
            if meta.kind == FileType::RegularFile {
                count(&meta);
            } else if meta.kind == FileType::Directory {
                let opened = open_dir_at(current.as_fd(), &child)?;
                if meta_at(opened.as_fd(), c"")?.id() != meta.id() {
                    return Err(io::Error::other(format!(
                        "pods/{} changed while it was measured",
                        path_of(&frames, &child)
                    )));
                }
                let pending = list(opened.as_fd())?;
                frames.push(Frame {
                    name: child,
                    id: meta.id(),
                    pending,
                });
                current = opened;
            }
        }
    }
    if stop() {
        return Err(interrupted());
    }
    Ok(total)
}

/// A point in [`delete`] at which a test can act or stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DeleteStage {
    /// `pods/` is open and the member's entries are listed; nothing is
    /// deleted yet.
    Listed,
    /// One top-level entry, named here, has been removed.
    Removed(OsString),
    /// Every entry and the owner record are removed; `pods/` is not yet
    /// synced.
    Emptied,
}

/// Why [`delete`] stopped.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub(crate) enum DeleteError {
    /// An entry, named relative to `pods/`, is on another mount than
    /// `pods/`; nothing below it was touched.
    #[error("{0} is a mount point; purge does not cross mounts")]
    MountPoint(String),
    /// The kernel reports no mount ID for this entry, named relative to
    /// `pods/` (`.` for `pods/` itself), so a mount point there could not
    /// be ruled out; nothing below it was touched.
    #[error(
        "the kernel gives no mount ID for {0}, so purge cannot rule out a mount point there and refuses; \
         purge needs statx with STATX_MNT_ID (Linux 5.8 or later, not refused by a seccomp profile)"
    )]
    MountUnknown(String),
    /// An entry with a pod data name has another type; nothing was
    /// deleted.
    #[error("{0}")]
    NotPodData(String),
    /// An entry changed between being examined and being opened.
    #[error("{0} changed while it was being deleted")]
    Changed(String),
    /// These entries, relative to the pod data root, name the member and
    /// were there after the deletion.
    #[error("{} left", .0.len())]
    Remains(Vec<String>),
    /// A test stopped the deletion at a stage.
    #[error("stopped at {0:?}")]
    Stopped(DeleteStage),
    /// A filesystem call failed.
    #[error("pod data could not be deleted")]
    Io(#[from] io::Error),
}

impl From<SelectError> for DeleteError {
    fn from(err: SelectError) -> Self {
        match err {
            SelectError::Io(err) => Self::Io(err),
            wrong @ SelectError::WrongType { .. } => Self::NotPodData(wrong.to_string()),
        }
    }
}

/// What [`delete`] removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Deleted {
    /// The top-level entries removed, relative to `pods/`.
    pub(crate) entries: Vec<OsString>,
    /// The owner record removed, relative to the pod data root.
    pub(crate) owner_record: Option<String>,
}

/// Deletes `did`'s pod data, what interrupted writes of it left, and last
/// the pod server's owner record, then syncs `pods/` (E3a.18). It then lists
/// the pod data root again: anything of `did`'s written there meanwhile, by a
/// pod server that was not stopped, is [`DeleteError::Remains`].
///
/// `pods/` is opened once; every removal is relative to a descriptor,
/// never follows a symbolic link (a link is removed, not its target), and
/// never crosses a mount point. The kernel must report mount IDs: without
/// them nothing is deleted. Every entry is checked to have the type its
/// name calls for before any is removed. A directory is opened with
/// `O_NOFOLLOW` and checked against what was examined before its contents
/// are removed; if it was swapped for a link meanwhile, the link alone is
/// removed. The walk holds a fixed number of descriptors at any depth.
/// `hook` is called at each [`DeleteStage`]; `ControlFlow::Break` stops
/// the deletion there, as a crash would. Deleting nothing (the data is
/// already gone) is success.
///
/// # Errors
///
/// [`DeleteError`] naming the entry that could not be removed, or the stage
/// at which the hook stopped it.
pub(crate) fn delete(
    pod_data_dir: &Path,
    did: &DidNostr,
    hook: &mut dyn FnMut(&DeleteStage) -> ControlFlow<()>,
) -> Result<Deleted, DeleteError> {
    let pods = open_pods(pod_data_dir)?;
    let owners = open_owners(pod_data_dir)?;
    let at = |hook: &mut dyn FnMut(&DeleteStage) -> ControlFlow<()>, stage: DeleteStage| match hook(
        &stage,
    ) {
        ControlFlow::Continue(()) => Ok(()),
        ControlFlow::Break(()) => Err(DeleteError::Stopped(stage)),
    };
    // Everything is examined before anything is removed.
    let known_mount = |dir: &OwnedFd, shown: &str| match meta_at(dir.as_fd(), c"")? {
        Meta { mount: None, .. } => Err(DeleteError::MountUnknown(shown.to_owned())),
        root => Ok(root),
    };
    let entries = match &pods {
        Some(pods) => Some((
            pods,
            known_mount(pods, ".")?,
            select_for_purge(pods.as_fd(), did)?,
        )),
        None => None,
    };
    let record = match &owners {
        Some(owners) => match owner_record(owners.as_fd(), did)? {
            Some(name) => Some((owners, known_mount(owners, OWNERS_DIR)?, name)),
            None => None,
        },
        None => None,
    };
    at(hook, DeleteStage::Listed)?;
    let mut removed = Vec::new();
    if let Some((pods, root, names)) = entries {
        for (name, _) in names {
            remove_entry(pods.as_fd(), &name, &root)?;
            let name = OsString::from_vec(name.into_bytes());
            removed.push(name.clone());
            at(hook, DeleteStage::Removed(name))?;
        }
    }
    let mut owner_record = None;
    if let Some((owners, root, name)) = record {
        remove_entry(owners.as_fd(), &name, &root)?;
        rustix::fs::fsync(owners).map_err(io::Error::from)?;
        owner_record = Some(format!("{OWNERS_DIR}/{}", display(&name)));
    }
    at(hook, DeleteStage::Emptied)?;
    if let Some(pods) = &pods {
        rustix::fs::fsync(pods).map_err(io::Error::from)?;
    }
    let left = remaining(pod_data_dir, did)?;
    if !left.is_empty() {
        return Err(DeleteError::Remains(left));
    }
    Ok(Deleted {
        entries: removed,
        owner_record,
    })
}

fn display(name: &CStr) -> String {
    OsStr::from_bytes(name.to_bytes())
        .to_string_lossy()
        .into_owned()
}

/// Refuses `meta`, the entry shown as `shown`, unless it is shown to be on
/// `root`'s mount.
fn check_mount(
    root: &Meta,
    meta: &Meta,
    shown: impl FnOnce() -> String,
) -> Result<(), DeleteError> {
    match root.mount_check(meta) {
        MountCheck::Same => Ok(()),
        MountCheck::Other => Err(DeleteError::MountPoint(shown())),
        MountCheck::Unknown => Err(DeleteError::MountUnknown(shown())),
    }
}

/// What one directory entry turned out to be when it was examined for
/// removal.
enum Examined {
    /// Gone already, or removed now (it was not a directory).
    Done,
    /// A directory, open, checked against its examined metadata.
    Directory(OwnedFd, Meta),
}

/// Examines `name` in `dir` (shown as `shown`) for removal: refuses
/// another mount, removes anything but a directory, and opens a directory
/// without following a link, checking it is what was examined. A
/// directory swapped for a link or a file since it was examined has that
/// name removed, never what it points to.
fn examine(
    dir: BorrowedFd<'_>,
    name: &CStr,
    root: &Meta,
    shown: &dyn Fn() -> String,
) -> Result<Examined, DeleteError> {
    let meta = match meta_at(dir, name) {
        Ok(meta) => meta,
        Err(err) if err.raw_os_error() == Some(Errno::NOENT.raw_os_error()) => {
            return Ok(Examined::Done)
        }
        Err(err) => return Err(err.into()),
    };
    check_mount(root, &meta, shown)?;
    if meta.kind != FileType::Directory {
        unlink(dir, name, AtFlags::empty())?;
        return Ok(Examined::Done);
    }
    let child = match open_dir_at(dir, name) {
        Ok(fd) => fd,
        Err(Errno::LOOP | Errno::NOTDIR) => {
            unlink(dir, name, AtFlags::empty())?;
            return Ok(Examined::Done);
        }
        Err(Errno::NOENT) => return Ok(Examined::Done),
        Err(err) => return Err(io::Error::from(err).into()),
    };
    let opened = meta_at(child.as_fd(), c"")?;
    if opened.id() != meta.id() || !root.same_mount(&opened) {
        return Err(DeleteError::Changed(shown()));
    }
    Ok(Examined::Directory(child, meta))
}

/// Removes the top-level entry `name` from `pods`, recursively for a
/// directory, refusing to leave `root`'s mount. Holds a fixed number of
/// descriptors: the directory being emptied, and its parent while
/// climbing back.
fn remove_entry(pods: BorrowedFd<'_>, name: &CStr, root: &Meta) -> Result<(), DeleteError> {
    let (mut current, meta) = match examine(pods, name, root, &|| display(name))? {
        Examined::Done => return Ok(()),
        Examined::Directory(fd, meta) => (fd, meta),
    };
    let pending = list(current.as_fd())?;
    let mut frames = vec![Frame {
        name: name.to_owned(),
        id: meta.id(),
        pending,
    }];
    loop {
        let next = frames.last_mut().and_then(|frame| frame.pending.pop());
        let Some(child) = next else {
            let Some(done) = frames.pop() else {
                return Ok(());
            };
            let Some(parent) = frames.last() else {
                drop(current);
                return unlink(pods, &done.name, AtFlags::REMOVEDIR);
            };
            current = match climb(current.as_fd(), parent.id) {
                Ok(up) => up,
                Err(Climb::Io(err)) => return Err(err.into()),
                Err(Climb::Changed) => {
                    return Err(DeleteError::Changed(path_of(
                        &frames[..frames.len() - 1],
                        &parent.name,
                    )))
                }
            };
            unlink(current.as_fd(), &done.name, AtFlags::REMOVEDIR)?;
            continue;
        };
        let shown = || path_of(&frames, &child);
        match examine(current.as_fd(), &child, root, &shown)? {
            Examined::Done => {}
            Examined::Directory(opened, meta) => {
                let pending = list(opened.as_fd())?;
                frames.push(Frame {
                    name: child,
                    id: meta.id(),
                    pending,
                });
                current = opened;
            }
        }
    }
}

fn unlink(dir: BorrowedFd<'_>, name: &CStr, flags: AtFlags) -> Result<(), DeleteError> {
    match rustix::fs::unlinkat(dir, name, flags) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(err) => Err(io::Error::from(err).into()),
    }
}

/// Test seams: make `statx` appear to report no mount IDs, or report one
/// directory as a mount of its own, for this thread only. Mounts cannot be
/// made in a test without privileges, so this is how the mount refusals
/// are exercised on any host.
#[cfg(test)]
pub(crate) mod seam {
    use std::cell::Cell;

    use super::Meta;

    thread_local! {
        static NO_MOUNT_ID: Cell<bool> = const { Cell::new(false) };
        static OWN_MOUNT: Cell<Option<(u64, u64)>> = const { Cell::new(None) };
    }

    /// From now on, on this thread, `statx` reports no mount ID.
    pub(crate) fn hide_mount_ids() {
        NO_MOUNT_ID.with(|flag| flag.set(true));
    }

    /// From now on, on this thread, the entry with this device and inode
    /// reports a mount ID of its own.
    pub(crate) fn own_mount(id: (u64, u64)) {
        OWN_MOUNT.with(|slot| slot.set(Some(id)));
    }

    pub(super) fn adjust(mut meta: Meta) -> Meta {
        if NO_MOUNT_ID.with(Cell::get) {
            meta.mount = None;
        } else if OWN_MOUNT.with(Cell::get) == Some(meta.id()) {
            meta.mount = meta.mount.map(|id| id ^ 0x5a5a_5a5a);
        }
        meta
    }
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsFd as _;

    use rustix::fs::{Mode, OFlags, CWD};

    use super::{is_pod_entry, meta_at, remove_entry, seam, DeleteError};

    /// E3a.18: deletion stops at a mount point before touching anything
    /// below it. `/proc` is always its own mount, and nothing in it can be
    /// removed even if the check failed, so it is a safe mount to try.
    #[test]
    fn deletion_stops_at_a_mount_point() {
        let root = rustix::fs::openat(
            CWD,
            "/",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .expect("open /");
        let root_meta = meta_at(root.as_fd(), c"").expect("stat /");
        let proc_meta = meta_at(root.as_fd(), c"proc").expect("stat /proc");
        assert!(!root_meta.same_mount(&proc_meta), "/proc is another mount");
        let refused = remove_entry(root.as_fd(), c"proc", &root_meta);
        assert!(
            matches!(&refused, Err(DeleteError::MountPoint(name)) if name == "proc"),
            "refused at the mount: {refused:?}"
        );
    }

    const PK: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";

    /// One definition: the key itself and the key with a dotted suffix
    /// match; prefix neighbours, other keys and an empty suffix do not.
    #[test]
    fn pod_entry_names_match_exactly() {
        for name in [
            PK.to_owned(),
            format!("{PK}.acl"),
            format!("{PK}.meta.json"),
            format!("{PK}.acl.meta.json"),
        ] {
            assert!(is_pod_entry(name.as_bytes(), PK), "matches {name}");
        }
        let other = PK.replace("79be", "79bf");
        for name in [
            format!("{PK}."),
            format!("{PK}0"),
            format!("{PK}0.acl"),
            format!("{PK}x"),
            format!("{PK}-acl"),
            PK[..63].to_owned(),
            format!("{}.acl", &PK[..63]),
            other.clone(),
            format!("{other}.acl"),
            PK.to_uppercase(),
            format!(".{PK}"),
            String::new(),
        ] {
            assert!(
                !is_pod_entry(name.as_bytes(), PK),
                "does not match {name:?}"
            );
        }
    }

    /// An interrupted write of one of the member's metadata files matches;
    /// a neighbour's, or another dotted name, does not.
    #[test]
    fn interrupted_writes_match_exactly() {
        let other = PK.replace("79be", "79bf");
        assert!(super::is_interrupted_write(
            format!(".{PK}.acl.solid-pod-tmp-1").as_bytes(),
            PK
        ));
        for name in [
            format!(".{PK}"),
            format!(".{PK}.acl"),
            format!(".{PK}0.acl.solid-pod-tmp-1"),
            format!(".{other}.acl.solid-pod-tmp-1"),
            format!("{PK}.acl.solid-pod-tmp-1"),
            // No suffix, and an empty one: the pod server writes neither.
            format!(".{PK}.solid-pod-tmp-1"),
            format!(".{PK}..solid-pod-tmp-1"),
        ] {
            assert!(
                !super::is_interrupted_write(name.as_bytes(), PK),
                "does not match {name:?}"
            );
        }
    }

    /// A temporary pod data root holding `pods/` and the member's key.
    fn tree() -> (
        tempfile::TempDir,
        std::path::PathBuf,
        stratum_node_core::DidNostr,
    ) {
        let dir = tempfile::tempdir().expect("temporary directory");
        let pods = dir.path().join("pods");
        std::fs::create_dir(&pods).expect("pods");
        let did = stratum_node_core::NostrSecretKey::from_hex(&"22".repeat(32))
            .expect("fixed key")
            .public();
        (dir, pods, did)
    }

    /// Review R02: two entries on one device whose mount IDs are not known
    /// are not shown to be on one mount.
    #[test]
    fn r02_an_unknown_mount_id_is_not_the_same_mount() {
        let known = super::Meta {
            kind: rustix::fs::FileType::Directory,
            mount: Some(7),
            dev: 1,
            ino: 2,
            size: 0,
            nlink: 2,
        };
        let unknown = super::Meta {
            mount: None,
            ino: 3,
            ..known
        };
        assert!(known.same_mount(&known), "same device, same mount ID");
        assert!(!known.same_mount(&unknown), "one mount ID unknown");
        assert!(!unknown.same_mount(&unknown), "both unknown");
    }

    /// Review R21: a directory named like a metadata file, `<pk>.x/`, is
    /// not pod data; purge refuses before deleting anything.
    #[test]
    fn r21_a_directory_with_a_metadata_name_is_refused() {
        let (dir, pods, did) = tree();
        let pk = did.to_hex();
        std::fs::create_dir(pods.join(&pk)).expect("pod");
        std::fs::write(pods.join(format!("{pk}.acl")), b"acl").expect("acl");
        std::fs::create_dir(pods.join(format!("{pk}.x"))).expect("odd directory");
        std::fs::write(pods.join(format!("{pk}.x")).join("inside"), b"?").expect("inside");
        let result = super::delete(dir.path(), &did, &mut |_| {
            std::ops::ControlFlow::Continue(())
        });
        assert!(result.is_err(), "refused: {result:?}");
        assert!(
            pods.join(format!("{pk}.x")).join("inside").is_file(),
            "left alone"
        );
        assert!(
            pods.join(format!("{pk}.acl")).is_file(),
            "nothing deleted first"
        );
        assert!(
            super::measure(dir.path(), &did, &|| false).is_err(),
            "not measured either"
        );
    }

    /// Review R28: a walk that finishes after its stop condition turned
    /// true is not a measurement, however short it was.
    #[test]
    fn r28_a_short_walk_still_honours_its_stop() {
        let (dir, pods, did) = tree();
        std::fs::create_dir(pods.join(did.to_hex())).expect("pod");
        std::fs::write(pods.join(did.to_hex()).join("f"), b"12345").expect("file");
        assert_eq!(
            super::measure(dir.path(), &did, &|| false).expect("measured"),
            5,
            "measured"
        );
        let stopped = super::measure(dir.path(), &did, &|| true);
        assert!(
            matches!(&stopped, Err(err) if err.kind() == std::io::ErrorKind::Interrupted),
            "stopped: {stopped:?}"
        );
    }

    /// Review R23: deleting and measuring a tree deeper than the process's
    /// descriptor limit works. The walk runs in a child process (this test,
    /// re-run) whose limit is lowered to 64 descriptors, so the limit does
    /// not reach other tests.
    #[test]
    fn r23_a_tree_deeper_than_the_descriptor_limit() {
        const CHILD: &str = "STRATUM_R23_DEPTH_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
                .args([
                    "--exact",
                    "poddata::tests::r23_a_tree_deeper_than_the_descriptor_limit",
                    "--test-threads=1",
                ])
                .env(CHILD, "1")
                .output()
                .expect("run the child");
            assert!(
                output.status.success(),
                "the child failed: {:?}\n{}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let (dir, pods, did) = tree();
        let mut deep = pods.join(did.to_hex());
        for _ in 0..300 {
            deep.push("d");
        }
        std::fs::create_dir_all(&deep).expect("deep tree");
        std::fs::write(deep.join("f"), b"123").expect("deepest file");
        rustix::process::setrlimit(
            rustix::process::Resource::Nofile,
            rustix::process::Rlimit {
                current: Some(64),
                maximum: rustix::process::getrlimit(rustix::process::Resource::Nofile).maximum,
            },
        )
        .expect("lower the descriptor limit");
        assert_eq!(
            super::measure(dir.path(), &did, &|| false).expect("measured"),
            3,
            "measured to the bottom"
        );
        super::delete(dir.path(), &did, &mut |_| {
            std::ops::ControlFlow::Continue(())
        })
        .expect("deleted");
        assert!(!pods.join(did.to_hex()).exists(), "all gone");
    }

    /// The device and inode of `path`.
    fn id_of(path: &std::path::Path) -> (u64, u64) {
        use std::os::unix::fs::MetadataExt as _;
        let meta = std::fs::symlink_metadata(path).expect("metadata");
        (meta.dev(), meta.ino())
    }

    /// A member's pod with a nested directory, a file and an ACL.
    fn pod_with_data() -> (
        tempfile::TempDir,
        std::path::PathBuf,
        stratum_node_core::DidNostr,
    ) {
        let (dir, pods, did) = tree();
        let pod = pods.join(did.to_hex());
        std::fs::create_dir_all(pod.join("sub").join("deeper")).expect("pod");
        std::fs::write(pod.join("sub").join("deeper").join("f"), b"1234").expect("file");
        std::fs::write(pod.join("card"), b"card").expect("card");
        std::fs::write(pods.join(format!("{}.acl", did.to_hex())), b"acl").expect("acl");
        (dir, pods, did)
    }

    /// Review R02 and R42: where the kernel reports no mount ID, purge
    /// refuses before deleting anything, on a real tree.
    #[test]
    fn r02_purge_refuses_without_mount_ids_and_deletes_nothing() {
        let (dir, pods, did) = pod_with_data();
        seam::hide_mount_ids();
        let result = super::delete(dir.path(), &did, &mut |_| {
            std::ops::ControlFlow::Continue(())
        });
        assert!(
            matches!(&result, Err(DeleteError::MountUnknown(name)) if name == "."),
            "refused: {result:?}"
        );
        let pod = pods.join(did.to_hex());
        assert!(
            pod.join("sub").join("deeper").join("f").is_file(),
            "nested data kept"
        );
        assert!(pod.join("card").is_file(), "data kept");
        assert!(
            pods.join(format!("{}.acl", did.to_hex())).is_file(),
            "ACL kept"
        );
    }

    /// Review R02 and R42: an entry inside the pod without a mount ID (the
    /// root has one) is refused, and nothing below it is touched.
    #[test]
    fn r02_an_entry_without_a_mount_id_is_refused() {
        let (_dir, pods, did) = pod_with_data();
        let pods_fd = rustix::fs::openat(
            CWD,
            &pods,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .expect("open pods");
        let root = meta_at(pods_fd.as_fd(), c"").expect("root");
        assert!(root.mount.is_some(), "this host reports mount IDs");
        let name = std::ffi::CString::new(did.to_hex()).expect("name");
        seam::hide_mount_ids();
        let refused = remove_entry(pods_fd.as_fd(), &name, &root);
        assert!(
            matches!(&refused, Err(DeleteError::MountUnknown(shown)) if *shown == did.to_hex()),
            "refused: {refused:?}"
        );
        assert!(pods.join(did.to_hex()).join("card").is_file(), "kept");
    }

    /// Review R42: a nested mount inside the pod (simulated: the seam gives
    /// `sub/` a mount ID of its own) stops purge with nothing below it
    /// touched; entries removed before it reached the mount are gone.
    #[test]
    fn r42_purge_stops_at_a_nested_mount() {
        let (dir, pods, did) = pod_with_data();
        let pod = pods.join(did.to_hex());
        seam::own_mount(id_of(&pod.join("sub")));
        let result = super::delete(dir.path(), &did, &mut |_| {
            std::ops::ControlFlow::Continue(())
        });
        assert!(
            matches!(&result, Err(DeleteError::MountPoint(name)) if *name == format!("{}/sub", did.to_hex())),
            "stopped at the mount: {result:?}"
        );
        assert!(
            pod.join("sub").join("deeper").join("f").is_file(),
            "below the mount untouched"
        );
    }

    /// Review R25: the measurement does not cross a mount inside the pod;
    /// it fails, so nothing is recorded for it.
    #[test]
    fn r25_the_measurement_does_not_cross_a_mount() {
        let (dir, pods, did) = pod_with_data();
        assert_eq!(
            super::measure(dir.path(), &did, &|| false).expect("measured"),
            4 + 4 + 3,
            "file, card and ACL"
        );
        seam::own_mount(id_of(&pods.join(did.to_hex()).join("sub")));
        let refused = super::measure(dir.path(), &did, &|| false);
        assert!(
            matches!(&refused, Err(err) if err.to_string().contains("another mount")),
            "refused: {refused:?}"
        );
    }

    /// Review R21: `<pk>` as a regular file is not a pod directory, and
    /// presence still counts any matching name.
    #[test]
    fn r21_types_are_checked_for_archive_purge_and_measure_not_presence() {
        let (dir, pods, did) = tree();
        std::fs::write(pods.join(did.to_hex()), b"not a directory").expect("odd file");
        assert!(
            super::entry_names(dir.path(), &did).is_err(),
            "archive refuses"
        );
        assert!(
            matches!(
                super::delete(dir.path(), &did, &mut |_| std::ops::ControlFlow::Continue(
                    ()
                )),
                Err(DeleteError::NotPodData(_))
            ),
            "purge refuses"
        );
        assert!(pods.join(did.to_hex()).is_file(), "left alone");
        assert_eq!(
            super::presence(dir.path(), &did),
            stratum_store::PodData::Present,
            "presence fails closed on the name"
        );
    }
}
