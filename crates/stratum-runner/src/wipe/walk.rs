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
//!   is: the slot's root, the directory being emptied (its entries are
//!   read through that same descriptor), and for a moment its parent
//!   (reached through `..` and checked by device and inode), a directory
//!   about to be entered or a handle used to repair permissions.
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
//! - **Memory is bounded as well as descriptors**, whatever the tree's
//!   width or depth. The walk runs under a memory limit on a tree its
//!   owner chose.
//!   - *Width.* It never holds a directory's names: it reads one directory
//!     stream, removing each entry as it is read, and when the stream ends
//!     reads the directory again from its beginning. Only a reading from
//!     the beginning that shows nothing proves a directory empty.
//!   - *Depth.* An empty directory is removed with `rmdir` from its parent
//!     without being opened, so a level costs only its device, inode, its
//!     place in the shown path and the position in its parent's stream to
//!     come back to. The walk is inside at most [`MAX_DEPTH`] directories
//!     at once. A directory that would be one deeper is not entered: it is
//!     moved, by one `renameat2` that replaces nothing, to a name of the
//!     walk's own in the slot's root (on the same mount, or the move
//!     fails), where it is an entry like any other and is emptied later
//!     from depth one. A walk killed after such a move leaves an ordinary
//!     directory in the root, which the next run removes.
//! - **Time is linear in the number of entries.** After emptying a
//!   directory the walk climbs and resumes its parent's stream at the
//!   position of the directory it left, instead of reading the parent
//!   from its beginning. A position the filesystem does not honour costs
//!   time only: every entry is examined afresh wherever it is read.
//! - **The walk stops at the first entry it cannot remove** and names it,
//!   with one of the fixed [`reasons`](super::reasons).
//! - A root-level `lost+found` directory of another owner is kept and not
//!   counted: `mkfs.ext4` makes it as host root, and this user can neither
//!   read nor remove it.
//! - **The root's own inode is cleaned.** Before a slot is called emptied
//!   its root loses every extended attribute and inode flag its owner
//!   could have set (`user.*`, POSIX ACLs), and its mode is set to
//!   [`SLOT_ROOT_MODE`] exactly. If any of that cannot be done the wipe is
//!   blocked at `.`.
//! - **A shown path is printable.** [`render`] escapes every byte that is
//!   not valid UTF-8, every control character, every invisible or
//!   direction-changing character and the backslash itself as `\xNN`.

use std::ffi::{CStr, CString};
use std::fmt::{Display, Write as _};
use std::io::{self, Write as _};
use std::ops::ControlFlow;
use std::os::fd::{AsFd, AsRawFd as _, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;

use rustix::fs::{
    AtFlags, Dir, FileType, IFlags, Mode, OFlags, RenameFlags, ResolveFlags, SeekFrom, StatxFlags,
    CWD,
};
use rustix::io::Errno;
use stratum_work_wire::runner::BlockedEntry;

use super::{reasons, Filesystem};

/// The most directories below the slot's root the walk is inside at once.
///
/// A level costs one [`Level`] (32 bytes), so the levels never take more
/// than 128 KiB of the wipe container's 256 MiB, however deep the tree
/// its owner left. A directory one deeper than this is moved to the
/// slot's root instead of being entered (see [`Walk::hoist`]).
///
/// The value is above anything a path can name: `PATH_MAX` is 4096 bytes
/// and a level takes at least two, so a tree deeper than about 2000
/// levels can only have been built by descriptor, on purpose. It is kept
/// low for time as well as memory. Opening `..` costs the kernel a walk
/// over every ancestor when the mount's root is not the filesystem's own
/// root (`path_connected`); the limit bounds that walk. Raising the value
/// raises both costs in proportion; lowering it costs one `rename` for
/// each directory found at the limit.
pub(super) const MAX_DEPTH: usize = 4_096;

/// What the name of a directory moved to the slot's root begins with; a
/// number the walk counts up follows. A name of that form already in the
/// root is never replaced: the walk takes the next number.
pub(super) const HOISTED_PREFIX: &str = ".stratum-wipe-hoisted-";

/// The mode of a fresh slot's root, and of the root of a slot reported
/// emptied: the owner's alone, with no set-ID or sticky bit.
pub(super) const SLOT_ROOT_MODE: u32 = 0o700;

/// The most bytes the kernel returns for one file's attribute names
/// (`XATTR_LIST_MAX`).
const XATTR_LIST_MAX: usize = 65_536;

/// `FS_CASEFOLD_FL`: names in the directory compare without case. Its
/// owner can set it on an empty directory of a filesystem with the
/// feature; rustix does not name it.
const CASEFOLD_FLAG: u32 = 0x4000_0000;

/// The most bytes of an entry's path a report carries.
pub(super) const PATH_SHOWN_MAX: usize = 1024;

/// The most bytes of a path the walk keeps: a little more than it shows,
/// so a character cut by this limit is never shown.
const PATH_KEPT_MAX: usize = PATH_SHOWN_MAX + 8;

/// Read, write and search for the owner: what the walk needs on a
/// directory it empties.
const OWNER_RWX: u32 = SLOT_ROOT_MODE;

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

/// Moves the directory `name` in `dir` to `target` in `root`, replacing
/// nothing: `EEXIST` when the target name is taken.
///
/// Where the kernel or the filesystem has no `renameat2` the target is
/// examined first and a plain `rename` follows; nothing else writes to the
/// slot while it is wiped, and a plain `rename` of a directory can at most
/// replace an empty directory.
fn rename_no_replace(
    dir: BorrowedFd<'_>,
    name: &CStr,
    root: BorrowedFd<'_>,
    target: &CStr,
) -> rustix::io::Result<()> {
    if renameat2_usable() {
        let moved = rustix::fs::renameat_with(dir, name, root, target, RenameFlags::NOREPLACE);
        if !matches!(moved, Err(Errno::NOSYS | Errno::INVAL)) {
            return moved;
        }
    }
    match rustix::fs::statx(root, target, AtFlags::SYMLINK_NOFOLLOW, StatxFlags::TYPE) {
        Ok(_) => Err(Errno::EXIST),
        Err(Errno::NOENT) => rustix::fs::renameat(dir, name, root, target),
        Err(err) => Err(err),
    }
}

/// Whether `renameat2` may be tried.
fn renameat2_usable() -> bool {
    #[cfg(test)]
    if seam::renameat2_hidden() {
        return false;
    }
    true
}

/// Whether an extended attribute of this name is one a directory's owner
/// can set without a capability: the `user.` namespace, and the POSIX
/// access and default ACLs. Other namespaces (`security.`, `trusted.`)
/// need a capability no job has, and may be the host's own labels.
fn is_tenant_attribute(name: &[u8]) -> bool {
    name.starts_with(b"user.") || name.starts_with(b"system.posix_acl_")
}

/// The names of the extended attributes on `fd` that its owner could have
/// set. None on a filesystem without extended attributes.
///
/// # Errors
///
/// The listing's error: the attributes are then not known to be absent.
pub(super) fn tenant_attributes(fd: BorrowedFd<'_>) -> rustix::io::Result<Vec<CString>> {
    let mut buffer = vec![0_u8; XATTR_LIST_MAX];
    let len = match rustix::fs::flistxattr(fd, &mut buffer[..]) {
        Ok(len) => len,
        Err(Errno::NOTSUP) => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    let listed = buffer.get(..len).unwrap_or(&buffer);
    Ok(listed
        .split(|byte| *byte == 0)
        .filter(|name| is_tenant_attribute(name))
        .filter_map(|name| CString::new(name).ok())
        .collect())
}

/// The inode flags a directory's owner can set without a capability.
/// Immutable and append-only need `CAP_LINUX_IMMUTABLE` and journalled
/// data `CAP_SYS_RESOURCE`, which no job has; the flags the filesystem
/// sets itself (an indexed directory, extents) are not the owner's.
fn tenant_flags() -> IFlags {
    IFlags::SYNC
        | IFlags::DIRSYNC
        | IFlags::NOATIME
        | IFlags::NODUMP
        | IFlags::NOCOW
        | IFlags::COMPRESSED
        | IFlags::NOTAIL
        | IFlags::SECURE_REMOVAL
        | IFlags::UNRM
        | IFlags::TOPDIR
        | IFlags::PROJECT_INHERIT
        | IFlags::from_bits_retain(CASEFOLD_FLAG)
}

/// All the inode flags of `fd`; none on a filesystem that has no inode
/// flags.
fn inode_flags(fd: BorrowedFd<'_>) -> rustix::io::Result<IFlags> {
    #[cfg(test)]
    if let Some(flags) = seam::root_flags() {
        return Ok(IFlags::from_bits_retain(flags));
    }
    match rustix::fs::ioctl_getflags(fd) {
        Ok(flags) => Ok(flags),
        Err(Errno::NOTTY | Errno::NOTSUP) => Ok(IFlags::empty()),
        Err(err) => Err(err),
    }
}

/// The inode flags set on `fd` that its owner could have set, as
/// `FS_IOC_GETFLAGS` gives them. Zero on a filesystem without inode flags.
///
/// # Errors
///
/// The read's error: the flags are then not known to be clear.
pub(super) fn tenant_flags_set(fd: BorrowedFd<'_>) -> rustix::io::Result<u32> {
    Ok((inode_flags(fd)? & tenant_flags()).bits())
}

/// Removes from the directory `fd` every extended attribute and inode
/// flag its owner could have set. What it could not remove is found by the
/// caller's own look afterwards.
fn clear_tenant_metadata(fd: BorrowedFd<'_>) {
    #[cfg(test)]
    if seam::root_metadata_kept() {
        return;
    }
    let complain = |what: &str, err: Errno| {
        let _ = writeln!(
            io::stderr(),
            "stratum-runner wipe-slot: {what} the slot's root failed: {err}"
        );
    };
    match tenant_attributes(fd) {
        Ok(names) => {
            for name in names {
                // Removing the access ACL leaves the mode's own bits; the
                // caller sets the mode afterwards.
                match rustix::fs::fremovexattr(fd, name.as_c_str()) {
                    Ok(()) | Err(Errno::NODATA) => {}
                    Err(err) => complain("removing an extended attribute of", err),
                }
            }
        }
        Err(err) => complain("listing the extended attributes of", err),
    }
    match inode_flags(fd) {
        Ok(flags) if flags.intersects(tenant_flags()) => {
            if let Err(err) = rustix::fs::ioctl_setflags(fd, flags.difference(tenant_flags())) {
                complain("clearing the inode flags of", err);
            }
        }
        Ok(_) => {}
        Err(err) => complain("reading the inode flags of", err),
    }
}

/// One reading of a directory, entry by entry, through a descriptor of
/// the directory that it owns.
///
/// Entries are removed while the stream is read. A stream may then skip or
/// repeat entries that were added or removed, never ones left alone, so
/// the end of a stream is not proof of an empty directory: only a pass
/// that began at the directory's beginning and showed no entry is. Memory
/// is one buffer of directory entries, whatever the directory holds
/// (rustix stops growing it at 1024 entry headers' worth, some tens of
/// KiB).
struct Listing {
    dir: Dir,
    /// The stream position after the last entry read: where the next entry
    /// is, as `d_off` gives it.
    position: u64,
    /// Whether this pass began at the directory's beginning.
    from_start: bool,
    /// Whether this pass showed an entry the walk does not keep.
    seen: bool,
    /// Whether this pass removed an entry, moved one or was left for a
    /// directory below.
    progressed: bool,
}

impl std::fmt::Debug for Listing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Listing")
            .field("position", &self.position)
            .field("from_start", &self.from_start)
            .field("seen", &self.seen)
            .field("progressed", &self.progressed)
            .finish_non_exhaustive()
    }
}

impl Listing {
    /// Reads the directory `fd` from `position`: 0 is its beginning, and
    /// anything else a position an earlier reading of it gave. A position
    /// the filesystem will not seek to is read as the beginning, which
    /// costs time and nothing else.
    fn open(fd: OwnedFd, position: u64) -> rustix::io::Result<Self> {
        #[cfg(test)]
        seam::count_listing();
        let position = match position {
            0 => 0,
            wanted => match rustix::fs::seek(&fd, SeekFrom::Start(wanted)) {
                Ok(_) => wanted,
                Err(_) => rustix::fs::seek(&fd, SeekFrom::Start(0))?,
            },
        };
        #[cfg(test)]
        if position == 0 {
            seam::count_from_start();
        }
        Ok(Self {
            dir: Dir::new(fd)?,
            position,
            from_start: position == 0,
            seen: false,
            progressed: false,
        })
    }

    /// The directory itself, for calls relative to it. They neither read
    /// nor move the stream.
    fn fd(&self) -> rustix::io::Result<BorrowedFd<'_>> {
        self.dir.fd()
    }

    /// The next name that is not `.` or `..`, and the position it was read
    /// from; `None` at the end of this pass.
    fn next(&mut self) -> rustix::io::Result<Option<(CString, u64)>> {
        loop {
            let Some(entry) = self.dir.read() else {
                return Ok(None);
            };
            let entry = entry?;
            let before = self.position;
            // A position that cannot be a position reads as the
            // beginning, which is always a place to resume from.
            self.position = u64::try_from(entry.offset()).unwrap_or(0);
            #[cfg(test)]
            seam::count_read();
            let name = entry.file_name();
            if name != c"." && name != c".." {
                return Ok(Some((name.to_owned(), before)));
            }
        }
    }

    /// At the end of a pass: whether it proves the directory empty. Only
    /// a pass from the directory's beginning that showed no entry does.
    fn shows_empty(&self) -> bool {
        self.from_start && !self.seen
    }

    /// Begins another pass, at the directory's beginning.
    fn restart(&mut self) {
        #[cfg(test)]
        seam::count_from_start();
        self.dir.rewind();
        self.position = 0;
        self.from_start = true;
        self.seen = false;
        self.progressed = false;
    }
}

/// Whether `ch` could change how the text around it is shown: a control
/// character (C0, DEL, C1), a character that is invisible or breaks a
/// line, or one that changes the direction of text.
fn is_unsafe_to_show(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{061c}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

/// A path for a report, in printable characters only.
///
/// Text is kept as it is. Every byte that is not valid UTF-8, every byte
/// of a character that is [unsafe to show](is_unsafe_to_show) and every
/// backslash is written `\xNN`, so a backslash in the result always begins
/// an escape the walk wrote. The result is cut before [`PATH_SHOWN_MAX`]
/// bytes without splitting a character or an escape.
///
/// This is the one place a tenant's file name becomes text: the wipe
/// report's `blocked[].path`, which the runner passes on as the
/// `blocked` entries of `workspace_wipe_incomplete`, and the wipe
/// container's standard error.
pub(super) fn render(raw: &[u8]) -> String {
    let mut out = String::new();
    // `false` when the escape does not fit. Writing to a `String` cannot
    // fail.
    let escape = |out: &mut String, byte: u8| {
        let fits = out.len() + 4 <= PATH_SHOWN_MAX;
        if fits {
            let _ = write!(out, "\\x{byte:02x}");
        }
        fits
    };
    for chunk in raw.utf8_chunks() {
        for ch in chunk.valid().chars() {
            if ch == '\\' || is_unsafe_to_show(ch) {
                let mut bytes = [0_u8; 4];
                let encoded = ch.encode_utf8(&mut bytes).as_bytes();
                // A character's escapes are shown together or not at all.
                if out.len() + 4 * encoded.len() > PATH_SHOWN_MAX {
                    return out;
                }
                for byte in encoded {
                    escape(&mut out, *byte);
                }
            } else {
                if out.len() + ch.len_utf8() > PATH_SHOWN_MAX {
                    return out;
                }
                out.push(ch);
            }
        }
        for byte in chunk.invalid() {
            if !escape(&mut out, *byte) {
                return out;
            }
        }
    }
    out
}

/// `text` with every character that is [unsafe to show](is_unsafe_to_show)
/// written as the `\xNN` of its bytes, cut as [`render`] cuts.
///
/// [`render`] already writes a path this way, and this changes nothing in
/// what it wrote (a backslash is kept, so its escapes stay as they are).
/// The runner applies it to what it reads from a wipe report before
/// passing it on, so the answer of `POST /v1/slots/{slot}/wipe` is
/// printable whatever wrote the report file.
pub(crate) fn printable(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if is_unsafe_to_show(ch) {
            let mut bytes = [0_u8; 4];
            let encoded = ch.encode_utf8(&mut bytes).as_bytes();
            if out.len() + 4 * encoded.len() > PATH_SHOWN_MAX {
                break;
            }
            for byte in encoded {
                // Writing to a `String` cannot fail.
                let _ = write!(out, "\\x{byte:02x}");
            }
        } else {
            if out.len() + ch.len_utf8() > PATH_SHOWN_MAX {
                break;
            }
            out.push(ch);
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
    /// One more directory at the depth limit was moved to the slot's
    /// root; how many so far.
    Hoisted(u64),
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
    /// The filesystem of the slot's root, read from the descriptor the
    /// walk emptied; `None` when the root was never opened.
    pub(super) filesystem: Option<Filesystem>,
    /// The most bytes of per-level state the walk held room for at once:
    /// what its depth costs in memory.
    pub(super) level_bytes_peak: usize,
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

/// One directory below the slot's root that the walk is inside. This is
/// all the walk keeps per level; [`MAX_DEPTH`] bounds how many there are.
#[derive(Debug)]
struct Level {
    /// Its device and inode, checked when the walk climbs back to it.
    id: (u64, u64),
    /// Leaves it in the shown path.
    mark: usize,
    /// Where its entry is in its parent's stream: the parent is read on
    /// from there once this directory is empty.
    resume: u64,
}

/// What a walk counts as it goes.
#[derive(Debug, Default)]
struct Tally {
    /// The entries removed.
    removed: u64,
    /// The directories moved to the slot's root.
    hoisted: u64,
    /// The next number for a moved directory's name. It never goes back,
    /// so no name is tried twice in one run.
    next_name: u64,
    /// See [`Walked::level_bytes_peak`].
    level_bytes_peak: usize,
}

/// What every step of one walk compares against.
#[derive(Debug)]
struct Walk {
    /// The slot's root, as opened.
    root: Meta,
    /// This process's user.
    uid: u32,
    /// The most directories below the root the walk is inside at once: at
    /// least one, and [`MAX_DEPTH`] outside tests.
    max_depth: usize,
}

/// The depth limit of a walk.
fn max_depth() -> usize {
    #[cfg(test)]
    if let Some(depth) = seam::max_depth() {
        return depth.max(1);
    }
    MAX_DEPTH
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

    /// Moves the directory `name` in `dir`, which is at the depth limit,
    /// to a fresh name in the slot's root, so the walk never goes deeper
    /// than [`MAX_DEPTH`].
    ///
    /// The name is [`HOISTED_PREFIX`] and the walk's own count. The move
    /// replaces nothing: a name of that form its owner left in the root
    /// only makes the walk take the next number, and since the count never
    /// goes back, such names cost one refused call each in a whole run. A
    /// move cannot leave the filesystem (`EXDEV` is reported as a mount
    /// point), needs no permission the walk did not already repair, and is
    /// one system call. The moved directory is not entered here: it is
    /// found again when the root is read, and examined like any entry.
    fn hoist(
        dir: BorrowedFd<'_>,
        name: &CStr,
        root: BorrowedFd<'_>,
        tally: &mut Tally,
        shown: &dyn Fn() -> String,
    ) -> Result<(), Stop> {
        loop {
            let target = CString::new(format!("{HOISTED_PREFIX}{}", tally.next_name))
                .map_err(|err| failed(shown(), "naming the moved directory", err))?;
            tally.next_name = tally.next_name.saturating_add(1);
            match rename_no_replace(dir, name, root, &target) {
                Ok(()) => {
                    tally.hoisted += 1;
                    return Ok(());
                }
                // Gone since it was opened: nothing is left to move.
                Err(Errno::NOENT) => return Ok(()),
                // The name is taken: the next number.
                Err(Errno::EXIST | Errno::NOTEMPTY) if tally.next_name < u64::MAX => {}
                Err(Errno::XDEV) => return Err(blocked(shown(), reasons::MOUNT_POINT)),
                Err(err) => {
                    return Err(failed(
                        shown(),
                        "moving the directory to the slot's root",
                        err,
                    ))
                }
            }
        }
    }

    /// Opens a reading of the directory `fd` from `position`; `shown` is
    /// that directory.
    fn list(fd: OwnedFd, position: u64, shown: &Shown) -> Result<Listing, Stop> {
        Listing::open(fd, position)
            .map_err(|err| failed(shown.here(), "reading the directory", err))
    }

    /// Removes every entry below `root`, counting into `tally`.
    fn empty(&self, root: &OwnedFd, tally: &mut Tally, hook: &mut Hook<'_>) -> Result<(), Stop> {
        let mut levels: Vec<Level> = Vec::new();
        let mut shown = Shown::default();
        // The root is read through a descriptor of its own, so the one
        // the caller holds keeps no position.
        let first = open_dir_at(root.as_fd(), c".")
            .map_err(|err| failed(shown.here(), "opening the slot to read it", err))?;
        // The directory being emptied.
        let mut listing = Self::list(first, 0, &shown)?;
        // Whether any reading of that directory, since the walk entered
        // it, showed an entry. The root may be empty from the start.
        let mut ever_listed = true;
        loop {
            let next = listing
                .next()
                .map_err(|err| failed(shown.here(), "listing the directory", err))?;
            let Some((name, before)) = next else {
                if !listing.shows_empty() {
                    if listing.seen && !listing.progressed {
                        // Every name shown was gone when examined: a
                        // listing that does not follow the directory
                        // would never end.
                        return Err(blocked(shown.here(), reasons::CHANGED));
                    }
                    // The end of a stream proves nothing while entries
                    // were being removed: read from the beginning.
                    listing.restart();
                    continue;
                }
                // Read from its beginning, the directory shows nothing.
                let Some(level) = levels.pop() else {
                    return Ok(());
                };
                if !ever_listed {
                    // `rmdir` said it held entries and no reading shows
                    // one: going round again would never end.
                    return Err(blocked(shown.here(), reasons::CHANGED));
                }
                shown.truncate(level.mark);
                let parent = levels.last().map_or(self.root.id(), |level| level.id);
                let here = listing
                    .fd()
                    .map_err(|err| failed(shown.here(), "returning to the directory", err))?;
                let up = self.climb(here, parent, &|| shown.here())?;
                // Back in the parent, at the entry of the directory just
                // emptied: the next name read is that directory, and it
                // is removed.
                listing = Self::list(up, level.resume, &shown)?;
                ever_listed = true;
                continue;
            };
            ever_listed = true;
            let place = if levels.is_empty() {
                Place::Root
            } else {
                Place::Below
            };
            let current = listing
                .fd()
                .map_err(|err| failed(shown.here(), "using the directory", err))?;
            match self.examine(current, &name, place, &|| shown.child(&name))? {
                Entry::Gone => listing.seen = true,
                Entry::Kept => {}
                Entry::Removed => {
                    listing.seen = true;
                    listing.progressed = true;
                    tally.removed += 1;
                    at(hook, Stage::Removed(tally.removed))?;
                }
                Entry::Directory(fd, _) if levels.len() >= self.max_depth => {
                    // One level too deep to enter: it goes to the root.
                    drop(fd);
                    Self::hoist(current, &name, root.as_fd(), tally, &|| shown.child(&name))?;
                    listing.seen = true;
                    listing.progressed = true;
                    at(hook, Stage::Hoisted(tally.hoisted))?;
                }
                Entry::Directory(fd, meta) => {
                    let mark = shown.push(&name);
                    levels.push(Level {
                        id: meta.id(),
                        mark,
                        resume: before,
                    });
                    tally.level_bytes_peak = tally
                        .level_bytes_peak
                        .max(levels.capacity().saturating_mul(size_of::<Level>()));
                    listing = Self::list(fd, 0, &shown)?;
                    ever_listed = false;
                }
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
    let walk = Walk {
        root: seen,
        uid,
        max_depth: max_depth(),
    };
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

/// Cleans the emptied root's own inode and synchronises the filesystem,
/// so the deletions are on disk before anyone is told the slot is empty.
///
/// The root is the one inode the previous owner owned that a wipe does not
/// delete. It loses every extended attribute and inode flag its owner
/// could set, its mode becomes [`SLOT_ROOT_MODE`], and all three are read
/// back: anything left is blocked [`reasons::ROOT_METADATA`] at `.`.
fn finish(root: &OwnedFd, hook: &mut Hook<'_>) -> Result<(), Stop> {
    let here = || ".".to_owned();
    at(hook, Stage::Emptied)?;
    clear_tenant_metadata(root.as_fd());
    // After the attributes: removing an access ACL leaves the group bits
    // it masked.
    rustix::fs::fchmod(root, Mode::from_raw_mode(SLOT_ROOT_MODE))
        .map_err(|err| failed(here(), "setting the slot's mode", err))?;
    let clean = meta_at(root.as_fd(), c"").is_ok_and(|meta| meta.mode == SLOT_ROOT_MODE)
        && tenant_attributes(root.as_fd()).is_ok_and(|names| names.is_empty())
        && tenant_flags_set(root.as_fd()).is_ok_and(|flags| flags == 0);
    if !clean {
        return Err(blocked(here(), reasons::ROOT_METADATA));
    }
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
    let mut tally = Tally::default();
    let mut filesystem = None;
    let end = match open_root(workspace, uid) {
        Ok((root, meta)) => {
            // Of the descriptor everything below is removed through.
            filesystem = Filesystem::of(&root);
            let walk = Walk {
                root: meta,
                uid,
                max_depth: max_depth(),
            };
            let emptied = at(hook, Stage::Opened)
                .and_then(|()| walk.empty(&root, &mut tally, hook))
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
    Walked {
        removed: tally.removed,
        end,
        filesystem,
        level_bytes_peak: tally.level_bytes_peak,
    }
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
        static NO_RENAMEAT2: Cell<bool> = const { Cell::new(false) };
        static MAX_DEPTH: Cell<Option<usize>> = const { Cell::new(None) };
        static KEEP_ROOT_METADATA: Cell<bool> = const { Cell::new(false) };
        static ROOT_FLAGS: Cell<Option<u32>> = const { Cell::new(None) };
        static LISTINGS: Cell<u64> = const { Cell::new(0) };
        static READS: Cell<u64> = const { Cell::new(0) };
        static FROM_START: Cell<u64> = const { Cell::new(0) };
    }

    /// From now on, on this thread, `renameat2` is not tried.
    pub(in super::super) fn hide_renameat2() {
        NO_RENAMEAT2.with(|flag| flag.set(true));
    }

    pub(super) fn renameat2_hidden() -> bool {
        NO_RENAMEAT2.with(Cell::get)
    }

    /// From now on, on this thread, a walk is inside at most `depth`
    /// directories below the root at once.
    pub(in super::super) fn limit_depth(depth: usize) {
        MAX_DEPTH.with(|slot| slot.set(Some(depth)));
    }

    pub(super) fn max_depth() -> Option<usize> {
        MAX_DEPTH.with(Cell::get)
    }

    /// From now on, on this thread, a wipe removes nothing from the root's
    /// own inode: an attribute or flag that will not go.
    pub(in super::super) fn keep_root_metadata() {
        KEEP_ROOT_METADATA.with(|flag| flag.set(true));
    }

    pub(super) fn root_metadata_kept() -> bool {
        KEEP_ROOT_METADATA.with(Cell::get)
    }

    /// From now on, on this thread, every directory reports these inode
    /// flags, as a filesystem with flags would.
    pub(in super::super) fn report_inode_flags(flags: u32) {
        ROOT_FLAGS.with(|slot| slot.set(Some(flags)));
    }

    pub(super) fn root_flags() -> Option<u32> {
        ROOT_FLAGS.with(Cell::get)
    }

    pub(super) fn count_listing() {
        LISTINGS.with(|count| count.set(count.get() + 1));
    }

    pub(super) fn count_read() {
        READS.with(|count| count.set(count.get() + 1));
    }

    pub(super) fn count_from_start() {
        FROM_START.with(|count| count.set(count.get() + 1));
    }

    /// What listing has cost this thread.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(in super::super) struct ListingWork {
        /// Directory streams opened.
        pub(in super::super) streams: u64,
        /// Readings begun at a directory's beginning: a stream opened
        /// there, or sent back there. Each makes the kernel pass over
        /// whatever the directory's earlier entries left behind, so this
        /// is what must not grow with the size of a directory.
        pub(in super::super) from_start: u64,
        /// Entries read, `.` and `..` included.
        pub(in super::super) reads: u64,
    }

    /// What listing has cost this thread so far.
    pub(in super::super) fn listing_work() -> ListingWork {
        ListingWork {
            streams: LISTINGS.with(Cell::get),
            from_start: FROM_START.with(Cell::get),
            reads: READS.with(Cell::get),
        }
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
