//! The host flow's one conversation with the node: its loopback admin API.
//!
//! Everything the claim stage sends or reads goes through [`NodeApi`], so the
//! tests can stand a node in front of it. [`HttpNode`] is the real one: plain
//! HTTP to the instance's loopback admin port, in this process, with
//! `Host: 127.0.0.1:<port>` so the URL the node rebuilds from it is the URL
//! that was signed. It never starts `curl` or any other program: the bootstrap
//! token travels in one request header and appears in no argument list.
//!
//! [`Token`] holds the bootstrap token. It has no `Display`, its `Debug`
//! prints nothing but its length class, it is zeroised on drop, and its only
//! reader is the request that sends it.

use std::fmt;
use std::time::Duration;

use stratum_node_config::Change;
use stratum_node_core::{ChallengeId, DidNostr, Sha256Digest, UnixTime};
use zeroize::Zeroizing;

/// The header that carries the bootstrap token on the claim request.
const TOKEN_HEADER: &str = "Stratum-Bootstrap-Token";
/// The path of the claim route.
pub const CLAIM_PATH: &str = "/api/v1/bootstrap/claim";
/// The path of the challenge route.
pub const CHALLENGE_PATH: &str = "/api/v1/bootstrap/challenge";
/// The most bytes read from any response.
const MAX_RESPONSE_BYTES: u64 = 256 * 1024;
/// How long one request may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The bootstrap token, held in this process's memory only.
///
/// It is 64 lowercase hexadecimal characters. There is no way to print it:
/// `Debug` shows a fixed word, and the bytes are readable only inside this
/// crate, by the request that sends them. It is overwritten when dropped.
pub struct Token(Zeroizing<Vec<u8>>);

impl Token {
    /// Takes ownership of `bytes` after checking that they are exactly 64
    /// lowercase hexadecimal characters. A newline at the end is dropped.
    ///
    /// # Errors
    /// A fixed message that never quotes `bytes`.
    pub fn from_bytes(bytes: Zeroizing<Vec<u8>>) -> Result<Self, &'static str> {
        let mut bytes = bytes;
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
        }
        if bytes.len() == 64 && bytes.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            Ok(Self(bytes))
        } else {
            Err("the bootstrap token file is not 64 lowercase hexadecimal characters")
        }
    }

    /// The token text. Only a [`NodeApi`] implementation, putting it in the one
    /// claim request, has a reason to call this; nothing prints or stores it.
    pub fn expose(&self) -> &str {
        std::str::from_utf8(&self.0).unwrap_or_default()
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(<redacted>)")
    }
}

/// What `/readyz` says that the claim stage needs.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct Ready {
    /// `unconfigured`, `ready` or `degraded`.
    pub status: String,
    /// The head revision; 0 on an unclaimed node.
    pub head_revision: u64,
    /// The node's DID.
    pub node_did: DidNostr,
    /// The pod server's state, `None` when the node runs without pods.
    #[serde(default)]
    pub pod: Option<PodState>,
}

/// The pod server part of `/readyz`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct PodState {
    /// Whether the node reached the pod server.
    pub reachable: bool,
}

/// The node's answer to a challenge request.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct Challenge {
    /// The challenge ID.
    pub challenge_id: ChallengeId,
    /// The claim body, exactly as issued.
    pub claim_body: String,
    /// The URL the node says the claim goes to.
    pub url: String,
    /// The method the node says the claim uses.
    pub method: String,
    /// When the challenge expires.
    pub expires_at: UnixTime,
}

/// The node's answer to a claim.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct ClaimReply {
    /// The DID bound as administrator.
    pub administrator: DidNostr,
    /// The node's DID.
    pub node_did: DidNostr,
    /// The revision committed.
    pub revision: u64,
    /// The node's public configuration hash.
    pub public_config_hash: Sha256Digest,
}

/// Why a request to the node did not give an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum NodeError {
    /// HTTP 429 with the code `too_many_challenges`.
    TooManyChallenges,
    /// The node answered with an error status. `code` is the node's error code
    /// when it has the documented shape (lowercase letters and underscores),
    /// and empty otherwise; the node's message text is never kept.
    Refused {
        /// The HTTP status.
        status: u16,
        /// The node's error code, or empty.
        code: String,
    },
    /// No answer: the connection failed, timed out or broke. The request may
    /// or may not have been processed.
    Unreachable(String),
    /// The node answered, but not in the documented shape.
    Protocol(String),
}

impl fmt::Display for NodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyChallenges => f.write_str("the node has too many outstanding challenges"),
            Self::Refused { status, code } if code.is_empty() => {
                write!(f, "the node answered HTTP {status}")
            }
            Self::Refused { status, code } => write!(f, "the node answered HTTP {status} ({code})"),
            Self::Unreachable(why) => write!(f, "the node did not answer: {why}"),
            Self::Protocol(why) => write!(f, "the node's answer is not understood: {why}"),
        }
    }
}

impl std::error::Error for NodeError {}

/// The requests the claim stage makes of the node.
pub trait NodeApi {
    /// `GET /readyz`.
    ///
    /// # Errors
    /// [`NodeError`] when there is no usable answer.
    fn readyz(&self) -> Result<Ready, NodeError>;

    /// `POST /api/v1/bootstrap/challenge` for `did` at the seed revision with
    /// `changes`. Unsigned and without the token: the node issues challenges
    /// to anyone while it is unclaimed.
    ///
    /// # Errors
    /// [`NodeError::TooManyChallenges`] at the node's cap, and other
    /// [`NodeError`]s.
    fn challenge(
        &self,
        did: &DidNostr,
        base_revision: u64,
        changes: &[Change],
    ) -> Result<Challenge, NodeError>;

    /// `POST url` with `body`, the signed `authorization` header and, when
    /// given, the bootstrap token header. `url` is the host's own claim URL.
    ///
    /// # Errors
    /// [`NodeError`]; a transport failure may leave the claim committed.
    fn claim(
        &self,
        url: &str,
        body: &[u8],
        authorization: &str,
        token: Option<&Token>,
    ) -> Result<ClaimReply, NodeError>;
}

/// The real node: plain HTTP to `127.0.0.1:<admin port>`.
#[derive(Debug)]
pub struct HttpNode {
    port: u16,
    agent: ureq::Agent,
}

impl HttpNode {
    /// A client for the loopback admin API on `port`.
    #[must_use]
    pub fn new(port: u16) -> Self {
        let config = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .https_only(false)
            .accept_encoding(ureq::config::AutoHeaderValue::None)
            .timeout_global(Some(REQUEST_TIMEOUT))
            .max_idle_connections(0)
            .build();
        Self {
            port,
            agent: ureq::Agent::new_with_config(config),
        }
    }

    /// The origin the node rebuilds URLs from, and the signed URL's prefix.
    #[must_use]
    pub fn authority(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    fn finish(
        result: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    ) -> Result<(u16, Vec<u8>), NodeError> {
        let mut response = result.map_err(|err| NodeError::Unreachable(transport_word(&err)))?;
        let status = response.status().as_u16();
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_RESPONSE_BYTES)
            .read_to_vec()
            .map_err(|err| NodeError::Unreachable(transport_word(&err)))?;
        Ok((status, body))
    }

    fn parse<T: serde::de::DeserializeOwned>(status: u16, body: &[u8]) -> Result<T, NodeError> {
        if (200..300).contains(&status) {
            return serde_json::from_slice(body).map_err(|_| {
                NodeError::Protocol(format!("HTTP {status} with an unexpected body"))
            });
        }
        Err(refusal(status, body))
    }
}

/// A fixed word for a transport failure; the error's own text is dropped.
fn transport_word(err: &ureq::Error) -> String {
    match err {
        ureq::Error::Timeout(_) => "timed out",
        ureq::Error::ConnectionFailed => "connection failed",
        ureq::Error::Io(_) => "the connection broke",
        ureq::Error::BodyExceedsLimit(_) => "the answer was too large",
        _ => "transport error",
    }
    .to_owned()
}

/// Reads the node's error code out of `{"error":{"code":..}}`, keeping it only
/// if it has the documented shape.
fn refusal(status: u16, body: &[u8]) -> NodeError {
    let code = serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v["error"]["code"].as_str().map(str::to_owned))
        .filter(|c| {
            !c.is_empty() && c.len() <= 40 && c.bytes().all(|b| b == b'_' || b.is_ascii_lowercase())
        })
        .unwrap_or_default();
    if status == 429 && code == "too_many_challenges" {
        NodeError::TooManyChallenges
    } else {
        NodeError::Refused { status, code }
    }
}

impl NodeApi for HttpNode {
    fn readyz(&self) -> Result<Ready, NodeError> {
        let request = self
            .agent
            .get(format!("http://127.0.0.1:{}/readyz", self.port))
            .header("Host", self.authority());
        let (status, body) = Self::finish(request.call())?;
        // `/readyz` answers 503 while degraded, with the same body.
        if status == 503 {
            return serde_json::from_slice(&body)
                .map_err(|_| NodeError::Protocol("HTTP 503 with an unexpected body".to_owned()));
        }
        Self::parse(status, &body)
    }

    fn challenge(
        &self,
        did: &DidNostr,
        base_revision: u64,
        changes: &[Change],
    ) -> Result<Challenge, NodeError> {
        let body = serde_json::to_vec(&serde_json::json!({
            "did": did,
            "base_revision": base_revision,
            "changes": changes,
        }))
        .map_err(|_| NodeError::Protocol("the request does not encode".to_owned()))?;
        let request = self
            .agent
            .post(format!("http://127.0.0.1:{}{CHALLENGE_PATH}", self.port))
            .header("Host", self.authority())
            .header("Content-Type", "application/json");
        let (status, body) = Self::finish(request.send(&body[..]))?;
        Self::parse(status, &body)
    }

    fn claim(
        &self,
        url: &str,
        body: &[u8],
        authorization: &str,
        token: Option<&Token>,
    ) -> Result<ClaimReply, NodeError> {
        // Only this host's own claim URL is ever dialled.
        let expected = format!("http://{}{CLAIM_PATH}", self.authority());
        if url != expected {
            return Err(NodeError::Protocol(
                "refusing to send a claim for a URL that is not this node's own".to_owned(),
            ));
        }
        let mut request = self
            .agent
            .post(format!("http://127.0.0.1:{}{CLAIM_PATH}", self.port))
            .header("Host", self.authority())
            .header("Content-Type", "application/json")
            .header("Authorization", authorization);
        if let Some(token) = token {
            request = request.header(TOKEN_HEADER, token.expose());
        }
        let (status, response) = Self::finish(request.send(body))?;
        Self::parse(status, &response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_64_lowercase_hex_and_never_printed() {
        let good = "ab".repeat(32);
        let token = Token::from_bytes(Zeroizing::new(format!("{good}\n").into_bytes())).unwrap();
        assert_eq!(token.expose(), good);
        assert!(!format!("{token:?}").contains(&good));
        for bad in [&b""[..], b"AB", &[b'a'; 63], &[b'a'; 65], b"zz"] {
            assert!(Token::from_bytes(Zeroizing::new(bad.to_vec())).is_err());
        }
    }

    #[test]
    fn a_refusal_keeps_only_a_well_shaped_code() {
        let ok = br#"{"error":{"code":"too_many_challenges","message":"x"}}"#;
        assert_eq!(refusal(429, ok), NodeError::TooManyChallenges);
        let odd = br#"{"error":{"code":"Bad Code\u001b[0m","message":"x"}}"#;
        assert_eq!(
            refusal(409, odd),
            NodeError::Refused {
                status: 409,
                code: String::new()
            }
        );
        assert!(matches!(refusal(500, b"<html>"), NodeError::Refused { .. }));
    }

    #[test]
    fn the_real_client_refuses_to_dial_another_claim_url() {
        let node = HttpNode::new(7460);
        let err = node
            .claim(
                "http://127.0.0.1:9999/api/v1/bootstrap/claim",
                b"{}",
                "Nostr x",
                None,
            )
            .unwrap_err();
        assert!(matches!(err, NodeError::Protocol(_)));
    }
}
