//! The launcher end to end, with a stand-in pod server that prints its
//! arguments and environment (E2.17): the server sees exactly the eight
//! variables and no arguments, whatever the launcher itself was given.

use std::fs::{self, OpenOptions};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use stratum_pod_launch::{
    ADMIN_KEY_FILE, CANONICAL_ORIGIN_FILE, EXIT_EXEC_FAILED, EXIT_REFUSED, EXIT_TIMED_OUT,
    EXIT_USAGE,
};

const LAUNCHER: &str = env!("CARGO_BIN_EXE_stratum-pod-launch");
const STAND_IN: &str = env!("CARGO_BIN_EXE_stratum-pod-launch-stand-in");
const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const ORIGIN: &str = "https://stratum.visionclaw.pro";
/// Longest any launcher run in these tests may take before it is killed.
const RUN_LIMIT: Duration = Duration::from_secs(30);

/// Writes a control file under a temporary name with its final mode, then
/// renames it into place, so the launcher never sees it half-made.
fn put(dir: &Path, name: &str, contents: &str, mode: u32) {
    let tmp = dir.join(format!(".{name}.tmp"));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&tmp)
        .expect("create control file");
    file.write_all(contents.as_bytes())
        .expect("write control file");
    // The mode asked for, whatever the caller's umask took from it.
    file.set_permissions(fs::Permissions::from_mode(mode))
        .expect("set the control file's mode");
    drop(file);
    fs::rename(&tmp, dir.join(name)).expect("rename control file");
}

fn put_both(dir: &Path) {
    put(dir, CANONICAL_ORIGIN_FILE, &format!("{ORIGIN}\n"), 0o644);
    put(dir, ADMIN_KEY_FILE, &format!("{KEY}\n"), 0o600);
}

/// The launcher with hostile settings in its own environment: everything
/// that could open registration, a config file, a wrong admin key, `HOME`,
/// and the test runner's own variables (`PATH` among them).
fn launcher(control: &Path, extra: &[&str]) -> Command {
    let mut cmd = Command::new(LAUNCHER);
    cmd.arg("--control-dir").arg(control);
    // Each default gives way to the same flag in `extra`, because clap
    // refuses a flag given twice.
    for (flag, value) in [
        ("--pod-root", "/srv/pod-data"),
        ("--listen-host", "127.0.0.1"),
        ("--listen-port", "3123"),
        ("--server", STAND_IN),
        ("--log-level", "debug"),
    ] {
        if !extra.contains(&flag) {
            cmd.args([flag, value]);
        }
    }
    cmd.args(extra)
        .env("JSS_OPEN_REGISTRATION", "1")
        .env("JSS_INVITE_ONLY", "false")
        .env("JSS_CONFIG", "/x")
        .env("SOLID_ADMIN_KEY", "wrong")
        .env("JSS_TRUST_PROXY", "true")
        .env("JSS_NIP98_LOCAL_CLIENTS", "true")
        .env("RUST_LOG", "trace")
        .env("HOME", "/home/someone")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

/// Waits for `child` to exit, killing it after [`RUN_LIMIT`].
fn finish(mut child: Child) -> Output {
    let deadline = Instant::now() + RUN_LIMIT;
    loop {
        if child.try_wait().expect("try_wait").is_some() {
            return child.wait_with_output().expect("collect output");
        }
        if Instant::now() > deadline {
            child.kill().expect("kill launcher");
            let output = child.wait_with_output().expect("collect output");
            panic!(
                "launcher still running after {RUN_LIMIT:?}; stderr: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn run(cmd: &mut Command) -> Output {
    finish(cmd.spawn().expect("spawn launcher"))
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn expected_stand_in_output() -> String {
    let mut lines = [
        "env=JSS_BASE_URL=https://stratum.visionclaw.pro".to_owned(),
        "env=JSS_HOST=127.0.0.1".to_owned(),
        "env=JSS_PORT=3123".to_owned(),
        "env=JSS_PUBLIC_BASE_URL=https://stratum.visionclaw.pro".to_owned(),
        "env=JSS_ROOT=/srv/pod-data".to_owned(),
        "env=RUST_LOG=debug".to_owned(),
        format!("env=SOLID_ADMIN_KEY={KEY}"),
        "env=SOLID_ALLOWED_ORIGINS=https://stratum.visionclaw.pro".to_owned(),
    ];
    lines.sort();
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

#[test]
fn server_sees_exactly_eight_variables_and_no_arguments() {
    let control = tempfile::tempdir().expect("tempdir");
    put_both(control.path());
    let output = run(&mut launcher(control.path(), &[]));
    assert!(
        output.status.success(),
        "status {:?}, stderr {}",
        output.status,
        text(&output.stderr)
    );
    // No `arg=` line: the stand-in got no arguments. Exactly the eight
    // variables, with the launcher's own values for each discarded.
    assert_eq!(
        text(&output.stdout),
        expected_stand_in_output(),
        "stand-in output"
    );

    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("control files ready"),
        "proceed line: {stderr}"
    );
    assert!(
        !stderr.contains("waiting"),
        "no waiting line when ready: {stderr}"
    );
    assert!(!stderr.contains(KEY), "launcher logged the key: {stderr}");
}

#[test]
fn launcher_refuses_arguments_it_does_not_know() {
    // E2.17 names `--open-registration` on the launcher's command line. The
    // launcher refuses any argument it does not define, so the server is
    // never started with it.
    for extra in [
        &["--open-registration"][..],
        &["--", "--open-registration"][..],
        &["--open-registration=true"][..],
        &["serve"][..],
    ] {
        let control = tempfile::tempdir().expect("tempdir");
        put_both(control.path());
        let output = run(&mut launcher(control.path(), extra));
        assert_eq!(
            output.status.code(),
            Some(i32::from(EXIT_USAGE)),
            "args {extra:?}"
        );
        assert!(
            output.stdout.is_empty(),
            "stand-in ran for {extra:?}: {}",
            text(&output.stdout)
        );
    }
}

#[test]
fn launcher_waits_then_proceeds_when_files_appear() {
    let control = tempfile::tempdir().expect("tempdir");
    let mut child = launcher(control.path(), &[])
        .spawn()
        .expect("spawn launcher");

    // Read stderr on a thread so the waiting line can be seen before the
    // files exist.
    let stderr = child.stderr.take().expect("stderr piped");
    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut lines = BufReader::new(stderr).lines();
        let mut all = String::new();
        let mut sent = false;
        while let Some(Ok(line)) = lines.next() {
            if !sent && line.contains("waiting") {
                tx.send(()).expect("signal waiting line");
                sent = true;
            }
            all.push_str(&line);
            all.push('\n');
        }
        all
    });
    rx.recv_timeout(Duration::from_secs(10))
        .expect("launcher announces that it is waiting");

    // Still waiting a little later: no files, no exit.
    thread::sleep(Duration::from_millis(1500));
    assert!(
        child.try_wait().expect("try_wait").is_none(),
        "launcher exited while waiting"
    );

    put_both(control.path());
    let output = finish(child);
    let stderr = reader.join().expect("stderr reader");
    assert!(
        output.status.success(),
        "status {:?}, stderr {stderr}",
        output.status
    );
    assert_eq!(
        text(&output.stdout),
        expected_stand_in_output(),
        "stand-in output"
    );
    assert_eq!(
        stderr.matches("waiting").count(),
        1,
        "one waiting line: {stderr}"
    );
    assert!(
        stderr.contains("canonical-origin and admin-key"),
        "names both files: {stderr}"
    );
    assert_eq!(
        stderr.matches("control files ready").count(),
        1,
        "one proceed line: {stderr}"
    );
}

#[test]
fn wait_secs_gives_up_with_non_zero_status() {
    let control = tempfile::tempdir().expect("tempdir");
    put(
        control.path(),
        CANONICAL_ORIGIN_FILE,
        &format!("{ORIGIN}\n"),
        0o644,
    );
    let start = Instant::now();
    let output = run(&mut launcher(control.path(), &["--wait-secs", "2"]));
    let elapsed = start.elapsed();
    assert_eq!(
        output.status.code(),
        Some(i32::from(EXIT_TIMED_OUT)),
        "status"
    );
    assert!(
        elapsed >= Duration::from_secs(2),
        "gave up early: {elapsed:?}"
    );
    assert!(
        output.stdout.is_empty(),
        "stand-in ran: {}",
        text(&output.stdout)
    );
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("gave up after 2 s waiting for admin-key"),
        "stderr: {stderr}"
    );
}

#[test]
fn refusals_exit_at_once_without_starting_the_server() {
    let cases: [(&str, u32, &str); 3] = [
        (ADMIN_KEY_FILE, 0o640, "grants access to group or other"),
        (ADMIN_KEY_FILE, 0o600, "lowercase hex"),
        (CANONICAL_ORIGIN_FILE, 0o644, "path, query or fragment"),
    ];
    for (name, mode, message) in cases {
        let control = tempfile::tempdir().expect("tempdir");
        put_both(control.path());
        fs::remove_file(control.path().join(name)).expect("remove");
        let contents = match (name, mode) {
            (ADMIN_KEY_FILE, 0o640) => format!("{KEY}\n"),
            (ADMIN_KEY_FILE, _) => KEY.to_uppercase(),
            _ => format!("{ORIGIN}/\n"),
        };
        put(control.path(), name, &contents, mode);
        let start = Instant::now();
        let output = run(&mut launcher(control.path(), &[]));
        assert_eq!(
            output.status.code(),
            Some(i32::from(EXIT_REFUSED)),
            "{name} {mode:o}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{name}: refusal waited"
        );
        assert!(output.stdout.is_empty(), "stand-in ran for {name}");
        let stderr = text(&output.stderr);
        assert!(stderr.contains(message), "{name} {mode:o}: {stderr}");
        assert!(!stderr.contains(&KEY[..16]), "key leaked: {stderr}");
        assert!(
            !stderr.to_lowercase().contains(&KEY[..16]),
            "key leaked: {stderr}"
        );
    }
}

#[test]
fn bad_settings_are_refused() {
    let control = tempfile::tempdir().expect("tempdir");
    put_both(control.path());
    for (args, message) in [
        (
            &["--server", "solid-pod-rs-server"][..],
            "--server must be an absolute path",
        ),
        (
            &["--pod-root", "pods"][..],
            "--pod-root must be an absolute path",
        ),
        (
            &["--listen-port", "0"][..],
            "--listen-port must be 1 to 65535",
        ),
    ] {
        let output = run(&mut launcher(control.path(), args));
        assert_eq!(
            output.status.code(),
            Some(i32::from(EXIT_USAGE)),
            "args {args:?}"
        );
        assert!(
            text(&output.stderr).contains(message),
            "args {args:?}: {}",
            text(&output.stderr)
        );
    }
    for args in [
        &["--log-level", "verbose"][..],
        &["--listen-host", "localhost"][..],
        &["--listen-port", "70000"][..],
    ] {
        let output = run(&mut launcher(control.path(), args));
        assert_eq!(
            output.status.code(),
            Some(i32::from(EXIT_USAGE)),
            "args {args:?}"
        );
        assert!(output.stdout.is_empty(), "stand-in ran for {args:?}");
    }
}

#[test]
fn missing_server_reports_exec_failure() {
    let control = tempfile::tempdir().expect("tempdir");
    put_both(control.path());
    let output = run(&mut launcher(
        control.path(),
        &["--server", "/nonexistent/solid-pod-rs-server"],
    ));
    assert_eq!(
        output.status.code(),
        Some(i32::from(EXIT_EXEC_FAILED)),
        "status"
    );
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("cannot execute the pod server"),
        "stderr: {stderr}"
    );
    assert!(!stderr.contains(KEY), "key leaked: {stderr}");
}

#[test]
fn launcher_reads_nothing_from_its_environment() {
    // A setting supplied only through the environment is ignored: the
    // required flags are still required.
    let mut cmd = Command::new(LAUNCHER);
    cmd.env("CONTROL_DIR", "/tmp")
        .env("STRATUM_POD_LAUNCH_CONTROL_DIR", "/tmp")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = run(&mut cmd);
    assert_eq!(output.status.code(), Some(i32::from(EXIT_USAGE)), "status");
    let mut stderr = String::new();
    output
        .stderr
        .as_slice()
        .read_to_string(&mut stderr)
        .expect("utf-8 stderr");
    assert!(stderr.contains("--control-dir"), "stderr: {stderr}");
}
