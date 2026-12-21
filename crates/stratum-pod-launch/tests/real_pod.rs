//! The launcher in front of the real `solid-pod-rs-server` (E2.17).
//!
//! The server executable is named by `STRATUM_TEST_POD_SERVER`; this target
//! fails, and does not skip, when the variable is unset. The launcher is
//! started with every opening setting in its own environment, and the test
//! checks over HTTP that registration is still closed and that the admin
//! route works with the key from the control directory only.

use std::fs::{self, File, OpenOptions};
use std::io::{Read as _, Write as _};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use stratum_pod_launch::{ADMIN_KEY_FILE, CANONICAL_ORIGIN_FILE, SERVER_ENV_NAMES};

const LAUNCHER: &str = env!("CARGO_BIN_EXE_stratum-pod-launch");
const SERVER_VAR: &str = "STRATUM_TEST_POD_SERVER";
const ORIGIN: &str = "https://stratum.visionclaw.pro";
const KEY: &str = "5ec2e75ec2e75ec2e75ec2e75ec2e75ec2e75ec2e75ec2e75ec2e75ec2e75ec2";
const OWNER: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
/// How long a debug build of the server may take to answer its first request.
const START_LIMIT: Duration = Duration::from_secs(60);
/// Per-request socket timeout.
const IO_TIMEOUT: Duration = Duration::from_secs(10);

/// Kills the server (which is the launcher process, after `exec`) however
/// the test ends.
struct Server {
    child: Child,
    log: PathBuf,
}

impl Server {
    fn log(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Response {
    status: u16,
    body: String,
}

/// One HTTP/1.0 request over a fresh connection. HTTP/1.0 rules out a
/// chunked response, so the body is everything after the headers.
fn request(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> std::io::Result<Response> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let length = body.len().to_string();
    let fixed = [
        ("Host", format!("127.0.0.1:{port}")),
        ("Accept", "application/json".to_owned()),
        ("Content-Length", length),
    ];
    let mut head = format!("{method} {path} HTTP/1.0\r\n");
    let all = fixed
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .chain(headers.iter().copied());
    for (name, value) in all {
        head.extend([name, ": ", value, "\r\n"]);
    }
    head.push_str("\r\n");
    head.push_str(body);
    stream.write_all(head.as_bytes())?;
    stream.shutdown(Shutdown::Write)?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let raw = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((raw.as_str(), ""));
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| std::io::Error::other(format!("no status line in {head:?}")))?;
    Ok(Response {
        status,
        body: body.to_owned(),
    })
}

fn put(dir: &Path, name: &str, contents: &str, mode: u32) {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(dir.join(name))
        .expect("create control file");
    file.write_all(contents.as_bytes())
        .expect("write control file");
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
    listener.local_addr().expect("local address").port()
}

fn server_path() -> PathBuf {
    let Some(path) = std::env::var_os(SERVER_VAR) else {
        panic!(
            "{SERVER_VAR} is not set. This test needs the real pod server: set it to the absolute \
             path of a solid-pod-rs-server 0.5.0-alpha.29 binary and run again."
        );
    };
    let path = PathBuf::from(path);
    assert!(
        path.is_absolute(),
        "{SERVER_VAR} must be an absolute path, got {}",
        path.display()
    );
    assert!(
        path.is_file(),
        "{SERVER_VAR} names no file: {}",
        path.display()
    );
    path
}

/// The NUL-separated entries of a `/proc/<pid>/` file.
fn proc_entries(pid: u32, file: &str) -> Vec<String> {
    let bytes = fs::read(format!("/proc/{pid}/{file}")).expect("read /proc entry");
    bytes
        .split(|&b| b == 0)
        .filter(|entry| !entry.is_empty())
        .map(|entry| String::from_utf8_lossy(entry).into_owned())
        .collect()
}

/// Starts the launcher in front of the real server with every hostile
/// setting in the launcher's own environment.
fn start(server: &Path, control: &Path, pod_root: &Path, port: u16, log: PathBuf) -> Server {
    let log_file = File::create(&log).expect("create log");
    let child = Command::new(LAUNCHER)
        .arg("--control-dir")
        .arg(control)
        .arg("--pod-root")
        .arg(pod_root)
        .args(["--listen-host", "127.0.0.1"])
        .args(["--listen-port", &port.to_string()])
        .arg("--server")
        .arg(server)
        .args(["--wait-secs", "10"])
        // Everything that would open registration, load a config file that
        // does not exist, or replace the admin key, if it were inherited.
        // `true`, not `1`: this server version refuses to start on
        // `JSS_OPEN_REGISTRATION=1`, so `1` would test a crash, not an
        // open registration. Both opening values were seen to open it when
        // passed to the server directly (pod-launch-build.md).
        .env("JSS_OPEN_REGISTRATION", "true")
        .env("JSS_INVITE_ONLY", "false")
        .env("JSS_CONFIG", "/x")
        .env("SOLID_ADMIN_KEY", "wrong")
        .env("JSS_TRUST_PROXY", "true")
        .env("JSS_NIP98_LOCAL_CLIENTS", "true")
        .env("JSS_MCP", "true")
        .env("HOME", "/home/someone")
        .stdin(Stdio::null())
        .stdout(log_file.try_clone().expect("clone log handle"))
        .stderr(log_file)
        .spawn()
        .expect("spawn launcher");
    Server { child, log }
}

/// Polls `NodeInfo` until the server answers, failing if it exits first or
/// takes longer than [`START_LIMIT`].
fn first_nodeinfo(pod: &mut Server, port: u16) -> Response {
    let start = Instant::now();
    loop {
        if let Some(status) = pod.child.try_wait().expect("try_wait") {
            panic!(
                "pod server exited with {status} before answering; log:\n{}",
                pod.log()
            );
        }
        match request(port, "GET", "/.well-known/nodeinfo/2.1", &[], "") {
            Ok(response) => return response,
            Err(err) => {
                assert!(
                    start.elapsed() < START_LIMIT,
                    "no answer on port {port} after {START_LIMIT:?} ({err}); log:\n{}",
                    pod.log()
                );
                thread::sleep(Duration::from_millis(250));
            }
        }
    }
}

/// The launcher exec'd: its process is now the server, with no arguments
/// and exactly the eight variables.
fn assert_process_is_bare_server(pid: u32, server: &Path) {
    let exe = fs::read_link(format!("/proc/{pid}/exe")).expect("read /proc exe link");
    assert_eq!(
        fs::canonicalize(&exe).expect("canonical exe"),
        fs::canonicalize(server).expect("canonical server"),
        "process {pid} is not the pod server"
    );
    let cmdline = proc_entries(pid, "cmdline");
    assert_eq!(cmdline.len(), 1, "the server got arguments: {cmdline:?}");
    let mut names: Vec<String> = proc_entries(pid, "environ")
        .into_iter()
        .map(|entry| {
            entry
                .split_once('=')
                .map_or(entry.clone(), |(name, _)| name.to_owned())
        })
        .collect();
    names.sort();
    let mut want: Vec<String> = SERVER_ENV_NAMES
        .iter()
        .map(|&name| name.to_owned())
        .collect();
    want.sort();
    assert_eq!(names, want, "the server's initial environment");
}

fn json(response: &Response, what: &str) -> serde_json::Value {
    serde_json::from_str(&response.body)
        .unwrap_or_else(|e| panic!("{what} is not JSON ({e}): {}", response.body))
}

#[test]
fn real_pod_server_starts_closed_under_the_launcher() {
    let server = server_path();
    let control = tempfile::tempdir().expect("tempdir");
    let pod_root = tempfile::tempdir().expect("tempdir");
    let logs = tempfile::tempdir().expect("tempdir");
    put(
        control.path(),
        CANONICAL_ORIGIN_FILE,
        &format!("{ORIGIN}\n"),
        0o644,
    );
    put(control.path(), ADMIN_KEY_FILE, &format!("{KEY}\n"), 0o600);
    let port = free_port();
    let mut pod = start(
        &server,
        control.path(),
        pod_root.path(),
        port,
        logs.path().join("server.log"),
    );
    let nodeinfo = first_nodeinfo(&mut pod, port);
    assert_process_is_bare_server(pod.child.id(), &server);

    // NodeInfo reports registration closed.
    assert_eq!(
        nodeinfo.status, 200,
        "NodeInfo status; body {}",
        nodeinfo.body
    );
    assert_eq!(
        json(&nodeinfo, "NodeInfo").get("openRegistrations"),
        Some(&serde_json::Value::Bool(false)),
        "NodeInfo: {}",
        nodeinfo.body
    );

    // Registration is refused, and creates nothing. The body must parse,
    // or the server answers 400 before its registration check.
    let register = request(
        port,
        "POST",
        "/.pods",
        &[("Content-Type", "application/json")],
        r#"{"name":"intruder"}"#,
    )
    .expect("POST /.pods");
    assert_eq!(register.status, 403, "POST /.pods body {}", register.body);
    assert!(
        !pod_root.path().join("intruder").exists(),
        "POST /.pods created a pod"
    );

    // The key from the launcher's own environment does not work...
    let provision = format!("/_admin/provision/{OWNER}");
    let wrong = request(
        port,
        "POST",
        &provision,
        &[("x-pod-admin-key", "wrong")],
        "",
    )
    .expect("provision with wrong key");
    assert_eq!(
        wrong.status, 403,
        "provision with the inherited key; body {}",
        wrong.body
    );

    // ...and the key from the control directory does.
    let provisioned =
        request(port, "POST", &provision, &[("x-pod-admin-key", KEY)], "").expect("provision");
    assert_eq!(
        provisioned.status, 200,
        "provision body {}",
        provisioned.body
    );
    assert_eq!(
        json(&provisioned, "provision answer")
            .get("podUrl")
            .and_then(serde_json::Value::as_str),
        Some(format!("{ORIGIN}/pods/{OWNER}/").as_str()),
        "provision answer {}",
        provisioned.body
    );

    let log = pod.log();
    assert!(
        log.contains("control files ready"),
        "launcher proceed line missing; log:\n{log}"
    );
    assert!(
        !log.contains(KEY),
        "the admin key appears in the launcher or server log"
    );
    drop(pod);
}
