//! End to end with the real `stratum` client (`crates/stratum-node-cli`)
//! against an in-process server on the system clock: key generation,
//! setup, status, config apply, a refused and a successful backup, then an
//! offline restore and verify-restore of that backup.

use std::path::{Path, PathBuf};
use std::process::Command;

use stratum_controller::ServeOptions;

use crate::common::{listing, loopback0, output_text, pq_identity, stratumd, write_0600, Server};

/// Builds the `stratum` binary into this test run's target directory and
/// returns its path.
fn stratum_binary() -> PathBuf {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let status = Command::new(cargo)
        .args([
            "build",
            "--quiet",
            "-p",
            "stratum-node-cli",
            "--bin",
            "stratum",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .status()
        .expect("run cargo build");
    assert!(status.success(), "the stratum client builds");
    let exe = std::env::current_exe().expect("test executable");
    let profile_dir = exe
        .parent()
        .and_then(Path::parent)
        .expect("target profile directory");
    let binary = profile_dir.join("stratum");
    assert!(binary.is_file(), "stratum binary at {}", binary.display());
    binary
}

struct Cli {
    binary: PathBuf,
    url: String,
    key: PathBuf,
}

impl Cli {
    fn run(&self, args: &[&str]) -> (i32, String) {
        let output = Command::new(&self.binary)
            .arg("--url")
            .arg(&self.url)
            .arg("--key-file")
            .arg(&self.key)
            .args(args)
            .output()
            .expect("run stratum");
        (output.status.code().unwrap_or(-1), output_text(&output))
    }
}

/// The real client claims, applies and backs up against `stratumd`, and
/// the backup restores and verifies offline.
#[test]
fn stratum_client_drives_setup_apply_and_backup() {
    let binary = stratum_binary();
    let volume = crate::common::Volume::new();
    // The client signs with the wall clock, so this server uses it too.
    let options = ServeOptions::new(&volume.state).with_listen(loopback0());
    let server = Server::try_start_system_clock(options).expect("start");
    let work = tempfile::tempdir().expect("work dir");
    let cli = Cli {
        binary,
        url: format!("http://{}", server.addr),
        key: work.path().join("admin.nsec"),
    };
    let key_arg = cli.key.to_str().expect("utf-8").to_owned();
    let (code, text) = cli.run(&["key", "generate", "--out", &key_arg]);
    assert_eq!(code, 0, "key generate: {text}");

    let (code, text) = cli.run(&["status"]);
    assert_eq!(code, 3, "unconfigured: {text}");

    let token_file = volume.state.join("bootstrap-token");
    let backup_dir = format!("storage.backup_dir={}", volume.backups.display());
    let (code, text) = cli.run(&[
        "setup",
        "--token-file",
        token_file.to_str().expect("utf-8"),
        "--set",
        &backup_dir,
        "--set",
        "node.name=cli node",
        "--yes",
    ]);
    assert_eq!(code, 0, "setup: {text}");
    assert!(
        text.contains("revision: 1"),
        "setup reports revision 1: {text}"
    );
    assert!(!token_file.exists(), "token consumed");

    let (code, text) = cli.run(&["status"]);
    assert_eq!(code, 0, "ready: {text}");

    let (code, text) = cli.run(&["config", "apply", "--set", "node.name=renamed", "--yes"]);
    assert_eq!(code, 0, "apply: {text}");
    let (code, text) = cli.run(&[
        "config",
        "apply",
        "--set",
        "limits.max_body_bytes=5",
        "--yes",
    ]);
    assert_eq!(code, 17, "invalid apply: {text}");

    let (code, text) = cli.run(&["backup"]);
    assert_eq!(code, 19, "backup refused without a recipient: {text}");
    assert!(listing(&volume.backups).is_empty(), "nothing created");

    let (identity, recipient) = pq_identity();
    let set = format!("backup.age_recipients={recipient}");
    let (code, text) = cli.run(&["config", "apply", "--set", &set, "--yes"]);
    assert_eq!(code, 0, "recipient apply: {text}");
    let (code, text) = cli.run(&["backup"]);
    assert_eq!(code, 0, "backup: {text}");
    let (code, text) = cli.run(&["audit", "checkpoint"]);
    assert_eq!(code, 0, "checkpoint: {text}");
    let node = server.node_did.to_string();
    server.stop();

    let backups = listing(&volume.backups);
    assert_eq!(backups.len(), 1, "one backup: {backups:?}");
    let backup = volume.backups.join(&backups[0]);
    let id_file = work.path().join("identity.txt");
    write_0600(&id_file, &identity);
    let restored = work.path().join("restored");
    let output = stratumd([
        "restore".as_ref(),
        "--from".as_ref(),
        backup.as_os_str(),
        "--state-dir".as_ref(),
        restored.as_os_str(),
        "--identity-file".as_ref(),
        id_file.as_os_str(),
        "--expect-node-did".as_ref(),
        std::ffi::OsStr::new(&node),
    ]);
    assert!(output.status.success(), "restore: {}", output_text(&output));
    let output = stratumd([
        "verify-restore".as_ref(),
        "--state-dir".as_ref(),
        restored.as_os_str(),
        "--expect-node-did".as_ref(),
        std::ffi::OsStr::new(&node),
        "--backup".as_ref(),
        backup.as_os_str(),
    ]);
    assert!(
        output.status.success(),
        "verify-restore: {}",
        output_text(&output)
    );
}
