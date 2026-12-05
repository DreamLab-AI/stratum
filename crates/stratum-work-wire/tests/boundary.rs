//! E3b.34: bollard is a dependency of `stratum-runner` alone (plan §3.1).
//!
//! Runs `cargo tree --locked -e normal -i bollard --workspace`
//! and checks that the only workspace member on any normal path to bollard
//! is `stratum-runner`, so the controller never links the Docker API.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

#[test]
fn e3b_34_bollard_is_a_normal_dependency_of_stratum_runner_alone() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest.join("../..");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let output = Command::new(cargo)
        .args([
            "tree",
            "--locked",
            "-e",
            "normal",
            "-i",
            "bollard",
            "--workspace",
            "--prefix",
            "none",
            "--format",
            "{p}",
        ])
        .current_dir(&root)
        .output()
        .expect("run cargo tree");
    assert!(
        output.status.success(),
        "cargo tree: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    let crates_dir = root.join("crates").canonicalize().expect("crates dir");
    let members: BTreeSet<String> = text
        .lines()
        .filter(|line| {
            line.split_once(" (").is_some_and(|(_, path)| {
                Path::new(path.trim_end_matches(')').trim_end_matches(" (*"))
                    .starts_with(&crates_dir)
            })
        })
        .filter_map(|line| line.split_whitespace().next().map(str::to_owned))
        .collect();
    assert_eq!(
        members,
        BTreeSet::from(["stratum-runner".to_owned()]),
        "workspace members that depend on bollard:\n{text}"
    );
}
