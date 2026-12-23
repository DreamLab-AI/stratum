//! E3b.33, with E3b.4's process identity: `deploy/compose.yml` (the node
//! project) and `deploy/tenant-compose.yml` (the tenant project, 3b-2) read
//! as YAML and checked against the Step 3b-2 table of services, networks,
//! mounts and process identity; `deploy/tenant-compose.workspace.yml` (the
//! workspace override, 3b-3) checked against the base file it extends;
//! `deploy/Dockerfile` read for the volumes each image declares, for the
//! binaries each stage runs and for build lines that turn a feature on; and
//! `deploy/registry-workspace.sh` read for the crates the image workspace
//! holds.
//!
//! Host-specific values (the two bridge directories, the tenant daemon's
//! socket, its cgroup slice, the node DID) are Compose variables, never
//! literals. Every bind is the long form with `create_host_path: false`, so
//! a missing host directory is an error, never an empty directory Compose
//! made (host spike, X2). A bind source is compared by its variable name
//! (`${STRATUM_LEASE_BRIDGE}`), so the two projects are checked to name the
//! same lease bridge and the same runner bridge.
//!
//! The file is parsed by a YAML parser (`yaml-rust2`), not by indentation:
//! anchors and aliases are resolved by the parser, merge keys (`<<`, a YAML
//! 1.1 feature the parser leaves alone) by [`resolve_merges`], and both the
//! short (`src:dst:ro`) and the long (`type: volume`) mount forms, and both
//! the list and the mapping form of `networks:`, are read. Each service's
//! mounts and networks are compared with an exact table, so a mount added in
//! any form fails.
//!
//! What this cannot show: Compose's own interpolation and the resolved
//! configuration Docker would run (`docker compose config`, `docker
//! inspect`). Those belong to the host trial.
//!
//! The `check_*` cases below apply one change each to the real file and
//! require the check to refuse it, so the check is known to be able to fail.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use yaml_rust2::yaml::Hash;
use yaml_rust2::{Yaml, YamlLoader};

/// Reads a file under `deploy/`.
fn deploy_file(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../deploy")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read deploy/{name}: {err}"))
}

/// Resolves YAML merge keys (`<<: *anchor` and `<<: [*a, *b]`) throughout a
/// document, as Compose does: keys written in the mapping win over merged
/// ones, and in a sequence of merged mappings an earlier one wins over a
/// later one. Merged values replace, they do not combine: a service that
/// writes its own `tmpfs:` loses the anchor's.
fn resolve_merges(node: Yaml) -> Result<Yaml, String> {
    match node {
        Yaml::Array(items) => items
            .into_iter()
            .map(resolve_merges)
            .collect::<Result<Vec<_>, _>>()
            .map(Yaml::Array),
        Yaml::Hash(map) => {
            let mut own = Hash::new();
            let mut sources: Vec<Hash> = Vec::new();
            for (key, value) in map {
                let value = resolve_merges(value)?;
                if key.as_str() == Some("<<") {
                    match value {
                        Yaml::Hash(source) => sources.push(source),
                        Yaml::Array(list) => {
                            for item in list {
                                match item {
                                    Yaml::Hash(source) => sources.push(source),
                                    other => {
                                        return Err(format!(
                                            "merge key lists a non-mapping: {other:?}"
                                        ))
                                    }
                                }
                            }
                        }
                        other => return Err(format!("merge key names a non-mapping: {other:?}")),
                    }
                } else {
                    own.insert(key, value);
                }
            }
            for source in sources {
                for (key, value) in source {
                    if !own.contains_key(&key) {
                        own.insert(key, value);
                    }
                }
            }
            Ok(Yaml::Hash(own))
        }
        other => Ok(other),
    }
}

/// What a mount is backed by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Volume,
    Bind,
    Tmpfs,
}

/// One mount of a service, in either Compose form, normalised.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Mount {
    kind: Kind,
    /// The named volume or host path; empty for a tmpfs.
    source: String,
    target: String,
    read_only: bool,
}

impl Mount {
    fn tmp() -> Self {
        Self {
            kind: Kind::Tmpfs,
            source: String::new(),
            target: "/tmp".to_owned(),
            read_only: false,
        }
    }
}

/// Splits a short-form mount on `:` outside `${...}`, so that
/// `${VAR:-./dir}:/x:ro` is three parts.
fn split_short(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '$' if chars.peek() == Some(&'{') => {
                depth += 1;
                current.push(c);
            }
            '}' if depth > 0 => {
                depth -= 1;
                current.push(c);
            }
            ':' if depth == 0 => parts.push(std::mem::take(&mut current)),
            _ => current.push(c),
        }
    }
    parts.push(current);
    parts
}

/// `${NAME:?message}`, `${NAME:-default}` and `${NAME}` all become
/// `${NAME}`; anything else is returned unchanged.
fn variable_name(text: &str) -> String {
    match text
        .strip_prefix("${")
        .and_then(|rest| rest.strip_suffix('}'))
    {
        Some(inner) => {
            let name: String = inner
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            format!("${{{name}}}")
        }
        None => text.to_owned(),
    }
}

/// How a bind mount is written, for the rules on its form.
#[derive(Debug, Clone)]
struct BindForm {
    target: String,
    /// The source as written, before [`variable_name`].
    raw_source: String,
    /// The long (`type: bind`) form, not `src:dst`.
    long: bool,
    /// `bind.create_host_path`, if written.
    create_host_path: Option<bool>,
    /// `bind.propagation`, if written.
    propagation: Option<String>,
}

/// Parses one entry of a service's `volumes:` list.
fn parse_mount(entry: &Yaml) -> Result<Mount, String> {
    match entry {
        Yaml::String(text) => {
            let parts = split_short(text);
            let (source, target, options) = match parts.as_slice() {
                [source, target] => (source, target, ""),
                [source, target, options] => (source, target, options.as_str()),
                _ => {
                    return Err(format!(
                        "short-form mount `{text}` is not source:target[:mode]"
                    ))
                }
            };
            let read_only = match options {
                "" | "rw" => false,
                "ro" => true,
                other => return Err(format!("mount `{text}` has an unexpected mode `{other}`")),
            };
            let kind = if source.starts_with(['/', '.', '~', '$']) {
                Kind::Bind
            } else {
                Kind::Volume
            };
            Ok(Mount {
                kind,
                source: variable_name(source),
                target: target.clone(),
                read_only,
            })
        }
        Yaml::Hash(_) => {
            let kind = match entry["type"].as_str() {
                Some("volume") => Kind::Volume,
                Some("bind") => Kind::Bind,
                Some("tmpfs") => Kind::Tmpfs,
                other => return Err(format!("long-form mount of type {other:?}: {entry:?}")),
            };
            let target = entry["target"]
                .as_str()
                .ok_or_else(|| format!("long-form mount without a target: {entry:?}"))?;
            let read_only = match &entry["read_only"] {
                Yaml::BadValue => false,
                Yaml::Boolean(value) => *value,
                other => return Err(format!("read_only is not a boolean: {other:?}")),
            };
            Ok(Mount {
                kind,
                source: variable_name(entry["source"].as_str().unwrap_or_default()),
                target: target.to_owned(),
                read_only,
            })
        }
        other => Err(format!(
            "mount is neither a string nor a mapping: {other:?}"
        )),
    }
}

/// The strings of a scalar-or-list field; `None` when absent.
fn strings(node: &Yaml) -> Option<Result<Vec<String>, String>> {
    match node {
        Yaml::BadValue => None,
        Yaml::String(text) => Some(Ok(vec![text.clone()])),
        Yaml::Array(items) => Some(
            items
                .iter()
                .map(|item| match item {
                    Yaml::String(text) => Ok(text.clone()),
                    Yaml::Integer(value) => Ok(value.to_string()),
                    other => Err(format!("not a string: {other:?}")),
                })
                .collect(),
        ),
        other => Some(Err(format!("neither a string nor a list: {other:?}"))),
    }
}

/// One service, as Compose would see it after merges.
#[derive(Debug, Default)]
struct Service {
    keys: BTreeSet<String>,
    target: Option<String>,
    context: Option<String>,
    dockerfile: Option<String>,
    image: Option<String>,
    restart: Option<String>,
    user: Option<String>,
    read_only: Option<bool>,
    cap_drop: Vec<String>,
    security_opt: Vec<String>,
    network_mode: Option<String>,
    networks: BTreeSet<String>,
    /// Network aliases, by network (mapping form of `networks:` only).
    aliases: BTreeMap<String, Vec<String>>,
    mounts: BTreeSet<Mount>,
    /// The form of each bind mount.
    binds: Vec<BindForm>,
    ports: Vec<String>,
    profiles: Vec<String>,
    entrypoint: Vec<String>,
    command: Vec<String>,
    /// Labels, from the mapping form or the `key=value` list form; a value
    /// that is a variable is reduced by [`variable_name`].
    labels: BTreeMap<String, String>,
}

/// The parsed project.
#[derive(Debug)]
struct Project {
    name: Option<String>,
    services: BTreeMap<String, Service>,
    /// Network name to its definition.
    networks: BTreeMap<String, Yaml>,
    /// Volume name to its definition.
    volumes: BTreeMap<String, Yaml>,
}

/// A list read by [`strings`], or empty with the error recorded.
fn note(
    problems: &mut Vec<String>,
    name: &str,
    what: &str,
    result: Result<Vec<String>, String>,
) -> Vec<String> {
    result.unwrap_or_else(|err| {
        problems.push(format!("{name}: {what}: {err}"));
        Vec::new()
    })
}

#[expect(
    clippy::too_many_lines,
    reason = "one service's fields, read one after another"
)]
fn parse_service(node: &Yaml, problems: &mut Vec<String>, name: &str) -> Service {
    let mut svc = Service::default();
    let Some(map) = node.as_hash() else {
        problems.push(format!("{name}: not a mapping"));
        return svc;
    };
    for key in map.keys() {
        if let Some(key) = key.as_str() {
            svc.keys.insert(key.to_owned());
        }
    }
    svc.target = node["build"]["target"].as_str().map(str::to_owned);
    svc.context = node["build"]["context"].as_str().map(str::to_owned);
    svc.dockerfile = node["build"]["dockerfile"].as_str().map(str::to_owned);
    svc.image = node["image"].as_str().map(str::to_owned);
    svc.restart = node["restart"].as_str().map(str::to_owned);
    svc.user = node["user"].as_str().map(str::to_owned);
    svc.read_only = node["read_only"].as_bool();
    svc.network_mode = node["network_mode"].as_str().map(str::to_owned);
    svc.cap_drop = strings(&node["cap_drop"])
        .map(|r| note(problems, name, "cap_drop", r))
        .unwrap_or_default();
    svc.security_opt = strings(&node["security_opt"])
        .map(|r| note(problems, name, "security_opt", r))
        .unwrap_or_default();
    svc.profiles = strings(&node["profiles"])
        .map(|r| note(problems, name, "profiles", r))
        .unwrap_or_default();
    svc.entrypoint = strings(&node["entrypoint"])
        .map(|r| note(problems, name, "entrypoint", r))
        .unwrap_or_default();
    svc.command = strings(&node["command"])
        .map(|r| note(problems, name, "command", r))
        .unwrap_or_default();
    match &node["labels"] {
        Yaml::BadValue => {}
        Yaml::Hash(map) => {
            for (key, value) in map {
                match (key.as_str(), value.as_str()) {
                    (Some(key), Some(value)) => {
                        svc.labels.insert(key.to_owned(), variable_name(value));
                    }
                    _ => problems.push(format!("{name}: label {key:?}: {value:?}")),
                }
            }
        }
        Yaml::Array(_) => {
            for entry in note(
                problems,
                name,
                "labels",
                strings(&node["labels"]).expect("present"),
            ) {
                match entry.split_once('=') {
                    Some((key, value)) => {
                        svc.labels.insert(key.to_owned(), variable_name(value));
                    }
                    None => problems.push(format!("{name}: label `{entry}` has no value")),
                }
            }
        }
        other => problems.push(format!("{name}: labels is {other:?}")),
    }
    match &node["networks"] {
        Yaml::BadValue => {}
        Yaml::Array(_) => {
            for net in note(
                problems,
                name,
                "networks",
                strings(&node["networks"]).expect("present"),
            ) {
                svc.networks.insert(net);
            }
        }
        Yaml::Hash(map) => {
            for (key, value) in map {
                let Some(net) = key.as_str() else {
                    problems.push(format!("{name}: network key {key:?}"));
                    continue;
                };
                svc.networks.insert(net.to_owned());
                if let Some(list) = strings(&value["aliases"]) {
                    let list = note(problems, name, "aliases", list);
                    if !list.is_empty() {
                        svc.aliases.insert(net.to_owned(), list);
                    }
                }
            }
        }
        other => problems.push(format!("{name}: networks is {other:?}")),
    }
    match &node["volumes"] {
        Yaml::BadValue => {}
        Yaml::Array(items) => {
            for item in items {
                match parse_mount(item) {
                    Ok(mount) => {
                        if mount.kind == Kind::Bind {
                            svc.binds.push(BindForm {
                                target: mount.target.clone(),
                                raw_source: match item {
                                    Yaml::String(text) => {
                                        split_short(text).first().cloned().unwrap_or_default()
                                    }
                                    _ => item["source"].as_str().unwrap_or_default().to_owned(),
                                },
                                long: matches!(item, Yaml::Hash(_)),
                                create_host_path: item["bind"]["create_host_path"].as_bool(),
                                propagation: item["bind"]["propagation"]
                                    .as_str()
                                    .map(str::to_owned),
                            });
                        }
                        svc.mounts.insert(mount);
                    }
                    Err(err) => problems.push(format!("{name}: {err}")),
                }
            }
        }
        other => problems.push(format!("{name}: volumes is {other:?}")),
    }
    if let Some(list) = strings(&node["tmpfs"]) {
        for target in note(problems, name, "tmpfs", list) {
            svc.mounts.insert(Mount {
                kind: Kind::Tmpfs,
                source: String::new(),
                target,
                read_only: false,
            });
        }
    }
    match &node["ports"] {
        Yaml::BadValue => {}
        Yaml::Array(items) => {
            for item in items {
                match item {
                    Yaml::String(text) => svc.ports.push(text.clone()),
                    Yaml::Hash(_) => {
                        let field = |key: &str| match &item[key] {
                            Yaml::String(text) => text.clone(),
                            Yaml::Integer(value) => value.to_string(),
                            _ => String::new(),
                        };
                        svc.ports.push(format!(
                            "{}:{}:{}",
                            field("host_ip"),
                            field("published"),
                            field("target")
                        ));
                    }
                    other => problems.push(format!("{name}: port {other:?}")),
                }
            }
        }
        other => problems.push(format!("{name}: ports is {other:?}")),
    }
    svc
}

/// Parses `deploy/compose.yml` text. Problems found while reading (a
/// malformed mount, a field of the wrong type) are returned with the
/// project rather than ignored.
fn parse_project(text: &str) -> Result<(Project, Vec<String>), String> {
    let docs = YamlLoader::load_from_str(text).map_err(|err| format!("YAML: {err}"))?;
    let [doc] = docs.as_slice() else {
        return Err(format!("expected one YAML document, found {}", docs.len()));
    };
    let doc = resolve_merges(doc.clone())?;
    let mut problems = Vec::new();
    let mut services = BTreeMap::new();
    for (name, node) in doc["services"].as_hash().ok_or("no services mapping")? {
        let name = name.as_str().ok_or("service name is not a string")?;
        services.insert(name.to_owned(), parse_service(node, &mut problems, name));
    }
    let table = |key: &str| -> BTreeMap<String, Yaml> {
        doc[key]
            .as_hash()
            .map(|map| {
                map.iter()
                    .filter_map(|(k, v)| k.as_str().map(|k| (k.to_owned(), v.clone())))
                    .collect()
            })
            .unwrap_or_default()
    };
    Ok((
        Project {
            name: doc["name"].as_str().map(str::to_owned),
            services,
            networks: table("networks"),
            volumes: table("volumes"),
        },
        problems,
    ))
}

/// The volumes each Dockerfile stage declares with `VOLUME`, by stage name,
/// and the `STRATUM_VERSION` argument.
fn dockerfile_volumes(text: &str) -> (BTreeMap<String, Vec<String>>, Option<String>) {
    let mut stages: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut current: Option<String> = None;
    let mut version = None;
    for line in text.lines().map(str::trim) {
        let mut words = line.split_whitespace();
        let Some(instruction) = words.next() else {
            continue;
        };
        match instruction.to_ascii_uppercase().as_str() {
            "FROM" => {
                let rest: Vec<&str> = words.collect();
                current = match rest.as_slice() {
                    [_, as_kw, name] if as_kw.eq_ignore_ascii_case("as") => {
                        Some((*name).to_owned())
                    }
                    _ => None,
                };
                if let Some(name) = &current {
                    stages.entry(name.clone()).or_default();
                }
            }
            "VOLUME" => {
                let args = line[instruction.len()..].trim();
                let paths: Vec<String> = if args.starts_with('[') {
                    serde_json::from_str(args).expect("VOLUME JSON array")
                } else {
                    args.split_whitespace().map(str::to_owned).collect()
                };
                let stage = current.clone().expect("VOLUME inside a named stage");
                stages.entry(stage).or_default().extend(paths);
            }
            "ARG" if current.is_none() => {
                if let Some(value) = line.strip_prefix("ARG STRATUM_VERSION=").map(str::to_owned) {
                    version = Some(value);
                }
            }
            _ => {}
        }
    }
    (stages, version)
}

/// How a service reaches the network.
enum Net {
    /// `network_mode: none`.
    None,
    /// Exactly these networks.
    On(&'static [&'static str]),
}

/// One row of the expected table.
struct Expected {
    name: &'static str,
    /// `None` for a long-running service; its profile otherwise.
    profile: Option<&'static str>,
    target: &'static str,
    net: Net,
    /// Volume mounts as (volume, target, read-only), besides `/tmp`.
    volumes: &'static [(&'static str, &'static str, bool)],
    /// Bind mounts as (source, target, read-only).
    binds: &'static [(&'static str, &'static str, bool)],
}

/// The runner bridge, by variable: `<bridge-parent>/<project>/runner`.
const RUNNER_BRIDGE: &str = "${STRATUM_RUNNER_BRIDGE}";
/// The lease bridge, by variable: `<bridge-parent>/<project>/lease`.
const LEASE_BRIDGE: &str = "${STRATUM_LEASE_BRIDGE}";

/// The Step 3b-2 node project table (contract: Processes and networks; the
/// Compose list under E3b.33 and "Deployment"; README "Volumes").
const EXPECTED: &[Expected] = &[
    Expected {
        name: "node",
        profile: None,
        target: "node",
        net: Net::On(&["node-pod", "node-edge"]),
        volumes: &[
            ("state", "/var/lib/stratum", false),
            ("run", "/var/lib/stratum-run", false),
            ("control", "/var/lib/stratum-control", false),
            ("signer-admin", "/run/signer-admin", true),
            ("pods", "/var/lib/stratum-pods", true),
            ("proxy-run", "/run/proxy", false),
        ],
        binds: &[(RUNNER_BRIDGE, "/run/runner", true)],
    },
    Expected {
        name: "proxy",
        profile: None,
        target: "pod-proxy",
        net: Net::On(&["proxy-gate"]),
        volumes: &[
            ("signer-app", "/run/signer-app", true),
            ("proxy-run", "/run/proxy", true),
        ],
        binds: &[(LEASE_BRIDGE, "/run/leases", false)],
    },
    Expected {
        name: "signer",
        profile: None,
        target: "signer",
        net: Net::None,
        volumes: &[
            ("keys", "/keys", false),
            ("secrets", "/secrets", false),
            ("signer-admin", "/run/signer-admin", false),
            ("signer-app", "/run/signer-app", false),
        ],
        binds: &[],
    },
    Expected {
        name: "gate",
        profile: None,
        target: "gate",
        net: Net::On(&["gate-pod", "gate-edge", "proxy-gate"]),
        volumes: &[("run", "/var/lib/stratum-run", true)],
        binds: &[],
    },
    Expected {
        name: "pod",
        profile: None,
        target: "pod",
        net: Net::On(&["gate-pod", "node-pod"]),
        volumes: &[
            ("control", "/var/lib/stratum-control", true),
            ("pods", "/var/lib/stratum-pods", false),
        ],
        binds: &[],
    },
    Expected {
        name: "restore",
        profile: Some("restore"),
        target: "node",
        net: Net::None,
        volumes: &[
            ("state", "/var/lib/stratum", false),
            ("keys", "/keys", false),
            ("pods", "/var/lib/stratum-pods", false),
        ],
        binds: &[("${STRATUM_RESTORE_INPUT}", "/restore", true)],
    },
    Expected {
        name: "signer-recipients",
        profile: Some("signer-recipients"),
        target: "signer",
        net: Net::None,
        volumes: &[("keys", "/keys", false)],
        binds: &[],
    },
    Expected {
        name: "keymove",
        profile: Some("keymove"),
        target: "node",
        net: Net::None,
        volumes: &[
            ("state", "/var/lib/stratum", false),
            ("keys", "/keys", false),
        ],
        binds: &[],
    },
    Expected {
        name: "purge",
        profile: Some("purge"),
        target: "node",
        net: Net::None,
        volumes: &[
            ("state", "/var/lib/stratum", false),
            ("pods", "/var/lib/stratum-pods", false),
        ],
        binds: &[],
    },
];

/// The keys a service may carry. Anything else (`privileged`, `cap_add`,
/// `pid`, `devices`, `volumes_from`, `environment`, `depends_on`, ...) is
/// refused: `environment` because the launcher builds the pod server's from
/// nothing; `depends_on` because it would tie the node's lifecycle to the
/// signer's (Compose may stop or restart a dependent with the service it
/// depends on), and E3b.35a needs the node to keep running, degraded, while
/// the signer is stopped (deploy/README.md, "What runs").
const ALLOWED_KEYS: &[&str] = &[
    "build",
    "image",
    "restart",
    "command",
    "entrypoint",
    "ports",
    "volumes",
    "networks",
    "network_mode",
    "profiles",
    "user",
    "read_only",
    "cap_drop",
    "security_opt",
    "tmpfs",
];

/// Checks Compose and Dockerfile text against the table; returns every
/// violation found.
#[expect(
    clippy::too_many_lines,
    reason = "the whole table, rule by rule, so each violation is reported"
)]
fn check(compose: &str, dockerfile: &str) -> Vec<String> {
    let (project, mut problems) = match parse_project(compose) {
        Ok(parsed) => parsed,
        Err(err) => return vec![err],
    };
    let (stage_volumes, version) = dockerfile_volumes(dockerfile);
    let Some(version) = version else {
        return vec!["Dockerfile has no global ARG STRATUM_VERSION".to_owned()];
    };

    if project.name.as_deref() != Some("stratum") {
        problems.push(format!("project name {:?}, not stratum", project.name));
    }

    // Volumes: the eight named volumes of the project, none external or
    // backed by a driver option (which could bind a host path).
    let volume_names: BTreeSet<&str> = project.volumes.keys().map(String::as_str).collect();
    let expected_volumes: BTreeSet<&str> = [
        "state",
        "run",
        "control",
        "pods",
        "keys",
        "secrets",
        "signer-admin",
        "signer-app",
        "proxy-run",
    ]
    .into();
    if volume_names != expected_volumes {
        problems.push(format!("top-level volumes {volume_names:?}"));
    }
    for (name, def) in &project.volumes {
        if !matches!(def, Yaml::Null) {
            problems.push(format!("volume {name} has a definition: {def:?}"));
        }
    }

    // Networks: five; three internal; the two edges carry only a published
    // port, with masquerading off.
    let network_names: BTreeSet<&str> = project.networks.keys().map(String::as_str).collect();
    let expected_networks: BTreeSet<&str> = [
        "gate-pod",
        "node-pod",
        "proxy-gate",
        "gate-edge",
        "node-edge",
    ]
    .into();
    if network_names != expected_networks {
        problems.push(format!("top-level networks {network_names:?}"));
    }
    for (name, def) in &project.networks {
        let internal = def["internal"].as_bool() == Some(true);
        let edge = name.ends_with("-edge");
        if internal == edge {
            problems.push(format!("network {name}: internal is {internal}"));
        }
        if edge
            && def["driver_opts"]["com.docker.network.bridge.enable_ip_masquerade"].as_str()
                != Some("false")
        {
            problems.push(format!("network {name}: masquerading not off"));
        }
    }

    // Every service is in the table and every row is a service.
    let names: BTreeSet<&str> = project.services.keys().map(String::as_str).collect();
    let rows: BTreeSet<&str> = EXPECTED.iter().map(|row| row.name).collect();
    if names != rows {
        problems.push(format!("services {names:?}, expected {rows:?}"));
    }

    for row in EXPECTED {
        let name = row.name;
        let Some(svc) = project.services.get(name) else {
            continue;
        };
        for key in &svc.keys {
            if !ALLOWED_KEYS.contains(&key.as_str()) {
                problems.push(format!("{name}: unexpected key `{key}`"));
            }
        }

        // Image: built from this repository's Dockerfile at the target the
        // table names, tagged stratum-<target>:<version>.
        if svc.context.as_deref() != Some("..")
            || svc.dockerfile.as_deref() != Some("deploy/Dockerfile")
        {
            problems.push(format!(
                "{name}: build {:?} {:?}",
                svc.context, svc.dockerfile
            ));
        }
        if svc.target.as_deref() != Some(row.target) {
            problems.push(format!(
                "{name}: build target {:?}, expected {}",
                svc.target, row.target
            ));
        }
        let image = format!("stratum-{}:{version}", row.target);
        if svc.image.as_deref() != Some(image.as_str()) {
            problems.push(format!("{name}: image {:?}, expected {image}", svc.image));
        }

        // Process identity (E3b.4, E2.18): UID/GID 65532, read-only root,
        // no capability, no privilege gain.
        if svc.user.as_deref() != Some("65532:65532") {
            problems.push(format!("{name}: user {:?}", svc.user));
        }
        if svc.read_only != Some(true) {
            problems.push(format!("{name}: read_only {:?}", svc.read_only));
        }
        if svc.cap_drop != ["ALL"] {
            problems.push(format!("{name}: cap_drop {:?}", svc.cap_drop));
        }
        if svc.security_opt != ["no-new-privileges:true"] {
            problems.push(format!("{name}: security_opt {:?}", svc.security_opt));
        }

        // Lifecycle: long-running services restart; one-offs are behind
        // their profile and never restart.
        match row.profile {
            None => {
                if !svc.profiles.is_empty() || svc.restart.as_deref() != Some("unless-stopped") {
                    problems.push(format!(
                        "{name}: profiles {:?} restart {:?}",
                        svc.profiles, svc.restart
                    ));
                }
            }
            Some(profile) => {
                if svc.profiles != [profile] || svc.restart.as_deref() != Some("no") {
                    problems.push(format!(
                        "{name}: profiles {:?} restart {:?}",
                        svc.profiles, svc.restart
                    ));
                }
            }
        }

        // Network.
        match row.net {
            Net::None => {
                if svc.network_mode.as_deref() != Some("none") || !svc.networks.is_empty() {
                    problems.push(format!(
                        "{name}: network_mode {:?} networks {:?}",
                        svc.network_mode, svc.networks
                    ));
                }
            }
            Net::On(nets) => {
                let want: BTreeSet<String> = nets.iter().map(|n| (*n).to_owned()).collect();
                if svc.network_mode.is_some() || svc.networks != want {
                    problems.push(format!(
                        "{name}: network_mode {:?} networks {:?}, expected {want:?}",
                        svc.network_mode, svc.networks
                    ));
                }
            }
        }

        // Mounts: exactly the table, in whatever form they are written.
        let mut want: BTreeSet<Mount> = row
            .volumes
            .iter()
            .map(|(src, dst, ro)| Mount {
                kind: Kind::Volume,
                source: (*src).to_owned(),
                target: (*dst).to_owned(),
                read_only: *ro,
            })
            .collect();
        want.extend(row.binds.iter().map(|(src, dst, ro)| Mount {
            kind: Kind::Bind,
            source: (*src).to_owned(),
            target: (*dst).to_owned(),
            read_only: *ro,
        }));
        want.insert(Mount::tmp());
        if svc.mounts != want {
            let extra: Vec<&Mount> = svc.mounts.difference(&want).collect();
            let missing: Vec<&Mount> = want.difference(&svc.mounts).collect();
            problems.push(format!(
                "{name}: mounts differ; extra {extra:?}; missing {missing:?}"
            ));
        }

        // Review S26: a VOLUME the image declares and the service does not
        // mount becomes an anonymous writable volume.
        if let Some(target) = &svc.target {
            for path in stage_volumes.get(target).into_iter().flatten() {
                if !svc.mounts.iter().any(|m| &m.target == path) {
                    problems.push(format!(
                        "{name}: image stage {target} declares VOLUME {path}, which the service does not mount, so Docker adds an anonymous writable volume there"
                    ));
                }
            }
        }

        // Ports: only node and gate publish, each one port on loopback.
        let want_ports: &[&str] = match name {
            "node" => &["127.0.0.1:${STRATUM_NODE_PORT:-7460}:7460"],
            "gate" => &["127.0.0.1:${STRATUM_GATE_PORT:-7461}:7461"],
            _ => &[],
        };
        if svc.ports != want_ports {
            problems.push(format!("{name}: ports {:?}", svc.ports));
        }

        // The signer's services run stratum-signer.
        if row.target == "signer" && svc.entrypoint != ["/usr/local/bin/stratum-signer"] {
            problems.push(format!("{name}: entrypoint {:?}", svc.entrypoint));
        }
    }

    // The contract's rules (E3b.33), stated over the parsed project rather
    // than read off the table: among long-running services only the signer
    // mounts keys; only the signer and the proxy (read-only) mount
    // signer-app; only the controller (read-only) and the signer mount
    // signer-admin; only the controller and the proxy (read-only) mount
    // proxy-run; the proxy does not mount run; proxy-gate joins the gate and
    // the proxy alone.
    let long_running: Vec<(&str, &Service)> = project
        .services
        .iter()
        .filter(|(_, svc)| svc.profiles.is_empty())
        .map(|(name, svc)| (name.as_str(), svc))
        .collect();
    let mounters = |volume: &str| -> Vec<(&str, bool)> {
        long_running
            .iter()
            .flat_map(|(name, svc)| {
                svc.mounts
                    .iter()
                    .filter(move |m| m.kind == Kind::Volume && m.source == volume)
                    .map(move |m| (*name, m.read_only))
            })
            .collect()
    };
    if mounters("keys") != [("signer", false)] {
        problems.push(format!("keys mounted by {:?}", mounters("keys")));
    }
    // Step 4f, slice 2: the signer's own identity and the members' secrets.
    // Nothing else mounts them: not the node, not the proxy, not a one-off.
    if mounters("secrets") != [("signer", false)] {
        problems.push(format!("secrets mounted by {:?}", mounters("secrets")));
    }
    if project
        .services
        .iter()
        .any(|(name, svc)| name != "signer" && svc.mounts.iter().any(|m| m.source == "secrets"))
    {
        problems.push("a one-off or another service mounts secrets".to_owned());
    }
    if mounters("signer-app") != [("proxy", true), ("signer", false)] {
        problems.push(format!(
            "signer-app mounted by {:?}",
            mounters("signer-app")
        ));
    }
    if mounters("signer-admin") != [("node", true), ("signer", false)] {
        problems.push(format!(
            "signer-admin mounted by {:?}",
            mounters("signer-admin")
        ));
    }
    if mounters("proxy-run") != [("node", false), ("proxy", true)] {
        problems.push(format!("proxy-run mounted by {:?}", mounters("proxy-run")));
    }
    if mounters("run") != [("gate", true), ("node", false)] {
        problems.push(format!("run mounted by {:?}", mounters("run")));
    }
    let on_proxy_gate: Vec<&str> = project
        .services
        .iter()
        .filter(|(_, svc)| svc.networks.contains("proxy-gate"))
        .map(|(name, _)| name.as_str())
        .collect();
    if on_proxy_gate != ["gate", "proxy"] {
        problems.push(format!("proxy-gate joins {on_proxy_gate:?}"));
    }
    // The bridges, over every service, one-offs included: only the
    // controller mounts the runner bridge (read-only), only the proxy the
    // lease bridge (read-write).
    let bind_mounters = |source: &str| -> Vec<(&str, bool)> {
        project
            .services
            .iter()
            .flat_map(|(name, svc)| {
                svc.mounts
                    .iter()
                    .filter(move |m| m.kind == Kind::Bind && m.source == source)
                    .map(move |m| (name.as_str(), m.read_only))
            })
            .collect()
    };
    if bind_mounters(RUNNER_BRIDGE) != [("node", true)] {
        problems.push(format!(
            "runner bridge mounted by {:?}",
            bind_mounters(RUNNER_BRIDGE)
        ));
    }
    if bind_mounters(LEASE_BRIDGE) != [("proxy", false)] {
        problems.push(format!(
            "lease bridge mounted by {:?}",
            bind_mounters(LEASE_BRIDGE)
        ));
    }
    for (name, svc) in &project.services {
        problems.extend(bind_form_problems(name, svc));
    }
    // The flags that name the sockets on those mounts.
    for (service, flag, want) in [
        ("node", "--proxy-socket-dir", "/run/proxy"),
        ("node", "--runner-socket", "/run/runner/runner.sock"),
        ("proxy", "--controller-socket", "/run/proxy/proxy.sock"),
        (
            "proxy",
            "--signer-socket",
            "/run/signer-app/signer-app.sock",
        ),
        ("proxy", "--gate", "gate-proxy-listener:7462"),
        ("proxy", "--lease-dir", "/run/leases"),
    ] {
        if let Some(svc) = project.services.get(service) {
            let value = flag_value(svc, flag);
            if value != Some(want) {
                problems.push(format!("{service}: {flag} {value:?}, expected {want}"));
            }
        }
    }
    // Restore takes both identities from the read-only input (the
    // controller requires --signer-identity-file).
    if let Some(restore) = project.services.get("restore") {
        for (flag, path) in [
            ("--identity-file", "/restore/identity"),
            ("--signer-identity-file", "/restore/signer-identity"),
        ] {
            let value = restore
                .command
                .iter()
                .position(|arg| arg == flag)
                .and_then(|i| restore.command.get(i + 1));
            if value.map(String::as_str) != Some(path) {
                problems.push(format!("restore: {flag} {value:?}, expected {path}"));
            }
        }
    }

    // Each gate listener is bound on one network only, through an alias the
    // gate has on that network and on no other: the member listener on
    // gate-edge (contract revision 2: bound to the gate's gate-edge address
    // alone, not on proxy-gate or gate-pod), and the proxy listener on
    // proxy-gate (contract: "a second listener of its own" on proxy-gate).
    // The node's administrator listener is bound the same way, on node-edge,
    // the network that carries its published port (issue 123: it was bound
    // on every network, `node-pod` included, where the pod server is).
    // These are the only three aliases in the project.
    let all_aliases: Vec<(&str, &str, &str)> = project
        .services
        .iter()
        .flat_map(|(name, svc)| {
            svc.aliases.iter().flat_map(move |(net, list)| {
                list.iter()
                    .map(move |alias| (name.as_str(), net.as_str(), alias.as_str()))
            })
        })
        .collect();
    if all_aliases
        != [
            ("gate", "gate-edge", "gate-member-listener"),
            ("gate", "proxy-gate", "gate-proxy-listener"),
            ("node", "node-edge", "node-admin-listener"),
        ]
    {
        problems.push(format!("network aliases {all_aliases:?}"));
    }
    if let Some(node) = project.services.get("node") {
        let value = flag_value(node, "--listen");
        // The whole value: the port is the one the published port maps to.
        if value != Some("node-admin-listener:7460") {
            problems.push(format!(
                "node: --listen {value:?} is not bound through its node-edge alias"
            ));
        }
    }
    if let Some(gate) = project.services.get("gate") {
        for (flag, alias, network) in [
            ("--listen", "gate-member-listener", "gate-edge"),
            ("--proxy-listen", "gate-proxy-listener", "proxy-gate"),
        ] {
            let value = gate
                .command
                .iter()
                .position(|arg| arg == flag)
                .and_then(|i| gate.command.get(i + 1));
            let host = value.and_then(|v| v.rsplit_once(':')).map(|(host, _)| host);
            if host != Some(alias) {
                problems.push(format!(
                    "gate: {flag} {value:?} is not bound through its {network} alias"
                ));
            }
        }
    }
    problems
}

/// The value after `flag` in a service's command.
fn flag_value<'a>(svc: &'a Service, flag: &str) -> Option<&'a str> {
    svc.command
        .iter()
        .position(|arg| arg == flag)
        .and_then(|i| svc.command.get(i + 1))
        .map(String::as_str)
}

/// The rules every bind obeys: the long form, `create_host_path: false`,
/// and a source that is a variable whose default, if any, is not an
/// absolute host path.
fn bind_form_problems(name: &str, svc: &Service) -> Vec<String> {
    let mut problems = Vec::new();
    for bind in &svc.binds {
        let target = &bind.target;
        if !bind.long {
            problems.push(format!(
                "{name}: bind at {target} uses the short form, which creates a missing host directory"
            ));
        }
        if bind.create_host_path != Some(false) {
            problems.push(format!(
                "{name}: bind at {target} has create_host_path {:?}, not false",
                bind.create_host_path
            ));
        }
        let raw = &bind.raw_source;
        let literal = !raw.starts_with("${")
            || raw
                .split_once(":-")
                .is_some_and(|(_, default)| default.starts_with('/'));
        if literal {
            problems.push(format!(
                "{name}: bind at {target} names a host path literally ({raw}); host values are variables"
            ));
        }
    }
    problems
}

/// The keys the runner service may carry: no `depends_on`, `ports`,
/// `networks`, `environment`, `privileged`, `cap_add`, `devices`, ...
const TENANT_ALLOWED_KEYS: &[&str] = &[
    "build",
    "image",
    "restart",
    "labels",
    "command",
    "volumes",
    "network_mode",
    "user",
    "read_only",
    "cap_drop",
    "security_opt",
];

/// Checks `deploy/tenant-compose.yml` against the contract's tenant project
/// ("Deployment", "Processes and networks": the runner row), and against
/// the node project for the two bridges they share. Returns every
/// violation found.
#[expect(
    clippy::too_many_lines,
    reason = "the whole tenant table, rule by rule, so each violation is reported"
)]
fn check_tenant(tenant: &str, compose: &str, dockerfile: &str) -> Vec<String> {
    let (project, mut problems) = match parse_project(tenant) {
        Ok(parsed) => parsed,
        Err(err) => return vec![err],
    };
    let (stage_volumes, version) = dockerfile_volumes(dockerfile);
    let Some(version) = version else {
        return vec!["Dockerfile has no global ARG STRATUM_VERSION".to_owned()];
    };
    if project.name.as_deref() != Some("stratum-tenant") {
        problems.push(format!("tenant project name {:?}", project.name));
    }
    if !project.networks.is_empty() || !project.volumes.is_empty() {
        problems.push(format!(
            "tenant project defines networks {:?} or volumes {:?}",
            project.networks.keys().collect::<Vec<_>>(),
            project.volumes.keys().collect::<Vec<_>>()
        ));
    }
    let names: Vec<&str> = project.services.keys().map(String::as_str).collect();
    if names != ["runner"] {
        problems.push(format!("tenant services {names:?}, expected [\"runner\"]"));
    }
    let Some(runner) = project.services.get("runner") else {
        return problems;
    };
    for key in &runner.keys {
        if !TENANT_ALLOWED_KEYS.contains(&key.as_str()) {
            problems.push(format!("runner: unexpected key `{key}`"));
        }
    }
    if runner.context.as_deref() != Some("..")
        || runner.dockerfile.as_deref() != Some("deploy/Dockerfile")
        || runner.target.as_deref() != Some("runner")
    {
        problems.push(format!(
            "runner: build {:?} {:?} {:?}",
            runner.context, runner.dockerfile, runner.target
        ));
    }
    let image = format!("stratum-runner:{version}");
    if runner.image.as_deref() != Some(image.as_str()) {
        problems.push(format!(
            "runner: image {:?}, expected {image}",
            runner.image
        ));
    }
    // Container UID 0 is the tenant daemon user, the only identity its
    // socket admits (host spike, X3); everything else as every service.
    if runner.user.as_deref() != Some("0:0") {
        problems.push(format!("runner: user {:?}, expected 0:0", runner.user));
    }
    if runner.read_only != Some(true) {
        problems.push(format!("runner: read_only {:?}", runner.read_only));
    }
    if runner.cap_drop != ["ALL"] {
        problems.push(format!("runner: cap_drop {:?}", runner.cap_drop));
    }
    if runner.security_opt != ["no-new-privileges:true"] {
        problems.push(format!("runner: security_opt {:?}", runner.security_opt));
    }
    if runner.network_mode.as_deref() != Some("none") || !runner.networks.is_empty() {
        problems.push(format!(
            "runner: network_mode {:?} networks {:?}",
            runner.network_mode, runner.networks
        ));
    }
    if runner.restart.as_deref() != Some("unless-stopped") || !runner.profiles.is_empty() {
        problems.push(format!(
            "runner: restart {:?} profiles {:?}",
            runner.restart, runner.profiles
        ));
    }
    if !runner.ports.is_empty() {
        problems.push(format!("runner: ports {:?}", runner.ports));
    }
    // Mounts: the daemon's socket, the runner bridge (rw) and the cgroup
    // slice (ro), each a bind; no named volume, no tmpfs. 3b-3 adds the
    // workspace root.
    // The slice is mounted under /run, never under /sys: the runtime cannot
    // create a mount point inside the container's read-only sysfs, and the
    // runner then fails to start on a real daemon (3b-2 host trial).
    let want: BTreeSet<Mount> = [
        (
            "${STRATUM_TENANT_DOCKER_SOCKET}",
            "/var/run/docker.sock",
            false,
        ),
        (RUNNER_BRIDGE, "/run/runner", false),
        ("${STRATUM_TENANT_CGROUP_SLICE}", "/run/cgroup-tenant", true),
    ]
    .into_iter()
    .map(|(source, target, read_only)| Mount {
        kind: Kind::Bind,
        source: source.to_owned(),
        target: target.to_owned(),
        read_only,
    })
    .collect();
    if runner.mounts != want {
        let extra: Vec<&Mount> = runner.mounts.difference(&want).collect();
        let missing: Vec<&Mount> = want.difference(&runner.mounts).collect();
        problems.push(format!(
            "runner: mounts differ; extra {extra:?}; missing {missing:?}"
        ));
    }
    problems.extend(bind_form_problems("runner", runner));
    if let Some(paths) = stage_volumes.get("runner") {
        if !paths.is_empty() {
            problems.push(format!(
                "runner: image stage runner declares VOLUME {paths:?}"
            ));
        }
    }
    // Its command: serve, the fixed paths inside the container, and the
    // host values as variables.
    if runner.command.first().map(String::as_str) != Some("serve") {
        problems.push(format!(
            "runner: command {:?} does not start with serve",
            runner.command
        ));
    }
    for (flag, want) in [
        ("--socket", "/run/runner/runner.sock"),
        ("--docker-socket", "/var/run/docker.sock"),
        ("--cgroup-root", "/run/cgroup-tenant"),
        ("--node", "${STRATUM_NODE_DID}"),
        ("--lease-bridge", LEASE_BRIDGE),
    ] {
        let value = flag_value(runner, flag).map(variable_name);
        if value.as_deref() != Some(want) {
            problems.push(format!("runner: {flag} {value:?}, expected {want}"));
        }
    }
    // The one label: how a runner with slots finds its own container, and
    // so the image its wipe and check containers run from (3b-3). It names
    // the node, as `--node` does.
    if runner.labels != runner_labels() {
        problems.push(format!(
            "runner: labels {:?}, expected {:?}",
            runner.labels,
            runner_labels()
        ));
    }
    // Without the override the runner is 3b-2's: no slot flag, and no bind
    // that propagates mounts.
    for arg in &runner.command {
        if WORKSPACE_FLAGS.iter().any(|flag| arg.starts_with(flag)) {
            problems.push(format!(
                "runner: {arg} belongs to the workspace override, not the base file"
            ));
        }
    }
    for bind in &runner.binds {
        if bind.propagation.is_some() {
            problems.push(format!(
                "runner: bind at {} sets propagation {:?} in the base file",
                bind.target, bind.propagation
            ));
        }
    }
    // The two projects name the same bridges: the lease bridge the runner
    // gives the daemon is the one the proxy makes sockets in, and the
    // runner bridge it binds is the one the controller mounts.
    if let Ok((node_project, _)) = parse_project(compose) {
        let bind_source = |service: &str, target: &str| -> Option<String> {
            node_project.services.get(service).and_then(|svc| {
                svc.mounts
                    .iter()
                    .find(|m| m.kind == Kind::Bind && m.target == target)
                    .map(|m| m.source.clone())
            })
        };
        let lease = flag_value(runner, "--lease-bridge").map(variable_name);
        if lease != bind_source("proxy", "/run/leases") {
            problems.push(format!(
                "runner: --lease-bridge {lease:?} is not the proxy's lease bridge {:?}",
                bind_source("proxy", "/run/leases")
            ));
        }
        let runner_bridge = runner
            .mounts
            .iter()
            .find(|m| m.target == "/run/runner")
            .map(|m| m.source.clone());
        if runner_bridge != bind_source("node", "/run/runner") {
            problems.push(format!(
                "runner: runner bridge {runner_bridge:?} is not the node's {:?}",
                bind_source("node", "/run/runner")
            ));
        }
    } else {
        problems.push("node project does not parse".to_owned());
    }
    problems
}

/// The workspace root, as the tenant daemon resolves it.
const WORKSPACE_ROOT: &str = "${STRATUM_WORKSPACE_ROOT}";
/// Where the runner sees the workspace root.
const WORKSPACE_TARGET: &str = "/run/workspaces";
/// The flags only the workspace override gives the runner.
const WORKSPACE_FLAGS: &[&str] = &[
    "--workspace-root",
    "--workspace-source",
    "--slots",
    "--wipe-image",
];
/// The keys the override's runner may carry: Compose replaces `command`
/// and merges the other two into the base file's.
const OVERRIDE_ALLOWED_KEYS: &[&str] = &["labels", "command", "volumes"];

/// The runner's one label.
fn runner_labels() -> BTreeMap<String, String> {
    BTreeMap::from([(
        "org.stratum.runner".to_owned(),
        "${STRATUM_NODE_DID}".to_owned(),
    )])
}

/// A command word with its variable reduced to its name, also after a
/// `--flag=` prefix: `--slots=${STRATUM_SLOTS:?…}` is `--slots=${STRATUM_SLOTS}`.
fn command_word(word: &str) -> String {
    match word.split_once('=') {
        Some((flag, value)) if flag.starts_with("--") => {
            format!("{flag}={}", variable_name(value))
        }
        _ => variable_name(word),
    }
}

/// Checks `deploy/tenant-compose.workspace.yml` (3b-3, plan 3.9) against
/// the base tenant file it is layered on and against the node project.
/// Returns every violation found.
///
/// Compose replaces `command` and merges `volumes` by target, so the
/// override must restate the base command exactly and then add its own
/// flags, and must add exactly one mount.
#[expect(
    clippy::too_many_lines,
    reason = "the whole override table, rule by rule, so each violation is reported"
)]
fn check_workspace_override(overlay: &str, tenant: &str, compose: &str) -> Vec<String> {
    let (project, mut problems) = match parse_project(overlay) {
        Ok(parsed) => parsed,
        Err(err) => return vec![err],
    };
    let base = match parse_project(tenant) {
        Ok((base, _)) => base,
        Err(err) => return vec![format!("base tenant file: {err}")],
    };
    let Some(base_runner) = base.services.get("runner") else {
        return vec!["base tenant file has no runner".to_owned()];
    };
    // The override renames nothing and defines nothing of its own.
    if project.name.is_some() {
        problems.push(format!(
            "override sets the project name {:?}; the base file's stands",
            project.name
        ));
    }
    if !project.networks.is_empty() || !project.volumes.is_empty() {
        problems.push(format!(
            "override defines networks {:?} or volumes {:?}",
            project.networks.keys().collect::<Vec<_>>(),
            project.volumes.keys().collect::<Vec<_>>()
        ));
    }
    let names: Vec<&str> = project.services.keys().map(String::as_str).collect();
    if names != ["runner"] {
        problems.push(format!(
            "override services {names:?}, expected [\"runner\"]"
        ));
    }
    let Some(runner) = project.services.get("runner") else {
        return problems;
    };
    for key in &runner.keys {
        if !OVERRIDE_ALLOWED_KEYS.contains(&key.as_str()) {
            problems.push(format!("override runner: unexpected key `{key}`"));
        }
    }
    if runner.labels != runner_labels() {
        problems.push(format!(
            "override runner: labels {:?}, expected {:?}",
            runner.labels,
            runner_labels()
        ));
    }
    // The command: the base file's, word for word, then exactly the three
    // workspace flags.
    let base_len = base_runner.command.len();
    if runner.command.len() < base_len || runner.command[..base_len] != base_runner.command[..] {
        problems.push(format!(
            "override runner: command does not begin with the base command, word for word; \
             base {:?}; override {:?}",
            base_runner.command, runner.command
        ));
    } else {
        let added: Vec<String> = runner.command[base_len..]
            .iter()
            .map(|word| command_word(word))
            .collect();
        let want = [
            "--workspace-root",
            WORKSPACE_TARGET,
            "--workspace-source",
            WORKSPACE_ROOT,
            "--slots=${STRATUM_SLOTS}",
            "--workspace-image=${STRATUM_WORKSPACE_IMAGE}",
        ];
        if added != want {
            problems.push(format!(
                "override runner: flags added to the base command {added:?}, expected {want:?}"
            ));
        }
        // An unset required variable must stop Compose, never start a runner
        // with an empty slot list or an empty source. `--workspace-image` is
        // optional and defaults to empty (`:-`) so interactive workspaces
        // remain opt-in.
        for word in &runner.command[base_len..] {
            if word.starts_with("--workspace-image=") {
                if !word.contains(":-}") {
                    problems.push(format!(
                        "override runner: `{word}` must default to empty with `:-}}`"
                    ));
                }
            } else if word.contains("${") && !word.contains(":?") {
                problems.push(format!(
                    "override runner: `{word}` does not use the `:?` form, so an unset value would pass"
                ));
            }
        }
    }
    // The one mount it adds: the workspace root, read-write, long form,
    // never created, and following later mounts on the host.
    let want: BTreeSet<Mount> = BTreeSet::from([Mount {
        kind: Kind::Bind,
        source: WORKSPACE_ROOT.to_owned(),
        target: WORKSPACE_TARGET.to_owned(),
        read_only: false,
    }]);
    if runner.mounts != want {
        let extra: Vec<&Mount> = runner.mounts.difference(&want).collect();
        let missing: Vec<&Mount> = want.difference(&runner.mounts).collect();
        problems.push(format!(
            "override runner: mounts differ; extra {extra:?}; missing {missing:?}"
        ));
    }
    problems.extend(bind_form_problems("override runner", runner));
    for bind in &runner.binds {
        if bind.target == WORKSPACE_TARGET && bind.propagation.as_deref() != Some("rslave") {
            problems.push(format!(
                "override runner: bind at {WORKSPACE_TARGET} has propagation {:?}, not rslave",
                bind.propagation
            ));
        }
    }
    // The base file keeps its own mounts: the override's target is new.
    if base_runner
        .mounts
        .iter()
        .any(|m| m.target == WORKSPACE_TARGET)
    {
        problems.push(format!(
            "base runner already mounts {WORKSPACE_TARGET}; the override must add it"
        ));
    }
    // No service of the node project mounts the workspace root or names it.
    match parse_project(compose) {
        Ok((node_project, _)) => {
            for (name, svc) in &node_project.services {
                for mount in &svc.mounts {
                    if mount.source == WORKSPACE_ROOT || mount.target == WORKSPACE_TARGET {
                        problems.push(format!(
                            "node project: {name} mounts the workspace root ({mount:?})"
                        ));
                    }
                }
            }
            if compose.contains("STRATUM_WORKSPACE_ROOT") {
                problems.push("node project names STRATUM_WORKSPACE_ROOT".to_owned());
            }
        }
        Err(err) => problems.push(format!("node project does not parse: {err}")),
    }
    problems
}

/// Every `RUN` instruction that calls cargo with a feature flag. The image
/// build names packages and binaries only: the runner's `fake` feature
/// (the wipe's stop hook and the fake slot probe) must never reach a
/// shipped binary (3b-3, plan 3.9 and risk 5).
fn cargo_feature_flags(dockerfile: &str) -> Vec<String> {
    let mut problems = Vec::new();
    for (stage, instructions) in dockerfile_stages(dockerfile) {
        for instruction in instructions {
            let mut words = instruction.split_whitespace();
            if words.next() != Some("RUN") || !instruction.contains("cargo") {
                continue;
            }
            for word in words {
                let flag = word.split('=').next().unwrap_or(word);
                if matches!(flag, "--features" | "--all-features" | "-F") {
                    problems.push(format!(
                        "stage {stage}: a cargo line carries {word}: {instruction}"
                    ));
                }
            }
        }
    }
    problems
}

/// The Dockerfile's instructions with `\` continuations joined, by stage.
fn dockerfile_stages(text: &str) -> BTreeMap<String, Vec<String>> {
    let mut stages: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut current: Option<String> = None;
    let mut pending = String::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if pending.is_empty() && (trimmed.is_empty() || trimmed.starts_with('#')) {
            continue;
        }
        if let Some(head) = trimmed.strip_suffix('\\') {
            pending.push_str(head);
            pending.push(' ');
            continue;
        }
        pending.push_str(trimmed);
        let logical = std::mem::take(&mut pending);
        let words: Vec<&str> = logical.split_whitespace().collect();
        if words
            .first()
            .is_some_and(|w| w.eq_ignore_ascii_case("FROM"))
        {
            current = match words.as_slice() {
                [_, _, as_kw, name] if as_kw.eq_ignore_ascii_case("as") => Some((*name).to_owned()),
                _ => None,
            };
        }
        if let Some(stage) = &current {
            stages.entry(stage.clone()).or_default().push(logical);
        }
    }
    stages
}

/// The `name` of each `[[bin]]` table in a crate's manifest.
fn declared_bins(dir: &std::path::Path) -> Vec<String> {
    let Ok(manifest) = std::fs::read_to_string(dir.join("Cargo.toml")) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    let mut in_bin = false;
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            in_bin = line == "[[bin]]";
        } else if in_bin {
            if let Some(value) = line.strip_prefix("name").map(str::trim_start) {
                if let Some(value) = value.strip_prefix('=') {
                    names.push(value.trim().trim_matches('"').to_owned());
                }
            }
        }
    }
    names
}

/// The runtime stages 3b-2 adds, and the binary each runs.
const JOB_SIDE_STAGES: &[(&str, &str)] = &[
    ("pod-proxy", "stratum-pod-proxy"),
    ("runner", "stratum-runner"),
    ("report", "stratum-report"),
    ("probe", "stratum-probe"),
];

/// The two published libraries may enter only an explicit source build.
const SOURCE_LIBS: [&str; 2] = ["stratum-node-core", "stratum-node-config"];

/// Test support and the separately installed CLI never enter either workspace.
const NEVER_IN_IMAGE: &[&str] = &["stratum-fake-docker", "stratum-e2e", "stratum-node-cli"];

/// Checks what the Dockerfile builds against the repository: every crate
/// it copies exists and is in `registry-workspace.sh`'s list (and the list
/// holds nothing else), every binary it builds is produced by one of those
/// crates and checked by `assert-auditable`, and each 3b-2 stage copies
/// and runs its binary and declares no VOLUME. Every other `COPY` source
/// exists. What this cannot show is that the image builds: that needs a
/// Docker daemon (host trial).
#[expect(
    clippy::too_many_lines,
    reason = "every image rule in turn, so each violation is reported"
)]
fn check_images(dockerfile: &str, registry: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let stages = dockerfile_stages(dockerfile);
    let Some(workspace) = stages.get("workspace") else {
        return vec!["Dockerfile has no workspace stage".to_owned()];
    };

    let mut copied: BTreeSet<String> = BTreeSet::new();
    for stage in stages.values() {
        for line in stage {
            let words: Vec<&str> = line.split_whitespace().collect();
            if !words
                .first()
                .is_some_and(|w| w.eq_ignore_ascii_case("COPY"))
                || words.iter().any(|w| w.starts_with("--from="))
            {
                continue;
            }
            let args: Vec<&str> = words[1..]
                .iter()
                .filter(|w| !w.starts_with("--"))
                .copied()
                .collect();
            let Some((_, sources)) = args.split_last() else {
                continue;
            };
            for source in sources {
                if !root.join(source).exists() {
                    problems.push(format!("Dockerfile copies {source}, which does not exist"));
                }
                if let Some(name) = source.strip_prefix("crates/") {
                    copied.insert(name.trim_end_matches('/').to_owned());
                }
            }
        }
    }
    let internal: BTreeSet<String> = registry
        .lines()
        .find_map(|line| line.trim().strip_prefix("internal=\""))
        .and_then(|rest| rest.strip_suffix('"'))
        .map(|list| list.split_whitespace().map(str::to_owned).collect())
        .unwrap_or_default();
    if internal.is_empty() {
        problems.push("registry-workspace.sh has no internal=\"...\" list".to_owned());
    }
    let mut source = internal.clone();
    for lib in SOURCE_LIBS {
        if !source.insert(lib.to_owned()) {
            problems.push(format!("{lib} is in the default registry workspace"));
        }
    }
    if !workspace
        .iter()
        .any(|line| line == "ARG STRATUM_LIBRARIES=registry")
        || !workspace.iter().any(|line| {
            line.contains(r#"sh deploy/registry-workspace.sh /src /build "$STRATUM_LIBRARIES""#)
        })
    {
        problems.push(
            "the image must default to registry libraries and pass the selected mode".to_owned(),
        );
    }
    if copied != source {
        problems.push(format!(
            "the workspace stage copies {copied:?} but registry-workspace.sh lists {internal:?} plus the two source libraries"
        ));
    }
    for name in NEVER_IN_IMAGE {
        if internal.contains(*name) || copied.contains(*name) {
            problems.push(format!("{name} is in the image workspace"));
        }
    }

    // Binaries: every `--bin` comes from a copied crate, and is checked.
    let workspace_text = workspace.join(" ");
    let built: Vec<&str> = workspace_text
        .split_whitespace()
        .collect::<Vec<_>>()
        .windows(2)
        .filter(|w| w[0] == "--bin")
        .map(|w| w[1])
        .collect();
    for bin in &built {
        let produced = copied.iter().any(|krate| {
            let dir = root.join("crates").join(krate);
            (krate == bin && dir.join("src/main.rs").exists())
                || dir.join("src/bin").join(format!("{bin}.rs")).exists()
                || declared_bins(&dir).iter().any(|name| name == bin)
        });
        if !produced {
            problems.push(format!(
                "Dockerfile builds --bin {bin}, which no copied crate produces"
            ));
        }
        if !workspace_text.contains(&format!("target/release/{bin}")) {
            problems.push(format!(
                "{bin} is built but not checked by assert-auditable"
            ));
        }
    }
    for (stage, bin) in JOB_SIDE_STAGES {
        let Some(lines) = stages.get(*stage) else {
            problems.push(format!("Dockerfile has no {stage} stage"));
            continue;
        };
        if !built.contains(bin) {
            problems.push(format!("{stage}: {bin} is not built"));
        }
        let copy =
            format!("COPY --from=workspace /build/target/release/{bin} /usr/local/bin/{bin}");
        if !lines.iter().any(|l| l == &copy) {
            problems.push(format!("{stage}: does not copy {bin}"));
        }
        let entry = format!("ENTRYPOINT [\"/usr/local/bin/{bin}\"]");
        if !lines.iter().any(|l| l == &entry) {
            problems.push(format!("{stage}: entrypoint is not {bin}"));
        }
        if lines
            .iter()
            .any(|l| l.to_ascii_uppercase().starts_with("VOLUME"))
        {
            problems.push(format!("{stage}: declares a VOLUME"));
        }
        // The runner sets no command on a job, and the proxy's and the
        // runner's flags are in the Compose files.
        if lines
            .iter()
            .any(|l| l.to_ascii_uppercase().starts_with("CMD"))
        {
            problems.push(format!("{stage}: has a CMD"));
        }
    }
    problems
}

/// E3b.33: the real `deploy/compose.yml` and `deploy/Dockerfile` meet the
/// table, with no violation.
#[test]
fn e3b_33_compose_networks_mounts_and_identity_match_contract() {
    let problems = check(&deploy_file("compose.yml"), &deploy_file("Dockerfile"));
    assert!(
        problems.is_empty(),
        "deploy/compose.yml breaks the Step 3b-2 table:\n{}",
        problems.join("\n")
    );
}

/// E3b.33 (runner, 3b-2): the real `deploy/tenant-compose.yml` meets the
/// tenant table and names the node project's bridges.
#[test]
fn e3b_33_tenant_compose_runner_matches_contract() {
    let problems = check_tenant(
        &deploy_file("tenant-compose.yml"),
        &deploy_file("compose.yml"),
        &deploy_file("Dockerfile"),
    );
    assert!(
        problems.is_empty(),
        "deploy/tenant-compose.yml breaks the tenant table:\n{}",
        problems.join("\n")
    );
}

/// E3b.33 and E3b.21 (images): every crate the Dockerfile copies exists and
/// is in the image workspace's list, every binary it names is produced and
/// checked, and the proxy, runner, report and probe stages run their
/// binaries and declare no VOLUME.
/// Every path the Dockerfile copies from the build context that the
/// repository's `.dockerignore` (an allow-list: everything excluded, then
/// named paths let back in) does not let in. A `COPY --from=<stage>` reads
/// another stage, not the context, and is skipped.
fn context_paths_not_allowed(dockerfile: &str, ignore: &str) -> Vec<String> {
    let allowed: Vec<&str> = ignore
        .lines()
        .filter_map(|line| line.trim().strip_prefix('!'))
        .collect();
    let mut missing = Vec::new();
    for line in dockerfile.lines() {
        let Some(rest) = line.trim().strip_prefix("COPY ") else {
            continue;
        };
        let words: Vec<&str> = rest.split_whitespace().collect();
        if words.iter().any(|word| word.starts_with("--from=")) {
            continue;
        }
        let sources: Vec<&str> = words
            .iter()
            .copied()
            .filter(|word| !word.starts_with("--"))
            .collect();
        // The last word is the destination.
        for source in &sources[..sources.len().saturating_sub(1)] {
            let source = source.trim_start_matches("./");
            let let_in = allowed.iter().any(|entry| {
                source == *entry
                    || source
                        .strip_prefix(entry)
                        .is_some_and(|tail| tail.starts_with('/'))
            });
            if !let_in {
                missing.push(source.to_owned());
            }
        }
    }
    missing
}

/// The image build's context is an allow-list. A crate the Dockerfile
/// copies but the list leaves out fails the build on the host with "not
/// found", which nothing that runs without Docker would otherwise see (found
/// in the 3b-2 host trial: the five 3b-2 crates were missing).
#[test]
fn e3b_35_build_context_lets_in_everything_the_dockerfile_copies() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let ignore = std::fs::read_to_string(root.join(".dockerignore")).expect("read .dockerignore");
    let dockerfile = deploy_file("Dockerfile");
    let missing = context_paths_not_allowed(&dockerfile, &ignore);
    assert!(
        missing.is_empty(),
        ".dockerignore does not let in: {missing:?}"
    );
    // The check itself sees a missing entry.
    let without = ignore.replace("!crates/stratum-report\n", "");
    assert_eq!(
        context_paths_not_allowed(&dockerfile, &without),
        vec!["crates/stratum-report".to_owned()]
    );
}

#[test]
fn e3b_33_dockerfile_stages_build_what_exists() {
    let problems = check_images(
        &deploy_file("Dockerfile"),
        &deploy_file("registry-workspace.sh"),
    );
    assert!(
        problems.is_empty(),
        "deploy/Dockerfile or registry-workspace.sh is inconsistent:\n{}",
        problems.join("\n")
    );
}

/// Applies `from` -> `to` once to the real Compose file and returns the
/// violations; panics if `from` is not in the file, so a case cannot pass
/// by changing nothing.
fn violations_after(from: &str, to: &str) -> Vec<String> {
    let compose = deploy_file("compose.yml");
    assert_eq!(
        compose.matches(from).count(),
        1,
        "the change must apply exactly once: {from:?}"
    );
    check(&compose.replacen(from, to, 1), &deploy_file("Dockerfile"))
}

fn assert_refused(problems: &[String], needle: &str) {
    assert!(
        problems.iter().any(|p| p.contains(needle)),
        "expected a violation containing {needle:?}, got {problems:?}"
    );
}

/// Review S33: a long-form `keys` mount on `node` is refused.
#[test]
fn e3b_33_check_refuses_long_form_keys_mount_on_node() {
    let problems = violations_after(
        "      - pods:/var/lib/stratum-pods:ro\n      # The controller binds",
        "      - pods:/var/lib/stratum-pods:ro\n      - type: volume\n        source: keys\n        target: /keys\n      # The controller binds",
    );
    assert_refused(&problems, "node: mounts differ");
    assert_refused(&problems, "keys mounted by");
}

/// Review S33: a service that drops the hardening merge loses its process
/// identity, and that is refused.
#[test]
fn e3b_33_check_refuses_signer_without_hardening_merge() {
    let problems = violations_after(
        "  signer:\n    <<: *hardening\n",
        "  signer:\n    read_only: true\n",
    );
    assert_refused(&problems, "signer: user None");
    assert_refused(&problems, "signer: cap_drop");
}

/// Review S33: overriding `tmpfs:` replaces the merged list, so `/tmp`
/// goes and an added tmpfs appears; both are refused.
#[test]
fn e3b_33_check_refuses_tmpfs_override() {
    let problems = violations_after(
        "    network_mode: none\n    entrypoint:\n      - /usr/local/bin/stratum-signer\n    command:\n      - serve",
        "    network_mode: none\n    tmpfs:\n      - /scratch\n    entrypoint:\n      - /usr/local/bin/stratum-signer\n    command:\n      - serve",
    );
    assert_refused(&problems, "signer: mounts differ");
}

/// Review S26: the signer built from the node image inherits its VOLUME,
/// and that is refused.
#[test]
fn e3b_33_check_refuses_signer_on_node_image() {
    let problems = violations_after(
        concat!(
            "      target: signer\n    image: stratum-signer:",
            env!("CARGO_PKG_VERSION"),
            "\n    restart: unless-stopped\n    network_mode: none"
        ),
        concat!(
            "      target: node\n    image: stratum-node:",
            env!("CARGO_PKG_VERSION"),
            "\n    restart: unless-stopped\n    network_mode: none"
        ),
    );
    assert_refused(
        &problems,
        "signer: image stage node declares VOLUME /var/lib/stratum",
    );
}

/// The mapping form of `networks:` is read: a further network written that
/// way on the gate is refused.
#[test]
fn e3b_33_check_reads_mapping_form_networks() {
    let problems = violations_after(
        "      gate-pod: {}\n      gate-edge:\n",
        "      gate-pod: {}\n      node-pod: {}\n      gate-edge:\n",
    );
    assert_refused(&problems, "gate: network_mode None networks");
}

/// The list form is read too: the gate's networks written as a list (so
/// without the alias) is refused for the lost binding, not misread.
#[test]
fn e3b_33_check_reads_list_form_networks() {
    let problems = violations_after(
        "      gate-pod: {}\n      gate-edge:\n        aliases:\n          - gate-member-listener\n      proxy-gate:\n        aliases:\n          - gate-proxy-listener\n",
        "      - gate-pod\n      - gate-edge\n      - proxy-gate\n",
    );
    // Only the node's alias is left: both of the gate's are gone.
    assert_refused(
        &problems,
        "network aliases [(\"node\", \"node-edge\", \"node-admin-listener\")]",
    );
    assert!(
        !problems.iter().any(|p| p.contains("gate: network_mode")),
        "the list form names the same three networks: {problems:?}"
    );
}

/// A proxy listener bound on every interface (`0.0.0.0`) is refused.
#[test]
fn e3b_33_check_refuses_proxy_listener_on_every_interface() {
    let problems = violations_after(
        "      - --proxy-listen\n      - gate-proxy-listener:7462\n",
        "      - --proxy-listen\n      - 0.0.0.0:7462\n",
    );
    assert_refused(&problems, "gate: --proxy-listen Some(\"0.0.0.0:7462\")");
}

/// The alias on another network as well (so the listener would bind
/// there too) is refused.
#[test]
fn e3b_33_check_refuses_proxy_alias_on_another_network() {
    let problems = violations_after(
        "      gate-pod: {}\n",
        "      gate-pod:\n        aliases:\n          - gate-proxy-listener\n",
    );
    assert_refused(&problems, "network aliases");
}

/// A member listener bound on every interface (`0.0.0.0`, as in 3b-1,
/// which put it on proxy-gate and gate-pod too) is refused.
#[test]
fn e3b_33_check_refuses_member_listener_on_every_interface() {
    let problems = violations_after(
        "      - gate-member-listener:7461\n",
        "      - 0.0.0.0:7461\n",
    );
    assert_refused(
        &problems,
        "gate: --listen Some(\"0.0.0.0:7461\") is not bound through its gate-edge alias",
    );
}

/// Issue 123: the node's administrator listener bound on every interface
/// (`0.0.0.0`, as before) is refused. On the file as it was, this is what
/// the contract did not say.
#[test]
fn e3b_33_check_refuses_admin_listener_on_every_interface() {
    let problems = violations_after(
        "      - node-admin-listener:7460\n",
        "      - 0.0.0.0:7460\n",
    );
    assert_refused(
        &problems,
        "node: --listen Some(\"0.0.0.0:7460\") is not bound through its node-edge alias",
    );
}

/// Issue 123: the right alias on the wrong port is refused too (the
/// published port maps to 7460).
#[test]
fn e3b_33_check_refuses_admin_listener_on_another_port() {
    let problems = violations_after(
        "      - node-admin-listener:7460\n",
        "      - node-admin-listener:9999\n",
    );
    assert_refused(&problems, "is not bound through its node-edge alias");
}

/// Issue 123: the administrator listener's alias also on node-pod (where
/// the pod server is) is refused.
#[test]
fn e3b_33_check_refuses_admin_alias_on_node_pod() {
    let problems = violations_after(
        "      node-pod: {}\n      node-edge:\n",
        "      node-pod:\n        aliases:\n          - node-admin-listener\n      node-edge:\n",
    );
    assert_refused(&problems, "network aliases");
}

/// Issue 123: the alias missing from node-edge (the name would not resolve
/// and the node would refuse to start) is refused.
#[test]
fn e3b_33_check_refuses_admin_listener_without_its_alias() {
    let problems = violations_after(
        "      node-edge:\n        aliases:\n          - node-admin-listener\n",
        "      node-edge: {}\n",
    );
    assert_refused(&problems, "network aliases");
}

/// The member listener's alias also on proxy-gate (so a proxy could reach
/// the member listener) is refused.
#[test]
fn e3b_33_check_refuses_member_alias_on_another_network() {
    let problems = violations_after(
        "          - gate-proxy-listener\n",
        "          - gate-proxy-listener\n          - gate-member-listener\n",
    );
    assert_refused(&problems, "network aliases");
}

/// The member listener's alias missing from gate-edge (the name would not
/// resolve, and the gate would refuse to start) is refused.
#[test]
fn e3b_33_check_refuses_member_listener_without_its_alias() {
    let problems = violations_after(
        "      gate-edge:\n        aliases:\n          - gate-member-listener\n",
        "      gate-edge: {}\n",
    );
    assert_refused(&problems, "network aliases");
}

/// A restore without the signer's identity is refused.
#[test]
fn e3b_33_check_refuses_restore_without_signer_identity() {
    let problems = violations_after(
        "      - --signer-identity-file\n      - /restore/signer-identity\n",
        "",
    );
    assert_refused(&problems, "restore: --signer-identity-file None");
}

/// `depends_on` is refused (see [`ALLOWED_KEYS`]).
#[test]
fn e3b_33_check_refuses_depends_on() {
    let problems = violations_after(
        "    ports:\n      - \"127.0.0.1:${STRATUM_NODE_PORT:-7460}:7460\"\n",
        "    depends_on:\n      - signer\n    ports:\n      - \"127.0.0.1:${STRATUM_NODE_PORT:-7460}:7460\"\n",
    );
    assert_refused(&problems, "node: unexpected key `depends_on`");
}

/// The proxy on a second network is refused.
#[test]
fn e3b_33_check_refuses_proxy_on_another_network() {
    let problems = violations_after(
        "    networks:\n      - proxy-gate\n\n  pod:",
        "    networks:\n      - proxy-gate\n      - node-pod\n\n  pod:",
    );
    assert_refused(&problems, "proxy: network_mode None networks");
}

/// The proxy mounting `run` (so it could reach gate.sock) is refused.
#[test]
fn e3b_33_check_refuses_proxy_mounting_run() {
    let problems = violations_after(
        "      - proxy-run:/run/proxy:ro\n",
        "      - proxy-run:/run/proxy:ro\n      - run:/var/lib/stratum-run:ro\n",
    );
    assert_refused(&problems, "run mounted by");
    assert_refused(&problems, "proxy: mounts differ");
}

/// A second service on proxy-gate is refused.
#[test]
fn e3b_33_check_refuses_pod_on_proxy_gate() {
    let problems = violations_after(
        "    networks:\n      - gate-pod\n      - node-pod\n",
        "    networks:\n      - gate-pod\n      - node-pod\n      - proxy-gate\n",
    );
    assert_refused(&problems, "proxy-gate joins [\"gate\", \"pod\", \"proxy\"]");
}

/// The node mounting the lease bridge is refused.
#[test]
fn e3b_33_check_refuses_node_mounting_the_lease_bridge() {
    let problems = violations_after(
        "      - proxy-run:/run/proxy\n",
        "      - proxy-run:/run/proxy\n      - type: bind\n        source: ${STRATUM_LEASE_BRIDGE:?x}\n        target: /run/leases\n        read_only: true\n        bind:\n          create_host_path: false\n",
    );
    assert_refused(&problems, "lease bridge mounted by");
}

/// The proxy mounting the runner bridge is refused.
#[test]
fn e3b_33_check_refuses_proxy_mounting_the_runner_bridge() {
    let problems = violations_after(
        "      - proxy-run:/run/proxy:ro\n",
        "      - proxy-run:/run/proxy:ro\n      - type: bind\n        source: ${STRATUM_RUNNER_BRIDGE:?x}\n        target: /run/runner\n        read_only: true\n        bind:\n          create_host_path: false\n",
    );
    assert_refused(&problems, "runner bridge mounted by");
}

/// The proxy without signer-app (or anyone else with it) is refused.
#[test]
fn e3b_33_check_refuses_proxy_without_signer_app() {
    let problems = violations_after("      - signer-app:/run/signer-app:ro\n", "");
    assert_refused(&problems, "signer-app mounted by [(\"signer\", false)]");
}

/// A bridge written in the short form (which creates a missing host
/// directory) is refused.
#[test]
fn e3b_33_check_refuses_short_form_bridge_bind() {
    let problems = violations_after(
        "      - type: bind\n        source: ${STRATUM_RUNNER_BRIDGE:?set STRATUM_RUNNER_BRIDGE to <bridge-parent>/<project>/runner}\n        target: /run/runner\n        read_only: true\n        bind:\n          create_host_path: false\n",
        "      - ${STRATUM_RUNNER_BRIDGE:?x}:/run/runner:ro\n",
    );
    assert_refused(&problems, "node: bind at /run/runner uses the short form");
    assert_refused(
        &problems,
        "node: bind at /run/runner has create_host_path None",
    );
}

/// A bridge bind that lets Compose create the host directory is refused.
#[test]
fn e3b_33_check_refuses_bind_creating_host_path() {
    let compose = deploy_file("compose.yml");
    let at = compose.find("target: /run/leases").expect("lease bind");
    let tail = &compose[at..];
    let from = tail.find("create_host_path: false").expect("its option") + at;
    let changed = format!(
        "{}create_host_path: true{}",
        &compose[..from],
        &compose[from + "create_host_path: false".len()..]
    );
    let problems = check(&changed, &deploy_file("Dockerfile"));
    assert_refused(
        &problems,
        "proxy: bind at /run/leases has create_host_path Some(true)",
    );
}

/// A bridge named by a literal host path is refused.
#[test]
fn e3b_33_check_refuses_literal_bridge_path() {
    let problems = violations_after(
        "        source: ${STRATUM_LEASE_BRIDGE:?set STRATUM_LEASE_BRIDGE to <bridge-parent>/<project>/lease}\n",
        "        source: /srv/stratum/lease\n",
    );
    assert_refused(&problems, "names a host path literally");
}

/// The proxy pointed at the member listener is refused.
#[test]
fn e3b_33_check_refuses_proxy_forwarding_to_member_listener() {
    let problems = violations_after(
        "      - --gate\n      - gate-proxy-listener:7462\n",
        "      - --gate\n      - gate-member-listener:7461\n",
    );
    assert_refused(&problems, "proxy: --gate");
}

/// Applies `from` -> `to` once to the real tenant Compose file.
fn tenant_violations_after(from: &str, to: &str) -> Vec<String> {
    let tenant = deploy_file("tenant-compose.yml");
    assert_eq!(
        tenant.matches(from).count(),
        1,
        "the change must apply exactly once: {from:?}"
    );
    check_tenant(
        &tenant.replacen(from, to, 1),
        &deploy_file("compose.yml"),
        &deploy_file("Dockerfile"),
    )
}

/// The runner with a network is refused.
#[test]
fn e3b_33_check_refuses_runner_with_a_network() {
    let problems =
        tenant_violations_after("    network_mode: none\n", "    network_mode: bridge\n");
    assert_refused(&problems, "runner: network_mode Some(\"bridge\")");
}

/// The runner as 65532 (refused by the daemon's socket) is refused.
#[test]
fn e3b_33_check_refuses_runner_as_65532() {
    let problems = tenant_violations_after("    user: \"0:0\"\n", "    user: \"65532:65532\"\n");
    assert_refused(&problems, "runner: user Some(\"65532:65532\")");
}

/// `depends_on` in the tenant project is refused.
#[test]
fn e3b_33_check_refuses_runner_depends_on() {
    let problems = tenant_violations_after(
        "    restart: unless-stopped\n",
        "    restart: unless-stopped\n    depends_on:\n      - other\n",
    );
    assert_refused(&problems, "runner: unexpected key `depends_on`");
}

/// A writable cgroup slice is refused.
#[test]
fn e3b_33_check_refuses_writable_cgroup_slice() {
    let problems = tenant_violations_after(
        "        target: /run/cgroup-tenant\n        read_only: true\n",
        "        target: /run/cgroup-tenant\n",
    );
    assert_refused(&problems, "runner: mounts differ");
}

/// A short-form daemon socket bind is refused.
#[test]
fn e3b_33_check_refuses_runner_short_form_socket() {
    let problems = tenant_violations_after(
        "      - type: bind\n        source: ${STRATUM_TENANT_DOCKER_SOCKET:?set STRATUM_TENANT_DOCKER_SOCKET to the tenant daemon's socket}\n        target: /var/run/docker.sock\n        bind:\n          create_host_path: false\n",
        "      - ${STRATUM_TENANT_DOCKER_SOCKET:?x}:/var/run/docker.sock\n",
    );
    assert_refused(
        &problems,
        "runner: bind at /var/run/docker.sock uses the short form",
    );
}

/// A literal daemon socket path is refused.
#[test]
fn e3b_33_check_refuses_runner_literal_socket_path() {
    let problems = tenant_violations_after(
        "        source: ${STRATUM_TENANT_DOCKER_SOCKET:?set STRATUM_TENANT_DOCKER_SOCKET to the tenant daemon's socket}\n",
        "        source: /run/user/1001/docker.sock\n",
    );
    assert_refused(&problems, "names a host path literally");
}

/// A runner given a different lease bridge from the proxy's is refused.
#[test]
fn e3b_33_check_refuses_runner_lease_bridge_mismatch() {
    let problems = tenant_violations_after(
        "      - ${STRATUM_LEASE_BRIDGE:?set STRATUM_LEASE_BRIDGE to <bridge-parent>/<project>/lease}\n",
        "      - ${STRATUM_OTHER_LEASE_BRIDGE:?x}\n",
    );
    assert_refused(&problems, "is not the proxy's lease bridge");
}

/// The runner without its label is refused: with slots it could not find
/// its own image.
#[test]
fn e3b_33_check_refuses_runner_without_its_label() {
    let problems = tenant_violations_after(
        "      org.stratum.runner: ${STRATUM_NODE_DID:?set STRATUM_NODE_DID to the node's did:nostr}\n",
        "      org.stratum.other: x\n",
    );
    assert_refused(&problems, "runner: labels");
}

/// A slot flag in the base file is refused: slots come with the override.
#[test]
fn e3b_33_check_refuses_a_slot_flag_in_the_base_file() {
    let problems = tenant_violations_after(
        "      - ${STRATUM_RUNNER_MAX_TMP_BYTES:-1073741824}\n",
        "      - ${STRATUM_RUNNER_MAX_TMP_BYTES:-1073741824}\n      - --slots=slot0\n",
    );
    assert_refused(&problems, "--slots=slot0 belongs to the workspace override");
}

/// E3b.33 (runner, 3b-3): the real `deploy/tenant-compose.workspace.yml`
/// restates the base command and adds the three workspace flags, adds the
/// workspace root as the runner's one new mount (long form, never created,
/// `rslave`), and no service of the node project mounts it.
#[test]
fn e3b_33_workspace_override_adds_only_the_workspace_root_and_its_flags() {
    let problems = check_workspace_override(
        &deploy_file("tenant-compose.workspace.yml"),
        &deploy_file("tenant-compose.yml"),
        &deploy_file("compose.yml"),
    );
    assert!(
        problems.is_empty(),
        "deploy/tenant-compose.workspace.yml breaks the override table:\n{}",
        problems.join("\n")
    );
}

/// The floor override (Step 4b) gives the runner one more mount and nothing
/// else: the floor file, read-only, from a variable with no default, at the
/// path the runner examines it by.
#[test]
fn the_floor_override_adds_one_read_only_mount_from_a_variable() {
    let text = deploy_file("tenant-compose.floor.yml");
    let (overlay, _) = parse_project(&text).expect("floor override");
    assert_eq!(
        overlay.services.keys().collect::<Vec<_>>(),
        ["runner"],
        "only the runner is touched"
    );
    let mounts: Vec<String> = overlay.services["runner"]
        .mounts
        .iter()
        .map(|mount| {
            format!(
                "{:?} {} at {} ro={}",
                mount.kind, mount.source, mount.target, mount.read_only
            )
        })
        .collect();
    assert_eq!(
        mounts,
        ["Bind ${STRATUM_WORKSPACE_FLOOR_FILE} at /run/floor/floor.md ro=true"]
    );
    assert!(
        text.contains("source: ${STRATUM_WORKSPACE_FLOOR_FILE:?"),
        "the source is required, never defaulted to a literal host path"
    );
    assert!(text.contains("create_host_path: false"));
    assert!(
        !text.contains("command:"),
        "an override that restated the command would drop the other files' flags"
    );
}

/// PM21 (D17): the project mounts file reaches the runner as one flag from
/// a variable that is off when unset, with its host path as a second
/// (PM29), and the projects override adds one
/// read-only bind of the file from a variable with no default, restating
/// no command. No other file names the project mounts.
#[test]
fn pm21_the_project_mounts_file_is_one_flag_and_one_read_only_runner_mount() {
    let defaults = deploy_file("tenant-compose.defaults.yml");
    let (overlay, _) = parse_project(&defaults).expect("defaults override");
    let flags: Vec<&String> = overlay.services["runner"]
        .command
        .iter()
        .filter(|arg| arg.starts_with("--project-mounts"))
        .collect();
    assert_eq!(
        flags,
        [
            "--project-mounts-file=${STRATUM_PROJECT_MOUNTS_RUNNER_PATH:-}",
            "--project-mounts-host-file=${STRATUM_PROJECT_MOUNTS_FILE:-}",
        ],
        "the file as the runner sees it and its host path (PM29), both empty \
         (off) unless the variables are set"
    );

    let text = deploy_file("tenant-compose.projects.yml");
    let (projects, _) = parse_project(&text).expect("projects override");
    assert_eq!(
        projects.services.keys().collect::<Vec<_>>(),
        ["runner"],
        "only the runner is touched"
    );
    let mounts: Vec<String> = projects.services["runner"]
        .mounts
        .iter()
        .map(|mount| {
            format!(
                "{:?} {} at {} ro={}",
                mount.kind, mount.source, mount.target, mount.read_only
            )
        })
        .collect();
    assert_eq!(
        mounts,
        ["Bind ${STRATUM_PROJECT_MOUNTS_FILE} at /run/project-mounts/project-mounts.toml ro=true"]
    );
    assert!(
        text.contains("source: ${STRATUM_PROJECT_MOUNTS_FILE:?"),
        "the source is required, never defaulted to a literal host path"
    );
    assert!(text.contains("create_host_path: false"));
    assert!(
        !text.contains("command:"),
        "an override that restated the command would drop the other files' flags"
    );
    for file in [
        "compose.yml",
        "tenant-compose.yml",
        "tenant-compose.workspace.yml",
        "tenant-compose.floor.yml",
    ] {
        assert!(
            !deploy_file(file).contains("PROJECT_MOUNTS"),
            "{file} does not name the project mounts"
        );
    }
}

/// The member skill store (Step 4b) reaches the runner as one flag from a
/// variable that is off when unset. The defaults file gives the runner no
/// mount for it (the runner only names the host path to the tenant daemon)
/// and no flag in it defaults to a literal host path.
#[test]
fn the_member_skill_store_is_one_flag_from_a_variable_and_no_runner_mount() {
    let text = deploy_file("tenant-compose.defaults.yml");
    let (overlay, _) = parse_project(&text).expect("defaults override");
    assert_eq!(
        overlay.services.keys().collect::<Vec<_>>(),
        ["runner"],
        "only the runner is touched"
    );
    let runner = &overlay.services["runner"];
    assert!(
        runner.mounts.is_empty(),
        "the defaults add no mount to the runner"
    );
    let flags: Vec<&String> = runner
        .command
        .iter()
        .filter(|arg| arg.starts_with("--workspace-member-skills-root"))
        .collect();
    assert_eq!(
        flags,
        ["--workspace-member-skills-root=${STRATUM_WORKSPACE_MEMBER_SKILLS_ROOT:-}"],
        "one flag, empty (off) unless the variable is set"
    );
    for arg in &runner.command {
        if let Some((flag, value)) = arg.split_once('=') {
            assert!(
                !value.starts_with('/') && !value.contains(":-/"),
                "{flag} defaults to a literal host path: {value}"
            );
        }
    }
}

/// Model gateway contract G32: the gateway's socket directory reaches the
/// runner as one flag from a variable that is off when unset. The runner
/// gets no mount for it (it only names each member's directory to the
/// tenant daemon), so E3b.33's four mounts stand.
#[test]
fn g32_the_gateway_directory_is_one_flag_from_a_variable_and_no_runner_mount() {
    let text = deploy_file("tenant-compose.defaults.yml");
    let (overlay, _) = parse_project(&text).expect("defaults override");
    let runner = &overlay.services["runner"];
    assert!(
        runner.mounts.is_empty(),
        "the defaults add no mount to the runner"
    );
    let flags: Vec<&String> = runner
        .command
        .iter()
        .filter(|arg| arg.starts_with("--workspace-gateway-dir"))
        .collect();
    assert_eq!(
        flags,
        ["--workspace-gateway-dir=${STRATUM_WORKSPACE_GATEWAY_DIR:-}"],
        "one flag, empty (off) unless the variable is set"
    );
    for file in [
        "compose.yml",
        "tenant-compose.yml",
        "tenant-compose.workspace.yml",
        "tenant-compose.floor.yml",
    ] {
        assert!(
            !deploy_file(file).contains("GATEWAY"),
            "{file} does not name the gateway: no service mounts its sockets or its keys"
        );
    }
}

/// E3b.33 (runner, 3b-3): layered as Compose layers them, the runner has
/// the base file's three mounts and the workspace root, and nothing else.
#[test]
fn e3b_33_the_runner_with_the_override_has_exactly_four_mounts() {
    let (base, _) = parse_project(&deploy_file("tenant-compose.yml")).expect("base");
    let (overlay, _) =
        parse_project(&deploy_file("tenant-compose.workspace.yml")).expect("override");
    let mut targets: Vec<String> = base.services["runner"]
        .mounts
        .iter()
        .chain(&overlay.services["runner"].mounts)
        .map(|mount| format!("{:?} {} at {}", mount.kind, mount.source, mount.target))
        .collect();
    targets.sort();
    assert_eq!(
        targets,
        [
            "Bind ${STRATUM_RUNNER_BRIDGE} at /run/runner",
            "Bind ${STRATUM_TENANT_CGROUP_SLICE} at /run/cgroup-tenant",
            "Bind ${STRATUM_TENANT_DOCKER_SOCKET} at /var/run/docker.sock",
            "Bind ${STRATUM_WORKSPACE_ROOT} at /run/workspaces",
        ]
    );
}

/// Applies `from` -> `to` once to the real workspace override.
fn override_violations_after(from: &str, to: &str) -> Vec<String> {
    let overlay = deploy_file("tenant-compose.workspace.yml");
    assert_eq!(
        overlay.matches(from).count(),
        1,
        "the change must apply exactly once: {from:?}"
    );
    check_workspace_override(
        &overlay.replacen(from, to, 1),
        &deploy_file("tenant-compose.yml"),
        &deploy_file("compose.yml"),
    )
}

/// An override whose command has drifted from the base command is refused.
#[test]
fn e3b_33_check_refuses_an_override_command_that_drifted_from_the_base() {
    let problems = override_violations_after(
        "      - ${STRATUM_RUNNER_MAX_PIDS:-512}\n",
        "      - ${STRATUM_RUNNER_MAX_PIDS:-1024}\n",
    );
    assert_refused(&problems, "does not begin with the base command");
}

/// A flag beyond the three, or one missing, is refused.
#[test]
fn e3b_33_check_refuses_an_override_with_other_flags() {
    let problems = override_violations_after(
        "      - --workspace-root\n      - /run/workspaces\n",
        "      - --workspace-root\n      - /run/workspaces\n      - --wipe-image\n      - sha256:00\n",
    );
    assert_refused(&problems, "flags added to the base command");
    let problems = override_violations_after(
        "      - --slots=${STRATUM_SLOTS:?set STRATUM_SLOTS to the slot names, such as slot0,slot1}\n",
        "",
    );
    assert_refused(&problems, "flags added to the base command");
}

/// A slot list that may be empty, or written into the file, is refused.
#[test]
fn e3b_33_check_refuses_an_override_whose_slots_may_be_unset() {
    let problems = override_violations_after(
        "      - --slots=${STRATUM_SLOTS:?set STRATUM_SLOTS to the slot names, such as slot0,slot1}\n",
        "      - --slots=${STRATUM_SLOTS:-}\n",
    );
    assert_refused(&problems, "does not use the `:?` form");
    let problems = override_violations_after(
        "      - --slots=${STRATUM_SLOTS:?set STRATUM_SLOTS to the slot names, such as slot0,slot1}\n",
        "      - --slots=slot0,slot1\n",
    );
    assert_refused(&problems, "flags added to the base command");
}

/// A workspace bind without `rslave` is refused: a slot mounted after the
/// runner started would not be seen.
#[test]
fn e3b_33_check_refuses_a_workspace_bind_without_rslave() {
    let problems = override_violations_after("          propagation: rslave\n", "");
    assert_refused(&problems, "has propagation None, not rslave");
    let problems = override_violations_after(
        "          propagation: rslave\n",
        "          propagation: rprivate\n",
    );
    assert_refused(&problems, "has propagation Some(\"rprivate\"), not rslave");
}

/// A workspace bind that would create a missing root, in either form, is
/// refused.
#[test]
fn e3b_33_check_refuses_a_workspace_bind_creating_the_host_path() {
    let problems = override_violations_after(
        "          create_host_path: false\n",
        "          create_host_path: true\n",
    );
    assert_refused(
        &problems,
        "bind at /run/workspaces has create_host_path Some(true), not false",
    );
    let problems = override_violations_after(
        "      - type: bind\n        source: ${STRATUM_WORKSPACE_ROOT:?set STRATUM_WORKSPACE_ROOT to the host script's --workspace-root}\n        target: /run/workspaces\n        bind:\n          create_host_path: false\n          propagation: rslave\n",
        "      - ${STRATUM_WORKSPACE_ROOT:?x}:/run/workspaces\n",
    );
    assert_refused(&problems, "bind at /run/workspaces uses the short form");
}

/// A workspace root written into the file, a read-only one, and a source
/// that is not the one the runner is told, are each refused.
#[test]
fn e3b_33_check_refuses_a_workspace_bind_that_is_not_the_named_root() {
    let source = "        source: ${STRATUM_WORKSPACE_ROOT:?set STRATUM_WORKSPACE_ROOT to the host script's --workspace-root}\n";
    let problems = override_violations_after(source, "        source: /srv/workspaces\n");
    assert_refused(&problems, "names a host path literally");
    let problems = override_violations_after(source, "        source: ${STRATUM_OTHER_ROOT:?x}\n");
    assert_refused(&problems, "override runner: mounts differ");
    let problems = override_violations_after(
        "        target: /run/workspaces\n",
        "        target: /run/workspaces\n        read_only: true\n",
    );
    assert_refused(&problems, "override runner: mounts differ");
}

/// An override that adds a second mount, another key or another service is
/// refused.
#[test]
fn e3b_33_check_refuses_an_override_that_adds_anything_else() {
    let problems = override_violations_after(
        "    volumes:\n",
        "    volumes:\n      - type: bind\n        source: ${STRATUM_OTHER:?x}\n        target: /run/other\n        bind:\n          create_host_path: false\n",
    );
    assert_refused(&problems, "override runner: mounts differ");
    let problems = override_violations_after(
        "  runner:\n    labels:\n",
        "  runner:\n    privileged: true\n    labels:\n",
    );
    assert_refused(&problems, "override runner: unexpected key `privileged`");
    let problems = override_violations_after(
        "services:\n  runner:\n",
        "services:\n  helper:\n    image: busybox\n  runner:\n",
    );
    assert_refused(&problems, "override services [\"helper\", \"runner\"]");
}

/// A node service that mounts the workspace root is refused.
#[test]
fn e3b_33_check_refuses_a_node_service_mounting_the_workspace_root() {
    let compose = deploy_file("compose.yml");
    let from = "  proxy:\n";
    assert_eq!(compose.matches(from).count(), 1, "one proxy service");
    let problems = check_workspace_override(
        &deploy_file("tenant-compose.workspace.yml"),
        &deploy_file("tenant-compose.yml"),
        &format!(
            "{compose}\n  extra:\n    image: busybox\n    volumes:\n      - type: bind\n        source: ${{STRATUM_WORKSPACE_ROOT:?x}}\n        target: /data\n        bind:\n          create_host_path: false\n"
        ),
    );
    // Appended after the last top-level key, the service lands outside
    // `services:`; the text rule still refuses the variable's name.
    assert_refused(&problems, "node project names STRATUM_WORKSPACE_ROOT");
    let problems = check_workspace_override(
        &deploy_file("tenant-compose.workspace.yml"),
        &deploy_file("tenant-compose.yml"),
        &compose.replacen(
            from,
            "  extra:\n    image: busybox\n    volumes:\n      - type: bind\n        source: ${STRATUM_ELSEWHERE:?x}\n        target: /run/workspaces\n        bind:\n          create_host_path: false\n  proxy:\n",
            1,
        ),
    );
    assert_refused(&problems, "node project: extra mounts the workspace root");
}

/// E3b.29 (3b-3, risk 5): no cargo line in the real Dockerfile turns a
/// feature on, so the runner's `fake` feature is in no shipped binary.
#[test]
fn e3b_29_no_dockerfile_build_line_turns_a_feature_on() {
    let problems = cargo_feature_flags(&deploy_file("Dockerfile"));
    assert!(
        problems.is_empty(),
        "deploy/Dockerfile builds with a feature:\n{}",
        problems.join("\n")
    );
}

/// A build line with `--features`, `--features=…`, `-F` or `--all-features`
/// is refused, whichever cargo command carries it.
#[test]
fn e3b_29_check_refuses_a_build_line_with_a_feature() {
    let dockerfile = deploy_file("Dockerfile");
    let from = "cargo auditable build --release --locked";
    assert!(dockerfile.contains(from), "the build line is as expected");
    for flag in [
        "--features fake",
        "--features=fake",
        "-F fake",
        "--all-features",
    ] {
        let changed = dockerfile.replacen(from, &format!("{from} {flag}"), 1);
        let problems = cargo_feature_flags(&changed);
        assert_eq!(problems.len(), 1, "{flag}: {problems:?}");
        assert!(
            problems[0].contains("a cargo line carries"),
            "{flag}: {problems:?}"
        );
    }
    let changed = dockerfile.replacen(
        "cargo auditable install --locked --path",
        "cargo auditable install --all-features --locked --path",
        1,
    );
    assert_eq!(cargo_feature_flags(&changed).len(), 1);
}

/// A second service in the tenant project is refused.
#[test]
fn e3b_33_check_refuses_second_tenant_service() {
    let problems = tenant_violations_after(
        "services:\n  runner:\n",
        "services:\n  helper:\n    image: busybox\n  runner:\n",
    );
    assert_refused(&problems, "tenant services [\"helper\", \"runner\"]");
}

/// Applies `from` -> `to` once to the real Dockerfile, and checks the
/// images against the real registry script.
fn image_violations_after(from: &str, to: &str) -> Vec<String> {
    let dockerfile = deploy_file("Dockerfile");
    assert_eq!(
        dockerfile.matches(from).count(),
        1,
        "the change must apply exactly once: {from:?}"
    );
    check_images(
        &dockerfile.replacen(from, to, 1),
        &deploy_file("registry-workspace.sh"),
    )
}

/// A VOLUME in the report image is refused.
#[test]
fn e3b_33_check_refuses_volume_in_the_report_image() {
    let problems = image_violations_after(
        "ENTRYPOINT [\"/usr/local/bin/stratum-report\"]\n",
        "VOLUME [\"/data\"]\nENTRYPOINT [\"/usr/local/bin/stratum-report\"]\n",
    );
    assert_refused(&problems, "report: declares a VOLUME");
}

/// A stage running a binary that is not built is refused.
#[test]
fn e3b_33_check_refuses_a_binary_not_built() {
    let problems = image_violations_after(
        "      -p stratum-report --bin stratum-report --bin stratum-probe \\\n",
        "      -p stratum-report --bin stratum-report \\\n",
    );
    assert_refused(&problems, "probe: stratum-probe is not built");
}

/// Building a binary no crate produces is refused.
#[test]
fn e3b_33_check_refuses_a_binary_no_crate_produces() {
    let problems = image_violations_after(
        "      -p stratum-runner --bin stratum-runner \\\n",
        "      -p stratum-runner --bin stratum-runnr \\\n",
    );
    assert_refused(
        &problems,
        "--bin stratum-runnr, which no copied crate produces",
    );
}

/// Copying a crate that does not exist is refused.
#[test]
fn e3b_33_check_refuses_a_missing_copy_source() {
    let problems = image_violations_after(
        "COPY crates/stratum-report crates/stratum-report\n",
        "COPY crates/stratum-reports crates/stratum-reports\n",
    );
    assert_refused(
        &problems,
        "copies crates/stratum-reports, which does not exist",
    );
}

/// Exercise the actual staging script, including its default and both explicit modes.
#[test]
fn deployment_libraries_are_local_only_on_explicit_request() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    for mode in [None, Some("registry"), Some("source")] {
        let dir = tempfile::tempdir().expect("temporary build directory");
        let out = dir.path();
        std::fs::copy(root.join("deploy/Cargo.lock"), out.join("Cargo.lock")).expect("stage lock");
        let status = std::process::Command::new("sh")
            .arg(root.join("deploy/registry-workspace.sh"))
            .arg(&root)
            .arg(out)
            .args(mode)
            .status()
            .expect("stage deployment workspace");
        assert!(status.success());
        let manifest = std::fs::read_to_string(out.join("Cargo.toml")).expect("manifest");
        let local = mode == Some("source");
        for lib in SOURCE_LIBS {
            let path = format!("crates/{lib}");
            assert_eq!(out.join(&path).is_dir(), local, "{mode:?} {lib}");
            assert_eq!(manifest.contains(&path), local, "{mode:?} {lib}");
        }
        for name in NEVER_IN_IMAGE {
            assert!(!out.join("crates").join(name).exists());
        }
        if !local {
            assert_eq!(
                std::fs::read(out.join("Cargo.lock")).unwrap(),
                std::fs::read(root.join("deploy/Cargo.lock")).unwrap()
            );
        }
    }
}

#[test]
fn image_library_selection_cannot_silently_change() {
    assert_refused(
        &image_violations_after(
            "ARG STRATUM_LIBRARIES=registry",
            "ARG STRATUM_LIBRARIES=source",
        ),
        "default to registry",
    );
    let registry = deploy_file("registry-workspace.sh").replacen(
        "internal=\"stratum-store ",
        "internal=\"stratum-node-core stratum-store ",
        1,
    );
    assert_refused(
        &check_images(&deploy_file("Dockerfile"), &registry),
        "stratum-node-core is in the default registry workspace",
    );
}

/// A crate copied but missing from registry-workspace.sh, or test support
/// in the list, is refused.
#[test]
fn e3b_33_check_refuses_registry_list_drift() {
    let registry = deploy_file("registry-workspace.sh");
    let dropped = registry.replacen(" stratum-runner ", " ", 1);
    assert_ne!(dropped, registry);
    assert_refused(
        &check_images(&deploy_file("Dockerfile"), &dropped),
        "registry-workspace.sh lists",
    );
    let faked = registry.replacen(
        " stratum-sessions\"",
        " stratum-sessions stratum-fake-docker\"",
        1,
    );
    assert_ne!(faked, registry);
    assert_refused(
        &check_images(&deploy_file("Dockerfile"), &faked),
        "stratum-fake-docker is in the image workspace",
    );
}

/// Step 4b: `deploy/Dockerfile.workspace` pins its base image by digest, runs
/// as `65532:65532`, and declares no `VOLUME` (the runner refuses any image
/// with declared volumes).
#[test]
fn step4b_workspace_dockerfile_is_digest_pinned_nonroot_and_volume_free() {
    let dockerfile = deploy_file("Dockerfile.workspace");
    let froms: Vec<&str> = dockerfile
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("FROM "))
        .collect();
    assert_eq!(froms.len(), 1, "workspace image has a single FROM");
    assert!(
        froms[0].contains("@sha256:"),
        "workspace base image must be pinned by digest: {}",
        froms[0]
    );
    assert!(
        dockerfile.lines().any(|l| l.trim() == "USER 65532:65532"),
        "workspace image must run as 65532:65532"
    );
    assert!(
        !dockerfile
            .lines()
            .any(|l| l.trim_start().to_ascii_uppercase().starts_with("VOLUME")),
        "workspace image must declare no VOLUME"
    );
}

/// The line that points a Debian stage's sources at the snapshot (D01: no
/// floating `apt-get`). The security suite is rewritten first, so the second
/// expression never sees it. `:?` stops the shell if the stage did not
/// receive the value, under `&&` chains and `set -e` alike.
const APT_SNAPSHOT_SOURCES: &str = r#"sed -i -e "s|http://deb.debian.org/debian-security|http://snapshot.debian.org/archive/debian-security/${DEBIAN_SNAPSHOT:?}|" -e "s|http://deb.debian.org/debian|http://snapshot.debian.org/archive/debian/${DEBIAN_SNAPSHOT:?}|" /etc/apt/sources.list.d/debian.sources"#;
/// Fails the build if any source still names a live mirror. One command, so
/// that it stops a `set -e` shell as well as an `&&` chain.
const APT_SNAPSHOT_GUARD: &str =
    r#"test -z "$(grep -rs deb.debian.org /etc/apt/sources.list /etc/apt/sources.list.d)""#;
/// The only form of `apt-get update`: a snapshot's `Release` files are past
/// their `Valid-Until`, while their signatures are still checked.
const APT_SNAPSHOT_UPDATE: &str = "apt-get -o Acquire::Check-Valid-Until=false update";

/// Each Dockerfile instruction as one line (continuations joined), with the
/// stage it is in (`None` before the first `FROM`). Comment lines are dropped.
fn dockerfile_instructions(text: &str) -> Vec<(Option<usize>, String)> {
    let mut out = Vec::new();
    let mut stage: Option<usize> = None;
    let mut current = String::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if current.is_empty() && (trimmed.is_empty() || trimmed.starts_with('#')) {
            continue;
        }
        if trimmed.starts_with('#') {
            continue;
        }
        if let Some(body) = trimmed.strip_suffix('\\') {
            current.push_str(body);
            current.push(' ');
            continue;
        }
        current.push_str(trimmed);
        if current.starts_with("FROM ") {
            stage = Some(stage.map_or(0, |n| n + 1));
        }
        out.push((stage, std::mem::take(&mut current)));
    }
    out
}

/// D01, "zero floating `apt-get`": every deploy Dockerfile that installs
/// Debian packages takes them from `snapshot.debian.org` at one timestamp,
/// `DEBIAN_SNAPSHOT`, set once before the first `FROM` and the same in every
/// file, so an image is rebuilt from its digest-pinned base and that
/// timestamp alone.
#[test]
fn d01_apt_get_reads_a_pinned_debian_snapshot() {
    let deploy = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../deploy");
    let mut names: Vec<String> = std::fs::read_dir(&deploy)
        .expect("deploy/")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| name.starts_with("Dockerfile"))
        .collect();
    names.sort();
    assert!(names.len() >= 5, "the deploy Dockerfiles: {names:?}");

    let mut snapshots = std::collections::BTreeSet::new();
    let mut apt_files = 0;
    for name in &names {
        let text = deploy_file(name);
        let instructions = dockerfile_instructions(&text);
        let apt_runs: Vec<&(Option<usize>, String)> = instructions
            .iter()
            .filter(|(_, line)| line.starts_with("RUN ") && line.contains("apt-get"))
            .collect();
        if apt_runs.is_empty() {
            continue;
        }
        apt_files += 1;
        let global = instructions
            .iter()
            .find_map(|(stage, line)| {
                line.strip_prefix("ARG DEBIAN_SNAPSHOT=")
                    .filter(|_| stage.is_none())
            })
            .unwrap_or_else(|| panic!("{name}: no ARG DEBIAN_SNAPSHOT=... before the first FROM"));
        assert!(
            global.len() == 16
                && global.as_bytes()[8] == b'T'
                && global.ends_with('Z')
                && global[..8].bytes().chain(global[9..15].bytes()).all(|b| b.is_ascii_digit()),
            "{name}: DEBIAN_SNAPSHOT is a snapshot.debian.org timestamp (YYYYMMDDTHHMMSSZ): {global}"
        );
        snapshots.insert(global.to_owned());

        for (stage, run) in apt_runs {
            assert!(
                instructions
                    .iter()
                    .any(|(s, line)| s == stage && line == "ARG DEBIAN_SNAPSHOT"),
                "{name}: the stage of this RUN does not declare ARG DEBIAN_SNAPSHOT: {run}"
            );
            let sources = run
                .find(APT_SNAPSHOT_SOURCES)
                .unwrap_or_else(|| panic!("{name}: apt-get without the snapshot sources: {run}"));
            let guard = run
                .find(APT_SNAPSHOT_GUARD)
                .unwrap_or_else(|| panic!("{name}: apt-get without the live-mirror guard: {run}"));
            let update = run
                .find(APT_SNAPSHOT_UPDATE)
                .unwrap_or_else(|| panic!("{name}: no snapshot apt-get update: {run}"));
            assert!(
                sources < guard && guard < update,
                "{name}: sources, then guard, then update: {run}"
            );
            assert_eq!(
                run.matches("apt-get update").count(),
                0,
                "{name}: a plain apt-get update reads the live mirrors: {run}"
            );
            let first_install = run.find("apt-get install").unwrap_or(usize::MAX);
            assert!(
                update < first_install,
                "{name}: install before update: {run}"
            );
        }
    }
    assert!(apt_files >= 4, "four Dockerfiles install Debian packages");
    assert_eq!(
        snapshots.len(),
        1,
        "one DEBIAN_SNAPSHOT across the deploy Dockerfiles: {snapshots:?}"
    );
}

/// The value of `NAME=value` on an `ARG` or `ENV` line of a Dockerfile.
fn dockerfile_value<'a>(dockerfile: &'a str, name: &str) -> &'a str {
    let key = format!("{name}=");
    dockerfile
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .find_map(|line| {
            let rest = &line[line.find(&key)? + key.len()..];
            rest.split_whitespace().next()
        })
        .unwrap_or_else(|| panic!("the workhorse image sets no {name}"))
}

/// Multi-repo workspaces, contract case MR9: the workhorse image definition
/// builds meta only on request, from a full commit id it checks, with the
/// lock file that commit carries; every base image is pinned; the image
/// stays non-root and volume-free; and meta's two directories are separate
/// ones in the member's slot.
#[test]
fn mr9_workhorse_image_builds_meta_only_on_request_from_a_pinned_commit() {
    let dockerfile = deploy_file("Dockerfile.workspace.workhorse");
    let lines: Vec<&str> = dockerfile.lines().map(str::trim).collect();

    // Every FROM names a digest, an earlier stage, or the stage WITH_META picks.
    let mut stages: Vec<&str> = Vec::new();
    for from in lines.iter().filter(|line| line.starts_with("FROM ")) {
        let words: Vec<&str> = from.split_whitespace().collect();
        let image = words[1];
        let picks = image == "meta-${WITH_META}";
        assert!(
            image.contains("@sha256:") || stages.contains(&image) || picks,
            "not pinned by digest and not an earlier stage: {from}"
        );
        if picks {
            for stage in ["meta-0", "meta-1"] {
                assert!(stages.contains(&stage), "{from} needs the stage {stage}");
            }
        }
        if let [_, _, "AS", name] = words[..] {
            stages.push(name);
        }
    }
    assert!(
        stages.contains(&"meta") && dockerfile.contains("COPY --from=meta /out/bin/ "),
        "the image takes meta's binaries from the stage WITH_META picks: {stages:?}"
    );
    let last_from = lines
        .iter()
        .rfind(|line| line.starts_with("FROM "))
        .expect("a final stage");
    assert!(
        !last_from.contains(" AS ") && last_from.contains("debian:bookworm-slim@sha256:"),
        "the final stage is the workspace image: {last_from}"
    );

    assert_eq!(
        dockerfile_value(&dockerfile, "WITH_META"),
        "0",
        "meta is built only on request"
    );
    let commit = dockerfile_value(&dockerfile, "META_COMMIT");
    assert!(
        commit.len() == 40
            && commit
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
        "META_COMMIT is a full commit id, not a name or a prefix: {commit}"
    );
    for needed in [
        r#"git fetch -q --depth 1 https://github.com/gitkb/meta.git "${META_COMMIT}""#,
        r#"test "$(git rev-parse HEAD)" = "${META_COMMIT}""#,
        r#"test "$(cat VERSION)" = "${META_VERSION}""#,
    ] {
        assert!(
            dockerfile.contains(needed),
            "the meta stage lacks: {needed}"
        );
    }
    let builds: Vec<&&str> = lines
        .iter()
        .filter(|line| !line.starts_with('#') && line.contains("cargo build"))
        .collect();
    assert_eq!(builds.len(), 1, "one build line: {builds:?}");
    assert!(
        builds[0].contains("--locked") && !builds[0].contains("--features"),
        "built with the lock file and default features: {}",
        builds[0]
    );

    assert!(
        lines.contains(&"USER 65532:65532"),
        "workhorse image must run as 65532:65532"
    );
    assert!(
        !lines
            .iter()
            .any(|line| line.to_ascii_uppercase().starts_with("VOLUME")),
        "workhorse image must declare no VOLUME"
    );

    let data = Path::new(dockerfile_value(&dockerfile, "META_DATA_DIR"));
    let sets = Path::new(dockerfile_value(&dockerfile, "META_WORKTREES"));
    assert!(
        data.starts_with("/workspace/.stratum-auth")
            && data != Path::new("/workspace/.stratum-auth"),
        "meta's own folder is a directory inside the credential directory: {}",
        data.display()
    );
    assert!(
        sets.starts_with("/workspace") && sets != Path::new("/workspace"),
        "worktree sets go under a directory of their own in the slot: {}",
        sets.display()
    );
    assert!(
        !sets.starts_with("/workspace/.stratum-auth")
            && !sets.starts_with(data)
            && !data.starts_with(sets),
        "the two directories are separate: {} and {}",
        data.display(),
        sets.display()
    );
}

/// Merge keys: explicit keys win, and in a list an earlier mapping wins.
#[test]
fn resolve_merges_follows_merge_key_rules() {
    let doc = YamlLoader::load_from_str(
        "a: &a {x: 1, y: 1}\nb: &b {x: 2, z: 2}\nc:\n  <<: [*a, *b]\n  y: 3\n",
    )
    .expect("yaml")
    .remove(0);
    let doc = resolve_merges(doc).expect("merge");
    assert_eq!(doc["c"]["x"].as_i64(), Some(1), "earlier mapping wins");
    assert_eq!(doc["c"]["y"].as_i64(), Some(3), "explicit key wins");
    assert_eq!(doc["c"]["z"].as_i64(), Some(2), "later mapping fills gaps");
    assert!(doc["c"]["<<"].is_badvalue(), "merge key removed");
}

// ------------------------------------------- Step 4f, slice 3: egress overlays

/// The only form the host-addresses variable may take in the egress
/// overlay: passed through from the project, empty when unset (which
/// refuses every LAN tunnel), never a default address.
const HOST_ADDRESSES_LINE: &str =
    "STRATUM_EGRESS_HOST_ADDRESSES: ${STRATUM_EGRESS_HOST_ADDRESSES:-}";

/// The `environment:` entries of `service` in `overlay`, comments dropped,
/// read from the text (the parsed project keeps only the key names).
fn environment_lines<'a>(overlay: &'a str, service: &str) -> Vec<&'a str> {
    let mut in_service = false;
    let mut in_env = false;
    let mut found = Vec::new();
    for line in overlay.lines() {
        let indent = line.len() - line.trim_start().len();
        let text = line.trim();
        if text.is_empty() || text.starts_with('#') {
            continue;
        }
        if indent == 2 {
            in_service = text == format!("{service}:");
            in_env = false;
        } else if in_service && indent == 4 {
            in_env = text == "environment:";
        } else if in_service && in_env && indent >= 6 {
            found.push(text);
        }
    }
    found
}

/// SJ112: `deploy/compose.egress.yml`, the overlay of the node project,
/// checked against the base file it extends. The egress service holds
/// nothing but its own network and two directories: the controller's egress
/// socket (read-only) and the egress bridge (read-write). It mounts neither
/// the proxy's directory nor the lease bridge, the run volume, the keys, the
/// secrets or a signer socket; it is the only service on `egress-out`, the
/// only network not shared with another service; and the node gains one
/// volume and one environment variable and nothing else.
#[expect(
    clippy::too_many_lines,
    reason = "one table checked row by row, as the other overlay checks are"
)]
fn check_egress_overlay(overlay: &str, compose: &str, dockerfile: &str) -> Vec<String> {
    let (project, mut problems) = match parse_project(overlay) {
        Ok(parsed) => parsed,
        Err(err) => return vec![err],
    };
    let base = match parse_project(compose) {
        Ok((base, _)) => base,
        Err(err) => return vec![format!("base file: {err}")],
    };
    if project.name.is_some() {
        problems.push("overlay sets the project name; the base file's stands".to_owned());
    }
    let services: Vec<&str> = project.services.keys().map(String::as_str).collect();
    if services != ["egress-jobs", "node"] {
        problems.push(format!("overlay services {services:?}"));
    }
    let volumes: Vec<&str> = project.volumes.keys().map(String::as_str).collect();
    if volumes != ["egress-run"] {
        problems.push(format!(
            "overlay volumes {volumes:?}, expected [\"egress-run\"]"
        ));
    }
    let networks: Vec<&str> = project.networks.keys().map(String::as_str).collect();
    if networks != ["egress-out"] {
        problems.push(format!(
            "overlay networks {networks:?}, expected [\"egress-out\"]"
        ));
    }
    if let Some(egress_out) = project.networks.get("egress-out") {
        if egress_out["internal"].as_bool() == Some(true) {
            problems.push("egress-out is internal: the service could reach nothing".to_owned());
        }
    }
    for (name, svc) in &base.services {
        if svc.networks.contains("egress-out")
            || svc.mounts.iter().any(|m| m.source == "egress-run")
        {
            problems.push(format!(
                "base service {name} is on egress-out or mounts egress-run"
            ));
        }
    }
    if base.networks.contains_key("egress-out") {
        problems.push("the base file defines egress-out".to_owned());
    }
    let Some(egress) = project.services.get("egress-jobs") else {
        return problems;
    };
    let expect = |problems: &mut Vec<String>, what: &str, ok: bool| {
        if !ok {
            problems.push(format!("egress-jobs: {what}"));
        }
    };
    expect(
        &mut problems,
        "user 65532:65532",
        egress.user.as_deref() == Some("65532:65532"),
    );
    expect(&mut problems, "read_only", egress.read_only == Some(true));
    expect(&mut problems, "cap_drop ALL", egress.cap_drop == ["ALL"]);
    expect(
        &mut problems,
        "no-new-privileges",
        egress.security_opt == ["no-new-privileges:true"],
    );
    expect(
        &mut problems,
        "no host network mode",
        egress.network_mode.is_none(),
    );
    expect(
        &mut problems,
        "on egress-out alone",
        egress
            .networks
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            == ["egress-out"],
    );
    expect(&mut problems, "no published ports", egress.ports.is_empty());
    expect(
        &mut problems,
        "no depends_on",
        !egress.keys.contains("depends_on"),
    );
    // The one variable it may hold, passed through from the project with an
    // empty default (empty means every LAN tunnel is refused, so unset fails
    // closed); no address is ever a default.
    expect(
        &mut problems,
        "environment is STRATUM_EGRESS_HOST_ADDRESSES alone, passed through",
        environment_lines(overlay, "egress-jobs") == [HOST_ADDRESSES_LINE],
    );
    expect(
        &mut problems,
        "no privileged key",
        !egress.keys.contains("privileged"),
    );
    expect(
        &mut problems,
        "its own target in the Dockerfile",
        egress.target.as_deref() == Some("egress-jobs")
            && dockerfile.contains("AS egress-jobs")
            && dockerfile.contains("/usr/local/bin/stratum-egress-jobs"),
    );
    let mounts: Vec<(Kind, &str, &str, bool)> = egress
        .mounts
        .iter()
        .filter(|m| m.kind != Kind::Tmpfs)
        .map(|m| (m.kind, m.source.as_str(), m.target.as_str(), m.read_only))
        .collect();
    let want = [
        (
            Kind::Bind,
            "${STRATUM_EGRESS_BRIDGE}",
            "/run/egress-bridge",
            false,
        ),
        (Kind::Volume, "egress-run", "/run/egress", true),
    ];
    let mut got = mounts.clone();
    got.sort();
    let mut want_sorted = want.to_vec();
    want_sorted.sort();
    if got != want_sorted {
        problems.push(format!("egress-jobs mounts {mounts:?}, expected {want:?}"));
    }
    for bind in &egress.binds {
        if bind.create_host_path != Some(false) || !bind.long {
            problems.push(format!(
                "egress-jobs: the bridge bind {} is not the long form with create_host_path: false",
                bind.raw_source
            ));
        }
    }
    // The node gains egress-run and the one variable, and nothing else.
    match project.services.get("node") {
        Some(node) => {
            let keys: Vec<&str> = node.keys.iter().map(String::as_str).collect();
            if keys != ["environment", "volumes"] {
                problems.push(format!(
                    "overlay node keys {keys:?}, expected environment and volumes"
                ));
            }
            let node_mounts: Vec<(Kind, &str, &str, bool)> = node
                .mounts
                .iter()
                .map(|m| (m.kind, m.source.as_str(), m.target.as_str(), m.read_only))
                .collect();
            if node_mounts != [(Kind::Volume, "egress-run", "/run/egress", false)] {
                problems.push(format!("overlay node mounts {node_mounts:?}"));
            }
            if !overlay.contains("STRATUM_EGRESS_SOCKET_DIR: /run/egress") {
                problems.push("overlay node does not set STRATUM_EGRESS_SOCKET_DIR".to_owned());
            }
            if environment_lines(overlay, "node")
                != [
                    "STRATUM_EGRESS_SOCKET_DIR: /run/egress",
                    HOST_ADDRESSES_LINE,
                ]
            {
                problems.push(
                    "overlay node environment is not the socket directory and the host addresses"
                        .to_owned(),
                );
            }
        }
        None => problems.push("overlay has no node service".to_owned()),
    }
    problems
}

/// SJ112, SJ119: `deploy/tenant-compose.egress.yml` gives the runner one
/// environment variable and one mount, the egress bridge read-write at
/// `/run/egress-bridge` (long form, `create_host_path: false`): the runner
/// makes each lease's directory there, so the service cannot.
fn check_tenant_egress_overlay(overlay: &str) -> Vec<String> {
    let (project, mut problems) = match parse_project(overlay) {
        Ok(parsed) => parsed,
        Err(err) => return vec![err],
    };
    let services: Vec<&str> = project.services.keys().map(String::as_str).collect();
    if services != ["runner"] {
        problems.push(format!("overlay services {services:?}"));
    }
    if let Some(runner) = project.services.get("runner") {
        let keys: Vec<&str> = runner.keys.iter().map(String::as_str).collect();
        if keys != ["environment", "volumes"] {
            problems.push(format!(
                "overlay runner keys {keys:?}, expected [\"environment\", \"volumes\"]"
            ));
        }
        let mounts: Vec<(Kind, &str, &str, bool)> = runner
            .mounts
            .iter()
            .map(|m| (m.kind, m.source.as_str(), m.target.as_str(), m.read_only))
            .collect();
        let want = [(
            Kind::Bind,
            "${STRATUM_EGRESS_BRIDGE}",
            "/run/egress-bridge",
            false,
        )];
        if mounts != want {
            problems.push(format!("runner mounts {mounts:?}, expected {want:?}"));
        }
        for bind in &runner.binds {
            if bind.create_host_path != Some(false) || !bind.long {
                problems.push(format!(
                    "the runner's bridge bind {} is not the long form with create_host_path: false",
                    bind.raw_source
                ));
            }
        }
    }
    if !overlay.contains("STRATUM_EGRESS_BRIDGE: ${STRATUM_EGRESS_BRIDGE:?") {
        problems.push("the overlay does not require STRATUM_EGRESS_BRIDGE".to_owned());
    }
    problems
}

#[test]
fn sj112_the_egress_overlay_holds_nothing_but_its_network_two_directories_and_one_variable() {
    let problems = check_egress_overlay(
        &deploy_file("compose.egress.yml"),
        &deploy_file("compose.yml"),
        &deploy_file("Dockerfile"),
    );
    assert!(
        problems.is_empty(),
        "deploy/compose.egress.yml breaks the table:\n{}",
        problems.join("\n")
    );
    let problems = check_tenant_egress_overlay(&deploy_file("tenant-compose.egress.yml"));
    assert!(
        problems.is_empty(),
        "deploy/tenant-compose.egress.yml breaks the table:\n{}",
        problems.join("\n")
    );
}

/// SJ112: no other service mounts the egress bridge or `egress-run`, and the
/// base files are as they were: the overlay is the only place egress is
/// wired.
#[test]
fn sj112_the_base_files_know_nothing_of_the_egress_bridge() {
    for name in ["compose.yml", "tenant-compose.yml"] {
        let text = deploy_file(name);
        for word in [
            "egress-run",
            "egress-out",
            "STRATUM_EGRESS_BRIDGE",
            "egress-jobs",
        ] {
            assert!(!text.contains(word), "{name} names {word}");
        }
    }
}

/// SJ112: the check can fail. Each change is applied to the real overlay and
/// must be refused.
#[test]
fn sj112_check_refuses_an_egress_service_that_holds_more() {
    let overlay = deploy_file("compose.egress.yml");
    let compose = deploy_file("compose.yml");
    let dockerfile = deploy_file("Dockerfile");
    let refused = |from: &str, to: &str, needle: &str| {
        assert!(overlay.contains(from), "the overlay has {from:?}");
        let problems = check_egress_overlay(&overlay.replacen(from, to, 1), &compose, &dockerfile);
        assert_refused(&problems, needle);
    };
    refused(
        "      - egress-run:/run/egress:ro",
        "      - egress-run:/run/egress:ro\n      - proxy-run:/run/proxy:ro",
        "egress-jobs mounts",
    );
    // The host-addresses variable is passed through, never defaulted to an
    // address, and no other variable joins it.
    refused(
        "      STRATUM_EGRESS_HOST_ADDRESSES: ${STRATUM_EGRESS_HOST_ADDRESSES:-}\n    command:",
        "      STRATUM_EGRESS_HOST_ADDRESSES: ${STRATUM_EGRESS_HOST_ADDRESSES:-192.0.2.1/32}\n    command:",
        "environment is STRATUM_EGRESS_HOST_ADDRESSES alone",
    );
    refused(
        "      STRATUM_EGRESS_HOST_ADDRESSES: ${STRATUM_EGRESS_HOST_ADDRESSES:-}\n    command:",
        "      STRATUM_EGRESS_HOST_ADDRESSES: ${STRATUM_EGRESS_HOST_ADDRESSES:-}\n      EXTRA: x\n    command:",
        "environment is STRATUM_EGRESS_HOST_ADDRESSES alone",
    );
    refused(
        "      - egress-run:/run/egress:ro",
        "      - egress-run:/run/egress",
        "egress-jobs mounts",
    );
    refused(
        "    networks:\n      - egress-out",
        "    networks:\n      - egress-out\n      - node-pod",
        "on egress-out alone",
    );
    refused(
        "    user: \"65532:65532\"",
        "    user: \"0:0\"",
        "user 65532:65532",
    );
    refused("    read_only: true", "    read_only: false", "read_only");
    refused(
        "        create_host_path: false",
        "        create_host_path: true",
        "create_host_path",
    );
    refused(
        "networks:\n  egress-out:",
        "networks:\n  egress-out:\n    internal: true",
        "internal",
    );
    refused(
        "      STRATUM_EGRESS_SOCKET_DIR: /run/egress",
        "      STRATUM_OTHER: x",
        "STRATUM_EGRESS_SOCKET_DIR",
    );
}

// ------------------------------------- named volumes and their image directories

/// A new named volume takes its owner and mode from the directory the image
/// has at the mount path. For every named-volume mount of a service that runs
/// as a non-root `user:`, in `compose` or in an overlay (which inherits `user:`
/// and `build.target` from the base file's service of the same name), the
/// service's Dockerfile stage must copy a `/vol/...` directory to that path
/// owned by that user, and the `workspace` stage must create that directory
/// with `install -d -o <uid>`. Without it the volume is root-owned and a
/// non-root process cannot write it (the alpha.18 `egress-run` volume).
/// Services in the node project's files that this check does not read, each
/// with its reason: an image this repository does not build.
const IMAGE_NOT_BUILT_HERE: &[(&str, &str, &str)] = &[(
    "compose.memory.yml",
    "ruvector-postgres",
    "a third-party image; its own volume handling is the vendor's",
)];

/// Services that run as root, each with its reason. None ship in the node
/// project's files.
const ROOT_SERVICES: &[(&str, &str, &str)] = &[];

#[expect(
    clippy::too_many_lines,
    reason = "one pass over every service and mount: each check adds a rule to the same loop"
)]
fn volume_mount_points_missing(
    compose: &str,
    overlays: &[(&str, &str)],
    dockerfile: &str,
) -> Vec<String> {
    let (base, _) = match parse_project(compose) {
        Ok(parsed) => parsed,
        Err(err) => return vec![format!("compose.yml: {err}")],
    };
    let stages = dockerfile_stages(dockerfile);
    let mut problems = Vec::new();
    let mut files = vec![("compose.yml", compose)];
    files.extend_from_slice(overlays);
    for (file, text) in files {
        let project = match parse_project(text) {
            Ok((project, _)) => project,
            Err(err) => return vec![format!("{file}: {err}")],
        };
        for (name, svc) in &project.services {
            let inherited = base.services.get(name);
            let user = svc
                .user
                .clone()
                .or_else(|| inherited.and_then(|b| b.user.clone()));
            let target = svc
                .target
                .clone()
                .or_else(|| inherited.and_then(|b| b.target.clone()));
            // A service is skipped only on this list, with its reason; any
            // other service without a build target or without a `user:` is a
            // problem, so a new service cannot go unchecked by default.
            let (Some(user), Some(target)) = (user, target) else {
                let reason = IMAGE_NOT_BUILT_HERE
                    .iter()
                    .find(|(f, n, _)| f == &file && n == name)
                    .map(|(_, _, reason)| *reason);
                if reason.is_none() {
                    problems.push(format!(
                        "{file}: {name} has no build target or no `user:` and is not on the allowlist"
                    ));
                }
                continue;
            };
            let uid = user.split(':').next().unwrap_or_default();
            if uid.is_empty() {
                problems.push(format!("{file}: {name} has an empty user"));
                continue;
            }
            if uid == "0" || uid == "root" {
                if !ROOT_SERVICES
                    .iter()
                    .any(|(f, n, _)| f == &file && n == name)
                {
                    problems.push(format!(
                        "{file}: {name} runs as root and is not on the allowlist"
                    ));
                }
                continue;
            }
            for mount in svc.mounts.iter().filter(|m| m.kind == Kind::Volume) {
                let at = format!(
                    "{file}: {name} mounts volume {} at {}",
                    mount.source, mount.target
                );
                let copied = stages.get(&target).into_iter().flatten().find_map(|line| {
                    let words: Vec<&str> = line.split_whitespace().collect();
                    let is_copy = words
                        .first()
                        .is_some_and(|w| w.eq_ignore_ascii_case("COPY"));
                    let owned = words.contains(&format!("--chown={user}").as_str());
                    let to = words.last().map(|w| w.trim_end_matches('/'));
                    let from = words.get(words.len().wrapping_sub(2)).copied();
                    (is_copy
                        && owned
                        && words.contains(&"--from=workspace")
                        && to == Some(mount.target.trim_end_matches('/')))
                    .then(|| {
                        (
                            from.unwrap_or_default().to_owned(),
                            words.contains(&"--chmod=0700"),
                        )
                    })
                });
                let Some((source, chmod_0700)) = copied else {
                    problems.push(format!(
                        "{at}: the {target} stage has no `COPY --from=workspace --chown={user} /vol/... {}`",
                        mount.target
                    ));
                    continue;
                };
                // A `COPY` of a directory creates the destination with the
                // default mode (0755), whatever the source's mode, so the
                // flag is what makes the mount point 0700 in the image.
                if !chmod_0700 {
                    problems.push(format!(
                        "{at}: the {target} stage copies {source} without `--chmod=0700`, so the mount point is mode 0755, not 0700"
                    ));
                }
                let created = stages.get("workspace").into_iter().flatten().any(|line| {
                    let words: Vec<&str> = line.split_whitespace().collect();
                    words.windows(2).any(|w| w == ["-o", uid])
                        && words.contains(&"install")
                        && words.contains(&source.as_str())
                });
                if !created {
                    problems.push(format!(
                        "{at}: the workspace stage does not `install -d -o {uid}` {source}"
                    ));
                }
            }
        }
    }
    problems
}

/// Every named volume of every shipped node-project file has its mount point
/// in the image of each service that mounts it, owned by that service's user.
#[test]
fn every_named_volume_of_a_non_root_service_has_its_mount_point_in_the_image() {
    // Every `compose.*.yml` beside compose.yml, so a new overlay is read.
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../deploy");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .expect("read deploy/")
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.starts_with("compose.") && name.ends_with("yml"))
        .filter(|name| name != "compose.yml")
        .collect();
    names.sort();
    assert!(names.len() >= 3, "overlays found: {names:?}");
    let texts: Vec<String> = names.iter().map(|name| deploy_file(name)).collect();
    let overlays: Vec<(&str, &str)> = names
        .iter()
        .map(String::as_str)
        .zip(texts.iter().map(String::as_str))
        .collect();
    let problems = volume_mount_points_missing(
        &deploy_file("compose.yml"),
        &overlays,
        &deploy_file("Dockerfile"),
    );
    assert!(
        problems.is_empty(),
        "a named volume would start root-owned:\n{}",
        problems.join("\n")
    );
}

/// The check sees the alpha.18 fault and each way to repeat it.
#[test]
fn volume_mount_point_check_refuses_a_missing_or_wrongly_owned_directory() {
    let compose = deploy_file("compose.yml");
    let egress = deploy_file("compose.egress.yml");
    let dockerfile = deploy_file("Dockerfile");
    let run = |dockerfile: &str| {
        volume_mount_points_missing(&compose, &[("compose.egress.yml", &egress)], dockerfile)
    };
    let clean = run(&dockerfile);
    assert!(clean.is_empty(), "{clean:?}");
    let copy =
        "COPY --from=workspace --chown=65532:65532 --chmod=0700 /vol/egress-run /run/egress\n";
    assert_eq!(dockerfile.matches(copy).count(), 2, "node and egress-jobs");
    // Gone from both stages; from the node stage alone (the alpha.18 fault,
    // where the overlay's `node` takes its `user:` and target from
    // compose.yml); from the egress-jobs stage alone; or owned by root.
    let both = run(&dockerfile.replace(copy, ""));
    assert_refused(&both, "node mounts volume egress-run at /run/egress");
    assert_refused(&both, "egress-jobs mounts volume egress-run at /run/egress");
    // The egress-jobs stage precedes the node stage: the last copy is the node's.
    let at = dockerfile.rfind(copy).expect("the node's copy");
    let mut node_only = dockerfile.clone();
    node_only.replace_range(at..at + copy.len(), "");
    let problems = run(&node_only);
    assert_refused(&problems, "node mounts volume egress-run at /run/egress");
    assert!(
        !problems.iter().any(|p| p.contains("egress-jobs mounts")),
        "{problems:?}"
    );
    let problems = run(&dockerfile.replacen(copy, "", 1));
    assert_refused(
        &problems,
        "egress-jobs mounts volume egress-run at /run/egress",
    );
    assert!(
        !problems.iter().any(|p| p.contains("node mounts")),
        "{problems:?}"
    );
    assert_refused(
        &run(&dockerfile.replace(
            copy,
            "COPY --from=workspace --chmod=0700 /vol/egress-run /run/egress\n",
        )),
        "--chown=65532:65532",
    );
    // Owned by the right user but left at the default mode: refused, in the
    // stage that lacks the flag and in no other.
    let unmoded = "COPY --from=workspace --chown=65532:65532 /vol/egress-run /run/egress\n";
    let problems = run(&dockerfile.replacen(copy, unmoded, 1));
    assert_refused(
        &problems,
        "egress-jobs mounts volume egress-run at /run/egress: the egress-jobs stage copies /vol/egress-run without `--chmod=0700`",
    );
    assert!(
        !problems.iter().any(|p| p.contains("node mounts")),
        "{problems:?}"
    );
    // The same for every mount point of every stage: stripping the flag from
    // the whole file is refused once for each mounting service.
    let stripped = dockerfile.replace(" --chmod=0700", "");
    let problems = run(&stripped);
    assert!(
        problems.iter().all(|p| p.contains("--chmod=0700")),
        "{problems:?}"
    );
    assert_refused(&problems, "node mounts volume state at /var/lib/stratum");
    // Copied, but the workspace stage does not make it.
    assert_refused(
        &run(&dockerfile.replace(" /vol/egress-run\n", "\n")),
        "does not `install -d -o 65532`",
    );
}

/// A service that has a build target but no `user:`, or that runs as root, or
/// that is new and unlisted, is a problem, not a skip.
#[test]
fn volume_mount_point_check_does_not_skip_a_service_silently() {
    let compose = deploy_file("compose.yml");
    let dockerfile = deploy_file("Dockerfile");
    let overlay = "services:\n  fresh:\n    image: example/fresh:1\n    volumes:\n      - data:/data\nvolumes:\n  data:\n";
    let problems =
        volume_mount_points_missing(&compose, &[("compose.fresh.yml", overlay)], &dockerfile);
    assert_refused(&problems, "fresh has no build target or no `user:`");
    let rooted = "services:\n  fresh:\n    user: \"0:0\"\n    build:\n      target: node\n    volumes:\n      - data:/data\nvolumes:\n  data:\n";
    let problems =
        volume_mount_points_missing(&compose, &[("compose.fresh.yml", rooted)], &dockerfile);
    assert_refused(&problems, "fresh runs as root and is not on the allowlist");
}
