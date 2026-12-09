//! PM11 on the shipped binary: a refused project mounts file stops
//! `stratum-runner serve` before it touches the daemon or binds
//! `runner.sock`, with a message naming the entry.

use std::os::unix::fs::PermissionsExt as _;
use std::process::Command;

#[test]
fn pm11_a_refused_file_stops_the_runner_before_it_binds_its_socket() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let file = dir.path().join("project-mounts.toml");
    std::fs::write(
        &file,
        "version = 1\n\
         [[mount]]\n\
         member = \"did:nostr:c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5\"\n\
         source = \"/srv/projects/example\"\n\
         [[mount]]\n\
         member = \"did:nostr:c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5\"\n\
         source = \"/srv/projects/example/nested\"\n\
         destination = \"/mnt/nested\"\n",
    )
    .expect("writes");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).expect("mode");
    let socket = dir.path().join("runner.sock");
    let output = Command::new(env!("CARGO_BIN_EXE_stratum-runner"))
        .args([
            "serve",
            "--node",
            "did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
            "--lease-bridge",
            "/srv/stratum/bridges/node/lease",
            "--docker-socket",
        ])
        .arg(dir.path().join("no-daemon.sock"))
        .arg("--socket")
        .arg(&socket)
        .arg("--project-mounts-file")
        .arg(&file)
        .args([
            "--project-mounts-host-file",
            "/srv/stratum/project-mounts.toml",
        ])
        .output()
        .expect("the runner runs");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "refused: {stderr}");
    assert!(
        stderr.contains("the project mounts are refused")
            && stderr.contains("entry 2")
            && stderr.contains("/srv/projects/example/nested")
            && stderr.contains("nested with entry 1"),
        "{stderr}"
    );
    assert!(!socket.exists(), "runner.sock was never bound");
}
