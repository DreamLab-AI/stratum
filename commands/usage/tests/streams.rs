//! A stream that cannot be written does not panic, and a named pipe is passed over.
use std::{
    fs,
    process::{Command, Stdio},
};

/// The exit status of `command`, which must end within 20 seconds.
fn status(command: &mut Command, stdout: Stdio, stderr: Stdio) -> Option<i32> {
    command.stdin(Stdio::null()).stdout(stdout).stderr(stderr);
    let mut child = command.spawn().unwrap();
    for _ in 0..2000 {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code();
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    child.kill().unwrap();
    panic!("{command:?} was still running after 20 seconds");
}

/// A device that refuses every byte, and a pipe whose reader has gone away.
fn lost() -> [Stdio; 2] {
    let full = fs::OpenOptions::new().write(true).open("/dev/full");
    [full.unwrap().into(), std::io::pipe().unwrap().1.into()]
}

#[test]
fn pipes_and_lost_streams() {
    let usage = |path: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-usage"));
        command.args(["--days", "1", "--until", "2026-01-01", path]);
        command
    };
    let dir = tempfile::tempdir().unwrap();
    let pipe = dir.path().join("pipe.jsonl");
    let made = Command::new("mkfifo").arg(&pipe).status().unwrap();
    assert!(made.success());
    let mut read = usage(pipe.to_str().unwrap());
    assert_eq!(status(&mut read, Stdio::null(), Stdio::null()), Some(1));

    for flags in [&[][..], &["--json"], &["--patterns"]] {
        for stream in lost() {
            let mut report = usage("tests/fixtures");
            let ended = status(report.args(flags), stream, Stdio::null());
            assert_eq!(ended, Some(1), "{flags:?}");
        }
    }
    for stream in lost() {
        let ended = status(&mut usage("tests/absent"), Stdio::null(), stream);
        assert_eq!(ended, Some(1));
    }
}
