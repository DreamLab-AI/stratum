//! The gate's behaviour. The shipped binary has a fixed release directory,
//! so these tests run the library through a re-executed copy of this test
//! binary: the child reads the directory and the command from variables
//! that only this harness sets.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

const CHILD_DIR: &str = "STRATUM_START_GATE_TEST_DIR";
const CHILD_COMMAND: &str = "STRATUM_START_GATE_TEST_COMMAND";

/// Not a test of its own: when the harness re-executes this binary with the
/// variables set, it becomes the gate.
#[test]
fn child_entry() {
    let Some(dir) = std::env::var_os(CHILD_DIR) else {
        return;
    };
    let command: Vec<OsString> = std::env::var(CHILD_COMMAND)
        .unwrap_or_default()
        .split('\u{1f}')
        .filter(|word| !word.is_empty())
        .map(OsString::from)
        .collect();
    let code = stratum_start_gate::run(Path::new(&dir), &command);
    std::process::exit(i32::from(code));
}

/// A directory removed on drop; the crate has no dependencies, tests included.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "stratum-start-gate-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&path).expect("makes the directory");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn spawn(dir: &Path, command: &[&str]) -> Child {
    Command::new(std::env::current_exe().expect("the test binary"))
        .args(["--exact", "child_entry", "--nocapture", "--test-threads=1"])
        .env(CHILD_DIR, dir)
        .env(CHILD_COMMAND, command.join("\u{1f}"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawns the gate")
}

fn wait_for(path: &Path, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if path.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    path.exists()
}

fn release(dir: &Path) {
    std::fs::write(dir.join("go"), b"go").expect("writes the marker");
}

fn side_effect(dir: &Path) -> PathBuf {
    dir.join("payload-ran")
}

#[test]
fn never_execs_without_the_marker() {
    let dir = TempDir::new();
    let marker = side_effect(dir.path());
    let mut gate = spawn(dir.path(), &["touch", marker.to_str().expect("utf-8")]);
    std::thread::sleep(Duration::from_millis(500));
    assert!(!marker.exists(), "the payload did not run");
    assert!(
        gate.try_wait().expect("polls").is_none(),
        "the gate is still alive"
    );
    gate.kill().expect("kills the held gate");
    gate.wait().expect("reaps it");
    assert!(!marker.exists(), "nothing ran after the kill");
}

#[test]
fn execs_with_path_lookup_after_the_marker() {
    let dir = TempDir::new();
    let marker = side_effect(dir.path());
    let mut gate = spawn(dir.path(), &["touch", marker.to_str().expect("utf-8")]);
    std::thread::sleep(Duration::from_millis(100));
    assert!(!marker.exists(), "held before the marker");
    release(dir.path());
    assert!(
        wait_for(&marker, Duration::from_secs(5)),
        "ran after release"
    );
    let status = gate.wait().expect("exits");
    assert!(status.success(), "the payload's own exit code: {status:?}");
}

#[test]
fn no_command_exits_127() {
    let dir = TempDir::new();
    release(dir.path());
    let mut gate = spawn(dir.path(), &[]);
    let status = gate.wait().expect("exits");
    assert_eq!(status.code(), Some(127), "no command");
}

#[test]
fn a_missing_program_exits_127() {
    let dir = TempDir::new();
    release(dir.path());
    let mut gate = spawn(dir.path(), &["stratum-no-such-program"]);
    assert_eq!(gate.wait().expect("exits").code(), Some(127), "not found");
}

#[test]
fn the_marker_is_looked_for_by_name_only() {
    let dir = TempDir::new();
    std::fs::write(dir.path().join("go.tmp"), b"").expect("a temporary file");
    assert!(
        !stratum_start_gate::is_released(dir.path()),
        "go.tmp is not go"
    );
    release(dir.path());
    assert!(stratum_start_gate::is_released(dir.path()), "go is");
}
