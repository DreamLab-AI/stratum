//! `check-slot`: what one workspace slot holds and what filesystem it is,
//! read without changing anything.

use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::path::Path;

use rustix::fs::{Dir, FileType, Mode, OFlags};

use super::walk::{meta_at, tenant_attributes, tenant_flags_set, LOST_AND_FOUND};
use super::{CheckReport, REPORT_VERSION};

/// The identity of the filesystem `fd` is on: the two words of `f_fsid`,
/// the first word first, each as eight lower-case hex digits. `None` when
/// it cannot be read.
///
/// This is the text of [`CheckReport::fsid`], written by
/// [`fsid_hex`](crate::slots::fsid_hex) as the runner's own view of a
/// slot is, so two views of one filesystem agree.
///
/// ```
/// let here = std::fs::File::open(".")?;
/// let id = stratum_runner::wipe::filesystem_id(&here).expect("a filesystem has an identity");
/// assert_eq!(id.len(), 16);
/// assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
/// # Ok::<(), std::io::Error>(())
/// ```
pub fn filesystem_id<Fd: AsFd>(fd: Fd) -> Option<String> {
    // `fstatfs` keeps the two words private; `fstatvfs` is the same call
    // and gives them as one number. The text has one definition, the
    // probe's, so the two views cannot drift apart.
    let id = rustix::fs::fstatvfs(fd).ok()?.f_fsid;
    Some(crate::slots::fsid_hex(id))
}

/// Counts the entries in the directory `listing` reads, not counting a
/// `lost+found` directory that belongs to another user than `uid`.
/// `root` is the same directory, for examining that one name.
fn count(root: BorrowedFd<'_>, listing: Dir, uid: u32) -> io::Result<u64> {
    let mut entries: u64 = 0;
    for entry in listing {
        let entry = entry?;
        let name = entry.file_name();
        if name == c"." || name == c".." {
            continue;
        }
        if name == LOST_AND_FOUND {
            // If it cannot be examined it counts: the slot is then not
            // shown to be empty.
            let foreign_directory = meta_at(root, name)
                .is_ok_and(|meta| meta.kind == FileType::Directory && meta.uid != uid);
            if foreign_directory {
                continue;
            }
        }
        entries = entries.saturating_add(1);
    }
    Ok(entries)
}

/// Reads the slot at `workspace`: its root's owner and mode, its
/// filesystem, how many entries its root holds, and what its root's own
/// inode carries that an owner could have left there.
///
/// Nothing is modified, and permissions are not repaired, so the slot may
/// be mounted read-only: a root that cannot be read gives `entries`,
/// `root_attributes` and `root_flags` as `None`, which the runner treats
/// as not empty and not clean.
///
/// # Errors
///
/// The slot's root cannot be opened as a directory, examined, or its
/// filesystem read. No report can be made then.
pub(super) fn check(workspace: &Path) -> io::Result<CheckReport> {
    let uid = rustix::process::getuid().as_raw();
    // A handle needs no permission on the root itself.
    let root = rustix::fs::open(
        workspace,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let meta = meta_at(root.as_fd(), c"")?;
    let statfs = rustix::fs::fstatfs(&root)?;
    // The fragment size, or the block size where the filesystem gives no
    // fragment size: the unit of `f_blocks` and `f_bavail`.
    let unsigned = |value| u64::try_from(value).unwrap_or(0);
    let block = match unsigned(statfs.f_frsize) {
        0 => unsigned(statfs.f_bsize),
        size => size,
    };
    // Through the handle, so what is read is the directory examined. A
    // handle lists no attributes and answers no `ioctl`; this descriptor
    // does, and reading needs no write access to the mount.
    let readable = rustix::fs::openat(
        &root,
        c".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok();
    let readable = readable.as_ref().map(AsFd::as_fd);
    let root_attributes = readable
        .and_then(|fd| tenant_attributes(fd).ok())
        .map(|names| u64::try_from(names.len()).unwrap_or(u64::MAX));
    let root_flags = readable.and_then(|fd| tenant_flags_set(fd).ok());
    let entries = readable
        .and_then(|fd| Dir::read_from(fd).ok())
        .and_then(|listing| count(root.as_fd(), listing, uid).ok());
    Ok(CheckReport {
        version: REPORT_VERSION,
        entries,
        root_uid: meta.uid,
        root_mode: meta.mode,
        f_type: u64::try_from(statfs.f_type).unwrap_or(0),
        total_bytes: statfs.f_blocks.saturating_mul(block),
        avail_bytes: statfs.f_bavail.saturating_mul(block),
        fsid: filesystem_id(&root),
        root_attributes,
        root_flags,
        directories: Vec::new(),
    })
}
