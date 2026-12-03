//! Config apply guarded by the base revision, its race, replay and
//! idempotency, the active marker and generic operations (E1.4, E1.8).

use std::sync::Barrier;
use std::thread;

use stratum_node_core::{Revision, Sha256Digest};
use stratum_store::{
    action, ActivateError, Actor, ApplyError, AuditDetail, OperationConflictError, OperationError,
    Outcome, Store, StoredResponse,
};

use crate::common::{admin, apply_mutation, bound, fixture, now, other, prepared, raw, state};

const NEW_CONFIG: &str = "# edited\n[node]\nname = \"renamed\"\n";

fn applied(revision: &stratum_store::AppliedRevision) -> StoredResponse {
    StoredResponse::new(
        200,
        format!("{{\"revision\":{}}}", revision.revision()).into_bytes(),
    )
}

#[test]
fn apply_on_the_head_creates_the_next_revision() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    let outcome = store
        .apply_config(
            &apply_mutation(2, admin(), "apply-1", b"body-1"),
            Revision::new(1),
            NEW_CONFIG,
            applied,
        )
        .expect("apply");
    let Outcome::Fresh { value, .. } = outcome else {
        panic!("fresh apply");
    };
    assert_eq!(value.base(), Revision::new(1), "base");
    assert_eq!(value.revision(), Revision::new(2), "new revision");
    assert_eq!(
        value.config_sha256(),
        Sha256Digest::of(NEW_CONFIG.as_bytes()),
        "digest"
    );
    assert_eq!(
        store.head_revision().expect("head"),
        Revision::new(2),
        "head moved"
    );
    assert_eq!(
        store
            .config_text(Revision::new(2))
            .expect("text")
            .as_deref(),
        Some(NEW_CONFIG),
        "exact text"
    );
    let entry = &store
        .audit_entries(value.audit().sequence(), 1)
        .expect("entries")[0];
    assert_eq!(entry.record().action(), action::CONFIG_APPLIED, "action");
    assert_eq!(
        entry
            .record()
            .detail()
            .get("operation_id")
            .map(String::as_str),
        Some("apply-1"),
        "operation id audited"
    );
}

#[test]
fn stale_apply_is_refused_and_head_unchanged() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    store
        .apply_config(
            &apply_mutation(2, admin(), "apply-1", b"body-1"),
            Revision::new(1),
            NEW_CONFIG,
            applied,
        )
        .expect("apply");
    let before = state(&store);
    let error = store
        .apply_config(
            &apply_mutation(3, admin(), "apply-2", b"body-2"),
            Revision::new(1),
            "x = 1\n",
            |_| unreachable!("refused"),
        )
        .expect_err("stale");
    assert_eq!(
        error,
        ApplyError::Stale {
            base: Revision::new(1),
            head: Revision::new(2)
        },
        "typed stale error"
    );
    assert_eq!(state(&store), before, "nothing changed");
}

#[test]
fn apply_needs_the_bound_administrator() {
    let fx = fixture();
    let mut unbound = prepared(&fx.path);
    assert_eq!(
        unbound.apply_config(
            &apply_mutation(2, admin(), "a", b"b"),
            Revision::new(0),
            NEW_CONFIG,
            applied
        ),
        Err(ApplyError::NotBound),
        "unbound"
    );
    drop(unbound);
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    let before = state(&store);
    assert_eq!(
        store.apply_config(
            &apply_mutation(2, other(), "a", b"b"),
            Revision::new(1),
            NEW_CONFIG,
            applied
        ),
        Err(ApplyError::NotAdministrator),
        "second key"
    );
    assert_eq!(state(&store), before, "nothing changed");
}

#[test]
fn replayed_apply_returns_identical_bytes_and_audits_nothing() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    let mutation = apply_mutation(2, admin(), "apply-1", b"body-1");
    let first = store
        .apply_config(&mutation, Revision::new(1), NEW_CONFIG, applied)
        .expect("apply")
        .into_response();
    let before = state(&store);
    let repeat = store
        .apply_config(&mutation, Revision::new(1), NEW_CONFIG, |_| {
            unreachable!("replay")
        })
        .expect("replay");
    assert!(repeat.is_replayed(), "replayed, not stale");
    assert_eq!(repeat.response(), &first, "byte-identical");
    assert_eq!(state(&store), before, "head and audit length unchanged");
}

#[test]
fn operation_id_retry_and_conflict() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    let first = store
        .apply_config(
            &apply_mutation(2, admin(), "apply-1", b"body-1"),
            Revision::new(1),
            NEW_CONFIG,
            applied,
        )
        .expect("apply")
        .into_response();
    let before = state(&store);
    // Same body re-signed: a new event ID, same operation ID and digest.
    let retry = store
        .apply_config(
            &apply_mutation(3, admin(), "apply-1", b"body-1"),
            Revision::new(1),
            NEW_CONFIG,
            |_| unreachable!("retry"),
        )
        .expect("retry");
    assert!(retry.is_replayed(), "retry returns the stored result");
    assert_eq!(retry.into_response(), first, "same response");
    // Same operation ID on a different body is a conflict.
    let conflict = store
        .apply_config(
            &apply_mutation(4, admin(), "apply-1", b"body-2"),
            Revision::new(2),
            "y = 2\n",
            applied,
        )
        .expect_err("conflict");
    assert_eq!(
        conflict,
        ApplyError::OperationConflict(OperationConflictError),
        "conflict"
    );
    // The retry is recorded under its own event ID; nothing else changed.
    let mut expected = before;
    expected.replay_rows += 1;
    assert_eq!(state(&store), expected, "only the retry alias was added");
}

#[test]
fn racing_applies_on_one_base_make_one_revision() {
    let fx = fixture();
    drop(bound(&fx.path));
    let barrier = Barrier::new(8);
    let results: Vec<Result<Outcome<_>, ApplyError>> = thread::scope(|scope| {
        let handles: Vec<_> = (0..8u8)
            .map(|i| {
                let barrier = &barrier;
                let path = &fx.path;
                scope.spawn(move || {
                    let mut store = Store::open(path).expect("open");
                    let text = format!("value = {i}\n");
                    let operation = format!("race-{i}");
                    barrier.wait();
                    store.apply_config(
                        &apply_mutation(50 + i, admin(), &operation, text.as_bytes()),
                        Revision::new(1),
                        &text,
                        applied,
                    )
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("thread"))
            .collect()
    });
    let fresh = results
        .iter()
        .filter(|r| matches!(r, Ok(Outcome::Fresh { .. })))
        .count();
    assert_eq!(fresh, 1, "exactly one apply commits: {results:?}");
    assert!(
        results
            .iter()
            .all(|r| matches!(r, Ok(Outcome::Fresh { .. }) | Err(ApplyError::Stale { .. }))),
        "the rest are stale: {results:?}"
    );
    let store = Store::open(&fx.path).expect("open");
    assert_eq!(
        store.head_revision().expect("head"),
        Revision::new(2),
        "one new revision"
    );
}

#[test]
fn failed_audit_insert_fails_the_apply() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    let before = state(&store);
    raw(&fx.path)
        .execute_batch(
            "CREATE TRIGGER no_audit BEFORE INSERT ON audit BEGIN SELECT RAISE(ABORT, 'x'); END",
        )
        .expect("trigger");
    let error = store
        .apply_config(
            &apply_mutation(2, admin(), "apply-1", b"body"),
            Revision::new(1),
            NEW_CONFIG,
            applied,
        )
        .expect_err("audit failure");
    assert!(
        matches!(error, ApplyError::Database(_)),
        "database error: {error:?}"
    );
    raw(&fx.path)
        .execute_batch("DROP TRIGGER no_audit")
        .expect("drop trigger");
    assert_eq!(state(&store), before, "head unchanged");
}

#[test]
fn active_revision_is_set_separately() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    assert_eq!(store.active_revision().expect("active"), None, "unset");
    assert_eq!(
        store.set_active_revision(Revision::new(5), now(), Actor::System),
        Err(ActivateError::UnknownRevision(Revision::new(5))),
        "unknown revision"
    );
    store
        .set_active_revision(Revision::new(1), now(), Actor::System)
        .expect("activate");
    let len = state(&store).audit_len;
    store
        .set_active_revision(Revision::new(1), now(), Actor::System)
        .expect("activate again");
    assert_eq!(state(&store).audit_len, len, "repeat appends nothing");
    store
        .apply_config(
            &apply_mutation(2, admin(), "apply-1", b"body"),
            Revision::new(1),
            NEW_CONFIG,
            applied,
        )
        .expect("apply");
    assert_eq!(
        store.active_revision().expect("active"),
        Some(Revision::new(1)),
        "lags head"
    );
    assert_eq!(
        store.head_revision().expect("head"),
        Revision::new(2),
        "head moved"
    );
}

#[test]
fn record_operation_is_audited_and_idempotent() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    let mutation = apply_mutation(2, admin(), "backup-1", b"backup-body");
    let detail = AuditDetail::from([("manifest_sha256".to_owned(), "00".repeat(32))]);
    let respond =
        |cp: &stratum_store::Checkpoint| StoredResponse::new(200, cp.to_string().into_bytes());
    let first = store
        .record_operation(&mutation, "backup.created", &detail, respond)
        .expect("record");
    let len = state(&store).audit_len;
    let repeat = store
        .record_operation(&mutation, "backup.created", &detail, respond)
        .expect("repeat");
    assert!(repeat.is_replayed(), "replayed");
    assert_eq!(repeat.response(), first.response(), "same response");
    assert_eq!(state(&store).audit_len, len, "nothing appended");
    assert_eq!(
        store.record_operation(
            &apply_mutation(3, admin(), "b2", b"x"),
            "Bad Action",
            &detail,
            respond
        ),
        Err(OperationError::InvalidAction(
            stratum_store::InvalidActionError
        )),
        "action validated"
    );
    assert_eq!(
        store.record_operation(
            &apply_mutation(4, other(), "b3", b"x"),
            "backup.created",
            &detail,
            respond
        ),
        Err(OperationError::NotAdministrator),
        "administrator only"
    );
}
