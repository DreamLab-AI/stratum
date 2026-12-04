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
//! Every operation works on descriptors: `pods/` is opened once, without
//! following a symbolic link, and each entry below it is reached with
//! `openat`/`statx` relative to its parent's descriptor, never following a
//! link. Deletion also refuses to cross a mount point: an entry whose mount
//! (by `statx` mount ID, or device where the kernel offers no mount ID)
//! differs from `pods/`'s stops the purge with nothing below it touched.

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

impl Meta {
    /// Whether `other` is on the same mount as `self`.
    fn same_mount(&self, other: &Meta) -> bool {
        self.dev == other.dev
            && match (self.mount, other.mount) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            }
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
    match rustix::fs::statx(dir, name, flags, wanted) {
        Ok(stat) => {
            let has_mount = stat.stx_mask & StatxFlags::MNT_ID.bits() != 0;
            Ok(Meta {
                kind: FileType::from_raw_mode(u32::from(stat.stx_mode)),
                mount: has_mount.then_some(stat.stx_mnt_id),
                dev: rustix::fs::makedev(stat.stx_dev_major, stat.stx_dev_minor),
                ino: stat.stx_ino,
                size: stat.stx_size,
                nlink: u64::from(stat.stx_nlink),
            })
        }
        Err(Errno::NOSYS | Errno::PERM) => {
            let stat = rustix::fs::statat(dir, name, flags)?;
            Ok(Meta {
                kind: FileType::from_raw_mode(stat.st_mode),
                mount: None,
                dev: stat.st_dev,
                ino: stat.st_ino,
                size: u64::try_from(stat.st_size).unwrap_or(0),
                nlink: stat.st_nlink,
            })
        }
        Err(err) => Err(err.into()),
    }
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

/// The names of `did`'s pod data entries in the open `pods/`, sorted.
fn entries_in(pods: BorrowedFd<'_>, did: &DidNostr) -> io::Result<Vec<CString>> {
    let pk = did.to_hex();
    let mut names: Vec<CString> = list(pods)?
        .into_iter()
        .filter(|name| is_pod_entry(name.to_bytes(), &pk))
        .collect();
    names.sort();
    Ok(names)
}

/// The names of `did`'s pod data entries in `<pod_data_dir>/pods`, sorted;
/// empty when `pods/` does not exist.
///
/// # Errors
///
/// When the pod data root or `pods/` cannot be opened or listed.
pub(crate) fn entry_names(pod_data_dir: &Path, did: &DidNostr) -> io::Result<Vec<OsString>> {
    let Some(pods) = open_pods(pod_data_dir)? else {
        return Ok(Vec::new());
    };
    Ok(entries_in(pods.as_fd(), did)?
        .into_iter()
        .map(|name| OsString::from_vec(name.into_bytes()))
        .collect())
}

/// Whether any of `did`'s pod data exists, for the `pod_data_present` test
/// at invitation and at redemption. Fails closed: when the pod data root or
/// `pods/` cannot be read the answer is [`PodData::Present`]. An entry of
/// any type with a matching name counts.
pub(crate) fn presence(pod_data_dir: &Path, did: &DidNostr) -> PodData {
    match entry_names(pod_data_dir, did) {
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

/// Sums the lengths of the regular files in `did`'s pod data (E3a.21).
///
/// Directories are walked by descriptor; symbolic links are not followed
/// and count nothing; a file with several hard links counts once. A
/// failure anywhere fails the whole measurement, so the caller records
/// nothing for it. `stop` is consulted as the walk goes (for shutdown); once
/// it returns `true` the walk ends with an `Interrupted` error.
///
/// # Errors
///
/// Any error opening, listing or reading the metadata of an entry, and
/// `Interrupted` when `stop` asked for it.
pub(crate) fn measure(
    pod_data_dir: &Path,
    did: &DidNostr,
    stop: &dyn Fn() -> bool,
) -> io::Result<u64> {
    let Some(pods) = open_pods(pod_data_dir)? else {
        return Ok(0);
    };
    let mut total: u64 = 0;
    let mut linked: HashSet<(u64, u64)> = HashSet::new();
    let mut count = |meta: &Meta| {
        if meta.nlink <= 1 || linked.insert((meta.dev, meta.ino)) {
            total = total.saturating_add(meta.size);
        }
    };
    // A stack of open directories, each with the names still to visit.
    let mut stack: Vec<(OwnedFd, Vec<CString>)> = Vec::new();
    let top_names = entries_in(pods.as_fd(), did)?;
    stack.push((pods, top_names));
    let mut visited: u32 = 0;
    while let Some((dir, names)) = stack.last_mut() {
        visited = visited.wrapping_add(1);
        if visited.is_multiple_of(STOP_CHECK_EVERY) && stop() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "measurement stopped",
            ));
        }
        let Some(name) = names.pop() else {
            stack.pop();
            continue;
        };
        let meta = meta_at(dir.as_fd(), &name)?;
        if meta.kind == FileType::RegularFile {
            count(&meta);
        } else if meta.kind == FileType::Directory {
            let child = open_dir_at(dir.as_fd(), &name)?;
            let child_names = list(child.as_fd())?;
            stack.push((child, child_names));
        }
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
    /// Every entry is removed; `pods/` is not yet synced.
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
    /// An entry changed between being examined and being opened.
    #[error("{0} changed while it was being deleted")]
    Changed(String),
    /// A test stopped the deletion at a stage.
    #[error("stopped at {0:?}")]
    Stopped(DeleteStage),
    /// A filesystem call failed.
    #[error("pod data could not be deleted")]
    Io(#[from] io::Error),
}

/// What [`delete`] removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Deleted {
    /// The top-level entries removed, relative to `pods/`.
    pub(crate) entries: Vec<OsString>,
}

/// Deletes `did`'s pod data, then syncs `pods/` (E3a.18).
///
/// `pods/` is opened once; every removal is relative to a descriptor,
/// never follows a symbolic link (a link is removed, not its target), and
/// never crosses a mount point. A directory is opened with `O_NOFOLLOW` and
/// checked against what was examined before its contents are removed; if
/// it was swapped for a link meanwhile, the link alone is removed. `hook`
/// is called at each [`DeleteStage`]; `ControlFlow::Break` stops the
/// deletion there, as a crash would. Deleting nothing (the data is already gone) is
/// success.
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
    let Some(pods) = open_pods(pod_data_dir)? else {
        return Ok(Deleted {
            entries: Vec::new(),
        });
    };
    let at = |hook: &mut dyn FnMut(&DeleteStage) -> ControlFlow<()>, stage: DeleteStage| match hook(
        &stage,
    ) {
        ControlFlow::Continue(()) => Ok(()),
        ControlFlow::Break(()) => Err(DeleteError::Stopped(stage)),
    };
    let root = meta_at(pods.as_fd(), c"")?;
    let names = entries_in(pods.as_fd(), did)?;
    at(hook, DeleteStage::Listed)?;
    let mut removed = Vec::with_capacity(names.len());
    for name in names {
        remove_entry(pods.as_fd(), &name, &root, &display(&name))?;
        let name = OsString::from_vec(name.into_bytes());
        removed.push(name.clone());
        at(hook, DeleteStage::Removed(name))?;
    }
    at(hook, DeleteStage::Emptied)?;
    rustix::fs::fsync(&pods).map_err(io::Error::from)?;
    Ok(Deleted { entries: removed })
}

fn display(name: &CStr) -> String {
    OsStr::from_bytes(name.to_bytes())
        .to_string_lossy()
        .into_owned()
}

/// Removes `name` (shown as `shown`) from `dir`, recursively for a
/// directory, refusing to leave `root`'s mount.
fn remove_entry(
    dir: BorrowedFd<'_>,
    name: &CStr,
    root: &Meta,
    shown: &str,
) -> Result<(), DeleteError> {
    let meta = match meta_at(dir, name) {
        Ok(meta) => meta,
        Err(err) if err.raw_os_error() == Some(Errno::NOENT.raw_os_error()) => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    if !root.same_mount(&meta) {
        return Err(DeleteError::MountPoint(shown.to_owned()));
    }
    if meta.kind != FileType::Directory {
        return unlink(dir, name, AtFlags::empty());
    }
    let child = match open_dir_at(dir, name) {
        Ok(fd) => fd,
        // Swapped for a link or a file since it was examined: remove that
        // name itself, never what it points to.
        Err(Errno::LOOP | Errno::NOTDIR) => return unlink(dir, name, AtFlags::empty()),
        Err(Errno::NOENT) => return Ok(()),
        Err(err) => return Err(io::Error::from(err).into()),
    };
    let opened = meta_at(child.as_fd(), c"")?;
    if opened.dev != meta.dev || opened.ino != meta.ino || !root.same_mount(&opened) {
        return Err(DeleteError::Changed(shown.to_owned()));
    }
    for entry in list(child.as_fd())? {
        let below = format!("{shown}/{}", display(&entry));
        remove_entry(child.as_fd(), &entry, root, &below)?;
    }
    drop(child);
    unlink(dir, name, AtFlags::REMOVEDIR)
}

fn unlink(dir: BorrowedFd<'_>, name: &CStr, flags: AtFlags) -> Result<(), DeleteError> {
    match rustix::fs::unlinkat(dir, name, flags) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(err) => Err(io::Error::from(err).into()),
    }
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsFd as _;

    use rustix::fs::{Mode, OFlags, CWD};

    use super::{is_pod_entry, meta_at, remove_entry, DeleteError};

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
        let refused = remove_entry(root.as_fd(), c"proc", &root_meta, "proc");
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
}
