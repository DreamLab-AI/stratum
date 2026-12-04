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

use std::net::{SocketAddr, TcpListener, TcpStream};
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

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.local_addr().expect("address").port()
}

impl PodServer {
    fn start(root: &Path, admin_key: &str, log: &Path) -> Self {
        let port = free_port();
        let log = std::fs::File::create(log).expect("log file");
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
            .stdout(log.try_clone().expect("log"))
            .stderr(log)
            .spawn()
            .expect("start the pod server");
        let addr: SocketAddr = format!("127.0.0.1:{port}").parse().expect("address");
        let server = Self { child, addr };
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if TcpStream::connect(addr).is_ok() {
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
                    break;
                }
            }
            assert!(
                Instant::now() < deadline,
                "the pod server did not answer on its own port {port}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        server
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
