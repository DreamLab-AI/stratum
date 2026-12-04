//! Regression tests for the Step 3b-1 code review
//! (`docs/expectations/step-3b1-code-review.md`) in the store: S20 (only the
//! reasons the lifecycle lets go may be cleared), S21 (what removing one of
//! several reasons writes, pinned as the code reads the contract today), S22
//! (key audit records for restore carry an operation) and S36 (every field
//! of every key audit record, on every path that writes one).

use stratum_node_core::{DidNostr, EventId, Sha256Digest};
use stratum_store::{
    action, Actor, AppKeyError, AuditDetail, KeyDisableReason, Mutation, NewAppKey, Store,
    StoredResponse,
};

use crate::app_keys::admit_active_member;
use crate::common::{admin, at, audit_len, bound, did, fixture, op};

fn new_key(pk: DidNostr, owner: DidNostr, installation: &str) -> NewAppKey {
    NewAppKey {
        pk,
        installation_id: installation.to_owned(),
        owner,
        generation: 1,
        origin: "https://stratum.test".to_owned(),
    }
}

fn mutation(byte: u8, operation: &str, now: u64) -> Mutation {
    Mutation::new(EventId::from_bytes([byte; 32]), admin(), at(now))
        .with_operation_id(op(operation))
        .with_request_sha256(Sha256Digest::of(operation.as_bytes()))
}

fn suspend(store: &mut Store, owner: DidNostr, byte: u8, operation: &str, now: u64) {
    store
        .suspend_member(&mutation(byte, operation, now), owner, |_| {
            StoredResponse::new(200, b"{}".to_vec())
        })
        .expect("suspend");
}

fn resume(store: &mut Store, owner: DidNostr, byte: u8, operation: &str, now: u64) {
    store
        .resume_member(&mutation(byte, operation, now), owner, |_| {
            StoredResponse::new(200, b"{}".to_vec())
        })
        .expect("resume");
}

/// Every audit record whose action starts with `key.`, from `from` on, as
/// (action, actor, detail).
fn key_records(store: &Store, from: u64) -> Vec<(String, Actor, AuditDetail)> {
    store
        .audit_entries(from, 1000)
        .expect("entries")
        .into_iter()
        .filter(|e| e.record().action().starts_with("key."))
        .map(|e| {
            (
                e.record().action().to_owned(),
                e.record().actor(),
                e.record().detail().clone(),
            )
        })
        .collect()
}

/// The exact detail every key record carries.
fn detail(
    pk: DidNostr,
    installation: &str,
    owner: DidNostr,
    rev: u64,
    operation: &str,
    reason: Option<&str>,
) -> AuditDetail {
    let mut d = AuditDetail::new();
    d.insert("target".to_owned(), pk.to_string());
    d.insert("installation".to_owned(), installation.to_owned());
    d.insert("owner".to_owned(), owner.to_string());
    d.insert("generation".to_owned(), "1".to_owned());
    d.insert("rev".to_owned(), rev.to_string());
    d.insert("operation_id".to_owned(), operation.to_owned());
    if let Some(reason) = reason {
        d.insert("reason".to_owned(), reason.to_owned());
    }
    d
}

/// S20: `withdrawal` and `application` are never removed by the lifecycle
/// (withdrawal ends in destruction; a disabled application's version is
/// never approved again), so the store refuses to clear them: nothing
/// changes and no audit record is written. `suspension` and `restore`, which
/// resume removes, still clear.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "each refused reason, alone and together, then the positive control"
)]
fn s20_withdrawal_and_application_cannot_be_cleared() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    let alice = did(12);
    admit_active_member(&mut store, alice, 12);
    let pk = did(70);
    store
        .record_app_key(
            Actor::Principal(alice),
            &new_key(pk, alice, "inst-20"),
            Some("c"),
            at(40),
        )
        .expect("create");
    for reason in [KeyDisableReason::Withdrawal, KeyDisableReason::Application] {
        store
            .disable_app_key(Actor::Principal(alice), pk, 1, reason, Some("d"), at(41))
            .expect("disable");
    }
    let before = store.app_key(pk).expect("read").expect("key");
    let len = audit_len(&store);
    for reason in [KeyDisableReason::Withdrawal, KeyDisableReason::Application] {
        assert_eq!(
            store.clear_app_key_disable_reason(
                Actor::Principal(alice),
                pk,
                1,
                reason,
                Some("clear"),
                at(42)
            ),
            Err(AppKeyError::InvalidTransition),
            "{reason} is not cleared"
        );
    }
    // Alone on the key, too: the reason set would become empty and enable it.
    let lone = did(71);
    store
        .record_app_key(
            Actor::Principal(alice),
            &new_key(lone, alice, "inst-21"),
            Some("c2"),
            at(43),
        )
        .expect("create");
    store
        .disable_app_key(
            Actor::Principal(alice),
            lone,
            1,
            KeyDisableReason::Withdrawal,
            Some("w"),
            at(44),
        )
        .expect("withdraw");
    let lone_before = store.app_key(lone).expect("read").expect("key");
    let len_lone = audit_len(&store);
    assert_eq!(
        store.clear_app_key_disable_reason(
            Actor::Principal(alice),
            lone,
            1,
            KeyDisableReason::Withdrawal,
            Some("clear"),
            at(45)
        ),
        Err(AppKeyError::InvalidTransition),
        "a lone withdrawal is not cleared"
    );
    assert_eq!(
        store.app_key(lone).expect("read").expect("key"),
        lone_before,
        "unchanged"
    );
    assert_eq!(audit_len(&store), len_lone, "no audit record");
    assert_eq!(
        store.app_key(pk).expect("read").expect("key"),
        before,
        "unchanged"
    );
    assert!(
        len <= len_lone,
        "audit grew only by the second key's own records"
    );

    // Positive control: restore and suspension still clear.
    let other = did(72);
    store
        .record_app_key(
            Actor::Principal(alice),
            &new_key(other, alice, "inst-22"),
            Some("c3"),
            at(46),
        )
        .expect("create");
    for reason in [KeyDisableReason::Restore, KeyDisableReason::Suspension] {
        store
            .disable_app_key(Actor::Principal(alice), other, 1, reason, Some("d"), at(47))
            .expect("disable");
    }
    for reason in [KeyDisableReason::Restore, KeyDisableReason::Suspension] {
        store
            .clear_app_key_disable_reason(
                Actor::Principal(alice),
                other,
                1,
                reason,
                Some("r"),
                at(48),
            )
            .expect("clears");
    }
    let cleared = store.app_key(other).expect("read").expect("key");
    assert!(
        cleared.is_enabled() && cleared.reasons().is_empty(),
        "enabled again"
    );
}

/// S21, pinned: removing one reason while another remains changes the row
/// (the reason set) and writes no key record, because the contract's row
/// "reason removed" names `key.enabled`, written when the set becomes
/// empty. The member's own `member.resumed` record is written. If the
/// contract is changed to want a record here, this test is the one to
/// change.
#[test]
fn s21_removing_one_of_two_reasons_writes_no_key_record() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    let alice = did(13);
    admit_active_member(&mut store, alice, 13);
    let pk = did(73);
    store
        .record_app_key(
            Actor::Principal(alice),
            &new_key(pk, alice, "inst-23"),
            Some("c"),
            at(40),
        )
        .expect("create");
    store
        .disable_app_key(
            Actor::Principal(alice),
            pk,
            1,
            KeyDisableReason::Application,
            Some("a"),
            at(41),
        )
        .expect("application");
    suspend(&mut store, alice, 0x91, "sus-21", 50);
    let from = audit_len(&store);
    resume(&mut store, alice, 0x92, "res-21", 60);
    let key = store.app_key(pk).expect("read").expect("key");
    assert_eq!(
        key.reasons(),
        &[KeyDisableReason::Application],
        "suspension removed"
    );
    assert!(!key.is_enabled(), "still disabled");
    assert!(key_records(&store, from).is_empty(), "no key record");
    let actions: Vec<String> = store
        .audit_entries(from, 100)
        .expect("entries")
        .iter()
        .map(|e| e.record().action().to_owned())
        .collect();
    assert_eq!(
        actions,
        [action::MEMBER_RESUMED],
        "the member's record only"
    );
}

/// S36 and S22: every key audit record, on every path that writes one
/// (create, enable, suspend, resume, restore, the owner's resume after a
/// restore, withdrawal, destruction), carries exactly actor, target,
/// installation, owner, generation, rev and operation, plus the reason on a
/// disable, and nothing else.
#[test]
fn s36_every_key_record_carries_every_field() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    let alice = did(14);
    admit_active_member(&mut store, alice, 14);
    let pk = did(74);
    let inst = "inst-36";
    let from = audit_len(&store);
    let me = Actor::Principal(alice);
    let administrator = Actor::Principal(admin());

    store
        .record_app_key(me, &new_key(pk, alice, inst), Some("op-create"), at(40))
        .expect("create");
    store
        .enable_app_key(me, pk, 1, Some("op-enable"), at(41))
        .expect("enable");
    suspend(&mut store, alice, 0x81, "op-suspend", 50);
    resume(&mut store, alice, 0x82, "op-resume", 60);
    store
        .mark_all_app_keys_restored_with_operation(at(70), "op-restore")
        .expect("restore");
    store
        .clear_app_key_disable_reason(
            me,
            pk,
            1,
            KeyDisableReason::Restore,
            Some("op-owner-resume"),
            at(80),
        )
        .expect("owner resume");
    store
        .disable_app_key(
            me,
            pk,
            1,
            KeyDisableReason::Withdrawal,
            Some("op-withdraw"),
            at(90),
        )
        .expect("withdraw");
    store
        .mark_app_key_destroyed(Actor::System, pk, 1, Some("op-destroy"), at(100))
        .expect("destroy");

    let expected = vec![
        (
            action::KEY_CREATED,
            me,
            detail(pk, inst, alice, 1, "op-create", None),
        ),
        (
            action::KEY_ENABLED,
            me,
            detail(pk, inst, alice, 2, "op-enable", None),
        ),
        (
            action::KEY_DISABLED,
            administrator,
            detail(pk, inst, alice, 3, "op-suspend", Some("suspension")),
        ),
        (
            action::KEY_ENABLED,
            administrator,
            detail(pk, inst, alice, 4, "op-resume", None),
        ),
        (
            action::KEY_DISABLED,
            Actor::Operator,
            detail(pk, inst, alice, 5, "op-restore", Some("restore")),
        ),
        (
            action::KEY_ENABLED,
            me,
            detail(pk, inst, alice, 6, "op-owner-resume", None),
        ),
        (
            action::KEY_DISABLED,
            me,
            detail(pk, inst, alice, 7, "op-withdraw", Some("withdrawal")),
        ),
        (
            action::KEY_DESTROYED,
            Actor::System,
            detail(pk, inst, alice, 8, "op-destroy", None),
        ),
    ];
    let got = key_records(&store, from);
    assert_eq!(
        got.len(),
        expected.len(),
        "one record per transition: {got:#?}"
    );
    for (i, ((action, actor, detail), (want_action, want_actor, want_detail))) in
        got.iter().zip(&expected).enumerate()
    {
        assert_eq!(action, want_action, "record {i}: action");
        assert_eq!(actor, want_actor, "record {i}: actor");
        assert_eq!(detail, want_detail, "record {i}: every field, nothing else");
    }
}

/// S22: the restore path that takes no operation still exists for callers
/// not yet moved; its records are otherwise complete, and the one that
/// takes an operation records it.
#[test]
fn s22_restore_with_an_operation_records_it() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    let alice = did(15);
    admit_active_member(&mut store, alice, 15);
    let (k1, k2) = (did(75), did(76));
    store
        .record_app_key(
            Actor::Principal(alice),
            &new_key(k1, alice, "inst-a"),
            Some("c1"),
            at(40),
        )
        .expect("create");
    store
        .record_app_key(
            Actor::Principal(alice),
            &new_key(k2, alice, "inst-b"),
            Some("c2"),
            at(41),
        )
        .expect("create");
    let from = audit_len(&store);
    let restored = store
        .mark_all_app_keys_restored_with_operation(at(50), "restore-7")
        .expect("restore");
    assert_eq!(restored.len(), 2, "both keys");
    let records = key_records(&store, from);
    assert_eq!(records.len(), 2, "one record per key");
    // Records come in public-key order, as the keys are listed.
    let mut keys = [(k1, "inst-a"), (k2, "inst-b")];
    keys.sort_by_key(|(pk, _)| pk.to_string());
    for ((_, actor, detail), (pk, inst)) in records.iter().zip(keys) {
        assert_eq!(*actor, Actor::Operator, "the operator restores");
        assert_eq!(
            *detail,
            self::detail(pk, inst, alice, 2, "restore-7", Some("restore")),
            "complete"
        );
    }
}
