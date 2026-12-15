//! The resolved node project, read as data: what Compose made of
//! `deploy/compose.yml` and every overlay the instance names, for the
//! pods-only profile (GD20).
//!
//! The image names alone cannot show that the work plane is gone. The proxy
//! leaves the project through a `profiles` key every Compose reads, while the
//! node's flags and mounts leave through `!override` tags that an old Compose
//! does not understand, and another overlay can put them back (the federation
//! overlay replaces the node's whole `command`; the egress overlay sets
//! `STRATUM_EGRESS_SOCKET_DIR` and adds a service on a network with a way
//! out). So S5 asks Compose for the resolved configuration as JSON, as the
//! node account, and refuses the profile when any piece of the work plane is
//! in it. The JSON is parsed with serde, never searched as text.

use std::collections::BTreeMap;

use serde::Deserialize;

/// The flags that start the node's work side. Either one makes the node
/// build a runner handle and bind a socket; the controller also refuses one
/// without the other.
const WORK_FLAGS: [&str; 2] = ["--runner-socket", "--proxy-socket-dir"];
/// The controller reads this variable as a flag of its own, and it requires
/// both work flags, so a node that has it and not them does not start.
const EGRESS_VARIABLE: &str = "STRATUM_EGRESS_SOCKET_DIR";
const WORK_MOUNTS: [&str; 2] = ["/run/runner", "/run/proxy"];
/// The named volume the proxy's socket directory lives in.
const PROXY_VOLUME: &str = "proxy-run";
const PROXY_LISTEN_FLAG: &str = "--proxy-listen";
const PROXY_NETWORK: &str = "proxy-gate";
/// Services that are the work plane or hang off it.
const WORK_SERVICES: [&str; 2] = ["proxy", "egress-jobs"];

#[derive(Debug, Default, Deserialize)]
struct Config {
    #[serde(default)]
    services: BTreeMap<String, Service>,
}

#[derive(Debug, Default, Deserialize)]
struct Service {
    /// A list. Were Compose ever to give a string, the parse fails, which is
    /// a refusal and so the safe side; left as it is on purpose.
    #[serde(default)]
    command: Option<Vec<String>>,
    /// The same flags can be carried by the entrypoint.
    #[serde(default)]
    entrypoint: Option<Vec<String>>,
    #[serde(default)]
    volumes: Option<Vec<Mount>>,
    #[serde(default)]
    environment: Option<BTreeMap<String, serde_json::Value>>,
    #[serde(default)]
    networks: Option<serde_json::Value>,
}

#[derive(Debug, Default, Deserialize)]
struct Mount {
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    target: Option<String>,
}

impl Service {
    /// Whether `flag` is among the arguments of the command or the entrypoint,
    /// as `flag` or as `flag=value`.
    fn has_flag(&self, flag: &str) -> bool {
        let with_value = format!("{flag}=");
        [&self.command, &self.entrypoint]
            .into_iter()
            .flatten()
            .flatten()
            .any(|a| a == flag || a.starts_with(&with_value))
    }

    fn mounts(&self) -> &[Mount] {
        self.volumes.as_deref().unwrap_or(&[])
    }

    /// The names of the networks the service is on, whether the file gave a
    /// list or a mapping.
    fn network_names(&self) -> Vec<String> {
        match &self.networks {
            Some(serde_json::Value::Object(map)) => map.keys().cloned().collect(),
            Some(serde_json::Value::Array(list)) => list
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        }
    }
}

/// Checks the output of `docker compose config --format json` for the node
/// project against the pods-only profile: nothing of the work plane may be in
/// it.
///
/// # Errors
/// What was found, one line each, or that the output is not a Compose
/// configuration (which is also a refusal: nothing was proved).
pub fn verify_pods_only(json: &str) -> Result<(), Vec<String>> {
    let config: Config = serde_json::from_str(json).map_err(|err| {
        vec![format!(
            "the resolved configuration is not JSON Compose wrote ({err})"
        )]
    })?;
    let mut found = Vec::new();
    if config.services.is_empty() {
        return Err(vec![
            "the resolved configuration holds no services".to_owned()
        ]);
    }
    for name in WORK_SERVICES {
        if config.services.contains_key(name) {
            found.push(format!("the service {name} is in the project"));
        }
    }
    if let Some(node) = config.services.get("node") {
        for flag in WORK_FLAGS {
            if node.has_flag(flag) {
                found.push(format!("the node's command or entrypoint has {flag}"));
            }
        }
        if node
            .environment
            .as_ref()
            .is_some_and(|env| env.contains_key(EGRESS_VARIABLE))
        {
            found.push(format!("the node's environment sets {EGRESS_VARIABLE}"));
        }
        for mount in node.mounts() {
            let target = mount.target.as_deref().unwrap_or("");
            if WORK_MOUNTS.contains(&target) || mount.source.as_deref() == Some(PROXY_VOLUME) {
                found.push(format!(
                    "the node mounts {} at {target}",
                    mount.source.as_deref().unwrap_or("(no source)")
                ));
            }
        }
    } else {
        found.push("the project has no node service".to_owned());
    }
    if let Some(gate) = config.services.get("gate") {
        if gate.has_flag(PROXY_LISTEN_FLAG) {
            found.push(format!(
                "the gate's command or entrypoint has {PROXY_LISTEN_FLAG}"
            ));
        }
        if gate.network_names().iter().any(|n| n == PROXY_NETWORK) {
            found.push(format!("the gate is on the {PROXY_NETWORK} network"));
        }
    } else {
        found.push("the project has no gate service".to_owned());
    }
    if found.is_empty() {
        Ok(())
    } else {
        Err(found)
    }
}

/// The address a service's `--listen` names, from `--listen VALUE` or
/// `--listen=VALUE`, in its command or entrypoint.
fn listen_value(service: &Service) -> Option<&str> {
    [&service.entrypoint, &service.command]
        .into_iter()
        .flatten()
        .find_map(|args| {
            args.iter().enumerate().find_map(|(i, arg)| {
                if arg == "--listen" {
                    args.get(i + 1).map(String::as_str)
                } else {
                    arg.strip_prefix("--listen=")
                }
            })
        })
}

/// The alias the release files bind the node's administrator listener to.
const ADMIN_ALIAS: &str = "node-admin-listener";

/// The network names of a service's `networks`, from either shape Compose
/// can give: a map keyed by network, or a list of names.
fn network_names(networks: Option<&serde_json::Value>) -> Vec<String> {
    match networks {
        Some(serde_json::Value::Object(map)) => map.keys().cloned().collect(),
        Some(serde_json::Value::Array(list)) => list
            .iter()
            .filter_map(|n| n.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

/// Checks that the node's administrator listener is bound through
/// `node-admin-listener`, and that exactly one network of the node carries
/// that alias, which no other service is attached to (the pod server above
/// all; the check follows the resolved attachments, not a network's name),
/// and which is `federation` when the node is on it (with the federation
/// overlay Docker forwards the published port there). It is an allowlist:
/// anything else is a problem, so an override that copies the node's
/// `command` with `--listen 0.0.0.0:7460`, one that drops `--listen`, a
/// different port, or an alias in the wrong place all say so, whichever way
/// Docker resolves a name on several networks.
///
/// The result is warnings, never a refusal: this tool builds and starts
/// nothing (`stratum-instance` is the one that refuses at start).
///
/// # Errors
/// The text is not a Compose configuration, or it has no `node` service: a
/// check that could not be made, which the caller reports instead of
/// skipping.
pub fn admin_listen_problems(json: &str) -> Result<Vec<String>, String> {
    let config: Config =
        serde_json::from_str(json).map_err(|e| format!("not a Compose configuration ({e})"))?;
    let node = config
        .services
        .get("node")
        .ok_or_else(|| "the configuration has no node service".to_owned())?;
    let want = format!("{ADMIN_ALIAS}:7460");
    let mut problems = Vec::new();
    match listen_value(node) {
        None if node.command.is_none() && node.entrypoint.is_none() => problems.push(
            "the node has no command, so it binds the image default, 0.0.0.0:7460 (every network of the node)"
                .to_owned(),
        ),
        None => problems.push(
            "the node command has no --listen, so it binds its configured address (loopback by default) and the administrator port will not answer"
                .to_owned(),
        ),
        Some(listen) if listen == want => {}
        Some(listen) => problems.push(match listen.parse::<std::net::SocketAddr>() {
            Ok(addr) if addr.ip().is_unspecified() => format!(
                "the node's --listen is {listen}, which binds every network of the node, including the one the pod server is on"
            ),
            _ => format!("the node's --listen is {listen}, not {want}"),
        }),
    }
    let node_networks = network_names(node.networks.as_ref());
    let carriers: Vec<&str> = node
        .networks
        .as_ref()
        .and_then(serde_json::Value::as_object)
        .map(|nets| {
            nets.iter()
                .filter(|(_, net)| {
                    net.get("aliases")
                        .and_then(serde_json::Value::as_array)
                        .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(ADMIN_ALIAS)))
                })
                .map(|(name, _)| name.as_str())
                .collect()
        })
        .unwrap_or_default();
    match carriers.as_slice() {
        [carrier] => {
            let sharers: Vec<&str> = config
                .services
                .iter()
                .filter(|(name, _)| name.as_str() != "node")
                .filter(|(_, svc)| {
                    network_names(svc.networks.as_ref())
                        .iter()
                        .any(|n| n == carrier)
                })
                .map(|(name, _)| name.as_str())
                .collect();
            if !sharers.is_empty() {
                problems.push(format!(
                    "the {ADMIN_ALIAS} alias is on network {carrier}, which is shared with {}",
                    sharers.join(", ")
                ));
            }
            if *carrier != "federation" && node_networks.iter().any(|n| n == "federation") {
                problems.push(format!(
                    "the {ADMIN_ALIAS} alias is on {carrier} but the node is on federation, where the published port goes with the federation overlay, so the administrator port will not answer on host loopback"
                ));
            }
        }
        many => problems.push(format!(
            "the {ADMIN_ALIAS} alias is on {} networks of the node ({}), not exactly one",
            many.len(),
            many.join(", ")
        )),
    }
    if !problems.is_empty() {
        problems.push(format!(
            "the release files bind {want} with the alias on the one network that carries the published port; a local override that copies the node command must keep that, and its networks must keep the alias"
        ));
    }
    Ok(problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLEAN: &str = r#"{"name":"stratum","services":{
        "node":{"command":["serve","--state-dir","/var/lib/stratum/state","--pod-upstream","pod:3000"],
                "volumes":[{"type":"volume","source":"state","target":"/var/lib/stratum"}],
                "environment":{"RUST_LOG":"info"}},
        "gate":{"command":["--listen","gate-member-listener:7461"],
                "networks":{"gate-pod":null,"gate-edge":{"aliases":["gate-member-listener"]}}},
        "signer":{},"pod":{}}}"#;

    fn found(json: &str) -> Vec<String> {
        verify_pods_only(json).unwrap_err()
    }

    #[test]
    fn a_project_without_the_work_plane_passes() {
        assert_eq!(verify_pods_only(CLEAN), Ok(()));
    }

    #[test]
    fn each_piece_of_the_work_plane_is_found() {
        let node = |command: &str, vols: &str, env: &str| {
            format!(
                r#"{{"services":{{"node":{{"command":{command},"volumes":{vols},"environment":{env}}},"gate":{{"command":["--listen","x"],"networks":{{"gate-pod":null}}}}}}}}"#
            )
        };
        let flags = found(&node(
            r#"["serve","--runner-socket","/run/runner/runner.sock","--proxy-socket-dir","/run/proxy"]"#,
            "[]",
            "{}",
        ));
        assert!(flags.iter().any(|f| f.contains("--runner-socket")));
        assert!(flags.iter().any(|f| f.contains("--proxy-socket-dir")));
        let mounts = found(&node(
            r#"["serve"]"#,
            r#"[{"type":"bind","source":"/x/bridge","target":"/run/runner"},{"type":"volume","source":"proxy-run","target":"/run/proxy"}]"#,
            "{}",
        ));
        assert_eq!(mounts.len(), 2, "{mounts:?}");
        let egress = found(&node(
            r#"["serve"]"#,
            "[]",
            r#"{"STRATUM_EGRESS_SOCKET_DIR":"/run/egress"}"#,
        ));
        assert!(
            egress[0].contains("STRATUM_EGRESS_SOCKET_DIR"),
            "{egress:?}"
        );
    }

    #[test]
    fn the_gate_and_the_extra_services_are_checked_too() {
        let json = r#"{"services":{"node":{"command":["serve"]},
            "gate":{"command":["--proxy-listen","gate-proxy-listener:7462"],"networks":{"proxy-gate":null,"gate-pod":null}},
            "proxy":{},"egress-jobs":{}}}"#;
        let got = found(json);
        for want in [
            "service proxy",
            "service egress-jobs",
            "--proxy-listen",
            "proxy-gate network",
        ] {
            assert!(got.iter().any(|f| f.contains(want)), "{want}: {got:?}");
        }
        // A list of networks is read as a list.
        let listed = r#"{"services":{"node":{},"gate":{"networks":["proxy-gate"]}}}"#;
        assert!(found(listed).iter().any(|f| f.contains("proxy-gate")));
    }

    #[test]
    fn a_flag_with_its_value_joined_by_an_equals_sign_is_found() {
        let json = r#"{"services":{"node":{"command":["serve","--runner-socket=/run/runner/runner.sock","--proxy-socket-dir=/run/proxy"]},
            "gate":{"command":["--proxy-listen=gate-proxy-listener:7462"]}}}"#;
        let got = found(json);
        for want in ["--runner-socket", "--proxy-socket-dir", "--proxy-listen"] {
            assert!(got.iter().any(|f| f.contains(want)), "{want}: {got:?}");
        }
        // A longer flag that merely starts the same is not the flag.
        let other = r#"{"services":{"node":{"command":["--runner-socket-extra"]},"gate":{}}}"#;
        assert_eq!(verify_pods_only(other), Ok(()));
    }

    #[test]
    fn the_entrypoint_is_read_like_the_command() {
        let json = r#"{"services":{"node":{"entrypoint":["stratumd","serve","--runner-socket","/r"],"command":null},
            "gate":{"entrypoint":["gate","--proxy-listen=x:1"]}}}"#;
        let got = found(json);
        assert!(
            got.iter()
                .any(|f| f.contains("node") && f.contains("--runner-socket")),
            "{got:?}"
        );
        assert!(
            got.iter()
                .any(|f| f.contains("gate") && f.contains("--proxy-listen")),
            "{got:?}"
        );
        // A string where a list is expected fails the parse, which is a refusal.
        let string = r#"{"services":{"node":{"command":"serve --runner-socket x"},"gate":{}}}"#;
        assert!(found(string)[0].contains("not JSON"));
    }

    #[test]
    fn the_federation_overlay_after_the_pods_only_one_brings_the_flags_back() {
        // What Compose resolves for pods-only then federation: the later
        // `command` replaces the earlier, and the mounts the first removed
        // stay gone, so the node would bind a socket under a missing mount.
        let json = r#"{"services":{"node":{"command":["serve","--proxy-socket-dir","/run/proxy","--runner-socket","/run/runner/runner.sock","--federation-ca-file","/run/federation/ca.pem"]},
            "gate":{"command":["--listen","x"]}}}"#;
        assert_eq!(found(json).len(), 2);
    }

    fn node_json(command: &str, networks: &str) -> String {
        format!(r#"{{"services":{{"node":{{"command":{command},"networks":{networks}}}}}}}"#)
    }

    const GOOD_COMMAND: &str =
        r#"["serve","--listen","node-admin-listener:7460","--bind-private-network"]"#;
    const GOOD_NETWORKS: &str =
        r#"{"node-edge":{"aliases":["node-admin-listener"]},"node-pod":null}"#;

    fn problems(command: &str, networks: &str) -> Vec<String> {
        admin_listen_problems(&node_json(command, networks)).expect("a configuration")
    }

    #[test]
    fn the_release_files_listener_is_not_warned_about() {
        assert_eq!(problems(GOOD_COMMAND, GOOD_NETWORKS), Vec::<String>::new());
        let joined = r#"["serve","--listen=node-admin-listener:7460"]"#;
        assert_eq!(problems(joined, GOOD_NETWORKS), Vec::<String>::new());
        // The federation overlay: the alias is on federation, not node-edge.
        let federation = r#"{"node-edge":null,"node-pod":null,"federation":{"aliases":["node-admin-listener"]}}"#;
        assert_eq!(problems(GOOD_COMMAND, federation), Vec::<String>::new());
    }

    #[test]
    fn every_way_to_bind_other_than_the_alias_is_warned_about() {
        for (what, command, want) in [
            (
                "0.0.0.0",
                r#"["serve","--listen","0.0.0.0:7460"]"#,
                "every network",
            ),
            (
                "[::]",
                r#"["serve","--listen","[::]:7460"]"#,
                "every network",
            ),
            (
                "long IPv6",
                r#"["serve","--listen=[0:0:0:0:0:0:0:0]:7460"]"#,
                "every network",
            ),
            (
                "other port",
                r#"["serve","--listen","node-admin-listener:9999"]"#,
                "not node-admin-listener:7460",
            ),
            (
                "a pod address",
                r#"["serve","--listen","192.0.2.9:7460"]"#,
                "not node-admin-listener:7460",
            ),
            (
                "no --listen",
                r#"["serve","--bind-private-network"]"#,
                "has no --listen",
            ),
        ] {
            let found = problems(command, GOOD_NETWORKS);
            assert!(found.iter().any(|p| p.contains(want)), "{what}: {found:?}");
            assert!(
                found.last().expect("remedy").contains("keep that"),
                "{what}"
            );
        }
    }

    fn with_services(node: &str, others: &str) -> String {
        format!(r#"{{"services":{{"node":{node}{others}}}}}"#)
    }

    #[test]
    fn the_alias_must_be_on_exactly_one_network_that_nothing_else_shares() {
        let node =
            |networks: &str| format!(r#"{{"command":{GOOD_COMMAND},"networks":{networks}}}"#);
        let pod = |networks: &str| format!(r#","pod":{{"networks":{networks}}}"#);
        let problems_of = |n: &str, o: &str| {
            admin_listen_problems(&with_services(&node(n), o)).expect("a configuration")
        };
        for (what, networks, others, want) in [
            (
                "two",
                r#"{"node-edge":{"aliases":["node-admin-listener"]},"federation":{"aliases":["node-admin-listener"]}}"#,
                pod(r#"{"node-pod":null}"#),
                "2 networks",
            ),
            (
                "none",
                r#"{"node-edge":null,"node-pod":null}"#,
                pod(r#"{"node-pod":null}"#),
                "0 networks",
            ),
            (
                "a list",
                r#"["node-edge","node-pod"]"#,
                pod(r#"{"node-pod":null}"#),
                "0 networks",
            ),
            (
                "the pod's network",
                r#"{"node-pod":{"aliases":["node-admin-listener"]},"node-edge":null}"#,
                pod(r#"{"node-pod":null}"#),
                "shared with pod",
            ),
            (
                "a differently named shared network",
                r#"{"custom":{"aliases":["node-admin-listener"]}}"#,
                pod(r#"["custom"]"#),
                "shared with pod",
            ),
            (
                "federation with the alias left on node-edge",
                r#"{"node-edge":{"aliases":["node-admin-listener"]},"federation":null,"node-pod":null}"#,
                pod(r#"{"node-pod":null}"#),
                "node is on federation",
            ),
        ] {
            let found = problems_of(networks, &others);
            assert!(found.iter().any(|p| p.contains(want)), "{what}: {found:?}");
        }
    }

    #[test]
    fn a_command_without_listen_and_no_command_are_told_apart() {
        let networks = r#"{"node-edge":{"aliases":["node-admin-listener"]}}"#;
        let none =
            admin_listen_problems(&with_services(&format!(r#"{{"networks":{networks}}}"#), ""))
                .expect("a configuration");
        assert!(
            none.iter()
                .any(|p| p.contains("no command, so it binds the image default")),
            "{none:?}"
        );
        let without = admin_listen_problems(&with_services(
            &format!(r#"{{"command":["serve"],"networks":{networks}}}"#),
            "",
        ))
        .expect("a configuration");
        assert!(
            without
                .iter()
                .any(|p| p.contains("has no --listen") && p.contains("will not answer")),
            "{without:?}"
        );
        assert!(
            !without.iter().any(|p| p.contains("image default")),
            "{without:?}"
        );
        // The flags can sit in the entrypoint.
        let entry = admin_listen_problems(&with_services(
            &format!(
                r#"{{"entrypoint":["stratumd","--listen","0.0.0.0:7460"],"networks":{networks}}}"#
            ),
            "",
        ))
        .expect("a configuration");
        assert!(
            entry.iter().any(|p| p.contains("every network")),
            "{entry:?}"
        );
    }

    #[test]
    fn a_check_that_cannot_be_made_is_an_error_not_silence() {
        assert!(admin_listen_problems("not json").is_err());
        assert!(admin_listen_problems(r#"{"services":{}}"#).is_err());
    }

    #[test]
    fn output_that_is_not_a_configuration_proves_nothing() {
        assert!(found("services:\n  node: {}\n")[0].contains("not JSON"));
        assert!(found("{}")[0].contains("no services"));
        assert!(found(r#"{"services":{"gate":{}}}"#)
            .iter()
            .any(|f| f.contains("no node service")));
    }
}
