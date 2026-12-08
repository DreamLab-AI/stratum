//! What is signed for a request, and whether the signed event may be sent.

use std::fmt;

use base64::Engine as _;
use serde::Serialize;
use stratum_node_core::{DidNostr, Sha256Digest, SignedEvent, HTTP_AUTH_KIND};

/// The number of random bytes in a `nonce` tag.
///
/// Two requests for the same URL in the same second would otherwise sign the
/// same event, and the gate refuses an event it has seen.
pub const NONCE_BYTES: usize = 16;

/// The request a signature is bound to: method, final URL and body digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignRequest {
    /// The HTTP method, as sent.
    pub method: &'static str,
    /// The absolute URL, exactly the string that is fetched.
    pub url: String,
    /// The SHA-256 of the body, for a request that has one.
    pub payload: Option<Sha256Digest>,
}

/// The unsigned NIP-98 event handed to the extension's `signEvent`.
///
/// Its tags are `u`, `method`, then `payload` when the request has a body,
/// then `nonce`. The content is empty.
///
/// # Examples
///
/// ```
/// use stratum_web_core::{EventTemplate, SignRequest};
///
/// let request = SignRequest {
///     method: "GET",
///     url: "https://stratum.example/api/v1/catalogue".to_owned(),
///     payload: None,
/// };
/// let template = EventTemplate::for_request(&request, 1_700_000_000, &[7; 16]);
/// assert_eq!(
///     template.to_json(),
///     r#"{"kind":27235,"created_at":1700000000,"tags":[["u","https://stratum.example/api/v1/catalogue"],["method","GET"],["nonce","07070707070707070707070707070707"]],"content":""}"#,
/// );
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EventTemplate {
    kind: u16,
    created_at: u64,
    tags: Vec<Vec<String>>,
    content: String,
}

impl EventTemplate {
    /// Builds the event for `request`, dated `created_at` (Unix seconds,
    /// read immediately before the extension is asked) with a `nonce` tag
    /// made from `nonce`.
    pub fn for_request(request: &SignRequest, created_at: u64, nonce: &[u8; NONCE_BYTES]) -> Self {
        let mut tags = vec![
            vec!["u".to_owned(), request.url.clone()],
            vec!["method".to_owned(), request.method.to_owned()],
        ];
        if let Some(payload) = request.payload {
            tags.push(vec!["payload".to_owned(), payload.to_hex()]);
        }
        tags.push(vec!["nonce".to_owned(), hex::encode(nonce)]);
        Self {
            kind: HTTP_AUTH_KIND,
            created_at,
            tags,
            content: String::new(),
        }
    }

    /// Serialises the event as the JSON object `signEvent` takes.
    ///
    /// # Panics
    ///
    /// Does not panic: `serde_json` has no failure path for a struct of
    /// integers, strings and string arrays.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("serde_json cannot fail on integers and strings")
    }

    /// Returns the creation time, in Unix seconds.
    pub fn created_at(&self) -> u64 {
        self.created_at
    }

    /// Returns the tags in order.
    pub fn tags(&self) -> &[Vec<String>] {
        &self.tags
    }
}

/// A signed event that passed [`authorise`]: the header to send and who
/// signed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authorised {
    /// The whole `Authorization` value: `Nostr ` and the base64 event.
    pub header: String,
    /// The key that signed.
    pub author: DidNostr,
}

/// Why the event an extension returned is not sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignedEventProblem {
    /// It is not an event object, or its ID or signature does not verify.
    Invalid,
    /// Its kind, creation time, tags or content are not the ones asked for.
    Altered(&'static str),
    /// It is signed by a key other than the one the request was planned
    /// for.
    OtherKey {
        /// The key the page was using when it planned the request.
        expected: DidNostr,
        /// The key that signed.
        signed: DidNostr,
    },
}

impl fmt::Display for SignedEventProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid => f.write_str("the extension returned an event that does not verify"),
            Self::Altered(what) => {
                write!(f, "the extension returned an event with a different {what}")
            }
            Self::OtherKey { expected, signed } => {
                write!(f, "the extension signed with {signed}, not with {expected}")
            }
        }
    }
}

impl std::error::Error for SignedEventProblem {}

/// The seven members of a signed event, in NIP-01 order.
const EVENT_MEMBERS: [&str; 7] = [
    "id",
    "pubkey",
    "created_at",
    "kind",
    "tags",
    "content",
    "sig",
];

/// Checks the event an extension returned for `template` and builds the
/// `Authorization` header.
///
/// `signed_json` is the returned object as JSON. Only its seven NIP-01
/// members are read; anything else an extension adds is dropped and never
/// sent. The event's ID and BIP-340 signature are verified by
/// `stratum-node-core`, the verifier the node itself uses, and then the
/// kind, creation time, tags and content must be exactly the template's: an
/// extension that signs something other than what it was shown is refused
/// here, before any request leaves. The signer must be `expected`, the key
/// the request was planned for ([`Request::expected_signer`]): there is no
/// way to accept an event whoever signed it.
///
/// [`Request::expected_signer`]: crate::Request::expected_signer
///
/// # Errors
///
/// Returns the [`SignedEventProblem`] naming the first failed check.
///
/// # Panics
///
/// Does not panic: re-serialising a parsed JSON value cannot fail.
pub fn authorise(
    template: &EventTemplate,
    expected: &DidNostr,
    signed_json: &str,
) -> Result<Authorised, SignedEventProblem> {
    let value: serde_json::Value =
        serde_json::from_str(signed_json).map_err(|_| SignedEventProblem::Invalid)?;
    let object = value.as_object().ok_or(SignedEventProblem::Invalid)?;
    let mut strict = serde_json::Map::new();
    for member in EVENT_MEMBERS {
        let value = object.get(member).ok_or(SignedEventProblem::Invalid)?;
        strict.insert(member.to_owned(), value.clone());
    }
    let strict = serde_json::to_vec(&strict).expect("a parsed JSON value serialises");
    let event = SignedEvent::from_json(&strict).map_err(|_| SignedEventProblem::Invalid)?;
    if event.kind() != template.kind {
        return Err(SignedEventProblem::Altered("kind"));
    }
    if event.created_at().as_secs() != template.created_at {
        return Err(SignedEventProblem::Altered("creation time"));
    }
    if event.tags() != template.tags.as_slice() {
        return Err(SignedEventProblem::Altered("set of tags"));
    }
    if event.content() != template.content {
        return Err(SignedEventProblem::Altered("content"));
    }
    let author = event.author();
    if author != *expected {
        return Err(SignedEventProblem::OtherKey {
            expected: *expected,
            signed: author,
        });
    }
    let token = base64::engine::general_purpose::STANDARD.encode(event.to_json());
    Ok(Authorised {
        header: format!("Nostr {token}"),
        author,
    })
}

#[cfg(test)]
mod tests {
    use stratum_node_core::{
        verify_request, ExpectedRequest, NostrSecretKey, RequestPolicy, UnixTime, UnsignedEvent,
    };

    use super::*;

    const URL: &str = "https://stratum.example/pods/x/a.txt";

    fn key(byte: &str) -> NostrSecretKey {
        NostrSecretKey::from_hex(&byte.repeat(32)).expect("a valid key")
    }

    fn request(body: Option<&[u8]>) -> SignRequest {
        SignRequest {
            method: if body.is_some() { "PUT" } else { "GET" },
            url: URL.to_owned(),
            payload: body.map(Sha256Digest::of),
        }
    }

    /// Signs a template as an honest extension would.
    fn sign(key: &NostrSecretKey, template: &EventTemplate) -> String {
        let mut unsigned =
            UnsignedEvent::new(template.kind, UnixTime::from_secs(template.created_at))
                .with_content(template.content.clone());
        for tag in &template.tags {
            unsigned = unsigned.with_tag(tag.clone());
        }
        key.sign_event(&unsigned, &[0; 32])
            .expect("signs")
            .to_json()
    }

    #[test]
    fn an_honest_signature_becomes_a_header_the_node_verifies() {
        let key = key("05");
        let body = b"hello";
        let template = EventTemplate::for_request(&request(Some(body)), 1_700_000_000, &[1; 16]);
        let signed = sign(&key, &template);
        let ok = authorise(&template, &key.public(), &signed).expect("authorised");
        assert_eq!(ok.author, key.public());
        let verified = verify_request(
            &ok.header,
            &ExpectedRequest::new("PUT", URL, Some(body)),
            UnixTime::from_secs(1_700_000_030),
            &RequestPolicy::new(),
        )
        .expect("the node's verifier accepts the header");
        assert_eq!(verified.signer(), key.public());
    }

    #[test]
    fn the_payload_tag_is_present_exactly_when_there_is_a_body() {
        let with = EventTemplate::for_request(&request(Some(b"")), 1, &[0; 16]);
        let without = EventTemplate::for_request(&request(None), 1, &[0; 16]);
        let names = |t: &EventTemplate| -> Vec<String> {
            t.tags().iter().map(|tag| tag[0].clone()).collect()
        };
        assert_eq!(names(&with), ["u", "method", "payload", "nonce"]);
        assert_eq!(names(&without), ["u", "method", "nonce"]);
    }

    #[test]
    fn another_key_is_refused() {
        let template = EventTemplate::for_request(&request(None), 1_700_000_000, &[1; 16]);
        let signed = sign(&key("06"), &template);
        assert_eq!(
            authorise(&template, &key("05").public(), &signed),
            Err(SignedEventProblem::OtherKey {
                expected: key("05").public(),
                signed: key("06").public(),
            })
        );
    }

    #[test]
    fn a_request_queued_before_a_key_switch_is_not_sent_under_the_new_key() {
        // The core planned two requests while the page used the old key.
        // They wait for their turn at the extension; meanwhile the member
        // switches key there, so each comes back validly signed by the new
        // one. Both are refused: the check is against the key each request
        // was planned for, not against whatever the page uses by then.
        let (old, new) = (key("05"), key("06"));
        for (nonce, body) in [(1_u8, None), (2, Some(b"queued write".as_slice()))] {
            let template = EventTemplate::for_request(&request(body), 1_700_000_000, &[nonce; 16]);
            let signed = sign(&new, &template);
            assert_eq!(
                authorise(&template, &old.public(), &signed),
                Err(SignedEventProblem::OtherKey {
                    expected: old.public(),
                    signed: new.public(),
                }),
                "a request planned for the old key"
            );
            // The same event is what a request planned for the new key sends.
            let ok = authorise(&template, &new.public(), &signed).expect("authorised");
            assert_eq!(ok.author, new.public());
        }
    }

    #[test]
    fn an_event_for_something_else_is_refused() {
        let key = key("05");
        let asked = EventTemplate::for_request(&request(None), 1_700_000_000, &[1; 16]);
        let other_url = SignRequest {
            url: "https://stratum.example/pods/x/b.txt".to_owned(),
            ..request(None)
        };
        for (other, what) in [
            (
                EventTemplate::for_request(&other_url, 1_700_000_000, &[1; 16]),
                "set of tags",
            ),
            (
                EventTemplate::for_request(&request(None), 1_700_000_001, &[1; 16]),
                "creation time",
            ),
            (
                EventTemplate::for_request(&request(None), 1_700_000_000, &[2; 16]),
                "set of tags",
            ),
            (
                EventTemplate {
                    kind: 1,
                    ..asked.clone()
                },
                "kind",
            ),
            (
                EventTemplate {
                    content: "x".to_owned(),
                    ..asked.clone()
                },
                "content",
            ),
        ] {
            let signed = sign(&key, &other);
            assert_eq!(
                authorise(&asked, &key.public(), &signed),
                Err(SignedEventProblem::Altered(what)),
                "{what}"
            );
        }
    }

    #[test]
    fn a_forged_or_malformed_event_is_refused() {
        let key = key("05");
        let template = EventTemplate::for_request(&request(None), 1_700_000_000, &[1; 16]);
        let signed = sign(&key, &template);
        let forged = signed.replace(URL, "https://stratum.example/pods/x/z.txt");
        for bad in [forged.as_str(), "null", "[]", "{}", "not json"] {
            assert_eq!(
                authorise(&template, &key.public(), bad),
                Err(SignedEventProblem::Invalid),
                "{bad}"
            );
        }
    }

    #[test]
    fn members_an_extension_adds_are_dropped() {
        let key = key("05");
        let template = EventTemplate::for_request(&request(None), 1_700_000_000, &[1; 16]);
        let signed = sign(&key, &template);
        let extended = format!(r#"{{"extra":"<script>",{}"#, &signed[1..]);
        let ok = authorise(&template, &key.public(), &extended).expect("authorised");
        let token = ok.header.strip_prefix("Nostr ").expect("scheme");
        let sent = base64::engine::general_purpose::STANDARD
            .decode(token)
            .expect("base64");
        assert_eq!(String::from_utf8(sent).expect("utf-8"), signed);
    }
}
