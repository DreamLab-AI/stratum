//! Scenario 1: a fresh node to two active tenants (E2.1, E2.2, E2.6, E2.8,
//! E2.27).

use crate::support::{Stack, ORIGIN};

/// Bootstrap and claim as in Step 1, then set `node.canonical_origin` with
/// `config apply`, restart `stratumd` as the client instructs (the field is
/// `redeploy`), invite A and B, and let each join through the gate.
#[test]
fn fresh_node_to_two_active_tenants() {
    let mut stack = Stack::start_unclaimed();
    let backups = format!("storage.backup_dir={}", stack.dirs.backups.display());
    stack.claim(&[backups]);

    let origin = format!("node.canonical_origin={ORIGIN}");
    let apply = stack
        .admin(&["config", "apply", "--set", &origin, "--yes"])
        .ok();
    assert!(
        apply.text().contains("restart required"),
        "the client says the origin needs a restart: {apply}"
    );
    let status = stack.admin(&["--json", "status"]).ok().json();
    assert_eq!(status["head_revision"], 2, "{status}");
    assert_eq!(status["active_revision"], 1, "{status}");
    // The control file is written from the committed head, so the launcher
    // starts the pod server now; the controller serves the origin only
    // after its restart.
    let written = std::fs::read_to_string(stack.dirs.control.join("canonical-origin"))
        .expect("canonical-origin written");
    assert_eq!(written, format!("{ORIGIN}\n"));

    stack.stop_controller();
    stack.start_controller();
    let status = stack.admin(&["--json", "status"]).ok().json();
    assert_eq!(status["active_revision"], 2, "{status}");
    stack.wait_ready();

    let a = stack.new_tenant("a");
    let b = stack.new_tenant("b");
    let invitation_a = stack.invite(&a);
    let invitation_b = stack.invite(&b);
    let listed = stack.admin(&["--json", "invite", "list"]).ok().json();
    let invitation_states: Vec<_> = listed["invitations"]
        .as_array()
        .expect("invitations")
        .iter()
        .map(|entry| entry["state"].as_str().expect("state").to_owned())
        .collect();
    assert_eq!(invitation_states, ["issued", "issued"], "{listed}");

    for (tenant, invitation) in [(&a, &invitation_a), (&b, &invitation_b)] {
        let run = stack.join(tenant, invitation, &[]).ok();
        let json = run.json();
        assert_eq!(json["state"], "active", "{run}");
        assert_eq!(json["redeemed"], true, "{run}");
        assert_eq!(
            json["operation_id"],
            format!("admission-{invitation}"),
            "{run}"
        );
        assert_eq!(
            json["pod_url"],
            format!("{ORIGIN}{}", tenant.pod("")),
            "{run}"
        );
        assert!(
            json["probe"]["path"]
                .as_str()
                .is_some_and(|path| path.starts_with(&tenant.pod("stratum-join-probe-"))),
            "{run}"
        );
        assert_eq!(stack.invitation_state(invitation), "redeemed");
    }

    let members = stack.members();
    assert_eq!(members["used"], 2, "{members}");
    assert_eq!(members["capacity"], 8, "{members}");
    for tenant in [&a, &b] {
        let member = members["members"]
            .as_array()
            .expect("members")
            .iter()
            .find(|member| member["did"] == tenant.did.as_str())
            .unwrap_or_else(|| panic!("{} listed: {members}", tenant.name));
        assert_eq!(member["state"], "active", "{members}");
        assert_eq!(member["pod_url"], format!("{ORIGIN}{}", tenant.pod("")));
        assert!(member["activated_at"].is_u64(), "{members}");
        assert!(member["last_error"].is_null(), "{members}");
    }
    // The probe was deleted: nothing but the pod's own ACL is in each root.
    for tenant in [&a, &b] {
        let listing = stack.tenant(tenant, &["pod", "ls"]).ok();
        assert!(!listing.stdout.contains("stratum-join-probe"), "{listing}");
    }
}
