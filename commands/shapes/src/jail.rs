//! Confine this process, then replace it with an untrusted program.
//!
//! Two kernel mechanisms are used together, both through maintained crates:
//!
//! - **Landlock** limits files to the paths given, refuses TCP bind and
//!   connect, and keeps the program from signalling or reaching abstract Unix
//!   sockets of processes outside the box.
//! - **seccomp** makes socket creation, `ptrace`, cross-process memory access,
//!   io_uring, System V and POSIX message objects, and every change to a
//!   file's mode, owner, times or extended attributes fail with `EPERM`.
//!
//! What the box does not hide: the names and metadata of files elsewhere
//! (`stat` still answers), and descriptors the caller left open and
//! inheritable. Start it from a process that holds nothing it should not see.
//!
//! Either failing to apply is an error: the program is not started.

use anyhow::{anyhow, bail, Context, Result};
use landlock::{
    Access, AccessFs, AccessNet, CompatLevel, Compatible, PathBeneath, PathFd, Ruleset,
    RulesetAttr, RulesetCreatedAttr, RulesetStatus, Scope, ABI,
};
use seccompiler::{apply_filter, BpfProgram, SeccompAction, SeccompFilter, TargetArch};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

/// The Landlock interface version the box needs: Linux 6.12 or newer.
const LANDLOCK: ABI = ABI::V6;

/// What the confined program may touch.
#[derive(Debug, Default)]
pub struct Limits {
    /// Directories it may read and list.
    pub read_dirs: Vec<PathBuf>,
    /// Single files it may read and execute.
    pub read_files: Vec<PathBuf>,
    /// Directories it may read and write.
    pub write_dirs: Vec<PathBuf>,
    /// Its working directory, also its `HOME`.
    pub cwd: Option<PathBuf>,
}

fn landlock(limits: &Limits) -> Result<()> {
    let read = AccessFs::from_read(LANDLOCK);
    let mut ruleset = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(AccessFs::from_all(LANDLOCK))?
        .handle_access(AccessNet::from_all(LANDLOCK))?
        .scope(Scope::from_all(LANDLOCK))?
        .create()?;
    for dir in &limits.read_dirs {
        let fd = PathFd::new(dir).with_context(|| format!("cannot open {}", dir.display()))?;
        ruleset = ruleset.add_rule(PathBeneath::new(fd, read))?;
    }
    for file in &limits.read_files {
        let fd = PathFd::new(file).with_context(|| format!("cannot open {}", file.display()))?;
        ruleset = ruleset.add_rule(PathBeneath::new(fd, AccessFs::Execute | AccessFs::ReadFile))?;
    }
    for dir in &limits.write_dirs {
        let fd = PathFd::new(dir).with_context(|| format!("cannot open {}", dir.display()))?;
        ruleset = ruleset.add_rule(PathBeneath::new(fd, AccessFs::from_all(LANDLOCK)))?;
    }
    let status = ruleset.restrict_self()?;
    if status.ruleset != RulesetStatus::FullyEnforced {
        bail!("the kernel enforced only part of the Landlock rules");
    }
    Ok(())
}

fn seccomp() -> Result<()> {
    let arch: TargetArch = std::env::consts::ARCH
        .try_into()
        .map_err(|_| anyhow!("no seccomp filter for {}", std::env::consts::ARCH))?;
    #[allow(unused_mut)]
    let mut denied = vec![
        // No sockets of any family, and no reaching into other processes.
        libc::SYS_socket,
        libc::SYS_socketpair,
        libc::SYS_connect,
        libc::SYS_bind,
        libc::SYS_ptrace,
        libc::SYS_process_vm_readv,
        libc::SYS_process_vm_writev,
        libc::SYS_io_uring_setup,
        // Landlock does not cover changes to a file's mode, owner, times or
        // extended attributes, so these are refused outright.
        libc::SYS_fchmod,
        libc::SYS_fchmodat,
        libc::SYS_fchmodat2,
        libc::SYS_fchown,
        libc::SYS_fchownat,
        libc::SYS_utimensat,
        libc::SYS_setxattr,
        libc::SYS_lsetxattr,
        libc::SYS_fsetxattr,
        libc::SYS_removexattr,
        libc::SYS_lremovexattr,
        libc::SYS_fremovexattr,
        // System V and POSIX objects outlive the process and sit outside the box.
        libc::SYS_shmget,
        libc::SYS_semget,
        libc::SYS_msgget,
        libc::SYS_mq_open,
    ];
    #[cfg(target_arch = "x86_64")]
    {
        denied.extend([
            libc::SYS_chmod,
            libc::SYS_chown,
            libc::SYS_lchown,
            libc::SYS_utime,
            libc::SYS_utimes,
            libc::SYS_futimesat,
        ]);
        // The same calls through the x32 interface. It shares the 64-bit
        // numbers below 512 and renumbers the rest.
        const X32: i64 = 0x4000_0000;
        let shared: Vec<i64> = denied
            .iter()
            .filter(|nr| **nr < 512)
            .map(|nr| X32 | nr)
            .collect();
        denied.extend(shared);
        // The x32-only numbers for ptrace, process_vm_readv and
        // process_vm_writev, in addition to their shared low numbers above.
        denied.extend([X32 | 521, X32 | 539, X32 | 540]);
    }
    let rules: BTreeMap<i64, Vec<seccompiler::SeccompRule>> =
        denied.into_iter().map(|nr| (nr, Vec::new())).collect();
    let filter = SeccompFilter::new(
        rules,
        SeccompAction::Allow,
        SeccompAction::Errno(libc::EPERM as u32),
        arch,
    )?;
    let program: BpfProgram = filter.try_into()?;
    apply_filter(&program)?;
    Ok(())
}

/// Apply `limits` to this process and replace it with `program`. Returns only
/// when something failed; the program has not run in that case.
pub fn enter(limits: &Limits, program: &OsString, args: &[OsString]) -> anyhow::Error {
    let confined = (|| -> Result<()> {
        if let Some(cwd) = &limits.cwd {
            std::env::set_current_dir(cwd)
                .with_context(|| format!("cannot enter {}", cwd.display()))?;
        }
        // If the program that started this one dies, the confined program is killed.
        rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::KILL))
            .context("cannot tie the program's life to its parent")?;
        landlock(limits).context("Landlock (needs Linux 6.12 or newer with Landlock enabled)")?;
        seccomp().context("seccomp")?;
        Ok(())
    })();
    if let Err(error) = confined {
        return error;
    }
    let mut command = Command::new(program);
    command.args(args).env_clear();
    for key in ["PATH", "LANG", "TERM"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    let home = limits
        .cwd
        .clone()
        .unwrap_or_else(|| PathBuf::from("/nonexistent"));
    command.env("HOME", home);
    anyhow::Error::new(command.exec()).context(format!("cannot start {program:?}"))
}
