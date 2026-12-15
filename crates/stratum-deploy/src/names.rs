//! Validation of every operator-supplied name, path and public key before it
//! is used in a command. Commands are argument vectors, so nothing here
//! guards a shell; it keeps the names Stratum's own scripts accept, and
//! refuses input shaped like a secret without ever repeating it.

use crate::error::DeployError;

/// `^[a-z0-9][a-z0-9-]{0,31}$`, the instance name `stratum-instance` accepts.
#[must_use]
pub fn valid_instance(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit())
        && name.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// `^[a-z_][a-z0-9_-]{0,31}$`, the account name `stratum-host.sh` accepts.
#[must_use]
pub fn valid_account(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c == '_')
        && name.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// An absolute path of safe characters with no `.` or `..` component and no
/// trailing slash.
#[must_use]
pub fn valid_path(path: &str) -> bool {
    path.starts_with('/')
        && path.len() > 1
        && !path.ends_with('/')
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '@' | '+' | '-'))
        && path
            .split('/')
            .skip(1)
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// Exactly 64 lower-case hexadecimal digits.
#[must_use]
pub fn valid_sha256(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// An `https` URL with no space, quote or control character, so it is safe to
/// print and to pass as one argument.
#[must_use]
pub fn valid_https_url(url: &str) -> bool {
    url.len() <= 2048
        && url.len() > "https://x".len()
        && url.starts_with("https://")
        && url
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'\'' && b != b'"' && b != b'\\')
}

/// Returns `true` for text shaped like a secret key: a Nostr `nsec1…` or an
/// age identity (`AGE-SECRET-KEY-…`, including the post-quantum form).
/// Case-insensitive, because bech32 accepts upper case, and applied after
/// trimming.
#[must_use]
pub fn secret_shaped(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    lower.starts_with("nsec1") || lower.contains("age-secret-key-")
}

/// The refusal for a secret-shaped input. It never contains the input.
#[must_use]
pub fn secret_refusal(what: &str) -> DeployError {
    DeployError::refused(format!(
        "the {what} looks like a secret key. This flow never takes a secret key: it was refused and not shown. Give the public key instead (for an age identity, its `age1...` recipient). If this key has been typed anywhere it should be treated as exposed."
    ))
}

/// An operator's public key: the 64 hex digits, from a `did:nostr:` DID or an
/// `npub1…`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperatorKey {
    hex: String,
}

impl OperatorKey {
    /// Parses a DID or an `npub`, refusing a secret-shaped value first.
    ///
    /// # Errors
    /// Returns a refusal for a secret-shaped value (never echoed) and for a
    /// value that is neither a `did:nostr:<64 hex>` nor a valid `npub1…`.
    pub fn parse(input: &str) -> Result<Self, DeployError> {
        if secret_shaped(input) {
            return Err(secret_refusal("operator key"));
        }
        let text = input.trim();
        if let Some(hex) = text.strip_prefix("did:nostr:") {
            if valid_sha256(hex) {
                return Ok(Self {
                    hex: hex.to_owned(),
                });
            }
        } else if text.len() <= 100 {
            if let Ok((hrp, data)) = bech32::decode(text) {
                if hrp.as_str() == "npub" && data.len() == 32 {
                    return Ok(Self {
                        hex: hex::encode(data),
                    });
                }
            }
        }
        Err(DeployError::refused(
            "the operator key is neither a `did:nostr:` DID with 64 lower-case hex digits nor a valid `npub1...`",
        ))
    }

    /// The `did:nostr:<hex>` form.
    #[must_use]
    pub fn did(&self) -> String {
        format!("did:nostr:{}", self.hex)
    }

    /// The `npub1…` form.
    #[must_use]
    pub fn npub(&self) -> String {
        let bytes = hex::decode(&self.hex).unwrap_or_default();
        bech32::encode::<bech32::Bech32>(bech32::Hrp::parse_unchecked("npub"), &bytes)
            .unwrap_or_default()
    }
}

const BECH32_CHARSET: &str = "qpzry9x8gf2tvdw0s3jn54khce6mua7l";

/// An `age` public recipient (`age1…`, or the post-quantum `age1pq1…`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgeRecipient(String);

impl AgeRecipient {
    /// Parses the shape of a recipient. The node and the signer check the
    /// checksum when they take it; this refuses a secret and anything that is
    /// not shaped like a recipient.
    ///
    /// # Errors
    /// Returns a refusal for a secret-shaped value (never echoed) and for a
    /// value that is not a bech32-shaped `age1…` string.
    pub fn parse(input: &str) -> Result<Self, DeployError> {
        if secret_shaped(input) {
            return Err(secret_refusal("age recipient"));
        }
        let text = input.trim();
        // `age1` + data, or `age1pq1` + data: the post-quantum form the node
        // requires has its own human-readable part, `age1pq`, and the `1` that
        // ends it is not a data character.
        let data = text
            .strip_prefix("age1pq1")
            .or_else(|| text.strip_prefix("age1"));
        let ok = (59..=4096).contains(&text.len())
            && data.is_some_and(|d| d.chars().all(|c| BECH32_CHARSET.contains(c)));
        if ok {
            Ok(Self(text.to_owned()))
        } else {
            Err(DeployError::refused(
                "the age recipient is not shaped like an `age1...` public recipient",
            ))
        }
    }

    /// The recipient text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEX: &str = "0000000000000000000000000000000000000000000000000000000000000001";

    #[test]
    fn names_follow_the_script_patterns() {
        assert!(valid_instance("forum-2"));
        assert!(
            !valid_instance("Forum")
                && !valid_instance("-a")
                && !valid_instance("a_b")
                && !valid_instance("")
        );
        assert!(valid_account("stratum-node") && valid_account("_x"));
        assert!(
            !valid_account("1abc")
                && !valid_account("a b")
                && !valid_account("a;b")
                && !valid_account(&"a".repeat(33))
        );
        assert!(
            valid_path("/var/lib/x-1")
                && !valid_path("/a/../b")
                && !valid_path("rel")
                && !valid_path("/a/")
                && !valid_path("/a b")
        );
    }

    #[test]
    fn urls_must_be_plain_https() {
        assert!(valid_https_url("https://download.example/x.tgz"));
        assert!(!valid_https_url("http://download.example/x.tgz"));
        assert!(!valid_https_url("https://a/b c") && !valid_https_url("https://a/'b'"));
    }

    #[test]
    fn secret_shapes_are_found_whatever_the_case_or_padding() {
        for s in [
            "nsec1abc",
            " NSEC1ABC ",
            "AGE-SECRET-KEY-1ABC",
            "age-secret-key-pq-1abc",
            "x AGE-SECRET-KEY-1",
        ] {
            assert!(secret_shaped(s), "{s}");
        }
        assert!(!secret_shaped("npub1abc") && !secret_shaped("age1abc"));
    }

    #[test]
    fn a_secret_is_refused_and_never_repeated() {
        let secret = "nsec1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq";
        let err = OperatorKey::parse(secret).unwrap_err();
        assert!(!err.message().contains(secret) && err.message().contains("secret"));
        let age = "AGE-SECRET-KEY-PQ-1QQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQ";
        let err = AgeRecipient::parse(age).unwrap_err();
        assert!(!err.message().contains(age) && err.message().contains("secret"));
    }

    #[test]
    fn did_and_npub_agree() {
        let key = OperatorKey::parse(&format!("did:nostr:{HEX}")).unwrap();
        let again = OperatorKey::parse(&key.npub()).unwrap();
        assert_eq!(again.did(), key.did());
        assert!(key.npub().starts_with("npub1"));
        assert!(
            OperatorKey::parse("did:nostr:xyz").is_err() && OperatorKey::parse("npub1zzz").is_err()
        );
    }

    #[test]
    fn a_post_quantum_recipient_is_accepted_though_its_prefix_has_a_one_in_it() {
        // The node accepts only `age1pq1...` recipients, so the flow must too.
        let pq = format!("age1pq1{}", "q".repeat(1952));
        assert_eq!(AgeRecipient::parse(&pq).unwrap().as_str(), pq);
        assert!(AgeRecipient::parse(&format!("age1pq1{}", "b".repeat(100))).is_err());
        assert!(AgeRecipient::parse(&format!("age1p1{}", "q".repeat(100))).is_err());
    }

    #[test]
    fn recipients_are_shape_checked() {
        let good = format!("age1{}", "q".repeat(58));
        assert_eq!(AgeRecipient::parse(&good).unwrap().as_str(), good);
        assert!(
            AgeRecipient::parse("age1short").is_err()
                && AgeRecipient::parse(&format!("age1{}", "b".repeat(58))).is_err()
        );
    }
}
