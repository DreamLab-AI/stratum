//! The library does not wait on a FIFO, and the program keeps its exit status when standard
//! output or standard error cannot be written.
#![cfg(target_os = "linux")]

mod common;

use common::Scratch;
use std::{
    fs,
    process::{Command, Stdio},
    sync::mpsc,
    time::Duration,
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
    let mut reader = Command::new("true").stdin(Stdio::piped()).spawn().unwrap();
    let unread = reader.stdin.take().unwrap();
    reader.wait().unwrap();
    [full.unwrap().into(), unread.into()]
}

#[test]
fn the_library_refuses_a_fifo_in_time() {
    let s = Scratch::new("library-fifo");
    let pipe = s.root.join("pipe");
    let made = Command::new("mkfifo").arg(&pipe).status().unwrap();
    assert!(made.success());
    let (done, wait) = mpsc::channel();
    std::thread::spawn(move || {
        let hashed = generation_cache::sha256_file(&pipe).map_err(|e| e.to_string());
        done.send(hashed).unwrap();
        let spent = generation_cache::ledger_spend(&pipe, "fal");
        done.send(spent.map(|_| String::new()).map_err(|e| e.to_string()))
    });
    for _ in 0..2 {
        let result = wait.recv_timeout(Duration::from_secs(20));
        let error = result.expect("the open waited for a writer").unwrap_err();
        assert!(error.ends_with("pipe: not a regular file"), "{error}");
    }
}

#[test]
fn lost_streams_keep_the_exit_status() {
    let s = Scratch::new("streams");
    let program = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_generation-cache"));
        command.arg("--root").arg(&s.root).args(args);
        command
    };
    let request = ["--provider", "pocket", "--text", "Hello."];
    let verb = |verb: &str| {
        let mut command = program(&[verb]);
        command.args(request);
        command
    };
    for stream in lost() {
        // 1 is a miss, 2 an error.
        assert_eq!(status(&mut verb("lookup"), Stdio::null(), stream), Some(1));
    }
    for stream in lost() {
        assert_eq!(
            status(&mut program(&["none"]), Stdio::null(), stream),
            Some(2)
        );
    }
    for stream in lost() {
        assert_eq!(status(&mut verb("key"), stream, Stdio::null()), Some(2));
    }
    for stream in lost() {
        assert_eq!(
            status(&mut program(&["--help"]), stream, Stdio::null()),
            Some(2)
        );
    }
}
