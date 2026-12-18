//! The runner's side of the start gate (issue 129).
//!
//! A held job's container runs the shim (`stratum-start-gate`) as its
//! entrypoint. The shim waits for `go` in the lease's release directory and
//! then runs the image's own command. This module owns everything the
//! runner does on the host for that:
//!
//! - it checks the shim file once at start: a regular file, owned by root,
//!   readable and executable by everyone and writable by no one but root
//!   (mode `0755`, or `0555` for a file in a read-only store), with no
//!   setuid, setgid or sticky bit, so no one but root can change what the
//!   job is launched by;
//! - it makes one directory per lease under the gate directory with
//!   `mkdirat` and works through descriptors, as [`crate::egress_dir`] does;
//! - it releases a job by writing `go` atomically: a temporary file in the
//!   lease's directory, then a `renameat` in the same directory.
//!
//! The directory is bind-mounted read-only into the container, so the job
//! cannot write the marker. The only authority to release is the runner's
//! ability to write on the host; nothing is signed. The marker survives a
//! runner restart, and its presence tells a resumed runner that the payload
//! was released.
//!
//! **What is not proved.** The runner and the tenant daemon must see both
//! paths at the same place, the daemon's user must be able to reach them,
//! and the file system must allow execution. These are host facts; no test
//! here has run on a host.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use rustix::io::Errno;
use stratum_node_core::MilliCpus;
use stratum_work_wire::lease::LeaseId;
use stratum_work_wire::runner::{GATE_TARGET, RELEASE_DIR_TARGET, RELEASE_MARKER};

use crate::backend::{BindMount, BindOptions};
use crate::cgroup::CgroupLimits;
use crate::profile::NormalisedProfile;
use crate::refusal::Refusal;

/// The mode of a lease's release directory: the daemon's user must be able
/// to read it, and no one but the runner can write it.
const RELEASE_DIR_MODE: u32 = 0o755;

/// The mode of the marker.
const MARKER_MODE: u32 = 0o644;

/// The name the marker is written under before it is renamed into place.
const MARKER_TEMPORARY: &str = ".go.tmp";

/// How long a held job's limits are polled before the runner gives up and
/// kills it. Early reads can show unlimited values while the job is held;
/// the payload has not started, so polling is safe.
pub const DEFAULT_VERIFY_WINDOW: Duration = Duration::from_secs(2);

/// How often a held job's limits are read inside the window.
pub const VERIFY_INTERVAL: Duration = Duration::from_millis(20);

/// The start gate, as the runner is configured with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartGate {
    shim: String,
    dir: PathBuf,
    window: Duration,
}

/// Why the runner will not use the shim or a lease's release directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GateFault {
    /// The shim is missing, is a symlink or is not a regular file.
    ShimNotAFile,
    /// The shim is not owned by UID 0 as the runner sees it.
    ShimNotRoot,
    /// The shim is not a statically linked ELF executable: it names a
    /// program interpreter (`PT_INTERP`), or it is a script or unreadable.
    ShimNotStatic,
    /// The shim is writable by its group or others, has a setuid, setgid or
    /// sticky bit, or is not readable and executable by everyone.
    ShimMode,
    /// The gate directory is missing, is a symlink or is not a directory.
    DirNotADirectory,
    /// The gate directory belongs to neither the runner's user nor root.
    DirWrongOwner,
    /// The gate directory is writable by its group or by others.
    DirWritable,
    /// A lease's release directory could not be made.
    NotMade,
    /// A lease's entry is a symlink or another non-directory.
    EntryNotADirectory,
    /// A lease's directory is not owned by the runner's user.
    EntryWrongOwner,
    /// A lease's directory is writable by its group or by others.
    EntryWritable,
    /// The marker could not be written.
    NotWritten,
}

impl GateFault {
    /// What an operator reads.
    pub const fn message(self) -> &'static str {
        match self {
            Self::ShimNotAFile => "the start gate shim is missing or is not a regular file",
            Self::ShimNotRoot => "the start gate shim is not owned by UID 0 as the runner sees it",
            Self::ShimNotStatic => {
                "the start gate shim is not a statically linked ELF executable (it names a program interpreter, or is a script)"
            }
            Self::ShimMode => "the start gate shim is not mode 0755 or 0555",
            Self::DirNotADirectory => "the start gate directory is missing or is not a directory",
            Self::DirWrongOwner => {
                "the start gate directory is owned by neither the runner's user nor root"
            }
            Self::DirWritable => "the start gate directory is writable by its group or by others",
            Self::NotMade => "the lease's release directory could not be made",
            Self::EntryNotADirectory => "the lease's release entry is not a directory",
            Self::EntryWrongOwner => {
                "the lease's release directory is not owned by the runner's user"
            }
            Self::EntryWritable => "the lease's release directory is writable by others",
            Self::NotWritten => "the release marker could not be written",
        }
    }
}

impl From<GateFault> for Refusal {
    fn from(fault: GateFault) -> Self {
        Refusal::conflict(fault.message())
    }
}

/// What is wrong with the shim, judged from its descriptor's `fstat`: a
/// regular file, owned by root, readable and executable by everyone,
/// writable by no one but root, and with no setuid, setgid or sticky bit.
/// That is mode `0755`, or `0555` for a file in a read-only store.
pub fn shim_fault(kind: FileType, uid: u32, mode: u32) -> Option<GateFault> {
    if kind != FileType::RegularFile {
        Some(GateFault::ShimNotAFile)
    } else if uid != 0 {
        Some(GateFault::ShimNotRoot)
    } else if mode & 0o7022 != 0 || mode & 0o555 != 0o555 {
        Some(GateFault::ShimMode)
    } else {
        None
    }
}

/// The program header type that names a program interpreter.
const PT_INTERP: u32 = 3;

/// The most program headers read from a shim: far above any real binary.
const MAX_PROGRAM_HEADERS: u64 = 1024;

/// `e_type` of an executable file.
const ET_EXEC: u64 = 2;

/// `e_type` of a position-independent executable (or a shared object).
const ET_DYN: u64 = 3;

/// The ELF `e_machine` of the architecture this runner is built for, or
/// `None` for one this check does not know (every shim is then refused).
const fn native_machine() -> Option<u16> {
    match std::env::consts::ARCH.as_bytes() {
        b"x86_64" => Some(62),
        b"aarch64" => Some(183),
        b"x86" => Some(3),
        b"arm" => Some(40),
        b"riscv64" => Some(243),
        b"powerpc64" => Some(21),
        b"s390x" => Some(22),
        _ => None,
    }
}

/// Whether `file` is an ELF executable for this machine with no program
/// interpreter: `e_type` is `ET_EXEC` or `ET_DYN`, `e_machine` is the
/// runner's own, and there is no `PT_INTERP` program header, so the kernel
/// runs it without loading anything from the file system it is started in
/// (a static or static-pie build). A script, a truncated file, a foreign
/// architecture (which a `binfmt_misc` handler could resolve through the
/// job's root file system) or a malformed header table is not.
///
/// This reads the ELF header and the program header table only, for both
/// classes and both byte orders, and allocates at most 1024 entries of the
/// exact size the class defines. It does not prove the file is a good
/// program; the mode and owner checks and the operator's build do that.
pub fn is_static_elf(file: &std::fs::File) -> bool {
    static_elf(file, native_machine()).unwrap_or(false)
}

fn static_elf(file: &std::fs::File, machine: Option<u16>) -> Option<bool> {
    use std::os::unix::fs::FileExt as _;

    let mut ident = [0_u8; 64];
    file.read_exact_at(&mut ident, 0).ok()?;
    if ident[..4] != [0x7f, b'E', b'L', b'F'] {
        return Some(false);
    }
    let wide = match ident[4] {
        1 => false,
        2 => true,
        _ => return Some(false),
    };
    let big = match ident[5] {
        1 => false,
        2 => true,
        _ => return Some(false),
    };
    let half = |at: usize| {
        let raw = [ident[at], ident[at + 1]];
        u64::from(if big {
            u16::from_be_bytes(raw)
        } else {
            u16::from_le_bytes(raw)
        })
    };
    let word = |at: usize| {
        let raw = [ident[at], ident[at + 1], ident[at + 2], ident[at + 3]];
        u64::from(if big {
            u32::from_be_bytes(raw)
        } else {
            u32::from_le_bytes(raw)
        })
    };
    let quad = |bytes: &[u8]| {
        let mut raw = [0_u8; 8];
        raw.copy_from_slice(bytes);
        if big {
            u64::from_be_bytes(raw)
        } else {
            u64::from_le_bytes(raw)
        }
    };
    let kind_of_file = half(16);
    if kind_of_file != ET_EXEC && kind_of_file != ET_DYN {
        return Some(false);
    }
    if Some(u16::try_from(half(18)).ok()?) != machine {
        return Some(false);
    }
    let (table, entry_size, count) = if wide {
        (quad(&ident[32..40]), half(54), half(56))
    } else {
        (word(28), half(42), half(44))
    };
    let defined = if wide { 56 } else { 32 };
    if count == 0 || count > MAX_PROGRAM_HEADERS || entry_size != defined {
        return Some(false);
    }
    let mut headers = vec![0_u8; usize::try_from(entry_size.checked_mul(count)?).ok()?];
    file.read_exact_at(&mut headers, table).ok()?;
    for entry in headers.chunks_exact(usize::try_from(entry_size).ok()?) {
        let raw = [entry[0], entry[1], entry[2], entry[3]];
        let kind = if big {
            u32::from_be_bytes(raw)
        } else {
            u32::from_le_bytes(raw)
        };
        if kind == PT_INTERP {
            return Some(false);
        }
    }
    Some(true)
}

/// What is wrong with the gate directory: a directory owned by the runner's
/// user (`euid`) or root, writable by neither group nor others.
fn dir_fault(kind: FileType, uid: u32, mode: u32, euid: u32) -> Option<GateFault> {
    if kind != FileType::Directory {
        Some(GateFault::DirNotADirectory)
    } else if uid != euid && uid != 0 {
        Some(GateFault::DirWrongOwner)
    } else if mode & 0o022 != 0 {
        Some(GateFault::DirWritable)
    } else {
        None
    }
}

/// What is wrong with a lease's directory: a directory owned by the
/// runner's user and writable by neither group nor others.
fn entry_fault(kind: FileType, uid: u32, mode: u32, euid: u32) -> Option<GateFault> {
    if kind != FileType::Directory {
        Some(GateFault::EntryNotADirectory)
    } else if uid != euid {
        Some(GateFault::EntryWrongOwner)
    } else if mode & 0o022 != 0 {
        Some(GateFault::EntryWritable)
    } else {
        None
    }
}

const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

impl StartGate {
    /// A gate whose shim is the file at `shim` and whose per-lease
    /// directories are under `dir`. Both paths are read by the runner and
    /// by the tenant daemon at the same place.
    pub fn new(shim: impl Into<String>, dir: impl Into<PathBuf>) -> Self {
        Self {
            shim: shim.into(),
            dir: dir.into(),
            window: DEFAULT_VERIFY_WINDOW,
        }
    }

    /// The same gate with another verification window.
    #[must_use]
    pub fn with_verify_window(mut self, window: Duration) -> Self {
        self.window = window;
        self
    }

    /// How long a held job's limits are polled.
    pub fn verify_window(&self) -> Duration {
        self.window
    }

    /// The shim's host path.
    pub fn shim(&self) -> &str {
        &self.shim
    }

    /// The root of the per-lease directories.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The release directory of `lease`, as the daemon resolves it.
    pub fn source_of(&self, lease: &LeaseId) -> String {
        format!(
            "{}/{}",
            self.dir.to_string_lossy().trim_end_matches('/'),
            lease.to_hex()
        )
    }

    /// The two mounts of a held job: the shim at [`GATE_TARGET`] and the
    /// lease's directory at [`RELEASE_DIR_TARGET`], both read-only.
    pub fn mounts(&self, lease: &LeaseId) -> [BindMount; 2] {
        [
            BindMount {
                source: self.shim.clone(),
                target: GATE_TARGET.to_owned(),
                read_only: true,
                options: BindOptions::Default,
            },
            BindMount {
                source: self.source_of(lease),
                target: RELEASE_DIR_TARGET.to_owned(),
                read_only: true,
                options: BindOptions::Default,
            },
        ]
    }

    /// Checks the shim and the gate directory, for the runner's start.
    ///
    /// # Errors
    ///
    /// The fault, in words an operator can act on.
    pub fn check(&self) -> Result<(), GateFault> {
        let shim = rustix::fs::open(
            &self.shim,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| GateFault::ShimNotAFile)?;
        let stat = rustix::fs::fstat(&shim).map_err(|_| GateFault::ShimNotAFile)?;
        if let Some(fault) = shim_fault(
            FileType::from_raw_mode(stat.st_mode),
            stat.st_uid,
            stat.st_mode,
        ) {
            return Err(fault);
        }
        // The shim runs inside the job's root file system. A dynamic one
        // would be loaded by the image's own loader and libc, so code the
        // image chooses would run before the limits are verified.
        if !is_static_elf(&std::fs::File::from(shim)) {
            return Err(GateFault::ShimNotStatic);
        }
        self.open_root(rustix::process::geteuid().as_raw())
            .map(|_| ())
    }

    fn open_root(&self, euid: u32) -> Result<rustix::fd::OwnedFd, GateFault> {
        let root = rustix::fs::open(&self.dir, DIR_FLAGS, Mode::empty())
            .map_err(|_| GateFault::DirNotADirectory)?;
        let stat = rustix::fs::fstat(&root).map_err(|_| GateFault::DirNotADirectory)?;
        match dir_fault(
            FileType::from_raw_mode(stat.st_mode),
            stat.st_uid,
            stat.st_mode,
            euid,
        ) {
            Some(fault) => Err(fault),
            None => Ok(root),
        }
    }

    /// Opens `<dir>/<lease>/` through the root's descriptor and checks it.
    fn open_entry(
        root: &rustix::fd::OwnedFd,
        lease: &LeaseId,
        euid: u32,
    ) -> Result<rustix::fd::OwnedFd, GateFault> {
        let dir = rustix::fs::openat(root, lease.to_hex().as_str(), DIR_FLAGS, Mode::empty())
            .map_err(|_| GateFault::EntryNotADirectory)?;
        let stat = rustix::fs::fstat(&dir).map_err(|_| GateFault::EntryNotADirectory)?;
        match entry_fault(
            FileType::from_raw_mode(stat.st_mode),
            stat.st_uid,
            stat.st_mode,
            euid,
        ) {
            Some(fault) => Err(fault),
            None => Ok(dir),
        }
    }

    /// Makes `<dir>/<lease>/` if it is not there and checks it through a
    /// descriptor. Idempotent.
    ///
    /// # Errors
    ///
    /// A [`GateFault`], which a refusal turns into a 409.
    pub fn prepare(&self, lease: &LeaseId) -> Result<(), GateFault> {
        let euid = rustix::process::geteuid().as_raw();
        let root = self.open_root(euid)?;
        match rustix::fs::mkdirat(
            &root,
            lease.to_hex().as_str(),
            Mode::from_raw_mode(RELEASE_DIR_MODE),
        ) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(_) => return Err(GateFault::NotMade),
        }
        Self::open_entry(&root, lease, euid).map(|_| ())
    }

    /// Whether `lease`'s directory holds the marker: `None` when the gate
    /// directory or the lease's entry cannot be opened and checked, so that
    /// nothing is known.
    pub fn marker(&self, lease: &LeaseId) -> Option<bool> {
        let euid = rustix::process::geteuid().as_raw();
        let root = self.open_root(euid).ok()?;
        let dir = Self::open_entry(&root, lease, euid).ok()?;
        Some(rustix::fs::statat(&dir, RELEASE_MARKER, AtFlags::SYMLINK_NOFOLLOW).is_ok())
    }

    /// Whether `lease`'s directory holds the marker. A directory that is
    /// missing or refused holds none.
    pub fn is_released(&self, lease: &LeaseId) -> bool {
        self.marker(lease) == Some(true)
    }

    /// Writes the marker if it is not there: a temporary file, synced, then
    /// renamed through the directory's descriptor. Returns `true` when this
    /// call wrote it and `false` when it was already in place.
    ///
    /// # Errors
    ///
    /// A [`GateFault`] when the directory is refused or the write fails.
    pub fn release(&self, lease: &LeaseId) -> Result<bool, GateFault> {
        let euid = rustix::process::geteuid().as_raw();
        let root = self.open_root(euid)?;
        let dir = Self::open_entry(&root, lease, euid)?;
        if rustix::fs::statat(&dir, RELEASE_MARKER, AtFlags::SYMLINK_NOFOLLOW).is_ok() {
            return Ok(false);
        }
        let file = rustix::fs::openat(
            &dir,
            MARKER_TEMPORARY,
            OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(MARKER_MODE),
        )
        .map_err(|_| GateFault::NotWritten)?;
        rustix::io::write(&file, b"go\n").map_err(|_| GateFault::NotWritten)?;
        rustix::fs::fsync(&file).map_err(|_| GateFault::NotWritten)?;
        rustix::fs::renameat(&dir, MARKER_TEMPORARY, &dir, RELEASE_MARKER)
            .map_err(|_| GateFault::NotWritten)?;
        // Best effort: the marker is in place whether or not the directory
        // reaches the disk before a crash, and a missing marker only means
        // the job is held a little longer.
        let _ = rustix::fs::fsync(&dir);
        Ok(true)
    }

    /// Removes `<dir>/<lease>/` after its container is gone. A directory
    /// already gone is not an error; anything unexpected inside keeps it.
    pub fn remove(&self, lease: &LeaseId) {
        let euid = rustix::process::geteuid().as_raw();
        let Ok(root) = self.open_root(euid) else {
            return;
        };
        if let Ok(dir) = Self::open_entry(&root, lease, euid) {
            let _ = rustix::fs::unlinkat(&dir, RELEASE_MARKER, AtFlags::empty());
            let _ = rustix::fs::unlinkat(&dir, MARKER_TEMPORARY, AtFlags::empty());
            let _ = rustix::fs::unlinkat(&root, lease.to_hex().as_str(), AtFlags::REMOVEDIR);
        }
    }
}

/// The limit files a correct daemon writes for the container `profile`
/// describes. A release has no create request to take the limits from, so
/// it reads them back from the container the runner itself created.
pub fn limits_of(profile: &NormalisedProfile) -> CgroupLimits {
    let millicpus = u32::try_from(profile.nano_cpus / 1_000_000).unwrap_or(u32::MAX);
    CgroupLimits {
        cpu_max: MilliCpus::new(millicpus).cpu_max(),
        memory_max: profile.memory.to_string(),
        // A runner-made job never has swap (its swap limit equals its
        // memory), so the file must read 0, as `CgroupLimits::expected`
        // has it. A profile that differs is not accepted as unlimited.
        memory_swap_max: "0".to_owned(),
        pids_max: profile.pids_limit.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt as _};

    use rustix::fs::FileType;
    use stratum_work_wire::lease::LeaseId;

    use super::{is_static_elf, shim_fault, GateFault, StartGate};

    fn lease(byte: u8) -> LeaseId {
        format!("{byte:02x}").repeat(16).parse().expect("lease")
    }

    fn gate(mode: u32) -> (tempfile::TempDir, StartGate) {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(mode)).expect("mode");
        let gate = StartGate::new("/opt/stratum/stratum-start-gate", dir.path());
        (dir, gate)
    }

    #[test]
    fn g129_the_shim_must_be_a_root_owned_regular_file_of_mode_0755_or_0555() {
        assert_eq!(shim_fault(FileType::RegularFile, 0, 0o100_755), None, "ok");
        assert_eq!(
            shim_fault(FileType::RegularFile, 0, 0o100_555),
            None,
            "0555, as a file in a read-only store has it"
        );
        assert_eq!(
            shim_fault(FileType::Symlink, 0, 0o120_755),
            Some(GateFault::ShimNotAFile),
            "a symlink"
        );
        assert_eq!(
            shim_fault(FileType::RegularFile, 1000, 0o100_755),
            Some(GateFault::ShimNotRoot),
            "not root"
        );
        for mode in [
            0o100_775, 0o100_757, 0o100_700, 0o104_755, 0o102_755, 0o101_755,
        ] {
            assert_eq!(
                shim_fault(FileType::RegularFile, 0, mode),
                Some(GateFault::ShimMode),
                "{mode:o}"
            );
        }
    }

    #[test]
    fn g129_the_runner_makes_the_release_directory_and_writes_the_marker_once() {
        let (dir, gate) = gate(0o755);
        gate.prepare(&lease(1)).expect("made");
        gate.prepare(&lease(1)).expect("again");
        assert!(!gate.is_released(&lease(1)), "no marker yet");
        assert!(gate.release(&lease(1)).expect("written"), "first write");
        assert!(gate.is_released(&lease(1)), "the marker is there");
        assert!(
            !gate.release(&lease(1)).expect("kept"),
            "second writes none"
        );
        let names: Vec<_> = fs::read_dir(dir.path().join(lease(1).to_hex()))
            .expect("lists")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(names, vec!["go"], "no temporary file is left");
        gate.remove(&lease(1));
        assert!(!dir.path().join(lease(1).to_hex()).exists(), "removed");
    }

    #[test]
    fn g129_a_symlinked_lease_entry_is_refused() {
        let (dir, gate) = gate(0o755);
        let elsewhere = tempfile::tempdir().expect("elsewhere");
        symlink(elsewhere.path(), dir.path().join(lease(2).to_hex())).expect("symlink");
        assert_eq!(
            gate.prepare(&lease(2)),
            Err(GateFault::EntryNotADirectory),
            "refused"
        );
        assert_eq!(gate.release(&lease(2)), Err(GateFault::EntryNotADirectory));
        assert!(!elsewhere.path().join("go").exists(), "nothing written");
    }

    #[test]
    fn g129_a_gate_directory_writable_by_others_is_refused() {
        let (_dir, gate) = gate(0o777);
        assert_eq!(gate.prepare(&lease(3)), Err(GateFault::DirWritable));
    }

    #[test]
    fn g129_the_mounts_are_read_only_and_name_the_lease() {
        let (_dir, gate) = gate(0o755);
        let [shim, release] = gate.mounts(&lease(4));
        assert_eq!(shim.source, "/opt/stratum/stratum-start-gate");
        assert_eq!(shim.target, "/.stratum/gate");
        assert_eq!(release.target, "/.stratum/release");
        assert!(release.source.ends_with(&lease(4).to_hex()), "{release:?}");
        assert!(shim.read_only && release.read_only, "read-only");
    }
    /// The class and byte order of a test ELF file.
    #[derive(Clone, Copy)]
    struct Layout {
        wide: bool,
        big: bool,
    }

    const LE64: Layout = Layout {
        wide: true,
        big: false,
    };

    /// An ELF file of one program header of type `kind`, with the given
    /// class, byte order, `e_type` and `e_machine`.
    fn elf(layout: Layout, e_type: u16, machine: u16, kind: u32) -> Vec<u8> {
        let Layout { wide, big } = layout;
        let half = |value: u16| {
            if big {
                value.to_be_bytes()
            } else {
                value.to_le_bytes()
            }
        };
        let word = |value: u32| {
            if big {
                value.to_be_bytes()
            } else {
                value.to_le_bytes()
            }
        };
        let size: u16 = if wide { 56 } else { 32 };
        let mut bytes = vec![0_u8; 64 + usize::from(size)];
        bytes[..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
        bytes[4] = if wide { 2 } else { 1 };
        bytes[5] = if big { 2 } else { 1 };
        bytes[16..18].copy_from_slice(&half(e_type));
        bytes[18..20].copy_from_slice(&half(machine));
        if wide {
            let table = if big {
                64_u64.to_be_bytes()
            } else {
                64_u64.to_le_bytes()
            };
            bytes[32..40].copy_from_slice(&table);
            bytes[54..56].copy_from_slice(&half(size));
            bytes[56..58].copy_from_slice(&half(1));
        } else {
            bytes[28..32].copy_from_slice(&word(64));
            bytes[42..44].copy_from_slice(&half(size));
            bytes[44..46].copy_from_slice(&half(1));
        }
        bytes[64..68].copy_from_slice(&word(kind));
        bytes
    }

    fn native() -> u16 {
        super::native_machine().expect("a known architecture")
    }

    fn elf64(kind: u32) -> Vec<u8> {
        elf(LE64, 3, native(), kind)
    }

    fn file_of(bytes: &[u8]) -> fs::File {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("shim");
        fs::write(&path, bytes).expect("write");
        fs::File::open(path).expect("open")
    }

    #[test]
    fn g129_a_shim_with_a_program_interpreter_or_no_elf_header_is_refused() {
        assert!(is_static_elf(&file_of(&elf64(1))), "a load segment only");
        assert!(!is_static_elf(&file_of(&elf64(3))), "PT_INTERP");
        assert!(
            !is_static_elf(&file_of(b"#!/bin/sh\nexec true\n")),
            "script"
        );
        assert!(!is_static_elf(&file_of(&elf64(1)[..70])), "truncated table");
        let mut none = elf64(1);
        none[56..58].copy_from_slice(&0_u16.to_le_bytes());
        assert!(!is_static_elf(&file_of(&none)), "no program headers");
        let mut wide = elf64(1);
        wide[54..56].copy_from_slice(&u16::MAX.to_le_bytes());
        wide[56..58].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(!is_static_elf(&file_of(&wide)), "an absurd table");
        assert!(
            is_static_elf(&file_of(&elf(LE64, 2, native(), 1))),
            "ET_EXEC"
        );
        for (wide, big) in [(false, false), (false, true), (true, true)] {
            assert!(
                is_static_elf(&file_of(&elf(Layout { wide, big }, 3, native(), 1))),
                "wide {wide} big {big}"
            );
            assert!(
                !is_static_elf(&file_of(&elf(Layout { wide, big }, 3, native(), 3))),
                "PT_INTERP, wide {wide} big {big}"
            );
        }
    }

    #[test]
    fn g129_a_shim_of_another_type_machine_or_header_size_is_refused() {
        assert!(
            !is_static_elf(&file_of(&elf(LE64, 1, native(), 1))),
            "ET_REL"
        );
        assert!(
            !is_static_elf(&file_of(&elf(LE64, 4, native(), 1))),
            "ET_CORE"
        );
        assert!(
            !is_static_elf(&file_of(&elf(LE64, 3, native() ^ 1, 1))),
            "another architecture"
        );
        let mut odd = elf64(1);
        odd[54..56].copy_from_slice(&57_u16.to_le_bytes());
        assert!(
            !is_static_elf(&file_of(&odd)),
            "an entry size the class does not define"
        );
        let mut huge = elf64(1);
        huge[54..56].copy_from_slice(&u16::MAX.to_le_bytes());
        huge[56..58].copy_from_slice(&1024_u16.to_le_bytes());
        assert!(
            !is_static_elf(&file_of(&huge)),
            "no 64 MiB read for a header table"
        );
    }

    #[test]
    fn g129_the_limits_expect_no_swap_whatever_the_profile_says() {
        let spec = crate::profile::build_spec(
            &crate::tests::node(),
            "/bridge",
            &crate::tests::request(crate::tests::node(), lease(9)),
        );
        let mut profile = crate::profile::expected(&spec);
        profile.memory_swap = profile.memory + 1;
        assert_eq!(super::limits_of(&profile).memory_swap_max, "0");
    }
}
