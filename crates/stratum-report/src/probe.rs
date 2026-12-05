//! The test probe's probes. Each returns one JSON outcome, `{"probe":
//! <name>, …}`, which the binary prints on one line and, in plan mode,
//! also writes into the owner's pod (a job container's standard output is
//! not kept on the real tenant daemon: logging is off).

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use stratum_node_sdk::client::{JobError, LeaseClient};
use stratum_node_sdk::env::JobEnvironment;
use stratum_node_sdk::http::{Method, Request};
use stratum_node_sdk::stratum_node_core::DidNostr;
use stratum_node_sdk::stratum_work_wire::lease::LeaseSecret;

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
