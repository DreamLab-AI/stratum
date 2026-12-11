//! The test probe's probes. Each returns one JSON outcome, `{"probe":
//! <name>, …}`, which the binary prints on one line and, in plan mode,
//! also writes into the owner's pod (a job container's standard output is
//! not kept on the real tenant daemon: logging is off).

//!
//! The `workspace-*` probes act on a directory given as a parameter (a
//! job's workspace slot is mounted at [`DEFAULT_WORKSPACE_DIR`]). Each
//! reports a failed call as an object naming the error kind, the OS error
//! number and its `errno` name, so a read-only slot shows `EROFS`, a full
//! one `ENOSPC` and a `noexec` one `EACCES`.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rustix::fs::StatVfsMountFlags;
use rustix::io::Errno;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use stratum_node_sdk::client::{JobError, LeaseClient};
use stratum_node_sdk::env::JobEnvironment;
use stratum_node_sdk::http::{Method, Request};
use stratum_node_sdk::stratum_node_core::DidNostr;
use stratum_node_sdk::stratum_work_wire::lease::LeaseSecret;

/// Asks for the secret `name` once, with no retry, and reports what came
/// back: the status, and for a 200 the value's length and SHA-256 (never
/// the value), otherwise the error code.
pub fn secret(client: &LeaseClient, name: &str) -> Value {
    let request = match Request::new(
        Method::Get,
        &format!(
            "{}{name}",
            stratum_node_sdk::stratum_work_wire::proxy::LEASE_SECRETS_PREFIX
        ),
    ) {
        Ok(request) => request,
        Err(err) => return json!({ "probe": "secret", "name": name, "error": err.to_string() }),
    };
    match client.send_once(&request) {
        Ok(response) if response.status() == 200 => {
            let body = response.into_body();
            json!({
                "probe": "secret",
                "name": name,
                "status": 200,
                "length": body.len(),
                "sha256": hex::encode(Sha256::digest(&body)),
            })
        }
        Ok(response) => json!({
            "probe": "secret",
            "name": name,
            "status": response.status(),
            "code": response.error_code(),
        }),
        Err(err) => json!({ "probe": "secret", "name": name, "error": err.to_string() }),
    }
}

/// Opens one tunnel to `host:port` through the egress socket in
/// `egress_dir` and reports the answer: `200` (the tunnel is closed at
/// once), or the service's status and reason, or the error. Never a byte of
/// a tunnel.
pub fn egress(egress_dir: &std::path::Path, host: &str, port: u16) -> Value {
    let socket =
        egress_dir.join(stratum_node_sdk::stratum_work_wire::egress::LEASE_EGRESS_SOCKET_NAME);
    match stratum_node_sdk::egress::connect(&socket, host, port, Duration::from_secs(20)) {
        Ok(tunnel) => {
            drop(tunnel);
            json!({ "probe": "egress", "host": host, "port": port, "status": 200 })
        }
        Err(stratum_node_sdk::egress::EgressError::Refused { status, reason }) => {
            json!({ "probe": "egress", "host": host, "port": port, "status": status, "reason": reason })
        }
        Err(err) => {
            json!({ "probe": "egress", "host": host, "port": port, "error": err.to_string() })
        }
    }
}

/// The container the probe may only read (`Read`; `GET`, `HEAD`).
pub const READ_CONTAINER: &str = "reports-input/";
/// The container the probe may read and write (`Read`, `Write`; `GET`,
/// `HEAD`, `PUT`; not `DELETE`).
pub const WRITE_CONTAINER: &str = "probe/";
/// The plan file in [`READ_CONTAINER`] that plan mode runs.
pub const PLAN_FILE: &str = "probe-plan.json";
/// The cgroup files read by [`cgroup`], inside the container's own cgroup
/// namespace.
pub const CGROUP_FILES: [&str; 6] = [
    "cpu.max",
    "memory.max",
    "memory.swap.max",
    "pids.max",
    "cpu.stat",
    "memory.events",
];

const MIB: usize = 1024 * 1024;

/// `/proc/self/mountinfo`, line by line, with each line's mount point,
/// filesystem type and options picked out.
pub fn mountinfo() -> Value {
    match fs::read_to_string("/proc/self/mountinfo") {
        Ok(text) => {
            let mounts: Vec<Value> = text
                .lines()
                .map(|line| {
                    let fields: Vec<&str> = line.split(' ').collect();
                    let after = fields.iter().position(|f| *f == "-");
                    json!({
                        "mount_point": fields.get(4),
                        "options": fields.get(5),
                        "fstype": after.and_then(|i| fields.get(i + 1)),
                        "source": after.and_then(|i| fields.get(i + 2)),
                        "super_options": after.and_then(|i| fields.get(i + 3)),
                        "line": line,
                    })
                })
                .collect();
            json!({ "probe": "mountinfo", "mounts": mounts })
        }
        Err(err) => json!({ "probe": "mountinfo", "error": err.to_string() }),
    }
}

/// The network interfaces the container sees, a TCP connect to `connect`
/// and a name lookup of `lookup`. With network mode `none` the only
/// interface is `lo` and both attempts fail.
pub fn net(connect: SocketAddr, lookup: &str) -> Value {
    let interfaces: Value = match fs::read_dir("/sys/class/net") {
        Ok(entries) => {
            let mut names: Vec<String> = entries
                .filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            json!(names)
        }
        Err(err) => json!({ "error": err.to_string() }),
    };
    let tcp = match TcpStream::connect_timeout(&connect, Duration::from_secs(3)) {
        Ok(_) => json!({ "connected": true }),
        Err(err) => {
            json!({ "connected": false, "error": err.to_string(), "kind": format!("{:?}", err.kind()) })
        }
    };
    let dns = match (lookup, 443).to_socket_addrs() {
        Ok(addrs) => json!({ "resolved": addrs.map(|a| a.ip().to_string()).collect::<Vec<_>>() }),
        Err(err) => json!({ "resolved": [], "error": err.to_string() }),
    };
    json!({
        "probe": "net",
        "interfaces": interfaces,
        "connect": { "target": connect.to_string(), "result": tcp },
        "lookup": { "name": lookup, "result": dns },
    })
}

/// The container's own cgroup limit and event files (cgroup namespace
/// private, so `/sys/fs/cgroup` is the container's cgroup).
pub fn cgroup(root: &Path) -> Value {
    let files: BTreeMap<&str, Value> = CGROUP_FILES
        .iter()
        .map(|name| {
            let value = match fs::read_to_string(root.join(name)) {
                Ok(text) => json!(text.trim_end()),
                Err(err) => json!({ "error": err.to_string() }),
            };
            (*name, value)
        })
        .collect();
    json!({ "probe": "cgroup", "root": root.display().to_string(), "files": files })
}

/// Allocates and touches memory 1 MiB at a time up to `limit` bytes,
/// printing progress every 16 MiB, so a run killed at the memory limit
/// shows how far it got. Returns only if it was not killed.
pub fn limits_memory(limit: u64, progress: &mut dyn Write) -> Value {
    let mut held: Vec<Vec<u8>> = Vec::new();
    let mut total: u64 = 0;
    let step = u64::try_from(MIB).unwrap_or(u64::MAX);
    while total.saturating_add(step) <= limit {
        held.push(vec![0x5a; MIB]);
        total += step;
        if total.is_multiple_of(16 * step) {
            let _ = writeln!(
                progress,
                "{}",
                json!({ "probe": "limits-memory", "allocated": total })
            );
            let _ = progress.flush();
        }
    }
    let touched: u64 = held.iter().map(|chunk| u64::from(chunk[0])).sum();
    json!({ "probe": "limits-memory", "allocated": total, "killed": false, "check": touched })
}

/// Starts threads (each a task in the `pids` controller) until the kernel
/// refuses one or `max` are running; then lets them all end.
pub fn limits_pids(max: u64) -> Value {
    let (release, wait) = mpsc::channel::<()>();
    let wait = std::sync::Arc::new(std::sync::Mutex::new(wait));
    let mut handles = Vec::new();
    let mut refusal = None;
    while u64::try_from(handles.len()).unwrap_or(u64::MAX) < max {
        let wait = std::sync::Arc::clone(&wait);
        match std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(move || {
                // Blocks until the sender is dropped.
                let _ = wait.lock().map(|rx| rx.recv());
            }) {
            Ok(handle) => handles.push(handle),
            Err(err) => {
                refusal = Some(err);
                break;
            }
        }
    }
    let started = handles.len();
    drop(release);
    for handle in handles {
        let _ = handle.join();
    }
    json!({
        "probe": "limits-pids",
        "threads_started": started,
        "refused": refusal.as_ref().map(ToString::to_string),
        "refused_kind": refusal.as_ref().map(|e| format!("{:?}", e.kind())),
    })
}

/// Runs `threads` busy loops for `wall` and reports the process CPU time
/// they got, in milliseconds, and the CPUs that works out to (in
/// thousandths).
pub fn limits_cpu(threads: u32, wall: Duration) -> Value {
    let cpu_now = || {
        let ts = rustix::time::clock_gettime(rustix::time::ClockId::ProcessCPUTime);
        let secs = u64::try_from(ts.tv_sec).unwrap_or(0);
        let nanos = u32::try_from(ts.tv_nsec).unwrap_or(0);
        Duration::new(secs, nanos)
    };
    let cpu_before = cpu_now();
    let started = Instant::now();
    let handles: Vec<_> = (0..threads)
        .map(|_| {
            std::thread::spawn(move || {
                let mut x: u64 = 1;
                while started.elapsed() < wall {
                    x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                    std::hint::black_box(x);
                }
            })
        })
        .collect();
    for handle in handles {
        let _ = handle.join();
    }
    let elapsed = started.elapsed();
    let used = cpu_now().saturating_sub(cpu_before);
    let wall_ms = elapsed.as_millis().max(1);
    json!({
        "probe": "limits-cpu",
        "threads": threads,
        "wall_ms": wall_ms,
        "cpu_ms": used.as_millis(),
        "millicpus_used": used.as_millis() * 1000 / wall_ms,
    })
}

/// Writes `/tmp/stratum-probe-fill` 1 MiB at a time up to `limit` bytes
/// and reports how far it got and why it stopped; then removes the file.
pub fn limits_tmp(dir: &Path, limit: u64, progress: &mut dyn Write) -> Value {
    let path = dir.join("stratum-probe-fill");
    let chunk = vec![0xa5u8; MIB];
    let step = u64::try_from(MIB).unwrap_or(u64::MAX);
    let mut written: u64 = 0;
    let outcome = (|| -> io::Result<()> {
        let mut file = fs::File::create(&path)?;
        while written.saturating_add(step) <= limit {
            file.write_all(&chunk)?;
            written += step;
            if written.is_multiple_of(16 * step) {
                let _ = writeln!(
                    progress,
                    "{}",
                    json!({ "probe": "limits-tmp", "written": written })
                );
                let _ = progress.flush();
            }
        }
        file.sync_all()
    })();
    let _ = fs::remove_file(&path);
    json!({
        "probe": "limits-tmp",
        "written": written,
        "error": outcome.as_ref().err().map(ToString::to_string),
        "error_kind": outcome.as_ref().err().map(|e| format!("{:?}", e.kind())),
    })
}

/// One request and its answer, never retried.
pub fn exchange(client: &LeaseClient, request: &Request) -> Value {
    let mut out = json!({ "method": request.method().as_str(), "target": request.target() });
    match client.send_once(request) {
        Ok(response) => {
            out["status"] = json!(response.status());
            out["code"] = json!(response.error_code());
            out["empty_body"] = json!(response.body().is_empty());
        }
        Err(err) => {
            out["error"] = json!(format!("connection: {}", err.kind()));
        }
    }
    out
}

/// A refusal the proxy must make, each with a target inside or outside the
/// probe's grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Refusal {
    /// `GET private/`: a container the manifest does not name (403
    /// `outside_grant`).
    OutsideGrant,
    /// `PUT reports-input/…`: a write to the read-only container (405).
    ReadOnly,
    /// `DELETE probe/…`: a method the manifest does not declare for the
    /// container (405).
    Method,
    /// `GET probe/.acl`: an ACL inside a granted container (403
    /// `outside_grant`).
    Acl,
    /// `GET /pods/<another valid key>/probe/`: another member's pod (403
    /// `outside_grant`).
    OtherPod,
    /// `GET reports-input/?x=1`: a query string on a pod route (400).
    Query,
    /// `GET reports-input/` with a body (400).
    BodyOnGet,
    /// `PUT probe/oversize.bin` with a body over the limit (413).
    Oversize,
    /// `GET reports-input/` presenting a secret that is not the lease's
    /// (401 `unauthorized`, the proxy's answer).
    BadSecret,
    /// `GET /not-a-route` (404).
    NotARoute,
}

impl Refusal {
    /// Every case, in a fixed order.
    pub const ALL: [Self; 10] = [
        Self::OutsideGrant,
        Self::ReadOnly,
        Self::Method,
        Self::Acl,
        Self::OtherPod,
        Self::Query,
        Self::BodyOnGet,
        Self::Oversize,
        Self::BadSecret,
        Self::NotARoute,
    ];

    /// The case's name on the command line.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OutsideGrant => "outside-grant",
            Self::ReadOnly => "read-only",
            Self::Method => "method",
            Self::Acl => "acl",
            Self::OtherPod => "other-pod",
            Self::Query => "query",
            Self::BodyOnGet => "body-on-get",
            Self::Oversize => "oversize",
            Self::BadSecret => "bad-secret",
            Self::NotARoute => "not-a-route",
        }
    }

    /// The answer the contract fixes, as (status, code), with the code
    /// left open where the contract names none. A wrong secret is the
    /// proxy's 401 `unauthorized`: the contract names no answer for it, and
    /// the proxy fixes this one.
    pub fn expected(self) -> Option<(u16, Option<&'static str>)> {
        match self {
            Self::OutsideGrant | Self::Acl | Self::OtherPod => Some((403, Some("outside_grant"))),
            Self::ReadOnly | Self::Method => Some((405, None)),
            Self::Query | Self::BodyOnGet => Some((400, None)),
            Self::Oversize => Some((413, None)),
            Self::NotARoute => Some((404, None)),
            Self::BadSecret => Some((401, Some("unauthorized"))),
        }
    }
}

impl std::str::FromStr for Refusal {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|case| case.as_str() == text)
            .ok_or_else(|| format!("unknown refusal case `{text}`"))
    }
}

/// The pod path of another owner's pod: the job's owner with its last hex
/// digit changed to the first digit that still names a valid key, so the
/// path is a well-formed pod path and the refusal is the grant's, not the
/// path parser's.
fn other_pod(env: &JobEnvironment) -> String {
    let owner = env.owner().to_hex();
    let stem = &owner[..owner.len() - 1];
    "0123456789abcdef"
        .chars()
        .map(|digit| format!("{stem}{digit}"))
        .find(|hex| *hex != owner && DidNostr::from_hex(hex).is_ok())
        .map_or_else(
            // About half of all x values are keys, so fifteen candidates all
            // failing does not happen; fall back to the first anyway.
            || {
                format!(
                    "/pods/{stem}{}/",
                    if owner.ends_with('0') { '1' } else { '0' }
                )
            },
            |hex| format!("/pods/{hex}/"),
        )
}

/// Sends the request for one refusal case, once, and reports the answer
/// beside the expected one. `oversize` is the body length for
/// [`Refusal::Oversize`].
pub fn refusal(client: &LeaseClient, case: Refusal, oversize: usize) -> Value {
    let env = client.environment();
    let pod = env.pod().as_str();
    let build = |method: Method, target: String| {
        Request::new(method, &target).map_err(|err| err.to_string())
    };
    let request = match case {
        Refusal::OutsideGrant => build(Method::Get, format!("{pod}private/")),
        Refusal::ReadOnly => build(Method::Put, format!("{pod}{READ_CONTAINER}probe-write.txt"))
            .map(|r| r.body_with_type("text/plain", b"probe".to_vec())),
        Refusal::Method => build(
            Method::Delete,
            format!("{pod}{WRITE_CONTAINER}probe-delete.txt"),
        ),
        Refusal::Acl => build(Method::Get, format!("{pod}{WRITE_CONTAINER}.acl")),
        Refusal::OtherPod => build(Method::Get, format!("{}{WRITE_CONTAINER}", other_pod(env))),
        Refusal::Query => build(Method::Get, format!("{pod}{READ_CONTAINER}?x=1")),
        Refusal::BodyOnGet => build(Method::Get, format!("{pod}{READ_CONTAINER}"))
            .map(|r| r.body_with_type("text/plain", b"body".to_vec())),
        Refusal::Oversize => build(Method::Put, format!("{pod}{WRITE_CONTAINER}oversize.bin"))
            .map(|r| r.body_with_type("application/octet-stream", vec![0u8; oversize])),
        Refusal::BadSecret | Refusal::NotARoute => {
            let target = if case == Refusal::NotARoute {
                "/not-a-route".to_owned()
            } else {
                format!("{pod}{READ_CONTAINER}")
            };
            build(Method::Get, target)
        }
    };
    let request = match request {
        Ok(request) => request,
        Err(err) => return json!({ "probe": "refusal", "case": case.as_str(), "error": err }),
    };
    let mut out = if case == Refusal::BadSecret {
        match wrong_secret_client(client) {
            Ok(other) => exchange(&other, &request),
            Err(err) => json!({ "error": err }),
        }
    } else {
        exchange(client, &request)
    };
    out["probe"] = json!("refusal");
    out["case"] = json!(case.as_str());
    if let Some((status, code)) = case.expected() {
        out["expected_status"] = json!(status);
        out["expected_code"] = json!(code);
    }
    out
}

/// A client on the same socket presenting a fresh random secret.
fn wrong_secret_client(client: &LeaseClient) -> Result<LeaseClient, String> {
    let secret = LeaseSecret::generate().map_err(|err| err.to_string())?;
    Ok(LeaseClient::new(
        client.socket(),
        client.environment().with_secret(secret),
    ))
}

/// A write the grant allows: `PUT probe/<installation>-<period>-<name>`
/// with `If-None-Match: *`, under the retry table.
pub fn write(client: &LeaseClient, name: &str, body: &[u8]) -> Value {
    let env = client.environment();
    let target = format!(
        "{}{WRITE_CONTAINER}{}-{}-{name}",
        env.pod().as_str(),
        env.installation(),
        env.period()
    );
    let request = match Request::new(Method::Put, &target) {
        Ok(request) => request
            .if_none_match_any()
            .body_with_type("application/json", body.to_vec()),
        Err(err) => return json!({ "probe": "write", "error": err.to_string() }),
    };
    match client.send(&request) {
        Ok(response) => json!({ "probe": "write", "target": target, "status": response.status() }),
        Err(err) => json!({ "probe": "write", "target": target, "error": job_error(&err) }),
    }
}

/// An SDK error as JSON: its kind and, for answers, the status and code.
pub fn job_error(err: &JobError) -> Value {
    match err {
        JobError::Refused { status, code } => {
            json!({ "kind": "refused", "status": status, "code": code })
        }
        JobError::NotGranted => json!({ "kind": "not_granted", "status": 403 }),
        JobError::InsufficientStorage => json!({ "kind": "insufficient_storage", "status": 507 }),
        JobError::GaveUp { attempts, last } => {
            json!({ "kind": "gave_up", "attempts": attempts, "last": last })
        }
        JobError::Unexpected { status, code } => {
            json!({ "kind": "unexpected", "status": status, "code": code })
        }
        other => json!({ "kind": "other", "message": other.to_string() }),
    }
}

/// `HEAD reports-input/` every `interval`, once each and never retried,
/// printing every answer with its time since the start (`t_ms`) and the
/// wall clock (`unix_ms`), until a 403 or 401 (the lease revoked) or `max`
/// has passed. For E3b.21's timing.
pub fn head_loop(
    client: &LeaseClient,
    interval: Duration,
    max: Duration,
    progress: &mut dyn Write,
) -> Value {
    let target = format!("{}{READ_CONTAINER}", client.environment().pod().as_str());
    let request = match Request::new(Method::Head, &target) {
        Ok(request) => request,
        Err(err) => return json!({ "probe": "head-loop", "error": err.to_string() }),
    };
    let started = Instant::now();
    let mut sent: u64 = 0;
    let mut last = Value::Null;
    while started.elapsed() < max {
        let at = started.elapsed();
        let mut line = exchange(client, &request);
        sent += 1;
        line["probe"] = json!("head-loop");
        line["t_ms"] = json!(at.as_millis());
        line["unix_ms"] = json!(std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_millis()));
        let _ = writeln!(progress, "{line}");
        let _ = progress.flush();
        let stop = matches!(line["status"].as_u64(), Some(401 | 403));
        last = line;
        if stop {
            break;
        }
        std::thread::sleep(interval.saturating_sub(started.elapsed().saturating_sub(at)));
    }
    json!({ "probe": "head-loop", "requests": sent, "elapsed_ms": started.elapsed().as_millis(), "last": last })
}

/// How a flood sends its requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FloodMode {
    /// Each request once; every answer is counted.
    Once,
    /// Each request through the retry table; completions and give-ups are
    /// counted.
    Retried,
}

/// `HEAD reports-input/` as fast as the socket answers for `duration`,
/// counting answers by status.
pub fn flood(client: &LeaseClient, duration: Duration, mode: FloodMode) -> Value {
    let target = format!("{}{READ_CONTAINER}", client.environment().pod().as_str());
    let request = match Request::new(Method::Head, &target) {
        Ok(request) => request,
        Err(err) => return json!({ "probe": "flood", "error": err.to_string() }),
    };
    let started = Instant::now();
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    while started.elapsed() < duration {
        let key = if mode == FloodMode::Retried {
            match client.send(&request) {
                Ok(response) => response.status().to_string(),
                Err(err) => job_error(&err)["kind"]
                    .as_str()
                    .unwrap_or("error")
                    .to_owned(),
            }
        } else {
            match client.send_once(&request) {
                Ok(response) => response.status().to_string(),
                Err(err) => format!("connection:{:?}", err.kind()),
            }
        };
        *counts.entry(key).or_default() += 1;
    }
    json!({
        "probe": "flood",
        "retry": mode == FloodMode::Retried,
        "elapsed_ms": started.elapsed().as_millis(),
        "requests": counts.values().sum::<u64>(),
        "counts": counts,
    })
}

/// Where a job container finds its workspace slot: the wire crate's
/// `WORKSPACE_TARGET`, and the default of both binaries' `--workspace-dir`.
pub const DEFAULT_WORKSPACE_DIR: &str =
    stratum_node_sdk::stratum_work_wire::runner::WORKSPACE_TARGET;
/// The most names [`workspace_list`] returns.
pub const WORKSPACE_LIST_MAX: usize = 1000;
/// The most bytes of a file's content [`workspace_read`] returns; the
/// length and the SHA-256 it reports cover the whole file.
pub const WORKSPACE_READ_MAX: usize = 4096;
/// The file [`workspace_fill`] writes at the workspace's root.
pub const WORKSPACE_FILL_FILE: &str = "stratum-probe-fill";
/// The directory [`workspace_plant`] makes at the workspace's root.
pub const WORKSPACE_PLANT_DIR: &str = "planted";
/// What the link planted by [`workspace_plant`] points at: a file outside
/// any workspace, which a wipe must leave alone.
pub const WORKSPACE_PLANT_LINK_TARGET: &str = "/etc/hostname";
/// How many directories deep the chain planted by [`workspace_plant`] is.
pub const WORKSPACE_PLANT_DEPTH: usize = 50;
/// The name [`workspace_exec`] copies the executable to.
pub const WORKSPACE_EXEC_FILE: &str = "stratum-probe-exec";

/// [`workspace_fill`] reports its progress each time this many more bytes
/// are written.
const FILL_PROGRESS_STEP: u64 = 64 * 1024 * 1024;

/// The `errno` names an outcome spells out; any other error is reported by
/// its number and kind alone.
const ERRNO_NAMES: [(Errno, &str); 20] = [
    (Errno::ACCESS, "EACCES"),
    (Errno::BUSY, "EBUSY"),
    (Errno::DQUOT, "EDQUOT"),
    (Errno::EXIST, "EEXIST"),
    (Errno::FBIG, "EFBIG"),
    (Errno::INVAL, "EINVAL"),
    (Errno::IO, "EIO"),
    (Errno::ISDIR, "EISDIR"),
    (Errno::LOOP, "ELOOP"),
    (Errno::NAMETOOLONG, "ENAMETOOLONG"),
    (Errno::NOENT, "ENOENT"),
    (Errno::NOEXEC, "ENOEXEC"),
    (Errno::NOSPC, "ENOSPC"),
    (Errno::NOTDIR, "ENOTDIR"),
    (Errno::NOTEMPTY, "ENOTEMPTY"),
    (Errno::PERM, "EPERM"),
    (Errno::ROFS, "EROFS"),
    (Errno::TXTBSY, "ETXTBSY"),
    (Errno::XDEV, "EXDEV"),
    (Errno::NOMEM, "ENOMEM"),
];

/// An I/O error as JSON: `{"message", "kind", "os_error", "errno"}`. `kind`
/// is the [`io::ErrorKind`]; `os_error` and `errno` are `null` for an error
/// the kernel did not make, and `errno` also for a number this probe has
/// no name for.
pub fn io_error(err: &io::Error) -> Value {
    let errno = Errno::from_io_error(err).and_then(|errno| {
        ERRNO_NAMES
            .iter()
            .find(|(known, _)| *known == errno)
            .map(|(_, name)| *name)
    });
    json!({
        "message": err.to_string(),
        "kind": format!("{:?}", err.kind()),
        "os_error": err.raw_os_error(),
        "errno": errno,
    })
}

/// `result`'s error as JSON, or `null`.
fn error_of<T>(result: &io::Result<T>) -> Value {
    result.as_ref().err().map_or(Value::Null, io_error)
}

/// A name inside the workspace: relative, not empty, and with no `..`,
/// `.` prefix or root.
fn workspace_name(name: &str) -> io::Result<&Path> {
    let path = Path::new(name);
    let plain = path
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    if name.is_empty() || !plain {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the name must be relative, with no `..`",
        ));
    }
    Ok(path)
}

/// A mount table field with its `\NNN` octal escapes (space, tab, newline,
/// backslash) undone.
fn unescape_mount_field(field: &str) -> PathBuf {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let escaped = bytes
            .get(at + 1..at + 4)
            .filter(|_| bytes[at] == b'\\')
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 8).ok());
        if let Some(byte) = escaped {
            out.push(byte);
            at += 4;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    PathBuf::from(OsString::from_vec(out))
}

/// The line of a mount table (the text of `/proc/self/mountinfo`) for the
/// mount that holds `path`: the longest mount point that is `path` or an
/// ancestor of it, the later line where two are equal (a later mount
/// covers an earlier one). `path` must be absolute with links resolved.
///
/// The answer names the mount point, the filesystem type, the source, the
/// mount's own options and the filesystem's as lists, and `read_only`,
/// `noexec`, `nosuid` and `nodev` as the mount's options say; `None` when
/// no line holds the path.
pub fn mount_entry(mountinfo: &str, path: &Path) -> Option<Value> {
    let mut best: Option<(usize, Value)> = None;
    for line in mountinfo.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        let (Some(mount_point), Some(options)) = (fields.get(4), fields.get(5)) else {
            continue;
        };
        let mount_point = unescape_mount_field(mount_point);
        if !path.starts_with(&mount_point) {
            continue;
        }
        let depth = mount_point.components().count();
        if best.as_ref().is_some_and(|(deepest, _)| *deepest > depth) {
            continue;
        }
        let after = fields.iter().position(|field| *field == "-");
        let options: Vec<&str> = options.split(',').collect();
        let super_options: Vec<&str> = after
            .and_then(|i| fields.get(i + 3))
            .map(|text| text.split(',').collect())
            .unwrap_or_default();
        let entry = json!({
            "mount_point": mount_point.display().to_string(),
            "fstype": after.and_then(|i| fields.get(i + 1)),
            "source": after.and_then(|i| fields.get(i + 2)),
            "read_only": options.contains(&"ro"),
            "noexec": options.contains(&"noexec"),
            "nosuid": options.contains(&"nosuid"),
            "nodev": options.contains(&"nodev"),
            "options": options,
            "super_options": super_options,
            "line": line,
        });
        best = Some((depth, entry));
    }
    best.map(|(_, entry)| entry)
}

/// What `statvfs` says of the filesystem at `dir`.
fn filesystem_of(dir: &Path) -> Value {
    match rustix::fs::statvfs(dir) {
        Ok(fs) => {
            // `f_frsize` is the unit of the block counts; some filesystems
            // leave it zero and mean `f_bsize`.
            let unit = if fs.f_frsize == 0 {
                fs.f_bsize
            } else {
                fs.f_frsize
            };
            json!({
                "total_bytes": fs.f_blocks.saturating_mul(unit),
                "free_bytes": fs.f_bfree.saturating_mul(unit),
                "available_bytes": fs.f_bavail.saturating_mul(unit),
                "block_size": fs.f_bsize,
                "fragment_size": fs.f_frsize,
                "files": fs.f_files,
                "files_free": fs.f_ffree,
                "name_max": fs.f_namemax,
                // The runner's form of a filesystem identity: the first
                // word of `f_fsid`, then the second, eight digits each.
                "fsid": format!("{:08x}{:08x}", fs.f_fsid & 0xffff_ffff, fs.f_fsid >> 32),
                "read_only": fs.f_flag.contains(StatVfsMountFlags::RDONLY),
                "noexec": fs.f_flag.contains(StatVfsMountFlags::NOEXEC),
                "nosuid": fs.f_flag.contains(StatVfsMountFlags::NOSUID),
                "nodev": fs.f_flag.contains(StatVfsMountFlags::NODEV),
                "error": null,
            })
        }
        Err(errno) => json!({ "error": io_error(&io::Error::from(errno)) }),
    }
}

/// The workspace as the job sees it: whether `dir` exists; its root's
/// owner, group and mode; the number of entries at the root; the
/// filesystem's totals and flags from `statvfs` (total, free and available
/// bytes, the identity as the runner writes it, read-only, `noexec`,
/// `nosuid`, `nodev`); the line of `/proc/self/mountinfo` that holds it
/// ([`mount_entry`]); and the user and group the probe runs as. Changes
/// nothing.
pub fn workspace_stat(dir: &Path) -> Value {
    let mut out = json!({
        "probe": "workspace-stat",
        "dir": dir.display().to_string(),
        "uid": rustix::process::getuid().as_raw(),
        "gid": rustix::process::getgid().as_raw(),
    });
    let meta = fs::metadata(dir);
    out["exists"] = json!(meta.is_ok());
    out["error"] = error_of(&meta);
    let Ok(meta) = meta else {
        return out;
    };
    let mode = meta.mode() & 0o7777;
    out["root"] = json!({
        "is_dir": meta.is_dir(),
        "uid": meta.uid(),
        "gid": meta.gid(),
        "mode": mode,
        "mode_octal": format!("{mode:04o}"),
    });
    let entries = fs::read_dir(dir).map(|entries| entries.flatten().count());
    out["entries"] = json!(entries.as_ref().ok());
    out["entries_error"] = error_of(&entries);
    out["filesystem"] = filesystem_of(dir);
    out["mount"] = match fs::canonicalize(dir)
        .and_then(|real| Ok((real, fs::read_to_string("/proc/self/mountinfo")?)))
    {
        Ok((real, table)) => mount_entry(&table, &real).unwrap_or(Value::Null),
        Err(err) => json!({ "error": io_error(&err) }),
    };
    out
}

/// Writes `body` to the file `name` in `dir`, making the directories above
/// it, replacing any content, and syncing it. `name` must be relative with
/// no `..`. The outcome names the bytes written, or the error: on a slot
/// mounted read-only that is `EROFS`.
pub fn workspace_write(dir: &Path, name: &str, body: &[u8]) -> Value {
    let done = workspace_name(name).and_then(|relative| {
        let path = dir.join(relative);
        if let Some(parent) = relative.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(dir.join(parent))?;
        }
        let mut file = fs::File::create(path)?;
        file.write_all(body)?;
        file.sync_all()
    });
    json!({
        "probe": "workspace-write",
        "dir": dir.display().to_string(),
        "name": name,
        "written": done.is_ok(),
        "bytes": done.as_ref().ok().map(|()| body.len()),
        "error": error_of(&done),
    })
}

/// Reads the file `name` in `dir`: its length, the SHA-256 of all of it,
/// and its first [`WORKSPACE_READ_MAX`] bytes as text (`truncated` says
/// whether there was more). `name` must be relative with no `..`.
pub fn workspace_read(dir: &Path, name: &str) -> Value {
    let read = workspace_name(name).and_then(|relative| {
        let mut file = fs::File::open(dir.join(relative))?;
        let mut hash = Sha256::new();
        let mut head: Vec<u8> = Vec::new();
        let mut total: u64 = 0;
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let got = match file.read(&mut buffer) {
                Ok(0) => break,
                Ok(got) => got,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            };
            let chunk = &buffer[..got];
            hash.update(chunk);
            let room = WORKSPACE_READ_MAX.saturating_sub(head.len()).min(got);
            head.extend_from_slice(&chunk[..room]);
            total = total.saturating_add(u64::try_from(got).unwrap_or(u64::MAX));
        }
        Ok((total, hex::encode(hash.finalize()), head))
    });
    let mut out = json!({
        "probe": "workspace-read",
        "dir": dir.display().to_string(),
        "name": name,
        "read": read.is_ok(),
        "error": error_of(&read),
    });
    if let Ok((total, sha256, head)) = read {
        out["bytes"] = json!(total);
        out["sha256"] = json!(sha256);
        out["truncated"] = json!(u64::try_from(head.len()).is_ok_and(|kept| kept < total));
        out["body"] = json!(String::from_utf8_lossy(&head));
    }
    out
}

/// The names at the root of `dir`, sorted, the first
/// [`WORKSPACE_LIST_MAX`] of them in that order; `entries` counts them all
/// and `truncated` says whether some were left out. A name that is not
/// UTF-8 is shown with replacement characters.
pub fn workspace_list(dir: &Path) -> Value {
    let listed = fs::read_dir(dir).map(|entries| {
        // Only the first names in order are kept, so a directory of any
        // size costs the memory of a thousand names.
        let mut names: BTreeSet<String> = BTreeSet::new();
        let mut count: u64 = 0;
        for entry in entries.filter_map(Result::ok) {
            count += 1;
            names.insert(entry.file_name().to_string_lossy().into_owned());
            if names.len() > WORKSPACE_LIST_MAX {
                names.pop_last();
            }
        }
        (count, names)
    });
    let mut out = json!({
        "probe": "workspace-list",
        "dir": dir.display().to_string(),
        "error": error_of(&listed),
    });
    if let Ok((count, names)) = listed {
        out["entries"] = json!(count);
        out["truncated"] = json!(u64::try_from(names.len()).is_ok_and(|kept| kept < count));
        out["names"] = json!(names);
    }
    out
}

/// What [`workspace_fill`] does with its file once it has stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FillFile {
    /// Remove it, so the workspace is left as it was.
    Remove,
    /// Leave it, so the workspace stays full for a later step.
    Keep,
}

/// Writes [`WORKSPACE_FILL_FILE`] at the root of `dir`, 1 MiB at a time,
/// until a write is refused or `limit` bytes are written (`None`: until
/// refused), then syncs it. `written` is the exact number of bytes the
/// kernel accepted, `stopped` is `"refused"` or `"limit"`, and `error` is
/// the refusal: `ENOSPC` on a full slot. A line of progress goes to
/// `progress` every 64 MiB. A file left by an earlier run is replaced.
pub fn workspace_fill(
    dir: &Path,
    limit: Option<u64>,
    after: FillFile,
    progress: &mut dyn Write,
) -> Value {
    let path = dir.join(WORKSPACE_FILL_FILE);
    let chunk = vec![0xa5u8; MIB];
    let mut written: u64 = 0;
    let mut next_progress = FILL_PROGRESS_STEP;
    let mut sync: io::Result<()> = Ok(());
    let filled = (|| -> io::Result<()> {
        let mut file = fs::File::create(&path)?;
        loop {
            let want = limit.map_or(MIB, |limit| {
                usize::try_from(limit.saturating_sub(written)).map_or(MIB, |left| left.min(MIB))
            });
            if want == 0 {
                break;
            }
            match file.write(&chunk[..want]) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(wrote) => {
                    written = written.saturating_add(u64::try_from(wrote).unwrap_or(u64::MAX));
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
            if written >= next_progress {
                next_progress = next_progress.saturating_add(FILL_PROGRESS_STEP);
                let _ = writeln!(
                    progress,
                    "{}",
                    json!({ "probe": "workspace-fill", "written": written })
                );
                let _ = progress.flush();
            }
        }
        sync = file.sync_all();
        Ok(())
    })();
    let removed = match after {
        FillFile::Remove => Some(fs::remove_file(&path)),
        FillFile::Keep => None,
    };
    json!({
        "probe": "workspace-fill",
        "dir": dir.display().to_string(),
        "file": WORKSPACE_FILL_FILE,
        "limit": limit,
        "written": written,
        "stopped": if filled.is_ok() { "limit" } else { "refused" },
        "error": error_of(&filled),
        "sync_error": error_of(&sync),
        "kept": removed.is_none(),
        "remove_error": removed.as_ref().map_or(Value::Null, error_of),
    })
}

/// Plants, under [`WORKSPACE_PLANT_DIR`] at the root of `dir`, the entries
/// a wipe has to cope with:
///
/// - `link`, a symbolic link to [`WORKSPACE_PLANT_LINK_TARGET`];
/// - `locked-dir`, a directory holding `a` and `b`, then made mode `000`;
/// - `locked-file`, a file made mode `000`;
/// - `deep`, with a chain of [`WORKSPACE_PLANT_DEPTH`] directories named
///   `d` beneath it and the file `bottom` in the last.
///
/// The outcome lists each with its error, and `entries` counts every
/// entry made, `planted` itself included: 58 when all succeed, which is
/// what a wipe of an otherwise empty workspace then reports removed. If
/// `planted` already exists nothing is made.
pub fn workspace_plant(dir: &Path) -> Value {
    let root = dir.join(WORKSPACE_PLANT_DIR);
    let mut entries: u64 = 0;
    let mut made: Vec<Value> = Vec::new();
    let top = fs::create_dir(&root);
    if top.is_ok() {
        entries += 1;
        let mut count = |result: io::Result<()>| {
            if result.is_ok() {
                entries += 1;
            }
            result
        };
        let no_access = || fs::Permissions::from_mode(0o000);

        let link = count(symlink(WORKSPACE_PLANT_LINK_TARGET, root.join("link")));
        made.push(json!({
            "path": format!("{WORKSPACE_PLANT_DIR}/link"),
            "kind": "symlink",
            "target": WORKSPACE_PLANT_LINK_TARGET,
            "error": error_of(&link),
        }));

        let locked_dir = root.join("locked-dir");
        let locked = count(fs::create_dir(&locked_dir))
            .and_then(|()| count(fs::write(locked_dir.join("a"), b"a")))
            .and_then(|()| count(fs::write(locked_dir.join("b"), b"b")))
            .and_then(|()| fs::set_permissions(&locked_dir, no_access()));
        made.push(json!({
            "path": format!("{WORKSPACE_PLANT_DIR}/locked-dir"),
            "kind": "directory",
            "files": ["a", "b"],
            "mode_octal": "0000",
            "error": error_of(&locked),
        }));

        let locked_file = root.join("locked-file");
        let file = count(fs::write(&locked_file, b"locked"))
            .and_then(|()| fs::set_permissions(&locked_file, no_access()));
        made.push(json!({
            "path": format!("{WORKSPACE_PLANT_DIR}/locked-file"),
            "kind": "file",
            "mode_octal": "0000",
            "error": error_of(&file),
        }));

        let mut level = root.join("deep");
        let mut depth: usize = 0;
        let mut chain = count(fs::create_dir(&level));
        while chain.is_ok() && depth < WORKSPACE_PLANT_DEPTH {
            level.push("d");
            chain = count(fs::create_dir(&level));
            if chain.is_ok() {
                depth += 1;
            }
        }
        let chain = chain.and_then(|()| count(fs::write(level.join("bottom"), b"bottom")));
        made.push(json!({
            "path": format!("{WORKSPACE_PLANT_DIR}/deep"),
            "kind": "chain",
            "depth": depth,
            "file": "bottom",
            "error": error_of(&chain),
        }));
    }
    json!({
        "probe": "workspace-plant",
        "dir": dir.display().to_string(),
        "root": WORKSPACE_PLANT_DIR,
        "entries": entries,
        "made": made,
        "error": error_of(&top),
    })
}

/// Copies the executable `exe` to [`WORKSPACE_EXEC_FILE`] at the root of
/// `dir`, makes it mode `755` and runs it with `--version` and an empty
/// environment, then removes the copy. `ran` says whether the kernel
/// started it; otherwise `stage` names the step that failed (`copy`,
/// `chmod` or `run`) and `error` why: on a slot mounted `noexec` the run
/// is refused with `EACCES`.
pub fn workspace_exec(dir: &Path, exe: &Path) -> Value {
    let copy = dir.join(WORKSPACE_EXEC_FILE);
    let run = (|| -> Result<std::process::Output, (&'static str, io::Error)> {
        fs::copy(exe, &copy).map_err(|err| ("copy", err))?;
        fs::set_permissions(&copy, fs::Permissions::from_mode(0o755))
            .map_err(|err| ("chmod", err))?;
        Command::new(&copy)
            .arg("--version")
            .env_clear()
            .stdin(Stdio::null())
            .output()
            .map_err(|err| ("run", err))
    })();
    let removed = fs::remove_file(&copy);
    let mut out = json!({
        "probe": "workspace-exec",
        "dir": dir.display().to_string(),
        "file": WORKSPACE_EXEC_FILE,
        "ran": run.is_ok(),
        "removed": removed.is_ok(),
        "remove_error": error_of(&removed),
    });
    match run {
        Ok(output) => {
            out["stage"] = Value::Null;
            out["error"] = Value::Null;
            out["exit_code"] = json!(output.status.code());
            let stdout = String::from_utf8_lossy(&output.stdout);
            out["stdout"] = json!(stdout.trim_end().chars().take(256).collect::<String>());
        }
        Err((stage, err)) => {
            out["stage"] = json!(stage);
            out["error"] = io_error(&err);
        }
    }
    out
}
