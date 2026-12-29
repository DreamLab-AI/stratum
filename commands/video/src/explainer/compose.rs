//! `explainer-compose`: validate and render an explainer plan.
//!
//! Title, diagram, image, video and journey scenes are rendered one segment at a time,
//! joined, and encoded once with one programme audio file, captions, chapters, a poster and a
//! receipt. Text reaches ffmpeg only through `drawtext textfile=` with generated file names,
//! so no plan text enters a filter string, and the font is always a file: the plan's
//! `font_file`, else the first of [`compose::SYSTEM_FONTS`] found on the system.
//!
//! Every `ffmpeg` and `ffprobe` call runs in the sandbox of [`crate::jail`]. Each may read
//! the production files named for that call (the one asset of a segment, the mix) and write
//! only into a scratch directory beside the output, where it also stands; the delivery
//! directory is published from there by one rename that replaces nothing.
//!
//! ```text
//! stratum-video explainer-compose validate PLAN [--preview] [--mix F] [--timing F]
//!     [--root DIR] [--freeze-cap S]
//! stratum-video explainer-compose compose PLAN --output NEW_DIR [--preview] [--mix mix.wav]
//!     [--timing timing.json] [--captions-vtt F --captions-srt F] [--profile NAME]
//!     [--budget-mb-per-min N] [--max-file-mb N] [--source-commit HEX [--source-dirty]]
//!     [--root DIR] [--freeze-cap S]
//! ```
use super::camera::{
    BAR, CARD_DELAY, CardSpec, EASE_SECONDS, FrameBounds, Geometry, LINE_HEIGHT, Rect, card_spec,
    place_card,
};
use super::encode::Profile;
use super::plan::{
    Events, Kind, Plan, Res, Scene, Timing, caption_groups, caption_minimum, cue_minimum,
    overlay_lines, overlay_size, safe_margin, safe_margin_y,
};
use super::{AUDIO_INPUT, IMAGE_INPUT, WAV_INPUT, Work, has_stream, probe_duration, read_text};
use crate::{
    acceptance,
    media::{SAFE_INPUT, input_arg, require_single_file},
    paths::{Root, rename_new},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};
use stratum_safe_io::{errln, outln};

/// Default longest freeze of a capture's last frame, in seconds.
pub const FREEZE_CAP: f64 = 1.5;
const PANEL: &str = "0x101827";

/// Largest font file copied into the scratch directory: 32 MiB.
const MAX_FONT_BYTES: u64 = 32 * 1024 * 1024;

/// Most segments (scenes, and beats of journey scenes) one plan may have.
pub const MAX_SEGMENTS: usize = 400;

/// Longest programme one plan may describe: thirty minutes.
pub const MAX_PROGRAMME_SECONDS: f64 = 1800.0;

/// Longest a one-frame check of a picture or a font may run, in seconds.
const CHECK_SECONDS: u64 = 60;

/// Where a system font is looked for when the plan names none.
const FONT_DIRS: [&str; 2] = ["/usr/share/fonts", "/usr/local/share/fonts"];

/// The fonts looked for, in order, in the system font directories when the plan has no `font_file`.
pub const SYSTEM_FONTS: [&str; 4] = [
    "DejaVuSans.ttf",
    "LiberationSans-Regular.ttf",
    "NotoSans-Regular.ttf",
    "FreeSans.ttf",
];

// ---- helpers --------------------------------------------------------------------------

fn text<E: ToString>(error: E) -> String {
    error.to_string()
}

/// `ffmpeg` in the box, standing in `work`, which is the only place it may write.
fn ffmpeg(reads: &[&Path], work: &Path, args: &[OsString]) -> Res<String> {
    super::ffmpeg(reads, Some(work), args).map_err(text)
}

fn probe(path: &Path, input: &[&str]) -> Res<Value> {
    super::probe(path, input).map_err(text)
}

fn os(items: &[&str]) -> Vec<OsString> {
    items.iter().map(OsString::from).collect()
}

/// The input options `kind`, then `-i` and the path in a form that is only a file name.
fn input(path: &Path, kind: &[&str]) -> Vec<OsString> {
    let mut v = os(kind);
    v.push("-i".into());
    v.push(input_arg(path).into());
    v
}

/// Lower-case hex SHA-256 of a file.
pub fn sha256_file(path: &Path) -> Res<String> {
    crate::paths::sha256_file(path).map_err(text)
}

/// The first of [`SYSTEM_FONTS`] found below `dirs`, at most four directories deep.
fn find_font(dirs: &[&Path]) -> Option<PathBuf> {
    fn walk(dir: &Path, depth: u8, found: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() && depth < 4 => walk(&path, depth + 1, found),
                Ok(kind) if kind.is_file() || kind.is_symlink() => found.push(path),
                _ => {}
            }
        }
    }
    let mut files = Vec::new();
    for dir in dirs {
        walk(dir, 0, &mut files);
    }
    files.sort();
    SYSTEM_FONTS.iter().find_map(|name| {
        files
            .iter()
            .find(|path| path.file_name().is_some_and(|n| n == *name) && path.is_file())
            .cloned()
    })
}

/// Whether `head`, the first bytes of a file, begin a font FreeType reads from one file:
/// TrueType (`00 01 00 00` or `true`), OpenType with CFF outlines (`OTTO`) or a collection
/// (`ttcf`).
fn font_signature(head: &[u8]) -> bool {
    [&[0u8, 1, 0, 0][..], b"true", b"OTTO", b"ttcf"]
        .iter()
        .any(|magic| head.starts_with(magic))
}

/// The letter the font must be able to draw: the one [`probe_font`] draws.
const PROBE_LETTER: char = 'a';

/// Refuse a font file that is too large, does not begin as a font, or does not read as one.
///
/// The file is read here, by `skrifa`, whatever FFmpeg would say of it. Its first face
/// (face 0 of a collection) must have a table directory; every table the directory lists
/// must lie inside the file, so one cut short is refused; the tables a renderer cannot do
/// without (`head`, `hhea`, `maxp`, `hmtx`) must read, with units per em in the range the
/// format allows and at least one glyph; the character map must have a glyph
/// for [`PROBE_LETTER`]; and that glyph must have an outline that draws. This does not show
/// that FreeType will load the file; [`probe_font`] asks FFmpeg that.
fn require_font(font: &Path, shown: &str) -> Res<()> {
    use skrifa::{MetadataProvider, instance::Size, raw::TableProvider};
    if fs::metadata(font).map_err(text)?.len() > MAX_FONT_BYTES {
        return Err(format!("the font {shown} is over {MAX_FONT_BYTES} bytes"));
    }
    let bytes = super::read_bounded(font, MAX_FONT_BYTES)
        .map_err(|_| format!("the font {shown} cannot be read as a regular file"))?;
    if !font_signature(&bytes) {
        return Err(format!(
            "{shown} is not a TrueType or OpenType font file (.ttf, .otf or .ttc)"
        ));
    }
    let refuse = |why: &str| format!("the font {shown} cannot be used: {why}");
    let unread = |what: &str, e: &dyn std::fmt::Display| {
        refuse(&format!("it does not parse as a font ({what}: {e})"))
    };
    let face = skrifa::FontRef::from_index(&bytes, 0).map_err(|e| unread("its directory", &e))?;
    let whole =
        face.table_directory().table_records().iter().all(|table| {
            u64::from(table.offset()) + u64::from(table.length()) <= bytes.len() as u64
        });
    if !whole {
        return Err(refuse(
            "a table it lists lies beyond the end of the file; the file is cut short",
        ));
    }
    let head = face.head().map_err(|e| unread("head", &e))?;
    face.hhea().map_err(|e| unread("hhea", &e))?;
    let maxp = face.maxp().map_err(|e| unread("maxp", &e))?;
    face.hmtx().map_err(|e| unread("hmtx", &e))?;
    // Two values FreeType refuses a face for, and FFmpeg then draws with another font.
    if !(16..=16384).contains(&head.units_per_em()) {
        return Err(refuse("its units per em are outside 16 to 16384"));
    }
    if maxp.num_glyphs() == 0 {
        return Err(refuse("it declares no glyphs"));
    }
    let glyph = face
        .charmap()
        .map(PROBE_LETTER)
        .ok_or_else(|| refuse(&format!("it has no glyph for the letter {PROBE_LETTER:?}")))?;
    // A font with a character map and no outlines loads in FreeType and draws nothing.
    let mut strokes = Strokes(0);
    let drawn = face
        .outline_glyphs()
        .get(glyph)
        .is_some_and(|outline| outline.draw(Size::unscaled(), &mut strokes).is_ok());
    if !drawn || strokes.0 == 0 {
        return Err(refuse(&format!(
            "it has no outline for the letter {PROBE_LETTER:?}"
        )));
    }
    Ok(())
}

/// Counts the segments of a glyph's outline.
struct Strokes(u32);

impl skrifa::outline::OutlinePen for Strokes {
    fn move_to(&mut self, _: f32, _: f32) {}
    fn line_to(&mut self, _: f32, _: f32) {
        self.0 += 1;
    }
    fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {
        self.0 += 1;
    }
    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {
        self.0 += 1;
    }
    fn close(&mut self) {}
}

/// The key under which the probe prints the brightest luma of the frame it drew.
const PROBE_KEY: &str = "lavfi.signalstats.YMAX";

/// Read the log of the font probe: `Err` with the reason unless FFmpeg drew something
/// with the file it was given.
///
/// Three things are read. A line of `drawtext` that says `Using "..."`, or any mention of
/// `Fontconfig`, is FFmpeg choosing a font itself; that is FFmpeg 9.0.2's wording and
/// another version may word it otherwise or say nothing. The brightest luma of the frame
/// must be printed, and must be well above the black the letter was drawn on: that does
/// not rest on wording, and fails closed when the line is absent, but it shows only that
/// something was drawn, not with which font.
fn probe_verdict(log: &str) -> Result<(), &'static str> {
    let own_choice = log
        .lines()
        .any(|line| line.contains("drawtext") && line.contains("Using \""));
    if own_choice || log.contains("Fontconfig") {
        return Err("FFmpeg could not load it and chose a font of its own instead");
    }
    let brightest = log
        .lines()
        .filter_map(|line| {
            line.split_once(&format!("{PROBE_KEY}="))?
                .1
                .trim()
                .parse::<u32>()
                .ok()
        })
        .max()
        .ok_or("FFmpeg did not report what it drew, so the font cannot be shown to work")?;
    if brightest < 64 {
        return Err("FFmpeg drew nothing with it");
    }
    Ok(())
}

/// Draw one letter with `work/font.ttf` in the box, and fail unless FFmpeg loaded that file.
///
/// An FFmpeg built with fontconfig answers a font file it cannot load by choosing another
/// font itself, from whatever its libraries' directories hold, and draws with that. It says
/// so only in its verbose log, which is read by [`probe_verdict`]: a receipt must not name
/// a font that was not used. This is the second line; [`require_font`] is the first.
fn probe_font(work: &Path, shown: &str) -> Res<()> {
    let args = os(&[
        "-loglevel",
        "verbose",
        "-f",
        "lavfi",
        "-i",
        "color=c=black:s=64x64:r=1:d=1",
        "-vf",
        &format!(
            "drawtext=fontfile=font.ttf:text={PROBE_LETTER}:fontsize=20:fontcolor=white:x=20:y=20,\
             signalstats,metadata=mode=print:key={PROBE_KEY}"
        ),
        "-frames:v",
        "1",
        "-f",
        "null",
        "-",
    ]);
    let refuse = |why: &str| format!("the font {shown} cannot be used: {why}");
    let said = super::ffmpeg_within(&[], Some(work), &args, super::within(CHECK_SECONDS)).map_err(
        |e| {
            let e = e.to_string();
            if e.contains("was not started") || e.contains("was stopped") {
                e
            } else {
                refuse("FFmpeg could not load it as a font")
            }
        },
    )?;
    probe_verdict(&said).map_err(refuse)
}

/// Decode the first frame of a picture in the box; fail, naming the scene, if FFmpeg cannot.
fn decode_picture(asset: &Path, shown: &str) -> Res<()> {
    let mut args = os(&["-loglevel", "error"]);
    args.extend(input(asset, &IMAGE_INPUT));
    args.extend(os(&["-frames:v", "1", "-f", "null", "-"]));
    super::ffmpeg_within(&[asset], None, &args, super::within(CHECK_SECONDS))
        .map(|_| ())
        .map_err(|e| {
            let e = e.to_string();
            if e.contains("was not started") {
                return e;
            }
            let last = e.lines().last().unwrap_or_default().trim().to_owned();
            format!(
                "{shown}: the picture cannot be decoded; it may be cut short or damaged. \
                 Export it again as PNG or JPEG ({last})"
            )
        })
}

/// The font every `drawtext` uses: `(file, "plan" or "system")`.
fn font_source(plan: &Plan, root: &Root) -> Res<(PathBuf, &'static str)> {
    if let Some(f) = &plan.font_file {
        return Ok((asset_path(root, f)?, "plan"));
    }
    let dirs: Vec<&Path> = FONT_DIRS.iter().map(Path::new).collect();
    find_font(&dirs)
        .map(|path| (path, "system"))
        .ok_or_else(|| {
            format!(
                "no font: set font_file in the plan to a TrueType or OpenType file inside the \
             production root (looked for {} below {})",
                SYSTEM_FONTS.join(", "),
                FONT_DIRS.join(" and ")
            )
        })
}

/// Refuse a still picture that is not one PNG or JPEG file with a matching extension.
fn require_picture(path: &Path, shown: &str) -> Res<()> {
    use std::io::Read;
    let mut head = [0u8; 8];
    let n = stratum_safe_io::open(path)
        .and_then(|mut f| f.read(&mut head))
        .map_err(|e| format!("{shown}: {e}"))?;
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    let ok = match extension.as_deref() {
        Some("png") => head[..n] == *b"\x89PNG\r\n\x1a\n",
        Some("jpg" | "jpeg") => n >= 3 && head[..3] == [0xff, 0xd8, 0xff],
        _ => false,
    };
    if !ok {
        return Err(format!(
            "{shown}: an image scene takes one PNG or JPEG file, named .png, .jpg or .jpeg"
        ));
    }
    Ok(())
}

// ---- assets ---------------------------------------------------------------------------

/// Resolve a plan path under the production root; it must be an existing file inside it.
pub fn asset_path(root: &Root, value: &str) -> Res<PathBuf> {
    if value.trim().is_empty() {
        return Err("asset path must be a non-empty string".into());
    }
    let p = root.resolve(Path::new(value)).map_err(|e| e.to_string())?;
    let canon = fs::canonicalize(&p).map_err(|_| format!("missing asset: {value}"))?;
    if !canon.is_file() {
        return Err(format!("missing asset: {value}"));
    }
    if !canon.starts_with(root.dir()) {
        return Err(format!(
            "asset {value} resolves outside the production root"
        ));
    }
    Ok(canon)
}

fn rel(root: &Root, p: &Path) -> Res<String> {
    root.rel(p).map_err(|e| e.to_string())
}

// ---- timeline -------------------------------------------------------------------------

/// One rendered span: a whole scene, or one journey beat.
#[derive(Clone, Debug)]
pub struct Seg {
    /// Scene index.
    pub scene: usize,
    /// Beat index within a journey scene.
    pub beat: Option<usize>,
    /// Start on the programme timeline (seconds).
    pub start: f64,
    /// Planned duration (seconds).
    pub dur: f64,
    /// Exact frame count (cumulative rounding, so error never accumulates).
    pub frames: u32,
}

/// Lay the plan's scenes and beats on one frame-exact timeline.
pub fn timeline(plan: &Plan) -> Vec<Seg> {
    let fps = f64::from(plan.fps);
    let mut segs = Vec::new();
    let mut t = 0.0;
    let mut done = 0i64;
    let mut push = |scene: usize, beat: Option<usize>, dur: f64, t: &mut f64| {
        let end = (*t + dur) * fps;
        let upto = end.round_ties_even() as i64;
        let frames = (upto - done).max(1);
        done += frames;
        segs.push(Seg {
            scene,
            beat,
            start: *t,
            dur,
            frames: frames as u32,
        });
        *t += dur;
    };
    for (i, s) in plan.scenes.iter().enumerate() {
        if s.kind == Kind::Journey {
            for (j, b) in s.beats.iter().enumerate() {
                push(i, Some(j), b.duration.unwrap_or(0.0), &mut t);
            }
        } else {
            push(i, None, s.duration.unwrap_or(0.0), &mut t);
        }
    }
    segs
}

// ---- validation -----------------------------------------------------------------------

/// A journey beat resolved against its capture: what to cut, how the camera moves and where
/// the card goes.
#[derive(Clone, Debug)]
pub struct BeatPlan {
    /// Capture time the beat starts at.
    pub src_start: f64,
    /// Seconds of capture used.
    pub src_len: f64,
    /// Seconds the last captured frame is held.
    pub freeze: f64,
    /// Camera framing before the ease (canvas pixels).
    pub from: Rect,
    /// Camera framing after the ease.
    pub to: Rect,
    /// Card text and rectangle (frame pixels) and the time it appears.
    pub card: Option<(CardSpec, Rect, f64)>,
}

/// A validated journey scene.
#[derive(Clone, Debug)]
pub struct JourneyPlan {
    /// Capture file.
    pub capture: PathBuf,
    /// Canvas geometry.
    pub geo: Geometry,
    /// One entry per beat.
    pub beats: Vec<BeatPlan>,
}

/// What validation learned about the files.
#[derive(Clone, Debug)]
pub struct Validated {
    /// Canonical repository root.
    pub repo: PathBuf,
    /// Journey scenes by id.
    pub journeys: HashMap<String, JourneyPlan>,
    /// Whether every segment has its own narration audio.
    pub all_audio: bool,
}

/// Frame height of the title band: 19 per cent, rounded down to even.
pub fn band_height(h: u32) -> u32 {
    (f64::from(h) * 0.19) as u32 / 2 * 2
}

fn caption_block(plan: &Plan, scene: &Scene) -> f64 {
    scene.caption.as_ref().map_or(0.0, |c| {
        let n = overlay_lines(plan.width, plan.height, c, "caption").len() as f64;
        n * f64::from(overlay_size(plan.height, "caption")) * 1.3 + 16.0 + 20.0
    })
}

fn avoid_rects(plan: &Plan, scene: &Scene) -> Vec<Rect> {
    let (w, h) = (f64::from(plan.width), f64::from(plan.height));
    let (mx, my) = (
        f64::from(safe_margin(plan.width)),
        f64::from(safe_margin_y(plan.height)),
    );
    let block = caption_block(plan, scene);
    let mut v = Vec::new();
    if block > 0.0 {
        v.push(Rect {
            x: 0.0,
            y: h - block,
            w,
            h: block,
        });
    }
    if let Some(b) = &plan.badge {
        let size = f64::from(overlay_size(plan.height, "badge"));
        let bh = size * 1.25 + 12.0;
        v.push(Rect {
            x: mx,
            y: h - my - block - bh,
            w: b.chars().count() as f64 * size * 0.62 + 12.0,
            h: bh,
        });
    }
    v
}

/// Check the plan against the filesystem. Durations must already be resolved.
pub fn validate(
    plan: &Plan,
    root: &Root,
    delivery: bool,
    mix_given: bool,
    freeze_cap: f64,
) -> Res<Validated> {
    // The repository is the one path of a plan that may lie outside the production root:
    // evidence is confined to it below, and only this program reads it, never FFmpeg.
    let repo = fs::canonicalize(root.dir().join(&plan.repo_root))
        .ok()
        .filter(|p| p.is_dir())
        .ok_or("repo_root must exist")?;
    require_repository(&repo, root)?;
    // What the delivered plan would refuse is refused here, before anything is rendered.
    root_relative_plan(plan, root, "check")?;
    let segments = timeline(plan);
    if segments.len() > MAX_SEGMENTS {
        return Err(format!(
            "the plan has {} scenes and beats; the limit is {MAX_SEGMENTS}",
            segments.len()
        ));
    }
    let programme: f64 = segments.iter().map(|seg| seg.dur).sum();
    if programme > MAX_PROGRAMME_SECONDS {
        return Err(format!(
            "the plan runs {programme:.0} s; the limit is {MAX_PROGRAMME_SECONDS:.0} s. \
             Split it into parts"
        ));
    }
    let (font, _) = font_source(plan, root)?;
    require_font(
        &font,
        &font.file_name().unwrap_or_default().to_string_lossy(),
    )?;
    let mut journeys = HashMap::new();
    let mut all_audio = true;
    for scene in &plan.scenes {
        let id = &scene.id;
        let seconds = scene.duration.unwrap_or(0.0);
        if matches!(scene.kind, Kind::Image | Kind::Video) {
            let named = scene.asset.as_deref().unwrap_or("");
            let asset = asset_path(root, named)?;
            if scene.kind == Kind::Image {
                require_picture(&asset, &format!("{id}: {named}"))?;
                decode_picture(&asset, &format!("{id}: {named}"))?;
            } else {
                require_single_file(&asset).map_err(|e| format!("{id}: {e}"))?;
            }
        }
        for r in &scene.evidence {
            // Evidence is recorded as written, so it is written relative to the repository.
            if Path::new(r).is_absolute() {
                return Err(format!(
                    "{id}: evidence must be a path relative to repo_root, not {r}"
                ));
            }
            let ok = fs::canonicalize(repo.join(r))
                .ok()
                .filter(|t| t.starts_with(&repo) && t.is_file());
            if inside_git(r, ok.as_deref(), &repo) {
                return Err(format!("{id}: evidence must not be inside .git: {r}"));
            }
            if ok.is_none() {
                return Err(format!("{id}: invalid source evidence: {r}"));
            }
        }
        let check_audio = |path: &str, seconds: f64, label: &str| -> Res<()> {
            let info = probe(&asset_path(root, path)?, &AUDIO_INPUT)?;
            if let Err(container) = super::audio_container(&info) {
                return Err(format!(
                    "{label}: narration audio must be one WAV, FLAC, Matroska, WebM or \
                     MP4-family file; ffprobe reads {path} as {container}"
                ));
            }
            if !has_stream(&info, "audio") {
                return Err(format!("{label}: narration file has no audio stream"));
            }
            if probe_duration(&info) > seconds + 0.001 {
                return Err(format!(
                    "{label}: narration exceeds scene duration; retime the scene"
                ));
            }
            Ok(())
        };
        if scene.kind == Kind::Journey {
            for b in &scene.beats {
                let label = format!("{id}/{}", b.mark);
                match &b.audio {
                    Some(a) => check_audio(a, b.duration.unwrap_or(0.0), &label)?,
                    None => {
                        all_audio = false;
                        if delivery && !mix_given {
                            return Err(format!(
                                "{label}: delivery requires narration audio (use --mix, or --preview for silent drafts)"
                            ));
                        }
                    }
                }
                let need = caption_minimum(&b.narration);
                if b.duration.unwrap_or(0.0) + 1e-8 < need {
                    return Err(format!(
                        "{label}: narration captions need at least {need:.2}s for readability; retime the beat"
                    ));
                }
            }
        } else {
            match &scene.audio {
                Some(a) => check_audio(a, seconds, id)?,
                None => {
                    all_audio = false;
                    if delivery && !mix_given {
                        return Err(format!(
                            "{id}: delivery requires narration audio (use --mix, or --preview for silent drafts)"
                        ));
                    }
                }
            }
            let need = caption_minimum(scene.narration.as_deref().unwrap_or(""));
            if seconds + 1e-8 < need {
                return Err(format!(
                    "{id}: narration captions need at least {need:.2}s for readability; retime the scene"
                ));
            }
        }
        if overlay_lines(plan.width, plan.height, &scene.title, "title").len() > 2 {
            return Err(format!("{id}: title exceeds two lines; shorten the title"));
        }
        if let Some(c) = &scene.caption
            && overlay_lines(plan.width, plan.height, c, "caption").len() > 2
        {
            return Err(format!("{id}: on-screen caption must fit two lines"));
        }
        if raw_role(plan, id) == Some("hero")
            && (scene.kind != Kind::Video || scene.generation.is_none())
        {
            return Err(format!(
                "{id}: generated hero needs video plus model, workflow and prompt_id"
            ));
        }
        if let Some(g) = &scene.generation {
            let o = g.as_object();
            let ok = o.is_some_and(|o| {
                ["model", "workflow", "prompt_id"].iter().all(|k| {
                    o.get(*k)
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty())
                })
            });
            if !ok {
                return Err(format!(
                    "{id}: generation needs model, workflow and prompt_id strings"
                ));
            }
            let o = o.unwrap_or(&serde_json::Map::new()).clone();
            asset_path(root, o["workflow"].as_str().unwrap_or(""))?;
            if let Some(r) = o.get("receipt").and_then(Value::as_str) {
                asset_path(root, r)?;
            }
        }
        if scene.kind == Kind::Journey {
            journeys.insert(id.clone(), validate_journey(plan, root, scene, freeze_cap)?);
        }
    }
    if let Some(m) = &plan.music {
        asset_path(root, &m.asset)?;
        if let Some(p) = &m.provenance {
            asset_path(root, p)?;
        }
    }
    Ok(Validated {
        repo,
        journeys,
        all_audio,
    })
}

/// Refuse a repository this tool should not read evidence from.
///
/// Inside the production root any directory will do: every file there is the production's
/// own. Outside it the directory must be a checkout, with a `.git` entry, and never the
/// filesystem root: evidence is hashed into the receipt, and a plan must not be able to
/// name any readable file of the machine as "source".
fn require_repository(repo: &Path, root: &Root) -> Res<()> {
    if repo.parent().is_none() {
        return Err("repo_root must not be the filesystem root".into());
    }
    let inside = fs::canonicalize(root.dir()).is_ok_and(|real| repo.starts_with(real));
    if !inside && !is_checkout(repo) {
        return Err(
            "repo_root lies outside the production root and is not a checkout (its .git must \
             be a directory holding HEAD, or a file beginning \"gitdir:\"): name the top \
             directory of a checkout, or copy the files into the production"
                .into(),
        );
    }
    Ok(())
}

/// Whether `repo` looks like the top of a git checkout: `.git` is a directory that holds a
/// file `HEAD`, or a regular file that begins `gitdir:`, as in a linked work tree or a
/// submodule. An empty `.git` of either kind is not one. Nothing here runs git or asks
/// whether the repository is sound.
fn is_checkout(repo: &Path) -> bool {
    use std::io::Read;
    let git = repo.join(".git");
    let Ok(meta) = git.symlink_metadata() else {
        return false;
    };
    if meta.is_dir() {
        return git
            .join("HEAD")
            .symlink_metadata()
            .is_ok_and(|head| head.is_file());
    }
    if !meta.is_file() {
        return false;
    }
    let mut head = [0u8; 7];
    stratum_safe_io::open(&git)
        .and_then(|mut file| file.read_exact(&mut head))
        .is_ok_and(|()| &head == b"gitdir:")
}

/// Whether an evidence path, as written or as resolved below `repo`, passes through a
/// `.git` entry: the repository's own records are not source to cite.
fn inside_git(written: &str, resolved: Option<&Path>, repo: &Path) -> bool {
    let named = |path: &Path| path.components().any(|part| part.as_os_str() == ".git");
    named(Path::new(written))
        || resolved
            .and_then(|real| real.strip_prefix(repo).ok())
            .is_some_and(named)
}

fn raw_role<'a>(plan: &'a Plan, id: &str) -> Option<&'a str> {
    plan.raw["scenes"]
        .as_array()?
        .iter()
        .find(|s| s["id"] == id)?["role"]
        .as_str()
}

fn validate_journey(plan: &Plan, root: &Root, scene: &Scene, freeze_cap: f64) -> Res<JourneyPlan> {
    let id = &scene.id;
    let capture = asset_path(root, scene.asset.as_deref().unwrap_or(""))?;
    let events_path = asset_path(root, scene.events.as_deref().unwrap_or(""))?;
    let events = Events::parse(&read_text(&events_path).map_err(|e| format!("{id}: {e}"))?)
        .map_err(|e| format!("{id}: {e}"))?;
    require_single_file(&capture).map_err(|e| format!("{id}: {e}"))?;
    let info = probe(&capture, &SAFE_INPUT)?;
    let vs = info["streams"]
        .as_array()
        .and_then(|s| s.iter().find(|s| s["codec_type"] == "video"));
    let (cw, ch) = vs
        .and_then(|s| Some((s["width"].as_u64()? as u32, s["height"].as_u64()? as u32)))
        .ok_or(format!("{id}: capture has no video stream"))?;
    let cap_dur = probe_duration(&info);
    let (sx, sy) = (
        f64::from(cw) / events.viewport.width,
        f64::from(ch) / events.viewport.height,
    );
    if (sx - sy).abs() / sx > 0.01 {
        return Err(format!(
            "{id}: capture {cw}x{ch} does not match the events viewport {}x{}",
            events.viewport.width, events.viewport.height
        ));
    }
    let (w, h) = (plan.width, plan.height);
    let band = band_height(h);
    let geo = Geometry::new(cw, ch, events.viewport.width, w, h - band);
    let bounds = FrameBounds {
        w: f64::from(w),
        h: f64::from(h),
        band: f64::from(band),
        margin_x: f64::from(safe_margin(w)),
        margin_y: f64::from(safe_margin_y(h)),
    };
    let avoid = avoid_rects(plan, scene);
    let mut beats: Vec<BeatPlan> = Vec::new();
    for b in &scene.beats {
        let label = format!("{id}/{}", b.mark);
        let mark = events
            .marks
            .iter()
            .find(|m| m.id == b.mark)
            .ok_or(format!("{label}: the events file has no mark {}", b.mark))?;
        if !(mark.t >= 0.0 && mark.t < cap_dur) || mark.hold <= 0.0 || mark.hold.is_nan() {
            return Err(format!(
                "{label}: mark {} lies outside the capture or has no hold",
                mark.id
            ));
        }
        let hold = mark.hold.min(cap_dur - mark.t);
        let d = b.duration.unwrap_or(0.0);
        let (src_len, freeze) = if hold + 1e-6 >= d {
            (d, 0.0)
        } else if d - hold <= freeze_cap + 1e-6 {
            (hold, d - hold)
        } else {
            let need = (d * 10.0).ceil() / 10.0;
            return Err(format!(
                "{label}: the beat needs {d:.1} s but mark {} holds {hold:.1} s (freeze cap {freeze_cap:.1} s); re-record with hold ≥ {need:.1} s",
                mark.id
            ));
        };
        let target = mark.bbox.as_ref().map(|bx| geo.target(bx));
        if target.is_none() && (b.callout.is_some() || (b.zoom.is_some() && !b.wide)) {
            return Err(format!(
                "{label}: mark {} has no box, which a zoom or callout needs",
                mark.id
            ));
        }
        let to = geo.framing(b.wide, b.zoom, target);
        let from = beats.last().map_or(to, |p| p.to);
        let card = match (&b.callout, target) {
            (Some(c), Some(t)) => {
                let spec = card_spec(w, h, c).map_err(|e| format!("{label}: {e}"))?;
                let rect = place_card(&bounds, &spec, geo.to_frame(&to, band, &t), c.place, &avoid)
                    .map_err(|e| format!("{label}: {e}"))?;
                let at = if from != to {
                    CARD_DELAY.max(EASE_SECONDS)
                } else {
                    CARD_DELAY
                };
                Some((spec, rect, at))
            }
            _ => None,
        };
        beats.push(BeatPlan {
            src_start: mark.t,
            src_len,
            freeze,
            from,
            to,
            card,
        });
    }
    Ok(JourneyPlan {
        capture,
        geo,
        beats,
    })
}

// ---- filters --------------------------------------------------------------------------

struct Texts<'a> {
    work: &'a Path,
    prefix: String,
}

impl Texts<'_> {
    #[allow(clippy::too_many_arguments)]
    fn filter(
        &self,
        name: &str,
        text: &str,
        size: u32,
        color: &str,
        x: &str,
        y: &str,
        extra: &str,
    ) -> Res<String> {
        let file = format!("{}-{name}.txt", self.prefix);
        fs::write(self.work.join(&file), text).map_err(|e| e.to_string())?;
        // The font was copied into the scratch directory under this name.
        Ok(format!(
            "drawtext=fontfile=font.ttf:textfile={file}:expansion=none:fontsize={size}:fontcolor={color}:x={x}:y={y}{extra}"
        ))
    }
}

fn t3(x: f64) -> String {
    let s = format!("{x:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Everything about a segment's picture: input arguments before `-i`, the input itself,
/// the one production file it reads (none for a title or a diagram) and the video filter
/// chain.
struct SegRender {
    pre: Vec<OsString>,
    input: Vec<OsString>,
    reads: Option<PathBuf>,
    filter: String,
}

fn segment_render(
    plan: &Plan,
    val: &Validated,
    root: &Root,
    seg: &Seg,
    idx: usize,
    work: &Path,
) -> Res<SegRender> {
    let scene = &plan.scenes[seg.scene];
    let (w, h, fps) = (plan.width, plan.height, plan.fps);
    let band = band_height(h);
    let region = h - band;
    let texts = Texts {
        work,
        prefix: format!("s{idx:04}"),
    };
    let mut pre: Vec<OsString> = Vec::new();
    let mut reads = None;
    let input_args: Vec<OsString>;
    let mut f: Vec<String> = Vec::new();
    let flat = |f: &mut Vec<String>| {
        f.push(format!(
            "scale={w}:{region}:force_original_aspect_ratio=decrease"
        ));
        f.push(format!(
            "pad={w}:{region}:(ow-iw)/2:(oh-ih)/2:color={PANEL}"
        ));
        f.push("setsar=1".into());
        f.push(format!("fps={fps}"));
    };
    match scene.kind {
        Kind::Title | Kind::Diagram => {
            input_args = os(&[
                "-f",
                "lavfi",
                "-i",
                &format!("color=c={PANEL}:s={w}x{h}:r={fps}"),
            ]);
            flat(&mut f);
        }
        Kind::Image => {
            let asset = asset_path(root, scene.asset.as_deref().unwrap_or(""))?;
            // `-loop` is an option of the image demuxer and goes with its other options.
            input_args = {
                let mut v = os(&["-loop", "1"]);
                v.extend(input(&asset, &IMAGE_INPUT));
                v
            };
            reads = Some(asset);
            flat(&mut f);
            if scene.motion {
                f.push(format!("zoompan=z='min(zoom+0.0005,1.06)':x='iw/2-iw/zoom/2':y='ih/2-ih/zoom/2':d=1:s={w}x{region}:fps={fps}"));
            }
        }
        Kind::Video => {
            let asset = asset_path(root, scene.asset.as_deref().unwrap_or(""))?;
            input_args = input(&asset, &SAFE_INPUT);
            reads = Some(asset);
            flat(&mut f);
            f.push(format!(
                "tpad=stop_mode=clone:stop_duration={}",
                t3(seg.dur)
            ));
        }
        Kind::Journey => {
            let jp = &val.journeys[&scene.id];
            let bp = &jp.beats[seg.beat.unwrap_or(0)];
            pre = vec![
                "-ss".into(),
                t3(bp.src_start).into(),
                "-t".into(),
                t3(bp.src_len).into(),
            ];
            input_args = input(&jp.capture, &SAFE_INPUT);
            reads = Some(jp.capture.clone());
            f.push(format!("fps={fps}"));
            f.push(format!(
                "tpad=stop_mode=clone:stop_duration={}",
                t3(bp.freeze + 0.25)
            ));
            f.push(jp.geo.filter(&bp.from, &bp.to, fps));
        }
    }
    f.push(format!("pad={w}:{h}:0:{band}:color={PANEL}"));
    f.push(format!(
        "drawbox=x=0:y=0:w=iw:h={band}:color={PANEL}@0.8:t=fill"
    ));
    let title = overlay_lines(w, h, &scene.title, "title").join("\n");
    f.push(texts.filter(
        "title",
        &title,
        overlay_size(h, "title"),
        "white",
        "(w-tw)/2",
        &((f64::from(h) * 0.045) as u32).to_string(),
        "",
    )?);
    if scene.kind == Kind::Diagram {
        let (box_w, box_h) = ((f64::from(w) * 0.72) as u32, (f64::from(h) * 0.1) as u32);
        let n = scene.nodes.len();
        for (i, label) in scene.nodes.iter().enumerate() {
            let y = (f64::from(h) * 0.24 + i as f64 * f64::from(h) * 0.145) as u32;
            let start = i as f64 * seg.dur / (n + 1) as f64;
            let enable = format!(":enable='gte(t,{})'", t3(start));
            f.push(format!(
                "drawbox=x={}:y={y}:w={box_w}:h={box_h}:color=0x245579:t=fill{enable}",
                (w - box_w) / 2
            ));
            f.push(texts.filter(
                &format!("node{i}"),
                label,
                12.max((f64::from(h) * 0.035) as u32),
                "white",
                "(w-tw)/2",
                &(y + (f64::from(h) * 0.025) as u32).to_string(),
                &enable,
            )?);
            if i + 1 < n {
                f.push(format!(
                    "drawbox=x={}:y={}:w=4:h={}:color=0x68d9d0:t=fill{enable}",
                    w / 2 - 2,
                    y + box_h,
                    (f64::from(h) * 0.045) as u32
                ));
            }
        }
    }
    if let Some(c) = &scene.caption {
        let text = overlay_lines(w, h, c, "caption").join("\n");
        f.push(texts.filter(
            "caption",
            &text,
            overlay_size(h, "caption"),
            "white",
            "(w-tw)/2",
            "h-th-20",
            ":box=1:boxcolor=black@0.7:boxborderw=8",
        )?);
    }
    if let (Some(b), true) = (
        &plan.badge,
        matches!(scene.kind, Kind::Image | Kind::Video | Kind::Journey),
    ) {
        let lift = caption_block(plan, scene) as u32;
        let y = format!("h-th-{}", safe_margin_y(h) + lift);
        f.push(texts.filter(
            "badge",
            b,
            overlay_size(h, "badge"),
            "white",
            &safe_margin(w).to_string(),
            &y,
            ":box=1:boxcolor=black@0.6:boxborderw=6",
        )?);
    }
    if scene.kind == Kind::Journey {
        let jp = &val.journeys[&scene.id];
        if let Some((spec, r, at)) = &jp.beats[seg.beat.unwrap_or(0)].card {
            let enable = format!(":enable='gte(t,{})'", t3(*at));
            let (x, y) = (r.x.round() as i64, r.y.round() as i64);
            f.push(format!(
                "drawbox=x={x}:y={y}:w={}:h={}:color={PANEL}@0.94:t=fill{enable}",
                r.w as i64, r.h as i64
            ));
            f.push(format!(
                "drawbox=x={x}:y={y}:w={BAR}:h={}:color=0x68d9d0:t=fill{enable}",
                r.h as i64
            ));
            let tx = x + i64::from(spec.pad + BAR);
            let spacing =
                |size: u32| ((LINE_HEIGHT - 1.17) * f64::from(size)).round().max(0.0) as i64;
            f.push(texts.filter(
                "cardt",
                &spec.title.join("\n"),
                spec.title_size,
                "white",
                &tx.to_string(),
                &(y + i64::from(spec.pad)).to_string(),
                &format!(":line_spacing={}{enable}", spacing(spec.title_size)),
            )?);
            if !spec.sub.is_empty() {
                let sy = y
                    + i64::from(spec.pad)
                    + (spec.title.len() as f64 * f64::from(spec.title_size) * LINE_HEIGHT) as i64
                    + i64::from(spec.pad / 2);
                f.push(texts.filter(
                    "cards",
                    &spec.sub.join("\n"),
                    spec.sub_size,
                    "0xcbd5e1",
                    &tx.to_string(),
                    &sy.to_string(),
                    &format!(":line_spacing={}{enable}", spacing(spec.sub_size)),
                )?);
            }
        }
    }
    Ok(SegRender {
        pre,
        input: input_args,
        reads,
        filter: f.join(","),
    })
}

// ---- captions -------------------------------------------------------------------------

fn stamp(seconds: f64, sep: char) -> String {
    let ms = (seconds * 1000.0).round_ties_even() as i64;
    format!(
        "{:02}:{:02}:{:02}{sep}{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

/// Coarse scene-paced cues (not speech alignment), as `(start, end, text)`.
pub fn scene_paced_cues(plan: &Plan, segs: &[Seg]) -> Res<Vec<(f64, f64, String)>> {
    let mut cues = Vec::new();
    for seg in segs {
        let scene = &plan.scenes[seg.scene];
        let text = match seg.beat {
            Some(b) => scene.beats.get(b).map(|beat| &beat.narration),
            None => scene.narration.as_ref(),
        }
        .ok_or_else(|| format!("{}: the scene has no narration", scene.id))?;
        let groups = caption_groups(text);
        let minima: Vec<f64> = groups.iter().map(|g| cue_minimum(g)).collect();
        let slack = (seg.dur - minima.iter().sum::<f64>()).max(0.0);
        let lengths: Vec<f64> = groups.iter().map(|g| g.chars().count() as f64).collect();
        let total: f64 = lengths.iter().sum();
        let mut cursor = seg.start;
        for ((g, m), l) in groups.into_iter().zip(minima).zip(lengths) {
            let span = m + slack * l / total;
            cues.push((cursor, cursor + span, g));
            cursor += span;
        }
    }
    Ok(cues)
}

/// Render cues as SRT (`vtt == false`) or WebVTT.
pub fn render_cues(cues: &[(f64, f64, String)], vtt: bool) -> String {
    let sep = if vtt { '.' } else { ',' };
    let body: Vec<String> = cues
        .iter()
        .enumerate()
        .map(|(i, (a, b, t))| {
            format!(
                "{}\n{} --> {}\n{t}\n",
                i + 1,
                stamp(*a, sep),
                stamp(*b, sep)
            )
        })
        .collect();
    if vtt {
        format!("WEBVTT\n\n{}", body.join("\n"))
    } else {
        body.join("\n")
    }
}

// ---- audio ----------------------------------------------------------------------------

fn integrated_lufs(stderr: &str) -> Option<f64> {
    let after = stderr.rsplit("Integrated loudness:").next()?;
    let line = after.lines().find(|l| l.trim_start().starts_with("I:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// Build the programme track from per-segment audio: placed at the segment offsets with no
/// per-scene normalisation, then one fixed gain to −16 LUFS integrated and a −1.5 dBFS limiter.
fn fallback_programme(
    plan: &Plan,
    segs: &[Seg],
    root: &Root,
    work: &Path,
    video_dur: f64,
) -> Res<(PathBuf, Option<f64>)> {
    let mut list = String::new();
    let mut any = false;
    for (i, seg) in segs.iter().enumerate() {
        let scene = &plan.scenes[seg.scene];
        let audio = match seg.beat {
            Some(b) => scene.beats[b].audio.as_deref(),
            None => scene.audio.as_deref(),
        };
        let name = format!("pa-{i:04}.wav");
        let mut a: Vec<OsString> = Vec::new();
        let mut read = None;
        // Narration files start on the first word; the lead is added here, as the mix does.
        let mut chain = String::from("aresample=48000,aformat=channel_layouts=stereo,");
        match audio {
            Some(p) => {
                any = true;
                let file = asset_path(root, p)?;
                a.extend(input(&file, &AUDIO_INPUT));
                read = Some(file);
                let lead_ms = (plan.audio_lead * 1000.0).round() as u64;
                if lead_ms > 0 {
                    chain += &format!("adelay={lead_ms}:all=1,");
                }
            }
            None => a.extend(os(&["-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo"])),
        }
        chain += "apad";
        // Cut on the sample count of the segment's whole frames, so rounding a duration to
        // the millisecond cannot accumulate into drift across a long programme.
        let samples = u64::from(seg.frames) * 48_000 / u64::from(plan.fps);
        chain += &format!(",atrim=end_sample={samples}");
        a.extend(os(&[
            "-af",
            &chain,
            "-t",
            &t3(seg.dur + 0.01),
            "-c:a",
            "pcm_s16le",
            &name,
        ]));
        ffmpeg(read.as_deref().as_slice(), work, &a)?;
        list += &format!("file '{name}'\n");
    }
    fs::write(work.join("pa.txt"), list).map_err(|e| e.to_string())?;
    let mut c = os(&[
        "-f",
        "concat",
        "-safe",
        "1",
        "-protocol_whitelist",
        "file",
        "-i",
        "pa.txt",
        "-c",
        "copy",
        "pa-raw.wav",
    ]);
    ffmpeg(&[], work, &c)?;
    let mut gain = None;
    let mut filt = String::from("apad");
    if any {
        let mut measure = input(Path::new("pa-raw.wav"), &WAV_INPUT);
        measure.extend(os(&["-af", "ebur128", "-f", "null", "-"]));
        let err = ffmpeg(&[], work, &measure)?;
        if let Some(i) = integrated_lufs(&err).filter(|i| *i > -69.0) {
            gain = Some(-16.0 - i);
            filt = format!(
                "volume={:.3}dB,alimiter=limit=0.8414:level=disabled:attack=5:release=50,apad",
                -16.0 - i
            );
        }
    }
    c = input(Path::new("pa-raw.wav"), &WAV_INPUT);
    c.extend(os(&[
        "-af",
        &filt,
        "-t",
        &t3(video_dur),
        "-ar",
        "48000",
        "-ac",
        "2",
        "-c:a",
        "pcm_s16le",
        "programme.wav",
    ]));
    ffmpeg(&[], work, &c)?;
    Ok((work.join("programme.wav"), gain))
}

// ---- the source commit ----------------------------------------------------------------

/// Check a commit id the caller states: 40 or 64 lower-case hexadecimal digits.
///
/// This program starts no `git`. A repository's own settings can name programs for `git`
/// to run, so the caller reads the commit (`git rev-parse HEAD`, and `git status
/// --porcelain` for local changes) and states it; the receipt says that it was stated.
///
/// ```
/// use stratum_video::explainer::compose::stated_commit;
/// assert!(stated_commit("0940f117e1af5023c81d3a7476dc843af8f66b51").is_ok());
/// assert!(stated_commit("HEAD").is_err());
/// assert!(stated_commit("0940F117E1AF5023C81D3A7476DC843AF8F66B51").is_err());
/// ```
pub fn stated_commit(value: &str) -> Res<String> {
    let hex = value
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !(hex && matches!(value.len(), 40 | 64)) {
        return Err(
            "--source-commit takes a full commit id: 40 or 64 lower-case hexadecimal digits".into(),
        );
    }
    Ok(value.to_owned())
}

// ---- compose --------------------------------------------------------------------------

/// Options of `compose`.
#[derive(Clone, Debug)]
pub struct Options {
    /// Draft: allow missing narration and estimate journey beats.
    pub preview: bool,
    /// Programme mix WAV.
    pub mix: Option<PathBuf>,
    /// `explainer-timing/1` file.
    pub timing: Option<PathBuf>,
    /// Supplied WebVTT.
    pub captions_vtt: Option<PathBuf>,
    /// Supplied SRT.
    pub captions_srt: Option<PathBuf>,
    /// Encode profile.
    pub profile: Option<String>,
    /// Budget for `custom`.
    pub budget: Option<f64>,
    /// Per-file limit for `custom`.
    pub max_file: Option<f64>,
    /// Longest freeze of a capture's last frame.
    pub freeze_cap: f64,
    /// The commit of the repository, as the caller states it ([`stated_commit`]).
    pub source_commit: Option<String>,
    /// Whether the caller states that the work tree had local changes.
    pub source_dirty: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            preview: false,
            mix: None,
            timing: None,
            captions_vtt: None,
            captions_srt: None,
            profile: None,
            budget: None,
            max_file: None,
            freeze_cap: FREEZE_CAP,
            source_commit: None,
            source_dirty: false,
        }
    }
}

/// Read a plan under `root`, apply timing, resolve durations.
///
/// `plan_path` and the paths in `opts` are as [`Root::resolve`] returned them.
pub fn load(plan_path: &Path, opts: &Options) -> Res<Plan> {
    let raw: Value = serde_json::from_str(&read_text(plan_path).map_err(text)?)
        .map_err(|e| format!("plan is not JSON: {e}"))?;
    let mut plan = Plan::parse(&raw)?;
    if let Some(t) = &opts.timing {
        let timing = Timing::parse(&read_text(t).map_err(text)?)?;
        plan.apply_timing(&timing)?;
    }
    plan.resolve_durations(opts.preview)?;
    Ok(plan)
}

fn root_relative_plan(plan: &Plan, root: &Root, profile: &str) -> Res<Value> {
    let mut v = plan.resolved_value();
    let fix = |o: &mut Value, key: &str| -> Res<()> {
        if let Some(s) = o.get(key).and_then(Value::as_str).map(str::to_owned) {
            o[key] = json!(rel(root, &asset_path(root, &s)?)?);
        }
        Ok(())
    };
    fix(&mut v, "font_file")?;
    if let Some(m) = v.get_mut("music").filter(|m| m.is_object()) {
        fix(m, "asset")?;
        fix(m, "provenance")?;
    }
    for s in v["scenes"].as_array_mut().into_iter().flatten() {
        for k in ["asset", "audio", "events"] {
            fix(s, k)?;
        }
        for b in s
            .get_mut("beats")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            fix(b, "audio")?;
        }
        if let Some(g) = s.get_mut("generation").filter(|g| g.is_object()) {
            fix(g, "workflow")?;
            fix(g, "receipt")?;
        }
    }
    // A repository outside the production root is named, never located: the delivered plan
    // carries no host path.
    if let Some(repo) = v
        .get("repo_root")
        .and_then(Value::as_str)
        .map(str::to_owned)
    {
        v["repo_root"] = json!(match root.rel(Path::new(&repo)) {
            Ok(inside) => inside,
            Err(_) if repo == "." => repo,
            Err(_) => format!(
                "external:{}",
                Path::new(&repo)
                    .file_name()
                    .map_or_else(|| "repository".into(), |n| n.to_string_lossy().into_owned())
            ),
        });
    }
    v["encode"] = json!({"profile": profile});
    v["paths_relative_to"] = json!("production root");
    // Only the fields that are paths are held to this: a title may begin with a slash.
    let mut paths: Vec<&Value> = vec![&v["font_file"], &v["music"]["asset"], &v["repo_root"]];
    paths.push(&v["music"]["provenance"]);
    for s in v["scenes"].as_array().into_iter().flatten() {
        paths.extend([&s["asset"], &s["audio"], &s["events"]]);
        paths.extend([&s["generation"]["workflow"], &s["generation"]["receipt"]]);
        paths.extend(s["evidence"].as_array().into_iter().flatten());
        paths.extend(
            s["beats"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|b| &b["audio"]),
        );
    }
    if let Some(leak) = paths
        .iter()
        .filter_map(|p| p.as_str())
        .find(|p| Path::new(p).is_absolute())
    {
        return Err(format!(
            "the delivered plan would record a host path: {leak}"
        ));
    }
    Ok(v)
}

/// Render the plan into the new directory `output`; returns the receipt.
///
/// `plan_path`, `output` and the paths in `opts` are as [`Root::resolve`] returned them.
pub fn compose(root: &Root, plan_path: &Path, output: &Path, opts: &Options) -> Res<Value> {
    let plan = load(plan_path, opts)?;
    let val = validate(
        &plan,
        root,
        !opts.preview,
        opts.mix.is_some(),
        opts.freeze_cap,
    )?;
    let name = opts
        .profile
        .clone()
        .or_else(|| plan.encode_profile.clone())
        .unwrap_or_else(|| "repo-pack".into());
    let profile = Profile::named(&name, opts.budget, opts.max_file)?;
    let shown = root.rel(output).map_err(text)?;
    if output.symlink_metadata().is_ok() {
        return Err(format!("{shown} exists; an output must be new"));
    }
    // The one directory FFmpeg may write to; removed when this function ends.
    let scratch = Work::beside(root, output, "explainer").map_err(text)?;
    let work = scratch.dir.clone();
    let (font, font_from) = font_source(&plan, root)?;
    let font_name = font
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    stratum_safe_io::open(&font)
        .and_then(|mut font| {
            std::io::copy(&mut font, &mut fs::File::create(work.join("font.ttf"))?)
        })
        .map_err(text)?;
    // The copy is what FFmpeg draws with, so it is what is checked and what is recorded.
    require_font(&work.join("font.ttf"), &font_name)?;
    probe_font(&work, &font_name)?;
    let font_sha256 = sha256_file(&work.join("font.ttf"))?;
    let segs = timeline(&plan);
    let fps = plan.fps;
    let mut list = String::new();
    for (i, seg) in segs.iter().enumerate() {
        let r = segment_render(&plan, &val, root, seg, i, &work)?;
        let file = format!("segment-{i:04}.mp4");
        let mut a: Vec<OsString> = os(&[
            "-hide_banner",
            "-loglevel",
            "error",
            "-threads",
            "2",
            "-filter_threads",
            "1",
        ]);
        a.extend(r.pre);
        a.extend(r.input);
        a.extend(os(&[
            "-vf",
            &r.filter,
            "-an",
            "-frames:v",
            &seg.frames.to_string(),
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            "12",
            "-bf",
            "0",
            "-pix_fmt",
            "yuv420p",
            "-video_track_timescale",
            "90000",
            &file,
        ]));
        ffmpeg(r.reads.as_deref().as_slice(), &work, &a)
            .map_err(|e| format!("scene {}: {e}", plan.scenes[seg.scene].id))?;
        list += &format!("file '{file}'\n");
    }
    fs::write(work.join("segments.txt"), list).map_err(|e| e.to_string())?;
    ffmpeg(
        &[],
        &work,
        &os(&[
            "-f",
            "concat",
            "-safe",
            "1",
            "-protocol_whitelist",
            "file",
            "-i",
            "segments.txt",
            "-c",
            "copy",
            "video.mp4",
        ]),
    )?;
    let video_dur = probe_duration(&probe(&work.join("video.mp4"), &SAFE_INPUT)?);
    let planned = plan.total();
    let frames: u32 = segs.iter().map(|s| s.frames).sum();
    // The segments are whole frames, so the video must match their sum to within two frames;
    // against the plan the rounding is at most half a frame per segment.
    let frame = 1.0 / f64::from(fps);
    if (video_dur - f64::from(frames) * frame).abs() > 2.0 * frame
        || (video_dur - planned).abs() > 0.5_f64.min(2.0 * frame + 0.5 * frame * segs.len() as f64)
    {
        return Err("render duration differs from plan".into());
    }
    // Programme audio: one file, muxed once.
    let tol = 0.1_f64.max(0.5 / f64::from(fps)) + 1e-3;
    let (audio_path, audio_source, gain) = if let Some(m) = &opts.mix {
        let info = probe(m, &WAV_INPUT)
            .map_err(|e| format!("--mix must be a WAV file, as programme-mix writes: {e}"))?;
        if !has_stream(&info, "audio") {
            return Err("--mix has no audio stream".into());
        }
        let md = probe_duration(&info);
        if (md - video_dur).abs() > tol {
            return Err(format!(
                "mix is {md:.3} s but the video is {video_dur:.3} s; they must agree within 0.1 s"
            ));
        }
        (m.clone(), "mix", None)
    } else {
        if plan.music.is_some() {
            errln!(
                "note: this plan names a music bed; only programme-mix places it, so the built-in track has none"
            );
        }
        let (p, g) = fallback_programme(&plan, &segs, root, &work, video_dur)?;
        (
            p,
            if val.all_audio {
                "built-in"
            } else {
                "built-in-with-silence"
            },
            g,
        )
    };
    // Captions.
    let cues = scene_paced_cues(&plan, &segs)?;
    let (vtt, srt, caption_timing) = match (&opts.captions_vtt, &opts.captions_srt) {
        (Some(v), Some(s)) => (
            read_text(v).map_err(text)?,
            read_text(s).map_err(text)?,
            "sentence-timed",
        ),
        (None, None) => (
            render_cues(&cues, true),
            render_cues(&cues, false),
            "scene-paced",
        ),
        _ => return Err("supply both --captions-vtt and --captions-srt, or neither".into()),
    };
    fs::write(work.join("captions.vtt"), &vtt).map_err(|e| e.to_string())?;
    fs::write(work.join("captions.srt"), &srt).map_err(|e| e.to_string())?;
    // Encode.
    errln!("{}", profile.describe());
    let outcome = profile.search(video_dur, |crf| {
        let cand = format!("candidate-{crf}.mp4");
        let mut a = os(&["-loglevel", "error"]);
        a.extend(input(Path::new("video.mp4"), &SAFE_INPUT));
        a.extend(input(&audio_path, &WAV_INPUT));
        a.extend(input(
            Path::new("captions.srt"),
            &["-protocol_whitelist", "file", "-format_whitelist", "srt"],
        ));
        a.extend(os(&[
            "-map",
            "0:v:0",
            "-map",
            "1:a:0",
            "-map",
            "2:s:0",
            "-c:v",
            "libx264",
            "-preset",
            "slow",
            "-profile:v",
            "high",
            "-crf",
            &crf.to_string(),
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            &format!("{}k", profile.audio_kbps),
            "-ar",
            "48000",
            "-ac",
            "2",
            "-c:s",
            "mov_text",
            "-metadata:s:s:0",
            "language=eng",
            "-movflags",
            "+faststart",
            &cand,
        ]));
        // The mix is the one production file the encoder reads; the built-in programme
        // track is a file of the scratch directory.
        let mix: Vec<&Path> = opts.mix.iter().map(PathBuf::as_path).collect();
        ffmpeg(&mix, &work, &a)?;
        fs::metadata(work.join(&cand))
            .map(|m| m.len())
            .map_err(|e| e.to_string())
    })?;
    fs::rename(
        work.join(format!("candidate-{}.mp4", outcome.crf)),
        work.join("explainer.mp4"),
    )
    .map_err(|e| e.to_string())?;
    // Poster: never t=0.
    let starts: Vec<f64> = plan
        .scenes
        .iter()
        .enumerate()
        .map(|(i, _)| segs.iter().find(|s| s.scene == i).map_or(0.0, |s| s.start))
        .collect();
    let wanted = plan
        .poster_at
        .unwrap_or_else(|| starts.get(1).copied().unwrap_or(0.0) + 1.6);
    let poster_t = wanted
        .min(video_dur - 0.1)
        .max(0.1_f64.min(video_dur / 2.0));
    ffmpeg(&[], &work, &{
        let mut a = os(&["-loglevel", "error", "-ss", &t3(poster_t)]);
        a.extend(input(Path::new("explainer.mp4"), &SAFE_INPUT));
        a.extend(os(&[
            "-frames:v",
            "1",
            "-vf",
            "scale='min(1280,iw)':-2",
            "-q:v",
            "3",
            "poster.jpg",
        ]));
        a
    })?;
    // Transcript, chapters.
    let body: Vec<String> = plan
        .scenes
        .iter()
        .map(|s| match &s.narration {
            Some(n) => n.clone(),
            None => s
                .beats
                .iter()
                .map(|b| b.narration.as_str())
                .collect::<Vec<_>>()
                .join(" "),
        })
        .collect();
    fs::write(
        work.join("transcript.md"),
        format!(
            "# {}\n\nAudience: {}\n\n{}\n",
            plan.title,
            plan.audience,
            body.join("\n\n")
        ),
    )
    .map_err(|e| e.to_string())?;
    let mut chapters = Vec::new();
    for (i, s) in plan.scenes.iter().enumerate() {
        chapters
            .push(json!({"t": (starts[i] * 100.0).round() / 100.0, "id": s.id, "title": s.title}));
        for seg in segs.iter().filter(|g| g.scene == i && g.beat.is_some()) {
            let b = &s.beats[seg.beat.unwrap_or(0)];
            if let Some(c) = &b.callout {
                chapters.push(json!({"t": (seg.start * 100.0).round() / 100.0, "id": format!("{}/{}", s.id, b.mark), "title": c.title}));
            }
        }
    }
    let final_probe = probe(&work.join("explainer.mp4"), &SAFE_INPUT)?;
    let final_dur = probe_duration(&final_probe);
    fs::write(work.join("chapters.json"), serde_json::to_string_pretty(&json!({"title": plan.title, "duration": final_dur, "video": "explainer.mp4", "poster": "poster.jpg", "chapters": chapters})).map_err(|e| e.to_string())? + "\n").map_err(|e| e.to_string())?;
    // Receipt.
    let mut sources = serde_json::Map::new();
    let mut assets = serde_json::Map::new();
    let mut generation = Vec::new();
    for s in &plan.scenes {
        for r in &s.evidence {
            sources.insert(r.clone(), json!(sha256_file(&val.repo.join(r))?));
        }
        let mut files: Vec<&str> =
            vec![s.asset.as_deref(), s.audio.as_deref(), s.events.as_deref()]
                .into_iter()
                .flatten()
                .collect();
        files.extend(s.beats.iter().filter_map(|b| b.audio.as_deref()));
        for f in files {
            let p = asset_path(root, f)?;
            assets.insert(rel(root, &p)?, json!(sha256_file(&p)?));
        }
        if let Some(g) = s.generation.clone() {
            let mut g = g;
            g["scene_id"] = json!(s.id);
            for field in ["workflow", "receipt"] {
                if let Some(path) = g.get(field).and_then(Value::as_str).map(str::to_owned) {
                    let p = asset_path(root, &path)?;
                    let r = rel(root, &p)?;
                    let h = sha256_file(&p)?;
                    g[field] = json!(r);
                    g[format!("{field}_sha256")] = json!(h);
                    assets.insert(r, json!(h));
                }
            }
            if let Some(a) = &s.asset {
                g["asset_sha256"] = json!(sha256_file(&asset_path(root, a)?)?);
            }
            generation.push(g);
        }
    }
    for f in plan.font_file.iter().chain(
        plan.music
            .iter()
            .flat_map(|m| [&m.asset].into_iter().chain(m.provenance.iter())),
    ) {
        let p = asset_path(root, f)?;
        assets.insert(rel(root, &p)?, json!(sha256_file(&p)?));
    }
    let mut inputs = serde_json::Map::new();
    for (k, p) in [
        ("mix", &opts.mix),
        ("timing", &opts.timing),
        ("captions_vtt", &opts.captions_vtt),
        ("captions_srt", &opts.captions_srt),
    ] {
        if let Some(p) = p {
            inputs.insert(k.into(), json!({"sha256": sha256_file(p)?}));
        }
    }
    let mut probe_json = final_probe.clone();
    if let Some(f) = probe_json["format"].as_object_mut() {
        f.remove("filename");
    }
    let bytes = outcome.bytes;
    let mut receipt = json!({
        "schema": "explainer-receipt/2",
        "status": if opts.preview { "preview" } else { "rendered-needs-editorial-review" },
        "audience": plan.audience,
        "duration": final_dur,
        "planned_duration": planned,
        "probe": probe_json,
        "sources": sources,
        "assets": assets,
        "generation": generation,
        "generation_calls": generation.len(),
        "caption_timing": caption_timing,
        "poster_t": poster_t,
        "audio": {"source": audio_source, "gain_db": gain, "target_lufs": -16.0, "limiter_dbfs": -1.5},
        "inputs": inputs,
        "encode": {
            "profile": profile.name, "budget_mb_per_min": profile.mb_per_min, "max_file_mb": profile.max_file_mb,
            "measured_bytes": bytes, "mb_per_min": outcome.mb_per_min, "final_crf": outcome.crf, "audio_kbps": profile.audio_kbps,
        },
        "video_sha256": sha256_file(&work.join("explainer.mp4"))?,
    });
    // The commit is what the caller stated; this program asked no `git`.
    match &opts.source_commit {
        Some(commit) => {
            receipt["source_commit"] = json!(commit);
            receipt["dirty"] = json!(opts.source_dirty);
            receipt["source_commit_from"] =
                json!("stated by the caller, not read from the repository");
        }
        None => {
            receipt["source_commit"] = Value::Null;
            receipt["source_commit_reason"] = json!("not stated; pass --source-commit");
        }
    }
    receipt["font"] = json!({
        "from": font_from,
        "file": font_name,
        "sha256": font_sha256,
    });
    acceptance::stamp(&mut receipt);
    // The keys of these two maps are the receipt's paths; other strings are the plan's text.
    for map in ["assets", "sources"] {
        if let Some(leak) = receipt[map]
            .as_object()
            .and_then(|o| o.keys().find(|k| Path::new(k).is_absolute()))
        {
            return Err(format!("receipt would record a host path: {leak}"));
        }
    }
    let pretty = |v: &Value| {
        serde_json::to_string_pretty(v)
            .map(|s| s + "\n")
            .map_err(|e| e.to_string())
    };
    fs::write(
        work.join("plan.json"),
        pretty(&root_relative_plan(&plan, root, &profile.name)?)?,
    )
    .map_err(|e| e.to_string())?;
    fs::write(work.join("receipt.json"), pretty(&receipt)?).map_err(|e| e.to_string())?;
    let delivery = work.join("delivery");
    fs::create_dir(&delivery).map_err(|e| e.to_string())?;
    for f in [
        "explainer.mp4",
        "poster.jpg",
        "captions.vtt",
        "captions.srt",
        "transcript.md",
        "chapters.json",
        "plan.json",
        "receipt.json",
    ] {
        fs::rename(work.join(f), delivery.join(f)).map_err(|e| e.to_string())?;
    }
    rename_new(&delivery, output).map_err(text)?;
    errln!(
        "measured: {:.2} MB, {:.2} MB/min at CRF {}",
        bytes as f64 / super::encode::MB,
        outcome.mb_per_min,
        outcome.crf
    );
    Ok(receipt)
}

// ---- CLI ------------------------------------------------------------------------------

const HELP: &str =
    "usage: stratum-video explainer-compose validate PLAN [--preview] [--mix F] [--timing F]
           [--root DIR] [--freeze-cap S]
       stratum-video explainer-compose compose PLAN --output NEW_DIR [--preview]
           [--mix mix.wav] [--timing timing.json] [--captions-vtt F --captions-srt F]
           [--profile master|repo-pack|repo-motion|web|custom] [--budget-mb-per-min N]
           [--max-file-mb N] [--source-commit HEX [--source-dirty]] [--root DIR]
           [--freeze-cap S]

Validate an explainer plan against its files, or render it into NEW_DIR: explainer.mp4,
poster.jpg, captions.vtt, captions.srt, transcript.md, chapters.json, plan.json and
receipt.json. Every path, on the command line and in the plan, is relative to the production
root (--root, else $STRATUM_VIDEO_ROOT, else the working directory) and must stay inside it;
repo_root alone may lie outside, and evidence is confined to it. NEW_DIR must not exist.
A video or capture is one Matroska, WebM, MP4 or QuickTime file; a picture one PNG or JPEG;
narration audio and --mix are WAV. Text is drawn with the plan's font_file, else a system
font. --source-commit records the commit you read from the repository; no git is started.
Needs ffmpeg with libx264, AAC and drawtext, and ffprobe, on PATH; they run only in the
sandbox (Linux 6.12 or newer). Exit: 0, or 1 with the reason.";

/// Run the `explainer-compose` command line on the arguments after the tool's name.
pub fn run(args: Vec<OsString>) -> Result<(), String> {
    let mut it = args.into_iter().map(|a| {
        a.into_string()
            .map_err(|_| "arguments must be UTF-8".to_owned())
    });
    let cmd = it.next().transpose()?.ok_or(HELP)?;
    if cmd == "--help" || cmd == "-h" {
        outln!("{HELP}")?;
        return Ok(());
    }
    let mut o = Options::default();
    let (mut plan, mut output, mut root_option) = (None, None, None);
    let num = |v: Option<Result<String, String>>, f: &str| -> Res<f64> {
        v.transpose()?
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|n| n.is_finite())
            .ok_or(format!("{f} needs a number"))
    };
    while let Some(a) = it.next().transpose()? {
        let mut val = |f: &str| {
            it.next()
                .transpose()
                .and_then(|v| v.ok_or(format!("{f} needs a value")))
        };
        match a.as_str() {
            "--help" | "-h" => {
                outln!("{HELP}")?;
                return Ok(());
            }
            "--preview" => o.preview = true,
            "--output" => output = Some(PathBuf::from(val("--output")?)),
            "--mix" => o.mix = Some(PathBuf::from(val("--mix")?)),
            "--timing" => o.timing = Some(PathBuf::from(val("--timing")?)),
            "--captions-vtt" => o.captions_vtt = Some(PathBuf::from(val("--captions-vtt")?)),
            "--captions-srt" => o.captions_srt = Some(PathBuf::from(val("--captions-srt")?)),
            "--profile" => o.profile = Some(val("--profile")?),
            "--root" => root_option = Some(PathBuf::from(val("--root")?)),
            "--source-commit" => o.source_commit = Some(stated_commit(&val("--source-commit")?)?),
            "--source-dirty" => o.source_dirty = true,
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
            "--freeze-cap" => {
                let v = val("--freeze-cap")?;
                o.freeze_cap = num(Some(Ok(v)), "--freeze-cap")?.max(0.0);
            }
            s if s.starts_with("--") => return Err(format!("unknown option {s}")),
            _ if plan.is_none() => plan = Some(PathBuf::from(a)),
            _ => return Err(format!("unexpected argument {a}")),
        }
    }
    // One root for every path, as in the other tools: `--root`, else `$STRATUM_VIDEO_ROOT`,
    // else the working directory. Each path is resolved against it and may not leave it.
    let root = Root::new(&crate::paths::resolve_root(
        root_option,
        std::env::var_os(crate::paths::ROOT_ENV),
    ))
    .map_err(text)?;
    let at = |p: PathBuf| root.resolve(&p).map_err(text);
    let plan = at(plan.ok_or("a PLAN file is required")?)?;
    let output = output.map(at).transpose()?;
    for path in [
        &mut o.mix,
        &mut o.timing,
        &mut o.captions_vtt,
        &mut o.captions_srt,
    ] {
        *path = path.take().map(at).transpose()?;
    }
    // A mix that is not there is said so here, not by a program that could not open it.
    if let Some(mix) = &o.mix
        && !mix.is_file()
    {
        return Err(format!(
            "missing --mix file: {}",
            root.rel(mix).map_err(text)?
        ));
    }
    if o.source_dirty && o.source_commit.is_none() {
        return Err("--source-dirty goes with --source-commit".into());
    }
    match cmd.as_str() {
        "validate" => {
            let loaded = load(&plan, &o)?;
            validate(&loaded, &root, !o.preview, o.mix.is_some(), o.freeze_cap)?;
            outln!("Manifest and assets valid")?;
            Ok(())
        }
        "compose" => {
            let out = output.ok_or("compose requires --output")?;
            let r = compose(&root, &plan, &out, &o)?;
            outln!(
                "{}",
                json!({"output": root.rel(&out).map_err(text)?, "status": r["status"], "duration": r["duration"]})
            )?;
            Ok(())
        }
        other => Err(format!("unknown command {other}; use validate or compose")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A system font, found the way the compositor finds one.
    fn system_font() -> Option<Vec<u8>> {
        let dirs: Vec<&Path> = FONT_DIRS.iter().map(Path::new).collect();
        find_font(&dirs).and_then(|path| fs::read(path).ok())
    }

    /// The table directory of a single-face font: `(tag, offset, length)` and where the
    /// record's offset field is.
    fn tables(font: &[u8]) -> Vec<([u8; 4], usize, usize, usize)> {
        let count = usize::from(u16::from_be_bytes([font[4], font[5]]));
        let word = |at: usize| u32::from_be_bytes(font[at..at + 4].try_into().unwrap()) as usize;
        (0..count)
            .map(|i| 12 + 16 * i)
            .map(|at| {
                (
                    font[at..at + 4].try_into().unwrap(),
                    word(at + 8),
                    word(at + 12),
                    at + 8,
                )
            })
            .collect()
    }

    #[test]
    fn a_font_is_parsed_before_ffmpeg_sees_it() {
        let Some(good) = system_font() else {
            eprintln!("skipped: none of {SYSTEM_FONTS:?} is below {FONT_DIRS:?}");
            return;
        };
        let s = crate::media::testutil::Scratch::new("compose-parse");
        let check = |name: &str, bytes: &[u8]| {
            fs::write(s.path(name), bytes).unwrap();
            require_font(&s.path(name), name)
        };
        assert_eq!(check("good.ttf", &good), Ok(()));
        // Cut short: the directory is whole and lists tables that are not there.
        for keep in [good.len() / 2, good.len() - 4096, 4096] {
            let error = check("short.ttf", &good[..keep]).unwrap_err();
            assert!(error.contains("cut short"), "{keep}: {error}");
        }
        // A font's signature and noise, and an OpenType signature and zeros.
        let mut noise = good[..4].to_vec();
        noise.extend((0..20_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8));
        let error = check("noise.ttf", &noise).unwrap_err();
        assert!(
            error.starts_with("the font noise.ttf cannot be used: "),
            "{error}"
        );
        let mut zeros = b"OTTO".to_vec();
        zeros.resize(4000, 0);
        let error = check("zeros.otf", &zeros).unwrap_err();
        assert!(
            error.starts_with("the font zeros.otf cannot be used: "),
            "{error}"
        );
        // No character map, and a character map with no outlines behind it: FreeType
        // loads the second and draws nothing.
        for (tag, why) in [
            (b"cmap", "no glyph for the letter"),
            (b"glyf", "no outline for the letter"),
        ] {
            let mut hidden = good.clone();
            let at = (12..12 + 16 * tables(&good).len())
                .step_by(16)
                .find(|&at| &good[at..at + 4] == tag)
                .unwrap();
            hidden[at..at + 4].copy_from_slice(b"zzzz");
            let error = check("hidden.ttf", &hidden).unwrap_err();
            assert!(error.contains(why), "{error}");
        }
        // Values FreeType refuses a face for: no units per em, and no glyphs.
        let field = |tag: &[u8; 4], at: usize| {
            let (_, offset, _, _) = *tables(&good).iter().find(|t| &t.0 == tag).unwrap();
            offset + at
        };
        for (at, why) in [
            (field(b"head", 18), "units per em"),
            (field(b"maxp", 4), "declares no glyphs"),
        ] {
            let mut bad = good.clone();
            bad[at..at + 2].fill(0);
            let error = check("value.ttf", &bad).unwrap_err();
            assert!(error.contains(why), "{error}");
        }
        // A collection of that one face, made here: face 0 is read.
        let mut face = good.clone();
        for (_, offset, _, field) in tables(&good) {
            face[field..field + 4].copy_from_slice(&(offset as u32 + 16).to_be_bytes());
        }
        let mut collection = b"ttcf".to_vec();
        for word in [0x0001_0000u32, 1, 16] {
            collection.extend(word.to_be_bytes());
        }
        collection.extend(&face);
        assert_eq!(check("one.ttc", &collection), Ok(()));
        let cut = &collection[..collection.len() / 2];
        assert!(check("short.ttc", cut).is_err());
        // An OpenType font with CFF outlines, where the system has one.
        fn otf(dir: &Path) -> Option<PathBuf> {
            let mut entries: Vec<PathBuf> = fs::read_dir(dir)
                .ok()?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .collect();
            entries.sort();
            entries.iter().find_map(|path| {
                if path.is_dir() {
                    otf(path)
                } else {
                    (path.extension()? == "otf").then(|| path.clone())
                }
            })
        }
        match FONT_DIRS.iter().find_map(|dir| otf(Path::new(dir))) {
            Some(path) => {
                let bytes = fs::read(&path).unwrap();
                // Not every OpenType font has a Latin letter; one that has must pass.
                let latin = skrifa::FontRef::from_index(&bytes, 0).is_ok_and(|face| {
                    use skrifa::MetadataProvider;
                    face.charmap().map(PROBE_LETTER).is_some()
                });
                if latin {
                    assert_eq!(check("system.otf", &bytes), Ok(()), "{}", path.display());
                } else {
                    eprintln!("skipped: {} has no Latin letter", path.display());
                }
            }
            None => eprintln!("skipped: no .otf file below {FONT_DIRS:?}"),
        }
    }

    /// The second line, on its own: the probe is given a font the first line would refuse
    /// (no units per em), which FreeType will not load and FFmpeg replaces with a font of
    /// its own choosing. The words read are FFmpeg's; this is where a change in them shows.
    #[test]
    #[ignore = "needs ffmpeg with drawtext and fontconfig, and a system font"]
    fn the_probe_stops_a_font_that_ffmpeg_replaces_and_passes_one_it_draws_with() {
        let good = system_font().expect("a system font");
        let s = crate::media::testutil::Scratch::new("compose-probe");
        let work = fs::canonicalize(&s.0).unwrap();
        fs::write(work.join("font.ttf"), &good).unwrap();
        assert_eq!(probe_font(&work, "face.ttf"), Ok(()));
        let (_, head, _, _) = *tables(&good).iter().find(|t| &t.0 == b"head").unwrap();
        let mut bad = good.clone();
        bad[head + 18..head + 20].fill(0);
        fs::write(work.join("font.ttf"), &bad).unwrap();
        assert_eq!(
            probe_font(&work, "face.ttf").unwrap_err(),
            "the font face.ttf cannot be used: FFmpeg could not load it and chose a font of \
             its own instead"
        );
        // A font with its outlines hidden loads and draws nothing: no words say so, and
        // the measure of what was drawn does.
        let mut blank = good.clone();
        let at = (12..12 + 16 * tables(&good).len())
            .step_by(16)
            .find(|&at| &good[at..at + 4] == b"glyf")
            .unwrap();
        blank[at..at + 4].copy_from_slice(b"zzzz");
        fs::write(work.join("font.ttf"), &blank).unwrap();
        assert_eq!(
            probe_font(&work, "face.ttf").unwrap_err(),
            "the font face.ttf cannot be used: FFmpeg drew nothing with it"
        );
    }

    #[test]
    fn the_probe_log_is_read_for_a_choice_of_ffmpegs_own_and_for_drawn_pixels() {
        let drawn = "[Parsed_metadata_2 @ 0x7f18] lavfi.signalstats.YMAX=235\n";
        let shaped = "[Parsed_drawtext_0 @ 0x7f89] shape: script=Latn direction=ltr\n";
        assert_eq!(probe_verdict(&format!("{shaped}{drawn}")), Ok(()));
        // FFmpeg 9.0.2's words for a font it chose itself, even when it then drew.
        let using = "[Parsed_drawtext_0 @ 0x5588] Using \"/usr/share/fonts/x/Some.ttf\"\n";
        let config = "Fontconfig error: Cannot load default config file\n";
        for log in [format!("{using}{drawn}"), format!("{config}{drawn}")] {
            assert_eq!(
                probe_verdict(&log),
                Err("FFmpeg could not load it and chose a font of its own instead")
            );
        }
        // Nothing drawn, and nothing reported: both are refusals.
        let black = "[Parsed_metadata_2 @ 0x7f9e] lavfi.signalstats.YMAX=16\n";
        assert_eq!(probe_verdict(black), Err("FFmpeg drew nothing with it"));
        assert!(
            probe_verdict(shaped)
                .unwrap_err()
                .contains("did not report")
        );
        assert!(probe_verdict("").is_err());
    }

    #[test]
    fn a_font_begins_as_a_font_and_a_repository_outside_the_root_is_a_checkout() {
        for good in [&[0u8, 1, 0, 0, 0, 12][..], b"OTTO\0", b"true\0", b"ttcf\0"] {
            assert!(font_signature(good), "{good:?}");
        }
        for bad in [
            &b"notafont"[..],
            b"",
            b"\0\x01\0",
            b"wOFF",
            b"\x89PNG",
            b"%!PS",
        ] {
            assert!(!font_signature(bad), "{bad:?}");
        }
        let s = crate::media::testutil::Scratch::new("compose-font");
        let font = s.path("bad.ttf");
        fs::write(&font, b"notafont").unwrap();
        let error = require_font(&font, "bad.ttf").unwrap_err();
        assert_eq!(
            error,
            "bad.ttf is not a TrueType or OpenType font file (.ttf, .otf or .ttc)"
        );
        // The first bytes of a font are not a font.
        fs::write(&font, [0u8, 1, 0, 0, 9, 9]).unwrap();
        let error = require_font(&font, "bad.ttf").unwrap_err();
        assert!(
            error.starts_with("the font bad.ttf cannot be used: "),
            "{error}"
        );

        let real = fs::canonicalize(&s.0).unwrap();
        for dir in [
            "production/inside",
            "elsewhere",
            "checkout/.git",
            "empty-dir/.git",
            "empty-file",
            "linked",
            "wrong-file",
            "head-dir/.git/HEAD",
        ] {
            fs::create_dir_all(real.join(dir)).unwrap();
        }
        fs::write(real.join("checkout/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(real.join("empty-file/.git"), "").unwrap();
        fs::write(real.join("wrong-file/.git"), "not a pointer\n").unwrap();
        fs::write(
            real.join("linked/.git"),
            "gitdir: ../checkout/.git/worktrees/x\n",
        )
        .unwrap();
        let root = Root::new(&real.join("production")).unwrap();
        let check = |dir: &str| require_repository(&real.join(dir), &root);
        assert!(check("production").is_ok());
        assert!(check("production/inside").is_ok());
        // A checkout: `.git` holds HEAD, or is a file that points to the repository.
        assert!(check("checkout").is_ok());
        assert!(check("linked").is_ok());
        // No `.git`, an empty one of either kind, a file that points nowhere, and a
        // HEAD that is a directory.
        for not in [
            "elsewhere",
            "empty-dir",
            "empty-file",
            "wrong-file",
            "head-dir",
        ] {
            let error = check(not).unwrap_err();
            assert!(error.contains("is not a checkout"), "{not}: {error}");
        }
        // Evidence may not pass through `.git`, as written or as resolved.
        let repo = real.join("checkout");
        assert!(inside_git(".git/HEAD", None, &repo));
        assert!(inside_git("sub/.git/config", None, &repo));
        assert!(inside_git("./.git/../.git/HEAD", None, &repo));
        assert!(inside_git("alias", Some(&repo.join(".git/HEAD")), &repo));
        assert!(!inside_git(
            "src/main.rs",
            Some(&repo.join("src/main.rs")),
            &repo
        ));
        assert!(!inside_git(".gitignore", None, &repo));
        assert_eq!(
            require_repository(Path::new("/"), &root).unwrap_err(),
            "repo_root must not be the filesystem root"
        );
    }
}
