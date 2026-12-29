//! A named pipe is refused in time, and a stream that cannot be written does not panic.
use std::{fs, path::Path, process::Command, process::Stdio};
use stratum_safe_io::probe::{full, keeps_status, refuses, run, unread, Fifo};

fn papers(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-papers"));
    command.current_dir(dir).args(args);
    command
}

#[test]
fn a_named_pipe_is_refused_in_time() {
    let pipe = Fifo::new("pipe");
    let dir = pipe.dir();
    fs::write(dir.join("main.tex"), "\\documentclass{article}").unwrap();
    for (args, code) in [
        (&["consistency", "--idea", "pipe", "--log", "pipe"][..], 1),
        (&["orphan-cites", "main.tex", "pipe"], 2),
        (
            &[
                "arxiv-preflight",
                "--source",
                ".",
                "--main",
                "main.tex",
                "--log",
                "pipe",
            ],
            2,
        ),
    ] {
        refuses(&mut papers(dir, args), code, "not a regular file");
    }
}

#[test]
fn lost_streams_keep_the_documented_status() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    fs::write(dir.join("main.tex"), "See \\cite{absent}.").unwrap();
    fs::write(dir.join("clean.tex"), "Plain text.").unwrap();
    fs::write(dir.join("refs.bib"), "@article{other, title={Book}}").unwrap();
    // 1 is the finding, 2 an error of this command.
    keeps_status(
        &mut papers(dir, &["orphan-cites", "main.tex", "refs.bib"]),
        1,
    );
    keeps_status(&mut papers(dir, &["orphan-cites", "main.tex", "absent"]), 2);
    let clean = ["orphan-cites", "clean.tex", "refs.bib"];
    let (status, said) = run(&mut papers(dir, &clean), full(), Stdio::piped());
    assert_eq!(status, Some(2), "{said}");
    assert!(said.contains("standard output"), "{said}");
    // A reader that has gone away: quietly, with the conventional status.
    let quiet = run(&mut papers(dir, &clean), unread(), Stdio::piped());
    assert_eq!(quiet, (Some(141), String::new()));
}
