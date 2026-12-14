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
//! and [`remove_tombstone`] removes the renamed tree, at any depth, with a
//! bounded number of open descriptors and no recursion. The audit record
//! sits between them (see `Store::record_backup_deleted`). A rename the
//! record could not follow is reversed by [`put_back`]; a tombstone nothing
//! recorded, found at boot, is put back the same way.

use std::ffi::{CStr, CString};
use std::io::{self, Read as _};
use std::os::fd::OwnedFd;
use std::path::Path;

use rustix::fs::{
    fstat, fsync, openat, renameat_with, statat, unlinkat, AtFlags, Dir, FileType, Mode, OFlags,
    RenameFlags, CWD,
};
use rustix::io::Errno;
use stratum_node_core::{BackupEntryView, DidNostr, UnixTime};

use std::sync::{Arc, Mutex};

use stratum_store::BackupTaken;

use crate::backup::{is_backup_name, parse_backup_name, Manifest, BACKUP_MANIFEST};
use crate::restore::parse_manifest;

/// Prefix of the name a backup is renamed to when its deletion begins. It
/// is not a backup name, so nothing lists it. A deletion that stopped
/// before its audit record was written leaves an intact backup here; the
/// next deletion of that name records and removes it, and the boot sweep
/// puts it back as a backup if nothing recorded its deletion (see
/// `recover_tombstones`).
pub const DELETING_PREFIX: &str = ".deleting-";

/// The largest `manifest.json` read (a signed manifest is about 1 KiB).
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;

/// The deepest directory nesting the read-only size walk follows; a deeper
/// tree is listed with no size. (A removal has no depth limit.)
const MAX_SIZE_DEPTH: usize = 64;

/// How many directory descriptors a removal holds open at once.
const OPEN_WINDOW: usize = 64;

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
    /// After the backup is renamed out of service and the audit record is
    /// appended, before the transaction commits: a failure that is not a
    /// crash, so the rename is reversed and nothing is recorded.
    BeforeCommit,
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
    /// file, another user's directory).
    NotABackup,
    /// Both the backup and a `.deleting-` directory of its name exist, so
    /// the node cannot tell which one is the backup.
    BothPresent,
    /// A backup or an archive is running (the node's claim for it is held).
    Busy,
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

/// The total of the sizes of everything below `dir`, links counted as
/// links and never followed; a hard link is counted once per name. `None`
/// when the tree could not be read in full: a directory that cannot be
/// opened or listed, one on another device than `dir`, or one nested deeper
/// than [`MAX_SIZE_DEPTH`]. The walk uses an explicit stack, not recursion,
/// and holds one descriptor per level.
fn tree_size(dir: &OwnedFd) -> Option<u64> {
    let dev = fstat(dir).ok()?.st_dev;
    let mut total = 0u64;
    let mut stack: Vec<(OwnedFd, std::vec::IntoIter<CString>)> = Vec::new();
    stack.push((dir.try_clone().ok()?, entries(dir).ok()?.into_iter()));
    loop {
        let depth = stack.len();
        let Some(top) = stack.last_mut() else { break };
        let Some(name) = top.1.next() else {
            stack.pop();
            continue;
        };
        let stat = match statat(&top.0, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(Errno::NOENT) => continue,
            Err(_) => return None,
        };
        if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
            total = total.saturating_add(u64::try_from(stat.st_size).unwrap_or(0));
            continue;
        }
        if depth >= MAX_SIZE_DEPTH {
            return None;
        }
        let child = match openat(&top.0, name.as_c_str(), dir_flags(), Mode::empty()) {
            Ok(child) => child,
            Err(Errno::NOENT) => continue,
            Err(_) => return None,
        };
        if fstat(&child).ok()?.st_dev != dev {
            return None;
        }
        let listed = entries(&child).ok()?;
        stack.push((child, listed.into_iter()));
    }
    Some(total)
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
        let size_bytes = tree_size(&dir);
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
/// backup directory. [`BackupTaken::Renamed`] carries the checkpoint, for the
/// audit record.
///
/// When no backup of that name exists but its tombstone does (an earlier
/// attempt stopped after the rename), nothing is renamed and the answer is
/// [`BackupTaken::Tombstone`]. When both exist, the answer is
/// [`DeleteRefusal::BothPresent`] and nothing is touched: the node's own
/// steps cannot make that state (the name is never reused), so someone
/// copied a backup back beside its tombstone.
///
/// `name` must already satisfy [`is_backup_name`]; it is checked again
/// here, before any filesystem call.
pub(crate) fn take_out_of_service(
    backup_dir: &Path,
    name: &str,
    node: &DidNostr,
) -> Result<BackupTaken, DeleteRefusal> {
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
    let tomb_stat = match statat(&root, tomb_c.as_c_str(), AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => Some(stat),
        Err(Errno::NOENT) => None,
        Err(errno) => return Err(errno.into()),
    };
    match statat(&root, name_c.as_c_str(), AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => {
            if FileType::from_raw_mode(stat.st_mode) != FileType::Directory || stat.st_uid != euid {
                return Err(DeleteRefusal::NotABackup);
            }
            if tomb_stat.is_some() {
                return Err(DeleteRefusal::BothPresent);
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
                    DeleteRefusal::BothPresent
                } else {
                    DeleteRefusal::Io(e.into())
                }
            })?;
            if let Err(errno) = fsync(&root) {
                // The rename may not be durable: put the backup back, so a
                // failed step never leaves it hidden.
                let _ = renameat_with(
                    &root,
                    tomb_c.as_c_str(),
                    &root,
                    name_c.as_c_str(),
                    RenameFlags::NOREPLACE,
                );
                return Err(errno.into());
            }
            Ok(BackupTaken::Renamed { checkpoint })
        }
        Err(Errno::NOENT) => match tomb_stat {
            Some(stat)
                if FileType::from_raw_mode(stat.st_mode) == FileType::Directory
                    && stat.st_uid == euid =>
            {
                let dir = openat(&root, tomb_c.as_c_str(), dir_flags(), Mode::empty())?;
                Ok(BackupTaken::Tombstone {
                    checkpoint: checkpoint_of(&dir, node),
                })
            }
            Some(_) => Err(DeleteRefusal::NotABackup),
            None => Err(DeleteRefusal::NotFound),
        },
        Err(errno) => Err(errno.into()),
    }
}

/// Puts the tombstone of `name` back as the backup `name`, without replacing
/// anything, and syncs the backup directory. Used when the record of a
/// deletion could not be written, and at boot for a tombstone nothing
/// recorded. The caller holds the name's claim. Nothing to put back, or a
/// backup of that name already there, is an error.
pub(crate) fn put_back(backup_dir: &Path, name: &str) -> io::Result<()> {
    if !is_backup_name(name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a backup name",
        ));
    }
    let name_c = cstr(name)?;
    let tomb_c = cstr(&format!("{DELETING_PREFIX}{name}"))?;
    let root = open_root(backup_dir)?;
    renameat_with(
        &root,
        tomb_c.as_c_str(),
        &root,
        name_c.as_c_str(),
        RenameFlags::NOREPLACE,
    )
    .map_err(io::Error::from)?;
    fsync(&root).map_err(io::Error::from)
}

/// Removes the tombstone of the backup `name`, if there is one: its files
/// and directories by descriptor, at any depth, a link unlinked and never
/// followed, then the directory itself, then a sync of the backup
/// directory. No tombstone, or an entry already gone, is success. A
/// directory on another device (a mount point inside the backup) is not
/// entered: the removal stops with an error and leaves what it has not
/// reached.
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
    remove_tree(&root, tomb_c.as_c_str())?;
    fsync(&root).map_err(io::Error::from)
}

/// `unlinkat`, where an entry already gone is success.
fn unlink(parent: &OwnedFd, name: &CStr, flags: AtFlags) -> io::Result<()> {
    match unlinkat(parent, name, flags) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(errno) => Err(errno.into()),
    }
}

/// Opens the directory `names` below `root`, one name at a time, each
/// without following a link and on the device `dev`, and returns the
/// descriptors of at most the last [`OPEN_WINDOW`] levels.
fn reopen(root: &OwnedFd, names: &[CString], dev: u64) -> io::Result<Vec<OwnedFd>> {
    let mut window: Vec<OwnedFd> = Vec::new();
    for name in names {
        let parent = window.last().unwrap_or(root);
        let fd =
            openat(parent, name.as_c_str(), dir_flags(), Mode::empty()).map_err(io::Error::from)?;
        if fstat(&fd).map_err(io::Error::from)?.st_dev != dev {
            return Err(io::Error::other("a mount point inside the backup"));
        }
        window.push(fd);
        if window.len() > OPEN_WINDOW {
            window.remove(0);
        }
    }
    Ok(window)
}

/// Removes `name` below `root`: a directory with everything in it, any
/// other kind of entry (a file, a link) by one `unlinkat`.
///
/// The walk is iterative. `names` is the path from `root` to the directory
/// being emptied, and `window` holds descriptors for the last
/// [`OPEN_WINDOW`] levels of it, so the open descriptors stay bounded for a
/// tree of any depth. Going back up past the window reopens the path from
/// `root`, never through `..`. An entry that vanishes meanwhile is success;
/// one swapped for a link or a file between the check and the open is
/// unlinked as what it now is.
fn remove_tree(root: &OwnedFd, name: &CStr) -> io::Result<()> {
    let stat = match statat(root, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(Errno::NOENT) => return Ok(()),
        Err(errno) => return Err(errno.into()),
    };
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
        return unlink(root, name, AtFlags::empty());
    }
    let first = match openat(root, name, dir_flags(), Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(()),
        Err(Errno::LOOP | Errno::NOTDIR) => return unlink(root, name, AtFlags::empty()),
        Err(errno) => return Err(errno.into()),
    };
    let dev = fstat(&first)?.st_dev;
    let mut names: Vec<CString> = vec![name.to_owned()];
    let mut window: Vec<OwnedFd> = vec![first];
    loop {
        let descend = {
            let current = window.last().expect("a window holds the current directory");
            let mut descend: Option<CString> = None;
            for child in entries(current)? {
                match statat(current, child.as_c_str(), AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(stat) if FileType::from_raw_mode(stat.st_mode) == FileType::Directory => {
                        descend.get_or_insert(child);
                    }
                    Ok(_) => unlink(current, child.as_c_str(), AtFlags::empty())?,
                    Err(Errno::NOENT) => {}
                    Err(errno) => return Err(errno.into()),
                }
            }
            if let Some(child) = &descend {
                match openat(current, child.as_c_str(), dir_flags(), Mode::empty()) {
                    Ok(fd) => {
                        if fstat(&fd)?.st_dev != dev {
                            return Err(io::Error::other("a mount point inside the backup"));
                        }
                        names.push(child.clone());
                        window.push(fd);
                        if window.len() > OPEN_WINDOW {
                            window.remove(0);
                        }
                    }
                    Err(Errno::NOENT) => {}
                    Err(Errno::LOOP | Errno::NOTDIR) => {
                        unlink(current, child.as_c_str(), AtFlags::empty())?;
                    }
                    Err(errno) => return Err(errno.into()),
                }
            }
            descend
        };
        if descend.is_some() {
            continue;
        }
        // Nothing but files was here and they are unlinked: remove this
        // directory from its parent and go up one level.
        let done = names.pop().expect("the current directory has a name");
        window.pop();
        if names.is_empty() {
            match unlinkat(root, done.as_c_str(), AtFlags::REMOVEDIR) {
                Ok(()) | Err(Errno::NOENT) => return Ok(()),
                // Something was added after the listing: empty it again.
                Err(Errno::NOTEMPTY | Errno::EXIST) => {
                    names.push(done);
                    window = match reopen(root, &names, dev) {
                        Ok(window) => window,
                        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
                        Err(err) => return Err(err),
                    };
                    continue;
                }
                Err(errno) => return Err(errno.into()),
            }
        }
        if window.is_empty() {
            window = reopen(root, &names, dev)?;
        }
        let parent = window.last().expect("the window was just filled");
        match unlinkat(parent, done.as_c_str(), AtFlags::REMOVEDIR) {
            // Gone already, or something was added after the listing: the
            // parent is listed again and finds it.
            Ok(()) | Err(Errno::NOENT | Errno::NOTEMPTY | Errno::EXIST) => {}
            Err(errno) => return Err(errno.into()),
        }
    }
}

/// What [`recover_tombstones`] did for one `.deleting-` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Recovery {
    /// Nothing recorded the deletion: the backup is back under its name.
    PutBack,
    /// A `backup.deleted` record exists: the removal was finished.
    Removed,
}

/// The `.deleting-` directories in `backup_dir` and what to do with each at
/// boot: a tombstone whose deletion `recorded` knows is removed, one it does
/// not is put back as a backup, so a deletion that stopped before its audit
/// record never leaves a backup out of sight for good. Entries that are not
/// `.deleting-` plus a backup name, or not directories this user owns, are
/// left alone. Returns what was done, by name; a failure is logged and the
/// entry left for the next boot or the next delete.
pub(crate) fn recover_tombstones(
    backup_dir: &Path,
    mut recorded: impl FnMut(&str) -> Option<bool>,
) -> Vec<(String, Recovery)> {
    let Ok(root) = open_root(backup_dir) else {
        return Vec::new();
    };
    let Ok(names) = entries(&root) else {
        return Vec::new();
    };
    let euid = rustix::process::geteuid().as_raw();
    let mut done = Vec::new();
    for raw in names {
        let Some(tomb) = raw.to_str().ok() else {
            continue;
        };
        let Some(name) = tomb.strip_prefix(DELETING_PREFIX) else {
            continue;
        };
        if !is_backup_name(name) {
            continue;
        }
        let ours = statat(&root, raw.as_c_str(), AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|stat| {
            FileType::from_raw_mode(stat.st_mode) == FileType::Directory && stat.st_uid == euid
        });
        if !ours {
            continue;
        }
        let Some(is_recorded) = recorded(name) else {
            continue;
        };
        let result = if is_recorded {
            remove_tombstone(backup_dir, name).map(|()| Recovery::Removed)
        } else {
            put_back(backup_dir, name).map(|()| Recovery::PutBack)
        };
        match result {
            Ok(what) => done.push((name.to_owned(), what)),
            Err(err) => {
                tracing::error!(directory = %name, error = %err, "could not recover a half-deleted backup");
            }
        }
    }
    done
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
        let taken = take_out_of_service(&backups, NAME, &node()).expect("out of service");
        assert_eq!(
            taken,
            BackupTaken::Renamed {
                checkpoint: "unknown".to_owned()
            },
            "no manifest names no checkpoint"
        );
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
    fn a_tombstone_that_is_a_link_is_unlinked_not_followed() {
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

    /// Builds `levels` nested directories below `top`, each with one file,
    /// by descriptor so the path is longer than the system's path limit.
    fn deep_tree(top: &Path, levels: usize) {
        let mut fd = open_root(top).expect("top");
        for level in 0..levels {
            rustix::fs::mkdirat(&fd, "d", Mode::from_raw_mode(0o700)).expect("mkdir");
            let next = openat(&fd, "d", dir_flags(), Mode::empty()).expect("open");
            let file = openat(
                &next,
                "f",
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
                Mode::from_raw_mode(0o600),
            )
            .expect("file");
            drop(file);
            fd = next;
            let _ = level;
        }
    }

    #[test]
    fn a_tree_of_any_depth_is_removed_with_bounded_descriptors() {
        let dir = tempfile::tempdir().expect("tempdir");
        let backups = dir.path().join("backups");
        std::fs::create_dir(&backups).expect("backups");
        let backup = backups.join(NAME);
        std::fs::create_dir(&backup).expect("backup");
        std::fs::write(backup.join("top"), b"x").expect("file");
        // Deeper than the removal's open window and the size walk's limit.
        deep_tree(&backup, OPEN_WINDOW * 3 + 7);
        const { assert!(OPEN_WINDOW * 3 + 7 > MAX_SIZE_DEPTH) };
        let listed = list(&backups, &node()).expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].size_bytes, None, "too deep to size, still listed");
        take_out_of_service(&backups, NAME, &node()).expect("out of service");
        remove_tombstone(&backups, NAME).expect("removed at any depth");
        assert_eq!(std::fs::read_dir(&backups).expect("dir").count(), 0);
        // Again: nothing there is success.
        remove_tombstone(&backups, NAME).expect("already gone");
    }

    #[test]
    fn a_flat_backup_has_the_size_of_its_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let backups = dir.path().join("backups");
        std::fs::create_dir(&backups).expect("backups");
        let backup = backups.join(NAME);
        std::fs::create_dir(&backup).expect("backup");
        std::fs::write(backup.join("a"), b"12345").expect("file");
        let listed = list(&backups, &node()).expect("list");
        assert_eq!(listed[0].size_bytes, Some(5));
    }

    #[test]
    fn both_the_backup_and_its_tombstone_are_refused_untouched() {
        let dir = tempfile::tempdir().expect("tempdir");
        let backups = dir.path().join("backups");
        std::fs::create_dir(&backups).expect("backups");
        std::fs::create_dir(backups.join(NAME)).expect("backup");
        std::fs::create_dir(backups.join(format!("{DELETING_PREFIX}{NAME}"))).expect("tomb");
        assert!(matches!(
            take_out_of_service(&backups, NAME, &node()),
            Err(DeleteRefusal::BothPresent)
        ));
        assert_eq!(std::fs::read_dir(&backups).expect("dir").count(), 2);
    }

    #[test]
    fn a_tombstone_is_put_back_and_never_over_a_backup() {
        let dir = tempfile::tempdir().expect("tempdir");
        let backups = dir.path().join("backups");
        std::fs::create_dir(&backups).expect("backups");
        std::fs::create_dir(backups.join(NAME)).expect("backup");
        std::fs::write(backups.join(NAME).join("file"), b"x").expect("file");
        take_out_of_service(&backups, NAME, &node()).expect("out");
        assert_eq!(list(&backups, &node()).expect("list").len(), 0);
        put_back(&backups, NAME).expect("put back");
        assert_eq!(list(&backups, &node()).expect("list").len(), 1);
        assert!(backups.join(NAME).join("file").is_file());
        // Nothing to put back now, and a backup in the way is never replaced.
        assert!(put_back(&backups, NAME).is_err());
        std::fs::create_dir(backups.join(format!("{DELETING_PREFIX}{NAME}"))).expect("tomb");
        assert!(put_back(&backups, NAME).is_err());
        assert!(backups.join(NAME).join("file").is_file());
        // Not even over an empty directory, which a plain rename would take.
        std::fs::remove_dir_all(backups.join(NAME)).expect("remove");
        std::fs::create_dir(backups.join(NAME)).expect("empty backup");
        assert!(put_back(&backups, NAME).is_err());
        assert!(backups.join(format!("{DELETING_PREFIX}{NAME}")).is_dir());
    }

    #[test]
    fn boot_recovery_puts_back_what_nothing_recorded_and_removes_what_did() {
        let dir = tempfile::tempdir().expect("tempdir");
        let backups = dir.path().join("backups");
        std::fs::create_dir(&backups).expect("backups");
        let recorded = "backup-1700000001-aaaaaaaa";
        let unrecorded = "backup-1700000002-bbbbbbbb";
        let unknown = "backup-1700000003-cccccccc";
        for name in [recorded, unrecorded, unknown] {
            std::fs::create_dir(backups.join(format!("{DELETING_PREFIX}{name}"))).expect("tomb");
        }
        // Strays are left alone.
        std::fs::create_dir(backups.join(".deleting-notes")).expect("stray");
        let done = recover_tombstones(&backups, |name| match name {
            n if n == recorded => Some(true),
            n if n == unrecorded => Some(false),
            _ => None,
        });
        assert_eq!(done.len(), 2);
        assert!(done.contains(&(recorded.to_owned(), Recovery::Removed)));
        assert!(done.contains(&(unrecorded.to_owned(), Recovery::PutBack)));
        assert!(!backups
            .join(format!("{DELETING_PREFIX}{recorded}"))
            .exists());
        assert!(backups.join(unrecorded).is_dir());
        assert!(backups.join(format!("{DELETING_PREFIX}{unknown}")).is_dir());
        assert!(backups.join(".deleting-notes").is_dir());
    }
}
