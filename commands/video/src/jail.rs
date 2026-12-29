//! The one place `ffmpeg`, `ffprobe` and `tesseract` are started, always
//! inside a box.
//!
//! FFmpeg reads formats that name other files, takes options from its
//! environment and opens whatever path it is handed. Checks of paths and
//! options in this crate cannot bound all of that, so the kernel does: every
//! start goes through [`ffmpeg`], [`ffprobe`] or [`tesseract`], which build a
//! call of the internal entry [`enter`], and that entry uses
//! [`stratum_sandbox`]. Tesseract, which `render-gate` uses to read the text
//! in a frame, decodes pictures made from media and gets the same box. The
//! program then runs with
//!
//! - **read access** to its own executable, its loader, the system's library
//!   directories, for Tesseract the directories its language data is
//!   installed in, and the files named for that call, and to nothing else:
//!   not the production root, not a neighbour of an input;
//! - **write access** to the one output directory of that call, or to nothing;
//! - **no network**, no socket of any kind;
//! - **a cleared environment**, so `FFREPORT` and the like do not reach it;
//! - **the output directory as its working directory**, or an empty
//!   directory that no longer has a name.
//!
//! `stratum-video` re-runs itself with [`stratum_sandbox::ENTRY`] as its first
//! argument; [`enter`] is that second process. Its command line says which of
//! the three programs to start, which files it may read, which directory it may
//! write to and what arguments it gets, and nothing more: the limits are
//! worked out by the entry itself, with the function the caller uses
//! (`limits`), so the command line cannot widen the box, add a variable to
//! the environment or name another program. Before it builds the box the
//! entry opens every path and holds it: the box is made from those open
//! files, so a path that is swapped for a link after it was checked cannot
//! put another file into the box.
//!
//! The entry is therefore `ffmpeg`, `ffprobe` or `tesseract`, with arguments of the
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
    process::{Command, ExitCode, ExitStatus, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};
use stratum_safe_io::errln;
use stratum_sandbox::Limits;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Exit status of the internal call when the box could not be applied or the
/// call was not one it accepts.
pub const NO_SANDBOX: u8 = 126;

/// Where shared libraries live. Read only: nothing in them can be started.
const LIBRARY_DIRS: [&str; 5] = ["/lib", "/lib64", "/usr/lib", "/usr/lib64", "/nix/store"];

/// Where Tesseract's language data is installed, beside `share/tessdata`
/// under the program's own prefix. Read only, and for Tesseract alone.
const TESSDATA_DIRS: [&str; 5] = [
    "/usr/share/tessdata",
    "/usr/share/tesseract-ocr/5/tessdata",
    "/usr/share/tesseract-ocr/4.00/tessdata",
    "/usr/share/tesseract/tessdata",
    "/usr/local/share/tessdata",
];

/// The one variable the box gives Tesseract: its OpenMP thread limit, set to
/// one. It is fixed here, so a caller of the entry cannot change it.
const TESSERACT_THREADS: (&str, &str) = ("OMP_THREAD_LIMIT", "1");

/// The variable Tesseract itself reads for its data directory. The box
/// clears the environment, so [`tessdata_dir`] reads it and the caller
/// passes the directory as an argument.
const TESSDATA_ENV: &str = "TESSDATA_PREFIX";

/// The three programs this crate starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Program {
    /// `ffmpeg`.
    Ffmpeg,
    /// `ffprobe`.
    Ffprobe,
    /// `tesseract`, which reads the text in one picture and writes nothing.
    Tesseract,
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
    /// Data directories it may read: Tesseract's language data, else none.
    data: Vec<PathBuf>,
}

impl Program {
    /// The program's name, as looked up on `PATH`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Ffmpeg => "ffmpeg",
            Self::Ffprobe => "ffprobe",
            Self::Tesseract => "tesseract",
        }
    }

    fn named(name: &OsStr) -> Option<Self> {
        [Self::Ffmpeg, Self::Ffprobe, Self::Tesseract]
            .into_iter()
            .find(|program| name == program.name())
    }

    fn tool(self) -> Result<&'static Tool> {
        static FFMPEG: OnceLock<std::result::Result<Tool, String>> = OnceLock::new();
        static FFPROBE: OnceLock<std::result::Result<Tool, String>> = OnceLock::new();
        static TESSERACT: OnceLock<std::result::Result<Tool, String>> = OnceLock::new();
        let cell = match self {
            Self::Ffmpeg => &FFMPEG,
            Self::Ffprobe => &FFPROBE,
            Self::Tesseract => &TESSERACT,
        };
        cell.get_or_init(|| {
            let mut tool = locate(self.name(), std::env::var_os("PATH").as_deref())?;
            if self == Self::Tesseract {
                tool.data = tessdata_candidates(&tool.binary);
            }
            Ok(tool)
        })
        .as_ref()
        .map_err(|why| why.clone().into())
    }

    /// The real path of the executable: the first program of that name in an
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
    match replaceable(path)? {
        Some(why) => Err(format!(
            "{name} will not be started from {}: {why}",
            path.display()
        )),
        None => Ok(()),
    }
}

/// Why somebody else could have put `path` there or could change it: another
/// user owns it, or everyone can write to it. `None` when neither holds.
fn replaceable(path: &Path) -> std::result::Result<Option<String>, String> {
    let meta = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let me = rustix::process::geteuid().as_raw();
    let what = if meta.is_dir() {
        "the directory"
    } else {
        "the file"
    };
    if meta.uid() != 0 && meta.uid() != me {
        return Ok(Some(format!("{what} belongs to another user")));
    }
    if meta.mode() & 0o002 != 0 {
        return Ok(Some(format!("{what} can be written by every user")));
    }
    Ok(None)
}

/// Hold Tesseract's language data to the rule for its program: the directory
/// and `eng.traineddata` in it belong to root or to the current user and are
/// not writable by everyone. The data is input to the same large library.
fn trusted_data(dir: &Path) -> std::result::Result<(), String> {
    for path in [dir.to_owned(), dir.join("eng.traineddata")] {
        if let Some(why) = replaceable(&path)? {
            return Err(format!(
                "tesseract's language data will not be read from {}: {why}",
                path.display()
            ));
        }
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
        data: Vec::new(),
    })
}

/// The directories that may hold Tesseract's language data, as real paths:
/// `share/tessdata` under the prefix of `binary`, then [`TESSDATA_DIRS`].
/// The list is fixed, so neither a variable nor a command line can add to it.
fn tessdata_candidates(binary: &Path) -> Vec<PathBuf> {
    let beside = binary
        .parent()
        .and_then(Path::parent)
        .map(|prefix| prefix.join("share/tessdata"));
    let mut found = Vec::new();
    for dir in beside.into_iter().chain(TESSDATA_DIRS.map(PathBuf::from)) {
        if let Ok(dir) = dir.canonicalize()
            && dir.is_dir()
            && !found.contains(&dir)
        {
            found.push(dir);
        }
    }
    found
}

/// Choose the directory of Tesseract's language data from what the box
/// already opens: `named` (the value of `TESSDATA_PREFIX`) when it is set,
/// else the first of `data` that holds `eng.traineddata`.
///
/// A directory named by the variable is used only if it lies inside a
/// directory of `data` or `libraries`; the variable never widens the box.
fn choose_tessdata(
    named: Option<&OsStr>,
    data: &[PathBuf],
    libraries: &[PathBuf],
) -> std::result::Result<PathBuf, String> {
    if let Some(named) = named.filter(|value| !value.is_empty()) {
        let shown = Path::new(named).display();
        let real = Path::new(named)
            .canonicalize()
            .map_err(|e| format!("{TESSDATA_ENV} names {shown}: {e}"))?;
        if !data
            .iter()
            .chain(libraries)
            .any(|dir| real.starts_with(dir))
        {
            return Err(format!(
                "{TESSDATA_ENV} names {shown}, which the sandbox does not open for tesseract: \
                 language data is read from share/tessdata beside the program, from {} \
                 or from a system library directory",
                TESSDATA_DIRS.join(", ")
            ));
        }
        if !real.join("eng.traineddata").is_file() {
            return Err(format!(
                "{TESSDATA_ENV} names {shown}, which has no eng.traineddata"
            ));
        }
        trusted_data(&real)?;
        return Ok(real);
    }
    let found = data
        .iter()
        .find(|dir| dir.join("eng.traineddata").is_file())
        .cloned()
        .ok_or_else(|| {
            format!(
                "tesseract has no English language data (eng.traineddata) in share/tessdata \
                 beside the program or in {}; set {TESSDATA_ENV} only to a directory inside \
                 one of those or a system library directory",
                TESSDATA_DIRS.join(", ")
            )
        })?;
    trusted_data(&found)?;
    Ok(found)
}

/// The directory of Tesseract's English language data, to pass to it as
/// `--tessdata-dir`: the box clears the environment, so `TESSDATA_PREFIX`
/// does not reach the program. Fails when `tesseract` cannot be started in
/// the box or its data is somewhere the box does not open.
pub fn tessdata_dir() -> Result<PathBuf> {
    let tool = Program::Tesseract.tool()?;
    Ok(choose_tessdata(
        std::env::var_os(TESSDATA_ENV).as_deref(),
        &tool.data,
        &tool.libraries,
    )?)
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
/// The variables the entry itself gives `program`, beyond the box's own.
/// Tesseract gets one thread a call: the gate reads one small frame at a
/// time, and a picture must not be able to occupy every processor.
fn fixed_variables(program: Program) -> Vec<(OsString, OsString)> {
    if program == Program::Tesseract {
        vec![(
            OsString::from(TESSERACT_THREADS.0),
            OsString::from(TESSERACT_THREADS.1),
        )]
    } else {
        Vec::new()
    }
}

fn limits(program: Program, reads: &[PathBuf], write_dir: Option<&Path>) -> Result<Limits> {
    if write_dir.is_some() && program != Program::Ffmpeg {
        return Err(format!(
            "{} writes nothing and is given no output directory",
            program.name()
        )
        .into());
    }
    let tool = program.tool()?;
    let mut limits = Limits {
        read_files: tool.files.clone(),
        data_dirs: tool.libraries.iter().chain(&tool.data).cloned().collect(),
        ..Limits::default()
    };
    limits.read_files.extend(reads.iter().cloned());
    limits.env.extend(fixed_variables(program));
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

/// `tesseract` in the box: it may read `reads` and its language data, and
/// write nothing; what it recognises goes to its standard output.
pub fn tesseract(reads: &[&Path]) -> Result<Command> {
    confined(&launcher()?, Program::Tesseract, reads, None)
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

/// What a confined program printed, within the bounds it was run under.
pub struct Printed {
    /// Its standard output, whole.
    pub stdout: Vec<u8>,
    /// The end of its standard error: at most the bytes asked for.
    pub stderr: Vec<u8>,
}

/// Why a reader stopped before the end of what a program printed.
#[derive(Debug, PartialEq, Eq)]
enum Cut {
    /// More than the bound came on a stream that is kept whole.
    Over,
    /// The pipe could not be read.
    Unread(String),
}

/// Read what a program prints on one pipe. With `whole`, keep everything and
/// stop with [`Cut::Over`] as soon as more than `keep` bytes have come;
/// without it, read to the end and keep only the last `keep` bytes, never
/// holding more than twice that. A read that fails, other than by an
/// interruption, stops with [`Cut::Unread`]. A reader that stops early sets
/// `stop`, which the caller watches to end the program.
fn drain(
    mut from: impl std::io::Read,
    keep: usize,
    whole: bool,
    stop: &std::sync::atomic::AtomicBool,
) -> std::result::Result<Vec<u8>, Cut> {
    let mut kept = Vec::new();
    let mut block = [0u8; 16 * 1024];
    let cut = loop {
        let n = match from.read(&mut block) {
            Ok(0) => return Ok(kept),
            Ok(n) => n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => break Cut::Unread(error.to_string()),
        };
        if whole && kept.len() + n > keep {
            break Cut::Over;
        }
        kept.extend_from_slice(&block[..n]);
        if !whole && kept.len() > 2 * keep {
            kept.drain(..kept.len() - keep);
        }
    };
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    Err(cut)
}

/// How a bounded run ended, when it ended of itself.
pub struct Ended {
    /// The program's exit status.
    pub status: ExitStatus,
    /// What it printed.
    pub printed: Printed,
}

/// Run a confined program for at most `limit`, with what it prints bounded,
/// and return its status and output whatever the status is.
///
/// A program still running at `limit` is killed and reported as stopped. One
/// that prints more than `stdout_max` bytes on standard output is killed as
/// soon as that is seen and reported as that, and so is one whose output
/// cannot be read. The last `stderr_keep` bytes of its standard error are
/// kept. The program reads nothing from standard input.
pub fn run_within(
    program: Program,
    command: &mut Command,
    limit: Duration,
    stdout_max: usize,
    stderr_keep: usize,
) -> Result<Ended> {
    use std::sync::{Arc, atomic::AtomicBool, atomic::Ordering};
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let out = child.stdout.take().ok_or("no standard output")?;
    let err = child.stderr.take().ok_or("no standard error")?;
    let stop = Arc::new(AtomicBool::new(false));
    let (stop_out, stop_err) = (Arc::clone(&stop), Arc::clone(&stop));
    let out = std::thread::spawn(move || drain(out, stdout_max, true, &stop_out));
    let err = std::thread::spawn(move || drain(err, stderr_keep, false, &stop_err));
    let started = Instant::now();
    let mut pause = Duration::from_millis(1);
    let mut late = false;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        late = started.elapsed() >= limit;
        if late || stop.load(Ordering::SeqCst) {
            // The child is the program itself: the entry replaced its own
            // process with it, so there is no other process to end.
            let _ = child.kill();
            break child.wait()?;
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(50));
    };
    let stdout = out.join().map_err(|_| "reading standard output failed")?;
    let stderr = err.join().map_err(|_| "reading standard error failed")?;
    let name = program.name();
    let stdout = match stdout {
        Ok(stdout) => stdout,
        Err(Cut::Over) => {
            return Err(
                format!("{name} was stopped: it printed more than {stdout_max} bytes").into(),
            );
        }
        Err(Cut::Unread(why)) => {
            return Err(format!("{name} was stopped: its output could not be read: {why}").into());
        }
    };
    let stderr = match stderr {
        Ok(stderr) => stderr,
        Err(Cut::Unread(why)) if !late => {
            return Err(
                format!("{name} was stopped: its messages could not be read: {why}").into(),
            );
        }
        Err(_) => Vec::new(),
    };
    if late {
        let said = String::from_utf8_lossy(&stderr);
        let last = said.lines().rev().find(|line| !line.trim().is_empty());
        return Err(format!(
            "{name} was stopped: it had not finished after {} s{}{}",
            limit.as_secs(),
            if last.is_some() { ": " } else { "" },
            last.unwrap_or_default().trim()
        )
        .into());
    }
    Ok(Ended {
        status,
        printed: Printed { stdout, stderr },
    })
}

/// [`run_within`], with a status that is not success turned into the
/// [`failure`] it stands for, as [`output`] does.
pub fn output_within(
    program: Program,
    command: &mut Command,
    limit: Duration,
    stdout_max: usize,
    stderr_keep: usize,
) -> Result<Printed> {
    let ended = run_within(program, command, limit, stdout_max, stderr_keep)?;
    if !ended.status.success() {
        return Err(failure(program, ended.status, &ended.printed.stderr));
    }
    Ok(ended.printed)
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
    const FORM: &str =
        "expected ffmpeg, ffprobe or tesseract, then --read FILE or --write DIR, then --";
    let program = args
        .next()
        .and_then(|name| Program::named(&name))
        .ok_or("only ffmpeg, ffprobe and tesseract, as found on PATH, are started here")?;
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
/// become `ffmpeg`, `ffprobe` or `tesseract`. `args` are the arguments after the entry
/// word. Returns only when the program was not started.
pub fn enter(args: impl Iterator<Item = OsString>) -> ExitCode {
    let refuse = |why: String| {
        errln!("stratum-video: sandbox: {why}");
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
        // No ffprobe or tesseract call has an output directory.
        assert!(limits(Program::Ffprobe, &[], Some(Path::new("/out"))).is_err());
        assert!(limits(Program::Tesseract, &[], Some(Path::new("/out"))).is_err());
        let call = parse(words("tesseract --read /a -- /a stdout").into_iter())
            .unwrap_or_else(|why| panic!("{why}"));
        assert_eq!(call.program, Program::Tesseract);
    }

    #[test]
    fn what_a_boxed_program_prints_is_kept_within_bounds() {
        // Standard error: the end is kept, however much came before it.
        use std::sync::atomic::{AtomicBool, Ordering};
        let noise: Vec<u8> = (0..1_000_000u32).map(|i| (i % 251) as u8).collect();
        let stop = AtomicBool::new(false);
        let kept = drain(&noise[..], 100, false, &stop).unwrap();
        assert!((100..=200).contains(&kept.len()), "{}", kept.len());
        assert!(noise.ends_with(&kept));
        assert_eq!(drain(&b"short"[..], 100, false, &stop).unwrap(), b"short");
        // Standard output: whole, or refused; never a part passed off as the whole.
        assert!(drain(&noise[..], noise.len(), true, &stop).unwrap() == noise);
        assert!(!stop.load(Ordering::SeqCst));
        // Over the bound, the reader stops where it is and asks for the program to end.
        struct Endless(usize);
        impl std::io::Read for Endless {
            fn read(&mut self, block: &mut [u8]) -> std::io::Result<usize> {
                self.0 += block.len();
                assert!(self.0 < 1 << 22, "the reader went on past the bound");
                Ok(block.len())
            }
        }
        assert_eq!(drain(Endless(0), 1 << 20, true, &stop), Err(Cut::Over));
        assert!(stop.swap(false, Ordering::SeqCst));
        // An interruption is not an error; any other failed read is, and stops the read.
        struct Failing(u8);
        impl std::io::Read for Failing {
            fn read(&mut self, block: &mut [u8]) -> std::io::Result<usize> {
                self.0 += 1;
                match self.0 {
                    1 => Err(std::io::ErrorKind::Interrupted.into()),
                    2 => {
                        block[0] = b'a';
                        Ok(1)
                    }
                    3 => Err(std::io::Error::other("the pipe broke")),
                    _ => panic!("read again after an error"),
                }
            }
        }
        for whole in [true, false] {
            let cut = drain(Failing(0), 100, whole, &stop).unwrap_err();
            assert_eq!(cut, Cut::Unread("the pipe broke".into()));
            assert!(stop.swap(false, Ordering::SeqCst));
        }
    }

    #[test]
    #[ignore = "needs ffmpeg and ffprobe on PATH"]
    fn a_flood_on_standard_output_and_a_probe_that_does_not_end_are_stopped() {
        let long = Duration::from_secs(120);
        // Raw video without end on standard output: ended at the size bound, at once.
        let mut flood = ffmpeg(&[], None).unwrap();
        flood
            .args(["-nostdin", "-v", "error", "-f", "lavfi"])
            .args(["-i", "testsrc2=size=320x240:rate=25"])
            .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-"]);
        let started = Instant::now();
        let error = match run_within(Program::Ffmpeg, &mut flood, long, 1 << 20, 4096) {
            Ok(_) => panic!("the flood ended of itself"),
            Err(error) => error.to_string(),
        };
        assert_eq!(
            error,
            "ffmpeg was stopped: it printed more than 1048576 bytes"
        );
        assert!(started.elapsed() < Duration::from_secs(20), "{error}");
        // A probe that counts the frames of a source without end prints nothing and
        // never finishes: ended at the time bound.
        let mut probe = ffprobe(&[]).unwrap();
        probe
            .args(["-v", "error", "-f", "lavfi", "-count_frames"])
            .args(["-show_entries", "stream=nb_read_frames", "-of", "json"])
            .arg("testsrc2=size=16x16:rate=1");
        let started = Instant::now();
        let limit = Duration::from_secs(2);
        let error = match run_within(Program::Ffprobe, &mut probe, limit, 1 << 20, 4096) {
            Ok(_) => panic!("the probe ended of itself"),
            Err(error) => error.to_string(),
        };
        assert!(
            error.starts_with("ffprobe was stopped: it had not finished after 2 s"),
            "{error}"
        );
        assert!(started.elapsed() < Duration::from_secs(20), "{error}");
    }

    #[test]
    fn tesseract_is_held_to_one_thread_and_its_data_must_be_the_owners() {
        use std::os::unix::fs::PermissionsExt;
        // The variable is the entry's own; no program on PATH is needed to see it.
        assert_eq!(
            fixed_variables(Program::Tesseract),
            [(OsString::from("OMP_THREAD_LIMIT"), OsString::from("1"))]
        );
        assert!(fixed_variables(Program::Ffmpeg).is_empty());
        assert!(fixed_variables(Program::Ffprobe).is_empty());

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap().join("tessdata");
        std::fs::create_dir(&data).unwrap();
        let file = data.join("eng.traineddata");
        std::fs::write(&file, b"x").unwrap();
        let mode = |path: &Path, mode: u32| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let choose = || choose_tessdata(None, std::slice::from_ref(&data), &[]);
        mode(&data, 0o755);
        mode(&file, 0o644);
        assert_eq!(choose().unwrap(), data);
        // A directory anyone may write, and a data file anyone may write, are refused.
        mode(&data, 0o777);
        let refused = choose().unwrap_err();
        assert!(refused.contains("will not be read"), "{refused}");
        mode(&data, 0o755);
        mode(&file, 0o666);
        let refused = choose().unwrap_err();
        assert!(refused.contains("will not be read"), "{refused}");
    }

    #[test]
    fn tesseract_data_is_chosen_only_from_what_the_box_already_opens() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        let (data, libs, other) = (real.join("data"), real.join("lib"), real.join("other"));
        for made in [&data, &libs.join("deep/tessdata"), &other] {
            std::fs::create_dir_all(made).unwrap();
        }
        let candidates = [data.clone()];
        let libraries = [libs.clone()];
        let choose =
            |named: Option<&str>| choose_tessdata(named.map(OsStr::new), &candidates, &libraries);
        // No data anywhere: the message says where it is looked for.
        assert!(choose(None).unwrap_err().contains("eng.traineddata"));
        std::fs::write(data.join("eng.traineddata"), b"x").unwrap();
        assert_eq!(choose(None).unwrap(), data);
        assert_eq!(choose(Some("")).unwrap(), data);
        // The variable may pick a directory the box opens, and no other.
        let deep = libs.join("deep/tessdata");
        let named = deep.to_str().unwrap();
        assert!(
            choose(Some(named))
                .unwrap_err()
                .contains("no eng.traineddata")
        );
        std::fs::write(deep.join("eng.traineddata"), b"x").unwrap();
        assert_eq!(choose(Some(named)).unwrap(), deep);
        std::fs::write(other.join("eng.traineddata"), b"x").unwrap();
        let refused = choose(Some(other.to_str().unwrap())).unwrap_err();
        assert!(refused.contains("does not open"), "{refused}");
        assert!(choose(Some("/nonexistent/tessdata")).is_err());
        // A link from an opened directory to one that is not is followed first.
        std::os::unix::fs::symlink(&other, data.join("away")).unwrap();
        let through = data.join("away");
        assert!(choose(Some(through.to_str().unwrap())).is_err());
        // The candidates are the program's own prefix, then the fixed list.
        let prefix = real.join("prefix");
        std::fs::create_dir_all(prefix.join("bin")).unwrap();
        std::fs::create_dir_all(prefix.join("share/tessdata")).unwrap();
        let found = tessdata_candidates(&prefix.join("bin/tesseract"));
        assert_eq!(found[0], prefix.join("share/tessdata"));
        assert!(found[1..].iter().all(|dir| {
            TESSDATA_DIRS
                .iter()
                .any(|fixed| Path::new(fixed).canonicalize().ok().as_ref() == Some(dir))
        }));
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
