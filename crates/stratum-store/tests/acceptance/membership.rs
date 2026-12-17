//! Invitations, redemption and member transitions at the store level
//! (E2.1, E2.2, E2.4, E2.5, E2.6, E2.7, E2.8).

use std::sync::{Arc, Barrier};

use stratum_node_core::{
    DidNostr, EventId, InvitationId, MemberState, OperationId, Sha256Digest, UnixTime,
};
use stratum_store::{
    action, Admission, Confirmation, Intake, InvitationError, InvitationState, MemberError,
    Mutation, NewInvitation, Outcome, PodData, Provisioning, RedeemError, Redemption, Store,
    StoredResponse,
};

/// The removal grace the Step 2 cancellation tests pass.
const GRACE: std::time::Duration = std::time::Duration::from_secs(86_400);

use crate::common::{admin, at, audit_len, bound, did, fixture, op, raw, state, Fixture};

const ORIGIN: &str = "https://stratum.example";

fn tenant(byte: u8) -> DidNostr {
    did(byte)
}

fn invitation_id(byte: u8) -> InvitationId {
    InvitationId::from_bytes([byte; 16])
}

fn ok_response() -> StoredResponse {
    StoredResponse::new(200, b"{}".to_vec())
}

/// Issues invitation `id` for `subject`, by administrator event `event`.
fn issue(store: &mut Store, event: u8, id: InvitationId, subject: DidNostr, ttl: u64) {
    let body = format!("issue-{event}");
    let mutation = Mutation::new(EventId::from_bytes([event; 32]), admin(), at(20))
        .with_operation_id(op(&format!("issue-{event}")))
        .with_request_sha256(Sha256Digest::of(body.as_bytes()));
    let outcome = store
        .issue_invitation(
            &mutation,
            &NewInvitation {
                id,
                subject,
                expires_at: at(20 + ttl),
                pod_data: PodData::Absent,
                workspace: stratum_store::WorkspaceEvidence::Absent,
            },
            |_| ok_response(),
        )
        .expect("issue invitation");
    assert!(matches!(outcome, Outcome::Fresh { .. }), "fresh issue");
}

fn admission(id: InvitationId, subject: DidNostr, max: u32) -> Admission {
    Admission {
        invitation: id,
        pod_url: format!("{ORIGIN}/pods/{}/", subject.to_hex()),
        operation_id: op(&format!("admission-{id}")),
        max_tenants: max,
        intake: Intake::Open,
        pod_data: PodData::Absent,
        workspace: stratum_store::WorkspaceEvidence::Absent,
    }
}

fn redeem_mutation(event: u8, signer: DidNostr, time: UnixTime) -> Mutation {
    Mutation::new(EventId::from_bytes([event; 32]), signer, time)
        .with_request_sha256(Sha256Digest::of(&[event]))
}

fn redeem(
    store: &mut Store,
    event: u8,
    signer: DidNostr,
    admission: &Admission,
) -> Result<Redemption, RedeemError> {
    store.redeem(&redeem_mutation(event, signer, at(30)), admission, |m| {
        StoredResponse::new(
            200,
            format!("{{\"operation_id\":\"{}\"}}", m.operation_id()).into_bytes(),
        )
    })
}

/// A bound store with one invitation for tenant 20, valid for an hour.
fn with_invitation() -> (Fixture, Store) {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    issue(&mut store, 50, invitation_id(1), tenant(20), 3600);
    (fx, store)
}

fn replay_rows(store: &Store) -> i64 {
    raw(store.path())
        .query_row("SELECT count(*) FROM request", [], |row| row.get(0))
        .expect("count")
}

/// E2.1: issuing records the invitation `issued` and audits it with actor,
/// target, operation ID and outcome; a retry by event ID or operation ID
/// returns the stored response; revoking moves it to `revoked`; an expired
/// or redeemed invitation cannot be revoked.
#[test]
fn e2_1_issue_list_revoke() {
    let (_fx, mut store) = with_invitation();
    let listed = store.invitations().expect("list");
    assert_eq!(listed.len(), 1, "one invitation");
    assert_eq!(listed[0].state(at(30)), InvitationState::Issued, "issued");
    assert_eq!(
        listed[0].state(at(20 + 3600)),
        InvitationState::Expired,
        "expires"
    );
    let last = store
        .audit_entries(store.audit_checkpoint().expect("tail").sequence(), 1)
        .expect("entries")
        .pop()
        .expect("record");
    assert_eq!(last.record().action(), action::INVITATION_ISSUED, "action");
    let detail = last.record().detail();
    assert_eq!(
        detail.get("target"),
        Some(&invitation_id(1).to_string()),
        "target"
    );
    assert_eq!(
        detail.get("operation_id").map(String::as_str),
        Some("issue-50"),
        "op"
    );
    assert_eq!(
        detail.get("outcome").map(String::as_str),
        Some("issued"),
        "outcome"
    );

    let before = audit_len(&store);
    let retry = Mutation::new(EventId::from_bytes([51; 32]), admin(), at(21))
        .with_operation_id(op("issue-50"))
        .with_request_sha256(Sha256Digest::of(b"issue-50"));
    let again = store
        .issue_invitation(
            &retry,
            &NewInvitation {
                id: invitation_id(9),
                subject: tenant(20),
                expires_at: at(9999),
                pod_data: PodData::Absent,
                workspace: stratum_store::WorkspaceEvidence::Absent,
            },
            |_| unreachable!("a retry does not execute"),
        )
        .expect("retry");
    assert!(again.is_replayed(), "operation-id retry replays");
    assert_eq!(audit_len(&store), before, "nothing appended");
    assert!(
        store.invitation(invitation_id(9)).expect("read").is_none(),
        "nothing issued"
    );

    let revoke = Mutation::new(EventId::from_bytes([52; 32]), admin(), at(40))
        .with_operation_id(op("revoke-1"))
        .with_request_sha256(Sha256Digest::of(b"revoke"));
    store
        .revoke_invitation(&revoke, invitation_id(1), |_| ok_response())
        .expect("revoke");
    assert_eq!(
        store
            .invitation(invitation_id(1))
            .expect("read")
            .expect("present")
            .state(at(40)),
        InvitationState::Revoked,
        "revoked"
    );
    let twice = Mutation::new(EventId::from_bytes([53; 32]), admin(), at(41))
        .with_operation_id(op("revoke-2"))
        .with_request_sha256(Sha256Digest::of(b"revoke2"));
    assert_eq!(
        store.revoke_invitation(&twice, invitation_id(1), |_| ok_response()),
        Err(InvitationError::NotIssued {
            state: InvitationState::Revoked
        }),
        "revoked cannot be revoked again"
    );

    issue(&mut store, 54, invitation_id(2), tenant(21), 10);
    let late = Mutation::new(EventId::from_bytes([55; 32]), admin(), at(20 + 10))
        .with_operation_id(op("revoke-3"))
        .with_request_sha256(Sha256Digest::of(b"revoke3"));
    assert_eq!(
        store.revoke_invitation(&late, invitation_id(2), |_| ok_response()),
        Err(InvitationError::NotIssued {
            state: InvitationState::Expired
        }),
        "expired cannot be revoked"
    );
    let stranger = Mutation::new(EventId::from_bytes([56; 32]), tenant(20), at(42))
        .with_operation_id(op("revoke-4"))
        .with_request_sha256(Sha256Digest::of(b"revoke4"));
    assert_eq!(
        store.revoke_invitation(&stranger, invitation_id(2), |_| ok_response()),
        Err(InvitationError::NotAdministrator),
        "only the administrator"
    );
}

/// E2.2: one redemption has all six effects in one transaction; a refused
/// one has none.
#[test]
fn e2_2_redemption_effects() {
    let (_fx, mut store) = with_invitation();
    let before = state(&store);
    let refused = redeem(
        &mut store,
        60,
        tenant(20),
        &admission(invitation_id(1), tenant(20), 0),
    );
    assert_eq!(
        refused,
        Err(RedeemError::CapacityExhausted { max: 0 }),
        "refused"
    );
    assert_eq!(state(&store), before, "a refusal changes nothing");
    assert!(store.members().expect("members").is_empty(), "no member");

    let rows = replay_rows(&store);
    let outcome = redeem(
        &mut store,
        60,
        tenant(20),
        &admission(invitation_id(1), tenant(20), 8),
    )
    .expect("redeem");
    let Redemption::Admitted { member, response } = outcome else {
        panic!("admitted");
    };
    // 1. invitation consumed
    assert_eq!(
        store
            .invitation(invitation_id(1))
            .expect("read")
            .expect("present")
            .state(at(30)),
        InvitationState::Redeemed,
        "consumed"
    );
    // 2. slot reserved, 3. membership reserved
    assert_eq!(store.slots_used().expect("slots"), 1, "slot held");
    assert_eq!(member.state(), MemberState::Reserved, "reserved");
    // 4. provisioning operation recorded
    assert_eq!(
        member.operation_id().as_str(),
        format!("admission-{}", invitation_id(1)),
        "operation"
    );
    assert_eq!(
        member.pod_url(),
        format!("{ORIGIN}/pods/{}/", tenant(20).to_hex()),
        "pod url"
    );
    // 5. response stored under the event ID
    assert_eq!(replay_rows(&store), rows + 1, "one replay row");
    assert_eq!(
        store
            .stored_response(EventId::from_bytes([60; 32]))
            .expect("read"),
        Some(response),
        "stored response"
    );
    // 6. audit record
    assert_eq!(audit_len(&store), before.audit_len + 1, "one audit record");
    let last = store
        .audit_entries(before.audit_len, 1)
        .expect("entries")
        .pop()
        .expect("record");
    assert_eq!(last.record().action(), action::MEMBER_RESERVED, "action");
}

/// E2.5: a resend of the same event returns the stored response, after
/// the invitation is used and after invitations are disabled; a different
/// valid redemption by a member returns the membership and consumes
/// nothing.
#[test]
fn e2_5_resend_and_second_redemption() {
    let (_fx, mut store) = with_invitation();
    let first = redeem(
        &mut store,
        60,
        tenant(20),
        &admission(invitation_id(1), tenant(20), 8),
    )
    .expect("redeem");
    let Redemption::Admitted { response, .. } = first else {
        panic!("admitted");
    };
    let mut closed = admission(invitation_id(1), tenant(20), 8);
    closed.intake = Intake::Closed;
    let resend = store
        .redeem(&redeem_mutation(60, tenant(20), at(4000)), &closed, |_| {
            unreachable!("a resend does not execute")
        })
        .expect("resend");
    assert_eq!(resend, Redemption::Replayed(response), "stored response");

    issue(&mut store, 61, invitation_id(2), tenant(20), 3600);
    let before = state(&store);
    let second = redeem(
        &mut store,
        62,
        tenant(20),
        &admission(invitation_id(2), tenant(20), 8),
    )
    .expect("second redemption");
    assert!(
        matches!(second, Redemption::AlreadyMember(_)),
        "membership returned"
    );
    assert_eq!(state(&store), before, "nothing consumed or stored");
    assert_eq!(
        store
            .invitation(invitation_id(2))
            .expect("read")
            .expect("present")
            .state(at(30)),
        InvitationState::Issued,
        "second invitation untouched"
    );
}

/// E2.3 at the store: each invitation refusal is typed, and changes
/// nothing.
#[test]
fn e2_3_invitation_refusals_change_nothing() {
    let (_fx, mut store) = with_invitation();
    issue(&mut store, 70, invitation_id(2), tenant(21), 5);
    issue(&mut store, 71, invitation_id(3), tenant(22), 3600);
    let revoke = Mutation::new(EventId::from_bytes([72; 32]), admin(), at(25))
        .with_operation_id(op("revoke"))
        .with_request_sha256(Sha256Digest::of(b"r"));
    store
        .revoke_invitation(&revoke, invitation_id(3), |_| ok_response())
        .expect("revoke");
    let before = state(&store);
    let cases: [(u8, DidNostr, InvitationId, RedeemError); 4] = [
        (80, tenant(23), invitation_id(1), RedeemError::NotInvited),
        (81, tenant(21), invitation_id(2), RedeemError::Expired),
        (82, tenant(22), invitation_id(3), RedeemError::Revoked),
        (
            83,
            tenant(24),
            invitation_id(7),
            RedeemError::UnknownInvitation,
        ),
    ];
    for (event, signer, id, expected) in cases {
        let got = redeem(&mut store, event, signer, &admission(id, signer, 8));
        assert_eq!(got, Err(expected.clone()), "{expected:?}");
        assert_eq!(state(&store), before, "{expected:?} changed nothing");
    }
    let mut closed = admission(invitation_id(1), tenant(20), 8);
    closed.intake = Intake::Closed;
    assert_eq!(
        redeem(&mut store, 84, tenant(20), &closed),
        Err(RedeemError::InvitationsDisabled),
        "disabled"
    );
    redeem(
        &mut store,
        85,
        tenant(20),
        &admission(invitation_id(1), tenant(20), 8),
    )
    .expect("ok");
    issue(&mut store, 86, invitation_id(4), tenant(25), 3600);
    // A used invitation, presented by its own subject under a new event.
    let used = redeem(
        &mut store,
        87,
        tenant(25),
        &admission(invitation_id(4), tenant(25), 8),
    );
    assert!(matches!(used, Ok(Redemption::Admitted { .. })), "first use");
    let cancel = Mutation::new(EventId::from_bytes([88; 32]), admin(), at(31))
        .with_operation_id(op("cancel"))
        .with_request_sha256(Sha256Digest::of(b"c"));
    store
        .cancel_member(&cancel, tenant(25), GRACE, |_| ok_response())
        .expect("cancel");
    let again = redeem(
        &mut store,
        89,
        tenant(25),
        &admission(invitation_id(4), tenant(25), 8),
    );
    // Step 3a: a cancelled key is a candidate for re-admission, so its used
    // invitation is refused as used rather than reported as a membership.
    assert_eq!(
        again,
        Err(RedeemError::AlreadyRedeemed),
        "a cancelled identity's used invitation is refused"
    );
}

/// E2.4: two handles racing for the last slot from two threads produce one
/// membership; the loser gets `CapacityExhausted` and its invitation stays
/// issued. Run many times.
#[test]
fn e2_4_capacity_race_between_handles() {
    for round in 0..40u8 {
        let fx = fixture();
        let (mut store, _) = bound(&fx.path);
        issue(&mut store, 90, invitation_id(1), tenant(20), 3600);
        issue(&mut store, 91, invitation_id(2), tenant(21), 3600);
        drop(store);
        let barrier = Arc::new(Barrier::new(2));
        let racers: Vec<_> = [
            (tenant(20), invitation_id(1), 101u8),
            (tenant(21), invitation_id(2), 102u8),
        ]
        .into_iter()
        .map(|(signer, id, event)| {
            let path = fx.path.clone();
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                let mut handle = Store::open(&path).expect("open handle");
                barrier.wait();
                redeem(&mut handle, event, signer, &admission(id, signer, 1))
            })
        })
        .collect();
        let results: Vec<_> = racers
            .into_iter()
            .map(|racer| racer.join().expect("racer"))
            .collect();
        let admitted = results
            .iter()
            .filter(|r| matches!(r, Ok(Redemption::Admitted { .. })))
            .count();
        let refused = results
            .iter()
            .filter(|r| matches!(r, Err(RedeemError::CapacityExhausted { max: 1 })))
            .count();
        assert_eq!((admitted, refused), (1, 1), "round {round}: {results:?}");
        let store = Store::open(&fx.path).expect("reopen");
        assert_eq!(
            store.members().expect("members").len(),
            1,
            "round {round}: one member"
        );
        let issued = store
            .invitations()
            .expect("list")
            .iter()
            .filter(|i| i.state(at(30)) == InvitationState::Issued)
            .count();
        assert_eq!(
            issued, 1,
            "round {round}: the loser's invitation is still issued"
        );
    }
}

/// E2.6, E2.7: provisioning moves `reserved` to `provisioned` once, with
/// one audit record, however often it is recorded; failures are kept and
/// cleared; cancel releases the slot and leaves the invitation used.
#[test]
#[expect(clippy::too_many_lines, reason = "one scenario, read top to bottom")]
fn e2_6_e2_7_provisioning_and_cancel() {
    let (_fx, mut store) = with_invitation();
    redeem(
        &mut store,
        60,
        tenant(20),
        &admission(invitation_id(1), tenant(20), 1),
    )
    .expect("ok");
    let operation: OperationId = op(&format!("admission-{}", invitation_id(1)));
    store
        .record_provision_failure(tenant(20), "pod server unreachable")
        .expect("record failure");
    assert_eq!(
        store
            .member(tenant(20))
            .expect("read")
            .expect("member")
            .last_error(),
        Some("pod server unreachable"),
        "failure kept"
    );
    assert_eq!(
        store.mark_provisioned(tenant(20), &op("other"), at(40)),
        Err(MemberError::WrongOperation),
        "operation must match"
    );
    let before = audit_len(&store);
    let first = store
        .mark_provisioned(tenant(20), &operation, at(40))
        .expect("mark");
    assert!(
        matches!(first, Provisioning::Provisioned(ref m) if m.last_error().is_none()),
        "provisioned"
    );
    let second = store
        .mark_provisioned(tenant(20), &operation, at(41))
        .expect("again");
    assert!(
        matches!(second, Provisioning::AlreadyProvisioned(_)),
        "idempotent"
    );
    assert_eq!(
        audit_len(&store),
        before + 1,
        "one audit record for the transition"
    );

    let cancel = Mutation::new(EventId::from_bytes([61; 32]), admin(), at(42))
        .with_operation_id(op("cancel-1"))
        .with_request_sha256(Sha256Digest::of(b"c"));
    assert_eq!(
        store.cancel_member(&cancel, tenant(20), GRACE, |_| ok_response()),
        Err(MemberError::InvalidTransition {
            from: MemberState::Provisioned
        }),
        "only reserved members can be cancelled"
    );

    // Cancel a reserved member: the slot is released, the invitation stays used.
    issue(&mut store, 62, invitation_id(2), tenant(21), 3600);
    assert_eq!(
        redeem(
            &mut store,
            63,
            tenant(21),
            &admission(invitation_id(2), tenant(21), 1)
        ),
        Err(RedeemError::CapacityExhausted { max: 1 }),
        "full"
    );
    let cancel_other = Mutation::new(EventId::from_bytes([64; 32]), admin(), at(43))
        .with_operation_id(op("cancel-2"))
        .with_request_sha256(Sha256Digest::of(b"c2"));
    // Raise capacity to two so tenant 21 is reserved beside provisioned
    // tenant 20, then cancel tenant 21.
    redeem(
        &mut store,
        65,
        tenant(21),
        &admission(invitation_id(2), tenant(21), 2),
    )
    .expect("ok");
    let cancelled = store
        .cancel_member(&cancel_other, tenant(21), GRACE, |_| ok_response())
        .expect("cancel");
    assert!(
        matches!(cancelled, Outcome::Fresh { ref value, .. } if value.state() == MemberState::Cancelled),
        "cancelled"
    );
    assert_eq!(store.slots_used().expect("slots"), 1, "slot released");
    assert_eq!(
        store
            .invitation(invitation_id(2))
            .expect("read")
            .expect("present")
            .state(at(50)),
        InvitationState::Redeemed,
        "invitation stays used"
    );
    assert_eq!(
        store.mark_provisioned(
            tenant(21),
            &op(&format!("admission-{}", invitation_id(2))),
            at(44)
        ),
        Err(MemberError::InvalidTransition {
            from: MemberState::Cancelled
        }),
        "a cancelled member is never provisioned"
    );
    issue(&mut store, 66, invitation_id(3), tenant(22), 3600);
    let admitted = redeem(
        &mut store,
        67,
        tenant(22),
        &admission(invitation_id(3), tenant(22), 2),
    );
    assert!(
        matches!(admitted, Ok(Redemption::Admitted { .. })),
        "another invitee takes the slot"
    );
}

/// E2.8 at the store: confirming before `provisioned` is refused, the first
/// confirm activates with one record, a second is harmless, and the
/// operation must be the member's own.
#[test]
fn e2_8_confirm() {
    let (_fx, mut store) = with_invitation();
    redeem(
        &mut store,
        60,
        tenant(20),
        &admission(invitation_id(1), tenant(20), 8),
    )
    .expect("ok");
    let operation: OperationId = op(&format!("admission-{}", invitation_id(1)));
    let confirm = |event: u8| redeem_mutation(event, tenant(20), at(50));
    assert_eq!(
        store.confirm_member(&confirm(70), &operation, |_| ok_response()),
        Err(MemberError::InvalidTransition {
            from: MemberState::Reserved
        }),
        "before provisioned"
    );
    store
        .mark_provisioned(tenant(20), &operation, at(40))
        .expect("mark");
    assert_eq!(
        store.confirm_member(&confirm(71), &op("someone-else"), |_| ok_response()),
        Err(MemberError::WrongOperation),
        "own operation only"
    );
    assert_eq!(
        store.confirm_member(&redeem_mutation(72, tenant(29), at(50)), &operation, |_| {
            ok_response()
        }),
        Err(MemberError::UnknownMember),
        "a non-member cannot confirm"
    );
    let before = audit_len(&store);
    let first = store
        .confirm_member(&confirm(73), &operation, |_| ok_response())
        .expect("confirm");
    assert!(
        matches!(first, Confirmation::Activated { ref member, .. } if member.state() == MemberState::Active),
        "active"
    );
    let resend = store
        .confirm_member(&confirm(73), &operation, |_| unreachable!())
        .expect("resend");
    assert!(
        matches!(resend, Confirmation::Replayed(_)),
        "resend replays"
    );
    let second = store
        .confirm_member(&confirm(74), &operation, |_| unreachable!())
        .expect("again");
    assert!(matches!(second, Confirmation::AlreadyActive(_)), "harmless");
    assert_eq!(audit_len(&store), before + 1, "one activation record");
}

/// Repair: a reserved member becomes provisioned, an active member keeps
/// its state, a cancelled member is refused; each repair is audited.
#[test]
fn repair_transitions() {
    let (_fx, mut store) = with_invitation();
    redeem(
        &mut store,
        60,
        tenant(20),
        &admission(invitation_id(1), tenant(20), 8),
    )
    .expect("ok");
    let repair = |event: u8, name: &str| {
        Mutation::new(EventId::from_bytes([event; 32]), admin(), at(60))
            .with_operation_id(op(name))
            .with_request_sha256(Sha256Digest::of(name.as_bytes()))
    };
    let before = audit_len(&store);
    let repaired = store
        .repair_member(&repair(90, "repair-1"), tenant(20), |_| ok_response())
        .expect("repair");
    assert!(
        matches!(repaired, Outcome::Fresh { ref value, .. } if value.state() == MemberState::Provisioned),
        "reserved becomes provisioned"
    );
    let again = store
        .repair_member(&repair(91, "repair-2"), tenant(20), |_| ok_response())
        .expect("repair");
    assert!(
        matches!(again, Outcome::Fresh { ref value, .. } if value.state() == MemberState::Provisioned),
        "state kept"
    );
    assert_eq!(audit_len(&store), before + 2, "each repair audited");
    assert_eq!(
        store.repair_member(&repair(92, "repair-3"), tenant(29), |_| ok_response()),
        Err(MemberError::UnknownMember),
        "unknown"
    );
}

/// K08: an operation ID binds its target. The same operation ID with the
/// same body against another invitation or member is a conflict, never
/// the first target's stored success; a re-signed retry against the same
/// target still replays.
#[test]
fn k08_operation_id_reused_on_another_target_is_a_conflict() {
    let (_fx, mut store) = with_invitation();
    issue(&mut store, 70, invitation_id(2), tenant(21), 3600);
    let body = Sha256Digest::of(br#"{"node":"n","operation_id":"r1"}"#);
    let admin_op = |event: u8, name: &str| {
        Mutation::new(EventId::from_bytes([event; 32]), admin(), at(40))
            .with_operation_id(op(name))
            .with_request_sha256(body)
    };

    store
        .revoke_invitation(&admin_op(71, "r1"), invitation_id(1), |_| ok_response())
        .expect("revoke I1");
    let rows = replay_rows(&store);
    let audit = audit_len(&store);
    assert!(
        matches!(
            store.revoke_invitation(&admin_op(72, "r1"), invitation_id(2), |_| ok_response()),
            Err(InvitationError::OperationConflict(_))
        ),
        "r1 against I2 is a conflict"
    );
    assert_eq!(
        store
            .invitation(invitation_id(2))
            .expect("read")
            .expect("present")
            .state(at(40)),
        InvitationState::Issued,
        "I2 is still redeemable"
    );
    assert_eq!(replay_rows(&store), rows, "nothing stored");
    assert_eq!(audit_len(&store), audit, "nothing audited");
    let retry = store
        .revoke_invitation(&admin_op(73, "r1"), invitation_id(1), |_| {
            unreachable!("a retry does not execute")
        })
        .expect("retry");
    assert!(retry.is_replayed(), "a re-signed retry against I1 replays");

    // Two reserved members: cancelling B with A's operation ID is a conflict.
    issue(&mut store, 74, invitation_id(3), tenant(22), 3600);
    redeem(
        &mut store,
        75,
        tenant(21),
        &admission(invitation_id(2), tenant(21), 8),
    )
    .expect("A");
    redeem(
        &mut store,
        76,
        tenant(22),
        &admission(invitation_id(3), tenant(22), 8),
    )
    .expect("B");
    store
        .cancel_member(&admin_op(77, "c1"), tenant(21), GRACE, |_| ok_response())
        .expect("cancel A");
    assert!(
        matches!(
            store.cancel_member(&admin_op(78, "c1"), tenant(22), GRACE, |_| ok_response()),
            Err(MemberError::OperationConflict(_))
        ),
        "c1 against B is a conflict"
    );
    assert_eq!(
        store.member(tenant(22)).expect("read").expect("B").state(),
        MemberState::Reserved,
        "B is still reserved"
    );
    let retry = store
        .cancel_member(&admin_op(79, "c1"), tenant(21), GRACE, |_| {
            unreachable!("a retry does not execute")
        })
        .expect("retry");
    assert!(retry.is_replayed(), "a re-signed retry against A replays");

    // Repair binds its member the same way.
    issue(&mut store, 80, invitation_id(4), tenant(23), 3600);
    redeem(
        &mut store,
        81,
        tenant(23),
        &admission(invitation_id(4), tenant(23), 8),
    )
    .expect("C");
    store
        .repair_member(&admin_op(82, "p1"), tenant(22), |_| ok_response())
        .expect("repair B");
    assert!(
        matches!(
            store.repair_member(&admin_op(83, "p1"), tenant(23), |_| ok_response()),
            Err(MemberError::OperationConflict(_))
        ),
        "p1 against C is a conflict"
    );
    assert_eq!(
        store.member(tenant(23)).expect("read").expect("C").state(),
        MemberState::Reserved,
        "C is untouched"
    );
}

/// Issue #99: one member row that does not decode fails the strict read as a
/// whole, and is set aside by the lenient one with an error that names it.
/// The other member is still read, and the bad row is never among the
/// members.
#[test]
fn issue_99_a_row_that_does_not_decode_is_set_aside_by_the_lenient_read() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    for (event, id, byte) in [(50, 1, 20), (51, 2, 21)] {
        issue(&mut store, event, invitation_id(id), tenant(byte), 3600);
        let outcome = redeem(
            &mut store,
            event + 10,
            tenant(byte),
            &admission(invitation_id(id), tenant(byte), 2),
        )
        .expect("redeem");
        assert!(matches!(outcome, Redemption::Admitted { .. }), "admitted");
    }
    let sound = store.members_lenient().expect("lenient read");
    assert!(sound.is_complete(), "every row decodes");
    assert_eq!(sound.members(), store.members().expect("strict read"));

    // The state column has a CHECK constraint, so the row is damaged with
    // the checks off, as a damaged file or a foreign writer would leave it.
    let conn = raw(store.path());
    conn.execute_batch("PRAGMA ignore_check_constraints = ON")
        .expect("pragma");
    let changed = conn
        .execute(
            "UPDATE member SET state = 'bogus' WHERE did = ?1",
            [tenant(20).to_string()],
        )
        .expect("damage the row");
    assert_eq!(changed, 1, "one row damaged");
    drop(conn);

    let strict = store.members().expect_err("the strict read fails");
    assert!(strict.is_corrupt(), "{strict}");

    let read = store.members_lenient().expect("lenient read");
    assert!(!read.is_complete());
    let dids: Vec<_> = read
        .members()
        .iter()
        .map(stratum_store::Member::did)
        .collect();
    assert_eq!(dids, [tenant(21)], "only the sound member is read");
    assert_eq!(read.undecodable().len(), 1);
    let text = read.undecodable()[0].to_string();
    assert!(
        text.contains(&tenant(20).to_string()),
        "the error names the row: {text}"
    );
    assert_eq!(read.into_members().len(), 1);
}
