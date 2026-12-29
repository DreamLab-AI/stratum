use std::{
    fs,
    io::Write,
    process::{Command, Output, Stdio},
};

fn run(code: &str, extra: &[&str]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_statcraft-run"))
        .args(["run", "tests/input.csv", "-"])
        .args(extra)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(code.as_bytes());
    child.wait_with_output().unwrap()
}
#[test]
fn csv_measurements_keep_input_precision() {
    let result = run("DESCRIPTIVES /VARIABLES=x.", &[]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let data: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(
        data["dataset"],
        serde_json::json!({"cases":3,"variables":1})
    );
    let mean = data["results"][0]["result"][0]["mean"].as_f64().unwrap();
    assert!((mean - (0.123456 + 0.654321 + 0.246813) / 3.).abs() < 1e-12);
}
#[test]
fn reject_unusable_script_or_sheet() {
    for (s, extra) in [
        ("", vec![]),
        ("NOTACOMMAND.", vec![]),
        ("DESCRIPTIVES /VARIABLES=x.", vec!["--sheet", "bogus"]),
    ] {
        assert!(!run(s, &extra).status.success());
    }
}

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
fn a_named_pipe_is_refused_in_time_and_lost_streams_do_not_panic() {
    let dir = std::env::temp_dir().join(format!("statcraft-run-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let pipe = dir.join("pipe.csv");
    assert!(Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .unwrap()
        .success());
    let pipe = pipe.to_str().unwrap();
    let runner = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_statcraft-run"));
        command.args(args);
        command
    };
    for args in [["run", pipe, "-"], ["run", "tests/input.csv", pipe]] {
        let ended = status(&mut runner(&args), Stdio::null(), Stdio::null());
        assert_eq!(ended, Some(1), "{args:?}");
    }
    for stream in lost() {
        assert_eq!(status(&mut runner(&[]), Stdio::null(), stream), Some(1));
    }
    for stream in lost() {
        let ended = status(&mut runner(&["syntax-help"]), stream, Stdio::null());
        assert_eq!(ended, Some(1));
    }
    fs::remove_dir_all(dir).unwrap();
}
