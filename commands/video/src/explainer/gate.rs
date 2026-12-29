//! `render-gate`: the post-render gate over a delivered explainer.
//!
//! Writes scene-indexed review frames and a contact sheet for a *separate* reviewing session,
//! reads the video's text with `tesseract` at one frame per second and checks it for failure
//! words and for deny-listed terms, and measures the size budget and the streams.
//!
//! Deny-list terms are sensitive: the report names a matched term and where it was found, so
//! the review directory is refused if it lies inside the delivery directory, and nothing is
//! ever written into the delivery directory. Verdicts are `PASS`, `FAIL` or `NOT_RUN`; a
//! `tesseract` that cannot be started is `NOT_RUN`, or `FAIL` under `--require-ocr`, never a
//! silent pass.
//!
//! `ffmpeg`, `ffprobe` and `tesseract` run only in the sandbox of [`crate::jail`]. FFmpeg
//! reads the video and writes into the new review directory; Tesseract reads one frame at a
//! time and its language data, and writes nothing.
use super::encode::{MB, Profile, per_minute};
use super::plan::Res;
use super::{has_stream, probe_duration, read_text};
use crate::{
    acceptance,
    jail::{self, Program},
    media::{SAFE_INPUT, input_arg, require_single_file},
    paths::Root,
};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};
use stratum_safe_io::outln;

const HELP: &str =
    "usage: stratum-video render-gate VIDEO --plan DELIVERY/plan.json --out NEW_REVIEW_DIR
           [--delivery DIR] [--chapters chapters.json] [--deny FILE]... [--text FILE]...
           [--allow-text WORD]... [--require-ocr]
           [--profile NAME | --budget-mb-per-min N [--max-file-mb N]] [--root DIR]

Review frames, a contact sheet and render-gate.json for a delivered explainer: the text of
one frame a second is read with tesseract and checked for failure words and for the terms of
each --deny file (one per line); the size is measured against the profile's budget; the
video, audio and subtitle streams and the length are checked against the plan.
Paths are relative to the production root: --root, else $STRATUM_VIDEO_ROOT, else the working
directory. NEW_REVIEW_DIR must not exist and must be outside the delivery directory, which is
the plan's directory unless --delivery names it; it is created readable by you only.
Needs ffmpeg and ffprobe on PATH, and tesseract with English data for the text checks; all
three run only in the sandbox (Linux 6.12 or newer). Without a usable tesseract the text
checks are NOT_RUN, or FAIL with --require-ocr.
Exit: 0 no FAIL, 1 a FAIL verdict, 2 an error.";

/// Longest video the gate reads, in seconds: it takes one frame for every second.
pub const MAX_SECONDS: f64 = 3600.0;

/// Most review frames the gate extracts for the contact sheet.
pub const MAX_REVIEW_FRAMES: usize = 600;

/// Most frames whose text is read: one a second for [`MAX_SECONDS`], whatever length the
/// container declares.
pub const MAX_OCR_FRAMES: usize = 3600;

/// Longest the text-reading stage may take as a whole, in seconds: writing a frame a second
/// and reading each with Tesseract, four at a time. An hour of video is 3,600 frames, so
/// this allows four seconds of Tesseract for every frame; a 1920x1080 frame took about
/// a third of a second in the box on the machine this was written on.
pub const TEXT_STAGE_SECONDS: u64 = 3600;

/// How far the picture a file holds may exceed the length it declares before the gate
/// fails it: a twentieth and a second, for rounding and a trailing frame.
fn overruns(held: f64, declared: f64) -> bool {
    held > declared * 1.05 + 1.0
}

/// Seconds of picture `video` holds, from the packets of its first video stream counted
/// by ffprobe and that stream's frame rate; not from the length the container declares.
fn held_seconds(video: &Path, period: f64) -> Res<f64> {
    let mut command = jail::ffprobe(&[video]).map_err(|e| e.to_string())?;
    command
        .args(["-v", "error", "-count_packets", "-select_streams", "v:0"])
        .args(["-show_entries", "stream=nb_read_packets", "-of", "json"])
        .args(SAFE_INPUT)
        .arg(input_arg(video));
    let out = jail::output_within(
        Program::Ffprobe,
        &mut command,
        super::within(super::PROBE_SECONDS),
        super::STDOUT_MAX,
        super::STDERR_KEEP,
    )
    .map_err(|e| format!("the video's packets could not be counted: {e}"))?;
    let report: Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    let packets = &report["streams"][0]["nb_read_packets"];
    let packets = packets
        .as_str()
        .and_then(|n| n.parse::<f64>().ok())
        .or_else(|| packets.as_f64())
        .ok_or("ffprobe did not count the video's packets")?;
    Ok(packets * period)
}

/// Read the text of `frames` with Tesseract, four at a time, giving up at `deadline`.
fn read_frames(
    frames: &[PathBuf],
    tessdata: &Path,
    deadline: std::time::Instant,
) -> Res<Vec<(usize, String)>> {
    let late = || {
        format!(
            "the text of the frames was not read within {TEXT_STAGE_SECONDS} s; the gate \
             did not finish"
        )
    };
    let chunk = frames.len().div_ceil(4).max(1);
    let results: Vec<Res<Vec<(usize, String)>>> = std::thread::scope(|s| {
        let hs: Vec<_> = frames
            .chunks(chunk)
            .enumerate()
            .map(|(ci, c)| {
                s.spawn(move || {
                    c.iter()
                        .enumerate()
                        .map(|(i, f)| {
                            let left = deadline
                                .checked_duration_since(std::time::Instant::now())
                                .filter(|left| !left.is_zero())
                                .ok_or_else(late)?;
                            ocr(f, tessdata, left.min(super::within(super::OCR_SECONDS)))
                                .map(|t| (ci * chunk + i, t))
                        })
                        .collect::<Res<Vec<_>>>()
                })
            })
            .collect();
        hs.into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err("ocr worker panicked".into()))
            })
            .collect()
    });
    let mut all = Vec::new();
    for r in results {
        all.extend(r?);
    }
    Ok(all)
}

/// Input options for a frame this tool extracted into the review directory.
const PNG_INPUT: [&str; 8] = super::IMAGE_INPUT;

/// Parsed command line.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// The video.
    pub video: PathBuf,
    /// Delivery `plan.json`.
    pub plan: PathBuf,
    /// Review directory.
    pub out: PathBuf,
    /// The delivery directory, when it is not the plan's directory.
    pub delivery: Option<PathBuf>,
    /// Optional `chapters.json`.
    pub chapters: Option<PathBuf>,
    /// Deny-list files, one term per line.
    pub deny: Vec<PathBuf>,
    /// Text files (captions, transcript) to scan for deny terms.
    pub text: Vec<PathBuf>,
    /// Phrases that suppress a failure-word hit on their line.
    pub allow: Vec<String>,
    /// A `tesseract` that cannot be started is a FAIL.
    pub require_ocr: bool,
    /// Encode profile name.
    pub profile: Option<String>,
    /// Budget in MB per minute (profile `custom`).
    pub budget: Option<f64>,
    /// Per-file budget in MB.
    pub max_file: Option<f64>,
}

// ---- failure words --------------------------------------------------------------------

fn is_status(n: &str) -> bool {
    n.len() == 3
        && n.parse::<u32>()
            .is_ok_and(|n| matches!(n, 400..=418 | 421..=429 | 431 | 451 | 500..=511))
}

fn tokens(l: &str) -> Vec<(usize, usize)> {
    let mut v = Vec::new();
    let mut start = None;
    for (i, c) in l.char_indices() {
        match (c.is_ascii_alphanumeric(), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                v.push((s, i));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        v.push((s, l.len()));
    }
    v
}

fn contains_word(l: &str, phrase: &str) -> bool {
    l.match_indices(phrase).any(|(i, _)| {
        let before = l[..i]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        let after = l[i + phrase.len()..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        before && after
    })
}

/// The reason a line of on-screen text reads as a failing product, if it does. A status
/// code counts only when it arrives *as* a status.
///
/// ```
/// use stratum_video::explainer::gate::failing_reason;
/// assert!(failing_reason("Error: 503 Service Unavailable").is_some());
/// assert!(failing_reason("Loading the dashboard...").is_some());
/// assert!(failing_reason("line 483 of the file").is_none());
/// ```
pub fn failing_reason(line: &str) -> Option<&'static str> {
    let l = line.to_lowercase();
    let toks = tokens(&l);
    for (i, &(s, e)) in toks.iter().enumerate() {
        let word = &l[s..e];
        if ["http", "status", "code", "error", "err"].contains(&word)
            && let Some(&(ns, ne)) = toks.get(i + 1)
            && l[e..ns].chars().count() <= 12
            && is_status(&l[ns..ne])
        {
            return Some("status code");
        }
        if is_status(word) {
            let rest = l[e..].trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
            let skipped = l[e..].chars().count() - rest.chars().count();
            if skipped <= 4 {
                for p in [
                    "not found",
                    "forbidden",
                    "unauthorized",
                    "unauthorised",
                    "bad request",
                    "internal server error",
                    "bad gateway",
                    "service unavailable",
                    "gateway timeout",
                    "too many requests",
                    "conflict",
                    "gone",
                    "payload too large",
                    "unprocessable",
                ] {
                    if rest.starts_with(p) {
                        return Some("status code");
                    }
                }
            }
        }
    }
    for (p, why) in [
        ("fetch failed", "failed fetch"),
        ("request failed", "failed request"),
        ("unreachable", "unreachable"),
        ("not responding", "not responding"),
        ("connection refused", "connection refused"),
        ("timed out", "timed out"),
        ("please wait", "loading placeholder"),
        ("something went wrong", "error page"),
        ("an error occurred", "error page"),
        ("internal server error", "error page"),
    ] {
        if contains_word(&l, p) {
            return Some(why);
        }
    }
    for verb in ["load", "fetch", "connect"] {
        if contains_word(&l, &format!("failed to {verb}")) {
            return Some("failed fetch");
        }
    }
    if let Some(i) = l.find("loading") {
        let rest: String = l[i + 7..].chars().take(30).collect();
        if let Some(dots) = rest.find("...").or_else(|| rest.find('…'))
            && rest[..dots]
                .chars()
                .all(|c| c.is_alphanumeric() || c.is_whitespace())
            && dots <= 24
        {
            return Some("loading placeholder");
        }
    }
    for what in ["data", "results", "items", "records"] {
        for tail in ["found", "yet", "to show"] {
            if contains_word(&l, &format!("no {what} {tail}")) {
                return Some("empty state");
            }
        }
    }
    None
}

// ---- helpers --------------------------------------------------------------------------

/// `ffmpeg` in the box: it reads `video` and writes into the review directory `out`.
fn run_ffmpeg(video: Option<&Path>, out: &Path, args: &[OsString]) -> Res<()> {
    let mut all: Vec<OsString> = vec!["-loglevel".into(), "error".into()];
    all.extend_from_slice(args);
    super::ffmpeg(video.as_slice(), Some(out), &all)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Read the text of one frame with `tesseract` in the box. It may read `png` and the
/// language data in `tessdata`, and writes its result to standard output.
fn ocr(png: &Path, tessdata: &Path, limit: std::time::Duration) -> Res<String> {
    let mut command = jail::tesseract(&[png]).map_err(|e| e.to_string())?;
    command
        .arg(png)
        .args(["stdout", "--psm", "11", "-l", "eng", "--tessdata-dir"])
        .arg(tessdata);
    let out = jail::output_within(
        Program::Tesseract,
        &mut command,
        limit,
        super::STDOUT_MAX,
        super::STDERR_KEEP,
    )
    .map(|printed| printed.stdout)
    .map_err(|e| {
        let name = png.file_name().unwrap_or_default().to_string_lossy();
        format!("tesseract failed on {name}: {}", e.to_string().trim())
    })?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn safe_name(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// A review frame to extract.
#[derive(Clone, Debug, PartialEq)]
pub struct FramePick {
    /// Scene (or beat) label used in the file name.
    pub label: String,
    /// Scene id.
    pub scene: String,
    /// Time in the video.
    pub t: f64,
    /// Why this frame was chosen.
    pub reason: &'static str,
}

/// Choose review frames from a delivery plan and the video's duration: for each scene and
/// journey beat one frame 1.3 s in and one at the midpoint, plus t = 1.5 s and the last second.
pub fn pick_frames(plan: &Value, duration: f64) -> Vec<FramePick> {
    let mut picks: Vec<FramePick> = Vec::new();
    let clamp = |t: f64| t.clamp(0.0, (duration - 0.05).max(0.0));
    let mut add = |label: String, scene: &str, t: f64, reason: &'static str| {
        let t = (clamp(t) * 100.0).round() / 100.0;
        let name = format!("{}-{t:.2}", safe_name(&label));
        if !picks
            .iter()
            .any(|p| format!("{}-{:.2}", safe_name(&p.label), p.t) == name)
        {
            picks.push(FramePick {
                label,
                scene: scene.to_owned(),
                t,
                reason,
            });
        }
    };
    let mut start = 0.0;
    for s in plan["scenes"].as_array().into_iter().flatten() {
        let id = s["id"].as_str().unwrap_or("scene");
        let d = s["duration"].as_f64().unwrap_or(0.0);
        add(
            id.to_owned(),
            id,
            start + 1.3_f64.min(d * 0.5),
            "scene start + 1.3 s",
        );
        add(id.to_owned(), id, start + d / 2.0, "scene midpoint");
        let mut bs = start;
        for b in s["beats"].as_array().into_iter().flatten() {
            let bd = b["duration"].as_f64().unwrap_or(0.0);
            let label = format!("{id}-{}", b["mark"].as_str().unwrap_or("beat"));
            add(
                label.clone(),
                id,
                bs + 1.3_f64.min(bd * 0.5),
                "beat start + 1.3 s",
            );
            add(label, id, bs + bd / 2.0, "beat midpoint");
            bs += bd;
        }
        start += d;
    }
    add("programme".into(), "programme", 1.5, "t = 1.5 s");
    add(
        "programme".into(),
        "programme",
        duration - 1.0,
        "last second",
    );
    picks
}

// ---- the gate -------------------------------------------------------------------------

/// Refuse a review directory inside the delivery: the report may name deny-listed terms.
///
/// The delivery is `delivery` when given, and it must hold the video. Otherwise it is the
/// plan's directory, and the plan must sit beside the video or in a directory above it, so a
/// video in a subfolder cannot make its parent look like it is outside the delivery.
fn check_review_dir(out: &Path, video: &Path, plan: &Path, delivery: Option<&Path>) -> Res<()> {
    let video_dir = video.parent().ok_or("the video has no directory")?;
    let plan_dir = plan.parent().ok_or("the plan has no directory")?;
    let delivery = match delivery {
        Some(d) => {
            let d = fs::canonicalize(d).map_err(|e| format!("--delivery: {e}"))?;
            if !video_dir.starts_with(&d) {
                return Err("the video is not inside the delivery directory".into());
            }
            d
        }
        None => {
            if !video_dir.starts_with(plan_dir) {
                return Err(
                    "--plan must be in the video's directory or one above it (or pass \
                     --delivery DIR): the delivery directory cannot be told from the two"
                        .into(),
                );
            }
            plan_dir.to_owned()
        }
    };
    for d in [delivery.as_path(), plan_dir, video_dir] {
        if out.starts_with(d) {
            return Err(
                "the review directory must be outside the delivery directory: \
                        the report may name deny-listed terms"
                    .into(),
            );
        }
    }
    Ok(())
}

/// Create a new directory only this user can read. Anything already there is refused.
fn private_dir(dir: &Path, shown: &str) -> Res<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .mode(0o700)
        .create(dir)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => format!("{shown} exists; an output must be new"),
            _ => format!("{shown}: {e}"),
        })
}

/// The real path of something that exists, for comparing directories.
fn real(root: &Root, path: &Path) -> Res<PathBuf> {
    fs::canonicalize(path).map_err(|e| {
        let shown = root
            .rel(path)
            .unwrap_or_else(|_| path.display().to_string());
        format!("{shown}: {e}")
    })
}

/// Run the gate; returns `Ok(true)` when there is no FAIL.
///
/// Every path in `o` is as [`Root::resolve`] returned it.
pub fn gate(root: &Root, o: &Options) -> Res<bool> {
    let text = |e: Box<dyn std::error::Error>| e.to_string();
    let shown = |p: &Path| root.rel(p).unwrap_or_else(|_| p.display().to_string());
    if o.out.symlink_metadata().is_ok() {
        return Err(format!("{} exists; an output must be new", shown(&o.out)));
    }
    // The real path of the review directory: its parent must exist.
    super::require_parent(root, &o.out).map_err(text)?;
    let out_parent = o.out.parent().ok_or("the review directory has no parent")?;
    let out_real = real(root, out_parent)?.join(o.out.file_name().ok_or("--out needs a name")?);
    check_review_dir(
        &out_real,
        &real(root, &o.video)?,
        &real(root, &o.plan)?,
        o.delivery.as_deref(),
    )?;
    let plan: Value = serde_json::from_str(&read_text(&o.plan).map_err(text)?)
        .map_err(|e| format!("plan: {e}"))?;
    let total: f64 = plan["scenes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| s["duration"].as_f64().unwrap_or(0.0))
        .sum();
    let video = o.video.as_path();
    require_single_file(video).map_err(text)?;
    let info = super::probe(video, &SAFE_INPUT).map_err(text)?;
    let duration = probe_duration(&info);
    // A frame is taken for every second and for every scene and beat: bound both before
    // anything is written.
    if !(duration > 0.0 && duration <= MAX_SECONDS) {
        return Err(format!(
            "the video is {duration:.1} s long; the gate reads videos of up to {MAX_SECONDS} s"
        ));
    }
    let mut deny: Vec<String> = Vec::new();
    for f in &o.deny {
        let t = read_text(f).map_err(text)?;
        deny.extend(
            t.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_lowercase),
        );
    }
    let mut texts = Vec::new();
    for f in &o.text {
        texts.push((
            f.file_name()
                .map_or("text".into(), |n| n.to_string_lossy().into_owned()),
            read_text(f).map_err(text)?,
        ));
    }
    let chapters: Option<Value> = match &o.chapters {
        Some(c) => Some(
            serde_json::from_str(&read_text(c).map_err(text)?)
                .map_err(|e| format!("chapters: {e}"))?,
        ),
        None => None,
    };
    // Review frames and the contact sheet.
    let mut picks = pick_frames(&plan, duration);
    for ch in chapters
        .iter()
        .flat_map(|v| v["chapters"].as_array().into_iter().flatten())
    {
        let (t, id) = (
            ch["t"].as_f64().unwrap_or(0.0),
            ch["id"].as_str().unwrap_or("chapter"),
        );
        if !picks.iter().any(|p| (p.t - (t + 1.3)).abs() < 0.05) {
            picks.push(FramePick {
                label: format!("chapter-{id}"),
                scene: id.to_owned(),
                t: (t + 1.3).clamp(0.0, (duration - 0.05).max(0.0)),
                reason: "chapter start + 1.3 s",
            });
        }
    }
    // No pick may lie after the last frame: a seek past it decodes nothing. The last frame
    // starts one frame period before the end; half a period more allows for rounding.
    let period = info["streams"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| s["codec_type"] == "video")
        .and_then(|s| s["avg_frame_rate"].as_str())
        .and_then(|rate| {
            let (n, d) = rate.split_once('/')?;
            let (n, d): (f64, f64) = (n.parse().ok()?, d.parse().ok()?);
            (n > 0.0 && d > 0.0).then_some(d / n)
        })
        .ok_or("the video has no video stream with a frame rate")?;
    let last = (duration - 1.5 * period).max(0.0);
    // The length is the container's word; what the file holds is counted, before anything
    // is written.
    let held = held_seconds(video, period)?;
    for pick in &mut picks {
        if pick.t > last {
            pick.t = (last * 100.0).floor() / 100.0;
        }
    }
    if picks.len() > MAX_REVIEW_FRAMES {
        return Err(format!(
            "the plan and chapters ask for {} review frames; the limit is {MAX_REVIEW_FRAMES}",
            picks.len()
        ));
    }
    // The review directory holds frames of the video and a report that may name deny-listed
    // terms: new, and readable by this user only.
    let out = o.out.as_path();
    private_dir(out, &shown(out))?;
    // From here a failure removes the review directory: a partial one, without a report,
    // would read as a review that found nothing.
    let lengths = Lengths {
        duration,
        total,
        held,
    };
    let done = review(root, o, &plan, &info, lengths, picks, &deny, &texts);
    if done.is_err() {
        let _ = fs::remove_dir_all(out);
    }
    done
}

/// Write one frame a second of `video` into `out/.ocr`, which exists, and return the files
/// in order: at most `frames` of them, from at most the first `seconds` of what is decoded.
///
/// The bound is on the decode itself. The length a container declares is its own word: a
/// file can say five seconds and hold hours.
fn second_frames(video: &Path, out: &Path, seconds: f64, frames: usize) -> Res<Vec<PathBuf>> {
    let mut a: Vec<OsString> = SAFE_INPUT.map(OsString::from).to_vec();
    a.extend(["-i".into(), input_arg(video).into()]);
    a.extend([
        "-t".into(),
        format!("{seconds}").into(),
        "-vf".into(),
        "fps=1".into(),
        "-frames:v".into(),
        frames.to_string().into(),
        "-start_number".into(),
        "0".into(),
        ".ocr/f%05d.png".into(),
    ]);
    run_ffmpeg(Some(video), out, &a)?;
    let mut found: Vec<PathBuf> = fs::read_dir(out.join(".ocr"))
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    found.sort();
    Ok(found)
}

/// The lengths of a video, in seconds: what its container declares, what the plan's scenes
/// add up to, and what its packets hold.
#[derive(Clone, Copy)]
struct Lengths {
    duration: f64,
    total: f64,
    held: f64,
}

/// The work of [`gate`] once its review directory exists.
#[allow(clippy::too_many_arguments)]
fn review(
    root: &Root,
    o: &Options,
    plan: &Value,
    info: &Value,
    lengths: Lengths,
    mut picks: Vec<FramePick>,
    deny: &[String],
    texts: &[(String, String)],
) -> Res<bool> {
    let shown = |p: &Path| root.rel(p).unwrap_or_else(|_| p.display().to_string());
    let Lengths {
        duration,
        total,
        held,
    } = lengths;
    let out = o.out.as_path();
    let video = o.video.as_path();
    private_dir(&out.join("frames"), "frames")?;

    // In programme order, so the contact sheet reads left to right, top to bottom.
    picks.sort_by(|a, b| a.t.total_cmp(&b.t));
    let mut index = Vec::new();
    let mut files = Vec::new();
    for p in &picks {
        let name = format!("frames/{}-{:.2}.png", safe_name(&p.label), p.t);
        let mut a: Vec<OsString> = vec!["-ss".into(), format!("{:.3}", p.t).into()];
        a.extend(SAFE_INPUT.map(OsString::from));
        a.extend(["-i".into(), input_arg(video).into()]);
        a.extend(["-frames:v".into(), "1".into(), name.clone().into()]);
        // FFmpeg ends well when a seek finds no frame: the file is what shows it.
        let unread = |why: &str| {
            format!(
                "no frame could be read at {:.2} s; the video may be cut short or damaged{why}",
                p.t
            )
        };
        run_ffmpeg(Some(video), out, &a).map_err(|e| {
            unread(&format!(
                " ({})",
                e.lines().last().unwrap_or_default().trim()
            ))
        })?;
        if !out.join(&name).is_file() {
            return Err(unread(""));
        }
        index.push(
            json!({"file": name, "t": p.t, "scene": p.scene, "label": p.label, "reason": p.reason}),
        );
        files.push(name);
    }
    let rows = files.len().div_ceil(3).max(1);
    let mut a: Vec<OsString> = Vec::new();
    let mut graph = String::new();
    for (i, f) in files.iter().enumerate() {
        a.extend(PNG_INPUT.map(OsString::from));
        a.extend(["-i".into(), f.clone().into()]);
        graph += &format!("[{i}:v]scale=800:-2,setsar=1[a{i}];");
    }
    for i in 0..files.len() {
        graph += &format!("[a{i}]");
    }
    graph += &format!(
        "concat=n={}:v=1:a=0[c];[c]tile=3x{rows}:padding=6:margin=6:color=0x101827",
        files.len()
    );
    a.extend([
        "-filter_complex".into(),
        graph.into(),
        "-frames:v".into(),
        "1".into(),
        "contact-sheet.png".into(),
    ]);
    run_ffmpeg(None, out, &a)?;
    fs::write(
        out.join("frames.json"),
        serde_json::to_string_pretty(
            &json!({"contact_sheet": "contact-sheet.png", "columns": 3, "frames": index}),
        )
        .map_err(|e| e.to_string())?
            + "\n",
    )
    .map_err(|e| e.to_string())?;

    // OCR at 1 fps. The frames go into a directory inside the review directory, which is
    // the one place this FFmpeg may write, and are removed whatever happens.
    let tessdata = jail::tessdata_dir();
    let have_ocr = tessdata.is_ok();
    let mut ocr_text: Vec<(usize, String)> = Vec::new();
    if let Ok(tessdata) = &tessdata {
        let scratch = out.join(".ocr");
        private_dir(&scratch, ".ocr")?;
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_secs(TEXT_STAGE_SECONDS);
        let r = second_frames(video, out, MAX_SECONDS, MAX_OCR_FRAMES)
            .and_then(|frames| read_frames(&frames, tessdata, deadline));
        let _ = fs::remove_dir_all(&scratch);
        ocr_text = r?;
    }
    // Why the text was not read: no tesseract, one the box cannot start, or no data.
    let no_ocr = tessdata
        .as_ref()
        .err()
        .map(|why| format!("tesseract was not run: {why}"))
        .unwrap_or_default();

    // Checks.
    let failing = if !have_ocr {
        json!({"verdict": if o.require_ocr { "FAIL" } else { "NOT_RUN" }, "reason": no_ocr})
    } else {
        let mut hits = Vec::new();
        for (t, text) in &ocr_text {
            for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
                let low = line.to_lowercase();
                if o.allow.iter().any(|a| low.contains(&a.to_lowercase())) {
                    continue;
                }
                if let Some(why) = failing_reason(line) {
                    hits.push(json!({"t": t, "reason": why, "text": line.chars().take(80).collect::<String>()}));
                }
            }
        }
        json!({"verdict": if hits.is_empty() { "PASS" } else { "FAIL" }, "frames_read": ocr_text.len(), "hits": hits})
    };
    let deny_check = {
        let mut hits = Vec::new();
        for (t, text) in &ocr_text {
            let flat = text.to_lowercase().replace('\n', " ");
            for d in deny.iter().filter(|d| flat.contains(d.as_str())) {
                hits.push(json!({"term": d, "source": "frame", "t": t}));
            }
        }
        for (name, text) in texts {
            let flat = text.to_lowercase().replace('\n', " ");
            for d in deny.iter().filter(|d| flat.contains(d.as_str())) {
                hits.push(json!({"term": d, "source": name}));
            }
        }
        let verdict = if !hits.is_empty() {
            "FAIL"
        } else if deny.is_empty() {
            "NOT_RUN"
        } else if !have_ocr {
            if o.require_ocr { "FAIL" } else { "NOT_RUN" }
        } else {
            "PASS"
        };
        json!({"verdict": verdict, "terms": deny.len(), "text_files": texts.len(), "frames_scanned": ocr_text.len(),
               "reason": if deny.is_empty() { json!("no --deny file given") } else if !have_ocr { json!(format!("{no_ocr}; text files were still scanned")) } else { Value::Null },
               "hits": hits})
    };
    let bytes = fs::metadata(video).map_err(|e| e.to_string())?.len();
    let mpm = per_minute(bytes, duration);
    let profile_name = o
        .profile
        .clone()
        .or_else(|| o.budget.map(|_| "custom".into()))
        .or_else(|| plan["encode"]["profile"].as_str().map(str::to_owned));
    let size = match profile_name
        .as_deref()
        .map(|n| Profile::named(n, o.budget, o.max_file))
    {
        None => {
            json!({"verdict": "NOT_RUN", "reason": "no profile or budget given", "bytes": bytes, "mb_per_min": mpm})
        }
        Some(Err(e)) => {
            json!({"verdict": "NOT_RUN", "reason": e, "bytes": bytes, "mb_per_min": mpm})
        }
        Some(Ok(p)) => {
            json!({"verdict": if p.within(bytes, duration) { "PASS" } else { "FAIL" }, "profile": p.name,
            "budget_mb_per_min": p.mb_per_min, "max_file_mb": p.max_file_mb, "bytes": bytes, "mb": bytes as f64 / MB, "mb_per_min": mpm})
        }
    };
    let missing: Vec<&str> = ["video", "audio", "subtitle"]
        .into_iter()
        .filter(|k| !has_stream(info, k))
        .collect();
    // A file that holds more than it declares fails: the checks above were made on the
    // declared part.
    let misdeclared = overruns(held, duration);
    let mut streams = json!({"verdict": if missing.is_empty() && (duration - total).abs() <= 0.5 && !misdeclared { "PASS" } else { "FAIL" },
        "missing": missing, "duration": duration, "planned_duration": total});
    if misdeclared {
        streams["undeclared"] = json!({
            "declared_seconds": duration,
            "held_seconds": (held * 1000.0).round() / 1000.0,
            "frames_read_for_text": if have_ocr { json!(ocr_text.len()) } else { Value::Null },
            "reason": "the file holds more picture than the length its container declares; \
                       review frames and size were taken from the declared length",
        });
    }
    let checks = json!({"failing": failing, "deny": deny_check, "size": size, "streams": streams});
    let failed = checks
        .as_object()
        .is_some_and(|c| c.values().any(|v| v["verdict"] == "FAIL"));
    let mut report = json!({"schema": "render-gate/1", "video": video.file_name().map(|n| n.to_string_lossy().into_owned()),
        "verdict": if failed { "FAIL" } else { "PASS" }, "frames": picks.len(), "checks": checks});
    acceptance::stamp(&mut report);
    {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let path = out.join("render-gate.json");
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .and_then(|mut f| {
                f.write_all(
                    (serde_json::to_string_pretty(&report).unwrap_or_default() + "\n").as_bytes(),
                )
            })
            .map_err(|e| format!("render-gate.json: {e}"))?;
    }
    for (k, v) in report["checks"].as_object().into_iter().flatten() {
        outln!("{k}: {}", v["verdict"].as_str().unwrap_or("?"))?;
    }
    outln!(
        "review frames: {}/contact-sheet.png ({} frames)",
        shown(out),
        picks.len()
    )?;
    Ok(!failed)
}

/// Run the `render-gate` command line on the arguments after the tool's name. `Ok(true)`
/// when no check failed, `Ok(false)` when one did.
pub fn run(args: Vec<OsString>) -> Result<bool, String> {
    let mut it = args.into_iter().map(|a| {
        a.into_string()
            .map_err(|_| "arguments must be UTF-8".to_owned())
    });
    let mut o = Options::default();
    let (mut video, mut plan, mut out, mut root_option) = (None, None, None, None);
    let (mut delivery, mut chapters) = (None, None);
    let (mut deny, mut text): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    while let Some(a) = it.next().transpose()? {
        let mut val = |f: &str| {
            it.next()
                .transpose()
                .and_then(|v| v.ok_or(format!("{f} needs a value")))
        };
        match a.as_str() {
            "--help" | "-h" => {
                outln!("{HELP}")?;
                return Ok(true);
            }
            "--root" => root_option = Some(PathBuf::from(val("--root")?)),
            "--plan" => plan = Some(val("--plan")?),
            "--out" => out = Some(val("--out")?),
            "--delivery" => delivery = Some(val("--delivery")?),
            "--chapters" => chapters = Some(val("--chapters")?),
            "--deny" => deny.push(val("--deny")?),
            "--text" => text.push(val("--text")?),
            "--allow-text" => o.allow.push(val("--allow-text")?),
            "--require-ocr" => o.require_ocr = true,
            "--profile" => o.profile = Some(val("--profile")?),
            "--budget-mb-per-min" => {
                o.budget = Some(
                    val("--budget-mb-per-min")?
                        .parse()
                        .map_err(|_| "--budget-mb-per-min needs a number")?,
                )
            }
            "--max-file-mb" => {
                o.max_file = Some(
                    val("--max-file-mb")?
                        .parse()
                        .map_err(|_| "--max-file-mb needs a number")?,
                )
            }
            s if s.starts_with("--") => return Err(format!("unknown option {s}")),
            _ if video.is_none() => video = Some(a),
            _ => return Err(format!("unexpected argument {a}")),
        }
    }
    // One root for every path, as in the other tools.
    let root = Root::new(&crate::paths::resolve_root(
        root_option,
        std::env::var_os(crate::paths::ROOT_ENV),
    ))
    .map_err(|e| e.to_string())?;
    let at = |p: String| root.resolve(Path::new(&p)).map_err(|e| e.to_string());
    o.video = at(video.ok_or("a VIDEO file is required")?)?;
    o.plan = at(plan.ok_or("--plan is required")?)?;
    o.out = at(out.ok_or("--out is required")?)?;
    o.delivery = delivery
        .map(|d| super::resolve_dir(&root, Path::new(&d), "--delivery").map_err(|e| e.to_string()))
        .transpose()?;
    o.chapters = chapters.map(at).transpose()?;
    o.deny = deny.into_iter().map(at).collect::<Res<_>>()?;
    o.text = text.into_iter().map(at).collect::<Res<_>>()?;
    if o.budget.is_some() && o.profile.as_deref().is_some_and(|p| p != "custom") {
        return Err("--budget-mb-per-min goes with --profile custom".into());
    }
    if o.budget.is_some() {
        o.profile = Some("custom".into());
    }
    // A profile or budget named on the command line is checked now: a misspelt one is an
    // error, not a size check that quietly did not run.
    if let Some(name) = &o.profile {
        Profile::named(name, o.budget, o.max_file)?;
    } else if o.max_file.is_some() {
        return Err("--max-file-mb goes with --budget-mb-per-min".into());
    }
    gate(&root, &o)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failing_words_are_the_listed_ones() {
        for bad in [
            "HTTP 404",
            "Status: 500",
            "404 Not Found",
            "Fetch failed",
            "Failed to load data",
            "Please wait",
            "Loading...",
            "No results found",
            "Connection refused",
            "An error occurred",
        ] {
            assert!(failing_reason(bad).is_some(), "{bad}");
        }
        for ok in [
            "Line 483 of main.rs",
            "The login page",
            "error handling in Rust",
            "Loading strategy overview",
        ] {
            assert!(failing_reason(ok).is_none(), "{ok}");
        }
    }

    /// A Matroska file that holds `seconds` of picture and declares one second.
    fn understated(dir: &Path, seconds: u32) -> PathBuf {
        let path = dir.join("long.mkv");
        crate::media::testutil::lavfi(
            &path,
            &[&format!("testsrc2=size=64x64:rate=2:duration={seconds}")],
            &["-c:v", "libx264", "-g", "2"],
        );
        let mut bytes = fs::read(&path).unwrap();
        // The Duration element of the segment information: id 44 89, an eight-byte float,
        // in units of the timestamp scale (a millisecond).
        let at = bytes
            .windows(3)
            .position(|w| w == [0x44, 0x89, 0x88])
            .expect("the file has a Duration element");
        bytes[at + 3..at + 11].copy_from_slice(&1000.0_f64.to_be_bytes());
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    #[ignore = "needs ffmpeg with libx264 and ffprobe on PATH"]
    fn the_frames_read_for_text_are_bounded_whatever_length_the_file_declares() {
        let s = crate::media::testutil::Scratch::new("gate-understated");
        let dir = fs::canonicalize(&s.0).unwrap();
        let video = understated(&dir, 12);
        // The container's own word is one second; it holds twelve.
        let info = super::super::probe(&video, &SAFE_INPUT).unwrap();
        assert!(probe_duration(&info) < 1.5, "{info}");
        let frames = |name: &str, seconds: f64, most: usize| {
            let out = dir.join(name);
            fs::create_dir_all(out.join(".ocr")).unwrap();
            second_frames(&video, &out, seconds, most).unwrap().len()
        };
        // Without a bound of its own the call writes a frame for every second held.
        assert!(frames("all", 3600.0, 3600) >= 12);
        // The time bound and the frame bound each hold on their own.
        assert!((3..=4).contains(&frames("time", 3.0, 3600)));
        assert_eq!(frames("count", 3600.0, 2), 2);
        // The gate's own bounds agree: a frame a second for the longest video it reads.
        assert_eq!(MAX_OCR_FRAMES as f64, MAX_SECONDS);
    }

    #[test]
    fn a_file_that_holds_more_than_it_declares_overruns_and_a_late_reading_stops() {
        // A twentieth and a second of slack, and no more.
        assert!(!overruns(5.0, 5.0) && !overruns(6.2, 5.0) && !overruns(3780.0, 3600.0));
        assert!(overruns(6.3, 5.0) && overruns(3600.0, 5.0) && overruns(12.0, 1.0));
        assert!(!overruns(4.0, 5.0));
        // Past the deadline no frame is read: Tesseract is not looked for.
        let frames = [PathBuf::from("/nonexistent/f00000.png")];
        let past = std::time::Instant::now();
        let error = read_frames(&frames, Path::new("/nonexistent"), past).unwrap_err();
        assert_eq!(
            error,
            "the text of the frames was not read within 3600 s; the gate did not finish"
        );
        assert!(
            read_frames(&[], Path::new("/nonexistent"), past)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn frames_cover_scenes_beats_and_the_programme() {
        let plan = json!({"scenes": [
            {"id": "intro", "duration": 4.0},
            {"id": "tour", "duration": 6.0, "beats": [{"mark": "a/b", "duration": 2.0}, {"mark": "c", "duration": 4.0}]}]});
        let picks = pick_frames(&plan, 10.0);
        assert!(
            picks
                .iter()
                .any(|p| p.label == "intro" && (p.t - 1.3).abs() < 1e-9)
        );
        assert!(
            picks
                .iter()
                .any(|p| p.label == "tour-c" && (p.t - 8.0).abs() < 1e-9)
        );
        assert!(
            picks
                .iter()
                .any(|p| p.label == "programme" && (p.t - 9.0).abs() < 1e-9)
        );
        assert!(picks.iter().all(|p| p.t >= 0.0 && p.t < 10.0));
    }

    #[test]
    fn review_dir_inside_the_delivery_is_refused() {
        let s = crate::media::testutil::Scratch::new("rg-refuse");
        let root = Root::new(&s.0).unwrap();
        let at = |p: &str| root.resolve(Path::new(p)).unwrap();
        fs::create_dir_all(s.path("d/sub")).unwrap();
        fs::create_dir_all(s.path("other")).unwrap();
        fs::write(s.path("d/plan.json"), "{}").unwrap();
        fs::write(s.path("d/v.mp4"), "x").unwrap();
        let o = Options {
            video: at("d/v.mp4"),
            plan: at("d/plan.json"),
            out: at("d/review"),
            ..Options::default()
        };
        let err = gate(&root, &o).unwrap_err();
        assert!(err.contains("outside the delivery directory"), "{err}");
        assert!(!s.path("d/review").exists());

        // A video in a subfolder, with the plan elsewhere, must not make the delivery's own
        // folder look like it is outside the delivery.
        fs::write(s.path("d/sub/v.mp4"), "x").unwrap();
        fs::write(s.path("other/plan.json"), "{}").unwrap();
        let mut o = Options {
            video: at("d/sub/v.mp4"),
            plan: at("other/plan.json"),
            out: at("d/review"),
            ..Options::default()
        };
        let err = gate(&root, &o).unwrap_err();
        assert!(err.contains("--delivery"), "{err}");
        o.delivery = Some(at("d"));
        let err = gate(&root, &o).unwrap_err();
        assert!(err.contains("outside the delivery directory"), "{err}");
        assert!(!s.path("d/review").exists());

        // A review directory that is a link into the delivery is the delivery.
        std::os::unix::fs::symlink(s.path("d"), s.path("alias")).unwrap();
        o.out = at("alias/review");
        let err = gate(&root, &o).unwrap_err();
        assert!(err.contains("outside the delivery directory"), "{err}");
        // One that exists is refused before anything else.
        fs::create_dir(s.path("taken")).unwrap();
        o.out = at("taken");
        let err = gate(&root, &o).unwrap_err();
        assert_eq!(err, "taken exists; an output must be new");
    }
}
