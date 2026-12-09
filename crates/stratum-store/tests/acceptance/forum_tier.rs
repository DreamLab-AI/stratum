//! Forum tier, slice S2 (`docs/expectations/forum-tier.md`): a steward's
//! invitation is issued only within the free capacity, counted and inserted
//! in one immediate transaction (FT38, FT39), recorded with the steward as
//! issuer and actor.

use std::sync::{Arc, Barrier};

use stratum_node_core::{DidNostr, EventId, InvitationId, Sha256Digest};
use stratum_store::{
    Admission, Intake, InvitationError, InvitationState, Mutation, NewInvitation, Outcome, PodData,
    Redemption, Store, StoredResponse, WorkspaceEvidence,
};

use crate::common::{admin, at, audit_len, bound, did, fixture, op, raw};

fn steward() -> DidNostr {
    did(70)
}

fn new_invitation(id: u8, subject: DidNostr, expires: u64) -> NewInvitation {
    NewInvitation {
        id: InvitationId::from_bytes([id; 16]),
        subject,
        expires_at: at(expires),
        pod_data: PodData::Absent,
        workspace: WorkspaceEvidence::Absent,
    }
}

/// A mutation by `actor`; its event ID is offset by 100 so that it cannot
/// collide with the events the bound fixture stored.
fn mutation(event: u8, actor: DidNostr, time: u64) -> Mutation {
    Mutation::new(EventId::from_bytes([event + 100; 32]), actor, at(time))
        .with_operation_id(op(&format!("steward-{event}")))
        .with_request_sha256(Sha256Digest::of(&[event]))
}

fn created() -> StoredResponse {
    StoredResponse::new(201, b"{\"issued\":true}".to_vec())
}

fn steward_issue(
    store: &mut Store,
    event: u8,
    id: u8,
    subject: DidNostr,
    max: u32,
) -> Result<Outcome<stratum_store::Invitation>, InvitationError> {
    store.issue_steward_invitation(
        &mutation(event, steward(), 20),
        &new_invitation(id, subject, 20 + 3600),
        max,
        |_| created(),
    )
}

fn invitation_rows(store: &Store) -> i64 {
    raw(store.path())
        .query_row("SELECT count(*) FROM invitation", [], |row| row.get(0))
        .expect("count")
}

fn replay_rows(store: &Store) -> i64 {
    raw(store.path())
        .query_row("SELECT count(*) FROM request", [], |row| row.get(0))
        .expect("count")
}

fn last_audit_record(store: &Store) -> String {
    let record: Vec<u8> = raw(store.path())
        .query_row(
            "SELECT record FROM audit ORDER BY seq DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .expect("an audit record");
    String::from_utf8(record).expect("audit records are text")
}

/// FT31 (store half): a steward's invitation records the steward as its
/// issuer, and its audit record names the steward as actor with
/// `via: steward`; a resend by event ID or operation ID returns the stored
/// response and issues nothing new (FT32).
#[test]
fn ft31_a_stewards_invitation_names_the_steward_as_issuer_and_actor() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    let outcome = steward_issue(&mut store, 1, 1, did(20), 4).expect("issued");
    let Outcome::Fresh { value, response } = outcome else {
        panic!("a fresh issue");
    };
    assert_eq!(value.issuer(), steward(), "issuer");
    assert_eq!(value.state(at(21)), InvitationState::Issued, "issued");
    assert_eq!(response.status(), 201, "the caller's response is stored");
    let record = last_audit_record(&store);
    assert!(record.contains("invitation.issued"), "{record}");
    assert!(record.contains(&steward().to_string()), "actor: {record}");
    assert!(record.contains("\"via\":\"steward\""), "via: {record}");

    let rows = (invitation_rows(&store), audit_len(&store));
    for again in [
        steward_issue(&mut store, 1, 9, did(20), 4),
        // Another event, the same operation and body: a re-signed retry.
        store.issue_steward_invitation(
            &Mutation::new(EventId::from_bytes([202; 32]), steward(), at(25))
                .with_operation_id(op("steward-1"))
                .with_request_sha256(Sha256Digest::of(&[1])),
            &new_invitation(9, did(20), 25 + 3600),
            4,
            |_| created(),
        ),
    ] {
        let outcome = again.expect("replayed");
        assert!(
            matches!(outcome, Outcome::Replayed(_)),
            "replayed: {outcome:?}"
        );
    }
    assert_eq!(
        (invitation_rows(&store), audit_len(&store)),
        rows,
        "nothing new issued"
    );
}

/// FT38: with no free capacity (members holding a slot plus issued,
/// unexpired invitations equal `max_tenants`) a steward's issue is
/// `NoCapacity` and nothing is written; expired, revoked and redeemed
/// invitations do not count; the administrator's own issue is not held to
/// the rule; a resend of an issue committed before the node filled still
/// gets its stored response.
#[test]
fn ft38_no_free_capacity_refuses_the_steward_and_writes_nothing() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    // One member holding a slot, through an administrator's invitation.
    let admin_issue = |store: &mut Store, event: u8, id: u8, subject: DidNostr, expires: u64| {
        store
            .issue_invitation(
                &mutation(event, admin(), 10),
                &new_invitation(id, subject, expires),
                |_| StoredResponse::new(200, b"{}".to_vec()),
            )
            .expect("administrator issue")
    };
    admin_issue(&mut store, 10, 10, did(30), 10 + 3600);
    let admission = Admission {
        invitation: InvitationId::from_bytes([10; 16]),
        pod_url: format!("https://stratum.example/pods/{}/", did(30).to_hex()),
        operation_id: op("admission-10"),
        max_tenants: 3,
        intake: Intake::Open,
        pod_data: PodData::Absent,
        workspace: WorkspaceEvidence::Absent,
    };
    let redeemed = store
        .redeem(
            &Mutation::new(EventId::from_bytes([211; 32]), did(30), at(15))
                .with_request_sha256(Sha256Digest::of(&[11])),
            &admission,
            |_| StoredResponse::new(200, b"{}".to_vec()),
        )
        .expect("redeemed");
    assert!(matches!(redeemed, Redemption::Admitted { .. }), "a member");
    // An invitation that has expired by the steward's request (at 20)
    // counts for nothing, nor does a revoked one.
    admin_issue(&mut store, 12, 12, did(31), 19);
    admin_issue(&mut store, 13, 13, did(32), 10 + 3600);
    store
        .revoke_invitation(
            &mutation(14, admin(), 16),
            InvitationId::from_bytes([13; 16]),
            |_| StoredResponse::new(200, b"{}".to_vec()),
        )
        .expect("revoked");

    // Free capacity of 3: one member; the steward may issue two.
    steward_issue(&mut store, 1, 1, did(21), 3).expect("first of two");
    steward_issue(&mut store, 2, 2, did(22), 3).expect("second of two");
    let before = (
        invitation_rows(&store),
        audit_len(&store),
        replay_rows(&store),
    );
    let refused = steward_issue(&mut store, 3, 3, did(23), 3).expect_err("no capacity");
    assert_eq!(
        refused,
        InvitationError::NoCapacity { max: 3 },
        "the refusal"
    );
    assert_eq!(
        (
            invitation_rows(&store),
            audit_len(&store),
            replay_rows(&store)
        ),
        before,
        "nothing written: no invitation, no audit record, no stored response"
    );
    // The same operation can succeed later, once there is room.
    let more = steward_issue(&mut store, 3, 3, did(23), 4).expect("room now");
    assert!(
        matches!(more, Outcome::Fresh { .. }),
        "fresh once there is room"
    );

    // A resend of a committed issue, with the node now full: stored answer.
    let resend = steward_issue(&mut store, 1, 1, did(21), 1).expect("replayed");
    assert!(
        matches!(resend, Outcome::Replayed(_)),
        "replayed, not refused"
    );

    // The administrator is not held to the rule.
    let outcome = admin_issue(&mut store, 15, 15, did(24), 10 + 3600);
    assert!(
        matches!(outcome, Outcome::Fresh { .. }),
        "administrator issues"
    );
}

/// FT39: two steward requests on two handles racing for the last free
/// slot: exactly one is issued and the other is `NoCapacity`. The issue
/// counts and inserts in one immediate transaction. Run many times.
#[test]
fn ft39_two_stewards_racing_for_the_last_slot_get_one_invitation() {
    for round in 0..40u8 {
        let fx = fixture();
        let (store, _) = bound(&fx.path);
        drop(store);
        let barrier = Arc::new(Barrier::new(2));
        let racers: Vec<_> = [(1u8, did(21)), (2u8, did(22))]
            .into_iter()
            .map(|(event, subject)| {
                let path = fx.path.clone();
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    let mut handle = Store::open(&path).expect("open handle");
                    barrier.wait();
                    steward_issue(&mut handle, event, event, subject, 1)
                })
            })
            .collect();
        let results: Vec<_> = racers
            .into_iter()
            .map(|racer| racer.join().expect("racer"))
            .collect();
        let issued = results
            .iter()
            .filter(|r| matches!(r, Ok(Outcome::Fresh { .. })))
            .count();
        let refused = results
            .iter()
            .filter(|r| matches!(r, Err(InvitationError::NoCapacity { max: 1 })))
            .count();
        assert_eq!((issued, refused), (1, 1), "round {round}: {results:?}");
        let store = Store::open(&fx.path).expect("reopen");
        assert_eq!(invitation_rows(&store), 1, "round {round}: one invitation");
    }
}
