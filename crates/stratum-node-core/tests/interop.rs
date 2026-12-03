//! Interoperability: headers minted by solid-pod-rs verify here.
//!
//! See `tests/fixtures/README.md` for provenance.

use base64::Engine as _;
use serde::Deserialize;
use stratum_node_core::{
    verify_request, DidNostr, ExpectedRequest, RequestPolicy, Sha256Digest, UnixTime,
    VerifyRequestError,
};

const FIXTURES: &str = include_str!("fixtures/solid-pod-rs-nip98.json");

/// The NIP-19 example public key that signed every fixture.
const SIGNER_HEX: &str = "7e7e9c42a91bfef19fa929e5fda1b72e0ebc1a4c1141673e2794234d86addf4e";

#[derive(Deserialize)]
struct Fixture {
    name: String,
    authorization: String,
    method: String,
    url: String,
    body_base64: Option<String>,
    created_at: u64,
}

fn fixtures() -> Vec<Fixture> {
    serde_json::from_str(FIXTURES).expect("fixture file parses")
}

#[test]
fn solid_pod_rs_headers_verify() {
    let signer = DidNostr::from_hex(SIGNER_HEX).expect("signer is valid");
    let mut verified = 0;
    for fixture in fixtures() {
        let body = fixture.body_base64.as_deref().map(|b| {
            base64::engine::general_purpose::STANDARD
                .decode(b)
                .expect("fixture body is base64")
        });
        let now = UnixTime::from_secs(fixture.created_at);
        let mut method = fixture.method.as_str();
        if fixture.name == "lowercase-method-input" {
            // solid-pod-rs upper-cases the method it signs. Methods are
            // compared byte for byte, so the header is bound to `POST`, not
            // to the `post` it was minted from.
            let as_minted = ExpectedRequest::new(method, &fixture.url, body.as_deref());
            assert_eq!(
                verify_request(
                    &fixture.authorization,
                    &as_minted,
                    now,
                    &RequestPolicy::new()
                )
                .map(|_| ()),
                Err(VerifyRequestError::MethodMismatch),
                "{}: signed POST is not post",
                fixture.name
            );
            method = "POST";
        }
        let request = ExpectedRequest::new(method, &fixture.url, body.as_deref());
        let result = verify_request(&fixture.authorization, &request, now, &RequestPolicy::new());
        if fixture.name == "body-without-payload-tag" {
            assert_eq!(
                result.map(|_| ()),
                Err(VerifyRequestError::MissingPayloadTag),
                "{}",
                fixture.name
            );
            continue;
        }
        let ok = result.unwrap_or_else(|err| panic!("{}: {err}", fixture.name));
        assert_eq!(ok.signer(), signer, "{} signer", fixture.name);
        assert_eq!(
            ok.payload(),
            body.as_deref().map(Sha256Digest::of),
            "{} payload",
            fixture.name
        );
        verified += 1;
    }
    assert_eq!(verified, 5, "five positive fixtures");
}
