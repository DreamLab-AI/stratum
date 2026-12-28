//! The one place `ffmpeg` and `ffprobe` are started, always inside a box.
//!
//! FFmpeg reads formats that name other files, takes options from its
//! environment and opens whatever path it is handed. Checks of paths and
//! options in this crate cannot bound all of that, so the kernel does: every
//! start goes through [`ffmpeg`] or [`ffprobe`], which build a call of the
//! internal entry [`enter`], and that entry uses [`stratum_sandbox`]. The
//! program then runs with
//!
//! - **read access** to its own executable, its loader, the system's library
//!   directories and the files named for that call, and to nothing else: not
//!   the production root, not a neighbour of an input;
//! - **write access** to the one output directory of that call, or to nothing;
//! - **no network**, no socket of any kind;
//! - **a cleared environment**, so `FFREPORT` and the like do not reach it;
//! - **the output directory as its working directory**, or an empty
//!   directory that no longer has a name.
//!
//! `stratum-video` re-runs itself with [`stratum_sandbox::ENTRY`] as its first
//! argument; [`enter`] is that second process. Its command line says which of
//! the two programs to start, which files it may read, which directory it may
//! write to and what arguments it gets, and nothing more: the limits are
//! worked out by the entry itself, with the function the caller uses
//! (`limits`), so the command line cannot widen the box, add a variable to
//! the environment or name another program. Before it builds the box the
//! entry opens every path and holds it: the box is made from those open
//! files, so a path that is swapped for a link after it was checked cannot
//! put another file into the box.
//!
//! The entry is therefore `ffmpeg` or `ffprobe`, with arguments of the
//! caller's choice, on files the caller names, in the box. Which `ffmpeg`
//! that is, is decided by `PATH`: see [`Program::path`].
//!
//! If the kernel cannot apply the box in full, the program is not started and
//! the tool fails with a message. There is no way to run unconfined.
use std::{
    error::Error,
    ffi::{OsStr, OsString},
    fs::{self, File},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
            process::ExitStatusExt,
        },
    },
    path::{Path, PathBuf},
    process::{Command, ExitCode, ExitStatus},
    sync::OnceLock,
};
use stratum_sandbox::Limits;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Exit status of the internal call when the box could not be applied or the
/// call was not one it accepts.
pub const NO_SANDBOX: u8 = 126;

/// Where shared libraries live. Read only: nothing in them can be started.
const LIBRARY_DIRS: [&str; 5] = ["/lib", "/lib64", "/usr/lib", "/usr/lib64", "/nix/store"];

/// The two programs this crate starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Program {
    /// `ffmpeg`.
    Ffmpeg,
    /// `ffprobe`.
    Ffprobe,
}

/// What a program needs in order to load, found once per process.
#[derive(Debug)]
struct Tool {
    /// The executable, as a real path.
    binary: PathBuf,
    /// Single files it may read and run: itself, its loader, the loader's cache.
    files: Vec<PathBuf>,
    /// Library directories it may read.
    libraries: Vec<PathBuf>,
}

impl Program {
    /// The program's name, as looked up on `PATH`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Ffmpeg => "ffmpeg",
            Self::Ffprobe => "ffprobe",
        }
    }

    fn named(name: &OsStr) -> Option<Self> {
        [Self::Ffmpeg, Self::Ffprobe]
            .into_iter()
            .find(|program| name == program.name())
    }

    fn tool(self) -> Result<&'static Tool> {
        static FFMPEG: OnceLock<std::result::Result<Tool, String>> = OnceLock::new();
        static FFPROBE: OnceLock<std::result::Result<Tool, String>> = OnceLock::new();
        let cell = match self {
            Self::Ffmpeg => &FFMPEG,
            Self::Ffprobe => &FFPROBE,
        };
        cell.get_or_init(|| locate(self.name(), std::env::var_os("PATH").as_deref()))
            .as_ref()
            .map_err(|why| why.clone().into())
    }

    /// The real path of the executable: the first `ffmpeg` or `ffprobe` in an
    /// absolute directory of `PATH`, with symbolic links followed. Found once.
    ///
    /// Whoever sets `PATH` chooses the program; nothing here can know that a
    /// file named `ffmpeg` is FFmpeg. What is refused is a program that
    /// somebody else could have put there or could replace: the directory of
    /// `PATH` it was found in, the real file and the real file's directory
    /// must each be owned by root or by the current user and must not be
    /// writable by everyone. A directory writable by its group is accepted.
    pub fn path(self) -> Result<&'static Path> {
        Ok(&self.tool()?.binary)
    }
}

/// Refuse `path` (a directory of `PATH`, or the program) if another user
/// owns it or everyone can write to it.
fn trusted(path: &Path, name: &str) -> std::result::Result<(), String> {
    let meta = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let me = rustix::process::geteuid().as_raw();
    let refuse = |why: &str| {
        Err(format!(
            "{name} will not be started from {}: {} {why}",
            path.display(),
            if meta.is_dir() {
                "the directory"
            } else {
                "the file"
            },
        ))
    };
    if meta.uid() != 0 && meta.uid() != me {
        return refuse("belongs to another user");
    }
    if meta.mode() & 0o002 != 0 {
        return refuse("can be written by every user");
    }
    Ok(())
}

/// Find `name` in the absolute directories of `path` and what it needs to load.
fn locate(name: &str, path: Option<&OsStr>) -> std::result::Result<Tool, String> {
    let path = path.ok_or("PATH is not set")?;
    // A relative entry of PATH would look in the working directory, which may
    // be a production: only absolute directories are searched.
    let (dir, found) = std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| (dir.clone(), dir.join(name)))
        .find(|(_, candidate)| {
            fs::metadata(candidate)
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
        .ok_or_else(|| format!("{name} is not in any absolute directory of PATH"))?;
    let binary = found
        .canonicalize()
        .map_err(|e| format!("{}: {e}", found.display()))?;
    trusted(&dir, name)?;
    trusted(&binary, name)?;
    if let Some(parent) = binary.parent() {
        trusted(parent, name)?;
    }
    let bytes = fs::read(&binary).map_err(|e| format!("{}: {e}", binary.display()))?;
    let elf = goblin::elf::Elf::parse(&bytes).map_err(|_| {
        format!(
            "{} is not an ELF program; a wrapper script cannot be started in the sandbox",
            binary.display()
        )
    })?;
    let mut files = vec![binary.clone()];
    // The dynamic loader the program names, which the kernel starts with it.
    if let Some(loader) = elf.interpreter {
        let loader = Path::new(loader)
            .canonicalize()
            .map_err(|e| format!("{loader}, the loader of {name}: {e}"))?;
        files.push(loader);
    }
    if let Ok(cache) = Path::new("/etc/ld.so.cache").canonicalize()
        && cache.is_file()
    {
        files.push(cache);
    }
    let mut libraries = Vec::new();
    // A program installed under its own prefix keeps its libraries beside it.
    let beside = binary
        .parent()
        .and_then(Path::parent)
        .map(|prefix| prefix.join("lib"));
    for dir in LIBRARY_DIRS.map(PathBuf::from).into_iter().chain(beside) {
        if let Ok(dir) = dir.canonicalize()
            && dir.is_dir()
            && !libraries.contains(&dir)
        {
            libraries.push(dir);
        }
    }
    Ok(Tool {
        binary,
        files,
        libraries,
    })
}

/// The real path to put in the box for `path`.
///
/// A path that [`crate::paths::Root::resolve`] returned has a real path that
/// was found and checked to lie in the root in one step; that one is used,
/// and the path is not followed a second time. A path made by joining names
/// onto such a path takes the checked real path of that ancestor, and with
/// those names must be a real path. Any other path must already be the real,
/// absolute path of something that exists. [`enter`] checks again
/// when it builds the box.
fn settled(path: &Path) -> Result<PathBuf> {
    if let Some(real) = crate::paths::checked_real(path) {
        return Ok(real);
    }
    // A file a tool made inside a directory that was resolved, such as the
    // delivery in its new output directory, named through whatever link
    // the directory was named through: the directory's checked real path
    // with the file's name, which must be a real path as it stands.
    let path = &crate::paths::checked_real_below(path).unwrap_or_else(|| path.to_owned());
    let real = path
        .canonicalize()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    // Compared as written: two paths that differ by a `.` or a doubled
    // separator are equal as paths and are not the same text.
    if real.as_os_str() != path.as_os_str() {
        return Err(format!(
            "{} is not a real path (it is {}): give ffmpeg the path that was checked",
            path.display(),
            real.display()
        )
        .into());
    }
    Ok(real)
}

/// The limits of one call: what `program` needs to load, the real paths
/// `reads`, and the real path `write_dir`, which is also where it stands.
///
/// The caller's side and the entry both come here, so the box is described
/// in one place and never on a command line.
fn limits(program: Program, reads: &[PathBuf], write_dir: Option<&Path>) -> Result<Limits> {
    if write_dir.is_some() && program == Program::Ffprobe {
        return Err("ffprobe writes nothing and is given no output directory".into());
    }
    let tool = program.tool()?;
    let mut limits = Limits {
        read_files: tool.files.clone(),
        data_dirs: tool.libraries.clone(),
        ..Limits::default()
    };
    limits.read_files.extend(reads.iter().cloned());
    if let Some(dir) = write_dir {
        limits.write_dirs.push(dir.to_owned());
        limits.cwd = Some(dir.to_owned());
    }
    Ok(limits)
}

/// The command that re-runs `launcher` (a `stratum-video` executable) to
/// confine `program` and start it. Add the program's own arguments to it.
///
/// `reads` are the only production files the program may read and
/// `write_dir` the only directory it may write to. Each is a path that
/// [`crate::paths::Root::resolve`] returned, or a real path.
/// [`ffmpeg`] and [`ffprobe`] call this with the running executable.
pub fn confined(
    launcher: &Path,
    program: Program,
    reads: &[&Path],
    write_dir: Option<&Path>,
) -> Result<Command> {
    let reads = reads
        .iter()
        .map(|path| settled(path))
        .collect::<Result<Vec<_>>>()?;
    let write_dir = write_dir.map(settled).transpose()?;
    // Fail here, with the reason, if the program cannot be found or trusted
    // or the call is not one the entry would accept.
    limits(program, &reads, write_dir.as_deref())?;
    let mut command = Command::new(launcher);
    command.arg(stratum_sandbox::ENTRY).arg(program.name());
    for path in &reads {
        command.arg("--read").arg(path);
    }
    if let Some(dir) = &write_dir {
        command.arg("--write").arg(dir);
    }
    command.arg("--");
    Ok(command)
}

/// The executable chosen by [`set_launcher`], if any.
static LAUNCHER: OnceLock<PathBuf> = OnceLock::new();

/// Name the `stratum-video` executable that confines the programs.
///
/// The `stratum-video` program is its own launcher and needs no call of
/// this. Another executable that uses this library has no sandbox entry of
/// its own and names an installed `stratum-video` here, once, before the
/// first program is started. Returns `false` if a launcher was already set.
pub fn set_launcher(path: &Path) -> bool {
    LAUNCHER.set(path.to_owned()).is_ok()
}

/// The executable that holds the sandbox entry: the one set, or this one.
fn launcher() -> Result<PathBuf> {
    if let Some(set) = LAUNCHER.get() {
        return Ok(set.clone());
    }
    // The unit tests are built as a test of the package (tests/unit.rs), so
    // that cargo builds the program for them and says where it is. Built
    // any other way they have no launcher, and say so.
    if cfg!(test) {
        return option_env!("CARGO_BIN_EXE_stratum-video")
            .map(PathBuf::from)
            .ok_or_else(|| "these tests start FFmpeg only as the package's test `unit`".into());
    }
    std::env::current_exe().map_err(|e| format!("cannot find this program: {e}").into())
}

/// `ffmpeg` in the box: it may read `reads` and write into `write_dir`.
pub fn ffmpeg(reads: &[&Path], write_dir: Option<&Path>) -> Result<Command> {
    confined(&launcher()?, Program::Ffmpeg, reads, write_dir)
}

/// `ffprobe` in the box: it may read `reads` and write nothing.
pub fn ffprobe(reads: &[&Path]) -> Result<Command> {
    confined(&launcher()?, Program::Ffprobe, reads, None)
}

/// The error for a program that ended with `status`: what it printed; when
/// the box could not be applied, that it was never started and why; when a
/// signal ended it, which.
pub fn failure(program: Program, status: ExitStatus, stderr: &[u8]) -> Box<dyn Error> {
    let said = String::from_utf8_lossy(stderr);
    if status.code() == Some(i32::from(NO_SANDBOX)) {
        return format!(
            "{} was not started: stratum-video runs it only inside its sandbox, which needs \
             Linux 6.12 or newer with Landlock and seccomp. {}",
            program.name(),
            said.trim()
        )
        .into();
    }
    if let Some(signal) = status.signal() {
        return format!(
            "{} was ended by signal {signal}{}{}",
            program.name(),
            if said.trim().is_empty() { "" } else { ": " },
            said.trim()
        )
        .into();
    }
    said.into_owned().into()
}

/// Run a confined program to its end and return what it printed, or the
/// [`failure`] it ended with.
pub fn output(program: Program, command: &mut Command) -> Result<Vec<u8>> {
    let result = command.output()?;
    if !result.status.success() {
        return Err(failure(program, result.status, &result.stderr));
    }
    Ok(result.stdout)
}

/// Open `path`, check that what was opened is still at `path` and is a
/// directory or a regular file as `directory` says, and return a name for the
/// open file that cannot be redirected.
fn pin(path: &Path, directory: bool, held: &mut Vec<File>) -> std::result::Result<PathBuf, String> {
    // Not blocking, so that a FIFO named here is refused and not waited for.
    // O_NONBLOCK has this value on Linux for x86-64 and aarch64, the two
    // architectures the sandbox supports.
    const O_NONBLOCK: i32 = 0o4000;
    let file = File::options()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let kind = file
        .metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if directory != kind.is_dir() || !(kind.is_dir() || kind.is_file()) {
        return Err(format!(
            "{} is not a {}",
            path.display(),
            if directory {
                "directory"
            } else {
                "regular file"
            }
        ));
    }
    let name = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
    let real = fs::read_link(&name).map_err(|e| format!("{}: {e}", name.display()))?;
    // Compared as written: two paths that differ by a `.` or a doubled
    // separator are equal as paths and are not the same text.
    if real.as_os_str() != path.as_os_str() {
        return Err(format!(
            "{} is not the file that was checked: it is now {}",
            path.display(),
            real.display()
        ));
    }
    held.push(file);
    Ok(name)
}

/// What the internal call was asked for.
struct Call {
    program: Program,
    reads: Vec<PathBuf>,
    write_dir: Option<PathBuf>,
    args: Vec<OsString>,
}

/// Read `PROGRAM [--read FILE]... [--write DIR] -- ARGUMENTS`. Nothing else
/// is accepted: no limit, no variable and no other program can be named.
fn parse(mut args: impl Iterator<Item = OsString>) -> std::result::Result<Call, String> {
    const FORM: &str = "expected ffmpeg or ffprobe, then --read FILE or --write DIR, then --";
    let program = args
        .next()
        .and_then(|name| Program::named(&name))
        .ok_or("only ffmpeg and ffprobe, as found on PATH, are started here")?;
    let mut call = Call {
        program,
        reads: Vec::new(),
        write_dir: None,
        args: Vec::new(),
    };
    loop {
        let flag = args.next().ok_or(FORM)?;
        if flag == "--" {
            break;
        }
        let value = args.next().map(PathBuf::from).ok_or(FORM)?;
        match flag.to_str() {
            Some("--read") => call.reads.push(value),
            Some("--write") if call.write_dir.is_none() => call.write_dir = Some(value),
            Some("--write") => return Err("one output directory at most".into()),
            _ => {
                return Err(format!(
                    "{} is not accepted here: the sandbox is not described on the command line. {FORM}",
                    flag.to_string_lossy()
                ));
            }
        }
    }
    call.args = args.collect();
    Ok(call)
}

/// Stand in a new, empty directory that is removed at once, so that the
/// program's working directory holds nothing and leaves nothing behind.
/// Where none can be made, stand in `/`.
fn stand_nowhere() -> std::result::Result<(), String> {
    let entered = tempfile::Builder::new()
        .prefix("stratum-video.")
        .tempdir()
        .and_then(|empty| std::env::set_current_dir(empty.path()));
    if entered.is_err() {
        std::env::set_current_dir("/").map_err(|e| format!("cannot enter /: {e}"))?;
    }
    Ok(())
}

/// The internal call (`stratum-video __jail ...`): confine this process and
/// become `ffmpeg` or `ffprobe`. `args` are the arguments after the entry
/// word. Returns only when the program was not started.
pub fn enter(args: impl Iterator<Item = OsString>) -> ExitCode {
    let refuse = |why: String| {
        eprintln!("stratum-video: sandbox: {why}");
        ExitCode::from(NO_SANDBOX)
    };
    let mut args = args.peekable();
    // For the tests that probe the sandbox itself with a shell.
    if cfg!(feature = "open-jail") && args.peek().is_some_and(|first| first == "--open") {
        return match stratum_sandbox::parse(args.skip(1)) {
            Ok((limits, program, rest)) => refuse(format!(
                "{:#}",
                stratum_sandbox::enter(&limits, &program, &rest)
            )),
            Err(error) => refuse(format!("{error:#}")),
        };
    }
    let call = match parse(args) {
        Ok(call) => call,
        Err(why) => return refuse(why),
    };
    let described = limits(call.program, &call.reads, call.write_dir.as_deref())
        .and_then(|limits| Ok((limits, call.program.path()?)));
    let (mut limits, binary) = match described {
        Ok(described) => described,
        Err(why) => return refuse(why.to_string()),
    };
    // Build the box from open files, not from names: a name can be made to
    // point elsewhere between the caller's check and this moment.
    let mut held = Vec::new();
    let lists = [
        (true, &mut limits.data_dirs),
        (false, &mut limits.read_files),
        (true, &mut limits.write_dirs),
    ];
    for (directory, list) in lists {
        for path in list.iter_mut() {
            match pin(path, directory, &mut held) {
                Ok(name) => *path = name,
                Err(why) => return refuse(why),
            }
        }
    }
    // The working directory is not pinned: standing in a directory grants
    // no access to it, and the program is given absolute paths.
    if limits.cwd.is_none()
        && let Err(why) = stand_nowhere()
    {
        return refuse(why);
    }
    let error = stratum_sandbox::enter(&limits, &binary.as_os_str().to_owned(), &call.args);
    drop(held);
    refuse(format!("{error:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_the_box_could_not_hold_is_reported_as_not_started() {
        let status = ExitStatus::from_raw(i32::from(NO_SANDBOX) << 8);
        let said = b"stratum-video: sandbox: this kernel does not enforce Landlock in full\n";
        let error = failure(Program::Ffprobe, status, said).to_string();
        assert!(error.starts_with("ffprobe was not started: "), "{error}");
        assert!(error.contains("Linux 6.12 or newer"), "{error}");
        assert!(
            error.ends_with("does not enforce Landlock in full"),
            "{error}"
        );
        // A program ended by a signal has said nothing: the signal is named.
        let error = failure(Program::Ffmpeg, ExitStatus::from_raw(9), b"").to_string();
        assert_eq!(error, "ffmpeg was ended by signal 9");
        let error =
            failure(Program::Ffmpeg, ExitStatus::from_raw(15), b"half a line\n").to_string();
        assert_eq!(error, "ffmpeg was ended by signal 15: half a line");
        // Any other failure is the program's own words.
        let status = ExitStatus::from_raw(1 << 8);
        let error = failure(Program::Ffmpeg, status, b"moov atom not found\n").to_string();
        assert_eq!(error, "moov atom not found\n");
    }

    #[test]
    fn a_path_through_a_link_is_refused_before_the_box_is_described() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        std::fs::write(real.join("clip.mkv"), b"x").unwrap();
        std::os::unix::fs::symlink(real.join("clip.mkv"), real.join("link.mkv")).unwrap();
        assert_eq!(
            settled(&real.join("clip.mkv")).unwrap(),
            real.join("clip.mkv")
        );
        for bad in ["link.mkv", "./clip.mkv", "absent.mkv"] {
            assert!(settled(&real.join(bad)).is_err(), "{bad}");
        }
        assert!(settled(Path::new("clip.mkv")).is_err());
    }

    #[test]
    #[ignore = "needs ffmpeg and ffprobe on PATH"]
    fn the_programs_are_found_once_as_real_paths_with_what_they_load() {
        for program in [Program::Ffmpeg, Program::Ffprobe] {
            let tool = program.tool().unwrap();
            assert!(tool.binary.is_absolute());
            assert_eq!(tool.binary, tool.binary.canonicalize().unwrap());
            assert_eq!(tool.files[0], tool.binary);
            assert!(!tool.libraries.is_empty());
            assert!(std::ptr::eq(tool, program.tool().unwrap()));
        }
    }

    #[test]
    fn the_entry_reads_a_program_files_a_directory_and_arguments_and_nothing_else() {
        let words = |text: &str| text.split(' ').map(OsString::from).collect::<Vec<_>>();
        let call =
            parse(words("ffmpeg --read /a --read /b --write /out -- -i /a --read x").into_iter())
                .unwrap_or_else(|why| panic!("{why}"));
        assert_eq!(call.program, Program::Ffmpeg);
        assert_eq!(call.reads, [PathBuf::from("/a"), PathBuf::from("/b")]);
        assert_eq!(call.write_dir, Some(PathBuf::from("/out")));
        assert_eq!(call.args, words("-i /a --read x"));
        for bad in [
            "",
            "sh -- -c true",
            "/usr/bin/ffmpeg --",
            "ffmpeg",
            "ffmpeg --read",
            "ffmpeg --read /a",
            "ffmpeg --ro / --",
            "ffmpeg --env A B --",
            "ffmpeg --write /a --write /b --",
            "ffmpeg -version",
        ] {
            assert!(parse(words(bad).into_iter()).is_err(), "{bad:?}");
        }
        // No ffprobe call has an output directory.
        assert!(limits(Program::Ffprobe, &[], Some(Path::new("/out"))).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_program_is_looked_for_in_absolute_directories_only_and_must_be_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        let tool = real.join("ffmpeg");
        std::fs::write(&tool, b"#!/bin/sh\n").unwrap();
        let mode = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        mode(&tool, 0o755);
        let find = |path: &str| locate("ffmpeg", Some(OsStr::new(path))).unwrap_err();
        assert!(find("relative:.:").contains("not in any absolute directory"));
        assert!(
            locate("ffmpeg", None)
                .unwrap_err()
                .contains("PATH is not set")
        );
        let here = real.to_str().unwrap();
        // Found and trusted, and then refused for what it is: a script.
        assert!(
            find(here).contains("is not an ELF program"),
            "{}",
            find(here)
        );
        mode(&real, 0o777);
        assert!(find(here).contains("the directory can be written by every user"));
        mode(&real, 0o775);
        assert!(find(here).contains("is not an ELF program"));
        mode(&tool, 0o757);
        assert!(find(here).contains("the file can be written by every user"));
        mode(&tool, 0o644);
        assert!(find(here).contains("not in any absolute directory"));
    }
}
