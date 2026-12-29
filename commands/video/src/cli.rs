//! Command lines of the tools whose work is done in another module:
//! `prompt-lint`, `seam-qa`, `guide-check` and `generation-cache`.
//!
//! Each function takes the arguments after the tool's name and returns the
//! process exit status. The tools with a command line of their own are
//! [`crate::stitch::run`], [`crate::windows::run`], [`crate::render_cache::run`],
//! [`crate::review_cut::run`], [`crate::scene_exchange::run`] and
//! [`crate::contract_check::run`].
use crate::{
    clock::RationalRate,
    guide::check_video_padding,
    paths::{ROOT_ENV, Root, sha256_file, take_root_option},
    prompt_lint::{Annotations, Config, Finding, lint_film, lint_performance, receipt},
    seam_qa,
};
use generation_cache::sha256_hex;
use serde_json::{Value, json};
use std::{
    error::Error,
    ffi::{OsStr, OsString},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use stratum_safe_io::{errln, out, outln};

const PROMPT_LINT_HELP: &str = "Usage: stratum-video prompt-lint [--root DIR] [--film PLAN] [--performance PLAN [--scene SCENE_PLAN]]
                   [--config CONFIG] [--annotations FILE] [--out NEW_RECEIPT]
Static checks over film-bake/2 and performance-plan/2 inputs before any render.
At least one of --film / --performance is required. Paths are relative to the
production root (--root, $STRATUM_VIDEO_ROOT, cwd) and must stay inside it. The
receipt (JSON) goes to --out (must not exist) or stdout.
Exit: 0 no errors, 1 error findings, 2 bad usage/input.
  --config        prompt-lint-config/1: thresholds, provenance, rule severities
  --annotations   prompt-lint-annotations/1: cast look cards, emotion observations,
                  scene/location of segments (enables the look/emotion/continuity rules)
";

fn read_json(root: &Root, path: &str) -> Result<(Value, String), String> {
    let full = root.resolve(Path::new(path)).map_err(|e| e.to_string())?;
    let bytes = stratum_safe_io::read(full).map_err(|e| format!("{path}: {e}"))?;
    let value = serde_json::from_slice(&bytes).map_err(|e| format!("{path}: {e}"))?;
    Ok((value, sha256_hex(&bytes)))
}

fn prompt_lint_run(mut raw: Vec<OsString>) -> Result<u8, String> {
    if raw.iter().any(|a| a == "--help" || a == "-h") {
        out!("{PROMPT_LINT_HELP}")?;
        return Ok(0);
    }
    let root = Root::new(&take_root_option(&mut raw).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let mut opts = std::collections::BTreeMap::new();
    let mut it = raw.into_iter();
    while let Some(flag) = it.next() {
        let flag = flag.into_string().map_err(|_| "Arguments must be UTF-8")?;
        if ![
            "--film",
            "--performance",
            "--scene",
            "--config",
            "--annotations",
            "--out",
        ]
        .contains(&flag.as_str())
        {
            return Err(format!("Unknown argument {flag}\n\n{PROMPT_LINT_HELP}"));
        }
        let value = it
            .next()
            .ok_or_else(|| format!("{flag} needs a value"))?
            .into_string()
            .map_err(|_| "Arguments must be UTF-8")?;
        if opts.insert(flag.clone(), value).is_some() {
            return Err(format!("{flag} given twice"));
        }
    }
    if !opts.contains_key("--film") && !opts.contains_key("--performance") {
        return Err(format!("Nothing to lint\n\n{PROMPT_LINT_HELP}"));
    }
    if opts.contains_key("--scene") && !opts.contains_key("--performance") {
        return Err("--scene only applies with --performance".into());
    }
    // Refuse an output that exists or lies outside the root before linting.
    if let Some(p) = opts.get("--out")
        && root
            .resolve(Path::new(p))
            .map_err(|e| e.to_string())?
            .symlink_metadata()
            .is_ok()
    {
        return Err(format!("{p} exists; an output must be new"));
    }
    let read_json = |path: &str| read_json(&root, path);
    let rel = |p: &str| root.rel(Path::new(p)).map_err(|e| e.to_string());
    let mut inputs = json!({});
    let mut note = |role: &str, path: &str, sha: &str| -> Result<(), String> {
        inputs[role] = json!({"path": rel(path)?, "sha256": sha});
        Ok(())
    };
    let config = match opts.get("--config") {
        Some(p) => {
            let (v, sha) = read_json(p)?;
            note("config", p, &sha)?;
            Config::from_value(v).map_err(|e| format!("{p}: {e}"))?
        }
        None => Config::default(),
    };
    let annotations = match opts.get("--annotations") {
        Some(p) => {
            let (v, sha) = read_json(p)?;
            note("annotations", p, &sha)?;
            let a: Annotations = serde_json::from_value(v).map_err(|e| format!("{p}: {e}"))?;
            if a.schema != "prompt-lint-annotations/1" {
                return Err(format!("{p}: schema must be prompt-lint-annotations/1"));
            }
            Some(a)
        }
        None => None,
    };
    let mut findings: Vec<Finding> = Vec::new();
    let mut skipped = Vec::new();
    if let Some(p) = opts.get("--film") {
        let (v, sha) = read_json(p)?;
        note("film", p, &sha)?;
        let (f, s) = lint_film(&v, &root, annotations.as_ref(), &config)?;
        findings.extend(f);
        skipped.extend(s);
    }
    if let Some(p) = opts.get("--performance") {
        let (v, sha) = read_json(p)?;
        note("performance", p, &sha)?;
        let scene = match opts.get("--scene") {
            Some(s) => {
                let (sv, ssha) = read_json(s)?;
                note("scene", s, &ssha)?;
                Some(sv)
            }
            None => None,
        };
        let (f, s) = lint_performance(&v, scene.as_ref(), &root, &config)?;
        findings.extend(f);
        skipped.extend(s);
    }
    let out = receipt(&config, inputs, &findings, &skipped);
    let text = serde_json::to_string_pretty(&out).map_err(|e| e.to_string())? + "\n";
    match opts.get("--out") {
        Some(p) => {
            root.write_new(Path::new(p), text.as_bytes())
                .map_err(|e| e.to_string())?;
        }
        None => out!("{text}")?,
    }
    Ok(if out["errors"].as_u64() == Some(0) {
        0
    } else {
        1
    })
}

/// `prompt-lint`: lint film and performance plans before any render.
///
/// Exit status: 0 when there is no error-severity finding (a warning-only run
/// passes; every receipt is `provisional` and `acceptance: editorial`), 1 when
/// any rule of error severity fires, 2 for usage or input problems.
pub fn prompt_lint(args: Vec<OsString>) -> u8 {
    prompt_lint_run(args).unwrap_or_else(|error| {
        errln!("{error}");
        2
    })
}

const SEAM_QA_HELP: &str = "usage: stratum-video seam-qa [--root DIR] CONFIG RECEIPT\n\
Measure each seam of an assembled cut (pop, look steps, detail, audio step and\n\
click, overlap PSNR) against a threshold set and write a receipt.\n\
CONFIG and RECEIPT are relative to the production root (--root, $STRATUM_VIDEO_ROOT, cwd).\n\
RECEIPT must not exist.\n\
exit: 0 PASS (a measurement; acceptance is editorial), 1 FAIL, 2 BLOCKED/NOT_RUN, 3 error";

fn seam_qa_run(mut args: Vec<OsString>) -> Result<u8, Box<dyn Error>> {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        outln!("{SEAM_QA_HELP}")?;
        return Ok(0);
    }
    let root = Root::new(&take_root_option(&mut args)?)?;
    let [config_path, receipt_path] = args.as_slice() else {
        return Err(SEAM_QA_HELP.into());
    };
    let config: seam_qa::Config = serde_json::from_slice(&crate::paths::read_named(
        &root.resolve(config_path.as_ref())?,
    )?)?;
    // Refuse a receipt that exists (an input named by mistake, say) or lies
    // outside the root before any frame is decoded.
    let dest = root.resolve(receipt_path.as_ref())?;
    if dest.symlink_metadata().is_ok() {
        return Err(format!(
            "{} exists; an output must be new",
            Path::new(receipt_path).display()
        )
        .into());
    }
    let receipt = seam_qa::run(&root, &config)?;
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    root.write_new(&dest, &serde_json::to_vec_pretty(&receipt)?)?;
    let verdict = receipt["verdict"].as_str().unwrap_or("BLOCKED");
    outln!("seam-qa {verdict} (measurement only: acceptance is editorial)")?;
    Ok(match verdict {
        "PASS" => 0,
        "FAIL" => 1,
        _ => 2,
    })
}

/// `seam-qa`: measure every join of an assembled cut and write a receipt.
///
/// `CONFIG` is a `seam-qa/1` JSON file (cut asset, seam frames, optional
/// overlaps, threshold set); `RECEIPT` is written inside the production root.
/// Exit status: 0 PASS (a measurement; acceptance is editorial), 1 FAIL,
/// 2 BLOCKED or NOT_RUN, 3 error.
pub fn seam_qa(args: Vec<OsString>) -> u8 {
    seam_qa_run(args).unwrap_or_else(|error| {
        errln!("{error}");
        3
    })
}

const GUIDE_CHECK_HELP: &str = "usage: stratum-video guide-check [--root DIR] VIDEO DELIVERY_COUNT MODEL_COUNT RATE NEW_RECEIPT
Check a guide video's decoded clock and frame count, and that every frame after
the last delivery frame repeats it. RATE is 25 or 30000/1001. VIDEO and
NEW_RECEIPT are relative to the production root (--root, $STRATUM_VIDEO_ROOT,
cwd). NEW_RECEIPT must not exist. Exit: 0 verified, 1 refused.";

fn guide_check_run(mut raw: Vec<OsString>) -> Result<(), Box<dyn Error>> {
    if raw.iter().any(|a| a == "--help" || a == "-h") {
        outln!("{GUIDE_CHECK_HELP}")?;
        return Ok(());
    }
    let root = Root::new(&take_root_option(&mut raw)?)?;
    let args: Vec<String> = raw
        .into_iter()
        .map(|s| s.into_string().map_err(|_| "arguments must be UTF-8"))
        .collect::<Result<_, _>>()?;
    if args.len() != 5 {
        return Err(GUIDE_CHECK_HELP.into());
    }
    let path = root.resolve(Path::new(&args[0]))?;
    if root
        .resolve(Path::new(&args[4]))?
        .symlink_metadata()
        .is_ok()
    {
        return Err(format!("{} exists; an output must be new", args[4]).into());
    }
    let mut report = check_video_padding(
        &path,
        args[1].parse()?,
        args[2].parse()?,
        args[3].parse::<RationalRate>()?,
    )?;
    report["path"] = json!(root.rel(&path)?);
    report["sha256"] = json!(sha256_file(&path)?);
    root.write_new(
        Path::new(&args[4]),
        format!("{}\n", serde_json::to_string_pretty(&report)?).as_bytes(),
    )?;
    outln!(
        "verified guide clock and {} held padding frames",
        report["padding_frames"]
    )?;
    Ok(())
}

/// `guide-check`: check a guide video's decoded clock and held padding.
///
/// Arguments: `[--root DIR] VIDEO DELIVERY_COUNT MODEL_COUNT RATE NEW_RECEIPT`,
/// where `RATE` is `25` or `30000/1001`. The receipt records a root-relative
/// path. Exit status 1 on any failure.
pub fn guide_check(args: Vec<OsString>) -> u8 {
    match guide_check_run(args) {
        Ok(()) => 0,
        Err(error) => {
            errln!("{error}");
            1
        }
    }
}

/// The ledger `store` appends to when `--receipt` is not given.
const DEFAULT_LEDGER: &str = "generation-receipt.jsonl";
/// Where the crate keeps cached files, relative to the root.
const CACHE_DIR: &str = "cache/generation";

fn is_sha256(value: &OsStr) -> bool {
    value
        .to_str()
        .is_some_and(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Refuse a cache that holds a symbolic link anywhere: the directory itself,
/// a bucket, an entry or a file in one, wherever the link points.
///
/// This is wider than the crate's own rule. From 0.2.0 the crate opens
/// `cache/generation/<aa>/<key>/` one component at a time without following
/// links, and so refuses a link on the way to the entry of the request in
/// hand, at `complete.json` and at a listed output. It does not look at
/// another bucket, another entry or a file its `complete.json` does not
/// list; this walk refuses those too, for `key`, `lookup` and `store` alike,
/// at the cost of reading every directory of the cache on every call.
///
/// The walk is one pass over a cache that other commands may be writing to.
/// A staging directory or stale entry that was listed and is gone when it
/// is read is passed over; what a writer adds after its bucket was read is
/// not seen by this call.
fn cache_without_links(root: &Root) -> Result<(), Box<dyn Error>> {
    let refuse = |path: &Path| -> Box<dyn Error> {
        format!(
            "{} is a symbolic link; the generation cache must hold none",
            root.rel(path)
                .unwrap_or_else(|_| path.display().to_string())
        )
        .into()
    };
    // `cache` and `cache/generation` themselves, then everything below.
    let mut pending = Vec::new();
    for level in ["cache", CACHE_DIR] {
        let path = root.dir().join(level);
        match path.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("{level}: {e}").into()),
            Ok(meta) if meta.file_type().is_symlink() => return Err(refuse(&path)),
            Ok(meta) if !meta.is_dir() => {
                return Err(format!("{level} is not a directory").into());
            }
            // The cache directory was seen by its own name, not in a listing.
            Ok(_) if level == CACHE_DIR => pending.push((path, false)),
            Ok(_) => {}
        }
    }
    // Other writers may be at work: a `store` writes into a staging directory
    // in the bucket and renames it into place, and removes a stale entry. A
    // name that a listing gave a moment ago and that is no longer there has
    // vanished in that way and holds nothing to refuse, so it is passed
    // over. Nothing else is: any other error stops the command, a link that
    // is seen is refused, and a cache directory that is itself gone between
    // the check above and its listing is an error.
    while let Some((dir, listed)) = pending.pop() {
        let shown = |e: std::io::Error| format!("{}: {e}", dir.display());
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if listed && e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(shown(e).into()),
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                // The directory went while it was being read.
                Err(e) if listed && e.kind() == ErrorKind::NotFound => break,
                Err(e) => return Err(shown(e).into()),
            };
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("{}: {e}", entry.path().display()).into()),
            };
            if kind.is_symlink() {
                return Err(refuse(&entry.path()));
            }
            if kind.is_dir() {
                pending.push((entry.path(), true));
            }
        }
    }
    Ok(())
}

/// What `stratum-video` asks of every `generation-cache` call beyond what
/// the crate asks, checked before the crate runs, for `key`, `lookup` and
/// `store` alike: the files it is given and its ledger pass
/// [`Root::resolve`], like every other path of this program, and its cache
/// holds no symbolic link at any level ([`cache_without_links`]).
///
/// Whether the ledger is one is left to the crate, which from 0.2.0 checks
/// the file it has open: absent, or a regular file with one hard link whose
/// lines are all receipt lines, not an input of the same call and not inside
/// the cache.
fn generation_cache_guard(args: &[OsString]) -> Result<(), Box<dyn Error>> {
    let mut rest = args.to_vec();
    if rest.iter().any(|a| a == "--help" || a == "-h") || rest.is_empty() {
        return Ok(());
    }
    let root = Root::new(&take_root_option(&mut rest)?)?;
    let mut ledger = PathBuf::from(DEFAULT_LEDGER);
    let mut flags = rest.iter().skip(1);
    while let (Some(flag), Some(value)) = (flags.next(), flags.next()) {
        match flag.to_str() {
            Some("--params" | "--input" | "--output") => {
                root.resolve(Path::new(value))?;
            }
            Some("--weight") if !is_sha256(value) => {
                root.resolve(Path::new(value))?;
            }
            Some("--receipt") => ledger = PathBuf::from(value),
            _ => {}
        }
    }
    cache_without_links(&root)?;
    root.resolve(&ledger)?;
    Ok(())
}

/// `generation-cache`: key, look up and store generated assets by request hash.
///
/// The work and the usage text are those of the published `generation-cache`
/// crate ([`generation_cache::run_cli`], version 0.2.1), with this package's
/// root variable. That crate opens the cache, every file named on the command
/// line and the ledger one path component at a time below the root, without
/// following a symbolic link, and appends its receipt line only to a file it
/// has checked to be a ledger with a single hard link.
///
/// Two checks of this program run first, for `key`, `lookup` and `store`
/// alike. Every file named on the command line and the ledger are resolved
/// with [`Root::resolve`], so the refusal of a path that leaves the root is
/// this program's own, as for every other tool. And the cache directory is
/// walked and refused if it holds a symbolic link at any level (the
/// directory, a bucket, an entry, a file), which is wider than the crate's
/// rule: the crate looks only at the levels the request in hand reaches.
///
/// The ledger is the one output that is appended to; a cached file is never
/// replaced. Exit status 0 on a hit or a completed command, 1 on a cache miss
/// (`miss ...` on standard error), 2 on an error.
pub fn generation_cache(args: Vec<OsString>) -> u8 {
    if let Err(error) = generation_cache_guard(&args) {
        errln!("generation-cache: {error}");
        return 2;
    }
    match generation_cache::run_cli(args, ROOT_ENV) {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(error) => {
            errln!("generation-cache: {error}");
            2
        }
    }
}
