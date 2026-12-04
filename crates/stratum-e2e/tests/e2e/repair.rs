//! Scenario 7: repair of a removed root ACL (E2.25) and cancellation of a
//! member whose provisioning cannot succeed (E2.6).

use crate::support::Stack;

/// Exit status of `forbidden`.
const FORBIDDEN: i32 = 12;
/// Exit status of `join` when the pod was not provisioned in time.
const NOT_PROVISIONED: i32 = 8;
/// Exit status of a refused `rm`: the client will not delete a root ACL.
const USAGE: i32 = 64;

/// The gate refuses DELETE of the root ACL, so it is removed on disk; A is
/// locked out, `member repair` writes it back and A reads again.
#[test]
fn repair_restores_a_missing_root_acl() {
    let stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    stack.admit(&a);
    stack.put(&a, "kept.txt", b"kept through the repair").ok();

    // Neither the client nor the gate lets the owner delete it.
    let run = stack
        .tenant(&a, &["pod", "rm", &a.root_acl(), "--yes"])
        .code(USAGE);
    assert!(run.text().contains("root ACL"), "{run}");
    let raw = stack.signed(&a, "DELETE", &a.root_acl(), None);
    assert_eq!(raw.status, 405, "{}", raw.text());

    let acl_file = stack.dirs.pods.join(format!("pods/{}.acl", a.pk));
    let original = std::fs::read(&acl_file).expect("root ACL on disk");
    std::fs::remove_file(&acl_file).expect("remove the root ACL");
    let locked = stack.get(&a, "kept.txt").expect_err("A is locked out");
    assert_eq!(locked.code, FORBIDDEN, "{locked}");

    let run = stack
        .admin(&["--json", "member", "repair", &a.did, "--yes"])
        .ok();
    assert_eq!(run.json()["state"], "active", "{run}");
    assert_eq!(
        std::fs::read(&acl_file).expect("root ACL written back"),
        original,
        "repair writes the owner ACL provisioning wrote"
    );
    assert_eq!(
        stack.get(&a, "kept.txt").expect("A is back"),
        b"kept through the repair"
    );
    assert_eq!(stack.member_state(&a.did).as_deref(), Some("active"));
}

/// With the pod server stopped a new member stays `reserved` and the
/// failure is shown; the administrator cancels it, the slot is freed and
/// another invitee takes it once the pod server is back.
#[test]
fn cancel_frees_the_slot_of_a_member_that_cannot_be_provisioned() {
    let mut stack = Stack::fresh(&["membership.max_tenants=2"]);
    let a = stack.new_tenant("a");
    stack.admit(&a);

    stack.stop_pod();
    let d = stack.new_tenant("d");
    let invitation_d = stack.invite(&d);
    let run = stack
        .join(&d, &invitation_d, &["--wait-secs", "3"])
        .code(NOT_PROVISIONED);
    assert!(run.text().contains("reserved"), "{run}");
    let members = stack.members();
    assert_eq!(members["used"], 2, "{members}");
    let reserved = members["members"]
        .as_array()
        .expect("members")
        .iter()
        .find(|member| member["did"] == d.did.as_str())
        .unwrap_or_else(|| panic!("D listed: {members}"))
        .clone();
    assert_eq!(reserved["state"], "reserved", "{members}");
    assert!(
        reserved["last_error"]
            .as_str()
            .is_some_and(|e| !e.is_empty()),
        "the failure is shown: {members}"
    );

    let run = stack
        .admin(&["--json", "member", "cancel", &d.did, "--yes"])
        .ok();
    assert_eq!(run.json()["state"], "cancelled", "{run}");
    let members = stack.members();
    assert_eq!(members["used"], 1, "the slot is freed: {members}");
    assert_eq!(stack.member_state(&d.did).as_deref(), Some("cancelled"));
    assert_eq!(stack.invitation_state(&invitation_d), "redeemed");

    stack.start_pod();
    stack.wait_ready();
    // Provisioning of the cancelled member never resumes.
    let e = stack.new_tenant("e");
    stack.admit(&e);
    let members = stack.members();
    assert_eq!(members["used"], 2, "{members}");
    assert_eq!(stack.member_state(&d.did).as_deref(), Some("cancelled"));
    stack.put(&a, "x.txt", b"x").ok();
    assert_eq!(stack.get(&a, "x.txt").expect("A still works"), b"x");
    let refused = stack.get(&d, "x.txt").expect_err("D is refused");
    assert_eq!(refused.code, FORBIDDEN, "{refused}");
}
