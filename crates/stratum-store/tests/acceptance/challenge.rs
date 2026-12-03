//! Challenge creation, limits, fetch and expiry.

use stratum_node_core::{ChallengeId, ClaimBody, ClaimFields, Revision, Sha256Digest};
use stratum_store::{action, Actor, ChallengeError, Store};

use crate::common::{
    admin, at, body_for, bound, fixture, issue, node, now, other, prepared, CONFIG, MAX_CHALLENGES,
    TTL,
};

#[test]
fn challenge_keeps_exact_bytes_and_config_text() {
    let fx = fixture();
    let mut store = prepared(&fx.path);
    let body = issue(&mut store, 3, admin());
    let fetched = store
        .challenge(body.nonce())
        .expect("fetch")
        .expect("challenge exists");
    assert_eq!(
        fetched.claim_body().as_bytes(),
        body.as_bytes(),
        "exact bytes"
    );
    assert_eq!(fetched.config_text(), CONFIG, "exact config text");
    assert_eq!(fetched.expires_at(), at(TTL), "expiry");
    assert!(!fetched.is_expired(at(TTL - 1)), "live before expiry");
    assert!(fetched.is_expired(at(TTL)), "expired at expiry");
}

#[test]
fn outstanding_challenges_are_capped() {
    let fx = fixture();
    let mut store = prepared(&fx.path);
    for nonce in 0..16u8 {
        issue(&mut store, nonce, admin());
    }
    let extra = body_for(100, admin(), CONFIG);
    assert_eq!(
        store.create_challenge(&extra, CONFIG, now(), MAX_CHALLENGES),
        Err(ChallengeError::TooManyOutstanding { max: 16 }),
        "seventeenth refused"
    );
    // Once the earlier ones expire they are purged and no longer count.
    let later = ClaimBody::new(ClaimFields {
        expires_at: at(2 * TTL),
        ..*extra.fields()
    });
    store
        .create_challenge(&later, CONFIG, at(TTL), MAX_CHALLENGES)
        .expect("room after expiry");
    assert_eq!(
        store.outstanding_challenges(at(TTL)).expect("count"),
        1,
        "only the new one"
    );
}

#[test]
fn invalid_challenges_are_refused() {
    let fx = fixture();
    let mut store = prepared(&fx.path);
    let good = body_for(1, admin(), CONFIG);
    let with = |change: &dyn Fn(&mut ClaimFields)| {
        let mut fields = *good.fields();
        change(&mut fields);
        ClaimBody::new(fields)
    };
    let cases = [
        (
            with(&|f| f.config_sha256 = Sha256Digest::of(b"other")),
            ChallengeError::ConfigDigestMismatch,
        ),
        (with(&|f| f.node = other()), ChallengeError::NodeMismatch),
        (
            with(&|f| f.expires_at = now()),
            ChallengeError::AlreadyExpired,
        ),
        (
            with(&|f| f.base_revision = Revision::new(1)),
            ChallengeError::StaleBase {
                base: Revision::new(1),
                head: Revision::new(0),
            },
        ),
    ];
    for (body, expected) in cases {
        assert_eq!(
            store.create_challenge(&body, CONFIG, now(), MAX_CHALLENGES),
            Err(expected.clone()),
            "expected {expected:?}"
        );
    }
    store
        .create_challenge(&good, CONFIG, now(), MAX_CHALLENGES)
        .expect("good challenge");
    assert_eq!(
        store.create_challenge(&good, CONFIG, now(), MAX_CHALLENGES),
        Err(ChallengeError::DuplicateChallenge),
        "duplicate nonce"
    );
}

#[test]
fn challenge_needs_a_recorded_node_did() {
    let fx = fixture();
    let mut store = Store::open(&fx.path).expect("open");
    assert_eq!(
        store.create_challenge(&body_for(1, admin(), CONFIG), CONFIG, now(), MAX_CHALLENGES),
        Err(ChallengeError::NodeDidUnset),
        "no node did"
    );
}

#[test]
fn no_challenges_after_binding() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    assert_eq!(
        store.create_challenge(&body_for(9, admin(), CONFIG), CONFIG, now(), MAX_CHALLENGES),
        Err(ChallengeError::AlreadyBound),
        "bootstrap closed"
    );
}

#[test]
fn challenge_creation_is_not_audited() {
    let fx = fixture();
    let mut store = prepared(&fx.path);
    let before = store.audit_checkpoint().expect("checkpoint");
    issue(&mut store, 1, admin());
    assert_eq!(
        store.audit_checkpoint().expect("checkpoint"),
        before,
        "no record"
    );
}

#[test]
fn expire_all_challenges_clears_them_and_audits() {
    let fx = fixture();
    let mut store = prepared(&fx.path);
    issue(&mut store, 1, admin());
    issue(&mut store, 2, other());
    let count = store
        .expire_all_challenges(at(5), Actor::Operator)
        .expect("expire");
    assert_eq!(count, 2, "both expired");
    assert_eq!(
        store.outstanding_challenges(now()).expect("count"),
        0,
        "none left"
    );
    assert!(
        store
            .challenge(ChallengeId::from_bytes([1; 16]))
            .expect("fetch")
            .is_none(),
        "challenge gone"
    );
    let tail = store.audit_checkpoint().expect("checkpoint").sequence();
    let entry = &store.audit_entries(tail, 1).expect("entries")[0];
    assert_eq!(
        entry.record().action(),
        action::CHALLENGES_EXPIRED,
        "action"
    );
    assert_eq!(entry.record().actor(), Actor::Operator, "actor");
    assert_eq!(entry.record().node(), Some(node()), "node did");
    assert_eq!(
        entry.record().detail().get("count").map(String::as_str),
        Some("2"),
        "count"
    );
}

#[test]
fn purge_removes_only_expired_challenges() {
    let fx = fixture();
    let mut store = prepared(&fx.path);
    issue(&mut store, 1, admin());
    assert_eq!(
        store.purge_expired_challenges(at(TTL - 1)).expect("purge"),
        0,
        "live kept"
    );
    assert_eq!(
        store.purge_expired_challenges(at(TTL)).expect("purge"),
        1,
        "expired removed"
    );
}
