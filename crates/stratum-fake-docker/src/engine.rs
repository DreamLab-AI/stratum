//! The engine's state: images, containers and their host processes, the
//! cgroup limit files, the request record, the behaviour switches and the
//! requests held at a hold point.
//!
//! One `std::sync::Mutex` guards the state. It is never held across an
//! `.await`: every async path takes what it needs, drops the guard, then
//! waits.

use std::collections::BTreeMap;
use std::fs::File;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rustix::process::{kill_process_group, Pid, Signal};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use time::OffsetDateTime;
use tokio::sync::{oneshot, watch};

use crate::options::ImageSpec;

/// Where a bind mount must target for its source to be passed to the job
/// as `--lease-dir`.
pub(crate) const LEASE_TARGET: &str = "/run/stratum";

/// Where a bind mount must target for its source to be passed to the job
/// as `--egress-dir` (Step 4f, slice 3): the lease's egress directory.
pub(crate) const EGRESS_TARGET: &str = "/run/stratum-egress";

/// Where a bind mount must target for its source to be passed to the
/// process as `--workspace-dir`: the workspace slot. The runner's name for
/// it is `stratum_work_wire::runner::WORKSPACE_TARGET`; this crate does not
/// depend on that one, so the text is repeated here.
pub(crate) const WORKSPACE_TARGET: &str = "/workspace";

/// Where a bind mount must target for its source to be passed to the
/// process as `--report`: a wipe or check container's report file
/// (`stratum_work_wire::runner::WIPE_REPORT_TARGET`).
pub(crate) const REPORT_TARGET: &str = "/run/stratum-wipe/report.json";
/// Where a held job's release directory is mounted (issue 129).
pub(crate) const RELEASE_TARGET: &str = "/.stratum/release";
/// The entrypoint of a held job: the start gate shim.
pub(crate) const GATE_ENTRYPOINT: &str = "/.stratum/gate";
/// The first argument that makes this binary behave as the start gate for
/// one held container, instead of as an engine.
pub const HOLD_FLAG: &str = "__stratum-hold";

/// Where a bind mount must target for its source to be passed to the
/// process as `--auth-dir`, `--cache-dir` or `--member-skills-dir`: a
/// slot's member directories in a wipe or check container (the runner's
/// `stratum_runner::wipe::MemberDir::target`), each with its flag.
pub(crate) const MEMBER_TARGETS: [(&str, &str); 3] = [
    ("/run/stratum-wipe/member/auth", "--auth-dir"),
    ("/run/stratum-wipe/member/cache", "--cache-dir"),
    (
        "/run/stratum-wipe/member/member-skills",
        "--member-skills-dir",
    ),
];

/// The name of the file, in a container's directory, recording its
/// process group while it runs.
pub(crate) const PGID_FILE: &str = "pgid";

/// How long a stop or kill waits for the process group leader to be reaped
/// after SIGKILL.
const REAP_WAIT: Duration = Duration::from_secs(10);

/// How the engine treats the limits in a create's `HostConfig` when a
/// container starts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LimitsMode {
    /// Write `cpu.max`, `memory.max`, `memory.swap.max` and `pids.max` as
    /// the daemon would derive them from the create request.
    #[default]
    Applied,
    /// Create no cgroup directory at all: the runner finds the files
    /// missing.
    Withheld,
    /// Write every file as unlimited (`max`): the runner finds them
    /// different from what it asked.
    Unlimited,
}

/// A point in a create or start at which a request can be held until a
/// test releases it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum HoldPoint {
    /// Before the container exists.
    CreateBefore,
    /// After the container exists, before the answer.
    CreateAfter,
    /// Before the process is started.
    StartBefore,
    /// After the process is started and its cgroup files written, before
    /// the answer.
    StartAfter,
}

/// What `GET /info` reports about the daemon, so a test can make the
/// runner's start checks fail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct InfoFacts {
    pub(crate) server_version: String,
    pub(crate) cgroup_version: String,
    pub(crate) cgroup_driver: String,
    pub(crate) live_restore: bool,
    pub(crate) security_options: Vec<String>,
}

impl Default for InfoFacts {
    fn default() -> Self {
        Self {
            server_version: "29.0.0-stratum-fake".to_owned(),
            cgroup_version: "2".to_owned(),
            cgroup_driver: "systemd".to_owned(),
            live_restore: false,
            security_options: vec![
                "name=seccomp,profile=builtin".to_owned(),
                "name=rootless".to_owned(),
                "name=cgroupns".to_owned(),
            ],
        }
    }
}

/// The behaviour switches, replaced whole by `PUT /_fake/v1/behaviour`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Behaviour {
    /// Milliseconds a create waits before it takes effect. The effect
    /// happens even if the caller has gone by then.
    pub(crate) create_delay_ms: u64,
    /// Milliseconds a start waits before it takes effect.
    pub(crate) start_delay_ms: u64,
    /// Points at which requests are held until released.
    pub(crate) holds: Vec<HoldPoint>,
    /// How limits are written when a container starts.
    pub(crate) limits: LimitsMode,
    /// What `GET /info` reports.
    pub(crate) info: InfoFacts,
}

/// What a held request does when it is let go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Release {
    /// Carry on.
    Proceed,
    /// Give up without the effect (a daemon restart, or the engine
    /// stopping): the caller gets 503.
    Abort,
}

/// The bind sources a container's process is told about, by the target
/// each is mounted at. A host process sees no mount, so it gets the source
/// path as an argument where a real container finds the target.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BindSources {
    /// The source of the bind at [`LEASE_TARGET`]: `--lease-dir`.
    pub(crate) lease_dir: Option<PathBuf>,
    /// The source of the bind at [`WORKSPACE_TARGET`]: `--workspace-dir`.
    pub(crate) workspace_dir: Option<PathBuf>,
    /// The source of the bind at [`EGRESS_TARGET`]: `--egress-dir`.
    pub(crate) egress_dir: Option<PathBuf>,
    /// The source of the bind at [`REPORT_TARGET`]: `--report`.
    pub(crate) report: Option<PathBuf>,
    /// The source of the bind at [`RELEASE_TARGET`] (issue 129): where a
    /// held container's gate looks for the marker. Not an argument.
    pub(crate) release_dir: Option<PathBuf>,
    /// The sources of the binds at [`MEMBER_TARGETS`], in that order: each
    /// its own flag.
    pub(crate) member_dirs: [Option<PathBuf>; 3],
}

impl BindSources {
    /// Notes `source` if `target` is one a process is told about.
    pub(crate) fn note(&mut self, target: &str, source: &str) {
        let member = MEMBER_TARGETS
            .iter()
            .position(|(member_target, _)| *member_target == target);
        let slot = match (target, member) {
            (LEASE_TARGET, _) => &mut self.lease_dir,
            (WORKSPACE_TARGET, _) => &mut self.workspace_dir,
            (EGRESS_TARGET, _) => &mut self.egress_dir,
            (REPORT_TARGET, _) => &mut self.report,
            (RELEASE_TARGET, _) => &mut self.release_dir,
            (_, Some(index)) => &mut self.member_dirs[index],
            _ => return,
        };
        *slot = Some(PathBuf::from(source));
    }

    /// The arguments appended to the process's own, in a fixed order.
    fn args(&self) -> Vec<String> {
        let member_dirs = MEMBER_TARGETS
            .iter()
            .zip(&self.member_dirs)
            .map(|((_, flag), source)| (*flag, source));
        [
            ("--lease-dir", &self.lease_dir),
            ("--workspace-dir", &self.workspace_dir),
            ("--egress-dir", &self.egress_dir),
            ("--report", &self.report),
        ]
        .into_iter()
        .chain(member_dirs)
        .filter_map(|(flag, source)| Some((flag, source.as_ref()?)))
        .flat_map(|(flag, source)| [flag.to_owned(), source.to_string_lossy().into_owned()])
        .collect()
    }
}

/// Environment entries waiting for the next create whose name contains a
/// string (`POST /_fake/v1/inject-env`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Injection {
    /// The part of a container name the create must have.
    pub(crate) name_contains: String,
    /// `NAME=value` entries, added to that container's environment.
    pub(crate) env: Vec<String>,
}

impl Injection {
    /// Why this injection can never apply, if it cannot.
    pub(crate) fn problem(&self) -> Option<&'static str> {
        if self.name_contains.is_empty() {
            return Some("name_contains is empty: it would match every create");
        }
        if self.env.is_empty() {
            return Some("env is empty");
        }
        let named = |entry: &String| {
            entry
                .split_once('=')
                .is_some_and(|(name, _)| !name.is_empty())
        };
        if !self.env.iter().all(named) {
            return Some("every env entry is NAME=value");
        }
        None
    }
}

/// A request waiting at a hold point.
#[derive(Debug)]
struct Held {
    seq: u64,
    point: HoldPoint,
    name: String,
    release: oneshot::Sender<Release>,
}

/// A held request, as the control route shows it.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct HeldView {
    pub(crate) seq: u64,
    pub(crate) point: HoldPoint,
    pub(crate) name: String,
}

/// One recorded Docker API request. Environment values whose name
/// contains `SECRET` are replaced with `<redacted>` before recording.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Recorded {
    pub(crate) seq: u64,
    pub(crate) method: String,
    /// The path as received, with any `/vN.M` prefix.
    pub(crate) path: String,
    /// The path without the version prefix.
    pub(crate) route: String,
    pub(crate) query: Vec<(String, String)>,
    pub(crate) body: Option<Value>,
    /// The answer's status, 0 while the request is still being handled.
    pub(crate) status: u16,
}

/// A container's lifecycle phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Created,
    Running,
    Exited,
}

impl Phase {
    /// The Docker state name.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Running => "running",
            Self::Exited => "exited",
        }
    }
}

/// One container.
#[derive(Debug)]
pub(crate) struct Container {
    pub(crate) id: String,
    pub(crate) name: String,
    /// The `Image` of the create request, as given.
    pub(crate) image_ref: String,
    pub(crate) image_hex: String,
    pub(crate) created: OffsetDateTime,
    /// The create body without `HostConfig` and `NetworkingConfig`.
    pub(crate) config: Map<String, Value>,
    /// The create's `HostConfig`, as given (an empty object if absent).
    pub(crate) host_config: Value,
    pub(crate) labels: BTreeMap<String, String>,
    pub(crate) mounts: Vec<Value>,
    pub(crate) sources: BindSources,
    /// Environment entries a test injected into this create. They reach
    /// the process and are not part of the create the runner sent, so
    /// `inspect` does not show them.
    pub(crate) injected_env: Vec<String>,
    pub(crate) dir: PathBuf,
    pub(crate) phase: Phase,
    pub(crate) pid: Option<u32>,
    pub(crate) exit_code: i64,
    pub(crate) started_at: Option<OffsetDateTime>,
    pub(crate) finished_at: Option<OffsetDateTime>,
    /// Counts starts, so a late exit of an earlier run is ignored.
    run: u64,
    /// `true` once the current run's process has been reaped.
    exited: Option<watch::Receiver<bool>>,
}

/// What a container reference resolved to, when it did not.
#[derive(Debug)]
pub(crate) enum Lookup {
    NoSuch,
    Ambiguous,
}

/// The engine's mutable state.
#[derive(Debug)]
pub(crate) struct State {
    pub(crate) daemon_id: String,
    pub(crate) containers: Vec<Container>,
    pub(crate) requests: Vec<Recorded>,
    pub(crate) behaviour: Behaviour,
    next_seq: u64,
    next_hold: u64,
    held: Vec<Held>,
    /// Waiting injections, oldest first.
    injections: Vec<Injection>,
}

impl State {
    /// The index of the container `reference` names: a full ID, a name
    /// with or without its leading `/`, or a unique ID prefix.
    pub(crate) fn find(&self, reference: &str) -> Result<usize, Lookup> {
        if reference.is_empty() {
            return Err(Lookup::NoSuch);
        }
        let name = reference.strip_prefix('/').unwrap_or(reference);
        if let Some(index) = self
            .containers
            .iter()
            .position(|c| c.id == reference || c.name == name)
        {
            return Ok(index);
        }
        let mut matches = self
            .containers
            .iter()
            .enumerate()
            .filter(|(_, c)| c.id.starts_with(reference))
            .map(|(index, _)| index);
        match (matches.next(), matches.next()) {
            (Some(index), None) => Ok(index),
            (Some(_), Some(_)) => Err(Lookup::Ambiguous),
            (None, _) => Err(Lookup::NoSuch),
        }
    }
}

/// The engine: fixed facts and the guarded state.
#[derive(Debug)]
pub(crate) struct Engine {
    pub(crate) images: BTreeMap<String, ImageSpec>,
    pub(crate) state_dir: PathBuf,
    pub(crate) cgroup_root: PathBuf,
    state: Mutex<State>,
}

/// 32 random bytes in hex: a container or daemon ID.
/// The command a held job runs after release: the create's `Cmd`, when its
/// `Entrypoint` is the start gate. `None` for any other container.
fn gate_command(config: &Map<String, Value>) -> Option<Vec<String>> {
    let entrypoint = config.get("Entrypoint")?.as_array()?;
    if entrypoint.len() != 1 || entrypoint[0].as_str() != Some(GATE_ENTRYPOINT) {
        return None;
    }
    Some(
        config
            .get("Cmd")
            .and_then(Value::as_array)
            .map(|cmd| {
                cmd.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
    )
}

pub(crate) fn random_id() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the operating system's random generator answers");
    hex::encode(bytes)
}

/// The Docker exit code of a reaped process: its code, or 128 plus the
/// signal that ended it.
pub(crate) fn exit_code(status: ExitStatus) -> i64 {
    status.code().map_or_else(
        || {
            status
                .signal()
                .map_or(255, |signal| 128 + i64::from(signal))
        },
        i64::from,
    )
}

/// Sends `signal` to process group `pgid`, ignoring a group that is gone.
fn signal_group(pgid: u32, signal: Signal) {
    if let Some(pid) = i32::try_from(pgid).ok().and_then(Pid::from_raw) {
        let _ = kill_process_group(pid, signal);
    }
}

/// Kills the process group recorded in `pgid_file` by an earlier engine,
/// if it can still be ours: its leader is gone (a leaderless group cannot
/// have been reused, because no new process gets a PID that is still a
/// group's ID), or its leader's command line names the recorded binary.
/// Removes the file.
pub(crate) fn kill_recorded_group(pgid_file: &Path) {
    let Ok(text) = std::fs::read_to_string(pgid_file) else {
        return;
    };
    let mut lines = text.lines();
    let pgid = lines
        .next()
        .and_then(|line| line.trim().parse::<u32>().ok());
    let binary = lines.next().unwrap_or_default();
    if let Some(pgid) = pgid {
        let ours = match std::fs::read(format!("/proc/{pgid}/cmdline")) {
            Err(_) => true,
            Ok(cmdline) => cmdline
                .split(|byte| *byte == 0)
                .any(|arg| !binary.is_empty() && arg == binary.as_bytes()),
        };
        if ours {
            signal_group(pgid, Signal::KILL);
        }
    }
    let _ = std::fs::remove_file(pgid_file);
}

/// Kills every process group a previous engine over `state_dir` recorded
/// and did not clear (it was killed before it could), as a daemon restart
/// ends every container.
pub(crate) fn sweep_leftovers(state_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(state_dir.join("containers")) else {
        return;
    };
    for entry in entries.flatten() {
        kill_recorded_group(&entry.path().join(PGID_FILE));
    }
}

/// The value of a JSON integer member, if present and positive.
fn positive(value: &Value, key: &str) -> Option<u64> {
    value
        .get(key)
        .and_then(Value::as_i64)
        .and_then(|n| u64::try_from(n).ok())
        .filter(|n| *n > 0)
}

/// The four cgroup files the daemon would write for `host_config`, as
/// `(file, contents)`.
pub(crate) fn cgroup_files(host_config: &Value, mode: LimitsMode) -> Vec<(&'static str, String)> {
    if mode == LimitsMode::Unlimited {
        return vec![
            ("cpu.max", "max 100000\n".to_owned()),
            ("memory.max", "max\n".to_owned()),
            ("memory.swap.max", "max\n".to_owned()),
            ("pids.max", "max\n".to_owned()),
        ];
    }
    let cpu = positive(host_config, "NanoCpus").map_or_else(
        || "max 100000\n".to_owned(),
        |nano| format!("{} 100000\n", nano / 10_000),
    );
    let memory = positive(host_config, "Memory");
    let swap = match (
        memory,
        host_config.get("MemorySwap").and_then(Value::as_i64),
    ) {
        (None, _) | (Some(_), Some(-1)) => "max\n".to_owned(),
        (Some(memory), Some(total)) if total > 0 => {
            let total = u64::try_from(total).unwrap_or(0);
            format!("{}\n", total.saturating_sub(memory))
        }
        // Unset or zero: the daemon allows as much swap as memory.
        (Some(memory), _) => format!("{memory}\n"),
    };
    let pids = positive(host_config, "PidsLimit")
        .map_or_else(|| "max\n".to_owned(), |pids| format!("{pids}\n"));
    vec![
        ("cpu.max", cpu),
        (
            "memory.max",
            memory.map_or_else(|| "max\n".to_owned(), |m| format!("{m}\n")),
        ),
        ("memory.swap.max", swap),
        ("pids.max", pids),
    ]
}

/// A container's environment: the `NAME=value` entries of its create
/// body, then the injected ones (which win for a name given twice).
fn env_pairs(config: &Map<String, Value>, injected: &[String]) -> Vec<(String, String)> {
    config
        .get("Env")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .chain(injected.iter().map(String::as_str))
        .filter_map(|entry| entry.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

/// A copy of a create body with every environment value whose name
/// contains `SECRET` replaced by `<redacted>`.
pub(crate) fn redact(body: &Value) -> Value {
    let mut body = body.clone();
    if let Some(env) = body.get_mut("Env").and_then(Value::as_array_mut) {
        for entry in env {
            let redacted = entry.as_str().and_then(|text| {
                let (name, _) = text.split_once('=')?;
                name.contains("SECRET")
                    .then(|| format!("{name}=<redacted>"))
            });
            if let Some(redacted) = redacted {
                *entry = Value::String(redacted);
            }
        }
    }
    body
}

/// Why a start failed.
#[derive(Debug)]
pub(crate) enum StartError {
    NoSuch(Lookup),
    AlreadyRunning,
    Refused(String),
}

/// Whether a remove may kill a running container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Force {
    Yes,
    No,
}

/// Why a stop, kill or remove was refused.
#[derive(Debug)]
pub(crate) enum ActError {
    NoSuch(Lookup),
    NotRunning(String),
    Running(String),
}

impl Engine {
    /// A new engine over `images`, keeping its files in `state_dir` and
    /// writing limit files under `cgroup_root`.
    pub(crate) fn new(images: Vec<ImageSpec>, state_dir: PathBuf, cgroup_root: PathBuf) -> Self {
        Self {
            images: images
                .into_iter()
                .map(|spec| (spec.hex.clone(), spec))
                .collect(),
            state_dir,
            cgroup_root,
            state: Mutex::new(State {
                daemon_id: random_id(),
                containers: Vec::new(),
                requests: Vec::new(),
                behaviour: Behaviour::default(),
                next_seq: 1,
                next_hold: 1,
                held: Vec::new(),
                injections: Vec::new(),
            }),
        }
    }

    /// The state, recovering from a poisoned lock (a panicking handler
    /// leaves the state consistent: every mutation is a single step).
    pub(crate) fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The image `reference` names: `sha256:<hex>` or the bare hex.
    pub(crate) fn image(&self, reference: &str) -> Option<&ImageSpec> {
        let hex = reference.strip_prefix("sha256:").unwrap_or(reference);
        self.images.get(hex)
    }

    /// Records a request and returns its sequence number.
    pub(crate) fn record(
        &self,
        method: &str,
        path: &str,
        route: &str,
        query: Vec<(String, String)>,
        body: Option<&Value>,
    ) -> u64 {
        let mut state = self.lock();
        let seq = state.next_seq;
        state.next_seq += 1;
        state.requests.push(Recorded {
            seq,
            method: method.to_owned(),
            path: path.to_owned(),
            route: route.to_owned(),
            query,
            body: body.map(redact),
            status: 0,
        });
        seq
    }

    /// Sets the answer status of recorded request `seq`.
    pub(crate) fn answered(&self, seq: u64, status: u16) {
        if let Some(recorded) = self.lock().requests.iter_mut().find(|r| r.seq == seq) {
            recorded.status = status;
        }
    }

    /// Waits at `point` if the behaviour holds there, until released.
    pub(crate) async fn hold(&self, point: HoldPoint, name: &str) -> Release {
        let waiting = {
            let mut state = self.lock();
            if !state.behaviour.holds.contains(&point) {
                return Release::Proceed;
            }
            let (release, waiting) = oneshot::channel();
            let seq = state.next_hold;
            state.next_hold += 1;
            state.held.push(Held {
                seq,
                point,
                name: name.to_owned(),
                release,
            });
            waiting
        };
        waiting.await.unwrap_or(Release::Abort)
    }

    /// The requests waiting at a hold point.
    pub(crate) fn held(&self) -> Vec<HeldView> {
        self.lock()
            .held
            .iter()
            .map(|held| HeldView {
                seq: held.seq,
                point: held.point,
                name: held.name.clone(),
            })
            .collect()
    }

    /// Lets go the held requests at `point` (every point if `None`) with
    /// `how`. Returns how many were let go.
    pub(crate) fn release(&self, point: Option<HoldPoint>, how: Release) -> usize {
        let released: Vec<Held> = {
            let mut state = self.lock();
            let (go, stay) = std::mem::take(&mut state.held)
                .into_iter()
                .partition(|held| point.is_none_or(|point| held.point == point));
            state.held = stay;
            go
        };
        let count = released.len();
        for held in released {
            let _ = held.release.send(how);
        }
        count
    }

    /// Queues `injection` for the next create whose name contains its
    /// string. Returns how many injections are waiting.
    pub(crate) fn inject_env(&self, injection: Injection) -> usize {
        let mut state = self.lock();
        state.injections.push(injection);
        state.injections.len()
    }

    /// Creates container `name` from a validated request. The caller has
    /// checked the image, the mounts and the name's format. The oldest
    /// waiting injection whose string the name contains is used up by it.
    pub(crate) fn insert(
        &self,
        name: &str,
        image: &ImageSpec,
        body: &Map<String, Value>,
        mounts: Vec<Value>,
        sources: BindSources,
    ) -> Result<String, String> {
        let mut state = self.lock();
        if let Some(existing) = state.containers.iter().find(|c| c.name == name) {
            return Err(format!(
                "Conflict. The container name \"/{name}\" is already in use by container \"{}\". \
                 You have to remove (or rename) that container to be able to reuse that name.",
                existing.id
            ));
        }
        let id = random_id();
        let dir = self.state_dir.join("containers").join(&id);
        std::fs::create_dir_all(&dir).map_err(|err| format!("container directory: {err}"))?;
        let mut config = body.clone();
        let host_config = config
            .remove("HostConfig")
            .unwrap_or_else(|| Value::Object(Map::new()));
        config.remove("NetworkingConfig");
        let labels = config
            .get("Labels")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
            .collect();
        let injected_env = state
            .injections
            .iter()
            .position(|injection| name.contains(&injection.name_contains))
            .map(|index| state.injections.remove(index).env)
            .unwrap_or_default();
        state.containers.push(Container {
            id: id.clone(),
            name: name.to_owned(),
            image_ref: body
                .get("Image")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            image_hex: image.hex.clone(),
            created: OffsetDateTime::now_utc(),
            config,
            host_config,
            labels,
            mounts,
            sources,
            injected_env,
            dir,
            phase: Phase::Created,
            pid: None,
            exit_code: 0,
            started_at: None,
            finished_at: None,
            run: 0,
            exited: None,
        });
        Ok(id)
    }

    /// Starts container `reference`'s process in its own process group,
    /// writes its cgroup files and watches for its exit.
    pub(crate) fn start(self: &Arc<Self>, reference: &str) -> Result<(), StartError> {
        let mut state = self.lock();
        let mode = state.behaviour.limits;
        let index = state.find(reference).map_err(StartError::NoSuch)?;
        let container = &mut state.containers[index];
        if container.phase == Phase::Running {
            return Err(StartError::AlreadyRunning);
        }
        let image = self.images.get(&container.image_hex).ok_or_else(|| {
            StartError::Refused(format!("No such image: {}", container.image_ref))
        })?;
        if let Some(missing) = container
            .mounts
            .iter()
            .filter(|m| m["Type"] == "bind")
            .filter_map(|m| m["Source"].as_str())
            .find(|source| !Path::new(source).exists())
        {
            return Err(StartError::Refused(format!(
                "invalid mount config for type \"bind\": bind source path does not exist: {missing}"
            )));
        }
        let mut args: Vec<String> = match container.config.get("Cmd").and_then(Value::as_array) {
            Some(cmd) => cmd
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            None => image.args.clone(),
        };
        args.extend(container.sources.args());
        let open = |name: &str| {
            File::options()
                .create(true)
                .append(true)
                .open(container.dir.join(name))
        };
        let (stdout, stderr) = match (open("stdout"), open("stderr")) {
            (Ok(stdout), Ok(stderr)) => (stdout, stderr),
            (Err(err), _) | (_, Err(err)) => {
                return Err(StartError::Refused(format!("output files: {err}")));
            }
        };
        // A held job (issue 129): the process is the start gate, run by
        // this binary in its hold mode with the release directory the
        // create bound. The scope is written below as for any start, so the
        // runner reads it while the payload has not run.
        let held = match (
            gate_command(&container.config),
            &container.sources.release_dir,
        ) {
            (Some(command), Some(release)) => Some((command, release.clone())),
            _ => None,
        };
        let mut command = match &held {
            Some((payload, release)) => {
                let exe = std::env::current_exe()
                    .map_err(|err| StartError::Refused(format!("the engine's own path: {err}")))?;
                let mut command = tokio::process::Command::new(exe);
                command
                    .arg(HOLD_FLAG)
                    .arg(release)
                    .args(payload)
                    .args(container.sources.args());
                command
            }
            None => {
                let mut command = tokio::process::Command::new(&image.binary);
                command.args(&args);
                command
            }
        };
        command
            .env_clear()
            .envs(env_pairs(&container.config, &container.injected_env))
            .current_dir(&container.dir)
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr)
            .process_group(0)
            .kill_on_drop(false);
        let mut child = command.spawn().map_err(|err| {
            container.phase = Phase::Exited;
            container.exit_code = 127;
            container.finished_at = Some(OffsetDateTime::now_utc());
            StartError::Refused(format!(
                "failed to create task for container: exec: \"{}\": {err}",
                image.binary.display()
            ))
        })?;
        let pid = child.id().unwrap_or_default();
        let _ = std::fs::write(
            container.dir.join(PGID_FILE),
            format!("{pid}\n{}\n", image.binary.display()),
        );
        if mode != LimitsMode::Withheld {
            let scope = self
                .cgroup_root
                .join(format!("docker-{}.scope", container.id));
            if std::fs::create_dir_all(&scope).is_ok() {
                for (file, contents) in cgroup_files(&container.host_config, mode) {
                    let _ = std::fs::write(scope.join(file), contents);
                }
            }
        }
        let (exited_tx, exited_rx) = watch::channel(false);
        container.run += 1;
        container.phase = Phase::Running;
        container.pid = Some(pid);
        container.exit_code = 0;
        container.started_at = Some(OffsetDateTime::now_utc());
        container.finished_at = None;
        container.exited = Some(exited_rx);
        let (id, run) = (container.id.clone(), container.run);
        drop(state);
        let engine = Arc::clone(self);
        tokio::spawn(async move {
            let code = child.wait().await.map_or(255, exit_code);
            engine.reaped(&id, run, pid, code);
            let _ = exited_tx.send(true);
        });
        Ok(())
    }

    /// Records that run `run` of container `id` ended with `code`: the
    /// rest of its process group is killed (a container ends with its first
    /// process), its cgroup directory and group record go.
    fn reaped(&self, id: &str, run: u64, pgid: u32, code: i64) {
        signal_group(pgid, Signal::KILL);
        let mut state = self.lock();
        let Some(container) = state.containers.iter_mut().find(|c| c.id == id) else {
            remove_scope(&self.cgroup_root, id);
            return;
        };
        if container.run != run {
            return;
        }
        container.phase = Phase::Exited;
        container.pid = None;
        container.exit_code = code;
        container.finished_at = Some(OffsetDateTime::now_utc());
        let _ = std::fs::remove_file(container.dir.join(PGID_FILE));
        remove_scope(&self.cgroup_root, id);
    }

    /// The process group and exit watch of running container `index`.
    fn running(state: &State, index: usize) -> Option<(u32, watch::Receiver<bool>)> {
        let container = &state.containers[index];
        if container.phase != Phase::Running {
            return None;
        }
        Some((container.pid?, container.exited.clone()?))
    }

    /// Stops container `reference`: `signal` (SIGTERM by default) to its
    /// group, then SIGKILL after `grace`. `Ok(false)` if it was not
    /// running (304).
    pub(crate) async fn stop(
        &self,
        reference: &str,
        signal: Option<Signal>,
        grace: Option<Duration>,
    ) -> Result<bool, ActError> {
        let running = {
            let state = self.lock();
            let index = state.find(reference).map_err(ActError::NoSuch)?;
            Self::running(&state, index)
        };
        let Some((pgid, mut exited)) = running else {
            return Ok(false);
        };
        signal_group(pgid, signal.unwrap_or(Signal::TERM));
        let grace = grace.unwrap_or(Duration::from_secs(10));
        if tokio::time::timeout(grace, exited.wait_for(|done| *done))
            .await
            .is_err()
        {
            signal_group(pgid, Signal::KILL);
            let _ = tokio::time::timeout(REAP_WAIT, exited.wait_for(|done| *done)).await;
        }
        Ok(true)
    }

    /// Sends `signal` to container `reference`'s group; after SIGKILL,
    /// waits for the exit.
    pub(crate) async fn kill(&self, reference: &str, signal: Signal) -> Result<(), ActError> {
        let running = {
            let state = self.lock();
            let index = state.find(reference).map_err(ActError::NoSuch)?;
            Self::running(&state, index)
                .ok_or_else(|| ActError::NotRunning(state.containers[index].id.clone()))?
        };
        let (pgid, mut exited) = running;
        signal_group(pgid, signal);
        if signal == Signal::KILL {
            let _ = tokio::time::timeout(REAP_WAIT, exited.wait_for(|done| *done)).await;
        }
        Ok(())
    }

    /// Removes container `reference`; a running one only with `force`
    /// (which kills it first). Its output files are kept.
    pub(crate) async fn remove(&self, reference: &str, force: Force) -> Result<(), ActError> {
        let (id, running) = {
            let state = self.lock();
            let index = state.find(reference).map_err(ActError::NoSuch)?;
            (
                state.containers[index].id.clone(),
                Self::running(&state, index),
            )
        };
        if let Some((pgid, mut exited)) = running {
            if force == Force::No {
                return Err(ActError::Running(id));
            }
            signal_group(pgid, Signal::KILL);
            let _ = tokio::time::timeout(REAP_WAIT, exited.wait_for(|done| *done)).await;
        }
        let mut state = self.lock();
        state.containers.retain(|c| c.id != id);
        drop(state);
        remove_scope(&self.cgroup_root, &id);
        Ok(())
    }

    /// A daemon restart: every held request is aborted, every running
    /// container's group is killed and it is left `exited` with 137, as a
    /// tenant daemon restart with `live-restore` off leaves job containers.
    /// Returns the IDs of the containers it ended.
    pub(crate) async fn daemon_restart(&self) -> Vec<String> {
        self.release(None, Release::Abort);
        let running: Vec<(String, u32, watch::Receiver<bool>)> = {
            let state = self.lock();
            (0..state.containers.len())
                .filter_map(|index| {
                    let (pgid, exited) = Self::running(&state, index)?;
                    Some((state.containers[index].id.clone(), pgid, exited))
                })
                .collect()
        };
        for (_, pgid, _) in &running {
            signal_group(*pgid, Signal::KILL);
        }
        let mut ended = Vec::new();
        for (id, _, mut exited) in running {
            let _ = tokio::time::timeout(REAP_WAIT, exited.wait_for(|done| *done)).await;
            ended.push(id);
        }
        ended
    }

    /// Kills every running container's process group at once, for the
    /// engine's own exit.
    pub(crate) fn kill_all(&self) {
        self.release(None, Release::Abort);
        let state = self.lock();
        for container in &state.containers {
            if let (Phase::Running, Some(pgid)) = (container.phase, container.pid) {
                signal_group(pgid, Signal::KILL);
                let _ = std::fs::remove_file(container.dir.join(PGID_FILE));
            }
        }
    }

    /// Replaces the behaviour switches.
    pub(crate) fn set_behaviour(&self, behaviour: Behaviour) {
        self.lock().behaviour = behaviour;
    }

    /// The behaviour switches.
    pub(crate) fn behaviour(&self) -> Behaviour {
        self.lock().behaviour.clone()
    }

    /// The engine's view of every container, for tests.
    pub(crate) fn container_views(&self) -> Value {
        let state = self.lock();
        Value::Array(
            state
                .containers
                .iter()
                .map(|c| {
                    json!({
                        "id": c.id,
                        "name": c.name,
                        "image": format!("sha256:{}", c.image_hex),
                        "state": c.phase.as_str(),
                        "pid": c.pid,
                        "exit_code": c.exit_code,
                        "labels": c.labels,
                        "lease_dir": c.sources.lease_dir,
                        "workspace_dir": c.sources.workspace_dir,
                        "egress_dir": c.sources.egress_dir,
                        "report": c.sources.report,
                        "injected_env": c.injected_env,
                        "dir": c.dir,
                        "stdout": c.dir.join("stdout"),
                        "stderr": c.dir.join("stderr"),
                    })
                })
                .collect(),
        )
    }
}

/// Removes the cgroup directory of container `id`, files first.
fn remove_scope(cgroup_root: &Path, id: &str) {
    let scope = cgroup_root.join(format!("docker-{id}.scope"));
    let _ = std::fs::remove_dir_all(scope);
}

/// The status line of a container, as `docker ps` shows it.
pub(crate) fn status_text(container: &Container, now: OffsetDateTime) -> String {
    let since = |at: Option<OffsetDateTime>| at.map_or(0, |at| (now - at).whole_seconds().max(0));
    match container.phase {
        Phase::Created => "Created".to_owned(),
        Phase::Running => format!("Up {} seconds", since(container.started_at)),
        Phase::Exited => format!(
            "Exited ({}) {} seconds ago",
            container.exit_code,
            since(container.finished_at)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn e3b_15_cgroup_files_follow_the_create_request_as_the_daemon_derives_them() {
        let host = json!({
            "NanoCpus": 1_500_000_000_i64,
            "Memory": 536_870_912_i64,
            "MemorySwap": 536_870_912_i64,
            "PidsLimit": 128,
        });
        let files: BTreeMap<_, _> = cgroup_files(&host, LimitsMode::Applied)
            .into_iter()
            .collect();
        assert_eq!(files["cpu.max"], "150000 100000\n", "cpu.max");
        assert_eq!(files["memory.max"], "536870912\n", "memory.max");
        assert_eq!(files["memory.swap.max"], "0\n", "memory.swap.max");
        assert_eq!(files["pids.max"], "128\n", "pids.max");
    }

    #[test]
    fn e3b_15_an_unset_memory_swap_allows_as_much_swap_as_memory() {
        let host = json!({ "Memory": 1024 });
        let files: BTreeMap<_, _> = cgroup_files(&host, LimitsMode::Applied)
            .into_iter()
            .collect();
        assert_eq!(files["memory.swap.max"], "1024\n", "swap equal to memory");
        assert_eq!(files["cpu.max"], "max 100000\n", "no CPU limit");
        assert_eq!(files["pids.max"], "max\n", "no pids limit");
    }

    #[test]
    fn e3b_15_unlimited_mode_ignores_the_request() {
        let host = json!({ "NanoCpus": 1_000_000_000_i64, "Memory": 1024, "MemorySwap": 1024, "PidsLimit": 5 });
        for (file, contents) in cgroup_files(&host, LimitsMode::Unlimited) {
            assert!(
                contents.starts_with("max"),
                "{file} is unlimited: {contents}"
            );
        }
    }

    #[test]
    fn e3b_30_a_recorded_create_never_holds_the_lease_secret() {
        let body = json!({ "Env": ["STRATUM_LEASE_SECRET=canary-0123", "STRATUM_PERIOD=4"] });
        let recorded = redact(&body);
        assert_eq!(
            recorded["Env"],
            json!(["STRATUM_LEASE_SECRET=<redacted>", "STRATUM_PERIOD=4"]),
            "only the secret's value is replaced"
        );
        assert!(!recorded.to_string().contains("canary-0123"), "no secret");
    }

    #[test]
    fn e3b_29_bind_sources_become_arguments_in_a_fixed_order() {
        let mut sources = BindSources::default();
        assert!(sources.args().is_empty(), "no bind, no argument");
        // Noted out of order, and one target nobody is told about.
        sources.note(REPORT_TARGET, "/r/slot0.json");
        sources.note("/data", "/elsewhere");
        sources.note(WORKSPACE_TARGET, "/w/slot0");
        assert_eq!(
            sources.args(),
            ["--workspace-dir", "/w/slot0", "--report", "/r/slot0.json"],
            "a wipe container's two binds"
        );
        sources.note(LEASE_TARGET, "/l/0123");
        assert_eq!(
            sources.args(),
            [
                "--lease-dir",
                "/l/0123",
                "--workspace-dir",
                "/w/slot0",
                "--report",
                "/r/slot0.json"
            ],
            "the lease directory stays first"
        );
    }

    #[test]
    fn a_slots_member_directories_become_arguments_after_the_report() {
        let mut sources = BindSources::default();
        // Noted out of order; the cache is not mounted.
        sources.note("/run/stratum-wipe/member/member-skills", "/s/slot0");
        sources.note(REPORT_TARGET, "/r/slot0.json");
        sources.note("/run/stratum-wipe/member/auth", "/a/slot0");
        sources.note(WORKSPACE_TARGET, "/w/slot0");
        sources.note("/run/stratum-wipe/member/other", "/elsewhere");
        assert_eq!(
            sources.args(),
            [
                "--workspace-dir",
                "/w/slot0",
                "--report",
                "/r/slot0.json",
                "--auth-dir",
                "/a/slot0",
                "--member-skills-dir",
                "/s/slot0"
            ],
            "each mounted member directory under its own flag, in a fixed order"
        );
    }

    #[test]
    fn e3b_29_an_injection_that_could_never_apply_is_refused() {
        let injection = |name: &str, env: &[&str]| Injection {
            name_contains: name.to_owned(),
            env: env.iter().map(|entry| (*entry).to_owned()).collect(),
        };
        assert_eq!(injection("-wipe-", &["A=1", "B="]).problem(), None, "valid");
        assert!(injection("", &["A=1"]).problem().is_some(), "no name part");
        assert!(injection("-wipe-", &[]).problem().is_some(), "no entry");
        assert!(injection("-wipe-", &["A"]).problem().is_some(), "no value");
        assert!(injection("-wipe-", &["=1"]).problem().is_some(), "no name");
    }

    #[test]
    fn e3b_29_injected_environment_follows_the_creates_own_and_wins() {
        let config = json!({ "Env": ["A=1", "B=2"] });
        let config = config.as_object().expect("an object");
        let pairs = env_pairs(config, &["B=3".to_owned(), "C=x=y".to_owned()]);
        let expected: Vec<(String, String)> = [("A", "1"), ("B", "2"), ("B", "3"), ("C", "x=y")]
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect();
        // `Command::envs` keeps the last value given for a name.
        assert_eq!(pairs, expected, "the injected entries come last");
    }

    #[test]
    fn a_signal_exit_is_reported_as_128_plus_the_signal() {
        assert_eq!(exit_code(ExitStatus::from_raw(9)), 137, "SIGKILL");
        assert_eq!(exit_code(ExitStatus::from_raw(15)), 143, "SIGTERM");
        assert_eq!(exit_code(ExitStatus::from_raw(3 << 8)), 3, "exit 3");
    }
}
