//! Confine this process, then replace it with an untrusted program.
//!
//! A command that must run a program it does not trust re-runs itself with
//! [`ENTRY`] as its first argument. That second process applies the box to
//! itself and then becomes the program, so the box is in place before the
//! program's first instruction. No `unsafe` code is needed for this.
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
//! It sets no CPU or memory limit; the caller applies a timeout. A file size
//! limit is optional.
//!
//! Either mechanism failing to apply is an error: the program is not started.
//!
//! ```no_run
//! use std::process::Command;
//! use stratum_sandbox::Limits;
//!
//! // In `main`, before anything else:
//! let mut args = std::env::args_os().skip(1);
//! if args.next().is_some_and(|first| first == stratum_sandbox::ENTRY) {
//!     let (limits, program, rest) = stratum_sandbox::parse(args).expect("sandbox arguments");
//!     // Decide here whether `program` is one this command may start.
//!     let error = stratum_sandbox::enter(&limits, &program, &rest);
//!     eprintln!("sandbox: {error:#}");
//!     std::process::exit(126);
//! }
//!
//! // Elsewhere, to start the program confined:
//! let limits = Limits {
//!     read_files: vec!["/opt/tool/bin/tool".into()],
//!     write_dirs: vec!["/tmp/scratch".into()],
//!     cwd: Some("/tmp/scratch".into()),
//!     ..Limits::default()
//! };
//! let me = std::env::current_exe().unwrap();
//! let mut command: Command =
//!     stratum_sandbox::command(&me, &limits, "/opt/tool/bin/tool".as_ref(), &["--version".into()]);
//! let _ = command.status();
//! ```

use anyhow::{anyhow, bail, Context, Result};
use landlock::{
    Access, AccessFs, AccessNet, CompatLevel, Compatible, PathBeneath, PathFd, Ruleset,
    RulesetAttr, RulesetCreatedAttr, RulesetStatus, Scope, ABI,
};
use seccompiler::{apply_filter, BpfProgram, SeccompAction, SeccompFilter, TargetArch};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The Landlock interface version the box needs: Linux 6.12 or newer.
const LANDLOCK: ABI = ABI::V6;

/// What the confined program may touch.
#[derive(Debug, Default)]
pub struct Limits {
    /// Directories it may read, list and execute programs from.
    pub read_dirs: Vec<PathBuf>,
    /// Directories it may read and list but not execute from: shared
    /// libraries and data. Loading a library needs only this.
    pub data_dirs: Vec<PathBuf>,
    /// Single files it may read and execute.
    pub read_files: Vec<PathBuf>,
    /// Directories it may read and write.
    pub write_dirs: Vec<PathBuf>,
    /// Its working directory, also its `HOME`.
    pub cwd: Option<PathBuf>,
    /// The largest file it may write, in bytes. A write past it fails.
    pub file_bytes: Option<u64>,
    /// Environment variables it is given, besides `PATH`, `LANG`, `TERM` and
    /// `HOME`. Nothing else of the caller's environment reaches it.
    pub env: Vec<(OsString, OsString)>,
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
    for dir in &limits.data_dirs {
        let fd = PathFd::new(dir).with_context(|| format!("cannot open {}", dir.display()))?;
        ruleset = ruleset.add_rule(PathBeneath::new(fd, AccessFs::ReadFile | AccessFs::ReadDir))?;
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
        if let Some(bytes) = limits.file_bytes {
            let limit = rustix::process::Rlimit {
                current: Some(bytes),
                maximum: Some(bytes),
            };
            rustix::process::setrlimit(rustix::process::Resource::Fsize, limit)
                .context("cannot limit file size")?;
        }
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
    for (key, value) in &limits.env {
        command.env(key, value);
    }
    anyhow::Error::new(command.exec()).context(format!("cannot start {program:?}"))
}

/// First argument of the internal call that confines and starts a program.
pub const ENTRY: &str = "__jail";

/// The command that re-runs `me` (this executable) to confine `program` to
/// `limits` and start it with `args`.
pub fn command(me: &Path, limits: &Limits, program: &OsStr, args: &[OsString]) -> Command {
    let mut command = Command::new(me);
    command.arg(ENTRY);
    for dir in &limits.read_dirs {
        command.arg("--ro").arg(dir);
    }
    for dir in &limits.data_dirs {
        command.arg("--data").arg(dir);
    }
    for file in &limits.read_files {
        command.arg("--rofile").arg(file);
    }
    if let Some(bytes) = limits.file_bytes {
        command.arg("--fsize").arg(bytes.to_string());
    }
    for (key, value) in &limits.env {
        command.arg("--env").arg(key).arg(value);
    }
    for dir in &limits.write_dirs {
        command.arg("--rw").arg(dir);
    }
    if let Some(cwd) = &limits.cwd {
        command.arg("--cwd").arg(cwd);
    }
    command.arg("--").arg(program).args(args);
    command
}

/// Read back what [`command`] wrote: the arguments after [`ENTRY`]. Returns
/// the limits, the program and the program's own arguments.
pub fn parse(
    mut args: impl Iterator<Item = OsString>,
) -> Result<(Limits, OsString, Vec<OsString>)> {
    let mut limits = Limits::default();
    while let Some(arg) = args.next() {
        if arg == "--" {
            let program = args.next().context("no program to confine")?;
            return Ok((limits, program, args.collect()));
        }
        let value = args
            .next()
            .with_context(|| format!("{arg:?} needs a value"))?;
        if arg == "--env" {
            let setting = args.next().context("--env needs a name and a value")?;
            limits.env.push((value, setting));
            continue;
        }
        let value = PathBuf::from(value);
        match arg.to_str() {
            Some("--fsize") => {
                let bytes = value.to_str().and_then(|text| text.parse().ok());
                limits.file_bytes = Some(bytes.context("--fsize needs a number of bytes")?);
            }
            Some("--data") => limits.data_dirs.push(value),
            Some("--ro") => limits.read_dirs.push(value),
            Some("--rofile") => limits.read_files.push(value),
            Some("--rw") => limits.write_dirs.push(value),
            Some("--cwd") => limits.cwd = Some(value),
            _ => bail!("unknown sandbox option {arg:?}"),
        }
    }
    bail!("no program to confine")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_round_trips_through_parse() {
        let limits = Limits {
            read_dirs: vec!["/usr/lib".into()],
            data_dirs: vec!["/lib".into()],
            file_bytes: Some(4096),
            env: vec![("A".into(), "b=c".into())],
            read_files: vec!["/opt/tool".into()],
            write_dirs: vec!["/tmp/a".into()],
            cwd: Some("/tmp/a".into()),
        };
        let built = command(
            Path::new("/bin/self"),
            &limits,
            OsStr::new("/opt/tool"),
            &["--flag".into(), "--".into(), "x".into()],
        );
        let mut args = built.get_args().map(OsString::from);
        assert_eq!(args.next().unwrap(), ENTRY);
        let (parsed, program, rest) = parse(args).unwrap();
        assert_eq!(parsed.read_dirs, limits.read_dirs);
        assert_eq!(parsed.read_files, limits.read_files);
        assert_eq!(parsed.data_dirs, limits.data_dirs);
        assert_eq!(parsed.file_bytes, Some(4096));
        assert_eq!(parsed.env, limits.env);
        assert_eq!(parsed.write_dirs, limits.write_dirs);
        assert_eq!(parsed.cwd, limits.cwd);
        assert_eq!(program, "/opt/tool");
        assert_eq!(rest, ["--flag", "--", "x"]);
    }

    #[test]
    fn bad_entry_arguments_are_refused() {
        let strs = |items: &[&str]| {
            items
                .iter()
                .map(OsString::from)
                .collect::<Vec<_>>()
                .into_iter()
        };
        assert!(parse(strs(&[])).is_err());
        assert!(parse(strs(&["--ro"])).is_err());
        assert!(parse(strs(&["--bogus", "x", "--", "p"])).is_err());
        assert!(parse(strs(&["--ro", "/a", "--"])).is_err());
        assert!(parse(strs(&["--fsize", "many", "--", "p"])).is_err());
        assert!(parse(strs(&["--env", "A"])).is_err());
    }
}
