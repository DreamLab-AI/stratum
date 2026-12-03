//! Nostr events: signing, parsing and the NIP-01 character restriction.

use stratum_pod_core::{
    NostrSecretKey, ParseEventError, SignError, SignedEvent, UnixTime, UnsignedEvent,
};

fn key() -> NostrSecretKey {
    NostrSecretKey::from_hex(&"33".repeat(32)).expect("valid key")
}

#[test]
fn signed_events_round_trip_through_json_and_serde() {
    let unsigned = UnsignedEvent::new(30078, UnixTime::from_secs(1_764_720_000))
        .with_tag(["d", "stratum/backup"])
        .with_tag(["x", "line\nbreak \"quoted\" \\ tab\t é \u{7f} \u{2028}"])
        .with_content("{\"files\":[]}\u{08}\u{0c}\r");
    let event = key().sign_event(&unsigned, &[1; 32]).expect("signs");
    let parsed = SignedEvent::from_json(event.to_json().as_bytes()).expect("parses");
    assert_eq!(parsed, event, "from_json");
    let via_serde: SignedEvent = serde_json::from_str(&event.to_json()).expect("serde parses");
    assert_eq!(via_serde, event, "serde");
    assert_eq!(event.tags(), unsigned.tags(), "tags kept");
    assert_eq!(event.content(), unsigned.content(), "content kept");
}

#[test]
fn verifies_a_known_nip01_event() {
    // Signed with the NIP-19 example key by an independent implementation
    // (solid-pod-rs, see tests/fixtures/README.md); decoded from the first
    // fixture header.
    let json = concat!(
        r#"{"id":"42cbc1236382e490b5788783fb05e48fa1347a89801e816443318dc9a9557304","#,
        r#""pubkey":"7e7e9c42a91bfef19fa929e5fda1b72e0ebc1a4c1141673e2794234d86addf4e","#,
        r#""created_at":1764720000,"kind":27235,"#,
        r#""tags":[["u","http://127.0.0.1:7070/api/v1/config"],["method","GET"]],"#,
        r#""content":"","#,
        r#""sig":"ffa2d43a61c0186f63188cfc87ff4ea3374f3d76eadc47411c783245113b95ad1f911fd2468bfd555a14f2fa672bd755b18567e9253d483b1939ee44efe81e93"}"#
    );
    let event = SignedEvent::from_json(json.as_bytes()).expect("verifies");
    assert_eq!(event.kind(), 27235, "kind");
    assert_eq!(event.to_json(), json, "serialisation is stable");
}

#[test]
fn serde_deserialise_rejects_a_forged_event() {
    let event = key()
        .sign_event(&UnsignedEvent::new(1, UnixTime::from_secs(5)), &[0; 32])
        .expect("signs");
    let forged = event.to_json().replacen("\"kind\":1", "\"kind\":2", 1);
    assert!(
        serde_json::from_str::<SignedEvent>(&forged).is_err(),
        "serde path verifies"
    );
    assert_eq!(
        SignedEvent::from_json(forged.as_bytes()),
        Err(ParseEventError::IdMismatch),
        "from_json path"
    );
}

#[test]
fn kind_must_fit_sixteen_bits() {
    let event = key()
        .sign_event(&UnsignedEvent::new(1, UnixTime::from_secs(5)), &[0; 32])
        .expect("signs");
    let big = event.to_json().replacen("\"kind\":1", "\"kind\":65536", 1);
    assert_eq!(
        SignedEvent::from_json(big.as_bytes()),
        Err(ParseEventError::MalformedJson),
        "kind 65536"
    );
}

#[test]
fn every_unsupported_control_character_is_refused_when_signing() {
    for code in (0u32..0x20).filter(|c| ![0x08, 0x09, 0x0a, 0x0c, 0x0d].contains(c)) {
        let c = char::from_u32(code).expect("valid char");
        let in_content = UnsignedEvent::new(1, UnixTime::from_secs(1)).with_content(c.to_string());
        let in_tag = UnsignedEvent::new(1, UnixTime::from_secs(1)).with_tag(["t", &c.to_string()]);
        for event in [in_content, in_tag] {
            assert_eq!(
                key().sign_event(&event, &[0; 32]),
                Err(SignError::UnsupportedCharacter),
                "U+{code:04X}"
            );
        }
    }
}

#[test]
fn different_aux_randomness_gives_different_valid_signatures() {
    let unsigned = UnsignedEvent::new(1, UnixTime::from_secs(9));
    let a = key().sign_event(&unsigned, &[0; 32]).expect("signs");
    let b = key().sign_event(&unsigned, &[1; 32]).expect("signs");
    assert_eq!(a.id(), b.id(), "same event id");
    assert_ne!(a.signature(), b.signature(), "aux randomness is used");
    assert!(
        SignedEvent::from_json(b.to_json().as_bytes()).is_ok(),
        "both verify"
    );
}
