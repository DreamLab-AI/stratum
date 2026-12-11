//! The runner's side of the egress bridge (Step 4f, slice 3).
//!
//! A job with approved egress gets `<egress bridge>/<lease>/` bind-mounted
//! read-only at `/run/stratum-egress`. The egress service, the one process
//! of the node with a route to the outside, binds `egress.sock` inside that
//! directory. The service must not be able to choose *what* is mounted, so
//! the directory is made here, by the runner, and the service has no write
//! permission on the bridge itself: it can place its socket inside a
//! directory that exists and nothing else, and cannot rename, remove or
//! replace the directory (or put a symlink in its place) to point the mount
//! at another host path.
//!
//! The runner mounts the bridge itself (read-write, in its own namespace at
//! [`DEFAULT_LOCAL_DIR`]) and works through descriptors:
//!
//! - the bridge is opened `O_DIRECTORY | O_NOFOLLOW` and must be owned by the
//!   runner's user or by root and writable by neither group nor others;
//! - `<lease>` is made with `mkdirat` and opened with
//!   `O_DIRECTORY | O_NOFOLLOW`, and the descriptor, not the path, is
//!   checked: a directory, owned by the runner's user, not writable by
//!   others.
//!
//! **What is not proved.** Docker resolves the bind source itself, in the
//! tenant daemon's namespace, after these checks. The runner checks its own
//! view of the bridge; a path that resolves elsewhere for the daemon (a
//! different mount, a host actor with write access to the bridge) is outside
//! what the code can prove. What makes the substitution impossible is the
//! permission layout of the host's bridge, which is a host step.
//!
//! The access each directory needs for the service (it must write
//! `egress.sock` inside) and for the job (it must connect to it) comes from
//! a default ACL on the bridge with an entry for each host user, so
//! the runner never `chmod`s a lease directory: that would reset the ACL
//! mask and take the service's access away.

use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use rustix::io::Errno;
use stratum_work_wire::egress::LEASE_EGRESS_SOCKET_NAME;
use stratum_work_wire::lease::LeaseId;

use crate::refusal::Refusal;

/// Where the egress overlay mounts the bridge in the runner's own
/// namespace.
pub const DEFAULT_LOCAL_DIR: &str = "/run/egress-bridge";

/// The mode a lease directory is made with: the owner everything, the group
/// the same (the group is what the default ACL's mask follows), others
/// nothing.
const LEASE_DIR_MODE: u32 = 0o770;

/// The egress bridge, as the tenant daemon names it and as the runner sees
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressBridge {
    /// The bridge as the tenant daemon resolves it: the source of a job's
    /// mount.
    source: String,
    /// The bridge in the runner's own namespace.
    local: PathBuf,
}

impl EgressBridge {
    /// A bridge named `source` to the daemon and mounted at `local` in the
    /// runner.
    pub fn new(source: impl Into<String>, local: impl Into<PathBuf>) -> Self {
        Self {
            source: source.into(),
            local: local.into(),
        }
    }

    /// The mount source of `lease`'s directory, as the daemon resolves it.
    pub fn source_of(&self, lease: &LeaseId) -> String {
        format!("{}/{}", self.source.trim_end_matches('/'), lease.to_hex())
    }

    /// The bridge as the daemon resolves it.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The bridge in the runner's own namespace.
    pub fn local(&self) -> &Path {
        &self.local
    }

    /// Checks the bridge as the runner sees it: a directory (not a symlink),
    /// owned by the runner's user or by root, and writable by neither group
    /// nor others.
    ///
    /// # Errors
    ///
    /// The fault, in words an operator can act on.
    pub fn check(&self) -> Result<(), BridgeFault> {
        self.open_root(rustix::process::geteuid().as_raw())
            .map(|_| ())
    }

    /// The bridge, opened and checked for a runner running as `euid`.
    fn open_root(&self, euid: u32) -> Result<rustix::fd::OwnedFd, BridgeFault> {
        let root = rustix::fs::open(
            &self.local,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| BridgeFault::NotADirectory)?;
        let stat = rustix::fs::fstat(&root).map_err(|_| BridgeFault::NotADirectory)?;
        match root_fault(
            FileType::from_raw_mode(stat.st_mode),
            stat.st_uid,
            stat.st_mode,
            euid,
        ) {
            Some(fault) => Err(fault),
            None => Ok(root),
        }
    }

    /// Makes `<bridge>/<lease>/` if it is not there, and checks it through a
    /// descriptor: a directory, not a symlink, owned by the runner's user
    /// and not writable by others. Idempotent.
    ///
    /// # Errors
    ///
    /// A [`BridgeFault`], which a refusal turns into a 409.
    pub fn prepare(&self, lease: &LeaseId) -> Result<(), BridgeFault> {
        self.prepare_as(lease, rustix::process::geteuid().as_raw())
    }

    /// [`prepare`](Self::prepare) for a runner running as `euid`.
    fn prepare_as(&self, lease: &LeaseId, euid: u32) -> Result<(), BridgeFault> {
        let root = self.open_root(euid)?;
        let name = lease.to_hex();
        match rustix::fs::mkdirat(&root, name.as_str(), Mode::from_raw_mode(LEASE_DIR_MODE)) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(_) => return Err(BridgeFault::NotMade),
        }
        let dir = rustix::fs::openat(
            &root,
            name.as_str(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| BridgeFault::LeaseEntryNotADirectory)?;
        let stat = rustix::fs::fstat(&dir).map_err(|_| BridgeFault::LeaseEntryNotADirectory)?;
        match entry_fault(
            FileType::from_raw_mode(stat.st_mode),
            stat.st_uid,
            stat.st_mode,
            euid,
        ) {
            Some(fault) => Err(fault),
            None => Ok(()),
        }
    }

    /// Removes `<bridge>/<lease>/` after its container is gone: the socket
    /// the service left, then the directory. Anything else inside keeps the
    /// directory. A directory already gone is not an error.
    pub fn remove(&self, lease: &LeaseId) {
        let Ok(root) = self.open_root(rustix::process::geteuid().as_raw()) else {
            return;
        };
        let name = lease.to_hex();
        if let Ok(dir) = rustix::fs::openat(
            &root,
            name.as_str(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            let _ = rustix::fs::unlinkat(&dir, LEASE_EGRESS_SOCKET_NAME, AtFlags::empty());
            let _ = rustix::fs::unlinkat(&root, name.as_str(), AtFlags::REMOVEDIR);
        }
    }
}

/// What is wrong with the bridge root, judged from its descriptor's `fstat`:
/// a directory, owned by the runner's user (`euid`) or root, writable by
/// neither group nor others.
fn root_fault(kind: FileType, uid: u32, mode: u32, euid: u32) -> Option<BridgeFault> {
    if kind != FileType::Directory {
        Some(BridgeFault::NotADirectory)
    } else if uid != euid && uid != 0 {
        Some(BridgeFault::WrongOwner)
    } else if mode & 0o022 != 0 {
        Some(BridgeFault::Writable)
    } else {
        None
    }
}

/// What is wrong with a lease's directory, judged from its descriptor's
/// `fstat`: a directory, owned by the runner's user (`euid`) and no one
/// else (root's included: the runner made it), and not writable by others.
fn entry_fault(kind: FileType, uid: u32, mode: u32, euid: u32) -> Option<BridgeFault> {
    if kind != FileType::Directory {
        Some(BridgeFault::LeaseEntryNotADirectory)
    } else if uid != euid {
        Some(BridgeFault::LeaseEntryWrongOwner)
    } else if mode & 0o002 != 0 {
        Some(BridgeFault::LeaseEntryWorldWritable)
    } else {
        None
    }
}

/// Why the runner will not use the egress bridge or a lease's directory in
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum BridgeFault {
    /// The bridge is missing, is a symlink or is not a directory.
    NotADirectory,
    /// The bridge belongs to neither the runner's user nor root.
    WrongOwner,
    /// The bridge is writable by its group or by others: the egress service
    /// could replace a lease's directory.
    Writable,
    /// The lease's directory could not be made.
    NotMade,
    /// The lease's entry is a symlink or another non-directory.
    LeaseEntryNotADirectory,
    /// The lease's directory is not owned by the runner's user.
    LeaseEntryWrongOwner,
    /// The lease's directory is writable by others.
    LeaseEntryWorldWritable,
}

impl BridgeFault {
    /// What an operator reads.
    pub const fn message(self) -> &'static str {
        match self {
            Self::NotADirectory => "the egress bridge is missing or is not a directory",
            Self::WrongOwner => "the egress bridge is owned by neither the runner's user nor root",
            Self::Writable => "the egress bridge is writable by its group or by others",
            Self::NotMade => "the lease's egress directory could not be made",
            Self::LeaseEntryNotADirectory => "the lease's egress entry is not a directory",
            Self::LeaseEntryWrongOwner => {
                "the lease's egress directory is not owned by the runner's user"
            }
            Self::LeaseEntryWorldWritable => "the lease's egress directory is writable by others",
        }
    }
}

impl From<BridgeFault> for Refusal {
    fn from(fault: BridgeFault) -> Self {
        Refusal::conflict(fault.message())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt as _};

    use stratum_work_wire::egress::LEASE_EGRESS_SOCKET_NAME;
    use stratum_work_wire::lease::LeaseId;

    use super::{entry_fault, root_fault, BridgeFault, EgressBridge};

    fn lease(byte: u8) -> LeaseId {
        format!("{byte:02x}").repeat(16).parse().expect("lease")
    }

    fn bridge(mode: u32) -> (tempfile::TempDir, EgressBridge) {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(mode)).expect("mode");
        let bridge = EgressBridge::new("/host/egress", dir.path());
        (dir, bridge)
    }

    /// SJ119: the runner makes the lease's directory, owned by itself and
    /// closed to others, and does it again without complaint.
    #[test]
    fn sj119_the_runner_makes_the_lease_directory_and_does_it_again() {
        let (dir, bridge) = bridge(0o755);
        bridge.prepare(&lease(1)).expect("made");
        bridge.prepare(&lease(1)).expect("again");
        let made = dir.path().join(lease(1).to_hex());
        let meta = fs::symlink_metadata(&made).expect("metadata");
        assert!(meta.is_dir());
        assert_eq!(
            std::os::unix::fs::MetadataExt::uid(&meta),
            rustix::process::geteuid().as_raw()
        );
        assert_eq!(meta.permissions().mode() & 0o002, 0, "closed to others");
        assert_eq!(
            bridge.source_of(&lease(1)),
            format!("/host/egress/{}", lease(1).to_hex()),
            "the mount source is the daemon's path and the lease, nothing else"
        );
    }

    /// SJ119: a symlink at the lease's entry, whatever it points at, is
    /// refused, so a directory the egress service had planted cannot be
    /// mounted into a job.
    #[test]
    fn sj119_a_symlink_at_the_lease_entry_is_refused() {
        let (dir, bridge) = bridge(0o755);
        let elsewhere = tempfile::tempdir().expect("tempdir");
        symlink(elsewhere.path(), dir.path().join(lease(2).to_hex())).expect("symlink");
        assert_eq!(
            bridge.prepare(&lease(2)),
            Err(BridgeFault::LeaseEntryNotADirectory)
        );
        // A dangling one too.
        symlink("/nonexistent", dir.path().join(lease(3).to_hex())).expect("symlink");
        assert_eq!(
            bridge.prepare(&lease(3)),
            Err(BridgeFault::LeaseEntryNotADirectory)
        );
    }

    /// SJ119: a file at the lease's entry is refused.
    #[test]
    fn sj119_a_file_at_the_lease_entry_is_refused() {
        let (dir, bridge) = bridge(0o755);
        fs::write(dir.path().join(lease(4).to_hex()), b"x").expect("file");
        assert_eq!(
            bridge.prepare(&lease(4)),
            Err(BridgeFault::LeaseEntryNotADirectory)
        );
    }

    /// SJ119: a directory that others can write to is refused.
    #[test]
    fn sj119_a_world_writable_lease_directory_is_refused() {
        let (dir, bridge) = bridge(0o755);
        let made = dir.path().join(lease(5).to_hex());
        fs::create_dir(&made).expect("dir");
        fs::set_permissions(&made, fs::Permissions::from_mode(0o777)).expect("mode");
        assert_eq!(
            bridge.prepare(&lease(5)),
            Err(BridgeFault::LeaseEntryWorldWritable)
        );
    }

    /// SJ119: the judgement of a lease's directory, from what the descriptor
    /// says: a directory, owned by the runner's user, closed to others. A test
    /// cannot chown, so the owner is judged from the numbers.
    #[test]
    fn sj119_a_lease_directory_of_another_owner_is_refused() {
        use rustix::fs::FileType;
        assert_eq!(entry_fault(FileType::Directory, 1000, 0o770, 1000), None);
        assert_eq!(
            entry_fault(FileType::Directory, 0, 0o770, 1000),
            Some(BridgeFault::LeaseEntryWrongOwner),
            "root's directory is not the runner's, whoever the runner is"
        );
        assert_eq!(
            entry_fault(FileType::Directory, 1001, 0o770, 1000),
            Some(BridgeFault::LeaseEntryWrongOwner)
        );
        assert_eq!(
            entry_fault(FileType::Symlink, 1000, 0o770, 1000),
            Some(BridgeFault::LeaseEntryNotADirectory)
        );
        assert_eq!(
            entry_fault(FileType::Directory, 1000, 0o772, 1000),
            Some(BridgeFault::LeaseEntryWorldWritable)
        );
    }

    /// SJ119: a bridge that neither the runner's user nor root owns, or that
    /// the service's group or others can write, is refused.
    #[test]
    fn sj119_a_bridge_owned_by_another_user_is_refused() {
        use rustix::fs::FileType;
        assert_eq!(root_fault(FileType::Directory, 1000, 0o755, 1000), None);
        assert_eq!(root_fault(FileType::Directory, 0, 0o755, 1000), None);
        assert_eq!(
            root_fault(FileType::Directory, 1001, 0o755, 1000),
            Some(BridgeFault::WrongOwner)
        );
        assert_eq!(
            root_fault(FileType::Directory, 1000, 0o775, 1000),
            Some(BridgeFault::Writable)
        );
        assert_eq!(
            root_fault(FileType::Directory, 1000, 0o757, 1000),
            Some(BridgeFault::Writable)
        );
        assert_eq!(
            root_fault(FileType::RegularFile, 1000, 0o755, 1000),
            Some(BridgeFault::NotADirectory)
        );
    }

    /// SJ119: a bridge that its group or others can write to is refused,
    /// because the egress service could then replace a lease's directory.
    #[test]
    fn sj119_a_bridge_the_service_could_write_to_is_refused() {
        for mode in [0o775, 0o757, 0o777, 0o770 | 0o020] {
            let (_dir, bridge) = bridge(mode);
            assert_eq!(
                bridge.prepare(&lease(6)),
                Err(BridgeFault::Writable),
                "{mode:o}"
            );
            assert_eq!(bridge.check(), Err(BridgeFault::Writable), "{mode:o}");
        }
    }

    /// SJ119: a bridge that is missing, a file or a symlink is refused.
    #[test]
    fn sj119_a_bridge_that_is_missing_a_file_or_a_symlink_is_refused() {
        let scratch = tempfile::tempdir().expect("tempdir");
        let missing = EgressBridge::new("/host/egress", scratch.path().join("absent"));
        assert_eq!(missing.check(), Err(BridgeFault::NotADirectory));
        let file = scratch.path().join("file");
        fs::write(&file, b"x").expect("file");
        assert_eq!(
            EgressBridge::new("/host/egress", &file).check(),
            Err(BridgeFault::NotADirectory)
        );
        let real = tempfile::tempdir().expect("tempdir");
        fs::set_permissions(real.path(), fs::Permissions::from_mode(0o755)).expect("mode");
        let link = scratch.path().join("link");
        symlink(real.path(), &link).expect("symlink");
        assert_eq!(
            EgressBridge::new("/host/egress", &link).check(),
            Err(BridgeFault::NotADirectory)
        );
    }

    /// SJ119: removing a lease's directory takes the service's socket name
    /// and the directory, and nothing else: a directory holding anything
    /// more stays.
    #[test]
    fn sj119_removal_takes_the_socket_name_and_the_directory_only() {
        let (dir, bridge) = bridge(0o755);
        bridge.prepare(&lease(7)).expect("made");
        let made = dir.path().join(lease(7).to_hex());
        fs::write(made.join(LEASE_EGRESS_SOCKET_NAME), b"").expect("socket stand-in");
        bridge.remove(&lease(7));
        assert!(!made.exists(), "gone");
        bridge.remove(&lease(7));
        bridge.prepare(&lease(8)).expect("made");
        let kept = dir.path().join(lease(8).to_hex());
        fs::write(kept.join("other"), b"").expect("other");
        bridge.remove(&lease(8));
        assert!(kept.join("other").exists(), "a foreign entry keeps it");
    }
}
