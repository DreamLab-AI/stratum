//! The Step 3a `stratum-gate` as built, for E3b.9's compatibility check.
//!
//! The binary is built from this repository's history: the tree of commit
//! [`STEP3A_COMMIT`], the last commit before Step 3b-1 work began, whose
//! `crates/stratum-gate` is byte for byte the tree of the last Step 3a gate
//! change (the Step 3a gate review fixes); [`STEP3A_GATE_TREE`] pins that
//! tree and is checked before anything is built. `git archive` and `git
//! rev-parse` only read the repository. The source is unpacked under
//! cargo's per-target temporary directory and built there with its own lock
//! file (`--locked`) and target directory, so nothing in the working tree
//! is touched.
//!
//! `STRATUM_TEST_STEP3A_GATE` may name an already-built Step 3a gate
//! instead. Without git history, or if the build fails, the test fails: the
//! suite fails rather than skips.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// The variable that may name a prebuilt Step 3a gate.
pub(crate) const STEP3A_GATE_ENV: &str = "STRATUM_TEST_STEP3A_GATE";

/// The last commit before Step 3b-1 ("README: Step 3a built and reviewed on
/// main").
pub(crate) const STEP3A_COMMIT: &str = "91f966d04eb8a7a872f9530dc314894c94ce2ba7";

/// The git tree of `crates/stratum-gate` at [`STEP3A_COMMIT`], identical to
/// its tree at the Step 3a gate review-fix commit.
pub(crate) const STEP3A_GATE_TREE: &str = "33995ed17deb0e2d4f590fda6e61a218398819db";

static STEP3A_GATE: OnceLock<PathBuf> = OnceLock::new();

/// The repository root.
fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn git(args: &[&str]) -> std::process::Output {
    Command::new("git")
        .arg("-C")
        .arg(repo_root())
        .args(args)
        .output()
        .unwrap_or_else(|err| panic!("run git {args:?}: {err}"))
}

/// Unpacks [`STEP3A_COMMIT`] into `src` from `git archive`.
fn unpack(src: &Path) {
    let archive = git(&["archive", "--format=tar", STEP3A_COMMIT]);
    assert!(
        archive.status.success(),
        "git archive {STEP3A_COMMIT} (the Step 3a gate needs this repository's history): {}",
        String::from_utf8_lossy(&archive.stderr)
    );
    let partial = src.with_extension("partial");
    let _ = std::fs::remove_dir_all(&partial);
    std::fs::create_dir_all(&partial).expect("create the Step 3a source directory");
    tar::Archive::new(archive.stdout.as_slice())
        .unpack(&partial)
        .expect("unpack the Step 3a source");
    // A cache can restore `src` pruned (present, without its lockfile); a
    // rename onto a directory that is not empty fails, so clear it first.
    let _ = std::fs::remove_dir_all(src);
    std::fs::rename(&partial, src).expect("move the Step 3a source into place");
}

/// The Step 3a gate binary, built once per test process.
pub(crate) fn step3a_gate() -> &'static Path {
    STEP3A_GATE.get_or_init(|| {
        if let Some(path) = std::env::var_os(STEP3A_GATE_ENV) {
            let path = PathBuf::from(path);
            assert!(
                path.is_file(),
                "{STEP3A_GATE_ENV}={} is not a file",
                path.display()
            );
            return path;
        }
        let tree = git(&["rev-parse", &format!("{STEP3A_COMMIT}:crates/stratum-gate")]);
        assert_eq!(
            String::from_utf8_lossy(&tree.stdout).trim(),
            STEP3A_GATE_TREE,
            "the Step 3a gate source at {STEP3A_COMMIT} is not the pinned tree: {}",
            String::from_utf8_lossy(&tree.stderr)
        );
        let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("step3a-gate-{}", &STEP3A_COMMIT[..12]));
        let src = base.join("src");
        if !src.join("Cargo.lock").is_file() {
            unpack(&src);
        }
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
        let target = base.join("target");
        let status = Command::new(cargo)
            .args([
                "build",
                "--quiet",
                "--locked",
                "-p",
                "stratum-gate",
                "--bin",
            ])
            .arg("stratum-gate")
            .arg("--target-dir")
            .arg(&target)
            .current_dir(&src)
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("RUSTFLAGS")
            .stdin(Stdio::null())
            .status()
            .expect("run cargo build for the Step 3a gate");
        assert!(
            status.success(),
            "the Step 3a gate builds from {STEP3A_COMMIT}"
        );
        let binary = target.join("debug").join("stratum-gate");
        assert!(binary.is_file(), "{} was not built", binary.display());
        binary
    })
}
