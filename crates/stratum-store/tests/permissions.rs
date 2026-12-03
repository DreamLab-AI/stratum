//! File modes under a permissive umask (review finding A2).
//!
//! The umask is process-wide, so the check runs in a child process: the test
//! re-executes this test binary under `umask 000`, with an environment
//! variable telling the child to run the body instead of spawning again.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use stratum_node_core::{NostrSecretKey, UnixTime};
use stratum_store::Store;

const CHILD: &str = "STRATUM_STORE_UMASK_CHILD";
const TEST: &str = "files_are_owner_only_under_a_permissive_umask";

fn mode(path: &Path) -> u32 {
    fs::metadata(path).expect("metadata").permissions().mode() & 0o7777
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut side = path.as_os_str().to_owned();
    side.push(suffix);
    PathBuf::from(side)
}

fn body() {
    let dir = tempfile::tempdir().expect("temporary directory");
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).expect("chmod");
    let path = dir.path().join("stratum.db");
    let mut store = Store::open(&path).expect("open");
    let node = NostrSecretKey::from_hex(&"06".repeat(32))
        .expect("fixed key")
        .public();
    store
        .set_node_did_if_absent(node, UnixTime::from_secs(1_700_000_000))
        .expect("write");
    assert_eq!(mode(&path), 0o600, "database mode under umask 000");
    for suffix in ["-wal", "-shm"] {
        assert_eq!(
            mode(&sidecar(&path, suffix)),
            0o600,
            "{suffix} mode under umask 000"
        );
    }
    let dest = dir.path().join("snapshot.db");
    store.snapshot_into(&dest).expect("snapshot");
    assert_eq!(mode(&dest), 0o600, "snapshot mode under umask 000");
}

#[test]
fn files_are_owner_only_under_a_permissive_umask() {
    if std::env::var_os(CHILD).is_some() {
        body();
        return;
    }
    let exe = std::env::current_exe().expect("test binary path");
    let status = Command::new("sh")
        .arg("-c")
        .arg("umask 000 && exec \"$0\" \"$@\"")
        .arg(&exe)
        .args(["--exact", TEST, "--test-threads=1"])
        .env(CHILD, "1")
        .status()
        .expect("spawn child under umask 000");
    assert!(status.success(), "child test failed: {status}");
}
