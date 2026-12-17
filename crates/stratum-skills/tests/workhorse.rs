//! Stage the shipped worker without a local Nix installation or ambient tools.

use std::fs;
use std::path::Path;
use std::process::Command;

fn bundle(out: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-skills"));
    command
        .env_clear()
        .env("PATH", "/absent")
        .args([
            "bundle",
            "--template",
            "../../deploy/Dockerfile.workspace.workhorse",
            "--out",
        ])
        .arg(out);
    command
}

fn pin() -> String {
    format!(
        "registry.example:5000/team/workhorse@sha256:{}",
        "ab".repeat(32)
    )
}

#[test]
fn pinned_context_uses_only_selected_toolchain_trees() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let out = tmp.path().join("context");
    let image = pin();
    let result = bundle(&out)
        .args([
            "--toolchain-image",
            &image,
            "--etc",
            "../../deploy/workhorse/profile.toml",
            "--binary",
            env!("CARGO_BIN_EXE_stratum-skills"),
            "--tar",
        ])
        .env("OPENSSL_DIR", "/not-for-the-worker")
        .output()
        .expect("bundle");
    assert!(result.status.success(), "{:?}", result.stderr);
    let recipe = fs::read_to_string(out.join("Dockerfile")).expect("recipe");
    let copies: Vec<_> = recipe.lines().filter(|s| s.contains(&image)).collect();
    assert_eq!(copies.len(), 3);
    for path in [
        "/nix/store/",
        "/opt/stratum/bin/",
        "/etc/stratum/toolchain.env",
    ] {
        assert!(
            copies.contains(&format!("COPY --from={image} {path} {path}").as_str()),
            "{path}"
        );
    }
    assert!(!recipe.contains("# @LAYERS@"), "unresolved marker");
    assert!(
        !out.join("etc/stratum/toolchain.env").exists(),
        "would mask pinned env"
    );
    let unpacked = tmp.path().join("unpacked");
    tar::Archive::new(&result.stdout[..])
        .unpack(&unpacked)
        .expect("valid context");
    for name in [
        "usr/local/bin/stratum-skills",
        "etc/stratum/profile.toml",
        "Dockerfile",
    ] {
        assert!(unpacked.join(name).is_file(), "{name}");
    }
    assert!(!unpacked.join("layers").exists(), "local layers");
    let report = fs::read_to_string(unpacked.join("bundle-report.txt")).expect("report");
    assert!(report.contains(&image), "missing image provenance");
}

#[test]
fn reject_ambiguous_or_unpinned_sources_before_replacing_output() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let marker = tmp.path().join("keep");
    fs::write(&marker, "keep").expect("marker");
    let good = pin();
    for args in [
        vec![],
        vec!["--toolchain-image", "example.com/worker:latest"],
        vec!["--toolchain-image", "example.com/worker@sha256:bad"],
        vec!["--toolchain-image", &format!("{good}\nRUN id")],
        vec!["--toolchain-image", &good, "--tools", "missing"],
        vec!["--toolchain-image", &good, "--etc", "local/toolchain.env"],
    ] {
        let result = bundle(tmp.path()).args(&args).output().expect("bundle");
        assert!(!result.status.success(), "{args:?}");
        assert!(marker.exists(), "{args:?}");
    }
}

#[test]
fn portable_manifest_forbids_external_files() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let manifest = tmp.path().join("tools.toml");
    fs::write(
        &manifest,
        "layer=[]\nportable=true\n[extra]\nfiles=['/outside']\n",
    )
    .expect("tools");
    let result = bundle(&tmp.path().join("out"))
        .arg("--tools")
        .arg(manifest)
        .output()
        .expect("bundle");
    assert!(!result.status.success(), "external file accepted");
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("outside the store"),
        "{result:?}"
    );
}
