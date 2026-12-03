//! Secret material never appears in `Debug` or `Display` output, including
//! on error paths.

use base64::Engine as _;
use stratum_node_core::{NostrSecretKey, ParseKeyError, SignError, UnixTime, UnsignedEvent};

const SECRET_HEX: &str = "67dea2ed018072d675f5415ecfaed7d2597555e202d85b3d65ea4e58d2d92ffa";
const SECRET_NSEC: &str = "nsec1vl029mgpspedva04g90vltkh6fvh240zqtv9k0t9af8935ke9laqsnlfe5";

/// Every encoding of the secret an output must not contain.
fn forbidden() -> Vec<String> {
    let bytes = hex::decode(SECRET_HEX).expect("hex");
    let mut out = vec![
        SECRET_HEX.to_owned(),
        SECRET_HEX.to_uppercase(),
        SECRET_NSEC.to_owned(),
        // The nsec without its fixed prefix and checksum.
        SECRET_NSEC[5..SECRET_NSEC.len() - 6].to_owned(),
        base64::engine::general_purpose::STANDARD.encode(&bytes),
        base64::engine::general_purpose::STANDARD_NO_PAD.encode(&bytes),
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&bytes),
        format!("{bytes:?}"),
    ];
    // Any 8-byte window in hex, so partial leaks are caught too.
    out.extend(
        SECRET_HEX
            .as_bytes()
            .windows(16)
            .map(|w| String::from_utf8(w.to_vec()).expect("ascii")),
    );
    out
}

fn assert_clean(label: &str, output: &str) {
    for needle in forbidden() {
        assert!(
            !output.contains(&needle),
            "{label} leaks {needle:?}: {output}"
        );
    }
}

#[test]
fn secret_key_debug_is_redacted() {
    let key = NostrSecretKey::from_hex(SECRET_HEX).expect("valid");
    assert_clean("debug", &format!("{key:?}"));
    assert_clean("alternate debug", &format!("{key:#?}"));
    let from_nsec = NostrSecretKey::from_nsec(SECRET_NSEC).expect("valid");
    assert_clean("debug from nsec", &format!("{from_nsec:?}"));
}

#[test]
fn key_parse_errors_do_not_echo_input() {
    let near_misses = [
        SECRET_HEX.to_uppercase(),
        format!("{SECRET_HEX}0"),
        SECRET_HEX[..63].to_owned(),
        format!("{}x", &SECRET_HEX[..63]),
        SECRET_NSEC.replace("nsec", "npub"),
        format!("{}q", &SECRET_NSEC[..SECRET_NSEC.len() - 1]),
    ];
    for input in &near_misses {
        let hex_err = NostrSecretKey::from_hex(input).expect_err("rejected");
        let nsec_err = NostrSecretKey::from_nsec(input).expect_err("rejected");
        for err in [hex_err, nsec_err] {
            assert_clean("error debug", &format!("{err:?}"));
            assert_clean("error display", &format!("{err}"));
        }
    }
    assert_eq!(
        NostrSecretKey::from_hex(&"00".repeat(32)).expect_err("zero"),
        ParseKeyError::OutOfRange,
        "zero key"
    );
    assert_eq!(
        NostrSecretKey::from_hex(&"ff".repeat(32)).expect_err("above n"),
        ParseKeyError::OutOfRange,
        "key above the group order"
    );
}

#[test]
fn sign_errors_do_not_echo_the_key() {
    let key = NostrSecretKey::from_hex(SECRET_HEX).expect("valid");
    let event = UnsignedEvent::new(1, UnixTime::from_secs(1)).with_content("\u{0}");
    let err = key
        .sign_event(&event, &[0; 32])
        .expect_err("NUL is unsupported");
    assert_eq!(err, SignError::UnsupportedCharacter, "cause");
    assert_clean("sign error", &format!("{err:?} {err}"));
}
