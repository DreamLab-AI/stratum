//! `stratum-video TOOL [ARGUMENTS]`: ten local tools for planning, assembling
//! and checking a video edit. Each tool keeps its own arguments and exit
//! statuses; `stratum-video TOOL --help` or the README has them.
use std::{ffi::OsString, process::ExitCode};
use stratum_video::{
    cli, contract_check, jail, render_cache, review_cut, scene_exchange, stitch, windows,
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

Tools that read or write media need ffmpeg and ffprobe on PATH. Paths are
relative to the production root: --root DIR, else $STRATUM_VIDEO_ROOT, else the
working directory (scene-exchange and contract-check take plain paths).
--version prints the version.";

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
    // The internal call that confines this process and becomes ffmpeg or
    // ffprobe. It is checked before anything else and starts nothing else.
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
