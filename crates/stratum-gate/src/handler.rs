//! One connection: read a request under the grammar, take the decisions in
//! the contract's order, build the upstream request from the parsed form,
//! relay the answer, log one line.

use std::sync::Arc;

use serde::Serialize;
use stratum_node_core::{DidNostr, MemberState, PodPath, RequestTarget, UnverifiedRequest};
use tokio::net::TcpStream;
use tokio::time::Instant;

use crate::directory::{Directory, WriteRefusal};
use crate::http::{
    parse_request_head, Conn, ConnectionEnd, HeadError, RequestHead, MAX_HEAD_BYTES,
};
use crate::log::{Entry, RouteClass};
use crate::replay::{ReserveError, REPLAY_RETENTION_SECS};
use crate::upstream::{exchange, relay, Outgoing, Target, UpstreamError};
use crate::{len_u64, Shared};

/// Largest request body on an admission route: 64 KiB.
pub const MAX_ADMISSION_BODY_BYTES: u64 = 64 * 1024;

/// `Retry-After`, in seconds, sent with 503 while writes are paused.
pub const PAUSED_RETRY_AFTER_SECS: u64 = 10;

/// `Retry-After`, in seconds, sent with 503 when a body does not fit in the
/// body budget now.
pub const BUDGET_RETRY_AFTER_SECS: u64 = 1;

/// How long a closing connection keeps reading what the caller still sends,
/// so the kernel does not reset it before the response is read.
const CLOSE_LINGER: std::time::Duration = std::time::Duration::from_millis(500);

const ADMISSION_PREFIX: &str = "/api/v1/admission/";

/// Header fields forwarded to the pod server besides `Authorization`, with
/// the spelling the gate writes them in.
const POD_FORWARDED: [(&str, &str); 6] = [
    ("content-type", "Content-Type"),
    ("content-length", "Content-Length"),
    ("accept", "Accept"),
    ("if-match", "If-Match"),
    ("if-none-match", "If-None-Match"),
    ("range", "Range"),
];

/// Which upstream an exchange went to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    /// The pod server: a failed connection is 502.
    Pod,
    /// The controller's tenant socket: a failed connection is 503.
    Controller,
}

/// A response the gate produces itself, in the Step 1 error shape.
#[derive(Debug)]
struct Refusal {
    status: u16,
    code: &'static str,
    message: &'static str,
    decision: &'static str,
    headers: Vec<(&'static str, String)>,
}

impl Refusal {
    fn new(status: u16, code: &'static str, message: &'static str, decision: &'static str) -> Self {
        Self {
            status,
            code,
            message,
            decision,
            headers: Vec::new(),
        }
    }

    fn with_header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }

    fn bad_request(message: &'static str, decision: &'static str) -> Self {
        Self::new(400, "bad_request", message, decision)
    }

    fn not_found(decision: &'static str) -> Self {
        Self::new(404, "not_found", "no such route", decision)
    }

    fn unauthorized(message: &'static str, decision: &'static str) -> Self {
        Self::new(401, "unauthorized", message, decision).with_header("WWW-Authenticate", "Nostr")
    }

    fn unavailable(message: &'static str, decision: &'static str) -> Self {
        Self::new(503, "gate_unavailable", message, decision)
    }

    /// The directory lease has run out: decision 3, and the same answer
    /// when the lease is tested again once the body is in.
    fn lease_expired() -> Self {
        Self::unavailable("member directory lease has run out", "lease_expired")
    }

    fn method_not_allowed(allow: &'static str) -> Self {
        Self::new(
            405,
            "method_not_allowed",
            "method not allowed on this route",
            "method_not_allowed",
        )
        .with_header("Allow", allow)
    }

    fn write_refusal(refusal: WriteRefusal) -> Self {
        match refusal {
            WriteRefusal::Paused => Self::unavailable("pod writes are paused", "writes_paused")
                .with_header("Retry-After", PAUSED_RETRY_AFTER_SECS.to_string()),
            WriteRefusal::LowSpace => Self::new(
                507,
                "insufficient_storage",
                "the pod volume is low on space",
                "low_space",
            ),
            WriteRefusal::NoDirectory => Self::unavailable("no member directory", "no_directory"),
            WriteRefusal::LeaseExpired => Self::lease_expired(),
        }
    }

    fn upstream(err: UpstreamError, side: Side) -> Self {
        match err {
            UpstreamError::Connect if side == Side::Controller => {
                Self::unavailable("the controller is unavailable", "controller_unavailable")
            }
            UpstreamError::Timeout => Self::new(
                504,
                "gateway_timeout",
                "upstream did not answer in time",
                "upstream_timeout",
            ),
            UpstreamError::Connect | UpstreamError::Protocol | UpstreamError::Io => Self::new(
                502,
                "bad_gateway",
                "upstream did not answer",
                "upstream_error",
            ),
        }
    }

    fn encode(&self) -> Vec<u8> {
        #[derive(Serialize)]
        struct Inner<'a> {
            code: &'a str,
            message: &'a str,
        }
        #[derive(Serialize)]
        struct Envelope<'a> {
            error: Inner<'a>,
        }
        let body = serde_json::to_vec(&Envelope {
            error: Inner {
                code: self.code,
                message: self.message,
            },
        })
        .unwrap_or_default();
        let mut out = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
            self.status,
            crate::http::reason(self.status),
            body.len()
        )
        .into_bytes();
        for (name, value) in &self.headers {
            out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
        }
        out.extend_from_slice(b"Connection: close\r\n\r\n");
        out.extend_from_slice(&body);
        out
    }
}

/// Serves one accepted connection until it closes.
pub(crate) async fn serve_connection(shared: Arc<Shared>, stream: TcpStream) {
    let _ = stream.set_nodelay(true);
    let mut conn = Conn::new(stream);
    loop {
        let deadline = Instant::now() + shared.timeouts.head;
        let raw = match conn.read_head(MAX_HEAD_BYTES, deadline).await {
            Ok(raw) => raw,
            Err(HeadError::Grammar(err)) => {
                let mut entry = Entry::new(shared.clock.now().as_secs());
                let refusal = Refusal::bad_request(grammar_message(err), "grammar");
                finish(&shared, &mut conn, &mut entry, &refusal).await;
                break;
            }
            Err(HeadError::Closed | HeadError::TimedOut | HeadError::Io) => break,
        };
        let mut entry = Entry::new(shared.clock.now().as_secs());
        entry.bytes_in = len_u64(raw.len()) + 4;
        let flow = match parse_request_head(&raw) {
            Err(err) => {
                let refusal = Refusal::bad_request(grammar_message(err), "grammar");
                finish(&shared, &mut conn, &mut entry, &refusal).await;
                ConnectionEnd::Close
            }
            Ok(head) => {
                entry.method = Some(head.method.clone());
                match handle(&shared, &mut conn, &head, &mut entry).await {
                    Ok(flow) => {
                        shared.log.write(&entry);
                        flow
                    }
                    Err(Stop::Refuse(refusal)) => {
                        finish(&shared, &mut conn, &mut entry, &refusal).await;
                        ConnectionEnd::Close
                    }
                    Err(Stop::BodyStalled) => {
                        entry.decision = "body_stalled";
                        shared.log.write(&entry);
                        ConnectionEnd::Close
                    }
                }
            }
        };
        if flow == ConnectionEnd::Close {
            break;
        }
    }
    conn.shutdown(CLOSE_LINGER).await;
}

fn grammar_message(err: crate::http::GrammarError) -> &'static str {
    use crate::http::GrammarError as G;
    match err {
        G::HeadTooLarge => "request head is larger than 16 KiB",
        G::BareLineFeed => "line endings must be CRLF",
        G::RequestLine => "malformed request line",
        G::Version => "only HTTP/1.1 is served",
        G::TargetForm => "request target must be in origin form",
        G::HeaderField => "malformed header field",
        G::Folded => "folded header lines are not accepted",
        G::Duplicate => "duplicate header field",
        G::TransferEncoding => "transfer-encoding is not accepted",
        G::Connection => "connection may name only keep-alive or close",
        G::UpgradeOrExpect => "upgrade and expect are not accepted",
        G::MissingHost => "host is required",
        G::ContentLength => "malformed content-length",
        G::PutWithoutLength => "put requires content-length",
        G::UnexpectedBody => "this method takes no body",
        G::Query => "query string holds a character that is not accepted",
    }
}

/// Writes a refusal, logs it, and leaves the connection to be closed. The
/// write has the same stall deadline as a relayed response.
async fn finish(shared: &Shared, conn: &mut Conn<TcpStream>, entry: &mut Entry, refusal: &Refusal) {
    let bytes = refusal.encode();
    entry.decision = refusal.decision;
    if conn
        .write_all_within(&bytes, shared.timeouts.body)
        .await
        .is_ok()
    {
        entry.status = Some(refusal.status);
        entry.bytes_out = len_u64(bytes.len());
    }
    shared.log.write(entry);
}

/// Why a request ended without being relayed.
#[derive(Debug)]
enum Stop {
    /// The gate answers with its own error response.
    Refuse(Refusal),
    /// The body was cut short (or, on an admission route, stalled): the
    /// connection is closed with no response.
    BodyStalled,
}

impl From<Refusal> for Stop {
    fn from(refusal: Refusal) -> Self {
        Self::Refuse(refusal)
    }
}

/// The route a path names (decision 1, after the grammar).
enum Route {
    Pod(PodPath),
    Admission(String),
}

fn classify(path: &str, entry: &mut Entry) -> Result<Route, Refusal> {
    if let Some(name) = path.strip_prefix(ADMISSION_PREFIX) {
        entry.route = RouteClass::Admission;
        let valid = !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        return if valid {
            Ok(Route::Admission(name.to_owned()))
        } else {
            Err(Refusal::not_found("not_found"))
        };
    }
    match PodPath::parse(path) {
        Ok(pod) => {
            entry.route = RouteClass::Pod;
            entry.owner = Some(pod.owner().to_hex());
            Ok(Route::Pod(pod))
        }
        Err(err) if err.is_not_a_pod_path() => {
            entry.route = RouteClass::Other;
            Err(Refusal::not_found("not_found"))
        }
        Err(_) => {
            entry.route = RouteClass::Pod;
            Err(Refusal::bad_request(
                "path holds a character, segment or form that is not accepted",
                "path_shape",
            ))
        }
    }
}

/// Decision 2: `Host` must name the canonical authority and `Origin`, when
/// present, the canonical origin.
fn check_host_origin(head: &RequestHead, directory: &Directory) -> Result<(), Refusal> {
    let host_ok = head
        .get("host")
        .is_some_and(|h| h.eq_ignore_ascii_case(&directory.origin.authority));
    if !host_ok {
        return Err(Refusal::new(
            421,
            "misdirected_request",
            "host is not this node's canonical name",
            "misdirected",
        ));
    }
    if head
        .get("origin")
        .is_some_and(|o| o != directory.origin.origin)
    {
        return Err(Refusal::new(
            403,
            "forbidden",
            "origin is not this node's canonical origin",
            "origin_refused",
        ));
    }
    Ok(())
}

async fn handle(
    shared: &Arc<Shared>,
    conn: &mut Conn<TcpStream>,
    head: &RequestHead,
    entry: &mut Entry,
) -> Result<ConnectionEnd, Stop> {
    let route = classify(head.path(), entry)?;
    // Without a directory the canonical origin is unknown, so decision 2
    // cannot be taken and the request is refused as decision 3 would.
    let directory = shared
        .state
        .directory()
        .ok_or_else(|| Refusal::unavailable("no member directory", "no_directory"))?;
    check_host_origin(head, &directory)?;
    match route {
        Route::Pod(path) => pod(shared, conn, head, entry, &directory, path).await,
        Route::Admission(name) => admission(shared, conn, head, entry, &directory, &name).await,
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "the decisions are kept in one function, in the contract's order"
)]
async fn pod(
    shared: &Arc<Shared>,
    conn: &mut Conn<TcpStream>,
    head: &RequestHead,
    entry: &mut Entry,
    directory: &Directory,
    path: PodPath,
) -> Result<ConnectionEnd, Stop> {
    let now = shared.clock.now();
    // 3. Lease.
    if !shared.state.lease_current(now) {
        return Err(Stop::Refuse(Refusal::lease_expired()));
    }
    // 4. Method.
    let write = match head.method.as_str() {
        "GET" | "HEAD" => false,
        "DELETE" if path.is_root_acl() => {
            return Err(Stop::Refuse(Refusal::method_not_allowed("GET, HEAD, PUT")))
        }
        "PUT" | "DELETE" => true,
        _ => {
            return Err(Stop::Refuse(Refusal::method_not_allowed(
                "GET, HEAD, PUT, DELETE",
            )))
        }
    };
    // 5. A well-formed event.
    let authorization = head
        .get("authorization")
        .ok_or_else(|| Refusal::unauthorized("a signed request is required", "unsigned"))?;
    let unverified = UnverifiedRequest::parse(authorization, &shared.policy).map_err(|_| {
        Refusal::unauthorized(
            "authorization is not a well-formed event",
            "malformed_event",
        )
    })?;
    // 6. Membership of the claimed author, before any signature work.
    let owner = path.owner();
    let author = unverified.claimed_author();
    match directory.state(&author) {
        Some(MemberState::Active) => {}
        Some(MemberState::Provisioned) if author == owner => {}
        _ => {
            return Err(Stop::Refuse(Refusal::new(
                403,
                "forbidden",
                "requester is not an active member",
                "not_member",
            )))
        }
    }
    // 7. Signature, event ID, kind, tags, URL, method and time.
    let url = format!("{}{}", directory.origin.origin, head.target);
    let checked = unverified
        .verify_without_body(&RequestTarget::new(&head.method, &url), now)
        .map_err(|_| Refusal::unauthorized("signed request is not valid", "bad_signature"))?;
    let signer: DidNostr = checked.signer();
    entry.requester = Some(signer.to_hex());
    // 8. The owner.
    if directory.state(&owner) != Some(MemberState::Active) && owner != signer {
        return Err(Stop::Refuse(Refusal::not_found("owner_not_member")));
    }
    // 9. The body: its size from Content-Length, before anything is read
    // (over the directory's limit, or over the whole budget so that it
    // could never fit, is 413); then its reservation from the body budget;
    // then the whole body. Then, with the clock read again because the body
    // may have taken minutes, the lease is tested once more and, for a
    // write, the pause and free space are tested and a permit taken, all
    // under one lock. The permit is taken only once the body is in memory,
    // so a slow upload cannot keep the gate from reporting drained. Each
    // refusal drops what was taken before it, and none spends the event.
    let length = head.content_length.unwrap_or(0);
    if length > directory.max_pod_body_bytes || length > shared.body_budget.total() {
        return Err(Stop::Refuse(too_large()));
    }
    let reservation = shared.body_budget.try_reserve(length).ok_or_else(|| {
        Refusal::unavailable("the gate is holding too many request bodies", "body_budget")
            .with_header("Retry-After", BUDGET_RETRY_AFTER_SECS.to_string())
    })?;
    let body = read_pod_body(shared, conn, length, entry).await?;
    let now = shared.clock.now();
    let permit = if write {
        Some(
            shared
                .state
                .take_permit(now)
                .map_err(Refusal::write_refusal)?,
        )
    } else {
        if !shared.state.lease_current(now) {
            return Err(Stop::Refuse(Refusal::lease_expired()));
        }
        None
    };
    // 10. The replay reservation, last, by a clock read immediately before
    // it: an event dated before this gate started, during its first
    // minute, is refused; so is one that has left the signing window while
    // its body arrived; and the cache purges by this same clock.
    let now = shared.clock.now();
    let start = shared.started_at.as_secs();
    if now.as_secs() < start.saturating_add(REPLAY_RETENTION_SECS)
        && checked.created_at().as_secs() < start
    {
        return Err(Stop::Refuse(Refusal::unauthorized(
            "event is older than this gate's start",
            "before_start",
        )));
    }
    match shared
        .replay
        .reserve(checked.event_id(), checked.created_at(), now)
    {
        Ok(()) => {}
        Err(ReserveError::Duplicate) => {
            return Err(Stop::Refuse(Refusal::unauthorized(
                "event already used",
                "replay",
            )))
        }
        Err(ReserveError::Stale) => {
            return Err(Stop::Refuse(Refusal::unauthorized(
                "signed request is no longer fresh",
                "stale",
            )))
        }
        Err(ReserveError::Full) => {
            return Err(Stop::Refuse(Refusal::unavailable(
                "replay cache is full",
                "replay_full",
            )))
        }
    }
    // 11. Build and send, once.
    let mut headers = vec![("Authorization", authorization.to_owned())];
    for (lower, spelled) in POD_FORWARDED {
        if lower == "content-length" {
            if let Some(n) = head.content_length {
                headers.push((spelled, n.to_string()));
            }
            continue;
        }
        for value in head.all(lower) {
            headers.push((spelled, value.to_owned()));
        }
    }
    let target = match head.query() {
        Some(query) => format!("{}?{query}", path.as_str()),
        None => path.as_str().to_owned(),
    };
    let request = Outgoing {
        method: head.method.clone(),
        target,
        headers,
        host: directory.origin.authority.clone(),
        body,
    };
    let upstream = Target::Tcp(shared.upstream.clone());
    let task_shared = Arc::clone(shared);
    // The exchange runs in its own task holding the permit and the budget
    // reservation, so it runs to completion whatever happens to the
    // caller's connection. Both are released when the pod server has
    // answered or the exchange has failed; the body is freed first, so the
    // budget never counts less than the memory held.
    let task = tokio::spawn(async move {
        let result = exchange(&upstream, &request, task_shared.timeouts.upstream).await;
        if result.is_err() && permit.is_some() {
            task_shared.state.mark_unanswered(task_shared.clock.now());
        }
        drop(request);
        drop(reservation);
        drop(permit);
        result
    });
    let answer = match task.await {
        Ok(result) => result.map_err(|err| Refusal::upstream(err, Side::Pod))?,
        Err(_) => {
            return Err(Stop::Refuse(Refusal::upstream(
                UpstreamError::Io,
                Side::Pod,
            )))
        }
    };
    Ok(respond(shared, conn, head, entry, answer).await)
}

async fn admission(
    shared: &Arc<Shared>,
    conn: &mut Conn<TcpStream>,
    head: &RequestHead,
    entry: &mut Entry,
    directory: &Directory,
    name: &str,
) -> Result<ConnectionEnd, Stop> {
    if !matches!(head.method.as_str(), "GET" | "HEAD" | "POST") {
        return Err(Stop::Refuse(Refusal::method_not_allowed("GET, HEAD, POST")));
    }
    if name == "redeem" {
        shared
            .limiter
            .check(shared.clock.now(), directory.admission_requests_per_minute)
            .map_err(|retry| {
                Refusal::new(
                    429,
                    "too_many_requests",
                    "too many admission requests",
                    "rate_limited",
                )
                .with_header("Retry-After", retry.to_string())
            })?;
    }
    let length = head.content_length.unwrap_or(0);
    if length > MAX_ADMISSION_BODY_BYTES {
        return Err(Stop::Refuse(Refusal::new(
            413,
            "payload_too_large",
            "request body is too large",
            "too_large",
        )));
    }
    let body = read_admission_body(shared, conn, length, entry).await?;
    let mut headers = Vec::new();
    if let Some(value) = head.get("authorization") {
        headers.push(("Authorization", value.to_owned()));
    }
    if let Some(value) = head.get("content-type") {
        headers.push(("Content-Type", value.to_owned()));
    }
    if let Some(n) = head.content_length {
        headers.push(("Content-Length", n.to_string()));
    }
    let request = Outgoing {
        method: head.method.clone(),
        target: head.target.clone(),
        headers,
        host: directory.origin.authority.clone(),
        body,
    };
    let target = Target::Unix(shared.tenant_sock.clone());
    let answer = exchange(&target, &request, shared.timeouts.upstream)
        .await
        .map_err(|err| Refusal::upstream(err, Side::Controller))?;
    Ok(respond(shared, conn, head, entry, answer).await)
}

/// Reads a pod request body under the stall timeout and the whole-body
/// deadline: either running out is 408; a body cut short closes the
/// connection with no response, there being no one left to read one.
async fn read_pod_body(
    shared: &Shared,
    conn: &mut Conn<TcpStream>,
    length: u64,
    entry: &mut Entry,
) -> Result<Vec<u8>, Stop> {
    let timed_out = || {
        Stop::Refuse(Refusal::new(
            408,
            "request_timeout",
            "request body did not arrive in time",
            "body_timeout",
        ))
    };
    let n = usize::try_from(length).map_err(|_| too_large())?;
    let body = match tokio::time::timeout(
        shared.timeouts.body_total,
        conn.read_body_exact(n, shared.timeouts.body),
    )
    .await
    {
        Err(_) => return Err(timed_out()),
        Ok(Err(err)) if err.kind() == std::io::ErrorKind::TimedOut => return Err(timed_out()),
        Ok(Err(_)) => return Err(Stop::BodyStalled),
        Ok(Ok(body)) => body,
    };
    entry.bytes_in += length;
    Ok(body)
}

fn too_large() -> Refusal {
    Refusal::new(
        413,
        "payload_too_large",
        "request body is too large",
        "too_large",
    )
}

/// Reads an admission body announced by `Content-Length`; a stalled or cut
/// body closes the connection with no response.
async fn read_admission_body(
    shared: &Shared,
    conn: &mut Conn<TcpStream>,
    length: u64,
    entry: &mut Entry,
) -> Result<Vec<u8>, Stop> {
    let n = usize::try_from(length).map_err(|_| too_large())?;
    let body = conn
        .read_body(n, shared.timeouts.body)
        .await
        .map_err(|_| Stop::BodyStalled)?;
    entry.bytes_in += length;
    Ok(body)
}

async fn respond(
    shared: &Shared,
    conn: &mut Conn<TcpStream>,
    head: &RequestHead,
    entry: &mut Entry,
    answer: crate::upstream::Answer,
) -> ConnectionEnd {
    let status = answer.head.status;
    let end = if head.close {
        ConnectionEnd::Close
    } else {
        ConnectionEnd::KeepAlive
    };
    entry.decision = "forwarded";
    entry.status = Some(status);
    // A caller that stops reading is given the body stall timeout per
    // write, as a caller that stops sending is.
    match relay(
        answer,
        conn,
        end,
        shared.timeouts.upstream,
        shared.timeouts.body,
    )
    .await
    {
        Ok(written) => {
            entry.bytes_out = written;
            end
        }
        Err((_, written)) => {
            entry.bytes_out = written;
            ConnectionEnd::Close
        }
    }
}
