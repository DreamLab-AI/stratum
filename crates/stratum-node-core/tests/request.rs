//! Signed-request verifier: one test per failure cause, plus boundaries.

use std::time::Duration;

use base64::Engine as _;
use stratum_node_core::{
    verify_request, ExpectedRequest, NostrSecretKey, ParseEventError, RequestPolicy,
    RequestPolicyError, Sha256Digest, SignedEvent, UnixTime, UnsignedEvent, VerifyRequestError,
    HTTP_AUTH_KIND,
};

const URL: &str = "http://127.0.0.1:7070/api/v1/config/apply";
const BODY: &[u8] = br#"{"node":"did:nostr:00","operation_id":"op-1"}"#;
const NOW: UnixTime = UnixTime::from_secs(1_764_720_000);
const AUX: [u8; 32] = [0x5a; 32];

fn key() -> NostrSecretKey {
    NostrSecretKey::from_hex(&"11".repeat(32)).expect("test key is valid")
}

fn post() -> ExpectedRequest<'static> {
    ExpectedRequest::new("POST", URL, Some(BODY))
}

fn payload_hex(body: &[u8]) -> String {
    Sha256Digest::of(body).to_hex()
}

/// The tags a correct POST request carries.
fn good_tags() -> Vec<Vec<String>> {
    vec![
        vec!["u".into(), URL.into()],
        vec!["method".into(), "POST".into()],
        vec!["payload".into(), payload_hex(BODY)],
    ]
}

fn event_with(kind: u16, created_at: UnixTime, tags: Vec<Vec<String>>) -> SignedEvent {
    let unsigned = tags.into_iter().fold(
        UnsignedEvent::new(kind, created_at),
        UnsignedEvent::with_tag,
    );
    key().sign_event(&unsigned, &AUX).expect("event signs")
}

fn header_for_json(json: &str) -> String {
    format!(
        "Nostr {}",
        base64::engine::general_purpose::STANDARD.encode(json)
    )
}

fn header_for(event: &SignedEvent) -> String {
    header_for_json(&event.to_json())
}

fn verify(header: &str, request: &ExpectedRequest<'_>) -> Result<(), VerifyRequestError> {
    verify_request(header, request, NOW, &RequestPolicy::new()).map(|_| ())
}

fn verify_tags(tags: Vec<Vec<String>>) -> Result<(), VerifyRequestError> {
    verify(&header_for(&event_with(HTTP_AUTH_KIND, NOW, tags)), &post())
}

/// Rewrites one field of a signed event's JSON, leaving everything else.
fn tampered(field: &str, value: serde_json::Value) -> String {
    let event = event_with(HTTP_AUTH_KIND, NOW, good_tags());
    let mut json: serde_json::Value =
        serde_json::from_str(&event.to_json()).expect("event json parses");
    json[field] = value;
    header_for_json(&json.to_string())
}

#[test]
fn accepts_a_valid_request_and_reports_its_fields() {
    let header = key().sign_request(&post(), NOW, &AUX).expect("signs");
    let verified = verify_request(&header, &post(), NOW, &RequestPolicy::new()).expect("verifies");
    assert_eq!(verified.signer(), key().public(), "signer");
    assert_eq!(verified.created_at(), NOW, "created_at");
    assert_eq!(verified.payload(), Some(Sha256Digest::of(BODY)), "payload");
    let event = event_with(HTTP_AUTH_KIND, NOW, good_tags());
    assert_eq!(verified.event_id(), event.id(), "event id is the NIP-01 id");
}

#[test]
fn accepts_bodiless_request_without_payload() {
    let request = ExpectedRequest::new("GET", URL, None);
    let header = key().sign_request(&request, NOW, &AUX).expect("signs");
    let verified = verify_request(&header, &request, NOW, &RequestPolicy::new()).expect("verifies");
    assert_eq!(verified.payload(), None, "no payload");
}

#[test]
fn empty_body_still_requires_payload() {
    let request = ExpectedRequest::new("POST", URL, Some(b""));
    let header = key().sign_request(&request, NOW, &AUX).expect("signs");
    assert!(verify(&header, &request).is_ok(), "empty body with payload");
    let unsigned_body = ExpectedRequest::new("POST", URL, None);
    let header = key()
        .sign_request(&unsigned_body, NOW, &AUX)
        .expect("signs");
    assert_eq!(
        verify(&header, &request),
        Err(VerifyRequestError::MissingPayloadTag),
        "empty body without payload"
    );
}

#[test]
fn method_is_compared_byte_for_byte() {
    let header = key().sign_request(&post(), NOW, &AUX).expect("signs");
    let lower = ExpectedRequest::new("post", URL, Some(BODY));
    assert_eq!(
        verify(&header, &lower),
        Err(VerifyRequestError::MethodMismatch),
        "signed POST does not verify as post"
    );
    let signed_lower = key().sign_request(&lower, NOW, &AUX).expect("signs");
    assert_eq!(
        signed_method_tag(&signed_lower),
        "post",
        "the signer keeps the method exactly as given"
    );
    assert!(
        verify(&signed_lower, &lower).is_ok(),
        "post verifies as post"
    );
    assert_eq!(
        verify(&signed_lower, &post()),
        Err(VerifyRequestError::MethodMismatch),
        "signed post does not verify as POST"
    );
}

#[test]
fn scheme_is_case_insensitive_and_allows_extra_spaces() {
    let header = key().sign_request(&post(), NOW, &AUX).expect("signs");
    let scheme_lower = header.replacen("Nostr", "nostr", 1);
    assert!(verify(&scheme_lower, &post()).is_ok(), "lowercase scheme");
    let two_spaces = header.replacen("Nostr ", "Nostr  ", 1);
    assert!(verify(&two_spaces, &post()).is_ok(), "1*SP after scheme");
}

#[test]
fn invalid_scheme_message_is_lowercase() {
    let message = VerifyRequestError::InvalidScheme.to_string();
    assert_eq!(message, message.to_lowercase(), "lowercase message");
    assert_eq!(
        verify(&format!("Bearer {}", "x"), &post()),
        Err(VerifyRequestError::InvalidScheme),
        "other scheme"
    );
}

/// Decodes a header and returns its `method` tag value.
fn signed_method_tag(header: &str) -> String {
    let token = header.strip_prefix("Nostr ").expect("scheme");
    let json = base64::engine::general_purpose::STANDARD
        .decode(token)
        .expect("base64");
    let event = SignedEvent::from_json(&json).expect("event");
    event
        .tags()
        .iter()
        .find(|tag| tag.first().map(String::as_str) == Some("method"))
        .and_then(|tag| tag.get(1))
        .expect("method tag")
        .clone()
}

#[test]
fn rejects_an_empty_tag() {
    // A correctly signed kind-27235 event cannot carry an empty tag any more,
    // because signing refuses it; the parse-side check is covered with a
    // pre-made fixture in tests/event.rs. Here the signing side is pinned for
    // a request-shaped event.
    let unsigned = good_tags().into_iter().chain([Vec::new()]).fold(
        UnsignedEvent::new(HTTP_AUTH_KIND, NOW),
        UnsignedEvent::with_tag,
    );
    assert_eq!(
        key().sign_event(&unsigned, &AUX),
        Err(stratum_node_core::SignError::EmptyTag),
        "signing refuses"
    );
}

#[test]
fn ignores_unrelated_tags() {
    let mut tags = good_tags();
    tags.push(vec!["client".into(), "test".into()]);
    assert!(verify_tags(tags).is_ok(), "extra tags are ignored");
}

#[test]
fn rejects_token_too_large() {
    let header = key().sign_request(&post(), NOW, &AUX).expect("signs");
    let policy = RequestPolicy::new().with_max_token_bytes(header.len() - 1);
    assert_eq!(
        verify_request(&header, &post(), NOW, &policy).map(|_| ()),
        Err(VerifyRequestError::TokenTooLarge {
            len: header.len(),
            max: header.len() - 1
        }),
        "over limit"
    );
    let policy = RequestPolicy::new().with_max_token_bytes(header.len());
    assert!(
        verify_request(&header, &post(), NOW, &policy).is_ok(),
        "exactly at limit"
    );
}

#[test]
fn rejects_invalid_scheme() {
    let header = key().sign_request(&post(), NOW, &AUX).expect("signs");
    let bearer = header.replacen("Nostr", "Bearer", 1);
    assert_eq!(
        verify(&bearer, &post()),
        Err(VerifyRequestError::InvalidScheme),
        "bearer"
    );
    assert_eq!(
        verify("Nostr", &post()),
        Err(VerifyRequestError::InvalidScheme),
        "no token"
    );
}

#[test]
fn rejects_invalid_base64() {
    assert_eq!(
        verify("Nostr not*base64", &post()),
        Err(VerifyRequestError::InvalidBase64),
        "bad alphabet"
    );
    let header = key().sign_request(&post(), NOW, &AUX).expect("signs");
    let unpadded = header.trim_end_matches('=');
    if unpadded.len() != header.len() {
        assert_eq!(
            verify(unpadded, &post()),
            Err(VerifyRequestError::InvalidBase64),
            "padding is required"
        );
    }
}

#[test]
fn rejects_malformed_json() {
    assert_eq!(
        verify(&header_for_json("{\"id\":"), &post()),
        Err(VerifyRequestError::Event(ParseEventError::MalformedJson)),
        "truncated"
    );
    assert_eq!(
        verify(&tampered("extra", serde_json::json!(1)), &post()),
        Err(VerifyRequestError::Event(ParseEventError::MalformedJson)),
        "unknown field"
    );
}

#[test]
fn rejects_invalid_id_encoding() {
    let event = event_with(HTTP_AUTH_KIND, NOW, good_tags());
    let upper = event.id().to_hex().to_uppercase();
    assert_eq!(
        verify(&tampered("id", upper.into()), &post()),
        Err(VerifyRequestError::Event(ParseEventError::InvalidId)),
        "uppercase id"
    );
}

#[test]
fn rejects_invalid_pubkey() {
    let upper = key().public().to_hex().to_uppercase();
    assert_eq!(
        verify(&tampered("pubkey", upper.into()), &post()),
        Err(VerifyRequestError::Event(ParseEventError::InvalidPubkey)),
        "uppercase pubkey"
    );
    // x = 5 is not on secp256k1 (BIP-340 vector 5's key).
    let off_curve = "eefdea4cdb677750a420fee807eacf21eb9898ae79b9768766e4faa04a2d4a34";
    assert_eq!(
        verify(&tampered("pubkey", off_curve.into()), &post()),
        Err(VerifyRequestError::Event(ParseEventError::InvalidPubkey)),
        "off-curve pubkey"
    );
}

#[test]
fn rejects_invalid_signature_encoding() {
    assert_eq!(
        verify(&tampered("sig", "00".into()), &post()),
        Err(VerifyRequestError::Event(ParseEventError::InvalidSignature)),
        "short sig"
    );
}

#[test]
fn rejects_unsupported_control_character() {
    let event = event_with(HTTP_AUTH_KIND, NOW, good_tags());
    let mut json: serde_json::Value =
        serde_json::from_str(&event.to_json()).expect("event json parses");
    json["content"] = "bell\u{07}".into();
    assert_eq!(
        verify(&header_for_json(&json.to_string()), &post()),
        Err(VerifyRequestError::Event(
            ParseEventError::UnsupportedCharacter
        )),
        "BEL in content"
    );
}

#[test]
fn rejects_id_mismatch() {
    assert_eq!(
        verify(&tampered("created_at", (NOW.as_secs() + 1).into()), &post()),
        Err(VerifyRequestError::Event(ParseEventError::IdMismatch)),
        "altered created_at"
    );
}

#[test]
fn rejects_bad_signature() {
    let event = event_with(HTTP_AUTH_KIND, NOW, good_tags());
    let mut sig = *event.signature();
    sig[63] ^= 1;
    assert_eq!(
        verify(&tampered("sig", hex::encode(sig).into()), &post()),
        Err(VerifyRequestError::Event(ParseEventError::BadSignature)),
        "flipped bit"
    );
    // A valid signature by another key over the same ID.
    let other = NostrSecretKey::from_hex(&"22".repeat(32)).expect("valid key");
    let theirs = other
        .sign_event(
            &good_tags().into_iter().fold(
                UnsignedEvent::new(HTTP_AUTH_KIND, NOW),
                UnsignedEvent::with_tag,
            ),
            &AUX,
        )
        .expect("signs");
    assert_eq!(
        verify(
            &tampered("sig", hex::encode(theirs.signature()).into()),
            &post()
        ),
        Err(VerifyRequestError::Event(ParseEventError::BadSignature)),
        "another key's signature"
    );
}

#[test]
fn rejects_wrong_kind() {
    let event = event_with(1, NOW, good_tags());
    assert_eq!(
        verify(&header_for(&event), &post()),
        Err(VerifyRequestError::WrongKind { kind: 1 }),
        "kind 1"
    );
}

#[test]
fn rejects_malformed_profile_tags() {
    let mut tags = good_tags();
    tags[0].push("extra".into());
    assert_eq!(
        verify_tags(tags),
        Err(VerifyRequestError::MalformedTag { tag: "u" }),
        "u"
    );
    let mut tags = good_tags();
    tags[1].truncate(1);
    assert_eq!(
        verify_tags(tags),
        Err(VerifyRequestError::MalformedTag { tag: "method" }),
        "method"
    );
    let mut tags = good_tags();
    tags[2].push("extra".into());
    assert_eq!(
        verify_tags(tags),
        Err(VerifyRequestError::MalformedTag { tag: "payload" }),
        "payload"
    );
}

#[test]
fn rejects_missing_url_tag() {
    let mut tags = good_tags();
    tags.remove(0);
    assert_eq!(
        verify_tags(tags),
        Err(VerifyRequestError::MissingUrlTag),
        "no u"
    );
}

#[test]
fn rejects_duplicate_url_tag() {
    let mut tags = good_tags();
    tags.push(vec!["u".into(), URL.into()]);
    assert_eq!(
        verify_tags(tags),
        Err(VerifyRequestError::DuplicateUrlTag),
        "two u"
    );
}

#[test]
fn rejects_missing_method_tag() {
    let mut tags = good_tags();
    tags.remove(1);
    assert_eq!(
        verify_tags(tags),
        Err(VerifyRequestError::MissingMethodTag),
        "no method"
    );
}

#[test]
fn rejects_duplicate_method_tag() {
    let mut tags = good_tags();
    tags.push(vec!["method".into(), "POST".into()]);
    assert_eq!(
        verify_tags(tags),
        Err(VerifyRequestError::DuplicateMethodTag),
        "two method"
    );
}

#[test]
fn rejects_duplicate_payload_tag() {
    let mut tags = good_tags();
    tags.push(vec!["payload".into(), payload_hex(BODY)]);
    assert_eq!(
        verify_tags(tags),
        Err(VerifyRequestError::DuplicatePayloadTag),
        "two payload"
    );
}

#[test]
fn rejects_url_mismatch() {
    let header = key().sign_request(&post(), NOW, &AUX).expect("signs");
    for url in [
        "http://127.0.0.1:7070/api/v1/config/apply/",
        "http://127.0.0.1:7071/api/v1/config/apply",
        "http://localhost:7070/api/v1/config/apply",
        "HTTP://127.0.0.1:7070/api/v1/config/apply",
    ] {
        let request = ExpectedRequest::new("POST", url, Some(BODY));
        assert_eq!(
            verify(&header, &request),
            Err(VerifyRequestError::UrlMismatch),
            "{url}"
        );
    }
}

#[test]
fn rejects_method_mismatch() {
    let header = key().sign_request(&post(), NOW, &AUX).expect("signs");
    let put = ExpectedRequest::new("PUT", URL, Some(BODY));
    assert_eq!(
        verify(&header, &put),
        Err(VerifyRequestError::MethodMismatch),
        "PUT"
    );
}

#[test]
fn rejects_missing_payload_tag() {
    let mut tags = good_tags();
    tags.remove(2);
    assert_eq!(
        verify_tags(tags),
        Err(VerifyRequestError::MissingPayloadTag),
        "body without payload"
    );
}

#[test]
fn rejects_unexpected_payload_tag() {
    let header = key().sign_request(&post(), NOW, &AUX).expect("signs");
    let bodiless = ExpectedRequest::new("POST", URL, None);
    assert_eq!(
        verify(&header, &bodiless),
        Err(VerifyRequestError::UnexpectedPayloadTag),
        "payload without body"
    );
}

#[test]
fn rejects_invalid_payload_tag() {
    let mut tags = good_tags();
    tags[2][1] = payload_hex(BODY).to_uppercase();
    assert_eq!(
        verify_tags(tags),
        Err(VerifyRequestError::InvalidPayloadTag),
        "uppercase payload"
    );
}

#[test]
fn rejects_payload_mismatch() {
    let header = key().sign_request(&post(), NOW, &AUX).expect("signs");
    let altered = ExpectedRequest::new("POST", URL, Some(br#"{"node":"did:nostr:01"}"#));
    assert_eq!(
        verify(&header, &altered),
        Err(VerifyRequestError::PayloadMismatch),
        "altered body"
    );
}

fn verify_at(signed_at: UnixTime, now: UnixTime) -> Result<(), VerifyRequestError> {
    let header = key().sign_request(&post(), signed_at, &AUX).expect("signs");
    verify_request(&header, &post(), now, &RequestPolicy::new()).map(|_| ())
}

#[test]
fn clock_window_is_inclusive_at_sixty_seconds() {
    let at = |s: u64| UnixTime::from_secs(s);
    let now = NOW.as_secs();
    assert!(verify_at(at(now - 60), NOW).is_ok(), "60 s old");
    assert!(verify_at(at(now + 60), NOW).is_ok(), "60 s ahead");
}

#[test]
fn rejects_created_too_long_ago() {
    let signed_at = UnixTime::from_secs(NOW.as_secs() - 61);
    assert_eq!(
        verify_at(signed_at, NOW),
        Err(VerifyRequestError::CreatedTooLongAgo {
            created_at: signed_at,
            now: NOW
        }),
        "61 s old"
    );
}

#[test]
fn rejects_created_too_far_in_future() {
    let signed_at = UnixTime::from_secs(NOW.as_secs() + 61);
    assert_eq!(
        verify_at(signed_at, NOW),
        Err(VerifyRequestError::CreatedTooFarInFuture {
            created_at: signed_at,
            now: NOW
        }),
        "61 s ahead"
    );
}

#[test]
fn clock_extremes_do_not_overflow() {
    let max = UnixTime::from_secs(u64::MAX);
    let zero = UnixTime::from_secs(0);
    assert!(verify_at(max, max).is_ok(), "both at u64::MAX");
    assert!(
        matches!(
            verify_at(max, zero),
            Err(VerifyRequestError::CreatedTooFarInFuture { .. })
        ),
        "max vs zero"
    );
    assert!(
        matches!(
            verify_at(zero, max),
            Err(VerifyRequestError::CreatedTooLongAgo { .. })
        ),
        "zero vs max"
    );
}

#[test]
fn custom_skew_is_honoured() {
    let policy = RequestPolicy::new()
        .with_max_clock_skew(Duration::from_secs(5))
        .expect("tightening is allowed");
    let header = key()
        .sign_request(&post(), UnixTime::from_secs(NOW.as_secs() - 6), &AUX)
        .expect("signs");
    assert!(
        matches!(
            verify_request(&header, &post(), NOW, &policy),
            Err(VerifyRequestError::CreatedTooLongAgo { .. })
        ),
        "6 s outside a 5 s window"
    );
}

#[test]
fn clock_skew_cannot_be_widened_past_the_profile() {
    let max = RequestPolicy::DEFAULT_MAX_CLOCK_SKEW;
    assert_eq!(
        RequestPolicy::new().with_max_clock_skew(max),
        Ok(RequestPolicy::new()),
        "the profile window itself is allowed"
    );
    assert!(
        RequestPolicy::new()
            .with_max_clock_skew(Duration::ZERO)
            .is_ok(),
        "zero is allowed"
    );
    for wider in [
        max + Duration::from_nanos(1),
        Duration::from_secs(61),
        Duration::from_secs(3_600),
        Duration::MAX,
    ] {
        assert_eq!(
            RequestPolicy::new().with_max_clock_skew(wider),
            Err(RequestPolicyError::ClockSkewTooWide {
                requested: wider,
                max
            }),
            "{wider:?}"
        );
    }
}

#[test]
fn same_header_verifies_twice_replay_is_the_callers_job() {
    let header = key().sign_request(&post(), NOW, &AUX).expect("signs");
    let first = verify_request(&header, &post(), NOW, &RequestPolicy::new()).expect("first");
    let second = verify_request(&header, &post(), NOW, &RequestPolicy::new()).expect("second");
    assert_eq!(first.event_id(), second.event_id(), "stable replay key");
}

#[test]
fn errors_are_send_sync_static() {
    fn assert_error<E: std::error::Error + Send + Sync + 'static>() {}
    assert_error::<VerifyRequestError>();
    assert_error::<ParseEventError>();
    assert_error::<stratum_node_core::ParseDidError>();
    assert_error::<stratum_node_core::ParseIdError>();
    assert_error::<stratum_node_core::ParseKeyError>();
    assert_error::<stratum_node_core::SignError>();
    assert_error::<RequestPolicyError>();
    assert_error::<stratum_node_core::ParseClaimError>();
    assert_error::<stratum_node_core::CheckClaimError>();
    let err = VerifyRequestError::Event(ParseEventError::BadSignature);
    assert!(
        std::error::Error::source(&err).is_some(),
        "event errors carry a source"
    );
}
