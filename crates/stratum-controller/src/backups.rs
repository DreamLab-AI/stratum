//! The backups the node holds: listing them and deleting one (Step 5,
//! slice 5a).
//!
//! Every filesystem step here is relative to a descriptor for the backup
//! directory, never to a path string joined from a name the caller gave:
//! the name is first checked against the grammar of the names the node
//! itself gives ([`crate::backup::is_backup_name`]), entries are inspected
//! with `fstatat(AT_SYMLINK_NOFOLLOW)`, opened with `O_NOFOLLOW`, and
//! removed with `unlinkat`, so a symbolic link anywhere in the tree is
//! unlinked and never followed.
//!
//! A deletion is two steps. [`take_out_of_service`] renames the backup to
//! [`DELETING_PREFIX`] plus its name (one atomic step, after which no
//! listing shows it and `stratumd restore` finds no backup of that name),
//! and [`remove_tombstone`] removes the renamed tree. The audit record
//! sits between them (see `Store::record_backup_deleted`).

use std::ffi::{CStr, CString};
use std::io::{self, Read as _};
use std::os::fd::OwnedFd;
use std::path::Path;

use rustix::fs::{
    fsync, openat, renameat_with, statat, unlinkat, AtFlags, Dir, FileType, Mode, OFlags,
    RenameFlags, CWD,
};
use rustix::io::Errno;
use stratum_node_core::{BackupEntryView, DidNostr, UnixTime};

use std::sync::{Arc, Mutex};

use crate::backup::{is_backup_name, parse_backup_name, Manifest, BACKUP_MANIFEST};
use crate::restore::parse_manifest;

/// Prefix of the name a backup is renamed to when its deletion begins. It
/// is not a backup name, so nothing lists it; the boot sweep leaves it
/// alone, because a deletion that failed before its audit record was
/// written leaves an intact backup here, and a resend of the same
/// operation records the deletion and removes it.
pub const DELETING_PREFIX: &str = ".deleting-";

/// The largest `manifest.json` read (a signed manifest is about 1 KiB).
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;

/// The deepest directory nesting a removal follows. A backup directory is
/// flat; anything deeper is not one the node wrote.
const MAX_DEPTH: usize = 8;

/// A step of a deletion at which a test can make it stop, as a crash
/// would.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BackupDeleteStage {
    /// After the backup is renamed out of service, before the audit record
    /// is written: the request fails and nothing is recorded.
    AfterRename,
    /// After the audit record is committed, before the files are removed:
    /// the request fails with the record in place.
    AfterRecord,
}

/// A test's one-shot stop of a deletion, shared by every request.
pub(crate) type DeleteFault = Arc<Mutex<Option<BackupDeleteStage>>>;

/// Whether the injected stop is at `here`; it fires once and is cleared.
pub(crate) fn fires(fault: &DeleteFault, here: BackupDeleteStage) -> bool {
    let Ok(mut armed) = fault.lock() else {
        return false;
    };
    if *armed == Some(here) {
        *armed = None;
        true
    } else {
        false
    }
}

/// Why a deletion could not take a backup out of service.
#[derive(Debug)]
pub(crate) enum DeleteRefusal {
    /// There is no backup of that name.
    NotFound,
    /// The entry is not a directory this user owns (a symbolic link, a
    /// file, another user's directory), or its tombstone name is taken.
    NotABackup,
    /// A filesystem step failed.
    Io(io::Error),
    /// A test's injected stop.
    Injected,
}

impl From<Errno> for DeleteRefusal {
    fn from(errno: Errno) -> Self {
        Self::Io(errno.into())
    }
}

fn dir_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

/// Opens the backup directory itself. The configured path is the
/// operator's, so a link in it is theirs to have; everything below it is
/// opened without following links.
fn open_root(backup_dir: &Path) -> io::Result<OwnedFd> {
    openat(
        CWD,
        backup_dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io::Error::from)
}

fn cstr(name: &str) -> Result<CString, io::Error> {
    CString::new(name).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in name"))
}

/// The entries of the directory `fd`, without `.` and `..`.
fn entries(fd: &OwnedFd) -> io::Result<Vec<CString>> {
    let mut names = Vec::new();
    for entry in Dir::read_from(fd).map_err(io::Error::from)? {
        let entry = entry.map_err(io::Error::from)?;
        let name: &CStr = entry.file_name();
        if name.to_bytes() == b"." || name.to_bytes() == b".." {
            continue;
        }
        names.push(name.to_owned());
    }
    Ok(names)
}

/// The total of the sizes of everything below `dir`, links counted as links
/// and never followed.
fn tree_size(dir: &OwnedFd, depth: usize) -> io::Result<u64> {
    let mut total = 0u64;
    for name in entries(dir)? {
        let stat = match statat(dir, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(Errno::NOENT) => continue,
            Err(errno) => return Err(errno.into()),
        };
        if FileType::from_raw_mode(stat.st_mode) == FileType::Directory {
            if depth >= MAX_DEPTH {
                continue;
            }
            match openat(dir, name.as_c_str(), dir_flags(), Mode::empty()) {
                Ok(child) => total = total.saturating_add(tree_size(&child, depth + 1)?),
                Err(Errno::NOENT | Errno::LOOP | Errno::NOTDIR) => {}
                Err(errno) => return Err(errno.into()),
            }
        } else {
            total = total.saturating_add(u64::try_from(stat.st_size).unwrap_or(0));
        }
    }
    Ok(total)
}

/// Reads `manifest.json` of the backup directory `dir` without following a
/// link, at most [`MAX_MANIFEST_BYTES`], and checks it as `stratumd restore`
/// does. `None` when the file is missing, not a regular file, too large or
/// does not verify for `node`.
fn verified_manifest(dir: &OwnedFd, node: &DidNostr) -> Option<Manifest> {
    let fd = openat(
        dir,
        BACKUP_MANIFEST,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let file = std::fs::File::from(fd);
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST_BYTES).read_to_end(&mut bytes).ok()?;
    parse_manifest(&bytes, node)
        .ok()
        .map(|(manifest, _)| manifest)
}

/// The finished backups in `backup_dir`, newest first. A directory that
/// does not exist yet holds none.
///
/// Only entries named exactly as the node names a published backup, and
/// that are directories (a link is not followed and not listed), appear: a
/// staging directory of a backup being written, a deleting tombstone and an
/// archive never do. An entry that vanishes while it is read (a backup the
/// node discards because its record was refused) is skipped.
pub(crate) fn list(backup_dir: &Path, node: &DidNostr) -> io::Result<Vec<BackupEntryView>> {
    let root = match open_root(backup_dir) {
        Ok(root) => root,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    let mut found = Vec::new();
    for raw in entries(&root)? {
        let Ok(name) = raw.to_str() else { continue };
        let Some(seconds) = parse_backup_name(name) else {
            continue;
        };
        let Ok(dir) = openat(&root, raw.as_c_str(), dir_flags(), Mode::empty()) else {
            continue;
        };
        let manifest = verified_manifest(&dir, node);
        let Ok(size_bytes) = tree_size(&dir, 0) else {
            continue;
        };
        found.push(BackupEntryView {
            name: name.to_owned(),
            created_at: UnixTime::from_secs(seconds),
            format_version: manifest.as_ref().map(|m| m.format_version),
            audit_checkpoint: manifest.as_ref().map(|m| m.audit_checkpoint.clone()),
            size_bytes,
            manifest_verifies: manifest.is_some(),
        });
    }
    found.sort_by(|a, b| {
        b.created_at
            .as_secs()
            .cmp(&a.created_at.as_secs())
            .then_with(|| b.name.cmp(&a.name))
    });
    Ok(found)
}

/// The audit checkpoint a backup directory holds, or `unknown` when its
/// manifest does not verify for `node`.
fn checkpoint_of(dir: &OwnedFd, node: &DidNostr) -> String {
    verified_manifest(dir, node).map_or_else(|| "unknown".to_owned(), |m| m.audit_checkpoint)
}

/// Takes the backup `name` out of service: checks that it is a directory
/// this user owns (not a link), reads its checkpoint, and renames it to
/// [`DELETING_PREFIX`] plus `name` without replacing anything, then syncs the
/// backup directory. Returns the checkpoint, for the audit record.
///
/// When no backup of that name exists but its tombstone does (an earlier
/// attempt stopped after the rename), the tombstone is taken as the
/// backup and nothing is renamed, so a resend completes the deletion.
///
/// `name` must already satisfy [`is_backup_name`]; it is checked again
/// here, before any filesystem call.
pub(crate) fn take_out_of_service(
    backup_dir: &Path,
    name: &str,
    node: &DidNostr,
) -> Result<String, DeleteRefusal> {
    if !is_backup_name(name) {
        return Err(DeleteRefusal::NotFound);
    }
    let name_c = cstr(name).map_err(DeleteRefusal::Io)?;
    let tomb = format!("{DELETING_PREFIX}{name}");
    let tomb_c = cstr(&tomb).map_err(DeleteRefusal::Io)?;
    let root = match open_root(backup_dir) {
        Ok(root) => root,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Err(DeleteRefusal::NotFound),
        Err(err) => return Err(DeleteRefusal::Io(err)),
    };
    let euid = rustix::process::geteuid().as_raw();
    match statat(&root, name_c.as_c_str(), AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => {
            if FileType::from_raw_mode(stat.st_mode) != FileType::Directory || stat.st_uid != euid {
                return Err(DeleteRefusal::NotABackup);
            }
            let dir =
                openat(&root, name_c.as_c_str(), dir_flags(), Mode::empty()).map_err(|e| {
                    if matches!(e, Errno::LOOP | Errno::NOTDIR) {
                        DeleteRefusal::NotABackup
                    } else {
                        DeleteRefusal::Io(e.into())
                    }
                })?;
            let checkpoint = checkpoint_of(&dir, node);
            drop(dir);
            renameat_with(
                &root,
                name_c.as_c_str(),
                &root,
                tomb_c.as_c_str(),
                RenameFlags::NOREPLACE,
            )
            .map_err(|e| {
                if matches!(e, Errno::EXIST | Errno::NOTEMPTY) {
                    DeleteRefusal::NotABackup
                } else {
                    DeleteRefusal::Io(e.into())
                }
            })?;
            fsync(&root)?;
            Ok(checkpoint)
        }
        Err(Errno::NOENT) => match statat(&root, tomb_c.as_c_str(), AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat)
                if FileType::from_raw_mode(stat.st_mode) == FileType::Directory
                    && stat.st_uid == euid =>
            {
                let dir = openat(&root, tomb_c.as_c_str(), dir_flags(), Mode::empty())?;
                Ok(checkpoint_of(&dir, node))
            }
            Ok(_) => Err(DeleteRefusal::NotABackup),
            Err(Errno::NOENT) => Err(DeleteRefusal::NotFound),
            Err(errno) => Err(errno.into()),
        },
        Err(errno) => Err(errno.into()),
    }
}

/// Removes the tombstone of the backup `name`, if there is one: its files
/// and directories by descriptor, a link unlinked and never followed, then
/// the directory itself, then a sync of the backup directory. No tombstone
/// is success.
pub(crate) fn remove_tombstone(backup_dir: &Path, name: &str) -> io::Result<()> {
    if !is_backup_name(name) {
        return Ok(());
    }
    let tomb_c = cstr(&format!("{DELETING_PREFIX}{name}"))?;
    let root = match open_root(backup_dir) {
        Ok(root) => root,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    remove_entry(&root, tomb_c.as_c_str(), 0)?;
    fsync(&root).map_err(io::Error::from)
}

/// Removes `name` below `parent`: a directory with everything in it, any
/// other kind of entry (a file, a link) by one `unlinkat`.
fn remove_entry(parent: &OwnedFd, name: &CStr, depth: usize) -> io::Result<()> {
    let stat = match statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(Errno::NOENT) => return Ok(()),
        Err(errno) => return Err(errno.into()),
    };
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
        return unlinkat(parent, name, AtFlags::empty()).map_err(io::Error::from);
    }
    if depth >= MAX_DEPTH {
        return Err(io::Error::other("backup directory nests too deeply"));
    }
    match openat(parent, name, dir_flags(), Mode::empty()) {
        Ok(dir) => {
            for child in entries(&dir)? {
                remove_entry(&dir, child.as_c_str(), depth + 1)?;
            }
        }
        // Swapped for a link or a file between the check and the open: it
        // is not the directory that was checked, so it is unlinked as what
        // it now is.
        Err(Errno::LOOP | Errno::NOTDIR) => {
            return unlinkat(parent, name, AtFlags::empty()).map_err(io::Error::from);
        }
        Err(errno) => return Err(errno.into()),
    }
    unlinkat(parent, name, AtFlags::REMOVEDIR).map_err(io::Error::from)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use stratum_node_core::NostrSecretKey;

    use super::*;

    fn node() -> DidNostr {
        NostrSecretKey::from_hex(&"11".repeat(32))
            .expect("key")
            .public()
    }

    const NAME: &str = "backup-1700000000-deadbeef";

    /// A backup directory holding a file and a link to `outside`.
    fn with_links(root: &Path, outside: &Path) {
        let backup = root.join(NAME);
        std::fs::create_dir(&backup).expect("backup");
        std::fs::write(backup.join("file"), b"data").expect("file");
        symlink(outside, backup.join("dir-link")).expect("dir link");
        symlink(outside.join("canary"), backup.join("file-link")).expect("file link");
    }

    fn outside(root: &Path) -> std::path::PathBuf {
        let outside = root.join("outside");
        std::fs::create_dir(&outside).expect("outside");
        std::fs::write(outside.join("canary"), b"keep").expect("canary");
        outside
    }

    #[test]
    fn a_removal_unlinks_links_and_never_follows_them() {
        let dir = tempfile::tempdir().expect("tempdir");
        let backups = dir.path().join("backups");
        std::fs::create_dir(&backups).expect("backups");
        let outside = outside(dir.path());
        with_links(&backups, &outside);
        let checkpoint = take_out_of_service(&backups, NAME, &node()).expect("out of service");
        assert_eq!(checkpoint, "unknown", "no manifest names no checkpoint");
        assert!(!backups.join(NAME).exists());
        remove_tombstone(&backups, NAME).expect("removed");
        assert_eq!(std::fs::read_dir(&backups).expect("dir").count(), 0);
        assert_eq!(
            std::fs::read(outside.join("canary")).expect("canary"),
            b"keep"
        );
    }

    #[test]
    fn an_entry_that_is_a_link_is_refused_not_followed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let backups = dir.path().join("backups");
        std::fs::create_dir(&backups).expect("backups");
        let outside = outside(dir.path());
        symlink(&outside, backups.join(NAME)).expect("link");
        assert!(matches!(
            take_out_of_service(&backups, NAME, &node()),
            Err(DeleteRefusal::NotABackup)
        ));
        assert!(std::fs::symlink_metadata(backups.join(NAME)).is_ok());
        assert!(outside.join("canary").is_file());
        assert_eq!(list(&backups, &node()).expect("list").len(), 0);
    }

    #[test]
    fn a_tombstone_that_was_swapped_for_a_link_is_unlinked_not_followed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let backups = dir.path().join("backups");
        std::fs::create_dir(&backups).expect("backups");
        let outside = outside(dir.path());
        symlink(&outside, backups.join(format!("{DELETING_PREFIX}{NAME}"))).expect("link");
        remove_tombstone(&backups, NAME).expect("removed");
        assert_eq!(std::fs::read_dir(&backups).expect("dir").count(), 0);
        assert!(outside.join("canary").is_file());
    }

    #[test]
    fn a_name_that_is_not_a_backup_name_touches_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let backups = dir.path().join("backups");
        std::fs::create_dir(&backups).expect("backups");
        let outside = outside(dir.path());
        for name in ["..", "../outside", "../outside/canary", ".", ""] {
            assert!(matches!(
                take_out_of_service(&backups, name, &node()),
                Err(DeleteRefusal::NotFound)
            ));
            remove_tombstone(&backups, name).expect("a bad name removes nothing");
        }
        assert!(outside.join("canary").is_file());
    }
}
