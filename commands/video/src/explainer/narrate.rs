//! `explainer-narrate`: a recording script, then retiming from reviewed per-sentence WAV
//! takes. Nothing here synthesises speech or contacts a service: the takes are files.
//! Scene length is `max(lead + speech + breathing, lead + caption reading minimum)`, rounded up
//! to a whole frame. Speech is never time-stretched. No program is started.
use super::{
    MAX_TEXT_BYTES, MAX_WAV_BYTES,
    args::{Args, Flag, wants_help},
    captions::{reading_minimum, split_sentences},
    read_bounded,
    timing::{SCHEMA, Segment, Sentence, Timing, round_micro},
    wav::Pcm,
};
use crate::{
    acceptance,
    paths::{Root, rename_new},
};
use generation_cache::sha256_hex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fs,
    path::{Component, Path, PathBuf},
};
use stratum_safe_io::{out, outln};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Longest scene the tool will time, in seconds.
pub const MAX_SCENE_SECONDS: f64 = 300.0;
/// Allowance when rounding a frame count up, so that `2.0 + 0.5` at 24 fps is 60 frames, not 61.
const FRAME_EPSILON: f64 = 1e-6;

// ---- the plan, as far as audio needs it -------------------------------------------------------

#[derive(Debug, Deserialize)]
struct BeatView {
    mark: String,
    narration: Option<String>,
    spoken: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SceneView {
    id: String,
    kind: Option<String>,
    narration: Option<String>,
    spoken: Option<String>,
    #[serde(default)]
    beats: Vec<BeatView>,
}

/// The fields of `plan.json` that the audio tools read. Everything else is ignored here and
/// carried through untouched.
#[derive(Debug, Deserialize)]
pub struct PlanView {
    schema_version: Option<u32>,
    repo_root: Option<String>,
    fps: Option<u32>,
    #[serde(default)]
    scenes: Vec<SceneView>,
    #[serde(default)]
    pronunciations: BTreeMap<String, String>,
}

/// One narration segment of a plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SegmentSpec {
    /// `<scene>` or `<scene>/<mark>`.
    pub id: String,
    /// The scene id.
    pub scene: String,
    /// Written narration.
    pub written: String,
    /// Text for the voice when it differs from the written narration.
    pub spoken: Option<String>,
}

impl SegmentSpec {
    /// File stem for the segment's WAV: the id with `/` replaced by `--`.
    #[must_use]
    pub fn stem(&self) -> String {
        self.id.replace('/', "--")
    }
}

fn plain_id(text: &str, extra_upper: bool) -> bool {
    !text.is_empty()
        && text.chars().all(|c| {
            c.is_ascii_lowercase()
                || c.is_ascii_digit()
                || c == '_'
                || c == '-'
                || (extra_upper && c.is_ascii_uppercase())
        })
}

impl PlanView {
    /// Read and validate a plan file.
    ///
    /// # Errors
    ///
    /// Fails when the file is not a plan the audio tools can time: a schema version other than
    /// 1 or 2, a missing `repo_root`, `fps` outside 1 to 60, no scenes, an unsafe or duplicate
    /// id, a scene without narration, or a journey scene with scene-level narration or no beats.
    pub fn load(path: &Path) -> Result<Self> {
        let bytes =
            read_bounded(path, MAX_TEXT_BYTES).map_err(|e| format!("cannot read plan: {e}"))?;
        let plan: PlanView =
            serde_json::from_slice(&bytes).map_err(|e| format!("plan {}: {e}", path.display()))?;
        plan.check()?;
        Ok(plan)
    }

    fn check(&self) -> Result<()> {
        if !matches!(self.schema_version, Some(1 | 2)) {
            return Err("plan needs schema_version 1 or 2".into());
        }
        if self.repo_root.as_deref().is_none_or(str::is_empty) {
            return Err("plan needs repo_root".into());
        }
        if !self.fps.is_some_and(|f| (1..=60).contains(&f)) {
            return Err("plan needs fps between 1 and 60".into());
        }
        let segments = self.segments().len();
        if segments > super::compose::MAX_SEGMENTS {
            return Err(format!(
                "the plan has {segments} scenes and beats; the limit is {}",
                super::compose::MAX_SEGMENTS
            )
            .into());
        }
        if self.scenes.is_empty() {
            return Err("plan needs scenes".into());
        }
        let mut ids = BTreeSet::new();
        for scene in &self.scenes {
            if !plain_id(&scene.id, false) || !ids.insert(scene.id.as_str()) {
                return Err(format!(
                    "scene IDs must be unique lowercase identifiers: {:?}",
                    scene.id
                )
                .into());
            }
            if scene.kind.as_deref() == Some("journey") {
                if scene.narration.is_some() || scene.spoken.is_some() {
                    return Err(format!(
                        "{}: a journey scene has no scene-level narration; put it on the beats",
                        scene.id
                    )
                    .into());
                }
                if scene.beats.is_empty() {
                    return Err(format!("{}: a journey scene needs beats", scene.id).into());
                }
                let mut marks = BTreeSet::new();
                for beat in &scene.beats {
                    if !plain_id(&beat.mark, true) || !marks.insert(beat.mark.as_str()) {
                        return Err(format!(
                            "{}: beat marks must be unique plain identifiers: {:?}",
                            scene.id, beat.mark
                        )
                        .into());
                    }
                    if beat
                        .narration
                        .as_deref()
                        .is_none_or(|n| n.trim().is_empty())
                    {
                        return Err(
                            format!("{}/{}: narration is required", scene.id, beat.mark).into()
                        );
                    }
                }
            } else if scene
                .narration
                .as_deref()
                .is_none_or(|n| n.trim().is_empty())
            {
                return Err(format!("{}: narration is required", scene.id).into());
            }
        }
        Ok(())
    }

    /// Frames per second.
    #[must_use]
    pub fn fps(&self) -> u32 {
        self.fps.unwrap_or(24)
    }

    /// The narration segments in programme order.
    #[must_use]
    pub fn segments(&self) -> Vec<SegmentSpec> {
        let mut out = Vec::new();
        for scene in &self.scenes {
            if scene.kind.as_deref() == Some("journey") {
                for beat in &scene.beats {
                    out.push(SegmentSpec {
                        id: format!("{}/{}", scene.id, beat.mark),
                        scene: scene.id.clone(),
                        written: beat.narration.clone().unwrap_or_default(),
                        spoken: beat.spoken.clone(),
                    });
                }
            } else {
                out.push(SegmentSpec {
                    id: scene.id.clone(),
                    scene: scene.id.clone(),
                    written: scene.narration.clone().unwrap_or_default(),
                    spoken: scene.spoken.clone(),
                });
            }
        }
        out
    }
}

// ---- spoken text -----------------------------------------------------------------------------

/// If `hay` starts with `key` ignoring case, the number of bytes of `hay` it covers.
fn match_ci(hay: &str, key: &str) -> Option<usize> {
    let mut h = hay.char_indices();
    for k in key.chars() {
        let (_, c) = h.next()?;
        if !c.to_lowercase().eq(k.to_lowercase()) {
            return None;
        }
    }
    Some(h.next().map_or(hay.len(), |(i, _)| i))
}

/// Apply whole-token, case-insensitive pronunciation replacements.
///
/// A key matches only where the characters before and after it are not letters or digits, so
/// `example.org` is replaced in `Visit Example.org.` but not inside `xexample.orgx`. Longer
/// keys win over shorter ones at the same position.
///
/// ```
/// use std::collections::BTreeMap;
/// use stratum_video::explainer::narrate::apply_pronunciations;
/// let map = BTreeMap::from([("example.org".to_owned(), "example dot org".to_owned())]);
/// assert_eq!(apply_pronunciations("Visit Example.org.", &map), "Visit example dot org.");
/// assert_eq!(apply_pronunciations("xexample.org", &map), "xexample.org");
/// ```
#[must_use]
pub fn apply_pronunciations(text: &str, map: &BTreeMap<String, String>) -> String {
    let mut keys: Vec<(&String, &String)> = map.iter().filter(|(k, _)| !k.is_empty()).collect();
    keys.sort_by_key(|(k, _)| std::cmp::Reverse(k.chars().count()));
    let mut out = String::with_capacity(text.len());
    let mut previous: Option<char> = None;
    let mut index = 0;
    while index < text.len() {
        let rest = &text[index..];
        let boundary_before = previous.is_none_or(|c| !c.is_alphanumeric());
        let hit = boundary_before
            .then(|| {
                keys.iter().find_map(|(key, value)| {
                    let len = match_ci(rest, key)?;
                    rest[len..]
                        .chars()
                        .next()
                        .is_none_or(|c| !c.is_alphanumeric())
                        .then_some((len, value))
                })
            })
            .flatten();
        if let Some((len, value)) = hit {
            out.push_str(value);
            previous = value.chars().last();
            index += len;
        } else {
            let Some(c) = rest.chars().next() else {
                break;
            };
            out.push(c);
            previous = Some(c);
            index += c.len_utf8();
        }
    }
    out
}

/// The text to record for each written sentence of a segment.
///
/// With a `spoken` override its sentence count must equal the written one; otherwise the
/// pronunciation map is applied to each written sentence (written text is split first, so a
/// replacement can never change where sentences end).
///
/// # Errors
///
/// Fails naming the segment when the override has a different sentence count.
pub fn spoken_sentences(
    spec: &SegmentSpec,
    written: &[String],
    pronunciations: &BTreeMap<String, String>,
) -> Result<Vec<String>> {
    match &spec.spoken {
        Some(spoken) => {
            let sentences = split_sentences(spoken);
            if sentences.len() != written.len() {
                return Err(format!(
                    "{}: `spoken` has {} sentences but the written narration has {}; they must match",
                    spec.id,
                    sentences.len(),
                    written.len()
                )
                .into());
            }
            Ok(sentences)
        }
        None => Ok(written
            .iter()
            .map(|s| apply_pronunciations(s, pronunciations))
            .collect()),
    }
}

// ---- timing ----------------------------------------------------------------------------------

/// Whole frames needed for a segment: `max(lead + speech + breathing, lead + reading floor)`
/// rounded up.
#[must_use]
pub fn retime_frames(speech: f64, written: &str, fps: u32, lead: f64, breathing: f64) -> u64 {
    let seconds = (lead + speech + breathing).max(lead + reading_minimum(written));
    (seconds * f64::from(fps) - FRAME_EPSILON).ceil().max(1.0) as u64
}

/// Segment length in seconds on the frame grid. See [`retime_frames`].
///
/// ```
/// use stratum_video::explainer::narrate::retime;
/// // A short line still gets the one-second reading floor of its caption.
/// assert_eq!(retime(2.1, "A short line.", 24, 0.0, 0.3), 58.0 / 24.0);
/// assert!(retime(0.1, &"A complex explanation takes time to read. ".repeat(10), 24, 0.0, 0.3) >= 15.0);
/// ```
#[must_use]
pub fn retime(speech: f64, written: &str, fps: u32, lead: f64, breathing: f64) -> f64 {
    retime_frames(speech, written, fps, lead, breathing) as f64 / f64::from(fps)
}

// ---- options and the run ---------------------------------------------------------------------

/// Settings for one narration run.
#[derive(Clone, Debug)]
pub struct Options {
    /// Plan file, relative to the production root.
    pub plan: PathBuf,
    /// New output directory, relative to the production root.
    pub output: PathBuf,

    /// Directory containing reviewed WAV files.
    pub takes: PathBuf,
    /// Silence after the last sentence of a segment, in seconds.
    pub breathing: f64,
    /// Silence before the first sentence of a segment, in seconds.
    pub lead: f64,
    /// Silence between sentences, in seconds.
    pub sentence_gap: f64,
}

impl Options {
    /// Options with the documented defaults.
    #[must_use]
    pub fn new(plan: PathBuf, output: PathBuf) -> Self {
        Self {
            plan,
            output,
            takes: "takes".into(),
            breathing: 0.3,
            lead: 0.3,
            sentence_gap: 0.25,
        }
    }

    fn validate(&self) -> Result<()> {
        for (name, value, max) in [
            ("--breathing", self.breathing, 3.0),
            ("--lead", self.lead, 3.0),
            ("--sentence-gap", self.sentence_gap, 2.0),
        ] {
            if !(value.is_finite() && (0.0..=max).contains(&value)) {
                return Err(format!("{name} must be between 0 and {max} seconds").into());
            }
        }
        Ok(())
    }
}

/// What a run produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// Root-relative path of the retimed plan.
    pub plan: String,
}

/// Lexically resolve `.` and `..` without touching the file system.
fn normalise(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Normalise a plan path (relative to `plan_dir`, which is the production root) to a
/// root-relative one.
///
/// With `allow_outside` a path that leaves the root is kept as an absolute path instead of
/// being refused. Only `repo_root` is read that way: the repository being explained is
/// rarely inside the production. Every other path, the font included, must stay inside.
fn rebase(root: &Root, plan_dir: &Path, text: &str, allow_outside: bool) -> Result<String> {
    let path = Path::new(text);
    let absolute = normalise(&if path.is_absolute() {
        path.to_path_buf()
    } else {
        plan_dir.join(path)
    });
    match absolute.strip_prefix(root.dir()) {
        Ok(relative) if !relative.as_os_str().is_empty() => {
            Ok(relative.to_string_lossy().replace('\\', "/"))
        }
        Ok(_) if allow_outside => Ok(".".into()),
        _ if allow_outside => Ok(absolute.to_string_lossy().into_owned()),
        _ => Err(format!("plan path {text:?} lies outside the production root").into()),
    }
}

fn rebase_field(
    root: &Root,
    plan_dir: &Path,
    object: &mut Value,
    key: &str,
    allow_outside: bool,
) -> Result<()> {
    if let Some(text) = object.get(key).and_then(Value::as_str).map(str::to_owned) {
        object[key] = json!(rebase(root, plan_dir, &text, allow_outside)?);
    }
    Ok(())
}

fn silence(rate: u32, seconds: f64) -> usize {
    (f64::from(rate) * seconds).round() as usize
}

struct SegmentResult {
    spec: SegmentSpec,
    sentences: Vec<(String, f64, f64)>,
    speech_seconds: f64,
    audio_sha256: String,
    takes: Vec<Value>,
}

/// Produce a script with separate display and spoken text and stable filenames.
fn script(plan: &PlanView) -> Result<Value> {
    let mut sentences = Vec::new();
    for spec in plan.segments() {
        let written = split_sentences(&spec.written);
        let spoken = spoken_sentences(&spec, &written, &plan.pronunciations)?;
        for (text, say) in written.iter().zip(spoken) {
            sentences.push(json!({"segment":spec.id,"text":text,"spoken":say,
                "file":format!("{}.wav",sha256_hex(say.as_bytes()))}));
        }
    }
    Ok(json!({"schema":"stratum-video-script/1","sentences":sentences}))
}

/// Read one take: a regular file inside the production root, bounded before it is parsed.
/// A take that is a link out of the root is refused by [`Root::resolve`].
fn take(root: &Root, dir: &Path, name: &str) -> Result<(Pcm, String)> {
    let path = root.resolve(&dir.join(name))?;
    let bytes = read_bounded(&path, MAX_WAV_BYTES)?;
    let pcm = Pcm::parse(&bytes)?;
    if !(8000..=96000).contains(&pcm.rate) || pcm.peak() == 0 || pcm.seconds() > MAX_SCENE_SECONDS {
        return Err("silent, overlong or unsupported sample rate".into());
    }
    Ok((pcm, sha256_hex(&bytes)))
}

/// Assemble reviewed takes and publish the retimed plan atomically.
///
/// # Errors
/// Rejects invalid plans, missing or invalid audio and existing destinations.
pub fn run(root: &Root, options: &Options, log: &mut dyn std::io::Write) -> Result<Outcome> {
    options.validate()?;
    let plan_path = root.resolve(&options.plan)?;
    let output = root.resolve(&options.output)?;
    if output.symlink_metadata().is_ok() {
        return Err(format!("{} exists; an output must be new", options.output.display()).into());
    }
    let plan_text =
        read_bounded(&plan_path, MAX_TEXT_BYTES).map_err(|e| format!("cannot read plan: {e}"))?;
    let plan: PlanView = serde_json::from_slice(&plan_text)
        .map_err(|e| format!("plan {}: {e}", options.plan.display()))?;
    plan.check()?;
    let mut result: Value = serde_json::from_slice(&plan_text)?;
    // One rule in every tool: a path in a plan is relative to the production root.
    let plan_dir = root.dir().to_path_buf();
    let specs = plan.segments();
    let fps = plan.fps();
    // Each segment writes `<stem>.wav`; two ids must never share one (`a--b/c` and `a/b--c`).
    let mut stems = BTreeSet::new();
    for spec in &specs {
        if !stems.insert(spec.stem()) {
            return Err(format!(
                "segment {} would write the same audio file as another segment ({}.wav); \
                 rename the scene or the mark",
                spec.id,
                spec.stem()
            )
            .into());
        }
    }

    let dir = super::resolve_dir(root, &options.takes, "--takes")?;
    let mut rate = 0;
    // Built beside the output and removed on any failure; published by one rename.
    let staging = super::Work::beside(root, &output, "narration")?;

    let mut results: Vec<SegmentResult> = Vec::new();
    for spec in &specs {
        let written = split_sentences(&spec.written);
        let spoken = spoken_sentences(spec, &written, &plan.pronunciations)?;
        let mut samples: Vec<i16> = Vec::new();
        let mut sentences = Vec::new();

        let mut takes = Vec::new();
        for (index, (text, say)) in written.iter().zip(&spoken).enumerate() {
            let name = format!("{}.wav", sha256_hex(say.as_bytes()));
            let (pcm, digest) = take(root, &dir, &name)
                .map_err(|e| format!("{} sentence {} ({name}): {e}", spec.id, index + 1))?;
            if rate != 0 && rate != pcm.rate {
                return Err("mixed sample rates".into());
            }
            rate = pcm.rate;
            let gap = if samples.is_empty() {
                0
            } else {
                silence(rate, options.sentence_gap)
            };
            if samples.len() + gap + pcm.samples.len() > rate as usize * MAX_SCENE_SECONDS as usize
            {
                return Err(format!("{} exceeds {MAX_SCENE_SECONDS} seconds", spec.id).into());
            }
            takes.push(json!({"file": name, "sha256": digest}));
            samples.resize(samples.len() + gap, 0);
            let start = samples.len() as f64 / f64::from(rate);
            samples.extend_from_slice(&pcm.samples);
            sentences.push((text.clone(), start, samples.len() as f64 / f64::from(rate)));
        }
        let joined = Pcm { rate, samples };
        let wav = joined.to_wav();
        fs::write(staging.dir.join(format!("{}.wav", spec.stem())), &wav)?;
        writeln!(
            log,
            "{}: {} sentences, {:.2} s of speech",
            spec.id,
            written.len(),
            joined.seconds()
        )?;
        results.push(SegmentResult {
            spec: spec.clone(),
            sentences,
            speech_seconds: joined.seconds(),
            audio_sha256: sha256_hex(&wav),
            takes,
        });
    }

    // Retime and lay the segments on the programme clock.
    let mut segments: Vec<Segment> = Vec::new();
    let mut durations: BTreeMap<String, f64> = BTreeMap::new();
    let mut scene_totals: BTreeMap<String, f64> = BTreeMap::new();
    let mut clock = 0.0_f64;
    for r in &results {
        let duration = retime(
            r.speech_seconds,
            &r.spec.written,
            fps,
            options.lead,
            options.breathing,
        );
        durations.insert(r.spec.id.clone(), duration);
        let total = scene_totals.entry(r.spec.scene.clone()).or_default();
        *total += duration;
        if *total > MAX_SCENE_SECONDS {
            return Err(format!(
                "{}: narration exceeds {MAX_SCENE_SECONDS} seconds; split the scene",
                r.spec.scene
            )
            .into());
        }
        let audio = root.rel(&output.join(format!("{}.wav", r.spec.stem())))?;
        segments.push(Segment {
            id: r.spec.id.clone(),
            scene: r.spec.scene.clone(),
            start: round_micro(clock),
            duration: round_micro(duration),
            audio,
            audio_sha256: r.audio_sha256.clone(),
            sentences: r
                .sentences
                .iter()
                .map(|(text, start, end)| Sentence {
                    text: text.clone(),
                    start: round_micro(clock + options.lead + start),
                    end: round_micro(clock + options.lead + end),
                })
                .collect(),
        });
        clock += duration;
    }
    let timing = Timing {
        schema: SCHEMA.into(),
        lead: options.lead,
        segments,
    };
    timing.validate()?;

    // The retimed plan: durations and audio paths in, paths made root-relative. It carries
    // the lead, so a compositor without the timing file still places speech where the mix does.
    result["audio_lead"] = json!(options.lead);
    rebase_field(root, &plan_dir, &mut result, "repo_root", true)?;
    rebase_field(root, &plan_dir, &mut result, "font_file", false)?;
    if result.get("music").is_some_and(Value::is_object) {
        rebase_field(root, &plan_dir, &mut result["music"], "asset", false)?;
        rebase_field(root, &plan_dir, &mut result["music"], "provenance", false)?;
    }
    let scenes = result["scenes"]
        .as_array_mut()
        .ok_or("plan scenes must be an array")?;
    for scene in scenes {
        rebase_field(root, &plan_dir, scene, "asset", false)?;
        rebase_field(root, &plan_dir, scene, "events", false)?;
        if scene.get("generation").is_some_and(Value::is_object) {
            rebase_field(root, &plan_dir, &mut scene["generation"], "workflow", false)?;
            rebase_field(root, &plan_dir, &mut scene["generation"], "receipt", false)?;
        }
        let id = scene["id"].as_str().unwrap_or_default().to_owned();
        if scene["kind"] == "journey" {
            let mut sum = 0.0;
            for beat in scene["beats"].as_array_mut().into_iter().flatten() {
                let key = format!("{id}/{}", beat["mark"].as_str().unwrap_or_default());
                let duration = *durations
                    .get(&key)
                    .ok_or_else(|| format!("{key}: no narration was assembled for this beat"))?;
                beat["duration"] = json!(round_micro(duration));
                beat["audio"] =
                    json!(root.rel(&output.join(format!("{}.wav", key.replace('/', "--"))))?);
                sum += duration;
            }
            scene["duration"] = json!(round_micro(sum));
        } else {
            let duration = *durations
                .get(&id)
                .ok_or_else(|| format!("{id}: no narration was assembled for this scene"))?;
            scene["duration"] = json!(round_micro(duration));
            scene["audio"] = json!(root.rel(&output.join(format!("{id}.wav")))?);
        }
    }

    // Receipt.
    let mut receipt = json!({
        "schema": "stratum-video-takes/1",
        "sample_rate": rate,
        "speed": 1.0,
        "lead": options.lead,
        "breathing": options.breathing,
        "sentence_gap": options.sentence_gap,
        "fps": fps,
        "segments": results.iter().zip(&timing.segments).map(|(r, t)| json!({
            "id": r.spec.id,
            "speech_seconds": round_micro(r.speech_seconds),
            "segment_seconds": t.duration,
            "audio": t.audio,
            "audio_sha256": r.audio_sha256,
            "sentences": r.takes,
        })).collect::<Vec<_>>(),
    });
    acceptance::stamp(&mut receipt);

    fs::write(
        staging.dir.join("plan.json"),
        serde_json::to_vec_pretty(&result)?,
    )?;
    fs::write(
        staging.dir.join("timing.json"),
        serde_json::to_vec_pretty(&timing)?,
    )?;
    fs::write(
        staging.dir.join("narration-receipt.json"),
        serde_json::to_vec_pretty(&receipt)?,
    )?;
    rename_new(&staging.dir, &output)?;
    Ok(Outcome {
        plan: root.rel(&output.join("plan.json"))?,
    })
}

/// Usage text of `explainer-narrate`.
pub const USAGE: &str = "\
usage: stratum-video explainer-narrate [--root DIR] --plan PLAN.json [--output NEW_DIR]
         [--takes takes] [--breathing 0.3] [--lead 0.3] [--sentence-gap 0.25]

Without --output: print a recording script (stratum-video-script/1) as JSON, one entry per
sentence with the text to show, the text to say and the file name the take must have, which
is the SHA-256 of the text to say. With --output: join the reviewed takes of each segment,
size every scene to its speech and write NEW_DIR/{plan.json,timing.json,
narration-receipt.json,<segment>.wav}; NEW_DIR must not exist.
A take is one mono 16-bit PCM WAV, all at one sample rate from 8 to 96 kHz, at most 60 MB.
Paths are relative to the production root: --root, else $STRATUM_VIDEO_ROOT, else the working
directory. No speech is synthesised and no program is started.
Exit: 0, or 1 with the reason.
";

/// Run the `explainer-narrate` command line.
///
/// # Errors
///
/// As [`run`], plus argument errors.
pub fn run_cli(raw: Vec<std::ffi::OsString>) -> Result<()> {
    use crate::paths::take_root_option;
    if wants_help(&raw) {
        out!("{USAGE}")?;
        return Ok(());
    }
    let mut raw = raw;
    let root = Root::new(&take_root_option(&mut raw)?)?;
    let args = Args::parse(
        raw,
        &[
            Flag::Single("--plan"),
            Flag::Single("--output"),
            Flag::Single("--takes"),
            Flag::Single("--breathing"),
            Flag::Single("--lead"),
            Flag::Single("--sentence-gap"),
        ],
    )?;

    if args.get("--output").is_none() {
        if ["--takes", "--lead", "--breathing", "--sentence-gap"]
            .iter()
            .any(|flag| args.get(flag).is_some())
        {
            return Err("assembly options require --output".into());
        }
        let path = root.resolve(Path::new(args.require("--plan")?))?;
        outln!(
            "{}",
            serde_json::to_string_pretty(&script(&PlanView::load(&path)?)?)?
        )?;
        return Ok(());
    }
    let mut options = Options::new(
        PathBuf::from(args.require("--plan")?),
        PathBuf::from(args.require("--output")?),
    );

    if let Some(dir) = args.get("--takes") {
        options.takes = dir.into();
    }
    options.breathing = args.number("--breathing")?.unwrap_or(options.breathing);
    options.lead = args.number("--lead")?.unwrap_or(options.lead);
    options.sentence_gap = args
        .number("--sentence-gap")?
        .unwrap_or(options.sentence_gap);

    let outcome = run(&root, &options, &mut std::io::stdout())?;
    outln!("{}", outcome.plan)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn retime_keeps_its_first_figures_with_lead_zero() {
        assert_eq!(retime(2.1, "A short line.", 24, 0.0, 0.3), 58.0 / 24.0);
        let seconds = retime(
            0.1,
            &"A complex explanation takes time to read.".repeat(10),
            24,
            0.0,
            0.3,
        );
        assert!(seconds >= 15.0);
        assert!((seconds * 24.0 - (seconds * 24.0).round()).abs() < 1e-9);
    }

    #[test]
    fn frame_rounding_ignores_float_noise_but_never_rounds_down() {
        // 2.0 + 0.5 at 24 fps is exactly 60 frames; naive ceil of 60.00000000000001 would give 61.
        assert_eq!(retime_frames(2.0, "Hi.", 24, 0.0, 0.5), 60);
        assert_eq!(retime_frames(2.0, "Hi.", 24, 0.0, 0.52), 61);
        assert_eq!(
            retime_frames(0.0, "Hi.", 30, 0.0, 0.0),
            30,
            "the one-second caption floor applies"
        );
    }

    #[test]
    fn the_lead_counts_towards_the_segment_length() {
        let with_lead = retime(3.0, "A line.", 24, 0.3, 0.3);
        assert!((3.6..3.7).contains(&with_lead));
    }

    #[test]
    fn pronunciations_are_whole_token_and_case_insensitive() {
        let m = map(&[("example.org", "example dot org"), ("ui", "you eye")]);
        assert_eq!(
            apply_pronunciations("Visit Example.ORG.", &m),
            "Visit example dot org."
        );
        assert_eq!(
            apply_pronunciations("(example.org) works", &m),
            "(example dot org) works"
        );
        assert_eq!(
            apply_pronunciations("The UI is built. Quick, fluid.", &m),
            "The you eye is built. Quick, fluid."
        );
        assert_eq!(
            apply_pronunciations("xexample.org and example.orgx", &m),
            "xexample.org and example.orgx"
        );
        assert_eq!(
            apply_pronunciations("Ünïcode ok, ui!", &m),
            "Ünïcode ok, you eye!"
        );
    }

    #[test]
    fn a_longer_key_wins_and_replacements_are_not_rescanned() {
        let m = map(&[("a", "b"), ("a b", "c a")]);
        assert_eq!(apply_pronunciations("a b a", &m), "c a b");
    }

    #[test]
    fn sentences_are_split_before_pronunciations_are_applied() {
        let spec = SegmentSpec {
            id: "s".into(),
            scene: "s".into(),
            written: "Go to example.org. Then stop.".into(),
            spoken: None,
        };
        let written = split_sentences(&spec.written);
        let spoken =
            spoken_sentences(&spec, &written, &map(&[("example.org", "example dot org")])).unwrap();
        assert_eq!(spoken, ["Go to example dot org.", "Then stop."]);
    }

    #[test]
    fn a_spoken_override_must_have_the_same_sentence_count_and_names_the_segment() {
        let spec = SegmentSpec {
            id: "tour/ch1".into(),
            scene: "tour".into(),
            written: "One. Two.".into(),
            spoken: Some("One and two.".into()),
        };
        let e = spoken_sentences(&spec, &split_sentences(&spec.written), &BTreeMap::new())
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("tour/ch1") && e.contains("1 sentences") && e.contains("has 2"),
            "{e}"
        );
        let ok = SegmentSpec {
            spoken: Some("Won. Too.".into()),
            ..spec
        };
        assert_eq!(
            spoken_sentences(&ok, &split_sentences(&ok.written), &BTreeMap::new()).unwrap(),
            ["Won.", "Too."]
        );
    }

    #[test]
    fn options_reject_out_of_range_gaps() {
        let mut o = Options::new("p.json".into(), "out".into());
        assert!(o.validate().is_ok());
        o.sentence_gap = -0.1;
        assert!(o.validate().is_err());
        o.sentence_gap = 0.25;
        o.breathing = f64::NAN;
        assert!(o.validate().is_err());
    }

    fn view(json: &Value) -> Result<PlanView> {
        let plan: PlanView = serde_json::from_value(json.clone())?;
        plan.check()?;
        Ok(plan)
    }

    #[test]
    fn the_plan_view_accepts_v1_and_v2_and_enumerates_segments() {
        let plan = view(&json!({
            "schema_version": 2, "repo_root": ".", "fps": 24, "width": 1280, "unknown": [1],
            "scenes": [
                {"id": "intro", "kind": "title", "narration": "Hello."},
                {"id": "tour", "kind": "journey", "beats": [
                    {"mark": "ch1", "narration": "Opens."}, {"mark": "ch1-result", "narration": "Books."}]}
            ]
        }))
        .unwrap();
        let ids: Vec<String> = plan.segments().into_iter().map(|s| s.id).collect();
        assert_eq!(ids, ["intro", "tour/ch1", "tour/ch1-result"]);
        assert_eq!(plan.segments()[1].stem(), "tour--ch1");
    }

    #[test]
    fn the_plan_view_refuses_bad_plans_and_journey_mistakes() {
        let base = |scenes: Value| json!({"schema_version": 1, "repo_root": ".", "fps": 24, "scenes": scenes});
        for scenes in [
            json!(["intro"]),
            json!([{"id": "../bad", "narration": "Hello"}]),
            json!([{"id": "a", "narration": "x"}, {"id": "a", "narration": "y"}]),
            json!([{"id": "a"}]),
            json!([{"id": "t", "kind": "journey", "narration": "no", "beats": [{"mark": "m", "narration": "x"}]}]),
            json!([{"id": "t", "kind": "journey", "beats": []}]),
            json!([{"id": "t", "kind": "journey", "beats": [{"mark": "m", "narration": "x"}, {"mark": "m", "narration": "y"}]}]),
        ] {
            assert!(view(&base(scenes.clone())).is_err(), "{scenes}");
        }
        assert!(view(&json!({"schema_version": 3, "repo_root": ".", "fps": 24, "scenes": [{"id":"a","narration":"x"}]})).is_err());
        assert!(view(&json!({"schema_version": 1, "repo_root": ".", "fps": 61, "scenes": [{"id":"a","narration":"x"}]})).is_err());
    }

    #[test]
    fn rebase_is_lexical_and_root_confined() {
        let s = crate::media::testutil::Scratch::new("rebase");
        let root = Root::new(&s.0).unwrap();
        let plan_dir = root.dir().join("plans");
        assert_eq!(
            rebase(&root, &plan_dir, "../assets/a.png", false).unwrap(),
            "assets/a.png"
        );
        assert_eq!(
            rebase(&root, &plan_dir, "a.png", false).unwrap(),
            "plans/a.png"
        );
        assert!(rebase(&root, &plan_dir, "../../escape.png", false).is_err());
        assert_eq!(rebase(&root, &plan_dir, "..", true).unwrap(), ".");
        assert_eq!(
            rebase(&root, &plan_dir, "../../repo", true).unwrap(),
            root.dir().parent().unwrap().join("repo").to_string_lossy()
        );
    }
}
