//! Writing a snapshot with `VACUUM INTO` and publishing it safely.
//!
//! The copy is built under a private staging name in the destination
//! directory, switched to a rollback journal, checked, synced through a
//! handle held since the staging file was created, then published with a
//! hard link, which never replaces an existing file. The directory is synced
//! after publication. Nothing appears at the destination name until the copy
//! is complete, and on failure only the staging files this call created are
//! removed.

use std::collections::hash_map::RandomState;
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OpenFlags};

use crate::db::DatabaseError;
use crate::error::SnapshotError;
use crate::schema::{resolve_parent, with_suffix, FILE_MODE, SIDECARS};

/// How many staging names are tried before giving up.
const STAGING_ATTEMPTS: u32 = 16;

/// Writes a snapshot of `conn` to `dest`. See
/// [`Store::snapshot_into`](crate::Store::snapshot_into).
pub(crate) fn write(conn: &Connection, dest: &Path) -> Result<(), SnapshotError> {
    let target = Target::resolve(dest)?;
    match fs::symlink_metadata(&target.dest) {
        Ok(_) => return Err(SnapshotError::DestinationExists),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(SnapshotError::Io(error)),
    }
    target.refuse_sidecars()?;
    let staging = Staging::create(&target.dir)?;
    staging.check_directory_owner(&target.dir)?;
    fill(conn, &staging)?;
    staging.publish(&target)
}

/// A validated destination: an absolute path and its directory.
struct Target {
    dest: PathBuf,
    dir: PathBuf,
}

impl Target {
    /// Refuses anything but a plain file path in a private directory.
    ///
    /// The bundled SQLite treats a filename beginning `file:` as a URI and
    /// `:memory:` as an in-memory database, and stops at a NUL byte. Those
    /// forms are refused outright. Every other path has its directory
    /// canonicalised (symlinks in the directory are followed; the final name
    /// is kept), so it begins with `/` and SQLite reads it literally, and the
    /// directory checks apply to the real directory.
    fn resolve(dest: &Path) -> Result<Self, SnapshotError> {
        let text = dest.to_str().ok_or(SnapshotError::NonUtf8Path)?;
        let uri = text
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:"));
        if text.is_empty() || text.contains('\0') || uri || text == ":memory:" {
            return Err(SnapshotError::InvalidDestination);
        }
        let dest = match resolve_parent(dest) {
            Ok(dest) => dest,
            Err(error) if error.kind() == ErrorKind::InvalidInput => {
                return Err(SnapshotError::InvalidDestination);
            }
            Err(error) => return Err(SnapshotError::Io(error)),
        };
        let dir = dest
            .parent()
            .ok_or(SnapshotError::InvalidDestination)?
            .to_path_buf();
        // Closed to group and others entirely, as the contract requires of
        // snapshot directories (round 3 review C-A1): not only unwritable
        // but unreadable and unsearchable, so other users cannot list or
        // watch snapshot activity.
        let meta = fs::metadata(&dir).map_err(SnapshotError::Io)?;
        if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
            return Err(SnapshotError::InsecureDirectory);
        }
        Ok(Self { dest, dir })
    }

    /// Refuses when a SQLite sidecar of the destination name (`-wal`,
    /// `-shm`, `-journal`) already exists, without touching it. Published
    /// beside one, the snapshot would fail the store's own open checks or,
    /// worse, be read together with a stale journal (round 3 review C-A2).
    fn refuse_sidecars(&self) -> Result<(), SnapshotError> {
        for suffix in SIDECARS {
            match fs::symlink_metadata(with_suffix(&self.dest, suffix)) {
                Ok(_) => return Err(SnapshotError::SidecarExists),
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(SnapshotError::Io(error)),
            }
        }
        Ok(())
    }
}

/// The private staging file. Dropping it removes the staging file and any
/// SQLite sidecar of it, unless it was published.
struct Staging {
    path: PathBuf,
    /// Held from creation to publication: the bytes synced through it are
    /// the bytes of the inode that is linked into place.
    file: File,
    dev: u64,
    ino: u64,
    uid: u32,
    armed: bool,
}

impl Staging {
    /// Creates `<dir>/.stratum-snapshot-<pid>-<random>.tmp` exclusively with
    /// mode `0600`. A name whose sidecars already exist is skipped, so every
    /// sidecar found at cleanup was made by SQLite for this call.
    fn create(dir: &Path) -> Result<Self, SnapshotError> {
        for _ in 0..STAGING_ATTEMPTS {
            let path = dir.join(format!(
                ".stratum-snapshot-{}-{:016x}.tmp",
                std::process::id(),
                nonce()
            ));
            if SIDECARS
                .iter()
                .any(|suffix| fs::symlink_metadata(with_suffix(&path, suffix)).is_ok())
            {
                continue;
            }
            let file = match OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(FILE_MODE)
                .open(&path)
            {
                Ok(file) => file,
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(SnapshotError::Io(error)),
            };
            let meta = file.metadata().map_err(SnapshotError::Io)?;
            let staging = Self {
                path,
                file,
                dev: meta.dev(),
                ino: meta.ino(),
                uid: meta.uid(),
                armed: true,
            };
            // Created through `O_EXCL`, so this is our file; set the mode on
            // the handle so the umask cannot change it.
            staging
                .file
                .set_permissions(fs::Permissions::from_mode(FILE_MODE))
                .map_err(SnapshotError::Io)?;
            return Ok(staging);
        }
        Err(SnapshotError::Io(io::Error::new(
            ErrorKind::AlreadyExists,
            "no free snapshot staging name",
        )))
    }

    /// Refuses a directory owned by another user who is not root. The
    /// staging file's owner is this process's effective user.
    fn check_directory_owner(&self, dir: &Path) -> Result<(), SnapshotError> {
        let owner = fs::metadata(dir).map_err(SnapshotError::Io)?.uid();
        if owner == self.uid || owner == 0 {
            Ok(())
        } else {
            Err(SnapshotError::InsecureDirectory)
        }
    }

    fn path_text(&self) -> Result<&str, SnapshotError> {
        self.path.to_str().ok_or(SnapshotError::NonUtf8Path)
    }

    /// Returns `true` when `path` names the staging inode itself, not a
    /// symlink or another file.
    fn is_ours(&self, path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok_and(|meta| {
            meta.file_type().is_file() && meta.dev() == self.dev && meta.ino() == self.ino
        })
    }

    /// Syncs the staging file through the held handle, links it to the
    /// destination without replacing anything, removes the staging name and
    /// syncs the directory. Any failure after the link removes the
    /// destination again, so a failed call leaves nothing there.
    fn publish(mut self, target: &Target) -> Result<(), SnapshotError> {
        if !self.is_ours(&self.path) {
            return Err(replaced());
        }
        self.file.sync_all().map_err(SnapshotError::Io)?;
        // Checked again just before publication; a sidecar created in the
        // short window after this is the directory owner's own doing.
        target.refuse_sidecars()?;
        match fs::hard_link(&self.path, &target.dest) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                return Err(SnapshotError::DestinationExists);
            }
            Err(error) => return Err(SnapshotError::Io(error)),
        }
        let result = self.finish(target);
        if result.is_err() && self.is_ours(&target.dest) {
            let _ = fs::remove_file(&target.dest);
        }
        result
    }

    fn finish(&mut self, target: &Target) -> Result<(), SnapshotError> {
        if !self.is_ours(&target.dest) {
            return Err(replaced());
        }
        fs::remove_file(&self.path).map_err(SnapshotError::Io)?;
        self.armed = false;
        File::open(&target.dir)
            .and_then(|dir| dir.sync_all())
            .map_err(SnapshotError::Io)
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        // Best effort. The staging name is private to this call, and was
        // chosen so that none of its sidecars existed beforehand.
        if self.is_ours(&self.path) {
            let _ = fs::remove_file(&self.path);
        }
        for suffix in SIDECARS {
            let side = with_suffix(&self.path, suffix);
            if fs::symlink_metadata(&side).is_ok_and(|meta| meta.file_type().is_file()) {
                let _ = fs::remove_file(side);
            }
        }
    }
}

/// Writes the copy into the staging file, switches it to a rollback journal
/// and checks it.
fn fill(conn: &Connection, staging: &Staging) -> Result<(), SnapshotError> {
    // VACUUM INTO accepts an existing empty file, which the staging file is.
    conn.execute("VACUUM INTO ?1", params![staging.path_text()?])
        .map_err(DatabaseError::from)?;
    if !staging.is_ours(&staging.path) {
        return Err(replaced());
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let copy = Connection::open_with_flags(&staging.path, flags).map_err(DatabaseError::from)?;
    let mode: String = copy
        .pragma_update_and_check(None, "journal_mode", "delete", |row| row.get(0))
        .map_err(DatabaseError::from)?;
    if !mode.eq_ignore_ascii_case("delete") {
        return Err(SnapshotError::JournalMode);
    }
    let check: String = copy
        .query_row("PRAGMA quick_check", [], |row| row.get(0))
        .map_err(DatabaseError::from)?;
    if check != "ok" {
        return Err(DatabaseError::corrupt("snapshot copy").into());
    }
    copy.close()
        .map_err(|(_, error)| DatabaseError::from(error))?;
    Ok(())
}

fn replaced() -> SnapshotError {
    SnapshotError::Io(io::Error::other("snapshot staging file was replaced"))
}

/// A per-call value for the staging name. Uniqueness comes from `O_EXCL`;
/// this only makes collisions with other processes' names unlikely.
fn nonce() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.write_u128(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos()),
    );
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn private_dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temporary directory");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).expect("chmod");
        dir
    }

    #[test]
    fn publish_never_replaces_an_existing_destination() {
        let dir = private_dir();
        let target = Target::resolve(&dir.path().join("snapshot.db")).expect("target");
        let staging = Staging::create(&target.dir).expect("staging");
        let staging_path = staging.path.clone();
        // Another writer takes the name between the existence check and
        // publication.
        fs::write(&target.dest, b"someone else's file").expect("racing file");
        assert!(
            matches!(
                staging.publish(&target),
                Err(SnapshotError::DestinationExists)
            ),
            "publication refuses an existing destination"
        );
        assert_eq!(
            fs::read(&target.dest).expect("read"),
            b"someone else's file",
            "existing destination untouched"
        );
        assert!(!staging_path.exists(), "staging file removed");
    }

    #[test]
    fn dropped_staging_removes_only_its_own_files() {
        let dir = private_dir();
        let unrelated = dir.path().join("snapshot.db-wal");
        fs::write(&unrelated, b"keep").expect("unrelated sidecar");
        let staging = Staging::create(dir.path()).expect("staging");
        let path = staging.path.clone();
        let journal = with_suffix(&path, "-journal");
        fs::write(&journal, b"made for this call").expect("staging sidecar");
        drop(staging);
        assert!(!path.exists(), "staging file removed");
        assert!(!journal.exists(), "staging sidecar removed");
        assert_eq!(
            fs::read(&unrelated).expect("read"),
            b"keep",
            "unrelated kept"
        );
    }

    #[test]
    fn dropped_staging_leaves_a_replaced_file_alone() {
        let dir = private_dir();
        let staging = Staging::create(dir.path()).expect("staging");
        let path = staging.path.clone();
        fs::remove_file(&path).expect("unlink");
        fs::write(&path, b"replacement").expect("replacement");
        drop(staging);
        assert_eq!(
            fs::read(&path).expect("replacement kept"),
            b"replacement",
            "a file that is not the staging inode is not removed"
        );
    }

    /// C-A1: a snapshot directory must be closed to group and others
    /// entirely. Before the fix only group or other *write* access was
    /// refused, so `0755` and `0750` were accepted.
    #[test]
    fn directory_open_to_group_or_others_is_refused() {
        let dir = private_dir();
        let dest = dir.path().join("snapshot.db");
        for mode in [0o755, 0o750, 0o705, 0o710, 0o701] {
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(mode)).expect("chmod");
            assert!(
                matches!(
                    Target::resolve(&dest),
                    Err(SnapshotError::InsecureDirectory)
                ),
                "mode {mode:o} refused"
            );
        }
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).expect("chmod");
        assert!(Target::resolve(&dest).is_ok(), "0700 accepted");
    }

    /// C-A2: an existing sidecar of the destination name refuses the
    /// snapshot and is left as it was. Before the fix only the destination
    /// itself was checked.
    #[test]
    fn existing_destination_sidecar_is_refused_and_kept() {
        let dir = private_dir();
        let target = Target::resolve(&dir.path().join("snapshot.db")).expect("target");
        for suffix in SIDECARS {
            let side = with_suffix(&target.dest, suffix);
            fs::write(&side, b"leftover").expect("leftover sidecar");
            assert!(
                matches!(target.refuse_sidecars(), Err(SnapshotError::SidecarExists)),
                "{suffix} refused"
            );
            assert_eq!(fs::read(&side).expect("kept"), b"leftover", "{suffix} kept");
            fs::remove_file(&side).expect("clean up");
        }
        assert!(target.refuse_sidecars().is_ok(), "no sidecar, no refusal");
    }

    #[test]
    fn staging_file_is_owner_only() {
        let dir = private_dir();
        let staging = Staging::create(dir.path()).expect("staging");
        let mode = fs::metadata(&staging.path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o7777;
        assert_eq!(mode, 0o600, "staging mode");
    }
}
