//! E3b.33, with E3b.4's process identity: `deploy/compose.yml` read as YAML
//! and checked against the Step 3b-1 table of services, networks, mounts and
//! process identity, and `deploy/Dockerfile` read for the volumes each image
//! declares.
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
use std::path::PathBuf;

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
                source: source.clone(),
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
                source: entry["source"].as_str().unwrap_or_default().to_owned(),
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
    ports: Vec<String>,
    profiles: Vec<String>,
    entrypoint: Vec<String>,
    command: Vec<String>,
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

/// The Step 3b-1 table (contract: Processes and networks; the Compose list
/// under E3b.33; README "Volumes").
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
        ],
        binds: &[],
    },
    Expected {
        name: "signer",
        profile: None,
        target: "signer",
        net: Net::None,
        volumes: &[
            ("keys", "/keys", false),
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
        binds: &[(
            "${STRATUM_RESTORE_INPUT:-./restore-input}",
            "/restore",
            true,
        )],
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

    // Volumes: the seven named volumes of the project, none external or
    // backed by a driver option (which could bind a host path).
    let volume_names: BTreeSet<&str> = project.volumes.keys().map(String::as_str).collect();
    let expected_volumes: BTreeSet<&str> = [
        "state",
        "run",
        "control",
        "pods",
        "keys",
        "signer-admin",
        "signer-app",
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
    // mounts keys and signer-app; only the controller (read-only) and the
    // signer mount signer-admin; proxy-gate joins the gate alone in 3b-1.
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
    if mounters("signer-app") != [("signer", false)] {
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
    let on_proxy_gate: Vec<&str> = project
        .services
        .iter()
        .filter(|(_, svc)| svc.networks.contains("proxy-gate"))
        .map(|(name, _)| name.as_str())
        .collect();
    if on_proxy_gate != ["gate"] {
        problems.push(format!("proxy-gate joins {on_proxy_gate:?}"));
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
    // These are the only two aliases in the project.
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
        ]
    {
        problems.push(format!("network aliases {all_aliases:?}"));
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

/// E3b.33: the real `deploy/compose.yml` and `deploy/Dockerfile` meet the
/// table, with no violation.
#[test]
fn e3b_33_compose_networks_mounts_and_identity_match_contract() {
    let problems = check(&deploy_file("compose.yml"), &deploy_file("Dockerfile"));
    assert!(
        problems.is_empty(),
        "deploy/compose.yml breaks the Step 3b-1 table:\n{}",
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
        "      - pods:/var/lib/stratum-pods:ro\n    networks:\n      - node-pod",
        "      - pods:/var/lib/stratum-pods:ro\n      - type: volume\n        source: keys\n        target: /keys\n    networks:\n      - node-pod",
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
        "      target: signer\n    image: stratum-signer:0.1.0-alpha.3\n    restart: unless-stopped\n    network_mode: none",
        "      target: node\n    image: stratum-node:0.1.0-alpha.3\n    restart: unless-stopped\n    network_mode: none",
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
    assert_refused(&problems, "network aliases []");
    assert!(
        !problems.iter().any(|p| p.contains("gate: network_mode")),
        "the list form names the same three networks: {problems:?}"
    );
}

/// A proxy listener bound on every interface (`0.0.0.0`) is refused.
#[test]
fn e3b_33_check_refuses_proxy_listener_on_every_interface() {
    let problems = violations_after(
        "      - gate-proxy-listener:7462\n",
        "      - 0.0.0.0:7462\n",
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
