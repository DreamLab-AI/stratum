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

/// 1 is a regression or a plateau there, so a lost report is 3.
#[test]
fn a_lost_trajectory_is_not_a_regression() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    for (i, score) in [(0, 50), (1, 60)] {
        let iteration = dir.join(format!("scores/iter{i}"));
        fs::create_dir_all(&iteration).unwrap();
        let axes = [
            "scientific_depth",
            "technical_execution",
            "logical_flow",
            "writing_clarity",
            "evidence_presentation",
            "academic_style",
        ]
        .map(|axis| format!(r#""{axis}": {{"score": {score}}}"#));
        let text = format!(r#"{{"axis_scores": {{{}}}}}"#, axes.join(", "));
        fs::write(iteration.join("score.json"), text).unwrap();
    }
    let args = [
        "score-trajectory",
        "--scores-dir",
        "scores",
        "--report-path",
        "report.json",
    ];
    let whole = papers(dir, &args).output().unwrap();
    assert_eq!(whole.status.code(), Some(0), "{whole:?}");
    let last = "Report written to: report.json\n";
    let report = whole.stdout.len() - last.len();
    assert!(whole.stdout.ends_with(last.as_bytes()));

    // The report itself is lost.
    let (status, said) = run(&mut papers(dir, &args), full(), Stdio::piped());
    assert_eq!(status, Some(3), "{said}");
    assert!(said.contains("standard output"), "{said}");

    // The report fits and the line after it does not: standard output is a
    // file with room for that much before the limit on its size, 128 blocks
    // of 512 bytes.
    let shown = dir.join("shown");
    fs::write(&shown, vec![b'.'; 128 * 512 - report]).unwrap();
    let stdout = fs::OpenOptions::new().append(true).open(&shown).unwrap();
    let mut command = Command::new("sh");
    command
        .current_dir(dir)
        .args(["-c", "trap '' XFSZ; ulimit -f 128; exec \"$0\" \"$@\""])
        .arg(env!("CARGO_BIN_EXE_stratum-papers"))
        .args(args);
    let (status, said) = run(&mut command, stdout.into(), Stdio::piped());
    assert_eq!(status, Some(3), "{said}");
    assert!(said.contains("standard output"), "{said}");
    let shown = fs::read(&shown).unwrap();
    assert!(shown.ends_with(&whole.stdout[..report]));
}
