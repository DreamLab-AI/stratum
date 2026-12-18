//! The fake engine driven over its Unix socket with plain HTTP/1.1, as
//! `bollard` 0.22 would drive it: the runner's `/v1.47` prefix, its default query
//! parameters, and its JSON field names. No `bollard` here.

use std::io::{Read as _, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rustix::process::{kill_process, Pid, Signal};
use serde_json::{json, Value};
use tempfile::TempDir;

const REPORT: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
const VOLUMED: &str = "sha256:2222222222222222222222222222222222222222222222222222222222222222";
const NODE_A: &str = "did:nostr:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const NODE_B: &str = "did:nostr:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const CANARY: &str = "c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00";

/// The job every image runs: records its environment, arguments and
/// process group, then acts on `MODE`.
const JOB: &str = r#"#!/bin/sh
env > "$RECORD.env"
printf '%s\n' "$@" > "$RECORD.args"
case "$MODE" in
  exit) exit "$CODE" ;;
  ignore-term) trap '' TERM; while :; do sleep 0.05; done ;;
  fork) sleep 1000 & while :; do sleep 0.05; done ;;
  *) while :; do sleep 0.05; done ;;
esac
"#;

/// One HTTP answer.
#[derive(Debug)]
struct Answer {
    status: u16,
    body: Value,
}

/// A running fake engine in its own temporary directory.
#[derive(Debug)]
struct Fake {
    child: Option<Child>,
    root: TempDir,
    socket: PathBuf,
    state: PathBuf,
    cgroup: PathBuf,
    job: PathBuf,
    stderr: PathBuf,
}

impl Fake {
    fn start() -> Self {
        let root = tempfile::Builder::new()
            .prefix("fd")
            .tempdir()
            .expect("temp dir");
        let job = root.path().join("job.sh");
        std::fs::write(&job, JOB).expect("job script");
        std::fs::set_permissions(&job, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        std::fs::create_dir(root.path().join("leases")).expect("lease dir");
        let mut fake = Self {
            child: None,
            socket: root.path().join("docker.sock"),
            state: root.path().join("state"),
            cgroup: root.path().join("cgroup"),
            stderr: root.path().join("fake.err"),
            job,
            root,
        };
        fake.spawn();
        fake
    }

    fn spawn(&mut self) {
        let child = Command::new(env!("CARGO_BIN_EXE_stratum-fake-docker"))
            .arg("--socket")
            .arg(&self.socket)
            .arg("--state-dir")
            .arg(&self.state)
            .arg("--cgroup-root")
            .arg(&self.cgroup)
            .arg("--image")
            .arg(format!("{REPORT}={}", self.job.display()))
            .arg("--image")
            .arg(format!(
                "{VOLUMED}={},volume=/data,arg=first",
                self.job.display()
            ))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&self.stderr).expect("stderr file"))
            .spawn()
            .expect("start the fake");
        self.child = Some(child);
        eventually("the fake to answer", || {
            UnixStream::connect(&self.socket).ok().and_then(|_| {
                (self.call("GET", "/_fake/v1/behaviour", None).status == 200).then_some(())
            })
        });
    }

    fn lease_dir(&self, name: &str) -> PathBuf {
        let dir = self.root.path().join("leases").join(name);
        std::fs::create_dir_all(&dir).expect("lease directory");
        dir
    }

    fn record(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    /// One request; `Connection: close`, the answer read to the end.
    fn call(&self, method: &str, target: &str, body: Option<&Value>) -> Answer {
        let mut stream = UnixStream::connect(&self.socket).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .expect("timeout");
        let body = body.map(Value::to_string).unwrap_or_default();
        write!(
            stream,
            "{method} {target} HTTP/1.1\r\nHost: docker\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .expect("send");
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).expect("read answer");
        parse_answer(&raw)
    }

    fn create(&self, name: &str, body: &Value) -> Answer {
        self.call(
            "POST",
            &format!("/v1.47/containers/create?name={name}&platform="),
            Some(body),
        )
    }

    fn requests(&self) -> Vec<Value> {
        self.call("GET", "/_fake/v1/requests", None).body["requests"]
            .as_array()
            .expect("requests")
            .clone()
    }

    fn behaviour(&self, behaviour: &Value) {
        let answer = self.call("PUT", "/_fake/v1/behaviour", Some(behaviour));
        assert_eq!(answer.status, 200, "behaviour accepted: {:?}", answer.body);
    }

    fn inspect(&self, name: &str) -> Answer {
        self.call(
            "GET",
            &format!("/v1.47/containers/{name}/json?size=false"),
            None,
        )
    }

    fn pid_of(&self, name: &str) -> u32 {
        let pid = self.inspect(name).body["State"]["Pid"]
            .as_u64()
            .expect("pid");
        u32::try_from(pid).expect("pid fits")
    }

    fn signal(&self, signal: Signal) {
        let child = self.child.as_ref().expect("running");
        let pid = Pid::from_child(child);
        let _ = kill_process(pid, signal);
    }

    fn wait_exit(&mut self) {
        let mut child = self.child.take().expect("running");
        let deadline = Instant::now() + Duration::from_secs(20);
        while child.try_wait().expect("try_wait").is_none() {
            assert!(Instant::now() < deadline, "the fake exits");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        if self.child.is_some() {
            self.signal(Signal::TERM);
            if let Some(mut child) = self.child.take() {
                let deadline = Instant::now() + Duration::from_secs(10);
                while child.try_wait().ok().flatten().is_none() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(20));
                }
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

fn parse_answer(raw: &[u8]) -> Answer {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("end of head");
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut body = raw[split + 4..].to_vec();
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .expect("status");
    if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        body = dechunk(&body);
    }
    let body = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&body).into_owned()))
    };
    Answer { status, body }
}

fn dechunk(mut raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let line_end = raw
            .windows(2)
            .position(|w| w == b"\r\n")
            .expect("chunk size");
        let size = usize::from_str_radix(String::from_utf8_lossy(&raw[..line_end]).trim(), 16)
            .expect("hex size");
        if size == 0 {
            return out;
        }
        out.extend_from_slice(&raw[line_end + 2..line_end + 2 + size]);
        raw = &raw[line_end + 4 + size..];
    }
}

fn eventually<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether process `pid` exists and is not a zombie.
fn alive(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| stat.rsplit_once(") ").map(|(_, rest)| rest.to_owned()))
        .is_some_and(|rest| !rest.starts_with('Z'))
}

/// The process group of `pid`, from `/proc/<pid>/stat`.
fn pgrp(pid: u32) -> u32 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("stat");
    let rest = stat.rsplit_once(") ").expect("stat shape").1;
    rest.split_whitespace()
        .nth(2)
        .expect("pgrp")
        .parse()
        .expect("number")
}

/// Every process whose group is `pgid`.
fn group_members(pgid: u32) -> Vec<u32> {
    std::fs::read_dir("/proc")
        .expect("proc")
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| {
            alive(*pid)
                && std::fs::read_to_string(format!("/proc/{pid}/stat"))
                    .is_ok_and(|_| pgrp(*pid) == pgid)
        })
        .collect()
}

/// A create body shaped as the runner's profile builds it.
fn profile_body(fake: &Fake, image: &str, node: &str, lease: &str, mode: &str) -> Value {
    let lease_dir = fake.lease_dir(lease);
    json!({
        "Image": image,
        "User": "65532:65532",
        "Env": [
            format!("PATH={}", std::env::var("PATH").unwrap_or_default()),
            format!("RECORD={}", fake.record(lease).display()),
            format!("MODE={mode}"),
            "CODE=3",
            format!("STRATUM_LEASE_SECRET={CANARY}"),
            "STRATUM_PERIOD=7",
        ],
        "Labels": {
            "org.stratum.node": node,
            "org.stratum.lease": lease,
            "org.stratum.profile": "job/1",
        },
        "NetworkDisabled": true,
        "HostConfig": {
            "Mounts": [{ "Type": "bind", "Source": lease_dir, "Target": "/run/stratum", "ReadOnly": true }],
            "Tmpfs": { "/tmp": "size=67108864,noexec,nosuid,nodev" },
            "ReadonlyRootfs": true,
            "CapDrop": ["ALL"],
            "SecurityOpt": ["no-new-privileges"],
            "NetworkMode": "none",
            "IpcMode": "private",
            "PidMode": "",
            "CgroupnsMode": "private",
            "Privileged": false,
            "LogConfig": { "Type": "none", "Config": {} },
            "RestartPolicy": { "Name": "no" },
            "NanoCpus": 1_500_000_000_i64,
            "Memory": 536_870_912_i64,
            "MemorySwap": 536_870_912_i64,
            "PidsLimit": 128,
        },
    })
}

#[test]
fn e3b_13_a_create_is_recorded_as_sent_and_inspect_echoes_its_profile() {
    let fake = Fake::start();
    let body = profile_body(&fake, REPORT, NODE_A, "lease1", "exit");
    let created = fake.create("stratum-aaaa-lease1", &body);
    assert_eq!(created.status, 201, "created: {:?}", created.body);
    let id = created.body["Id"].as_str().expect("Id").to_owned();
    assert_eq!(id.len(), 64, "a full ID");
    assert_eq!(
        created.body["Warnings"],
        json!([]),
        "Warnings present for bollard"
    );

    let requests = fake.requests();
    let create = requests
        .iter()
        .find(|r| r["route"] == "/containers/create")
        .expect("create recorded");
    assert_eq!(create["path"], "/v1.47/containers/create", "path as sent");
    assert_eq!(
        create["query"],
        json!([["name", "stratum-aaaa-lease1"], ["platform", ""]]),
        "query"
    );
    assert_eq!(
        create["body"]["HostConfig"], body["HostConfig"],
        "HostConfig as sent"
    );
    assert_eq!(create["status"], 201, "status recorded");
    assert!(
        !serde_json::to_string(&requests)
            .expect("json")
            .contains(CANARY),
        "the record never holds the lease secret"
    );

    let inspect = fake.inspect("stratum-aaaa-lease1").body;
    assert_eq!(inspect["Id"], id, "found by name");
    assert_eq!(inspect["Name"], "/stratum-aaaa-lease1", "leading slash");
    assert_eq!(
        inspect["HostConfig"], body["HostConfig"],
        "HostConfig echoed"
    );
    assert_eq!(inspect["Config"]["Labels"], body["Labels"], "labels");
    assert_eq!(inspect["Config"]["User"], "65532:65532", "user");
    assert_eq!(inspect["State"]["Status"], "created", "not started");
    assert_eq!(
        inspect["State"]["StartedAt"], "0001-01-01T00:00:00Z",
        "zero time"
    );
    assert_eq!(
        inspect["Mounts"],
        json!([{ "Type": "bind", "Source": fake.lease_dir("lease1"), "Destination": "/run/stratum",
                 "Mode": "", "RW": false, "Propagation": "rprivate" }]),
        "only the lease directory, read-only"
    );
    assert_eq!(fake.inspect(&id[..12]).body["Id"], id, "found by ID prefix");
}

#[test]
fn e3b_13_binds_are_refused_and_nothing_is_created() {
    let fake = Fake::start();
    let mut body = profile_body(&fake, REPORT, NODE_A, "lease2", "exit");
    body["HostConfig"]["Binds"] = json!([format!(
        "{}:/run/stratum:ro",
        fake.lease_dir("lease2").display()
    )]);
    let refused = fake.create("binds", &body);
    assert_eq!(refused.status, 400, "Binds refused: {:?}", refused.body);
    assert!(
        refused.body["message"]
            .as_str()
            .is_some_and(|m| m.contains("Binds")),
        "message names Binds"
    );
    assert_eq!(fake.inspect("binds").status, 404, "no container");
}

#[test]
fn e3b_13_a_bind_mount_whose_source_is_missing_is_refused_and_not_created() {
    let fake = Fake::start();
    let mut body = profile_body(&fake, REPORT, NODE_A, "lease3", "exit");
    let missing = fake.root.path().join("leases").join("absent");
    body["HostConfig"]["Mounts"][0]["Source"] = json!(missing);
    let refused = fake.create("missing", &body);
    assert_eq!(refused.status, 400, "missing source refused");
    assert!(
        refused.body["message"]
            .as_str()
            .is_some_and(|m| m.contains("bind source path does not exist")),
        "the daemon's message: {:?}",
        refused.body
    );
    assert!(!missing.exists(), "the source is not created");
    assert_eq!(fake.inspect("missing").status, 404, "no container");
}

#[test]
fn e3b_18_a_job_runs_in_its_own_group_with_only_its_environment_and_the_lease_dir() {
    let fake = Fake::start();
    let body = profile_body(&fake, REPORT, NODE_A, "lease4", "run");
    assert_eq!(fake.create("job4", &body).status, 201, "created");
    let started = fake.call("POST", "/v1.47/containers/job4/start", None);
    assert_eq!(started.status, 204, "started: {:?}", started.body);
    assert_eq!(
        fake.call("POST", "/v1.47/containers/job4/start", None)
            .status,
        304,
        "already started"
    );
    let record = fake.record("lease4");
    let env = eventually("the job's environment", || {
        std::fs::read_to_string(record.with_extension("env"))
            .ok()
            .filter(|e| e.contains("STRATUM_PERIOD"))
    });
    let names: std::collections::BTreeSet<&str> = env
        .lines()
        .filter_map(|line| line.split_once('=').map(|(name, _)| name))
        .collect();
    for name in [
        "PATH",
        "RECORD",
        "MODE",
        "CODE",
        "STRATUM_LEASE_SECRET",
        "STRATUM_PERIOD",
    ] {
        assert!(names.contains(name), "{name} passed: {env}");
    }
    assert!(
        !names.contains("HOME") && !names.contains("CARGO"),
        "nothing inherited: {names:?}"
    );
    let args = eventually("the job's arguments", || {
        std::fs::read_to_string(record.with_extension("args"))
            .ok()
            .filter(|a| !a.is_empty())
    });
    assert_eq!(
        args.lines().collect::<Vec<_>>(),
        vec![
            "--lease-dir",
            fake.lease_dir("lease4").to_str().expect("utf-8")
        ],
        "the lease directory's source"
    );
    let pid = fake.pid_of("job4");
    assert_eq!(pgrp(pid), pid, "the job leads its own process group");
    let id = fake.inspect("job4").body["Id"]
        .as_str()
        .expect("id")
        .to_owned();
    let pgid_file = fake.state.join("containers").join(&id).join("pgid");
    let recorded = std::fs::read_to_string(&pgid_file).expect("group recorded");
    assert_eq!(
        recorded.lines().next(),
        Some(pid.to_string().as_str()),
        "group recorded"
    );
    let listed = fake
        .call("GET", "/v1.47/containers/json?all=false&size=false", None)
        .body;
    assert_eq!(listed[0]["State"], "running", "listed running");
    assert_eq!(listed[0]["Names"], json!(["/job4"]), "names");
    assert_eq!(
        fake.call("POST", "/v1.47/containers/job4/stop?t=5", None)
            .status,
        204,
        "stopped"
    );
    assert!(!pgid_file.exists(), "group record cleared at exit");
}

#[test]
fn e3b_15_cgroup_files_are_written_at_start_from_the_request_and_removed_at_exit() {
    let fake = Fake::start();
    let body = profile_body(&fake, REPORT, NODE_A, "lease5", "run");
    let id = fake.create("job5", &body).body["Id"]
        .as_str()
        .expect("id")
        .to_owned();
    let scope = fake.cgroup.join(format!("docker-{id}.scope"));
    assert!(!scope.exists(), "no cgroup before start");
    assert_eq!(
        fake.call("POST", "/v1.47/containers/job5/start", None)
            .status,
        204,
        "started"
    );
    let read = |file: &str| std::fs::read_to_string(scope.join(file)).expect(file);
    assert_eq!(read("cpu.max"), "150000 100000\n", "cpu.max");
    assert_eq!(read("memory.max"), "536870912\n", "memory.max");
    assert_eq!(read("memory.swap.max"), "0\n", "memory.swap.max");
    assert_eq!(read("pids.max"), "128\n", "pids.max");
    let stop = fake.call("POST", "/v1.47/containers/job5/kill", None);
    assert_eq!(stop.status, 204, "killed");
    assert!(!scope.exists(), "cgroup gone at exit");
}

#[test]
fn e3b_15_limits_withheld_or_ignored_are_not_written_as_requested() {
    let fake = Fake::start();
    fake.behaviour(&json!({ "limits": "withheld" }));
    let body = profile_body(&fake, REPORT, NODE_A, "lease6", "run");
    let id = fake.create("job6", &body).body["Id"]
        .as_str()
        .expect("id")
        .to_owned();
    assert_eq!(
        fake.call("POST", "/v1.47/containers/job6/start", None)
            .status,
        204,
        "started"
    );
    assert!(
        !fake.cgroup.join(format!("docker-{id}.scope")).exists(),
        "withheld: no files"
    );

    fake.behaviour(&json!({ "limits": "unlimited" }));
    let body = profile_body(&fake, REPORT, NODE_A, "lease7", "run");
    let id = fake.create("job7", &body).body["Id"]
        .as_str()
        .expect("id")
        .to_owned();
    assert_eq!(
        fake.call("POST", "/v1.47/containers/job7/start", None)
            .status,
        204,
        "started"
    );
    let memory = std::fs::read_to_string(fake.cgroup.join(format!("docker-{id}.scope/memory.max")))
        .expect("memory.max");
    assert_eq!(memory, "max\n", "unlimited: not the requested limit");
}

#[test]
fn stop_sends_term_then_kill_and_reports_the_signal_exit() {
    let fake = Fake::start();
    for (name, mode, expected) in [("polite", "run", 143), ("stubborn", "ignore-term", 137)] {
        let body = profile_body(&fake, REPORT, NODE_A, name, mode);
        assert_eq!(fake.create(name, &body).status, 201, "created");
        assert_eq!(
            fake.call("POST", &format!("/v1.47/containers/{name}/start"), None)
                .status,
            204,
            "started"
        );
        eventually("the job to run", || {
            std::fs::metadata(fake.record(name).with_extension("args")).ok()
        });
        let stopped = fake.call("POST", &format!("/v1.47/containers/{name}/stop?t=1"), None);
        assert_eq!(stopped.status, 204, "stopped");
        let inspect = fake.inspect(name).body;
        assert_eq!(inspect["State"]["Status"], "exited", "{name} exited");
        assert_eq!(inspect["State"]["ExitCode"], expected, "{name} exit code");
        assert_eq!(
            fake.call("POST", &format!("/v1.47/containers/{name}/stop?t=1"), None)
                .status,
            304,
            "already stopped"
        );
        assert_eq!(
            fake.call(
                "POST",
                &format!("/v1.47/containers/{name}/kill?signal=SIGKILL"),
                None
            )
            .status,
            409,
            "kill of a stopped container"
        );
    }
    let body = profile_body(&fake, REPORT, NODE_A, "exit3", "exit");
    assert_eq!(fake.create("exit3", &body).status, 201, "created");
    assert_eq!(
        fake.call("POST", "/v1.47/containers/exit3/start", None)
            .status,
        204,
        "started"
    );
    let code = eventually("the job to exit", || {
        let state = fake.inspect("exit3").body["State"].clone();
        (state["Status"] == "exited").then(|| state["ExitCode"].clone())
    });
    assert_eq!(code, 3, "its own exit code");
}

#[test]
fn remove_refuses_a_running_container_unless_forced() {
    let fake = Fake::start();
    let body = profile_body(&fake, REPORT, NODE_A, "lease8", "run");
    assert_eq!(fake.create("job8", &body).status, 201, "created");
    assert_eq!(fake.create("job8", &body).status, 409, "name in use");
    assert_eq!(
        fake.call("POST", "/v1.47/containers/job8/start", None)
            .status,
        204,
        "started"
    );
    let pid = fake.pid_of("job8");
    let refused = fake.call(
        "DELETE",
        "/v1.47/containers/job8?v=false&force=false&link=false",
        None,
    );
    assert_eq!(refused.status, 409, "running: {:?}", refused.body);
    let removed = fake.call(
        "DELETE",
        "/v1.47/containers/job8?v=false&force=true&link=false",
        None,
    );
    assert_eq!(removed.status, 204, "forced");
    assert!(!alive(pid), "the job is gone");
    assert_eq!(fake.inspect("job8").status, 404, "removed");
    assert_eq!(
        fake.call("DELETE", "/v1.47/containers/job8", None).status,
        404,
        "already gone"
    );
}

#[test]
fn e3b_14_label_filters_select_one_nodes_containers() {
    let fake = Fake::start();
    for (name, node) in [("a1", NODE_A), ("a2", NODE_A), ("b1", NODE_B)] {
        let body = profile_body(&fake, REPORT, node, name, "exit");
        assert_eq!(fake.create(name, &body).status, 201, "created");
    }
    let filter = |filters: &Value| {
        let query = format!(
            "/v1.47/containers/json?all=true&size=false&filters={}",
            percent(&filters.to_string())
        );
        let body = fake.call("GET", &query, None).body;
        let mut names: Vec<String> = body
            .as_array()
            .expect("list")
            .iter()
            .map(|c| c["Names"][0].as_str().expect("name").to_owned())
            .collect();
        names.sort();
        names
    };
    assert_eq!(
        filter(&json!({ "label": [format!("org.stratum.node={NODE_A}")] })),
        vec!["/a1", "/a2"],
        "node A"
    );
    assert_eq!(
        filter(&json!({ "label": [format!("org.stratum.node={NODE_B}")] })),
        vec!["/b1"],
        "node B"
    );
    assert_eq!(
        filter(&json!({ "label": [format!("org.stratum.node={NODE_A}"), "org.stratum.lease=a2"] })),
        vec!["/a2"],
        "labels are ANDed"
    );
    assert_eq!(
        filter(&json!({ "label": ["org.stratum.lease"] })).len(),
        3,
        "key only"
    );
    let running = fake
        .call("GET", "/v1.47/containers/json?all=false", None)
        .body;
    assert_eq!(running, json!([]), "without all, only running containers");
    let bad = fake.call(
        "GET",
        &format!(
            "/v1.47/containers/json?filters={}",
            percent(r#"{"bogus":["x"]}"#)
        ),
        None,
    );
    assert_eq!(bad.status, 400, "unknown filter");
}

#[test]
fn e3b_28a_an_image_declaring_a_volume_shows_it_on_the_image_and_the_container() {
    let fake = Fake::start();
    let image = fake.call(
        "GET",
        &format!("/v1.47/images/{VOLUMED}/json?manifests=false"),
        None,
    );
    assert_eq!(image.status, 200, "image found");
    assert_eq!(
        image.body["Config"]["Volumes"],
        json!({ "/data": {} }),
        "volumes as an object"
    );
    let plain = fake.call(
        "GET",
        &format!("/v1.47/images/{REPORT}/json?manifests=false"),
        None,
    );
    assert_eq!(plain.body["Config"]["Volumes"], Value::Null, "no volumes");
    let absent = fake.call(
        "GET",
        &format!("/v1.47/images/sha256:{}/json", "3".repeat(64)),
        None,
    );
    assert_eq!(absent.status, 404, "absent image");
    let list = fake.call("GET", "/v1.47/images/json?all=false", None).body;
    let ids: Vec<&str> = list
        .as_array()
        .expect("list")
        .iter()
        .filter_map(|i| i["Id"].as_str())
        .collect();
    assert_eq!(ids, vec![REPORT, VOLUMED], "both images");
    for required in [
        "ParentId",
        "Created",
        "Size",
        "SharedSize",
        "Containers",
        "RepoTags",
        "RepoDigests",
        "Labels",
    ] {
        assert!(
            list[0].get(required).is_some(),
            "{required} present for bollard"
        );
    }

    let body = profile_body(&fake, VOLUMED, NODE_A, "lease9", "exit");
    assert_eq!(
        fake.create("vol", &body).status,
        201,
        "the engine creates it, as the daemon would"
    );
    let mounts = fake.inspect("vol").body["Mounts"].clone();
    assert!(
        mounts
            .as_array()
            .expect("mounts")
            .iter()
            .any(|m| m["Type"] == "volume" && m["Destination"] == "/data" && m["RW"] == true),
        "an anonymous writable volume: {mounts}"
    );
    let missing = profile_body(
        &fake,
        &format!("sha256:{}", "4".repeat(64)),
        NODE_A,
        "lease10",
        "exit",
    );
    assert_eq!(
        fake.create("noimage", &missing).status,
        404,
        "image absent at create"
    );
}

#[test]
fn e3b_18_a_daemon_restart_exits_every_running_container_with_137_and_keeps_it() {
    let fake = Fake::start();
    let mut pids = Vec::new();
    for name in ["r1", "r2"] {
        let body = profile_body(&fake, REPORT, NODE_A, name, "ignore-term");
        assert_eq!(fake.create(name, &body).status, 201, "created");
        assert_eq!(
            fake.call("POST", &format!("/v1.47/containers/{name}/start"), None)
                .status,
            204,
            "started"
        );
        pids.push(fake.pid_of(name));
    }
    let restart = fake.call("POST", "/_fake/v1/daemon-restart", None);
    assert_eq!(
        restart.body["ended"].as_array().map(Vec::len),
        Some(2),
        "both ended"
    );
    for (name, pid) in ["r1", "r2"].iter().zip(pids) {
        let state = fake.inspect(name).body["State"].clone();
        assert_eq!(state["Status"], "exited", "{name} exited");
        assert_eq!(state["ExitCode"], 137, "{name} 137");
        assert!(!alive(pid), "{name}'s process is gone");
    }
}

#[test]
fn e3b_23_a_held_create_takes_effect_after_its_caller_has_gone() {
    let fake = Fake::start();
    fake.behaviour(&json!({ "holds": ["create_before"] }));
    let body = profile_body(&fake, REPORT, NODE_A, "late", "exit").to_string();
    {
        let mut stream = UnixStream::connect(&fake.socket).expect("connect");
        write!(
            stream,
            "POST /v1.47/containers/create?name=late&platform= HTTP/1.1\r\nHost: d\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .expect("send");
        eventually("the create to be held", || {
            let held = fake.call("GET", "/_fake/v1/held", None).body;
            (held["held"][0]["point"] == "create_before").then_some(())
        });
        assert_eq!(fake.inspect("late").status, 404, "not created while held");
        // The caller gives up: the connection closes unanswered.
    }
    let released = fake.call(
        "POST",
        "/_fake/v1/release",
        Some(&json!({ "point": "create_before" })),
    );
    assert_eq!(released.body["released"], 1, "one released");
    eventually("the late create to land", || {
        (fake.inspect("late").status == 200).then_some(())
    });

    fake.behaviour(&json!({ "holds": ["create_before"] }));
    let body = profile_body(&fake, REPORT, NODE_A, "aborted", "exit").to_string();
    let mut stream = UnixStream::connect(&fake.socket).expect("connect");
    write!(
        stream,
        "POST /v1.47/containers/create?name=aborted HTTP/1.1\r\nHost: d\r\nConnection: close\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .expect("send");
    eventually("the second create to be held", || {
        (fake.call("GET", "/_fake/v1/held", None).body["held"]
            .as_array()
            .map(Vec::len)
            == Some(1))
        .then_some(())
    });
    fake.call("POST", "/_fake/v1/release", Some(&json!({ "abort": true })));
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("answer");
    assert_eq!(parse_answer(&raw).status, 503, "aborted create answers 503");
    assert_eq!(fake.inspect("aborted").status, 404, "and has no effect");
}

#[test]
fn e3b_23_a_create_held_after_its_effect_leaves_the_container_while_the_caller_waits() {
    let fake = Fake::start();
    fake.behaviour(&json!({ "holds": ["create_after"], "create_delay_ms": 50 }));
    let body = profile_body(&fake, REPORT, NODE_A, "after", "exit").to_string();
    let mut stream = UnixStream::connect(&fake.socket).expect("connect");
    write!(
        stream,
        "POST /v1.47/containers/create?name=after HTTP/1.1\r\nHost: d\r\nConnection: close\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .expect("send");
    eventually("the container to exist", || {
        (fake.inspect("after").status == 200).then_some(())
    });
    fake.call("POST", "/_fake/v1/release", None);
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("answer");
    assert_eq!(parse_answer(&raw).status, 201, "answered once released");
}

#[test]
fn calls_outside_the_subset_are_answered_501_and_recorded() {
    let fake = Fake::start();
    for (method, path) in [
        ("POST", "/v1.47/containers/x/pause"),
        ("GET", "/v1.47/networks"),
        ("POST", "/v1.47/images/create?fromImage=x"),
        ("POST", "/v1.47/containers/x/exec"),
    ] {
        let answer = fake.call(method, path, None);
        assert_eq!(answer.status, 501, "{method} {path}");
        assert!(answer.body["message"].is_string(), "a message for bollard");
    }
    assert_eq!(fake.requests().len(), 4, "every call recorded");
    assert_eq!(
        fake.call("DELETE", "/_fake/v1/requests", None).status,
        200,
        "cleared"
    );
    assert!(fake.requests().is_empty(), "record cleared");
    let info = fake.call("GET", "/v1.47/info", None).body;
    assert_eq!(info["CgroupVersion"], "2", "string, as bollard's enum");
    assert_eq!(info["CgroupDriver"], "systemd", "driver");
    assert_eq!(info["LiveRestoreEnabled"], false, "live restore off");
    fake.behaviour(&json!({ "info": { "live_restore": true, "security_options": [] } }));
    let info = fake.call("GET", "/v1.47/info", None).body;
    assert_eq!(info["LiveRestoreEnabled"], true, "switchable");
    assert_eq!(info["SecurityOptions"], json!([]), "switchable");
    assert_eq!(
        fake.call("GET", "/_ping", None).status,
        501,
        "not called by the runner"
    );
    assert_eq!(
        fake.call("GET", "/version", None).status,
        501,
        "no version negotiation"
    );
    assert_eq!(
        fake.call("PUT", "/_fake/v1/behaviour", Some(&json!({ "bogus": 1 })))
            .status,
        400,
        "unknown switch refused"
    );
}

#[test]
fn e3b_18_the_fake_kills_its_process_groups_when_it_exits() {
    let mut fake = Fake::start();
    let body = profile_body(&fake, REPORT, NODE_A, "forker", "fork");
    assert_eq!(fake.create("forker", &body).status, 201, "created");
    assert_eq!(
        fake.call("POST", "/v1.47/containers/forker/start", None)
            .status,
        204,
        "started"
    );
    let pid = fake.pid_of("forker");
    eventually("the job to fork", || {
        (group_members(pid).len() >= 2).then_some(())
    });
    fake.signal(Signal::TERM);
    fake.wait_exit();
    eventually("the whole group to go", || {
        group_members(pid).is_empty().then_some(())
    });
    assert!(!fake.socket.exists(), "socket removed");
}

#[test]
fn e3b_18_a_restarted_fake_kills_the_groups_a_killed_instance_left() {
    let mut fake = Fake::start();
    let body = profile_body(&fake, REPORT, NODE_A, "orphan", "fork");
    assert_eq!(fake.create("orphan", &body).status, 201, "created");
    assert_eq!(
        fake.call("POST", "/v1.47/containers/orphan/start", None)
            .status,
        204,
        "started"
    );
    let pid = fake.pid_of("orphan");
    eventually("the job to fork", || {
        (group_members(pid).len() >= 2).then_some(())
    });
    fake.signal(Signal::KILL);
    fake.wait_exit();
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        !group_members(pid).is_empty(),
        "a job outlives a killed engine, as it outlives a killed runner"
    );
    fake.spawn();
    eventually("the left group to be killed", || {
        group_members(pid).is_empty().then_some(())
    });
    let _ = std::fs::read_to_string(&fake.stderr);
}

/// Percent-encodes a query value.
fn percent(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

#[test]
fn the_socket_refuses_a_path_that_is_not_a_socket() {
    let root = tempfile::tempdir().expect("dir");
    let socket = root.path().join("docker.sock");
    std::fs::write(&socket, b"not a socket").expect("file");
    let output = Command::new(env!("CARGO_BIN_EXE_stratum-fake-docker"))
        .arg("--socket")
        .arg(&socket)
        .arg("--state-dir")
        .arg(root.path().join("s"))
        .arg("--cgroup-root")
        .arg(root.path().join("c"))
        .output()
        .expect("run");
    assert!(!output.status.success(), "refused");
    assert_eq!(
        std::fs::read(&socket).expect("kept"),
        b"not a socket",
        "the file is left alone"
    );
    let _: &Path = root.path();
}

/// A create body for a container that mounts a slot directory at
/// `/workspace` and a report file at `/run/stratum-wipe/report.json`, as
/// the runner's one-off containers do, recording under `record`.
fn slot_body(fake: &Fake, record: &str, cmd: &[&str], slot: &Path, report: &Path) -> Value {
    json!({
        "Image": REPORT,
        "User": "65532:65532",
        "Cmd": cmd,
        "Env": [
            format!("PATH={}", std::env::var("PATH").unwrap_or_default()),
            format!("RECORD={}", fake.record(record).display()),
            "MODE=exit",
            "CODE=0",
        ],
        "Labels": { "org.stratum.node": NODE_A, "org.stratum.role": "wipe", "org.stratum.slot": "slot0" },
        "HostConfig": {
            "Mounts": [
                { "Type": "bind", "Source": slot, "Target": "/workspace", "ReadOnly": false },
                { "Type": "bind", "Source": report, "Target": "/run/stratum-wipe/report.json", "ReadOnly": false },
            ],
            "NetworkMode": "none",
        },
    })
}

/// The lines a started container's process recorded in `<record>.<what>`.
fn recorded(fake: &Fake, record: &str, what: &str) -> Vec<String> {
    let path = fake.record(record).with_extension(what);
    eventually("the process's record", || {
        std::fs::read_to_string(&path)
            .ok()
            .filter(|text| !text.is_empty())
    })
    .lines()
    .map(str::to_owned)
    .collect()
}

fn start(fake: &Fake, name: &str) {
    let started = fake.call("POST", &format!("/v1.47/containers/{name}/start"), None);
    assert_eq!(started.status, 204, "{name} started: {:?}", started.body);
}

#[test]
fn e3b_29_a_slot_and_a_report_bind_are_passed_to_the_process_after_the_lease_dir() {
    let fake = Fake::start();
    let slot = fake.root.path().join("slot0");
    std::fs::create_dir(&slot).expect("slot directory");
    let report = fake.root.path().join("slot0.json");
    std::fs::write(&report, b"").expect("report file");
    let slot_text = slot.to_str().expect("utf-8");
    let report_text = report.to_str().expect("utf-8");

    // A one-off container: the command, then the two sources.
    let body = slot_body(&fake, "wipe", &["wipe-slot"], &slot, &report);
    let created = fake.create("n-wipe-slot0", &body);
    assert_eq!(created.status, 201, "created: {:?}", created.body);
    start(&fake, "n-wipe-slot0");
    assert_eq!(
        recorded(&fake, "wipe", "args"),
        [
            "wipe-slot",
            "--workspace-dir",
            slot_text,
            "--report",
            report_text
        ],
        "the command, the slot and the report file"
    );
    let inspected = fake.inspect("n-wipe-slot0").body;
    assert_eq!(
        inspected["Mounts"],
        json!([
            { "Type": "bind", "Source": slot, "Destination": "/workspace", "Mode": "", "RW": true, "Propagation": "rprivate" },
            { "Type": "bind", "Source": report, "Destination": "/run/stratum-wipe/report.json", "Mode": "", "RW": true, "Propagation": "rprivate" },
        ]),
        "both binds as inspect shows them"
    );
    // E3b.13: the create is recorded as sent, the slot bind included.
    let recorded_create = fake
        .requests()
        .into_iter()
        .find(|r| r["route"] == "/containers/create")
        .expect("the create was recorded");
    assert_eq!(
        recorded_create["body"]["HostConfig"]["Mounts"], body["HostConfig"]["Mounts"],
        "the recorded create holds the slot and report binds as sent"
    );
    let views = fake.call("GET", "/_fake/v1/containers", None).body;
    let view = &views["containers"][0];
    assert_eq!(view["workspace_dir"], json!(slot), "the slot in the view");
    assert_eq!(view["report"], json!(report), "the report in the view");
    assert_eq!(view["lease_dir"], Value::Null, "no lease directory");

    // A job that mounts a slot read-only: the lease directory first, then
    // the slot; no report.
    let lease = fake.lease_dir("lease-slot");
    let mut job = slot_body(&fake, "job", &[], &slot, &report);
    job["Cmd"] = Value::Null;
    job["HostConfig"]["Mounts"] = json!([
        { "Type": "bind", "Source": slot, "Target": "/workspace", "ReadOnly": true },
        { "Type": "bind", "Source": lease, "Target": "/run/stratum", "ReadOnly": true },
    ]);
    let created = fake.create("n-job", &job);
    assert_eq!(created.status, 201, "created: {:?}", created.body);
    start(&fake, "n-job");
    assert_eq!(
        recorded(&fake, "job", "args"),
        [
            "--lease-dir",
            lease.to_str().expect("utf-8"),
            "--workspace-dir",
            slot_text
        ],
        "the lease directory stays first, whatever the order of the mounts"
    );
    assert_eq!(
        fake.inspect("n-job").body["Mounts"][0]["RW"],
        json!(false),
        "a read-only slot is shown read-only"
    );
}

#[test]
fn e3b_29_a_bind_source_that_is_a_file_is_accepted_and_a_missing_one_refused() {
    let fake = Fake::start();
    let slot = fake.root.path().join("slot0");
    std::fs::create_dir(&slot).expect("slot directory");
    let report = fake.root.path().join("slot0.json");

    // Missing: refused as a missing directory is, and not created.
    let body = slot_body(&fake, "missing", &["check-slot"], &slot, &report);
    let refused = fake.create("n-check-slot0", &body);
    assert_eq!(refused.status, 400, "a missing file is refused");
    assert!(
        refused.body["message"]
            .as_str()
            .is_some_and(|m| m.contains("bind source path does not exist")),
        "the daemon's message: {:?}",
        refused.body
    );
    assert!(!report.exists(), "the file is not created");
    assert_eq!(fake.inspect("n-check-slot0").status, 404, "no container");

    // Present: accepted.
    std::fs::write(&report, b"").expect("report file");
    let created = fake.create("n-check-slot0", &body);
    assert_eq!(
        created.status, 201,
        "a file is accepted: {:?}",
        created.body
    );

    // Gone again before the start: the start is refused, as for a
    // directory.
    std::fs::remove_file(&report).expect("remove the report file");
    let started = fake.call("POST", "/v1.47/containers/n-check-slot0/start", None);
    assert_eq!(started.status, 400, "the start is refused");
    assert!(!report.exists(), "still not created");
}

#[test]
fn e3b_29_injected_environment_reaches_only_the_next_create_whose_name_contains_the_string() {
    let fake = Fake::start();
    let slot = fake.root.path().join("slot0");
    std::fs::create_dir(&slot).expect("slot directory");
    let report = fake.root.path().join("slot0.json");
    std::fs::write(&report, b"").expect("report file");
    let inject =
        json!({ "name_contains": "-wipe-", "env": ["STRATUM_WIPE_STOP_AFTER=2", "CODE=0"] });
    let queued = fake.call("POST", "/_fake/v1/inject-env", Some(&inject));
    assert_eq!(queued.status, 200, "queued: {:?}", queued.body);
    assert_eq!(queued.body["waiting"], json!(1), "one waiting");
    let has_stop = |record: &str| {
        recorded(&fake, record, "env")
            .iter()
            .any(|line| line == "STRATUM_WIPE_STOP_AFTER=2")
    };

    // A create whose name does not contain the string is left alone, and
    // does not use the injection up.
    let check = slot_body(&fake, "check", &["check-slot"], &slot, &report);
    assert_eq!(fake.create("n-check-slot0", &check).status, 201, "created");
    start(&fake, "n-check-slot0");
    assert!(
        !has_stop("check"),
        "the check container's environment is its own"
    );

    // The next one that does gets the entries.
    let wipe = slot_body(&fake, "wipe1", &["wipe-slot"], &slot, &report);
    assert_eq!(fake.create("n-wipe-slot0", &wipe).status, 201, "created");
    start(&fake, "n-wipe-slot0");
    assert!(has_stop("wipe1"), "the wipe container got the entry");
    let inspected = fake.inspect("n-wipe-slot0").body;
    assert!(
        !inspected["Config"]["Env"]
            .to_string()
            .contains("STRATUM_WIPE_STOP_AFTER"),
        "inspect shows the create as the runner sent it: {}",
        inspected["Config"]["Env"]
    );
    assert!(
        !json!(fake.requests())
            .to_string()
            .contains("STRATUM_WIPE_STOP_AFTER"),
        "the recorded create is as sent"
    );
    let views = fake.call("GET", "/_fake/v1/containers", None).body;
    let injected: Vec<&Value> = views["containers"]
        .as_array()
        .expect("containers")
        .iter()
        .filter(|view| view["injected_env"] != json!([]))
        .collect();
    assert_eq!(injected.len(), 1, "one container was injected: {views}");
    assert_eq!(injected[0]["name"], "n-wipe-slot0", "the wipe container");
    assert_eq!(
        injected[0]["injected_env"],
        json!(["STRATUM_WIPE_STOP_AFTER=2", "CODE=0"]),
        "the view says what was injected"
    );

    // Once: a second wipe container is not injected.
    let again = slot_body(&fake, "wipe2", &["wipe-slot"], &slot, &report);
    assert_eq!(fake.create("n-wipe-slot1", &again).status, 201, "created");
    start(&fake, "n-wipe-slot1");
    assert!(!has_stop("wipe2"), "the injection was used up");

    // An injection that could never apply, or matches everything, is
    // refused.
    for bad in [
        json!({ "name_contains": "", "env": ["A=1"] }),
        json!({ "name_contains": "-wipe-", "env": [] }),
        json!({ "name_contains": "-wipe-", "env": ["A"] }),
        json!({ "name_contains": "-wipe-" }),
        json!({ "name_contains": "-wipe-", "env": ["A=1"], "extra": true }),
    ] {
        let refused = fake.call("POST", "/_fake/v1/inject-env", Some(&bad));
        assert_eq!(refused.status, 400, "{bad} is refused: {:?}", refused.body);
    }
}

/// A create body for a held job (issue 129): the gate as the entrypoint,
/// the job script as the command, the shim file and the lease's release
/// directory as read-only binds.
fn gated_body(fake: &Fake, lease: &str, mode: &str) -> (Value, PathBuf) {
    let release = fake.root.path().join(format!("release-{lease}"));
    std::fs::create_dir_all(&release).expect("release directory");
    let mut body = profile_body(fake, REPORT, NODE_A, lease, mode);
    body["Entrypoint"] = json!(["/.stratum/gate"]);
    body["Cmd"] = json!([fake.job.display().to_string(), "--serve"]);
    body["HostConfig"]["Mounts"] = json!([
        { "Type": "bind", "Source": fake.lease_dir(lease), "Target": "/run/stratum", "ReadOnly": true },
        { "Type": "bind", "Source": fake.job, "Target": "/.stratum/gate", "ReadOnly": true },
        { "Type": "bind", "Source": release, "Target": "/.stratum/release", "ReadOnly": true },
    ]);
    (body, release)
}

#[test]
fn g129_a_gated_container_has_its_scope_at_start_and_runs_nothing_until_the_marker() {
    let fake = Fake::start();
    let (body, release) = gated_body(&fake, "gate1", "exit");
    let id = fake.create("gate1", &body).body["Id"]
        .as_str()
        .expect("id")
        .to_owned();
    start(&fake, "gate1");
    let scope = fake.cgroup.join(format!("docker-{id}.scope"));
    assert!(
        scope.join("memory.max").exists(),
        "the scope is written at start"
    );
    std::thread::sleep(Duration::from_millis(400));
    assert!(
        !fake.record("gate1").with_extension("args").exists(),
        "the payload has not run"
    );
    assert_eq!(
        fake.inspect("gate1").body["State"]["Status"],
        "running",
        "held"
    );
    std::fs::write(release.join("go"), b"go").expect("marker");
    let args = recorded(&fake, "gate1", "args");
    assert_eq!(
        args[0], "--serve",
        "the command after the entrypoint: {args:?}"
    );
    let code = eventually("the job to exit", || {
        let state = fake.inspect("gate1").body["State"].clone();
        (state["Status"] == "exited").then(|| state["ExitCode"].clone())
    });
    assert_eq!(code, 3, "its own exit code");
}

#[test]
fn g129_a_kill_while_held_ends_in_137_and_nothing_is_spawned() {
    let fake = Fake::start();
    let (body, release) = gated_body(&fake, "gate2", "run");
    assert_eq!(fake.create("gate2", &body).status, 201, "created");
    start(&fake, "gate2");
    let killed = fake.call("POST", "/v1.47/containers/gate2/kill", None);
    assert_eq!(killed.status, 204, "killed");
    let state = fake.inspect("gate2").body["State"].clone();
    assert_eq!(state["Status"], "exited", "exited");
    assert_eq!(state["ExitCode"], 137, "killed");
    // A marker written after the kill starts nothing.
    std::fs::write(release.join("go"), b"go").expect("marker");
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !fake.record("gate2").with_extension("args").exists(),
        "no payload ever ran"
    );
}
