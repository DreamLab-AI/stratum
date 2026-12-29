//! `stratum-video` end to end: the dispatcher, each tool that needs no media,
//! and (ignored without ffmpeg) the skill's walkthrough on synthetic clips.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// A directory removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("stratum-video-{tag}-{}", std::process::id()));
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
    fn sha(&self, name: &str) -> String {
        format!("{:x}", Sha256::digest(fs::read(self.path(name)).unwrap()))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The skill's examples: in a built store when `STRATUM_STORE` names one,
/// otherwise in whichever module of this repository holds the skill.
/// The audio packet hashes of a clip, read by the library. This test program
/// has no sandbox entry of its own, so it names the built one as its launcher.
fn packet_hashes(path: &Path) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    stratum_video::jail::set_launcher(Path::new(env!("CARGO_BIN_EXE_stratum-video")));
    stratum_video::media::audio_packet_hashes(path)
}

fn examples() -> PathBuf {
    let name = "video-production/examples";
    if let Some(store) = std::env::var_os("STRATUM_STORE") {
        return PathBuf::from(store).join(name);
    }
    let modules = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../skills");
    fs::read_dir(&modules)
        .unwrap()
        .map(|module| module.unwrap().path().join(name))
        .find(|path| path.exists())
        .unwrap_or_else(|| panic!("no {name} in any module under {}", modules.display()))
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stratum-video"))
        .args(args)
        .current_dir(dir)
        .env_remove("STRATUM_VIDEO_ROOT")
        .output()
        .unwrap()
}

fn code(out: &Output) -> i32 {
    out.status.code().unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

fn hex(byte: char) -> String {
    std::iter::repeat_n(byte, 64).collect()
}

#[test]
fn the_dispatcher_names_every_tool_and_refuses_an_unknown_one() {
    let dir = Scratch::new("dispatch");
    let help = run(&dir.0, &["--help"]);
    assert_eq!(code(&help), 0);
    for tool in [
        "scene-exchange",
        "prompt-lint",
        "window-plan",
        "generation-cache",
        "guide-check",
        "review-cut",
        "stitch",
        "seam-qa",
        "render-cache",
        "contract-check",
        "explainer-narrate",
        "programme-mix",
        "explainer-captions",
        "explainer-compose",
        "render-gate",
    ] {
        assert!(
            stdout(&help).contains(tool),
            "{tool} missing from the usage"
        );
    }
    let none = run(&dir.0, &[]);
    assert_eq!(code(&none), 2);
    assert!(stderr(&none).contains("usage: stratum-video TOOL"));
    let unknown = run(&dir.0, &["render"]);
    assert_eq!(code(&unknown), 2);
    assert!(stderr(&unknown).contains("unknown tool"));
    let version = run(&dir.0, &["--version"]);
    assert_eq!(
        stdout(&version).trim(),
        format!("stratum-video {}", env!("CARGO_PKG_VERSION"))
    );
    // Each tool answers a bad call with its own usage and a failure status
    // (generation-cache prints its usage and succeeds, as its crate does).
    assert_eq!(code(&run(&dir.0, &["generation-cache"])), 0);
    for (args, status) in [
        (&["scene-exchange"][..], 1),
        (&["prompt-lint"][..], 2),
        (&["window-plan"][..], 1),
        (&["guide-check"][..], 1),
        (&["review-cut"][..], 1),
        (&["stitch"][..], 1),
        (&["seam-qa"][..], 3),
        (&["render-cache"][..], 1),
        (&["contract-check"][..], 1),
        (&["explainer-narrate"][..], 1),
        (&["programme-mix"][..], 1),
        (&["explainer-captions"][..], 1),
        (&["explainer-compose"][..], 1),
        (&["render-gate"][..], 2),
    ] {
        let out = run(&dir.0, args);
        assert_eq!(code(&out), status, "{args:?}: {}", stderr(&out));
    }
}

#[test]
fn the_skill_scene_validates_and_compiles_against_a_complete_observation() {
    let dir = Scratch::new("scene");
    let scene = examples().join("scene.json");
    let scene_arg = scene.to_str().unwrap();
    let out = run(&dir.0, &["scene-exchange", "validate", scene_arg]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "valid bench: 2 objects, 1 views");

    let identity = json!([[1, 0, 0, 0], [0, 1, 0, 0], [0, 0, 1, 0], [0, 0, 0, 1]]);
    let observation = |scene_sha: &str| {
        json!({"schema": "scene-observation/1", "scene_sha256": scene_sha, "views": [
            {"id": "wide", "camera": "camera-a", "frame": 0, "objects": [
                {"id": "camera-a", "world_matrix": identity, "bounds": null,
                 "projection_status": "non_renderable"},
                {"id": "bench", "world_matrix": identity, "bounds": [0.3, 0.5, 0.7, 0.8],
                 "projection_status": "in_frustum"}]}]})
        .to_string()
    };
    let scene_sha = format!("{:x}", Sha256::digest(fs::read(&scene).unwrap()));
    dir.write("observed.json", &observation(&scene_sha));
    dir.write("stale.json", &observation(&hex('0')));
    let stale = run(
        &dir.0,
        &[
            "scene-exchange",
            "compile",
            scene_arg,
            "stale.json",
            "p.json",
        ],
    );
    assert_eq!(code(&stale), 1);
    assert!(stderr(&stale).contains("stale"));
    let args = [
        "scene-exchange",
        "compile",
        scene_arg,
        "observed.json",
        "prompt.json",
    ];
    let out = run(&dir.0, &args);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let packet = dir.json("prompt.json");
    assert_eq!(packet["schema"], "prompt-exchange/2");
    assert_eq!(packet["views"][0]["regions"][0]["object_id"], "bench");
    assert_eq!(
        packet["views"][0]["regions"][0]["occlusion_verified"],
        false
    );
    // An existing output is never replaced.
    assert_eq!(code(&run(&dir.0, &args)), 1);
}

#[test]
fn the_skill_film_plan_lints_clean_and_a_contradiction_fails() {
    let dir = Scratch::new("lint");
    for name in ["film.json", "annotations.json"] {
        // Written, not copied: a store's files are read-only, and one is edited below.
        dir.write(name, &fs::read_to_string(examples().join(name)).unwrap());
    }
    let lint = [
        "prompt-lint",
        "--film",
        "film.json",
        "--annotations",
        "annotations.json",
    ];
    let out = run(&dir.0, &lint);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let receipt: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(receipt["verdict"], "PASS");
    assert_eq!(receipt["errors"], 0);
    assert_eq!(receipt["warnings"], 0);
    assert_eq!(receipt["skipped_rules"], json!([]));
    assert_eq!(receipt["acceptance"], "editorial");

    let film = fs::read_to_string(dir.path("film.json")).unwrap();
    dir.write(
        "film.json",
        &film.replace("Ana, black hair, looks up", "Ana, blonde hair, looks up"),
    );
    let out = run(&dir.0, &lint);
    assert_eq!(code(&out), 1);
    let receipt: Value = serde_json::from_str(&stdout(&out)).unwrap();
    let rules: Vec<&str> = receipt["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["rule"].as_str().unwrap())
        .collect();
    assert!(rules.contains(&"look-contradiction"), "{rules:?}");
}

fn window_plan(dir: &Scratch, out: &str, extra: &[&str]) -> Output {
    let model = format!("models/stand-in.bin={}", dir.sha("models/stand-in.bin"));
    let (a, b, c) = (hex('a'), hex('b'), hex('c'));
    let mut args = vec![
        "window-plan",
        "plan",
        "--profile",
        "generic",
        "--window-modulus",
        "8",
        "--window-offset",
        "1",
        "--history-modulus",
        "8",
        "--history-offset",
        "1",
        "--frames",
        "85",
        "--max-window",
        "49",
        "--history",
        "9",
        "--seed",
        "7",
        "--input-sha256",
        &a,
        "--prompt-sha256",
        &b,
        "--settings-sha256",
        &c,
        "--model",
        &model,
        "--out",
        out,
    ];
    args.extend_from_slice(extra);
    run(&dir.0, &args)
}

#[test]
fn a_rerolled_window_invalidates_itself_and_nothing_before_it() {
    let dir = Scratch::new("windows");
    dir.write("models/stand-in.bin", "stand-in");
    let out = window_plan(&dir, "w1.json", &[]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let plan = dir.json("w1.json");
    assert_eq!(plan["schema"], "window-plan/2");
    let windows = plan["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0]["delivery"], json!([0, 49]));
    assert_eq!(windows[1]["delivery"], json!([49, 85]));
    assert_eq!(windows[1]["length"], 41);
    assert_eq!(windows[1]["tail_padding"], 4);
    // The plan file is never replaced.
    assert_eq!(code(&window_plan(&dir, "w1.json", &[])), 1);
    assert_eq!(
        code(&window_plan(&dir, "w2.json", &["--reroll", "1=99"])),
        0
    );
    let out = run(&dir.0, &["window-plan", "diff", "w1.json", "w2.json"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let diff: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(diff["schema"], "window-diff/1");
    assert_eq!(diff["invalidated_intervals"], json!([[49, 85]]));
    assert_eq!(diff["valid_windows"], 1);
    assert_eq!(diff["allow"], json!(["49..85"]));
    // A model file that changed since the plan was made is refused.
    dir.write("models/stand-in.bin", "other weights");
    let out = run(&dir.0, &["window-plan", "diff", "w1.json", "w2.json"]);
    assert_eq!(code(&out), 1);
}

#[test]
fn a_generated_file_is_a_miss_then_a_verified_hit() {
    let dir = Scratch::new("cache");
    dir.write("request.json", r#"{"seed":8}"#);
    dir.write("take.bin", "generated bytes");
    let request = [
        "--provider",
        "local",
        "--model",
        "stand-in",
        "--params",
        "request.json",
        "--text",
        "window 1",
    ];
    let call = |verb: &str, extra: &[&str]| {
        let mut args = vec!["generation-cache", verb];
        args.extend_from_slice(&request);
        args.extend_from_slice(extra);
        run(&dir.0, &args)
    };
    let key = call("key", &[]);
    assert_eq!(code(&key), 0);
    let key = stdout(&key).trim().to_owned();
    assert_eq!(key.len(), 64);
    let miss = call("lookup", &[]);
    assert_eq!(code(&miss), 1);
    assert!(stderr(&miss).starts_with("miss "));
    let stored = call("store", &["--output", "take.bin"]);
    assert_eq!(code(&stored), 0, "{}", stderr(&stored));
    let hit = call("lookup", &[]);
    assert_eq!(code(&hit), 0);
    let entry = stdout(&hit).trim().to_owned();
    assert!(entry.ends_with(&key), "{entry}");
    assert_eq!(
        fs::read(dir.path(&entry).join("take.bin")).unwrap(),
        b"generated bytes"
    );
    let ledger = fs::read_to_string(dir.path("generation-receipt.jsonl")).unwrap();
    assert_eq!(ledger.lines().count(), 1);
    let line: Value = serde_json::from_str(ledger.lines().next().unwrap()).unwrap();
    assert_eq!(line["request_sha256"], key.as_str());
    assert_eq!(line["cache"], "miss");
}

#[test]
fn retake_geometry_is_printed_and_a_short_roll_is_refused() {
    let dir = Scratch::new("geometry");
    let out = run(&dir.0, &["stitch", "plan-retake", "85", "30..40"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let geometry: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(geometry["schema"], "retake-geometry/1");
    assert_eq!(geometry["generation"], json!([26, 44]));
    assert_eq!(geometry["overlap"], 4);
    let short = run(
        &dir.0,
        &["stitch", "plan-retake", "85", "30..40", "--pre", "2"],
    );
    assert_eq!(code(&short), 1);
}

fn ledger(evidence_sha: &str, viewing: &str) -> String {
    json!({"schema": "contract-check/1",
        "artifacts": [{"id": "CUT", "path": "cut/stitched.mp4", "status": "ready"}],
        "requirements": [{"id": "R1", "expectations": ["E1"], "tasks": ["T1"],
            "gates": ["G-SEAMS", "G-VIEWING"]}],
        "expectations": [{"id": "E1", "requirement": "R1", "category": "picture",
            "regression_critical": false, "verification": "PASS", "tests": ["seam-qa"],
            "reason": null,
            "evidence": {"path": "review/seams.json", "sha256": evidence_sha}}],
        "tasks": [{"id": "T1", "requires": [], "status": "implemented",
            "implementation_paths": ["plans/stitch.json"], "checks": ["stitch assemble"]}],
        "gates": [
            {"id": "G-SEAMS", "kind": "measurement", "automated": true, "verdict": "PASS",
             "reason": null,
             "evidence": {"path": "review/seams.json", "sha256": evidence_sha}},
            {"id": "G-VIEWING", "kind": "editorial", "automated": false, "verdict": viewing,
             "evidence": null, "reason": null}],
        "adr": null})
    .to_string()
}

#[test]
fn a_ledger_is_valid_only_with_matching_evidence_and_passes_only_when_all_ran() {
    let dir = Scratch::new("ledger");
    dir.write("review/seams.json", "{\"verdict\":\"PASS\"}\n");
    dir.write("plans/stitch.json", "{}");
    dir.write("cut/stitched.mp4", "stand-in for the cut");
    dir.write(
        "ledger.json",
        &ledger(&dir.sha("review/seams.json"), "NOT_RUN"),
    );
    let out = run(&dir.0, &["contract-check", "ledger.json", "."]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let report: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(report["valid"], true, "{report:#}");
    assert_eq!(report["passed"], false);
    assert_eq!(report["verdict_counts"]["PASS"], 2);
    assert_eq!(report["verdict_counts"]["NOT_RUN"], 1);
    let strict = run(
        &dir.0,
        &["contract-check", "--require-pass", "ledger.json", "."],
    );
    assert_eq!(code(&strict), 2);
    // The evidence file changes after the ledger was written: no longer valid.
    dir.write("review/seams.json", "{\"verdict\":\"FAIL\"}\n");
    let out = run(&dir.0, &["contract-check", "ledger.json", "."]);
    assert_eq!(code(&out), 1);
    let report: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(report["valid"], false);
}

#[test]
fn a_scoped_revision_assembles_a_complete_cache_and_a_wider_one_is_refused() {
    let dir = Scratch::new("cache-revision");
    dir.write("world-1.scene", "world, first revision");
    dir.write("world-2.scene", "world, second revision");
    let receipt = |tag: &str, world: &str, frames: std::ops::Range<u64>| {
        let rows: Vec<Value> = frames
            .map(|frame| {
                let name = format!("{tag}/frame-{frame:04}.png");
                dir.write(&name, &format!("{tag} picture {frame}"));
                json!({"frame": frame, "sha256": dir.sha(&name)})
            })
            .collect();
        let text = json!({"source_scene_sha256": dir.sha(world), "rate": 25,
            "resolution": [320, 180], "delivery_complete": true, "frames": rows})
        .to_string();
        dir.write(&format!("{tag}/complete.json"), &text);
    };
    receipt("parent", "world-1.scene", 0..6);
    receipt("patch", "world-2.scene", 2..4);
    let revision = json!({"schema": "render-revision/2", "source_unchanged": true,
        "scope_unchanged": true, "source_world_sha256": dir.sha("world-1.scene"),
        "world_sha256": dir.sha("world-2.scene"), "frames": 6,
        "scoped_world_hashes": vec![hex('d'); 6], "changed_frames": [2, 3]});
    dir.write("revision.json", &revision.to_string());
    let tail = ["parent", "revision.json", "patch", "world-2.scene"];
    let call = |allow: &str, out: &str| {
        let mut args = vec!["render-cache", "--allow", allow];
        args.extend_from_slice(&tail);
        args.push(out);
        run(&dir.0, &args)
    };
    let narrow = call("2..3", "refused");
    assert_eq!(code(&narrow), 1);
    assert!(
        stderr(&narrow).contains("allowed scope"),
        "{}",
        stderr(&narrow)
    );
    assert!(!dir.path("refused").exists());
    let out = call("2..4", "cache-2");
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "verified 6 frames: 4 reused, 2 rerendered"
    );
    let complete = dir.json("cache-2/complete.json");
    assert_eq!(complete["reused_frames"], 4);
    assert_eq!(complete["rerendered_frames"], 2);
    assert_eq!(complete["production_accepted"], false);
    assert_eq!(
        fs::read_to_string(dir.path("cache-2/frame-0002.png")).unwrap(),
        "patch picture 2"
    );
    assert_eq!(
        fs::read_to_string(dir.path("cache-2/frame-0004.png")).unwrap(),
        "parent picture 4"
    );
    // A parent frame that changed on disk since its receipt is refused.
    dir.write("parent/frame-0005.png", "edited afterwards");
    let stale = call("2..4", "cache-3");
    assert_eq!(code(&stale), 1);
    assert!(stderr(&stale).contains("stale PNG"), "{}", stderr(&stale));
}

fn ffmpeg(dir: &Path, args: &[&str]) {
    let status = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y"])
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(status.success(), "ffmpeg {args:?}");
}

/// The skill's walkthrough, then two failures it does not show: a join between
/// clips that differ, and a guide padded with frames of another shot.
#[test]
#[ignore = "needs ffmpeg, ffprobe, sh and sha256sum on PATH"]
fn the_skill_walkthrough_runs_and_bad_media_fails_its_check() {
    let dir = Scratch::new("walkthrough");
    let bin = Path::new(env!("CARGO_BIN_EXE_stratum-video"))
        .parent()
        .unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin.to_path_buf())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let out = Command::new("sh")
        .arg(examples().join("walkthrough.sh"))
        .arg(dir.path("production"))
        .env("PATH", &path)
        .output()
        .unwrap();
    assert_eq!(code(&out), 0, "{}\n{}", stdout(&out), stderr(&out));
    let production = Scratch(dir.path("production"));
    let cut = production.json("cut/complete.json");
    assert_eq!(cut["schema"], "stitch-result/1");
    assert_eq!(cut["status"], "PASS");
    assert_eq!(
        cut["frames"],
        json!({"decoded": 85, "expected": 85, "keep_total": 90, "overlap_total": 5})
    );
    assert_eq!(cut["acceptance_backing"], false);
    let seams = production.json("review/seams.json");
    assert_eq!(seams["verdict"], "PASS");
    assert_eq!(seams["seams"][0]["overlap"]["verdict"], "PASS");
    assert_eq!(seams["acceptance"], "editorial");
    let retake = production.json("cut-r2/complete.json");
    assert_eq!(
        retake["retake"]["unchanged_ranges"],
        json!([[0, 26], [44, 85]])
    );
    assert!(
        retake["retake"]["unchanged_check"]["min_psnr_db"]
            .as_f64()
            .unwrap()
            >= 35.0
    );
    assert_eq!(production.json("review/seams-r2.json")["verdict"], "PASS");
    let guide = production.json("review/guide.json");
    assert_eq!(guide["padding_frames"], 44);
    assert_eq!(guide["padding_hold_verified"], true);
    assert_eq!(guide["path"], "clips/guide.mkv");
    let review = production.json("review/cut/complete.json");
    assert_eq!(review["frames"], 60);
    assert_eq!(review["production_accepted"], false);
    let lint = production.json("review/prompt-lint.json");
    assert_eq!(lint["verdict"], "PASS");
    let diff = production.json("plans/windows-diff.json");
    assert_eq!(diff["invalidated_intervals"], json!([[49, 85]]));
    let report = production.json("review/ledger-report.json");
    assert_eq!(report["valid"], true);
    assert_eq!(report["passed"], false);
    let probe = production.json("review/probe.json");
    assert_eq!(probe["streams"][0]["nb_frames"], "85");
    assert_eq!(probe["streams"][0]["width"], 320);
    // No receipt names a path outside the production.
    for receipt in [
        "cut/complete.json",
        "review/seams.json",
        "review/cut/complete.json",
    ] {
        let text = fs::read_to_string(production.path(receipt)).unwrap();
        assert!(!text.contains(production.0.to_str().unwrap()), "{receipt}");
    }

    // A join between two clips that do not agree is measured as a failure.
    let tag = "setparams=colorspace=bt709:color_primaries=bt709:color_trc=bt709:range=tv";
    ffmpeg(
        &production.0,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=160x90:r=25:d=2",
            "-vf",
            &format!("hue=h=40,{tag}"),
            "-c:v",
            "ffv1",
            "clips/other.mkv",
        ],
    );
    ffmpeg(
        &production.0,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=160x90:r=25:d=2",
            "-vf",
            tag,
            "-c:v",
            "ffv1",
            "clips/first.mkv",
        ],
    );
    let asset = |name: &str| json!({"path": name, "sha256": production.sha(name)});
    production.write(
        "plans/hard.json",
        &json!({"schema": "stitch/1", "rate": 25, "overlaps": [5], "segments": [
            {"id": "first", "media": asset("clips/first.mkv"), "keep": [0, 45]},
            {"id": "other", "media": asset("clips/other.mkv"), "keep": [5, 45]}]})
        .to_string(),
    );
    let out = run(
        &production.0,
        &["stitch", "assemble", "plans/hard.json", "cut-hard"],
    );
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let mut config = production.json("plans/seams.json");
    config["cut"] = asset("cut-hard/stitched.mp4");
    config["seams"] = json!([{"frame": 40}]);
    production.write("plans/seams-hard.json", &config.to_string());
    let out = run(
        &production.0,
        &["seam-qa", "plans/seams-hard.json", "review/seams-hard.json"],
    );
    assert_eq!(code(&out), 1, "{}", stderr(&out));
    let hard = production.json("review/seams-hard.json");
    assert_eq!(hard["verdict"], "FAIL");
    assert!(!hard["seams"][0]["fails"].as_array().unwrap().is_empty());
    // A stale digest is refused before anything is measured.
    config["cut"]["sha256"] = json!(hex('0'));
    production.write("plans/seams-stale.json", &config.to_string());
    let out = run(
        &production.0,
        &[
            "seam-qa",
            "plans/seams-stale.json",
            "review/seams-stale.json",
        ],
    );
    assert_eq!(code(&out), 3, "{}", stderr(&out));

    // Padding that shows another shot is not a held last frame.
    let out = run(
        &production.0,
        &[
            "guide-check",
            "clips/first.mkv",
            "45",
            "50",
            "25",
            "review/guide-bad.json",
        ],
    );
    assert_eq!(code(&out), 1);
    assert!(stderr(&out).contains("held end pose"), "{}", stderr(&out));
    assert!(!production.path("review/guide-bad.json").exists());
    drop(dir);
    std::mem::forget(production);
}

const TOOLS: [&str; 15] = [
    "scene-exchange",
    "prompt-lint",
    "window-plan",
    "generation-cache",
    "guide-check",
    "review-cut",
    "stitch",
    "seam-qa",
    "render-cache",
    "contract-check",
    "explainer-narrate",
    "programme-mix",
    "explainer-captions",
    "explainer-compose",
    "render-gate",
];

#[test]
fn every_tool_prints_its_usage_for_help_and_exits_0() {
    let dir = Scratch::new("help");
    for tool in TOOLS {
        for flag in ["--help", "-h"] {
            let out = run(&dir.0, &[tool, flag]);
            assert_eq!(code(&out), 0, "{tool} {flag}: {}", stderr(&out));
            assert!(
                stdout(&out).to_lowercase().contains("usage"),
                "{tool} {flag}: {}",
                stdout(&out)
            );
        }
    }
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
}

/// Every file and directory under `dir`, sorted, links not followed.
fn tree(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.symlink_metadata().unwrap().is_dir() {
                pending.push(path.clone());
            }
            found.push(path);
        }
    }
    found.sort();
    found
}

const THRESHOLDS: &str = r#"{"provenance":"kinoloom-seam-qa-uncalibrated","pop_ratio":1.3,"d_sat":2.0,
  "d_l":1.5,"d_contrast":1.5,"detail_lo":0.85,"detail_hi":1.15,"audio_step_db":1.5,
  "audio_click":3.0,"overlap_psnr":32.0}"#;

fn seam_config(cut: &str, sha: &str, seams: Value) -> String {
    let thresholds: Value = serde_json::from_str(THRESHOLDS).unwrap();
    json!({"schema": "seam-qa/1", "cut": {"path": cut, "sha256": sha}, "seams": seams,
        "thresholds": thresholds})
    .to_string()
}

/// An output named outside the root, through a link that leaves it, or over
/// something that exists is refused by every tool before anything is made.
#[cfg(unix)]
#[test]
fn outputs_outside_the_root_or_over_an_existing_file_are_refused() {
    let dir = Scratch::new("outputs");
    let outside = Scratch::new("outputs-elsewhere");
    fs::create_dir(dir.path("root")).unwrap();
    let root = Scratch(dir.path("root"));
    for name in ["film.json", "annotations.json", "scene.json"] {
        root.write(name, &fs::read_to_string(examples().join(name)).unwrap());
    }
    root.write("models/stand-in.bin", "stand-in\n");
    root.write("clip.mkv", "stands for a clip\n");
    root.write(
        "seams.json",
        &seam_config("clip.mkv", &root.sha("clip.mkv"), json!([{"frame": 4}])),
    );
    root.write("plan.json", "{}");
    std::os::unix::fs::symlink(&outside.0, root.path("away")).unwrap();
    let before = tree(&root.0);
    let clip = root.sha("clip.mkv");
    let absolute = outside.path("x").display().to_string();
    let lint = |out: &str| {
        run(
            &root.0,
            &[
                "prompt-lint",
                "--film",
                "film.json",
                "--annotations",
                "annotations.json",
                "--out",
                out,
            ],
        )
    };
    let targets = [
        absolute.as_str(),
        "../x",
        "away/x",
        "away/new/x",
        "clip.mkv",
    ];
    for target in targets {
        let wants = if target == "clip.mkv" {
            "must be new"
        } else {
            ""
        };
        let cases: [(&str, Output, i32); 7] = [
            ("prompt-lint", lint(target), 2),
            ("window-plan", window_plan(&root, target, &[]), 1),
            (
                "seam-qa",
                run(&root.0, &["seam-qa", "seams.json", target]),
                3,
            ),
            (
                "review-cut",
                run(&root.0, &["review-cut", "plan.json", target]),
                1,
            ),
            (
                "stitch assemble",
                run(&root.0, &["stitch", "assemble", "plan.json", target]),
                1,
            ),
            (
                "stitch retake",
                run(&root.0, &["stitch", "retake", "plan.json", target]),
                1,
            ),
            (
                "guide-check",
                run(
                    &root.0,
                    &["guide-check", "clip.mkv", "45", "89", "25", target],
                ),
                1,
            ),
        ];
        for (tool, out, status) in cases {
            assert_eq!(code(&out), status, "{tool} {target}: {}", stderr(&out));
            assert!(
                stderr(&out).contains(wants),
                "{tool} {target}: {}",
                stderr(&out)
            );
            if !wants.is_empty() || target == absolute {
                continue;
            }
            assert!(
                stderr(&out).contains("unsafe receipt path")
                    || stderr(&out).contains("symbolic link"),
                "{tool} {target}: {}",
                stderr(&out)
            );
        }
        let out = run(
            &root.0,
            &[
                "render-cache",
                "--allow",
                "0..1",
                "parent",
                "revision.json",
                "patch",
                "scene.json",
                target,
            ],
        );
        assert_eq!(code(&out), 1, "render-cache {target}: {}", stderr(&out));
        assert!(
            stderr(&out).contains(wants),
            "render-cache {target}: {}",
            stderr(&out)
        );
    }
    // Nothing was created in the root, outside it or beside it, and the file
    // that was named as an output still holds what it held.
    assert_eq!(tree(&root.0), before);
    assert_eq!(root.sha("clip.mkv"), clip);
    assert_eq!(tree(&outside.0), Vec::<PathBuf>::new());
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);

    // scene-exchange takes plain paths; it still never replaces a file.
    let out = run(
        &root.0,
        &[
            "scene-exchange",
            "compile",
            "scene.json",
            "scene.json",
            "clip.mkv",
        ],
    );
    assert_eq!(code(&out), 1);
    assert_eq!(root.sha("clip.mkv"), clip);
}

#[test]
fn frame_numbers_too_large_to_add_are_refused() {
    let dir = Scratch::new("overflow");
    let max = u64::MAX.to_string();
    dir.write("model.bin", "stand-in\n");
    let model = format!("model.bin={}", dir.sha("model.bin"));
    let (a, b, c) = (hex('a'), hex('b'), hex('c'));
    let grid = run(
        &dir.0,
        &[
            "window-plan",
            "plan",
            "--profile",
            "generic",
            "--window-modulus",
            "8",
            "--window-offset",
            &max,
            "--history-modulus",
            "8",
            "--history-offset",
            "1",
            "--frames",
            "85",
            "--max-window",
            &max,
            "--history",
            "9",
            "--input-sha256",
            &a,
            "--prompt-sha256",
            &b,
            "--settings-sha256",
            &c,
            "--model",
            &model,
        ],
    );
    assert_eq!(code(&grid), 1, "{}", stderr(&grid));
    assert!(stderr(&grid).contains("overflows"), "{}", stderr(&grid));
    for args in [
        vec!["stitch", "plan-retake", "85", "30..40", "--post", &max],
        vec!["stitch", "plan-retake", &max, "30..40", "--post", &max],
        vec![
            "stitch",
            "plan-retake",
            "85",
            "30..40",
            "--pre",
            &max,
            "--overlap",
            &max,
        ],
    ] {
        let out = run(&dir.0, &args);
        assert_ne!(code(&out), 101, "{args:?}: {}", stderr(&out));
        if args[4] == "--post" {
            assert_eq!(code(&out), 1, "{args:?}: {}", stdout(&out));
            assert!(stderr(&out).contains("overflows"), "{}", stderr(&out));
            assert!(stdout(&out).is_empty());
        }
    }
}

fn no_connection(listener: &std::net::TcpListener, what: &str) {
    match listener.accept() {
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
        other => panic!("{what} opened a network connection: {other:?}"),
    }
}

fn no_logs(root: &Path, what: &str) {
    for path in tree(root) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(!name.ends_with(".log"), "{what} wrote {}", path.display());
    }
}

/// A media path in a plan that is shaped like a URL, or that begins with a
/// dash, names a file in the root and is read as that file: no request is
/// sent and no option is taken from it.
#[cfg(unix)]
#[test]
#[ignore = "needs ffmpeg and ffprobe on PATH"]
fn media_paths_shaped_like_urls_or_options_are_read_as_local_files() {
    let dir = Scratch::new("shaped");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let tag = "setparams=colorspace=bt709:color_primaries=bt709:color_trc=bt709:range=tv";
    ffmpeg(
        &dir.0,
        &[
            "-f",
            "lavfi",
            "-i",
            "smptebars=s=160x90:r=25:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:r=48000:d=2",
            "-vf",
            tag,
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "96k",
            "-shortest",
            "clip.mp4",
        ],
    );
    let url = format!("http://127.0.0.1:{port}/x.mkv");
    let bytes = fs::read(dir.path("clip.mp4")).unwrap();
    for name in [url.as_str(), "-report", "-i"] {
        fs::create_dir_all(dir.path(name).parent().unwrap()).unwrap();
        fs::write(dir.path(name), &bytes).unwrap();
    }
    let sha = dir.sha("clip.mp4");
    let hashes = packet_hashes(&dir.path("clip.mp4")).unwrap();
    let packets = stratum_video::stitch::packets_digest(&hashes);
    for (n, name) in [url.as_str(), "-report", "-i"].into_iter().enumerate() {
        let asset = json!({"path": name, "sha256": sha});
        let check = |what: &str, out: &Output, allowed: &[i32]| {
            let what = format!("{what} with {name}");
            assert!(allowed.contains(&code(out)), "{what}: {}", stderr(out));
            no_connection(&listener, &what);
            no_logs(&dir.0, &what);
        };

        dir.write(
            &format!("producer-{n}.json"),
            &json!({"outputs": [asset]}).to_string(),
        );
        let producer = format!("producer-{n}.json");
        dir.write(
            &format!("review-{n}.json"),
            &json!({"schema": "review-cut/2", "clock": {"rate": 25, "frames": 20},
                "resolution": {"width": 160, "height": 90}, "status": "diagnostic",
                "clips": [{"id": "a", "delivery": [0, 20], "source_start": 0, "status": "imported",
                    "media": asset,
                    "producer": {"path": producer, "sha256": dir.sha(&producer)}}]})
            .to_string(),
        );
        let out = run(
            &dir.0,
            &[
                "review-cut",
                &format!("review-{n}.json"),
                &format!("review-{n}"),
            ],
        );
        check("review-cut", &out, &[0]);
        assert_eq!(
            dir.json(&format!("review-{n}/complete.json"))["clips"][0]["media"]["path"],
            name.replace("//", "/")
        );

        dir.write(
            &format!("stitch-{n}.json"),
            &json!({"schema": "stitch/1", "rate": 25, "overlaps": [],
                "segments": [{"id": "a", "media": asset, "keep": [0, 50]}],
                "audio": {"source": asset, "approved_packets_sha256": packets}})
            .to_string(),
        );
        let out = run(
            &dir.0,
            &[
                "stitch",
                "assemble",
                &format!("stitch-{n}.json"),
                &format!("cut-{n}"),
            ],
        );
        check("stitch assemble", &out, &[0]);

        dir.write(
            &format!("retake-{n}.json"),
            &json!({"schema": "retake-plan/1", "rate": 25, "frames": 50, "retake": [20, 30],
                "generation": [16, 34], "overlap": 4, "original": asset,
                "generated": {"path": "retake.mkv", "sha256": ""},
                "audio": {"source": asset, "approved_packets_sha256": packets}})
            .to_string(),
        );
        if n == 0 {
            ffmpeg(
                &dir.0,
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    "smptebars=s=160x90:r=25:d=2",
                    "-vf",
                    &format!("trim=start_frame=16:end_frame=34,setpts=PTS-STARTPTS,{tag}"),
                    "-c:v",
                    "ffv1",
                    "retake.mkv",
                ],
            );
        }
        let mut plan = dir.json(&format!("retake-{n}.json"));
        plan["generated"]["sha256"] = json!(dir.sha("retake.mkv"));
        dir.write(&format!("retake-{n}.json"), &plan.to_string());
        let out = run(
            &dir.0,
            &[
                "stitch",
                "retake",
                &format!("retake-{n}.json"),
                &format!("cut-r-{n}"),
            ],
        );
        check("stitch retake", &out, &[0]);

        dir.write(
            &format!("seams-{n}.json"),
            &seam_config(
                name,
                &sha,
                json!([{"frame": 25, "overlap": {"frames": 5, "reference": asset}},
                    {"frame": u64::MAX}, {"frame": 30, "overlap": {"frames": u64::MAX}}]),
            ),
        );
        let out = run(
            &dir.0,
            &[
                "seam-qa",
                &format!("seams-{n}.json"),
                &format!("seams-{n}.receipt.json"),
            ],
        );
        // Measured, with the two impossible seams reported, not a panic.
        check("seam-qa", &out, &[2]);
        let receipt = dir.json(&format!("seams-{n}.receipt.json"));
        assert_eq!(receipt["verdict"], "BLOCKED");
        assert!(receipt["seams"][0]["video"].is_object(), "{receipt}");

        let out = run(
            &dir.0,
            &[
                "guide-check",
                name,
                "50",
                "50",
                "25",
                &format!("guide-{n}.json"),
            ],
        );
        check("guide-check", &out, &[0]);
    }

    // Naming an input as the receipt leaves the input as it was.
    dir.write(
        "seams-over.json",
        &seam_config("clip.mp4", &sha, json!([{"frame": 25}])),
    );
    let out = run(&dir.0, &["seam-qa", "seams-over.json", "clip.mp4"]);
    assert_eq!(code(&out), 3);
    assert!(stderr(&out).contains("must be new"), "{}", stderr(&out));
    assert_eq!(dir.sha("clip.mp4"), sha);
    let out = run(
        &dir.0,
        &["guide-check", "clip.mp4", "50", "50", "25", "clip.mp4"],
    );
    assert_eq!(code(&out), 1);
    assert_eq!(dir.sha("clip.mp4"), sha);

    // A media path that leaves the root through a link is refused.
    let outside = Scratch::new("shaped-elsewhere");
    fs::write(outside.path("clip.mp4"), &bytes).unwrap();
    std::os::unix::fs::symlink(&outside.0, dir.path("away")).unwrap();
    dir.write(
        "seams-away.json",
        &seam_config("away/clip.mp4", &sha, json!([{"frame": 25}])),
    );
    let out = run(
        &dir.0,
        &["seam-qa", "seams-away.json", "seams-away.receipt.json"],
    );
    assert_eq!(code(&out), 3);
    assert!(stderr(&out).contains("symbolic link"), "{}", stderr(&out));
    assert!(!dir.path("seams-away.receipt.json").exists());
}

/// `generation-cache` is the published crate's command. A path that leaves
/// the root is refused by this program before the crate runs; what may be
/// appended to as a ledger is the crate's rule (0.2.0), and the messages for
/// it are the crate's.
#[cfg(unix)]
#[test]
fn the_cache_stays_in_the_root_and_appends_only_to_a_ledger() {
    let dir = Scratch::new("cache-guard");
    let outside = Scratch::new("cache-guard-elsewhere");
    fs::create_dir(dir.path("root")).unwrap();
    let root = Scratch(dir.path("root"));
    root.write("params.json", "{}\n");
    root.write("clip.bin", "stands for a clip\n");
    root.write("notes.txt", "not a ledger\n");
    root.write("kept/weights.bin", "stands for weights\n");
    fs::write(outside.path("other.bin"), "elsewhere\n").unwrap();
    std::os::unix::fs::symlink(&outside.0, root.path("away")).unwrap();
    std::os::unix::fs::symlink(root.path("kept"), root.path("near")).unwrap();
    let clip = root.sha("clip.bin");
    let store = |extra: &[&str]| {
        let mut args = vec![
            "generation-cache",
            "store",
            "--provider",
            "local",
            "--params",
            "params.json",
        ];
        args.extend_from_slice(extra);
        run(&root.0, &args)
    };
    for (extra, wants) in [
        (
            vec!["--output", "clip.bin", "--receipt", "clip.bin"],
            "the ledger clip.bin is also given as --output",
        ),
        (
            vec!["--output", "clip.bin", "--receipt", "params.json"],
            "the ledger params.json is also given as --params",
        ),
        (
            vec!["--output", "clip.bin", "--receipt", "notes.txt"],
            "is not a receipt ledger; refusing to append to it",
        ),
        (
            vec!["--output", "clip.bin", "--receipt", "away/ledger.jsonl"],
            "symbolic link",
        ),
        (vec!["--output", "away/other.bin"], "symbolic link"),
        (
            vec!["--output", "clip.bin", "--input", "away/other.bin"],
            "symbolic link",
        ),
        (
            vec!["--output", "clip.bin", "--weight", "away/other.bin"],
            "symbolic link",
        ),
        // For this tool alone a link that stays inside the root is refused
        // too, by the crate, which follows no link below the root.
        (
            vec!["--output", "clip.bin", "--weight", "near/weights.bin"],
            "near is a symbolic link; refusing to follow it",
        ),
    ] {
        let out = store(&extra);
        assert_eq!(code(&out), 2, "{extra:?}: {}", stderr(&out));
        assert!(stderr(&out).contains(wants), "{extra:?}: {}", stderr(&out));
    }
    assert_eq!(root.sha("clip.bin"), clip);
    assert_eq!(
        fs::read_to_string(root.path("params.json")).unwrap(),
        "{}\n"
    );
    assert_eq!(
        fs::read_to_string(root.path("notes.txt")).unwrap(),
        "not a ledger\n"
    );
    assert!(!root.path("cache").exists());
    assert!(!root.path("generation-receipt.jsonl").exists());
    assert_eq!(fs::read_dir(&outside.0).unwrap().count(), 1);

    // `key` and `lookup` open no ledger, so the crate does not look at one
    // that leaves the root. This program's own resolution refuses it, for
    // the default ledger and for one named with `--receipt`.
    std::os::unix::fs::symlink(
        outside.path("other.bin"),
        root.path("generation-receipt.jsonl"),
    )
    .unwrap();
    for verb in ["key", "lookup"] {
        for receipt in [vec![], vec!["--receipt", "away/ledger.jsonl"]] {
            let mut args = vec!["generation-cache", verb, "--provider", "local"];
            args.extend(["--params", "params.json"]);
            args.extend(receipt);
            let out = run(&root.0, &args);
            assert_eq!(code(&out), 2, "{verb}: {}", stderr(&out));
            assert!(
                stderr(&out).contains("leaves the production root through a symbolic link"),
                "{verb}: {}",
                stderr(&out)
            );
            assert!(stdout(&out).is_empty(), "{verb}: {}", stdout(&out));
        }
    }
    fs::remove_file(root.path("generation-receipt.jsonl")).unwrap();
    assert_eq!(fs::read_dir(&outside.0).unwrap().count(), 1);

    // A cache directory that is a link out of the root is refused as well.
    std::os::unix::fs::symlink(&outside.0, root.path("cache")).unwrap();
    let out = store(&["--output", "clip.bin"]);
    assert_eq!(code(&out), 2);
    assert!(stderr(&out).contains("symbolic link"), "{}", stderr(&out));
    fs::remove_file(root.path("cache")).unwrap();
    assert_eq!(fs::read_dir(&outside.0).unwrap().count(), 1);

    // A ledger that is a second name for a ledger elsewhere is refused: the
    // line would be appended to that file too.
    let elsewhere = outside.path("their-ledger.jsonl");
    let row = format!("{{\"request_sha256\":\"{}\"}}\n", hex('b'));
    fs::write(&elsewhere, &row).unwrap();
    fs::hard_link(&elsewhere, root.path("generation-receipt.jsonl")).unwrap();
    for receipt in [vec![], vec!["--receipt", "generation-receipt.jsonl"]] {
        let mut extra = vec!["--output", "clip.bin"];
        extra.extend(receipt);
        let out = store(&extra);
        assert_eq!(code(&out), 2, "{}", stderr(&out));
        assert!(
            stderr(&out).contains("has 2 hard links, so it is also a file somewhere else"),
            "{}",
            stderr(&out)
        );
        assert_eq!(fs::read_to_string(&elsewhere).unwrap(), row);
        assert!(!root.path("cache").exists());
    }
    fs::remove_file(root.path("generation-receipt.jsonl")).unwrap();
    fs::remove_file(&elsewhere).unwrap();

    // The ordinary case still works, twice: the ledger is appended to, and a
    // weight given as a digest is not taken for a path.
    let weight = hex('a');
    for lines in [1, 2] {
        let out = store(&["--output", "clip.bin", "--weight", &weight]);
        assert_eq!(code(&out), 0, "{}", stderr(&out));
        let ledger = fs::read_to_string(root.path("generation-receipt.jsonl")).unwrap();
        assert_eq!(ledger.lines().count(), lines);
    }
}

/// A symbolic link at any level of the cache is refused by every subcommand,
/// whether it points out of the root or stays inside it.
#[cfg(unix)]
#[test]
fn a_link_anywhere_in_the_cache_is_refused_by_every_subcommand() {
    use std::os::unix::fs::symlink;
    let dir = Scratch::new("cache-links");
    let outside = Scratch::new("cache-links-elsewhere");
    fs::create_dir(dir.path("root")).unwrap();
    let root = Scratch(dir.path("root"));
    root.write("params.json", "{}\n");
    root.write("clip.bin", "stands for a clip\n");
    root.write("inside/keep", "");
    fs::create_dir(outside.path("bucket")).unwrap();
    let request = ["--provider", "local", "--params", "params.json"];
    let call = |verb: &str| {
        let mut args = vec!["generation-cache", verb];
        args.extend_from_slice(&request);
        if verb == "store" {
            args.extend_from_slice(&["--output", "clip.bin"]);
        }
        run(&root.0, &args)
    };
    let key = stdout(&call("key")).trim().to_owned();
    assert_eq!(key.len(), 64, "{key}");
    let bucket = format!("cache/generation/{}", &key[..2]);
    let entry = format!("{bucket}/{key}");
    let elsewhere = tree(&outside.0);

    // (the link, what it points at, directories to make first)
    let cases: [(&str, PathBuf, &str); 7] = [
        ("cache", outside.0.clone(), ""),
        ("cache/generation", outside.0.clone(), "cache"),
        (&bucket, outside.path("bucket"), "cache/generation"),
        (&entry, outside.path("bucket"), &bucket),
        (
            "cache/generation/zz",
            outside.path("bucket"),
            "cache/generation",
        ),
        (&bucket, root.path("inside"), "cache/generation"),
        ("cache", root.path("inside"), ""),
    ];
    for (link, target, parents) in cases {
        if !parents.is_empty() {
            fs::create_dir_all(root.path(parents)).unwrap();
        }
        symlink(&target, root.path(link)).unwrap();
        for verb in ["key", "lookup", "store"] {
            let out = call(verb);
            let what = format!("{verb} with {link} -> {}", target.display());
            assert_eq!(code(&out), 2, "{what}: {}", stderr(&out));
            assert!(
                stderr(&out).contains("symbolic link"),
                "{what}: {}",
                stderr(&out)
            );
            assert!(stdout(&out).is_empty(), "{what}: {}", stdout(&out));
        }
        assert_eq!(tree(&outside.0), elsewhere, "{link}");
        assert_eq!(tree(&root.path("inside")).len(), 1, "{link}");
        assert!(!root.path("generation-receipt.jsonl").exists(), "{link}");
        fs::remove_file(root.path(link)).unwrap();
        let _ = fs::remove_dir_all(root.path("cache"));
    }

    // A real entry, then one of its files swapped for a link: no hit.
    assert_eq!(code(&call("store")), 0);
    assert_eq!(code(&call("lookup")), 0);
    fs::write(outside.path("clip.bin"), "stands for a clip\n").unwrap();
    fs::remove_file(root.path(&format!("{entry}/clip.bin"))).unwrap();
    symlink(
        outside.path("clip.bin"),
        root.path(&format!("{entry}/clip.bin")),
    )
    .unwrap();
    for verb in ["key", "lookup", "store"] {
        let out = call(verb);
        assert_eq!(code(&out), 2, "{verb}: {}", stderr(&out));
        assert!(stderr(&out).contains("symbolic link"), "{}", stderr(&out));
    }
}

/// Many `store` commands at once, each for a different request, all succeed.
///
/// The walk of the cache that every call makes lists a bucket while other
/// writers rename their staging directories into place. A directory that was
/// listed and is gone when the walk reaches it must be passed over; taking it
/// for an error made about one store in 120 fail on the machine this was
/// written on (84 of 300 rounds of 40), so the rounds below would have missed
/// it about once in half a million runs there. The rounds stop early after a
/// minute on a slow machine.
#[test]
fn stores_of_different_requests_at_once_all_succeed() {
    const WRITERS: usize = 40;
    const ROUNDS: usize = 40;
    let dir = Scratch::new("cache-at-once");
    let started = std::time::Instant::now();
    for round in 0..ROUNDS {
        if round > 0 && started.elapsed() > std::time::Duration::from_secs(60) {
            break;
        }
        let root = dir.path(&format!("round-{round}"));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("clip.bin"), "stands for a clip\n").unwrap();
        let writers: Vec<_> = (0..WRITERS)
            .map(|writer| {
                Command::new(env!("CARGO_BIN_EXE_stratum-video"))
                    .args(["generation-cache", "store", "--provider", "local"])
                    .args(["--output", "clip.bin", "--text"])
                    .arg(format!("request {writer}"))
                    .current_dir(&root)
                    .env_remove("STRATUM_VIDEO_ROOT")
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        let mut entries = Vec::new();
        for (writer, child) in writers.into_iter().enumerate() {
            let out = child.wait_with_output().unwrap();
            assert_eq!(
                code(&out),
                0,
                "round {round}, writer {writer}: {}",
                stderr(&out)
            );
            entries.push(stdout(&out).trim().to_owned());
        }
        // Every request has its own entry and its own line in the ledger.
        entries.sort();
        entries.dedup();
        assert_eq!(entries.len(), WRITERS, "round {round}");
        for entry in &entries {
            assert!(root.join(entry).join("complete.json").is_file(), "{entry}");
        }
        let ledger = fs::read_to_string(root.join("generation-receipt.jsonl")).unwrap();
        assert_eq!(ledger.lines().count(), WRITERS, "round {round}");
        fs::remove_dir_all(&root).unwrap();
    }
}

/// Rewrite an MP4 so that the data reference of its first track is a
/// Macintosh alias naming `target`, as a QuickTime reference movie has.
#[cfg(target_os = "linux")]
fn with_external_reference(mp4: &[u8], target: &Path) -> Vec<u8> {
    fn child(data: &[u8], start: usize, end: usize, kind: &[u8; 4]) -> (usize, usize) {
        let mut at = start;
        while at + 8 <= end {
            let size = u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
            if &data[at + 4..at + 8] == kind {
                return (at, size);
            }
            at += size;
        }
        panic!("no {} box", String::from_utf8_lossy(kind));
    }
    let mut chain = Vec::new();
    let (mut start, mut end) = (0, mp4.len());
    for kind in [b"moov", b"trak", b"mdia", b"minf", b"dinf", b"dref"] {
        let (at, size) = child(mp4, start, end, kind);
        chain.push(at);
        (start, end) = (at + 8, at + size);
    }
    // The sample offsets stay valid only if the media data comes first.
    assert!(child(mp4, 0, mp4.len(), b"mdat").0 < chain[0]);
    let entry = chain[5] + 16;
    let old = u32::from_be_bytes(mp4[entry..entry + 4].try_into().unwrap()) as usize;
    assert_eq!(&mp4[entry + 4..entry + 8], b"url ");
    let path = target.to_str().unwrap().as_bytes();
    let name = target.file_name().unwrap().to_str().unwrap().as_bytes();
    let mut record = vec![0u8; 10 + 28 + 12];
    record.push(name.len() as u8);
    record.extend_from_slice(name);
    record.resize(10 + 28 + 12 + 64 + 16, 0);
    record.extend_from_slice(&[0, 1, 0, 1]); // one level up, one level down
    record.extend_from_slice(&[0; 16]);
    record.extend_from_slice(&[0, 2]); // an absolute path follows
    record.extend_from_slice(&(path.len() as u16).to_be_bytes());
    record.extend_from_slice(path);
    if path.len() % 2 == 1 {
        record.push(0);
    }
    record.extend_from_slice(&[0xff, 0xff, 0, 0]);
    let mut alias = ((12 + record.len()) as u32).to_be_bytes().to_vec();
    alias.extend_from_slice(b"alis\0\0\0\0");
    alias.extend_from_slice(&record);
    let mut out = mp4[..entry].to_vec();
    out.extend_from_slice(&alias);
    out.extend_from_slice(&mp4[entry + old..]);
    for at in chain {
        let size = u32::from_be_bytes(out[at..at + 4].try_into().unwrap()) as usize;
        let grown = (size + alias.len() - old) as u32;
        out[at..at + 4].copy_from_slice(&grown.to_be_bytes());
    }
    out
}

/// Whether some process has `fifo` open for reading, or is waiting to.
#[cfg(target_os = "linux")]
fn has_reader(fifo: &Path) -> bool {
    use std::os::unix::fs::OpenOptionsExt;
    const O_NONBLOCK: i32 = 0o4000;
    // Opening a FIFO for writing without blocking fails (ENXIO) unless a
    // reader has it open, and succeeds when one is blocked opening it.
    fs::OpenOptions::new()
        .write(true)
        .custom_flags(O_NONBLOCK)
        .open(fifo)
        .is_ok()
}

/// Run a tool and fail if anything opens one of `fifos` while it runs.
#[cfg(target_os = "linux")]
fn run_watching(dir: &Path, args: &[&str], fifos: &[PathBuf]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_stratum-video"))
        .args(args)
        .current_dir(dir)
        .env_remove("STRATUM_VIDEO_ROOT")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    loop {
        let done = child.try_wait().unwrap().is_some();
        if let Some(opened) = fifos.iter().find(|fifo| has_reader(fifo)) {
            let _ = child.kill();
            panic!("{args:?} opened {}", opened.display());
        }
        if done {
            return child.wait_with_output().unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// A plan may name only a single-file container. A playlist, a concat list or
/// a reference movie would make FFmpeg read files that nothing hashed, in the
/// root or outside it; each is refused and the file it names is never opened.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs ffmpeg, ffprobe and mkfifo on PATH"]
fn a_list_of_other_files_is_refused_and_what_it_names_is_never_opened() {
    let dir = Scratch::new("lists");
    fs::create_dir_all(dir.path("root/clips")).unwrap();
    fs::create_dir(dir.path("outside")).unwrap();
    let root = Scratch(dir.path("root"));
    let tag = "setparams=colorspace=bt709:color_primaries=bt709:color_trc=bt709:range=tv";
    let bars = "smptebars=s=160x90:r=25:d=2";
    ffmpeg(
        &root.0,
        &[
            "-f",
            "lavfi",
            "-i",
            bars,
            "-vf",
            tag,
            "-c:v",
            "ffv1",
            "clips/a.mkv",
        ],
    );
    ffmpeg(
        &root.0,
        &[
            "-f",
            "lavfi",
            "-i",
            bars,
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:r=48000:d=2",
            "-vf",
            tag,
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
            "clips/a.mp4",
        ],
    );
    ffmpeg(
        &root.0,
        &[
            "-f",
            "lavfi",
            "-i",
            bars,
            "-vf",
            &format!("trim=start_frame=16:end_frame=34,setpts=PTS-STARTPTS,{tag}"),
            "-c:v",
            "ffv1",
            "clips/retake.mkv",
        ],
    );
    // What the lists name: files that tell us when they are opened.
    let fifo = |path: PathBuf| {
        let made = Command::new("mkfifo").arg(&path).status().unwrap();
        assert!(made.success());
        path
    };
    let far = fifo(dir.path("outside/x.mkv"));
    let near = fifo(root.path("clips/near.mkv"));
    let sibling = fifo(root.path("clips/sibling.mp4"));
    std::os::unix::fs::symlink(&far, root.path("clips/seg.mkv")).unwrap();
    let fifos = [far.clone(), near, sibling.clone()];
    let hls = |line: &str| {
        format!("#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\n{line}\n#EXT-X-ENDLIST\n")
    };
    root.write("clips/abs.m3u8", &hls(far.to_str().unwrap()));
    root.write("clips/rel.m3u8", &hls("../../outside/x.mkv"));
    root.write("clips/url.m3u8", &hls(&format!("file://{}", far.display())));
    root.write("clips/disguised.mkv", &hls(far.to_str().unwrap()));
    root.write(
        "clips/link.ffconcat",
        "ffconcat version 1.0\nfile seg.mkv\n",
    );
    root.write("clips/in.ffconcat", "ffconcat version 1.0\nfile near.mkv\n");
    root.write("clips/real.ffconcat", "ffconcat version 1.0\nfile a.mkv\n");
    root.write("clips/frames-%04d.png", "not a picture\n");
    let reference = with_external_reference(&fs::read(root.path("clips/a.mp4")).unwrap(), &sibling);
    fs::write(root.path("clips/reference.mp4"), reference).unwrap();

    let good = json!({"path": "clips/a.mp4", "sha256": root.sha("clips/a.mp4")});
    let retake = json!({"path": "clips/retake.mkv", "sha256": root.sha("clips/retake.mkv")});
    let hashes = packet_hashes(&root.path("clips/a.mp4")).unwrap();
    let packets = stratum_video::stitch::packets_digest(&hashes);
    let before = tree(&root.0).len();
    let mut plans = 0;
    for name in [
        "clips/abs.m3u8",
        "clips/rel.m3u8",
        "clips/url.m3u8",
        "clips/disguised.mkv",
        "clips/link.ffconcat",
        "clips/in.ffconcat",
        "clips/real.ffconcat",
        "clips/frames-%04d.png",
        "clips/reference.mp4",
    ] {
        let bad = json!({"path": name, "sha256": root.sha(name)});
        root.write("producer.json", &json!({"outputs": [bad]}).to_string());
        let review = json!({"schema": "review-cut/2", "clock": {"rate": 25, "frames": 20},
            "resolution": {"width": 160, "height": 90}, "status": "diagnostic",
            "clips": [{"id": "a", "delivery": [0, 20], "source_start": 0, "status": "imported",
                "media": bad,
                "producer": {"path": "producer.json", "sha256": root.sha("producer.json")}}]});
        let stitch = |media: &Value, audio: &Value| {
            json!({"schema": "stitch/1", "rate": 25, "overlaps": [],
                "segments": [{"id": "a", "media": media, "keep": [0, 50]}],
                "audio": {"source": audio, "approved_packets_sha256": packets}})
        };
        let splice = |original: &Value, generated: &Value| {
            json!({"schema": "retake-plan/1", "rate": 25, "frames": 50, "retake": [20, 30],
                "generation": [16, 34], "overlap": 4, "original": original,
                "generated": generated})
        };
        let seams = |cut: &Value, seam: Value| {
            let mut config: Value =
                serde_json::from_str(&seam_config("", "", json!([seam]))).unwrap();
            config["cut"] = cut.clone();
            config
        };
        let cases: [(&str, &str, Value, i32); 8] = [
            ("review-cut", "", review, 1),
            ("stitch assemble", "segment", stitch(&bad, &good), 1),
            ("stitch assemble", "audio source", stitch(&good, &bad), 1),
            ("stitch retake", "original", splice(&bad, &retake), 1),
            ("stitch retake", "generated", splice(&good, &bad), 1),
            ("seam-qa", "cut", seams(&bad, json!({"frame": 25})), 3),
            (
                "seam-qa",
                "reference",
                seams(
                    &good,
                    json!({"frame": 25, "overlap": {"frames": 5, "reference": bad}}),
                ),
                3,
            ),
            ("guide-check", "", Value::Null, 1),
        ];
        for (tool, role, plan, status) in cases {
            root.write("plan.json", &plan.to_string());
            let mut args: Vec<&str> = tool.split(' ').collect();
            if tool == "guide-check" {
                args.extend_from_slice(&[name, "50", "50", "25", "out"]);
            } else {
                args.extend_from_slice(&["plan.json", "out"]);
            }
            let out = run_watching(&root.0, &args, &fifos);
            let what = format!("{tool} {role} with {name}");
            assert_eq!(code(&out), status, "{what}: {}", stderr(&out));
            if name != "clips/reference.mp4" {
                assert!(
                    stderr(&out).contains("are refused"),
                    "{what}: {}",
                    stderr(&out)
                );
            }
            assert!(!root.path("out").exists(), "{what} left an output");
            plans += 1;
        }
    }
    assert_eq!(plans, 72);
    // Nothing was made beyond the two plan files this test rewrites.
    assert_eq!(tree(&root.0).len(), before + 2);

    // The same plans with a real clip in the list's place are accepted, so
    // the refusals above are of the lists and not of the plans.
    let good_mkv = json!({"path": "clips/a.mkv", "sha256": root.sha("clips/a.mkv")});
    root.write(
        "plan.json",
        &json!({"schema": "stitch/1", "rate": 25, "overlaps": [],
            "segments": [{"id": "a", "media": good_mkv, "keep": [0, 50]}],
            "audio": {"source": good, "approved_packets_sha256": packets}})
        .to_string(),
    );
    let out = run_watching(&root.0, &["stitch", "assemble", "plan.json", "out"], &fifos);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
}

/// A clip named through a link that stays in the root is read, in the
/// sandbox, as the file the link leads to, and the receipt records the name
/// that was given.
#[cfg(unix)]
#[test]
#[ignore = "needs ffmpeg and ffprobe on PATH"]
fn a_clip_named_through_a_link_in_the_root_is_recorded_by_that_name() {
    let root = Scratch::new("named-by-link");
    fs::create_dir(root.path("clips")).unwrap();
    fs::create_dir(root.path("review")).unwrap();
    std::os::unix::fs::symlink("clips", root.path("clipdir")).unwrap();
    std::os::unix::fs::symlink("review", root.path("reviewdir")).unwrap();
    ffmpeg(
        &root.0,
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=gray:size=64x64:rate=25:duration=1",
            "-c:v",
            "ffv1",
            "clips/guide.mkv",
        ],
    );
    let out = run(
        &root.0,
        &[
            "guide-check",
            "clipdir/guide.mkv",
            "10",
            "25",
            "25",
            "reviewdir/guide.json",
        ],
    );
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let receipt = fs::read_to_string(root.path("review/guide.json")).unwrap();
    assert!(receipt.contains("\"clipdir/guide.mkv\""), "{receipt}");
    assert!(!receipt.contains("clips/guide.mkv"), "{receipt}");
}

/// An output directory named through a link that stays in the root: the
/// three tools that hand FFmpeg a file inside the directory they have just
/// made succeed, the receipt records the name as it was given, and a
/// stitch that fails after the encode removes its directory as it does
/// without a link.
#[cfg(unix)]
#[test]
#[ignore = "needs ffmpeg, ffprobe, sh and sha256sum on PATH"]
fn an_output_directory_named_through_a_link_in_the_root_works_as_named() {
    let dir = Scratch::new("out-by-link");
    let bin = Path::new(env!("CARGO_BIN_EXE_stratum-video"))
        .parent()
        .unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin.to_path_buf())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let out = Command::new("sh")
        .arg(examples().join("walkthrough.sh"))
        .arg(dir.path("production"))
        .env("PATH", &path)
        .output()
        .unwrap();
    assert_eq!(code(&out), 0, "{}\n{}", stdout(&out), stderr(&out));
    let root = Scratch(dir.path("production"));
    fs::create_dir(root.path("outs")).unwrap();
    std::os::unix::fs::symlink("outs", root.path("outlink")).unwrap();

    for (tool, plan, name, file) in [
        (
            vec!["stitch", "assemble"],
            "plans/stitch.json",
            "x",
            "stitched.mp4",
        ),
        (
            vec!["stitch", "retake"],
            "plans/retake.json",
            "rt",
            "stitched.mp4",
        ),
        (
            vec!["review-cut"],
            "plans/review-cut.json",
            "rc",
            "provisional-master.mp4",
        ),
    ] {
        // Once through the link and once by the directory's own name.
        let mut receipts = Vec::new();
        for parent in ["outlink", "outs/direct"] {
            fs::create_dir_all(root.path(parent)).unwrap();
            let wanted = format!("{parent}/{name}");
            let mut args = tool.clone();
            args.extend([plan, wanted.as_str()]);
            let out = run(&root.0, &args);
            assert_eq!(code(&out), 0, "{args:?}: {}", stderr(&out));
            let receipt =
                fs::read_to_string(root.path(&format!("{wanted}/complete.json"))).unwrap();
            assert!(
                receipt.contains(&format!("\"{wanted}/{file}\"")),
                "{args:?}: {receipt}"
            );
            receipts.push(receipt.replace(parent, "PARENT"));
        }
        // The same receipt, but for the name that was given.
        assert_eq!(receipts[0], receipts[1], "{tool:?}");
        assert!(root.path(&format!("outs/{name}/{file}")).is_file());
        assert!(!receipts[0].contains("outs/"), "{}", receipts[0]);
    }

    // A retake that cannot meet its threshold fails after the encode, and
    // leaves nothing, through the link as without it.
    let mut plan: Value = root.json("plans/retake.json");
    plan["thresholds"] = json!({"min_unchanged_psnr_db": 500.0, "provenance": "test"});
    root.write("plans/retake-fails.json", &plan.to_string());
    for parent in ["outlink", "outs/direct"] {
        let wanted = format!("{parent}/fails");
        let out = run(
            &root.0,
            &["stitch", "retake", "plans/retake-fails.json", &wanted],
        );
        assert_eq!(code(&out), 1, "{}", stderr(&out));
        assert!(
            stderr(&out).contains("unchanged frames drifted"),
            "{}",
            stderr(&out)
        );
        // The whole output directory is gone, by either name.
        assert!(!root.path(&wanted).exists(), "{wanted} was left behind");
        assert!(!root.path("outs/fails").exists());
    }
}
