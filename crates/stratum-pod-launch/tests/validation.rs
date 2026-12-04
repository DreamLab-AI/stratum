//! Origin and admin key validation (E2.17): what the two control files may
//! contain, and that no refusal message repeats the contents.

use stratum_pod_launch::{AdminKey, AdminKeyError, CanonicalOrigin, OriginError};

fn origin(contents: &str) -> Result<CanonicalOrigin, OriginError> {
    CanonicalOrigin::from_file_contents(contents.as_bytes())
}

#[test]
fn accepts_canonical_origins() {
    for (contents, want) in [
        (
            "https://stratum.visionclaw.pro\n",
            "https://stratum.visionclaw.pro",
        ),
        ("http://localhost\n", "http://localhost"),
        ("http://127.0.0.1:7461\n", "http://127.0.0.1:7461"),
        ("https://pod.example:8443\n", "https://pod.example:8443"),
        ("https://a-b.c0.example\n", "https://a-b.c0.example"),
        ("http://pod.example:443\n", "http://pod.example:443"),
        ("https://pod.example:80\n", "https://pod.example:80"),
        ("https://x:65535\n", "https://x:65535"),
    ] {
        let parsed = origin(contents).unwrap_or_else(|e| panic!("{contents:?} refused: {e}"));
        assert_eq!(parsed.as_str(), want, "contents {contents:?}");
        assert_eq!(parsed.to_string(), want, "Display of {contents:?}");
    }
}

#[test]
fn refuses_non_canonical_origins() {
    for (contents, want) in [
        ("https://pod.example/\n", OriginError::TrailingParts),
        ("https://pod.example/pods\n", OriginError::TrailingParts),
        ("https://pod.example?a=1\n", OriginError::TrailingParts),
        ("https://pod.example#top\n", OriginError::TrailingParts),
        ("https://user@pod.example\n", OriginError::UserInfo),
        ("https://user:pw@pod.example\n", OriginError::UserInfo),
        ("HTTPS://pod.example\n", OriginError::Scheme),
        ("Https://pod.example\n", OriginError::Scheme),
        ("ftp://pod.example\n", OriginError::Scheme),
        ("//pod.example\n", OriginError::Scheme),
        ("pod.example\n", OriginError::Scheme),
        ("https://pod.example", OriginError::MissingNewline),
        (
            "https://pod.example\nhttps://other.example\n",
            OriginError::NotOneLine,
        ),
        ("https://pod.example\n\n", OriginError::NotOneLine),
        ("https://pod.example\r\n", OriginError::NotOneLine),
        ("https://pod.example\r", OriginError::NotOneLine),
        ("https://Pod.Example\n", OriginError::Host),
        ("https://\n", OriginError::Host),
        ("https://pod..example\n", OriginError::Host),
        ("https://pod.example.\n", OriginError::Host),
        ("https://-pod.example\n", OriginError::Host),
        ("https://pod_x.example\n", OriginError::Host),
        ("https://[::1]\n", OriginError::Host),
        ("https://[::1]:8443\n", OriginError::Host),
        ("http://127.000.0.1\n", OriginError::Host),
        ("http://999.1.1.1\n", OriginError::Host),
        ("http://pod.123\n", OriginError::Host),
        ("https:// pod.example\n", OriginError::Host),
        ("https://pod.example:\n", OriginError::Port),
        ("https://pod.example:0\n", OriginError::Port),
        ("https://pod.example:08443\n", OriginError::Port),
        ("https://pod.example:65536\n", OriginError::Port),
        ("https://pod.example:443\n", OriginError::Port),
        ("http://pod.example:80\n", OriginError::Port),
        ("https://pod.example:84a3\n", OriginError::Port),
        ("https://pod.example:1:2\n", OriginError::Port),
        ("https://pöd.example\n", OriginError::NotAscii),
        ("\n", OriginError::Scheme),
    ] {
        assert_eq!(origin(contents).err(), Some(want), "contents {contents:?}");
    }
}

#[test]
fn refuses_origin_that_is_not_utf8() {
    assert_eq!(
        CanonicalOrigin::from_file_contents(b"https://pod.example\xff\n").err(),
        Some(OriginError::NotAscii),
        "invalid UTF-8 must be refused"
    );
}

const KEY: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

#[test]
fn accepts_key_with_or_without_newline() {
    for contents in [KEY.to_owned(), format!("{KEY}\n")] {
        let key = AdminKey::from_file_contents(contents.as_bytes())
            .unwrap_or_else(|e| panic!("{contents:?} refused: {e}"));
        assert_eq!(key.expose(), KEY, "the newline is not part of the key");
    }
}

#[test]
fn refuses_bad_keys() {
    let upper = KEY.to_uppercase();
    let mut non_hex = KEY.to_owned();
    non_hex.replace_range(10..11, "g");
    for (contents, want) in [
        (String::new(), AdminKeyError::Length { len: 0 }),
        ("\n".to_owned(), AdminKeyError::Length { len: 0 }),
        (KEY[..63].to_owned(), AdminKeyError::Length { len: 63 }),
        (format!("{KEY}0"), AdminKeyError::Length { len: 65 }),
        (format!("{KEY}\n\n"), AdminKeyError::Length { len: 65 }),
        (format!("{KEY}\r\n"), AdminKeyError::Length { len: 65 }),
        (format!(" {}", &KEY[1..]), AdminKeyError::NotLowercaseHex),
        (upper, AdminKeyError::NotLowercaseHex),
        (non_hex, AdminKeyError::NotLowercaseHex),
    ] {
        assert_eq!(
            AdminKey::from_file_contents(contents.as_bytes()).err(),
            Some(want),
            "contents {contents:?}"
        );
    }
}

#[test]
fn key_never_printed() {
    let key = AdminKey::from_file_contents(KEY.as_bytes()).expect("valid key");
    let debug = format!("{key:?} {key:#?}");
    assert!(!debug.contains(KEY), "Debug leaked the key: {debug}");
    assert!(
        !debug.contains(&KEY[..16]),
        "Debug leaked part of the key: {debug}"
    );

    // A refusal message names the fault, never the characters.
    let near_miss = format!("{}G", &KEY[..63]);
    let err = AdminKey::from_file_contents(near_miss.as_bytes()).expect_err("uppercase G");
    let text = format!("{err} {err:?}");
    assert!(!text.contains(&KEY[..16]), "error leaked the key: {text}");
}

#[test]
fn error_types_are_send_sync_static() {
    fn assert_error<E: std::error::Error + Send + Sync + 'static>() {}
    assert_error::<OriginError>();
    assert_error::<AdminKeyError>();
    assert_error::<stratum_pod_launch::FileRefusal>();
    assert_error::<stratum_pod_launch::SettingError>();
    assert_error::<stratum_pod_launch::LaunchError>();
}
