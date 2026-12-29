//! Run a SPICE netlist with ngspice inside a sandbox, report what it found
//! as JSON, and check stated bounds on the results.

use anyhow::{anyhow, bail, Context, Result};
use clap::Parser;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;
use stratum_electronics::{
    check, csv, file_stems, parse_log, parse_raw, spans, Checked, Expectation, Plot, Span,
    CHECKED_NGSPICE,
};
use stratum_safe_io::{errln, outln};
use stratum_sandbox::Limits;
use wait_timeout::ChildExt;

/// Exit status when the simulation did not produce a clean result.
const FAILED: u8 = 2;
/// Exit status when the simulation ran and a stated bound was not met.
const UNMET: u8 = 3;
/// Exit status of the internal sandbox call when the box cannot be applied.
const NO_SANDBOX: u8 = 126;

/// The largest netlist read, and the largest log kept.
const TEXT_LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Parser)]
#[command(
    name = "stratum-spice",
    version,
    about = "Run a SPICE netlist with ngspice in a sandbox and check its results",
    after_help = "Exit status: 0 clean; 1 it could not start; 2 the simulation failed \
                  (the JSON says why); 3 it ran and a bound given with --expect was not met.\n\
                  ngspice is found at $STRATUM_NGSPICE, else beside this program at \
                  ../libexec/stratum-electronics/ngspice/bin/ngspice. It is never looked up on PATH."
)]
struct Args {
    /// The netlist to run. Its first line is its title, as SPICE requires.
    netlist: PathBuf,
    /// Write run.log, run.raw, one CSV for each analysis and summary.json here.
    #[arg(long, value_name = "DIR")]
    out: Option<PathBuf>,
    /// A directory of model files that `.include` and `.lib` lines may read. Repeatable.
    #[arg(long, value_name = "DIR")]
    include: Vec<PathBuf>,
    /// A bound a result must meet: NAME=LOW..HIGH, LOW.. or ..HIGH. NAME is a
    /// `.measure` result or an operating-point quantity such as v(out). Repeatable.
    #[arg(long, value_name = "NAME=LOW..HIGH")]
    expect: Vec<Expectation>,
    /// Stop the simulation after this many seconds.
    #[arg(long, value_name = "SECONDS", default_value_t = 60, value_parser = clap::value_parser!(u64).range(1..=86_400))]
    timeout: u64,
    /// The largest file the simulation may write, in MiB.
    #[arg(long, value_name = "MIB", default_value_t = 256, value_parser = clap::value_parser!(u64).range(1..=65_536))]
    max_file_mib: u64,
    /// Treat any warning from the simulator as a failure.
    #[arg(long)]
    strict: bool,
}

/// Where ngspice and its code models are.
struct Engine {
    binary: PathBuf,
    models: PathBuf,
}

fn find_engine() -> Result<Engine> {
    let binary = match std::env::var_os("STRATUM_NGSPICE") {
        Some(path) => PathBuf::from(path),
        None => {
            let me = std::env::current_exe()
                .and_then(|path| path.canonicalize())
                .context("cannot find this program's own path")?;
            me.parent()
                .and_then(Path::parent)
                .ok_or_else(|| anyhow!("this program has no parent directory"))?
                .join("libexec/stratum-electronics/ngspice/bin/ngspice")
        }
    };
    let binary = binary
        .canonicalize()
        .with_context(|| format!("no ngspice at {}", binary.display()))?;
    let models = match std::env::var_os("STRATUM_NGSPICE_MODELS") {
        Some(path) => PathBuf::from(path),
        None => binary
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| anyhow!("ngspice has no parent directory"))?
            .join("lib/ngspice"),
    };
    let models = models
        .canonicalize()
        .with_context(|| format!("no ngspice code models at {}", models.display()))?;
    Ok(Engine { binary, models })
}

/// The dynamic loader a program names, which the kernel starts with it.
fn interpreter(program: &Path) -> Result<Option<PathBuf>> {
    let bytes =
        std::fs::read(program).with_context(|| format!("cannot read {}", program.display()))?;
    let elf = goblin::elf::Elf::parse(&bytes)
        .with_context(|| format!("{} is not an ELF program", program.display()))?;
    Ok(elf.interpreter.map(PathBuf::from))
}

/// A path that can be written into an ngspice script as one word.
fn plain(path: &Path) -> Result<&str> {
    let text = path
        .to_str()
        .ok_or_else(|| anyhow!("{} is not UTF-8", path.display()))?;
    if text.chars().any(|c| {
        c.is_whitespace()
            || c.is_control()
            || matches!(c, '"' | '\'' | '(' | ')' | '$' | ';' | '\\')
    }) {
        bail!("{text:?} holds a character that an ngspice script cannot carry in a path");
    }
    Ok(text)
}

fn read_capped(path: &Path) -> Result<String> {
    let mut text = Vec::new();
    stratum_safe_io::open(path)
        .with_context(|| format!("cannot open {}", path.display()))?
        .take(TEXT_LIMIT + 1)
        .read_to_end(&mut text)?;
    if text.len() as u64 > TEXT_LIMIT {
        bail!("{} is larger than 16 MiB", path.display());
    }
    Ok(String::from_utf8_lossy(&text).into_owned())
}

/// The start-up script: ASCII results, one thread, and the code models.
fn spinit(models: &Path) -> Result<String> {
    let mut script =
        String::from("* written by stratum-spice\nset filetype=ascii\nset num_threads=1\n");
    let mut found: Vec<PathBuf> = std::fs::read_dir(models)
        .with_context(|| format!("cannot list {}", models.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "cm"))
        .collect();
    found.sort();
    for model in found {
        script.push_str(&format!("codemodel {}\n", plain(&model)?));
    }
    Ok(script)
}

/// The job: load the netlist, run it unless its own script already has, and
/// write every analysis to one raw file.
fn job(includes: &[PathBuf]) -> Result<String> {
    let mut paths = String::from(".");
    for dir in includes {
        paths.push(' ');
        paths.push_str(plain(dir)?);
    }
    Ok(format!(
        "stratum-spice job\n.control\nset sourcepath = ( {paths} )\nset appendwrite\n\
         source circuit.cir\nif $#plots < 2\n  run\nend\n\
         foreach p $plots\n  strcmp skip $p const\n  if $skip <> 0\n    setplot $p\n    write run.raw\n  end\nend\n\
         quit\n.endc\n.end\n"
    ))
}

struct Ran {
    status: Option<i32>,
    timed_out: bool,
    /// The start of each stream; ngspice prints its banner on the first.
    stdout: String,
    stderr: String,
}

/// Read the first 64 KiB of a stream on another thread and discard the rest,
/// so the program never blocks on a full pipe.
fn head(mut stream: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stream.by_ref().take(64 * 1024).read_to_end(&mut text);
        let _ = std::io::copy(&mut stream, &mut std::io::sink());
        text
    })
}

fn run(mut command: Command, timeout: Duration) -> Result<Ran> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("cannot start the sandbox")?;
    let out = head(child.stdout.take().expect("piped"));
    let err = head(child.stderr.take().expect("piped"));
    let (status, timed_out) = match child.wait_timeout(timeout)? {
        Some(status) => (status.code(), false),
        None => {
            let _ = child.kill();
            let _ = child.wait();
            (None, true)
        }
    };
    let text = |reader: std::thread::JoinHandle<Vec<u8>>| {
        String::from_utf8_lossy(&reader.join().unwrap_or_default()).into_owned()
    };
    Ok(Ran {
        status,
        timed_out,
        stdout: text(out),
        stderr: text(err),
    })
}

#[derive(Serialize)]
struct Analysis {
    name: String,
    points: usize,
    complex: bool,
    variables: Vec<Span>,
    #[serde(skip_serializing_if = "Option::is_none")]
    csv: Option<String>,
}

#[derive(Serialize)]
struct Summary {
    ok: bool,
    ngspice: Option<String>,
    checked_with: &'static str,
    netlist_sha256: String,
    analyses: Vec<Analysis>,
    measurements: std::collections::BTreeMap<String, f64>,
    expectations: Vec<Checked>,
    warnings: Vec<String>,
    errors: Vec<String>,
}

fn simulate(args: &Args) -> Result<ExitCode> {
    let engine = find_engine()?;
    let netlist = read_capped(&args.netlist)?;
    let includes = args
        .include
        .iter()
        .map(|dir| {
            let dir = dir
                .canonicalize()
                .with_context(|| format!("no directory {}", dir.display()))?;
            if !dir.is_dir() {
                bail!("{} is not a directory", dir.display());
            }
            Ok(dir)
        })
        .collect::<Result<Vec<_>>>()?;

    let scratch = tempfile::Builder::new()
        .prefix("stratum-spice.")
        .tempdir()
        .context("cannot make a scratch directory")?;
    let root = scratch.path().canonicalize()?;
    std::fs::create_dir(root.join("scripts"))?;
    std::fs::write(root.join("scripts/spinit"), spinit(&engine.models)?)?;
    std::fs::write(root.join("circuit.cir"), &netlist)?;
    std::fs::write(root.join("job.sp"), job(&includes)?)?;

    let mut limits = Limits {
        read_files: vec![engine.binary.clone()],
        data_dirs: vec![engine.models.clone()],
        write_dirs: vec![root.clone()],
        cwd: Some(root.clone()),
        file_bytes: Some(args.max_file_mib * 1024 * 1024),
        env: vec![
            ("SPICE_SCRIPTS".into(), root.join("scripts").into()),
            // The staged ngspice makes its one temporary file here.
            ("TMPDIR".into(), root.clone().into()),
        ],
        ..Limits::default()
    };
    if let Some(loader) = interpreter(&engine.binary)? {
        limits.read_files.push(loader);
    }
    // Where shared libraries live. Read only: nothing here can be started.
    for dir in ["/lib", "/lib64", "/usr/lib", "/usr/lib64", "/nix/store"] {
        if let Ok(dir) = Path::new(dir).canonicalize() {
            if dir.is_dir() && !limits.data_dirs.contains(&dir) {
                limits.data_dirs.push(dir);
            }
        }
    }
    // The loader's cache, and the memory figures ngspice prints in its log.
    for file in ["/etc/ld.so.cache", "/proc/meminfo"] {
        if Path::new(file).is_file() {
            limits.read_files.push(file.into());
        }
    }
    limits.data_dirs.extend(includes.iter().cloned());

    let me = std::env::current_exe().context("cannot find this program's own path")?;
    let arguments: Vec<OsString> = ["-b", "-o", "run.log", "job.sp"]
        .map(OsString::from)
        .to_vec();
    let command = stratum_sandbox::command(&me, &limits, engine.binary.as_os_str(), &arguments);
    let ran = run(command, Duration::from_secs(args.timeout))?;

    let log_text = read_capped(&root.join("run.log")).unwrap_or_default();
    let mut log = parse_log(&log_text);
    // The banner with the version goes to standard output, not to the log.
    log.version = parse_log(&ran.stdout).version.or(log.version);
    let raw_path = root.join("run.raw");
    let plots = match std::fs::read_to_string(&raw_path) {
        Ok(text) => match parse_raw(&text) {
            Ok(plots) => plots,
            Err(error) => {
                log.errors
                    .push(format!("the results could not be read: {error:#}"));
                Vec::new()
            }
        },
        Err(_) => Vec::new(),
    };
    if ran.timed_out {
        log.errors
            .push(format!("stopped after {} seconds", args.timeout));
    } else if ran.status == Some(i32::from(NO_SANDBOX)) {
        bail!("the sandbox could not be applied: {}", ran.stderr.trim());
    } else if ran.status != Some(0) {
        let how = ran
            .status
            .map_or("was killed by a signal".to_owned(), |code| {
                format!("exited with status {code}")
            });
        log.errors.push(format!("ngspice {how}"));
        log.errors.extend(
            ran.stderr
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .take(20)
                .map(str::to_owned),
        );
    }
    if plots.is_empty() && log.errors.is_empty() {
        log.errors
            .push("no analysis produced results; does the netlist have an analysis line?".into());
    }

    let expectations = check(&args.expect, &log, &plots);
    let stems = file_stems(&plots);
    let failed = !log.errors.is_empty() || (args.strict && !log.warnings.is_empty());
    let unmet = expectations.iter().any(|checked| !checked.ok);
    let summary = Summary {
        ok: !failed && !unmet,
        ngspice: log.version.clone(),
        checked_with: CHECKED_NGSPICE,
        netlist_sha256: format!("{:x}", Sha256::digest(netlist.as_bytes())),
        analyses: plots
            .iter()
            .zip(&stems)
            .map(|(plot, stem)| Analysis {
                name: plot.name.clone(),
                points: plot.rows.len(),
                complex: plot.complex,
                variables: spans(plot),
                csv: args.out.as_ref().map(|_| format!("{stem}.csv")),
            })
            .collect(),
        measurements: log.measurements.clone(),
        expectations,
        warnings: log.warnings.clone(),
        errors: log.errors.clone(),
    };
    let text = serde_json::to_string_pretty(&summary)?;

    // Print first, so the answer is on standard output even if DIR cannot be written.
    outln!("{text}")?;
    if let Some(out) = &args.out {
        let tables = plots.iter().zip(&stems);
        keep(out, &log_text, &raw_path, tables, &format!("{text}\n"))?;
    }
    Ok(if failed {
        ExitCode::from(FAILED)
    } else if unmet {
        ExitCode::from(UNMET)
    } else {
        ExitCode::SUCCESS
    })
}

/// Write what `--out` promises into `out`. A file of the same name is
/// overwritten; a pipe or a device is refused and not waited for.
fn keep<'a>(
    out: &Path,
    log: &str,
    raw: &Path,
    tables: impl Iterator<Item = (&'a Plot, &'a String)>,
    summary: &str,
) -> Result<()> {
    std::fs::create_dir_all(out).with_context(|| format!("cannot make {}", out.display()))?;
    let fill = |name: &str, from: &mut dyn Read| {
        let path = out.join(name);
        stratum_safe_io::create(&path)
            .and_then(|mut file| std::io::copy(from, &mut file).map(|_| file))
            .with_context(|| format!("cannot write {}", path.display()))
    };
    fill("run.log", &mut log.as_bytes())?;
    if raw.is_file() {
        let mut from = stratum_safe_io::open(raw)?;
        // With its permissions, as `std::fs::copy` does.
        fill("run.raw", &mut from)?.set_permissions(from.metadata()?.permissions())?;
    }
    for (plot, stem) in tables {
        fill(&format!("{stem}.csv"), &mut csv(plot).as_bytes())?;
    }
    fill("summary.json", &mut summary.as_bytes())?;
    Ok(())
}

/// The internal call: confine this process and become ngspice.
fn enter_sandbox(args: impl Iterator<Item = OsString>) -> ExitCode {
    let refuse = |why: String| {
        errln!("stratum-spice: sandbox: {why}");
        ExitCode::from(NO_SANDBOX)
    };
    let (limits, program, rest) = match stratum_sandbox::parse(args) {
        Ok(parsed) => parsed,
        Err(error) => return refuse(format!("{error:#}")),
    };
    if !cfg!(feature = "open-jail") {
        let allowed = find_engine().is_ok_and(|engine| engine.binary.as_os_str() == program);
        if !allowed {
            return refuse("only this installation's ngspice is started here".into());
        }
    }
    refuse(format!(
        "{:#}",
        stratum_sandbox::enter(&limits, &program, &rest)
    ))
}

fn main() -> ExitCode {
    let mut raw = std::env::args_os();
    if raw
        .nth(1)
        .is_some_and(|first| first == stratum_sandbox::ENTRY)
    {
        return enter_sandbox(raw);
    }
    let args = match Args::try_parse() {
        Ok(args) => args,
        Err(error) => {
            let _ = error.print();
            // Help and version are not failures; a usage error is status 1.
            return if error.use_stderr() {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            };
        }
    };
    match simulate(&args) {
        Ok(code) => code,
        Err(error) => {
            errln!("stratum-spice: {error:#}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{MetadataExt as _, PermissionsExt as _},
        sync::mpsc,
    };
    use stratum_safe_io::probe::Fifo;

    const NAMES: [&str; 4] = ["run.log", "run.raw", "op.csv", "summary.json"];

    /// Write the four files into `out`, with a results file from `scratch`.
    fn kept(out: &Path, scratch: &Path) -> Result<()> {
        let raw = scratch.join("raw");
        fs::write(&raw, "raw").unwrap();
        fs::set_permissions(&raw, fs::Permissions::from_mode(0o640)).unwrap();
        let plot = Plot {
            name: "Operating Point".into(),
            complex: false,
            variables: Vec::new(),
            rows: Vec::new(),
        };
        let stem = "op".to_owned();
        keep(out, "log", &raw, [(&plot, &stem)].into_iter(), "{}\n")
    }

    #[test]
    fn a_pipe_in_the_output_directory_is_not_waited_for() {
        for name in NAMES {
            let pipe = Fifo::new(name);
            let scratch = tempfile::tempdir().unwrap();
            let (out, from) = (pipe.dir().to_owned(), scratch.path().to_owned());
            let (done, wait) = mpsc::channel();
            std::thread::spawn(move || {
                done.send(kept(&out, &from).map_err(|error| format!("{error:#}")))
            });
            let written = wait.recv_timeout(Duration::from_secs(20));
            let error = written
                .unwrap_or_else(|_| panic!("waited for a reader of {name}"))
                .unwrap_err();
            let path = pipe.path().display();
            assert_eq!(error, format!("cannot write {path}: not a regular file"));
        }
    }

    #[test]
    fn a_file_in_the_output_directory_is_overwritten_in_place() {
        let (dir, scratch) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let look = |name: &str| fs::metadata(dir.path().join(name)).unwrap();
        for name in NAMES {
            let path = dir.path().join(name);
            fs::write(&path, "what an earlier run left, which is longer").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let before = NAMES.map(|name| look(name).ino());
        kept(dir.path(), scratch.path()).unwrap();
        assert_eq!(NAMES.map(|name| look(name).ino()), before);
        // The results file is a copy, and takes the permissions as well.
        let modes = NAMES.map(|name| look(name).mode() & 0o777);
        assert_eq!(modes, [0o600, 0o640, 0o600, 0o600]);
        let text = |name: &str| fs::read_to_string(dir.path().join(name)).unwrap();
        assert_eq!(text("run.log"), "log");
        assert_eq!(text("run.raw"), "raw");
        assert!(!text("op.csv").contains("earlier"));
        assert_eq!(text("summary.json"), "{}\n");
    }
}
