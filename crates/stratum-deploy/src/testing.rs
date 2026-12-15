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

use crate::exec::{Command, Executor, Outcome, SecretOutcome};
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
    /// The node account has a rootless Docker daemon, made by hand or by
    /// `node-daemon prepare` (see `node_daemon_recorded`). Without one,
    /// `node build` and `node-daemon load-image` cannot reach a daemon, and
    /// `node-daemon prepare` makes one.
    pub node_daemon: bool,
    /// `node-daemon prepare` made the daemon, so the script's own record says so.
    pub node_daemon_recorded: bool,
    /// The daemon that is there fails one of the script's hard checks (its
    /// cgroup driver is not systemd, say). `node-daemon prepare` then refuses
    /// it and changes nothing. (Live-restore on, an older version than the
    /// engine, controllers not delegated, no lingering and files elsewhere
    /// are warnings on a daemon someone else made and never fail it.)
    pub node_daemon_unhealthy: bool,
    /// Lingering is on for the node account. `node-daemon prepare` turns it on.
    pub node_linger: bool,
    /// The node account's user manager has no cgroup the script can read
    /// (cgroup v2 is not mounted, or the manager is not running):
    /// `node-daemon prepare` stops at that check, after lingering is on and
    /// before any file is installed. A controller that is merely not delegated
    /// is not a failure and has no switch here.
    pub node_cgroups_unusable: bool,
    /// `systemctl --user show-environment` fails for the node account (its
    /// systemd user manager cannot be reached). Upstream's tool would then print
    /// how to start the daemon by hand and exit 0 with nothing installed, so
    /// `node-daemon prepare` stops before it runs the tool.
    pub node_user_manager_unreachable: bool,
    /// Docker's setup tool fails when `node-daemon prepare` runs it, after the
    /// files are installed and after it has written the user unit (where
    /// upstream's tool fails when the service will not start). The unit is
    /// left behind, so the daemon is `node_unit_left`.
    pub node_setup_tool_fails: bool,
    /// A user unit file exists for the node account and the daemon is neither
    /// enabled nor running. With `node_daemon_recorded` it is this command's
    /// own unfinished install, which `prepare` finishes; without, it is
    /// someone else's, which `prepare` refuses.
    pub node_unit_left: bool,
    /// The five files are in the node account's bin (installed by an earlier,
    /// failed run).
    pub node_files_installed: bool,
    /// The daemon is there and its user unit was disabled and stopped on
    /// purpose (`systemctl --user disable --now`) after `prepare` finished it.
    /// The script never resumes or starts a finished install, so the check
    /// fails the `daemon` item and `prepare` refuses.
    pub node_daemon_disabled: bool,
    /// `docker load` fails part-way: images from the archive are already in the
    /// daemon when it does, and the script says so and cannot unload them.
    pub load_fails_midway: bool,
    /// The archive's images carry a tag that already names another image, so a
    /// load that adds no image still moves a tag.
    pub load_moves_tags: bool,
    /// The archive carries a tag that is none of the profile's images.
    pub load_adds_tag_outside_profile: bool,
    /// The script recorded the install as finished (`nd-done`): from then on
    /// nothing resumes it, so a daemon someone disables stays disabled. Set by
    /// a `prepare` that finishes, and by one that finds its own recorded install
    /// complete.
    pub node_daemon_done: bool,
    /// Archives (by SHA-256) whose load, run with tags to expect, stopped before
    /// its tag check (`nd-loading` left behind): a rerun is refused.
    pub load_unfinished: Vec<String>,
    /// Archives (by SHA-256) the script recorded as refused (`nd-refused`)
    /// because a load added a tag outside the profile; set by the fake.
    pub load_refused: Vec<String>,
    /// The archives `node-daemon load-image` has loaded, by SHA-256.
    pub loaded_archives: Vec<String>,
    /// A path whose content changes to this SHA-256 just before the script
    /// opens it: the file was replaced after the flow's own check by path and
    /// before the load.
    pub archive_changes_before_load: BTreeMap<PathBuf, String>,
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
    /// `node up -d` has started the node project.
    pub node_started: bool,
    /// How many times `node restart node` has run.
    pub node_restarts: u32,
    /// The bootstrap token the node's state volume holds (64 hex characters),
    /// as `node cp node:<path> -` would stream it; `None` once the claim
    /// removed it or before the node wrote it.
    pub token: Option<String>,
    /// The signer's recipients, as `signer-recipients ... show` prints them.
    pub signer_recipients: Vec<String>,
    /// The owner of the node's published port while the node project runs.
    pub node_listener_uid: u32,
    /// When set, `node cp` of the token streams exactly these bytes (a
    /// malformed archive, to see what the flow refuses).
    pub token_archive: Option<Vec<u8>>,
    /// Called once the token has been read, before the flow goes on: a test's
    /// way to change the host between reading the token and sending it.
    pub secret_hook: Hook,
    /// When set, these are the owners of the listeners on the node's port,
    /// whatever the node project does (a squatter, or two owners).
    pub listener_override: Option<Vec<u32>>,
    /// When set, these become the owners of the node's port as `node restart node`
    /// runs (another local user took the port during the restart).
    pub restart_listener: Option<Vec<u32>>,
    /// Called each time the flow waits (`sleep_secs`), after the clock moved.
    /// A test's stand-in operator acts here.
    pub sleep_hook: Hook,
}

/// A callback a test installs on the fake host. It is shared by clones of the
/// world and has no useful `Debug`.
#[derive(Clone, Default)]
pub struct Hook(pub Option<Rc<RefCell<dyn FnMut()>>>);

impl std::fmt::Debug for Hook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "Hook(set)"
        } else {
            "Hook(none)"
        })
    }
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
            node_daemon_recorded: false,
            node_daemon_unhealthy: false,
            node_linger: true,
            node_cgroups_unusable: false,
            node_user_manager_unreachable: false,
            node_setup_tool_fails: false,
            node_unit_left: false,
            node_files_installed: false,
            node_daemon_disabled: false,
            load_fails_midway: false,
            load_moves_tags: false,
            load_adds_tag_outside_profile: false,
            load_refused: Vec::new(),
            node_daemon_done: false,
            load_unfinished: Vec::new(),
            loaded_archives: Vec::new(),
            archive_changes_before_load: BTreeMap::new(),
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
            node_started: false,
            node_restarts: 0,
            node_listener_uid: 900,
            token_archive: None,
            secret_hook: Hook::default(),
            listener_override: None,
            restart_listener: None,
            token: None,
            signer_recipients: Vec::new(),
            sleep_hook: Hook::default(),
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
            "accounts={:?} prepared={} files={:?} node_images={} tenant_images={} node_daemon={}/{} linger={} unit_left={} loaded={:?}",
            w.accounts.keys().collect::<Vec<_>>(),
            w.prepared,
            w.files.keys().collect::<Vec<_>>(),
            w.node_images_built,
            w.tenant_images_built,
            w.node_daemon,
            w.node_daemon_recorded,
            w.node_linger,
            w.node_unit_left,
            w.loaded_archives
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
    fn loopback_listener_uids(&self, _port: u16) -> Option<Vec<u32>> {
        let w = self.0.borrow();
        Some(w.listener_override.clone().unwrap_or_else(|| {
            if w.node_started {
                vec![w.node_listener_uid]
            } else {
                Vec::new()
            }
        }))
    }
    fn sleep_secs(&self, secs: u64) {
        let hook = {
            let mut w = self.0.borrow_mut();
            w.now += secs;
            w.sleep_hook.0.clone()
        };
        if let Some(hook) = hook {
            (hook.borrow_mut())();
        }
    }
}

impl Executor for FakeHost {
    fn run_secret(&mut self, cmd: &Command) -> io::Result<SecretOutcome> {
        let mut w = self.0.borrow_mut();
        // The argument vector is logged, the output never is.
        w.log.push(cmd.clone());
        let args: Vec<&str> = cmd.args.iter().map(String::as_str).collect();
        match (cmd.program_name(), args.as_slice()) {
            (
                "stratum-instance",
                [_, "node", "cp", "node:/var/lib/stratum/state/bootstrap-token", "-"],
            ) => {
                if let Some(archive) = w.token_archive.clone() {
                    return Ok(SecretOutcome {
                        code: 0,
                        stdout: zeroize::Zeroizing::new(archive),
                    });
                }
                let Some(token) = w.token.clone() else {
                    return Ok(SecretOutcome {
                        code: 1,
                        stdout: zeroize::Zeroizing::new(Vec::new()),
                    });
                };
                let mut builder = tar::Builder::new(Vec::new());
                let mut header = tar::Header::new_gnu();
                header.set_size(u64::try_from(token.len()).unwrap_or(0) + 1);
                header.set_mode(0o600);
                header.set_cksum();
                let mut data = token.into_bytes();
                data.push(b'\n');
                builder
                    .append_data(&mut header, "bootstrap-token", &data[..])
                    .map_err(io::Error::other)?;
                let bytes = builder.into_inner().map_err(io::Error::other)?;
                let hook = w.secret_hook.0.clone();
                drop(w);
                if let Some(hook) = hook {
                    (hook.borrow_mut())();
                }
                Ok(SecretOutcome {
                    code: 0,
                    stdout: zeroize::Zeroizing::new(bytes),
                })
            }
            _ => Ok(SecretOutcome {
                code: 127,
                stdout: zeroize::Zeroizing::new(Vec::new()),
            }),
        }
    }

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
            // `stratum-instance` passes `node-daemon <sub>` through to the script, whose
            // `die` (exit 2) names an account that is not there before anything else.
            ("stratum-instance", [_, "host", "node-daemon", ..])
                if !w.accounts.contains_key("stratum-node") =>
            {
                Outcome {
                    code: 2,
                    stdout: String::new(),
                    stderr: "stratum-host.sh: node daemon user stratum-node does not exist\n"
                        .into(),
                }
            }
            ("stratum-instance", [_, "host", "node-daemon", "check", rest @ ..]) => {
                node_daemon_check(&w, rest)
            }
            ("stratum-instance", [_, "host", "node-daemon", "prepare", rest @ ..]) => {
                node_daemon_prepare(&mut w, rest)
            }
            ("stratum-instance", [_, "host", "node-daemon", "load-image", rest @ ..]) => {
                node_daemon_load_image(&mut w, rest)
            }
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
            ("stratum-instance", [_, "node", "up", "-d"]) => {
                w.node_started = true;
                Outcome::ok("started\n")
            }
            ("stratum-instance", [_, "node", "restart", "node"]) => {
                w.node_restarts += 1;
                if let Some(owners) = w.restart_listener.take() {
                    w.listener_override = Some(owners);
                }
                Outcome::ok("restarted\n")
            }
            ("stratum-instance", [_, "node", "run", "--rm", "-T", "signer-recipients", "recipients", "--keys", "/keys", "show"]) => {
                let mut text = w.signer_recipients.join("\n");
                if !text.is_empty() {
                    text.push('\n');
                }
                Outcome::ok(&text)
            }
            ("stratum-instance", [_, "node", "run", "--rm", "-T", "signer-recipients", "recipients", "--keys", "/keys", "set", recipient]) => {
                w.signer_recipients = vec![(*recipient).to_owned()];
                Outcome::ok("set 1 recipient(s)\n")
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

/// The value after `flag` in an argument list.
fn arg_after<'a>(args: &[&'a str], flag: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| *a == flag)
        .and_then(|i| args.get(i + 1))
        .copied()
}

/// The inputs the script is given are verified against the world's files: the
/// script's `verify_inputs` hashes its staged copies and refuses a digest that
/// differs. Returns the script's own words when one does.
fn node_daemon_input_problem(w: &World, args: &[&str]) -> Option<String> {
    for (flag, digest_flag) in [
        ("--rootless-extras", "--rootless-extras-sha256"),
        ("--slirp4netns", "--slirp4netns-sha256"),
    ] {
        let (Some(path), Some(sha)) = (arg_after(args, flag), arg_after(args, digest_flag)) else {
            continue;
        };
        if w.files.get(Path::new(path)).map(|f| f.0.as_str()) != Some(sha) {
            return Some(format!("SHA-256 of {path} does not match"));
        }
    }
    None
}

/// The four items of `stratum-host.sh node-daemon check`, and the lines the
/// script's `nd_pass`, `nd_warn` and `nd_fail` print (`PASS  node-daemon
/// <item>: ...`).
///
/// Stands for: `do_nd_check`. Known from: reading that function, and from
/// `deploy/host/tests/stratum-node-daemon-test.sh`, which runs the real script
/// against stubs (cases `check_*`). Not observed on a host. The test
/// `tests/node_daemon.rs` keeps the tokens in step with the script's source.
///
/// A daemon someone else made (`adopted`) is judged only on whether it works:
/// no lingering, files kept elsewhere and the like are `WARN` lines and the
/// item still passes, because nothing may change that daemon. One this
/// command made, or would make, fails on each of them.
fn node_daemon_items(w: &World, input_problem: Option<&str>) -> (String, bool) {
    let mut text = String::from(
        "PASS  node-daemon account: uid 901, home /home/stratum-node (checked, never changed)\n",
    );
    let mut fails = 0_u32;
    let adopted = w.node_daemon && !w.node_daemon_recorded;
    let pass = |text: &mut String, item: &str, why: &str| {
        let _ = writeln!(text, "PASS  node-daemon {item}: {why}");
    };
    let mut fail = |text: &mut String, item: &str, why: &str| {
        let _ = writeln!(text, "FAIL  node-daemon {item}: {why}");
        fails += 1;
    };
    if let Some(p) = input_problem {
        fail(&mut text, "inputs", p);
    }
    let daemon = w.node_daemon;
    // Lingering: fine, or (an adopted daemon) a warning and a pass, or a failure.
    // A daemon this command recorded and whose lingering was turned off fails here
    // (the script's `nd_soft` fails it when the daemon is not adopted).
    let linger_ok = w.node_linger;
    let linger_bad = "lingering is off for stratum-node: the daemon stops with the account's last session and does not start at boot";
    if linger_ok {
        pass(&mut text, "linger", "lingering on, user@901.service active");
    } else if adopted {
        let _ = writeln!(text, "WARN  node-daemon linger: {linger_bad}");
        pass(
            &mut text,
            "linger",
            "reported only: the daemon is not one this command made",
        );
    } else {
        fail(&mut text, "linger", linger_bad);
    }
    if w.node_cgroups_unusable {
        fail(
            &mut text,
            "cgroups",
            "cannot read the node user's cgroup.controllers (is its manager running?)",
        );
    } else {
        pass(
            &mut text,
            "cgroups",
            "cgroup v2 unified; delegated: cpuset cpu io memory pids",
        );
    }
    if daemon || w.node_files_installed {
        pass(
            &mut text,
            "files",
            "the five files are present and match the given archive and slirp4netns",
        );
    } else {
        fail(
            &mut text,
            "files",
            "/home/stratum-node/bin lacks: rootlesskit",
        );
    }
    if daemon && w.node_daemon_disabled {
        fail(
            &mut text,
            "daemon",
            "the user unit docker.service is not enabled (disabled), so it does not start at boot",
        );
    } else if daemon && !w.node_daemon_unhealthy {
        pass(
            &mut text,
            "daemon",
            "user unit enabled; docker info: version 29.9.2, cgroup v2",
        );
    } else if daemon {
        fail(
            &mut text,
            "daemon",
            "cgroup driver is cgroupfs, not systemd",
        );
    } else {
        fail(
            &mut text,
            "daemon",
            "the user unit docker.service is not enabled (not found)",
        );
    }
    (text, fails == 0)
}

fn node_daemon_check(w: &World, args: &[&str]) -> Outcome {
    let problem = node_daemon_input_problem(w, args);
    let (mut text, ok) = node_daemon_items(w, problem.as_deref());
    text.push_str(if ok {
        "node-daemon check: ready (not recorded by node-daemon prepare: made by hand or by something else).\n"
    } else {
        "node-daemon check: not ready (1 failing).\n"
    });
    Outcome {
        code: i32::from(!ok),
        stdout: text,
        stderr: String::new(),
    }
}

/// `stratum-host.sh node-daemon prepare [--dry-run]`.
///
/// Stands for: `do_nd_prepare`. A daemon that is there is never changed: it is
/// reported "already present, nothing changed" when it passes the checks and
/// refused (exit 1) when it does not, which is binding condition 2 of the
/// slice and what the `prepare_*` cases of the shell test run for real. The
/// one exception is this command's own unfinished install (a unit file left
/// by a failed setup tool, recorded as ours, neither enabled nor running): the
/// script runs the tool again, which skips the unit it wrote and starts the
/// service (upstream's `install_systemd`, read, not run). Lingering is
/// enabled first and stays on when a later step fails (the script records it
/// before it runs the command and does not undo it); the user manager's
/// cgroup is read after lingering and before any file is installed; the files
/// are installed before the setup tool runs, and the tool, which writes the
/// user unit before it starts the service, leaves the unit when the start
/// fails. Not observed on a host.
fn node_daemon_prepare(w: &mut World, args: &[&str]) -> Outcome {
    let dry = args.contains(&"--dry-run");
    let resumable =
        w.node_unit_left && w.node_daemon_recorded && !w.node_daemon && !w.node_daemon_done;
    let mut text = String::new();
    if resumable {
        text.push_str("node-daemon: stratum-node has an unfinished install made by this command (the user unit docker.service exists), not enabled and not running; Docker's setup tool is run again to finish it (it keeps the unit file and starts the service).\n");
    } else if w.node_daemon || w.node_unit_left {
        let (items, ok) = node_daemon_items(w, node_daemon_input_problem(w, args).as_deref());
        text = format!("node-daemon: a rootless Docker daemon already exists for stratum-node (the user unit docker.service exists).\n{items}");
        if ok {
            if w.node_daemon_recorded {
                w.node_daemon_done = true;
            }
            text.push_str("node-daemon: already present, nothing changed.\n");
            return Outcome::ok(&text);
        }
        text.push_str("node-daemon: REFUSED. The daemon above does not pass the checks, and this command never reinstalls, reconfigures or restarts a daemon that is enabled or running, or one it did not make. Fix it by hand, or remove it by hand, then run again.\nstratum-host.sh node-daemon prepare: stopped; nothing was changed.\n");
        return Outcome {
            code: 1,
            stdout: text,
            stderr: String::new(),
        };
    }
    let stop = |item: &str, why: &str| {
        Outcome {
        code: 1,
        stdout: format!("FAIL  node-daemon {item}: {why}\nstratum-host.sh node-daemon prepare: stopped; nothing after it was done.\n"),
        stderr: String::new(),
    }
    };
    if arg_after(args, "--rootless-extras").is_none() || arg_after(args, "--slirp4netns").is_none()
    {
        return stop("inputs", "stratum-node has no rootless daemon, and one cannot be installed without --rootless-extras and --slirp4netns, each with its SHA-256");
    }
    if let Some(p) = node_daemon_input_problem(w, args) {
        return stop("inputs", &p);
    }
    text.push_str(
        "node-daemon: stratum-node has no rootless daemon; installing, checksums verified.\n",
    );
    if dry {
        if !w.node_linger {
            text.push_str("      would run: loginctl enable-linger stratum-node\n");
        }
        text.push_str("      would run as stratum-node: install 0755 /home/stratum-node/bin/rootlesskit\n      would run as stratum-node: /home/stratum-node/bin/dockerd-rootless-setuptool.sh install\nnode-daemon prepare (dry run): the lines marked 'would' would be done.\n");
        return Outcome::ok(&text);
    }
    w.node_linger = true;
    if w.node_cgroups_unusable {
        return stop(
            "cgroups",
            "cannot read the node user's cgroup.controllers (is its manager running?)",
        );
    }
    w.node_files_installed = true;
    // The record is written before the setup tool runs.
    w.node_daemon_recorded = true;
    if w.node_user_manager_unreachable {
        return stop("daemon", "the node user's systemd user manager cannot be reached (systemctl --user show-environment fails), and Docker's setup tool would then install nothing; nothing was installed");
    }
    if w.node_setup_tool_fails {
        w.node_unit_left = true;
        return stop("daemon", "the setup tool failed");
    }
    w.node_unit_left = false;
    w.node_daemon = true;
    w.node_daemon_done = true;
    text.push_str(
        "node-daemon prepare: done; what was created is recorded in stratum-node-daemon.state.\n",
    );
    Outcome::ok(&text)
}

/// `stratum-host.sh node-daemon load-image [--dry-run] --image-sha256 SHA
/// [--expect-image REPO:TAG]... FILE`.
///
/// Stands for: `do_nd_load_image`. In the script's order: the daemon's socket
/// must be there, then a directory root cannot trust or a file that is not
/// there or whose digest differs (read when the script copies it, so
/// `archive_changes_before_load` models a file replaced after the flow's own
/// check) is refused before anything reaches the daemon (exit 1, "nothing was
/// loaded", and the real digest is not printed). The script loads a root-private
/// copy, so a file that changes after the copy changes nothing: there is no
/// second digest to fail on. `docker load` that fails part-way leaves images
/// behind (`load_fails_midway`); a tag that moves is reported and is not "nothing
/// changed" (`load_moves_tags`); a tag outside the `--expect-image` list fails
/// the run after the load (`load_adds_tag_outside_profile`); a repeat adds
/// nothing and says "already present". Known from reading the function and
/// from the shell test's `load_image_*` cases, which run the real script. Not
/// observed on a host.
fn node_daemon_load_image(w: &mut World, args: &[&str]) -> Outcome {
    let dry = args.contains(&"--dry-run");
    let (Some(sha), Some(path)) = (arg_after(args, "--image-sha256"), args.last().copied()) else {
        return Outcome {
            code: 2,
            stdout: String::new(),
            stderr: "stratum-host.sh: node-daemon load-image needs --image-sha256\n".into(),
        };
    };
    let stop = |item: &str, why: &str| {
        Outcome {
        code: 1,
        stdout: format!("FAIL  node-daemon {item}: {why}\nstratum-host.sh node-daemon load-image: stopped; nothing after it was done.\n"),
        stderr: String::new(),
    }
    };
    // The script looks at the socket first.
    if !w.node_daemon {
        return stop("daemon", "the node daemon's socket /run/user/901/docker.sock is missing or a link; nothing was loaded");
    }
    let dir = Path::new(path).parent().unwrap_or_else(|| Path::new("/"));
    let mut chain: Vec<&Path> = dir.ancestors().collect();
    chain.reverse();
    if let Some((p, why)) = chain
        .into_iter()
        .find_map(|p| w.untrusted.get(p).map(|why| (p, why)))
    {
        return stop(
            "archive",
            &format!(
                "{} {why}; root will not open an archive anyone else could replace",
                p.display()
            ),
        );
    }
    if let Some(sha_now) = w.archive_changes_before_load.remove(Path::new(path)) {
        if let Some(f) = w.files.get_mut(Path::new(path)) {
            f.0 = sha_now;
        }
    }
    let Some(now) = w.files.get(Path::new(path)).map(|f| f.0.clone()) else {
        return stop(
            "archive",
            &format!("{path} is not a regular file, or is a link"),
        );
    };
    if now != sha {
        return stop(
            "archive",
            &format!("nothing was loaded: SHA-256 of {path} does not match the one given"),
        );
    }
    if w.load_unfinished.iter().any(|a| a == sha) {
        return stop("archive", "an earlier load of this archive did not finish its tag check (record nd-loading in stratum-node-daemon.state), so a tag outside the profile's images may already be in the node daemon. List the images as the node account, remove any that you do not expect, delete that line from the record file, and run again. Nothing was loaded");
    }
    if w.load_refused.iter().any(|a| a == sha) {
        return stop("archive", "this archive was loaded before and added tags outside the profile's images (record nd-refused in stratum-node-daemon.state); those images are still in the node daemon. Remove them as the node account, delete that line from the record file, and run again. Nothing was loaded");
    }
    if dry {
        return Outcome::ok(&format!("node-daemon load-image (dry run): {path} matches the digest given and would be loaded.\n"));
    }
    if w.load_fails_midway {
        if args.contains(&"--expect-image") {
            w.load_unfinished.push(sha.to_owned());
        }
        w.loaded_archives.push(sha.to_owned());
        return Outcome {
            code: 1,
            stdout: format!("FAIL  node-daemon daemon: docker load of {path} failed; images may already be loaded and tags moved before it failed (new images: sha256:{}; tags added: none; tags moved: none); this command cannot unload them\nstratum-host.sh node-daemon load-image: stopped; nothing after it was done.\n", &sha[..16]),
            stderr: String::new(),
        };
    }
    let repeat = w.loaded_archives.iter().any(|a| a == sha);
    if repeat && !w.load_moves_tags {
        return Outcome::ok(&format!("node-daemon load-image: already present: {path} added no image and moved no tag; nothing changed.\n"));
    }
    if !repeat {
        w.loaded_archives.push(sha.to_owned());
    }
    let mut text = format!("node-daemon load-image: created: loaded {path}; new images: sha256:{}; tags added: stratum-node:1; recorded in stratum-node-daemon.state.\n", &sha[..16]);
    if w.load_moves_tags {
        text.push_str(
            "node-daemon load-image: tag MOVED stratum-node:1 from sha256:0000 to sha256:1111\n",
        );
    }
    let expected: Vec<&str> = args
        .windows(2)
        .filter(|p| p[0] == "--expect-image")
        .map(|p| p[1])
        .collect();
    if w.load_adds_tag_outside_profile && !expected.is_empty() {
        w.load_refused.push(sha.to_owned());
        text.push_str("FAIL  node-daemon images: tags outside the profile's images were added or moved: busybox:latest; the images are loaded and this command cannot unload them, so remove them by hand if you do not trust the archive\nstratum-host.sh node-daemon load-image: stopped; nothing after it was done.\n");
        return Outcome {
            code: 1,
            stdout: text,
            stderr: String::new(),
        };
    }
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
