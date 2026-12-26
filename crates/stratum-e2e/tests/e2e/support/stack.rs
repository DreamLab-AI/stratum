//! The three long-running processes (`stratumd`, the pod server through
//! `stratum-pod-launch`, and `stratum-gate`) in their own directories, and
//! the `stratum` client driving them.

use std::ffi::OsString;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use stratum_node_core::{
    admission_notice_v1_sha256, AdmissionClaim, AdmissionFields, DidNostr, InvitationId,
    NostrSecretKey,
};
use tempfile::TempDir;

use super::binaries::binaries;
use super::http::{self, Response};
use super::process::{Proc, Stream};
use super::proxy::Recorder;
use super::{eventually, now_secs, path_str, random_hex16, write_file, AUTHORITY, ORIGIN};

/// How long a process may take to start and announce itself.
const START: Duration = Duration::from_secs(30);

/// The longest path a Unix socket address can hold, less its terminator.
const SUN_PATH_MAX: usize = 107;

/// One node's directories, all under one temporary root.
#[derive(Debug)]
pub(crate) struct Dirs {
    pub(crate) state: PathBuf,
    pub(crate) keys: PathBuf,
    /// The signer's own volume: its post-quantum identity and the secrets
    /// (Step 4f, slice 2). Left for `stratum-signer` to create, mode 0700.
    pub(crate) secrets: PathBuf,
    pub(crate) signer_admin: PathBuf,
    pub(crate) signer_app: PathBuf,
    pub(crate) run: PathBuf,
    pub(crate) control: PathBuf,
    pub(crate) pods: PathBuf,
    pub(crate) backups: PathBuf,
    pub(crate) work: PathBuf,
    pub(crate) logs: PathBuf,
    /// Held so the directories live as long as the stack.
    root: TempDir,
}

impl Dirs {
    /// The temporary root holding every directory of this node.
    pub(crate) fn root(&self) -> &Path {
        self.root.path()
    }

    /// Fresh, empty directories. The state directory is left for
    /// `stratumd` (or `stratumd restore`) to create. `keys` is created with
    /// mode `0700` for `stratum-signer`.
    pub(crate) fn new() -> Self {
        use std::os::unix::fs::PermissionsExt as _;
        let dirs = Self::new_for_restore();
        std::fs::create_dir(&dirs.keys).expect("create keys dir");
        std::fs::set_permissions(&dirs.keys, std::fs::Permissions::from_mode(0o700))
            .expect("chmod keys dir");
        dirs
    }

    /// Fresh directories for `stratumd restore`, leaving both `state` and
    /// `keys` absent for restore to create.
    pub(crate) fn new_for_restore() -> Self {
        let root = tempfile::Builder::new()
            .prefix("e2e")
            .tempdir()
            .expect("temp dir");
        let at = |name: &str| root.path().join(name);
        let dirs = Self {
            state: at("state"),
            keys: at("keys"),
            secrets: at("secrets"),
            signer_admin: at("s-adm"),
            signer_app: at("s-app"),
            run: at("run"),
            control: at("control"),
            pods: at("pods"),
            backups: at("backups"),
            work: at("work"),
            logs: at("logs"),
            root,
        };
        for dir in [
            &dirs.signer_admin,
            &dirs.signer_app,
            &dirs.run,
            &dirs.control,
            &dirs.pods,
            &dirs.backups,
            &dirs.work,
            &dirs.logs,
        ] {
            std::fs::create_dir(dir).expect("create dir");
        }
        for socket in [
            dirs.run.join("tenant.sock"),
            dirs.signer_admin_sock(),
            dirs.signer_app_sock(),
        ] {
            assert!(
                socket.as_os_str().len() <= SUN_PATH_MAX,
                "socket path {} is longer than a Unix socket address allows; set TMPDIR to a shorter directory",
                socket.display()
            );
        }
        dirs
    }

    pub(crate) fn signer_admin_sock(&self) -> PathBuf {
        self.signer_admin.join("signer-admin.sock")
    }

    pub(crate) fn signer_app_sock(&self) -> PathBuf {
        self.signer_app.join("signer-app.sock")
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

    /// The `error.code` of a `--json` refusal, which the client prints on
    /// standard error as one JSON line.
    #[track_caller]
    pub(crate) fn error_code(&self) -> String {
        self.stderr
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .find_map(|value| value["error"]["code"].as_str().map(str::to_owned))
            .unwrap_or_else(|| panic!("a JSON error from {self}"))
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

    /// A request signed by this tenant with a fresh nonce tag, so no two
    /// are one event: the bytes [`Stack::signed_as`] sends.
    pub(crate) fn signed_request(
        &self,
        method: &str,
        target: &str,
        body: Option<(&[u8], &str)>,
    ) -> Vec<u8> {
        self.signed_request_with(method, target, body, &[])
    }

    /// As [`Tenant::signed_request`], with `extra` request fields added
    /// (a precondition, for instance).
    pub(crate) fn signed_request_with(
        &self,
        method: &str,
        target: &str,
        body: Option<(&[u8], &str)>,
        extra: &[(&str, &str)],
    ) -> Vec<u8> {
        let url = format!("{ORIGIN}{target}");
        let nonce = random_hex16();
        let authorization = http::sign_with_tags(
            &self.secret,
            method,
            &url,
            body.map(|(bytes, _)| bytes),
            now_secs(),
            &[["nonce", &nonce]],
        );
        let mut headers = vec![("Authorization", authorization.as_str())];
        if let Some((_, content_type)) = body {
            headers.push(("Content-Type", content_type));
        }
        headers.extend_from_slice(extra);
        http::request(
            method,
            target,
            AUTHORITY,
            &headers,
            body.map(|(bytes, _)| bytes),
        )
    }
}

/// The ports the pod server is given: below the kernel's ephemeral range
/// (32768 and up on Linux by default), so no listener that binds port 0
/// (a gate, a controller, a proxy, in this or a parallel test) can be
/// handed the port between the test choosing it and the launcher binding
/// it.
const POD_PORTS: std::ops::Range<u16> = 20_000..32_000;

/// A loopback port for the pod server that is free now. The launcher
/// refuses port 0, so the test chooses one. Ports are taken in turn from a
/// random starting point in [`POD_PORTS`], so parallel tests and parallel
/// test processes do not pick the same one. Any other listener a test must
/// name a port for in advance (a gate binary's addresses) takes one here
/// for the same reason.
pub(crate) fn free_port() -> u16 {
    use std::sync::atomic::{AtomicU16, Ordering};
    use std::sync::OnceLock;
    static NEXT: OnceLock<AtomicU16> = OnceLock::new();
    let span = POD_PORTS.end - POD_PORTS.start;
    let next = NEXT.get_or_init(|| {
        let [hi, lo] = [super::random_bytes(1)[0], super::random_bytes(1)[0]];
        AtomicU16::new(u16::from_be_bytes([hi, lo]) % span)
    });
    for _ in 0..span {
        let port = POD_PORTS.start + next.fetch_add(1, Ordering::Relaxed) % span;
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    panic!("no free loopback port in {POD_PORTS:?}");
}

/// How the gate, and the controller, reach the pod server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Upstream {
    /// Both straight to the pod server.
    Direct,
    /// The gate through a [`Recorder`] that keeps every byte it sends
    /// upstream; the controller straight to the pod server.
    Recorded,
    /// The gate and the controller each through a [`Recorder`] of its
    /// own, so every byte that reaches the pod server is seen.
    RecordedBoth,
}

/// A node: its directories and its four processes (`stratum-signer`,
/// `stratumd`, the pod server through `stratum-pod-launch`, and
/// `stratum-gate`).
#[derive(Debug)]
pub(crate) struct Stack {
    pub(crate) pod_port: u16,
    /// The gate's proxy-listener port, chosen once so that a pod proxy,
    /// which is told the address at its own start, still reaches a
    /// restarted gate.
    proxy_port: u16,
    /// Extra flags for every `stratumd serve` of this stack.
    controller_args: Vec<OsString>,
    /// The `--listen` value of every `stratumd serve` of this stack.
    controller_listen: String,
    pub(crate) node_did: String,
    pub(crate) admin_key: PathBuf,
    pub(crate) gate_boot: String,
    pub(crate) signer_boot: String,
    gate_started: Option<Instant>,
    api: Option<SocketAddr>,
    gate_addr: Option<SocketAddr>,
    proxy_gate_addr: Option<SocketAddr>,
    signer: Option<Proc>,
    controller: Option<Proc>,
    pod: Option<Proc>,
    gate: Option<Proc>,
    recorder: Option<Recorder>,
    controller_recorder: Option<Recorder>,
    // Last, so the processes above are killed before the directories go.
    pub(crate) dirs: Dirs,
}

impl Stack {
    /// A node claimed by a fresh administrator key, with the canonical
    /// origin, a backup directory and `sets` in the claim, every process
    /// running and the gate holding its first directory.
    pub(crate) fn fresh(sets: &[&str]) -> Self {
        Self::fresh_with(Upstream::Direct, sets)
    }

    /// As [`Stack::fresh`], with the gate's upstream chosen.
    pub(crate) fn fresh_with(upstream: Upstream, sets: &[&str]) -> Self {
        Self::fresh_inner(upstream, Vec::new(), sets)
    }

    fn fresh_inner(upstream: Upstream, controller_args: Vec<OsString>, sets: &[&str]) -> Self {
        let mut stack = Self::start_unclaimed_inner(upstream, controller_args);
        stack.claim_fresh(sets);
        stack
    }

    /// As [`Stack::start_unclaimed`], with `args` appended to every
    /// `stratumd serve`. The work stack starts its runner and proxy between
    /// this and [`Stack::claim_fresh`]: a controller with work flags
    /// reports `degraded` while either is unreachable, and `setup` claims
    /// only an `unconfigured` node.
    pub(crate) fn start_unclaimed_with_controller_args(args: Vec<OsString>) -> Self {
        Self::start_unclaimed_inner(Upstream::Direct, args)
    }

    /// Claims an unclaimed stack as [`Stack::fresh`] does (canonical
    /// origin, backup directory and `sets`) and waits until it is ready.
    pub(crate) fn claim_fresh(&mut self, sets: &[&str]) {
        let stack = self;
        let mut all = vec![
            format!("node.canonical_origin={ORIGIN}"),
            format!("storage.backup_dir={}", stack.dirs.backups.display()),
        ];
        // Mirror any `backup.age_recipients=...` into `stratum-signer` as well
        // so Step 2/3a backup tests configure both backup and signer recipients.
        for set in sets {
            if let Some(value) = set.strip_prefix("backup.age_recipients=") {
                let recipients: Vec<&str> = value
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                if !recipients.is_empty() {
                    stack.set_signer_recipients(&recipients);
                }
            }
        }
        all.extend(sets.iter().map(|set| (*set).to_owned()));
        stack.claim(&all);
        stack.wait_ready();
    }

    /// Fresh directories, the four processes started and an administrator
    /// key generated; the node is not claimed.
    pub(crate) fn start_unclaimed() -> Self {
        Self::start_unclaimed_with(Upstream::Direct)
    }

    /// As [`Stack::start_unclaimed`], with the gate's upstream chosen.
    pub(crate) fn start_unclaimed_with(upstream: Upstream) -> Self {
        Self::start_unclaimed_inner(upstream, Vec::new())
    }

    /// As [`Stack::start_unclaimed`], with `stratumd serve` given `listen`
    /// as `--listen` and `--bind-private-network`, so that it can be bound
    /// to a loopback address other than `127.0.0.1`.
    pub(crate) fn start_unclaimed_listening_on(listen: &str) -> Self {
        Self::start_unclaimed_listening(
            Upstream::Direct,
            vec![OsString::from("--bind-private-network")],
            listen,
        )
    }

    fn start_unclaimed_inner(upstream: Upstream, controller_args: Vec<OsString>) -> Self {
        Self::start_unclaimed_listening(upstream, controller_args, "127.0.0.1:0")
    }

    fn start_unclaimed_listening(
        upstream: Upstream,
        controller_args: Vec<OsString>,
        listen: &str,
    ) -> Self {
        let dirs = Dirs::new();
        let admin_key = dirs.work.join("admin.nsec");
        stratum(&["key", "generate", "--out", path_str(&admin_key)]).ok();
        let mut stack = Self::on(dirs, admin_key);
        stack.controller_args = controller_args;
        listen.clone_into(&mut stack.controller_listen);
        if matches!(upstream, Upstream::Recorded | Upstream::RecordedBoth) {
            stack.recorder = Some(Recorder::start(stack.pod_addr()));
        }
        if upstream == Upstream::RecordedBoth {
            stack.controller_recorder = Some(Recorder::start(stack.pod_addr()));
        }
        stack.start_signer();
        stack.start_controller();
        stack.start_pod();
        stack.start_gate();
        stack
    }

    /// A stack over existing directories, with no process running.
    pub(crate) fn on(dirs: Dirs, admin_key: PathBuf) -> Self {
        Self::on_with_controller_args(dirs, admin_key, Vec::new())
    }

    /// A stack over existing directories with extra `stratumd serve` flags,
    /// with no process running.
    pub(crate) fn on_with_controller_args(
        dirs: Dirs,
        admin_key: PathBuf,
        controller_args: Vec<OsString>,
    ) -> Self {
        Self {
            pod_port: free_port(),
            proxy_port: free_port(),
            controller_args,
            controller_listen: "127.0.0.1:0".to_owned(),
            node_did: String::new(),
            admin_key,
            gate_boot: String::new(),
            signer_boot: String::new(),
            gate_started: None,
            api: None,
            gate_addr: None,
            proxy_gate_addr: None,
            signer: None,
            controller: None,
            pod: None,
            gate: None,
            recorder: None,
            controller_recorder: None,
            dirs,
        }
    }

    /// Starts `stratum-signer serve` on `dirs.keys` and waits for it to
    /// announce both sockets ready.
    pub(crate) fn start_signer(&mut self) {
        assert!(self.signer.is_none(), "signer already running");
        let mut command = Command::new(&binaries().signer);
        command
            .arg("serve")
            .arg("--keys")
            .arg(&self.dirs.keys)
            .arg("--secrets")
            .arg(&self.dirs.secrets)
            .arg("--admin-socket")
            .arg(self.dirs.signer_admin_sock())
            .arg("--app-socket")
            .arg(self.dirs.signer_app_sock());
        let mut proc = Proc::spawn("signer", command, &self.dirs.logs);
        let boot = proc.wait_line(Stream::Stderr, START, |line| {
            let rest = line.split_once("signer serving")?.1;
            let boot = rest
                .split_whitespace()
                .find_map(|tok| tok.strip_prefix("boot="))?;
            Some(boot.to_owned())
        });
        self.signer_boot = boot;
        self.signer = Some(proc);
    }

    /// Stops `stratum-signer` with SIGTERM and asserts it exited cleanly.
    pub(crate) fn stop_signer(&mut self) {
        let mut proc = self.signer.take().expect("signer running");
        let status = proc.terminate().expect("signer status");
        assert!(
            status.success(),
            "stratum-signer exits cleanly: {status}\n{}",
            proc.logs()
        );
    }

    /// Kills `stratum-signer` at once (SIGKILL), with no clean exit to
    /// assert.
    pub(crate) fn kill_signer(&mut self) {
        self.signer.take().expect("signer running").kill();
    }

    /// Configures `stratum-signer`'s export recipients via the real
    /// `stratum-signer recipients set` subcommand.
    pub(crate) fn set_signer_recipients(&self, recipients: &[&str]) {
        let mut command = Command::new(&binaries().signer);
        command
            .arg("recipients")
            .arg("--keys")
            .arg(&self.dirs.keys)
            .arg("set")
            .args(recipients);
        let output = command.output().expect("run stratum-signer recipients set");
        assert!(
            output.status.success(),
            "stratum-signer recipients set failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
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
    /// announce its address. Its `--pod-upstream` is the controller's
    /// recorder when the stack has one, else the pod server.
    pub(crate) fn start_controller(&mut self) {
        assert!(self.controller.is_none(), "controller already running");
        let pod_upstream = self
            .controller_recorder
            .as_ref()
            .map_or_else(|| self.pod_addr(), Recorder::addr);
        let mut command = Command::new(&binaries().stratumd);
        command
            .arg("serve")
            .arg("--state-dir")
            .arg(&self.dirs.state)
            .arg("--signer-admin-socket")
            .arg(self.dirs.signer_admin_sock())
            .args(["--listen", &self.controller_listen])
            .arg("--run-dir")
            .arg(&self.dirs.run)
            .arg("--control-dir")
            .arg(&self.dirs.control)
            .arg("--pod-upstream")
            .arg(pod_upstream.to_string())
            .arg("--pod-data-dir")
            .arg(&self.dirs.pods)
            .args(&self.controller_args);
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

    /// Kills `stratumd` at once (SIGKILL), with no clean exit to assert.
    pub(crate) fn kill_controller(&mut self) {
        self.controller.take().expect("controller running").kill();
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
            .env("JSS_TRUST_PROXY", "true")
            .env("JSS_NIP98_LOCAL_CLIENTS", "true");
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
        let upstream = self
            .recorder
            .as_ref()
            .map_or_else(|| self.pod_addr(), Recorder::addr);
        let mut command = Command::new(&binaries().gate);
        command
            .args(["--listen", "127.0.0.1:0"])
            .arg("--proxy-listen")
            .arg(format!("127.0.0.1:{}", self.proxy_port))
            .arg("--upstream")
            .arg(upstream.to_string())
            .arg("--run-dir")
            .arg(&self.dirs.run);
        self.gate_started = Some(Instant::now());
        let mut proc = Proc::spawn("gate", command, &self.dirs.logs);
        let proxy_addr = proc.wait_line(Stream::Stderr, START, |line| {
            let rest = line
                .split_once("stratum-gate proxy listener active local=")?
                .1;
            let addr = rest.split_whitespace().next()?;
            addr.parse::<SocketAddr>().ok()
        });
        let (addr, boot) = proc.wait_line(Stream::Stderr, START, |line| {
            let rest = line.split_once("stratum-gate listening addr=")?.1;
            let (addr, boot) = rest.split_once(" boot=")?;
            Some((addr.parse::<SocketAddr>().ok()?, boot.trim().to_owned()))
        });
        self.proxy_gate_addr = Some(proxy_addr);
        self.gate_addr = Some(addr);
        self.gate_boot = boot;
        self.gate = Some(proc);
    }

    /// Stops the gate with SIGTERM.
    pub(crate) fn stop_gate(&mut self) {
        let mut proc = self.gate.take().expect("gate running");
        proc.terminate();
        self.gate_addr = None;
        self.proxy_gate_addr = None;
    }

    /// Kills the gate at once (SIGKILL).
    pub(crate) fn kill_gate(&mut self) {
        self.gate.take().expect("gate running").kill();
        self.gate_addr = None;
        self.proxy_gate_addr = None;
    }

    /// The recorder between the gate and the pod server.
    pub(crate) fn recorder(&self) -> &Recorder {
        self.recorder
            .as_ref()
            .expect("the stack was started with Upstream::Recorded or RecordedBoth")
    }

    /// The recorder between the controller and the pod server.
    pub(crate) fn controller_recorder(&self) -> &Recorder {
        self.controller_recorder
            .as_ref()
            .expect("the stack was started with Upstream::RecordedBoth")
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

    /// Starts every process again over the same directories (after
    /// [`Stack::stop_all`]) and waits until the gate holds a directory.
    pub(crate) fn start_all(&mut self) {
        if self.signer.is_none() {
            self.start_signer();
        }
        self.start_controller();
        self.start_pod();
        self.start_gate();
        self.wait_ready();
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
        if self.signer.is_some() {
            self.stop_signer();
        }
    }

    /// The controller's process ID.
    pub(crate) fn controller_pid(&self) -> u32 {
        self.controller.as_ref().expect("controller running").pid()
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
        [&self.signer, &self.controller, &self.pod, &self.gate]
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

    /// The gate's proxy-listener address (`proxy-gate`).
    pub(crate) fn proxy_gate(&self) -> SocketAddr {
        self.proxy_gate_addr.expect("gate proxy listener running")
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

    /// The administrator's DID.
    pub(crate) fn admin_did(&self) -> String {
        let run = stratum(&[
            "--json",
            "--key-file",
            path_str(&self.admin_key),
            "key",
            "show",
        ])
        .ok();
        run.json()["did"].as_str().expect("did").to_owned()
    }

    /// Runs `stratum --json member <action> <did> --yes` with `extra`.
    pub(crate) fn member_action(&self, action: &str, did: &str, extra: &[&str]) -> Run {
        let mut args = vec!["--json", "member", action, did, "--yes"];
        args.extend_from_slice(extra);
        self.admin(&args)
    }

    /// Suspends `did` and waits until the suspension is enforced. Returns
    /// the client's JSON report.
    pub(crate) fn suspend(&self, did: &str) -> serde_json::Value {
        let run = self.member_action("suspend", did, &["--wait=60"]).ok();
        let json = run.json();
        assert_eq!(json["state"], "suspended", "{run}");
        assert_eq!(json["enforcement"], "enforced", "{run}");
        json
    }

    /// Resumes `did` and returns the state it went back to.
    pub(crate) fn resume(&self, did: &str) -> String {
        let run = self.member_action("resume", did, &[]).ok();
        run.json()["state"].as_str().expect("state").to_owned()
    }

    /// `member show --json` of `did`: the node's `MemberView`.
    pub(crate) fn show(&self, did: &str) -> serde_json::Value {
        self.admin(&["--json", "member", "show", did]).ok().json()
    }

    /// Redeems `invitation` as `tenant` with a request signed outside the
    /// client, and waits until the node has provisioned the pod. The member
    /// is left `provisioned`: nothing confirms it.
    pub(crate) fn redeem_only(&self, tenant: &Tenant, invitation: &str) {
        let response = self.redeem_raw(tenant, invitation);
        assert_eq!(response.status, 200, "redeem: {}", response.text());
        eventually("the pod to be provisioned", Duration::from_secs(60), || {
            (self.member_state(&tenant.did).as_deref() == Some("provisioned")).then_some(())
        });
    }

    /// The answer to a redemption of `invitation` by `tenant`, signed
    /// outside the client.
    pub(crate) fn redeem_raw(&self, tenant: &Tenant, invitation: &str) -> Response {
        let node: DidNostr = self.node_did.parse().expect("node DID");
        let invitation: InvitationId = invitation.parse().expect("invitation ID");
        let claim = AdmissionClaim::new(AdmissionFields {
            node,
            subject: tenant.secret.public(),
            invitation,
            notice_sha256: admission_notice_v1_sha256(),
        });
        self.signed_as(
            tenant,
            "POST",
            "/api/v1/admission/redeem",
            Some((claim.as_bytes(), "application/json")),
        )
    }

    /// Invites `tenant` and redeems without confirming: the tenant ends
    /// `provisioned`.
    pub(crate) fn admit_provisioned(&self, tenant: &Tenant) {
        let invitation = self.invite(tenant);
        self.redeem_only(tenant, &invitation);
    }

    /// A request signed by `tenant` with a fresh nonce tag, so no two are
    /// one event, sent raw to the gate. `body` is the bytes and their
    /// content type.
    pub(crate) fn signed_as(
        &self,
        tenant: &Tenant,
        method: &str,
        target: &str,
        body: Option<(&[u8], &str)>,
    ) -> Response {
        http::through_start_hold(|| {
            http::exchange(self.gate(), &tenant.signed_request(method, target, body))
        })
    }

    /// As [`Stack::signed_as`], with `extra` request fields added.
    pub(crate) fn signed_as_with(
        &self,
        tenant: &Tenant,
        method: &str,
        target: &str,
        body: Option<(&[u8], &str)>,
        extra: &[(&str, &str)],
    ) -> Response {
        http::through_start_hold(|| {
            http::exchange(
                self.gate(),
                &tenant.signed_request_with(method, target, body, extra),
            )
        })
    }

    /// An unsigned request sent raw to the gate.
    pub(crate) fn unsigned(
        &self,
        method: &str,
        target: &str,
        headers: &[(&str, &str)],
    ) -> Response {
        http::exchange(
            self.gate(),
            &http::request(method, target, AUTHORITY, headers, None),
        )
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
        http::through_start_hold(|| {
            let authorization = http::sign(&tenant.secret, method, &url, body, now_secs());
            let mut headers = vec![("Authorization", authorization.as_str())];
            if body.is_some() {
                headers.push(("Content-Type", "application/octet-stream"));
            }
            http::exchange(
                self.gate(),
                &http::request(method, target, AUTHORITY, &headers, body),
            )
        })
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
