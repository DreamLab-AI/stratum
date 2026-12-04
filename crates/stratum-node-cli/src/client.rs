//! A small blocking HTTP client for the node's loopback API.

use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use stratum_node_core::{ExpectedRequest, NostrSecretKey, Sha256Digest, UnixTime};

use crate::error::CliError;
use crate::output::sanitize;
use crate::redact;
use crate::url::LoopbackUrl;
use crate::wire::ErrorEnvelope;

/// The largest response body read. A preview carries the edited text and a
/// diff of it, each bounded by the 256 KiB document limit, plus JSON
/// escaping, so 4 MiB leaves ample room while bounding memory.
pub(crate) const MAX_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;

/// The time allowed for one whole request and response.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The `User-Agent` sent with every request.
const USER_AGENT: &str = concat!("stratum/", env!("CARGO_PKG_VERSION"));

/// The media type of every request and response body.
const JSON: &str = "application/json";

/// The header carrying the bootstrap token on the claim request.
pub(crate) const BOOTSTRAP_TOKEN_HEADER: &str = "Stratum-Bootstrap-Token";

/// A response: its status and at most [`MAX_RESPONSE_BYTES`] of body.
#[derive(Debug)]
pub(crate) struct Response {
    pub(crate) status: u16,
    pub(crate) body: Vec<u8>,
}

impl Response {
    /// Parses a 2xx body as `T`, or turns any other status into the
    /// matching [`CliError`].
    pub(crate) fn into_json<T: DeserializeOwned>(self) -> Result<(T, serde_json::Value), CliError> {
        if !(200..300).contains(&self.status) {
            return Err(self.into_error());
        }
        self.parse()
    }

    /// Parses the body as `T` and as a generic JSON value, whatever the
    /// status.
    pub(crate) fn parse<T: DeserializeOwned>(&self) -> Result<(T, serde_json::Value), CliError> {
        let value: serde_json::Value = serde_json::from_slice(&self.body).map_err(|_| {
            CliError::Protocol(format!("HTTP {} with a body that is not JSON", self.status))
        })?;
        let typed = T::deserialize(&value).map_err(|err| {
            CliError::Protocol(format!(
                "HTTP {} body does not match the API contract: {}",
                self.status,
                sanitize(&err.to_string())
            ))
        })?;
        Ok((typed, value))
    }

    /// Turns a non-success response into a [`CliError::Server`], or a
    /// [`CliError::Protocol`] when the body is not the error envelope.
    pub(crate) fn into_error(self) -> CliError {
        match serde_json::from_slice::<ErrorEnvelope>(&self.body) {
            Ok(envelope) => {
                let details = envelope
                    .error
                    .errors
                    .iter()
                    .chain(&envelope.errors)
                    .map(|entry| match &entry.path {
                        Some(path) => sanitize(&format!("{path}: {}", entry.message)),
                        None => sanitize(&entry.message),
                    })
                    .collect();
                CliError::Server {
                    status: self.status,
                    code: sanitize(&envelope.error.code),
                    message: sanitize(&envelope.error.message),
                    details,
                }
            }
            Err(_) => {
                CliError::Protocol(format!("HTTP {} without the error envelope", self.status))
            }
        }
    }
}

/// A client bound to one loopback origin.
///
/// Proxies, redirects, compression and TLS are all off: requests go
/// straight to the loopback socket, and a signed request is never replayed
/// to another URL. `Host` is always sent as `<host>:<port>` so the URL the
/// node rebuilds from it equals the URL that was signed.
///
/// The URL handed to ureq names the address literal from
/// [`LoopbackUrl::connect_host`], never `localhost`, so no name lookup
/// happens: the default resolver turns a literal into its address without
/// asking the system resolver. The signed URL and `Host` keep the host as
/// the operator wrote it.
#[derive(Debug)]
pub(crate) struct Client {
    origin: LoopbackUrl,
    agent: ureq::Agent,
}

impl Client {
    /// Builds a client for `origin`; its path, if any, is ignored.
    pub(crate) fn new(origin: LoopbackUrl) -> Self {
        let config = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .https_only(false)
            .user_agent(USER_AGENT)
            .accept(JSON)
            .accept_encoding(ureq::config::AutoHeaderValue::None)
            .timeout_global(Some(REQUEST_TIMEOUT))
            .max_idle_connections(0)
            .build();
        Self {
            origin,
            agent: ureq::Agent::new_with_config(config),
        }
    }

    /// Returns the absolute URL of `path` on this origin, as signed and as
    /// the node rebuilds it from `Host`.
    pub(crate) fn url(&self, path: &str) -> String {
        self.origin.join(path)
    }

    /// Returns the URL to dial for `url`, a URL on this origin: the same
    /// path on the address literal the origin connects to.
    fn connect_url(&self, url: &str) -> Result<String, CliError> {
        let origin = self.origin.join("");
        let path = url
            .strip_prefix(&origin)
            .filter(|path| path.starts_with('/'))
            .ok_or_else(|| {
                CliError::Local(format!(
                    "refusing to send a request for {} through a client for {origin}",
                    sanitize(url)
                ))
            })?;
        Ok(connect_url(&self.origin, path))
    }

    /// Sends `GET path`, signed by `key` when given.
    pub(crate) fn get(
        &self,
        path: &str,
        key: Option<&NostrSecretKey>,
    ) -> Result<Response, CliError> {
        let url = self.url(path);
        let mut request = self
            .agent
            .get(connect_url(&self.origin, path))
            .header("Host", self.origin.authority());
        if let Some(key) = key {
            let authorization = sign(key, "GET", &url, None)?;
            redact::register_text_secret(&authorization);
            request = request.header("Authorization", authorization);
        }
        Self::finish(&url, request.call())
    }

    /// Sends `POST path` with a JSON `body`, signed by `key` when given.
    pub(crate) fn post(
        &self,
        path: &str,
        body: &[u8],
        key: Option<&NostrSecretKey>,
    ) -> Result<Response, CliError> {
        let url = self.url(path);
        let authorization = match key {
            Some(key) => Some(sign(key, "POST", &url, Some(body))?),
            None => None,
        };
        if let Some(value) = &authorization {
            redact::register_text_secret(value);
        }
        self.post_raw(&url, body, authorization.as_deref(), None)
    }

    /// As [`post`](Self::post), allowing `timeout` for the whole exchange
    /// instead of the usual 30 seconds; for a request the node may
    /// legitimately hold for longer, such as a backup.
    pub(crate) fn post_with_timeout(
        &self,
        path: &str,
        body: &[u8],
        key: &NostrSecretKey,
        timeout: Duration,
    ) -> Result<Response, CliError> {
        let url = self.url(path);
        let authorization = sign(key, "POST", &url, Some(body))?;
        redact::register_text_secret(&authorization);
        let request = self
            .agent
            .post(self.connect_url(&url)?)
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Host", self.origin.authority())
            .header("Content-Type", JSON)
            .header("Authorization", &authorization);
        Self::finish(&url, request.send(body))
    }

    /// Sends `POST url` with `body` and the given headers exactly; used for
    /// the claim, whose URL and headers may come from a resume file.
    pub(crate) fn post_raw(
        &self,
        url: &str,
        body: &[u8],
        authorization: Option<&str>,
        bootstrap_token: Option<&str>,
    ) -> Result<Response, CliError> {
        let mut request = self
            .agent
            .post(self.connect_url(url)?)
            .header("Host", self.origin.authority())
            .header("Content-Type", JSON);
        if let Some(value) = authorization {
            request = request.header("Authorization", value);
        }
        if let Some(value) = bootstrap_token {
            request = request.header(BOOTSTRAP_TOKEN_HEADER, value);
        }
        Self::finish(url, request.send(body))
    }

    /// Reads a capped body and maps transport errors.
    fn finish(
        url: &str,
        result: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    ) -> Result<Response, CliError> {
        let mut response = result.map_err(|err| transport_error(url, &err))?;
        let status = response.status().as_u16();
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_RESPONSE_BYTES)
            .read_to_vec()
            .map_err(|err| match err {
                ureq::Error::BodyExceedsLimit(_) => CliError::Protocol(format!(
                    "response body is larger than {MAX_RESPONSE_BYTES} bytes"
                )),
                other => transport_error(url, &other),
            })?;
        Ok(Response { status, body })
    }
}

/// Returns `http://<connect host>:<port><path>` for `origin`.
fn connect_url(origin: &LoopbackUrl, path: &str) -> String {
    format!("http://{}:{}{path}", origin.connect_host(), origin.port())
}

/// Maps a transport failure; nothing but the URL and the error kind is kept.
fn transport_error(url: &str, err: &ureq::Error) -> CliError {
    let message = match err {
        ureq::Error::Timeout(_) => "timed out".to_owned(),
        ureq::Error::ConnectionFailed => "connection failed".to_owned(),
        ureq::Error::HostNotFound => "host not found".to_owned(),
        ureq::Error::Io(io) => io.kind().to_string(),
        other => return CliError::Protocol(sanitize(&other.to_string())),
    };
    CliError::Unreachable {
        url: url.to_owned(),
        message,
    }
}

/// On the first call in this process, waits until the clock enters a
/// second that began after the process started signing. Later calls return
/// at once.
fn wait_for_fresh_second() -> Result<(), CliError> {
    let mut signed = SIGNED.lock().unwrap_or_else(PoisonError::into_inner);
    if signed.started {
        return Ok(());
    }
    let start = now()?;
    while now()? == start {
        thread::sleep(SAME_SECOND_PAUSE);
    }
    signed.started = true;
    Ok(())
}

/// Returns the current time as Unix seconds.
pub(crate) fn now() -> Result<UnixTime, CliError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| UnixTime::from_secs(elapsed.as_secs()))
        .map_err(|_| CliError::Local("the system clock is before 1970".to_owned()))
}

/// Returns 32 bytes from the operating system's random source.
pub(crate) fn random_32() -> Result<[u8; 32], CliError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|_| CliError::Local("the system random source is unavailable".to_owned()))?;
    Ok(bytes)
}

/// The pause before looking at the clock again when a request was already
/// signed in the current second.
const SAME_SECOND_PAUSE: Duration = Duration::from_millis(50);

/// A request as far as its event goes: method, URL and body digest.
type SignedRequest = (String, String, Option<Sha256Digest>);

/// The requests signed in one second, and whether this process has waited
/// for its first fresh second.
#[derive(Debug)]
struct SignedInSecond {
    started: bool,
    second: u64,
    requests: BTreeSet<SignedRequest>,
}

/// The requests signed in the current second. Only a request signed in the
/// same second can repeat an event, so the set is emptied when the second
/// changes. See [`sign`].
static SIGNED: Mutex<SignedInSecond> = Mutex::new(SignedInSecond {
    started: false,
    second: 0,
    requests: BTreeSet::new(),
});

/// Signs a request with fresh auxiliary randomness and the current time and
/// returns the `Authorization` header value.
///
/// A signed request's event ID covers the key, the time in whole seconds,
/// the method, the URL and the body digest, but not the signature's
/// randomness. Two identical requests signed in the same second would
/// therefore be the same event, and a server that keeps event IDs for
/// replay protection refuses the second. Two rules prevent that:
///
/// - Within this process, the same request is never signed twice in one
///   second: the second signing waits for the clock to move on.
/// - Before its first signature, the process waits for the clock to enter a
///   new second. A command run straight after another (the same `pod get`
///   twice, or a rerun `join`) therefore signs in a later second than
///   anything the earlier process signed, since that process ended before
///   this one began. This costs up to one second per command.
pub(crate) fn sign(
    key: &NostrSecretKey,
    method: &str,
    url: &str,
    body: Option<&[u8]>,
) -> Result<String, CliError> {
    let digest = body.map(Sha256Digest::of);
    wait_for_fresh_second()?;
    let created_at = loop {
        let now = now()?;
        let fresh = {
            let mut signed = SIGNED.lock().unwrap_or_else(PoisonError::into_inner);
            if signed.second != now.as_secs() {
                signed.second = now.as_secs();
                signed.requests.clear();
            }
            signed
                .requests
                .insert((method.to_owned(), url.to_owned(), digest))
        };
        if fresh {
            break now;
        }
        thread::sleep(SAME_SECOND_PAUSE);
    };
    let aux = random_32()?;
    key.sign_request(&ExpectedRequest::new(method, url, body), created_at, &aux)
        .map_err(|err| CliError::Local(format!("signing the request failed: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(url: &str) -> Client {
        Client::new(url.parse().expect("valid url"))
    }

    #[test]
    fn localhost_is_dialled_as_127_0_0_1_and_signed_as_localhost() {
        let client = client("http://localhost:7460");
        assert_eq!(client.url("/readyz"), "http://localhost:7460/readyz");
        assert_eq!(
            client
                .connect_url("http://localhost:7460/api/v1/bootstrap/claim")
                .expect("same origin"),
            "http://127.0.0.1:7460/api/v1/bootstrap/claim"
        );
    }

    #[test]
    fn literals_are_dialled_as_written() {
        for (origin, url) in [
            ("http://127.0.0.2:80", "http://127.0.0.2:80/readyz"),
            ("http://[::1]:7460", "http://[::1]:7460/readyz"),
        ] {
            let client = client(origin);
            assert_eq!(client.connect_url(url).expect("same origin"), url);
        }
    }

    /// Returns the `id` and `created_at` of the event inside an
    /// `Authorization` value.
    fn event_of(authorization: &str) -> (String, u64) {
        use base64::Engine as _;
        let token = authorization.strip_prefix("Nostr ").expect("scheme");
        let json = base64::engine::general_purpose::STANDARD
            .decode(token)
            .expect("base64");
        let value: serde_json::Value = serde_json::from_slice(&json).expect("event json");
        (
            value["id"].as_str().expect("id").to_owned(),
            value["created_at"].as_u64().expect("created_at"),
        )
    }

    #[test]
    fn the_same_request_is_never_one_event_twice() {
        let key = NostrSecretKey::from_hex(&"07".repeat(32)).expect("key");
        let url = "https://stratum.test/api/v1/admission/operation";
        let events: Vec<(String, u64)> = (0..3)
            .map(|_| event_of(&sign(&key, "GET", url, None).expect("signed")))
            .collect();
        for pair in events.windows(2) {
            assert_ne!(pair[0].0, pair[1].0, "a repeated request is a new event");
            assert!(
                pair[1].1 > pair[0].1,
                "signed in a later second: {events:?}"
            );
        }
        // A different request in the same second is not delayed into a new
        // event of the first; it is simply another event.
        let (put, _) = event_of(&sign(&key, "PUT", url, Some(b"x")).expect("signed"));
        assert!(events.iter().all(|(id, _)| *id != put));
    }

    #[test]
    fn a_url_on_another_origin_is_never_dialled() {
        let client = client("http://localhost:7460");
        assert!(client
            .connect_url("http://localhost:7461/api/v1/bootstrap/claim")
            .is_err());
        assert!(client
            .connect_url("http://localhost:74601/api/v1/bootstrap/claim")
            .is_err());
        assert!(client.connect_url("http://192.0.2.1:7460/x").is_err());
    }
}
