//! The three long-running processes (`stratumd`, the pod server through
//! `stratum-pod-launch`, and `stratum-gate`) in their own directories, and
//! the `stratum` client driving them.

use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use stratum_node_core::NostrSecretKey;
use tempfile::TempDir;

use super::binaries::binaries;
use super::http::{self, Response};
use super::process::{Proc, Stream};
use super::{eventually, now_secs, path_str, random_hex16, write_file, AUTHORITY, ORIGIN};

/// How long a process may take to start and announce itself.
const START: Duration = Duration::from_secs(30);

/// The longest path a Unix socket address can hold, less its terminator.
const SUN_PATH_MAX: usize = 107;

/// One node's directories, all under one temporary root.
#[derive(Debug)]
pub(crate) struct Dirs {
    pub(crate) state: PathBuf,
    pub(crate) run: PathBuf,
    pub(crate) control: PathBuf,
    pub(crate) pods: PathBuf,
    pub(crate) backups: PathBuf,
    pub(crate) work: PathBuf,
    pub(crate) logs: PathBuf,
    /// Held so the directories live as long as the stack.
    _root: TempDir,
}

impl Dirs {
    /// Fresh, empty directories. The state directory is left for
    /// `stratumd` (or `stratumd restore`) to create.
    pub(crate) fn new() -> Self {
        let root = tempfile::Builder::new()
            .prefix("e2e")
            .tempdir()
            .expect("temp dir");
        let at = |name: &str| root.path().join(name);
        let dirs = Self {
            state: at("state"),
            run: at("run"),
            control: at("control"),
            pods: at("pods"),
            backups: at("backups"),
            work: at("work"),
            logs: at("logs"),
            _root: root,
        };
        for dir in [
            &dirs.run,
            &dirs.control,
            &dirs.pods,
            &dirs.backups,
            &dirs.work,
            &dirs.logs,
        ] {
            std::fs::create_dir(dir).expect("create dir");
        }
        let socket = dirs.run.join("tenant.sock");
        assert!(
            socket.as_os_str().len() <= SUN_PATH_MAX,
            "socket path {} is longer than a Unix socket address allows; set TMPDIR to a shorter directory",
            socket.display()
        );
        dirs
    }
}

/// The outcome of one `stratum` run.
#[derive(Debug)]
pub(crate) struct Run {
    pub(crate) args: Vec<String>,
    pub(crate) code: i32,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

impl Run {
    /// Asserts exit status 0.
    #[track_caller]
    pub(crate) fn ok(self) -> Self {
        self.code(0)
    }

    /// Asserts exit status `code`.
    #[track_caller]
    pub(crate) fn code(self, code: i32) -> Self {
        assert_eq!(self.code, code, "exit status of {self}");
        self
    }

    /// Standard output parsed as JSON.
    #[track_caller]
    pub(crate) fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.stdout).unwrap_or_else(|err| panic!("JSON from {self}: {err}"))
    }

    /// Both outputs, for searching.
    pub(crate) fn text(&self) -> String {
        format!("{}\n{}", self.stdout, self.stderr)
    }
}

impl std::fmt::Display for Run {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "`stratum {}` exited {}\n--- stdout\n{}\n--- stderr\n{}",
            self.args.join(" "),
            self.code,
            self.stdout,
            self.stderr
        )
    }
}

/// Runs the real client with `args`, with none of its environment
/// variables inherited.
pub(crate) fn stratum(args: &[&str]) -> Run {
    let output = Command::new(&binaries().stratum)
        .args(args)
        .env_remove("STRATUM_URL")
        .env_remove("STRATUM_KEY_FILE")
        .env_remove("STRATUM_ORIGIN")
        .env_remove("STRATUM_CONNECT")
        .output()
        .expect("run stratum");
    Run {
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// A tenant: a throwaway key made by `stratum key generate`.
#[derive(Debug)]
pub(crate) struct Tenant {
    pub(crate) name: String,
    pub(crate) key: PathBuf,
    pub(crate) did: String,
    pub(crate) pk: String,
    pub(crate) secret: NostrSecretKey,
}

impl Tenant {
    /// Generates a key into a new file in `dir`.
    pub(crate) fn generate(name: &str, dir: &Path) -> Self {
        let key = dir.join(format!("{name}.nsec"));
        let run = stratum(&["--json", "key", "generate", "--out", path_str(&key)]).ok();
        let did = run.json()["did"].as_str().expect("did").to_owned();
        let pk = did
            .strip_prefix("did:nostr:")
            .expect("did:nostr")
            .to_owned();
        let nsec = std::fs::read_to_string(&key).expect("read key");
        let secret = NostrSecretKey::from_nsec(nsec.trim()).expect("nsec");
        Self {
            name: name.to_owned(),
            key,
            did,
            pk,
            secret,
        }
    }

    /// `/pods/<pk>/` followed by `rest`.
    pub(crate) fn pod(&self, rest: &str) -> String {
        format!("/pods/{}/{rest}", self.pk)
    }

    /// The root ACL, `/pods/<pk>.acl`.
    pub(crate) fn root_acl(&self) -> String {
        format!("/pods/{}.acl", self.pk)
    }
}

/// A picked loopback port that was free a moment ago. The launcher refuses
/// port 0, so the test chooses one.
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("addr")
        .port()
}

/// A node: its directories and its three processes.
#[derive(Debug)]
pub(crate) struct Stack {
    pub(crate) pod_port: u16,
    pub(crate) node_did: String,
    pub(crate) admin_key: PathBuf,
    pub(crate) gate_boot: String,
    gate_started: Option<Instant>,
    api: Option<SocketAddr>,
    gate_addr: Option<SocketAddr>,
    controller: Option<Proc>,
    pod: Option<Proc>,
    gate: Option<Proc>,
    // Last, so the processes above are killed before the directories go.
    pub(crate) dirs: Dirs,
}

impl Stack {
    /// A node claimed by a fresh administrator key, with the canonical
    /// origin, a backup directory and `sets` in the claim, every process
    /// running and the gate holding its first directory.
    pub(crate) fn fresh(sets: &[&str]) -> Self {
        let mut stack = Self::start_unclaimed();
        let mut all = vec![
            format!("node.canonical_origin={ORIGIN}"),
            format!("storage.backup_dir={}", stack.dirs.backups.display()),
        ];
        all.extend(sets.iter().map(|set| (*set).to_owned()));
        stack.claim(&all);
        stack.wait_ready();
        stack
    }

    /// Fresh directories, the three processes started and an administrator
    /// key generated; the node is not claimed.
    pub(crate) fn start_unclaimed() -> Self {
        let dirs = Dirs::new();
        let admin_key = dirs.work.join("admin.nsec");
        stratum(&["key", "generate", "--out", path_str(&admin_key)]).ok();
        let mut stack = Self::on(dirs, admin_key);
        stack.start_controller();
        stack.start_pod();
        stack.start_gate();
        stack
    }

    /// A stack over existing directories, with no process running.
    pub(crate) fn on(dirs: Dirs, admin_key: PathBuf) -> Self {
        Self {
            pod_port: free_port(),
            node_did: String::new(),
            admin_key,
            gate_boot: String::new(),
            gate_started: None,
            api: None,
            gate_addr: None,
            controller: None,
            pod: None,
            gate: None,
            dirs,
        }
    }

    /// Claims the node with the bootstrap token and the administrator key.
    pub(crate) fn claim(&self, sets: &[String]) {
        let token = self.dirs.state.join("bootstrap-token");
        let mut args = vec![
            "setup".to_owned(),
            "--token-file".to_owned(),
            path_str(&token).to_owned(),
            "--expect-node".to_owned(),
            self.node_did.clone(),
            "--yes".to_owned(),
        ];
        for set in sets {
            args.push("--set".to_owned());
            args.push(set.clone());
        }
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        self.admin(&refs).ok();
    }

    /// Starts `stratumd serve` with the pod flags and waits for it to
    /// announce its address.
    pub(crate) fn start_controller(&mut self) {
        assert!(self.controller.is_none(), "controller already running");
        let mut command = Command::new(&binaries().stratumd);
        command
            .arg("serve")
            .arg("--state-dir")
            .arg(&self.dirs.state)
            .args(["--listen", "127.0.0.1:0"])
            .arg("--run-dir")
            .arg(&self.dirs.run)
            .arg("--control-dir")
            .arg(&self.dirs.control)
            .arg("--pod-upstream")
            .arg(format!("127.0.0.1:{}", self.pod_port))
            .arg("--pod-data-dir")
            .arg(&self.dirs.pods);
        let mut proc = Proc::spawn("stratumd", command, &self.dirs.logs);
        let (addr, did) = proc.wait_line(Stream::Stdout, START, |line| {
            let rest = line.strip_prefix("listening on http://")?;
            let (addr, did) = rest.split_once(" node ")?;
            Some((addr.parse::<SocketAddr>().ok()?, did.to_owned()))
        });
        if !self.node_did.is_empty() {
            assert_eq!(self.node_did, did, "the node keeps its identity");
        }
        self.node_did = did;
        self.api = Some(addr);
        self.controller = Some(proc);
    }

    /// Stops `stratumd` with SIGTERM and asserts it exited cleanly.
    pub(crate) fn stop_controller(&mut self) {
        let mut proc = self.controller.take().expect("controller running");
        let status = proc.terminate().expect("controller status");
        assert!(
            status.success(),
            "stratumd exits cleanly: {status}\n{}",
            proc.logs()
        );
        self.api = None;
    }

    /// Starts the pod server through `stratum-pod-launch`. The launcher is
    /// given the two settings that would open registration, and a config
    /// file, in its own environment; none may reach the server (E2.17).
    pub(crate) fn start_pod(&mut self) {
        assert!(self.pod.is_none(), "pod server already running");
        let bins = binaries();
        let mut command = Command::new(&bins.launch);
        command
            .arg("--control-dir")
            .arg(&self.dirs.control)
            .arg("--pod-root")
            .arg(&self.dirs.pods)
            .args(["--listen-host", "127.0.0.1"])
            .arg("--listen-port")
            .arg(self.pod_port.to_string())
            .arg("--server")
            .arg(&bins.pod_server)
            .args(["--log-level", "warn"])
            .env("JSS_OPEN_REGISTRATION", "true")
            .env("JSS_INVITE_ONLY", "false")
            .env("JSS_CONFIG", self.dirs.work.join("hostile-config.json"))
            .env("JSS_TRUST_PROXY", "true");
        write_file(
            &self.dirs.work.join("hostile-config.json"),
            br#"{"openRegistrations":true,"inviteOnly":false}"#,
        );
        self.pod = Some(Proc::spawn("pod", command, &self.dirs.logs));
    }

    /// Kills the pod server.
    pub(crate) fn stop_pod(&mut self) {
        let mut proc = self.pod.take().expect("pod server running");
        proc.kill();
        let addr = self.pod_addr();
        eventually("the pod port to close", START, || {
            TcpStream::connect(addr).is_err().then_some(())
        });
    }

    /// The pod server's process ID (the launcher's, which it replaced).
    pub(crate) fn pod_pid(&self) -> u32 {
        self.pod.as_ref().expect("pod server running").pid()
    }

    /// Starts the gate and waits for it to announce its address.
    pub(crate) fn start_gate(&mut self) {
        assert!(self.gate.is_none(), "gate already running");
        let mut command = Command::new(&binaries().gate);
        command
            .args(["--listen", "127.0.0.1:0"])
            .arg("--upstream")
            .arg(format!("127.0.0.1:{}", self.pod_port))
            .arg("--run-dir")
            .arg(&self.dirs.run);
        self.gate_started = Some(Instant::now());
        let mut proc = Proc::spawn("gate", command, &self.dirs.logs);
        let (addr, boot) = proc.wait_line(Stream::Stderr, START, |line| {
            let rest = line.split_once("stratum-gate listening addr=")?.1;
            let (addr, boot) = rest.split_once(" boot=")?;
            Some((addr.parse::<SocketAddr>().ok()?, boot.trim().to_owned()))
        });
        self.gate_addr = Some(addr);
        self.gate_boot = boot;
        self.gate = Some(proc);
    }

    /// Waits until the gate has run for longer than the 60 s in which it
    /// reports itself tainted (E2.23), so a backup can drain it.
    pub(crate) fn wait_gate_untainted(&self) {
        let started = self.gate_started.expect("gate started");
        eventually(
            "the gate's first minute to pass",
            Duration::from_secs(90),
            || (started.elapsed() > Duration::from_secs(61)).then_some(()),
        );
    }

    /// Stops the gate with SIGTERM.
    pub(crate) fn stop_gate(&mut self) {
        let mut proc = self.gate.take().expect("gate running");
        proc.terminate();
        self.gate_addr = None;
    }

    /// Stops every process.
    pub(crate) fn stop_all(&mut self) {
        if self.gate.is_some() {
            self.stop_gate();
        }
        if self.controller.is_some() {
            self.stop_controller();
        }
        if self.pod.is_some() {
            self.stop_pod();
        }
    }

    /// The gate's process ID.
    pub(crate) fn gate_pid(&self) -> u32 {
        self.gate.as_ref().expect("gate running").pid()
    }

    /// The gate's request log so far.
    pub(crate) fn gate_log(&self) -> String {
        self.gate
            .as_ref()
            .expect("gate running")
            .read(Stream::Stdout)
    }

    /// How many times the gate has logged reconnecting its directory
    /// client to the controller.
    pub(crate) fn gate_reconnections(&self) -> usize {
        self.gate
            .as_ref()
            .expect("gate running")
            .read(Stream::Stderr)
            .matches("directory client reconnected to the controller")
            .count()
    }

    /// Every process's output, for failure messages.
    pub(crate) fn logs(&self) -> String {
        [&self.controller, &self.pod, &self.gate]
            .into_iter()
            .flatten()
            .map(Proc::logs)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Waits until the pod server answers on its port and the gate holds a
    /// directory naming the canonical origin (the notice route answers 200
    /// through it).
    pub(crate) fn wait_ready(&mut self) {
        let addr = self.pod_addr();
        let pod = self.pod.as_mut().expect("pod server running");
        eventually("the pod server to listen", START, || {
            if let Some(status) = pod.exited() {
                panic!("the pod server exited ({status}):\n{}", pod.logs());
            }
            TcpStream::connect(addr).is_ok().then_some(())
        });
        self.wait_gate_ready();
    }

    /// Waits until the gate forwards the notice route with 200.
    pub(crate) fn wait_gate_ready(&self) {
        let gate = self.gate();
        let request = http::request("GET", "/api/v1/admission/notice", AUTHORITY, &[], None);
        let deadline = Instant::now() + START;
        while http::try_exchange(gate, &request).is_none_or(|response| response.status != 200) {
            assert!(
                Instant::now() < deadline,
                "the gate held no directory within {START:?}:\n{}",
                self.logs()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The loopback API's URL.
    pub(crate) fn api_url(&self) -> String {
        format!("http://{}", self.api.expect("controller running"))
    }

    /// The gate's address.
    pub(crate) fn gate(&self) -> SocketAddr {
        self.gate_addr.expect("gate running")
    }

    /// The pod server's address.
    pub(crate) fn pod_addr(&self) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], self.pod_port))
    }

    /// Runs `stratum` as the administrator against the loopback API.
    pub(crate) fn admin(&self, args: &[&str]) -> Run {
        let url = self.api_url();
        let mut all = vec!["--url", &url, "--key-file", path_str(&self.admin_key)];
        all.extend_from_slice(args);
        stratum(&all)
    }

    /// Runs `stratum` as `tenant`, with `--origin` and `--connect` after
    /// `args`.
    pub(crate) fn tenant(&self, tenant: &Tenant, args: &[&str]) -> Run {
        let connect = self.gate().to_string();
        let mut all = vec!["--key-file", path_str(&tenant.key)];
        all.extend_from_slice(args);
        all.extend_from_slice(&["--origin", ORIGIN, "--connect", &connect]);
        stratum(&all)
    }

    /// A new tenant key in this node's work directory.
    pub(crate) fn new_tenant(&self, name: &str) -> Tenant {
        Tenant::generate(name, &self.dirs.work)
    }

    /// Issues an invitation for `did` and returns its identifier.
    pub(crate) fn invite_did(&self, did: &str, extra: &[&str]) -> String {
        let mut args = vec!["--json", "invite", "create", did];
        args.extend_from_slice(extra);
        let run = self.admin(&args).ok();
        let json = run.json();
        assert_eq!(json["subject"], did, "{run}");
        assert_eq!(json["origin"], ORIGIN, "{run}");
        assert_eq!(json["node"], self.node_did.as_str(), "{run}");
        json["invitation"].as_str().expect("invitation").to_owned()
    }

    /// Issues an invitation for `tenant`.
    pub(crate) fn invite(&self, tenant: &Tenant) -> String {
        self.invite_did(&tenant.did, &[])
    }

    /// Runs `stratum join --yes --json` as `tenant`.
    pub(crate) fn join(&self, tenant: &Tenant, invitation: &str, extra: &[&str]) -> Run {
        let mut args = vec![
            "--json",
            "join",
            "--invitation",
            invitation,
            "--node",
            &self.node_did,
            "--yes",
        ];
        args.extend_from_slice(extra);
        self.tenant(tenant, &args)
    }

    /// Invites `tenant` and joins: the tenant ends `active`.
    pub(crate) fn admit(&self, tenant: &Tenant) {
        let invitation = self.invite(tenant);
        let run = self.join(tenant, &invitation, &[]).ok();
        let json = run.json();
        assert_eq!(json["state"], "active", "{run}");
        assert_eq!(
            json["pod_url"],
            format!("{ORIGIN}{}", tenant.pod("")),
            "{run}"
        );
    }

    /// `member list --json`.
    pub(crate) fn members(&self) -> serde_json::Value {
        self.admin(&["--json", "member", "list"]).ok().json()
    }

    /// The state `member list` reports for `did`, if it lists it.
    pub(crate) fn member_state(&self, did: &str) -> Option<String> {
        self.members()["members"]
            .as_array()
            .expect("members")
            .iter()
            .find(|member| member["did"] == did)
            .map(|member| member["state"].as_str().expect("state").to_owned())
    }

    /// The state `invite list` reports for `invitation`.
    pub(crate) fn invitation_state(&self, invitation: &str) -> String {
        let run = self.admin(&["--json", "invite", "list"]).ok();
        run.json()["invitations"]
            .as_array()
            .expect("invitations")
            .iter()
            .find(|entry| entry["invitation"] == invitation)
            .and_then(|entry| entry["state"].as_str())
            .unwrap_or_else(|| panic!("{invitation} is listed: {run}"))
            .to_owned()
    }

    /// `pod put` of `bytes` to `path` as `tenant`.
    pub(crate) fn put(&self, tenant: &Tenant, path: &str, bytes: &[u8]) -> Run {
        let file = self.dirs.work.join(format!("upload-{}", random_hex16()));
        write_file(&file, bytes);
        self.tenant(tenant, &["pod", "put", path, path_str(&file)])
    }

    /// `pod get -o` of `path` as `tenant`: the bytes, or the failed run.
    pub(crate) fn get(&self, tenant: &Tenant, path: &str) -> Result<Vec<u8>, Run> {
        let file = self.dirs.work.join(format!("download-{}", random_hex16()));
        let run = self.tenant(tenant, &["pod", "get", path, "-o", path_str(&file)]);
        if run.code == 0 {
            Ok(std::fs::read(&file).expect("downloaded file"))
        } else {
            Err(run)
        }
    }

    /// A request signed by `tenant` over `<origin><target>` at the current
    /// second, sent raw to the gate.
    pub(crate) fn signed(
        &self,
        tenant: &Tenant,
        method: &str,
        target: &str,
        body: Option<&[u8]>,
    ) -> Response {
        let url = format!("{ORIGIN}{target}");
        let authorization = http::sign(&tenant.secret, method, &url, body, now_secs());
        let mut headers = vec![("Authorization", authorization.as_str())];
        if body.is_some() {
            headers.push(("Content-Type", "application/octet-stream"));
        }
        http::exchange(
            self.gate(),
            &http::request(method, target, AUTHORITY, &headers, body),
        )
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        // Gate first, so no request reaches a half-stopped node.
        for proc in [&mut self.gate, &mut self.controller, &mut self.pod]
            .into_iter()
            .flatten()
        {
            proc.kill();
        }
    }
}
