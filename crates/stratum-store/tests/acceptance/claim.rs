//! The bootstrap claim: success, every refusal the store owns, replay, the
//! concurrent-claim race and crash safety (E1.7, E1.8).

use std::sync::Barrier;
use std::thread;

use stratum_node_core::{ClaimBody, ClaimFields, Revision};
use stratum_store::{action, Actor, ClaimError, Outcome, Store, StoredResponse};

use crate::common::{
    admin, at, body_for, claim_mutation, claim_response, did, fixture, issue, now, other, prepared,
    raw, state, CONFIG, TOKEN, TTL,
};

#[test]
fn claim_binds_and_commits_revision_one_together() {
    let fx = fixture();
    let mut store = prepared(&fx.path);
    let body = issue(&mut store, 1, admin());
    let before = state(&store).audit_len;
    let outcome = store
        .claim(
            &claim_mutation(1, admin(), &body, now()),
            &body,
            Some(TOKEN),
            claim_response,
        )
        .expect("claim");
    let Outcome::Fresh { value, response } = outcome else {
        panic!("first claim is fresh");
    };
    assert_eq!(value.administrator(), admin(), "receipt administrator");
    assert_eq!(value.revision(), Revision::new(1), "receipt revision");
    assert_eq!(
        response,
        claim_response(&value),
        "response built by the closure"
    );
    let admin_row = store.administrator().expect("read").expect("bound");
    assert_eq!(admin_row.did(), admin(), "administrator bound");
    assert_eq!(admin_row.bound_at(), now(), "bound at the mutation time");
    assert_eq!(
        store.head_revision().expect("head"),
        Revision::new(1),
        "head is 1"
    );
    assert_eq!(
        store
            .config_text(Revision::new(1))
            .expect("text")
            .as_deref(),
        Some(CONFIG),
        "exact config text"
    );
    assert_eq!(
        store.active_revision().expect("active"),
        None,
        "active is separate"
    );
    assert!(
        !store.has_bootstrap_token().expect("token"),
        "token consumed"
    );
    assert!(
        store.challenge(body.nonce()).expect("fetch").is_none(),
        "challenge consumed"
    );
    assert_eq!(state(&store).audit_len, before + 1, "one audit record");
    let tail = store.audit_checkpoint().expect("tail");
    assert_eq!(tail, value.audit(), "receipt names the audit record");
    let entry = &store.audit_entries(tail.sequence(), 1).expect("entries")[0];
    assert_eq!(
        entry.record().action(),
        action::ADMINISTRATOR_BOUND,
        "action"
    );
    assert_eq!(entry.record().actor(), Actor::Principal(admin()), "actor");
    assert_eq!(
        store
            .stored_response(crate::common::event(1))
            .expect("stored"),
        Some(response),
        "response recorded against the event"
    );
}

/// Runs a claim expected to fail and checks that nothing changed.
fn refused(
    store: &mut Store,
    body: &ClaimBody,
    event_byte: u8,
    token: Option<&[u8]>,
) -> ClaimError {
    let before = state(store);
    let error = store
        .claim(
            &claim_mutation(event_byte, body.claimant(), body, now()),
            body,
            token,
            |_| unreachable!("a refused claim never builds a response"),
        )
        .expect_err("claim must be refused");
    assert_eq!(state(store), before, "a refused claim changes nothing");
    error
}

#[test]
fn wrong_token_binds_nothing_and_keeps_the_challenge() {
    let fx = fixture();
    let mut store = prepared(&fx.path);
    let body = issue(&mut store, 1, admin());
    let error = refused(
        &mut store,
        &body,
        2,
        Some(b"wrong-token-wrong-token-wrong!!"),
    );
    assert_eq!(error, ClaimError::TokenRejected, "wrong token");
    assert!(
        store.challenge(body.nonce()).expect("fetch").is_some(),
        "challenge kept"
    );
    store
        .claim(
            &claim_mutation(3, admin(), &body, now()),
            &body,
            Some(TOKEN),
            claim_response,
        )
        .expect("the right token still works");
}

#[test]
fn missing_token_binds_nothing() {
    let fx = fixture();
    let mut store = prepared(&fx.path);
    let body = issue(&mut store, 1, admin());
    assert_eq!(
        refused(&mut store, &body, 2, None),
        ClaimError::TokenMissing,
        "missing token"
    );
}

#[test]
fn second_claim_is_refused() {
    let fx = fixture();
    let mut store = prepared(&fx.path);
    let first = issue(&mut store, 1, admin());
    let second = issue(&mut store, 2, other());
    store
        .claim(
            &claim_mutation(1, admin(), &first, now()),
            &first,
            Some(TOKEN),
            claim_response,
        )
        .expect("first claim");
    assert_eq!(
        refused(&mut store, &second, 2, Some(TOKEN)),
        ClaimError::AlreadyBound,
        "second claim"
    );
    assert_eq!(
        store.administrator().expect("read").map(|a| a.did()),
        Some(admin()),
        "first administrator kept"
    );
}

#[test]
fn replayed_claim_returns_the_stored_response_and_executes_nothing() {
    let fx = fixture();
    let mut store = prepared(&fx.path);
    let body = issue(&mut store, 1, admin());
    let mutation = claim_mutation(1, admin(), &body, now());
    let first = store
        .claim(&mutation, &body, Some(TOKEN), claim_response)
        .expect("claim")
        .into_response();
    let before = state(&store);
    // The repeat arrives later, without the token (already consumed).
    let repeat = store
        .claim(&mutation, &body, None, |_| {
            unreachable!("replay executes nothing")
        })
        .expect("replay");
    assert!(repeat.is_replayed(), "replayed");
    assert_eq!(repeat.response(), &first, "byte-identical response");
    assert_eq!(state(&store), before, "audit length and state unchanged");
}

#[test]
fn expired_challenge_is_refused_at_the_boundary() {
    let fx = fixture();
    let mut store = prepared(&fx.path);
    let body = issue(&mut store, 1, admin());
    let before = state(&store);
    let error = store
        .claim(
            &claim_mutation(2, admin(), &body, at(TTL)),
            &body,
            Some(TOKEN),
            |_| unreachable!("refused"),
        )
        .expect_err("expired");
    assert_eq!(error, ClaimError::ChallengeExpired, "expired at expires_at");
    assert_eq!(state(&store), before, "nothing changed");
    store
        .claim(
            &claim_mutation(3, admin(), &body, at(TTL - 1)),
            &body,
            Some(TOKEN),
            claim_response,
        )
        .expect("one second earlier is live");
}

#[test]
fn altered_body_is_refused() {
    let fx = fixture();
    let mut store = prepared(&fx.path);
    let issued = issue(&mut store, 1, admin());
    let altered = ClaimBody::new(ClaimFields {
        expires_at: at(TTL + 1000),
        ..*issued.fields()
    });
    assert_eq!(
        refused(&mut store, &altered, 2, Some(TOKEN)),
        ClaimError::BodyMismatch,
        "longer expiry"
    );
    // Same nonce, but naming a different claimant who signs it.
    let hijack = ClaimBody::new(ClaimFields {
        claimant: other(),
        ..*issued.fields()
    });
    assert_eq!(
        refused(&mut store, &hijack, 3, Some(TOKEN)),
        ClaimError::BodyMismatch,
        "other claimant"
    );
}

#[test]
fn signer_must_be_the_claimant() {
    let fx = fixture();
    let mut store = prepared(&fx.path);
    let body = issue(&mut store, 1, admin());
    let before = state(&store);
    let error = store
        .claim(
            &claim_mutation(2, other(), &body, now()),
            &body,
            Some(TOKEN),
            |_| unreachable!("refused"),
        )
        .expect_err("wrong signer");
    assert_eq!(
        error,
        ClaimError::ClaimantMismatch,
        "signer is not claimant"
    );
    assert_eq!(state(&store), before, "nothing changed");
}

#[test]
fn unknown_challenge_is_refused() {
    let fx = fixture();
    let mut store = prepared(&fx.path);
    let never_issued = body_for(5, admin(), CONFIG);
    assert_eq!(
        refused(&mut store, &never_issued, 2, Some(TOKEN)),
        ClaimError::UnknownChallenge,
        "never issued"
    );
}

#[test]
fn concurrent_valid_claimants_yield_one_administrator() {
    let fx = fixture();
    let mut setup = prepared(&fx.path);
    let claimants: Vec<_> = (0..8u8).map(|i| did(20 + i)).collect();
    let bodies: Vec<ClaimBody> = claimants
        .iter()
        .zip(0u8..)
        .map(|(claimant, nonce)| issue(&mut setup, nonce, *claimant))
        .collect();
    drop(setup);
    let barrier = Barrier::new(bodies.len());
    let results: Vec<Result<Outcome<_>, ClaimError>> = thread::scope(|scope| {
        let handles: Vec<_> = bodies
            .iter()
            .zip(0u8..)
            .map(|(body, i)| {
                let barrier = &barrier;
                let path = &fx.path;
                scope.spawn(move || {
                    let mut store = Store::open(path).expect("open");
                    barrier.wait();
                    store.claim(
                        &claim_mutation(100 + i, body.claimant(), body, now()),
                        body,
                        Some(TOKEN),
                        claim_response,
                    )
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("thread"))
            .collect()
    });
    let winners: Vec<_> = results
        .iter()
        .filter_map(|r| match r {
            Ok(Outcome::Fresh { value, .. }) => Some(value.administrator()),
            _ => None,
        })
        .collect();
    assert_eq!(winners.len(), 1, "exactly one claim commits: {results:?}");
    assert!(
        results
            .iter()
            .all(|r| matches!(r, Ok(Outcome::Fresh { .. }) | Err(ClaimError::AlreadyBound))),
        "losers see an administrator bound: {results:?}"
    );
    let store = Store::open(&fx.path).expect("open");
    assert_eq!(
        store.administrator().expect("read").map(|a| a.did()),
        Some(winners[0]),
        "the winner is bound"
    );
    assert_eq!(
        store.head_revision().expect("head"),
        Revision::new(1),
        "one revision"
    );
}

fn fail_inserts_into(path: &std::path::Path, table: &str) {
    let trigger = format!(
        "CREATE TRIGGER fail_{table} BEFORE INSERT ON {table} BEGIN SELECT RAISE(ABORT, 'injected'); END"
    );
    raw(path).execute_batch(&trigger).expect("install trigger");
}

fn clear_failure(path: &std::path::Path, table: &str) {
    raw(path)
        .execute_batch(&format!("DROP TRIGGER fail_{table}"))
        .expect("drop trigger");
}

#[test]
fn failure_mid_claim_leaves_no_partial_state() {
    for table in ["audit", "request", "administrator"] {
        let fx = fixture();
        let mut store = prepared(&fx.path);
        let body = issue(&mut store, 1, admin());
        let before = state(&store);
        fail_inserts_into(&fx.path, table);
        let mutation = claim_mutation(1, admin(), &body, now());
        let error = store
            .claim(&mutation, &body, Some(TOKEN), claim_response)
            .expect_err("injected failure");
        assert!(
            matches!(error, ClaimError::Database(_)),
            "{table}: database error: {error:?}"
        );
        assert_eq!(state(&store), before, "{table}: nothing committed");
        assert!(
            store.challenge(body.nonce()).expect("fetch").is_some(),
            "{table}: challenge kept"
        );
        assert_eq!(
            store.config_text(Revision::new(1)).expect("text"),
            None,
            "{table}: no revision"
        );
        assert_eq!(
            store.stored_response(mutation.event_id()).expect("replay"),
            None,
            "{table}: no replay row"
        );
        clear_failure(&fx.path, table);
        let retried = store
            .claim(&mutation, &body, Some(TOKEN), claim_response)
            .expect("same request succeeds once the fault is gone");
        assert!(
            !retried.is_replayed(),
            "{table}: executed fresh, not replayed"
        );
    }
}

#[test]
fn stored_response_bytes_are_returned_verbatim() {
    let fx = fixture();
    let mut store = prepared(&fx.path);
    let body = issue(&mut store, 1, admin());
    let mutation = claim_mutation(1, admin(), &body, now());
    let odd = StoredResponse::new(201, vec![0, 159, 146, 150, b'{', 0xff]);
    let expected = odd.clone();
    store
        .claim(&mutation, &body, Some(TOKEN), move |_| odd)
        .expect("claim");
    let repeat = store
        .claim(&mutation, &body, None, |_| unreachable!("replay"))
        .expect("replay");
    assert_eq!(
        repeat.into_response(),
        expected,
        "status and arbitrary bytes kept"
    );
}
