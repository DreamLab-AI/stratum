//! `stratum-isometric`: check isometric diagram files without the editor.
//!
//! The rules are those of the FossFLOW library's schema at one pinned
//! commit, written again here from its type definitions; `NOTICE` and
//! `README.md` name the files. The command reads files, prints a report
//! and writes nothing.

mod check;
mod compact;
mod full;
mod report;

use std::{
    env,
    fmt::Display,
    fs::{self, File, OpenOptions},
    io::{self, Read as _, Write as _},
    os::{fd::AsFd as _, unix::fs::OpenOptionsExt as _},
    process::ExitCode,
};

use rustix::fs::OFlags;

use check::{FileReport, GENERIC_ICONS};

/// The largest file read, in bytes. The editor's own exports with every
/// icon embedded are a few megabytes.
const INPUT_LIMIT: u64 = 32 << 20;
/// The most files named in one run.
const FILE_LIMIT: usize = 512;

const USAGE: &str = "\
Usage:
  stratum-isometric check [--json] [--deny-warnings] FILE...
  stratum-isometric icons
  stratum-isometric --help | --version

check   Read each FILE (or standard input for `-`) as JSON and report
        whether the FossFLOW library's schema, at the commit this command
        was written from, would accept it. A file whose `_.f` is
        \"compact\" is checked as the compact form, any other as the full
        form. Exit status 0: every file accepted. 1: at least one file
        rejected, or a warning with --deny-warnings. 2: a file could not
        be read, the command line was wrong, or the report could not be
        written.
icons   Print the 37 icon ids of the Isoflow collection of
        @isoflow/isopacks 0.0.10, one a line.

Nothing is written, fetched or started.
";

/// How the report is printed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Text,
    Json,
}

/// Whether a warning fails the run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Warnings {
    Allowed,
    Denied,
}

fn main() -> ExitCode {
    let args: Vec<String> = match env::args_os()
        .skip(1)
        .map(|a| a.into_string())
        .collect::<Result<_, _>>()
    {
        Ok(args) => args,
        Err(_) => return usage_error("an argument is not UTF-8"),
    };
    match args.first().map(String::as_str) {
        None => usage_error("no subcommand"),
        Some("--help" | "-h" | "help") => print(USAGE),
        Some("--version" | "-V") => print(&format!(
            "stratum-isometric {}\n",
            env!("CARGO_PKG_VERSION")
        )),
        Some("icons") => {
            if args.len() != 1 {
                return usage_error("`icons` takes no argument");
            }
            let mut list = GENERIC_ICONS.join("\n");
            list.push('\n');
            print(&list)
        }
        Some("check") => run_check(&args[1..]),
        Some(other) => usage_error(&format!("unknown subcommand {}", report::escape(other))),
    }
}

fn usage_error(message: &str) -> ExitCode {
    complain(format_args!("{message}\n{}", USAGE.trim_end()));
    ExitCode::from(2)
}

/// Write a line to standard error. The result is ignored on purpose:
/// `eprintln!` panics when standard error is full or closed, and that would
/// change the exit status.
fn complain(message: impl Display) {
    let _ = writeln!(io::stderr(), "stratum-isometric: {message}");
}

fn run_check(args: &[String]) -> ExitCode {
    let mut format = Format::Text;
    let mut warnings = Warnings::Allowed;
    let mut files: Vec<&str> = Vec::new();
    let mut options = true;
    for arg in args {
        match arg.as_str() {
            "--" if options => options = false,
            "--json" if options => format = Format::Json,
            "--deny-warnings" if options => warnings = Warnings::Denied,
            "-" => files.push("-"),
            other if options && other.starts_with('-') => {
                return usage_error(&format!("unknown option {}", report::escape(other)));
            }
            other => files.push(other),
        }
    }
    if files.is_empty() {
        return usage_error("`check` needs at least one FILE");
    }
    if files.len() > FILE_LIMIT {
        return usage_error(&format!("more than {FILE_LIMIT} files"));
    }
    if files.iter().filter(|f| **f == "-").count() > 1 {
        return usage_error("standard input named more than once");
    }

    let mut reports: Vec<FileReport> = Vec::with_capacity(files.len());
    let mut unreadable = false;
    for name in files {
        match read(name) {
            Ok(bytes) => reports.push(check::check_bytes(name, &bytes)),
            Err(reason) => {
                unreadable = true;
                complain(format_args!("{}: {reason}", report::escape(name)));
            }
        }
    }

    let printed = match format {
        Format::Text => report::text(&reports),
        Format::Json => report::json(&reports),
    };
    if let Err(code) = emit(&printed) {
        return code;
    }

    if unreadable {
        return ExitCode::from(2);
    }
    let rejected = reports.iter().any(|r| !r.accepted());
    let warned = reports.iter().any(|r| !r.warnings.is_empty());
    if rejected || (warned && warnings == Warnings::Denied) {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// Write a text that is all the command has to say, and give the status to
/// exit with.
fn print(text: &str) -> ExitCode {
    emit(text).err().unwrap_or(ExitCode::SUCCESS)
}

/// Write the whole report to standard output, or say why not and give the
/// status to exit with. The descriptor is written to directly, because
/// the standard library's handle reports a write to a bad descriptor as a
/// success: a full device or a reader that has gone away is an error here.
/// A standard output that was closed before the command started cannot be
/// told apart from `/dev/null`, which is what Rust's runtime opens in its
/// place before `main` runs.
fn emit(text: &str) -> Result<(), ExitCode> {
    let written = io::stdout()
        .as_fd()
        .try_clone_to_owned()
        .map(File::from)
        .and_then(|mut out| {
            out.write_all(text.as_bytes())?;
            out.flush()
        });
    written.map_err(|e| {
        complain(format_args!(
            "cannot write to standard output: {}",
            e.kind()
        ));
        ExitCode::from(2)
    })
}

/// Read one input whole, up to the limit. The reason for a failure never
/// quotes the file.
fn read(name: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let read = if name == "-" {
        io::stdin()
            .lock()
            .take(INPUT_LIMIT + 1)
            .read_to_end(&mut bytes)
    } else {
        // Looked at before it is opened, because opening a device can have
        // an effect. What counts is the look at the opened file: the name
        // can be given to something else in between.
        let before = fs::metadata(name).map_err(|e| format!("cannot open: {}", e.kind()))?;
        if !before.is_file() {
            return Err("not a regular file".to_owned());
        }
        open(name)?.take(INPUT_LIMIT + 1).read_to_end(&mut bytes)
    };
    read.map_err(|e| format!("cannot read: {}", e.kind()))?;
    if bytes.len() as u64 > INPUT_LIMIT {
        return Err(format!("larger than {INPUT_LIMIT} bytes"));
    }
    Ok(bytes)
}

/// Open a regular file, and refuse anything else without waiting: a plain
/// open of a named pipe that nobody writes to would never return.
fn open(name: &str) -> Result<File, String> {
    let flags = OFlags::NONBLOCK | OFlags::NOCTTY;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits().cast_signed())
        .open(name)
        .map_err(|e| format!("cannot open: {}", e.kind()))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("cannot inspect: {}", e.kind()))?;
    if !meta.is_file() {
        return Err("not a regular file".to_owned());
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, time::Duration};

    /// `read` looks at a name before it opens it, so only a pipe put there
    /// in between gets as far as this.
    #[test]
    fn a_named_pipe_is_not_waited_for_when_it_is_opened() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pipe = dir.path().join("pipe.json");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.expect("run mkfifo").success());
        let name = pipe.into_os_string().into_string().expect("UTF-8");
        let (done, wait) = mpsc::channel();
        std::thread::spawn(move || done.send(super::open(&name).map(|_| ())));
        let opened = wait.recv_timeout(Duration::from_secs(20));
        assert_eq!(
            opened.expect("the open waited for a writer"),
            Err("not a regular file".to_owned())
        );
    }
}
