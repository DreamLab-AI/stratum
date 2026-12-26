//! E2.6 and E2.25 against the real pod server.
//!
//! The binary is named by `STRATUM_TEST_POD_SERVER`; this target fails, and
//! does not skip, when it is unset. The server is started with an emptied
//! environment and exactly the eight variables the pod launcher passes:
//! `JSS_HOST`, `JSS_PORT`, `JSS_ROOT`, `JSS_BASE_URL`,
//! `JSS_PUBLIC_BASE_URL`, `SOLID_ADMIN_KEY`, `SOLID_ALLOWED_ORIGINS` and
//! `RUST_LOG`. The node creates the admin key first, as in the deployment,
//! where the launcher waits for it.

#![expect(
    dead_code,
    reason = "shares the Step 2 harness; this target uses part of it"
)]

#[path = "../step2/common.rs"]
mod common;

use std::net::{SocketAddr, TcpListener};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::json;
use stratum_controller::PINNED_POD_VERSION;
use stratum_node_core::NostrSecretKey;

use common::{
    admin, admit, bind, operation_body, send_tcp, sign, tenant_a, wait_for_state, Req, Start,
    Volume, ORIGIN,
};

/// The real pod server, killed on drop.
struct PodServer {
    child: Child,
    addr: SocketAddr,
}

impl Drop for PodServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn binary() -> String {
    std::env::var("STRATUM_TEST_POD_SERVER").unwrap_or_else(|_| {
        panic!("STRATUM_TEST_POD_SERVER must name the solid-pod-rs-server binary; this target does not skip")
    })
}

/// The ports the pod server is given: below the kernel's ephemeral range
/// (32768 and up on Linux by default), as in the end-to-end stack. A port
/// found by binding port 0 is an ephemeral one, so between the test
/// choosing it and the server binding it the kernel may hand it to another
/// listener on port 0 or use it as an outgoing connection's source port.
/// The server then moves to a neighbouring port (review C30), and a probe
/// that only connects is answered by whoever holds the port, or by the
/// probe's own socket (a TCP self-connect).
const POD_PORTS: std::ops::Range<u16> = 20_000..32_000;

/// A loopback port in [`POD_PORTS`] that is free now, taken in turn from a
/// random starting point so that parallel tests do not pick the same one.
fn free_port() -> u16 {
    use std::sync::atomic::AtomicU16;
    use std::sync::OnceLock;
    static NEXT: OnceLock<AtomicU16> = OnceLock::new();
    let span = POD_PORTS.end - POD_PORTS.start;
    let next = NEXT.get_or_init(|| {
        let mut seed = [0u8; 2];
        getrandom::fill(&mut seed).expect("random");
        AtomicU16::new(u16::from_be_bytes(seed) % span)
    });
    for _ in 0..span {
        let port = POD_PORTS.start + next.fetch_add(1, Ordering::Relaxed) % span;
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    panic!("no free loopback port in {POD_PORTS:?}");
}

/// Whether process `pid` itself holds a listening TCP socket on
/// 127.0.0.1:`port`: a `LISTEN` row of its network namespace's table for
/// that address whose inode is one of the process's open sockets. Unlike a
/// connect, no other listener and no self-connect can satisfy it.
fn listens_on(pid: u32, port: u16) -> bool {
    let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return false;
    };
    let sockets: Vec<String> = fds
        .filter_map(Result::ok)
        .filter_map(|fd| std::fs::read_link(fd.path()).ok())
        .filter_map(|link| {
            link.to_str()
                .and_then(|l| l.strip_prefix("socket:["))
                .and_then(|l| l.strip_suffix(']'))
                .map(str::to_owned)
        })
        .collect();
    let Ok(table) = std::fs::read_to_string(format!("/proc/{pid}/net/tcp")) else {
        return false;
    };
    // The kernel prints the address in host byte order: 127.0.0.1 on a
    // little-endian machine is 0100007F.
    let local = format!(
        "{:08X}:{port:04X}",
        u32::from_ne_bytes(std::net::Ipv4Addr::LOCALHOST.octets())
    );
    table.lines().skip(1).any(|row| {
        let fields: Vec<&str> = row.split_whitespace().collect();
        fields.len() > 9
            && fields[1] == local
            && fields[3] == "0A"
            && sockets.iter().any(|inode| inode == fields[9])
    })
}

/// What the server wrote to its log so far, for a failure message.
fn log_text(log: &Path) -> String {
    std::fs::read_to_string(log).unwrap_or_else(|err| format!("(log unreadable: {err})"))
}

/// How many times a start is tried on a fresh port before the test fails.
const START_ATTEMPTS: usize = 3;

impl PodServer {
    /// Starts the server on a fresh port in [`POD_PORTS`]. Started means
    /// this child listens on that exact port and answers its node info
    /// with the pinned version; a child that exits first, or ends up on
    /// another port, is tried again on a fresh port (a restart on the same
    /// root is what the deployment does too).
    fn start(root: &Path, admin_key: &str, log: &Path) -> Self {
        let mut failures = Vec::new();
        for attempt in 1..=START_ATTEMPTS {
            let port = free_port();
            let log_file = std::fs::File::create(log).expect("log file");
            let child = Command::new(binary())
                .env_clear()
                .env("JSS_HOST", "127.0.0.1")
                .env("JSS_PORT", port.to_string())
                .env("JSS_ROOT", root)
                .env("JSS_BASE_URL", ORIGIN)
                .env("JSS_PUBLIC_BASE_URL", ORIGIN)
                .env("SOLID_ADMIN_KEY", admin_key)
                .env("SOLID_ALLOWED_ORIGINS", ORIGIN)
                .env("RUST_LOG", "warn")
                .stdin(Stdio::null())
                .stdout(log_file.try_clone().expect("log"))
                .stderr(log_file)
                .spawn()
                .expect("start the pod server");
            let addr: SocketAddr = format!("127.0.0.1:{port}").parse().expect("address");
            let mut server = Self { child, addr };
            let deadline = Instant::now() + Duration::from_secs(30);
            let outcome = loop {
                if let Some(status) = server.child.try_wait().expect("pod server status") {
                    break format!("exited with {status}");
                }
                if listens_on(server.child.id(), port) {
                    let info = send_tcp(
                        addr,
                        &Req::get("/.well-known/nodeinfo/2.1").host(&addr.to_string()),
                    );
                    if info.status == 200 {
                        assert_eq!(
                            info.json()["software"]["version"],
                            PINNED_POD_VERSION,
                            "pinned version"
                        );
                        return server;
                    }
                }
                if Instant::now() >= deadline {
                    break format!(
                        "did not listen on {addr} itself and answer its node info within 30 s"
                    );
                }
                std::thread::sleep(Duration::from_millis(100));
            };
            failures.push(format!(
                "attempt {attempt}, port {port}: {outcome}; log:\n{}",
                log_text(log)
            ));
        }
        panic!(
            "the pod server did not start in {START_ATTEMPTS} attempts:\n{}",
            failures.join("\n")
        );
    }
}

static NONCE: AtomicU64 = AtomicU64::new(1);

fn wall() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs()
}

/// A request signed by `key` over the canonical URL, sent straight to the
/// pod server. A `n=<counter>` query makes every event distinct (the pod
/// server refuses a repeated event).
fn pod_request(
    pod: &PodServer,
    key: &NostrSecretKey,
    method: &str,
    path: &str,
    body: Option<(&str, &[u8])>,
) -> common::Resp {
    let target = format!("{path}?n={}", NONCE.fetch_add(1, Ordering::SeqCst));
    let auth = sign(
        key,
        method,
        &format!("{ORIGIN}{target}"),
        body.map(|(_, b)| b),
        wall(),
    );
    let mut req = Req::new(method, &target)
        .host("stratum.example")
        .header("Authorization", &auth);
    if let Some((content_type, bytes)) = body {
        req = req.header("Content-Type", content_type);
        req.body = Some(bytes.to_vec());
    }
    send_tcp(pod.addr, &req)
}

fn acl(pk: &str, modes: &str) -> Vec<u8> {
    format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#> .\n\
         <#owner> a acl:Authorization ;\n\
             acl:agent <did:nostr:{pk}> ;\n\
             acl:accessTo </pods/{pk}/> ;\n\
             acl:default </pods/{pk}/> ;\n\
             acl:mode {modes} .\n"
    )
    .into_bytes()
}

/// A node with pods and the real pod server behind it.
fn real_node() -> (Volume, common::Node, PodServer) {
    let volume = Volume::new();
    // The node first, so it creates the admin key the server is given.
    let reserve = TcpListener::bind("127.0.0.1:0").expect("bind");
    let upstream = reserve.local_addr().expect("address");
    drop(reserve);
    let node = Start::with_upstream(&volume, upstream.to_string()).run();
    bind(&node, &volume, &[]);
    let key = std::fs::read_to_string(volume.control.join("admin-key")).expect("admin key");
    let pod = PodServer::start(&volume.pods, &key, &volume.dir.path().join("pod.log"));
    // Restart the node pointed at the server's port.
    node.stop();
    let node = Start::with_upstream(&volume, pod.addr.to_string()).run();
    (volume, node, pod)
}

/// E2.6 against the real server: a redeemed member is provisioned, the pod
/// directory and root ACL exist, the owner can write and read, and the node
/// reports the pod ready.
#[test]
fn e2_6_real_pod_provisions() {
    let (volume, node, pod) = real_node();
    let a = tenant_a();
    admit(&node, &a);
    wait_for_state(&node, &a.public(), "provisioned");
    let pk = a.public().to_hex();
    assert!(volume.pods.join("pods").join(&pk).is_dir(), "pod directory");
    assert!(
        volume.pods.join("pods").join(format!("{pk}.acl")).is_file(),
        "root acl"
    );
    let put = pod_request(
        &pod,
        &a,
        "PUT",
        &format!("/pods/{pk}/private/x.txt"),
        Some(("text/plain", b"a's bytes")),
    );
    assert!(
        matches!(put.status, 200 | 201 | 204),
        "owner write: {} {}",
        put.status,
        put.text()
    );
    let get = pod_request(&pod, &a, "GET", &format!("/pods/{pk}/private/x.txt"), None);
    assert_eq!(
        (get.status, get.body.as_slice()),
        (200, &b"a's bytes"[..]),
        "owner read"
    );
    let ready = node.admin(Req::get("/readyz")).json();
    assert_eq!(ready["status"], "ready", "ready: {ready}");
    assert_eq!(
        ready["pod"],
        json!({
            "reachable": true,
            "version": PINNED_POD_VERSION,
            "open_registrations": false,
            "free_bytes": ready["pod"]["free_bytes"].clone(),
        }),
        "pod status"
    );
}

/// E2.25 against the real server: repair restores a deleted root ACL and
/// leaves an existing one alone, so an owner who narrowed their own ACL
/// widens it again themselves.
#[test]
fn e2_25_real_pod_repair() {
    let (volume, node, pod) = real_node();
    let a = tenant_a();
    admit(&node, &a);
    wait_for_state(&node, &a.public(), "provisioned");
    let pk = a.public().to_hex();
    let resource = format!("/pods/{pk}/x.txt");
    let root_acl = format!("/pods/{pk}.acl");
    let acl_file = volume.pods.join("pods").join(format!("{pk}.acl"));
    let put = pod_request(&pod, &a, "PUT", &resource, Some(("text/plain", b"kept")));
    assert!(
        matches!(put.status, 200 | 201 | 204),
        "write: {}",
        put.text()
    );

    // Delete, repair, read.
    let deleted = pod_request(&pod, &a, "DELETE", &root_acl, None);
    assert!(
        matches!(deleted.status, 200 | 204),
        "owner deletes the root acl: {}",
        deleted.text()
    );
    assert_eq!(
        pod_request(&pod, &a, "GET", &resource, None).status,
        403,
        "locked out"
    );
    let repair_path = format!("/api/v1/members/{pk}/repair");
    let audit = node.audit_len();
    let repaired = node.admin_post(&admin(), &repair_path, &operation_body(&node, "repair"));
    assert_eq!(repaired.status, 200, "repair: {}", repaired.text());
    assert_eq!(
        repaired.json(),
        json!({"did": a.public().to_string(), "state": "provisioned"}),
        "body"
    );
    assert_eq!(node.audit_len(), audit + 1, "repair audited");
    assert!(acl_file.is_file(), "root acl restored");
    let read = pod_request(&pod, &a, "GET", &resource, None);
    assert_eq!(
        (read.status, read.body.as_slice()),
        (200, &b"kept"[..]),
        "owner reads again"
    );

    // Narrow, repair (left alone), widen.
    let narrowed = acl(&pk, "acl:Control");
    let put = pod_request(&pod, &a, "PUT", &root_acl, Some(("text/turtle", &narrowed)));
    assert!(
        matches!(put.status, 200 | 201 | 204),
        "owner narrows: {} {}",
        put.status,
        put.text()
    );
    assert_eq!(
        pod_request(&pod, &a, "GET", &resource, None).status,
        403,
        "narrowed"
    );
    let before = std::fs::read(&acl_file).expect("acl");
    let repaired = node.admin_post(&admin(), &repair_path, &operation_body(&node, "repair"));
    assert_eq!(repaired.status, 200, "repair: {}", repaired.text());
    assert_eq!(
        std::fs::read(&acl_file).expect("acl"),
        before,
        "an existing acl is left alone"
    );
    assert_eq!(
        pod_request(&pod, &a, "GET", &resource, None).status,
        403,
        "still narrowed"
    );
    let widened = acl(&pk, "acl:Read, acl:Write, acl:Control");
    let put = pod_request(&pod, &a, "PUT", &root_acl, Some(("text/turtle", &widened)));
    assert!(
        matches!(put.status, 200 | 201 | 204),
        "owner widens: {} {}",
        put.status,
        put.text()
    );
    let read = pod_request(&pod, &a, "GET", &resource, None);
    assert_eq!(
        (read.status, read.body.as_slice()),
        (200, &b"kept"[..]),
        "owner reads after widening"
    );
}

/// Every path under `dir` whose name or contents hold `needle`.
fn naming(dir: &Path, needle: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in std::fs::read_dir(&next).expect("list") {
            let path = entry.expect("entry").path();
            let shown = path.strip_prefix(dir).expect("below").to_string_lossy();
            let is_dir = path.symlink_metadata().expect("metadata").is_dir();
            let held = !is_dir
                && std::fs::read(&path)
                    .expect("read")
                    .windows(needle.len())
                    .any(|w| w.eq_ignore_ascii_case(needle.as_bytes()));
            if held || shown.contains(needle) {
                found.push(shown.into_owned());
            }
            if is_dir {
                pending.push(path);
            }
        }
    }
    found.sort();
    found
}

/// E3a.18 against the real server: after a member's pod is provisioned,
/// used and purged, nothing in the pod volume names the member, in a file
/// name or in a file, whatever the pinned server writes and wherever it
/// writes it. Another member's pod is untouched.
#[test]
fn e3a_18_real_pod_purge_leaves_nothing_naming_the_member() {
    let (volume, node, pod) = real_node();
    let (a, b) = (tenant_a(), common::tenant_b());
    for key in [&a, &b] {
        admit(&node, key);
        wait_for_state(&node, &key.public(), "provisioned");
        let pk = key.public().to_hex();
        for (method, path, body) in [
            (
                "PUT",
                format!("/pods/{pk}/private/x.txt"),
                Some(("text/plain", b"x".to_vec())),
            ),
            (
                "PUT",
                format!("/pods/{pk}.acl"),
                Some(("text/turtle", acl(&pk, "acl:Read, acl:Write, acl:Control"))),
            ),
            (
                "POST",
                format!("/pods/{pk}/private/"),
                Some(("text/plain", b"y".to_vec())),
            ),
            ("GET", format!("/pods/{pk}/private/x.txt"), None),
            ("DELETE", format!("/pods/{pk}/private/x.txt"), None),
        ] {
            let body = body.as_ref().map(|(ct, bytes)| (*ct, bytes.as_slice()));
            let done = pod_request(&pod, key, method, &path, body);
            assert!(
                matches!(done.status, 200 | 201 | 204),
                "{method} {path}: {} {}",
                done.status,
                done.text()
            );
        }
    }
    let member = |action: &str, extra: serde_json::Value| {
        let mut body: serde_json::Value =
            serde_json::from_slice(&operation_body(&node, action)).expect("body");
        for (name, value) in extra.as_object().expect("object") {
            body[name] = value.clone();
        }
        let path = format!("/api/v1/members/{}/{action}", a.public().to_hex());
        let done = node.admin_post(&admin(), &path, body.to_string().as_bytes());
        assert_eq!(done.status, 200, "{action}: {}", done.text());
        done.json()
    };
    member("suspend", json!({}));
    let removed = member("remove", json!({"require_archive": false}));
    let allowed = removed["purge_not_before"]
        .as_u64()
        .expect("purge_not_before");
    node.stop();
    drop(pod);

    let (pk_a, pk_b) = (a.public().to_hex(), b.public().to_hex());
    let before = naming(&volume.pods, &pk_a);
    assert!(
        before.iter().any(|path| path.starts_with(".server/")),
        "the pinned server records the owner outside the pod: {before:?}"
    );
    let others = naming(&volume.pods, &pk_b);
    let now = stratum_node_core::UnixTime::from_secs(allowed);
    stratum_controller::PurgeRun::begin(&volume.state, &volume.pods, &a.public(), now)
        .expect("begin")
        .finish(now)
        .expect("finish");
    assert_eq!(naming(&volume.pods, &pk_a), Vec::<String>::new(), "purged");
    assert_eq!(naming(&volume.pods, &pk_b), others, "the other member");
}
