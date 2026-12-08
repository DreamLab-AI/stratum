//! Step 4e memory grants in the store: creation and replacement (MG5),
//! revocation by the grantor (MG6), by peer withdrawal (MG7) and by the
//! grantor's archive or removal (MG8), and the schema 6 migration.

use std::time::Duration;

use stratum_node_core::{
    DidNostr, EventId, FederationDirection, MemberState, MemoryGrantRevocation, MemoryGrantState,
    Sha256Digest, UnixTime, MAX_MEMORY_GRANTS_PER_MEMBER, MAX_MEMORY_GRANT_SECS,
    MEMORY_ANSWER_KIND, MEMORY_REQUEST_KIND,
};
use stratum_store::{
    action, Actor, ArchivePolicy, MemoryGrant, MemoryGrantError, Mutation, NewArchive,
    NewMemoryGrant, NewPeer, Outcome, Removal, Store, StoredResponse, DB_SCHEMA_VERSION,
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
        "still full, and the refused replacement attempt rolled back nothing live"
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
fn a_schema_5_file_migrates_to_6_and_reads_as_5_until_then() {
    let fx = fixture();
    {
        let (mut store, _) = bound(&fx.path);
        trust(&mut store, 1, FederationDirection::Both, &[14]);
    }
    // Take the file back to what a Step 4a binary wrote.
    {
        let conn = raw(&fx.path);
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
    assert_eq!(DB_SCHEMA_VERSION, 6, "schema 6");
    let migrated = actions(&store, action::STORE_MIGRATED);
    assert_eq!(migrated.len(), 1, "one migration record");
    assert_eq!(migrated[0]["from"], "5", "from");
    assert_eq!(migrated[0]["to"], "6", "to");

    let alice = did(10);
    admit_active_member(&mut store, alice, 10);
    trust_for_memory(&mut store, 2);
    create(&mut store, 3, alice, &new_grant(did(20), &["notes"]))
        .expect("the migrated file takes a grant");
    store.verify_audit().expect("audit chain valid");
}
