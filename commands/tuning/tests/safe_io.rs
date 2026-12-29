//! A named pipe is refused in time, and a stream that cannot be written does not panic.
use serde_json::json;
use std::{fs, process::Command, process::Stdio};
use stratum_safe_io::probe::{full, keeps_status, refuses, run, unread, Fifo};

/// `train` complains about a panel that is too easy, and still succeeds.
#[test]
fn pipes_and_lost_streams() {
    let pipe = Fifo::new("pipe");
    let dir = pipe.dir();
    let item = |id: &str| json!({"input":id,"id":id,"expected":{"x":true}});
    let tests: Vec<_> = (0..6).map(|i| item(&format!("final{i}"))).collect();
    let spec = json!({"series":"trial","train":[item("train")],"validation":[item("held")],
        "test":tests,"replicates":3,"timeout_seconds":5,"max_calls":66,"seed":"old"});
    fs::write(dir.join("spec"), spec.to_string()).unwrap();
    let target = "#!/bin/sh\ncat >/dev/null\necho '{\"answer\":{\"x\":true},\"trace\":\"ok\"}'\n";
    fs::write(dir.join("target"), target).unwrap();
    let tune = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-tune"));
        command.current_dir(dir).args(args);
        command
    };
    refuses(
        &mut tune(&["freeze", "pipe", "target", "out"]),
        1,
        "regular",
    );
    keeps_status(&mut tune(&["freeze", "absent", "target", "out"]), 1);
    for (name, stdout) in [("one", full()), ("two", unread())] {
        let mut freeze = tune(&["freeze", "spec", "target", name]);
        let (status, said) = run(&mut freeze, stdout, Stdio::piped());
        assert_eq!(status, Some(1), "{said}");
        assert!(said.contains("standard output"), "{said}");
    }
    let made = tune(&["freeze", "spec", "target", "run"]).output().unwrap();
    let digest = String::from_utf8(made.stdout).unwrap();
    let mut train = tune(&["train", "run", "--approve", digest.trim()]);
    assert_eq!(run(&mut train, Stdio::null(), full()).0, Some(0));
}
