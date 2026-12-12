//! E2.9 and E2.11 through a real gate and the real pod server.
//!
//! The pod server binary is named by `STRATUM_TEST_POD_SERVER`; this target
//! fails, and does not skip, when it is unset. The server is started on a
//! loopback port with an emptied environment holding exactly `JSS_HOST`,
//! `JSS_PORT`, `JSS_ROOT`, `JSS_BASE_URL`, `JSS_PUBLIC_BASE_URL`,
//! `SOLID_ADMIN_KEY`, `SOLID_ALLOWED_ORIGINS` and `RUST_LOG`. Pods are
//! provisioned directly on the server through its admin route; every tenant
//! request goes through the gate, signed over the canonical URL with the
//! system clock (the pod server checks freshness against wall time).

use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::State;
use axum::http::Uri;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use stratum_gate::{GateHandle, GateOptions};
use stratum_node_core::{ExpectedRequest, NostrSecretKey, PodPath, UnixTime};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UnixListener};

const ORIGIN: &str = "https://stratum.test";
const HOST: &str = "stratum.test";
const ADMIN_KEY: &str = "5f0b4a1ee1d2c3b4a5968778695a4b3c2d1e0f1a2b3c4d5e6f708192a3b4c5d6";

fn key(n: u8) -> NostrSecretKey {
    NostrSecretKey::from_hex(&format!("{n:02x}").repeat(32)).expect("test key")
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs()
}

/// A random-enough aux value per signature, so two requests signed in the
/// same second differ.
fn aux() -> [u8; 32] {
    let mut aux = [0u8; 32];
    getrandom::fill(&mut aux).expect("random");
    aux
}

/// Signs with the system clock. An event's ID covers its author, time,
/// URL, method and body digest but not its signature, so the same request
/// signed twice in one second is the same event, and the gate (like the pod
/// server) refuses the second as a replay. A repeat therefore waits for the
/// next second, as a client must.
fn sign(key: &NostrSecretKey, method: &str, target: &str, body: Option<&[u8]>) -> String {
    static USED: Mutex<Vec<(String, u64)>> = Mutex::new(Vec::new());
    let url = format!("{ORIGIN}{target}");
    let identity = format!(
        "{}|{method}|{url}|{:?}",
        key.public().to_hex(),
        body.map(stratum_node_core::Sha256Digest::of)
    );
    let at = loop {
        let at = now();
        let mut used = USED.lock().expect("lock");
        if !used.iter().any(|(id, t)| *id == identity && *t == at) {
            used.push((identity, at));
            break at;
        }
        drop(used);
        std::thread::sleep(Duration::from_millis(100));
    };
    key.sign_request(
        &ExpectedRequest::new(method, &url, body),
        UnixTime::from_secs(at),
        &aux(),
    )
    .expect("sign")
}

// --------------------------------------------------------------- pod server

struct PodServer {
    child: Child,
    port: u16,
    root: tempfile::TempDir,
    /// The server's standard output and error, printed when a test fails.
    log: PathBuf,
    _logs: tempfile::TempDir,
}

impl Drop for PodServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if std::thread::panicking() {
            let _ = writeln!(
                std::io::stderr(),
                "pod server on port {} ({}), log:\n{}",
                self.port,
                self.root.path().display(),
                log_text(&self.log)
            );
        }
    }
}

/// The ports the pod server is given: below the kernel's ephemeral range
/// (32768 and up on Linux by default), as in the end-to-end stack. A port
/// found by binding port 0 is an ephemeral one, so between the test
/// choosing it and the server binding it the kernel may hand it to a
/// parallel test's gate (which listens on port 0) or use it as an outgoing
/// connection's source port. The server then moves to a neighbouring port
/// (review C30), and a probe that only connects is answered by whoever
/// holds the port, or by the probe's own socket (a TCP self-connect), and
/// the next connect is refused.
const POD_PORTS: std::ops::Range<u16> = 20_000..32_000;

/// A loopback port in [`POD_PORTS`] that is free now, taken in turn from a
/// random starting point so that parallel tests do not pick the same one.
fn free_port() -> u16 {
    use std::sync::atomic::{AtomicU16, Ordering};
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
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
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

async fn start_pod_server() -> PodServer {
    let binary = PathBuf::from(std::env::var_os("STRATUM_TEST_POD_SERVER").expect(
        "STRATUM_TEST_POD_SERVER must name the solid-pod-rs-server binary; the real_pod target \
         fails rather than skips without it",
    ));
    let mut failures = Vec::new();
    for attempt in 1..=START_ATTEMPTS {
        let logs = tempfile::tempdir().expect("pod log dir");
        let root = tempfile::tempdir().expect("pod root");
        let port = free_port();
        let log = logs.path().join(format!("pod-{attempt}.log"));
        let log_file = std::fs::File::create(&log).expect("pod log");
        let child = Command::new(&binary)
            .env_clear()
            .env("JSS_HOST", "127.0.0.1")
            .env("JSS_PORT", port.to_string())
            .env("JSS_ROOT", root.path())
            .env("JSS_BASE_URL", ORIGIN)
            .env("JSS_PUBLIC_BASE_URL", ORIGIN)
            .env("SOLID_ADMIN_KEY", ADMIN_KEY)
            .env("SOLID_ALLOWED_ORIGINS", ORIGIN)
            .env("RUST_LOG", "warn")
            .stdin(Stdio::null())
            .stdout(log_file.try_clone().expect("pod log"))
            .stderr(log_file)
            .spawn()
            .expect("starting the pod server");
        let mut server = PodServer {
            child,
            port,
            root,
            log: log.clone(),
            _logs: logs,
        };
        // Started means this child listens on this exact port: the server
        // moves to a neighbouring port when its own is busy (review C30).
        let mut outcome = None;
        for _ in 0..300 {
            if let Some(status) = server.child.try_wait().expect("pod server status") {
                outcome = Some(format!("exited with {status}"));
                break;
            }
            if listens_on(server.child.id(), port) {
                return server;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let outcome = outcome
            .unwrap_or_else(|| format!("did not listen on 127.0.0.1:{port} itself within 30 s"));
        failures.push(format!(
            "attempt {attempt}, port {port}: {outcome}; log:\n{}",
            log_text(&log)
        ));
        // Not a test failure yet: the next attempt says so if it fails too.
        let _ = server.child.kill();
        let _ = server.child.wait();
    }
    panic!(
        "the pod server did not start in {START_ATTEMPTS} attempts:\n{}",
        failures.join("\n")
    );
}

// ------------------------------------------------------------------ client

#[derive(Debug)]
struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn parse_reply(raw: &[u8]) -> Reply {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("no response head in {:?}", String::from_utf8_lossy(raw)));
    let head = std::str::from_utf8(&raw[..end]).expect("ascii head");
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|s| s.parse().ok())
        .expect("status");
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.to_owned(), v.trim().to_owned()))
        .collect();
    let rest = &raw[end + 4..];
    let chunked = headers.iter().any(|(n, v)| {
        n.eq_ignore_ascii_case("transfer-encoding") && v.eq_ignore_ascii_case("chunked")
    });
    let body = if chunked {
        let mut out = Vec::new();
        let mut r = rest;
        loop {
            let pos = r.windows(2).position(|w| w == b"\r\n").expect("chunk line");
            let size = usize::from_str_radix(std::str::from_utf8(&r[..pos]).expect("hex"), 16)
                .expect("chunk size");
            r = &r[pos + 2..];
            if size == 0 {
                break;
            }
            out.extend_from_slice(&r[..size]);
            r = &r[size + 2..];
        }
        out
    } else {
        rest.to_vec()
    };
    Reply {
        status,
        headers,
        body,
    }
}

async fn send(addr: SocketAddr, raw: &[u8]) -> Reply {
    let mut s = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|err| panic!("connect to {addr}: {err}"));
    s.write_all(raw).await.expect("write");
    let mut out = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), s.read_to_end(&mut out))
        .await
        .expect("answered in time")
        .expect("read");
    parse_reply(&out)
}

/// Builds a request; `key` signs it when given. `extra` is added verbatim.
fn request(
    method: &str,
    target: &str,
    key: Option<&NostrSecretKey>,
    body: Option<&[u8]>,
    extra: &str,
) -> Vec<u8> {
    use std::fmt::Write as _;
    let mut r =
        format!("{method} {target} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n{extra}");
    if let Some(key) = key {
        let _ = write!(r, "Authorization: {}\r\n", sign(key, method, target, body));
    }
    if let Some(body) = body {
        let _ = write!(r, "Content-Length: {}\r\n", body.len());
    }
    r.push_str("\r\n");
    let mut bytes = r.into_bytes();
    if let Some(body) = body {
        bytes.extend_from_slice(body);
    }
    bytes
}

// -------------------------------------------------------------- controller

#[derive(Clone)]
struct Members(Arc<Vec<String>>);

async fn directory(State(members): State<Members>, uri: Uri) -> impl IntoResponse {
    let query = uri.query().unwrap_or_default();
    let applied = query.contains("epoch=");
    if applied {
        // Nothing changes in this test: park as the controller would.
        tokio::time::sleep(Duration::from_secs(25)).await;
    }
    let list: Vec<String> = members
        .0
        .iter()
        .map(|pk| format!(r#"{{"pk":"{pk}","state":"active"}}"#))
        .collect();
    (
        [("content-type", "application/json")],
        format!(
            r#"{{"epoch":"0a0b","rev":1,"lease_secs":300,"canonical_origin":"{ORIGIN}","pod_writes":"open","members":[{}],"limits":{{"max_pod_body_bytes":1048576,"admission_requests_per_minute":30}}}}"#,
            list.join(",")
        ),
    )
}

#[derive(Clone, Default)]
struct LogCapture(Arc<Mutex<Vec<u8>>>);

impl Write for LogCapture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("lock").extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Fixture {
    pod: PodServer,
    gate: GateHandle,
    log: LogCapture,
    _run: tempfile::TempDir,
    a: NostrSecretKey,
    b: NostrSecretKey,
    c: NostrSecretKey,
}

impl Fixture {
    async fn start() -> Self {
        let pod = start_pod_server().await;
        let (a, b, c) = (key(0x11), key(0x22), key(0x33));
        for k in [&a, &b] {
            let pk = k.public().to_hex();
            let raw = format!(
                "POST /_admin/provision/{pk} HTTP/1.1\r\nHost: 127.0.0.1\r\nx-pod-admin-key: {ADMIN_KEY}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let r = send(SocketAddr::from(([127, 0, 0, 1], pod.port)), raw.as_bytes()).await;
            assert_eq!(
                r.status,
                200,
                "provisioned {pk}: {}",
                String::from_utf8_lossy(&r.body)
            );
        }
        let run = tempfile::tempdir().expect("run dir");
        let members = Members(Arc::new(vec![a.public().to_hex(), b.public().to_hex()]));
        let app = Router::new()
            .route("/internal/v1/directory", get(directory))
            .with_state(members);
        let listener = UnixListener::bind(run.path().join("gate.sock")).expect("bind gate.sock");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let log = LogCapture::default();
        let gate = stratum_gate::start(
            GateOptions::new(format!("127.0.0.1:{}", pod.port), run.path())
                .with_listen("127.0.0.1:0".parse().expect("addr"))
                .with_log_writer(log.clone()),
        )
        .await
        .expect("gate starts");
        let f = Self {
            pod,
            gate,
            log,
            _run: run,
            a,
            b,
            c,
        };
        let probe = format!("/pods/{}/", f.pk_a());
        for _ in 0..250 {
            if send(f.addr(), &request("GET", &probe, None, None, ""))
                .await
                .status
                != 503
            {
                // The gate refuses a pod mutation dated within the first
                // 5 s after its start (finding 17): wait that out, so that
                // a write signed now is past it.
                tokio::time::sleep(Duration::from_secs(
                    stratum_gate::MUTATION_FUTURE_ALLOWANCE_SECS + 1,
                ))
                .await;
                return f;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the gate never received a directory");
    }

    fn addr(&self) -> SocketAddr {
        self.gate.local_addr()
    }

    fn pk_a(&self) -> String {
        self.a.public().to_hex()
    }

    fn pk_b(&self) -> String {
        self.b.public().to_hex()
    }

    fn root(&self) -> &Path {
        self.pod.root.path()
    }

    async fn call(
        &self,
        method: &str,
        target: &str,
        key: Option<&NostrSecretKey>,
        body: Option<&[u8]>,
        extra: &str,
    ) -> Reply {
        send(self.addr(), &request(method, target, key, body, extra)).await
    }
}

fn is_success(status: u16) -> bool {
    (200..300).contains(&status)
}

/// Every file under `root` whose bytes contain `marker`.
fn files_containing(root: &Path, marker: &[u8]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("read dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if std::fs::read(&path)
                .is_ok_and(|bytes| bytes.windows(marker.len()).any(|w| w == marker))
            {
                found.push(path);
            }
        }
    }
    found
}

/// Asserts that every `@id` in a JSON-LD listing, outside its `@context`,
/// is root-relative or on the canonical origin and lies under
/// `/pods/<owner>/`.
fn assert_listing_inside(listing: &str, owner: &str) {
    let parsed: serde_json::Value = serde_json::from_str(listing).expect("JSON-LD listing");
    let mut ids = Vec::new();
    collect_ids(&parsed, &mut ids);
    assert!(!ids.is_empty(), "listing has ids: {listing}");
    for id in ids {
        let path = id.strip_prefix(ORIGIN).unwrap_or(id);
        assert!(
            path.starts_with(&format!("/pods/{owner}/")),
            "listing id {id} is a root-relative or canonical-origin address inside the owner's pod"
        );
    }
}

/// Every `@id` value in a JSON-LD document outside its `@context`.
fn collect_ids<'a>(value: &'a serde_json::Value, out: &mut Vec<&'a str>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, inner) in map {
                if key == "@context" {
                    continue;
                }
                if key == "@id" {
                    if let Some(id) = inner.as_str() {
                        out.push(id);
                    }
                } else {
                    collect_ids(inner, out);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_ids(item, out);
            }
        }
        _ => {}
    }
}

/// The ACL that grants `grantee` Read on `owner`'s pod, appended to `base`.
fn with_read_grant(base: &str, owner: &str, grantee: &str) -> String {
    format!(
        "{base}\n<#stratum-test-grant> a <http://www.w3.org/ns/auth/acl#Authorization> ;\n    \
         <http://www.w3.org/ns/auth/acl#agent> <did:nostr:{grantee}> ;\n    \
         <http://www.w3.org/ns/auth/acl#accessTo> </pods/{owner}/> ;\n    \
         <http://www.w3.org/ns/auth/acl#default> </pods/{owner}/> ;\n    \
         <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> .\n"
    )
}

#[tokio::test(flavor = "multi_thread")]
#[expect(
    clippy::too_many_lines,
    reason = "one matrix, run in the order the contract states it"
)]
async fn e2_9_isolation_matrix_through_the_gate() {
    let fx = Fixture::start().await;
    let (pa, pb) = (fx.pk_a(), fx.pk_b());
    let log_start = fx.log.0.lock().expect("lock").len();
    let mut requests = 0usize;

    // A and B write and read back their own bytes.
    for (k, p, bytes) in [
        (&fx.a, &pa, &b"bytes of A"[..]),
        (&fx.b, &pb, &b"bytes of B"[..]),
    ] {
        let target = format!("/pods/{p}/private/x.txt");
        let r = fx
            .call(
                "PUT",
                &target,
                Some(k),
                Some(bytes),
                "Content-Type: text/plain\r\n",
            )
            .await;
        assert!(
            is_success(r.status),
            "own write {}: {}",
            r.status,
            String::from_utf8_lossy(&r.body)
        );
        let r = fx.call("GET", &target, Some(k), None, "").await;
        assert_eq!(r.status, 200, "own read");
        assert_eq!(r.body, bytes, "own bytes");
        requests += 2;
    }

    // With no grant, each is refused on the other's pod.
    for (k, other) in [(&fx.a, &pb), (&fx.b, &pa)] {
        let x = format!("/pods/{other}/private/x.txt");
        let cases: Vec<(&str, String, Option<&[u8]>)> = vec![
            ("GET", x.clone(), None),
            ("HEAD", x.clone(), None),
            ("PUT", x.clone(), Some(b"intruder")),
            ("DELETE", x.clone(), None),
            ("GET", format!("/pods/{other}/"), None),
            ("GET", format!("/pods/{other}/private/"), None),
            ("GET", format!("/pods/{other}.acl"), None),
        ];
        for (method, target, body) in cases {
            let r = fx
                .call(
                    method,
                    &target,
                    Some(k),
                    body,
                    "Content-Type: text/plain\r\n",
                )
                .await;
            assert_eq!(r.status, 403, "{method} {target} refused");
            requests += 1;
        }
    }
    // The other's bytes are untouched.
    let r = fx
        .call(
            "GET",
            &format!("/pods/{pa}/private/x.txt"),
            Some(&fx.a),
            None,
            "",
        )
        .await;
    assert_eq!(r.body, b"bytes of A", "A's bytes intact");
    requests += 1;

    // A grants B read on A's pod (the effective root ACL is /pods/<A>.acl).
    let acl = format!("/pods/{pa}.acl");
    let r = fx
        .call("GET", &acl, Some(&fx.a), None, "Accept: text/turtle\r\n")
        .await;
    assert_eq!(r.status, 200, "owner reads root acl");
    let original = String::from_utf8(r.body).expect("turtle");
    assert!(
        original.contains(&format!("did:nostr:{pa}")),
        "owner acl names A: {original}"
    );
    let granted = with_read_grant(&original, &pa, &pb);
    let r = fx
        .call(
            "PUT",
            &acl,
            Some(&fx.a),
            Some(granted.as_bytes()),
            "Content-Type: text/turtle\r\n",
        )
        .await;
    assert!(
        is_success(r.status),
        "grant written: {} {}",
        r.status,
        String::from_utf8_lossy(&r.body)
    );
    requests += 2;
    let x = format!("/pods/{pa}/private/x.txt");
    let r = fx.call("GET", &x, Some(&fx.b), None, "").await;
    assert_eq!(r.status, 200, "B reads with the grant");
    assert_eq!(r.body, b"bytes of A", "A's bytes");
    let r = fx
        .call(
            "PUT",
            &x,
            Some(&fx.b),
            Some(b"B writes"),
            "Content-Type: text/plain\r\n",
        )
        .await;
    assert_eq!(r.status, 403, "B still cannot write");
    requests += 2;
    // A withdraws it.
    let r = fx
        .call(
            "PUT",
            &acl,
            Some(&fx.a),
            Some(original.as_bytes()),
            "Content-Type: text/turtle\r\n",
        )
        .await;
    assert!(is_success(r.status), "grant withdrawn: {}", r.status);
    let r = fx.call("GET", &x, Some(&fx.b), None, "").await;
    assert_eq!(r.status, 403, "B refused again");
    requests += 2;

    // C, not a member, is refused on every pod with 403, its own included.
    let pc = fx.c.public().to_hex();
    for target in [
        format!("/pods/{pa}/private/x.txt"),
        format!("/pods/{pb}/private/x.txt"),
        format!("/pods/{pc}/x"),
        format!("/pods/{pa}/"),
        format!("/pods/{pa}.acl"),
    ] {
        for (method, body) in [("GET", None), ("PUT", Some(&b"c"[..]))] {
            let r = fx
                .call(
                    method,
                    &target,
                    Some(&fx.c),
                    body,
                    "Content-Type: text/plain\r\n",
                )
                .await;
            assert_eq!(r.status, 403, "C {method} {target}");
            requests += 1;
        }
    }

    // Unsigned: 401 with WWW-Authenticate: Nostr.
    let r = fx.call("GET", &x, None, None, "").await;
    assert_eq!(r.status, 401, "unsigned");
    assert_eq!(r.header("www-authenticate"), Some("Nostr"), "challenge");
    requests += 1;

    // E2.12 on the real server: a signed request carrying the correct admin
    // key header provisions nothing.
    let d = key(0x44).public().to_hex();
    let admin = format!("/_admin/provision/{d}");
    let r = fx
        .call(
            "POST",
            &admin,
            Some(&fx.a),
            Some(b""),
            &format!("x-pod-admin-key: {ADMIN_KEY}\r\n"),
        )
        .await;
    assert_eq!(r.status, 404, "admin route outside the allow-list");
    let r = fx
        .call(
            "PUT",
            &format!("/pods/{pa}/admin-try.txt"),
            Some(&fx.a),
            Some(b"x"),
            &format!("x-pod-admin-key: {ADMIN_KEY}\r\nContent-Type: text/plain\r\n"),
        )
        .await;
    assert!(
        is_success(r.status),
        "a normal write with the header: {}",
        r.status
    );
    requests += 2;
    assert!(
        !fx.root().join("pods").join(&d).exists(),
        "no pod created for D"
    );

    // E2.16 across these cases: one line per request, nothing secret.
    let log =
        String::from_utf8(fx.log.0.lock().expect("lock")[log_start..].to_vec()).expect("utf-8");
    assert_eq!(log.lines().count(), requests, "one line per request");
    for line in log.lines() {
        let v: serde_json::Value = serde_json::from_str(line).expect("json line");
        assert!(v["status"].is_u64(), "status in {line}");
        assert!(!line.contains("Nostr"), "no authorization in {line}");
        assert!(!line.contains("bytes of"), "no body in {line}");
        assert!(
            !line.contains("private"),
            "no path beyond the owner in {line}"
        );
    }
}

/// E2.11 for the root ACL and a nested ACL: each lands where the gate's
/// path says, the root ACL beside the pod directory and the nested one
/// inside it.
async fn check_acl_paths(fx: &Fixture, pod_dir: &Path) {
    let pa = fx.pk_a();
    let root_acl_file = fx.root().join("pods").join(format!("{pa}.acl"));
    // The root ACL: the gate's `/pods/<pk>.acl` is the server's
    // `pods/<pk>.acl`, beside the pod directory.
    let acl = format!("/pods/{pa}.acl");
    let r = fx
        .call("GET", &acl, Some(&fx.a), None, "Accept: text/turtle\r\n")
        .await;
    assert_eq!(r.status, 200, "root acl read");
    let original = String::from_utf8(r.body).expect("turtle");
    let marked = format!("{original}\n# marker-root-acl-5\n");
    let r = fx
        .call(
            "PUT",
            &acl,
            Some(&fx.a),
            Some(marked.as_bytes()),
            "Content-Type: text/turtle\r\n",
        )
        .await;
    assert!(is_success(r.status), "root acl write {}", r.status);
    let found = files_containing(fx.root(), b"marker-root-acl-5");
    assert_eq!(
        found,
        vec![root_acl_file],
        "root acl is pods/<A>.acl and nothing else"
    );

    // A nested ACL, at the path `PodPath::acl_path` gives for the container.
    let container = PodPath::parse(&format!("/pods/{pa}/dir/")).expect("pod path");
    let nested = container.acl_path().expect("a container has an acl");
    let nested_acl = format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#> .\n# marker-nested-acl-6\n\
         <#owner> a acl:Authorization ; acl:agent <did:nostr:{pa}> ;\n    \
         acl:accessTo </pods/{pa}/dir/> ; acl:default </pods/{pa}/dir/> ;\n    \
         acl:mode acl:Read, acl:Write, acl:Control .\n"
    );
    let r = fx
        .call(
            "PUT",
            nested.as_str(),
            Some(&fx.a),
            Some(nested_acl.as_bytes()),
            "Content-Type: text/turtle\r\n",
        )
        .await;
    assert!(
        is_success(r.status),
        "nested acl write {} {}",
        r.status,
        String::from_utf8_lossy(&r.body)
    );
    let found = files_containing(fx.root(), b"marker-nested-acl-6");
    assert!(!found.is_empty(), "nested acl written");
    for path in &found {
        assert!(
            path.starts_with(pod_dir),
            "nested acl {} inside A's pod",
            path.display()
        );
    }
    let r = fx.call("GET", nested.as_str(), Some(&fx.a), None, "").await;
    assert_eq!(r.status, 200, "nested acl read back");
}

#[tokio::test(flavor = "multi_thread")]
async fn e2_11_forwarded_paths_mean_the_same_to_the_pod_server() {
    let fx = Fixture::start().await;
    let pa = fx.pk_a();
    let pod_dir = fx.root().join("pods").join(&pa);

    // Plain resource, a name ending in a dot and a name containing `~`.
    for (name, marker) in [
        ("plain.txt", "marker-plain-1"),
        ("ends-in-dot.", "marker-dot-2"),
        ("tilde~name", "marker-tilde-3"),
        ("dir/child.txt", "marker-child-4"),
    ] {
        let target = format!("/pods/{pa}/{name}");
        let r = fx
            .call(
                "PUT",
                &target,
                Some(&fx.a),
                Some(marker.as_bytes()),
                "Content-Type: text/plain\r\n",
            )
            .await;
        assert!(is_success(r.status), "{name}: write {}", r.status);
        let found = files_containing(fx.root(), marker.as_bytes());
        assert!(!found.is_empty(), "{name}: written somewhere");
        for path in &found {
            assert!(
                path.starts_with(&pod_dir),
                "{name}: {} is inside A's pod",
                path.display()
            );
        }
        let r = fx.call("GET", &target, Some(&fx.a), None, "").await;
        assert_eq!(
            r.body,
            marker.as_bytes(),
            "{name}: read back the same resource"
        );
    }

    // A container: its listing names only A's resources.
    let r = fx
        .call("GET", &format!("/pods/{pa}/dir/"), Some(&fx.a), None, "")
        .await;
    assert_eq!(r.status, 200, "container listing");
    let listing = String::from_utf8(r.body).expect("listing");
    assert!(
        listing.contains(&format!("/pods/{pa}/dir/child.txt")),
        "child listed: {listing}"
    );
    assert_listing_inside(&listing, &pa);

    check_acl_paths(&fx, &pod_dir).await;

    // A delete acts on the same resource.
    let r = fx
        .call(
            "DELETE",
            &format!("/pods/{pa}/tilde~name"),
            Some(&fx.a),
            None,
            "",
        )
        .await;
    assert!(is_success(r.status), "delete {}", r.status);
    assert!(
        files_containing(fx.root(), b"marker-tilde-3").is_empty(),
        "the tilde resource is gone"
    );
    assert_eq!(
        files_containing(fx.root(), b"marker-plain-1").len(),
        1,
        "others untouched"
    );
}

/// The field names of a reply, lower-cased.
fn field_names(r: &Reply) -> Vec<String> {
    r.headers
        .iter()
        .map(|(n, _)| n.to_ascii_lowercase())
        .collect()
}

/// E3a.12, E3a.13, E3a.14 and E3a.15 against the real pod server: the card
/// and its ACL written as `join` writes them are read unsigned through the
/// gate with only the permitted fields; a neighbouring private file is
/// refused; a public `acl:default` on `profile/` does not widen what the
/// gate forwards; an owner-only ACL, another content type and a deleted
/// card are each 404, as is a member who never wrote a card.
#[tokio::test(flavor = "multi_thread")]
#[expect(
    clippy::too_many_lines,
    reason = "one profile walked through every state the contract names"
)]
async fn e3a_12_profile_read_through_the_gate_against_the_real_pod_server() {
    let fx = Fixture::start().await;
    let pa = fx.pk_a();
    let owner = stratum_node_core::DidNostr::from_hex(&pa).expect("key");
    let card = stratum_node_core::profile_card_path(&owner)
        .as_str()
        .to_owned();
    let acl = format!("{card}.acl");
    let turtle = "Content-Type: text/turtle\r\n";
    let jsonld = "Content-Type: application/ld+json\r\n";
    let card_text = stratum_node_core::profile_card(&owner);
    let acl_text = stratum_node_core::profile_acl(&owner);
    let r = fx
        .call(
            "PUT",
            &card,
            Some(&fx.a),
            Some(card_text.as_bytes()),
            jsonld,
        )
        .await;
    assert!(is_success(r.status), "card written: {}", r.status);
    // With no card ACL the card is private: the pod server refuses the
    // unsigned read and the gate answers 404.
    assert_eq!(
        fx.call("GET", &card, None, None, "").await.status,
        404,
        "private before its ACL"
    );
    // The ACL is JSON-LD: the read that follows is the proof that the pinned
    // pod server honours it.
    let r = fx
        .call("PUT", &acl, Some(&fx.a), Some(acl_text.as_bytes()), jsonld)
        .await;
    assert!(is_success(r.status), "acl written: {}", r.status);

    // Served unsigned, JSON-LD whatever the caller asks for.
    let allowed = [
        "content-type",
        "content-length",
        "etag",
        "last-modified",
        "x-content-type-options",
        "content-security-policy",
        "cache-control",
        "connection",
    ];
    for accept in ["", "Accept: text/turtle\r\n"] {
        let r = fx.call("GET", &card, None, None, accept).await;
        assert_eq!(r.status, 200, "unsigned card ({accept:?})");
        assert_eq!(r.body, card_text.as_bytes(), "the stored bytes");
        assert_eq!(
            r.header("content-type"),
            Some("application/ld+json"),
            "JSON-LD"
        );
        assert_eq!(r.header("cache-control"), Some("no-store"), "no-store");
        assert_eq!(r.header("content-security-policy"), Some("sandbox"), "csp");
        assert_eq!(
            r.header("x-content-type-options"),
            Some("nosniff"),
            "nosniff"
        );
        assert!(r.header("etag").is_some(), "etag kept");
        for name in field_names(&r) {
            assert!(allowed.contains(&name.as_str()), "field {name} passed");
        }
    }
    let r = fx.call("HEAD", &card, None, None, "").await;
    assert_eq!(r.status, 200, "unsigned head");
    assert!(r.body.is_empty(), "no body");
    assert_eq!(
        r.header("content-length"),
        Some(card_text.len().to_string().as_str()),
        "length"
    );

    // A neighbouring private file, with the pod's root ACL private.
    let secret = format!("/pods/{pa}/profile/secret.txt");
    let r = fx
        .call(
            "PUT",
            &secret,
            Some(&fx.a),
            Some(b"secret"),
            "Content-Type: text/plain\r\n",
        )
        .await;
    assert!(is_success(r.status), "secret written");
    let r = fx.call("GET", &secret, None, None, "").await;
    assert_eq!(r.status, 401, "neighbour refused unsigned");

    // A public acl:default on profile/: the pod server would now serve the
    // listing and the neighbour unsigned; the gate still refuses both.
    let container = format!("/pods/{pa}/profile/");
    let container_acl = format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#> .\n@prefix foaf: <http://xmlns.com/foaf/0.1/> .\n\
         <#owner> a acl:Authorization ; acl:agent <did:nostr:{pa}> ; acl:accessTo <{container}> ; acl:default <{container}> ; acl:mode acl:Read, acl:Write, acl:Control .\n\
         <#public> a acl:Authorization ; acl:agentClass foaf:Agent ; acl:accessTo <{container}> ; acl:default <{container}> ; acl:mode acl:Read .\n"
    );
    let r = fx
        .call(
            "PUT",
            &format!("/pods/{pa}/profile.acl"),
            Some(&fx.a),
            Some(container_acl.as_bytes()),
            turtle,
        )
        .await;
    assert!(is_success(r.status), "container acl written: {}", r.status);
    let direct = SocketAddr::from(([127, 0, 0, 1], fx.pod.port));
    let unsigned_direct =
        format!("GET {secret} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n");
    let r = send(direct, unsigned_direct.as_bytes()).await;
    assert_eq!(
        r.status, 200,
        "the pod server itself now serves the neighbour"
    );
    for target in [&container, &secret, &acl, &format!("{card}?x=1")] {
        let r = fx.call("GET", target, None, None, "").await;
        assert_eq!(r.status, 401, "{target} refused at the gate");
    }

    // The card stored with another content type is 404; JSON-LD again, 200.
    let r = fx
        .call(
            "PUT",
            &card,
            Some(&fx.a),
            Some(card_text.as_bytes()),
            "Content-Type: text/plain\r\n",
        )
        .await;
    assert!(is_success(r.status), "rewritten as text/plain");
    assert_eq!(
        fx.call("GET", &card, None, None, "").await.status,
        404,
        "another type"
    );
    let r = fx
        .call(
            "PUT",
            &card,
            Some(&fx.a),
            Some(card_text.as_bytes()),
            jsonld,
        )
        .await;
    assert!(is_success(r.status), "rewritten as JSON-LD");
    assert_eq!(
        fx.call("GET", &card, None, None, "").await.status,
        200,
        "JSON-LD again"
    );

    // The container ACL removed, then the card's ACL made owner-only: 404.
    let r = fx
        .call(
            "DELETE",
            &format!("/pods/{pa}/profile.acl"),
            Some(&fx.a),
            None,
            "",
        )
        .await;
    assert!(is_success(r.status), "container acl removed: {}", r.status);
    let owner_only = format!(
        r##"{{"@context": {{"acl": "http://www.w3.org/ns/auth/acl#"}},
          "@graph": [{{"@id": "#owner", "@type": "acl:Authorization",
            "acl:agent": {{"@id": "did:nostr:{pa}"}}, "acl:accessTo": {{"@id": "{card}"}},
            "acl:mode": [{{"@id": "acl:Read"}}, {{"@id": "acl:Write"}}, {{"@id": "acl:Control"}}]}}]}}"##
    );
    let r = fx
        .call(
            "PUT",
            &acl,
            Some(&fx.a),
            Some(owner_only.as_bytes()),
            jsonld,
        )
        .await;
    assert!(is_success(r.status), "owner-only acl: {}", r.status);
    let private = fx.call("GET", &card, None, None, "").await;
    assert_eq!(private.status, 404, "private card");

    // Deleted (with its public ACL back, so the pod server says 404 rather
    // than 401): still the gate's same 404.
    let r = fx
        .call("PUT", &acl, Some(&fx.a), Some(acl_text.as_bytes()), jsonld)
        .await;
    assert!(is_success(r.status), "public acl again");
    let r = fx.call("DELETE", &card, Some(&fx.a), None, "").await;
    assert!(is_success(r.status), "card deleted: {}", r.status);
    let deleted = fx.call("GET", &card, None, None, "").await;
    assert_eq!(deleted.status, 404, "deleted card");
    assert_eq!(
        (deleted.headers.clone(), deleted.body.clone()),
        (private.headers.clone(), private.body.clone()),
        "private and deleted are the same answer"
    );

    // A member who never wrote a card, and a key that is no member.
    let r = fx
        .call(
            "GET",
            &format!("/pods/{}/profile/card.jsonld", fx.pk_b()),
            None,
            None,
            "",
        )
        .await;
    assert_eq!(r.status, 404, "no card");
    assert_eq!(
        (r.headers, r.body),
        (private.headers.clone(), private.body.clone()),
        "same 404"
    );
    let stranger = fx.c.public().to_hex();
    let r = fx
        .call(
            "GET",
            &format!("/pods/{stranger}/profile/card.jsonld"),
            None,
            None,
            "",
        )
        .await;
    assert_eq!(
        (r.headers, r.body),
        (private.headers, private.body),
        "stranger: same 404"
    );
}

/// Every value of field `name` in a reply.
fn field_values<'a>(r: &'a Reply, name: &str) -> Vec<&'a str> {
    r.headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
        .collect()
}

/// Every field the gate may write on an answer relayed from a pod, in lower
/// case: the pod server's fields it relays (web surface contract, WS69),
/// the three it sets itself, and its framing.
const POD_ANSWER_FIELDS: [&str; 25] = [
    "accept-patch",
    "accept-post",
    "accept-put",
    "accept-ranges",
    "allow",
    "content-encoding",
    "content-range",
    "content-type",
    "date",
    "etag",
    "last-modified",
    "link",
    "location",
    "ms-author-via",
    "retry-after",
    "updates-via",
    "vary",
    "wac-allow",
    "www-authenticate",
    "x-content-type-options",
    "content-security-policy",
    "cache-control",
    "content-length",
    "transfer-encoding",
    "connection",
];

/// Fails unless every field of `r` is one of [`POD_ANSWER_FIELDS`].
fn assert_only_listed_fields(r: &Reply, context: &str) {
    for (name, _) in &r.headers {
        assert!(
            POD_ANSWER_FIELDS.contains(&name.to_ascii_lowercase().as_str()),
            "{context}: {name} is relayed from the pod server but is not a listed field"
        );
    }
}

/// Stores a document holding a script as `name` in A's pod, then checks
/// that an unsigned read is 401 whatever the fetch metadata, and that a
/// signed read, and the pod server's refusal of B, come back confined.
async fn assert_file_is_confined(fx: &Fixture, name: &str, content_type: &str) {
    let pa = fx.pk_a();
    let script = b"<!doctype html><script>document.title = 'ran'</script>";
    let target = format!("/pods/{pa}/{name}");
    let r = fx
        .call(
            "PUT",
            &target,
            Some(&fx.a),
            Some(script),
            &format!("Content-Type: {content_type}\r\n"),
        )
        .await;
    assert!(is_success(r.status), "{name} written: {}", r.status);
    for field in [
        "content-security-policy",
        "x-content-type-options",
        "cache-control",
    ] {
        assert_eq!(field_values(&r, field).len(), 1, "{name} PUT: one {field}");
    }
    assert_only_listed_fields(&r, &format!("{name} PUT"));

    for dest in [
        "document",
        "script",
        "style",
        "iframe",
        "serviceworker",
        "image",
    ] {
        let r = fx
            .call(
                "GET",
                &target,
                None,
                None,
                &format!("Sec-Fetch-Dest: {dest}\r\nSec-Fetch-Site: same-origin\r\n"),
            )
            .await;
        assert_eq!(r.status, 401, "{name} unsigned as {dest}");
        assert!(
            !r.body.windows(6).any(|w| w == b"script"),
            "{name} unsigned as {dest}: none of the file"
        );
    }

    for method in ["GET", "HEAD"] {
        let r = fx.call(method, &target, Some(&fx.a), None, "").await;
        assert_eq!(r.status, 200, "{name} signed {method}");
        assert_only_listed_fields(&r, &format!("{name} {method}"));
        assert_eq!(
            r.header("content-type"),
            Some(content_type),
            "{name} {method}: the stored type"
        );
        assert!(
            r.header("etag").is_some(),
            "{name} {method}: the pod server's ETag is relayed"
        );
        assert_eq!(
            field_values(&r, "content-security-policy"),
            ["sandbox"],
            "{name} {method}: sandboxed"
        );
        assert_eq!(
            field_values(&r, "x-content-type-options"),
            ["nosniff"],
            "{name} {method}: nosniff"
        );
        assert_eq!(
            field_values(&r, "cache-control"),
            ["no-store"],
            "{name} {method}: no-store"
        );
        for gone in [
            "service-worker-allowed",
            "access-control-allow-origin",
            "set-cookie",
        ] {
            assert!(
                field_values(&r, gone).is_empty(),
                "{name} {method}: no {gone}"
            );
        }
        if method == "GET" {
            assert_eq!(r.body, script, "{name}: the stored bytes");
        }
    }
    // A refusal from the pod server is confined as well.
    let r = fx.call("GET", &target, Some(&fx.b), None, "").await;
    assert!(
        matches!(r.status, 403 | 404),
        "{name}: B is refused: {}",
        r.status
    );
    assert_eq!(
        field_values(&r, "content-security-policy"),
        ["sandbox"],
        "{name}: refusal sandboxed"
    );
    assert_only_listed_fields(&r, &format!("{name} refused"));
}

/// WS68, WS69 and WS61 against the real pod server: an HTML file with a
/// script, stored in a member's pod, cannot be loaded by a browser as a
/// document, a script or a worker (no signature, so 401 whatever the fetch
/// metadata says); read with a signature it comes back sandboxed, not to be
/// sniffed and not to be cached, whatever the pod server set; and the front
/// page and its assets are answered by the gate while nothing under
/// `/_stratum` is.
#[tokio::test(flavor = "multi_thread")]
async fn ws68_a_members_file_on_the_pages_origin_through_the_real_pod_server() {
    let fx = Fixture::start().await;
    for (name, content_type) in [("evil.html", "text/html"), ("evil.js", "text/javascript")] {
        assert_file_is_confined(&fx, name, content_type).await;
    }

    // The front page is the gate's own, beside the real pod server.
    let page = fx.call("GET", "/", None, None, "").await;
    assert_eq!(page.status, 200, "the page");
    assert_eq!(
        page.header("content-type"),
        Some("text/html; charset=utf-8"),
        "html"
    );
    let policy = page.header("content-security-policy").expect("policy");
    assert!(
        policy.contains(&format!("script-src {ORIGIN}/_stratum/assets/ ")),
        "the policy names the canonical origin: {policy}"
    );
    let body = String::from_utf8(page.body).expect("UTF-8");
    let at = body.find("/_stratum/assets/").expect("an asset reference");
    let reference: String = body[at..]
        .chars()
        .take_while(|c| !matches!(c, '"' | '\'' | ' ' | '>'))
        .collect();
    let asset = fx.call("GET", &reference, None, None, "").await;
    assert_eq!(asset.status, 200, "{reference}");
    for target in [
        "/_stratum/x",
        "/_stratum/assets/0000000000000000/app.css",
        "/index.html",
    ] {
        let r = fx.call("GET", target, Some(&fx.a), None, "").await;
        assert_eq!(r.status, 404, "{target}");
        assert_eq!(
            r.header("content-type"),
            Some("application/json"),
            "{target}: the gate's own 404"
        );
    }
    let log = String::from_utf8(fx.log.0.lock().expect("lock").clone()).expect("utf-8");
    let decisions: Vec<String> = log
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|l| l["route"] == "web")
        .map(|l| l["decision"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(
        decisions,
        ["web_page", "web_asset", "not_found", "not_found"],
        "the web routes were decided by the gate"
    );
}

/// Forum tier FT29: the pod image's server is built without the `git`
/// feature. Through the gate, the owner's signed `GET` of
/// `/pods/<pk>/_git/status` is an ordinary read of a resource that does not
/// exist (404), and `GET /pods/<pk>/x/info/refs` is the server's 501 for a
/// git protocol path it was not built with.
#[tokio::test(flavor = "multi_thread")]
async fn ft29_the_pod_server_is_built_without_git() {
    let fx = Fixture::start().await;
    let a = fx.a.public().to_hex();
    let status = fx
        .call(
            "GET",
            &format!("/pods/{a}/_git/status"),
            Some(&fx.a),
            None,
            "",
        )
        .await;
    assert_eq!(
        status.status,
        404,
        "an ordinary missing resource: {}",
        String::from_utf8_lossy(&status.body)
    );
    let refs = fx
        .call(
            "GET",
            &format!("/pods/{a}/x/info/refs"),
            Some(&fx.a),
            None,
            "",
        )
        .await;
    assert_eq!(
        refs.status,
        501,
        "git is not compiled in: {}",
        String::from_utf8_lossy(&refs.body)
    );
}
