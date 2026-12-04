//! Step 3a: the per-tenant quota measurer (E3a.21).

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use stratum_store::Actor;

use crate::common::{
    active, admin, bind, provisioned, tenant_a, tenant_b, Node, PodStandIn, Start, Volume,
};
use crate::e3a::{audit_since, gate_ack, gate_connect, listed, pod_dir, show};

/// Waits until `check` holds for `did`'s member read, or fails.
fn wait_member(
    node: &Node,
    did: &stratum_node_core::DidNostr,
    what: &str,
    check: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let view = show(node, did);
        if check(&view) {
            return view;
        }
        assert!(Instant::now() < deadline, "{what} never happened: {view}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// Applies `changes` on the head revision.
fn apply(node: &Node, changes: &Value) {
    let head = node.admin_get(&admin(), "/api/v1/config").json()["head_revision"]
        .as_u64()
        .expect("head");
    let body = json!({
        "node": node.did.to_string(),
        "operation_id": crate::common::op("apply"),
        "base_revision": head,
        "changes": changes,
    });
    let applied = node.admin_post(
        &admin(),
        "/api/v1/config/apply",
        body.to_string().as_bytes(),
    );
    assert_eq!(applied.status, 200, "apply: {}", applied.text());
}

fn write(path: &Path, len: usize) {
    std::fs::write(path, vec![b'x'; len]).expect("write file");
}

fn running_as_root() -> bool {
    rustix::process::geteuid().is_root()
}

/// E3a.21: the controller measures each pod as the sum of its regular
/// files' lengths, metadata siblings included, a hard-linked file once,
/// links not followed and prefix neighbours not counted. Going over the
/// limit sets `over_quota` in the next directory revision, audited; another
/// tenant is unaffected; a failed walk changes nothing; deleting below the
/// limit clears it; a limit of 0 never sets it; a restart keeps it.
#[test]
fn e3a_21_measurement_and_the_over_quota_flag() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod)
        .tune(|options| options.with_measure_interval(Duration::from_millis(50)))
        .run();
    bind(
        &node,
        &volume,
        &[json!({"path": "limits.pod_bytes_per_tenant", "value": 1000})],
    );
    active(&node, &tenant_a());
    active(&node, &tenant_b());
    let a = tenant_a().public();
    let b = tenant_b().public();
    let pk = a.to_hex();
    let pods = volume.pods.join("pods");
    let dir = pod_dir(&volume.pods, &a);
    write(&dir.join("data"), 400);
    std::fs::hard_link(dir.join("data"), dir.join("data-link")).expect("hard link");
    std::fs::create_dir(dir.join("sub")).expect("sub");
    write(&dir.join("sub").join(".hidden.meta"), 30);
    write(&volume.dir.path().join("outside.bin"), 5000);
    std::os::unix::fs::symlink(volume.dir.path().join("outside.bin"), dir.join("outside"))
        .expect("symlink");
    write(&pods.join(format!("{pk}.meta.json")), 21);
    write(&pods.join(format!("{pk}0.acl")), 5000);
    std::fs::create_dir(pods.join(format!("{pk}x"))).expect("neighbour");
    write(&pods.join(format!("{pk}x")).join("big"), 5000);
    let acl = std::fs::metadata(pods.join(format!("{pk}.acl")))
        .expect("acl")
        .len();
    let expected = 400 + 30 + 21 + acl;

    let view = wait_member(&node, &a, "the first measurement", |v| {
        v["pod_bytes"] == expected
    });
    assert_eq!(view["over_quota"], false, "under the limit");
    assert!(
        view["measured_at"].is_u64() && view["measurement_ms"].is_u64(),
        "when and how long: {view}"
    );

    let audit = node.audit_len();
    write(&dir.join("more"), 600);
    wait_member(&node, &a, "over quota", |v| v["over_quota"] == true);
    let (epoch, _) = gate_connect(&node);
    let directory = gate_ack(&node, &epoch, 0);
    assert_eq!(
        listed(&directory, &a).map(|m| m["over_quota"].clone()),
        Some(json!(true)),
        "published"
    );
    assert_eq!(
        listed(&directory, &b).map(|m| m["over_quota"].clone()),
        Some(json!(false)),
        "the other tenant is unaffected"
    );
    let changed: Vec<_> = audit_since(&node, audit)
        .into_iter()
        .filter(|(action, _, _)| action == "member.quota_changed")
        .collect();
    assert_eq!(
        changed.len(),
        1,
        "one audit record for the change: {changed:?}"
    );
    let (_, actor, detail) = &changed[0];
    assert_eq!(*actor, Actor::System, "the measurer is the system");
    assert_eq!(detail.get("target"), Some(&a.to_string()), "target");
    assert_eq!(
        detail.get("generation").map(String::as_str),
        Some("1"),
        "generation"
    );
    assert_eq!(
        detail.get("outcome").map(String::as_str),
        Some("over_quota"),
        "outcome"
    );

    if running_as_root() {
        eprintln!("skipping the failed-walk check: permissions do not bind root");
    } else {
        let over = show(&node, &a);
        std::fs::set_permissions(dir.join("sub"), std::fs::Permissions::from_mode(0o000))
            .expect("chmod");
        std::fs::remove_file(dir.join("more")).expect("delete below the limit");
        // Review R52: show that A's walk ran, and failed. A round measures
        // every pod in one order; once B's pod has been measured twice
        // with two changes made one after the other, a whole round began
        // after the chmod, so A's pod was walked in it.
        let b_dir = pod_dir(&volume.pods, &b);
        let b_base = show(&node, &b)["pod_bytes"].as_u64().expect("B measured");
        write(&b_dir.join("first"), 7);
        wait_member(&node, &b, "B's first change", |v| {
            v["pod_bytes"].as_u64() == Some(b_base + 7)
        });
        write(&b_dir.join("second"), 11);
        wait_member(&node, &b, "B's second change", |v| {
            v["pod_bytes"].as_u64() == Some(b_base + 18)
        });
        let view = show(&node, &a);
        assert_eq!(
            view["over_quota"], true,
            "a failed walk does not clear the flag"
        );
        assert_eq!(
            view["pod_bytes"], over["pod_bytes"],
            "a failed walk records nothing, though A's pod is now under the limit"
        );
        std::fs::remove_file(b_dir.join("first")).expect("tidy");
        std::fs::remove_file(b_dir.join("second")).expect("tidy");
        std::fs::set_permissions(dir.join("sub"), std::fs::Permissions::from_mode(0o700))
            .expect("chmod");
    }
    let _ = std::fs::remove_file(dir.join("more"));
    wait_member(&node, &a, "cleared below the limit", |v| {
        v["over_quota"] == false && v["pod_bytes"] == expected
    });

    apply(
        &node,
        &json!([{"path": "limits.pod_bytes_per_tenant", "value": 0}]),
    );
    write(&dir.join("more"), 600_000);
    wait_member(&node, &a, "measured with no limit", |v| {
        v["pod_bytes"].as_u64() > Some(600_000)
    });
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        show(&node, &a)["over_quota"],
        false,
        "a limit of 0 never sets it"
    );

    apply(
        &node,
        &json!([{"path": "limits.pod_bytes_per_tenant", "value": 1000}]),
    );
    wait_member(&node, &a, "over quota again", |v| v["over_quota"] == true);
    node.stop();

    // After a restart the stored flag stands until a walk succeeds.
    if !running_as_root() {
        std::fs::set_permissions(dir.join("sub"), std::fs::Permissions::from_mode(0o000))
            .expect("chmod");
    }
    std::fs::remove_file(dir.join("more")).expect("delete");
    let node = Start::new(&volume, &pod)
        .tune(|options| options.with_measure_interval(Duration::from_secs(3600)))
        .run();
    let first = crate::e3a::gate_poll(&node, &crate::e3a::gate_a(), None, 0).json();
    if !running_as_root() {
        assert_eq!(
            listed(&first, &a).map(|m| m["over_quota"].clone()),
            Some(json!(true)),
            "kept across the restart"
        );
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(
            show(&node, &a)["over_quota"],
            true,
            "the first walk failed; still kept"
        );
        std::fs::set_permissions(dir.join("sub"), std::fs::Permissions::from_mode(0o700))
            .expect("chmod");
    }
}

/// E3a.21: a pod is measured as soon as it is provisioned, not only at the
/// next round.
#[test]
fn e3a_21_a_pod_is_measured_right_after_provisioning() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod)
        .tune(|options| options.with_measure_interval(Duration::from_secs(3600)))
        .run();
    bind(&node, &volume, &[]);
    std::thread::sleep(Duration::from_millis(200));
    provisioned(&node, &tenant_a());
    let view = wait_member(
        &node,
        &tenant_a().public(),
        "a measurement after provisioning",
        |v| v["measured_at"].is_u64(),
    );
    assert!(
        view["pod_bytes"].as_u64() > Some(0),
        "the root ACL counts: {view}"
    );
}
