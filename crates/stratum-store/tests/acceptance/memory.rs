//! Step 4e memory grants in the store: creation and replacement (MG5),
//! revocation by the grantor (MG6), by peer withdrawal (MG7) and by the
//! grantor's archive or removal (MG8), and the schema 6 migration; then
//! the node's own messages, the inbox without content (MG23), one
//! execution per signed request (MG15), the grant checked again when the
//! answer is queued (MG17), the audit of a read (MG22), the asking side's
//! pending requests (MG29, MG30) and pruning.

use std::time::Duration;

use stratum_node_core::{
    DidNostr, EventId, FederationDirection, MemberState, MemoryGrantRevocation, MemoryGrantState,
    MemoryOp, OutboxState, Sha256Digest, UnixTime, MAX_MEMORY_GRANTS_PER_MEMBER,
    MAX_MEMORY_GRANT_SECS, MEMORY_ANSWER_KIND, MEMORY_REQUEST_KIND,
};
use stratum_store::{
    action, Actor, ArchivePolicy, FederationError, InboxCommit, MemoryAnswerCommit, MemoryGrant,
    MemoryGrantError, MemoryRead, MemoryRefusal, MemoryRefusalTally, MemoryRemoteState, Mutation,
    NewArchive, NewInboxMessage, NewMemoryGrant, NewOutboxMessage, NewPeer, Outcome, Removal,
    Store, StoredResponse, DB_SCHEMA_VERSION,
};

use crate::app_keys::admit_active_member;
use crate::common::{admin, at, bound, did, fixture, op, raw};

/// The peer node every test trusts.
fn peer() -> DidNostr {
    did(0x30)
}

/// A distinct event ID per `n`, clear of the ones the fixtures use.
fn event(n: u16) -> EventId {
    let mut bytes = [0xee; 32];
    bytes[..2].copy_from_slice(&n.to_be_bytes());
    EventId::from_bytes(bytes)
}

fn mutation(n: u16, signer: DidNostr, time: UnixTime) -> Mutation {
    Mutation::new(event(n), signer, time)
        .with_operation_id(op(&format!("op-{n}")))
        .with_request_sha256(Sha256Digest::of(&n.to_be_bytes()))
}

fn ok(_: &MemoryGrant) -> StoredResponse {
    StoredResponse::new(201, b"{}".to_vec())
}

fn trust(store: &mut Store, n: u16, directions: FederationDirection, kinds: &[u16]) {
    store
        .upsert_federation_peer(
            &mutation(n, admin(), at(40)),
            &NewPeer {
                peer: peer(),
                relay_url: "wss://relay.stratum.example:7469".to_owned(),
                directions,
                allowed_kinds: kinds.to_vec(),
            },
            |_| StoredResponse::new(200, b"{}".to_vec()),
        )
        .expect("trust the peer");
}

fn trust_for_memory(store: &mut Store, n: u16) {
    trust(
        store,
        n,
        FederationDirection::Both,
        &[14, MEMORY_REQUEST_KIND, MEMORY_ANSWER_KIND],
    );
}

fn new_grant(grantee: DidNostr, namespaces: &[&str]) -> NewMemoryGrant {
    NewMemoryGrant {
        peer: peer(),
        grantee,
        namespaces: namespaces.iter().map(|&name| name.to_owned()).collect(),
        expires_at: at(100_000),
        authorization: "Nostr dGVzdA==".to_owned(),
        request_body: r#"{"test":true}"#.to_owned(),
    }
}

/// Creates a grant with request `n` and returns the stored row.
fn create(
    store: &mut Store,
    n: u16,
    grantor: DidNostr,
    new: &NewMemoryGrant,
) -> Result<MemoryGrant, MemoryGrantError> {
    store.create_memory_grant(&mutation(n, grantor, at(100)), new, ok)?;
    store
        .memory_grant(event(n))?
        .ok_or(MemoryGrantError::UnknownGrant)
}

/// A store with the administrator bound, the peer trusted for memory and
/// one active member, whose key is returned.
fn granting_store(path: &std::path::Path) -> (Store, DidNostr) {
    let (mut store, _) = bound(path);
    let alice = did(10);
    admit_active_member(&mut store, alice, 10);
    trust_for_memory(&mut store, 1);
    (store, alice)
}

fn actions(store: &Store, name: &str) -> Vec<stratum_store::AuditDetail> {
    store
        .audit_entries(0, 10_000)
        .expect("audit entries")
        .iter()
        .filter(|entry| entry.record().action() == name)
        .map(|entry| entry.record().detail().clone())
        .collect()
}

fn suspend(store: &mut Store, n: u16, member: DidNostr) {
    store
        .suspend_member(&mutation(n, admin(), at(200)), member, |_| {
            StoredResponse::new(200, b"{}".to_vec())
        })
        .expect("suspend");
}

#[test]
fn mg1_a_grant_is_stored_under_the_request_event_id_with_its_request() {
    let fx = fixture();
    let (mut store, alice) = granting_store(&fx.path);
    let bob = did(20);

    let grant = create(
        &mut store,
        2,
        alice,
        &new_grant(bob, &["zeta", "alpha", "zeta"]),
    )
    .expect("create");
    assert_eq!(grant.grant_id, event(2), "the ID is the request's event ID");
    assert_eq!(grant.grantor, alice, "the grantor is the signer");
    assert_eq!(grant.namespaces, ["alpha", "zeta"], "sorted, each once");
    assert_eq!(grant.state, MemoryGrantState::Active, "active");
    assert_eq!(grant.authorization, "Nostr dGVzdA==", "header kept");
    assert_eq!(grant.request_body, r#"{"test":true}"#, "exact body kept");
    assert!(grant.allows("alpha") && !grant.allows("beta"), "scope");

    assert_eq!(
        store.memory_grant(event(2)).expect("read"),
        Some(grant.clone()),
        "by ID"
    );
    assert_eq!(
        store
            .live_memory_grant(alice, peer(), bob, at(101))
            .expect("lookup"),
        Some(grant),
        "live for the three principals"
    );
    assert_eq!(
        store
            .live_memory_grant(alice, peer(), bob, at(100_000))
            .expect("lookup"),
        None,
        "not live at its expiry, though the row stays active"
    );
    assert_eq!(
        store
            .live_memory_grant(alice, peer(), did(21), at(101))
            .expect("lookup"),
        None,
        "another principal has no grant"
    );

    let created = actions(&store, action::MEMORY_GRANT_CREATED);
    assert_eq!(created.len(), 1, "one creation record");
    assert_eq!(created[0]["grant"], event(2).to_hex(), "names the grant");
    assert_eq!(
        created[0]["namespaces"], r#"["alpha","zeta"]"#,
        "names the scope"
    );
    assert!(
        !created[0].values().any(|value| value.contains("dGVzdA")),
        "the signed request is not copied into the audit log"
    );

    // The same request again returns the stored response and writes nothing.
    let again = store
        .create_memory_grant(
            &mutation(2, alice, at(100)),
            &new_grant(bob, &["alpha"]),
            ok,
        )
        .expect("resend");
    assert!(again.is_replayed(), "a resend is a replay");
    assert_eq!(
        store.memory_grants(alice, 64).expect("list").len(),
        1,
        "one"
    );
    store.verify_audit().expect("audit chain valid");
}

#[test]
fn mg2_only_an_active_member_grants_and_standing_is_checked_before_replay() {
    let fx = fixture();
    let (mut store, alice) = granting_store(&fx.path);
    let bob = did(20);

    assert_eq!(
        create(&mut store, 2, did(11), &new_grant(bob, &["notes"])),
        Err(MemoryGrantError::MemberNotActive),
        "a key that is no member"
    );
    assert_eq!(
        create(&mut store, 3, admin(), &new_grant(bob, &["notes"])),
        Err(MemoryGrantError::MemberNotActive),
        "the administrator is not a member"
    );

    create(&mut store, 4, alice, &new_grant(bob, &["notes"])).expect("create");
    suspend(&mut store, 5, alice);
    assert_eq!(
        store
            .create_memory_grant(
                &mutation(4, alice, at(210)),
                &new_grant(bob, &["notes"]),
                ok
            )
            .map(|outcome| outcome.is_replayed()),
        Err(MemoryGrantError::MemberNotActive),
        "a suspended signer is refused before the stored response is looked up"
    );
    assert_eq!(
        create(&mut store, 6, alice, &new_grant(did(21), &["notes"])),
        Err(MemoryGrantError::MemberNotActive),
        "and cannot make a new grant"
    );
    assert_eq!(
        store.memory_grants(alice, 64).expect("list").len(),
        1,
        "one"
    );
}

#[test]
fn mg3_a_peer_not_trusted_for_memory_is_refused_with_one_error() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    let alice = did(10);
    admit_active_member(&mut store, alice, 10);
    let bob = did(20);
    let grant = new_grant(bob, &["notes"]);

    assert_eq!(
        create(&mut store, 1, alice, &grant),
        Err(MemoryGrantError::PeerNotEligible),
        "unknown peer"
    );
    trust(&mut store, 2, FederationDirection::Both, &[14]);
    assert_eq!(
        create(&mut store, 3, alice, &grant),
        Err(MemoryGrantError::PeerNotEligible),
        "neither memory kind"
    );
    trust(
        &mut store,
        4,
        FederationDirection::Both,
        &[MEMORY_REQUEST_KIND],
    );
    assert_eq!(
        create(&mut store, 5, alice, &grant),
        Err(MemoryGrantError::PeerNotEligible),
        "one memory kind only"
    );
    trust(
        &mut store,
        6,
        FederationDirection::Inbound,
        &[MEMORY_REQUEST_KIND, MEMORY_ANSWER_KIND],
    );
    assert_eq!(
        create(&mut store, 7, alice, &grant),
        Err(MemoryGrantError::PeerNotEligible),
        "not both directions"
    );
    trust_for_memory(&mut store, 8);
    store
        .withdraw_federation_peer(&mutation(9, admin(), at(50)), peer(), |_| {
            StoredResponse::new(200, b"{}".to_vec())
        })
        .expect("withdraw");
    assert_eq!(
        create(&mut store, 10, alice, &grant),
        Err(MemoryGrantError::PeerNotEligible),
        "withdrawn"
    );
    assert!(
        store.memory_grants(alice, 64).expect("list").is_empty(),
        "no refusal wrote a row"
    );
    assert!(
        actions(&store, action::MEMORY_GRANT_CREATED).is_empty(),
        "or an audit record"
    );
}

#[test]
fn mg4_the_store_repeats_the_shape_rules() {
    let fx = fixture();
    let (mut store, alice) = granting_store(&fx.path);
    let bob = did(20);
    let long = "n".repeat(129);
    let many: Vec<String> = (0..17).map(|index| format!("ns-{index}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();

    let mut bad = vec![
        ("no namespace", new_grant(bob, &[])),
        ("17 namespaces", new_grant(bob, &many)),
        ("the wildcard", new_grant(bob, &["notes", "*"])),
        ("an empty name", new_grant(bob, &[""])),
        ("a long name", new_grant(bob, &[&long])),
        ("a control character", new_grant(bob, &["a\nb"])),
        ("the grantor as grantee", new_grant(alice, &["notes"])),
        ("the peer as grantee", new_grant(peer(), &["notes"])),
    ];
    let mut expired = new_grant(bob, &["notes"]);
    expired.expires_at = at(100);
    bad.push(("an expiry at the request time", expired));
    let mut far = new_grant(bob, &["notes"]);
    far.expires_at = at(100 + MAX_MEMORY_GRANT_SECS + 1);
    bad.push(("an expiry past 90 days", far));

    for (n, (what, grant)) in (2u16..).zip(&bad) {
        assert_eq!(
            create(&mut store, n, alice, grant),
            Err(MemoryGrantError::InvalidGrant),
            "{what}"
        );
    }
    assert!(
        store.memory_grants(alice, 64).expect("list").is_empty(),
        "nothing stored"
    );

    let mut longest = new_grant(bob, &["notes"]);
    longest.expires_at = at(100 + MAX_MEMORY_GRANT_SECS);
    create(&mut store, 50, alice, &longest).expect("exactly 90 days is allowed");
}

#[test]
fn mg5_a_second_grant_replaces_the_first_and_exactly_one_is_live() {
    let fx = fixture();
    let (mut store, alice) = granting_store(&fx.path);
    let bob = did(20);

    let first = create(&mut store, 2, alice, &new_grant(bob, &["notes"])).expect("first");
    let second = create(&mut store, 3, alice, &new_grant(bob, &["plans"])).expect("second");

    let all = store.memory_grants(alice, 64).expect("list");
    assert_eq!(all.len(), 2, "both rows are kept");
    let live: Vec<&MemoryGrant> = all
        .iter()
        .filter(|grant| grant.state == MemoryGrantState::Active)
        .collect();
    assert_eq!(live.len(), 1, "exactly one is live");
    assert_eq!(live[0].grant_id, second.grant_id, "the newer one");
    let old = store
        .memory_grant(first.grant_id)
        .expect("read")
        .expect("row");
    assert_eq!(old.state, MemoryGrantState::Revoked, "the older is revoked");
    assert_eq!(
        old.revoked_reason,
        Some(MemoryGrantRevocation::Replaced),
        "as replaced"
    );
    let current = store
        .live_memory_grant(alice, peer(), bob, at(101))
        .expect("lookup")
        .expect("live");
    assert_eq!(current.namespaces, ["plans"], "the new scope only");

    let revoked = actions(&store, action::MEMORY_GRANT_REVOKED);
    assert_eq!(revoked.len(), 1, "one revocation record");
    assert_eq!(revoked[0]["reason"], "replaced", "reason");
    assert_eq!(revoked[0]["grant"], first.grant_id.to_hex(), "old grant");
    assert_eq!(
        revoked[0]["event_id"],
        event(3).to_string(),
        "caused by the request that made the new grant"
    );
    let created = actions(&store, action::MEMORY_GRANT_CREATED);
    assert_eq!(
        created[1]["replaces"],
        first.grant_id.to_hex(),
        "new names old"
    );

    // A grant to another principal replaces nothing.
    create(&mut store, 4, alice, &new_grant(did(21), &["notes"])).expect("third");
    assert_eq!(
        actions(&store, action::MEMORY_GRANT_REVOKED).len(),
        1,
        "still one revocation"
    );
    store.verify_audit().expect("audit chain valid");
}

#[test]
fn mg5_a_33rd_live_grant_is_refused_and_writes_nothing() {
    let fx = fixture();
    let (mut store, alice) = granting_store(&fx.path);
    let cap = u8::try_from(MAX_MEMORY_GRANTS_PER_MEMBER).expect("cap fits a byte");
    assert_eq!(cap, 32, "the cap");

    for index in 0..cap {
        create(
            &mut store,
            100 + u16::from(index),
            alice,
            &new_grant(did(0x40 + index), &["notes"]),
        )
        .expect("within the cap");
    }
    let before = actions(&store, action::MEMORY_GRANT_CREATED).len();
    assert_eq!(
        create(&mut store, 200, alice, &new_grant(did(0x70), &["notes"])),
        Err(MemoryGrantError::TooManyGrants),
        "the 33rd"
    );
    assert_eq!(
        store.memory_grants(alice, 64).expect("list").len(),
        usize::from(cap),
        "no row"
    );
    assert_eq!(
        actions(&store, action::MEMORY_GRANT_CREATED).len(),
        before,
        "no record"
    );

    // Replacing one of the 32 is not a 33rd.
    create(&mut store, 201, alice, &new_grant(did(0x40), &["plans"])).expect("replace at the cap");
    assert_eq!(
        create(&mut store, 202, alice, &new_grant(did(0x70), &["notes"])),
        Err(MemoryGrantError::TooManyGrants),
        "still full: a grant to a new grantee is a 33rd, not a replacement"
    );
    assert_eq!(
        store.memory_grants(alice, 64).expect("list").len(),
        usize::from(cap) + 1,
        "the 32 live and the one replaced; the refusal wrote nothing"
    );

    // An expired grant no longer counts, though its row stays active.
    let late = store.create_memory_grant(
        &mutation(203, alice, at(100_000)),
        &NewMemoryGrant {
            expires_at: at(100_100),
            ..new_grant(did(0x70), &["notes"])
        },
        ok,
    );
    assert!(late.is_ok(), "expired grants free the cap: {late:?}");

    // Another member has their own cap.
    let carol = did(12);
    admit_active_member(&mut store, carol, 12);
    create(&mut store, 204, carol, &new_grant(did(0x70), &["notes"])).expect("another member");
}

#[test]
fn mg6_only_the_grantor_revokes_and_a_resend_returns_the_stored_response() {
    let fx = fixture();
    let (mut store, alice) = granting_store(&fx.path);
    let carol = did(12);
    admit_active_member(&mut store, carol, 12);
    let bob = did(20);
    let grant = create(&mut store, 2, alice, &new_grant(bob, &["notes"])).expect("create");
    let revoked_response =
        |grant: &MemoryGrant| StoredResponse::new(200, grant.state.as_str().as_bytes().to_vec());

    for (n, signer, what) in [
        (3, carol, "another member"),
        (4, admin(), "the administrator"),
        (5, bob, "the grantee"),
    ] {
        assert_eq!(
            store
                .revoke_memory_grant(&mutation(n, signer, at(110)), grant.grant_id, ok)
                .map(|outcome| outcome.is_replayed()),
            Err(MemoryGrantError::UnknownGrant),
            "{what} cannot revoke, and is told nothing more"
        );
    }
    assert_eq!(
        store
            .revoke_memory_grant(&mutation(6, alice, at(110)), event(999), ok)
            .map(|outcome| outcome.is_replayed()),
        Err(MemoryGrantError::UnknownGrant),
        "a grant that does not exist reads the same"
    );
    assert!(
        store
            .live_memory_grant(alice, peer(), bob, at(111))
            .expect("lookup")
            .is_some(),
        "still live after the refused attempts"
    );

    let first = store
        .revoke_memory_grant(
            &mutation(7, alice, at(120)),
            grant.grant_id,
            revoked_response,
        )
        .expect("revoke");
    let Outcome::Fresh { value, response } = first else {
        panic!("the first revoke is fresh");
    };
    assert_eq!(value.state, MemoryGrantState::Revoked, "revoked");
    assert_eq!(
        value.revoked_reason,
        Some(MemoryGrantRevocation::Member),
        "by the member"
    );
    assert_eq!(value.updated_at, at(120), "at the request time");
    assert_eq!(
        store
            .live_memory_grant(alice, peer(), bob, at(120))
            .expect("lookup"),
        None,
        "the next request finds no grant"
    );

    let resend = store
        .revoke_memory_grant(&mutation(7, alice, at(121)), grant.grant_id, ok)
        .expect("resend");
    assert!(resend.is_replayed(), "a second revoke is a replay");
    assert_eq!(resend.response(), &response, "with the stored response");
    assert_eq!(
        store
            .revoke_memory_grant(&mutation(8, alice, at(122)), grant.grant_id, ok)
            .map(|outcome| outcome.is_replayed()),
        Err(MemoryGrantError::AlreadyRevoked),
        "a new request to revoke it again is refused"
    );
    assert_eq!(
        actions(&store, action::MEMORY_GRANT_REVOKED).len(),
        1,
        "one revocation record in all"
    );

    // A new grant after the revocation works again.
    create(&mut store, 9, alice, &new_grant(bob, &["notes"])).expect("grant again");
    assert!(
        store
            .live_memory_grant(alice, peer(), bob, at(123))
            .expect("lookup")
            .is_some(),
        "live again"
    );
    store.verify_audit().expect("audit chain valid");
}

#[test]
fn mg7_withdrawing_a_peer_revokes_its_grants_and_trusting_it_again_restores_none() {
    let fx = fixture();
    let (mut store, alice) = granting_store(&fx.path);
    let carol = did(12);
    admit_active_member(&mut store, carol, 12);
    let bob = did(20);
    let a = create(&mut store, 2, alice, &new_grant(bob, &["notes"])).expect("alice to bob");
    let b = create(&mut store, 3, alice, &new_grant(did(21), &["notes"])).expect("alice to 21");
    let c = create(&mut store, 4, carol, &new_grant(bob, &["plans"])).expect("carol to bob");

    store
        .withdraw_federation_peer(&mutation(5, admin(), at(150)), peer(), |_| {
            StoredResponse::new(200, b"{}".to_vec())
        })
        .expect("withdraw");

    for grant in [&a, &b, &c] {
        let row = store
            .memory_grant(grant.grant_id)
            .expect("read")
            .expect("row");
        assert_eq!(row.state, MemoryGrantState::Revoked, "revoked");
        assert_eq!(
            row.revoked_reason,
            Some(MemoryGrantRevocation::PeerWithdrawn),
            "by the withdrawal"
        );
        assert_eq!(row.updated_at, at(150), "in the withdrawal's transaction");
    }
    let revoked = actions(&store, action::MEMORY_GRANT_REVOKED);
    assert_eq!(revoked.len(), 3, "one record per grant");
    assert!(
        revoked
            .iter()
            .all(|detail| detail["reason"] == "peer_withdrawn"
                && detail["cause"] == "peer_withdrawal"
                && detail["event_id"] == event(5).to_string()),
        "each names the withdrawal: {revoked:?}"
    );
    let entries = store.audit_entries(0, 10_000).expect("audit");
    let actor = entries
        .iter()
        .rev()
        .find(|entry| entry.record().action() == action::MEMORY_GRANT_REVOKED)
        .expect("a revocation")
        .record()
        .actor();
    assert_eq!(actor, Actor::Principal(admin()), "the administrator acted");

    trust_for_memory(&mut store, 6);
    for (grantor, grantee) in [(alice, bob), (alice, did(21)), (carol, bob)] {
        assert_eq!(
            store
                .live_memory_grant(grantor, peer(), grantee, at(160))
                .expect("lookup"),
            None,
            "trusting the peer again restores nothing"
        );
    }
    create(&mut store, 7, alice, &new_grant(bob, &["notes"])).expect("a new grant is needed");
    store.verify_audit().expect("audit chain valid");
}

#[test]
fn mg8_suspension_keeps_grants_and_archive_revokes_them() {
    let fx = fixture();
    let (mut store, alice) = granting_store(&fx.path);
    let bob = did(20);
    let grant = create(&mut store, 2, alice, &new_grant(bob, &["notes"])).expect("create");

    suspend(&mut store, 3, alice);
    let kept = store
        .memory_grant(grant.grant_id)
        .expect("read")
        .expect("row");
    assert_eq!(
        kept.state,
        MemoryGrantState::Active,
        "suspension revokes nothing"
    );
    assert!(
        actions(&store, action::MEMORY_GRANT_REVOKED).is_empty(),
        "and records nothing"
    );
    assert_eq!(
        store.member(alice).expect("read").expect("member").state(),
        MemberState::Suspended,
        "the caller refuses on the member's state instead"
    );

    store
        .resume_member(&mutation(4, admin(), at(210)), alice, |_| {
            StoredResponse::new(200, b"{}".to_vec())
        })
        .expect("resume");
    assert!(
        store
            .live_memory_grant(alice, peer(), bob, at(211))
            .expect("lookup")
            .is_some(),
        "the grant works again on resume"
    );

    suspend_at(&mut store, 5, alice, at(220));
    let suspended = store.member(alice).expect("read").expect("member");
    store
        .record_archive(
            &mutation(6, admin(), at(230)),
            alice,
            &NewArchive {
                reference: event(900),
                generation: suspended.generation(),
                suspension: suspended.suspension(),
            },
            |_| StoredResponse::new(200, b"{}".to_vec()),
        )
        .expect("archive");
    let archived = store
        .memory_grant(grant.grant_id)
        .expect("read")
        .expect("row");
    assert_eq!(archived.state, MemoryGrantState::Revoked, "archive revokes");
    assert_eq!(
        archived.revoked_reason,
        Some(MemoryGrantRevocation::MemberRemoved),
        "reason"
    );
    let revoked = actions(&store, action::MEMORY_GRANT_REVOKED);
    assert_eq!(revoked.len(), 1, "one record");
    assert_eq!(revoked[0]["cause"], "archive", "names the archive");

    // Resuming after the archive does not bring the grant back.
    store
        .resume_member(&mutation(7, admin(), at(240)), alice, |_| {
            StoredResponse::new(200, b"{}".to_vec())
        })
        .expect("resume");
    assert_eq!(
        store
            .live_memory_grant(alice, peer(), bob, at(241))
            .expect("lookup"),
        None,
        "gone for good"
    );
    store.verify_audit().expect("audit chain valid");
}

fn suspend_at(store: &mut Store, n: u16, member: DidNostr, time: UnixTime) {
    store
        .suspend_member(&mutation(n, admin(), time), member, |_| {
            StoredResponse::new(200, b"{}".to_vec())
        })
        .expect("suspend");
}

#[test]
fn mg8_removing_a_member_revokes_their_grants_and_no_one_elses() {
    let fx = fixture();
    let (mut store, alice) = granting_store(&fx.path);
    let carol = did(12);
    admit_active_member(&mut store, carol, 12);
    let bob = did(20);
    let hers = create(&mut store, 2, alice, &new_grant(bob, &["notes"])).expect("alice");
    let also = create(&mut store, 3, alice, &new_grant(did(21), &["notes"])).expect("alice 2");
    let other = create(&mut store, 4, carol, &new_grant(bob, &["plans"])).expect("carol");

    suspend(&mut store, 5, alice);
    store
        .remove_member(
            &mutation(6, admin(), at(250)),
            alice,
            &Removal {
                archive: ArchivePolicy::Waived,
                grace: Duration::from_secs(86_400),
            },
            |_| StoredResponse::new(200, b"{}".to_vec()),
        )
        .expect("remove");

    for grant in [&hers, &also] {
        let row = store
            .memory_grant(grant.grant_id)
            .expect("read")
            .expect("row");
        assert_eq!(row.state, MemoryGrantState::Revoked, "revoked");
        assert_eq!(
            row.revoked_reason,
            Some(MemoryGrantRevocation::MemberRemoved),
            "by the removal"
        );
    }
    let revoked = actions(&store, action::MEMORY_GRANT_REVOKED);
    assert_eq!(revoked.len(), 2, "one record per grant");
    assert!(
        revoked.iter().all(|detail| detail["cause"] == "removal"),
        "each names the removal"
    );
    assert!(
        store
            .live_memory_grant(carol, peer(), bob, at(251))
            .expect("lookup")
            .is_some_and(|grant| grant.grant_id == other.grant_id),
        "another member's grant is untouched"
    );
    store.verify_audit().expect("audit chain valid");
}

#[test]
fn a_schema_5_file_migrates_through_6_and_reads_as_5_until_then() {
    let fx = fixture();
    {
        let (mut store, _) = bound(&fx.path);
        trust(&mut store, 1, FederationDirection::Both, &[14]);
    }
    // Take the file back to what a Step 4a binary wrote.
    {
        let conn = raw(&fx.path);
        crate::common::back_to_schema_6(&conn);
        conn.execute_batch(
            "DROP TABLE memory_grant; DROP TABLE memory_request_seen; \
             DROP TABLE memory_remote_request; \
             UPDATE meta SET value = 5 WHERE key = 'schema_version';",
        )
        .expect("back to schema 5");
    }
    {
        let old = Store::open_read_only(&fx.path).expect("read-only");
        assert_eq!(old.schema_version(), 5, "read as version 5");
        assert_eq!(
            old.federation_peers().expect("peers").len(),
            1,
            "a version 5 file still shows its peers"
        );
        assert!(
            old.memory_grants(did(10), 64).expect("grants").is_empty(),
            "and has no grants to show"
        );
        assert_eq!(
            old.memory_grant(event(1)).expect("grant"),
            None,
            "by ID either"
        );
    }

    let mut store = Store::open(&fx.path).expect("open migrates");
    assert_eq!(store.schema_version(), DB_SCHEMA_VERSION, "current");
    let migrated = actions(&store, action::STORE_MIGRATED);
    assert_eq!(migrated.len(), 1, "one migration record");
    assert_eq!(migrated[0]["from"], "5", "from");
    assert_eq!(
        migrated[0]["to"],
        DB_SCHEMA_VERSION.to_string(),
        "to the current schema, through 6"
    );

    let alice = did(10);
    admit_active_member(&mut store, alice, 10);
    trust_for_memory(&mut store, 2);
    create(&mut store, 3, alice, &new_grant(did(20), &["notes"]))
        .expect("the migrated file takes a grant");
    store.verify_audit().expect("audit chain valid");
}

/// A 64-hex rumor ID made of one repeated byte.
fn rumor(byte: u8) -> String {
    format!("{byte:02x}").repeat(32)
}

fn outbound(byte: u8, kind: u16) -> NewOutboxMessage {
    NewOutboxMessage {
        rumor_id: rumor(byte),
        peer: peer(),
        kind,
        wrap_json: r#"{"kind":1059}"#.to_owned(),
    }
}

#[test]
fn the_node_queues_its_own_message_under_the_same_peer_checks() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    let answer = outbound(0xa1, MEMORY_ANSWER_KIND);

    assert_eq!(
        store.queue_federation_system_message(Actor::System, &answer, at(100)),
        Err(FederationError::UnknownPeer),
        "unknown peer"
    );
    trust(&mut store, 1, FederationDirection::Both, &[14]);
    assert_eq!(
        store.queue_federation_system_message(Actor::System, &answer, at(100)),
        Err(FederationError::PeerNotTrusted),
        "kind not allowed"
    );
    trust(
        &mut store,
        2,
        FederationDirection::Inbound,
        &[MEMORY_REQUEST_KIND, MEMORY_ANSWER_KIND],
    );
    assert_eq!(
        store.queue_federation_system_message(Actor::System, &answer, at(100)),
        Err(FederationError::PeerNotTrusted),
        "outbound not allowed"
    );
    assert!(
        store.federation_outbox(10).expect("outbox").is_empty(),
        "no refusal queued anything"
    );

    trust_for_memory(&mut store, 3);
    let entry = store
        .queue_federation_system_message(Actor::System, &answer, at(100))
        .expect("no administrator signature is needed");
    assert_eq!(entry.state, OutboxState::Queued, "queued");
    assert_eq!(entry.kind, MEMORY_ANSWER_KIND, "kind");
    assert_eq!(
        store.due_federation_outbox(at(100), 10).expect("due").len(),
        1,
        "the outbox worker will deliver it"
    );
    assert_eq!(
        store.queue_federation_system_message(Actor::System, &answer, at(101)),
        Err(FederationError::DuplicateOutbox),
        "the same rumor twice"
    );

    let alice = did(10);
    assert_eq!(
        store.queue_federation_system_message(
            Actor::Principal(alice),
            &outbound(0xa2, MEMORY_REQUEST_KIND),
            at(102),
        ),
        Err(FederationError::KindNotAllowed),
        "a request goes by queue_memory_remote_request, never this path"
    );
    let entries = store.audit_entries(0, 10_000).expect("audit");
    let queued: Vec<_> = entries
        .iter()
        .filter(|entry| entry.record().action() == action::FEDERATION_MESSAGE_QUEUED)
        .collect();
    assert_eq!(queued.len(), 1, "one audit record for the one message");
    assert_eq!(queued[0].record().actor(), Actor::System, "the node");
    assert_eq!(
        queued[0].record().detail()["rumor_id"],
        rumor(0xa1),
        "names the rumor"
    );

    store
        .withdraw_federation_peer(&mutation(4, admin(), at(110)), peer(), |_| {
            StoredResponse::new(200, b"{}".to_vec())
        })
        .expect("withdraw");
    assert_eq!(
        store.queue_federation_system_message(
            Actor::System,
            &outbound(0xa3, MEMORY_ANSWER_KIND),
            at(111)
        ),
        Err(FederationError::PeerNotTrusted),
        "withdrawn"
    );
    store.verify_audit().expect("audit chain valid");
}

#[test]
fn mg23_the_inbox_keeps_no_content_for_the_memory_kinds() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    trust_for_memory(&mut store, 1);
    let inbound = |byte: u8, kind: u16, content: &str| NewInboxMessage {
        sender: peer(),
        recipient: did(6),
        rumor_id: rumor(byte),
        kind,
        content: content.to_owned(),
        recipient_member: None,
        created_at: at(100),
    };

    let request = inbound(
        0xb1,
        MEMORY_REQUEST_KIND,
        r#"{"v":1,"body":"secret query"}"#,
    );
    let InboxCommit::Committed(entry) = store
        .commit_federation_inbox(&request, at(100))
        .expect("commit")
    else {
        panic!("a memory request from a trusted peer is committed");
    };
    assert_eq!(entry.content, "", "the returned row has no content");
    assert_eq!(entry.rumor_id, rumor(0xb1), "and the sender's rumor ID");

    let answer = inbound(0xb2, MEMORY_ANSWER_KIND, r#"{"v":1,"status":"ok"}"#);
    assert!(
        matches!(
            store
                .commit_federation_inbox(&answer, at(100))
                .expect("commit"),
            InboxCommit::Committed(_)
        ),
        "an answer is committed"
    );
    let message = inbound(0xb3, 14, "hello");
    store
        .commit_federation_inbox(&message, at(100))
        .expect("commit");

    let mut listed = store.federation_inbox(10).expect("inbox");
    listed.sort_by(|a, b| a.rumor_id.cmp(&b.rumor_id));
    let contents: Vec<(u16, &str)> = listed
        .iter()
        .map(|entry| (entry.kind, entry.content.as_str()))
        .collect();
    assert_eq!(
        contents,
        [
            (MEMORY_REQUEST_KIND, ""),
            (MEMORY_ANSWER_KIND, ""),
            (14, "hello")
        ],
        "only the ordinary message keeps its content"
    );
    let at_rest: i64 = raw(&fx.path)
        .query_row(
            "SELECT count(*) FROM federation_inbox WHERE content LIKE '%secret%' OR content LIKE '%status%'",
            [],
            |row| row.get(0),
        )
        .expect("count");
    assert_eq!(
        at_rest, 0,
        "neither the query nor the answer is in the file"
    );

    assert_eq!(
        store
            .commit_federation_inbox(&request, at(101))
            .expect("commit"),
        InboxCommit::Duplicate,
        "the rumor ID still deduplicates"
    );
}

#[test]
fn mg15_a_signed_request_is_recorded_once_and_pruned_after_its_window() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);

    assert!(
        store
            .record_memory_request_seen(event(1), at(100))
            .expect("record"),
        "first copy"
    );
    assert!(
        !store
            .record_memory_request_seen(event(1), at(130))
            .expect("record"),
        "the same signed request in a second rumor is not new"
    );
    for n in 2..6 {
        assert!(
            store
                .record_memory_request_seen(event(n), at(100 + u64::from(n)))
                .expect("record"),
            "request {n}"
        );
    }
    assert!(
        store
            .record_memory_request_seen(event(9), at(5000))
            .expect("record"),
        "a recent one"
    );

    // One hour after the first five; the recent one is inside the hour.
    let cutoff = at(3700 + 6 - 3600);
    assert_eq!(
        store.prune_memory(cutoff, at(0), 3).expect("prune"),
        (3, 0),
        "a batch"
    );
    assert_eq!(
        store.prune_memory(cutoff, at(0), 3).expect("prune"),
        (2, 0),
        "the rest"
    );
    assert_eq!(
        store.prune_memory(cutoff, at(0), 3).expect("prune"),
        (0, 0),
        "nothing older is left"
    );
    assert!(
        !store
            .record_memory_request_seen(event(9), at(5001))
            .expect("record"),
        "the recent record survived"
    );
    assert!(
        store
            .record_memory_request_seen(event(1), at(5002))
            .expect("record"),
        "a pruned one is new again, long after its signature went stale"
    );
}

/// A granting store with one live grant from alice to bob for `notes`.
fn store_with_grant(path: &std::path::Path) -> (Store, DidNostr, MemoryGrant) {
    let (mut store, alice) = granting_store(path);
    let grant = create(&mut store, 2, alice, &new_grant(did(20), &["notes"])).expect("grant");
    (store, alice, grant)
}

fn read_of(grant: &MemoryGrant, namespace: &str) -> MemoryRead {
    MemoryRead {
        grant_id: grant.grant_id,
        op: MemoryOp::Search,
        namespace: namespace.to_owned(),
        results: 3,
        request_event: event(700),
    }
}

#[test]
fn mg22_an_answered_request_queues_the_answer_and_audits_the_read() {
    let fx = fixture();
    let (mut store, alice, grant) = store_with_grant(&fx.path);

    let commit = store
        .queue_memory_answer(
            &read_of(&grant, "notes"),
            &outbound(0xc1, MEMORY_ANSWER_KIND),
            at(300),
        )
        .expect("queue");
    let MemoryAnswerCommit::Queued(entry) = commit else {
        panic!("the grant holds, so the answer is queued: {commit:?}");
    };
    assert_eq!(entry.rumor_id, rumor(0xc1), "the answer rumor");
    assert_eq!(entry.state, OutboxState::Queued, "queued");

    let reads = actions(&store, action::MEMORY_GRANT_READ);
    assert_eq!(reads.len(), 1, "one read record");
    let keys: Vec<&str> = reads[0].keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "grant",
            "grantee",
            "grantor",
            "namespace",
            "op",
            "outcome",
            "peer",
            "request",
            "results",
            "rumor_id"
        ],
        "grant, principals, operation, namespace, count and the request: no query, key or content"
    );
    assert_eq!(reads[0]["grant"], grant.grant_id.to_hex(), "grant");
    assert_eq!(reads[0]["grantor"], alice.to_string(), "grantor");
    assert_eq!(reads[0]["grantee"], did(20).to_string(), "grantee");
    assert_eq!(reads[0]["peer"], peer().to_string(), "peer");
    assert_eq!(reads[0]["op"], "search", "operation");
    assert_eq!(reads[0]["namespace"], "notes", "namespace");
    assert_eq!(reads[0]["results"], "3", "count");
    assert_eq!(reads[0]["request"], event(700).to_hex(), "request event");
    assert_eq!(
        actions(&store, action::FEDERATION_MESSAGE_QUEUED).len(),
        1,
        "and the usual queue record"
    );
    store.verify_audit().expect("audit chain valid");
}

#[test]
fn mg17_a_grant_that_went_while_the_read_ran_queues_nothing() {
    let answer = |byte| outbound(byte, MEMORY_ANSWER_KIND);
    let assert_gone = |store: &mut Store, read: &MemoryRead, time: UnixTime, what: &str| {
        assert_eq!(
            store
                .queue_memory_answer(read, &answer(0xd1), time)
                .expect("queue"),
            MemoryAnswerCommit::GrantGone,
            "{what}"
        );
        assert!(
            store.federation_outbox(10).expect("outbox").is_empty(),
            "{what}: nothing queued"
        );
        assert!(
            actions(store, action::MEMORY_GRANT_READ).is_empty(),
            "{what}: no read recorded"
        );
    };

    // Revoked by the grantor while the read ran.
    let fx = fixture();
    let (mut store, alice, grant) = store_with_grant(&fx.path);
    store
        .revoke_memory_grant(&mutation(3, alice, at(290)), grant.grant_id, ok)
        .expect("revoke");
    assert_gone(&mut store, &read_of(&grant, "notes"), at(300), "revoked");

    // The grantor was suspended while the read ran; the grant row is
    // still active.
    let fx = fixture();
    let (mut store, alice, grant) = store_with_grant(&fx.path);
    suspend(&mut store, 3, alice);
    assert_gone(&mut store, &read_of(&grant, "notes"), at(300), "suspended");
    store
        .resume_member(&mutation(4, admin(), at(310)), alice, |_| {
            StoredResponse::new(200, b"{}".to_vec())
        })
        .expect("resume");
    assert!(
        matches!(
            store
                .queue_memory_answer(&read_of(&grant, "notes"), &answer(0xd2), at(320))
                .expect("queue"),
            MemoryAnswerCommit::Queued(_)
        ),
        "and answers again once resumed"
    );

    // Expired, a namespace outside the grant, another peer, a replaced grant.
    let fx = fixture();
    let (mut store, alice, grant) = store_with_grant(&fx.path);
    assert_gone(
        &mut store,
        &read_of(&grant, "notes"),
        at(100_000),
        "expired",
    );
    assert_gone(
        &mut store,
        &read_of(&grant, "plans"),
        at(300),
        "ungranted namespace",
    );
    let elsewhere = NewOutboxMessage {
        peer: did(0x31),
        ..answer(0xd3)
    };
    assert_eq!(
        store
            .queue_memory_answer(&read_of(&grant, "notes"), &elsewhere, at(300))
            .expect("queue"),
        MemoryAnswerCommit::GrantGone,
        "an answer addressed to a node the grant does not name"
    );
    create(&mut store, 5, alice, &new_grant(did(20), &["plans"])).expect("replace");
    assert_gone(&mut store, &read_of(&grant, "notes"), at(300), "replaced");
}

#[test]
fn a_refusal_is_audited_with_principals_and_a_reason_only() {
    let fx = fixture();
    let (mut store, alice) = granting_store(&fx.path);
    let rumor_id = rumor(0xe1);

    store
        .record_memory_refusal(
            &MemoryRefusal {
                peer: peer(),
                rumor_id: &rumor_id,
                reason: "no_grant",
                request_event: Some(event(701)),
                grantor: Some(alice),
                grantee: Some(did(20)),
            },
            at(300),
        )
        .expect("refusal");
    store
        .record_memory_refusal(
            &MemoryRefusal {
                peer: peer(),
                rumor_id: "not a rumor id\n",
                reason: "malformed",
                request_event: None,
                grantor: None,
                grantee: None,
            },
            at(301),
        )
        .expect("refusal");

    let refused = actions(&store, action::MEMORY_GRANT_REFUSED);
    assert_eq!(refused.len(), 2, "one record each");
    assert_eq!(refused[0]["reason"], "no_grant", "reason");
    assert_eq!(refused[0]["rumor_id"], rumor_id, "rumor");
    assert_eq!(refused[0]["request"], event(701).to_hex(), "request");
    assert_eq!(refused[0]["grantor"], alice.to_string(), "grantor");
    let keys: Vec<&str> = refused[1].keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        ["outcome", "peer", "reason"],
        "an early refusal names only what is known, and no malformed rumor ID"
    );
    assert_eq!(
        store.append_audit(
            at(302),
            Actor::System,
            action::MEMORY_GRANT_READ,
            &stratum_store::AuditDetail::new()
        ),
        Err(stratum_store::AppendAuditError::InvalidAction(
            stratum_store::InvalidActionError
        )),
        "the memory actions are reserved: only the store writes them"
    );
    store.verify_audit().expect("audit chain valid");
}

#[test]
fn mg29_mg30_a_remote_request_is_pending_until_the_node_asked_answers() {
    let fx = fixture();
    let (mut store, alice) = granting_store(&fx.path);
    let carol = did(12);
    let request = outbound(0xf1, MEMORY_REQUEST_KIND);
    let accepted = |entry: &stratum_store::OutboxEntry| {
        StoredResponse::new(202, entry.rumor_id.as_bytes().to_vec())
    };

    let first = store
        .queue_memory_remote_request(&mutation(2, alice, at(400)), &request, accepted)
        .expect("queue");
    assert!(!first.is_replayed(), "queued");
    let resend = store
        .queue_memory_remote_request(
            &mutation(2, alice, at(401)),
            &outbound(0xf2, MEMORY_REQUEST_KIND),
            accepted,
        )
        .expect("resend");
    assert!(resend.is_replayed(), "a resend queues nothing");
    assert_eq!(resend.response(), first.response(), "the first rumor ID");
    assert_eq!(
        store.federation_outbox(10).expect("outbox").len(),
        1,
        "one rumor"
    );

    let row = store
        .memory_remote_request(&rumor(0xf1))
        .expect("read")
        .expect("one pending row");
    assert_eq!(row.member, alice, "the member who asked");
    assert_eq!(row.peer, peer(), "the node asked");
    assert_eq!(row.state, MemoryRemoteState::Pending, "pending");
    assert_eq!(row.answer, None, "no answer yet");
    assert_eq!(row.created_at, at(400), "queued at");

    let content = r#"{"v":1,"status":"ok","truncated":false,"results":[]}"#;
    assert!(
        !store
            .record_memory_remote_answer(&rumor(0xf1), did(0x31), content, at(280), at(410))
            .expect("answer"),
        "an answer from a node other than the one asked is dropped"
    );
    assert!(
        !store
            .record_memory_remote_answer(&rumor(0xf9), peer(), content, at(280), at(410))
            .expect("answer"),
        "an answer for an unknown rumor is dropped"
    );
    assert!(
        !store
            .record_memory_remote_answer(&rumor(0xf1), peer(), content, at(401), at(521))
            .expect("answer"),
        "an answer after the request expired is not stored (MG30)"
    );
    assert_eq!(
        store
            .memory_remote_request(&rumor(0xf1))
            .expect("read")
            .expect("row")
            .state,
        MemoryRemoteState::Pending,
        "still pending after all three"
    );

    assert!(
        store
            .record_memory_remote_answer(&rumor(0xf1), peer(), content, at(300), at(420))
            .expect("answer"),
        "the node asked answers in time"
    );
    let answered = store
        .memory_remote_request(&rumor(0xf1))
        .expect("read")
        .expect("row");
    assert_eq!(answered.state, MemoryRemoteState::Answered, "answered");
    assert_eq!(answered.answer.as_deref(), Some(content), "with the answer");
    assert_eq!(answered.updated_at, at(420), "at");
    assert!(
        !store
            .record_memory_remote_answer(&rumor(0xf1), peer(), "second", at(300), at(421))
            .expect("answer"),
        "a second answer does not replace the first"
    );

    assert!(
        !store
            .delete_memory_remote_request(&rumor(0xf1), carol)
            .expect("delete"),
        "another member cannot remove it"
    );
    assert!(
        store
            .delete_memory_remote_request(&rumor(0xf1), alice)
            .expect("delete"),
        "the member who asked removes it once read"
    );
    assert_eq!(
        store.memory_remote_request(&rumor(0xf1)).expect("read"),
        None,
        "gone after it is read"
    );
    store.verify_audit().expect("audit chain valid");
}

#[test]
fn prune_removes_remote_requests_by_their_last_change() {
    let fx = fixture();
    let (mut store, alice) = granting_store(&fx.path);
    let queue = |store: &mut Store, n: u16, byte: u8, time: UnixTime| {
        store
            .queue_memory_remote_request(
                &mutation(n, alice, time),
                &outbound(byte, MEMORY_REQUEST_KIND),
                |_| StoredResponse::new(202, b"{}".to_vec()),
            )
            .expect("queue");
    };
    queue(&mut store, 2, 0x01, at(400)); // answered late: kept
    queue(&mut store, 3, 0x02, at(400)); // never answered: pruned
    queue(&mut store, 4, 0x03, at(1500)); // recent: kept
    assert!(
        store
            .record_memory_remote_answer(&rumor(0x01), peer(), "{}", at(0), at(1400))
            .expect("answer"),
        "answered"
    );

    // Ten minutes before 1700.
    assert_eq!(
        store.prune_memory(at(0), at(1100), 10).expect("prune"),
        (0, 1),
        "one row is older than the cutoff"
    );
    assert_eq!(
        store.memory_remote_request(&rumor(0x02)).expect("read"),
        None,
        "the stale pending row"
    );
    assert!(
        store
            .memory_remote_request(&rumor(0x01))
            .expect("read")
            .is_some(),
        "an answered row is kept ten minutes from its answer, not its request"
    );
    assert!(
        store
            .memory_remote_request(&rumor(0x03))
            .expect("read")
            .is_some(),
        "a recent row is kept"
    );
    assert_eq!(
        store.federation_outbox(10).expect("outbox").len(),
        3,
        "pruning the pending rows leaves the outbox alone"
    );
}

/// The node's own queue paths take only their own kinds, even to a peer
/// that allows more: kind 14 needs the administrator's signature.
#[test]
fn the_node_queues_only_memory_kinds_on_its_own_paths() {
    let fx = fixture();
    let (mut store, alice, grant) = store_with_grant(&fx.path);
    let peer_kinds = store
        .federation_peer(peer())
        .expect("read")
        .expect("peer")
        .allowed_kinds;
    assert!(peer_kinds.contains(&14), "the peer allows kind 14");

    for kind in [14, MEMORY_REQUEST_KIND] {
        assert_eq!(
            store.queue_federation_system_message(Actor::System, &outbound(0xb1, kind), at(100)),
            Err(FederationError::KindNotAllowed),
            "kind {kind} on the system path"
        );
    }
    let accepted = |entry: &stratum_store::OutboxEntry| {
        StoredResponse::new(202, entry.rumor_id.as_bytes().to_vec())
    };
    for kind in [14, MEMORY_ANSWER_KIND] {
        assert_eq!(
            store
                .queue_memory_remote_request(
                    &mutation(30, alice, at(100)),
                    &outbound(0xb2, kind),
                    accepted
                )
                .err(),
            Some(FederationError::KindNotAllowed),
            "kind {kind} as a remote request"
        );
    }
    for kind in [14, MEMORY_REQUEST_KIND] {
        assert_eq!(
            store
                .queue_memory_answer(&read_of(&grant, "notes"), &outbound(0xb3, kind), at(100))
                .err(),
            Some(FederationError::KindNotAllowed),
            "kind {kind} as an answer"
        );
    }
    assert!(
        store.federation_outbox(10).expect("outbox").is_empty(),
        "nothing queued"
    );
    assert_eq!(
        store
            .memory_remote_request(&rumor(0xb2))
            .expect("read")
            .map(|row| row.rumor_id),
        None,
        "no pending row"
    );

    store
        .queue_federation_system_message(
            Actor::System,
            &outbound(0xb4, MEMORY_ANSWER_KIND),
            at(101),
        )
        .expect("positive control: an answer kind");
    store
        .queue_memory_remote_request(
            &mutation(31, alice, at(101)),
            &outbound(0xb5, MEMORY_REQUEST_KIND),
            accepted,
        )
        .expect("positive control: a request kind");
    let commit = store
        .queue_memory_answer(
            &read_of(&grant, "notes"),
            &outbound(0xb6, MEMORY_ANSWER_KIND),
            at(102),
        )
        .expect("positive control: an answer under the grant");
    assert!(
        matches!(commit, MemoryAnswerCommit::Queued(_)),
        "{commit:?}"
    );
}

/// L2: an upsert that leaves the peer eligible keeps its grants; one that
/// drops a memory kind, or narrows the direction, revokes them with
/// reason `peer_withdrawn`, and restoring the kinds revives none.
#[test]
fn an_upsert_that_makes_the_peer_ineligible_revokes_its_grants() {
    let fx = fixture();
    let (mut store, alice) = granting_store(&fx.path);
    let state = |store: &Store, grant: &MemoryGrant| {
        let row = store
            .memory_grant(grant.grant_id)
            .expect("read")
            .expect("row");
        (row.state, row.revoked_reason)
    };

    let kept = create(&mut store, 2, alice, &new_grant(did(20), &["notes"])).expect("grant");
    trust_for_memory(&mut store, 3);
    assert_eq!(
        state(&store, &kept),
        (MemoryGrantState::Active, None),
        "positive control: still eligible"
    );

    trust(
        &mut store,
        4,
        FederationDirection::Both,
        &[14, MEMORY_REQUEST_KIND],
    );
    assert_eq!(
        state(&store, &kept),
        (
            MemoryGrantState::Revoked,
            Some(MemoryGrantRevocation::PeerWithdrawn)
        ),
        "an answer kind dropped"
    );
    trust_for_memory(&mut store, 5);
    assert_eq!(
        state(&store, &kept).0,
        MemoryGrantState::Revoked,
        "not revived"
    );

    let narrowed = create(&mut store, 6, alice, &new_grant(did(21), &["notes"])).expect("grant");
    trust(
        &mut store,
        7,
        FederationDirection::Inbound,
        &[MEMORY_REQUEST_KIND, MEMORY_ANSWER_KIND],
    );
    assert_eq!(
        state(&store, &narrowed).0,
        MemoryGrantState::Revoked,
        "inbound only"
    );
    let reasons: Vec<String> = actions(&store, action::MEMORY_GRANT_REVOKED)
        .into_iter()
        .map(|detail| detail["cause"].clone())
        .collect();
    assert_eq!(reasons, ["peer_ineligible", "peer_ineligible"]);
    store.verify_audit().expect("audit chain valid");
}

/// L4: a member's revoked and expired grants are pruned when they make a
/// new one, beyond the newest 32, so their rows stay within the 64 the
/// list shows; live grants are never pruned.
#[test]
fn old_inactive_grants_are_pruned_when_a_member_grants_again() {
    let fx = fixture();
    let (mut store, alice) = granting_store(&fx.path);
    let mut short = new_grant(did(30), &["notes"]);
    short.expires_at = at(150);
    store
        .create_memory_grant(&mutation(2, alice, at(101)), &short, ok)
        .expect("a grant that expires at 150");
    let other = create(&mut store, 3, alice, &new_grant(did(31), &["notes"])).expect("live");

    for i in 0..40u16 {
        store
            .create_memory_grant(
                &mutation(10 + i, alice, at(200 + u64::from(i))),
                &new_grant(did(20), &["notes"]),
                ok,
            )
            .expect("a replacing grant");
    }
    let rows = store.memory_grants(alice, 1000).expect("list");
    let active: Vec<_> = rows
        .iter()
        .filter(|grant| grant.state == MemoryGrantState::Active && grant.expires_at > at(300))
        .collect();
    assert_eq!(
        active.len(),
        2,
        "the newest replacement and the other grant"
    );
    assert!(
        rows.iter().any(|grant| grant.grant_id == other.grant_id),
        "live kept"
    );
    assert_eq!(rows.len(), 2 + 32, "two live, the newest 32 inactive");
    assert!(
        rows.iter().all(|grant| grant.grant_id != event(2)),
        "the expired grant, oldest, is pruned"
    );
    assert!(
        rows.iter().all(|grant| grant.grant_id != event(10)),
        "the oldest revoked"
    );
    assert!(
        rows.iter().any(|grant| grant.grant_id == event(48)),
        "the newest revoked"
    );

    let created = actions(&store, action::MEMORY_GRANT_CREATED);
    assert!(
        created[..34]
            .iter()
            .all(|detail| !detail.contains_key("pruned")),
        "positive control: nothing pruned while under the bound"
    );
    assert!(created.last().expect("records").contains_key("pruned"));
    store.verify_audit().expect("audit chain valid");
}

/// Refusals before any grant is identified are written as one record per
/// peer with the counts of each reason, the window's start and nothing
/// the request supplied: no rumor, request, grantor or grantee. An empty
/// tally writes nothing.
#[test]
fn an_aggregated_refusal_names_the_peer_its_counts_and_nothing_else() {
    let fx = fixture();
    let (mut store, _) = granting_store(&fx.path);
    let mut counts = std::collections::BTreeMap::new();
    store
        .record_memory_refusal_tally(
            &MemoryRefusalTally {
                peer: peer(),
                since: at(290),
                counts: &counts,
            },
            at(300),
        )
        .expect("empty tally");
    assert!(
        actions(&store, action::MEMORY_GRANT_REFUSED).is_empty(),
        "an empty tally writes nothing"
    );

    counts.insert("signature", 3);
    counts.insert("envelope", 1);
    counts.insert("stale", 2);
    store
        .record_memory_refusal_tally(
            &MemoryRefusalTally {
                peer: peer(),
                since: at(290),
                counts: &counts,
            },
            at(300),
        )
        .expect("tally");
    let refused = actions(&store, action::MEMORY_GRANT_REFUSED);
    assert_eq!(refused.len(), 1, "one record for the tally");
    let detail = &refused[0];
    assert_eq!(detail["peer"], peer().to_string());
    assert_eq!(detail["reason"], "envelope,signature,stale");
    assert_eq!(detail["counts"], "envelope:1,signature:3,stale:2");
    assert_eq!(detail["count"], "6");
    assert_eq!(detail["since"], at(290).as_secs().to_string());
    assert_eq!(detail["outcome"], "refused");
    let keys: Vec<&str> = detail.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        ["count", "counts", "outcome", "peer", "reason", "since"],
        "nothing the request supplied"
    );
    store.verify_audit().expect("audit chain valid");
}

/// A status answer to a request refused before any grant was identified
/// is queued under the same peer checks as the node's other messages,
/// for the answer kind only, and writes no audit record of its own: the
/// refusal's aggregated record counts it. Positive control: the node's
/// ordinary system path writes one `federation.message_queued` record.
#[test]
fn a_status_answer_before_a_grant_is_queued_without_an_audit_record() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    let answer = outbound(0xc1, MEMORY_ANSWER_KIND);
    assert_eq!(
        store.queue_memory_status_answer(&answer, at(100)),
        Err(FederationError::UnknownPeer)
    );
    trust(
        &mut store,
        1,
        FederationDirection::Inbound,
        &[MEMORY_ANSWER_KIND],
    );
    assert_eq!(
        store.queue_memory_status_answer(&answer, at(100)),
        Err(FederationError::PeerNotTrusted),
        "outbound not allowed"
    );
    trust_for_memory(&mut store, 2);
    for kind in [14, MEMORY_REQUEST_KIND] {
        assert_eq!(
            store.queue_memory_status_answer(&outbound(0xc2, kind), at(100)),
            Err(FederationError::KindNotAllowed),
            "kind {kind}"
        );
    }
    assert!(
        store.federation_outbox(10).expect("outbox").is_empty(),
        "no refusal queued anything"
    );

    let entry = store
        .queue_memory_status_answer(&answer, at(100))
        .expect("queued");
    assert_eq!(entry.state, OutboxState::Queued);
    assert_eq!(
        store.due_federation_outbox(at(100), 10).expect("due").len(),
        1,
        "the outbox worker delivers it"
    );
    assert_eq!(
        store.queue_memory_status_answer(&answer, at(101)),
        Err(FederationError::DuplicateOutbox)
    );
    assert!(
        actions(&store, action::FEDERATION_MESSAGE_QUEUED).is_empty(),
        "no record per answer"
    );
    store
        .queue_federation_system_message(
            Actor::System,
            &outbound(0xc3, MEMORY_ANSWER_KIND),
            at(102),
        )
        .expect("positive control");
    assert_eq!(actions(&store, action::FEDERATION_MESSAGE_QUEUED).len(), 1);
    store.verify_audit().expect("audit chain valid");
}
