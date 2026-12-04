//! The real binaries: the four Stratum ones built by cargo, and the pod
//! server named by `STRATUM_TEST_POD_SERVER`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

/// The variable naming the `solid-pod-rs-server` binary.
pub(crate) const POD_SERVER_ENV: &str = "STRATUM_TEST_POD_SERVER";

/// Paths of every binary the suite runs.
#[derive(Debug)]
pub(crate) struct Binaries {
    pub(crate) stratumd: PathBuf,
    pub(crate) signer: PathBuf,
    pub(crate) gate: PathBuf,
    pub(crate) stratum: PathBuf,
    pub(crate) launch: PathBuf,
    pub(crate) pod_server: PathBuf,
}

static BINARIES: OnceLock<Binaries> = OnceLock::new();

/// The binaries, built once per test process.
///
/// Paths are read from cargo's JSON messages, never guessed from the
/// layout of the target directory. Panics, so every test fails, when
/// `STRATUM_TEST_POD_SERVER` is unset or names no file.
pub(crate) fn binaries() -> &'static Binaries {
    BINARIES.get_or_init(|| {
        let pod_server = std::env::var_os(POD_SERVER_ENV).map_or_else(
            || {
                panic!(
                    "{POD_SERVER_ENV} must name the solid-pod-rs-server binary \
                     (0.5.0-alpha.26); the e2e target fails rather than skips without it"
                )
            },
            PathBuf::from,
        );
        assert!(
            pod_server.is_file(),
            "{POD_SERVER_ENV}={} is not a file",
            pod_server.display()
        );
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
        let output = Command::new(cargo)
            .args([
                "build",
                "--quiet",
                "--message-format=json",
                "-p",
                "stratum-controller",
                "-p",
                "stratum-signer",
                "-p",
                "stratum-gate",
                "-p",
                "stratum-node-cli",
                "-p",
                "stratum-pod-launch",
                "--bins",
            ])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .expect("run cargo build");
        assert!(
            output.status.success(),
            "the Stratum binaries build: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let messages: Vec<serde_json::Value> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        let find = |name: &str| -> PathBuf {
            let path = messages
                .iter()
                .filter(|message| message["reason"] == "compiler-artifact")
                .filter(|message| message["target"]["name"] == name)
                .find_map(|message| message["executable"].as_str().map(PathBuf::from))
                .unwrap_or_else(|| panic!("cargo reports the {name} executable"));
            assert!(path.is_file(), "{name} at {}", path.display());
            path
        };
        Binaries {
            stratumd: find("stratumd"),
            signer: find("stratum-signer"),
            gate: find("stratum-gate"),
            stratum: find("stratum"),
            launch: find("stratum-pod-launch"),
            pod_server,
        }
    })
}
