//! A named pipe is refused in time, and a stream that cannot be written does not panic.
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};
use stratum_safe_io::probe::{keeps_status, refuses, reports_lost_output, Fifo};

fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A stand-in installation. Its `cad` ends with status 7.
#[test]
fn the_launcher_keeps_its_status() {
    let dir = Fifo::new("unused");
    let at = |name: &str| dir.dir().join(name);
    fs::create_dir_all(at("bin")).unwrap();
    fs::create_dir_all(at("server/bin")).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_cad"), at("bin/cad")).unwrap();
    fs::write(at("generation"), stratum_cad::generation()).unwrap();
    fs::write(at("server/bin/python"), "").unwrap();
    script(&at("server/bin/cad"), "exit 7");
    let cad = |args: &[&str]| {
        let mut command = Command::new(at("bin/cad"));
        command.args(args).env("STRATUM_CAD_CACHE", at("cache"));
        // Without Xvfb the launcher complains and goes on.
        command.env("PATH", at("empty"));
        command
    };
    keeps_status(&mut cad(&["run", "solve", "--study"]), 7);
    reports_lost_output(&mut cad(&["stratum-info"]), 1);
}

#[test]
fn a_named_pipe_among_the_wheels_is_refused_in_time() {
    let lock: serde_json::Value = serde_json::from_str(stratum_cad::LOCK).unwrap();
    let wheels = Fifo::new(lock["wheels"][0]["file"].as_str().unwrap());
    let python = wheels.dir().join("python");
    script(&python, &format!("echo {}", lock["python"]));
    let mut stage = Command::new(env!("CARGO_BIN_EXE_stratum-cad-stage"));
    stage.arg(wheels.dir().join("prefix")).arg(python);
    refuses(stage.arg(wheels.dir()), 1, "not a regular file");
}
