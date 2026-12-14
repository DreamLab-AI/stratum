//! Test support: a stateful fake host and a scripted prompter. The fake
//! implements both [`Facts`] and [`Executor`] over one shared world, so a
//! command changes the facts the next check reads, and a run can be killed
//! between two commands and run again. Nothing here touches the real host.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::exec::{Command, Executor, Outcome};
use crate::facts::{Account, Facts, Listener, MountSuid};
use crate::preflight::Profile;
use crate::ui::Prompter;

/// The world a [`FakeHost`] stands for.
#[expect(
    clippy::struct_excessive_bools,
    reason = "a fake world has one switch per fact the checks read"
)]
#[derive(Debug, Clone)]
pub struct World {
    /// The effective user ID.
    pub euid: u32,
    /// Inside a container.
    pub container: bool,
    /// Linux with systemd.
    pub systemd: bool,
    /// cgroup v2 mounted.
    pub cgroup_v2: bool,
    /// The architecture.
    pub arch: String,
    /// Total memory.
    pub memory: u64,
    /// Free disk.
    pub disk: u64,
    /// The engine version, or `None` when not installed.
    pub engine: Option<String>,
    /// The Compose plugin version, or `None` when `docker compose` does not answer.
    pub compose: Option<String>,
    /// The node account runs a rootless Docker daemon (made by hand: the flow
    /// has no stage for it yet). Without one, `node build` cannot reach a daemon.
    pub node_daemon: bool,
    /// The node account's Compose does not read the overlay's `!override`
    /// tags (a release before 2.24.4, were it to get this far): it still
    /// leaves the proxy out, because `profiles` is a plain key, and still
    /// replaces `command`, which replaces by default, but it merges the node's
    /// `volumes` and the gate's `networks`, so the runner bind, the
    /// `proxy-run` volume and the `proxy-gate` network stay. Modelled from
    /// reading the overlay and Compose's merge rules, never run.
    pub compose_ignores_overlay: bool,
    /// Pieces of the work plane another overlay, one preflight does not know
    /// by name, puts back into the resolved project: `runner-flags`,
    /// `egress-env`, `egress-service` or `proxy-listen`; or, for a local override
    /// that copies the node's command, `admin-listen-all` (`--listen 0.0.0.0:7460`).
    pub overlay_leaks: Vec<String>,
    /// Repositories of services other overlays named in the instance file add
    /// to the node project (the memory sidecar, the egress service).
    pub extra_node_images: Vec<String>,
    /// `node build` has built the node project's images.
    pub node_images_built: bool,
    /// `tenant build` has built the tenant project's runner image.
    pub tenant_images_built: bool,
    /// Files by path: SHA-256 and ELF machine.
    pub files: BTreeMap<PathBuf, (String, Option<u16>)>,
    /// Text files (the instance file).
    pub texts: BTreeMap<PathBuf, String>,
    /// Listening sockets.
    pub listeners: Vec<Listener>,
    /// Clock synchronised.
    pub clock: bool,
    /// Accounts by name.
    pub accounts: BTreeMap<String, Account>,
    /// Set once `host prepare` has run: `host check` then passes its items.
    pub prepared: bool,
    /// `ss` is not installed.
    pub ss_missing: bool,
    /// `stratum-instance check` refuses the instance files.
    pub instance_check_fails: bool,
    /// The tenant account exists but lacks its subordinate ID ranges, so
    /// `prepare` would run `usermod` on it.
    pub subids_missing: bool,
    /// An item that `host check` reports as failing even after `prepare`.
    pub broken_item: Option<u8>,
    /// Paths root must not trust, each with why (a link, owned by a user,
    /// writable by others). A path is untrusted when it, or any directory
    /// above it, is listed.
    pub untrusted: BTreeMap<PathBuf, String>,
    /// Accounts that have no single subordinate range of 65536.
    pub without_subids: Vec<String>,
    /// `useradd` gives the new account no subordinate range (a distribution
    /// whose defaults allocate none).
    pub useradd_gives_no_subids: bool,
    /// Paths on a `nosuid` mount.
    pub nosuid: Vec<PathBuf>,
    /// Paths whose mount flags cannot be read.
    pub unknown_mounts: Vec<PathBuf>,
    /// Every archive whose architecture was probed.
    pub elf_probes: Vec<PathBuf>,
    /// `useradd` leaves the new account with an `authorized_keys` file (a skeleton that has one).
    pub useradd_leaves_authorized_keys: bool,
    /// `useradd` reports success and makes nothing.
    pub useradd_creates_nothing: bool,
    /// Directories that exist (made by `mkdir`).
    pub dirs: Vec<PathBuf>,
    /// Something exists at these paths that is not a file the world knows:
    /// a directory or a link planted at a destination.
    pub planted: Vec<PathBuf>,
    /// What a download of each URL yields: its SHA-256.
    pub downloads: BTreeMap<String, String>,
    /// Every command run, in order.
    pub log: Vec<Command>,
    /// Kill the run (return an error) when this many commands have run.
    pub kill_at: Option<usize>,
    /// Make the mutating command with this index (counting mutating commands) fail.
    pub fail_mutation: Option<usize>,
    mutations: usize,
    /// The clock reading.
    pub now: u64,
}

/// A cheap handle on a shared [`World`].
#[derive(Debug, Clone)]
pub struct FakeHost(pub Rc<RefCell<World>>);

/// A well-formed, healthy account: no login, locked password, nothing else.
#[must_use]
pub fn clean_account(uid: u32) -> Account {
    Account {
        uid,
        shell: "/usr/sbin/nologin".into(),
        password_field: Some("!".into()),
        has_authorized_keys: false,
        group_members: Vec::new(),
        runtime_dir_mode: Some(0o700),
        primary_group: "nogroup".into(),
        supplementary_groups: Vec::new(),
    }
}

/// The instance file the tests use, for instance `forum`.
#[must_use]
pub fn instance_text() -> String {
    instance_text_in("/var/lib/stratum-host-state/forum", "/opt/stratum-release")
}

/// The same instance file with its state and release directories named.
#[must_use]
pub fn instance_text_in(state_dir: &str, release_dir: &str) -> String {
    format!("# example\nSTRATUM_INSTANCE=forum\nSTRATUM_PROJECT=stratum-forum\nSTRATUM_NODE_PORT=7470\nSTRATUM_GATE_PORT=7471\nSTRATUM_RELEASE_DIR={release_dir}\nSTRATUM_NODE_USER=stratum-node\nSTRATUM_TENANT_USER=stratum-jobs\nSTRATUM_TENANT_HOME=/home/stratum-jobs\nSTRATUM_STATE_DIR={state_dir}\n")
}

/// The instance file of a pods-only node: the same, with the overlay named.
#[must_use]
pub fn pods_only_instance_text_in(state_dir: &str, release_dir: &str) -> String {
    format!(
        "{}STRATUM_NODE_OVERRIDES=compose.pods-only.yml\n",
        instance_text_in(state_dir, release_dir)
    )
}

impl FakeHost {
    /// A healthy x86-64 host with 16 GiB, 100 GiB free, Docker 29.9.2, a
    /// synchronised clock, the `forum` instance file, and the extras archive
    /// and `slirp4netns` in place (digests `aa..` and `bb..`). No node
    /// account exists yet.
    #[must_use]
    pub fn healthy() -> Self {
        let gib = 1024_u64 * 1024 * 1024;
        let mut files = BTreeMap::new();
        files.insert(
            PathBuf::from("/srv/in/docker-rootless-extras-29.9.2.tgz"),
            ("aa".repeat(32), Some(62)),
        );
        files.insert(
            PathBuf::from("/srv/in/slirp4netns"),
            ("bb".repeat(32), Some(62)),
        );
        let mut texts = BTreeMap::new();
        texts.insert(
            PathBuf::from("/etc/stratum/instances/forum.env"),
            instance_text(),
        );
        Self(Rc::new(RefCell::new(World {
            euid: 0,
            container: false,
            systemd: true,
            cgroup_v2: true,
            arch: "x86_64".into(),
            memory: 16 * gib,
            disk: 100 * gib,
            engine: Some("29.9.2".into()),
            compose: Some("2.40.1".into()),
            node_daemon: true,
            compose_ignores_overlay: false,
            overlay_leaks: Vec::new(),
            extra_node_images: Vec::new(),
            node_images_built: false,
            tenant_images_built: false,
            files,
            texts,
            listeners: vec![Listener {
                addr: "0.0.0.0".into(),
                port: 22,
            }],
            clock: true,
            accounts: BTreeMap::new(),
            prepared: false,
            ss_missing: false,
            instance_check_fails: false,
            subids_missing: false,
            broken_item: None,
            untrusted: BTreeMap::new(),
            without_subids: Vec::new(),
            useradd_gives_no_subids: false,
            nosuid: Vec::new(),
            unknown_mounts: Vec::new(),
            elf_probes: Vec::new(),
            useradd_leaves_authorized_keys: false,
            useradd_creates_nothing: false,
            dirs: vec![PathBuf::from("/home")],
            planted: Vec::new(),
            downloads: BTreeMap::new(),
            log: Vec::new(),
            kill_at: None,
            fail_mutation: None,
            mutations: 0,
            now: 1_000,
        })))
    }

    /// Changes the world.
    pub fn with(&self, f: impl FnOnce(&mut World)) -> &Self {
        f(&mut self.0.borrow_mut());
        self
    }

    /// Every command run so far.
    #[must_use]
    pub fn log(&self) -> Vec<Command> {
        self.0.borrow().log.clone()
    }

    /// The commands that changed the host.
    #[must_use]
    pub fn mutations(&self) -> Vec<Command> {
        self.log().into_iter().filter(|c| c.mutates).collect()
    }

    /// A summary of the host's state, to compare two runs.
    #[must_use]
    pub fn summary(&self) -> String {
        let w = self.0.borrow();
        format!(
            "accounts={:?} prepared={} files={:?} node_images={} tenant_images={}",
            w.accounts.keys().collect::<Vec<_>>(),
            w.prepared,
            w.files.keys().collect::<Vec<_>>(),
            w.node_images_built,
            w.tenant_images_built
        )
    }
}

impl Facts for FakeHost {
    fn euid(&self) -> u32 {
        self.0.borrow().euid
    }
    fn in_container(&self) -> bool {
        self.0.borrow().container
    }
    fn is_linux_systemd(&self) -> bool {
        self.0.borrow().systemd
    }
    fn cgroup_v2(&self) -> bool {
        self.0.borrow().cgroup_v2
    }
    fn arch(&self) -> String {
        self.0.borrow().arch.clone()
    }
    fn mem_total_bytes(&self) -> Option<u64> {
        Some(self.0.borrow().memory)
    }
    fn disk_free_bytes(&self, _path: &Path) -> Option<u64> {
        Some(self.0.borrow().disk)
    }
    fn engine_version(&self) -> Option<String> {
        self.0.borrow().engine.clone()
    }
    fn file_sha256(&self, path: &Path) -> io::Result<Option<String>> {
        Ok(self.0.borrow().files.get(path).map(|f| f.0.clone()))
    }
    fn elf_machine(&self, path: &Path) -> Option<u16> {
        self.0.borrow().files.get(path).and_then(|f| f.1)
    }
    fn archive_elf_machine(&self, archive: &Path) -> Option<u16> {
        self.0.borrow_mut().elf_probes.push(archive.to_path_buf());
        self.elf_machine(archive)
    }
    fn listeners(&self) -> Option<Vec<Listener>> {
        let w = self.0.borrow();
        (!w.ss_missing).then(|| w.listeners.clone())
    }
    fn untrusted_component(&self, path: &Path) -> Option<String> {
        let w = self.0.borrow();
        let mut chain: Vec<&Path> = path.ancestors().collect();
        chain.reverse();
        chain.into_iter().find_map(|p| {
            w.untrusted
                .get(p)
                .map(|why| format!("{} {why}", p.display()))
        })
    }
    fn exists_in_any_form(&self, path: &Path) -> bool {
        let w = self.0.borrow();
        w.files.contains_key(path)
            || w.texts.contains_key(path)
            || w.dirs.iter().any(|d| d == path)
            || w.planted.iter().any(|d| d == path)
    }
    fn is_directory(&self, path: &Path) -> bool {
        self.0.borrow().dirs.iter().any(|d| d == path)
    }
    fn mount_suid(&self, path: &Path) -> MountSuid {
        let w = self.0.borrow();
        if w.unknown_mounts.iter().any(|d| path.starts_with(d)) {
            MountSuid::Unknown
        } else if w.nosuid.iter().any(|d| path.starts_with(d)) {
            MountSuid::NoSuid
        } else {
            MountSuid::Suid
        }
    }
    fn has_subid_ranges(&self, name: &str, _uid: u32) -> bool {
        let w = self.0.borrow();
        !w.without_subids.iter().any(|n| n == name)
    }
    fn clock_synchronised(&self) -> bool {
        self.0.borrow().clock
    }
    fn account(&self, name: &str) -> Option<Account> {
        self.0.borrow().accounts.get(name).cloned()
    }
    fn read_trusted(&self, path: &Path) -> io::Result<String> {
        self.0
            .borrow()
            .texts
            .get(path)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such file"))
    }
    fn now_unix(&self) -> u64 {
        self.0.borrow().now
    }
}

impl Executor for FakeHost {
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per command the fake host answers"
    )]
    fn run(&mut self, cmd: &Command) -> io::Result<Outcome> {
        let mut w = self.0.borrow_mut();
        if w.kill_at.is_some_and(|k| w.log.len() >= k) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "the run was killed here",
            ));
        }
        w.log.push(cmd.clone());
        if cmd.mutates {
            w.mutations += 1;
            if w.fail_mutation == Some(w.mutations - 1) {
                return Ok(Outcome {
                    code: 1,
                    stdout: String::new(),
                    stderr: "boom: the command failed\n\u{1b}[31mred\u{1b}[0m".into(),
                });
            }
        }
        let args: Vec<&str> = cmd.args.iter().map(String::as_str).collect();
        Ok(match (cmd.program_name(), args.as_slice()) {
            ("useradd", rest) => {
                let name = (*rest.last().unwrap_or(&"")).to_owned();
                let uid = 900 + u32::try_from(w.accounts.len()).unwrap_or(0);
                if w.useradd_gives_no_subids || rest.contains(&"-r") {
                    w.without_subids.push(name.clone());
                }
                if !w.useradd_creates_nothing {
                    let mut account = clean_account(uid);
                    account.has_authorized_keys = w.useradd_leaves_authorized_keys;
                    w.accounts.insert(name, account);
                }
                Outcome::ok("")
            }
            ("stratum-instance", ["check"]) if w.instance_check_fails => Outcome {
                code: 1,
                stdout: String::new(),
                stderr: "stratum-instance: forum.env: STRATUM_NODE_PORT 7470 is also used by other.env\n".into(),
            },
            ("stratum-instance", ["check"]) => Outcome::ok("ok\n"),
            ("stratum-instance", [_, "host", "check", ..]) => host_check(&w),
            ("stratum-instance", [_, "host", "prepare", rest @ ..]) => {
                let mode = if rest.contains(&"--dry-run") {
                    Prepare::DryRun
                } else {
                    Prepare::Real
                };
                prepare(&mut w, mode)
            }
            // `as_user` in stratum-instance: `getent passwd <user> || die "user
            // <user> does not exist"` (exit 2), before Compose runs at all.
            ("stratum-instance", [_, "node", ..]) if !w.accounts.contains_key("stratum-node") => {
                Outcome {
                    code: 2,
                    stdout: String::new(),
                    stderr: "stratum-instance: user stratum-node does not exist\n".into(),
                }
            }
            ("stratum-instance", [_, "tenant", ..]) if !w.accounts.contains_key("stratum-jobs") => {
                Outcome {
                    code: 2,
                    stdout: String::new(),
                    stderr: "stratum-instance: user stratum-jobs does not exist\n".into(),
                }
            }
            ("stratum-instance", [_, "node", "version", "--short"]) => {
                // `docker compose version --short` as the node account.
                match &w.compose {
                    Some(v) => Outcome::ok(&format!("{v}\n")),
                    None => Outcome {
                        code: 1,
                        stdout: String::new(),
                        stderr: "docker: 'compose' is not a docker command.\n".into(),
                    },
                }
            }
            ("stratum-instance", [_, "node", "config", "--images"]) => {
                // Modelled from reading deploy/compose.yml and the overlay (the
                // `overlay` test checks these lists against both files): the
                // services with no profile, and the overlay puts `proxy` behind one.
                let pods = overlay_in_use(&w);
                let mut text = node_config_images(if pods {
                    Profile::PodsOnly
                } else {
                    Profile::Full
                });
                for extra in &w.extra_node_images {
                    let _ = writeln!(text, "{extra}:1");
                }
                Outcome::ok(&text)
            }
            ("stratum-instance", [_, "node", "config", "--format", "json"]) => {
                if w.overlay_leaks.iter().any(|l| l == "config-unreadable") {
                    Outcome {
                        code: 1,
                        stdout: String::new(),
                        stderr: "the node project cannot be resolved\n".into(),
                    }
                } else {
                    Outcome::ok(&node_config_json(&w))
                }
            }
            ("stratum-instance", [_, "tenant", "config", "--images"]) => {
                Outcome::ok("stratum-runner:0.1.0-alpha.25\n")
            }
            ("stratum-instance", [_, "node", "build"]) => {
                // `docker compose build` talks to the daemon of the node account;
                // the real client's message when there is none (read, not run).
                let uid = w.accounts.get("stratum-node").map_or(0, |a| a.uid);
                let socket_wrong = instance_value(&w, "STRATUM_NODE_DOCKER_SOCKET")
                    .is_some_and(|s| s != format!("/run/user/{uid}/docker.sock"));
                if !w.node_daemon || socket_wrong {
                    return Ok(Outcome {
                        code: 1,
                        stdout: String::new(),
                        stderr: "Cannot connect to the Docker daemon at unix:///run/user/900/docker.sock. Is the docker daemon running?\n".into(),
                    });
                }
                w.node_images_built = true;
                Outcome::ok("#12 DONE\n")
            }
            ("stratum-instance", [_, "tenant", "build"]) => {
                // The tenant daemon is made by `prepare` (item 5), and the wrapper
                // points Docker at STRATUM_TENANT_DOCKER_SOCKET when the instance
                // file sets one, else at /run/user/<uid>/docker.sock. A socket that
                // is set to another user's number is honoured, and nothing answers.
                let uid = w.accounts.get("stratum-jobs").map_or(0, |a| a.uid);
                let socket_wrong = instance_value(&w, "STRATUM_TENANT_DOCKER_SOCKET")
                    .is_some_and(|s| s != format!("/run/user/{uid}/docker.sock"));
                if !w.prepared || socket_wrong {
                    return Ok(Outcome {
                        code: 1,
                        stdout: String::new(),
                        stderr: "Cannot connect to the Docker daemon of the tenant account. Is the docker daemon running?\n".into(),
                    });
                }
                w.tenant_images_built = true;
                Outcome::ok("#9 DONE\n")
            }
            ("mkdir", ["-m", "0700", "--", dir]) => {
                w.dirs.push(PathBuf::from(*dir));
                Outcome::ok("")
            }
            ("curl", rest) => {
                let out = rest
                    .iter()
                    .position(|a| *a == "--output")
                    .and_then(|i| rest.get(i + 1))
                    .unwrap_or(&"");
                let url = rest.last().unwrap_or(&"");
                match w.downloads.get(*url).cloned() {
                    Some(sha) => {
                        w.files.insert(PathBuf::from(out), (sha, Some(62)));
                        Outcome::ok("")
                    }
                    None => Outcome {
                        code: 22,
                        stdout: String::new(),
                        stderr: "404".into(),
                    },
                }
            }
            ("mv", ["-T", "--", from, to]) => {
                let moved = w.files.remove(Path::new(from));
                if let Some(f) = moved {
                    w.files.insert(PathBuf::from(*to), f);
                }
                Outcome::ok("")
            }
            ("rm", ["-f", "--", path]) => {
                w.files.remove(Path::new(path));
                Outcome::ok("")
            }
            _ => Outcome {
                code: 127,
                stdout: String::new(),
                stderr: "the fake host does not know this command".into(),
            },
        })
    }
}

/// `docker compose config --images` for the node project, as read from
/// `deploy/compose.yml` (every service without a profile) and, for the
/// pods-only profile, the overlay, which removes the proxy and nothing else.
fn node_config_images(profile: Profile) -> String {
    let mut text = String::new();
    for name in [
        "stratum-node",
        "stratum-signer",
        "stratum-gate",
        "stratum-pod-proxy",
        "stratum-pod",
    ] {
        if profile == Profile::PodsOnly && name == "stratum-pod-proxy" {
            continue;
        }
        let _ = writeln!(text, "{name}:0.1.0-alpha.25");
    }
    text
}

/// Whether the instance file names the pods-only overlay by the product's
/// own rule, and the fake's Compose is one that applies the overlay's
/// `profiles` (every Compose v2 does).
fn overlay_in_use(w: &World) -> bool {
    let overrides: Vec<String> = instance_value(w, "STRATUM_NODE_OVERRIDES")
        .map(|v| v.split(':').map(str::to_owned).collect())
        .unwrap_or_default();
    let release = instance_value(w, "STRATUM_RELEASE_DIR").unwrap_or_default();
    crate::preflight::names_overlay(
        &overrides,
        Path::new(&release),
        crate::preflight::PODS_ONLY_OVERLAY,
    )
}

/// `docker compose config --format json` for the node project: the full
/// project of `deploy/compose.yml` with the pods-only overlay's effects
/// applied as Compose would apply them (see [`World::compose_ignores_overlay`]
/// for an old Compose), then the leaks of any other overlay. Modelled from
/// reading the files; `tests/overlay.rs` ties its pieces to them.
fn node_config_json(w: &World) -> String {
    let overlay = overlay_in_use(w);
    let honoured = overlay && !w.compose_ignores_overlay;
    let work_flags = [
        "--proxy-socket-dir",
        "/run/proxy",
        "--runner-socket",
        "/run/runner/runner.sock",
    ];
    let listen = if w.overlay_leaks.iter().any(|l| l == "admin-listen-all") {
        "0.0.0.0:7460"
    } else {
        "node-admin-listener:7460"
    };
    let mut command: Vec<&str> = vec![
        "serve",
        "--state-dir",
        "/var/lib/stratum/state",
        "--listen",
        listen,
    ];
    if !overlay || w.overlay_leaks.iter().any(|l| l == "runner-flags") {
        command.extend(work_flags);
    }
    let mut volumes = vec![
        serde_json::json!({"type": "volume", "source": "state", "target": "/var/lib/stratum"}),
    ];
    if !honoured {
        volumes.push(
            serde_json::json!({"type": "volume", "source": "proxy-run", "target": "/run/proxy"}),
        );
        volumes.push(
            serde_json::json!({"type": "bind", "source": "/x/bridge", "target": "/run/runner"}),
        );
    }
    let environment = if w.overlay_leaks.iter().any(|l| l == "egress-env") {
        serde_json::json!({"STRATUM_EGRESS_SOCKET_DIR": "/run/egress"})
    } else {
        serde_json::json!({})
    };
    let mut gate_command = vec!["--listen", "gate-member-listener:7461"];
    if !overlay || w.overlay_leaks.iter().any(|l| l == "proxy-listen") {
        gate_command.extend(["--proxy-listen", "gate-proxy-listener:7462"]);
    }
    let mut gate_networks = serde_json::json!({"gate-pod": null, "gate-edge": null});
    if !honoured {
        gate_networks["proxy-gate"] = serde_json::Value::Null;
    }
    // The alias on the network that carries the published port: node-edge,
    // or federation when the instance names the federation overlay, which
    // also puts the node on that network. A leak puts it on the pod's
    // network instead, as a local override that gets the merge wrong would.
    let alias = serde_json::json!({"aliases": ["node-admin-listener"]});
    let federation = crate::preflight::names_overlay(
        &instance_value(w, "STRATUM_NODE_OVERRIDES")
            .map(|v| v.split(':').map(str::to_owned).collect::<Vec<_>>())
            .unwrap_or_default(),
        std::path::Path::new(&instance_value(w, "STRATUM_RELEASE_DIR").unwrap_or_default()),
        crate::preflight::FEDERATION_OVERLAY,
    );
    let mut node_networks = serde_json::json!({"node-pod": null, "node-edge": null});
    let carrier = if w.overlay_leaks.iter().any(|l| l == "admin-alias-pod") {
        "node-pod"
    } else if federation {
        node_networks["federation"] = serde_json::Value::Null;
        if w.overlay_leaks.iter().any(|l| l == "admin-alias-stays") {
            "node-edge"
        } else {
            "federation"
        }
    } else {
        "node-edge"
    };
    node_networks[carrier] = alias;
    let mut services = serde_json::json!({
        "node": {"command": command, "volumes": volumes, "environment": environment, "networks": node_networks},
        "gate": {"command": gate_command, "networks": gate_networks},
        "signer": {},
        "pod": {"networks": {"node-pod": null}},
    });
    if !overlay {
        services["proxy"] = serde_json::json!({});
    }
    if w.overlay_leaks.iter().any(|l| l == "egress-service") {
        services["egress-jobs"] = serde_json::json!({});
    }
    for extra in &w.extra_node_images {
        let name = extra.rsplit('/').next().unwrap_or(extra);
        services[name] = serde_json::json!({});
    }
    serde_json::json!({"name": "stratum-forum", "services": services}).to_string()
}

/// The value of `key` in the instance file the fake holds.
fn instance_value(w: &World, key: &str) -> Option<String> {
    w.texts.values().find_map(|t| {
        t.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix('=').map(str::to_owned))
    })
}

fn stop(item: u8, why: &str) -> Outcome {
    Outcome {
        code: 1,
        stdout: String::new(),
        stderr: format!("stratum-host.sh: item {item}: {why}\n"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Prepare {
    DryRun,
    Real,
}

/// `stratum-host.sh prepare`, as far as the flow depends on it: item 2 needs
/// `STRATUM_TENANT_HOME` to make the tenant account and says what it would run;
/// item 3 stops when the node account has no single range of 65536 (never
/// changed by the script), and a dry run skips it while item 2 is pending.
fn prepare(w: &mut World, mode: Prepare) -> Outcome {
    let dry = mode == Prepare::DryRun;
    let tenant_exists = w.accounts.contains_key("stratum-jobs");
    let mut text = String::new();
    if !tenant_exists {
        let Some(home) = instance_value(w, "STRATUM_TENANT_HOME") else {
            return stop(
                2,
                "user stratum-jobs does not exist; pass --tenant-home to create it",
            );
        };
        let parent = std::path::Path::new(&home).parent().map(Path::to_path_buf);
        if parent.is_none_or(|p| !w.dirs.contains(&p)) {
            return stop(2, "parent of the tenant home does not exist");
        }
        if dry {
            let _ = writeln!(
                text,
                "      would run: useradd -r -U -m -d {home} -s /bin/bash stratum-jobs"
            );
        } else {
            w.accounts.insert("stratum-jobs".into(), clean_account(950));
        }
    }
    if tenant_exists || !dry {
        let node_ok = w.accounts.contains_key("stratum-node")
            && !w.without_subids.iter().any(|n| n == "stratum-node");
        if !node_ok {
            return stop(
                3,
                "the node daemon user has no single range of 65536 (never changed by this script)",
            );
        }
        if tenant_exists && w.subids_missing && dry {
            text.push_str("      would run: usermod --add-subuids 100000-165535 --add-subgids 100000-165535 stratum-jobs\n");
        }
    }
    if !dry {
        w.prepared = true;
        w.subids_missing = false;
        return Outcome::ok("item 2: created\n");
    }
    text.push_str(
        "item 6 bridge directories: would create the missing bridge directories and ACLs\n",
    );
    Outcome::ok(&text)
}

/// What `stratum-host.sh check` prints for the items `prepare` owns and for
/// item 7, which an instance with workspace slots configured also checks and
/// which only `add-slots` makes true: the check exits 1 while item 7 fails.
fn host_check(w: &World) -> Outcome {
    let mut text = String::from("PASS  item 0 node daemon user: uid 900\n");
    for item in 1_u8..=6 {
        let ok = w.prepared && w.broken_item != Some(item);
        let _ = writeln!(
            text,
            "{}  item {item} thing: detail",
            if ok { "PASS" } else { "FAIL" }
        );
    }
    text.push_str("FAIL  item 7 workspace slots: no slots exist yet\n");
    Outcome {
        code: 1,
        stdout: text,
        stderr: String::new(),
    }
}

/// A prompter that answers from a script.
#[derive(Debug, Clone)]
pub struct ScriptedPrompter {
    terminal: bool,
    answers: VecDeque<String>,
    auto: bool,
}

impl ScriptedPrompter {
    /// A terminal that answers with `answers`, in order.
    #[must_use]
    pub fn terminal(answers: &[&str]) -> Self {
        Self {
            terminal: true,
            answers: answers.iter().map(|a| (*a).to_owned()).collect(),
            auto: false,
        }
    }

    /// A terminal whose person agrees to everything: `yes` to a yes/no
    /// question, and the first backtick-quoted text of any other question,
    /// which is what each typed confirmation asks for.
    #[must_use]
    pub fn agreeing() -> Self {
        Self {
            terminal: true,
            answers: VecDeque::new(),
            auto: true,
        }
    }

    /// No terminal: nothing can answer.
    #[must_use]
    pub fn none() -> Self {
        Self {
            terminal: false,
            answers: VecDeque::new(),
            auto: false,
        }
    }
}

impl Prompter for ScriptedPrompter {
    fn is_terminal(&self) -> bool {
        self.terminal
    }
    fn read_line(&mut self, question: &str) -> io::Result<Option<String>> {
        if self.auto {
            let typed = question
                .split('`')
                .nth(1)
                .filter(|_| !question.ends_with("[yes/no]"));
            return Ok(Some(typed.unwrap_or("yes").to_owned()));
        }
        Ok(self.answers.pop_front())
    }
}
