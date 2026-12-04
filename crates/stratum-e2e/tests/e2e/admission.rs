//! Scenario 3: admission refusals through the real gate and controller
//! (E2.1, E2.3, E2.4, E2.5).

use std::time::Duration;

use crate::support::{eventually, now_secs, Stack};

/// Exit status of `capacity_exhausted`.
const CAPACITY_EXHAUSTED: i32 = 23;
/// Exit status of `invitation_refused`.
const INVITATION_REFUSED: i32 = 24;
/// Exit status of `invitations_disabled`.
const INVITATIONS_DISABLED: i32 = 25;

/// The shortest lifetime the controller accepts.
const SHORT_TTL: &str = "60";

/// With one slot: another key presenting A's invitation, a revoked
/// invitation, an expired one, the slot taken (the loser's invitation stays
/// `issued`), and invitations disabled are each refused and change nothing
/// they should not; a rerun `join` by an active member is harmless.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one node walked through every refusal in turn; the order matters"
)]
fn admission_refusals_change_nothing() {
    let stack = Stack::fresh(&["membership.max_tenants=1"]);
    // Issued first so its minute runs while the other cases are checked.
    let late = stack.new_tenant("late");
    let late_json = stack
        .admin(&[
            "--json",
            "invite",
            "create",
            &late.did,
            "--expires-in",
            SHORT_TTL,
        ])
        .ok()
        .json();
    let late_invitation = late_json["invitation"].as_str().expect("id").to_owned();
    let late_expiry = late_json["expires_at"].as_u64().expect("expires_at");

    let a = stack.new_tenant("a");
    let stranger = stack.new_tenant("stranger");
    let invitation_a = stack.invite(&a);

    // Another key presenting A's invitation: the uniform refusal.
    let run = stack
        .join(&stranger, &invitation_a, &[])
        .code(INVITATION_REFUSED);
    assert!(
        run.text().contains("invitation cannot be redeemed"),
        "{run}"
    );
    assert_eq!(stack.invitation_state(&invitation_a), "issued");
    assert_eq!(stack.members()["used"], 0);

    // A revoked invitation: the invitee is told it was revoked.
    let revoked = stack.new_tenant("revoked");
    let invitation_r = stack.invite(&revoked);
    stack
        .admin(&["--json", "invite", "revoke", &invitation_r])
        .ok();
    assert_eq!(stack.invitation_state(&invitation_r), "revoked");
    let run = stack
        .join(&revoked, &invitation_r, &[])
        .code(INVITATION_REFUSED);
    assert!(run.text().contains("revoked"), "{run}");
    assert_eq!(stack.invitation_state(&invitation_r), "revoked");
    assert_eq!(stack.members()["used"], 0);

    // A takes the only slot.
    let first = stack.join(&a, &invitation_a, &[]).ok().json();
    assert_eq!(first["state"], "active", "{first}");
    let before = stack.members();
    // Rerunning `join` for an active member redeems nothing and changes no
    // membership.
    let again = stack.join(&a, &invitation_a, &[]).ok().json();
    assert_eq!(again["state"], "active", "{again}");
    assert_eq!(again["redeemed"], false, "{again}");
    assert_eq!(stack.members(), before, "a rerun join is harmless");
    assert_eq!(stack.invitation_state(&invitation_a), "redeemed");

    // The loser of the last slot: 409 capacity_exhausted, invitation still
    // issued, no membership.
    let loser = stack.new_tenant("loser");
    let invitation_q = stack.invite(&loser);
    let run = stack
        .join(&loser, &invitation_q, &[])
        .code(CAPACITY_EXHAUSTED);
    assert!(run.text().contains("capacity_exhausted"), "{run}");
    assert_eq!(stack.invitation_state(&invitation_q), "issued");
    assert_eq!(stack.member_state(&loser.did), None);
    assert_eq!(stack.members()["used"], 1);

    // Invitations disabled: no new invitation, no redemption, and the
    // existing member keeps working.
    stack
        .admin(&[
            "config",
            "apply",
            "--set",
            "membership.invitations_enabled=false",
            "--set",
            "membership.max_tenants=2",
            "--yes",
        ])
        .ok();
    let refused = stack.new_tenant("refused");
    let run = stack
        .admin(&["invite", "create", &refused.did])
        .code(INVITATIONS_DISABLED);
    assert!(run.text().contains("invitations_disabled"), "{run}");
    let run = stack
        .join(&loser, &invitation_q, &[])
        .code(INVITATIONS_DISABLED);
    assert!(run.text().contains("invitations_disabled"), "{run}");
    assert_eq!(stack.invitation_state(&invitation_q), "issued");
    assert_eq!(stack.member_state(&loser.did), None);
    stack.put(&a, "still-here.txt", b"still working").ok();
    assert_eq!(
        stack.get(&a, "still-here.txt").expect("A reads"),
        b"still working"
    );

    // Re-enabled, the loser's untouched invitation redeems into the slot
    // the configuration now allows.
    stack
        .admin(&[
            "config",
            "apply",
            "--set",
            "membership.invitations_enabled=true",
            "--yes",
        ])
        .ok();
    let run = stack.join(&loser, &invitation_q, &[]).ok().json();
    assert_eq!(run["state"], "active", "{run}");
    assert_eq!(stack.members()["used"], 2);

    // The short invitation expires: its invitee is told so. Its expiry is
    // checked before capacity, so the full node does not mask it.
    eventually(
        "the short invitation to expire",
        Duration::from_secs(90),
        || (now_secs() > late_expiry).then_some(()),
    );
    assert_eq!(stack.invitation_state(&late_invitation), "expired");
    let run = stack
        .join(&late, &late_invitation, &[])
        .code(INVITATION_REFUSED);
    assert!(run.text().contains("expired"), "{run}");
    assert_eq!(stack.member_state(&late.did), None);
}
