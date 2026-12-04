//! Purpose-specific signing: backup manifests, archive manifests and
//! restore proofs verify for the right DID only, and none verifies as
//! another (E1.15, E1.16, E3a.16).

use stratum_node_core::{DidNostr, NostrSecretKey, SignedEvent, UnixTime, UnsignedEvent};
use stratum_signer::{
    verify_archive_manifest, verify_backup_manifest, verify_restore_proof, NodeSigner, SignError,
    VerifyEventError, APP_DATA_KIND, ARCHIVE_MANIFEST_DOMAIN, BACKUP_MANIFEST_DOMAIN,
    MAX_CHALLENGE_LEN, MIN_CHALLENGE_LEN, RESTORE_PROOF_DOMAIN,
};

const MANIFEST: &str = r#"{"files":[{"name":"store.sqlite","sha256":"00"}],"audit_tail":"ab"}"#;
const CHALLENGE: [u8; 32] = [0x5a; 32];

fn now() -> UnixTime {
    UnixTime::from_secs(1_764_720_000)
}

fn signer() -> (tempfile::TempDir, NodeSigner) {
    let dir = tempfile::tempdir().expect("tempdir");
    let signer = NodeSigner::create_or_load(dir.path()).expect("create");
    (dir, signer)
}

fn other_did() -> DidNostr {
    NostrSecretKey::from_hex(&"09".repeat(32))
        .expect("valid")
        .public()
}

/// Round-trips through JSON, as the CLI receives events.
fn reparse(event: &SignedEvent) -> SignedEvent {
    SignedEvent::from_json(event.to_json().as_bytes()).expect("valid signed event")
}

#[test]
fn manifest_verifies_for_the_node_did() {
    let (_dir, signer) = signer();
    let event = signer
        .sign_backup_manifest(MANIFEST, now())
        .expect("sign manifest");
    assert_eq!(event.kind(), APP_DATA_KIND, "kind 30078");
    assert_eq!(
        event.tags(),
        &[vec!["d".to_owned(), BACKUP_MANIFEST_DOMAIN.to_owned()]],
        "domain tag only"
    );
    let event = reparse(&event);
    assert_eq!(
        verify_backup_manifest(&event, &signer.node_did()),
        Ok(MANIFEST),
        "manifest content returned"
    );
}

#[test]
fn manifest_fails_for_another_did() {
    let (_dir, signer) = signer();
    let event = signer
        .sign_backup_manifest(MANIFEST, now())
        .expect("sign manifest");
    let expected = other_did();
    assert_eq!(
        verify_backup_manifest(&event, &expected),
        Err(VerifyEventError::WrongSigner {
            expected,
            found: signer.node_did()
        }),
        "wrong DID"
    );
}

#[test]
fn archive_manifest_verifies_for_the_node_did_only() {
    let (_dir, signer) = signer();
    let event = signer
        .sign_archive_manifest(MANIFEST, now())
        .expect("sign archive manifest");
    assert_eq!(event.kind(), APP_DATA_KIND, "kind 30078");
    assert_eq!(
        event.tags(),
        &[vec!["d".to_owned(), ARCHIVE_MANIFEST_DOMAIN.to_owned()]],
        "domain tag only"
    );
    let event = reparse(&event);
    assert_eq!(
        verify_archive_manifest(&event, &signer.node_did()),
        Ok(MANIFEST),
        "manifest content returned"
    );
    let expected = other_did();
    assert_eq!(
        verify_archive_manifest(&event, &expected),
        Err(VerifyEventError::WrongSigner {
            expected,
            found: signer.node_did()
        }),
        "wrong DID"
    );
    assert!(
        matches!(
            signer.sign_archive_manifest("bad\u{1}", now()),
            Err(SignError::Event(_))
        ),
        "control character"
    );
}

#[test]
fn restore_proof_verifies_for_the_node_did_and_challenge() {
    let (_dir, signer) = signer();
    let event = signer
        .sign_restore_proof(&CHALLENGE, now())
        .expect("sign proof");
    assert_eq!(
        event.tags(),
        &[
            vec!["d".to_owned(), RESTORE_PROOF_DOMAIN.to_owned()],
            vec!["challenge".to_owned(), hex::encode(CHALLENGE)],
        ],
        "domain and challenge tags"
    );
    assert_eq!(event.content(), "", "empty content");
    let event = reparse(&event);
    assert_eq!(
        verify_restore_proof(&event, &signer.node_did(), &CHALLENGE),
        Ok(()),
        "proof verifies"
    );
}

#[test]
fn restore_proof_fails_for_another_did_or_challenge() {
    let (_dir, signer) = signer();
    let event = signer
        .sign_restore_proof(&CHALLENGE, now())
        .expect("sign proof");
    assert!(
        matches!(
            verify_restore_proof(&event, &other_did(), &CHALLENGE),
            Err(VerifyEventError::WrongSigner { .. })
        ),
        "wrong DID"
    );
    assert_eq!(
        verify_restore_proof(&event, &signer.node_did(), &[0x5b; 32]),
        Err(VerifyEventError::ChallengeMismatch),
        "different challenge"
    );
    assert_eq!(
        verify_restore_proof(&event, &signer.node_did(), &[0x5a; 4]),
        Err(VerifyEventError::ChallengeMismatch),
        "out-of-range expected challenge"
    );
}

#[test]
fn purposes_do_not_cross_verify() {
    let (_dir, signer) = signer();
    let did = signer.node_did();
    let proof = signer
        .sign_restore_proof(&CHALLENGE, now())
        .expect("sign proof");
    let backup = signer
        .sign_backup_manifest(MANIFEST, now())
        .expect("sign backup manifest");
    let archive = signer
        .sign_archive_manifest(MANIFEST, now())
        .expect("sign archive manifest");

    for (name, event) in [
        ("a restore proof", &proof),
        ("an archive manifest", &archive),
    ] {
        assert_eq!(
            verify_backup_manifest(event, &did),
            Err(VerifyEventError::WrongPurpose),
            "{name} is not a backup manifest"
        );
    }
    for (name, event) in [("a restore proof", &proof), ("a backup manifest", &backup)] {
        assert_eq!(
            verify_archive_manifest(event, &did),
            Err(VerifyEventError::WrongPurpose),
            "{name} is not an archive manifest"
        );
    }
    for (name, event) in [
        ("a backup manifest", &backup),
        ("an archive manifest", &archive),
    ] {
        assert_eq!(
            verify_restore_proof(event, &did, &CHALLENGE),
            Err(VerifyEventError::WrongPurpose),
            "{name} is not a restore proof"
        );
    }
}

#[test]
fn events_from_the_same_key_with_other_shapes_are_refused() {
    let key = NostrSecretKey::from_hex(&"0a".repeat(32)).expect("valid");
    let did = key.public();
    let sign = |event: UnsignedEvent| key.sign_event(&event, &[0u8; 32]).expect("sign");

    let wrong_kind = sign(
        UnsignedEvent::new(1, now())
            .with_tag(["d", BACKUP_MANIFEST_DOMAIN])
            .with_content(MANIFEST),
    );
    assert_eq!(
        verify_backup_manifest(&wrong_kind, &did),
        Err(VerifyEventError::WrongKind { found: 1 }),
        "kind 1"
    );

    let extra_tag = sign(
        UnsignedEvent::new(APP_DATA_KIND, now())
            .with_tag(["d", BACKUP_MANIFEST_DOMAIN])
            .with_tag(["p", &did.to_hex()])
            .with_content(MANIFEST),
    );
    assert_eq!(
        verify_backup_manifest(&extra_tag, &did),
        Err(VerifyEventError::WrongPurpose),
        "extra tag on a manifest"
    );

    let archive_extra_tag = sign(
        UnsignedEvent::new(APP_DATA_KIND, now())
            .with_tag(["d", ARCHIVE_MANIFEST_DOMAIN])
            .with_tag(["p", &did.to_hex()])
            .with_content(MANIFEST),
    );
    assert_eq!(
        verify_archive_manifest(&archive_extra_tag, &did),
        Err(VerifyEventError::WrongPurpose),
        "extra tag on an archive manifest"
    );
    let archive_wrong_kind = sign(
        UnsignedEvent::new(1, now())
            .with_tag(["d", ARCHIVE_MANIFEST_DOMAIN])
            .with_content(MANIFEST),
    );
    assert_eq!(
        verify_archive_manifest(&archive_wrong_kind, &did),
        Err(VerifyEventError::WrongKind { found: 1 }),
        "archive manifest of kind 1"
    );

    let no_domain = sign(UnsignedEvent::new(APP_DATA_KIND, now()).with_content(MANIFEST));
    assert_eq!(
        verify_backup_manifest(&no_domain, &did),
        Err(VerifyEventError::WrongPurpose),
        "missing d tag"
    );

    let proof_with_content = sign(
        UnsignedEvent::new(APP_DATA_KIND, now())
            .with_tag(["d", RESTORE_PROOF_DOMAIN])
            .with_tag(["challenge".to_owned(), hex::encode(CHALLENGE)])
            .with_content("x"),
    );
    assert_eq!(
        verify_restore_proof(&proof_with_content, &did, &CHALLENGE),
        Err(VerifyEventError::ChallengeMismatch),
        "restore proof with content"
    );

    let proof_extra_tag = sign(
        UnsignedEvent::new(APP_DATA_KIND, now())
            .with_tag(["d", RESTORE_PROOF_DOMAIN])
            .with_tag(["challenge".to_owned(), hex::encode(CHALLENGE)])
            .with_tag(["x", "y"]),
    );
    assert_eq!(
        verify_restore_proof(&proof_extra_tag, &did, &CHALLENGE),
        Err(VerifyEventError::WrongPurpose),
        "restore proof with an extra tag"
    );
}

#[test]
fn challenge_length_is_bounded() {
    let (_dir, signer) = signer();
    for len in [0, 1, MIN_CHALLENGE_LEN - 1, MAX_CHALLENGE_LEN + 1] {
        assert_eq!(
            signer.sign_restore_proof(&vec![1u8; len], now()).err(),
            Some(SignError::ChallengeLength(len)),
            "length {len}"
        );
    }
    for len in [MIN_CHALLENGE_LEN, MAX_CHALLENGE_LEN] {
        let challenge = vec![2u8; len];
        let event = signer
            .sign_restore_proof(&challenge, now())
            .expect("in range");
        assert_eq!(
            verify_restore_proof(&event, &signer.node_did(), &challenge),
            Ok(()),
            "length {len} verifies"
        );
    }
}

#[test]
fn signatures_use_fresh_auxiliary_randomness() {
    let (_dir, signer) = signer();
    let first = signer.sign_backup_manifest(MANIFEST, now()).expect("first");
    let second = signer
        .sign_backup_manifest(MANIFEST, now())
        .expect("second");
    assert_eq!(first.id(), second.id(), "same event ID");
    assert_ne!(
        first.signature(),
        second.signature(),
        "different BIP-340 signatures from fresh aux randomness"
    );
}

#[test]
fn manifest_with_unsupported_control_character_is_refused() {
    let (_dir, signer) = signer();
    let err = signer
        .sign_backup_manifest("bad\u{1}", now())
        .expect_err("control character");
    assert!(matches!(err, SignError::Event(_)), "got {err:?}");
}
