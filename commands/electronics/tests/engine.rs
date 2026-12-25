//! Tests that run ngspice are ignored by default. Run them with
//! `cargo test --locked -- --include-ignored` on Linux 6.12 or newer, with
//! `STRATUM_NGSPICE` naming the `ngspice` that `stage.sh` built.
//!
//! Tests that probe the sandbox with a shell need the `open-jail` feature:
//! `cargo test --locked --features open-jail -- --include-ignored`.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const SPICE: &str = env!("CARGO_BIN_EXE_stratum-spice");

/// A circuit kept with these tests.
fn circuit(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/circuits")
        .join(name)
}

/// A circuit the skill shows, so the skill's examples are what is tested.
fn example(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../skills/electronics/circuit-sim/examples")
        .join(name)
}

#[test]
fn the_skill_examples_are_present() {
    for name in ["rc-lowpass.cir", "rc-step.cir", "divider.cir"] {
        assert!(example(name).is_file(), "{name}");
    }
}

fn spice(args: &[&str]) -> Output {
    Command::new(SPICE).args(args).output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn summary(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|_| panic!("no JSON on stdout; stderr: {}", text(&out.stderr)))
}

fn near(found: &Value, wanted: f64, tolerance: f64) -> bool {
    found
        .as_f64()
        .is_some_and(|found| (found - wanted).abs() <= tolerance * wanted.abs())
}

#[test]
fn a_usage_error_exits_one_and_help_exits_zero() {
    assert_eq!(spice(&[]).status.code(), Some(1));
    assert_eq!(spice(&["x.cir", "--expect", "gain"]).status.code(), Some(1));
    assert_eq!(spice(&["x.cir", "--timeout", "0"]).status.code(), Some(1));
    let help = spice(&["--help"]);
    assert_eq!(help.status.code(), Some(0));
    assert!(text(&help.stdout).contains("never looked up on PATH"));
    assert_eq!(spice(&["--version"]).status.code(), Some(0));
}

#[test]
fn without_an_engine_nothing_runs() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(SPICE)
        .arg(example("divider.cir"))
        .env("STRATUM_NGSPICE", dir.path().join("absent"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("no ngspice at"));
    assert!(out.stdout.is_empty());
}

#[test]
fn ngspice_on_path_alone_is_not_used() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("ngspice");
    std::fs::write(&fake, "#!/bin/sh\ntouch ran\n").unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = Command::new(SPICE)
        .arg(example("divider.cir"))
        .env_remove("STRATUM_NGSPICE")
        .env("PATH", dir.path())
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(!dir.path().join("ran").exists());
}

#[test]
fn the_sandbox_entry_starts_nothing_but_the_engine() {
    if cfg!(feature = "open-jail") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(SPICE)
        .args(["__jail", "--", "/bin/sh", "-c", "touch ran"])
        .env_remove("STRATUM_NGSPICE")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(126));
    assert!(text(&out.stderr).contains("only this installation's ngspice"));
    assert!(!dir.path().join("ran").exists());
}

#[test]
#[ignore = "requires STRATUM_NGSPICE naming the staged ngspice, and Linux 6.12 or newer"]
fn a_frequency_sweep_is_measured_and_written_out() {
    let dir = tempfile::tempdir().unwrap();
    let out_dir = dir.path().join("results");
    let out = spice(&[
        example("rc-lowpass.cir").to_str().unwrap(),
        "--out",
        out_dir.to_str().unwrap(),
        "--expect",
        "corner=1500..1700",
        "--expect",
        "gain1k=-2..-1",
        "--strict",
    ]);
    let found = summary(&out);
    assert_eq!(out.status.code(), Some(0), "{found:#}");
    assert_eq!(found["ok"], true);
    assert_eq!(found["ngspice"], "47");
    assert!(
        near(&found["measurements"]["corner"], 1591.5, 0.01),
        "{found:#}"
    );
    assert!(
        near(&found["measurements"]["gain1k"], -1.445, 0.01),
        "{found:#}"
    );
    assert_eq!(found["analyses"][0]["name"], "AC Analysis");
    assert_eq!(found["analyses"][0]["complex"], true);
    assert_eq!(found["analyses"][0]["points"], 81);
    assert_eq!(found["analyses"][0]["csv"], "ac-analysis.csv");
    assert_eq!(found["warnings"].as_array().unwrap().len(), 0, "{found:#}");
    let csv = std::fs::read_to_string(out_dir.join("ac-analysis.csv")).unwrap();
    assert_eq!(csv.lines().count(), 82);
    assert!(csv.starts_with("frequency,v(in).re,v(in).im,v(out).re,v(out).im,"));
    for name in ["run.log", "run.raw", "summary.json"] {
        assert!(out_dir.join(name).is_file(), "{name}");
    }
    let saved: Value =
        serde_json::from_slice(&std::fs::read(out_dir.join("summary.json")).unwrap()).unwrap();
    assert_eq!(saved, found);
}

#[test]
#[ignore = "requires STRATUM_NGSPICE naming the staged ngspice, and Linux 6.12 or newer"]
fn a_step_response_and_an_operating_point_are_checked() {
    let out = spice(&[
        example("rc-step.cir").to_str().unwrap(),
        "--expect",
        "trise=210e-6..230e-6",
    ]);
    let found = summary(&out);
    assert_eq!(out.status.code(), Some(0), "{found:#}");
    assert!(
        near(&found["measurements"]["trise"], 219.7e-6, 0.02),
        "{found:#}"
    );
    assert_eq!(found["analyses"][0]["name"], "Transient Analysis");

    let out = spice(&[
        example("divider.cir").to_str().unwrap(),
        "--expect",
        "v(out)=2.49..2.51",
        "--expect",
        "V(IN)=5..5",
    ]);
    let found = summary(&out);
    assert_eq!(out.status.code(), Some(0), "{found:#}");
    assert_eq!(found["expectations"][0]["value"], 2.5);
}

#[test]
#[ignore = "requires STRATUM_NGSPICE naming the staged ngspice, and Linux 6.12 or newer"]
fn an_unmet_or_unknown_bound_exits_three() {
    let out = spice(&[
        example("divider.cir").to_str().unwrap(),
        "--expect",
        "v(out)=3..",
    ]);
    let found = summary(&out);
    assert_eq!(out.status.code(), Some(3), "{found:#}");
    assert_eq!(found["ok"], false);
    assert_eq!(found["expectations"][0]["ok"], false);
    assert_eq!(found["errors"].as_array().unwrap().len(), 0);

    let out = spice(&[
        example("divider.cir").to_str().unwrap(),
        "--expect",
        "nosuch=..1",
    ]);
    let found = summary(&out);
    assert_eq!(out.status.code(), Some(3), "{found:#}");
    assert_eq!(found["expectations"][0]["value"], Value::Null);
}

#[test]
#[ignore = "requires STRATUM_NGSPICE naming the staged ngspice, and Linux 6.12 or newer"]
fn a_faulty_line_is_a_warning_and_a_failure_when_strict() {
    let path = circuit("faulty.cir");
    let out = spice(&[path.to_str().unwrap()]);
    let found = summary(&out);
    assert_eq!(out.status.code(), Some(0), "{found:#}");
    let warnings = text(&serde_json::to_vec(&found["warnings"]).unwrap());
    assert!(warnings.contains("not a valid resistor"), "{found:#}");
    let out = spice(&[path.to_str().unwrap(), "--strict"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(summary(&out)["ok"], false);
}

#[test]
#[ignore = "requires STRATUM_NGSPICE naming the staged ngspice, and Linux 6.12 or newer"]
fn model_files_are_read_only_from_a_named_directory() {
    let path = circuit("diode.cir");
    let out = spice(&[path.to_str().unwrap()]);
    let found = summary(&out);
    assert_eq!(out.status.code(), Some(2), "{found:#}");

    let out = spice(&[
        path.to_str().unwrap(),
        "--include",
        circuit("models").to_str().unwrap(),
        "--expect",
        "v(a)=0.5..0.9",
    ]);
    let found = summary(&out);
    assert_eq!(out.status.code(), Some(0), "{found:#}");
}

#[test]
#[ignore = "requires STRATUM_NGSPICE naming the staged ngspice, and Linux 6.12 or newer"]
fn a_run_past_its_time_is_stopped() {
    let started = std::time::Instant::now();
    let out = spice(&[circuit("slow.cir").to_str().unwrap(), "--timeout", "1"]);
    let found = summary(&out);
    assert_eq!(out.status.code(), Some(2), "{found:#}");
    assert!(started.elapsed().as_secs() < 20);
    let errors = text(&serde_json::to_vec(&found["errors"]).unwrap());
    assert!(errors.contains("stopped after 1 seconds"), "{found:#}");
}

#[test]
#[ignore = "requires STRATUM_NGSPICE naming the staged ngspice, and Linux 6.12 or newer"]
fn a_netlist_cannot_read_or_write_outside_its_scratch_directory() {
    let outside = tempfile::tempdir().unwrap();
    let secret = outside.path().join("secret.lib");
    std::fs::write(&secret, "* MARKER-7f3a\n.model stolen d(is=1n)\n").unwrap();
    let here = outside.path().display();
    let netlist = outside.path().join("escape.cir");
    std::fs::write(
        &netlist,
        format!(
            "A netlist that reaches outside\n\
             V1 a 0 1\nR1 a 0 1k\n.op\n\
             .control\n\
             shell touch {here}/by-shell\n\
             echo leak > {here}/by-echo\n\
             op\n\
             write {here}/by-write.raw\n\
             wrdata {here}/by-wrdata v(a)\n\
             source {here}/secret.lib\n\
             .endc\n.end\n"
        ),
    )
    .unwrap();
    let results = outside.path().join("results");
    let out = spice(&[
        netlist.to_str().unwrap(),
        "--out",
        results.to_str().unwrap(),
    ]);
    let found = summary(&out);
    for name in [
        "by-shell",
        "by-echo",
        "by-write.raw",
        "by-wrdata",
        "by-wrdata.data",
    ] {
        assert!(!outside.path().join(name).exists(), "{name} was written");
    }
    let everything = format!(
        "{found:#}{}",
        std::fs::read_to_string(results.join("run.log")).unwrap()
    );
    assert!(!everything.contains("MARKER-7f3a"), "{everything}");
    assert!(!everything.contains("stolen"), "{everything}");
    // ngspice stops at the first command that fails, and that is reported.
    assert_eq!(out.status.code(), Some(2), "{found:#}");
    assert!(
        everything.matches("Permission denied").count() >= 3,
        "{everything}"
    );

    // The same file given as an include is refused too: only a directory
    // named with --include is readable.
    let reader = outside.path().join("reader.cir");
    std::fs::write(
        &reader,
        format!("Reads a file by its full path\n.include {here}/secret.lib\nV1 a 0 1\nR1 a 0 1k\n.op\n.end\n"),
    )
    .unwrap();
    let out = spice(&[reader.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(2), "{:#}", summary(&out));
}

#[test]
#[ignore = "requires STRATUM_NGSPICE naming the staged ngspice, and Linux 6.12 or newer"]
fn a_netlist_that_runs_itself_is_not_run_twice() {
    let dir = tempfile::tempdir().unwrap();
    let netlist = dir.path().join("own-script.cir");
    std::fs::write(
        &netlist,
        "Runs its own analysis\nV1 in 0 5\nR1 in out 10k\nR2 out 0 10k\n.op\n\
         .control\nrun\nprint v(out)\n.endc\n.end\n",
    )
    .unwrap();
    let out = spice(&[netlist.to_str().unwrap(), "--expect", "v(out)=2.5..2.5"]);
    let found = summary(&out);
    assert_eq!(out.status.code(), Some(0), "{found:#}");
    assert_eq!(found["analyses"].as_array().unwrap().len(), 1, "{found:#}");
}

#[cfg(feature = "open-jail")]
fn confined_shell(extra: &[&str], dir: &Path, script: &str) -> Output {
    let mut command = Command::new(SPICE);
    command.arg("__jail");
    for dir in ["/usr", "/lib", "/lib64", "/bin", "/nix"] {
        if Path::new(dir).is_dir() {
            command.args(["--ro", dir]);
        }
    }
    command
        .args(extra)
        .args(["--rw", dir.to_str().unwrap()])
        .args(["--cwd", dir.to_str().unwrap()])
        .args(["--", "/bin/sh", "-c", script])
        .env("CALLER_SECRET", "leaked")
        .output()
        .unwrap()
}

#[cfg(feature = "open-jail")]
#[test]
#[ignore = "requires Linux 6.12 or newer with Landlock"]
fn a_data_directory_can_be_read_but_nothing_in_it_started() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let tool = data.path().join("tool");
    std::fs::write(&tool, "#!/bin/sh\necho started\n").unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    let script = format!(
        "cat {0}; {0}; echo x > {1}/new",
        tool.display(),
        data.path().display()
    );
    let out = confined_shell(
        &["--data", data.path().to_str().unwrap()],
        dir.path(),
        &script,
    );
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert_eq!(stdout, "#!/bin/sh\necho started\n", "{stderr}");
    assert!(stderr.matches("ermi").count() >= 2, "{stderr}");
    assert!(!data.path().join("new").exists());
}

#[cfg(feature = "open-jail")]
#[test]
#[ignore = "requires Linux 6.12 or newer with Landlock"]
fn a_file_cannot_grow_past_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let script =
        "i=0; while [ $i -lt 400 ]; do echo 0123456789abcdef; i=$((i+1)); done > big; touch after";
    let out = confined_shell(&["--fsize", "1024"], dir.path(), script);
    let size = std::fs::metadata(dir.path().join("big")).unwrap().len();
    assert!(size <= 1024, "{size} bytes; {}", text(&out.stderr));
    assert!(size > 0);
}

#[cfg(feature = "open-jail")]
#[test]
#[ignore = "requires Linux 6.12 or newer with Landlock"]
fn only_named_variables_reach_the_program() {
    let dir = tempfile::tempdir().unwrap();
    let out = confined_shell(
        &["--env", "GIVEN", "a value=with signs"],
        dir.path(),
        "echo \"[$GIVEN][$CALLER_SECRET][$HOME]\"",
    );
    let home = dir.path().display();
    assert_eq!(
        text(&out.stdout),
        format!("[a value=with signs][][{home}]\n"),
        "{}",
        text(&out.stderr)
    );
}
