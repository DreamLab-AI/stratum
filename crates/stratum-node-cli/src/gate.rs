//! A small blocking HTTP client for the gate: plain HTTP to a loopback
//! address or TLS 1.3 to the public origin, `Host` and signed URLs naming
//! the canonical origin either way.

use std::io::{self, Read as _, Write};
use std::thread;
use std::time::Duration;

use serde::de::DeserializeOwned;
use sha2::{Digest as _, Sha256};
use stratum_node_core::{ErrorCode, NostrSecretKey, Sha256Digest};
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{Connector as _, TcpConnector};

use crate::client::{self, MAX_RESPONSE_BYTES};
use crate::error::CliError;
use crate::origin::{GateTarget, GateTransport};
use crate::output::{sanitize, Output};
use crate::redact;
use crate::tls;
use crate::wire::ErrorEnvelope;

/// The `User-Agent` sent with every request.
const USER_AGENT: &str = concat!("stratum/", env!("CARGO_PKG_VERSION"));

/// The media type of admission request and response bodies.
pub(crate) const JSON: &str = "application/json";

/// The media type asked for when reading a container listing. The pod
/// server answers JSON-LD whatever is asked, so this only states intent.
pub(crate) const LD_JSON: &str = "application/ld+json";

/// What is asked for when reading a resource: anything, so content
/// negotiation never hands back a converted form instead of the bytes that
/// were written.
pub(crate) const ANY: &str = "*/*";

/// The largest resource body read. A generous bound on what a pod server
/// may hold: the gate's own limit applies to requests, not to what the pod
/// server returns, so a resource written some other way can be larger than
/// a write may be.
pub(crate) const MAX_RESOURCE_BYTES: u64 = 1024 * 1024 * 1024;

/// The largest body written: 50 MiB, the ceiling the node's configuration
/// allows for `limits.max_pod_body_bytes` (default 16 MiB). A file over it
/// is refused before it is read into memory, since the gate would refuse it
/// with 413 whatever the node's setting.
pub(crate) const MAX_PUT_BYTES: u64 = 50 * 1024 * 1024;

/// The largest container listing read. A listing names each child in well
/// under 200 bytes, so 64 MiB holds far more children than an export walks.
pub(crate) const MAX_LISTING_BYTES: u64 = 64 * 1024 * 1024;

/// Time allowed to connect.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Time allowed for the response head once the request is sent.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(60);
/// Time allowed to send or receive one whole body.
const BODY_TIMEOUT: Duration = Duration::from_secs(600);

/// Which side of the gate answered a route, for reading error bodies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Route {
    /// `/api/v1/admission/…`: the controller, which always sends the error
    /// envelope.
    Admission,
    /// `/pods/…`: the pod server, whose own error bodies are not the
    /// envelope; only the gate's own refusals carry it.
    Pod,
}

/// A conditional-write header for a `PUT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Precondition<'a> {
    /// No condition.
    None,
    /// `If-Match: <etag>`.
    IfMatch(&'a str),
    /// `If-None-Match: *`: only create.
    CreateOnly,
}

/// The headers of a gate response the client reads.
#[derive(Debug, Clone, Default)]
pub(crate) struct Head {
    pub(crate) status: u16,
    pub(crate) content_type: Option<String>,
    pub(crate) etag: Option<String>,
    pub(crate) retry_after: Option<String>,
    /// The gate's own start-hold marker (`Stratum-Hold: start`).
    pub(crate) start_hold: bool,
    /// A pause or body budget refusal before forwarding the request.
    pub(crate) gate_busy: bool,
}

impl Head {
    /// Returns `true` for a 2xx status.
    pub(crate) fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// Returns `true` for a 3xx status, which is never followed.
    pub(crate) fn is_redirect(&self) -> bool {
        (300..400).contains(&self.status)
    }
}

/// A response whose body was read into memory, capped.
#[derive(Debug)]
pub(crate) struct Buffered {
    pub(crate) head: Head,
    pub(crate) body: Vec<u8>,
}

impl Buffered {
    /// Parses a 2xx body as `T`, or turns any other status into an error.
    pub(crate) fn into_json<T: DeserializeOwned>(
        self,
        route: Route,
    ) -> Result<(T, serde_json::Value), CliError> {
        if !self.head.is_success() {
            return Err(self.into_error(route));
        }
        let value: serde_json::Value = serde_json::from_slice(&self.body).map_err(|_| {
            CliError::Protocol(format!(
                "HTTP {} with a body that is not JSON",
                self.head.status
            ))
        })?;
        let typed = T::deserialize(&value).map_err(|err| {
            CliError::Protocol(format!(
                "HTTP {} body does not match the API contract: {}",
                self.head.status,
                sanitize(&err.to_string())
            ))
        })?;
        Ok((typed, value))
    }

    /// Turns a non-success response into an error; see [`error_from`].
    pub(crate) fn into_error(self, route: Route) -> CliError {
        error_from(&self.head, &self.body, route)
    }
}

/// Turns a non-success response into a [`CliError::Server`].
///
/// A body in the error envelope gives its code and message. On a pod route
/// any other body is the pod server's own, so the code is named after the
/// HTTP status; on an admission route a body without the envelope breaks
/// the contract and is a [`CliError::Protocol`]. Bodies that are not the
/// envelope are never echoed.
pub(crate) fn error_from(head: &Head, body: &[u8], route: Route) -> CliError {
    let retry = head
        .retry_after
        .as_deref()
        .map(|value| format!(" (retry after {})", sanitize(value)))
        .unwrap_or_default();
    if let Ok(envelope) = serde_json::from_slice::<ErrorEnvelope>(body) {
        let mut details: Vec<String> = envelope
            .error
            .errors
            .iter()
            .chain(&envelope.errors)
            .map(|entry| match &entry.path {
                Some(path) => sanitize(&format!("{path}: {}", entry.message)),
                None => sanitize(&entry.message),
            })
            .collect();
        if let Some(field) = &envelope.error.field {
            details.push(sanitize(&format!("field: {field}")));
        }
        return CliError::Server {
            status: head.status,
            code: sanitize(&envelope.error.code),
            message: format!("{}{retry}", sanitize(&envelope.error.message)),
            details,
        };
    }
    match route {
        Route::Admission => {
            CliError::Protocol(format!("HTTP {} without the error envelope", head.status))
        }
        Route::Pod => CliError::Server {
            status: head.status,
            code: code_for_status(head.status),
            message: format!("HTTP {} from the pod server{retry}", head.status),
            details: Vec::new(),
        },
    }
}

/// The gate's refusal code for a suspended requester or owner.
pub(crate) const SUSPENDED: &str = ErrorCode::SUSPENDED.as_str();

/// Returns the `error.code` of a body in the error envelope, or `None` for
/// any other body.
pub(crate) fn envelope_code(body: &[u8]) -> Option<String> {
    serde_json::from_slice::<ErrorEnvelope>(body)
        .ok()
        .map(|envelope| envelope.error.code)
}

/// Names a bare HTTP status with the error code the contract uses for it.
fn code_for_status(status: u16) -> String {
    match status {
        400 => "bad_request",
        401 => "unauthorized",
        403 => "forbidden",
        404 => "not_found",
        405 => "method_not_allowed",
        408 => "request_timeout",
        409 => "conflict",
        412 => "precondition_failed",
        413 => "payload_too_large",
        415 => "unsupported_media_type",
        421 => "misdirected_request",
        429 => "too_many_requests",
        500 => "internal",
        502 => "bad_gateway",
        504 => "gateway_timeout",
        507 => "insufficient_storage",
        other => return format!("http_{other}"),
    }
    .to_owned()
}

/// What a streamed body came to.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Streamed {
    pub(crate) size: u64,
    pub(crate) sha256: Sha256Digest,
}

/// A request to send through the gate.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Request<'a> {
    pub(crate) method: &'a str,
    pub(crate) path: &'a str,
    pub(crate) accept: &'a str,
    /// The body and its content type.
    pub(crate) body: Option<(&'a [u8], &'a str)>,
    pub(crate) precondition: Precondition<'a>,
}

impl<'a> Request<'a> {
    /// A request without a body.
    pub(crate) fn new(method: &'a str, path: &'a str, accept: &'a str) -> Self {
        Self {
            method,
            path,
            accept,
            body: None,
            precondition: Precondition::None,
        }
    }

    /// Adds a body.
    pub(crate) fn with_body(mut self, body: &'a [u8], content_type: &'a str) -> Self {
        self.body = Some((body, content_type));
        self
    }

    /// Adds a precondition.
    pub(crate) fn with_precondition(mut self, precondition: Precondition<'a>) -> Self {
        self.precondition = precondition;
        self
    }
}

/// A client bound to one [`GateTarget`].
///
/// As for the loopback API client: proxies, redirects and compression are
/// off, so a signed request goes only to the address it was meant for and a
/// `3xx` is returned to the caller, never followed. `Host` and the signed
/// URL name the canonical origin. Bodies are always sent from memory, so
/// every request carries `Content-Length` and never `Transfer-Encoding`,
/// which the gate refuses.
///
/// On the loopback transport the URL handed to ureq names the connect
/// address literal (never resolved) and ureq has no TLS at all. On the TLS
/// transport the URL is the canonical one, the host is resolved, and the
/// agent's connector chain ends in [`tls::Connector`], which refuses
/// anything that is not `https`: such an agent cannot send clear text.
#[derive(Debug)]
pub(crate) struct GateClient {
    target: GateTarget,
    agent: ureq::Agent,
    busy: Option<BusyRetries>,
}

/// How a client retries a request the gate refused as busy.
#[derive(Debug, Clone, Copy)]
struct BusyRetries {
    attempts: u32,
    output: Output,
}

/// How many times a request refused with 503 and `Retry-After` is sent again.
pub(crate) const BUSY_RETRIES: u32 = 3;

/// How many times a signed pod request refused with 429 and `Retry-After` is
/// sent again with a fresh signature and nonce (E3b.11a).
pub(crate) const RATE_LIMIT_RETRIES: u32 = 5;

/// The longest `stratum attach` waits in all for a node that has only just
/// started (503 `busy` with `Retry-After` from the session routes): a request
/// dated a minute ahead and a client clock a minute slow, with room to spare.
/// The node's own wait is at most about two minutes.
///
/// This equals the controller's `CEILING_FAR_AHEAD_SECS` on purpose (the two
/// crates cannot share the constant): a `Retry-After` above it is the
/// controller's far-ahead ceiling, which is not waited for. Change one and
/// change the other.
const NODE_START_BUDGET: Duration = Duration::from_secs(180);

/// The longest wait honoured from a `Retry-After`.
const MAX_RETRY_DELAY: Duration = Duration::from_secs(30);

/// The longest a write waits in all for a gate that has only just started
/// (503 with `Retry-After` on a pod mutation), across its retries.
const START_HOLD_BUDGET: Duration = Duration::from_secs(10);

/// The most times such a write is sent again.
const START_HOLD_RETRIES: u32 = 5;

/// The wait used when `Retry-After` is an HTTP date rather than seconds.
const DATE_RETRY_DELAY: Duration = Duration::from_secs(5);

/// How long a pod mutation that the gate refused with 503 and `Retry-After`
/// waits before it is signed afresh and sent again, or `None` when it must
/// give up: the answer is not such a refusal, `retries` have been used, or
/// the next wait would take the total past [`START_HOLD_BUDGET`].
///
/// The gate answers so for the first seconds after it starts (it cannot yet
/// tell a fresh event from one it spent before it restarted). Only the busy
/// retry path handles a pause. Records the wait in `waited` and `retries`.
fn hold_delay(
    request: &Request<'_>,
    head: &Head,
    waited: &mut Duration,
    retries: &mut u32,
) -> Option<Duration> {
    let mutation = matches!(request.method, "PUT" | "DELETE");
    if !mutation || head.status != 503 || !request.path.starts_with("/pods/") {
        return None;
    }
    // Only the gate's own start-hold refusal, marked `Stratum-Hold: start`:
    // a pod server's 503, relayed, may follow a write that was applied, and
    // sending that again would turn a success into a 404 or a 412. The gate
    // drops that field from a pod server's answer, so it cannot be forged.
    if !head.start_hold {
        return None;
    }
    if *retries >= START_HOLD_RETRIES {
        return None;
    }
    let delay = Duration::from_secs(head.retry_after.as_deref()?.trim().parse::<u64>().ok()?);
    if waited.saturating_add(delay) > START_HOLD_BUDGET {
        return None;
    }
    *waited += delay;
    *retries += 1;
    Some(delay)
}

/// How long to wait when the answer is the controller's 503 `busy` with a
/// `Retry-After` in seconds (a node that has only just started), at least one
/// second and at most [`MAX_RETRY_DELAY`]; `None` for any other answer or when
/// the declared `Retry-After` already exceeds [`NODE_START_BUDGET`] (for
/// example a session ceiling far ahead of the clock, #105).
fn node_start_delay(head: &Head, body: &[u8]) -> Option<Duration> {
    if head.status != 503 {
        return None;
    }
    let busy = serde_json::from_slice::<ErrorEnvelope>(body)
        .is_ok_and(|envelope| envelope.error.code == "busy");
    if !busy {
        return None;
    }
    let seconds = head.retry_after.as_deref()?.trim().parse::<u64>().ok()?;
    let requested = Duration::from_secs(seconds.max(1));
    if requested > NODE_START_BUDGET {
        return None;
    }
    Some(requested.min(MAX_RETRY_DELAY))
}

impl GateClient {
    /// Builds a client for `target`.
    ///
    /// # Errors
    ///
    /// On a TLS target, the errors of building its TLS configuration (a
    /// root file that changed since the target was built).
    pub(crate) fn new(target: GateTarget) -> Result<Self, CliError> {
        let over_tls = matches!(target.transport(), GateTransport::Tls(_));
        let config = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .https_only(over_tls)
            .user_agent(USER_AGENT)
            .accept(ureq::config::AutoHeaderValue::None)
            .accept_encoding(ureq::config::AutoHeaderValue::None)
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_recv_response(Some(RESPONSE_TIMEOUT))
            .timeout_send_body(Some(BODY_TIMEOUT))
            .timeout_recv_body(Some(BODY_TIMEOUT))
            .max_idle_connections(0)
            .build();
        let agent = match target.transport() {
            GateTransport::Loopback(_) => ureq::Agent::new_with_config(config),
            GateTransport::Tls(options) => ureq::Agent::with_parts(
                config,
                ().chain(TcpConnector::default())
                    .chain(tls::Connector::new(options)?),
                DefaultResolver::default(),
            ),
        };
        Ok(Self {
            target,
            agent,
            busy: None,
        })
    }

    /// Makes [`fetch`](Self::fetch) and [`stream`](Self::stream) send a
    /// request again, at most [`BUSY_RETRIES`] times, when the gate refuses
    /// it with 503 and a `Retry-After`: such a refusal has not spent the
    /// event, but every retry is signed afresh all the same. Each wait is
    /// noted through `output`. For pod writes the gate must also mark
    /// the response as a start hold or a busy refusal.
    pub(crate) fn with_busy_retries(mut self, output: Output) -> Self {
        self.busy = Some(BusyRetries {
            attempts: BUSY_RETRIES,
            output,
        });
        self
    }

    /// Returns how long to wait before retrying after `head`, or `None`
    /// when the response is final. Notes the wait when `busy` output is set.
    ///
    /// Signed pod requests refused with 429 retry after `Retry-After` up to
    /// [`RATE_LIMIT_RETRIES`] (5) times with a fresh nonce (E3b.11a).
    /// Requests with busy retries enabled also retry 503 with `Retry-After`
    /// up to [`BUSY_RETRIES`] (3) times. Pod mutations also require a
    /// gate marker confirming that the write was never forwarded.
    fn retry_delay(
        &self,
        request: &Request<'_>,
        key: Option<&NostrSecretKey>,
        head: &Head,
        busy_attempt: &mut u32,
        rate_attempt: &mut u32,
        hold: &mut (u32, Duration),
    ) -> Result<Option<Duration>, CliError> {
        if key.is_some() && head.status == 429 && request.path.starts_with("/pods/") {
            if *rate_attempt >= RATE_LIMIT_RETRIES {
                return Ok(None);
            }
            let Some(value) = head.retry_after.as_deref() else {
                return Ok(None);
            };
            let delay = value
                .trim()
                .parse::<u64>()
                .map_or(DATE_RETRY_DELAY, Duration::from_secs)
                .min(MAX_RETRY_DELAY);
            *rate_attempt += 1;
            if let Some(busy) = self.busy {
                busy.output.note(&format!(
                    "rate limited by the gate (429); retrying in {} s, signed afresh (retry {} of {})",
                    delay.as_secs(),
                    *rate_attempt,
                    RATE_LIMIT_RETRIES
                ))?;
            }
            return Ok(Some(delay));
        }
        let Some(busy) = self.busy else {
            // No busy retries asked for: a signed pod write still waits out a
            // gate that has only just started, within a small budget, and is
            // signed afresh each time.
            if key.is_none() {
                return Ok(None);
            }
            return Ok(hold_delay(request, head, &mut hold.1, &mut hold.0));
        };
        if head.status != 503 || *busy_attempt >= busy.attempts {
            return Ok(None);
        }
        // A pod may have applied a write before replying 503 (#76). Only
        // the gate can send these markers, both stripped from upstream replies.
        if matches!(request.method, "PUT" | "DELETE")
            && request.path.starts_with("/pods/")
            && !head.start_hold
            && !head.gate_busy
        {
            return Ok(None);
        }
        let Some(value) = head.retry_after.as_deref() else {
            return Ok(None);
        };
        let delay = value
            .trim()
            .parse::<u64>()
            .map_or(DATE_RETRY_DELAY, Duration::from_secs)
            .min(MAX_RETRY_DELAY);
        *busy_attempt += 1;
        busy.output.note(&format!(
            "the gate is busy (503); retrying in {} s, signed afresh (retry {} of {})",
            delay.as_secs(),
            *busy_attempt,
            busy.attempts
        ))?;
        Ok(Some(delay))
    }

    /// Returns the target.
    pub(crate) fn target(&self) -> &GateTarget {
        &self.target
    }

    /// Returns the canonical URL of `path`.
    pub(crate) fn url(&self, path: &str) -> String {
        self.target.origin().url(path)
    }

    /// Signs `request` with `key`, with a fresh nonce, fresh randomness and
    /// the current time, and returns the `Authorization` value. The value is registered
    /// for redaction, so it never reaches the terminal.
    pub(crate) fn sign(
        &self,
        key: &NostrSecretKey,
        request: &Request<'_>,
    ) -> Result<String, CliError> {
        let url = self.url(request.path);
        let authorization = client::sign(
            key,
            request.method,
            &url,
            request.body.map(|(bytes, _)| bytes),
        )?;
        redact::register_text_secret(&authorization);
        Ok(authorization)
    }

    /// Sends `request`, signed by `key` when given, and reads the body into
    /// memory, at most `limit` bytes. With busy retries enabled, a 503 with
    /// `Retry-After` is retried with a fresh signature.
    pub(crate) fn fetch(
        &self,
        request: &Request<'_>,
        key: Option<&NostrSecretKey>,
        limit: u64,
    ) -> Result<Buffered, CliError> {
        let mut busy_attempt = 0;
        let mut rate_attempt = 0;
        let mut hold = (0, Duration::ZERO);
        loop {
            let authorization = match key {
                Some(key) => Some(self.sign(key, request)?),
                None => None,
            };
            let response = self.fetch_with(request, authorization.as_deref(), limit)?;
            match self.retry_delay(
                request,
                key,
                &response.head,
                &mut busy_attempt,
                &mut rate_attempt,
                &mut hold,
            )? {
                Some(delay) => {
                    thread::sleep(delay);
                }
                None => return Ok(response),
            }
        }
    }

    /// Sends `request` once, signed by `key` when given: no retry of any
    /// kind (not a 429, not a 503, not a node that has only just started),
    /// so the caller knows how long ago it last looked at the world.
    pub(crate) fn fetch_once(
        &self,
        request: &Request<'_>,
        key: Option<&NostrSecretKey>,
        limit: u64,
    ) -> Result<Buffered, CliError> {
        let authorization = match key {
            Some(key) => Some(self.sign(key, request)?),
            None => None,
        };
        self.fetch_with(request, authorization.as_deref(), limit)
    }

    /// As [`fetch`](Self::fetch), and while the node answers 503 `busy` with
    /// a `Retry-After` (a controller that has only just started refuses
    /// session requests until their signed time is past what it accepted
    /// before), waits and signs afresh, up to [`NODE_START_BUDGET`] in all.
    /// The first wait is noted once on standard error through `output`.
    ///
    /// The wait has its own budget: the retries of [`fetch`](Self::fetch)
    /// for the gate's own 429 and 503 answers are counted inside each call
    /// and cannot use it up.
    ///
    /// # Errors
    ///
    /// As [`fetch`](Self::fetch).
    pub(crate) fn fetch_when_node_starts(
        &self,
        request: &Request<'_>,
        key: &NostrSecretKey,
        limit: u64,
        output: Output,
    ) -> Result<Buffered, CliError> {
        let mut waited = Duration::ZERO;
        let mut noted = false;
        loop {
            let response = self.fetch(request, Some(key), limit)?;
            let Some(delay) = node_start_delay(&response.head, &response.body) else {
                return Ok(response);
            };
            if waited.saturating_add(delay) > NODE_START_BUDGET {
                return Ok(response);
            }
            if !noted {
                output.note("the node has only just started; waiting for it, then trying again")?;
                noted = true;
            }
            waited += delay;
            thread::sleep(delay);
        }
    }

    /// Sends `request` with exactly the given `Authorization` value and
    /// reads the body into memory; used to resend an identical request.
    pub(crate) fn fetch_with(
        &self,
        request: &Request<'_>,
        authorization: Option<&str>,
        limit: u64,
    ) -> Result<Buffered, CliError> {
        let url = self.url(request.path);
        let mut response = self.send(request, authorization)?;
        let head = head_of(&response);
        let mut body = Vec::new();
        copy_capped(&mut response, &url, &mut body, limit)?;
        Ok(Buffered { head, body })
    }

    /// Sends `request` signed by `key`. A 2xx body is streamed into `sink`,
    /// at most `limit` bytes, and hashed on the way; any other body is read
    /// into memory (capped) for the error report. With busy retries
    /// enabled, a 503 with `Retry-After` is retried with a fresh signature;
    /// nothing reaches `sink` until a 2xx arrives.
    pub(crate) fn stream(
        &self,
        request: &Request<'_>,
        key: &NostrSecretKey,
        sink: &mut dyn Write,
        limit: u64,
    ) -> Result<(Head, Result<Streamed, Vec<u8>>), CliError> {
        let url = self.url(request.path);
        let mut busy_attempt = 0;
        let mut rate_attempt = 0;
        let mut hold = (0, Duration::ZERO);
        loop {
            let authorization = self.sign(key, request)?;
            let mut response = self.send(request, Some(&authorization))?;
            let head = head_of(&response);
            if head.is_success() {
                let streamed = copy_capped(&mut response, &url, sink, limit)?;
                return Ok((head, Ok(streamed)));
            }
            let mut body = Vec::new();
            copy_capped(&mut response, &url, &mut body, MAX_RESPONSE_BYTES)?;
            match self.retry_delay(
                request,
                Some(key),
                &head,
                &mut busy_attempt,
                &mut rate_attempt,
                &mut hold,
            )? {
                Some(delay) => {
                    thread::sleep(delay);
                }
                None => return Ok((head, Err(body))),
            }
        }
    }

    /// Builds and sends one request.
    fn send(
        &self,
        request: &Request<'_>,
        authorization: Option<&str>,
    ) -> Result<ureq::http::Response<ureq::Body>, CliError> {
        let url = self.url(request.path);
        let connect = match self.target.transport() {
            GateTransport::Loopback(address) => format!(
                "http://{}:{}{}",
                address.connect_host(),
                address.port(),
                request.path
            ),
            GateTransport::Tls(_) => url.clone(),
        };
        let builder = ureq::http::Request::builder()
            .method(request.method)
            .uri(&connect)
            .header("Host", self.target.origin().authority())
            .header("Accept", request.accept);
        let builder = match authorization {
            Some(value) => builder.header("Authorization", value),
            None => builder,
        };
        let builder = match request.precondition {
            Precondition::None => builder,
            Precondition::IfMatch(etag) => builder.header("If-Match", etag),
            Precondition::CreateOnly => builder.header("If-None-Match", "*"),
        };
        let result = if let Some((bytes, content_type)) = request.body {
            let built = builder
                .header("Content-Type", content_type)
                .body(bytes)
                .map_err(|err| CliError::Local(format!("building the request failed: {err}")))?;
            self.agent.run(built)
        } else {
            let built = builder
                .body(())
                .map_err(|err| CliError::Local(format!("building the request failed: {err}")))?;
            self.agent.run(built)
        };
        result.map_err(|err| match (&err, request.body) {
            (ureq::Error::Io(io), Some(_)) if closed_mid_body(io.kind()) => CliError::Unreachable {
                url: url.clone(),
                message: format!("{}; {CLOSED_MID_BODY_HINT}", io.kind()),
            },
            _ => transport_error(&url, &err),
        })
    }
}

/// What the client adds when the connection closes while a body is being
/// sent. The gate decides a body's size from `Content-Length` and answers
/// 413 without reading it; a large body is then still being written when
/// the gate closes, and the reset can destroy the 413 before it is read.
const CLOSED_MID_BODY_HINT: &str = "the connection was closed while the body was being sent: \
     the gate refuses a body larger than the node allows without reading it \
     (limits.max_pod_body_bytes, 16 MiB unless the administrator changed it), \
     so the file is probably too large";

/// Whether an I/O failure means the peer closed while the client wrote.
fn closed_mid_body(kind: io::ErrorKind) -> bool {
    matches!(
        kind,
        io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
    )
}

/// Reads the headers the client uses.
fn head_of(response: &ureq::http::Response<ureq::Body>) -> Head {
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    Head {
        status: response.status().as_u16(),
        content_type: header("content-type"),
        etag: header("etag"),
        retry_after: header("retry-after"),
        gate_busy: header("stratum-busy").is_some_and(|v| v.eq_ignore_ascii_case("gate")),
        start_hold: header("stratum-hold").is_some_and(|v| v.eq_ignore_ascii_case("start")),
    }
}

/// Copies the body into `sink`, refusing more than `limit` bytes, and
/// returns its size and SHA-256.
fn copy_capped(
    response: &mut ureq::http::Response<ureq::Body>,
    url: &str,
    sink: &mut dyn Write,
    limit: u64,
) -> Result<Streamed, CliError> {
    let mut reader = response.body_mut().with_config().limit(u64::MAX).reader();
    let mut hasher = Sha256::new();
    let mut size: u64 = 0;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(body_error(url, &err, limit)),
        };
        size = size.saturating_add(u64::try_from(read).unwrap_or(u64::MAX));
        if size > limit {
            return Err(CliError::Protocol(format!(
                "response body is larger than {limit} bytes"
            )));
        }
        let chunk = &buffer[..read];
        hasher.update(chunk);
        sink.write_all(chunk)
            .map_err(|err| CliError::Local(format!("writing the response body failed: {err}")))?;
    }
    let digest: [u8; 32] = hasher.finalize().into();
    Ok(Streamed {
        size,
        sha256: Sha256Digest::from_bytes(digest),
    })
}

/// Maps a failure while reading a body.
fn body_error(url: &str, err: &io::Error, limit: u64) -> CliError {
    let text = err.to_string();
    if text.contains("limit") {
        return CliError::Protocol(format!("response body is larger than {limit} bytes"));
    }
    CliError::Unreachable {
        url: url.to_owned(),
        message: format!("reading the response failed: {}", err.kind()),
    }
}

/// Maps a transport failure; nothing but the URL and the error kind is kept.
fn transport_error(url: &str, err: &ureq::Error) -> CliError {
    let message = match err {
        ureq::Error::Timeout(_) => "timed out".to_owned(),
        ureq::Error::ConnectionFailed => "connection failed".to_owned(),
        ureq::Error::HostNotFound => "host not found".to_owned(),
        ureq::Error::Io(io) => tls::failure_of(io).unwrap_or_else(|| io.kind().to_string()),
        ureq::Error::Protocol(_) => "the connection closed without a valid response".to_owned(),
        other => return CliError::Protocol(sanitize(&other.to_string())),
    };
    CliError::Unreachable {
        url: url.to_owned(),
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_peer_close_counts_as_closed_mid_body() {
        assert!(closed_mid_body(io::ErrorKind::BrokenPipe));
        assert!(closed_mid_body(io::ErrorKind::ConnectionReset));
        assert!(!closed_mid_body(io::ErrorKind::TimedOut));
        assert!(!closed_mid_body(io::ErrorKind::ConnectionRefused));
        assert!(CLOSED_MID_BODY_HINT.contains("limits.max_pod_body_bytes"));
    }

    #[test]
    fn a_write_waits_out_a_started_gate_within_the_budget_and_then_gives_up() {
        let put = Request::new("PUT", "/pods/abc/x", ANY);
        let busy = |after: &str| Head {
            status: 503,
            retry_after: Some(after.to_owned()),
            start_hold: true,
            ..Head::default()
        };
        let mut waited = Duration::ZERO;
        let mut retries = 0;
        // 6 s, then 4 s: the budget of 10 s is used exactly.
        assert_eq!(
            hold_delay(&put, &busy("6"), &mut waited, &mut retries),
            Some(Duration::from_secs(6))
        );
        assert_eq!(
            hold_delay(&put, &busy("4"), &mut waited, &mut retries),
            Some(Duration::from_secs(4))
        );
        // One more second would pass it.
        assert_eq!(
            hold_delay(&put, &busy("1"), &mut waited, &mut retries),
            None
        );
        // Reads, other statuses and an answer with no Retry-After are final.
        let (mut w, mut r) = (Duration::ZERO, 0);
        let get = Request::new("GET", "/pods/abc/x", ANY);
        assert_eq!(hold_delay(&get, &busy("1"), &mut w, &mut r), None);
        let bad = Head {
            status: 403,
            retry_after: Some("1".to_owned()),
            ..Head::default()
        };
        assert_eq!(hold_delay(&put, &bad, &mut w, &mut r), None);
        assert_eq!(
            hold_delay(
                &put,
                &Head {
                    status: 503,
                    ..Head::default()
                },
                &mut w,
                &mut r
            ),
            None
        );
        // Immediate retries are bounded by count as well.
        for _ in 0..START_HOLD_RETRIES {
            assert!(hold_delay(&put, &busy("0"), &mut w, &mut r).is_some());
        }
        assert_eq!(hold_delay(&put, &busy("0"), &mut w, &mut r), None);
        // A 503 with Retry-After but without the gate's marker (a pod
        // server's, relayed, perhaps after the write was applied) is final.
        let (mut w, mut r) = (Duration::ZERO, 0);
        let unmarked = Head {
            start_hold: false,
            ..busy("1")
        };
        assert_eq!(hold_delay(&put, &unmarked, &mut w, &mut r), None);
        assert_eq!((w, r), (Duration::ZERO, 0));
    }

    #[test]
    fn bare_statuses_are_named_on_pod_routes_only() {
        let head = Head {
            status: 412,
            ..Head::default()
        };
        let err = error_from(&head, b"precondition failed", Route::Pod);
        assert_eq!(err.code(), "precondition_failed");
        let err = error_from(&head, b"precondition failed", Route::Admission);
        assert_eq!(err.code(), "protocol");
        let head = Head {
            status: 503,
            retry_after: Some("5".to_owned()),
            ..Head::default()
        };
        let err = error_from(
            &head,
            br#"{"error":{"code":"gate_unavailable","message":"paused"}}"#,
            Route::Pod,
        );
        assert_eq!(err.code(), "gate_unavailable");
        assert_eq!(err.to_string(), "gate_unavailable: paused (retry after 5)");
    }

    #[test]
    fn node_start_delay_stops_when_retry_after_exceeds_budget() {
        let body = br#"{"error":{"code":"busy","message":"session ceiling ahead of clock"}}"#;
        let short = Head {
            status: 503,
            retry_after: Some("5".to_owned()),
            ..Head::default()
        };
        assert_eq!(node_start_delay(&short, body), Some(Duration::from_secs(5)));

        let far_ahead = Head {
            status: 503,
            retry_after: Some((NODE_START_BUDGET.as_secs() + 1).to_string()),
            ..Head::default()
        };
        assert_eq!(node_start_delay(&far_ahead, body), None);
    }
}
