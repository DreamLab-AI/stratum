//! `stratum-shape-render SCRIPT OUT`: a lit picture of a Sculta model, made by
//! Bob in a sandbox, written only when Bob built the same shape as Sculta.

use anyhow::{bail, Context, Result};
use clap::Parser;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;
use stratum_safe_io::{err, errln, out, outln};
use stratum_shapes::jail::{self, Limits};
use stratum_shapes::{differences, locate, parts, pins, run, sha256_file, size, Output};

/// Exit status when Bob cannot build the script.
const CANNOT_BUILD: u8 = 2;
/// Exit status when Bob builds a different shape from Sculta.
const DIFFERENT_SHAPE: u8 = 3;
/// First argument of the internal call that confines and starts Bob.
const JAIL: &str = jail::ENTRY;

#[derive(Parser)]
#[command(
    override_usage = "stratum-shape-render [OPTIONS] <SCRIPT> <OUT>\n       stratum-shape-render --bob-reference [TOPIC]",
    version,
    about = "Render a Sculta model with Bob's path tracer, sandboxed and checked against Sculta",
    after_help = "Exit status: 0 rendered; 2 Bob cannot build the script; 3 Bob built a different \
                  shape, nothing written; 1 anything else.\n\
                  Bob is found as $STRATUM_BOB, or as ../libexec/stratum-shapes/bob beside this \
                  program; it is never looked for on PATH, and runs only when its SHA-256 is the \
                  one in this build's pins. Sculta is $STRATUM_SCULTA or `sculta` on PATH.\n\
                  Never run Bob directly, even for its help: use --bob-reference."
)]
struct Args {
    /// The Sculta-Pipe model.
    #[arg(required_unless_present = "bob_reference")]
    script: Option<PathBuf>,
    /// The picture to write: .png, .gif or .y4m.
    #[arg(required_unless_present = "bob_reference")]
    out: Option<PathBuf>,
    /// Print Bob's own language reference, read from Bob inside the sandbox, and exit.
    /// TOPIC is one of materials, scene, anim, rig, sculta, cli or all.
    #[arg(
        long,
        value_name = "TOPIC",
        num_args = 0..=1,
        default_missing_value = "",
        value_parser = ["", "materials", "scene", "anim", "rig", "sculta", "cli", "all"],
        hide_possible_values = true,
        conflicts_with_all = ["script", "out"]
    )]
    bob_reference: Option<String>,
    /// Lines for Bob alone (light, camera, world, ground, richer mat), appended to the model.
    #[arg(long)]
    scene_file: Option<PathBuf>,
    /// Picture size in pixels.
    #[arg(long, default_value = "1280x720")]
    size: String,
    /// Samples per pixel.
    #[arg(long, default_value_t = 64, value_parser = clap::value_parser!(u32).range(1..=65536))]
    spp: u32,
    /// Number of frames, for a .gif or .y4m.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=10000))]
    frames: Option<u32>,
    /// Frames per second.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=240))]
    fps: Option<u32>,
    /// Render even when Bob's shape differs from Sculta's.
    #[arg(long)]
    no_compare: bool,
    /// Seconds allowed for each engine run.
    #[arg(long, default_value_t = 900, value_parser = clap::value_parser!(u64).range(1..=86400))]
    timeout: u64,
}

struct Refusal(u8, String);

/// Run Bob confined to `scratch`: it can execute its own file, and read and
/// write `scratch`. Nothing else.
fn jailed(bob: &Path, scratch: &Path, args: &[OsString], timeout: Duration) -> Result<Output> {
    let me = std::env::current_exe().context("cannot find this program's own path")?;
    let limits = Limits {
        read_files: vec![bob.to_path_buf()],
        write_dirs: vec![scratch.to_path_buf()],
        cwd: Some(scratch.to_path_buf()),
        ..Limits::default()
    };
    run(jail::command(&me, &limits, bob.as_os_str(), args), timeout)
}

/// The internal call: `__jail [--ro DIR].. [--rofile FILE].. [--rw DIR].. [--cwd DIR] -- PROGRAM ARGS..`
fn enter_jail(args: std::env::ArgsOs) -> ExitCode {
    let (limits, program, rest) = match jail::parse(args) {
        Ok(parsed) => parsed,
        Err(error) => {
            errln!("stratum-shape-render: sandbox: {error:#}");
            return ExitCode::from(126);
        }
    };
    if !cfg!(feature = "open-jail") {
        let pinned = sha256_file(Path::new(&program)).is_ok_and(|found| found == pins().bob.sha256);
        if !pinned {
            errln!("stratum-shape-render: sandbox: only the pinned Bob binary is started here");
            return ExitCode::from(126);
        }
    }
    let error = jail::enter(&limits, &program, &rest);
    errln!("stratum-shape-render: sandbox: {error:#}");
    ExitCode::from(126)
}

fn find_bob() -> Result<PathBuf> {
    // Bob is deliberately not looked for on PATH: nothing should be able to
    // start it by name, outside the sandbox.
    let path = match std::env::var_os("STRATUM_BOB").filter(|v| !v.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => std::env::current_exe()
            .context("cannot find this program's own path")?
            .canonicalize()?
            .parent()
            .and_then(Path::parent)
            .map(|root| root.join("libexec/stratum-shapes/bob"))
            .context("this program has no install directory")?,
    };
    if !path.is_file() {
        bail!(
            "Bob is not installed (looked for {}). Use `sculta render` for a preview.",
            path.display()
        );
    }
    let path = path
        .canonicalize()
        .with_context(|| format!("cannot resolve {}", path.display()))?;
    let found = sha256_file(&path)?;
    let pin = pins().bob;
    if found != pin.sha256 {
        bail!(
            "{} has SHA-256 {found}, not that of Bob {} ({}). Refusing to run it.",
            path.display(),
            pin.version,
            pin.sha256
        );
    }
    Ok(path)
}

/// Bob's language reference, read from Bob inside the sandbox.
fn bob_reference(topic: &str, timeout: Duration) -> Result<String> {
    let bob = find_bob()?;
    let scratch = tempfile::Builder::new()
        .prefix("shape-render-")
        .tempdir()
        .context("cannot make a private working directory")?;
    let scratch_dir = scratch.path().canonicalize()?;
    let mut bob_args: Vec<OsString> = vec!["spec".into()];
    if !topic.is_empty() {
        bob_args.push(topic.into());
    }
    let report = jailed(&bob, &scratch_dir, &bob_args, timeout)?;
    if !report.success {
        bail!("Bob did not print its reference: {}", report.stderr.trim());
    }
    Ok(report.stdout)
}

/// The model, and after it the lines for Bob alone.
fn script_text(script: &Path, scene: Option<&Path>) -> Result<String> {
    let mut text = String::new();
    for path in std::iter::once(script).chain(scene) {
        text.push_str(
            &stratum_safe_io::read_to_string(path)
                .with_context(|| format!("cannot read {}", path.display()))?,
        );
        text.push('\n');
    }
    Ok(text)
}

fn render(args: &Args) -> Result<std::result::Result<PathBuf, Refusal>> {
    let (Some(script_arg), Some(out_arg)) = (&args.script, &args.out) else {
        bail!("give a model and an output picture");
    };
    let script = script_arg
        .canonicalize()
        .with_context(|| format!("no such script: {}", script_arg.display()))?;
    if !script.is_file() {
        bail!("not a file: {}", script_arg.display());
    }
    let extension = out_arg
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    if !matches!(extension.as_deref(), Some("png" | "gif" | "y4m")) {
        bail!("the output must end in .png, .gif or .y4m");
    }
    if (args.frames.is_some() || args.fps.is_some())
        && !matches!(extension.as_deref(), Some("gif" | "y4m"))
    {
        bail!("--frames and --fps need a .gif or .y4m output");
    }
    let (width, height) = size(&args.size)?;
    let out = std::path::absolute(out_arg)?;
    let out_dir = out
        .parent()
        .context("the output has no directory")?
        .to_path_buf();
    std::fs::create_dir_all(&out_dir)
        .with_context(|| format!("cannot create {}", out_dir.display()))?;
    let out_dir = out_dir.canonicalize()?;
    let out = out_dir.join(out.file_name().context("the output has no file name")?);
    let timeout = Duration::from_secs(args.timeout);
    let bob = find_bob()?;

    let text = script_text(&script, args.scene_file.as_deref())?;

    // Sculta first: a model it rejects is not shown to Bob at all.
    let sculta_parts = if args.no_compare {
        None
    } else {
        let Some(sculta) = locate("STRATUM_SCULTA", "sculta") else {
            bail!(
                "sculta is not on PATH, so the shape cannot be checked \
                 (pass --no-compare to skip the check)"
            );
        };
        let mut command = Command::new(sculta);
        command
            .args(["eval", "--json", "--no-fs", "--scene"])
            .arg(&script);
        match parts(&run(command, timeout)?) {
            Ok(found) => Some(found),
            Err(message) => bail!("Sculta rejects the model, fix it first: {message}"),
        }
    };

    // Bob sees one private directory holding the combined script, and writes
    // its picture there. The directory is removed when this function returns.
    let scratch = tempfile::Builder::new()
        .prefix("shape-render-")
        .tempdir()
        .context("cannot make a private working directory")?;
    let scratch_dir = scratch.path().canonicalize()?;
    let combined = scratch_dir.join("model.pipe");
    std::fs::write(&combined, text).context("cannot write the combined script")?;
    let picture = scratch_dir.join(format!("picture.{}", extension.as_deref().unwrap_or("png")));

    let report = jailed(
        &bob,
        &scratch_dir,
        &["eval".into(), "--full".into(), combined.clone().into()],
        timeout,
    )?;
    if report.stderr.contains("stratum-shape-render: sandbox:") {
        bail!("{}", report.stderr.trim());
    }
    let bob_parts = match parts(&report) {
        Ok(found) => found,
        Err(message) => {
            return Ok(Err(Refusal(
                CANNOT_BUILD,
                format!(
                    "Bob cannot build this script: {message}\n\
                     Fall back to: sculta render --scene --out preview.png {}",
                    script_arg.display()
                ),
            )))
        }
    };
    if let Some(sculta_parts) = &sculta_parts {
        let found = differences(sculta_parts, &bob_parts);
        if !found.is_empty() {
            return Ok(Err(Refusal(
                DIFFERENT_SHAPE,
                format!(
                    "Bob builds a different set of shapes, so its picture would not show the \
                     Sculta model:\n  {}\nUse `sculta render`, or pass --no-compare if the \
                     difference is acceptable.",
                    found.join("\n  ")
                ),
            )));
        }
    }

    let mut bob_args: Vec<OsString> = vec![
        "render".into(),
        "--out".into(),
        picture.clone().into(),
        "--size".into(),
        format!("{width}x{height}").into(),
        "--spp".into(),
        args.spp.to_string().into(),
    ];
    if let Some(frames) = args.frames {
        bob_args.extend(["--frames".into(), frames.to_string().into()]);
    }
    if let Some(fps) = args.fps {
        bob_args.extend(["--fps".into(), fps.to_string().into()]);
    }
    bob_args.push(combined.into());
    let rendered = jailed(&bob, &scratch_dir, &bob_args, timeout)?;
    if !rendered.success {
        let text = if rendered.stderr.trim().is_empty() {
            rendered.stdout.trim()
        } else {
            rendered.stderr.trim()
        };
        bail!("Bob's render failed: {text}");
    }
    // Take only a regular file out of the scratch directory, and put it in
    // place by rename, which replaces a symlink at OUT instead of following it.
    let made = std::fs::symlink_metadata(&picture)
        .with_context(|| "Bob reported success but wrote no picture".to_string())?;
    if !made.file_type().is_file() {
        bail!("Bob left something other than a regular file as its picture");
    }
    let mut staged = tempfile::NamedTempFile::new_in(&out_dir)
        .with_context(|| format!("cannot write in {}", out_dir.display()))?;
    std::io::copy(&mut stratum_safe_io::open(&picture)?, staged.as_file_mut())?;
    staged
        .persist(&out)
        .with_context(|| format!("cannot write {}", out.display()))?;
    err!("{}", rendered.stderr);
    Ok(Ok(out))
}

fn main() -> ExitCode {
    let mut raw = std::env::args_os();
    let _ = raw.next();
    let mut peek = std::env::args_os();
    if peek.nth(1).is_some_and(|first| first == JAIL) {
        let _ = raw.next();
        return enter_jail(raw);
    }
    // A usage error exits 1, not clap's 2: here 2 means Bob cannot build the script.
    let args = match Args::try_parse() {
        Ok(args) => args,
        Err(error) => {
            let _ = error.print();
            return if error.use_stderr() {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            };
        }
    };
    if let Some(topic) = &args.bob_reference {
        let printed = bob_reference(topic, Duration::from_secs(args.timeout))
            .and_then(|text| Ok(out!("{text}")?));
        return match printed {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                errln!("stratum-shape-render: {error:#}");
                ExitCode::FAILURE
            }
        };
    }
    match render(&args) {
        Ok(Ok(out)) => match outln!("{}", out.display()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                errln!("stratum-shape-render: {error}");
                ExitCode::FAILURE
            }
        },
        Ok(Err(Refusal(code, message))) => {
            errln!("stratum-shape-render: {message}");
            ExitCode::from(code)
        }
        Err(error) => {
            errln!("stratum-shape-render: {error:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use stratum_safe_io::probe::Fifo;

    /// Neither engine is needed: this is the text before Bob is given it.
    #[test]
    fn a_named_pipe_for_either_script_is_refused_in_time() {
        let pipe = Fifo::new("pipe");
        let model = pipe.dir().join("model");
        let scene = pipe.dir().join("scene");
        std::fs::write(&model, "model").unwrap();
        std::fs::write(&scene, "scene").unwrap();
        assert_eq!(script_text(&model, None).unwrap(), "model\n");
        assert_eq!(script_text(&model, Some(&scene)).unwrap(), "model\nscene\n");
        for (script, scene) in [(pipe.path(), None), (&model, Some(pipe.path()))] {
            let (script, scene) = (script.to_owned(), scene.map(Path::to_owned));
            let (done, wait) = mpsc::channel();
            std::thread::spawn(move || {
                let read = script_text(&script, scene.as_deref());
                done.send(read.map_err(|error| format!("{error:#}")))
            });
            let read = wait.recv_timeout(Duration::from_secs(20));
            let error = read.expect("the read waited for a writer").unwrap_err();
            let path = pipe.path().display();
            assert_eq!(error, format!("cannot read {path}: not a regular file"));
        }
    }
}
