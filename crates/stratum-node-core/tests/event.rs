//! Nostr events: signing, parsing and the NIP-01 character restriction.

use stratum_node_core::{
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

/// A correctly signed kind-1 event whose second tag is empty, produced by
/// this crate's signer before signing refused empty tags (key `33` x 32,
/// zero auxiliary randomness).
const EMPTY_TAG_EVENT: &str = concat!(
    r#"{"id":"77bd3172ae9123737f4e5d7eef104addc07c670ee4bdf82bdb7400e505a8aec5","#,
    r#""pubkey":"3c72addb4fdf09af94f0c94d7fe92a386a7e70cf8a1d85916386bb2535c7b1b1","#,
    r#""created_at":5,"kind":1,"tags":[["t","x"],[]],"content":"","#,
    r#""sig":"bf019b1f66e29a9bf8cc757ec079099523488a2234b11aab5ef87a732b4be18a6cb0f9f1c7cfec0cc1b20717198e7eee0e1e72ffff9f0bab9c608282f8548d09"}"#
);

/// Rebuilds a signed event's JSON object as the positional array serde
/// would also accept for a derived struct.
fn as_positional_array(event: &SignedEvent) -> String {
    let object: serde_json::Value = serde_json::from_str(&event.to_json()).expect("object");
    let fields = [
        "id",
        "pubkey",
        "created_at",
        "kind",
        "tags",
        "content",
        "sig",
    ];
    let array: Vec<serde_json::Value> = fields.iter().map(|f| object[*f].clone()).collect();
    serde_json::Value::Array(array).to_string()
}

#[test]
fn positional_array_is_rejected_on_both_paths() {
    let event = key()
        .sign_event(
            &UnsignedEvent::new(1, UnixTime::from_secs(5)).with_tag(["t", "x"]),
            &[0; 32],
        )
        .expect("signs");
    let array = as_positional_array(&event);
    assert_eq!(
        SignedEvent::from_json(array.as_bytes()),
        Err(ParseEventError::MalformedJson),
        "from_json"
    );
    assert!(
        serde_json::from_str::<SignedEvent>(&array).is_err(),
        "serde Deserialize"
    );
    assert!(
        SignedEvent::from_json(event.to_json().as_bytes()).is_ok(),
        "the object form still parses"
    );
}

#[test]
fn duplicate_and_unknown_fields_are_rejected_on_both_paths() {
    let event = key()
        .sign_event(&UnsignedEvent::new(1, UnixTime::from_secs(5)), &[0; 32])
        .expect("signs");
    let json = event.to_json();
    let duplicate = json.replacen("\"kind\":1,", "\"kind\":1,\"kind\":1,", 1);
    let unknown = json.replacen("\"kind\":1,", "\"kind\":1,\"extra\":0,", 1);
    let missing = json.replacen("\"kind\":1,", "", 1);
    for (label, text) in [
        ("duplicate", duplicate),
        ("unknown", unknown),
        ("missing", missing),
    ] {
        assert_ne!(text, json, "{label}: the edit applied");
        assert_eq!(
            SignedEvent::from_json(text.as_bytes()),
            Err(ParseEventError::MalformedJson),
            "{label}: from_json"
        );
        assert!(
            serde_json::from_str::<SignedEvent>(&text).is_err(),
            "{label}: serde"
        );
    }
    let trailing = format!("{json} x");
    assert_eq!(
        SignedEvent::from_json(trailing.as_bytes()),
        Err(ParseEventError::MalformedJson),
        "trailing data"
    );
}

#[test]
fn signed_event_with_an_empty_tag_is_rejected_when_parsing() {
    assert_eq!(
        SignedEvent::from_json(EMPTY_TAG_EVENT.as_bytes()),
        Err(ParseEventError::EmptyTag),
        "from_json"
    );
    let without_empty_tag = EMPTY_TAG_EVENT.replacen(",[]]", "]", 1);
    assert_eq!(
        SignedEvent::from_json(without_empty_tag.as_bytes()),
        Err(ParseEventError::IdMismatch),
        "the fixture is otherwise a real signed event"
    );
    assert!(
        serde_json::from_str::<SignedEvent>(EMPTY_TAG_EVENT).is_err(),
        "serde Deserialize"
    );
}

#[test]
fn empty_tag_is_refused_when_signing() {
    let unsigned = UnsignedEvent::new(1, UnixTime::from_secs(5))
        .with_tag(["t", "x"])
        .with_tag(Vec::<String>::new());
    assert_eq!(
        key().sign_event(&unsigned, &[0; 32]),
        Err(SignError::EmptyTag),
        "sign_event"
    );
}
