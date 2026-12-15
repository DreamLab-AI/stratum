//! The exchange directory: where the host flow and the operator's machine
//! pass the four public claim files (`challenge.json`, `authorization`,
//! `result.json`, `settled.json`; see [`stratum_node_config::exchange`]).
//!
//! The directory is owned by the operator's own login, so that login can read
//! and write it over `ssh` without root. That makes it hostile ground for the
//! host flow, which runs as root: whoever owns the directory can plant a
//! link, a hard link, a FIFO or a huge file under any name. So every
//! operation here is relative to an open directory descriptor, opens with
//! `O_NOFOLLOW`, and checks what it opened:
//!
//! - The directory is **created by the flow** with `mkdirat` (which fails if
//!   anything, a link included, exists) and then handed to the operator. A
//!   directory that already exists is refused unless the state file records
//!   that this flow made it, and its device and inode still match.
//! - Files are **written** to a fresh temporary name with
//!   `O_CREAT | O_EXCL | O_NOFOLLOW`, then moved into place with `renameat`.
//!   A symbolic link planted at the final name is replaced by the new file,
//!   never followed.
//! - The operator's `authorization` file is **read** with
//!   `O_NOFOLLOW | O_NONBLOCK` (a FIFO cannot hang root), and accepted only
//!   if it is a regular file owned by the operator's login with one link, no
//!   larger than 4 KiB. A refusal names the check and never echoes content.

use std::ffi::CString;
use std::fs;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::fs::{
    fchmod, fchown, fstat, mkdirat, openat, renameat, unlinkat, AtFlags, FileType, Mode, OFlags,
};
use rustix::process::{Gid, Uid};
use stratum_node_config::exchange::{AUTHORIZATION_FILE, MAX_AUTHORIZATION_BYTES};

use crate::error::DeployError;
use crate::names::valid_instance;

/// Where the exchange directories of the instances live on a host.
pub const DEFAULT_BASE: &str = "/run/stratum-deploy";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Create {
    IfMissing,
    No,
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// The base directory and the operator's login (user and group IDs, taken from
/// the `sudo` that started the flow).
#[derive(Debug, Clone)]
pub struct ExchangeRoot {
    base: PathBuf,
    base_owner: u32,
    operator_uid: u32,
    operator_gid: u32,
}

/// An exchange directory this flow holds open.
#[derive(Debug)]
pub struct ExchangeDir {
    fd: OwnedFd,
    path: PathBuf,
    identity: String,
    operator_uid: u32,
}

fn refused(why: impl Into<String>) -> DeployError {
    DeployError::refused(why.into())
}

fn errno(path: &Path, what: &str, err: rustix::io::Errno) -> DeployError {
    DeployError::failed(format!(
        "the exchange directory {}: {what} failed ({})",
        path.display(),
        std::io::Error::from(err).kind()
    ))
}

fn cname(name: &str) -> Result<CString, DeployError> {
    CString::new(name).map_err(|_| refused("an exchange file name has a NUL byte"))
}

impl ExchangeRoot {
    /// The base `base` (normally [`DEFAULT_BASE`], owned by `base_owner`,
    /// root outside tests) and the operator's login.
    #[must_use]
    pub fn new(base: &Path, base_owner: u32, uid: u32, gid: u32) -> Self {
        Self {
            base: base.to_owned(),
            base_owner,
            operator_uid: uid,
            operator_gid: gid,
        }
    }

    /// Opens the base, making it (mode 0755, owned by `base_owner`) when it is
    /// missing, and refusing a base that is a link, is not owned by
    /// `base_owner`, or that group or others can write.
    fn base_fd(&self, create: Create) -> Result<OwnedFd, DeployError> {
        if create == Create::IfMissing {
            match fs::symlink_metadata(&self.base) {
                Ok(_) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    fs::DirBuilder::new().mode(0o755).create(&self.base)?;
                    fs::set_permissions(&self.base, fs::Permissions::from_mode(0o755))?;
                }
                Err(err) => return Err(err.into()),
            }
        }
        let fd = openat(
            rustix::fs::CWD,
            &self.base,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| {
            errno(
                &self.base,
                "opening the base directory without following a link",
                e,
            )
        })?;
        let st = fstat(&fd).map_err(|e| errno(&self.base, "reading the base directory", e))?;
        if st.st_uid != self.base_owner {
            return Err(refused(format!(
                "the exchange base {} is not owned by root, so what root writes there could be replaced",
                self.base.display()
            )));
        }
        if st.st_mode & 0o022 != 0 {
            return Err(refused(format!(
                "the exchange base {} is writable by its group or by others",
                self.base.display()
            )));
        }
        Ok(fd)
    }

    fn check_name(instance: &str) -> Result<(), DeployError> {
        if valid_instance(instance) {
            Ok(())
        } else {
            Err(refused(
                "the instance name is not a valid exchange directory name",
            ))
        }
    }

    /// Creates the instance's exchange directory: mode 0700, owned by the
    /// operator's login. Anything already at that name is refused, whoever
    /// made it.
    ///
    /// # Errors
    /// A refusal when the name exists or the base is unsafe.
    pub fn create(&self, instance: &str) -> Result<ExchangeDir, DeployError> {
        Self::check_name(instance)?;
        let base = self.base_fd(Create::IfMissing)?;
        let path = self.base.join(instance);
        let name = cname(instance)?;
        mkdirat(&base, name.as_c_str(), Mode::from_bits_truncate(0o700)).map_err(|e| {
            if e == rustix::io::Errno::EXIST {
                refused(format!(
                    "{} already exists and this run did not create it, so it is not trusted. Nothing was written there. If it is yours from an earlier run, remove it (rmdir {}) and run the flow again",
                    path.display(),
                    path.display()
                ))
            } else {
                errno(&path, "creating the directory", e)
            }
        })?;
        let fd = open_dir(&base, &name, &path)?;
        fchmod(&fd, Mode::from_bits_truncate(0o700))
            .map_err(|e| errno(&path, "setting mode 0700", e))?;
        fchown(
            &fd,
            Some(Uid::from_raw(self.operator_uid)),
            Some(Gid::from_raw(self.operator_gid)),
        )
        .map_err(|e| errno(&path, "giving the directory to the operator's login", e))?;
        self.finish(fd, path)
    }

    /// Re-opens the directory an earlier run made. It is accepted only when
    /// `identity` (the value [`ExchangeDir::identity`] gave then, kept in the
    /// root-only state file) still matches, and the directory is still owned
    /// by the operator's login at mode 0700.
    ///
    /// `Ok(None)` means there is nothing at that name: `/run` is cleared at
    /// boot, so a directory made before a reboot is simply gone. Nothing else
    /// is ever treated as absent.
    ///
    /// # Errors
    /// A refusal when something else is there: a link, a file, or a directory
    /// this flow did not make.
    pub fn adopt(
        &self,
        instance: &str,
        identity: &str,
    ) -> Result<Option<ExchangeDir>, DeployError> {
        Self::check_name(instance)?;
        let base = match openat(
            rustix::fs::CWD,
            &self.base,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(_) => self.base_fd(Create::No)?,
            Err(rustix::io::Errno::NOENT) => return Ok(None),
            Err(e) => return Err(errno(&self.base, "opening the base directory", e)),
        };
        let path = self.base.join(instance);
        let name = cname(instance)?;
        let fd = match openat(
            &base,
            name.as_c_str(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(rustix::io::Errno::NOENT) => return Ok(None),
            Err(_) => {
                return Err(refused(format!(
                    "{} is a link or not a directory, so it is not the directory this flow made. Nothing was written there. Remove it and run the flow again",
                    path.display()
                )))
            }
        };
        let dir = self.finish(fd, path.clone())?;
        if dir.identity != identity {
            return Err(refused(format!(
                "{} is not the directory this flow made (it was replaced). Nothing was written there. Remove it and run the flow again",
                path.display()
            )));
        }
        Ok(Some(dir))
    }

    fn finish(&self, fd: OwnedFd, path: PathBuf) -> Result<ExchangeDir, DeployError> {
        let st = fstat(&fd).map_err(|e| errno(&path, "reading the directory", e))?;
        if st.st_uid != self.operator_uid || st.st_mode & 0o7777 != 0o700 {
            return Err(refused(format!(
                "{} is not owned by the operator's login at mode 0700",
                path.display()
            )));
        }
        Ok(ExchangeDir {
            fd,
            path,
            identity: format!("{}-{}", st.st_dev, st.st_ino),
            operator_uid: self.operator_uid,
        })
    }
}

fn open_dir(base: &OwnedFd, name: &CString, path: &Path) -> Result<OwnedFd, DeployError> {
    openat(
        base,
        name.as_c_str(),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| errno(path, "opening the directory without following a link", e))
}

impl ExchangeDir {
    /// The directory's path, for messages and for the operator's command.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The directory's device and inode as one word, to be recorded in the
    /// state file so a later run can tell it is the same directory.
    #[must_use]
    pub fn identity(&self) -> &str {
        &self.identity
    }

    /// Writes `bytes` as `name` (mode 0644, owned by root): to a new temporary
    /// name with `O_CREAT | O_EXCL | O_NOFOLLOW`, synced, then moved over
    /// `name`. An older file at `name` is replaced, a link there is replaced
    /// and not followed.
    ///
    /// # Errors
    /// When the file cannot be written or moved.
    pub fn write(&self, name: &str, bytes: &[u8]) -> Result<(), DeployError> {
        let tmp = format!(
            ".{name}.{}.{}.tmp",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let tmp_c = cname(&tmp)?;
        let name_c = cname(name)?;
        let fd = openat(
            &self.fd,
            tmp_c.as_c_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate(0o644),
        )
        .map_err(|e| errno(&self.path, "creating a file without overwriting", e))?;
        let mut file = fs::File::from(fd);
        let written = file.write_all(bytes).and_then(|()| file.sync_all());
        let moved = written.map_err(DeployError::from).and_then(|()| {
            renameat(&self.fd, tmp_c.as_c_str(), &self.fd, name_c.as_c_str())
                .map_err(|e| errno(&self.path, "moving a file into place", e))
        });
        if let Err(err) = moved {
            let _ = unlinkat(&self.fd, tmp_c.as_c_str(), AtFlags::empty());
            return Err(err);
        }
        Ok(())
    }

    /// Reads the operator's `authorization` file, if there is one.
    ///
    /// Accepted only if it is a regular file owned by the operator's login,
    /// with a single link, no larger than 4 KiB. Anything else is a refusal
    /// that names the check and never shows what the file holds.
    ///
    /// # Errors
    /// A refusal naming the check that failed.
    pub fn read_authorization(&self) -> Result<Option<Vec<u8>>, DeployError> {
        let name = cname(AUTHORIZATION_FILE)?;
        let fd = match openat(
            &self.fd,
            name.as_c_str(),
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(rustix::io::Errno::NOENT) => return Ok(None),
            Err(rustix::io::Errno::LOOP) => {
                return Err(refused(
                    "the authorization file is a symbolic link, so it was not read",
                ))
            }
            Err(e) => return Err(errno(&self.path, "opening the authorization file", e)),
        };
        let st = fstat(&fd).map_err(|e| errno(&self.path, "reading the authorization file", e))?;
        if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
            return Err(refused(
                "the authorization file is not a regular file, so it was not read",
            ));
        }
        if st.st_uid != self.operator_uid {
            return Err(refused(
                "the authorization file is not owned by the operator's login, so it was not read",
            ));
        }
        if st.st_nlink != 1 {
            return Err(refused(
                "the authorization file has more than one hard link, so it was not read",
            ));
        }
        let limit = u64::try_from(MAX_AUTHORIZATION_BYTES).unwrap_or(4096);
        if u64::try_from(st.st_size).unwrap_or(u64::MAX) > limit {
            return Err(refused(
                "the authorization file is larger than 4 KiB, so it was not read",
            ));
        }
        let mut bytes = Vec::new();
        fs::File::from(fd).take(limit + 1).read_to_end(&mut bytes)?;
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > limit {
            return Err(refused(
                "the authorization file grew past 4 KiB while it was read, so it was ignored",
            ));
        }
        Ok(Some(bytes))
    }

    /// Removes `name` if it is there. A directory at that name is left.
    ///
    /// # Errors
    /// When the removal fails for a reason other than the name being absent.
    pub fn remove(&self, name: &str) -> Result<(), DeployError> {
        let name_c = cname(name)?;
        match unlinkat(&self.fd, name_c.as_c_str(), AtFlags::empty()) {
            Ok(()) | Err(rustix::io::Errno::NOENT) => Ok(()),
            Err(e) => Err(errno(&self.path, "removing a file", e)),
        }
    }

    /// Whether `name` exists, as any kind of entry (a link is not followed).
    #[must_use]
    pub fn exists(&self, name: &str) -> bool {
        cname(name).is_ok_and(|n| {
            rustix::fs::statat(&self.fd, n.as_c_str(), AtFlags::SYMLINK_NOFOLLOW).is_ok()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, MetadataExt};

    fn me() -> u32 {
        rustix::process::geteuid().as_raw()
    }
    fn gid() -> u32 {
        rustix::process::getegid().as_raw()
    }
    fn root(base: &Path) -> ExchangeRoot {
        ExchangeRoot::new(base, me(), me(), gid())
    }

    #[test]
    fn the_flow_creates_the_directory_at_mode_0700() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = root(&tmp.path().join("x")).create("forum").unwrap();
        let meta = fs::metadata(dir.path()).unwrap();
        assert_eq!(meta.mode() & 0o7777, 0o700);
        assert_eq!(meta.uid(), me());
    }

    #[test]
    fn a_directory_planted_before_the_flow_starts_is_refused_and_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("x");
        fs::create_dir_all(base.join("forum")).unwrap();
        fs::write(base.join("forum").join("keep"), "k").unwrap();
        let err = root(&base).create("forum").unwrap_err();
        assert!(
            err.message().contains("did not create"),
            "{}",
            err.message()
        );
        assert!(base.join("forum").join("keep").exists());
        assert!(!base.join("forum").join("challenge.json").exists());
    }

    #[test]
    fn a_link_planted_at_the_directory_name_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("x");
        fs::create_dir_all(&base).unwrap();
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        symlink(&elsewhere, base.join("forum")).unwrap();
        assert!(root(&base).create("forum").is_err());
        assert!(fs::read_dir(&elsewhere).unwrap().next().is_none());
    }

    #[test]
    fn a_later_run_adopts_only_the_directory_it_recorded() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("x");
        let made = root(&base).create("forum").unwrap();
        let identity = made.identity().to_owned();
        assert!(root(&base).adopt("forum", &identity).unwrap().is_some());
        assert!(root(&base).adopt("forum", "1-1").is_err());
        // Moved aside and replaced, the new directory is a different inode.
        fs::rename(base.join("forum"), base.join("old")).unwrap();
        fs::create_dir(base.join("forum")).unwrap();
        fs::set_permissions(base.join("forum"), fs::Permissions::from_mode(0o700)).unwrap();
        let err = root(&base).adopt("forum", &identity).unwrap_err();
        assert!(err.message().contains("replaced"), "{}", err.message());
        // Gone altogether (a reboot clears /run): absent, not refused.
        fs::remove_dir_all(&base).unwrap();
        assert!(root(&base).adopt("forum", &identity).unwrap().is_none());
        fs::create_dir(&base).unwrap();
        assert!(root(&base).adopt("forum", &identity).unwrap().is_none());
        // A link at the name is not absent.
        symlink(tmp.path(), base.join("forum")).unwrap();
        assert!(root(&base).adopt("forum", &identity).is_err());
    }

    #[test]
    fn a_base_that_group_or_others_can_write_or_another_user_owns_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("x");
        fs::create_dir(&base).unwrap();
        fs::set_permissions(&base, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(root(&base)
            .create("forum")
            .unwrap_err()
            .message()
            .contains("writable"));
        fs::set_permissions(&base, fs::Permissions::from_mode(0o755)).unwrap();
        let other = ExchangeRoot::new(&base, me() + 1, me(), gid());
        assert!(other
            .create("forum")
            .unwrap_err()
            .message()
            .contains("not owned by root"));
    }

    #[test]
    fn a_bad_instance_name_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        for bad in ["", "../x", "a/b", "A", "x y"] {
            assert!(root(tmp.path()).create(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_written_file_replaces_the_old_one_and_a_planted_link_is_not_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = root(&tmp.path().join("x")).create("forum").unwrap();
        dir.write("challenge.json", b"one").unwrap();
        dir.write("challenge.json", b"two").unwrap();
        assert_eq!(fs::read(dir.path().join("challenge.json")).unwrap(), b"two");
        let target = tmp.path().join("target");
        fs::write(&target, "keep").unwrap();
        fs::remove_file(dir.path().join("result.json")).ok();
        symlink(&target, dir.path().join("result.json")).unwrap();
        dir.write("result.json", b"new").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "keep");
        assert_eq!(fs::read(dir.path().join("result.json")).unwrap(), b"new");
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn the_authorization_is_read_when_it_is_the_operators_regular_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = root(&tmp.path().join("x")).create("forum").unwrap();
        assert_eq!(dir.read_authorization().unwrap(), None);
        fs::write(dir.path().join("authorization"), "Nostr abc\n").unwrap();
        assert_eq!(dir.read_authorization().unwrap().unwrap(), b"Nostr abc\n");
    }

    #[test]
    fn a_link_a_hard_link_another_owner_a_fifo_and_an_oversize_file_are_refused_without_echo() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = root(&tmp.path().join("x")).create("forum").unwrap();
        let auth = dir.path().join("authorization");
        let secret = "SECRET-CONTENT-NOT-TO-ECHO";
        let outside = tmp.path().join("outside");
        fs::write(&outside, format!("Nostr {secret}")).unwrap();

        symlink(&outside, &auth).unwrap();
        let e = dir.read_authorization().unwrap_err();
        assert!(e.message().contains("symbolic link"));
        assert!(!e.message().contains(secret));
        fs::remove_file(&auth).unwrap();

        fs::hard_link(&outside, &auth).unwrap();
        let e = dir.read_authorization().unwrap_err();
        assert!(e.message().contains("hard link"), "{}", e.message());
        assert!(!e.message().contains(secret));
        fs::remove_file(&auth).unwrap();

        fs::write(&auth, format!("Nostr {secret}")).unwrap();
        let mut wrong = root(&tmp.path().join("x"));
        wrong.operator_uid = me() + 1;
        let other_view = ExchangeDir {
            fd: openat(
                rustix::fs::CWD,
                dir.path(),
                OFlags::RDONLY | OFlags::DIRECTORY,
                Mode::empty(),
            )
            .unwrap(),
            path: dir.path().to_owned(),
            identity: String::new(),
            operator_uid: wrong.operator_uid,
        };
        let e = other_view.read_authorization().unwrap_err();
        assert!(e.message().contains("not owned"), "{}", e.message());
        assert!(!e.message().contains(secret));
        fs::remove_file(&auth).unwrap();

        let fifo = CString::new(auth.to_string_lossy().as_bytes()).unwrap();
        rustix::fs::mknodat(
            rustix::fs::CWD,
            fifo.as_c_str(),
            FileType::Fifo,
            Mode::from_bits_truncate(0o600),
            0,
        )
        .unwrap();
        let e = dir.read_authorization().unwrap_err();
        assert!(
            e.message().contains("not a regular file"),
            "{}",
            e.message()
        );
        fs::remove_file(&auth).unwrap();

        fs::write(&auth, vec![b'a'; MAX_AUTHORIZATION_BYTES + 1]).unwrap();
        let e = dir.read_authorization().unwrap_err();
        assert!(e.message().contains("larger than 4 KiB"));
    }
}
