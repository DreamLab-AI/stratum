//! A named pipe is refused in time, and a stream that cannot be written does not panic.
//!
//! No media program is started: each command ends before that.
use std::{path::Path, process::Command};
use stratum_safe_io::probe::{Fifo, keeps_status, refuses, reports_lost_output};

fn video(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-video"));
    command.current_dir(dir).env("PATH", dir).args(args);
    command.env_remove("STRATUM_VIDEO_ROOT");
    command
}

#[test]
fn a_named_pipe_is_refused_in_time() {
    let pipe = Fifo::new("pipe");
    let refused = "not a regular file";
    for (args, code) in [
        (&["scene-exchange", "validate", "pipe"][..], 1),
        (&["prompt-lint", "--film", "pipe"], 2),
        (&["window-plan", "diff", "pipe", "pipe"], 1),
        (&["review-cut", "pipe", "new"], 1),
        (&["stitch", "assemble", "pipe", "new"], 1),
        (&["seam-qa", "pipe", "new"], 3),
        (&["explainer-compose", "validate", "pipe"], 1),
    ] {
        refuses(&mut video(pipe.dir(), args), code, refused);
    }
    // This tool gives its reasons in its report, on standard output.
    keeps_status(&mut video(pipe.dir(), &["contract-check", "pipe", "."]), 1);
}

#[test]
fn a_lost_standard_error_keeps_the_status() {
    let dir = Fifo::new("unused");
    for (args, code) in [
        (&[][..], 2),
        (&["no-such-tool"], 2),
        (&["scene-exchange"], 1),
        (&["prompt-lint"], 2),
        (&["seam-qa"], 3),
        (&["guide-check"], 1),
        (&["generation-cache", "no-such-verb"], 2),
        (&["render-gate"], 2),
        (&["explainer-compose"], 1),
        (&["__jail"], 126),
    ] {
        keeps_status(&mut video(dir.dir(), args), code);
    }
}

#[test]
fn lost_output_is_a_failure_and_not_a_panic() {
    let dir = Fifo::new("unused");
    // `generation-cache` is left out: its help is printed by the published crate.
    for (args, code) in [
        (&["--help"][..], 1),
        (&["--version"], 1),
        (&["scene-exchange", "--help"], 1),
        (&["prompt-lint", "--help"], 2),
        (&["window-plan", "--help"], 1),
        (&["guide-check", "--help"], 1),
        (&["review-cut", "--help"], 1),
        (&["stitch", "--help"], 1),
        (&["seam-qa", "--help"], 3),
        (&["render-cache", "--help"], 1),
        (&["contract-check", "--help"], 1),
        (&["explainer-narrate", "--help"], 1),
        (&["programme-mix", "--help"], 1),
        (&["explainer-captions", "--help"], 1),
        (&["explainer-compose", "--help"], 1),
        (&["render-gate", "--help"], 2),
    ] {
        reports_lost_output(&mut video(dir.dir(), args), code);
    }
}
