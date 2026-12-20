//! E3b.13: the fixed profile, its normalised form, and the mounts.

use serde_json::json;
use stratum_work_wire::runner::{LABEL_NODE, LABEL_PROFILE};

use super::{node, request, BRIDGE, CANARY};
use crate::profile::{build_spec, expected, normalise, JOB_USER, LEASE_DIR_TARGET};

fn spec() -> crate::backend::ContainerSpec {
    build_spec(&node(), BRIDGE, &request(super::did(2), super::lease(0xab)))
}

/// An inspect answer as Docker gives it for a container made from `spec()`.
fn docker_inspect() -> serde_json::Value {
    let spec = spec();
    json!([{
        "Id": "f".repeat(64),
        "Name": format!("/{}", spec.name),
        "Image": spec.image.as_str(),
        "ResolvConfPath": "/data/containers/x/resolv.conf",
        "HostnamePath": "/data/containers/x/hostname",
        "HostsPath": "/data/containers/x/hosts",
        "Config": {
            "User": "65532:65532",
            "Env": [format!("STRATUM_LEASE_SECRET={CANARY}"), "PATH=/usr/bin"],
            "Image": spec.image.as_str(),
            "Labels": spec.labels,
        },
        "Mounts": [{
            "Type": "bind",
            "Source": format!("{BRIDGE}/{}", "ab".repeat(16)),
            "Destination": "/run/stratum",
            "Mode": "",
            "RW": false,
            "Propagation": "rprivate"
        }],
        "HostConfig": {
            "Binds": null,
            "StorageOpt": null,
            "LogConfig": {"Type": "none", "Config": {}},
            "NetworkMode": "none",
            "RestartPolicy": {"Name": "no", "MaximumRetryCount": 0},
            "CapAdd": null,
            "CapDrop": ["ALL"],
            "CgroupnsMode": "private",
            "IpcMode": "private",
            "PidMode": "",
            "Privileged": false,
            "ReadonlyRootfs": true,
            "SecurityOpt": ["no-new-privileges"],
            "Tmpfs": {"/tmp": "size=67108864,noexec,nosuid,nodev"},
            "Memory": 536_870_912,
            "MemorySwap": 536_870_912,
            "NanoCpus": 1_000_000_000,
            "PidsLimit": 128,
            "Devices": [],
            "Mounts": [{
                "Type": "bind",
                "Source": format!("{BRIDGE}/{}", "ab".repeat(16)),
                "Target": "/run/stratum",
                "ReadOnly": true
            }]
        }
    }])
}

#[test]
fn e3b_13_the_spec_is_the_fixed_profile() {
    let spec = spec();
    assert_eq!(spec.user, JOB_USER, "the image's user is overridden");
    assert!(spec.readonly_rootfs, "read-only root");
    assert_eq!(spec.cap_drop, vec!["ALL"], "every capability dropped");
    assert_eq!(
        spec.security_opt,
        vec!["no-new-privileges"],
        "no new privileges"
    );
    assert_eq!(spec.network_mode, "none", "no network");
    assert_eq!(spec.ipc_mode, "private", "private IPC");
    assert_eq!(spec.cgroupns_mode, "private", "private cgroup namespace");
    assert_eq!(spec.log_driver, "none", "logging off");
    assert_eq!(spec.restart_policy, "no", "no restart policy");
    assert_eq!(spec.memory_swap, spec.memory, "no swap");
    assert_eq!(spec.memory, 512 * 1024 * 1024, "memory from the request");
    assert_eq!(spec.nano_cpus, 1_000_000_000, "1 CPU");
    assert_eq!(spec.pids_limit, 128, "processes from the request");
    assert_eq!(
        spec.tmpfs.get("/tmp").map(String::as_str),
        Some("size=67108864,noexec,nosuid,nodev"),
        "scratch tmpfs"
    );
    assert_eq!(
        spec.labels.get(LABEL_NODE),
        Some(&node().to_string()),
        "node label"
    );
    assert_eq!(
        spec.labels.get(LABEL_PROFILE).map(String::as_str),
        Some("job/1"),
        "versioned"
    );
    assert_eq!(
        spec.labels.len(),
        6,
        "the six org.stratum labels: {:?}",
        spec.labels
    );
}

#[test]
fn e3b_13_the_only_host_sourced_mount_is_the_lease_directory_read_only() {
    let spec = spec();
    assert_eq!(spec.mounts.len(), 1, "one mount: {:?}", spec.mounts);
    let mount = &spec.mounts[0];
    assert_eq!(
        mount.source,
        format!("{BRIDGE}/{}", "ab".repeat(16)),
        "the lease's own directory, never the bridge root"
    );
    assert_eq!(mount.target, LEASE_DIR_TARGET, "at /run/stratum");
    assert!(mount.read_only, "read-only");
    let trailing = build_spec(
        &node(),
        &format!("{BRIDGE}/"),
        &request(super::did(2), super::lease(0xab)),
    );
    assert_eq!(
        trailing.mounts[0].source, mount.source,
        "a trailing slash changes nothing"
    );
}

#[test]
fn e3b_13_docker_inspect_normalises_to_the_expected_profile() {
    let found = normalise(&docker_inspect()).expect("normalises");
    let wanted = expected(&spec());
    assert_eq!(found.differences(&wanted), Vec::<&str>::new(), "{found:#?}");
    let generated: Vec<&str> = found
        .runtime_mounts
        .iter()
        .filter(|m| m.kind == "generated")
        .map(|m| m.target.as_str())
        .collect();
    assert_eq!(
        generated,
        vec!["/etc/hostname", "/etc/hosts", "/etc/resolv.conf"],
        "listed separately"
    );
}

/// A workspace spec made as the runner makes it, with the given sizing.
fn workspace_spec_with(sizing: &crate::profile::WorkspaceSizing) -> crate::backend::ContainerSpec {
    use crate::profile::{workspace_spec, WorkspaceSockets};
    use crate::validate::Ceilings;
    workspace_spec(
        &node(),
        &super::did(2),
        1,
        "slot0",
        "/srv/ws/slot0",
        &super::image(0xcd),
        &Ceilings::DEFAULT,
        &WorkspaceSockets::default(),
        sizing,
    )
}

/// An inspect document shaped as a real daemon returns it for a container
/// created from `created`'s create body: `HostConfig` echoed as sent, `null`
/// for a `Ulimits` that was not sent, and `daemon_ulimits` appended as a
/// daemon with `default-ulimits` would.
fn inspect_as_docker_returns_it(
    created: &crate::backend::ContainerSpec,
    daemon_ulimits: &[serde_json::Value],
) -> serde_json::Value {
    let body = serde_json::to_value(crate::docker::create_body(created)).expect("serialises");
    let mut host = body["HostConfig"].clone();
    let mut ulimits = host["Ulimits"].as_array().cloned().unwrap_or_default();
    ulimits.extend_from_slice(daemon_ulimits);
    host["Ulimits"] = if ulimits.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::Value::Array(ulimits)
    };
    serde_json::json!({
        "Image": created.image.as_str(),
        "Config": {"Image": created.image.as_str(), "Env": []},
        "HostConfig": host,
    })
}

/// The safety property of finding 8, through the real path: a worker made
/// from today's spec, read back as a daemon reports it, is not a difference;
/// each of `/tmp` size, home size and `nofile` changed alone is.
#[test]
fn a_worker_as_docker_reports_it_is_kept_and_each_changed_size_is_not() {
    use crate::profile::{normalise, WorkspaceSizing};
    use crate::workspaces::config_differences;
    let base = WorkspaceSizing::default();
    let with_nofile = WorkspaceSizing {
        nofile: Some(4096),
        ..base
    };
    let daemon_default =
        serde_json::json!({"Name": "nofile", "Soft": 1_048_576, "Hard": 1_048_576});
    let daemon_other = serde_json::json!({"Name": "nproc", "Soft": 64000, "Hard": 64000});

    for (what, sizing, extra) in [
        ("no nofile, none reported", base, vec![]),
        (
            "no nofile, daemon default nofile",
            base,
            vec![daemon_default],
        ),
        (
            "no nofile, daemon default nproc",
            base,
            vec![daemon_other.clone()],
        ),
        ("nofile set, echoed", with_nofile, vec![]),
        (
            "nofile set, other daemon default",
            with_nofile,
            vec![daemon_other],
        ),
    ] {
        let spec = workspace_spec_with(&sizing);
        let found = normalise(&inspect_as_docker_returns_it(&spec, &extra)).expect("normalises");
        assert_eq!(
            config_differences(&found, &spec),
            Vec::<&str>::new(),
            "{what}"
        );
    }

    // Created with `base`, the configuration now asks for something else.
    let created = workspace_spec_with(&base);
    let found = normalise(&inspect_as_docker_returns_it(&created, &[])).expect("normalises");
    for (what, sizing, member) in [
        (
            "tmp size",
            WorkspaceSizing {
                tmp_bytes: base.tmp_bytes / 2,
                ..base
            },
            "tmpfs",
        ),
        (
            "home size",
            WorkspaceSizing {
                home_bytes: base.home_bytes / 2,
                ..base
            },
            "tmpfs",
        ),
        ("nofile set", with_nofile, "nofile"),
    ] {
        let now = workspace_spec_with(&sizing);
        assert_eq!(config_differences(&found, &now), vec![member], "{what}");
    }
    // Created with a nofile, now another.
    let created = workspace_spec_with(&with_nofile);
    let found = normalise(&inspect_as_docker_returns_it(&created, &[])).expect("normalises");
    let now = workspace_spec_with(&WorkspaceSizing {
        nofile: Some(2048),
        ..base
    });
    assert_eq!(
        config_differences(&found, &now),
        vec!["nofile"],
        "nofile changed"
    );
}

/// The tmpfs option strings `0.1.0-alpha.22` sent for a workspace worker,
/// verbatim. Reuse compares what a live worker reports with what the spec
/// asks for now, so editing any of these strings makes every existing worker
/// look changed: every member's tmux session is recreated at the next
/// ensure. If this test fails, that is what the edit does.
#[test]
fn the_workspace_tmpfs_strings_of_alpha_22_are_unchanged() {
    use crate::profile::WorkspaceSizing;
    let spec = workspace_spec_with(&WorkspaceSizing::default());
    let expected = std::collections::BTreeMap::from([
        (
            "/tmp".to_owned(),
            "size=536870912,nosuid,nodev,uid=65532,gid=65532,mode=0700".to_owned(),
        ),
        (
            "/run/tmux".to_owned(),
            "size=16777216,noexec,nosuid,nodev,uid=65532,gid=65532,mode=0700".to_owned(),
        ),
        (
            "/home/stratum".to_owned(),
            "size=134217728,nosuid,nodev,uid=65532,gid=65532,mode=0700".to_owned(),
        ),
    ]);
    assert_eq!(spec.tmpfs, expected);
}

/// `HostConfig.Ulimits` as the daemon reports it: the `nofile` entry is read
/// whatever else is listed, and its absence reads as none.
#[test]
fn normalise_reads_the_nofile_ulimit_from_host_config() {
    let with = |ulimits: serde_json::Value| {
        normalise(&serde_json::json!({"HostConfig": {"Ulimits": ulimits}}))
            .expect("normalises")
            .nofile
    };
    assert_eq!(
        with(serde_json::json!([{"Name": "nofile", "Soft": 4096, "Hard": 4096}])),
        Some((4096, 4096))
    );
    assert_eq!(
        with(serde_json::json!([
            {"Name": "nproc", "Soft": 7, "Hard": 7},
            {"Name": "nofile", "Soft": 1024, "Hard": 2048}
        ])),
        Some((1024, 2048)),
        "another limit alongside it is ignored"
    );
    assert_eq!(with(serde_json::Value::Null), None);
    assert_eq!(with(serde_json::json!([])), None);
}

/// Tmpfs options compare as a set and sizes as bytes: a daemon that
/// reorders options or writes `1m` for 1048576 does not make a worker look
/// changed; another size does.
#[test]
fn tmpfs_comparison_ignores_option_order_and_size_spelling_only() {
    use crate::profile::tmpfs_differs;
    use std::collections::BTreeMap;
    let map = |s: &str| BTreeMap::from([("/tmp".to_owned(), s.to_owned())]);
    let wanted = map("size=1048576,nosuid,nodev,uid=65532,gid=65532,mode=0700");
    assert!(!tmpfs_differs(&wanted, &wanted));
    assert!(!tmpfs_differs(
        &map("mode=0700,gid=65532,uid=65532,nodev,nosuid,size=1m"),
        &wanted
    ));
    assert!(tmpfs_differs(
        &map("size=524288,nosuid,nodev,uid=65532,gid=65532,mode=0700"),
        &wanted
    ));
    assert!(tmpfs_differs(&BTreeMap::new(), &wanted));
}

#[test]
fn e3b_13_normalise_never_includes_the_environment() {
    let found = normalise(&docker_inspect()).expect("normalises");
    let text = serde_json::to_string(&found).expect("serialises");
    assert!(!text.contains(CANARY), "no secret in the profile");
    assert!(
        !text.contains("STRATUM_LEASE_SECRET"),
        "no environment at all"
    );
    assert!(!text.contains("PATH="), "no environment at all");
    assert!(!format!("{found:?}").contains(CANARY), "nor in Debug");
}

#[test]
fn e3b_13_each_profile_member_is_compared() {
    let wanted = expected(&spec());
    let cases: [(&str, &str, serde_json::Value); 16] = [
        ("user", "/0/Config/User", json!("0:0")),
        (
            "readonly_rootfs",
            "/0/HostConfig/ReadonlyRootfs",
            json!(false),
        ),
        ("cap_add", "/0/HostConfig/CapAdd", json!(["NET_ADMIN"])),
        ("security_opt", "/0/HostConfig/SecurityOpt", json!([])),
        ("privileged", "/0/HostConfig/Privileged", json!(true)),
        (
            "devices",
            "/0/HostConfig/Devices",
            json!([{"PathOnHost": "/dev/kvm", "PathInContainer": "/dev/kvm"}]),
        ),
        ("network_mode", "/0/HostConfig/NetworkMode", json!("bridge")),
        ("pid_mode", "/0/HostConfig/PidMode", json!("host")),
        ("ipc_mode", "/0/HostConfig/IpcMode", json!("host")),
        ("cgroupns_mode", "/0/HostConfig/CgroupnsMode", json!("host")),
        ("binds", "/0/HostConfig/Binds", json!(["/srv:/srv"])),
        (
            "storage_opt",
            "/0/HostConfig/StorageOpt",
            json!({"size": "1G"}),
        ),
        ("tmpfs", "/0/HostConfig/Tmpfs", json!({"/tmp": "size=1"})),
        ("memory_swap", "/0/HostConfig/MemorySwap", json!(-1)),
        (
            "log_driver",
            "/0/HostConfig/LogConfig/Type",
            json!("json-file"),
        ),
        (
            "restart_policy",
            "/0/HostConfig/RestartPolicy/Name",
            json!("always"),
        ),
    ];
    for (member, pointer, value) in cases {
        let mut inspect = docker_inspect();
        *inspect.pointer_mut(pointer).expect("the member exists") = value;
        let found = normalise(&inspect).expect("normalises");
        assert_eq!(
            found.differences(&wanted),
            vec![member],
            "changing {pointer}"
        );
    }
}

#[test]
fn e3b_13_an_unexpected_writable_or_host_sourced_mount_fails() {
    let wanted = expected(&spec());
    let mut inspect = docker_inspect();
    inspect[0]["Mounts"]
        .as_array_mut()
        .expect("mounts")
        .push(json!({"Type": "bind", "Source": "/var/run", "Destination": "/host", "RW": true}));
    let found = normalise(&inspect).expect("normalises");
    assert_eq!(
        found.differences(&wanted),
        vec!["effective_mounts"],
        "an extra mount fails"
    );

    let mut writable = docker_inspect();
    writable[0]["Mounts"][0]["RW"] = json!(true);
    let found = normalise(&writable).expect("normalises");
    assert_eq!(
        found.differences(&wanted),
        vec!["effective_mounts"],
        "a writable lease mount fails"
    );

    let mut scratch = docker_inspect();
    scratch[0]["Mounts"]
        .as_array_mut()
        .expect("mounts")
        .push(json!({"Type": "tmpfs", "Source": "", "Destination": "/tmp", "RW": true}));
    let found = normalise(&scratch).expect("normalises");
    assert!(
        found.differences(&wanted).is_empty(),
        "the scratch tmpfs is the runtime's"
    );
}

#[test]
fn e3b_13_normalise_refuses_anything_but_one_container() {
    assert!(normalise(&json!([])).is_err(), "no container");
    assert!(normalise(&json!([{}, {}])).is_err(), "two containers");
    assert!(normalise(&json!("text")).is_err(), "not an object");
}

#[test]
fn e3b_13_a_job_with_a_slot_normalises_to_the_expected_profile() {
    use stratum_node_core::WorkspaceMode;

    use crate::profile::mount_workspace;

    for (mode, read_only) in [(WorkspaceMode::Read, true), (WorkspaceMode::Write, false)] {
        let mut spec = spec();
        mount_workspace(&mut spec, "slot1", "/srv/stratum/workspaces/slot1", mode);
        // What Docker reports for it: the label, the requested mount in
        // `HostConfig.Mounts` and the made mount in the top-level `Mounts`.
        let mut inspect = docker_inspect();
        inspect[0]["Config"]["Labels"] = json!(spec.labels);
        inspect[0]["HostConfig"]["Mounts"]
            .as_array_mut()
            .expect("mounts")
            .push(json!({
                "Type": "bind",
                "Source": "/srv/stratum/workspaces/slot1",
                "Target": "/workspace",
                "ReadOnly": read_only
            }));
        inspect[0]["Mounts"]
            .as_array_mut()
            .expect("mounts")
            .push(json!({
                "Type": "bind",
                "Source": "/srv/stratum/workspaces/slot1",
                "Destination": "/workspace",
                "Mode": "",
                "RW": !read_only,
                "Propagation": "rprivate"
            }));
        let found = normalise(&inspect).expect("normalises");
        let want = expected(&spec);
        assert_eq!(
            found.differences(&want),
            Vec::<&str>::new(),
            "{mode:?}: a job with its slot matches its expected profile"
        );
        assert_eq!(
            found.effective_mounts.len(),
            2,
            "the lease directory and the slot"
        );
        // The same container against a profile without the slot, or with
        // the other mode, is another identity.
        assert_eq!(
            found.differences(&expected(&super::profile::spec())),
            vec!["mounts", "effective_mounts"],
            "{mode:?}: the slot is part of the identity"
        );
        let mut other = super::profile::spec();
        let other_mode = if read_only {
            WorkspaceMode::Write
        } else {
            WorkspaceMode::Read
        };
        mount_workspace(
            &mut other,
            "slot1",
            "/srv/stratum/workspaces/slot1",
            other_mode,
        );
        assert_eq!(
            found.differences(&expected(&other)),
            vec!["mounts", "effective_mounts"],
            "{mode:?}: and so is its mode"
        );
    }
}

/// A workspace worker built with no extras is the `workspace/1` worker of
/// before: the same mounts, sizes, no `/etc/hosts` entries, no ulimit. A
/// slimmer node that sets none of the new runner flags gets exactly this.
#[test]
fn a_workspace_with_no_extras_is_unchanged() {
    use crate::profile::{workspace_spec, WorkspaceSizing, WorkspaceSockets};
    use crate::validate::Ceilings;
    let spec = workspace_spec(
        &node(),
        &super::did(2),
        1,
        "slot0",
        "/srv/ws/slot0",
        &super::image(0xcd),
        &Ceilings::DEFAULT,
        &WorkspaceSockets::default(),
        &WorkspaceSizing::default(),
    );
    assert_eq!(spec.mounts.len(), 1, "the slot alone");
    assert_eq!(spec.mounts[0].target, "/workspace");
    assert!(
        spec.env.expose().is_empty(),
        "no environment: {:?}",
        spec.env
    );
    assert_eq!(spec.extra_hosts, Vec::<String>::new());
    assert_eq!(spec.nofile, None);
    assert_eq!(spec.nano_cpus, 4_000_000_000);
    assert_eq!(spec.memory, 4 << 30);
    assert_eq!(spec.pids_limit, 512);
    assert_eq!(spec.network_mode, "none");
    assert_eq!(
        spec.tmpfs.get("/home/stratum").map(String::as_str),
        Some("size=134217728,nosuid,nodev,uid=65532,gid=65532,mode=0700")
    );
    assert_eq!(
        spec.tmpfs.get("/tmp").map(String::as_str),
        Some("size=536870912,nosuid,nodev,uid=65532,gid=65532,mode=0700")
    );
}

/// With every extra: the store and service sockets read-only, cache read-write,
/// `/etc/hosts` entries and the open-file limit set, and sizes raised but
/// still clamped by the runner's ceilings.
#[test]
fn a_workspace_with_every_extra_mounts_them_and_stays_within_the_ceilings() {
    use crate::profile::{workspace_spec, WorkspaceSizing, WorkspaceSockets};
    use crate::validate::Ceilings;
    let sockets = WorkspaceSockets {
        egress_socket: Some("/srv/proxy/egress.sock".into()),
        memory_socket: Some("/srv/memory/owner/memory.sock".into()),
        gateway_socket: Some("/srv/gateway/owner/gateway.sock".into()),
        telemetry_dir: Some("/srv/telemetry".into()),
        member_apps_dir: Some("/srv/apps/owner".into()),
        sidecar_dir: Some("/var/lib/stratum-sidecars".into()),
        skills_dir: Some("/var/lib/stratum/skills".into()),
        cache_source: Some("/var/lib/stratum-cache/slot0".into()),
        auth_source: Some("/var/lib/stratum-auth/slot0".into()),
        extra_hosts: vec!["systemone:127.0.10.1".into()],
        ..WorkspaceSockets::default()
    };
    let sizing = WorkspaceSizing {
        cpus_milli: 32_000,
        memory_bytes: 64 << 30,
        pids: 8192,
        tmp_bytes: 8 << 30,
        home_bytes: 1 << 30,
        nofile: Some(1 << 20),
    };
    let ceilings = Ceilings {
        cpus_milli: 16_000,
        memory_bytes: 32 << 30,
        pids: 4096,
        tmp_bytes: 2 << 30,
    };
    let spec = workspace_spec(
        &node(),
        &super::did(2),
        1,
        "slot0",
        "/srv/ws/slot0",
        &super::image(0xcd),
        &ceilings,
        &sockets,
        &sizing,
    );
    let find = |t: &str| spec.mounts.iter().find(|m| m.target == t).expect(t);
    assert!(find("/run/skills").read_only);
    for (target, source) in [
        ("/run/egress", "/srv/proxy"),
        ("/run/memory", "/srv/memory/owner"),
        ("/run/gateway", "/srv/gateway/owner"),
        ("/run/telemetry", "/srv/telemetry"),
        ("/run/member-apps", "/srv/apps/owner"),
        ("/run/sidecars", "/var/lib/stratum-sidecars"),
    ] {
        assert_eq!(find(target).source, source);
        assert!(find(target).read_only, "{target}");
    }
    let mut legacy = crate::profile::expected(&spec);
    let writable = ["/run/egress", "/run/memory", "/run/sidecars"];
    for mount in &mut legacy.mounts {
        if writable.contains(&mount.target.as_str()) {
            mount.read_only = false;
        }
    }
    assert_eq!(
        crate::profile::bind_mount_differences(&legacy, &spec),
        writable
    );
    assert!(!find("/workspace").read_only);
    assert_eq!(find("/cache").source, "/var/lib/stratum-cache/slot0");
    assert!(!find("/cache").read_only);
    let auth = find("/workspace/.stratum-auth");
    assert_eq!(auth.source, "/var/lib/stratum-auth/slot0");
    assert!(!auth.read_only);
    let at = |t: &str| spec.mounts.iter().position(|m| m.target == t).expect(t);
    assert!(
        at("/workspace") < at("/workspace/.stratum-auth"),
        "the auth directory is mounted over the slot, so after it"
    );
    assert_eq!(spec.extra_hosts, ["systemone:127.0.10.1"]);
    assert_eq!(spec.nofile, Some(1 << 20));
    assert_eq!(spec.nano_cpus, 16_000_000_000, "clamped to the ceiling");
    assert_eq!(spec.memory, 32 << 30, "clamped to the ceiling");
    assert_eq!(spec.pids_limit, 4096, "clamped to the ceiling");
    assert!(
        spec.tmpfs["/tmp"].starts_with("size=2147483648,"),
        "clamped to the ceiling"
    );
    assert!(spec.tmpfs["/home/stratum"].starts_with("size=1073741824,"));
    assert_eq!(spec.network_mode, "none", "still no network");
}

/// The floor file is mounted read-only at both fixed targets in a
/// workspace, and a job never gets it.
#[test]
fn the_floor_file_is_mounted_read_only_at_both_targets_in_a_workspace_only() {
    use crate::profile::{workspace_spec, WorkspaceSizing, WorkspaceSockets};
    use crate::validate::Ceilings;
    let ceilings = Ceilings {
        cpus_milli: 16_000,
        memory_bytes: 32 << 30,
        pids: 4096,
        tmp_bytes: 2 << 30,
    };
    let build = |floor: Option<&str>| {
        let sockets = WorkspaceSockets {
            floor_file: floor.map(str::to_owned),
            ..WorkspaceSockets::default()
        };
        workspace_spec(
            &node(),
            &super::did(2),
            1,
            "slot0",
            "/srv/ws/slot0",
            &super::image(0xcd),
            &ceilings,
            &sockets,
            &WorkspaceSizing::default(),
        )
    };
    let off = build(None);
    assert!(
        off.mounts.iter().all(
            |m| m.target != "/etc/claude-code/CLAUDE.md" && m.target != "/etc/stratum/floor.md"
        ),
        "off by default"
    );
    let on = build(Some("/etc/stratum/node-floor.md"));
    for target in ["/etc/claude-code/CLAUDE.md", "/etc/stratum/floor.md"] {
        let mounts: Vec<_> = on.mounts.iter().filter(|m| m.target == target).collect();
        assert_eq!(mounts.len(), 1, "{target} once");
        assert_eq!(mounts[0].source, "/etc/stratum/node-floor.md");
        assert!(mounts[0].read_only, "{target} read-only");
    }
    assert_eq!(on.network_mode, "none");
    assert_eq!(on.mounts.len(), off.mounts.len() + 2, "nothing else added");
    let hardening = |s: &crate::backend::ContainerSpec| {
        (
            s.network_mode.clone(),
            s.readonly_rootfs,
            s.security_opt.clone(),
            s.cap_drop.clone(),
            s.user.clone(),
        )
    };
    assert_eq!(hardening(&on), hardening(&off), "hardening unchanged");
    let job = spec();
    assert!(
        job.mounts.iter().all(
            |m| m.target != "/etc/claude-code/CLAUDE.md" && m.target != "/etc/stratum/floor.md"
        ),
        "a job never gets the floor"
    );
}

/// Model gateway contract G4 and G31: a member's gateway directory is
/// mounted at `/run/gateway` in that member's workspace worker, changing
/// nothing else about it, and a job never gets it.
#[test]
fn the_gateway_socket_directory_is_mounted_in_a_workspace_only() {
    use crate::profile::{
        workspace_spec, WorkspaceSizing, WorkspaceSockets, WORKSPACE_GATEWAY_TARGET,
    };
    use crate::validate::Ceilings;
    const TARGET: &str = "/run/gateway";
    assert_eq!(WORKSPACE_GATEWAY_TARGET, TARGET);
    let build = |gateway: Option<&str>| {
        let sockets = WorkspaceSockets {
            gateway_socket: gateway.map(str::to_owned),
            ..WorkspaceSockets::default()
        };
        workspace_spec(
            &node(),
            &super::did(2),
            1,
            "slot0",
            "/srv/ws/slot0",
            &super::image(0xcd),
            &Ceilings::DEFAULT,
            &sockets,
            &WorkspaceSizing::default(),
        )
    };
    let off = build(None);
    assert!(
        off.mounts.iter().all(|m| !m.target.starts_with(TARGET)),
        "off by default"
    );

    let owner = super::did(2).to_hex();
    let on = build(Some(&format!(
        "/var/lib/stratum-gateway/{owner}/gateway.sock"
    )));
    let mounts: Vec<_> = on
        .mounts
        .iter()
        .filter(|m| m.target.starts_with(TARGET))
        .collect();
    assert_eq!(mounts.len(), 1, "mounted once");
    assert_eq!(
        mounts[0].target, TARGET,
        "the directory, so a gateway restart that makes the socket again stays visible"
    );
    assert_eq!(
        mounts[0].source,
        format!("/var/lib/stratum-gateway/{owner}"),
        "this owner's directory and no other's"
    );
    assert!(
        mounts[0].read_only,
        "read-only: a workspace connects to its socket and cannot replace it"
    );
    assert_eq!(on.mounts.len(), off.mounts.len() + 1, "nothing else added");
    assert!(on.env.expose().is_empty(), "no variable: {:?}", on.env);
    let hardening = |s: &crate::backend::ContainerSpec| {
        (
            s.network_mode.clone(),
            s.readonly_rootfs,
            s.security_opt.clone(),
            s.cap_drop.clone(),
            s.user.clone(),
        )
    };
    assert_eq!(hardening(&on), hardening(&off), "hardening unchanged");
    assert_eq!(on.network_mode, "none", "still no network");

    let job = spec();
    assert!(
        job.mounts.iter().all(|m| !m.target.starts_with(TARGET)),
        "a job never gets a gateway socket"
    );
}

/// The member skill store is one slot's directory, mounted read-write at
/// its fixed target and named in the worker's environment. Nothing else
/// about the worker changes, and a job gets neither the mount nor the
/// variable.
#[test]
fn the_member_skill_store_is_mounted_read_write_and_named_in_a_workspace_only() {
    use crate::profile::{
        workspace_spec, WorkspaceSizing, WorkspaceSockets, WORKSPACE_MEMBER_SKILLS_TARGET,
    };
    use crate::validate::Ceilings;
    const TARGET: &str = "/var/lib/stratum-skills-member";
    assert_eq!(WORKSPACE_MEMBER_SKILLS_TARGET, TARGET);
    let build = |store: Option<&str>| {
        let sockets = WorkspaceSockets {
            skills_dir: Some("/var/lib/stratum/skills".into()),
            member_skills_source: store.map(str::to_owned),
            ..WorkspaceSockets::default()
        };
        workspace_spec(
            &node(),
            &super::did(2),
            1,
            "slot0",
            "/srv/ws/slot0",
            &super::image(0xcd),
            &Ceilings::DEFAULT,
            &sockets,
            &WorkspaceSizing::default(),
        )
    };
    let off = build(None);
    assert!(
        off.mounts.iter().all(|m| m.target != TARGET),
        "off by default"
    );
    assert!(
        off.env.expose().is_empty(),
        "and no variable: {:?}",
        off.env
    );

    let on = build(Some("/var/lib/stratum-skills-member/slot0"));
    let mounts: Vec<_> = on.mounts.iter().filter(|m| m.target == TARGET).collect();
    assert_eq!(mounts.len(), 1, "mounted once");
    assert_eq!(mounts[0].source, "/var/lib/stratum-skills-member/slot0");
    assert!(!mounts[0].read_only, "the member writes it");
    assert_eq!(on.mounts.len(), off.mounts.len() + 1, "nothing else added");
    assert!(
        on.mounts
            .iter()
            .find(|m| m.target == "/run/skills")
            .expect("the reviewed store")
            .read_only,
        "the reviewed store stays read-only"
    );
    let env: Vec<&str> = on.env.expose().iter().map(|var| var.as_str()).collect();
    assert_eq!(
        env,
        ["STRATUM_SKILLS_MEMBER_STORE=/var/lib/stratum-skills-member"],
        "the one variable, naming the target and never the host path"
    );

    // Everything but the mount and the variable is as without the store.
    let mut same = on.clone();
    same.mounts.retain(|m| m.target != TARGET);
    same.env = off.env.clone();
    assert_eq!(
        format!("{same:?}"),
        format!("{off:?}"),
        "the rest unchanged"
    );
    let hardening = |s: &crate::backend::ContainerSpec| {
        (
            s.network_mode.clone(),
            s.readonly_rootfs,
            s.security_opt.clone(),
            s.cap_drop.clone(),
            s.user.clone(),
        )
    };
    assert_eq!(hardening(&on), hardening(&off), "hardening unchanged");
    assert_eq!(
        hardening(&on),
        (
            "none".to_owned(),
            true,
            vec!["no-new-privileges".to_owned()],
            vec!["ALL".to_owned()],
            "65532:65532".to_owned(),
        )
    );

    let job = spec();
    assert!(
        job.mounts.iter().all(|m| m.target != TARGET),
        "a job never gets the member store"
    );
    assert!(
        !job.env.names().contains(&"STRATUM_SKILLS_MEMBER_STORE"),
        "nor the variable: {:?}",
        job.env
    );
}

/// The shipped MCP registry starts the skills server with the member store
/// named in its arguments, at the path this runner mounts it. A harness
/// that hands its MCP servers a reduced environment would otherwise lose
/// the variable; a path with nothing at it serves as no member store.
#[test]
fn the_shipped_skills_server_entry_names_the_member_store_where_the_runner_mounts_it() {
    use crate::profile::WORKSPACE_MEMBER_SKILLS_TARGET;
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../deploy/workhorse/mcp.json"
    );
    let text = std::fs::read_to_string(path).expect("the shipped registry");
    let registry: serde_json::Value = serde_json::from_str(&text).expect("JSON");
    let entry = &registry["mcpServers"]["stratum-skills"];
    assert_eq!(
        entry["args"],
        json!(["serve", "--member-store", WORKSPACE_MEMBER_SKILLS_TARGET])
    );
    assert!(entry.get("env").is_none(), "no environment of its own");
}

/// The hosts the shipped files may name besides loopback: the relay and
/// sidecar names the node's own network resolves. Nothing is allowed because
/// it merely has no dot.
const NODE_HOSTS: [&str; 1] = ["stratum-hub"];

/// Why `url` points outside the node, or `None` if it does not. Parsed as a
/// browser would (WHATWG, via the `url` crate), so a scheme in capitals, an
/// integer or hex address, a percent-encoded dot and a backslash before
/// userinfo are all read as the host a client would reach.
fn outside_the_node(found: &str) -> Option<String> {
    let url = match url::Url::parse(found) {
        Ok(url) => url,
        Err(error) => return Some(format!("{found}: not a URL ({error})")),
    };
    if url.scheme() == "unix" || url.scheme() == "http+unix" {
        return None;
    }
    let inside = match url.host() {
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        Some(url::Host::Domain(name)) => name == "localhost" || NODE_HOSTS.contains(&name),
        None => false,
    };
    (!inside).then(|| format!("{found}: host {:?} is outside the node", url.host_str()))
}

/// Every URL in `text`: each `://` with the scheme before it and the run of
/// URL characters after, wherever it sits (a value, an argument, a flag).
fn urls_in(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (at, _) in text.match_indices("://") {
        let start = text[..at]
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || "+-.".contains(c)))
            .map_or(0, |i| i + 1);
        let end = text[at + 3..]
            .find(|c: char| c.is_whitespace() || "\"'`<>,;)".contains(c))
            .map_or(text.len(), |i| at + 3 + i);
        found.push(text[start..end].to_owned());
    }
    found
}

fn strings_of_json(value: &serde_json::Value, into: &mut Vec<String>) {
    match value {
        serde_json::Value::String(text) => into.push(text.clone()),
        serde_json::Value::Array(items) => items.iter().for_each(|v| strings_of_json(v, into)),
        serde_json::Value::Object(map) => map.values().for_each(|v| strings_of_json(v, into)),
        _ => {}
    }
}

fn strings_of_toml(value: &toml::Value, into: &mut Vec<String>) {
    match value {
        toml::Value::String(text) => into.push(text.clone()),
        toml::Value::Array(items) => items.iter().for_each(|v| strings_of_toml(v, into)),
        toml::Value::Table(map) => map.values().for_each(|v| strings_of_toml(v, into)),
        _ => {}
    }
}

/// H8: no entry of anything shipped for a workspace points at a service
/// outside the node's own hub and relay. The registry, the profile, the
/// tool lists and the example profiles are each read as data; every URL in
/// any string, argument or environment value must name loopback, a Unix
/// socket, or one of [`NODE_HOSTS`]. A stdio entry may not fetch its server
/// at run time either.
#[test]
fn h8_nothing_shipped_for_a_workspace_names_a_host_outside_the_node() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../deploy/");
    let mut checked = 0;
    for file in [
        "workhorse/mcp.json",
        "workhorse/profile.toml",
        "workhorse/tools.toml",
        "workhorse/tools-compat.toml",
        "workhorse/meta-tools.toml",
        "examples/profile.example.toml",
        "examples/profile.gateway.example.toml",
        // The routes an operator opts into by appending a fragment to the
        // profile: they left the default profile, not the rule.
        "examples/perplexity.profile.inc.toml",
        "examples/consultant-perplexity.profile.inc.toml",
        "examples/consultant-deepseek.profile.inc.toml",
        "examples/owner-memory.profile.inc.toml",
        "examples/owner-single-pool.profile.inc.toml",
    ] {
        let text = std::fs::read_to_string(format!("{root}{file}")).expect(file);
        let mut strings = Vec::new();
        if std::path::Path::new(file)
            .extension()
            .is_some_and(|e| e == "json")
        {
            let value: serde_json::Value = serde_json::from_str(&text).expect(file);
            strings_of_json(&value, &mut strings);
        } else {
            let value: toml::Value = toml::from_str(&text).expect(file);
            strings_of_toml(&value, &mut strings);
        }
        for string in &strings {
            for found in urls_in(string) {
                checked += 1;
                if let Some(why) = outside_the_node(&found) {
                    panic!("{file}: {why}");
                }
            }
        }
    }
    assert!(checked >= 10, "the files carry URLs to check: {checked}");

    let registry: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(format!("{root}workhorse/mcp.json")).expect("registry"),
    )
    .expect("JSON");
    assert!(registry["mcpServers"].get("context7").is_none());
    for (name, entry) in registry["mcpServers"].as_object().expect("servers") {
        let command = entry["command"].as_str().unwrap_or_default();
        let program = command.rsplit('/').next().unwrap_or_default();
        assert!(
            !["npx", "uvx", "bunx", "pnpm", "yarn", "pipx", "curl", "wget"].contains(&program),
            "{name}: {command} fetches its server from outside the node"
        );
    }
}

#[test]
fn h8_the_host_check_catches_what_it_is_for() {
    for outside in [
        "https://mcp.context7.com/mcp",
        "HTTPS://mcp.example.com/",
        "http://127.evil.example/",
        "http://localhost.evil.example/",
        "http://3405803777/",
        "http://0xcb007101/",
        "https://evil.example\\@127.0.0.1/",
        "http://evil%2Eexample/",
        "http://203.0.113.9:80/x",
        "https://user@example.org/",
        "http://[2001:db8::1]/",
        "http://stratum-hub.example/",
        "http://relay/",
        "http://browsercontainer:8931/sse",
        "ftp://example.org/",
    ] {
        assert!(
            outside_the_node(outside).is_some(),
            "{outside} slipped past"
        );
    }
    for inside in [
        "http://127.0.0.1:8119",
        "http://127.1/",
        "http://[::1]:9/x",
        "http://LOCALHOST/",
        "http://stratum-hub:9720/perplexity/mcp",
        "unix:///run/memory/memory.sock",
    ] {
        assert_eq!(outside_the_node(inside), None, "{inside} wrongly refused");
    }
    // A URL inside an argument or a flag is found, not skipped.
    let embedded = urls_in("--url=https://mcp.example.com/x?a=1 and (http://127.0.0.1:1/y)");
    assert_eq!(
        embedded,
        ["https://mcp.example.com/x?a=1", "http://127.0.0.1:1/y"]
    );
    assert!(outside_the_node(&embedded[0]).is_some());
}

/// PM19: a bind whose propagation the daemon reports as its default,
/// `rprivate`, reads as one with none, so a fixed mount never looks
/// changed; a project bind's options are read from `HostConfig.Mounts` and
/// compared, and serialise only when set.
#[test]
fn pm19_the_default_propagation_reads_as_none_and_project_options_are_compared() {
    use crate::backend::{BindMount, BindOptions};
    use crate::profile::bind_mount_differences;

    let mut spec = spec();
    spec.mounts.push(BindMount {
        source: "/srv/projects/example".to_owned(),
        target: "/srv/projects/example".to_owned(),
        read_only: true,
        options: BindOptions::PrivateNonRecursive,
    });
    let lease_mount = |options: serde_json::Value| {
        let mut mount = json!({
            "Type": "bind",
            "Source": format!("{BRIDGE}/{}", "ab".repeat(16)),
            "Target": "/run/stratum",
            "ReadOnly": true
        });
        if !options.is_null() {
            mount["BindOptions"] = options;
        }
        mount
    };
    let project = json!({
        "Type": "bind", "Source": "/srv/projects/example",
        "Target": "/srv/projects/example", "ReadOnly": true,
        "BindOptions": {"Propagation": "private", "NonRecursive": true}
    });
    for (what, lease_options) in [
        ("no options", serde_json::Value::Null),
        ("rprivate filled in", json!({"Propagation": "rprivate"})),
        (
            "rprivate, not non-recursive",
            json!({"Propagation": "rprivate", "NonRecursive": false}),
        ),
    ] {
        let found =
            normalise(&json!({"HostConfig": {"Mounts": [lease_mount(lease_options), project]}}))
                .expect("normalises");
        assert_eq!(
            bind_mount_differences(&found, &spec),
            Vec::<String>::new(),
            "{what}"
        );
    }
    // A project bind made recursive, or shared, or writable, differs.
    for (what, changed) in [
        ("recursive", json!({"Propagation": "private"})),
        (
            "rshared",
            json!({"Propagation": "rshared", "NonRecursive": true}),
        ),
        ("no options", serde_json::Value::Null),
    ] {
        let mut other = project.clone();
        if changed.is_null() {
            other.as_object_mut().expect("object").remove("BindOptions");
        } else {
            other["BindOptions"] = changed;
        }
        let found = normalise(
            &json!({"HostConfig": {"Mounts": [lease_mount(serde_json::Value::Null), other]}}),
        )
        .expect("normalises");
        assert_eq!(
            bind_mount_differences(&found, &spec),
            ["/srv/projects/example"],
            "{what}"
        );
    }
    // A missing project bind differs; so does an extra one.
    let found =
        normalise(&json!({"HostConfig": {"Mounts": [lease_mount(serde_json::Value::Null)]}}))
            .expect("normalises");
    assert_eq!(
        bind_mount_differences(&found, &spec),
        ["/srv/projects/example"]
    );
    let plain = super::profile::spec();
    let found = normalise(
        &json!({"HostConfig": {"Mounts": [lease_mount(serde_json::Value::Null), project]}}),
    )
    .expect("normalises");
    assert_eq!(
        bind_mount_differences(&found, &plain),
        ["/srv/projects/example"]
    );
    // A profile without project binds serialises with no new member.
    let text = serde_json::to_string(&expected(&plain)).expect("serialises");
    assert!(
        !text.contains("propagation") && !text.contains("non_recursive"),
        "{text}"
    );
}

/// A project bind as the daemon reports it in `HostConfig.Mounts`; `mode`
/// is `ro` or `rw`.
fn reported_project_bind(source: &str, target: &str, mode: &str) -> serde_json::Value {
    let read_only = mode == "ro";
    json!({
        "Type": "bind", "Source": source, "Target": target, "ReadOnly": read_only,
        "BindOptions": {"Propagation": "private", "NonRecursive": true}
    })
}

/// A project bind as the file grants it; `mode` is `ro` or `rw`.
fn granted_project_bind(source: &str, target: &str, mode: &str) -> crate::backend::BindMount {
    crate::backend::BindMount {
        source: source.to_owned(),
        target: target.to_owned(),
        read_only: mode == "ro",
        options: crate::backend::BindOptions::PrivateNonRecursive,
    }
}

/// A running worker holding `binds`, beside a fixed mount the comparison
/// ignores.
fn worker_holding(binds: &[serde_json::Value]) -> crate::profile::NormalisedProfile {
    let mut mounts = vec![json!({
        "Type": "bind", "Source": "/srv/slots/slot0", "Target": "/workspace", "ReadOnly": false
    })];
    mounts.extend_from_slice(binds);
    normalise(&json!({"HostConfig": {"Mounts": mounts}})).expect("normalises")
}

/// PM25: a worker whose binds the file still grants, or grants more of,
/// holds nothing revoked; the start log names what it lacks as added, not
/// as taken away.
#[test]
fn pm25_binds_the_file_now_grants_are_added_not_revoked() {
    use crate::profile::project_bind_changes;

    let example = "/srv/projects/example";
    let tools = "/srv/projects/tools";
    let held = worker_holding(&[reported_project_bind(example, example, "ro")]);

    let unchanged = project_bind_changes(&held, &[granted_project_bind(example, example, "ro")]);
    assert!(unchanged.is_empty(), "{unchanged:?}");

    // Another entry added to the file: the running worker predates it.
    let added = project_bind_changes(
        &held,
        &[
            granted_project_bind(example, example, "ro"),
            granted_project_bind(tools, tools, "rw"),
        ],
    );
    assert_eq!(added.revoked, Vec::<String>::new(), "{added:?}");
    assert_eq!(added.added, [tools], "{added:?}");

    // A worker started before the member had any entry.
    let none_held = worker_holding(&[]);
    let first = project_bind_changes(&none_held, &[granted_project_bind(tools, tools, "ro")]);
    assert_eq!(first.revoked, Vec::<String>::new(), "{first:?}");
    assert_eq!(first.added, [tools], "{first:?}");

    // The entry made writable widens it: nothing held is taken away.
    let widened = project_bind_changes(&held, &[granted_project_bind(example, example, "rw")]);
    assert_eq!(widened.revoked, Vec::<String>::new(), "{widened:?}");
    assert_eq!(widened.added, [example], "{widened:?}");
}

/// PM25: a worker holding a bind the file no longer grants, or grants
/// read-only where the worker's is writable, or from another source, holds
/// something revoked; an entry added beside it is reported apart.
#[test]
fn pm25_binds_the_file_no_longer_grants_are_revoked() {
    use crate::profile::project_bind_changes;

    let example = "/srv/projects/example";
    let tools = "/srv/projects/tools";
    let writable = worker_holding(&[reported_project_bind(example, example, "rw")]);

    let removed = project_bind_changes(&writable, &[]);
    assert_eq!(removed.revoked, [example], "{removed:?}");
    assert_eq!(removed.added, Vec::<String>::new(), "{removed:?}");

    let narrowed = project_bind_changes(&writable, &[granted_project_bind(example, example, "ro")]);
    assert_eq!(narrowed.revoked, [example], "{narrowed:?}");
    assert_eq!(narrowed.added, Vec::<String>::new(), "{narrowed:?}");

    let moved = project_bind_changes(
        &writable,
        &[granted_project_bind("/srv/projects/other", example, "rw")],
    );
    assert_eq!(moved.revoked, [example], "{moved:?}");
    assert_eq!(moved.added, Vec::<String>::new(), "{moved:?}");

    let both = project_bind_changes(&writable, &[granted_project_bind(tools, tools, "ro")]);
    assert_eq!(both.revoked, [example], "{both:?}");
    assert_eq!(both.added, [tools], "{both:?}");
    assert!(!both.is_empty());
}

/// A workspace spec made as the runner makes it, with the given CDI devices.
fn workspace_spec_with_gpus(gpus: &[&str]) -> crate::backend::ContainerSpec {
    use crate::profile::{workspace_spec, WorkspaceSizing, WorkspaceSockets};
    use crate::validate::Ceilings;
    workspace_spec(
        &node(),
        &super::did(2),
        1,
        "slot0",
        "/srv/ws/slot0",
        &super::image(0xcd),
        &Ceilings::DEFAULT,
        &WorkspaceSockets {
            cdi_devices: gpus.iter().map(|g| (*g).to_owned()).collect(),
            ..WorkspaceSockets::default()
        },
        &WorkspaceSizing::default(),
    )
}

/// Whether the full profile comparison names `device_requests`. The
/// inspect documents [`inspect_as_docker_returns_it`] builds carry only
/// `HostConfig`, so other members differ there by construction.
fn device_requests_differ(
    found: &crate::profile::NormalisedProfile,
    spec: &crate::backend::ContainerSpec,
) -> bool {
    found
        .differences(&expected(spec))
        .contains(&"device_requests")
}

/// Unset, a workspace worker's create body has no `DeviceRequests` and its
/// expected profile none; nothing else about the profile moves with a GPU.
#[test]
fn a_workspace_without_a_gpu_sends_no_device_requests() {
    let worker = workspace_spec_with_gpus(&[]);
    assert_eq!(worker.cdi_devices, Vec::<String>::new());
    let body = serde_json::to_value(crate::docker::create_body(&worker)).expect("serialises");
    assert!(
        body["HostConfig"].get("DeviceRequests").is_none(),
        "{}",
        body["HostConfig"]
    );
    let wanted = expected(&worker);
    assert_eq!(
        wanted.device_requests,
        Vec::<crate::profile::ProfileDeviceRequest>::new()
    );
    assert_eq!(wanted.devices, Vec::<String>::new());
    let found = normalise(&inspect_as_docker_returns_it(&worker, &[])).expect("normalises");
    assert!(!device_requests_differ(&found, &worker));
    // A job never has one either.
    let job = serde_json::to_value(crate::docker::create_body(&super::profile::spec()))
        .expect("serialises");
    assert!(job["HostConfig"].get("DeviceRequests").is_none());
}

/// Set, the body carries exactly one `cdi` request and nothing else that
/// widens the profile; the daemon's echo matches the expected profile.
#[test]
fn a_workspace_with_a_gpu_sends_one_cdi_request_and_nothing_else() {
    let plain = workspace_spec_with_gpus(&[]);
    let spec = workspace_spec_with_gpus(&["nvidia.com/gpu=2"]);
    let body = serde_json::to_value(crate::docker::create_body(&spec)).expect("serialises");
    let host = &body["HostConfig"];
    assert_eq!(
        host["DeviceRequests"],
        json!([{"Driver": "cdi", "DeviceIDs": ["nvidia.com/gpu=2"]}])
    );
    assert_eq!(host["Privileged"], false);
    assert!(host.get("Devices").is_none(), "no device path");
    assert!(host.get("CapAdd").is_none(), "no capability");
    assert_eq!(host["CapDrop"], json!(["ALL"]));
    assert_eq!(host["NetworkMode"], "none");
    // Apart from the request, the body is the plain worker's.
    let mut without = body.clone();
    without["HostConfig"]
        .as_object_mut()
        .expect("object")
        .remove("DeviceRequests");
    assert_eq!(
        without,
        serde_json::to_value(crate::docker::create_body(&plain)).expect("serialises")
    );

    // Docker echoes `Count: 0` and null lists, as `docker inspect` shows.
    let mut inspect = inspect_as_docker_returns_it(&spec, &[]);
    inspect["HostConfig"]["DeviceRequests"] = json!([{
        "Driver": "cdi", "Count": 0, "DeviceIDs": ["nvidia.com/gpu=2"],
        "Capabilities": null, "Options": null
    }]);
    let found = normalise(&inspect).expect("normalises");
    assert!(!device_requests_differ(&found, &spec));
    assert_eq!(
        crate::workspaces::config_differences(&found, &spec),
        Vec::<&str>::new(),
        "an unchanged GPU worker is kept"
    );
}

/// A worker holding any device request other than the configured one fails
/// the profile comparison, and a GPU added, removed or changed recreates it.
#[test]
fn an_unexpected_device_request_fails_the_profile() {
    use crate::workspaces::config_differences;
    let configured = workspace_spec_with_gpus(&["nvidia.com/gpu=2"]);
    let unset = workspace_spec_with_gpus(&[]);
    for (what, requests, spec) in [
        (
            "a GPU on a worker made with none",
            json!([{"Driver": "cdi", "DeviceIDs": ["nvidia.com/gpu=2"]}]),
            &unset,
        ),
        (
            "another GPU",
            json!([{"Driver": "cdi", "DeviceIDs": ["nvidia.com/gpu=0"]}]),
            &configured,
        ),
        (
            "one more GPU",
            json!([{"Driver": "cdi", "DeviceIDs": ["nvidia.com/gpu=2", "nvidia.com/gpu=0"]}]),
            &configured,
        ),
        (
            "every GPU",
            json!([{"Driver": "cdi", "DeviceIDs": ["nvidia.com/gpu=all"]}]),
            &configured,
        ),
        (
            "--gpus all through the nvidia driver",
            json!([{"Driver": "", "Count": -1, "Capabilities": [["gpu"]]}]),
            &unset,
        ),
        (
            "a second request",
            json!([
                {"Driver": "cdi", "DeviceIDs": ["nvidia.com/gpu=2"]},
                {"Driver": "cdi", "DeviceIDs": ["nvidia.com/gpu=1"]}
            ]),
            &configured,
        ),
        (
            "options",
            json!([{"Driver": "cdi", "DeviceIDs": ["nvidia.com/gpu=2"], "Options": {"x": "y"}}]),
            &configured,
        ),
        (
            "no GPU on a worker that should have one",
            json!(null),
            &configured,
        ),
    ] {
        let mut inspect = inspect_as_docker_returns_it(spec, &[]);
        inspect["HostConfig"]["DeviceRequests"] = requests;
        let found = normalise(&inspect).expect("normalises");
        assert!(device_requests_differ(&found, spec), "{what}");
        assert_eq!(
            config_differences(&found, spec),
            vec!["device_requests"],
            "{what}"
        );
    }

    // A job with any device request is a job of another profile.
    let mut job = docker_inspect();
    job[0]["HostConfig"]["DeviceRequests"] =
        json!([{"Driver": "cdi", "DeviceIDs": ["nvidia.com/gpu=2"]}]);
    let found = normalise(&job).expect("normalises");
    assert_eq!(
        found.differences(&expected(&spec())),
        vec!["device_requests"]
    );

    // `devices` stays required empty, GPU or not.
    let mut paths = inspect_as_docker_returns_it(&configured, &[]);
    paths["HostConfig"]["Devices"] =
        json!([{"PathOnHost": "/dev/nvidia0", "PathInContainer": "/dev/nvidia0"}]);
    let found = normalise(&paths).expect("normalises");
    let differences = found.differences(&expected(&configured));
    assert!(differences.contains(&"devices"), "{differences:?}");
    assert!(!differences.contains(&"device_requests"), "{differences:?}");
}
