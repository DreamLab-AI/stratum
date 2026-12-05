//! E3b.30 (key transitions) and application key storage tests:
//! every transition (`key.created`, `key.enabled`, `key.disabled`,
//! `key.destroyed`) is conditional, audited with actor, target, generation,
//! rev and `operation_id`, and writes no audit record when its guard fails.

use std::time::Duration;

use stratum_node_core::{EventId, InvitationId, MemberState, Sha256Digest};
use stratum_store::{
    action, Actor, Admission, AppKeyError, ArchivePolicy, ConfirmedKeyState, DirectoryAppKey,
    Intake, KeyConfirmation, KeyDisableReason, Member, Mutation, NewAppKey, NewInvitation, PodData,
    Removal, Store, StoredResponse,
};

use crate::common::{admin, at, bound, did, fixture, op};

pub(crate) fn admit_active_member(
    store: &mut Store,
    member_did: stratum_node_core::DidNostr,
    tag: u8,
) -> Member {
    let inv_id = InvitationId::from_bytes([tag; 16]);
    let issue = Mutation::new(EventId::from_bytes([tag; 32]), admin(), at(10))
        .with_operation_id(op(&format!("inv-{tag}")))
        .with_request_sha256(Sha256Digest::of(format!("inv-{tag}").as_bytes()));
    store
        .issue_invitation(
            &issue,
            &NewInvitation {
                id: inv_id,
                subject: member_did,
                expires_at: at(1000),
                pod_data: PodData::Absent,
                workspace: stratum_store::WorkspaceEvidence::Absent,
            },
            |_| StoredResponse::new(201, b"{}".to_vec()),
        )
        .expect("issue");
    let op_id = op(&format!("admission-{tag}"));
    let redeem = Mutation::new(
        EventId::from_bytes([tag.wrapping_add(100); 32]),
        member_did,
        at(20),
    )
    .with_request_sha256(Sha256Digest::of(inv_id.as_bytes()));
    store
        .redeem(
            &redeem,
            &Admission {
                invitation: inv_id,
                pod_url: format!("https://stratum.test/pods/{}/", member_did.to_hex()),
                operation_id: op_id.clone(),
                max_tenants: 8,
                intake: Intake::Open,
                pod_data: PodData::Absent,
                workspace: stratum_store::WorkspaceEvidence::Absent,
            },
            |_| StoredResponse::new(201, b"{}".to_vec()),
        )
        .expect("redeem");
    store
        .mark_provisioned(member_did, &op_id, at(25))
        .expect("provisioned");
    let confirm = Mutation::new(
        EventId::from_bytes([tag.wrapping_add(200); 32]),
        member_did,
        at(30),
    )
    .with_request_sha256(Sha256Digest::of(b"ok"));
    store
        .confirm_member(&confirm, &op_id, |_| {
            StoredResponse::new(200, b"{}".to_vec())
        })
        .expect("confirm");
    store.member(member_did).expect("read").expect("member")
}

/// E3b.30: every key transition writes an audit record carrying actor, target,
/// generation, rev and `operation_id`, and a failed guard writes nothing.
#[expect(
    clippy::too_many_lines,
    reason = "exercises every key lifecycle transition in order"
)]
#[test]
fn e3b_30_key_transitions_are_audited_and_failed_guards_write_nothing() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    let alice = did(10);
    let member = admit_active_member(&mut store, alice, 10);
    assert_eq!(member.state(), MemberState::Active, "active");

    let app_pk = did(50);
    let new_key = NewAppKey {
        pk: app_pk,
        installation_id: "inst-1".to_owned(),
        owner: alice,
        generation: 1,
        origin: "https://stratum.test".to_owned(),
    };

    // Wrong generation guard fails and writes no audit record.
    let seq_before = store.verify_audit().expect("chain").sequence();
    let bad_gen = NewAppKey {
        generation: 2,
        ..new_key.clone()
    };
    assert_eq!(
        store.record_app_key(Actor::Principal(alice), &bad_gen, Some("op-bad"), at(40)),
        Err(AppKeyError::GenerationMismatch),
        "wrong generation refused"
    );
    assert_eq!(
        store.verify_audit().expect("chain").sequence(),
        seq_before,
        "no audit record on guard failure"
    );

    // Create -> disabled at rev 1, audited as `key.created`.
    let created = store
        .record_app_key(Actor::Principal(alice), &new_key, Some("op-create"), at(40))
        .expect("create");
    assert_eq!(created.key_rev(), 1, "rev 1");
    assert!(!created.is_enabled(), "starts disabled");
    assert!(
        store.directory_app_keys().expect("dir").is_empty(),
        "not listed while disabled"
    );
    let last = store
        .audit_entries(store.verify_audit().expect("chain").sequence(), 1)
        .expect("entries")
        .pop()
        .expect("record");
    assert_eq!(last.record().action(), action::KEY_CREATED, "key.created");
    assert_eq!(last.record().actor(), Actor::Principal(alice), "actor");
    assert_eq!(
        last.record().detail().get("target").map(String::as_str),
        Some(app_pk.to_string().as_str()),
        "target"
    );
    assert_eq!(
        last.record().detail().get("generation").map(String::as_str),
        Some("1"),
        "generation"
    );
    assert_eq!(
        last.record()
            .detail()
            .get("operation_id")
            .map(String::as_str),
        Some("op-create"),
        "operation_id"
    );

    // Enable -> rev 2, enabled = true, audited as `key.enabled`, still not in
    // directory until signer confirms enabled at rev 2.
    let enabled = store
        .enable_app_key(
            Actor::Principal(alice),
            app_pk,
            1,
            Some("op-enable"),
            at(45),
        )
        .expect("enable");
    assert_eq!(enabled.key_rev(), 2, "rev 2");
    assert!(enabled.is_enabled(), "enabled");
    assert!(
        store.directory_app_keys().expect("dir").is_empty(),
        "not listed until confirmed at current rev"
    );

    // Repeating enable fails guard and writes no audit record.
    let seq_before = store.verify_audit().expect("chain").sequence();
    assert_eq!(
        store.enable_app_key(Actor::Principal(alice), app_pk, 1, Some("op-dup"), at(46)),
        Err(AppKeyError::InvalidTransition),
        "already enabled"
    );
    assert_eq!(
        store.verify_audit().expect("chain").sequence(),
        seq_before,
        "no audit on failed enable"
    );

    // Confirm enabled at rev 2 -> listed in directory `app_keys`.
    store
        .record_app_key_confirmation(
            app_pk,
            &KeyConfirmation {
                state: ConfirmedKeyState::Enabled,
                rev: 2,
                boot: "boot-a".to_owned(),
            },
        )
        .expect("confirm");
    assert_eq!(
        store.directory_app_keys().expect("dir"),
        vec![DirectoryAppKey {
            pk: app_pk,
            owner: alice,
        }],
        "listed once enabled and confirmed"
    );

    // Disable with reason `withdrawal` -> rev 3, drops from directory at once.
    let disabled = store
        .disable_app_key(
            Actor::Principal(alice),
            app_pk,
            1,
            KeyDisableReason::Withdrawal,
            Some("op-withdraw"),
            at(50),
        )
        .expect("disable");
    assert_eq!(disabled.key_rev(), 3, "rev 3");
    assert!(!disabled.is_enabled(), "disabled");
    assert_eq!(
        disabled.reasons(),
        &[KeyDisableReason::Withdrawal],
        "reason"
    );
    assert!(
        store.directory_app_keys().expect("dir").is_empty(),
        "dropped from directory immediately on disable"
    );
    let last = store
        .audit_entries(store.verify_audit().expect("chain").sequence(), 1)
        .expect("entries")
        .pop()
        .expect("record");
    assert_eq!(last.record().action(), action::KEY_DISABLED, "key.disabled");
    assert_eq!(
        last.record().detail().get("reason").map(String::as_str),
        Some("withdrawal"),
        "reason recorded"
    );

    // Duplicate disable reason fails guard and writes no audit record.
    let seq_before = store.verify_audit().expect("chain").sequence();
    assert_eq!(
        store.disable_app_key(
            Actor::Principal(alice),
            app_pk,
            1,
            KeyDisableReason::Withdrawal,
            Some("op-w2"),
            at(51),
        ),
        Err(AppKeyError::InvalidTransition),
        "duplicate reason"
    );
    assert_eq!(
        store.verify_audit().expect("chain").sequence(),
        seq_before,
        "no audit on duplicate reason"
    );

    // Destroy -> rev 4, destroyed = true, audited as `key.destroyed`.
    let destroyed = store
        .mark_app_key_destroyed(Actor::System, app_pk, 1, Some("op-destroy"), at(60))
        .expect("destroy");
    assert_eq!(destroyed.key_rev(), 4, "rev 4");
    assert!(destroyed.is_destroyed(), "destroyed");
    assert!(
        store
            .undestroyed_app_keys()
            .expect("undestroyed")
            .is_empty(),
        "no longer undestroyed"
    );
    let last = store
        .audit_entries(store.verify_audit().expect("chain").sequence(), 1)
        .expect("entries")
        .pop()
        .expect("record");
    assert_eq!(
        last.record().action(),
        action::KEY_DESTROYED,
        "key.destroyed"
    );

    // Destroying again fails guard and writes no audit record.
    let seq_before = store.verify_audit().expect("chain").sequence();
    assert_eq!(
        store.mark_app_key_destroyed(Actor::System, app_pk, 1, None, at(61)),
        Err(AppKeyError::InvalidTransition),
        "already destroyed"
    );
    assert_eq!(
        store.verify_audit().expect("chain").sequence(),
        seq_before,
        "no audit on second destroy"
    );
}

/// Suspending, resuming and removing a member updates their keys in the same
/// transaction; restore disables every undestroyed key at `rev + 1` with
/// reason `restore` and clears cached confirmations.
#[test]
fn suspend_resume_remove_and_restore_update_app_keys() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    let alice = did(11);
    admit_active_member(&mut store, alice, 11);

    let app_pk = did(51);
    store
        .record_app_key(
            Actor::Principal(alice),
            &NewAppKey {
                pk: app_pk,
                installation_id: "inst-s".to_owned(),
                owner: alice,
                generation: 1,
                origin: "https://stratum.test".to_owned(),
            },
            None,
            at(40),
        )
        .expect("create");
    store
        .enable_app_key(Actor::Principal(alice), app_pk, 1, None, at(41))
        .expect("enable");
    store
        .record_app_key_confirmation(
            app_pk,
            &KeyConfirmation {
                state: ConfirmedKeyState::Enabled,
                rev: 2,
                boot: "boot-1".to_owned(),
            },
        )
        .expect("confirm");
    assert_eq!(store.directory_app_keys().expect("dir").len(), 1, "listed");

    // Suspend -> adds `suspension` at rev 3 and drops from directory.
    let sus = Mutation::new(EventId::from_bytes([0x61; 32]), admin(), at(50))
        .with_operation_id(op("sus-1"))
        .with_request_sha256(Sha256Digest::of(b"sus-1"));
    store
        .suspend_member(&sus, alice, |_| StoredResponse::new(200, b"{}".to_vec()))
        .expect("suspend");
    let key = store.app_key(app_pk).expect("read").expect("key");
    assert!(!key.is_enabled(), "disabled by suspension");
    assert_eq!(key.key_rev(), 3, "rev bumped");
    assert_eq!(key.reasons(), &[KeyDisableReason::Suspension], "suspension");
    assert!(
        store.directory_app_keys().expect("dir").is_empty(),
        "dropped"
    );

    // Resume -> removes `suspension` and re-enables at rev 4 (still needs
    // signer confirmation at rev 4 before reappearing in directory).
    let res = Mutation::new(EventId::from_bytes([0x62; 32]), admin(), at(60))
        .with_operation_id(op("res-1"))
        .with_request_sha256(Sha256Digest::of(b"res-1"));
    store
        .resume_member(&res, alice, |_| StoredResponse::new(200, b"{}".to_vec()))
        .expect("resume");
    let key = store.app_key(app_pk).expect("read").expect("key");
    assert!(key.is_enabled(), "re-enabled");
    assert_eq!(key.key_rev(), 4, "rev bumped");
    assert!(key.reasons().is_empty(), "no reasons");
    assert!(
        store.directory_app_keys().expect("dir").is_empty(),
        "not listed until confirmed at rev 4"
    );

    // Mark restored -> disabled at rev 5 with reason `restore`, confirmation cleared.
    let restored = store
        .mark_all_app_keys_restored_with_operation(at(70), "restore-op")
        .expect("restore");
    assert_eq!(restored.len(), 1, "one key");
    assert_eq!(restored[0].key_rev(), 5, "rev + 1");
    assert!(!restored[0].is_enabled(), "disabled");
    assert_eq!(
        restored[0].reasons(),
        &[KeyDisableReason::Restore],
        "restore reason"
    );
    assert!(restored[0].confirmed().is_none(), "confirmation cleared");

    // Suspend + remove marks key destroy_pending.
    let sus2 = Mutation::new(EventId::from_bytes([0x63; 32]), admin(), at(80))
        .with_operation_id(op("sus-2"))
        .with_request_sha256(Sha256Digest::of(b"sus-2"));
    store
        .suspend_member(&sus2, alice, |_| StoredResponse::new(200, b"{}".to_vec()))
        .expect("suspend 2");
    let rem = Mutation::new(EventId::from_bytes([0x64; 32]), admin(), at(90))
        .with_operation_id(op("rem-1"))
        .with_request_sha256(Sha256Digest::of(b"rem-1"));
    store
        .remove_member(
            &rem,
            alice,
            &Removal {
                archive: ArchivePolicy::Waived,
                grace: Duration::from_secs(300),
            },
            |_| StoredResponse::new(200, b"{}".to_vec()),
        )
        .expect("remove");
    let key = store.app_key(app_pk).expect("read").expect("key");
    assert!(key.is_destroy_pending(), "marked for destruction");
}

/// The withdrawn-key destroy is intent-first: a disabled key is marked
/// destroy-pending (revision and confirmation unchanged, nothing audited,
/// a second mark writes nothing), an enabled, destroyed or other
/// generation's key is refused, and the destroy itself is recorded later.
#[test]
fn a_disabled_key_is_marked_destroy_pending_before_its_destroy() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    let alice = did(10);
    admit_active_member(&mut store, alice, 10);
    let app_pk = did(51);
    let created = store
        .record_app_key(
            Actor::System,
            &NewAppKey {
                pk: app_pk,
                installation_id: "inst-2".to_owned(),
                owner: alice,
                generation: 1,
                origin: "https://stratum.test".to_owned(),
            },
            None,
            at(40),
        )
        .expect("create");
    assert!(!created.is_enabled(), "starts disabled");

    let seq = store.verify_audit().expect("chain").sequence();
    assert_eq!(
        store.mark_app_key_destroy_pending(app_pk, 2),
        Err(AppKeyError::GenerationMismatch)
    );
    assert_eq!(
        store.mark_app_key_destroy_pending(did(52), 1),
        Err(AppKeyError::UnknownKey)
    );
    let pending = store
        .mark_app_key_destroy_pending(app_pk, 1)
        .expect("pending");
    assert!(pending.is_destroy_pending());
    assert!(!pending.is_destroyed());
    assert_eq!(pending.key_rev(), created.key_rev(), "revision unchanged");
    let again = store
        .mark_app_key_destroy_pending(app_pk, 1)
        .expect("again");
    assert_eq!(again, pending, "a second mark changes nothing");
    assert_eq!(
        store.verify_audit().expect("chain").sequence(),
        seq,
        "no audit record for the intent"
    );
    // An enabled key is refused: only a disabled key may be destroyed.
    let enabled_pk = did(53);
    store
        .record_app_key(
            Actor::System,
            &NewAppKey {
                pk: enabled_pk,
                installation_id: "inst-3".to_owned(),
                owner: alice,
                generation: 1,
                origin: "https://stratum.test".to_owned(),
            },
            None,
            at(41),
        )
        .expect("create");
    let enabled = store
        .enable_app_key(Actor::System, enabled_pk, 1, None, at(42))
        .expect("enable");
    assert!(enabled.is_enabled());
    assert_eq!(
        store.mark_app_key_destroy_pending(enabled_pk, 1),
        Err(AppKeyError::InvalidTransition),
        "an enabled key"
    );
    assert!(
        !store
            .app_key(enabled_pk)
            .expect("read")
            .expect("key")
            .is_destroy_pending(),
        "nothing written for an enabled key"
    );

    let destroyed = store
        .mark_app_key_destroyed(Actor::System, app_pk, 1, None, at(60))
        .expect("destroyed");
    assert!(destroyed.is_destroyed() && !destroyed.is_destroy_pending());
    assert_eq!(
        store.mark_app_key_destroy_pending(app_pk, 1),
        Err(AppKeyError::InvalidTransition),
        "a destroyed key"
    );
}
