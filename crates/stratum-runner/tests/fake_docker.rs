//! The real `DockerBackend` (bollard) against `stratum-fake-docker`, an
//! out-of-process fake of the Docker Engine API subset on a Unix socket:
//! E3b.13 (the request bollard builds), E3b.14 (two runners on one daemon,
//! start refusals), E3b.15 (limits ignored) and E3b.28a (volumes).
//!
//! The fake binary is built with cargo and found through cargo's JSON
//! messages, as the e2e target finds its binaries. A container of the
//! fake runs `/bin/sh -c "exec <sleep> 30"` as a host process.

use std::fmt::Write as _;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use stratum_node_core::{DidNostr, ImageId, InstallationId, JobLimits, PodPath, UnixTime};
use stratum_runner::cgroup::FsCgroupReader;
use stratum_runner::docker::DockerBackend;
use stratum_runner::server::{bind_socket, serve};
use stratum_runner::service::{Runner, RunnerConfig, StartError};
use stratum_runner::validate::Ceilings;
use stratum_work_wire::lease::{not_after, LeaseId, LeaseSecret};
use stratum_work_wire::runner::{
    container_name, ContainerState, CreateRequest, JobEnv, RunLimits, RunnerClient,
};

const SECRET: &str = "feedfacefeedfacefeedfacefeedfacefeedfacefeedfacefeedfacefeedface";

/// The fake engine's binary, built once per test process.
fn fake_binary() -> &'static Path {
    static BINARY: OnceLock<PathBuf> = OnceLock::new();
    BINARY.get_or_init(|| {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
        let output = Command::new(cargo)
            .args([
                "build",
                "--locked",
                "--quiet",
                "--message-format=json",
                "-p",
                "stratum-fake-docker",
                "--bins",
            ])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .expect("run cargo build");
        assert!(
            output.status.success(),
            "stratum-fake-docker builds: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|message| message["reason"] == "compiler-artifact")
            .filter(|message| message["target"]["name"] == "stratum-fake-docker")
            .find_map(|message| message["executable"].as_str().map(PathBuf::from))
            .expect("cargo reports the stratum-fake-docker executable")
    })
}

/// An absolute path to `sleep`, found on this test process's `PATH`.
fn sleep_binary() -> &'static str {
    static SLEEP: OnceLock<String> = OnceLock::new();
    SLEEP.get_or_init(|| {
        let path = std::env::var_os("PATH").expect("PATH is set");
        std::env::split_paths(&path)
            .map(|dir| dir.join("sleep"))
            .find(|candidate| candidate.is_file())
            .expect("sleep is on PATH")
            .display()
            .to_string()
    })
}

fn did(k: u8) -> DidNostr {
    let hex = match k {
        1 => "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
        2 => "c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5",
        3 => "f9308a019258c31049344f85f89d5229b531c845836f99b08601f113bce036f9",
        _ => "e493dbf1c10d80f3581e4904930b1404cc6c13900ee0758474fa94abe8c4cd13",
    };
    DidNostr::from_hex(hex).expect("a valid key")
}

fn image(byte: u8) -> ImageId {
    ImageId::from_digest([byte; 32])
}

fn lease(byte: u8) -> LeaseId {
    LeaseId::from_bytes([byte; 16])
}

/// One running fake engine and its directories.
struct Fake {
    dir: tempfile::TempDir,
    socket: PathBuf,
    child: Child,
}

impl Fake {
    fn start() -> Self {
        Self::start_with(&[])
    }

    /// As [`Fake::start`], with `extra` more `--image` specs.
    fn start_with(extra: &[String]) -> Self {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let socket = dir.path().join("docker.sock");
        let state = dir.path().join("state");
        let cgroup = dir.path().join("cgroup");
        std::fs::create_dir_all(dir.path().join("bridge")).expect("the lease bridge");
        // The job's environment is exactly the create's `Env`, with no
        // `PATH`, so the command is named by its absolute path.
        let sleep = sleep_binary();
        let job = format!("{}=/bin/sh,arg=-c,arg=exec {sleep} 30", image(1));
        let with_volume = format!(
            "{}=/bin/sh,arg=-c,arg=exec {sleep} 30,volume=/data",
            image(2)
        );
        let child = Command::new(fake_binary())
            .arg("--socket")
            .arg(&socket)
            .arg("--state-dir")
            .arg(&state)
            .arg("--cgroup-root")
            .arg(&cgroup)
            .args(["--image", &job, "--image", &with_volume])
            .args(extra.iter().flat_map(|spec| ["--image", spec.as_str()]))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("the fake starts");
        let deadline = Instant::now() + Duration::from_secs(20);
        while UnixStream::connect(&socket).is_err() {
            assert!(Instant::now() < deadline, "the fake listens");
            std::thread::sleep(Duration::from_millis(20));
        }
        Self { dir, socket, child }
    }

    fn bridge(&self) -> PathBuf {
        self.dir.path().join("bridge")
    }

    fn cgroup(&self) -> PathBuf {
        self.dir.path().join("cgroup")
    }

    /// Creates `<bridge>/<lease>/`, as the proxy would.
    fn lease_dir(&self, lease: &LeaseId) {
        std::fs::create_dir_all(self.bridge().join(lease.to_hex())).expect("the lease directory");
    }

    /// One control call: the status and the JSON body.
    fn control(&self, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
        let body = body.map(|b| serde_json::to_vec(b).expect("json"));
        let mut stream = UnixStream::connect(&self.socket).expect("connects");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("a timeout");
        let mut head = format!("{method} {path} HTTP/1.1\r\nHost: fake\r\nConnection: close\r\n");
        if let Some(body) = &body {
            let _ = write!(
                head,
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                body.len()
            );
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes()).expect("writes");
        if let Some(body) = &body {
            stream.write_all(body).expect("writes");
        }
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).expect("reads");
        let text = String::from_utf8_lossy(&answer).into_owned();
        let status = text
            .get(9..12)
            .and_then(|s| s.parse().ok())
            .expect("a status");
        let (head, rest) = text.split_once("\r\n\r\n").expect("a head");
        let body = if head
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
        {
            dechunk(rest)
        } else {
            rest.to_owned()
        };
        (status, serde_json::from_str(&body).unwrap_or(Value::Null))
    }

    fn requests(&self) -> Vec<Value> {
        let (status, body) = self.control("GET", "/_fake/v1/requests", None);
        assert_eq!(status, 200, "{body}");
        body["requests"].as_array().cloned().unwrap_or_default()
    }

    fn set_behaviour(&self, behaviour: &Value) {
        let (status, body) = self.control("PUT", "/_fake/v1/behaviour", Some(behaviour));
        assert_eq!(status, 200, "{body}");
    }
}

fn dechunk(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((size, after)) = rest.split_once("\r\n") {
        let size = usize::from_str_radix(size.trim(), 16).unwrap_or(0);
        if size == 0 || after.len() < size {
            break;
        }
        out.push_str(&after[..size]);
        rest = after[size..].trim_start_matches("\r\n");
    }
    out
}

impl Drop for Fake {
    fn drop(&mut self) {
        let pid = rustix::process::Pid::from_raw(i32::try_from(self.child.id()).unwrap_or(0));
        if let Some(pid) = pid {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn request(owner: DidNostr, lease: LeaseId, image_id: ImageId) -> CreateRequest {
    let installation = InstallationId::from_bytes([7; 16]);
    CreateRequest {
        lease,
        owner,
        generation: 1,
        installation,
        image_id,
        limits: RunLimits::from(JobLimits::DEFAULT),
        env: JobEnv {
            lease_secret: LeaseSecret::from_hex(SECRET).expect("a secret"),
            lease_deadline: UnixTime::from_secs(1_800_000_000),
            pod: PodPath::pod_root(&owner),
            installation,
            period: 3,
            period_start: None,
            period_end: None,
        },
        workspace: None,
        egress: false,
        not_after: not_after(),
    }
}

async fn runner(
    fake: &Fake,
    node: DidNostr,
) -> Result<Arc<Runner<DockerBackend, FsCgroupReader>>, StartError> {
    let backend = DockerBackend::connect(&fake.socket).expect("the socket exists");
    let config = RunnerConfig {
        node,
        lease_bridge: fake.bridge().display().to_string(),
        ceilings: Ceilings::DEFAULT,
    };
    Runner::start(config, backend, FsCgroupReader::new(fake.cgroup()))
        .await
        .map(Arc::new)
}

fn create_bodies(fake: &Fake) -> Vec<Value> {
    fake.requests()
        .into_iter()
        .filter(|r| r["method"] == "POST" && r["route"] == "/containers/create")
        .map(|r| r["body"].clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn e3b_13_bollard_builds_the_fixed_profile_and_the_fake_echoes_it() {
    let fake = Fake::start();
    let runner = runner(&fake, did(1)).await.expect("starts");
    fake.lease_dir(&lease(1));
    let created = runner
        .create(request(did(2), lease(1), image(1)))
        .await
        .expect("created");
    assert!(
        created.limits_verified,
        "the fake's cgroup files match: {created:?}"
    );
    assert_eq!(created.state, ContainerState::Running, "running");

    let bodies = create_bodies(&fake);
    assert_eq!(bodies.len(), 1, "one create");
    let host = &bodies[0]["HostConfig"];
    assert!(host.get("Binds").is_none(), "no Binds: {host}");
    assert!(host.get("StorageOpt").is_none(), "no StorageOpt: {host}");
    assert_eq!(
        host["Mounts"],
        json!([{
            "Target": "/run/stratum",
            "Source": fake.bridge().join(lease(1).to_hex()).display().to_string(),
            "Type": "bind",
            "ReadOnly": true
        }]),
        "the lease directory only, read-only, by Mounts"
    );
    assert_eq!(host["LogConfig"]["Type"], "none", "logging off");
    assert_eq!(host["NetworkMode"], "none", "no network");
    assert_eq!(bodies[0]["User"], "65532:65532", "the fixed user");

    // A repeated create goes through bollard's inspect and the profile
    // comparison: the fake's echo normalises to the expected profile.
    let again = runner
        .create(request(did(2), lease(1), image(1)))
        .await
        .expect("the same identity is returned");
    assert_eq!(again.id, created.id, "the same container");
    assert_eq!(create_bodies(&fake).len(), 1, "no second create");

    // Every call the backend made is in the fake's subset.
    let requests = fake.requests();
    let unserved: Vec<&Value> = requests.iter().filter(|r| r["status"] == 501).collect();
    assert!(
        unserved.is_empty(),
        "calls outside the subset: {unserved:?}"
    );
    assert!(
        requests
            .iter()
            .all(|r| r["path"].as_str().is_some_and(|p| p.starts_with("/v1.47/"))),
        "every path carries the pinned version"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e3b_15_limits_ignored_by_the_daemon_are_killed_and_reported() {
    let fake = Fake::start();
    fake.set_behaviour(&json!({"limits": "withheld"}));
    let runner = runner(&fake, did(1)).await.expect("starts");
    fake.lease_dir(&lease(1));
    let created = runner
        .create(request(did(2), lease(1), image(1)))
        .await
        .expect("answered");
    assert!(!created.limits_verified, "{created:?}");
    assert_eq!(
        created.state,
        ContainerState::Exited,
        "killed before the answer"
    );
    let kills = fake
        .requests()
        .into_iter()
        .filter(|r| {
            r["method"] == "POST" && r["route"].as_str().is_some_and(|p| p.ends_with("/kill"))
        })
        .count();
    assert_eq!(kills, 1, "one kill");
}

#[tokio::test(flavor = "multi_thread")]
async fn e3b_28a_an_image_declaring_a_volume_is_refused_at_create() {
    let fake = Fake::start();
    let runner = runner(&fake, did(1)).await.expect("starts");
    fake.lease_dir(&lease(1));
    let facts = runner.image(&image(2)).await.expect("the image route");
    assert_eq!(facts.volumes, vec!["/data"], "volumes, for approval");
    let refusal = runner
        .create(request(did(2), lease(1), image(2)))
        .await
        .expect_err("refused");
    assert_eq!(
        (refusal.status, refusal.code),
        (409, "image_has_volumes"),
        "{refusal:?}"
    );
    let absent = runner
        .create(request(did(2), lease(1), image(9)))
        .await
        .expect_err("refused");
    assert_eq!(
        (absent.status, absent.code),
        (409, "image_absent"),
        "{absent:?}"
    );
    assert!(
        create_bodies(&fake).is_empty(),
        "no create reached the daemon"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e3b_14_two_runners_for_two_nodes_on_one_daemon() {
    let fake = Fake::start();
    let first = runner(&fake, did(1)).await.expect("starts");
    let second = runner(&fake, did(4)).await.expect("starts");
    fake.lease_dir(&lease(1));
    fake.lease_dir(&lease(2));
    first
        .create(request(did(2), lease(1), image(1)))
        .await
        .expect("created");
    second
        .create(request(did(2), lease(2), image(1)))
        .await
        .expect("created");
    let mine = first.list(None).await.expect("listed");
    assert_eq!(
        mine.containers.iter().map(|c| c.lease).collect::<Vec<_>>(),
        vec![lease(1)],
        "the first node sees its own"
    );
    second.stop_owner(&did(2)).await.expect("stopped");
    let mine = first.list(Some(&did(2))).await.expect("listed");
    assert_eq!(mine.containers.len(), 1, "still there");
    assert_eq!(
        mine.containers[0].state,
        ContainerState::Running,
        "and running"
    );
    let theirs = second.list(Some(&did(2))).await.expect("listed");
    assert_eq!(
        theirs.containers[0].state,
        ContainerState::Exited,
        "the second node's stopped"
    );
    assert_eq!(
        theirs.containers[0].lease,
        lease(2),
        "{}",
        container_name(&did(4), &lease(2))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e3b_14_the_runner_refuses_a_daemon_with_live_restore_or_without_seccomp() {
    let fake = Fake::start();
    fake.set_behaviour(&json!({"info": {
        "server_version": "29.9.2", "cgroup_version": "2", "cgroup_driver": "systemd",
        "live_restore": true, "security_options": ["name=seccomp,profile=builtin"]
    }}));
    assert_eq!(
        runner(&fake, did(1)).await.err(),
        Some(StartError::LiveRestoreOn),
        "live-restore"
    );
    fake.set_behaviour(&json!({"info": {
        "server_version": "29.9.2", "cgroup_version": "2", "cgroup_driver": "systemd",
        "live_restore": false, "security_options": ["name=rootless"]
    }}));
    assert_eq!(
        runner(&fake, did(1)).await.err(),
        Some(StartError::NoSeccomp),
        "seccomp"
    );
    fake.set_behaviour(&json!({"info": {
        "server_version": "29.9.2", "cgroup_version": "1", "cgroup_driver": "cgroupfs",
        "live_restore": false, "security_options": ["name=seccomp,profile=builtin"]
    }}));
    assert_eq!(
        runner(&fake, did(1)).await.err(),
        Some(StartError::CgroupVersion(1)),
        "v1"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e3b_35a_the_controller_client_drives_the_runner_over_runner_sock_on_the_fake() {
    let fake = Fake::start();
    let runner = runner(&fake, did(1)).await.expect("starts");
    fake.lease_dir(&lease(1));
    let dir = tempfile::tempdir().expect("a temporary directory");
    let socket = dir.path().join("runner.sock");
    let listener = bind_socket(&socket).expect("binds");
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let served = tokio::spawn(serve(listener, runner, async {
        let _ = stopped.await;
    }));
    let client = RunnerClient::new(&socket).with_timeout(Duration::from_secs(30));
    let outcome = tokio::task::spawn_blocking(move || {
        let info = client.info().expect("info");
        let created = client
            .create(&request(did(2), lease(1), image(1)))
            .expect("created");
        let stopped = client.stop(&lease(1)).expect("stopped");
        let listed = client.containers(Some(&did(2))).expect("listed");
        client.remove(&lease(1)).expect("removed");
        let after = client.containers(None).expect("listed");
        (info, created, stopped, listed, after)
    })
    .await
    .expect("ran");
    let _ = stop.send(());
    let _ = served.await;
    let (info, created, stopped, listed, after) = outcome;
    assert_eq!(info.node, did(1), "the node");
    assert_eq!(info.images, vec![image(1), image(2)], "the fake's images");
    assert!(created.limits_verified, "{created:?}");
    assert_eq!(stopped.state, ContainerState::Exited, "{stopped:?}");
    assert!(stopped.exit_code.is_some(), "an exit code");
    assert_eq!(listed.containers.len(), 1, "listed before removal");
    assert!(
        listed.containers[0].started_at.is_some(),
        "StartedAt was read"
    );
    assert!(after.containers.is_empty(), "removed");
    let logged = fake
        .requests()
        .iter()
        .map(Value::to_string)
        .collect::<String>();
    assert!(
        !logged.contains(SECRET),
        "the fake's own record redacts the secret"
    );
}

/// PM16 through the real client: a workspace spec with project binds goes
/// through bollard to the fake engine, whose inspect echo normalises back
/// to the same bind mounts, so an unchanged configuration reads as
/// unchanged; a flipped mode reads as changed. The create body carries the
/// project binds' `BindOptions` and no other mount's.
#[tokio::test(flavor = "multi_thread")]
async fn pm16_project_binds_round_trip_through_bollard_and_the_fake_engine() {
    use stratum_runner::backend::{BindMount, BindOptions, RuntimeBackend};
    use stratum_runner::profile::{
        bind_mount_differences, workspace_spec, WorkspaceSizing, WorkspaceSockets,
    };

    let fake = Fake::start();
    let backend = DockerBackend::connect(&fake.socket).expect("the socket exists");
    let slot = fake.dir.path().join("slot0");
    let example = fake.dir.path().join("example");
    let tools = fake.dir.path().join("tools");
    for dir in [&slot, &example, &tools] {
        std::fs::create_dir_all(dir).expect("a source directory");
    }
    let text = |path: &Path| path.display().to_string();
    let sockets = WorkspaceSockets {
        project_mounts: vec![
            BindMount {
                source: text(&example),
                target: "/srv/projects/example".to_owned(),
                read_only: true,
                options: BindOptions::PrivateNonRecursive,
            },
            BindMount {
                source: text(&tools),
                target: "/mnt/tools".to_owned(),
                read_only: false,
                options: BindOptions::PrivateNonRecursive,
            },
        ],
        ..WorkspaceSockets::default()
    };
    let spec = workspace_spec(
        &did(1),
        &did(2),
        1,
        "slot0",
        &text(&slot),
        &image(1),
        &Ceilings::DEFAULT,
        &sockets,
        &WorkspaceSizing::default(),
    );
    backend.create(&spec).await.expect("created");

    let bodies = create_bodies(&fake);
    assert_eq!(bodies.len(), 1, "one create");
    let mounts = bodies[0]["HostConfig"]["Mounts"]
        .as_array()
        .expect("mounts")
        .clone();
    assert_eq!(mounts.len(), 3, "{mounts:?}");
    assert!(
        mounts[0].get("BindOptions").is_none(),
        "the slot: {mounts:?}"
    );
    for mount in &mounts[1..] {
        assert_eq!(
            mount["BindOptions"],
            json!({"Propagation": "private", "NonRecursive": true}),
            "{mount}"
        );
    }
    assert_eq!(mounts[1]["ReadOnly"], true);
    assert_eq!(mounts[2]["ReadOnly"], false);

    let facts = backend
        .inspect(&spec.name)
        .await
        .expect("inspected")
        .expect("present");
    assert_eq!(
        bind_mount_differences(&facts.profile, &spec),
        Vec::<String>::new(),
        "the echo reads back as the spec: {:?}",
        facts.profile.mounts
    );
    let mut flipped = spec.clone();
    flipped.mounts[1].read_only = false;
    assert_eq!(
        bind_mount_differences(&facts.profile, &flipped),
        ["/srv/projects/example"],
        "a changed mode reads as changed"
    );
}

/// The `reused` clause of PM31 (alpha.24), as the controller reads it. The real runner
/// serves `runner.sock` over bollard and `stratum-fake-docker`, with fixed
/// slot facts, and the controller's own `RunnerClient` asks to
/// ensure a member's workspace three times: the first starts the worker
/// (`reused: false`), the second finds it running (`reused: true`, the same
/// container), and the third, after the runner was restarted with a member
/// cache directory the worker was not made with (a drift the runner must not
/// reuse), replaces it
/// (`reused: false`, a new container).
#[tokio::test(flavor = "multi_thread")]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario, step by step: the slot, the engine, two runners and four ensures"
)]
async fn ensure_answers_reused_false_true_and_false_after_a_drift_on_the_fake_engine() {
    use stratum_runner::service::WorkspaceExtras;
    use stratum_runner::slots::marker::{Marker, MARKER_VERSION};
    use stratum_runner::slots::{
        SlotFacts, SlotProbe, SlotProbeError, SlotStore, SlotTimings, SlotsConfig, EXT4_MAGIC,
        SLOT_OWNER_UID,
    };
    use stratum_runner::wipe::{CheckReport, Report, REPORT_VERSION};
    use stratum_work_wire::runner::WorkspaceEnsureRequest;

    /// A slot whose facts are one healthy set, as the e2e runner's facts
    /// files give: the fake engine mounts nothing, so nothing is probed.
    struct Healthy(SlotFacts);

    impl SlotProbe for Healthy {
        fn inspect(&self, _slot: &str) -> Result<SlotFacts, SlotProbeError> {
            Ok(self.0.clone())
        }

        fn daemon_view_agrees(&self, _facts: &SlotFacts, _report: &CheckReport) -> bool {
            true
        }

        fn wipe_view_agrees(
            &self,
            _facts: &SlotFacts,
            _report: &stratum_runner::wipe::WipeReport,
        ) -> bool {
            true
        }
    }

    const TOTAL: u64 = 1_182_793_728;
    const AVAIL: u64 = 1_077_936_128;
    const FSID: &str = "0123456789abcdef";

    // The slot check the runner makes before it starts a worker runs as a
    // one-off container of the wipe image. Here that image is a shell
    // script that writes the report of a healthy slot to the file named
    // after `--report` (the runner gives the container `check-slot` as its
    // command, then the fake engine adds the mounts as flags), as `check-slot` would; the fake engine gives it
    // the arguments of the real one, and the container has no `PATH`, so
    // the script uses shell built-ins only.
    let scratch = tempfile::tempdir().expect("a temporary directory");
    let report = scratch.path().join("check.json");
    std::fs::write(
        &report,
        Report::Check(CheckReport {
            version: REPORT_VERSION,
            entries: Some(0),
            root_uid: SLOT_OWNER_UID,
            root_mode: 0o700,
            f_type: EXT4_MAGIC,
            total_bytes: TOTAL,
            avail_bytes: AVAIL,
            fsid: Some(FSID.to_owned()),
            root_attributes: Some(0),
            root_flags: Some(0),
            directories: Vec::new(),
        })
        .to_json(),
    )
    .expect("the report");
    let script = scratch.path().join("check-slot.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nread -r line < {}\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = --report ]; then printf %s \"$line\" > \"$2\"; fi\n  shift\ndone\n",
            report.display()
        ),
    )
    .expect("the script");
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("executable");
    let checker = format!("{}={}", image(3), script.display());
    // The workspace worker: whatever command the runner gives it, it stays
    // up until the engine stops it.
    let worker = scratch.path().join("worker.sh");
    std::fs::write(&worker, format!("#!/bin/sh\nexec {} 30\n", sleep_binary()))
        .expect("the worker script");
    std::fs::set_permissions(&worker, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("executable");
    let workspace = format!("{}={}", image(4), worker.display());
    let fake = Fake::start_with(&[checker, workspace]);
    let root = fake.dir.path().join("ws");
    std::fs::create_dir_all(root.join("markers")).expect("markers");
    std::fs::set_permissions(
        root.join("markers"),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .expect("mode");
    std::fs::create_dir(root.join("slot0")).expect("the slot");
    let healthy = SlotFacts {
        mount_point: true,
        ext4: true,
        root_uid: SLOT_OWNER_UID,
        total_bytes: TOTAL,
        avail_bytes: AVAIL,
        fsid: Some(FSID.to_owned()),
        mount_id: Some(41),
    };
    let member = did(2);
    let marker = Marker {
        version: MARKER_VERSION,
        node: did(1),
        slot: "slot0".to_owned(),
        owner: Some(member),
        generation: Some(1),
        total_bytes: TOTAL,
        usable_bytes: AVAIL,
        assigned_at: 1_800_000_000,
        wipe_begun_at: None,
        fsid: Some(FSID.to_owned()),
    };
    std::fs::write(
        root.join("markers").join("slot0"),
        serde_json::to_vec(&marker).expect("json"),
    )
    .expect("the marker");

    // One runner, serving `runner.sock`, whose workspace workers start from
    // `workspace_image`; stopped by dropping the returned sender.
    let start = |name: &str, cache_root: Option<String>| {
        let fake = &fake;
        let root = root.clone();
        let healthy = healthy.clone();
        let name = name.to_owned();
        async move {
            let slots = SlotsConfig::from_flags(
                "slot0",
                &root,
                Some(root.to_str().expect("a UTF-8 path")),
                Some(image(3)),
            )
            .expect("valid flags");
            let store = SlotStore::open(slots, Box::new(Healthy(healthy)), image(3))
                .expect("the workspace root passes the start checks")
                .with_timings(SlotTimings {
                    poll: Duration::from_millis(5),
                    check_wait: Duration::from_millis(300),
                    wipe_wait: Duration::from_millis(300),
                });
            let backend = DockerBackend::connect(&fake.socket).expect("the socket exists");
            let config = RunnerConfig {
                node: did(1),
                lease_bridge: fake.bridge().display().to_string(),
                ceilings: Ceilings::DEFAULT,
            };
            let runner = Runner::start_with_slots(
                config,
                backend,
                FsCgroupReader::new(fake.cgroup()),
                store,
            )
            .await
            .expect("the runner starts")
            .with_workspace_image(Some(image(4)))
            .with_workspace_extras(WorkspaceExtras {
                cache_root,
                ..WorkspaceExtras::default()
            });
            let socket = fake.dir.path().join(name);
            let listener = bind_socket(&socket).expect("binds");
            let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
            let served = tokio::spawn(serve(listener, Arc::new(runner), async {
                let _ = stopped.await;
            }));
            (socket, stop, served)
        }
    };
    let ensure = |socket: PathBuf| {
        tokio::task::spawn_blocking(move || {
            RunnerClient::new(&socket)
                .with_timeout(Duration::from_secs(30))
                .ensure_workspace(&WorkspaceEnsureRequest {
                    owner: member,
                    generation: 1,
                    slot: "slot0".to_owned(),
                })
        })
    };
    let (socket, stop, served) = start("runner-a.sock", None).await;
    let first = ensure(socket.clone())
        .await
        .expect("ran")
        .expect("the first ensure");
    let second = ensure(socket)
        .await
        .expect("ran")
        .expect("the second ensure");
    assert!(
        !first.reused,
        "the first ensure starts the worker: {first:?}"
    );
    assert!(second.reused, "the second finds it running: {second:?}");
    assert_eq!(second.container_id, first.container_id, "the same worker");
    let _ = stop.send(());
    let _ = served.await;

    // The operator adds a member cache directory: the worker's mounts now
    // differ from what it was made with.
    let cache = fake.dir.path().join("cache");
    std::fs::create_dir_all(cache.join("slot0")).expect("the cache directory");
    let (socket, stop, served) = start("runner-b.sock", Some(cache.display().to_string())).await;
    let third = ensure(socket.clone())
        .await
        .expect("ran")
        .expect("the third ensure");
    assert!(
        !third.reused,
        "a worker made with other mounts is never reused: {third:?}"
    );
    assert_ne!(third.container_id, first.container_id, "a new worker");
    let fourth = ensure(socket)
        .await
        .expect("ran")
        .expect("the fourth ensure");
    assert!(fourth.reused, "and the new one is then reused: {fourth:?}");
    let _ = stop.send(());
    let _ = served.await;
}

/// PM33 and PM32 through bollard: `list_workspaces` asks the daemon with
/// both the node and the workspace role labels, so a job and another
/// node's worker are not answered; `force_remove` removes a running worker
/// (`force=true`), and removing it again succeeds.
#[tokio::test(flavor = "multi_thread")]
async fn pm33_list_workspaces_filters_at_the_daemon_and_force_remove_removes_a_running_worker() {
    use stratum_runner::backend::{ListedWorker, RuntimeBackend};
    use stratum_runner::profile::{workspace_spec, WorkspaceSizing, WorkspaceSockets};
    use stratum_work_wire::runner::{LABEL_NODE, LABEL_ROLE};

    let fake = Fake::start();
    let backend = DockerBackend::connect(&fake.socket).expect("the socket exists");
    let slot = fake.dir.path().join("slot0");
    std::fs::create_dir_all(&slot).expect("a slot directory");
    let spec = workspace_spec(
        &did(1),
        &did(2),
        1,
        "slot0",
        &slot.display().to_string(),
        &image(1),
        &Ceilings::DEFAULT,
        &WorkspaceSockets::default(),
        &WorkspaceSizing::default(),
    );
    let worker = backend.create(&spec).await.expect("created");
    backend.start(&worker.id).await.expect("started");
    let mut job = spec.clone();
    job.name.push_str("-job");
    job.labels.insert(LABEL_ROLE.to_owned(), "job".to_owned());
    backend.create(&job).await.expect("created");
    let mut theirs = spec.clone();
    theirs.name.push_str("-theirs");
    theirs
        .labels
        .insert(LABEL_NODE.to_owned(), did(3).to_string());
    backend.create(&theirs).await.expect("created");

    let listed = backend.list_workspaces(&did(1)).await.expect("listed");
    let names: Vec<String> = listed
        .iter()
        .map(|found| match found {
            ListedWorker::Read(facts) => facts.name.clone(),
            other => panic!("every worker inspects: {other:?}"),
        })
        .collect();
    assert_eq!(
        names,
        std::slice::from_ref(&spec.name),
        "only this node's worker"
    );
    let inspected: Vec<String> = fake
        .requests()
        .into_iter()
        .filter(|r| {
            r["method"] == "GET"
                && r["route"].as_str().is_some_and(|route| {
                    route.ends_with("/json")
                        && route.starts_with("/containers/")
                        && route != "/containers/json"
                })
        })
        .map(|r| r["route"].to_string())
        .collect();
    assert_eq!(
        inspected.len(),
        1,
        "only the worker is inspected: {inspected:?}"
    );

    backend
        .force_remove(&worker.id)
        .await
        .expect("a running worker is removed by force");
    assert!(backend.inspect(&spec.name).await.expect("asked").is_none());
    backend
        .force_remove(&worker.id)
        .await
        .expect("removing it again succeeds");
}
