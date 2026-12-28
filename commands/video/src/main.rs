//! `stratum-video TOOL [ARGUMENTS]`: fifteen local tools. Ten plan, assemble
//! and check a video edit; five build a narrated walkthrough from a plan and
//! reviewed recordings. Each tool keeps its own arguments and exit statuses;
//! `stratum-video TOOL --help` or the README has them.
use std::{ffi::OsString, process::ExitCode};
use stratum_video::{
    cli, contract_check, explainer, jail, render_cache, review_cut, scene_exchange, stitch, windows,
};

const USAGE: &str = "usage: stratum-video TOOL [ARGUMENTS]

  scene-exchange    validate SCENE | compile SCENE OBSERVATION OUTPUT
  prompt-lint       static checks over film and performance plans
  window-plan       plan generation windows with chained keys, or diff two plans
  generation-cache  key, look up or store a generated file by its request hash
  guide-check       a guide video's decoded clock and held padding
  review-cut        a fixed-clock diagnostic cut from hashed clips
  stitch            assemble, retake or plan-retake, frame-exact
  seam-qa           measure every join of an assembled cut
  render-cache      a complete frame cache after a scoped revision
  contract-check    a gate ledger with hash-backed evidence

  explainer-narrate   a recording script, then a plan retimed to reviewed takes
  programme-mix       one programme mix of voice and an optional music bed
  explainer-captions  WebVTT and SRT captions from sentence times
  explainer-compose   validate or compose a narrated walkthrough from a plan
  render-gate         review frames, on-screen text and budget of a delivery

Tools that read or write media need ffmpeg and ffprobe on PATH; render-gate
also uses tesseract. Paths are relative to the production root: --root DIR,
else $STRATUM_VIDEO_ROOT, else the working directory (scene-exchange and
contract-check take plain paths). --version prints the version.";

/// Report a walkthrough tool's error with its name and return status 1.
fn named<E: std::fmt::Display>(tool: &str, result: Result<(), E>) -> u8 {
    failed(result.map_err(|error| format!("{tool}: {error}")))
}

/// `render-gate`: 0 when no check failed, 1 when one did, 2 for an error.
fn render_gate(args: Vec<OsString>) -> u8 {
    match explainer::gate::run(args) {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(error) => {
            eprintln!("render-gate: {error}");
            2
        }
    }
}

/// Report a tool's error on standard error and return its failure status.
fn failed<E: std::fmt::Display>(result: Result<(), E>) -> u8 {
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

fn main() -> ExitCode {
    let mut args: Vec<OsString> = std::env::args_os().skip(1).collect();
    // The internal call that confines this process and becomes ffmpeg,
    // ffprobe or tesseract. It is checked before anything else and starts
    // nothing else.
    if args
        .first()
        .is_some_and(|first| first == stratum_sandbox::ENTRY)
    {
        return jail::enter(args.into_iter().skip(1));
    }
    if args.is_empty() {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let tool = args.remove(0);
    let status = match tool.to_str() {
        Some("scene-exchange") => failed(scene_exchange::run(args)),
        Some("prompt-lint") => cli::prompt_lint(args),
        Some("window-plan") => failed(windows::run(args)),
        Some("generation-cache") => cli::generation_cache(args),
        Some("guide-check") => cli::guide_check(args),
        Some("review-cut") => failed(review_cut::run(args)),
        Some("stitch") => failed(stitch::run(args)),
        Some("seam-qa") => cli::seam_qa(args),
        Some("render-cache") => failed(render_cache::run(args)),
        Some("contract-check") => contract_check::run(args),
        Some("explainer-narrate") => named("explainer-narrate", explainer::narrate::run_cli(args)),
        Some("programme-mix") => named("programme-mix", explainer::mix::run_cli(args)),
        Some("explainer-captions") => {
            named("explainer-captions", explainer::captions::run_cli(args))
        }
        Some("explainer-compose") => named("explainer-compose", explainer::compose::run(args)),
        Some("render-gate") => render_gate(args),
        Some("--help" | "-h" | "help") => {
            println!("{USAGE}");
            0
        }
        Some("--version" | "-V") => {
            println!("stratum-video {}", env!("CARGO_PKG_VERSION"));
            0
        }
        _ => {
            eprintln!("unknown tool {tool:?}\n\n{USAGE}");
            2
        }
    };
    ExitCode::from(status)
}
