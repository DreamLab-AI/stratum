//! Bootstrap claim bodies: exact bytes, strict parsing and checks.

use stratum_node_core::{
    ChallengeId, CheckClaimError, ClaimBody, ClaimFields, DidNostr, NostrSecretKey,
    ParseClaimError, Revision, Sha256Digest, UnixTime, CLAIM_BODY_VERSION,
};

fn did(byte: &str) -> DidNostr {
    NostrSecretKey::from_hex(&byte.repeat(32))
        .expect("valid key")
        .public()
}

fn fields() -> ClaimFields {
    ClaimFields {
        nonce: ChallengeId::from_bytes([0xab; 16]),
        node: did("01"),
        claimant: did("02"),
        expires_at: UnixTime::from_secs(1_000),
        base_revision: Revision::new(0),
        config_sha256: Sha256Digest::of(b"[node]\nname = \"a\"\n"),
    }
}

#[test]
fn new_serialises_the_documented_shape() {
    let body = ClaimBody::new(fields());
    let f = fields();
    let want = format!(
        concat!(
            r#"{{"version":{},"nonce":"{}","node":"{}","claimant":"{}","#,
            r#""expires_at":1000,"base_revision":0,"config_sha256":"{}"}}"#
        ),
        CLAIM_BODY_VERSION, f.nonce, f.node, f.claimant, f.config_sha256
    );
    assert_eq!(body.as_bytes(), want.as_bytes(), "wire bytes");
    assert_eq!(
        body.sha256(),
        Sha256Digest::of(want.as_bytes()),
        "digest of bytes"
    );
}

#[test]
fn parse_keeps_the_exact_bytes() {
    let issued = ClaimBody::new(fields());
    // Same content, different whitespace and key order: still valid, and the
    // received bytes (not a re-serialisation) are what is kept.
    let text = String::from_utf8(issued.as_bytes().to_vec()).expect("utf-8");
    let reordered = text
        .replacen("{\"version\":1,", "{ \"version\" : 1 ,\n", 1)
        .replacen(",\"base_revision\":0", ",\"base_revision\": 0", 1);
    let parsed = ClaimBody::parse(reordered.as_bytes()).expect("parses");
    assert_eq!(parsed.as_bytes(), reordered.as_bytes(), "kept verbatim");
    assert_eq!(parsed.fields(), issued.fields(), "same fields");
    assert_ne!(parsed, issued, "equality is over the bytes");
    assert_eq!(parsed.into_bytes(), reordered.into_bytes(), "into_bytes");
}

#[test]
fn rejects_unknown_fields_and_versions() {
    let text = String::from_utf8(ClaimBody::new(fields()).into_bytes()).expect("utf-8");
    let extra = text.replacen('}', ",\"admin\":true}", 1);
    assert_eq!(
        ClaimBody::parse(extra.as_bytes()),
        Err(ParseClaimError::Malformed),
        "unknown field"
    );
    let v2 = text.replacen("\"version\":1", "\"version\":2", 1);
    assert_eq!(
        ClaimBody::parse(v2.as_bytes()),
        Err(ParseClaimError::UnsupportedVersion { version: 2 }),
        "version 2"
    );
    let v2_extra = v2.replacen('}', ",\"new_field\":1}", 1);
    assert_eq!(
        ClaimBody::parse(v2_extra.as_bytes()),
        Err(ParseClaimError::UnsupportedVersion { version: 2 }),
        "a v2 body with new fields reports the version"
    );
    let missing = text.replacen("\"version\":1,", "", 1);
    assert_eq!(
        ClaimBody::parse(missing.as_bytes()),
        Err(ParseClaimError::Malformed),
        "missing version"
    );
    let duplicate = text.replacen("\"version\":1,", "\"version\":1,\"version\":1,", 1);
    assert_eq!(
        ClaimBody::parse(duplicate.as_bytes()),
        Err(ParseClaimError::Malformed),
        "duplicate version"
    );
    let bad_did = text.replacen("did:nostr:", "did:nostr:X", 1);
    assert_eq!(
        ClaimBody::parse(bad_did.as_bytes()),
        Err(ParseClaimError::Malformed),
        "invalid DID"
    );
}

#[test]
fn check_accepts_a_live_matching_claim() {
    let body = ClaimBody::new(fields());
    assert_eq!(
        body.check(UnixTime::from_secs(999), &did("01"), &did("02")),
        Ok(()),
        "one second before expiry"
    );
}

#[test]
fn check_rejects_expired() {
    let body = ClaimBody::new(fields());
    assert_eq!(
        body.check(UnixTime::from_secs(1_000), &did("01"), &did("02")),
        Err(CheckClaimError::Expired {
            expires_at: UnixTime::from_secs(1_000),
            now: UnixTime::from_secs(1_000),
        }),
        "at expiry"
    );
}

#[test]
fn check_rejects_another_node() {
    let body = ClaimBody::new(fields());
    assert_eq!(
        body.check(UnixTime::from_secs(0), &did("03"), &did("02")),
        Err(CheckClaimError::NodeMismatch),
        "other node"
    );
}

#[test]
fn check_rejects_another_claimant() {
    let body = ClaimBody::new(fields());
    assert_eq!(
        body.check(UnixTime::from_secs(0), &did("01"), &did("03")),
        Err(CheckClaimError::ClaimantMismatch),
        "other claimant"
    );
}

#[test]
fn check_alone_accepts_a_body_the_server_never_issued() {
    // Pins the documented boundary of `check`: a client-written body with
    // its own nonce and a later expiry passes `check`, and only the byte
    // comparison with the issued body refuses it.
    let issued = ClaimBody::new(fields());
    let forged = ClaimBody::new(ClaimFields {
        nonce: ChallengeId::from_bytes([0xcd; 16]),
        expires_at: UnixTime::from_secs(9_999),
        ..fields()
    });
    let returned = ClaimBody::parse(forged.as_bytes()).expect("parses");
    let f = fields();
    assert_eq!(
        returned.check(UnixTime::from_secs(500), &f.node, &f.claimant),
        Ok(()),
        "check is partial"
    );
    assert_ne!(
        returned, issued,
        "byte equality with the issued body refuses it"
    );
}
