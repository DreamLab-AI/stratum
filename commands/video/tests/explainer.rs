//! The five walkthrough tools end to end, on media the tests generate.
//!
//! What needs no program always runs: the recording script, the assembly of
//! takes, the captions and every refusal that comes before FFmpeg. The rest
//! is ignored without FFmpeg and the sandbox, and the tests that read text
//! out of frames also need a `tesseract` the sandbox can start.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use stratum_video::explainer::wav::Pcm;

const VIDEO: &str = env!("CARGO_BIN_EXE_stratum-video");

/// A directory removed when the test ends, as its real path.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("stratum-explainer-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(fs::canonicalize(dir).unwrap())
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
    fn write(&self, name: &str, text: &str) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    fn json(&self, name: &str) -> Value {
        serde_json::from_slice(&fs::read(self.path(name)).unwrap()).unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn command(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(VIDEO);
    command
        .args(args)
        .current_dir(dir)
        .env_remove("STRATUM_VIDEO_ROOT");
    command
}

fn run(dir: &Path, args: &[&str]) -> Output {
    command(dir, args).output().unwrap()
}

/// Run with a `PATH` that holds no program at all.
fn run_alone(dir: &Path, args: &[&str]) -> Output {
    let empty = dir.join(".no-programs");
    fs::create_dir_all(&empty).unwrap();
    let out = command(dir, args).env("PATH", &empty).output().unwrap();
    fs::remove_dir(&empty).unwrap();
    out
}

fn code(out: &Output) -> i32 {
    out.status.code().unwrap()
}

fn said(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// The names in `dir`, sorted: used to show that nothing was left behind.
fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// A three-scene plan with a journey scene, a pronunciation and no durations.
fn audio_plan(with_bed: bool) -> Value {
    let mut plan = json!({
        "schema_version": 2, "repo_root": "repo", "fps": 24, "width": 1280, "height": 720,
        "pronunciations": {"example.org": "example dot org"},
        "scenes": [
            {"id": "intro", "kind": "title", "title": "Hello",
             "narration": "Welcome to example.org today. This tour is short."},
            {"id": "tour", "kind": "journey", "title": "Booking", "asset": "assets/capture.mp4",
             "beats": [
                {"mark": "ch1", "narration": "The page opens on today's slots."},
                {"mark": "ch1-result", "narration": "One click books the slot, and the confirmation arrives by email within a minute. Nothing else is needed."}
             ]},
            {"id": "outro", "kind": "title", "narration": "That is all."}
        ]
    });
    if with_bed {
        plan["music"] = json!({"asset": "audio/bed.wav", "bed_lufs": -38});
    }
    plan
}

fn write_audio_plan(s: &Scratch, with_bed: bool) {
    fs::create_dir_all(s.path("repo")).unwrap();
    s.write("plan.json", &audio_plan(with_bed).to_string());
}

fn script(dir: &Path) -> Value {
    let out = run(dir, &["explainer-narrate", "--plan", "plan.json"]);
    assert_eq!(code(&out), 0, "{}", said(&out));
    serde_json::from_slice(&out.stdout).unwrap()
}

/// A tone for every sentence of the script, as the take a reader would record.
fn record_takes(dir: &Path) {
    fs::create_dir_all(dir.join("takes")).unwrap();
    let sentences = script(dir)["sentences"].as_array().unwrap().clone();
    for (call, row) in sentences.iter().enumerate() {
        let words = row["spoken"].as_str().unwrap().split_whitespace().count() as f64;
        let seconds = 0.45 + 0.28 * words;
        let hz = 180.0 + call as f64 * 7.0;
        let samples = (0..(24_000.0 * seconds) as usize)
            .map(|i| ((i as f64 / 24_000.0 * hz * std::f64::consts::TAU).sin() * 9000.0) as i16)
            .collect();
        let wav = Pcm {
            rate: 24_000,
            samples,
        }
        .to_wav();
        fs::write(dir.join("takes").join(row["file"].as_str().unwrap()), wav).unwrap();
    }
}

fn assemble(dir: &Path, output: &str, extra: &[&str]) -> Output {
    let mut args = vec![
        "explainer-narrate",
        "--plan",
        "plan.json",
        "--output",
        output,
    ];
    args.extend_from_slice(extra);
    run(dir, &args)
}

#[test]
fn a_recording_script_names_each_take_by_the_hash_of_what_is_said() {
    let s = Scratch::new("script");
    write_audio_plan(&s, false);
    let list = script(&s.0);
    assert_eq!(list["schema"], "stratum-video-script/1");
    let rows = list["sentences"].as_array().unwrap();
    assert_eq!(rows.len(), 6);
    // The written text is shown; the pronunciation is what is said and hashed.
    assert_eq!(rows[0]["segment"], "intro");
    assert_eq!(rows[0]["text"], "Welcome to example.org today.");
    assert_eq!(rows[0]["spoken"], "Welcome to example dot org today.");
    assert_eq!(
        rows[0]["file"],
        format!("{}.wav", sha(b"Welcome to example dot org today."))
    );
    assert_eq!(rows[2]["segment"], "tour/ch1");
    // The script needs no program and writes nothing.
    let alone = run_alone(&s.0, &["explainer-narrate", "--plan", "plan.json"]);
    assert_eq!(code(&alone), 0, "{}", said(&alone));
    assert_eq!(listing(&s.0), ["plan.json", "repo"]);
    // Assembly options without --output are a mistake, not ignored.
    let out = run(
        &s.0,
        &["explainer-narrate", "--plan", "plan.json", "--takes", "t"],
    );
    assert_eq!(code(&out), 1);
    assert!(said(&out).contains("assembly options require --output"));
    // A spoken override must keep the sentence count.
    let mut plan = audio_plan(false);
    plan["scenes"][2]["spoken"] = json!("That is all. Truly.");
    s.write("plan.json", &plan.to_string());
    let out = run(&s.0, &["explainer-narrate", "--plan", "plan.json"]);
    assert_eq!(code(&out), 1);
    assert!(said(&out).contains("explainer-narrate: outro: `spoken` has 2 sentences"));
}

#[test]
fn reviewed_takes_are_joined_and_the_plan_retimed_without_starting_a_program() {
    let s = Scratch::new("takes");
    write_audio_plan(&s, false);
    // No take yet: the first missing file is named, and nothing is left.
    let out = assemble(&s.0, "out", &[]);
    assert_eq!(code(&out), 1);
    assert!(said(&out).contains("intro sentence 1"), "{}", said(&out));
    record_takes(&s.0);
    let first = script(&s.0)["sentences"][0]["file"]
        .as_str()
        .unwrap()
        .to_owned();
    // Nothing synthesises, stretches or calls out: such options do not exist.
    for extra in [
        ["--endpoint", "http://invalid"],
        ["--speed", "1.2"],
        ["--provider", "cloud"],
    ] {
        let out = assemble(&s.0, "out", &extra);
        assert_eq!(code(&out), 1, "{extra:?}");
    }
    // A silent take, and a take at another sample rate, are refused.
    let path = s.path("takes").join(&first);
    let good = fs::read(&path).unwrap();
    for (rate, value) in [(24_000, 0), (16_000, 100)] {
        let wav = Pcm {
            rate,
            samples: vec![value; 24_000],
        }
        .to_wav();
        fs::write(&path, wav).unwrap();
        assert_eq!(code(&assemble(&s.0, "out", &[])), 1);
        assert!(!s.path("out").exists());
    }
    fs::write(&path, &good).unwrap();
    assert_eq!(listing(&s.0), ["plan.json", "repo", "takes"]);

    // With no program on PATH at all the assembly still runs.
    let out = run_alone(
        &s.0,
        &[
            "explainer-narrate",
            "--plan",
            "plan.json",
            "--output",
            "out",
        ],
    );
    assert_eq!(code(&out), 0, "{}", said(&out));
    assert!(said(&out).ends_with("out/plan.json\n"), "{}", said(&out));
    assert_eq!(
        listing(&s.path("out")),
        [
            "intro.wav",
            "narration-receipt.json",
            "outro.wav",
            "plan.json",
            "timing.json",
            "tour--ch1-result.wav",
            "tour--ch1.wav"
        ]
    );
    assert_eq!(listing(&s.0), ["out", "plan.json", "repo", "takes"]);
    let receipt = s.json("out/narration-receipt.json");
    assert_eq!(receipt["schema"], "stratum-video-takes/1");
    assert_eq!(receipt["segments"][0]["sentences"][0]["sha256"], sha(&good));
    assert_eq!(receipt["provisional"], true);
    assert_eq!(receipt["acceptance"], "editorial");
    // Every scene is sized to its speech on the frame grid, and the timing
    // file places each sentence after the lead.
    let plan = s.json("out/plan.json");
    let timing = s.json("out/timing.json");
    assert_eq!(timing["schema"], "explainer-timing/1");
    assert_eq!(timing["segments"][0]["sentences"][0]["start"], 0.3);
    assert_eq!(plan["scenes"][0]["audio"], "out/intro.wav");
    assert_eq!(
        plan["scenes"][1]["beats"][1]["audio"],
        "out/tour--ch1-result.wav"
    );
    assert_eq!(plan["audio_lead"], 0.3);
    let mut clock = 0.0;
    for segment in timing["segments"].as_array().unwrap() {
        assert!((segment["start"].as_f64().unwrap() - clock).abs() < 1e-5);
        let duration = segment["duration"].as_f64().unwrap();
        assert!(
            ((duration * 24.0).round() - duration * 24.0).abs() < 1e-4,
            "{duration}"
        );
        let wav = fs::read(s.path(segment["audio"].as_str().unwrap())).unwrap();
        assert_eq!(segment["audio_sha256"], sha(&wav));
        clock += duration;
    }
    // The output is new or refused, and a refused run changes nothing.
    let again = assemble(&s.0, "out", &[]);
    assert_eq!(code(&again), 1);
    assert!(said(&again).contains("out exists; an output must be new"));
    fs::create_dir(s.path("empty")).unwrap();
    assert_eq!(code(&assemble(&s.0, "empty", &[])), 1);
    assert_eq!(listing(&s.path("empty")), Vec::<String>::new());
}

#[test]
fn captions_follow_the_sentence_times_and_show_the_written_text() {
    let s = Scratch::new("captions");
    write_audio_plan(&s, false);
    record_takes(&s.0);
    assert_eq!(code(&assemble(&s.0, "edit", &[])), 0);
    let captions = |extra: &[&str]| {
        let mut args = vec![
            "explainer-captions",
            "--plan",
            "edit/plan.json",
            "--timing",
            "edit/timing.json",
        ];
        args.extend_from_slice(extra);
        run_alone(&s.0, &args)
    };
    let out = captions(&["--vtt", "en.vtt", "--srt", "en.srt"]);
    assert_eq!(code(&out), 0, "{}", said(&out));
    let vtt = fs::read_to_string(s.path("en.vtt")).unwrap();
    let srt = fs::read_to_string(s.path("en.srt")).unwrap();
    assert!(vtt.starts_with("WEBVTT\n\n1\n00:00:00.300 --> "), "{vtt}");
    assert!(srt.starts_with("1\n00:00:00,300 --> "), "{srt}");
    assert!(vtt.contains("example.org") && !vtt.contains("dot org"));
    for block in srt.trim().split("\n\n") {
        let mut lines = block.lines();
        lines.next();
        let (a, b) = lines.next().unwrap().split_once(" --> ").unwrap();
        let seconds = |t: &str| {
            let (hms, ms) = t.split_once(',').unwrap();
            let p: Vec<f64> = hms.split(':').map(|x| x.parse().unwrap()).collect();
            p[0] * 3600.0 + p[1] * 60.0 + p[2] + ms.parse::<f64>().unwrap() / 1000.0
        };
        let body: Vec<&str> = lines.collect();
        assert!(
            body.len() <= 2 && body.iter().all(|l| l.chars().count() <= 42),
            "{block}"
        );
        let shown = seconds(b) - seconds(a);
        let chars = body.join(" ").chars().count() as f64;
        assert!(shown >= 0.999 && chars / shown <= 25.1, "{block}");
    }
    // Neither output is replaced, and neither is written if one cannot be.
    let again = captions(&["--vtt", "other.vtt", "--srt", "en.srt"]);
    assert_eq!(code(&again), 1);
    assert!(said(&again).contains("en.srt exists; an output must be new"));
    assert!(!s.path("other.vtt").exists());
    let same = captions(&["--vtt", "one.txt", "--srt", "one.txt"]);
    assert_eq!(code(&same), 1);
    assert!(!s.path("one.txt").exists());
    // A timing file for another plan is refused.
    let mut timing = s.json("edit/timing.json");
    timing["segments"].as_array_mut().unwrap().pop();
    s.write("short.json", &timing.to_string());
    let out = run(
        &s.0,
        &[
            "explainer-captions",
            "--plan",
            "edit/plan.json",
            "--timing",
            "short.json",
            "--vtt",
            "a.vtt",
            "--srt",
            "a.srt",
        ],
    );
    assert_eq!(code(&out), 1);
    assert!(
        said(&out).contains("timing has no segment"),
        "{}",
        said(&out)
    );
}

/// Every refusal here comes before any program is started: each command runs
/// with nothing on `PATH`, and the tree outside the root is checked at the end.
#[test]
fn paths_that_leave_the_root_links_and_oversize_inputs_are_refused() {
    let s = Scratch::new("refusals");
    let outside = Scratch::new("refusals-outside");
    fs::create_dir(s.path("root")).unwrap();
    let root = s.path("root");
    let inner = Scratch(root.clone());
    write_audio_plan(&inner, false);
    record_takes(&root);
    assert_eq!(code(&assemble(&root, "edit", &[])), 0);
    std::mem::forget(inner);
    outside.write("plan.json", &audio_plan(false).to_string());
    outside.write("secret.txt", "secret");
    fs::create_dir(outside.path("takes")).unwrap();
    let away = outside.0.to_str().unwrap().to_owned();
    symlink(&outside.0, root.join("away")).unwrap();
    symlink(outside.path("plan.json"), root.join("linked-plan.json")).unwrap();
    symlink(outside.path("secret.txt"), root.join("linked.txt")).unwrap();
    let abs_plan = format!("{away}/plan.json");
    let abs_out = format!("{away}/out");
    let before = listing(&root);

    let edit = ["--plan", "edit/plan.json", "--timing", "edit/timing.json"];
    let with = |tool: &'static str, head: &[&'static str], tail: &[&str]| -> Vec<String> {
        std::iter::once(tool)
            .chain(head.iter().copied())
            .map(str::to_owned)
            .chain(tail.iter().map(|t| (*t).to_owned()))
            .collect()
    };
    let cases: Vec<(Vec<String>, i32)> = vec![
        // explainer-narrate: the plan, the output and the takes.
        (
            with("explainer-narrate", &[], &["--plan", "../plan.json"]),
            1,
        ),
        (with("explainer-narrate", &[], &["--plan", &abs_plan]), 1),
        (
            with("explainer-narrate", &[], &["--plan", "linked-plan.json"]),
            1,
        ),
        (
            with("explainer-narrate", &[], &["--plan", "away/plan.json"]),
            1,
        ),
        (
            with(
                "explainer-narrate",
                &["--plan", "plan.json"],
                &["--output", "../out"],
            ),
            1,
        ),
        (
            with(
                "explainer-narrate",
                &["--plan", "plan.json"],
                &["--output", &abs_out],
            ),
            1,
        ),
        (
            with(
                "explainer-narrate",
                &["--plan", "plan.json"],
                &["--output", "away/out"],
            ),
            1,
        ),
        (
            with(
                "explainer-narrate",
                &["--plan", "plan.json", "--output", "new"],
                &["--takes", "away/takes"],
            ),
            1,
        ),
        (
            with(
                "explainer-narrate",
                &["--plan", "plan.json", "--output", "new"],
                &["--takes", "../takes"],
            ),
            1,
        ),
        // explainer-captions: inputs and both outputs.
        (
            with(
                "explainer-captions",
                &edit,
                &["--vtt", "../a.vtt", "--srt", "a.srt"],
            ),
            1,
        ),
        (
            with(
                "explainer-captions",
                &edit,
                &["--vtt", "a.vtt", "--srt", "away/a.srt"],
            ),
            1,
        ),
        (
            with(
                "explainer-captions",
                &[
                    "--plan",
                    "edit/plan.json",
                    "--vtt",
                    "a.vtt",
                    "--srt",
                    "a.srt",
                ],
                &["--timing", "linked.txt"],
            ),
            1,
        ),
        // programme-mix: inputs and the output.
        (with("programme-mix", &edit, &["--output", "../mix.wav"]), 1),
        (
            with("programme-mix", &edit, &["--output", "away/mix.wav"]),
            1,
        ),
        (
            with(
                "programme-mix",
                &["--timing", "edit/timing.json", "--output", "edit/mix.wav"],
                &["--plan", &abs_plan],
            ),
            1,
        ),
        // explainer-compose: the plan, each option that names a file, the output.
        (
            with("explainer-compose", &["validate"], &["../plan.json"]),
            1,
        ),
        (
            with("explainer-compose", &["validate"], &["linked-plan.json"]),
            1,
        ),
        (
            with(
                "explainer-compose",
                &["validate", "edit/plan.json"],
                &["--mix", "linked.txt"],
            ),
            1,
        ),
        (
            with(
                "explainer-compose",
                &["validate", "edit/plan.json"],
                &["--timing", "../t.json"],
            ),
            1,
        ),
        (
            with(
                "explainer-compose",
                &["compose", "edit/plan.json", "--preview"],
                &["--output", "../delivery"],
            ),
            1,
        ),
        (
            with(
                "explainer-compose",
                &["compose", "edit/plan.json", "--preview"],
                &["--output", "away/delivery"],
            ),
            1,
        ),
        (
            with(
                "explainer-compose",
                &["compose", "edit/plan.json", "--preview", "--output", "d"],
                &[
                    "--captions-vtt",
                    "linked.txt",
                    "--captions-srt",
                    "linked.txt",
                ],
            ),
            1,
        ),
        // render-gate: the video, the plan, the review directory and each list.
        (
            with(
                "render-gate",
                &["../v.mp4", "--plan", "edit/plan.json"],
                &["--out", "review"],
            ),
            2,
        ),
        (
            with(
                "render-gate",
                &["edit/intro.wav", "--plan", "linked-plan.json"],
                &["--out", "review"],
            ),
            2,
        ),
        (
            with(
                "render-gate",
                &["edit/intro.wav", "--plan", "edit/plan.json"],
                &["--out", "../review"],
            ),
            2,
        ),
        (
            with(
                "render-gate",
                &["edit/intro.wav", "--plan", "edit/plan.json"],
                &["--out", "away/review"],
            ),
            2,
        ),
        (
            with(
                "render-gate",
                &[
                    "edit/intro.wav",
                    "--plan",
                    "edit/plan.json",
                    "--out",
                    "review",
                ],
                &["--deny", "linked.txt"],
            ),
            2,
        ),
        (
            with(
                "render-gate",
                &[
                    "edit/intro.wav",
                    "--plan",
                    "edit/plan.json",
                    "--out",
                    "review",
                ],
                &["--text", "../secret.txt"],
            ),
            2,
        ),
    ];
    for (args, status) in &cases {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = run_alone(&root, &args);
        let text = said(&out);
        assert_eq!(code(&out), *status, "{args:?}: {text}");
        assert!(
            text.contains("production root") || text.contains("unsafe receipt path"),
            "{args:?}: {text}"
        );
    }
    assert_eq!(listing(&root), before, "a refused call wrote into the root");
    assert_eq!(listing(&outside.0), ["plan.json", "secret.txt", "takes"]);
    assert_eq!(fs::read_dir(outside.path("takes")).unwrap().count(), 0);

    // A take that is a link out of the root is refused, whatever it holds.
    let first = script(&root)["sentences"][0]["file"]
        .as_str()
        .unwrap()
        .to_owned();
    let take = root.join("takes").join(&first);
    let good = fs::read(&take).unwrap();
    fs::write(outside.path("take.wav"), &good).unwrap();
    fs::remove_file(&take).unwrap();
    symlink(outside.path("take.wav"), &take).unwrap();
    let out = run_alone(
        &root,
        &[
            "explainer-narrate",
            "--plan",
            "plan.json",
            "--output",
            "new",
        ],
    );
    assert_eq!(code(&out), 1);
    assert!(said(&out).contains("symbolic link"), "{}", said(&out));
    // One that is too large is refused by its size, before it is read.
    fs::remove_file(&take).unwrap();
    fs::File::create(&take)
        .unwrap()
        .set_len(60_000_001)
        .unwrap();
    let out = run_alone(
        &root,
        &[
            "explainer-narrate",
            "--plan",
            "plan.json",
            "--output",
            "new",
        ],
    );
    assert_eq!(code(&out), 1);
    assert!(
        said(&out).contains("the limit is 60000000"),
        "{}",
        said(&out)
    );
    // A directory in a take's place is not a file.
    fs::remove_file(&take).unwrap();
    fs::create_dir(&take).unwrap();
    let out = run_alone(
        &root,
        &[
            "explainer-narrate",
            "--plan",
            "plan.json",
            "--output",
            "new",
        ],
    );
    assert_eq!(code(&out), 1);
    assert!(said(&out).contains("not a regular file"), "{}", said(&out));
    fs::remove_dir(&take).unwrap();
    fs::write(&take, &good).unwrap();
    assert!(!root.join("new").exists());

    // A plan over 16 MiB is refused by every tool that reads one.
    fs::File::create(root.join("huge.json"))
        .unwrap()
        .set_len(16 * 1024 * 1024 + 1)
        .unwrap();
    for (args, status) in [
        (&["explainer-narrate", "--plan", "huge.json"][..], 1),
        (
            &[
                "explainer-captions",
                "--plan",
                "huge.json",
                "--timing",
                "edit/timing.json",
                "--vtt",
                "a.vtt",
                "--srt",
                "a.srt",
            ][..],
            1,
        ),
        (
            &[
                "programme-mix",
                "--plan",
                "huge.json",
                "--timing",
                "edit/timing.json",
                "--output",
                "edit/mix.wav",
            ][..],
            1,
        ),
        (&["explainer-compose", "validate", "huge.json"][..], 1),
        (
            &[
                "explainer-captions",
                "--plan",
                "edit/plan.json",
                "--timing",
                "huge.json",
                "--vtt",
                "a.vtt",
                "--srt",
                "a.srt",
            ][..],
            1,
        ),
    ] {
        let out = run_alone(&root, args);
        assert_eq!(code(&out), status, "{args:?}: {}", said(&out));
        assert!(
            said(&out).contains("the limit is 16777216"),
            "{args:?}: {}",
            said(&out)
        );
    }

    // Names that would be options, URLs or patterns to another program are
    // file names here: a plan called `-plan.json`, takes in `--takes`.
    fs::copy(root.join("plan.json"), root.join("-plan.json")).unwrap();
    fs::rename(root.join("takes"), root.join("--takes")).unwrap();
    let out = run_alone(
        &root,
        &[
            "explainer-narrate",
            "--plan",
            "-plan.json",
            "--takes",
            "--takes",
            "--output",
            "http:%03d",
        ],
    );
    assert_eq!(code(&out), 0, "{}", said(&out));
    assert!(root.join("http:%03d/timing.json").is_file());
    // An id that would be a path is refused by the plan check.
    let mut plan = audio_plan(false);
    plan["scenes"][0]["id"] = json!("../escape");
    fs::write(root.join("bad.json"), plan.to_string()).unwrap();
    let out = run_alone(&root, &["explainer-narrate", "--plan", "bad.json"]);
    assert_eq!(code(&out), 1);
    assert!(said(&out).contains("unique lowercase identifiers"));
    assert_eq!(fs::read(outside.path("secret.txt")).unwrap(), b"secret");
}

#[test]
fn without_ffmpeg_the_three_media_tools_stop_and_say_so() {
    let s = Scratch::new("no-ffmpeg");
    write_audio_plan(&s, false);
    record_takes(&s.0);
    assert_eq!(code(&assemble(&s.0, "edit", &[])), 0);
    let mix = run_alone(
        &s.0,
        &[
            "programme-mix",
            "--plan",
            "edit/plan.json",
            "--timing",
            "edit/timing.json",
            "--output",
            "edit/mix.wav",
        ],
    );
    assert_eq!(code(&mix), 1);
    assert!(
        said(&mix).contains("programme-mix: ")
            && said(&mix).contains("is not in any absolute directory of PATH"),
        "{}",
        said(&mix)
    );
    assert!(!s.path("edit/mix.wav").exists() && !s.path("edit/mix-receipt.json").exists());
    let validate = run_alone(
        &s.0,
        &[
            "explainer-compose",
            "validate",
            "edit/plan.json",
            "--timing",
            "edit/timing.json",
        ],
    );
    assert_eq!(code(&validate), 1, "{}", said(&validate));
    s.write("d/plan.json", "{\"scenes\": []}");
    s.write("d/explainer.mp4", "not media");
    let gate = run_alone(
        &s.0,
        &[
            "render-gate",
            "d/explainer.mp4",
            "--plan",
            "d/plan.json",
            "--out",
            "review",
        ],
    );
    assert_eq!(code(&gate), 2);
    assert!(
        said(&gate).contains("ffprobe is not in any absolute directory of PATH"),
        "{}",
        said(&gate)
    );
    assert!(!s.path("review").exists());
    assert!(
        listing(&s.path("edit"))
            .iter()
            .all(|name| !name.starts_with('.'))
    );
}

#[test]
fn the_gate_refuses_a_review_directory_inside_the_delivery_or_one_that_exists() {
    let s = Scratch::new("gate-dirs");
    s.write("d/plan.json", "{\"scenes\": []}");
    s.write("d/explainer.mp4", "not media");
    let gate = |out: &str| {
        run_alone(
            &s.0,
            &[
                "render-gate",
                "d/explainer.mp4",
                "--plan",
                "d/plan.json",
                "--out",
                out,
            ],
        )
    };
    let inside = gate("d/review");
    assert_eq!(code(&inside), 2);
    assert!(said(&inside).contains("outside the delivery directory"));
    symlink(s.path("d"), s.path("alias")).unwrap();
    assert!(said(&gate("alias/review")).contains("outside the delivery directory"));
    fs::create_dir(s.path("taken")).unwrap();
    let taken = gate("taken");
    assert_eq!(code(&taken), 2);
    assert!(said(&taken).contains("taken exists; an output must be new"));
    assert_eq!(listing(&s.path("d")), ["explainer.mp4", "plan.json"]);
    // Usage errors are errors too, not a verdict.
    for args in [
        &["render-gate"][..],
        &["render-gate", "d/explainer.mp4"][..],
        &[
            "render-gate",
            "d/explainer.mp4",
            "--plan",
            "d/plan.json",
            "--out",
            "r",
            "--no-such",
        ][..],
        &[
            "render-gate",
            "d/explainer.mp4",
            "--plan",
            "d/plan.json",
            "--out",
            "r",
            "--profile",
            "web",
            "--budget-mb-per-min",
            "3",
        ][..],
    ] {
        assert_eq!(code(&run_alone(&s.0, args)), 2, "{args:?}");
    }
}

#[test]
fn a_stated_commit_is_a_full_lower_case_id_and_goes_with_compose() {
    let s = Scratch::new("commit");
    s.write("plan.json", "{}");
    for bad in [
        "HEAD",
        "0940f11",
        "0940F117E1AF5023C81D3A7476DC843AF8F66B51",
    ] {
        let out = run_alone(
            &s.0,
            &[
                "explainer-compose",
                "compose",
                "plan.json",
                "--output",
                "d",
                "--source-commit",
                bad,
            ],
        );
        assert_eq!(code(&out), 1);
        assert!(said(&out).contains("full commit id"), "{}", said(&out));
    }
    let out = run_alone(
        &s.0,
        &[
            "explainer-compose",
            "compose",
            "plan.json",
            "--output",
            "d",
            "--source-dirty",
        ],
    );
    assert_eq!(code(&out), 1);
    assert!(said(&out).contains("--source-dirty goes with --source-commit"));
    assert_eq!(listing(&s.0), ["plan.json"]);
}

// ---- with FFmpeg, in the sandbox ------------------------------------------------------

/// `count` title scenes of `seconds` each, with evidence `evidence` under `repo_root`.
fn titles(count: usize, seconds: f64, repo_root: &str, evidence: &str) -> Value {
    let scenes: Vec<Value> = (0..count)
        .map(|i| {
            json!({"id": format!("s{i}"), "kind": "title", "duration": seconds, "title": "x",
                   "narration": "A plain sentence.", "evidence": [evidence]})
        })
        .collect();
    json!({"schema_version": 2, "title": "T", "audience": "A", "repo_root": repo_root,
           "width": 640, "height": 360, "fps": 10, "scenes": scenes})
}

#[test]
fn a_plan_past_the_limits_or_naming_a_repository_that_is_no_checkout_is_refused() {
    let s = Scratch::new("limits");
    let outside = Scratch::new("limits-outside");
    s.write("source.txt", "x = 1\n");
    outside.write("source.txt", "x = 1\n");
    let elsewhere = outside.0.to_str().unwrap();
    // An empty `.git` is not a checkout; one with HEAD is, and its own records are not
    // evidence, there or inside the production.
    let empty = Scratch::new("limits-empty-git");
    empty.write("source.txt", "x = 1\n");
    fs::create_dir(empty.path(".git")).unwrap();
    let checkout = Scratch::new("limits-checkout");
    checkout.write(".git/HEAD", "ref: refs/heads/main\n");
    checkout.write(".git/config", "[core]\n");
    s.write("sub/.git/config", "[core]\n");
    // Each is refused before any program is looked for: the PATH is empty.
    for (plan, why) in [
        (
            titles(401, 1.0, ".", "source.txt"),
            "the plan has 401 scenes and beats; the limit is 400",
        ),
        (
            titles(7, 300.0, ".", "source.txt"),
            "the plan runs 2100 s; the limit is 1800 s",
        ),
        (
            titles(1, 2.0, "/", "etc/passwd"),
            "repo_root must not be the filesystem root",
        ),
        (
            titles(1, 2.0, elsewhere, "source.txt"),
            "repo_root lies outside the production root and is not a checkout",
        ),
        (
            titles(1, 2.0, ".", "/etc/passwd"),
            "would record a host path: /etc/passwd",
        ),
        (
            titles(1, 2.0, empty.0.to_str().unwrap(), "source.txt"),
            "repo_root lies outside the production root and is not a checkout",
        ),
        (
            titles(1, 2.0, checkout.0.to_str().unwrap(), ".git/config"),
            "s0: evidence must not be inside .git: .git/config",
        ),
        (
            titles(1, 2.0, ".", "sub/.git/config"),
            "s0: evidence must not be inside .git: sub/.git/config",
        ),
    ] {
        s.write("plan.json", &plan.to_string());
        let out = run_alone(
            &s.0,
            &["explainer-compose", "validate", "plan.json", "--preview"],
        );
        assert_eq!(code(&out), 1, "{why}: {}", said(&out));
        assert!(said(&out).contains(why), "{why}: {}", said(&out));
    }
    // The recording script holds a plan to the same number of scenes and beats.
    for (count, refused) in [(401, true), (400, false)] {
        s.write(
            "plan.json",
            &titles(count, 1.0, ".", "source.txt").to_string(),
        );
        let out = run_alone(&s.0, &["explainer-narrate", "--plan", "plan.json"]);
        let limit = "scenes and beats; the limit is 400";
        assert_eq!(said(&out).contains(limit), refused, "{count}");
        assert_eq!(code(&out), i32::from(refused), "{count}: {}", said(&out));
    }
    // At the limits a plan is read on, as far as the first program it needs.
    for plan in [
        titles(400, 1.0, ".", "source.txt"),
        titles(6, 300.0, ".", "source.txt"),
    ] {
        s.write("plan.json", &plan.to_string());
        let out = run_alone(
            &s.0,
            &["explainer-compose", "validate", "plan.json", "--preview"],
        );
        assert!(!said(&out).contains("the limit is"), "{}", said(&out));
    }
}

#[test]
fn the_gate_refuses_a_profile_or_budget_it_cannot_apply() {
    let s = Scratch::new("gate-options");
    s.write("delivery/explainer.mp4", "not read");
    s.write("delivery/plan.json", "{}");
    for (extra, why) in [
        (vec!["--profile", "wbe"], "unknown profile wbe"),
        (
            vec!["--budget-mb-per-min", "nan"],
            "budgets must be positive numbers",
        ),
        (
            vec!["--budget-mb-per-min", "-1"],
            "budgets must be positive numbers",
        ),
        (
            vec!["--budget-mb-per-min", "2", "--max-file-mb", "inf"],
            "budgets must be positive numbers",
        ),
        (
            vec!["--max-file-mb", "3"],
            "--max-file-mb goes with --budget-mb-per-min",
        ),
        (
            vec!["--profile", "web", "--max-file-mb", "3"],
            "apply only to profile custom",
        ),
    ] {
        let out = gate(&s, "review", &extra);
        assert_eq!(code(&out), 2, "{extra:?}: {}", said(&out));
        assert!(said(&out).contains(why), "{extra:?}: {}", said(&out));
        assert!(!s.path("review").exists());
    }
}

#[test]
fn the_takes_may_be_the_root_itself_and_a_failed_run_makes_no_directory() {
    let s = Scratch::new("takes-root");
    write_audio_plan(&s, false);
    record_takes(&s.0);
    // A missing parent is not made: nothing is left when the run fails.
    let out = assemble(&s.0, "made/for/edit", &[]);
    assert_eq!(code(&out), 1, "{}", said(&out));
    assert!(
        said(&out).contains("made/for is not a directory: create it first"),
        "{}",
        said(&out)
    );
    assert!(!s.path("made").exists());
    // Something that is not a directory is named as that.
    let out = assemble(&s.0, "edit", &["--takes", "plan.json"]);
    assert_eq!(code(&out), 1);
    assert!(
        said(&out).contains("--takes plan.json is not a directory"),
        "{}",
        said(&out)
    );
    assert!(!s.path("edit").exists());
    // The same sentence from the captions and from the gate, and no directory made.
    assert_eq!(code(&assemble(&s.0, "ready", &[])), 0);
    let sentence = "made/for is not a directory: create it first, or name an output inside \
                    an existing one";
    for args in [
        vec![
            "explainer-captions",
            "--plan",
            "ready/plan.json",
            "--timing",
            "ready/timing.json",
            "--vtt",
            "made/for/en.vtt",
            "--srt",
            "en.srt",
        ],
        vec![
            "explainer-captions",
            "--plan",
            "ready/plan.json",
            "--timing",
            "ready/timing.json",
            "--vtt",
            "en.vtt",
            "--srt",
            "made/for/en.srt",
        ],
        vec![
            "render-gate",
            "ready/plan.json",
            "--plan",
            "ready/plan.json",
            "--out",
            "made/for/review",
        ],
    ] {
        let out = run_alone(&s.0, &args);
        assert!(code(&out) != 0, "{args:?}");
        assert_eq!(
            said(&out).trim().split_once(": ").unwrap().1,
            sentence,
            "{args:?}"
        );
        assert!(!s.path("made").exists());
        assert!(!s.path("en.vtt").exists() && !s.path("en.srt").exists());
    }
    // `.` is the production root.
    for take in fs::read_dir(s.path("takes")).unwrap() {
        let take = take.unwrap();
        fs::rename(take.path(), s.0.join(take.file_name())).unwrap();
    }
    let out = assemble(&s.0, "edit", &["--takes", "."]);
    assert_eq!(code(&out), 0, "{}", said(&out));
    assert!(s.path("edit/timing.json").is_file());
}

fn ffmpeg(args: &[&str]) {
    let out = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn ffprobe(path: &Path) -> Value {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_format",
            "-show_streams",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .unwrap();
    serde_json::from_slice(&out.stdout).unwrap()
}

fn seconds(probe: &Value) -> f64 {
    probe["format"]["duration"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

fn mix_args(output: &str) -> Vec<&str> {
    vec![
        "programme-mix",
        "--plan",
        "edit/plan.json",
        "--timing",
        "edit/timing.json",
        "--output",
        output,
    ]
}

fn bed(path: &Path, seconds: u32) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        &format!("sine=f=110:d={seconds}:sample_rate=44100"),
        "-f",
        "lavfi",
        "-i",
        &format!("anoisesrc=d={seconds}:c=pink:r=44100:a=0.2"),
        "-filter_complex",
        "[0][1]amix=inputs=2:normalize=0",
        "-ac",
        "2",
        path.to_str().unwrap(),
    ]);
}

#[test]
#[ignore = "needs ffmpeg and ffprobe on PATH"]
fn a_mix_with_a_looped_bed_hits_the_target_and_the_length() {
    let s = Scratch::new("mix-bed");
    write_audio_plan(&s, true);
    bed(&s.path("audio/bed.wav"), 9); // shorter than the programme: it loops
    record_takes(&s.0);
    assert_eq!(code(&assemble(&s.0, "edit", &[])), 0);
    let out = run(&s.0, &mix_args("edit/mix.wav"));
    assert_eq!(code(&out), 0, "{}", said(&out));
    assert!(said(&out).ends_with("edit/mix.wav\n"));
    let receipt = s.json("edit/mix-receipt.json");
    let programme: f64 = s.json("edit/plan.json")["scenes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|scene| scene["duration"].as_f64().unwrap())
        .sum();
    let probe = ffprobe(&s.path("edit/mix.wav"));
    assert_eq!(probe["streams"][0]["sample_rate"], "48000");
    assert_eq!(probe["streams"][0]["channels"], 2);
    assert_eq!(probe["streams"][0]["codec_name"], "pcm_s24le");
    assert!((seconds(&probe) - programme).abs() < 0.1);
    let final_lufs = receipt["final"]["integrated_lufs"].as_f64().unwrap();
    assert!((final_lufs + 16.0).abs() <= 1.0, "{receipt}");
    assert!(
        receipt["bed"]["repeats"].as_u64().unwrap() >= 2,
        "{receipt}"
    );
    assert_eq!(receipt["bed"]["ducking"], false);
    assert_eq!(receipt["bed"]["target_lufs"], -38.0);
    assert_eq!(receipt["bed"]["asset"], "audio/bed.wav");
    assert_eq!(
        receipt["bed"]["asset_sha256"],
        sha(&fs::read(s.path("audio/bed.wav")).unwrap())
    );
    assert_eq!(
        receipt["output_sha256"],
        sha(&fs::read(s.path("edit/mix.wav")).unwrap())
    );
    assert_eq!(receipt["segments"].as_array().unwrap().len(), 4);
    assert_eq!(receipt["provisional"], true);
    assert_eq!(receipt["acceptance_backing"], false);
    assert!(
        receipt["final"]["true_peak_dbtp"].as_f64().unwrap() <= -1.4 + 1e-9
            || !receipt["warnings"].as_array().unwrap().is_empty()
    );
    // No host path in the receipt, and no scratch directory left beside it.
    let text = fs::read_to_string(s.path("edit/mix-receipt.json")).unwrap();
    assert!(!text.contains(s.0.to_str().unwrap()));
    assert!(
        listing(&s.path("edit"))
            .iter()
            .all(|name| !name.starts_with('.'))
    );
    // Never replaces: neither the mix nor a receipt left from another run.
    let again = run(&s.0, &mix_args("edit/mix.wav"));
    assert_eq!(code(&again), 1);
    assert!(said(&again).contains("edit/mix.wav exists; an output must be new"));
    let other = run(&s.0, &mix_args("edit/other.wav"));
    assert_eq!(code(&other), 1);
    assert!(said(&other).contains("mix-receipt.json exists"));
    assert!(!s.path("edit/other.wav").exists());

    // A FLAC bed is read; a bed that is a list of other files is not.
    fs::create_dir(s.path("second")).unwrap();
    ffmpeg(&[
        "-i",
        s.path("audio/bed.wav").to_str().unwrap(),
        s.path("audio/bed.flac").to_str().unwrap(),
    ]);
    let retarget = |asset: &str| {
        let mut plan = s.json("edit/plan.json");
        plan["music"]["asset"] = json!(asset);
        s.write("edit/plan.json", &plan.to_string());
    };
    retarget("audio/bed.flac");
    let out = run(&s.0, &mix_args("second/mix.wav"));
    assert_eq!(code(&out), 0, "{}", said(&out));
    assert_eq!(
        s.json("second/mix-receipt.json")["bed"]["asset"],
        "audio/bed.flac"
    );
    s.write(
        "audio/list.wav",
        &format!(
            "ffconcat version 1.0\nfile '{}'\n",
            s.path("audio/bed.wav").display()
        ),
    );
    s.write(
        "audio/bed.m3u8",
        "#EXTM3U\n#EXT-X-TARGETDURATION:9\n#EXTINF:9,\nbed.wav\n#EXT-X-ENDLIST\n",
    );
    fs::create_dir(s.path("third")).unwrap();
    for asset in ["audio/list.wav", "audio/bed.m3u8"] {
        retarget(asset);
        let out = run(&s.0, &mix_args("third/mix.wav"));
        assert_eq!(code(&out), 1, "{asset}: {}", said(&out));
        assert!(said(&out).contains("music bed"), "{asset}: {}", said(&out));
        assert_eq!(listing(&s.path("third")), Vec::<String>::new(), "{asset}");
    }
}

#[test]
#[ignore = "needs ffmpeg and ffprobe on PATH"]
fn a_voice_only_mix_takes_its_targets_and_refuses_overlap_and_a_changed_segment() {
    let s = Scratch::new("mix-voice");
    write_audio_plan(&s, false);
    record_takes(&s.0);
    assert_eq!(
        code(&assemble(
            &s.0,
            "edit",
            &["--lead", "0.5", "--breathing", "0.4"]
        )),
        0
    );
    let mut args = mix_args("edit/mix.wav");
    args.extend(["--target-lufs", "-20"]);
    let out = run(&s.0, &args);
    assert_eq!(code(&out), 0, "{}", said(&out));
    let receipt = s.json("edit/mix-receipt.json");
    assert!(receipt["bed"].is_null());
    assert!((receipt["final"]["integrated_lufs"].as_f64().unwrap() + 20.0).abs() <= 1.0);
    assert_eq!(receipt["lead"], 0.5);
    for dir in ["x", "a", "b"] {
        fs::create_dir(s.path(dir)).unwrap();
    }
    for bad in [
        ["--target-lufs", "-3"],
        ["--true-peak", "1"],
        ["--bed-lufs", "-5"],
    ] {
        let mut args = mix_args("x/mix.wav");
        args.extend(bad);
        assert_eq!(code(&run(&s.0, &args)), 1, "{bad:?}");
    }
    // A segment changed after it was timed no longer matches its hash.
    let long = Pcm {
        rate: 24_000,
        samples: (0..24_000 * 20)
            .map(|i| ((f64::from(i) * 0.05).sin() * 5000.0) as i16)
            .collect(),
    }
    .to_wav();
    fs::write(s.path("edit/intro.wav"), &long).unwrap();
    let out = run(&s.0, &mix_args("a/mix.wav"));
    assert_eq!(code(&out), 1);
    assert!(said(&out).contains("no longer matches"), "{}", said(&out));
    // With the hash corrected, its speech outruns its slot.
    let mut timing = s.json("edit/timing.json");
    timing["segments"][0]["audio_sha256"] = json!(sha(&long));
    s.write("edit/timing.json", &timing.to_string());
    let out = run(&s.0, &mix_args("b/mix.wav"));
    assert_eq!(code(&out), 1);
    assert!(
        said(&out).contains("intro") && said(&out).contains("next segment"),
        "{}",
        said(&out)
    );
    for dir in ["x", "a", "b"] {
        assert_eq!(listing(&s.path(dir)), Vec::<String>::new(), "{dir}");
    }
    assert!(
        listing(&s.path("edit"))
            .iter()
            .all(|name| !name.starts_with('.'))
    );
}

/// A production with one file of each kind a plan can name: a source file, a
/// tone, a still with a pattern in its name, a clip and a capture with marks.
fn production(s: &Scratch) {
    s.write("source.txt", "fn hello() {}\n");
    s.write("workflow.json", "{\"nodes\": []}");
    s.write("generation-receipt.json", "{\"prompt_id\": \"fixture\"}");
    let at = |name: &str| s.path(name).to_str().unwrap().to_owned();
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:duration=0.5",
        &at("voice.wav"),
    ]);
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=320x180:rate=12",
        "-t",
        "1",
        "-c:v",
        "libx264",
        &at("clip.mp4"),
    ]);
    ffmpeg(&[
        "-i",
        &at("clip.mp4"),
        "-frames:v",
        "1",
        "-update",
        "1",
        &at("screen.png"),
    ]);
    fs::rename(s.path("screen.png"), s.path("shot%03d.png")).unwrap();
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=800x450:rate=15",
        "-t",
        "8",
        "-c:v",
        "libx264",
        "-pix_fmt",
        "yuv420p",
        &at("capture.mp4"),
    ]);
    s.write(
        "events.json",
        &json!({"schema": "journey-events/1", "viewport": {"width": 800, "height": 450, "scale": 1.0},
          "capture": {"path": "capture.mp4", "fps": 15, "duration": 8.0},
          "marks": [
            {"id": "ch1", "t": 0.0, "box": {"x": 0, "y": 0, "width": 800, "height": 450}, "hold": 3.0},
            {"id": "ch2", "t": 3.0, "box": {"x": 480, "y": 170, "width": 220, "height": 110}, "hold": 4.0}]})
        .to_string(),
    );
}

/// A plan with a scene of each of the five kinds, with its own narration audio.
fn five_kinds() -> Value {
    let base = |id: &str, kind: &str| {
        json!({"id": id, "kind": kind, "title": format!("Scene {id}"), "duration": 1,
        "narration": "Hello there.", "audio": "voice.wav", "evidence": ["source.txt"]})
    };
    let mut flow = base("flow", "diagram");
    flow["nodes"] = json!(["User", "Hello function", "Response"]);
    let mut screen = base("screen", "image");
    screen["asset"] = json!("shot%03d.png");
    let mut clip = base("clip", "video");
    clip["asset"] = json!("clip.mp4");
    clip["generation"] = json!({"model": "fixture-model", "workflow": "workflow.json",
        "prompt_id": "fixture", "receipt": "generation-receipt.json"});
    let mut intro = base("intro", "title");
    intro["title"] = json!("Hello: 100% 'world'");
    json!({"schema_version": 2, "title": "Hello", "audience": "New maintainers", "repo_root": ".",
      "width": 960, "height": 540, "fps": 12, "badge": "Local build",
      "scenes": [intro, flow, screen, clip,
        {"id": "tour", "kind": "journey", "title": "Booking a slot", "asset": "capture.mp4",
         "events": "events.json", "evidence": ["source.txt"],
         "beats": [
           {"mark": "ch1", "wide": true, "narration": "The page opens on today's slots.",
            "duration": 2.0, "audio": "voice.wav"},
           {"mark": "ch2", "zoom": 1.35, "narration": "One click books the slot.",
            "duration": 2.5, "audio": "voice.wav",
            "callout": {"title": "Booked in one step", "sub": "No form, no reload", "place": "auto"}}]}]})
}

fn compose(s: &Scratch, plan: &str, output: &str, extra: &[&str]) -> Output {
    let mut args = vec!["explainer-compose", "compose", plan, "--output", output];
    args.extend_from_slice(extra);
    run(&s.0, &args)
}

fn validate(s: &Scratch, plan: &Value, extra: &[&str]) -> Output {
    s.write("check.json", &plan.to_string());
    let mut args = vec!["explainer-compose", "validate", "check.json"];
    args.extend_from_slice(extra);
    run(&s.0, &args)
}

const COMMIT: &str = "0940f117e1af5023c81d3a7476dc843af8f66b51";

#[test]
#[ignore = "needs ffmpeg with libx264 and drawtext, ffprobe and a system font"]
fn all_five_kinds_render_with_programme_audio_chapters_a_poster_and_a_receipt() {
    let s = Scratch::new("five");
    production(&s);
    s.write("plan.json", &five_kinds().to_string());
    let out = compose(
        &s,
        "plan.json",
        "delivery",
        &[
            "--profile",
            "master",
            "--source-commit",
            COMMIT,
            "--source-dirty",
        ],
    );
    assert_eq!(code(&out), 0, "{}", said(&out));
    let printed: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(printed["output"], "delivery");
    assert_eq!(printed["status"], "rendered-needs-editorial-review");
    assert_eq!(
        listing(&s.path("delivery")),
        [
            "captions.srt",
            "captions.vtt",
            "chapters.json",
            "explainer.mp4",
            "plan.json",
            "poster.jpg",
            "receipt.json",
            "transcript.md"
        ]
    );
    // Nothing is left beside the delivery.
    assert!(
        listing(&s.0)
            .iter()
            .all(|name| !name.starts_with(".explainer"))
    );
    let info = ffprobe(&s.path("delivery/explainer.mp4"));
    let kinds: Vec<&str> = info["streams"]
        .as_array()
        .unwrap()
        .iter()
        .map(|stream| stream["codec_type"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["video", "audio", "subtitle"]);
    assert_eq!(info["streams"][0]["width"], 960);
    assert_eq!(info["streams"][0]["height"], 540);
    assert!((seconds(&info) - 8.5).abs() < 0.3, "{}", seconds(&info));
    let chapters = s.json("delivery/chapters.json");
    let list = chapters["chapters"].as_array().unwrap();
    assert_eq!(
        list.len(),
        6,
        "five scenes and the beat with a callout: {list:?}"
    );
    assert_eq!(list[5]["title"], "Booked in one step");
    assert!((list[5]["t"].as_f64().unwrap() - 6.0).abs() < 0.05);
    let receipt = s.json("delivery/receipt.json");
    assert_eq!(receipt["schema"], "explainer-receipt/2");
    assert_eq!(receipt["provisional"], true);
    assert_eq!(receipt["acceptance"], "editorial");
    assert_eq!(receipt["caption_timing"], "scene-paced");
    assert_eq!(receipt["encode"]["profile"], "master");
    assert_eq!(receipt["encode"]["final_crf"], 18);
    assert_eq!(receipt["audio"]["source"], "built-in");
    // The built-in track is brought to -16 LUFS by one measured gain.
    assert!(receipt["audio"]["gain_db"].as_f64().is_some(), "{receipt}");
    assert_eq!(
        receipt["video_sha256"],
        sha(&fs::read(s.path("delivery/explainer.mp4")).unwrap())
    );
    // The commit is the caller's statement, and the receipt says so.
    assert_eq!(receipt["source_commit"], COMMIT);
    assert_eq!(receipt["dirty"], true);
    assert!(
        receipt["source_commit_from"]
            .as_str()
            .unwrap()
            .contains("stated by the caller")
    );
    assert_eq!(receipt["font"]["from"], "system");
    assert_eq!(receipt["generation_calls"], 1);
    let generation = &receipt["generation"][0];
    assert_eq!(generation["scene_id"], "clip");
    for field in ["workflow", "receipt"] {
        let name = generation[field].as_str().unwrap();
        let digest = sha(&fs::read(s.path(name)).unwrap());
        assert_eq!(generation[format!("{field}_sha256")], digest);
        assert_eq!(receipt["assets"][name], digest);
    }
    assert_eq!(
        generation["asset_sha256"],
        sha(&fs::read(s.path("clip.mp4")).unwrap())
    );
    assert!(
        receipt["poster_t"].as_f64().unwrap() > 0.5,
        "never the first frame"
    );
    for asset in ["capture.mp4", "shot%03d.png", "events.json", "voice.wav"] {
        assert!(receipt["assets"][asset].is_string(), "{asset}");
    }
    assert_eq!(
        receipt["sources"]["source.txt"],
        sha(&fs::read(s.path("source.txt")).unwrap())
    );
    let text = fs::read_to_string(s.path("delivery/receipt.json")).unwrap();
    assert!(
        !text.contains(s.0.to_str().unwrap()),
        "a host path in the receipt"
    );
    assert!(
        fs::read_to_string(s.path("delivery/captions.vtt"))
            .unwrap()
            .starts_with("WEBVTT")
    );
    assert!(
        fs::read_to_string(s.path("delivery/transcript.md"))
            .unwrap()
            .contains("One click books the slot.")
    );
    // The delivered plan validates again from the same root.
    let delivered = s.json("delivery/plan.json");
    assert_eq!(delivered["scenes"][4]["asset"], "capture.mp4");
    assert_eq!(delivered["encode"]["profile"], "master");
    let again = run(
        &s.0,
        &["explainer-compose", "validate", "delivery/plan.json"],
    );
    assert_eq!(code(&again), 0, "{}", said(&again));
    assert_eq!(said(&again), "Manifest and assets valid\n");
    // The output must be new.
    let taken = compose(&s, "plan.json", "delivery", &["--profile", "master"]);
    assert_eq!(code(&taken), 1);
    assert!(said(&taken).contains("delivery exists; an output must be new"));

    // The picture is what the plan says: the title band is dark at the top
    // of the first frame, and the test pattern fills the image scene below it.
    let frame = |t: &str| {
        let out = Command::new("ffmpeg")
            .args(["-v", "error", "-ss", t, "-i"])
            .arg(s.path("delivery/explainer.mp4"))
            .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "gray", "-"])
            .output()
            .unwrap()
            .stdout;
        assert_eq!(out.len(), 960 * 540);
        out
    };
    let mean = |pixels: &[u8], rows: std::ops::Range<usize>| {
        let slice = &pixels[rows.start * 960..rows.end * 960];
        slice.iter().map(|p| f64::from(*p)).sum::<f64>() / slice.len() as f64
    };
    let title = frame("0.5");
    assert!(
        mean(&title, 300..500) < 40.0,
        "a title card is the dark panel"
    );
    let image = frame("2.5");
    assert!(
        mean(&image, 200..450) > 60.0,
        "the still fills the region below the band"
    );

    // A plan font is used and recorded, by its root-relative name.
    let font = fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf")
        .or_else(|_| {
            let system = s.json("delivery/receipt.json")["font"]["file"]
                .as_str()
                .unwrap()
                .to_owned();
            Command::new("find")
                .args([
                    "/usr/share/fonts",
                    "/usr/local/share/fonts",
                    "-name",
                    &system,
                ])
                .output()
                .map(|found| {
                    String::from_utf8_lossy(&found.stdout)
                        .lines()
                        .next()
                        .unwrap()
                        .to_owned()
                })
                .and_then(fs::read)
        })
        .unwrap();
    fs::write(s.path("own.ttf"), &font).unwrap();
    let mut plan = five_kinds();
    plan["font_file"] = json!("own.ttf");
    plan["scenes"].as_array_mut().unwrap().truncate(1);
    s.write("font.json", &plan.to_string());
    let out = compose(&s, "font.json", "with-font", &["--profile", "master"]);
    assert_eq!(code(&out), 0, "{}", said(&out));
    let receipt = s.json("with-font/receipt.json");
    assert_eq!(
        receipt["font"],
        json!({"from": "plan", "file": "own.ttf", "sha256": sha(&font)})
    );
    assert_eq!(receipt["assets"]["own.ttf"], sha(&font));
    assert_eq!(receipt["source_commit"], Value::Null);
    assert!(
        receipt["source_commit_reason"]
            .as_str()
            .unwrap()
            .contains("--source-commit")
    );
}

#[test]
#[ignore = "needs ffmpeg with libx264 and drawtext, ffprobe and a system font"]
fn a_supplied_mix_must_be_wav_and_match_the_video_and_a_preview_needs_no_audio() {
    let s = Scratch::new("mix-compose");
    production(&s);
    let mut plan = five_kinds();
    plan["scenes"].as_array_mut().unwrap().truncate(2);
    for scene in plan["scenes"].as_array_mut().unwrap() {
        scene.as_object_mut().unwrap().remove("audio");
    }
    s.write("plan.json", &plan.to_string());
    // Without audio a delivery is refused, and a preview is labelled one.
    let out = compose(&s, "plan.json", "d0", &[]);
    assert_eq!(code(&out), 1);
    assert!(
        said(&out).contains("delivery requires narration audio"),
        "{}",
        said(&out)
    );
    let out = compose(&s, "plan.json", "preview", &["--preview"]);
    assert_eq!(code(&out), 0, "{}", said(&out));
    let receipt = s.json("preview/receipt.json");
    assert_eq!(receipt["status"], "preview");
    assert_eq!(receipt["audio"]["source"], "built-in-with-silence");
    // A two-second mix for a two-second video.
    let at = |name: &str| s.path(name).to_str().unwrap().to_owned();
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "sine=f=330:d=2:sample_rate=48000",
        "-ac",
        "2",
        &at("mix.wav"),
    ]);
    let out = compose(
        &s,
        "plan.json",
        "d1",
        &["--mix", "mix.wav", "--profile", "web"],
    );
    assert_eq!(code(&out), 0, "{}", said(&out));
    let receipt = s.json("d1/receipt.json");
    assert_eq!(receipt["audio"]["source"], "mix");
    assert_eq!(
        receipt["inputs"]["mix"]["sha256"],
        sha(&fs::read(s.path("mix.wav")).unwrap())
    );
    assert_eq!(receipt["encode"]["profile"], "web");
    // One that is too long is refused with both figures.
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "sine=f=330:d=5:sample_rate=48000",
        "-ac",
        "2",
        &at("long.wav"),
    ]);
    let out = compose(&s, "plan.json", "d2", &["--mix", "long.wav"]);
    assert_eq!(code(&out), 1);
    assert!(
        said(&out).contains("they must agree within 0.1 s"),
        "{}",
        said(&out)
    );
    // One that is not WAV, or is a list naming another file, is refused.
    ffmpeg(&["-i", &at("mix.wav"), "-c:a", "aac", &at("mix.m4a")]);
    s.write(
        "list.wav",
        &format!("ffconcat version 1.0\nfile '{}'\n", at("mix.wav")),
    );
    for mix in ["mix.m4a", "list.wav"] {
        let out = compose(&s, "plan.json", "d3", &["--mix", mix]);
        assert_eq!(code(&out), 1, "{mix}");
        assert!(
            said(&out).contains("--mix must be a WAV file"),
            "{mix}: {}",
            said(&out)
        );
    }
    // Supplied captions come as a pair.
    let out = compose(
        &s,
        "plan.json",
        "d4",
        &["--preview", "--captions-vtt", "plan.json"],
    );
    assert_eq!(code(&out), 1);
    assert!(said(&out).contains("supply both --captions-vtt and --captions-srt"));
    // An unaffordable budget names the figures it measured.
    let out = compose(
        &s,
        "plan.json",
        "d5",
        &[
            "--preview",
            "--profile",
            "custom",
            "--budget-mb-per-min",
            "0.001",
        ],
    );
    assert_eq!(code(&out), 1);
    assert!(said(&out).contains("CRF 34"), "{}", said(&out));
    let left: Vec<String> = listing(&s.0)
        .into_iter()
        .filter(|name| {
            name.starts_with('.') || ["d0", "d2", "d3", "d4", "d5"].contains(&name.as_str())
        })
        .collect();
    assert_eq!(left, Vec::<String>::new(), "a failed run left something");
}

#[test]
#[ignore = "needs ffmpeg with libx264, ffprobe and a system font"]
fn validation_refuses_what_cannot_be_rendered_as_planned() {
    let s = Scratch::new("validate");
    let outside = Scratch::new("validate-outside");
    production(&s);
    let ok = validate(&s, &five_kinds(), &[]);
    assert_eq!(code(&ok), 0, "{}", said(&ok));
    let refused = |plan: &Value, extra: &[&str], why: &str| {
        let out = validate(&s, plan, extra);
        assert_eq!(code(&out), 1, "{why}: {}", said(&out));
        assert!(said(&out).contains(why), "{why}: {}", said(&out));
    };
    // A hold shorter than its beat, beyond the freeze cap.
    let mut plan = five_kinds();
    plan["scenes"][4]["beats"][0]["duration"] = json!(6.0);
    refused(&plan, &[], "re-record with hold");
    let allowed = validate(&s, &plan, &["--freeze-cap", "3"]);
    assert_eq!(code(&allowed), 0, "{}", said(&allowed));
    // A callout placed over its own target.
    let mut plan = five_kinds();
    plan["scenes"][4]["beats"][1]["callout"]["place"] = json!({"x": 500, "y": 250});
    refused(&plan, &[], "tour/ch2");
    // Evidence outside the repository, and a missing asset.
    let mut plan = five_kinds();
    plan["scenes"][0]["evidence"] = json!(["../outside.txt"]);
    refused(&plan, &[], "invalid source evidence");
    let mut plan = five_kinds();
    plan["scenes"][3]["asset"] = json!("absent.mp4");
    refused(&plan, &[], "missing asset: absent.mp4");
    // Narration longer than its scene.
    let at = |name: &str| s.path(name).to_str().unwrap().to_owned();
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:duration=3",
        &at("long.wav"),
    ]);
    let mut plan = five_kinds();
    plan["scenes"][0]["audio"] = json!("long.wav");
    refused(&plan, &[], "narration exceeds scene duration");
    // A title over two lines; a caption too long to read in the scene.
    let mut plan = five_kinds();
    plan["scenes"][0]["title"] = json!("word ".repeat(60));
    refused(&plan, &[], "title exceeds two lines");
    let mut plan = five_kinds();
    plan["scenes"][0]["narration"] = json!("A complex explanation takes time to read. ".repeat(6));
    refused(&plan, &[], "for readability");

    // A picture must be one PNG or JPEG: text under that name, a video under
    // that name and a picture under another name are each refused.
    s.write("words.png", "not a picture");
    fs::copy(s.path("clip.mp4"), s.path("clip.png")).unwrap();
    fs::copy(s.path("shot%03d.png"), s.path("shot.bin")).unwrap();
    for asset in ["words.png", "clip.png", "shot.bin"] {
        let mut plan = five_kinds();
        plan["scenes"][2]["asset"] = json!(asset);
        refused(&plan, &[], "one PNG or JPEG file");
    }
    // A video or a capture must be one container file: a concat list, a
    // playlist and a still are refused before any is decoded.
    s.write(
        "list.mp4",
        &format!("ffconcat version 1.0\nfile '{}'\n", at("clip.mp4")),
    );
    s.write(
        "play.mp4",
        "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\nclip.mp4\n#EXT-X-ENDLIST\n",
    );
    for asset in ["list.mp4", "play.mp4", "shot%03d.png"] {
        let mut plan = five_kinds();
        plan["scenes"][3]["asset"] = json!(asset);
        refused(
            &plan,
            &[],
            "A production file must be one Matroska, WebM, MP4 or QuickTime",
        );
        let mut plan = five_kinds();
        plan["scenes"][4]["asset"] = json!(asset);
        refused(
            &plan,
            &[],
            "A production file must be one Matroska, WebM, MP4 or QuickTime",
        );
    }
    // An asset, an events file, narration audio or a font that is a link out
    // of the root, an absolute path outside it and one with `..` are refused.
    outside.write(
        "events.json",
        &fs::read_to_string(s.path("events.json")).unwrap(),
    );
    fs::copy(s.path("clip.mp4"), outside.path("clip.mp4")).unwrap();
    fs::copy(s.path("voice.wav"), outside.path("voice.wav")).unwrap();
    symlink(outside.path("clip.mp4"), s.path("linked.mp4")).unwrap();
    symlink(outside.path("events.json"), s.path("linked-events.json")).unwrap();
    symlink(outside.path("voice.wav"), s.path("linked.wav")).unwrap();
    symlink(&outside.0, s.path("away")).unwrap();
    let absolute = outside.path("clip.mp4").to_str().unwrap().to_owned();
    for asset in [
        "linked.mp4",
        "away/clip.mp4",
        "../clip.mp4",
        absolute.as_str(),
    ] {
        let mut plan = five_kinds();
        plan["scenes"][3]["asset"] = json!(asset);
        let out = validate(&s, &plan, &[]);
        assert_eq!(code(&out), 1, "{asset}");
        assert!(
            said(&out).contains("production root") || said(&out).contains("unsafe receipt path"),
            "{asset}: {}",
            said(&out)
        );
    }
    let mut plan = five_kinds();
    plan["scenes"][4]["events"] = json!("linked-events.json");
    refused(
        &plan,
        &[],
        "leaves the production root through a symbolic link",
    );
    let mut plan = five_kinds();
    plan["scenes"][0]["audio"] = json!("linked.wav");
    refused(
        &plan,
        &[],
        "leaves the production root through a symbolic link",
    );
    let mut plan = five_kinds();
    plan["font_file"] = json!("away/font.ttf");
    refused(
        &plan,
        &[],
        "leaves the production root through a symbolic link",
    );
    // Version 1 plans keep their rules: no journey, no unknown kind.
    let mut plan = five_kinds();
    plan["schema_version"] = json!(1);
    let out = validate(&s, &plan, &[]);
    assert_eq!(code(&out), 1, "a journey scene needs schema version 2");
    let mut plan = five_kinds();
    plan["scenes"][0]["kind"] = json!("hologram");
    refused(&plan, &[], "unsupported scene kind");
}

#[test]
#[ignore = "needs ffmpeg with libx264 and drawtext, ffprobe and a system font"]
fn a_repository_outside_the_root_is_named_not_located_and_the_root_is_not_the_working_directory() {
    let s = Scratch::new("external");
    let repo = Scratch::new("external-repo");
    repo.write("source.txt", "x = 1\n");
    // A repository outside the production root is a checkout: `.git` holds HEAD.
    repo.write(".git/HEAD", "ref: refs/heads/main\n");
    fs::create_dir(s.path("production")).unwrap();
    let plan = json!({"schema_version": 2, "title": "T", "audience": "A",
      "repo_root": repo.0.to_str().unwrap(), "width": 640, "height": 360, "fps": 10,
      "scenes": [{"id": "intro", "kind": "title", "duration": 2, "title": "Outside",
                  "narration": "A plain sentence.", "evidence": ["source.txt"]}]});
    s.write("production/plan.json", &plan.to_string());
    // Run from the parent: every relative path is relative to --root.
    let out = run(
        &s.0,
        &[
            "explainer-compose",
            "compose",
            "plan.json",
            "--root",
            "production",
            "--preview",
            "--output",
            "delivery",
        ],
    );
    assert_eq!(code(&out), 0, "{}", said(&out));
    assert!(s.path("production/delivery/explainer.mp4").is_file());
    assert!(!s.path("delivery").exists());
    let delivered = s.json("production/delivery/plan.json");
    let name = repo.0.file_name().unwrap().to_str().unwrap();
    assert_eq!(delivered["repo_root"], format!("external:{name}"));
    for file in [
        "plan.json",
        "receipt.json",
        "chapters.json",
        "transcript.md",
    ] {
        let text = fs::read_to_string(s.path("production/delivery").join(file)).unwrap();
        assert!(
            !text.contains(repo.0.to_str().unwrap()),
            "{file} names the repository's path"
        );
        assert!(
            !text.contains(s.0.to_str().unwrap()),
            "{file} names the root's path"
        );
    }
    let receipt = s.json("production/delivery/receipt.json");
    assert_eq!(receipt["sources"]["source.txt"], sha(b"x = 1\n"));
    // The same through the environment variable.
    let out = command(
        &s.0,
        &["explainer-compose", "validate", "plan.json", "--preview"],
    )
    .env("STRATUM_VIDEO_ROOT", s.path("production"))
    .output()
    .unwrap();
    assert_eq!(code(&out), 0, "{}", said(&out));
    // Evidence that is a link out of the repository is refused.
    symlink(s.path("production/plan.json"), repo.path("linked.txt")).unwrap();
    let mut bad = plan.clone();
    bad["scenes"][0]["evidence"] = json!(["linked.txt"]);
    s.write("production/bad.json", &bad.to_string());
    let out = run(
        &s.0,
        &[
            "explainer-compose",
            "validate",
            "bad.json",
            "--root",
            "production",
            "--preview",
        ],
    );
    assert_eq!(code(&out), 1);
    assert!(
        said(&out).contains("invalid source evidence"),
        "{}",
        said(&out)
    );
}

/// A two-second delivery whose title is `title`, made with the compositor.
fn titled_delivery(s: &Scratch, title: &str) {
    s.write("source.txt", "x = 1\n");
    let plan = json!({"schema_version": 2, "title": "T", "audience": "A", "repo_root": ".",
      "width": 1280, "height": 720, "fps": 10,
      "scenes": [{"id": "intro", "kind": "title", "duration": 3, "title": title,
                  "narration": "A plain sentence.", "evidence": ["source.txt"]}]});
    s.write("plan.json", &plan.to_string());
    let out = compose(
        s,
        "plan.json",
        "delivery",
        &["--preview", "--profile", "web"],
    );
    assert_eq!(code(&out), 0, "{}", said(&out));
}

fn gate(s: &Scratch, out: &str, extra: &[&str]) -> Output {
    let mut args = vec![
        "render-gate",
        "delivery/explainer.mp4",
        "--plan",
        "delivery/plan.json",
        "--out",
        out,
    ];
    args.extend_from_slice(extra);
    run(&s.0, &args)
}

#[test]
#[ignore = "needs ffmpeg, ffprobe, a system font and an ELF tesseract with English data on PATH"]
fn the_gate_reads_the_frames_and_fails_on_a_denied_term_or_a_failing_page() {
    let s = Scratch::new("gate-ocr");
    titled_delivery(&s, "Project Bluebird quarterly review");
    s.write("deny.txt", "bluebird\n\nplain sentence\nnot-present\n");
    let delivered = listing(&s.path("delivery"));
    // A clean run: every check that can run passes, and the report is private.
    let out = gate(&s, "review", &["--require-ocr"]);
    assert_eq!(code(&out), 0, "{}", said(&out));
    let report = s.json("review/render-gate.json");
    assert_eq!(report["schema"], "render-gate/1");
    assert_eq!(report["verdict"], "PASS");
    assert_eq!(report["checks"]["failing"]["verdict"], "PASS");
    assert_eq!(report["checks"]["failing"]["frames_read"], 3);
    assert_eq!(report["checks"]["deny"]["verdict"], "NOT_RUN");
    assert_eq!(report["checks"]["size"]["verdict"], "PASS");
    assert_eq!(report["checks"]["streams"]["verdict"], "PASS");
    assert_eq!(report["provisional"], true);
    use std::os::unix::fs::PermissionsExt;
    let mode = |name: &str| fs::metadata(s.path(name)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode("review"), 0o700);
    assert_eq!(mode("review/render-gate.json"), 0o600);
    assert_eq!(
        listing(&s.path("review")),
        [
            "contact-sheet.png",
            "frames",
            "frames.json",
            "render-gate.json"
        ]
    );
    let frames = s.json("review/frames.json");
    for frame in frames["frames"].as_array().unwrap() {
        assert!(
            s.path("review")
                .join(frame["file"].as_str().unwrap())
                .is_file()
        );
    }
    // A denied term drawn into the picture is found in a frame and in a text file.
    let out = gate(
        &s,
        "review-deny",
        &["--deny", "deny.txt", "--text", "delivery/transcript.md"],
    );
    assert_eq!(code(&out), 1, "{}", said(&out));
    let report = s.json("review-deny/render-gate.json");
    assert_eq!(report["verdict"], "FAIL");
    let hits = report["checks"]["deny"]["hits"].as_array().unwrap();
    assert!(
        hits.iter()
            .any(|h| h["term"] == "bluebird" && h["source"] == "frame"),
        "{hits:?}"
    );
    assert!(
        hits.iter()
            .any(|h| h["term"] == "plain sentence" && h["source"] == "transcript.md"),
        "{hits:?}"
    );
    assert!(hits.iter().all(|h| h["term"] != "not-present"));
    // The delivery was read, never written.
    assert_eq!(listing(&s.path("delivery")), delivered);

    // A page that reads as failing fails the gate unless the phrase is allowed.
    let failing = Scratch::new("gate-failing");
    titled_delivery(&failing, "Error 503 Service Unavailable");
    let out = gate(&failing, "review", &[]);
    assert_eq!(code(&out), 1, "{}", said(&out));
    let report = failing.json("review/render-gate.json");
    assert_eq!(report["checks"]["failing"]["verdict"], "FAIL");
    assert_eq!(
        report["checks"]["failing"]["hits"][0]["reason"],
        "status code"
    );
    let out = gate(
        &failing,
        "review-allowed",
        &["--allow-text", "service unavailable"],
    );
    assert_eq!(code(&out), 0, "{}", said(&out));
    // A budget the file does not meet is a FAIL of the size check alone.
    let out = gate(
        &failing,
        "review-budget",
        &["--allow-text", "503", "--budget-mb-per-min", "0.0001"],
    );
    assert_eq!(code(&out), 1);
    let report = failing.json("review-budget/render-gate.json");
    assert_eq!(report["checks"]["size"]["verdict"], "FAIL");
    assert_eq!(report["checks"]["failing"]["verdict"], "PASS");
}

/// A directory holding links to the real `ffmpeg` and `ffprobe` and nothing
/// else, to stand for a system without Tesseract.
fn ffmpeg_only(s: &Scratch) -> PathBuf {
    let bin = s.path("bin");
    fs::create_dir(&bin).unwrap();
    for name in ["ffmpeg", "ffprobe"] {
        let found = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|dir| dir.join(name))
            .find(|path| path.is_file())
            .unwrap();
        symlink(fs::canonicalize(found).unwrap(), bin.join(name)).unwrap();
    }
    bin
}

#[test]
#[ignore = "needs ffmpeg with libx264 and drawtext, ffprobe and a system font"]
fn without_tesseract_the_text_checks_are_not_run_or_fail_and_never_pass() {
    let s = Scratch::new("gate-no-ocr");
    titled_delivery(&s, "A quiet title");
    s.write("deny.txt", "quiet\nplain sentence\n");
    let bin = ffmpeg_only(&s);
    let gate = |out: &str, extra: &[&str]| {
        let mut args = vec![
            "render-gate",
            "delivery/explainer.mp4",
            "--plan",
            "delivery/plan.json",
            "--out",
            out,
        ];
        args.extend_from_slice(extra);
        command(&s.0, &args).env("PATH", &bin).output().unwrap()
    };
    let out = gate("r1", &["--deny", "deny.txt"]);
    assert_eq!(code(&out), 0, "{}", said(&out));
    let report = s.json("r1/render-gate.json");
    assert_eq!(report["checks"]["failing"]["verdict"], "NOT_RUN");
    assert_eq!(report["checks"]["deny"]["verdict"], "NOT_RUN");
    let reason = report["checks"]["failing"]["reason"].as_str().unwrap();
    assert!(reason.contains("tesseract was not run"), "{reason}");
    assert!(
        reason.contains("not in any absolute directory of PATH"),
        "{reason}"
    );
    assert_eq!(report["checks"]["streams"]["verdict"], "PASS");
    assert!(s.path("r1/contact-sheet.png").is_file());
    assert!(!s.path("r1/.ocr").exists());
    // Required, its absence fails; a text file is still scanned.
    let out = gate("r2", &["--require-ocr", "--deny", "deny.txt"]);
    assert_eq!(code(&out), 1);
    let report = s.json("r2/render-gate.json");
    assert_eq!(report["checks"]["failing"]["verdict"], "FAIL");
    assert_eq!(report["checks"]["deny"]["verdict"], "FAIL");
    let out = gate(
        "r3",
        &["--deny", "deny.txt", "--text", "delivery/transcript.md"],
    );
    assert_eq!(code(&out), 1);
    let report = s.json("r3/render-gate.json");
    assert_eq!(
        report["checks"]["deny"]["hits"][0]["term"],
        "plain sentence"
    );
    assert_eq!(
        report["checks"]["deny"]["hits"][0]["source"],
        "transcript.md"
    );
    // A wrapper script named tesseract is not started: it is not run, and said so.
    fs::write(bin.join("tesseract"), "#!/bin/sh\necho forged\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(bin.join("tesseract"), fs::Permissions::from_mode(0o755)).unwrap();
    let out = gate("r4", &["--require-ocr"]);
    assert_eq!(code(&out), 1);
    let reason = s.json("r4/render-gate.json")["checks"]["failing"]["reason"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(reason.contains("is not an ELF program"), "{reason}");
    // A video that is not one container file is an error, not a verdict.
    s.write(
        "delivery/list.mp4",
        "ffconcat version 1.0\nfile 'explainer.mp4'\n",
    );
    let out = command(
        &s.0,
        &[
            "render-gate",
            "delivery/list.mp4",
            "--plan",
            "delivery/plan.json",
            "--out",
            "r5",
        ],
    )
    .env("PATH", &bin)
    .output()
    .unwrap();
    assert_eq!(code(&out), 2);
    assert!(!s.path("r5").exists());
}

/// The skill's own text: every command line in its `sh` blocks is run as it
/// is printed, with `stratum-video` on `PATH`, in a fresh directory that
/// holds the skill's example plan. The takes the text asks a reader to
/// record are generated tones.
#[test]
#[ignore = "needs sh, ffmpeg, ffprobe, a system font and an ELF tesseract with English data on PATH"]
fn the_skill_text_runs_as_printed() {
    let skill = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/media/codebase-video");
    let text = fs::read_to_string(skill.join("SKILL.md")).unwrap();
    let mut blocks = Vec::new();
    let mut rest = text.as_str();
    while let Some(start) = rest.find("```sh\n") {
        let body = &rest[start + 6..];
        let end = body.find("```").unwrap();
        blocks.push(body[..end].to_owned());
        rest = &body[end + 3..];
    }
    assert_eq!(blocks.len(), 2, "the script step, then the assembly");
    let s = Scratch::new("skill");
    fs::copy(skill.join("example.json"), s.path("plan.json")).unwrap();
    // `stratum-video` as a reader would have it: a name on PATH.
    let bin = s.path(".bin");
    fs::create_dir(&bin).unwrap();
    symlink(VIDEO, bin.join("stratum-video")).unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin.clone())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let shell = |block: &str| {
        let out = Command::new("sh")
            .args(["-eu", "-c", block])
            .current_dir(&s.0)
            .env("PATH", &path)
            .env_remove("STRATUM_VIDEO_ROOT")
            .output()
            .unwrap();
        assert!(out.status.success(), "{block}\n{}", said(&out));
    };
    for line in blocks.iter().flat_map(|block| block.lines()) {
        assert!(
            line.starts_with("stratum-video ") || line == "mkdir takes",
            "a command that is not the published one: {line}"
        );
    }
    shell(&blocks[0]);
    for (call, row) in s.json("script.json")["sentences"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let samples = (0..24_000 * (2 + call))
            .map(|i| ((i as f64 / 24_000.0 * 220.0 * std::f64::consts::TAU).sin() * 9000.0) as i16)
            .collect();
        let wav = Pcm {
            rate: 24_000,
            samples,
        }
        .to_wav();
        fs::write(s.path("takes").join(row["file"].as_str().unwrap()), wav).unwrap();
    }
    shell(&blocks[1]);
    for made in [
        "edit/mix.wav",
        "edit/en.vtt",
        "delivery/explainer.mp4",
        "delivery/poster.jpg",
        "delivery/receipt.json",
        "review/contact-sheet.png",
    ] {
        assert!(fs::metadata(s.path(made)).unwrap().len() > 0, "{made}");
    }
    let report = s.json("review/render-gate.json");
    for check in ["streams", "size", "failing"] {
        assert_eq!(report["checks"][check]["verdict"], "PASS", "{check}");
    }
    assert_eq!(
        s.json("delivery/receipt.json")["caption_timing"],
        "sentence-timed"
    );
    // The silent draft the text offers when there is no audio.
    let draft = text
        .split('`')
        .find(|span| {
            span.starts_with("stratum-video explainer-compose compose plan.json --preview")
        })
        .expect("the preview command");
    shell(draft);
    assert_eq!(s.json("preview/receipt.json")["status"], "preview");
}

/// A one-scene plan showing the picture `asset`.
fn picture_plan(asset: &str) -> Value {
    json!({"schema_version": 2, "title": "T", "audience": "A", "repo_root": ".",
      "width": 640, "height": 360, "fps": 10,
      "scenes": [{"id": "screen", "kind": "image", "duration": 2, "title": "A screen",
                  "asset": asset, "narration": "A plain sentence.", "evidence": ["source.txt"]}]})
}

#[test]
#[ignore = "needs ffmpeg with libx264 and drawtext, ffprobe and a system font"]
fn a_picture_that_cannot_be_decoded_is_refused_at_once_by_validate_and_compose() {
    let s = Scratch::new("undecodable");
    production(&s);
    let whole = fs::read(s.path("shot%03d.png")).unwrap();
    fs::write(s.path("whole.png"), &whole).unwrap();
    // Cut short, and a PNG signature followed by anything.
    fs::write(s.path("short.png"), &whole[..whole.len() / 2]).unwrap();
    let mut junk = whole[..8].to_vec();
    junk.extend(std::iter::repeat_n(0x5a_u8, 9000));
    fs::write(s.path("junk.png"), junk).unwrap();
    let before = listing(&s.0);
    for bad in ["short.png", "junk.png"] {
        let plan = picture_plan(bad);
        let started = std::time::Instant::now();
        let out = validate(&s, &plan, &["--preview"]);
        assert_eq!(code(&out), 1, "{bad}: {}", said(&out));
        let why = format!("screen: {bad}: the picture cannot be decoded");
        assert!(said(&out).contains(&why), "{}", said(&out));
        assert!(said(&out).contains("Export it again as PNG or JPEG"));
        let out = compose(&s, "check.json", "delivery", &["--preview"]);
        assert_eq!(code(&out), 1, "{bad}: {}", said(&out));
        assert!(said(&out).contains(&why), "{}", said(&out));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "{bad} took {:?}",
            started.elapsed()
        );
        fs::remove_file(s.path("check.json")).unwrap();
        // No delivery and no scratch directory is left.
        assert_eq!(listing(&s.0), before);
    }
    let out = validate(&s, &picture_plan("whole.png"), &["--preview"]);
    assert_eq!(code(&out), 0, "{}", said(&out));
}

/// A font FFmpeg can load, from the directories the compositor searches.
fn system_font() -> PathBuf {
    fn find(dir: &Path) -> Option<PathBuf> {
        let mut entries: Vec<PathBuf> = fs::read_dir(dir)
            .ok()?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        entries.sort();
        entries.iter().find_map(|path| {
            if path.is_dir() {
                find(path)
            } else {
                (path.extension()? == "ttf").then(|| path.clone())
            }
        })
    }
    find(Path::new("/usr/share/fonts")).expect("a TrueType font under /usr/share/fonts")
}

#[test]
#[ignore = "needs ffmpeg with libx264 and drawtext, ffprobe and a system font"]
fn a_font_ffmpeg_cannot_load_stops_the_render_and_the_receipt_names_the_font_drawn_with() {
    let s = Scratch::new("font");
    s.write("source.txt", "x = 1\n");
    let mut plan = titles(1, 2.0, ".", "source.txt");
    plan["font_file"] = json!("face.ttf");
    s.write("plan.json", &plan.to_string());
    let render = || compose(&s, "plan.json", "delivery", &["--preview"]);
    let check = || {
        run(
            &s.0,
            &["explainer-compose", "validate", "plan.json", "--preview"],
        )
    };
    // Not a font at all: refused by its first bytes, by both subcommands.
    s.write("face.ttf", "notafont");
    for out in [check(), render()] {
        assert_eq!(code(&out), 1, "{}", said(&out));
        assert!(
            said(&out).contains("face.ttf is not a TrueType or OpenType font file"),
            "{}",
            said(&out)
        );
    }
    let real = fs::read(system_font()).unwrap();
    // The first bytes of a font and noise, a real font cut short, an OpenType signature
    // and zeros, and a real font with no units per em (which FreeType refuses, so that
    // FFmpeg would draw the title with a font of its own choosing): none reads as a font
    // here, both subcommands say so, and FFmpeg is not asked.
    let mut fake = vec![0u8, 1, 0, 0];
    fake.extend(std::iter::repeat_n(0x5a_u8, 3000));
    let mut zeros = b"OTTO".to_vec();
    zeros.resize(4000, 0);
    let directory = 12 + 16 * usize::from(u16::from_be_bytes([real[4], real[5]]));
    let head = (12..directory)
        .step_by(16)
        .find(|&at| &real[at..at + 4] == b"head")
        .unwrap();
    let head = u32::from_be_bytes(real[head + 8..head + 12].try_into().unwrap()) as usize;
    let mut unscaled = real.clone();
    unscaled[head + 18..head + 20].fill(0);
    for bad in [
        &fake[..],
        &real[..real.len() / 2],
        &zeros[..],
        &unscaled[..],
    ] {
        fs::write(s.path("face.ttf"), bad).unwrap();
        for out in [check(), render()] {
            assert_eq!(code(&out), 1, "{}", said(&out));
            let said = said(&out);
            assert!(
                said.contains("the font face.ttf cannot be used: ") && !said.contains("FFmpeg"),
                "{said}"
            );
        }
        assert!(!s.path("delivery").exists());
        assert_eq!(listing(&s.0), ["face.ttf", "plan.json", "source.txt"]);
    }
    // A real font: the title is drawn with it and the receipt carries its digest.
    fs::write(s.path("face.ttf"), &real).unwrap();
    let out = render();
    assert_eq!(code(&out), 0, "{}", said(&out));
    let receipt = s.json("delivery/receipt.json");
    assert_eq!(
        receipt["font"],
        json!({"from": "plan", "file": "face.ttf", "sha256": sha(&real)})
    );
}

#[test]
#[ignore = "needs ffmpeg with libx264 and drawtext, ffprobe and a system font"]
fn words_that_look_like_paths_are_words_and_paths_that_are_absolute_are_refused() {
    let s = Scratch::new("words");
    s.write("source.txt", "x = 1\n");
    for (n, title) in [
        "/health returns 200",
        "A: the first step",
        "C:\\temp and /etc",
    ]
    .iter()
    .enumerate()
    {
        let mut plan = titles(1, 2.0, ".", "source.txt");
        plan["title"] = json!(title);
        plan["audience"] = json!("/dev readers");
        plan["scenes"][0]["title"] = json!(title);
        plan["scenes"][0]["narration"] = json!(format!("{title}."));
        s.write("plan.json", &plan.to_string());
        let output = format!("delivery-{n}");
        let out = compose(&s, "plan.json", &output, &["--preview"]);
        assert_eq!(code(&out), 0, "{title}: {}", said(&out));
        assert_eq!(s.json(&format!("{output}/plan.json"))["title"], *title);
        assert!(s.path(&output).join("receipt.json").is_file());
    }
    // A path field is still held to the rule, and by `validate`, before any encode.
    let plan = titles(1, 2.0, ".", "/etc/hostname");
    let out = validate(&s, &plan, &["--preview"]);
    assert_eq!(code(&out), 1, "{}", said(&out));
    assert!(said(&out).contains("/etc/hostname"), "{}", said(&out));
}

#[test]
#[ignore = "needs ffmpeg with libx264 and drawtext, ffprobe and a system font"]
fn a_chapter_at_the_very_end_has_its_frame_and_a_gate_that_fails_leaves_no_review() {
    let s = Scratch::new("gate-end");
    titled_delivery(&s, "The end");
    let mut chapters = s.json("delivery/chapters.json");
    // Three seconds at ten frames a second: these chapters ask for frames past the last.
    chapters["chapters"] = json!([
        {"id": "intro", "t": 0.0, "title": "Start"},
        {"id": "late", "t": 1.69, "title": "Late"},
        {"id": "last", "t": 2.95, "title": "Last"}]);
    s.write("late.json", &chapters.to_string());
    let out = gate(&s, "review", &["--chapters", "late.json"]);
    assert_eq!(code(&out), 0, "{}", said(&out));
    let frames = s.json("review/frames.json");
    let frames = frames["frames"].as_array().unwrap();
    for label in ["chapter-late", "chapter-last"] {
        let frame = frames.iter().find(|f| f["label"] == label).unwrap();
        assert!(frame["t"].as_f64().unwrap() <= 2.85, "{frame}");
        assert!(
            s.path("review")
                .join(frame["file"].as_str().unwrap())
                .is_file()
        );
    }
    // A video cut short: the frames near its declared end cannot be read. The gate fails
    // and removes the review directory it had begun.
    let whole = s.path("cut/whole.mkv");
    fs::create_dir(s.path("cut")).unwrap();
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=320x180:rate=10",
        "-t",
        "6",
        "-c:v",
        "libx264",
        "-g",
        "10",
        whole.to_str().unwrap(),
    ]);
    let bytes = fs::read(&whole).unwrap();
    fs::write(
        s.path("cut/explainer.mkv"),
        &bytes[..bytes.len() * 55 / 100],
    )
    .unwrap();
    fs::remove_file(&whole).unwrap();
    s.write(
        "cut/plan.json",
        &json!({"scenes": [{"id": "a", "duration": 6.0}]}).to_string(),
    );
    let out = run(
        &s.0,
        &[
            "render-gate",
            "cut/explainer.mkv",
            "--plan",
            "cut/plan.json",
            "--out",
            "cut-review",
        ],
    );
    assert_eq!(code(&out), 2, "{}", said(&out));
    assert!(
        said(&out).contains("no frame could be read at"),
        "{}",
        said(&out)
    );
    assert!(!s.path("cut-review").exists());
    // `--delivery .` is the production root, which no review directory is outside.
    let out = gate(&s, "review-2", &["--delivery", "."]);
    assert_eq!(code(&out), 2);
    assert!(
        said(&out).contains("the review directory must be outside the delivery directory"),
        "{}",
        said(&out)
    );
}

#[test]
#[ignore = "needs ffmpeg and ffprobe on PATH"]
fn a_bed_that_is_not_one_audio_file_is_refused_by_name() {
    let s = Scratch::new("mix-bed-kind");
    write_audio_plan(&s, true);
    record_takes(&s.0);
    assert_eq!(code(&assemble(&s.0, "edit", &[])), 0);
    // A directory, then a named pipe: neither is opened.
    fs::create_dir_all(s.path("audio/bed.wav")).unwrap();
    let out = run(&s.0, &mix_args("edit/mix.wav"));
    assert_eq!(code(&out), 1, "{}", said(&out));
    assert!(
        said(&out).contains("music bed audio/bed.wav is not a regular file"),
        "{}",
        said(&out)
    );
    fs::remove_dir(s.path("audio/bed.wav")).unwrap();
    let made = Command::new("mkfifo")
        .arg(s.path("audio/bed.wav"))
        .status()
        .unwrap();
    assert!(made.success());
    let out = run(&s.0, &mix_args("edit/mix.wav"));
    assert_eq!(code(&out), 1, "{}", said(&out));
    assert!(
        said(&out).contains("music bed audio/bed.wav is not a regular file"),
        "{}",
        said(&out)
    );
    assert!(!s.path("edit/mix.wav").exists());
    assert!(!s.path("edit/mix-receipt.json").exists());
}

#[test]
#[ignore = "needs ffmpeg with libx264 and ffprobe on PATH"]
fn a_video_that_holds_more_than_it_declares_fails_the_gate_and_the_report_says_so() {
    let s = Scratch::new("gate-undeclared");
    fs::create_dir(s.path("delivery")).unwrap();
    let video = s.path("delivery/explainer.mkv");
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=64x64:rate=2:duration=12",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:duration=12",
        "-c:v",
        "libx264",
        "-g",
        "2",
        "-c:a",
        "aac",
        video.to_str().unwrap(),
    ]);
    // An honest file passes the streams check but for its missing captions.
    s.write(
        "delivery/plan.json",
        &json!({"scenes": [{"id": "a", "duration": 12.0}]}).to_string(),
    );
    let out = gate_mkv(&s, "honest");
    assert_eq!(code(&out), 1, "{}", said(&out));
    let streams = s.json("honest/render-gate.json")["checks"]["streams"].clone();
    assert_eq!(streams["missing"], json!(["subtitle"]));
    assert!(streams.get("undeclared").is_none(), "{streams}");
    // The same file with its Duration element set to one second, and a plan to match.
    let mut bytes = fs::read(&video).unwrap();
    let at = bytes
        .windows(3)
        .position(|w| w == [0x44, 0x89, 0x88])
        .expect("the file has a Duration element");
    bytes[at + 3..at + 11].copy_from_slice(&1000.0_f64.to_be_bytes());
    fs::write(&video, bytes).unwrap();
    assert!((seconds(&ffprobe(&video)) - 1.0).abs() < 0.01);
    s.write(
        "delivery/plan.json",
        &json!({"scenes": [{"id": "a", "duration": 1.0}]}).to_string(),
    );
    let out = gate_mkv(&s, "review");
    assert_eq!(code(&out), 1, "{}", said(&out));
    assert!(said(&out).contains("streams: FAIL"), "{}", said(&out));
    let streams = s.json("review/render-gate.json")["checks"]["streams"].clone();
    assert_eq!(streams["verdict"], "FAIL");
    assert_eq!(streams["duration"], 1.0);
    assert_eq!(streams["undeclared"]["declared_seconds"], 1.0);
    assert_eq!(streams["undeclared"]["held_seconds"], 12.0);
    assert!(
        streams["undeclared"]["reason"]
            .as_str()
            .unwrap()
            .contains("holds more picture than the length its container declares")
    );
}

fn gate_mkv(s: &Scratch, out: &str) -> Output {
    run(
        &s.0,
        &[
            "render-gate",
            "delivery/explainer.mkv",
            "--plan",
            "delivery/plan.json",
            "--out",
            out,
        ],
    )
}
