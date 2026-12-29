//! The narrated-walkthrough tools: a recording script and take assembly
//! ([`narrate`]), one programme mix ([`mix`]), captions ([`captions`]), the
//! compositor ([`compose`]) and the gate that reads the finished video back
//! ([`gate`]).
//!
//! They share one plan file. [`plan`] is the whole plan as the compositor
//! reads it; [`audio_plan`] is the few fields the mix and the captions read;
//! [`timing`] is the file that says where each spoken sentence sits on the
//! programme clock. Speech is supplied as reviewed WAV files: nothing here
//! synthesises a voice or contacts a service.
//!
//! [`captions`], [`timing`], [`wav`], [`audio_plan`] and [`mix`] started from
//! the `programme-mix` 0.1.0 package (Apache-2.0, `LICENSE-APACHE`); the
//! `NOTICE` lists what was changed. The other modules are AGPL-3.0-only.
//!
//! Every program these tools start goes through [`crate::jail`]: the helpers
//! below are the only callers in this directory.
use crate::jail::{self, Program};
use serde_json::Value;
use std::{
    error::Error,
    ffi::OsString,
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

pub mod args;
pub mod audio_plan;
/// Journey camera and callout-card geometry.
pub mod camera;
pub mod captions;
/// `explainer-compose`: validate and render a plan.
pub mod compose;
/// Encode profiles and the measured size budget.
pub mod encode;
/// `render-gate`: review frames, OCR and budget checks over a delivery.
pub mod gate;
pub mod mix;
pub mod narrate;
/// The explainer plan, timing and capture-event types.
pub mod plan;
pub mod timing;
pub mod wav;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Largest plan, timing, events, chapters, caption, deny-list or text file
/// read into memory: 16 MiB.
pub const MAX_TEXT_BYTES: u64 = 16 * 1024 * 1024;

/// Largest WAV take or narration segment read into memory: 60 MB, a little
/// over five minutes of mono 16-bit audio at 96 kHz.
pub const MAX_WAV_BYTES: u64 = 60_000_000;

/// Input options for a WAV file this package wrote or checked as PCM itself:
/// the `file` protocol and the WAV demuxer only. Place before the input.
pub const WAV_INPUT: [&str; 4] = ["-protocol_whitelist", "file", "-format_whitelist", "wav"];

/// Input options for a narration file or music bed named by a plan: one WAV
/// or FLAC file, or one file of the containers of
/// [`crate::media::CONTAINERS`]. None of these demuxers opens a second file.
pub const AUDIO_INPUT: [&str; 4] = [
    "-protocol_whitelist",
    "file",
    "-format_whitelist",
    "wav,flac,matroska,webm,mov,mp4,m4a,3gp,3g2,mj2",
];

/// What a narration file or music bed may be, as ffprobe names its
/// container: the names behind [`AUDIO_INPUT`]. The name ffprobe reports is
/// compared with this list after FFmpeg's own list has let the file through.
pub const AUDIO_CONTAINERS: [&str; 4] = ["wav", "flac", "matroska,webm", "mov,mp4,m4a,3gp,3g2,mj2"];

/// The container ffprobe named in `report`, if it is one of
/// [`AUDIO_CONTAINERS`]; otherwise the name it gave, as the error.
pub(crate) fn audio_container(report: &Value) -> std::result::Result<&str, String> {
    let name = report["format"]["format_name"].as_str().unwrap_or("none");
    if AUDIO_CONTAINERS.contains(&name) {
        Ok(name)
    } else {
        Err(name.to_owned())
    }
}

/// Resolve a directory named on the command line. `.` is the production root
/// itself, which [`crate::paths::Root::resolve`] does not take as a path.
pub(crate) fn resolve_dir(root: &crate::paths::Root, path: &Path, option: &str) -> Result<PathBuf> {
    let here = !path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| part == std::path::Component::CurDir);
    let dir = if here {
        root.dir().to_path_buf()
    } else {
        root.resolve(path)?
    };
    // One that is absent is left to the caller, which says what it looked for there.
    if dir.symlink_metadata().is_ok() && !dir.is_dir() {
        return Err(format!("{option} {} is not a directory", path.display()).into());
    }
    Ok(dir)
}

/// Input options for a still picture: the image demuxer reading exactly the
/// file it is given. Without `-pattern_type none` a name such as
/// `shot%03d.png` is a sequence of other files.
pub const IMAGE_INPUT: [&str; 8] = [
    "-protocol_whitelist",
    "file",
    "-format_whitelist",
    "image2",
    "-f",
    "image2",
    "-pattern_type",
    "none",
];

/// Longest one boxed `ffmpeg` call of these tools may run: an hour. A
/// programme is at most [`compose::MAX_PROGRAMME_SECONDS`] long, and its
/// slowest call is one encode of it.
pub const FFMPEG_SECONDS: u64 = 3600;

/// Longest one boxed `ffprobe` call may run: two minutes.
pub const PROBE_SECONDS: u64 = 120;

/// Longest `tesseract` may take over one frame: two minutes.
pub const OCR_SECONDS: u64 = 120;

/// The most that is kept of what a boxed program printed: the last 256 KiB
/// of its standard error, and a standard output of at most 16 MiB.
pub const STDERR_KEEP: usize = 256 * 1024;

/// See [`STDERR_KEEP`].
pub const STDOUT_MAX: usize = 16 * 1024 * 1024;

/// Read a regular file of at most `max` bytes, naming it in the error.
///
/// A directory, a FIFO or a device is refused before it is opened, so a
/// named pipe cannot hold the tool waiting; a file that grows past `max`
/// while it is read is refused as well.
pub fn read_bounded(path: &Path, max: u64) -> Result<Vec<u8>> {
    let shown = path.display();
    let meta = fs::metadata(path).map_err(|e| format!("{shown}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{shown} is not a regular file").into());
    }
    if meta.len() > max {
        return Err(format!("{shown} is {} bytes; the limit is {max}", meta.len()).into());
    }
    let mut bytes = Vec::new();
    stratum_safe_io::open(path)
        .map_err(|e| format!("{shown}: {e}"))?
        .take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{shown}: {e}"))?;
    if bytes.len() as u64 > max {
        return Err(format!("{shown} is over the limit of {max} bytes").into());
    }
    Ok(bytes)
}

/// [`read_bounded`] at [`MAX_TEXT_BYTES`], as UTF-8 text.
pub fn read_text(path: &Path) -> Result<String> {
    String::from_utf8(read_bounded(path, MAX_TEXT_BYTES)?)
        .map_err(|_| format!("{} is not UTF-8 text", path.display()).into())
}

/// The last `lines` lines of what a program printed, joined by `join`.
fn tail(text: &str, lines: usize, join: &str) -> String {
    let kept: Vec<&str> = text.lines().rev().take(lines).collect();
    kept.into_iter().rev().collect::<Vec<_>>().join(join)
}

/// Run `ffmpeg` in the box and return the end of what it wrote to standard
/// error ([`STDERR_KEEP`]), which is where a measuring filter reports.
///
/// It may read `reads` and write into `work`, where it also stands, so a
/// relative name in `args` is a file of `work`. `-n` is always given: no call
/// replaces a file. `-xerror` is always given: a file FFmpeg cannot decode
/// ends the call instead of being skipped, which for a looped picture would
/// never end. The call is stopped after [`FFMPEG_SECONDS`].
pub(crate) fn ffmpeg(reads: &[&Path], work: Option<&Path>, args: &[OsString]) -> Result<String> {
    ffmpeg_within(reads, work, args, Duration::from_secs(FFMPEG_SECONDS))
}

/// [`ffmpeg`] with its own time limit.
pub(crate) fn ffmpeg_within(
    reads: &[&Path],
    work: Option<&Path>,
    args: &[OsString],
    limit: Duration,
) -> Result<String> {
    let mut command = jail::ffmpeg(reads, work)?;
    command
        .args(["-nostdin", "-hide_banner", "-nostats", "-n", "-xerror"])
        .args(args);
    match jail::output_within(
        Program::Ffmpeg,
        &mut command,
        limit,
        STDOUT_MAX,
        STDERR_KEEP,
    ) {
        Ok(printed) => Ok(String::from_utf8_lossy(&printed.stderr).into_owned()),
        Err(error) => {
            let short = tail(error.to_string().trim(), 8, "\n");
            Err(format!("ffmpeg failed: {short}").into())
        }
    }
}

/// The time limit of one boxed call, from its seconds.
pub(crate) fn within(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

/// ffprobe's JSON (`format` and `streams`) for one file, read with the input
/// options `input` ([`WAV_INPUT`], [`AUDIO_INPUT`] or
/// [`crate::media::SAFE_INPUT`]).
pub(crate) fn probe(path: &Path, input: &[&str]) -> Result<Value> {
    let out = jail::output_within(
        Program::Ffprobe,
        jail::ffprobe(&[path])?
            .args(["-v", "error"])
            .args(input)
            .args(["-show_format", "-show_streams", "-of", "json", "-i"])
            .arg(crate::media::input_arg(path)),
        within(PROBE_SECONDS),
        STDOUT_MAX,
        STDERR_KEEP,
    )
    .map(|printed| printed.stdout)
    .map_err(|e| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        format!("ffprobe {name}: {}", tail(&e.to_string(), 4, " | "))
    })?;
    Ok(serde_json::from_slice(&out)?)
}

/// Container duration in seconds from an ffprobe report; 0 when absent.
pub fn probe_duration(report: &Value) -> f64 {
    report["format"]["duration"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.0)
}

/// Whether an ffprobe report has a stream of `kind` (`video`, `audio`,
/// `subtitle`).
pub fn has_stream(report: &Value, kind: &str) -> bool {
    report["streams"]
        .as_array()
        .is_some_and(|s| s.iter().any(|s| s["codec_type"] == kind))
}

/// A scratch directory inside the production root, made new and removed on
/// drop. It is the one directory a boxed FFmpeg of that tool may write to.
pub(crate) struct Work {
    /// The directory, as [`crate::paths::Root::create_new_dir`] returned it.
    pub dir: PathBuf,
}

/// Refuse an output whose parent directory is missing, in one sentence for all five tools.
///
/// The parent is not created: a failed run must leave nothing behind, and a directory
/// made here could not be told from one that was already there.
pub(crate) fn require_parent(root: &crate::paths::Root, output: &Path) -> Result<()> {
    let parent = output
        .parent()
        .ok_or("the output has no parent directory")?;
    if !parent.is_dir() {
        return Err(format!(
            "{} is not a directory: create it first, or name an output inside an existing one",
            root.rel(parent)
                .unwrap_or_else(|_| parent.display().to_string())
        )
        .into());
    }
    Ok(())
}

impl Work {
    /// Make `.{tag}-PID-NANOS` beside `beside`, which lies inside `root`.
    pub(crate) fn beside(root: &crate::paths::Root, beside: &Path, tag: &str) -> Result<Self> {
        let parent = beside
            .parent()
            .ok_or("the output has no parent directory")?;
        require_parent(root, beside)?;
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir =
            root.create_new_dir(&parent.join(format!(".{tag}-{}-{nonce}", std::process::id())))?;
        Ok(Self { dir })
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::testutil::Scratch;

    #[test]
    fn a_bounded_read_refuses_what_is_too_large_or_not_a_file() {
        let s = Scratch::new("explainer-read");
        fs::write(s.path("small"), b"abc").unwrap();
        assert_eq!(read_bounded(&s.path("small"), 3).unwrap(), b"abc");
        let error = read_bounded(&s.path("small"), 2).unwrap_err().to_string();
        assert!(error.contains("the limit is 2"), "{error}");
        let error = read_bounded(&s.0, 10).unwrap_err().to_string();
        assert!(error.contains("not a regular file"), "{error}");
        assert!(read_bounded(&s.path("absent"), 10).is_err());
        fs::write(s.path("binary"), [0xff, 0xfe]).unwrap();
        assert!(read_text(&s.path("binary")).is_err());
        assert_eq!(tail("a\nb\nc", 2, " | "), "b | c");
    }

    #[test]
    fn audio_is_named_by_its_container_and_a_directory_option_takes_the_root() {
        use serde_json::json;
        for name in AUDIO_CONTAINERS {
            assert_eq!(
                audio_container(&json!({"format": {"format_name": name}})),
                Ok(name)
            );
        }
        // The names FFmpeg's own list lets through are the ones compared here.
        assert_eq!(AUDIO_INPUT[3], AUDIO_CONTAINERS.join(","));
        for other in ["mp3", "hls", "concat", "image2", "lavfi"] {
            assert_eq!(
                audio_container(&json!({"format": {"format_name": other}})),
                Err(other.to_owned())
            );
        }
        assert_eq!(audio_container(&json!({})), Err("none".to_owned()));

        let s = Scratch::new("explainer-dir");
        let root = crate::paths::Root::new(&s.0).unwrap();
        fs::create_dir(s.path("takes")).unwrap();
        fs::write(s.path("file"), b"x").unwrap();
        let dir = |name: &str| resolve_dir(&root, Path::new(name), "--takes");
        assert_eq!(dir(".").unwrap(), root.dir());
        assert_eq!(dir("./").unwrap(), root.dir());
        assert_eq!(dir("takes").unwrap(), root.dir().join("takes"));
        let error = dir("file").unwrap_err().to_string();
        assert_eq!(error, "--takes file is not a directory");
        assert_eq!(dir("absent").unwrap(), root.dir().join("absent"));
        assert!(dir("..").is_err());
        assert!(dir("").is_err());
    }

    #[test]
    #[ignore = "needs ffmpeg on PATH"]
    fn a_looped_picture_that_cannot_be_decoded_ends_the_call_at_once() {
        let s = Scratch::new("explainer-xerror");
        let dir = fs::canonicalize(&s.0).unwrap();
        let picture = dir.join("junk.png");
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.extend(std::iter::repeat_n(0x5a_u8, 4000));
        fs::write(&picture, bytes).unwrap();
        let mut args: Vec<OsString> = ["-loglevel", "error", "-loop", "1"]
            .map(OsString::from)
            .to_vec();
        args.extend(IMAGE_INPUT.map(OsString::from));
        args.extend(["-i".into(), crate::media::input_arg(&picture).into()]);
        args.extend(["-t", "1", "-f", "null", "-"].map(OsString::from));
        let started = std::time::Instant::now();
        let error = ffmpeg_within(&[&picture], None, &args, within(20))
            .unwrap_err()
            .to_string();
        // It failed of itself (`-xerror`), well inside the limit, and was not stopped.
        assert!(started.elapsed() < Duration::from_secs(10), "{error}");
        assert!(!error.contains("was stopped"), "{error}");
        assert!(error.starts_with("ffmpeg failed"), "{error}");
    }

    #[test]
    #[ignore = "needs ffmpeg on PATH"]
    fn a_call_that_does_not_end_is_stopped_at_its_limit() {
        let args: Vec<OsString> = ["-re", "-f", "lavfi", "-i", "testsrc2=size=64x64:rate=5"]
            .into_iter()
            .chain(["-f", "null", "-"])
            .map(OsString::from)
            .collect();
        let started = std::time::Instant::now();
        let error = ffmpeg_within(&[], None, &args, within(2))
            .unwrap_err()
            .to_string();
        assert!(started.elapsed() < Duration::from_secs(15), "{error}");
        assert!(
            error.contains("ffmpeg was stopped: it had not finished after 2 s"),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_named_pipe_is_refused_without_waiting() {
        let s = Scratch::new("explainer-fifo");
        let fifo = s.path("pipe");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &fifo,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        let error = read_bounded(&fifo, 10).unwrap_err().to_string();
        assert!(error.contains("not a regular file"), "{error}");
    }
}
