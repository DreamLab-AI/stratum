//! The walk that empties one workspace slot, by descriptor.
//!
//! The technique is the Step 3a purge walk's (`stratum-controller`'s
//! `poddata`), copied here so that code stays as reviewed:
//!
//! - every entry is reached with `statx`, `openat` or `unlinkat` relative
//!   to its parent's descriptor, never following a symbolic link, so a
//!   link is removed and its target is never touched;
//! - nothing on another mount is touched. Two entries are on one mount
//!   only when their devices match and `statx` reports the same mount ID
//!   for both; where the kernel reports no mount ID nothing is deleted;
//! - the walk holds a fixed number of descriptors however deep the tree
//!   is: the slot's root, the directory being emptied, and for a moment
//!   its parent (reached through `..` and checked by device and inode), a
//!   directory listing or a handle used to repair permissions.
//!
//! What differs from purge:
//!
//! - **Permissions are repaired through a verified descriptor.** A
//!   directory its owner made unreadable is opened with `O_PATH`, checked
//!   to be the directory that was examined and to belong to this user, and
//!   its mode is changed through `/proc/self/fd/<n>`, which reaches that
//!   inode and nothing else. There is no change of mode by name.
//! - **Every opened directory is checked again**, by `statx` on the
//!   descriptor: it must be the examined directory and on the root's
//!   mount. Device and inode alone do not show a bind mount of the same
//!   filesystem.
//! - **Memory is bounded as well as descriptors.** The walk runs under a
//!   memory limit on a tree its owner chose, so it never holds a whole
//!   directory's names: it lists at most [`BATCH`] names, removes them and
//!   lists again. An empty directory is removed with `rmdir` from its
//!   parent without being opened, so the walk keeps no list of names per
//!   level, only its device, inode and place in the shown path: after
//!   emptying a directory it climbs, lists the parent again and removes
//!   the now empty directory there.
//! - **The walk stops at the first entry it cannot remove** and names it,
//!   with one of the fixed [`reasons`](super::reasons).
//! - A root-level `lost+found` directory of another owner is kept and not
//!   counted: `mkfs.ext4` makes it as host root, and this user can neither
//!   read nor remove it.

use std::ffi::{CStr, CString};
use std::fmt::{Display, Write as _};
use std::io::{self, Write as _};
use std::ops::ControlFlow;
use std::os::fd::{AsFd, AsRawFd as _, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;

use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, ResolveFlags, StatxFlags, CWD};
use rustix::io::Errno;
use stratum_work_wire::runner::BlockedEntry;

use super::reasons;

/// The most names read from a directory before they are removed. It bounds
/// the walk's memory: a name is at most 255 bytes, so a batch is under
/// 100 KiB whatever the directory holds.
const BATCH: usize = 256;

/// The most bytes of an entry's path a report carries.
pub(super) const PATH_SHOWN_MAX: usize = 1024;

/// The most bytes of a path the walk keeps: a little more than it shows,
/// so a character cut by this limit is never shown.
const PATH_KEPT_MAX: usize = PATH_SHOWN_MAX + 8;

/// Read, write and search for the owner: what the walk needs on a
/// directory it empties.
const OWNER_RWX: u32 = 0o700;

/// The permission bits of a mode, with set-user-ID, set-group-ID and
/// sticky.
const PERMISSION_BITS: u32 = 0o7777;

/// The directory `mkfs.ext4` leaves in a filesystem's root.
pub(super) const LOST_AND_FOUND: &CStr = c"lost+found";

/// What `statx` (or `fstatat`) says about one entry, never following a
/// link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Meta {
    pub(super) kind: FileType,
    /// The mount ID, where the kernel reports one.
    pub(super) mount: Option<u64>,
    pub(super) dev: u64,
    pub(super) ino: u64,
    pub(super) uid: u32,
    /// The permission bits.
    pub(super) mode: u32,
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

    /// The device and inode, which name one directory while it exists.
    pub(super) fn id(&self) -> (u64, u64) {
        (self.dev, self.ino)
    }
}

/// Reads the metadata of `name` relative to `dir` (or of `dir` itself when
/// `name` is empty), without following a symbolic link.
pub(super) fn meta_at(dir: BorrowedFd<'_>, name: &CStr) -> io::Result<Meta> {
    let flags = if name.is_empty() {
        AtFlags::SYMLINK_NOFOLLOW | AtFlags::EMPTY_PATH
    } else {
        AtFlags::SYMLINK_NOFOLLOW
    };
    let wanted = StatxFlags::TYPE
        | StatxFlags::MODE
        | StatxFlags::INO
        | StatxFlags::UID
        | StatxFlags::MNT_ID;
    let meta = match rustix::fs::statx(dir, name, flags, wanted) {
        Ok(stat) => {
            let has_mount = stat.stx_mask & StatxFlags::MNT_ID.bits() != 0;
            let mode = u32::from(stat.stx_mode);
            Meta {
                kind: FileType::from_raw_mode(mode),
                mount: has_mount.then_some(stat.stx_mnt_id),
                dev: rustix::fs::makedev(stat.stx_dev_major, stat.stx_dev_minor),
                ino: stat.stx_ino,
                uid: stat.stx_uid,
                mode: mode & PERMISSION_BITS,
            }
        }
        // An old kernel, or `statx` refused by a seccomp profile: the
        // entry can still be described, but not its mount.
        Err(Errno::NOSYS | Errno::PERM) => {
            let stat = rustix::fs::statat(dir, name, flags)?;
            Meta {
                kind: FileType::from_raw_mode(stat.st_mode),
                mount: None,
                dev: stat.st_dev,
                ino: stat.st_ino,
                uid: stat.st_uid,
                mode: stat.st_mode & PERMISSION_BITS,
            }
        }
        Err(err) => return Err(err.into()),
    };
    #[cfg(test)]
    let meta = seam::adjust(
        meta,
        if name.is_empty() {
            seam::Seen::ByDescriptor
        } else {
            seam::Seen::ByName
        },
    );
    Ok(meta)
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

/// Opens the directory `name` in `dir` for reading, refusing a symbolic
/// link (`ELOOP`), a mount point (`EXDEV`) and anything outside `dir`.
/// Where `openat2` is missing or refused by a seccomp profile it falls back
/// to [`open_dir_at`]; the caller checks the opened directory's mount
/// either way.
fn open_beneath(dir: BorrowedFd<'_>, name: &CStr) -> rustix::io::Result<OwnedFd> {
    if openat2_usable() {
        let opened = rustix::fs::openat2(
            dir,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV | ResolveFlags::BENEATH,
        );
        if !matches!(opened, Err(Errno::NOSYS | Errno::PERM)) {
            return opened;
        }
    }
    open_dir_at(dir, name)
}

/// Opens a handle on the directory `name` in `dir` that needs no permission
/// on it and never follows a link at that name.
fn open_handle(dir: BorrowedFd<'_>, name: &CStr) -> rustix::io::Result<OwnedFd> {
    rustix::fs::openat(
        dir,
        name,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
}

/// Whether `openat2` may be tried.
fn openat2_usable() -> bool {
    #[cfg(test)]
    if seam::openat2_hidden() {
        return false;
    }
    true
}

/// Synchronises the filesystem `root` is on.
fn sync_filesystem(root: BorrowedFd<'_>) -> rustix::io::Result<()> {
    #[cfg(test)]
    if seam::sync_fails() {
        return Err(Errno::IO);
    }
    rustix::fs::syncfs(root)
}

/// Changes the mode of the directory behind `handle` through
/// `/proc/self/fd`, and checks the change took. `false` when it could not
/// be done that way.
fn chmod_handle(handle: BorrowedFd<'_>, mode: u32) -> bool {
    #[cfg(test)]
    if seam::proc_fd_hidden() {
        return false;
    }
    let link = format!("/proc/self/fd/{}", handle.as_raw_fd());
    rustix::fs::chmodat(CWD, &link, Mode::from_raw_mode(mode), AtFlags::empty()).is_ok()
        && meta_at(handle, c"").is_ok_and(|meta| meta.mode == mode & PERMISSION_BITS)
}

/// Up to [`BATCH`] names in `dir`, without `.`, `..` and the names in
/// `skip`.
fn list_batch(dir: BorrowedFd<'_>, skip: &[CString]) -> io::Result<Vec<CString>> {
    let mut names = Vec::new();
    for entry in Dir::read_from(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == c"." || name == c".." || skip.iter().any(|kept| kept.as_c_str() == name) {
            continue;
        }
        names.push(name.to_owned());
        if names.len() == BATCH {
            break;
        }
    }
    Ok(names)
}

/// A path for a report: valid UTF-8 as it is, any other byte as `\xNN`,
/// cut before [`PATH_SHOWN_MAX`] bytes without splitting a character or an
/// escape.
pub(super) fn render(raw: &[u8]) -> String {
    let mut out = String::new();
    for chunk in raw.utf8_chunks() {
        for ch in chunk.valid().chars() {
            if out.len() + ch.len_utf8() > PATH_SHOWN_MAX {
                return out;
            }
            out.push(ch);
        }
        for byte in chunk.invalid() {
            if out.len() + 4 > PATH_SHOWN_MAX {
                return out;
            }
            // Writing to a `String` cannot fail.
            let _ = write!(out, "\\x{byte:02x}");
        }
    }
    out
}

/// The path of the directory being emptied, relative to the slot's root,
/// kept only as far as a report shows it.
#[derive(Debug, Default)]
struct Shown {
    raw: Vec<u8>,
}

impl Shown {
    /// Enters `name`; returns the mark that leaves it again.
    fn push(&mut self, name: &CStr) -> usize {
        let mark = self.raw.len();
        Self::append(&mut self.raw, name.to_bytes());
        mark
    }

    /// Leaves the directory entered at `mark`.
    fn truncate(&mut self, mark: usize) {
        self.raw.truncate(mark);
    }

    /// The directory itself; `.` for the slot's root.
    fn here(&self) -> String {
        if self.raw.is_empty() {
            ".".to_owned()
        } else {
            render(&self.raw)
        }
    }

    /// The entry `name` in the directory.
    fn child(&self, name: &CStr) -> String {
        let mut raw = self.raw.clone();
        Self::append(&mut raw, name.to_bytes());
        render(&raw)
    }

    fn append(raw: &mut Vec<u8>, name: &[u8]) {
        let room = PATH_KEPT_MAX.saturating_sub(raw.len());
        if room == 0 {
            return;
        }
        if !raw.is_empty() {
            raw.push(b'/');
        }
        raw.extend_from_slice(&name[..name.len().min(room)]);
    }
}

/// The entry a wipe stopped at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Blocked {
    /// Relative to the slot's root; `.` is the root itself.
    pub(super) path: String,
    /// One of the fixed [`reasons`].
    pub(super) reason: &'static str,
}

impl From<Blocked> for BlockedEntry {
    fn from(blocked: Blocked) -> Self {
        Self {
            path: blocked.path,
            reason: blocked.reason.to_owned(),
        }
    }
}

/// A point in the walk at which a caller can stop it, as a kill would.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    /// The slot's root is open and checked; nothing is deleted yet.
    Opened,
    /// One more entry is gone; the count so far.
    Removed(u64),
    /// Every entry is gone; the filesystem is not yet synchronised.
    Emptied,
}

/// The caller's say at each [`Stage`]: `Break` stops the walk there.
pub(super) type Hook<'a> = dyn FnMut(Stage) -> ControlFlow<()> + 'a;

/// How a walk ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum WalkEnd {
    /// Every entry is gone and the filesystem is synchronised.
    Emptied,
    /// The walk stopped at an entry it could not remove.
    Blocked(Blocked),
    /// The hook stopped the walk.
    Stopped,
}

/// What a walk did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Walked {
    /// The entries this run removed.
    pub(super) removed: u64,
    pub(super) end: WalkEnd,
}

/// Why the walk stops early.
#[derive(Debug)]
enum Stop {
    Blocked(Blocked),
    Hook,
}

fn blocked(path: String, reason: &'static str) -> Stop {
    Stop::Blocked(Blocked { path, reason })
}

/// A filesystem call that failed at `path`: said on standard error with
/// its cause, and reported as [`reasons::IO_ERROR`].
fn failed(path: String, what: &str, err: impl Display) -> Stop {
    // A failed write to standard error changes nothing: the report names
    // the entry.
    let _ = writeln!(
        io::stderr(),
        "stratum-runner wipe-slot: {what} failed at {path}: {err}"
    );
    blocked(path, reasons::IO_ERROR)
}

fn at(hook: &mut Hook<'_>, stage: Stage) -> Result<(), Stop> {
    match hook(stage) {
        ControlFlow::Continue(()) => Ok(()),
        ControlFlow::Break(()) => Err(Stop::Hook),
    }
}

/// What one entry turned out to be when it was examined for removal.
#[derive(Debug)]
enum Entry {
    /// Gone already.
    Gone,
    /// Removed now: it was not a directory, or was an empty one.
    Removed,
    /// Another owner's `lost+found` in the slot's root: left alone.
    Kept,
    /// A directory holding entries, open and checked.
    Directory(OwnedFd, Meta),
}

/// Where the directory being emptied is: only the slot's root may hold a
/// `lost+found` that is left alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// The slot's root.
    Root,
    /// A directory below it.
    Below,
}

/// One directory below the slot's root that the walk is inside.
#[derive(Debug)]
struct Level {
    /// Its device and inode, checked when the walk climbs back to it.
    id: (u64, u64),
    /// Leaves it in the shown path.
    mark: usize,
    /// Whether a listing of it ever showed an entry.
    listed: bool,
}

/// What every step of one walk compares against.
#[derive(Debug)]
struct Walk {
    /// The slot's root, as opened.
    root: Meta,
    /// This process's user.
    uid: u32,
}

impl Walk {
    /// Refuses `meta`, shown as `shown`, unless it is shown to be on the
    /// root's mount.
    fn check_mount(&self, meta: &Meta, shown: &dyn Fn() -> String) -> Result<(), Stop> {
        match self.root.mount_check(meta) {
            MountCheck::Same => Ok(()),
            MountCheck::Other => Err(blocked(shown(), reasons::MOUNT_POINT)),
            MountCheck::Unknown => Err(blocked(shown(), reasons::MOUNT_ID_UNAVAILABLE)),
        }
    }

    /// Examines `name` in `dir` for removal: refuses another mount, keeps
    /// another owner's root-level `lost+found`, removes anything that is
    /// not a directory and any empty directory, and opens a directory of
    /// this user's that holds entries.
    fn examine(
        &self,
        dir: BorrowedFd<'_>,
        name: &CStr,
        place: Place,
        shown: &dyn Fn() -> String,
    ) -> Result<Entry, Stop> {
        let meta = match meta_at(dir, name) {
            Ok(meta) => meta,
            Err(err) if err.raw_os_error() == Some(Errno::NOENT.raw_os_error()) => {
                return Ok(Entry::Gone)
            }
            Err(err) => return Err(failed(shown(), "examining the entry", err)),
        };
        self.check_mount(&meta, shown)?;
        if meta.kind != FileType::Directory {
            // A link, FIFO or socket included: the name goes, never what a
            // link points to.
            return unlink(dir, name, shown);
        }
        if place == Place::Root && name == LOST_AND_FOUND && meta.uid != self.uid {
            return Ok(Entry::Kept);
        }
        // An empty directory needs no permission on itself to be removed,
        // whoever owns it.
        match rustix::fs::unlinkat(dir, name, AtFlags::REMOVEDIR) {
            Ok(()) => return Ok(Entry::Removed),
            Err(Errno::NOENT) => return Ok(Entry::Gone),
            // Swapped for something else since it was examined.
            Err(Errno::NOTDIR) => return unlink(dir, name, shown),
            Err(_) if meta.uid != self.uid => return Err(blocked(shown(), reasons::NOT_OWNED)),
            Err(Errno::NOTEMPTY | Errno::EXIST) => {}
            Err(err) => return Err(failed(shown(), "removing the directory", err)),
        }
        self.open_directory(dir, name, &meta, shown)
    }

    /// Opens the directory `name`, examined as `meta`, repairing its
    /// permissions first if its owner took them away, and checks that what
    /// was opened is what was examined, on the root's mount.
    fn open_directory(
        &self,
        dir: BorrowedFd<'_>,
        name: &CStr,
        meta: &Meta,
        shown: &dyn Fn() -> String,
    ) -> Result<Entry, Stop> {
        if meta.mode & OWNER_RWX != OWNER_RWX {
            self.repair(dir, name, meta, shown)?;
        }
        let child = match open_beneath(dir, name) {
            Ok(fd) => fd,
            Err(Errno::XDEV) => return Err(blocked(shown(), reasons::MOUNT_POINT)),
            // Swapped for a link or a file since it was examined: the name
            // goes, never what it points to.
            Err(Errno::LOOP | Errno::NOTDIR) => return unlink(dir, name, shown),
            Err(Errno::NOENT) => return Ok(Entry::Gone),
            Err(err) => return Err(failed(shown(), "opening the directory", err)),
        };
        let opened = meta_at(child.as_fd(), c"")
            .map_err(|err| failed(shown(), "examining the opened directory", err))?;
        if opened.kind != FileType::Directory || opened.id() != meta.id() {
            return Err(blocked(shown(), reasons::CHANGED));
        }
        self.check_mount(&opened, shown)?;
        Ok(Entry::Directory(child, opened))
    }

    /// Gives this user read, write and search on the directory `name`,
    /// examined as `meta`, through a descriptor checked to be that
    /// directory.
    fn repair(
        &self,
        dir: BorrowedFd<'_>,
        name: &CStr,
        meta: &Meta,
        shown: &dyn Fn() -> String,
    ) -> Result<(), Stop> {
        let handle = match open_handle(dir, name) {
            Ok(fd) => fd,
            // No longer a directory there: the open that follows finds the
            // same and removes the name.
            Err(Errno::LOOP | Errno::NOTDIR | Errno::NOENT) => return Ok(()),
            Err(err) => return Err(failed(shown(), "opening a handle on the directory", err)),
        };
        self.repair_handle(handle.as_fd(), meta, shown)
    }

    /// Checks that `handle` is the directory examined as `meta` and this
    /// user's, then adds the owner's permissions to its mode.
    fn repair_handle(
        &self,
        handle: BorrowedFd<'_>,
        meta: &Meta,
        shown: &dyn Fn() -> String,
    ) -> Result<(), Stop> {
        let held = meta_at(handle, c"")
            .map_err(|err| failed(shown(), "examining the directory's handle", err))?;
        if held.kind != FileType::Directory || held.uid != self.uid || held.id() != meta.id() {
            return Err(blocked(shown(), reasons::CHANGED));
        }
        if chmod_handle(handle, held.mode | OWNER_RWX) {
            Ok(())
        } else {
            Err(blocked(shown(), reasons::REPAIR_UNAVAILABLE))
        }
    }

    /// Opens `..` of `dir` and checks it is the directory `id` names, on
    /// the root's mount; `shown` is that parent.
    fn climb(
        &self,
        dir: BorrowedFd<'_>,
        id: (u64, u64),
        shown: &dyn Fn() -> String,
    ) -> Result<OwnedFd, Stop> {
        let up = open_dir_at(dir, c"..")
            .map_err(|err| failed(shown(), "returning to the directory", err))?;
        let meta = meta_at(up.as_fd(), c"")
            .map_err(|err| failed(shown(), "examining the directory returned to", err))?;
        if meta.id() != id {
            return Err(blocked(shown(), reasons::CHANGED));
        }
        self.check_mount(&meta, shown)?;
        Ok(up)
    }

    /// Removes every entry below `root`, counting into `removed`.
    fn empty(&self, root: &OwnedFd, removed: &mut u64, hook: &mut Hook<'_>) -> Result<(), Stop> {
        // The directory being emptied, when it is not the root.
        let mut below: Option<OwnedFd> = None;
        let mut levels: Vec<Level> = Vec::new();
        // Root-level names left alone.
        let mut kept: Vec<CString> = Vec::new();
        let mut shown = Shown::default();
        loop {
            let current = below.as_ref().map_or(root.as_fd(), AsFd::as_fd);
            let skip: &[CString] = if levels.is_empty() { &kept } else { &[] };
            let names = list_batch(current, skip)
                .map_err(|err| failed(shown.here(), "listing the directory", err))?;
            if names.is_empty() {
                let Some(level) = levels.pop() else {
                    return Ok(());
                };
                if !level.listed {
                    // `rmdir` said it held entries and a listing shows
                    // none: going round again would never end.
                    return Err(blocked(shown.here(), reasons::CHANGED));
                }
                shown.truncate(level.mark);
                let parent = levels.last().map_or(self.root.id(), |level| level.id);
                let up = self.climb(current, parent, &|| shown.here())?;
                // Back in the parent, the next listing finds the directory
                // just emptied and removes it.
                below = (!levels.is_empty()).then_some(up);
                continue;
            }
            if let Some(level) = levels.last_mut() {
                level.listed = true;
            }
            let place = if levels.is_empty() {
                Place::Root
            } else {
                Place::Below
            };
            let mut progressed = false;
            let mut descend = None;
            for name in names {
                match self.examine(current, &name, place, &|| shown.child(&name))? {
                    Entry::Gone => {}
                    Entry::Removed => {
                        progressed = true;
                        *removed += 1;
                        at(hook, Stage::Removed(*removed))?;
                    }
                    Entry::Kept => {
                        progressed = true;
                        kept.push(name);
                    }
                    Entry::Directory(fd, meta) => {
                        descend = Some((fd, meta, name));
                        break;
                    }
                }
            }
            match descend {
                Some((fd, meta, name)) => {
                    let mark = shown.push(&name);
                    levels.push(Level {
                        id: meta.id(),
                        mark,
                        listed: false,
                    });
                    below = Some(fd);
                }
                // Every listed name was gone when examined: a listing that
                // does not follow the directory would never end either.
                None if !progressed => return Err(blocked(shown.here(), reasons::CHANGED)),
                None => {}
            }
        }
    }
}

/// Removes the name `name` from `dir` when it is not a directory.
fn unlink(dir: BorrowedFd<'_>, name: &CStr, shown: &dyn Fn() -> String) -> Result<Entry, Stop> {
    match rustix::fs::unlinkat(dir, name, AtFlags::empty()) {
        Ok(()) => Ok(Entry::Removed),
        Err(Errno::NOENT) => Ok(Entry::Gone),
        Err(err) => Err(failed(shown(), "removing the entry", err)),
    }
}

/// Opens the slot's root at `workspace` and checks it: a directory of this
/// user's, on a mount the kernel names, the same directory by handle and
/// once opened. Its owner's permissions are restored first if they were
/// taken away.
fn open_root(workspace: &Path, uid: u32) -> Result<(OwnedFd, Meta), Stop> {
    let here = || ".".to_owned();
    let path = CString::new(workspace.as_os_str().as_bytes())
        .ok()
        .filter(|path| !path.is_empty())
        .ok_or_else(|| failed(here(), "reading the slot's path", "not a path"))?;
    let seen = meta_at(CWD, &path).map_err(|err| failed(here(), "examining the slot", err))?;
    if seen.kind != FileType::Directory {
        return Err(blocked(here(), reasons::CHANGED));
    }
    if seen.uid != uid {
        return Err(blocked(here(), reasons::NOT_OWNED));
    }
    if seen.mount.is_none() {
        return Err(blocked(here(), reasons::MOUNT_ID_UNAVAILABLE));
    }
    let handle = open_handle(CWD, &path)
        .map_err(|err| failed(here(), "opening a handle on the slot", err))?;
    let walk = Walk { root: seen, uid };
    if seen.mode & OWNER_RWX == OWNER_RWX {
        let held = meta_at(handle.as_fd(), c"")
            .map_err(|err| failed(here(), "examining the slot's handle", err))?;
        if held.kind != FileType::Directory || held.id() != seen.id() {
            return Err(blocked(here(), reasons::CHANGED));
        }
    } else {
        walk.repair_handle(handle.as_fd(), &seen, &here)?;
    }
    // Through the handle, so the directory opened is the one checked.
    let root =
        open_dir_at(handle.as_fd(), c".").map_err(|err| failed(here(), "opening the slot", err))?;
    let opened = meta_at(root.as_fd(), c"")
        .map_err(|err| failed(here(), "examining the opened slot", err))?;
    if opened.kind != FileType::Directory || opened.id() != seen.id() {
        return Err(blocked(here(), reasons::CHANGED));
    }
    walk.check_mount(&opened, &here)?;
    Ok((root, opened))
}

/// Sets the emptied root's mode back to the owner's alone and
/// synchronises the filesystem, so the deletions are on disk before
/// anyone is told the slot is empty.
fn finish(root: &OwnedFd, hook: &mut Hook<'_>) -> Result<(), Stop> {
    let here = || ".".to_owned();
    at(hook, Stage::Emptied)?;
    rustix::fs::fchmod(root, Mode::from_raw_mode(OWNER_RWX))
        .map_err(|err| failed(here(), "setting the slot's mode", err))?;
    sync_filesystem(root.as_fd()).map_err(|err| {
        let _ = writeln!(
            io::stderr(),
            "stratum-runner wipe-slot: synchronising the filesystem failed: {err}"
        );
        blocked(here(), reasons::SYNC_FAILED)
    })
}

/// Deletes every entry of the slot at `workspace`, stopping at the first
/// it cannot remove.
///
/// `hook` is called at each [`Stage`]; `ControlFlow::Break` stops the walk
/// there, as a kill would. Emptying a slot that is already empty is
/// success. Nothing here returns an error: every refusal names an entry.
pub(super) fn wipe(workspace: &Path, hook: &mut Hook<'_>) -> Walked {
    let uid = rustix::process::getuid().as_raw();
    let mut removed = 0;
    let end = match open_root(workspace, uid) {
        Ok((root, meta)) => {
            let walk = Walk { root: meta, uid };
            let emptied = at(hook, Stage::Opened)
                .and_then(|()| walk.empty(&root, &mut removed, hook))
                .and_then(|()| finish(&root, hook));
            match emptied {
                Ok(()) => WalkEnd::Emptied,
                Err(Stop::Hook) => WalkEnd::Stopped,
                Err(Stop::Blocked(entry)) => {
                    // What was removed should reach the disk too; the
                    // report says blocked whether or not it does.
                    let _ = rustix::fs::fsync(&root);
                    WalkEnd::Blocked(entry)
                }
            }
        }
        Err(Stop::Blocked(entry)) => WalkEnd::Blocked(entry),
        Err(Stop::Hook) => WalkEnd::Stopped,
    };
    Walked { removed, end }
}

/// Test seams, for this thread only: make `statx` appear to report no
/// mount IDs, report one directory as a mount of its own (by name, or only
/// once opened), report one entry as another user's, hide `openat2` or
/// `/proc/self/fd`, or fail the final synchronisation. Mounts and other
/// owners cannot be made in a test without privileges, so this is how
/// those refusals are exercised on any host.
#[cfg(test)]
pub(super) mod seam {
    use std::cell::Cell;

    use super::Meta;

    thread_local! {
        static NO_MOUNT_ID: Cell<bool> = const { Cell::new(false) };
        static OWN_MOUNT: Cell<Option<(u64, u64)>> = const { Cell::new(None) };
        static MOUNT_WHEN_OPENED: Cell<Option<(u64, u64)>> = const { Cell::new(None) };
        static FOREIGN_OWNER: Cell<Option<(u64, u64)>> = const { Cell::new(None) };
        static NO_OPENAT2: Cell<bool> = const { Cell::new(false) };
        static NO_PROC_FD: Cell<bool> = const { Cell::new(false) };
        static SYNC_FAILS: Cell<bool> = const { Cell::new(false) };
    }

    /// From now on, on this thread, `statx` reports no mount ID.
    pub(in super::super) fn hide_mount_ids() {
        NO_MOUNT_ID.with(|flag| flag.set(true));
    }

    /// From now on, on this thread, the entry with this device and inode
    /// reports a mount ID of its own.
    pub(in super::super) fn own_mount(id: (u64, u64)) {
        OWN_MOUNT.with(|slot| slot.set(Some(id)));
    }

    /// From now on, on this thread, the entry with this device and inode
    /// reports the root's mount ID by name and one of its own once it is
    /// opened: a mount that appeared between the two.
    pub(in super::super) fn own_mount_when_opened(id: (u64, u64)) {
        MOUNT_WHEN_OPENED.with(|slot| slot.set(Some(id)));
    }

    /// From now on, on this thread, the entry with this device and inode
    /// reports another owner.
    pub(in super::super) fn foreign_owner(id: (u64, u64)) {
        FOREIGN_OWNER.with(|slot| slot.set(Some(id)));
    }

    /// From now on, on this thread, `openat2` is not tried.
    pub(in super::super) fn hide_openat2() {
        NO_OPENAT2.with(|flag| flag.set(true));
    }

    /// From now on, on this thread, `/proc/self/fd` cannot be used.
    pub(in super::super) fn hide_proc_fd() {
        NO_PROC_FD.with(|flag| flag.set(true));
    }

    /// From now on, on this thread, synchronising the filesystem fails.
    pub(in super::super) fn fail_sync() {
        SYNC_FAILS.with(|flag| flag.set(true));
    }

    pub(super) fn openat2_hidden() -> bool {
        NO_OPENAT2.with(Cell::get)
    }

    pub(super) fn proc_fd_hidden() -> bool {
        NO_PROC_FD.with(Cell::get)
    }

    pub(super) fn sync_fails() -> bool {
        SYNC_FAILS.with(Cell::get)
    }

    /// How an entry's metadata was read.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum Seen {
        /// By its name in its parent.
        ByName,
        /// From an open descriptor of the entry itself.
        ByDescriptor,
    }

    pub(super) fn adjust(mut meta: Meta, seen: Seen) -> Meta {
        let id = Some(meta.id());
        if NO_MOUNT_ID.with(Cell::get) {
            meta.mount = None;
        } else if OWN_MOUNT.with(Cell::get) == id
            || (seen == Seen::ByDescriptor && MOUNT_WHEN_OPENED.with(Cell::get) == id)
        {
            meta.mount = meta.mount.map(|mount| mount ^ 0x5a5a_5a5a);
        }
        if FOREIGN_OWNER.with(Cell::get) == id {
            meta.uid = meta.uid.wrapping_add(1);
        }
        meta
    }
}

#[cfg(test)]
mod tests;
