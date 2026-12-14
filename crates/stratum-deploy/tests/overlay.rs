//! GD20: the pods-only overlay `deploy/compose.pods-only.yml`, read as YAML
//! next to the real `deploy/compose.yml` it layers on. This models what
//! Compose does with the overlay's `!override` tags by reading both files; it
//! never ran Docker Compose, and Compose's own resolution of the pair is
//! checked in CI by `deploy/host/tests/stratum-instance-test.sh`.
//!
//! The parser drops a local tag and keeps the value, which would read an
//! `!override` list as an appended one and pass for the wrong reason, so
//! every replaced key is also checked, as text, to carry its tag.

use std::collections::BTreeSet;
use std::path::PathBuf;

use stratum_deploy::exec::Executor as _;
use stratum_deploy::images::node_images;
use stratum_deploy::preflight::Profile;
use stratum_deploy::testing::FakeHost;
use yaml_rust2::{Yaml, YamlLoader};

fn deploy_file(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../deploy")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read deploy/{name}: {err}"))
}

fn load(text: &str) -> Yaml {
    YamlLoader::load_from_str(text)
        .expect("valid YAML")
        .into_iter()
        .next()
        .expect("one document")
}

fn strings(node: &Yaml) -> Vec<String> {
    node.as_vec()
        .unwrap_or_else(|| panic!("a list, got {node:?}"))
        .iter()
        .map(|y| y.as_str().expect("a string").to_owned())
        .collect()
}

fn keys(node: &Yaml) -> BTreeSet<String> {
    node.as_hash()
        .unwrap_or_else(|| panic!("a mapping, got {node:?}"))
        .keys()
        .map(|k| k.as_str().expect("a string key").to_owned())
        .collect()
}

fn without(list: &[String], drop: &[&str]) -> Vec<String> {
    list.iter()
        .filter(|w| !drop.contains(&w.as_str()))
        .cloned()
        .collect()
}

#[test]
fn gd20_the_overlay_replaces_lists_with_the_tag_and_changes_nothing_else() {
    let text = deploy_file("compose.pods-only.yml");
    let overlay = load(&text);
    // The tag cannot be read from the parsed tree: check the text.
    let tagged: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#') && l.contains("!override"))
        .collect();
    assert_eq!(
        tagged,
        [
            "command: !override",
            "volumes: !override",
            "command: !override",
            "networks: !override"
        ],
        "node.command, node.volumes, gate.command and gate.networks, and no other key"
    );
    // Only these keys of only these three services.
    assert_eq!(keys(&overlay), BTreeSet::from(["services".to_owned()]));
    let services = &overlay["services"];
    assert_eq!(
        keys(services),
        BTreeSet::from(["gate".to_owned(), "node".to_owned(), "proxy".to_owned()])
    );
    assert_eq!(
        keys(&services["node"]),
        BTreeSet::from(["command".to_owned(), "volumes".to_owned()])
    );
    assert_eq!(
        keys(&services["gate"]),
        BTreeSet::from(["command".to_owned(), "networks".to_owned()])
    );
    assert_eq!(
        keys(&services["proxy"]),
        BTreeSet::from(["profiles".to_owned()])
    );
}

#[test]
fn gd20_the_overlay_is_the_base_file_minus_the_work_plane() {
    let base = load(&deploy_file("compose.yml"));
    let overlay = load(&deploy_file("compose.pods-only.yml"));
    let (b, o) = (&base["services"], &overlay["services"]);

    // node: the same command without the two work flags, in the same order.
    let base_cmd = strings(&b["node"]["command"]);
    assert_eq!(
        strings(&o["node"]["command"]),
        without(
            &base_cmd,
            &[
                "--proxy-socket-dir",
                "/run/proxy",
                "--runner-socket",
                "/run/runner/runner.sock"
            ]
        ),
        "node.command"
    );
    assert!(base_cmd.contains(&"--runner-socket".to_owned()));

    // node: the same mounts without `proxy-run` and the runner bridge bind.
    let base_mounts: Vec<&Yaml> = b["node"]["volumes"]
        .as_vec()
        .expect("a list")
        .iter()
        .collect();
    let kept: Vec<String> = base_mounts
        .iter()
        .filter_map(|m| m.as_str())
        .filter(|m| !m.starts_with("proxy-run:"))
        .map(str::to_owned)
        .collect();
    assert_eq!(strings(&o["node"]["volumes"]), kept, "node.volumes");
    let long_forms: Vec<&str> = base_mounts
        .iter()
        .filter(|m| m.as_hash().is_some())
        .filter_map(|m| m["target"].as_str())
        .collect();
    assert_eq!(
        long_forms,
        ["/run/runner"],
        "the base's only long-form node mount is the runner bridge, which the overlay drops"
    );

    // gate: no proxy listener, and no proxy network.
    assert_eq!(
        strings(&o["gate"]["command"]),
        without(
            &strings(&b["gate"]["command"]),
            &["--proxy-listen", "gate-proxy-listener:7462"]
        ),
        "gate.command"
    );
    let base_nets = keys(&b["gate"]["networks"]);
    let overlay_nets = keys(&o["gate"]["networks"]);
    assert_eq!(
        base_nets
            .difference(&overlay_nets)
            .cloned()
            .collect::<Vec<_>>(),
        ["proxy-gate"],
        "gate.networks loses exactly the proxy network"
    );
    assert_eq!(
        o["gate"]["networks"]["gate-edge"], b["gate"]["networks"]["gate-edge"],
        "the member listener's alias on gate-edge is unchanged"
    );
    assert_eq!(
        o["gate"]["networks"]["gate-pod"],
        b["gate"]["networks"]["gate-pod"]
    );

    // proxy: behind a profile nothing activates; the base has none.
    assert!(b["proxy"]["profiles"].is_badvalue());
    assert_ne!(strings(&o["proxy"]["profiles"]), Vec::<String>::new());
}

/// The federation overlay carries a third copy of the node's command (a
/// list in an overlay replaces, it does not merge). It must stay the base
/// command plus the federation CA flag, so that the administrator listener's
/// `--listen` (issue 123) cannot drift from the base file's.
#[test]
fn the_federation_overlay_command_is_the_base_command_plus_the_ca_flag() {
    let base = load(&deploy_file("compose.yml"));
    let overlay = load(&deploy_file("compose.federation.yml"));
    let mut want = strings(&base["services"]["node"]["command"]);
    want.extend([
        "--federation-ca-file".to_owned(),
        "/run/federation/ca.pem".to_owned(),
    ]);
    assert_eq!(strings(&overlay["services"]["node"]["command"]), want);
    let listen = want.iter().position(|w| w == "--listen").expect("--listen");
    assert_eq!(want[listen + 1], "node-admin-listener:7460");
}

/// With the federation overlay the published port goes to the federation
/// network, so the administrator alias is on it and on no other network:
/// Compose merges `networks` by key, so the overlay replaces the mapping
/// (`!override`) rather than add to the base file's, which carries the alias
/// on node-edge. Exactly one network must carry the alias, whichever way
/// Docker answers a name that is on several.
#[test]
fn the_federation_overlay_moves_the_admin_alias_to_the_federation_network() {
    let text = deploy_file("compose.federation.yml");
    let tagged: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#') && l.contains("!override"))
        .collect();
    assert_eq!(
        tagged,
        ["networks: !override"],
        "node.networks, and no other key"
    );
    let base = load(&deploy_file("compose.yml"));
    let overlay = load(&text);
    let (b, o) = (
        &base["services"]["node"]["networks"],
        &overlay["services"]["node"]["networks"],
    );
    assert_eq!(
        keys(b),
        BTreeSet::from(["node-edge".to_owned(), "node-pod".to_owned()])
    );
    assert_eq!(strings(&b["node-edge"]["aliases"]), ["node-admin-listener"]);
    assert_eq!(
        keys(o),
        BTreeSet::from([
            "federation".to_owned(),
            "node-edge".to_owned(),
            "node-pod".to_owned()
        ])
    );
    assert_eq!(
        strings(&o["federation"]["aliases"]),
        ["node-admin-listener"]
    );
    for other in ["node-edge", "node-pod"] {
        assert!(o[other]["aliases"].is_badvalue(), "no alias on {other}");
    }
}

/// The repositories of the services a project starts by default: those with
/// no `profiles`, after the overlay (if any) puts the proxy behind one.
fn default_images(profile: Profile) -> BTreeSet<String> {
    let base = load(&deploy_file("compose.yml"));
    let overlay = load(&deploy_file("compose.pods-only.yml"));
    let mut out = BTreeSet::new();
    for (name, svc) in base["services"].as_hash().expect("services") {
        let name = name.as_str().expect("name");
        let profiled = !svc["profiles"].is_badvalue()
            || (profile == Profile::PodsOnly
                && !overlay["services"][name]["profiles"].is_badvalue());
        if !profiled {
            let image = svc["image"].as_str().expect("an image");
            out.insert(image.rsplit_once(':').expect("a tag").0.to_owned());
        }
    }
    out
}

#[test]
fn gd20_the_images_the_flow_expects_are_the_ones_the_files_resolve_to() {
    let want = |p| -> BTreeSet<String> { node_images(p).iter().map(|s| (*s).to_owned()).collect() };
    assert_eq!(default_images(Profile::Full), want(Profile::Full));
    assert_eq!(default_images(Profile::PodsOnly), want(Profile::PodsOnly));
}

/// The fake host's answer to `config --images` must be what the files give:
/// that is how the fake's reading of the compose files is kept honest.
#[test]
fn gd20_the_fake_hosts_compose_answers_what_the_files_resolve_to() {
    let tmp = tempfile::tempdir().unwrap();
    for (pods, expected) in [
        (false, default_images(Profile::Full)),
        (true, default_images(Profile::PodsOnly)),
    ] {
        let host = FakeHost::healthy();
        // Compose runs as the node account, which must exist.
        host.with(|w| {
            w.accounts.insert(
                "stratum-node".into(),
                stratum_deploy::testing::clean_account(900),
            );
        });
        if pods {
            host.with(|w| {
                let text = stratum_deploy::testing::pods_only_instance_text_in(
                    &tmp.path().join("state").to_string_lossy(),
                    &tmp.path().join("release").to_string_lossy(),
                );
                w.texts
                    .insert("/etc/stratum/instances/forum.env".into(), text);
            });
        }
        let mut exec = host.clone();
        let out = exec
            .run(&stratum_deploy::exec::Command::reading(
                "/x/deploy/host/stratum-instance",
                &["forum", "node", "config", "--images"],
            ))
            .unwrap();
        let got: BTreeSet<String> = out
            .stdout
            .lines()
            .map(|l| l.rsplit_once(':').expect("a tag").0.to_owned())
            .collect();
        assert_eq!(got, expected, "pods-only {pods}");
    }
}
