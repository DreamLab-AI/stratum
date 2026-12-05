//! The fixed job profile, and its normalised, versioned form (`job/1`).
//!
//! [`build_spec`] is the only constructor of a [`ContainerSpec`]: the
//! profile lives here, in code, and no request field can change it. The
//! controller supplies only the lease, owner, generation, installation,
//! image, limits and the job's fixed environment.
//!
//! [`expected`] turns a spec into the [`NormalisedProfile`] a correct
//! daemon should report, and [`normalise`] turns a daemon's inspect output
//! (`docker inspect` JSON, or the Engine API's inspect answer) into the same
//! shape. The identity check behind `container_identity_conflict` compares
//! the two, and so does E3b.13. A [`NormalisedProfile`] has no member for
//! the container's environment, so `Config.Env`, which carries the lease
//! secret, can never appear in one.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use stratum_node_core::DidNostr;
use stratum_work_wire::runner::{
    container_name, CreateRequest, LABEL_GENERATION, LABEL_INSTALLATION, LABEL_LEASE, LABEL_NODE,
    LABEL_OWNER, LABEL_PROFILE, PROFILE_VERSION,
};

use crate::backend::{BindMount, ContainerSpec, SpecEnv};

/// The user every job runs as, overriding the image's own `User`.
pub const JOB_USER: &str = "65532:65532";
/// Where the lease directory is mounted, read-only, in the container.
pub const LEASE_DIR_TARGET: &str = "/run/stratum";
/// Where the scratch tmpfs is mounted.
pub const TMP_TARGET: &str = "/tmp";
/// The grace a stop gives between SIGTERM and SIGKILL.
pub const STOP_GRACE: Duration = Duration::from_secs(10);

/// The standard mounts the runtime adds to every container (Docker's
/// default OCI specification). Listed in a profile's `runtime_mounts`,
/// never compared, so the host trial can match them against
/// `/proc/self/mountinfo` (E3b.16).
const RUNTIME_STANDARD_MOUNTS: [&str; 7] = [
    "/proc",
    "/dev",
    "/dev/pts",
    "/dev/mqueue",
    "/dev/shm",
    "/sys",
    "/sys/fs/cgroup",
];

/// The files the runtime generates and bind-mounts, keyed by the inspect
/// member that names their host path.
const GENERATED_FILES: [(&str, &str); 3] = [
    ("ResolvConfPath", "/etc/resolv.conf"),
    ("HostnamePath", "/etc/hostname"),
    ("HostsPath", "/etc/hosts"),
];

/// Builds the one container spec the runner will create for a validated
/// request. `lease_bridge` is the lease bridge directory as the tenant
/// daemon resolves it; the only host-sourced mount is its `<lease>/`
/// subdirectory, read-only, at `/run/stratum`.
///
/// Call it only after [`crate::validate::validate`] has accepted the
/// request: it converts the limits to the daemon's signed integers, which
/// validation has already bounded by the runner's ceilings.
pub fn build_spec(node: &DidNostr, lease_bridge: &str, request: &CreateRequest) -> ContainerSpec {
    let lease = request.lease.to_hex();
    let labels = BTreeMap::from([
        (LABEL_NODE.to_owned(), node.to_string()),
        (LABEL_OWNER.to_owned(), request.owner.to_hex()),
        (LABEL_GENERATION.to_owned(), request.generation.to_string()),
        (
            LABEL_INSTALLATION.to_owned(),
            request.installation.to_string(),
        ),
        (LABEL_LEASE.to_owned(), lease.clone()),
        (LABEL_PROFILE.to_owned(), PROFILE_VERSION.to_owned()),
    ]);
    let limits = request.limits;
    let memory = signed(limits.memory_bytes);
    ContainerSpec {
        name: container_name(node, &request.lease),
        image: request.image_id.clone(),
        labels,
        env: SpecEnv::new(request.env.to_env()),
        user: JOB_USER.to_owned(),
        readonly_rootfs: true,
        cap_drop: vec!["ALL".to_owned()],
        security_opt: vec!["no-new-privileges".to_owned()],
        network_mode: "none".to_owned(),
        ipc_mode: "private".to_owned(),
        pid_mode: String::new(),
        cgroupns_mode: "private".to_owned(),
        mounts: vec![BindMount {
            source: format!("{}/{lease}", lease_bridge.trim_end_matches('/')),
            target: LEASE_DIR_TARGET.to_owned(),
            read_only: true,
        }],
        tmpfs: BTreeMap::from([(TMP_TARGET.to_owned(), tmpfs_options(limits.tmp_bytes))]),
        memory,
        memory_swap: memory,
        pids_limit: signed(limits.pids),
        nano_cpus: signed(stratum_node_core::MilliCpus::new(limits.cpus_milli).nano_cpus()),
        log_driver: "none".to_owned(),
        restart_policy: "no".to_owned(),
    }
}

/// The `/tmp` tmpfs options for a scratch size.
fn tmpfs_options(tmp_bytes: u64) -> String {
    format!("size={tmp_bytes},noexec,nosuid,nodev")
}

/// A limit as the daemon's signed integer. Validation keeps every limit
/// at or below a ceiling far below `i64::MAX`; saturation is never reached
/// for a validated request.
fn signed(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// One mount in a normalised profile.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ProfileMount {
    /// The mount type: `bind`, `volume`, `tmpfs`, …
    pub kind: String,
    /// The source as the daemon reports it (a host path for `bind`).
    pub source: String,
    /// The path in the container.
    pub target: String,
    /// Whether it is read-only.
    pub read_only: bool,
}

/// A mount the runtime adds by itself. Listed, never compared.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RuntimeMount {
    /// The path in the container.
    pub target: String,
    /// `runtime` (a standard mount of the OCI specification), `generated`
    /// (a file the runtime writes, such as `/etc/hosts`) or `tmpfs` (the
    /// scratch space, compared through `tmpfs` instead).
    pub kind: String,
}

/// A container's profile in one comparable shape, version `job/1`.
///
/// It holds the members E3b.13 lists. `runtime_mounts` is listed
/// separately and is not part of the comparison; every other member is. It
/// has no member for the environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalisedProfile {
    /// The profile version, `job/1`.
    pub version: String,
    /// The image ID.
    pub image: String,
    /// `Config.User`.
    pub user: String,
    /// `HostConfig.ReadonlyRootfs`.
    pub readonly_rootfs: bool,
    /// `HostConfig.CapAdd`, upper case without `CAP_`, sorted.
    pub cap_add: Vec<String>,
    /// `HostConfig.CapDrop`, upper case without `CAP_`, sorted.
    pub cap_drop: Vec<String>,
    /// `HostConfig.SecurityOpt`, sorted.
    pub security_opt: Vec<String>,
    /// `HostConfig.Privileged`.
    pub privileged: bool,
    /// `HostConfig.Devices`, as `host:container`.
    pub devices: Vec<String>,
    /// `HostConfig.NetworkMode`.
    pub network_mode: String,
    /// `HostConfig.PidMode`; an empty value reads `private`.
    pub pid_mode: String,
    /// `HostConfig.IpcMode`.
    pub ipc_mode: String,
    /// `HostConfig.CgroupnsMode`.
    pub cgroupns_mode: String,
    /// `HostConfig.Mounts`: what was asked.
    pub mounts: Vec<ProfileMount>,
    /// The top-level `Mounts`: what the daemon made. The scratch tmpfs, if
    /// listed there, moves to `runtime_mounts`.
    pub effective_mounts: Vec<ProfileMount>,
    /// `HostConfig.Binds`; must be empty.
    pub binds: Vec<String>,
    /// `HostConfig.StorageOpt`; must be empty.
    pub storage_opt: BTreeMap<String, String>,
    /// `HostConfig.Tmpfs`.
    pub tmpfs: BTreeMap<String, String>,
    /// `HostConfig.Memory`.
    pub memory: i64,
    /// `HostConfig.MemorySwap`.
    pub memory_swap: i64,
    /// `HostConfig.PidsLimit`.
    pub pids_limit: i64,
    /// `HostConfig.NanoCpus`.
    pub nano_cpus: i64,
    /// `HostConfig.LogConfig.Type`.
    pub log_driver: String,
    /// `HostConfig.RestartPolicy.Name`; an empty value reads `no`.
    pub restart_policy: String,
    /// The runtime's own mounts, listed and not compared.
    pub runtime_mounts: Vec<RuntimeMount>,
}

impl NormalisedProfile {
    /// The names of the members that differ from `other`, ignoring
    /// `runtime_mounts`. Empty when the profiles match.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_runner::profile::normalise;
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let a = normalise(&serde_json::json!({"HostConfig": {"Memory": 1}}))?;
    /// let b = normalise(&serde_json::json!({"HostConfig": {"Memory": 2}}))?;
    /// assert_eq!(a.differences(&b), vec!["memory"]);
    /// # Ok(())
    /// # }
    /// ```
    pub fn differences(&self, other: &Self) -> Vec<&'static str> {
        let mut out = Vec::new();
        let mut check = |name: &'static str, same: bool| {
            if !same {
                out.push(name);
            }
        };
        check("version", self.version == other.version);
        check("image", self.image == other.image);
        check("user", self.user == other.user);
        check(
            "readonly_rootfs",
            self.readonly_rootfs == other.readonly_rootfs,
        );
        check("cap_add", self.cap_add == other.cap_add);
        check("cap_drop", self.cap_drop == other.cap_drop);
        check("security_opt", self.security_opt == other.security_opt);
        check("privileged", self.privileged == other.privileged);
        check("devices", self.devices == other.devices);
        check("network_mode", self.network_mode == other.network_mode);
        check("pid_mode", self.pid_mode == other.pid_mode);
        check("ipc_mode", self.ipc_mode == other.ipc_mode);
        check("cgroupns_mode", self.cgroupns_mode == other.cgroupns_mode);
        check("mounts", self.mounts == other.mounts);
        check(
            "effective_mounts",
            self.effective_mounts == other.effective_mounts,
        );
        check("binds", self.binds == other.binds);
        check("storage_opt", self.storage_opt == other.storage_opt);
        check("tmpfs", self.tmpfs == other.tmpfs);
        check("memory", self.memory == other.memory);
        check("memory_swap", self.memory_swap == other.memory_swap);
        check("pids_limit", self.pids_limit == other.pids_limit);
        check("nano_cpus", self.nano_cpus == other.nano_cpus);
        check("log_driver", self.log_driver == other.log_driver);
        check(
            "restart_policy",
            self.restart_policy == other.restart_policy,
        );
        out
    }
}

/// The profile a correct daemon reports for a container created from
/// `spec`. The version is the label the spec carries.
pub fn expected(spec: &ContainerSpec) -> NormalisedProfile {
    let mounts: Vec<ProfileMount> = sorted(
        spec.mounts
            .iter()
            .map(|mount| ProfileMount {
                kind: "bind".to_owned(),
                source: mount.source.clone(),
                target: mount.target.clone(),
                read_only: mount.read_only,
            })
            .collect(),
    );
    NormalisedProfile {
        version: spec.labels.get(LABEL_PROFILE).cloned().unwrap_or_default(),
        image: spec.image.as_str().to_owned(),
        user: spec.user.clone(),
        readonly_rootfs: spec.readonly_rootfs,
        cap_add: Vec::new(),
        cap_drop: sorted(spec.cap_drop.iter().map(|cap| capability(cap)).collect()),
        security_opt: sorted(
            spec.security_opt
                .iter()
                .map(|opt| security_option(opt))
                .collect(),
        ),
        privileged: false,
        devices: Vec::new(),
        network_mode: spec.network_mode.clone(),
        pid_mode: namespace_mode(&spec.pid_mode),
        ipc_mode: spec.ipc_mode.clone(),
        cgroupns_mode: spec.cgroupns_mode.clone(),
        effective_mounts: mounts.clone(),
        mounts,
        binds: Vec::new(),
        storage_opt: BTreeMap::new(),
        tmpfs: spec.tmpfs.clone(),
        memory: spec.memory,
        memory_swap: spec.memory_swap,
        pids_limit: spec.pids_limit,
        nano_cpus: spec.nano_cpus,
        log_driver: spec.log_driver.clone(),
        restart_policy: restart_name(&spec.restart_policy),
        runtime_mounts: standard_runtime_mounts(),
    }
}

/// Why an inspect document could not be normalised.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum NormaliseError {
    /// The input is not one inspect object (or an array holding exactly
    /// one, as `docker inspect` prints).
    #[error("expected one container inspect object")]
    NotOneContainer,
}

/// Normalises one container's inspect output: the Engine API's
/// `GET /containers/{id}/json` answer, or `docker inspect`'s array of one.
///
/// `Config.Env` is never read. Missing members read as empty, `false` or
/// zero, so they cannot match the fixed profile by accident.
///
/// # Errors
///
/// [`NormaliseError::NotOneContainer`] for anything but one object.
///
/// # Examples
///
/// ```
/// use stratum_runner::profile::normalise;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let inspect = serde_json::json!([{
///     "Config": {"User": "65532:65532", "Env": ["STRATUM_LEASE_SECRET=00"],
///                "Labels": {"org.stratum.profile": "job/1"}},
///     "HostConfig": {"NetworkMode": "none", "PidMode": ""}
/// }]);
/// let profile = normalise(&inspect)?;
/// assert_eq!(profile.user, "65532:65532");
/// assert_eq!(profile.pid_mode, "private");
/// assert!(!serde_json::to_string(&profile)?.contains("STRATUM_LEASE_SECRET"));
/// # Ok(())
/// # }
/// ```
pub fn normalise(inspect: &Value) -> Result<NormalisedProfile, NormaliseError> {
    let object = match inspect {
        Value::Array(items) if items.len() == 1 => &items[0],
        Value::Array(_) => return Err(NormaliseError::NotOneContainer),
        other => other,
    };
    if !object.is_object() {
        return Err(NormaliseError::NotOneContainer);
    }
    let config = &object["Config"];
    let host = &object["HostConfig"];

    let mounts = sorted(
        array(&host["Mounts"])
            .iter()
            .map(|mount| ProfileMount {
                kind: text(&mount["Type"]),
                source: text(&mount["Source"]),
                target: text(&mount["Target"]),
                read_only: flag(&mount["ReadOnly"]),
            })
            .collect(),
    );

    let (effective, runtime_mounts) = made_mounts(object);

    let image = {
        let resolved = text(&object["Image"]);
        if resolved.is_empty() {
            text(&config["Image"])
        } else {
            resolved
        }
    };

    Ok(NormalisedProfile {
        version: text(&config["Labels"][LABEL_PROFILE]),
        image,
        user: text(&config["User"]),
        readonly_rootfs: flag(&host["ReadonlyRootfs"]),
        cap_add: sorted(
            strings(&host["CapAdd"])
                .iter()
                .map(|c| capability(c))
                .collect(),
        ),
        cap_drop: sorted(
            strings(&host["CapDrop"])
                .iter()
                .map(|c| capability(c))
                .collect(),
        ),
        security_opt: sorted(
            strings(&host["SecurityOpt"])
                .iter()
                .map(|o| security_option(o))
                .collect(),
        ),
        privileged: flag(&host["Privileged"]),
        devices: array(&host["Devices"])
            .iter()
            .map(|device| {
                format!(
                    "{}:{}",
                    text(&device["PathOnHost"]),
                    text(&device["PathInContainer"])
                )
            })
            .collect(),
        network_mode: text(&host["NetworkMode"]),
        pid_mode: namespace_mode(&text(&host["PidMode"])),
        ipc_mode: text(&host["IpcMode"]),
        cgroupns_mode: text(&host["CgroupnsMode"]),
        mounts,
        effective_mounts: effective,
        binds: strings(&host["Binds"]),
        storage_opt: string_map(&host["StorageOpt"]),
        tmpfs: string_map(&host["Tmpfs"]),
        memory: number(&host["Memory"]),
        memory_swap: number(&host["MemorySwap"]),
        pids_limit: number(&host["PidsLimit"]),
        nano_cpus: number(&host["NanoCpus"]),
        log_driver: text(&host["LogConfig"]["Type"]),
        restart_policy: restart_name(&text(&host["RestartPolicy"]["Name"])),
        runtime_mounts,
    })
}

/// The mounts the daemon made (the top-level `Mounts`), and the runtime's
/// own: the standard ones, the generated files, and the scratch tmpfs if
/// the daemon lists it. Both sorted.
fn made_mounts(object: &Value) -> (Vec<ProfileMount>, Vec<RuntimeMount>) {
    let mut runtime_mounts = standard_runtime_mounts();
    let mut effective = Vec::new();
    for mount in array(&object["Mounts"]) {
        let entry = ProfileMount {
            kind: text(&mount["Type"]),
            source: text(&mount["Source"]),
            target: text(&mount["Destination"]),
            read_only: !flag(&mount["RW"]),
        };
        if entry.kind == "tmpfs" && entry.target == TMP_TARGET {
            runtime_mounts.push(RuntimeMount {
                target: entry.target,
                kind: "tmpfs".to_owned(),
            });
        } else {
            effective.push(entry);
        }
    }
    for (member, target) in GENERATED_FILES {
        if !text(&object[member]).is_empty() {
            runtime_mounts.push(RuntimeMount {
                target: target.to_owned(),
                kind: "generated".to_owned(),
            });
        }
    }
    (sorted(effective), sorted(runtime_mounts))
}

fn standard_runtime_mounts() -> Vec<RuntimeMount> {
    RUNTIME_STANDARD_MOUNTS
        .iter()
        .map(|target| RuntimeMount {
            target: (*target).to_owned(),
            kind: "runtime".to_owned(),
        })
        .collect()
}

fn sorted<T: Ord>(mut items: Vec<T>) -> Vec<T> {
    items.sort();
    items
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn flag(value: &Value) -> bool {
    value.as_bool().unwrap_or(false)
}

fn number(value: &Value) -> i64 {
    value.as_i64().unwrap_or(0)
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn strings(value: &Value) -> Vec<String> {
    array(value)
        .iter()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect()
}

fn string_map(value: &Value) -> BTreeMap<String, String> {
    value
        .as_object()
        .map(|map| {
            map.iter()
                .map(|(key, item)| (key.clone(), text(item)))
                .collect()
        })
        .unwrap_or_default()
}

/// A capability in one spelling: upper case, without `CAP_`.
fn capability(name: &str) -> String {
    let upper = name.to_ascii_uppercase();
    upper
        .strip_prefix("CAP_")
        .map_or_else(|| upper.clone(), str::to_owned)
}

/// A security option in one spelling: `no-new-privileges`, `:true` and
/// `=true` read the same.
fn security_option(option: &str) -> String {
    match option {
        "no-new-privileges:true" | "no-new-privileges=true" => "no-new-privileges".to_owned(),
        other => other.to_owned(),
    }
}

/// An empty namespace mode is the daemon's default: a private namespace.
fn namespace_mode(mode: &str) -> String {
    if mode.is_empty() {
        "private".to_owned()
    } else {
        mode.to_owned()
    }
}

/// An empty restart policy name is the daemon's default, `no`.
fn restart_name(name: &str) -> String {
    if name.is_empty() {
        "no".to_owned()
    } else {
        name.to_owned()
    }
}
