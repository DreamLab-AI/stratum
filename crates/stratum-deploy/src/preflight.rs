//! Preflight (stage S0): read-only checks that write nothing, the state file
//! included. Each failure says what was found, why Stratum needs it and a
//! remedy as commands the operator can run. Warnings do not block.

use std::path::{Path, PathBuf};

use crate::facts::{Account, Facts};

/// Which parts of a node the host will run. The pods-only profile also
/// changes what the flow does: it names the Compose overlay
/// [`PODS_ONLY_OVERLAY`] in the instance file, skips host preparation (which
/// makes the tenant account, its daemon and the bridges) and builds four
/// images, not five plus the runner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Profile {
    /// Node, signer, gate, pod, proxy, tenant daemon and runner.
    Full,
    /// Node, signer, gate and pod only.
    PodsOnly,
}

/// Where the images come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ImageSource {
    /// Built on the host from the checksummed sources (the default).
    Build,
    /// Pulled by digest. No images are published (decision D1), so this is
    /// refused before anything is fetched.
    Pull,
    /// Loaded from archives. The archives' digests are checked; loading them
    /// into the node account's daemon needs a script entry that does not exist.
    Archive,
}

/// The pods-only Compose overlay, as the instance file names it in
/// `STRATUM_NODE_OVERRIDES` (relative to the release's `deploy/` directory).
pub const PODS_ONLY_OVERLAY: &str = "compose.pods-only.yml";
/// The federation overlay: it uses the same `!override` tag, so it needs the
/// same Compose floor.
pub const FEDERATION_OVERLAY: &str = "compose.federation.yml";
/// The overlays that cannot be layered with the pods-only one, as the
/// instance file names them, each with the reason.
pub const PODS_ONLY_CONFLICTS: [(&str, &str); 2] = [
    (
        "compose.egress.yml",
        "it sets STRATUM_EGRESS_SOCKET_DIR on the node, which the controller refuses without the two work flags, and it adds the egress service on a network with a way out",
    ),
    (
        "compose.federation.yml",
        "it replaces the node's whole command, so after the pods-only overlay the work flags come back and the node cannot start, and before it the federation flag is dropped without a word; the two have not been made to compose, so federation is not supported with pods-only yet",
    ),
];

/// Whether `overrides` (the entries of `STRATUM_NODE_OVERRIDES`) names `file`
/// of the release's `deploy/` directory: by its bare name, or by its exact
/// absolute path in `release_dir`. One rule, for the flow and for the fake host.
#[must_use]
pub fn names_overlay(overrides: &[String], release_dir: &Path, file: &str) -> bool {
    let absolute = release_dir.join("deploy").join(file);
    overrides
        .iter()
        .any(|o| o == file || Path::new(o) == absolute)
}

const GIB: u64 = 1024 * 1024 * 1024;
/// Placeholder: reasoned, not measured (design, section 3.9). Memory the full profile needs.
pub const FULL_MIN_MEMORY: u64 = 4 * GIB;
/// Placeholder: reasoned, not measured. Memory the pods-only profile needs.
pub const PODS_MIN_MEMORY: u64 = GIB;
/// Placeholder: reasoned, not measured. Memory a source build of the images needs.
pub const BUILD_MIN_MEMORY: u64 = 4 * GIB;
/// Placeholder: reasoned, not measured. Free disk the full profile needs.
pub const FULL_MIN_DISK: u64 = 20 * GIB;
/// Placeholder: reasoned, not measured. Free disk the pods-only profile needs.
pub const PODS_MIN_DISK: u64 = 5 * GIB;
/// The one Docker Engine major version recorded on a host (29.9.2, in the
/// deploy guide). Others are outside the tested range.
pub const TESTED_ENGINE_MAJOR: u32 = 29;
const EM_X86_64: u16 = 62;
const EM_AARCH64: u16 = 183;

/// A file the operator gives with the digest it must have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    /// Where the file is.
    pub path: PathBuf,
    /// Its expected SHA-256, lower-case hex.
    pub sha256: String,
}

/// What preflight checks.
#[derive(Debug, Clone)]
pub struct Input<'a> {
    /// The chosen profile.
    pub profile: Profile,
    /// Where images come from.
    pub images: ImageSource,
    /// The instance's loopback admin port.
    pub node_port: u16,
    /// The instance's loopback gate port.
    pub gate_port: u16,
    /// The unpacked release, whose `deploy/` directory holds the overlay.
    pub release_dir: &'a Path,
    /// The instance file's `STRATUM_NODE_OVERRIDES`, split on `:`.
    pub node_overrides: &'a [String],
    /// The state directory, whose file system must have room.
    pub state_dir: &'a Path,
    /// The node daemon account's name.
    pub node_user: &'a str,
    /// The tenant daemon account's name.
    pub tenant_user: &'a str,
    /// `STRATUM_TENANT_HOME` from the instance file, if set.
    pub tenant_home: Option<&'a Path>,
    /// The rootless extras archive.
    pub extras: Option<&'a Artifact>,
    /// The `slirp4netns` binary.
    pub slirp: Option<&'a Artifact>,
    /// `true` when a download of the extras archive was asked for, so its
    /// absence now is not a failure.
    pub extras_download: bool,
    /// The same for `slirp4netns`.
    pub slirp_download: bool,
}

/// Whether a finding blocks the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Severity {
    /// The run does not go on.
    Fail,
    /// The operator is told, and acknowledges where a stage asks.
    Warn,
}

/// One finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// A stable identifier, used by tests and the state file.
    pub id: &'static str,
    /// Whether it blocks.
    pub severity: Severity,
    /// What was found.
    pub found: String,
    /// Why Stratum needs it.
    pub why: &'static str,
    /// The remedy as commands (or, where there is no command, plain steps).
    pub remedy: Vec<String>,
}

fn fail(id: &'static str, found: impl Into<String>, why: &'static str, remedy: &[&str]) -> Finding {
    Finding {
        id,
        severity: Severity::Fail,
        found: found.into(),
        why,
        remedy: remedy.iter().map(|r| (*r).to_owned()).collect(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnMissing {
    Fail,
    Download,
}

impl From<bool> for OnMissing {
    fn from(download_asked: bool) -> Self {
        if download_asked {
            Self::Download
        } else {
            Self::Fail
        }
    }
}

fn gib(bytes: u64) -> String {
    format!("{}.{} GiB", bytes / GIB, (bytes % GIB) * 10 / GIB)
}

/// Runs every check and returns the findings, failures first.
#[must_use]
pub fn run(facts: &dyn Facts, input: &Input<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    platform(facts, &mut out);
    resources(facts, input, &mut out);
    engine(facts, &mut out);
    let machine = match facts.arch().as_str() {
        "x86_64" => Some(EM_X86_64),
        "aarch64" => Some(EM_AARCH64),
        _ => None,
    };
    if let Some(machine) = machine {
        // G2c will bring this back for the pods-only profile: the node
        // account's own daemon (S3) is installed from the same two inputs.
        // Nothing in the pods-only profile uses the extras archive or
        // `slirp4netns` until the node account's own daemon has a stage (S3),
        // so a pods-only run does not demand them. When they are given, they
        // are still checked.
        let wanted =
            |given: bool, download: bool| input.profile == Profile::Full || given || download;
        if wanted(input.extras.is_some(), input.extras_download) {
            artifact_findings(
                facts,
                "extras",
                input.extras,
                machine,
                OnMissing::from(input.extras_download),
                &mut out,
            );
        }
        if wanted(input.slirp.is_some(), input.slirp_download) {
            artifact_findings(
                facts,
                "slirp",
                input.slirp,
                machine,
                OnMissing::from(input.slirp_download),
                &mut out,
            );
        }
    }
    network(facts, input, &mut out);
    profile_files(facts, input, &mut out);
    if !facts.clock_synchronised() {
        out.push(fail(
            "clock",
            "the clock is not synchronised",
            "signed requests carry the time, and the claim signature must reach the node within 60 seconds",
            &["timedatectl set-ntp true", "timedatectl show -p NTPSynchronized"],
        ));
    }
    if input.profile == Profile::Full {
        tenant_home(facts, input, &mut out);
    }
    out.extend(account_failures(facts, input.node_user));
    out.extend(account_warnings(facts, input.node_user));
    out.sort_by_key(|f| f.severity == Severity::Warn);
    out
}

/// `prepare` makes the tenant account itself and needs a home for it: with none
/// set it stops at item 2 asking for `--tenant-home`, which this flow cannot
/// pass, so the instance file must name one, at a path that does not exist yet.
fn tenant_home(facts: &dyn Facts, input: &Input<'_>, out: &mut Vec<Finding>) {
    if facts.account(input.tenant_user).is_some() {
        return;
    }
    match input.tenant_home {
        None => out.push(fail(
            "tenant-home-unset",
            format!("the tenant account {} does not exist and the instance file sets no STRATUM_TENANT_HOME", input.tenant_user),
            "stratum-host.sh prepare creates the tenant account and stops at item 2 without a home to give it; the flow cannot pass --tenant-home",
            &["add a line to the instance file, for example: STRATUM_TENANT_HOME=/var/lib/stratum-jobs-<instance>", "the directory must not exist yet and its parent must"],
        )),
        Some(home) if facts.exists_in_any_form(home) => out.push(fail(
            "tenant-home-exists",
            format!("STRATUM_TENANT_HOME {} already exists", home.display()),
            "stratum-host.sh prepare refuses to adopt an existing directory as the new tenant account's home",
            &["name a path that does not exist in STRATUM_TENANT_HOME, or move the directory aside"],
        )),
        Some(home) => {
            let parent = home.parent().unwrap_or_else(|| Path::new("/"));
            if !facts.is_directory(parent) {
                out.push(fail(
                    "tenant-home-parent-missing",
                    format!("the parent {} of STRATUM_TENANT_HOME does not exist", parent.display()),
                    "stratum-host.sh prepare stops at item 2, after the node account was made, when the parent of the new tenant account's home is missing",
                    &["create the parent directory, or name another path in STRATUM_TENANT_HOME"],
                ));
            }
        }
    }
}

fn platform(facts: &dyn Facts, out: &mut Vec<Finding>) {
    if !facts.is_linux_systemd() {
        out.push(fail(
            "os",
            "this host is not Linux with systemd as process 1",
            "the rootless daemons run as systemd user services, and the host script uses systemd and loginctl",
            &["use a Linux distribution that runs systemd (see the deploy guide's supported hosts)"],
        ));
    }
    if !facts.cgroup_v2() {
        out.push(fail(
            "cgroup",
            "the cgroup v2 unified hierarchy is not mounted at /sys/fs/cgroup",
            "job limits (memory, CPU, processes) come from delegated cgroup v2 controllers",
            &["add systemd.unified_cgroup_hierarchy=1 to the kernel command line, then reboot"],
        ));
    }
    if !matches!(facts.arch().as_str(), "x86_64" | "aarch64") {
        out.push(fail(
            "arch",
            format!("the architecture is {}", facts.arch()),
            "images are built for x86_64 and aarch64 only",
            &["use an x86_64 or aarch64 host"],
        ));
    }
}

fn resources(facts: &dyn Facts, input: &Input<'_>, out: &mut Vec<Finding>) {
    let (min_mem, min_disk, name) = match input.profile {
        Profile::Full => (FULL_MIN_MEMORY, FULL_MIN_DISK, "full"),
        Profile::PodsOnly => (PODS_MIN_MEMORY, PODS_MIN_DISK, "pods-only"),
    };
    let mem = facts.mem_total_bytes();
    if mem.is_none_or(|m| m < min_mem) {
        // GD24: below the full profile's minimum, the finding says which
        // profile would fit and, honestly, that the flow cannot deploy it yet.
        let pods_fits = input.profile == Profile::Full && mem.is_some_and(|m| m >= PODS_MIN_MEMORY);
        let remedy: &[&str] = if pods_fits {
            &[
                "the pods-only profile (node, signer, gate and pod, with no jobs, applications, sessions or workspaces) would fit this host's memory, but this flow cannot deploy it here yet: the only image source it can run is a build, which needs 4 GiB, and a smaller path (the small-host slice) is not built",
                "use a host with more memory",
            ]
        } else if input.profile == Profile::Full {
            &["no profile fits this host: use a larger host"]
        } else {
            &["use a larger host"]
        };
        out.push(fail(
            "memory",
            format!(
                "memory is {}; the {name} profile needs {} (a reasoned figure, not measured)",
                mem.map_or("unknown".to_owned(), gib),
                gib(min_mem)
            ),
            "the daemons, the node's services and a job's memory ceiling must fit",
            remedy,
        ));
    }
    if input.images == ImageSource::Build && mem.is_none_or(|m| m < BUILD_MIN_MEMORY) {
        out.push(fail(
            "build-memory",
            format!(
                "memory is {}; building the images from source needs {} (a reasoned figure, not measured)",
                mem.map_or("unknown".to_owned(), gib),
                gib(BUILD_MIN_MEMORY)
            ),
            "the Rust build's link step exceeds a small host's memory",
            &[
                "use a host with more memory, or build the images on another machine",
                "no images are published (decision D1), so --images pull is refused, and loading image archives into the node account's daemon needs a script entry that does not exist yet: a small host cannot be deployed by this flow today",
            ],
        ));
    }
    let disk = facts.disk_free_bytes(input.state_dir);
    if disk.is_none_or(|d| d < min_disk) {
        out.push(fail(
            "disk",
            format!(
                "free disk is {}; the {name} profile needs {} (a reasoned figure, not measured)",
                disk.map_or("unknown".to_owned(), gib),
                gib(min_disk)
            ),
            "images, pod data, backups and workspace slots are kept on this disk",
            &["add disk or free space", "df -h"],
        ));
    }
}

/// The profile and the instance file must agree, the pods-only overlay must
/// be readable, and no overlay known to conflict with it may be named. The
/// flow never edits the instance file: it says which line to change. That
/// Compose understood the overlay is not decided here but in S5, from the
/// resolved configuration, as the node account.
fn profile_files(facts: &dyn Facts, input: &Input<'_>, out: &mut Vec<Finding>) {
    let overlay_path = input.release_dir.join("deploy").join(PODS_ONLY_OVERLAY);
    let names_pods_only = names_overlay(input.node_overrides, input.release_dir, PODS_ONLY_OVERLAY);
    match (input.profile, names_pods_only) {
        (Profile::PodsOnly, false) => out.push(fail(
            "overlay-missing",
            format!("the profile is pods-only but STRATUM_NODE_OVERRIDES does not name {PODS_ONLY_OVERLAY}"),
            "without the overlay the node project starts the proxy and the node expects a runner and a bridge directory that a pods-only host does not have",
            &["set this line in the instance file: STRATUM_NODE_OVERRIDES=compose.pods-only.yml (colon-separate it from any other overlay)", "stratum-instance check"],
        )),
        (Profile::Full, true) => out.push(fail(
            "overlay-unexpected",
            format!("the profile is full but STRATUM_NODE_OVERRIDES names {PODS_ONLY_OVERLAY}"),
            "the pods-only overlay removes the work plane, so a full node started with it would have no proxy and no runner",
            &["remove compose.pods-only.yml from STRATUM_NODE_OVERRIDES, or run with --profile pods-only", "stratum-instance check"],
        )),
        _ => {}
    }
    if input.profile != Profile::PodsOnly {
        return;
    }
    if let Err(err) = facts.read_trusted(&overlay_path) {
        out.push(fail(
            "overlay-unreadable",
            format!("{} cannot be read as a file root can trust: {err}", overlay_path.display()),
            "root reads the overlay's text before the node project is built from it, so it must be a regular file owned by root that no one else can write",
            &["use a release that ships deploy/compose.pods-only.yml, owned by root and closed to group and others"],
        ));
    }
    for (file, why) in PODS_ONLY_CONFLICTS {
        if names_overlay(input.node_overrides, input.release_dir, file) {
            out.push(fail(
                "overlay-conflict",
                format!("the profile is pods-only and STRATUM_NODE_OVERRIDES names {file}"),
                why,
                &[
                    &format!("remove {file} from STRATUM_NODE_OVERRIDES, or run the full profile"),
                    "stratum-instance check",
                ],
            ));
        }
    }
}

fn engine(facts: &dyn Facts, out: &mut Vec<Finding>) {
    match facts.engine_version() {
        None => out.push(fail(
            "docker-missing",
            "dockerd is not installed",
            "both rootless daemons run the engine's own binaries, and the rootless extras archive must match its version",
            &["install Docker Engine from your distribution or from Docker's repository (see https://docs.docker.com/engine/install/)", "dockerd --version"],
        )),
        Some(version) => {
            let major: Option<u32> = version.split('.').next().and_then(|m| m.parse().ok());
            if major != Some(TESTED_ENGINE_MAJOR) {
                out.push(fail(
                    "docker-version",
                    format!("the Docker Engine is {version}; only {TESTED_ENGINE_MAJOR}.x has been run on a host"),
                    "the rootless setup was tried against that engine only",
                    &["install a Docker Engine 29.x package, then: dockerd --version"],
                ));
            }
        }
    }
}

/// The artifact findings alone, with no download pending: what the
/// download stage checks once the files are in place.
#[must_use]
pub fn artifact_findings_for(
    facts: &dyn Facts,
    extras: Option<&Artifact>,
    slirp: Option<&Artifact>,
) -> Vec<Finding> {
    let machine = match facts.arch().as_str() {
        "x86_64" => EM_X86_64,
        "aarch64" => EM_AARCH64,
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    artifact_findings(facts, "extras", extras, machine, OnMissing::Fail, &mut out);
    artifact_findings(facts, "slirp", slirp, machine, OnMissing::Fail, &mut out);
    out
}

fn artifact_findings(
    facts: &dyn Facts,
    label: &'static str,
    art: Option<&Artifact>,
    machine: u16,
    on_missing: OnMissing,
    out: &mut Vec<Finding>,
) {
    let (missing, checksum, arch) = if label == "extras" {
        ("extras-missing", "extras-checksum", "extras-arch")
    } else {
        ("slirp-missing", "slirp-checksum", "slirp-arch")
    };
    let what = if label == "extras" {
        "the rootless extras archive"
    } else {
        "the slirp4netns binary"
    };
    let how = if label == "extras" {
        "download docker-rootless-extras-<engine version>.tgz for this architecture from Docker's static builds page, then pass it with --rootless-extras and its SHA-256 with --rootless-extras-sha256 (or give --rootless-extras-url and the digest, and the flow will ask before it downloads)"
    } else {
        "obtain a static slirp4netns binary for this architecture, then pass it with --slirp4netns and its SHA-256 with --slirp4netns-sha256 (or give --slirp4netns-url and the digest)"
    };
    let why = "the node daemon's rootless networking and engine binaries come from it, verified by SHA-256";
    let Some(art) = art else {
        out.push(fail(missing, format!("{what} was not given"), why, &[how]));
        return;
    };
    match facts.file_sha256(&art.path) {
        Ok(None) if on_missing == OnMissing::Download => out.push(Finding {
            id: missing,
            severity: Severity::Warn,
            found: format!("{what} is not at {} yet; the download stage will fetch it, after you confirm its URL and digest", art.path.display()),
            why,
            remedy: Vec::new(),
        }),
        Ok(None) => out.push(fail(missing, format!("{what} is missing at {}", art.path.display()), why, &[how])),
        Err(err) => out.push(fail(checksum, format!("{what} cannot be read: {err}"), why, &["ls -l <the file>"])),
        Ok(Some(actual)) => {
            if actual != art.sha256 {
                out.push(fail(
                    checksum,
                    format!("the SHA-256 of {what} is {actual}, not the {} given", art.sha256),
                    why,
                    &["download the file again, and take the expected digest from the publisher, not from the download"],
                ));
            }
            // Root never parses an archive whose digest did not match.
            if actual != art.sha256 {
                return;
            }
            let found = if label == "extras" { facts.archive_elf_machine(&art.path) } else { facts.elf_machine(&art.path) };
            if found != Some(machine) {
                out.push(fail(
                    arch,
                    format!("{what} is not built for this host's architecture (ELF machine {found:?}, wanted {machine})"),
                    why,
                    &[how],
                ));
            }
        }
    }
}

fn network(facts: &dyn Facts, input: &Input<'_>, out: &mut Vec<Finding>) {
    let Some(listeners) = facts.listeners() else {
        out.push(fail(
            "listeners-unknown",
            "the listening sockets could not be listed",
            "the flow must know that nothing else uses the instance's ports and that nothing listens on them off loopback",
            &["install iproute2 so that `ss` exists, then: ss -H -ltn"],
        ));
        return;
    };
    for port in [input.node_port, input.gate_port] {
        let at: Vec<_> = listeners.iter().filter(|l| l.port == port).collect();
        if at.iter().any(|l| l.is_loopback()) {
            out.push(fail(
                "port-in-use",
                format!("a process already listens on loopback port {port}"),
                "the node publishes its admin API and its gate on these loopback ports",
                &["ss -ltnp", "choose other ports in the instance file (STRATUM_NODE_PORT, STRATUM_GATE_PORT)"],
            ));
        }
        if at.iter().any(|l| !l.is_loopback()) {
            out.push(fail(
                "public-listener",
                format!("a process listens on port {port} on a non-loopback address"),
                "a node's ports must be reachable from loopback only until the operator decides otherwise",
                &["ss -ltnp  # then check what can reach it, as the deploy guide's \"Check what the host can reach\" shows", "stop that listener or choose other ports in the instance file"],
            ));
        }
    }
}

/// The remedy for a node account that lacks the one UID range and the one GID
/// range of 65536 that item 3 of `stratum-host.sh` requires of it. The flow
/// never runs these itself: they change an account.
#[must_use]
pub fn subid_remedy(name: &str) -> Vec<String> {
    vec![
        "cat /etc/subuid /etc/subgid   # see every range in use".to_owned(),
        "awk -F: 'NF >= 3 {e = $2 + $3; if (e > m) m = e} END {printf \"%d\\n\", int((m + 65535) / 65536) * 65536}' /etc/subuid /etc/subgid   # a free start, aligned to 65536".to_owned(),
        format!("usermod --add-subuids <START>-<START+65535> --add-subgids <START>-<START+65535> {name}   # with that start; the node account needs exactly one range of each"),
        "then run the flow again".to_owned(),
    ]
}

/// The failures for an existing node daemon account: one that is root, and
/// one without the subordinate ranges `prepare` needs and never adds.
#[must_use]
pub fn account_failures(facts: &dyn Facts, name: &str) -> Vec<Finding> {
    let Some(account) = facts.account(name) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if account.uid == 0 {
        out.push(fail(
            "account-root",
            format!("account {name} is user ID 0: it is root or another name for root"),
            "the node daemon must be an unprivileged account; the rootless daemon and its isolation mean nothing as root",
            &["name a different, unprivileged account in STRATUM_NODE_USER in the instance file, or let the flow create one"],
        ));
    } else if !facts.has_subid_ranges(name, account.uid) {
        let mut remedy = subid_remedy(name);
        remedy.insert(0, "(a system account made with `useradd -r` has none; an ordinary one made with `useradd` usually does)".to_owned());
        out.push(Finding {
            id: "account-subids",
            severity: Severity::Fail,
            found: format!("account {name} does not have exactly one UID range and one GID range of at least 65536 in /etc/subuid and /etc/subgid"),
            why: "stratum-host.sh item 3 stops, and never changes the node account, when it does not; the rootless Docker daemon needs the ranges",
            remedy,
        });
    }
    out
}

/// The GD19 warnings for an existing node daemon account: until the node is
/// claimed this account can read the bootstrap token. Empty when the account
/// does not exist.
#[must_use]
pub fn account_warnings(facts: &dyn Facts, name: &str) -> Vec<Finding> {
    let Some(account) = facts.account(name) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let why =
        "until the claim, this account can read the bootstrap token and so can claim the node";
    let mut warn = |id: &'static str, found: String, remedy: &[&str]| {
        out.push(Finding {
            id,
            severity: Severity::Warn,
            found,
            why,
            remedy: remedy.iter().map(|r| (*r).to_owned()).collect(),
        });
    };
    login_warnings(name, &account, &mut warn);
    out
}

fn login_warnings(
    name: &str,
    account: &Account,
    warn: &mut impl FnMut(&'static str, String, &[&str]),
) {
    let nologin = [
        "/usr/sbin/nologin",
        "/sbin/nologin",
        "/bin/false",
        "/usr/bin/false",
    ];
    if !nologin.contains(&account.shell.as_str()) {
        warn(
            "account-shell",
            format!("account {name} has a login shell ({})", account.shell),
            &["Stratum will not change it. If you want to: usermod -s /usr/sbin/nologin <name>"],
        );
    }
    let usable = account
        .password_field
        .as_deref()
        .is_none_or(|p| p.is_empty() || !(p.starts_with('!') || p.starts_with('*')));
    if usable {
        warn(
            "account-password",
            format!("account {name} has a usable password, or its password could not be read"),
            &["Stratum will not change it. If you want to: passwd -l <name>"],
        );
    }
    if account.has_authorized_keys {
        warn(
            "account-authorized-keys",
            format!("account {name} has an authorized_keys file"),
            &["Stratum will not change it. Review ~/.ssh/authorized_keys of that account (a custom AuthorizedKeysFile in sshd_config is not inspected: read `sshd -T | grep -i authorizedkeysfile` too)"],
        );
    }
    let privileged: Vec<&str> = account
        .supplementary_groups
        .iter()
        .map(String::as_str)
        .chain(std::iter::once(account.primary_group.as_str()))
        .filter(|g| {
            matches!(
                *g,
                "docker" | "sudo" | "wheel" | "lxd" | "incus" | "libvirt" | "disk" | "root"
            )
        })
        .collect();
    if !privileged.is_empty() {
        warn(
            "account-privileged-group",
            format!(
                "account {name} is a member of {}, which gives it the power of root",
                privileged.join(", ")
            ),
            &["Stratum will not change it. If you want to: gpasswd -d <name> <group>   # for each group named"],
        );
    }
    if !account.group_members.is_empty() {
        warn(
            "account-group",
            format!(
                "account {name} shares its group with {}",
                account.group_members.join(", ")
            ),
            &["Stratum will not change it. Review: getent group <name>"],
        );
    }
    if account.runtime_dir_mode.is_some_and(|m| m != 0o700) {
        warn(
            "account-runtime-dir",
            format!(
                "the runtime directory of {name} is mode {:o}, not 700",
                account.runtime_dir_mode.unwrap_or(0)
            ),
            &["Stratum will not change it. Review: ls -ld /run/user/<uid>"],
        );
    }
}
