//! Exercise the isolated worker commands with small local fixtures.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::tempdir;

/// A path inside a skill, such as `terracraft/examples`: in a built store
/// when `STRATUM_STORE` names one, otherwise in whichever module of this
/// repository holds that skill.
fn skill(name: &str) -> PathBuf {
    if let Some(store) = std::env::var_os("STRATUM_STORE") {
        return PathBuf::from(store).join(name);
    }
    let modules = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../skills");
    fs::read_dir(&modules)
        .unwrap()
        .map(|module| module.unwrap().path().join(name))
        .find(|path| path.exists())
        .unwrap_or_else(|| panic!("no {name} in any module under {}", modules.display()))
}
fn run(dir: &Path, exe: &str, args: &[&str], status: i32) -> Output {
    let out = Command::new(exe)
        .args(args)
        .current_dir(dir)
        .env("RUST_BACKTRACE", "0")
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(status),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

const TERRAIN: &str = env!("CARGO_BIN_EXE_stratum-terrain");
const REVIEW: &str = env!("CARGO_BIN_EXE_stratum-review");
#[test]
#[ignore = "needs arnis on PATH"]
fn local_terrain() {
    let root = tempdir().unwrap();
    let dir = root.path();
    let samples = skill("terracraft/examples");
    let location = run(
        dir,
        TERRAIN,
        &[
            "geocode",
            samples.join("places.json").to_str().unwrap(),
            "example park",
        ],
        0,
    );
    let coords = std::str::from_utf8(&location.stdout).unwrap().trim();
    let source = samples.join("park.json");
    let args = [
        "generate",
        coords,
        source.to_str().unwrap(),
        "result",
        "--spawn",
        "0.0001,0.0001",
    ];
    run(dir, TERRAIN, &args, 0);
    let zip = dir.join("result/world.zip");
    let receipt: Value =
        serde_json::from_slice(&fs::read(dir.join("result/receipt.json")).unwrap()).unwrap();
    assert_eq!(receipt["online_terrain"], false);
    assert_eq!(receipt["elements"], 6);
    assert_eq!(
        receipt["map_sha256"],
        format!("{:x}", Sha256::digest(fs::read(source.as_path()).unwrap()))
    );
    let bytes = fs::read(&zip).unwrap();
    assert_eq!(
        receipt["zip_sha256"],
        format!("{:x}", Sha256::digest(&bytes))
    );
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
    assert!(archive.by_name("World/level.dat").unwrap().size() > 0);
    assert!(archive.file_names().any(|p| p.unwrap().ends_with(".mca")));
    run(dir, TERRAIN, &args, 1);
    assert_eq!(fs::read(zip).unwrap(), bytes);
    run(dir, TERRAIN, &["osm-fetch", coords, "map.json"], 1);
    for area in ["0,0,5,1", "1,1,0,0", "0,1,NaN,2", "1,2,3"] {
        run(dir, TERRAIN, &["generate", area, args[2], "bad"], 1);
    }
    run(
        dir,
        TERRAIN,
        &["generate", coords, args[2], "bad", "--spawn", "1,1"],
        1,
    );
    assert!(!dir.join("bad").exists());
}

#[test]
fn socket_filter_denies_ip() {
    // Restriction is local to this test thread.
    stratum_local_jobs::offline().unwrap();
    let err = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
}

#[test]
#[ignore = "needs semgrep, gitleaks and trivy on PATH"]
fn redacted_report_and_exit_codes() {
    let root = tempdir().unwrap();
    let dir = root.path();
    fs::create_dir(dir.join("src")).unwrap();
    let rules = skill("security-testing/rules/logging.yml");
    let args = ["src", "--rules", rules.to_str().unwrap()];
    fs::write(dir.join("src/check.py"), "print(password)\n").unwrap();
    fs::write(dir.join("src/Dockerfile"), "FROM alpine:latest\n").unwrap();
    let marker = format!("{:x}", Sha256::digest(b"synthetic-stratum-unit-test"))[..36].to_owned();
    fs::write(
        dir.join("src/config.env"),
        format!("api_key = \"{marker}\"\n"),
    )
    .unwrap();
    let out = run(dir, REVIEW, &args, 1);
    let body = String::from_utf8(out.stdout).unwrap();
    assert!(!body.contains(&marker) && !body.contains("print(password)") && out.stderr.is_empty());
    let doc: Value = serde_json::from_str(&body).unwrap();
    for tool in ["gitleaks", "trivy", "semgrep"] {
        assert!(
            doc["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["tool"] == tool),
            "{body}"
        );
    }
    fs::remove_file(dir.join("src/config.env")).unwrap();
    fs::remove_file(dir.join("src/Dockerfile")).unwrap();
    fs::write(dir.join("src/check.py"), "print(7)\n").unwrap();
    let clean = run(dir, REVIEW, &args, 0);
    let doc: Value = serde_json::from_slice(&clean.stdout).unwrap();
    assert_eq!(doc["coverage"]["trivy_dependency_targets"], 0);
    assert!(doc["findings"].as_array().unwrap().is_empty());
    let missing = run(dir, REVIEW, &["src", "--rules", "missing.yml"], 2);
    assert!(missing.stdout.is_empty());
}

#[test]
fn elevation_failure_even_on_successful_exit() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempdir().unwrap();
    let fake = root.path().join("arnis");
    fs::write(
        &fake,
        "#!/bin/sh\necho 'Warning: Failed to download tile' >&2\nexit 0\n",
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let out = Command::new(TERRAIN)
        .current_dir(root.path())
        .env("PATH", root.path())
        .args(["generate", "0,0,0.0005,0.0005"])
        .arg(skill("terracraft/examples/park.json"))
        .args(["failed", "--online-terrain"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("incomplete elevation data"));
    assert!(!root.path().join("failed").exists());
}
