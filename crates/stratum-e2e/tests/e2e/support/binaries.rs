//! The real binaries: the Stratum ones built by cargo, and the pod
//! server named by `STRATUM_TEST_POD_SERVER`; the isolated-work binaries
//! are built apart, on first use ([`work_binaries`]).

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
                     (0.5.0-alpha.29); the e2e target fails rather than skips without it"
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

/// Paths of the isolated-work binaries: the fake Docker engine, the runner,
/// the pod proxy, and the report and probe job binaries.
///
/// Built apart from [`binaries`], and only when a work test asks, so the
/// Step 2 and 3a scenarios never depend on these crates. The fake engine
/// must build; a crate that does not build leaves its binaries absent, and
/// asking for one then panics with cargo's output.
#[derive(Debug)]
pub(crate) struct WorkBinaries {
    fake_docker: PathBuf,
    runner: Option<PathBuf>,
    proxy: Option<PathBuf>,
    egress_jobs: Option<PathBuf>,
    report: Option<PathBuf>,
    probe: Option<PathBuf>,
    /// cargo's standard error when the work crates did not all build.
    build_error: Option<String>,
}

impl WorkBinaries {
    /// `stratum-fake-docker`.
    pub(crate) fn fake_docker(&self) -> &PathBuf {
        &self.fake_docker
    }

    /// `stratum-runner`.
    pub(crate) fn runner(&self) -> &PathBuf {
        self.need(self.runner.as_ref(), "stratum-runner")
    }

    /// `stratum-pod-proxy`.
    pub(crate) fn proxy(&self) -> &PathBuf {
        self.need(self.proxy.as_ref(), "stratum-pod-proxy")
    }

    /// `stratum-egress-jobs` (Step 4f, slice 3).
    pub(crate) fn egress_jobs(&self) -> &PathBuf {
        self.need(self.egress_jobs.as_ref(), "stratum-egress-jobs")
    }

    /// `stratum-report`.
    pub(crate) fn report(&self) -> &PathBuf {
        self.need(self.report.as_ref(), "stratum-report")
    }

    /// `stratum-probe`.
    pub(crate) fn probe(&self) -> &PathBuf {
        self.need(self.probe.as_ref(), "stratum-probe")
    }

    fn need<'a>(&self, path: Option<&'a PathBuf>, name: &str) -> &'a PathBuf {
        path.unwrap_or_else(|| {
            panic!(
                "the {name} executable was not built{}",
                self.build_error
                    .as_deref()
                    .map(|err| format!(":\n{err}"))
                    .unwrap_or_default()
            )
        })
    }
}

static WORK_BINARIES: OnceLock<WorkBinaries> = OnceLock::new();

/// The test-only runner binary's name.
const FAKE_SLOTS_RUNNER: &str = "stratum-runner-fake-slots";

/// Runs `cargo build --bins` for `packages`; the executables cargo reports
/// by target name, or cargo's standard error.
pub(crate) fn cargo_bins(packages: &[&str]) -> Result<Vec<(String, PathBuf)>, String> {
    let mut selection: Vec<&str> = Vec::new();
    for package in packages {
        selection.extend(["-p", package]);
    }
    selection.push("--bins");
    cargo_build(&selection)
}

/// Build the SDK example only for the sidecar scenario.
pub(crate) fn echo_sidecar() -> PathBuf {
    cargo_build(&["-p", "stratum-node-sdk", "--example", "echo_sidecar"])
        .expect("build the SDK sidecar")
        .into_iter()
        .find_map(|(name, path)| (name == "echo_sidecar").then_some(path))
        .expect("cargo reports the echo executable")
}

/// Runs `cargo build` with `selection` (packages, features, targets); the
/// executables cargo reports by target name, or cargo's standard error.
fn cargo_build(selection: &[&str]) -> Result<Vec<(String, PathBuf)>, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let output = Command::new(cargo)
        .args(["build", "--quiet", "--message-format=json"])
        .args(selection)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("run cargo build");
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|message| message["reason"] == "compiler-artifact")
        .filter_map(|message| {
            let name = message["target"]["name"].as_str()?.to_owned();
            let path = PathBuf::from(message["executable"].as_str()?);
            path.is_file().then_some((name, path))
        })
        .collect())
}

/// `stratum-runner-fake-slots`: the runner with slot facts read from files,
/// which is also the image of the wipe and check containers the fake
/// engine runs (Step 3b-3). Built on first use, apart from every other
/// binary and with the runner's `fake` feature, so `stratum-runner` itself
/// is never built with that feature.
pub(crate) fn fake_slots_runner() -> &'static PathBuf {
    static FAKE_SLOTS: OnceLock<PathBuf> = OnceLock::new();
    FAKE_SLOTS.get_or_init(|| {
        cargo_build(&[
            "-p",
            "stratum-runner",
            "--features",
            "fake",
            "--bin",
            FAKE_SLOTS_RUNNER,
        ])
        .unwrap_or_else(|err| panic!("{FAKE_SLOTS_RUNNER} builds: {err}"))
        .into_iter()
        .find_map(|(name, path)| (name == FAKE_SLOTS_RUNNER).then_some(path))
        .unwrap_or_else(|| panic!("cargo reports the {FAKE_SLOTS_RUNNER} executable"))
    })
}

/// The isolated-work binaries, built once per test process.
pub(crate) fn work_binaries() -> &'static WorkBinaries {
    WORK_BINARIES.get_or_init(|| {
        let fake = cargo_bins(&["stratum-fake-docker"])
            .unwrap_or_else(|err| panic!("stratum-fake-docker builds: {err}"));
        let fake_docker = fake
            .into_iter()
            .find_map(|(name, path)| (name == "stratum-fake-docker").then_some(path))
            .expect("cargo reports the stratum-fake-docker executable");
        let (built, build_error) = match cargo_bins(&[
            "stratum-runner",
            "stratum-pod-proxy",
            "stratum-report",
            "stratum-egress",
        ]) {
            Ok(built) => (built, None),
            Err(err) => (Vec::new(), Some(err)),
        };
        let find = |wanted: &str| {
            built
                .iter()
                .find_map(|(name, path)| (name == wanted).then(|| path.clone()))
        };
        WorkBinaries {
            fake_docker,
            runner: find("stratum-runner"),
            proxy: find("stratum-pod-proxy"),
            egress_jobs: find("stratum-egress-jobs"),
            report: find("stratum-report"),
            probe: find("stratum-probe"),
            build_error,
        }
    })
}
