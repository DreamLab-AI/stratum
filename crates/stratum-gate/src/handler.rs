//! One connection: read a request under the grammar, take the decisions in
//! the contract's order, build the upstream request from the parsed form,
//! relay the answer, log one line.

use std::fmt::Write as _;
use std::sync::Arc;

use serde::Serialize;
use stratum_node_core::{
    card_names_owner, profile_owner, profile_webid, DidNostr, ErrorCode, PodPath, RequestTarget,
    Sha256Digest, UnixTime, UnverifiedRequest, VerifyRequestError, ATTACH_TICKET_HEADER,
    PROFILE_CONTENT_TYPE, PROFILE_MAX_BYTES,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpStream, UnixStream};
use tokio::time::Instant;

use crate::directory::{
    Access, Directory, Ends, ListenerKind, ProfileRefusal, Standing, WriteRefusal,
};
use crate::http::{
    parse_request_head, parse_response_head, Conn, ConnectionEnd, HeadError, RequestHead,
    MAX_HEAD_BYTES, SESSION_STREAM_TARGET,
};
use crate::log::{Entry, RouteClass};
use crate::ratelimit::{AdmissionRoute, StewardEvent};
use crate::replay::{ReserveError, MUTATION_FUTURE_ALLOWANCE_SECS, REPLAY_RETENTION_SECS};
use crate::stream_pump::{pump_session_stream, SESSION_STREAM_STALL};
use crate::upstream::{exchange, read_limited, relay_with, Outgoing, Target, UpstreamError};
use crate::web::{self, WebSurface, WebTarget};
use crate::{len_u64, Shared, WEB_RESPONSE_DEADLINE};
use stratum_node_core::{
    parse_browser_ws_ticket, DirectoryMemberState, MemberState, BROWSER_SESSION_ORIGIN_HEADER,
};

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

/// The steward route (forum tier), matched as the whole target: a query,
/// a trailing `/` or any other path under `/api/v1/steward` is 404.
const STEWARD_TARGET: &str = "/api/v1/steward/invitations";

/// The decision `classify` logs for a malformed pod path: already a pod
/// route, so its 400 carries the CORS fields.
const PATH_SHAPE: &str = "path_shape";

/// `Access-Control-Max-Age` on a preflight answer, in seconds: 600.
///
/// A browser may skip the preflight for this long after an origin is
/// removed, but the request it then sends is judged by the directory the
/// gate holds: 403 with no `Access-Control-Allow-Origin`, so the page reads
/// nothing (FT77). The age only saves round trips; it grants nothing.
pub const PREFLIGHT_MAX_AGE_SECS: u64 = 600;

/// The response fields a listed origin's page may read
/// (`Access-Control-Expose-Headers`): the relayed fields a pod or admission
/// client needs, less `Content-Type`, which a browser exposes anyway, and
/// less what no page is ever shown.
const CORS_EXPOSED: &str = "ETag, Last-Modified, Location, Link, WAC-Allow, Allow, Accept-Patch, \
Accept-Post, Accept-Put, Content-Range, Accept-Ranges, Retry-After, WWW-Authenticate, \
MS-Author-Via, Updates-Via";

/// The request fields a preflight to a pod path may ask for, in lower
/// case: the fields the gate forwards to the pod server besides
/// `Content-Length`, which a browser never asks for. `Accept` is
/// CORS-safelisted, but a browser asks for it when its value is not, so it
/// is allowed too.
const POD_REQUEST_FIELDS: [&str; 6] = [
    "accept",
    "authorization",
    "content-type",
    "if-match",
    "if-none-match",
    "range",
];

/// [`POD_REQUEST_FIELDS`] as a preflight answer names them
/// (`Access-Control-Allow-Headers`).
const POD_ALLOWED_HEADERS: &str =
    "Accept, Authorization, Content-Type, If-Match, If-None-Match, Range";

/// The request fields a preflight to an admission route or the steward
/// route may ask for (review FT-1, L4): the gate forwards only
/// `Authorization`, `Content-Type` and `Content-Length` there, and
/// `Accept` is allowed for the reason given at [`POD_REQUEST_FIELDS`].
const CONTROLLER_REQUEST_FIELDS: [&str; 3] = ["accept", "authorization", "content-type"];

/// [`CONTROLLER_REQUEST_FIELDS`] as a preflight answer names them.
const CONTROLLER_ALLOWED_HEADERS: &str = "Accept, Authorization, Content-Type";

/// A route a listed browser origin may call (forum tier): the routes the
/// gate answers preflights for and adds CORS fields to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CorsRoute {
    /// A pod path, the unsigned profile read included.
    Pod,
    /// One of the four admission routes.
    Admission,
    /// The steward route.
    Steward,
    /// Session attach and optional voice requests, gated by
    /// `node.session_browser_origins` rather than `node.browser_origins`.
    SessionPost,
}

impl CorsRoute {
    /// The methods the route takes, as a list and as a preflight answer
    /// names them.
    fn methods(self) -> (&'static [&'static str], &'static str) {
        match self {
            Self::Pod => (&["GET", "HEAD", "PUT", "DELETE"], "GET, HEAD, PUT, DELETE"),
            Self::Admission => (&["GET", "HEAD", "POST"], "GET, HEAD, POST"),
            Self::Steward | Self::SessionPost => (&["POST"], "POST"),
        }
    }

    /// The request fields a preflight to the route may ask for, in lower
    /// case, and as a preflight answer names them.
    fn request_fields(self) -> (&'static [&'static str], &'static str) {
        match self {
            Self::Pod => (&POD_REQUEST_FIELDS, POD_ALLOWED_HEADERS),
            Self::Admission | Self::Steward | Self::SessionPost => {
                (&CONTROLLER_REQUEST_FIELDS, CONTROLLER_ALLOWED_HEADERS)
            }
        }
    }
}

/// What the CORS rules make of one request (forum tier). The default, no
/// field at all, is every request while no browser origin is listed, on
/// the proxy listener, or on a route that is not a [`CorsRoute`]: then the
/// gate answers as alpha.13 did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Cors {
    /// The answer carries `Vary: Origin`: a CORS route while some browser
    /// origin is listed, whatever the request's `Origin`.
    vary: bool,
    /// The request's `Origin`, when it is listed: named in
    /// `Access-Control-Allow-Origin`, never `*`, never another value.
    allowed: Option<String>,
}

impl Cors {
    fn judge(
        head: &RequestHead,
        directory: &Directory,
        listener: ListenerKind,
        route: Option<CorsRoute>,
    ) -> Self {
        if listener != ListenerKind::Member {
            return Self::default();
        }
        let Some(route) = route else {
            return Self::default();
        };
        match route {
            CorsRoute::SessionPost => {
                if directory.session_browser_origins.is_empty() {
                    return Self::default();
                }
                Self {
                    vary: true,
                    allowed: head
                        .get("origin")
                        .filter(|origin| directory.lists_session_browser_origin(origin))
                        .map(str::to_owned),
                }
            }
            CorsRoute::Pod | CorsRoute::Admission | CorsRoute::Steward => {
                if directory.browser_origins.is_empty() {
                    return Self::default();
                }
                Self {
                    vary: true,
                    allowed: head
                        .get("origin")
                        .filter(|origin| directory.lists_browser_origin(origin))
                        .map(str::to_owned),
                }
            }
        }
    }

    /// `Access-Control-Allow-Origin` and `Access-Control-Expose-Headers`,
    /// for a listed origin.
    fn allow_fields(&self) -> Vec<(&'static str, String)> {
        self.allowed.as_ref().map_or_else(Vec::new, |origin| {
            vec![
                ("Access-Control-Allow-Origin", origin.clone()),
                ("Access-Control-Expose-Headers", CORS_EXPOSED.to_owned()),
            ]
        })
    }

    /// The CORS fields of the 204 answer to a listed origin's preflight on
    /// `route`, in the order the answer writes them: the request's
    /// `Origin`, the route's methods and request fields, the cache age and
    /// `Vary: Origin`. Empty for an origin that is not listed, which is
    /// never answered 204. With [`Cors::allow_fields`] the only writer of
    /// `Access-Control-*` fields (review FT-1, L2).
    fn preflight_fields(&self, route: CorsRoute) -> Vec<(&'static str, String)> {
        let Some(origin) = &self.allowed else {
            return Vec::new();
        };
        vec![
            ("Access-Control-Allow-Origin", origin.clone()),
            ("Access-Control-Allow-Methods", route.methods().1.to_owned()),
            (
                "Access-Control-Allow-Headers",
                route.request_fields().1.to_owned(),
            ),
            ("Access-Control-Max-Age", PREFLIGHT_MAX_AGE_SECS.to_string()),
            ("Vary", "Origin".to_owned()),
        ]
    }

    /// The fields of an answer the gate makes itself.
    fn fields(&self) -> Vec<(&'static str, String)> {
        let mut fields = self.allow_fields();
        if self.vary {
            fields.push(("Vary", "Origin".to_owned()));
        }
        fields
    }

    /// The fields to add to a relayed answer. A relayed `Vary` is taken out
    /// of `head` and comes back as one field that names `Origin` once.
    fn relay_fields(&self, head: &mut crate::http::ResponseHead) -> Vec<(&'static str, String)> {
        let mut fields = self.allow_fields();
        if self.vary {
            let mut tokens: Vec<String> = Vec::new();
            for (_, value) in head
                .headers
                .iter()
                .filter(|(name, _)| name.eq_ignore_ascii_case("vary"))
            {
                for token in String::from_utf8_lossy(value).split(',') {
                    let token = token.trim_matches([' ', '\t']);
                    if !token.is_empty() && !tokens.iter().any(|t| t.eq_ignore_ascii_case(token)) {
                        tokens.push(token.to_owned());
                    }
                }
            }
            head.headers
                .retain(|(name, _)| !name.eq_ignore_ascii_case("vary"));
            let value = if tokens.iter().any(|t| t == "*") {
                "*".to_owned()
            } else {
                if !tokens.iter().any(|t| t.eq_ignore_ascii_case("origin")) {
                    tokens.push("Origin".to_owned());
                }
                tokens.join(", ")
            };
            fields.push(("Vary", value));
        }
        fields
    }
}

/// The prefix of the installation tenant routes.
const INSTALLATIONS_PREFIX: &str = "/api/v1/installations/";

/// The interactive session attach route (Step 4b).
const SESSION_VOICE_TARGET: &str = "/api/v1/sessions/voice";
const SESSION_ATTACH_TARGET: &str = "/api/v1/sessions/attach";

/// The memory grant collection: `GET` lists the signer's grants, `POST`
/// creates one (Step 4e).
const MEMORY_GRANTS_TARGET: &str = "/api/v1/memory/grants";

/// The asking node's memory request route: `POST` carries a member's
/// request to a peer (Step 4e).
const MEMORY_REMOTE_TARGET: &str = "/api/v1/memory/remote";

/// A Step 4e memory member route, as its target names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MemoryRoute {
    /// `/api/v1/memory/grants`: `GET` and `POST`.
    Grants,
    /// `/api/v1/memory/grants/<grant_id>/revoke`: `POST`.
    Revoke,
    /// `/api/v1/memory/remote`: `POST`.
    Remote,
    /// `/api/v1/memory/remote/<rumor_id>`: `GET`.
    RemoteStatus,
}

/// Whether `segment` is 64 lower-case hexadecimal digits: a grant's event
/// ID or a request's rumor ID, as the controller parses them.
fn is_hex_id(segment: &str) -> bool {
    segment.len() == 64
        && segment
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The memory route `target` names exactly, if any. Never a prefix or a
/// query; `/api/v1/memory/federated`, the name the granting node's
/// signature check uses, is no route at all.
fn memory_route(target: &str) -> Option<MemoryRoute> {
    match target {
        MEMORY_GRANTS_TARGET => return Some(MemoryRoute::Grants),
        MEMORY_REMOTE_TARGET => return Some(MemoryRoute::Remote),
        _ => {}
    }
    if let Some(id) = target
        .strip_prefix(MEMORY_GRANTS_TARGET)
        .and_then(|rest| rest.strip_prefix('/'))
        .and_then(|rest| rest.strip_suffix("/revoke"))
    {
        return is_hex_id(id).then_some(MemoryRoute::Revoke);
    }
    target
        .strip_prefix(MEMORY_REMOTE_TARGET)
        .and_then(|rest| rest.strip_prefix('/'))
        .filter(|id| is_hex_id(id))
        .map(|_| MemoryRoute::RemoteStatus)
}

/// Whether `target`, as received, is exactly a tenant route path:
/// `/api/v1/catalogue`, `/api/v1/installations`,
/// `/api/v1/installations/<id>` or `/api/v1/installations/<id>/<action>`
/// (Step 3b), where each of `<id>` and `<action>` is one non-empty segment
/// of lower-case letters, digits and `-`; the session routes (Step 4b);
/// or a memory route ([`memory_route`], Step 4e). Never a lexical prefix,
/// never a query: `/api/v1/installationsX`, a trailing `/`, an extra
/// segment or a `?` is not a tenant route.
fn is_tenant_route(target: &str) -> bool {
    if target == "/api/v1/catalogue"
        || target == "/api/v1/installations"
        || matches!(target, SESSION_ATTACH_TARGET | SESSION_VOICE_TARGET)
        || target == SESSION_STREAM_TARGET
        || memory_route(target).is_some()
    {
        return true;
    }
    let Some(rest) = target.strip_prefix(INSTALLATIONS_PREFIX) else {
        return false;
    };
    let segment = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    let mut parts = rest.split('/');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(id), None, None) => segment(id),
        (Some(id), Some(action), None) => segment(id) && segment(action),
        _ => false,
    }
}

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

/// Whether a refusal is written with its JSON body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Framing {
    /// The fields and the body: every request but `HEAD`, and a request
    /// whose head could not be parsed.
    WithBody,
    /// The same fields, `Content-Length` included, and no body: the answer
    /// to `HEAD`.
    HeadOnly,
}

impl Framing {
    fn for_method(method: &str) -> Self {
        if method == "HEAD" {
            Self::HeadOnly
        } else {
            Self::WithBody
        }
    }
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

    /// Adds the CORS fields `cors` calls for; none for the default.
    fn with_cors(mut self, cors: &Cors) -> Self {
        self.headers.extend(cors.fields());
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

    /// 403 `suspended`: decision 6 or 8, or the re-test after the body.
    fn suspended(message: &'static str, decision: &'static str) -> Self {
        let code = ErrorCode::SUSPENDED;
        Self::new(code.status(), code.as_str(), message, decision)
    }

    /// Decision 6's refusal of a requester who is not admitted.
    fn not_member() -> Self {
        Self::new(
            403,
            "forbidden",
            "requester is not an active member",
            "not_member",
        )
    }

    /// 403 `app_forbidden`: an application key used on the wrong listener,
    /// pod, ACL or non-pod route, or a member key sent to the proxy listener.
    fn app_forbidden(message: &'static str, decision: &'static str) -> Self {
        let code = ErrorCode::APP_FORBIDDEN;
        Self::new(code.status(), code.as_str(), message, decision)
    }

    /// 429 `rate_limited`: signed pod-request rate limit exceeded.
    fn rate_limited(retry_after_secs: u64) -> Self {
        let code = ErrorCode::RATE_LIMITED;
        Self::new(
            code.status(),
            code.as_str(),
            "signed pod request rate limit exceeded",
            "pod_rate_limited",
        )
        .with_header("Retry-After", retry_after_secs.max(1).to_string())
    }

    /// 429 `rate_limited` on a tenant route: the member's bucket or the
    /// node's is empty.
    fn tenant_rate_limited(retry_after_secs: u64) -> Self {
        let code = ErrorCode::RATE_LIMITED;
        Self::new(
            code.status(),
            code.as_str(),
            "tenant request rate limit exceeded",
            "tenant_rate_limited",
        )
        .with_header("Retry-After", retry_after_secs.max(1).to_string())
    }

    /// 429 `too_many_requests` on an admission route.
    fn admission_rate_limited(retry_after_secs: u64) -> Self {
        Self::new(
            429,
            "too_many_requests",
            "too many admission requests",
            "rate_limited",
        )
        .with_header("Retry-After", retry_after_secs.max(1).to_string())
    }

    /// A `PUT` to an owner the directory marks over quota.
    fn over_quota() -> Self {
        Self::new(
            507,
            "insufficient_storage",
            "the pod is over its storage quota",
            "over_quota",
        )
    }

    /// The pod server could not be reached, or broke off, during an
    /// unsigned profile read.
    fn pod_unavailable() -> Self {
        Self::new(
            503,
            "pod_unavailable",
            "the pod server is unavailable",
            "profile_upstream_failed",
        )
    }

    fn profile_refusal(refusal: ProfileRefusal) -> Self {
        match refusal {
            ProfileRefusal::NoDirectory => Self::unavailable("no member directory", "no_directory"),
            ProfileRefusal::LeaseExpired => Self::lease_expired(),
            // The same 404, field for field, as a private or missing card.
            ProfileRefusal::NotServed => Self::not_found("profile_owner_not_member"),
        }
    }

    fn write_refusal(refusal: WriteRefusal) -> Self {
        match refusal {
            WriteRefusal::Suspended => Self::suspended(
                "the requester or the pod's owner is suspended",
                "suspended_after_body",
            ),
            WriteRefusal::NotMember => Self::not_member(),
            WriteRefusal::AppForbidden => Self::app_forbidden(
                "application key is not admitted for this request",
                "app_forbidden_after_body",
            ),
            WriteRefusal::OwnerNotMember => Self::not_found("owner_not_member"),
            WriteRefusal::OverQuota => Self::over_quota(),
            WriteRefusal::Paused => Self::unavailable("pod writes are paused", "writes_paused")
                .with_header("Stratum-Busy", "gate")
                .with_header("Retry-After", PAUSED_RETRY_AFTER_SECS.to_string()),
            WriteRefusal::LowSpace => Self::new(
                507,
                "insufficient_storage",
                "the pod volume is low on space",
                "low_space",
            ),
            WriteRefusal::RateLimited(retry) => Self::rate_limited(retry),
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

    /// The whole answer. For `HEAD` the body is left out and
    /// `Content-Length` still states its length, so the fields are those
    /// of the `GET` answer. Every refusal carries `X-Content-Type-Options:
    /// nosniff`: its body is JSON and is never to be read as anything else.
    fn encode(&self, framing: Framing) -> Vec<u8> {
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
            "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\n",
            self.status,
            crate::http::reason(self.status),
            body.len()
        )
        .into_bytes();
        for (name, value) in &self.headers {
            out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
        }
        out.extend_from_slice(b"Connection: close\r\n\r\n");
        if framing == Framing::WithBody {
            out.extend_from_slice(&body);
        }
        out
    }
}

/// Serves one accepted connection until it closes.
pub(crate) async fn serve_connection(
    shared: Arc<Shared>,
    stream: TcpStream,
    listener: ListenerKind,
) {
    let _ = stream.set_nodelay(true);
    let mut conn = Conn::new(stream);
    loop {
        let deadline = Instant::now() + shared.timeouts.head;
        let raw = match conn.read_head(MAX_HEAD_BYTES, deadline).await {
            Ok(raw) => raw,
            Err(HeadError::Grammar(err)) => {
                let mut entry = Entry::new(shared.clock.now().as_secs());
                let refusal = Refusal::bad_request(grammar_message(err), "grammar");
                finish(&shared, &mut conn, &mut entry, &refusal, Framing::WithBody).await;
                break;
            }
            Err(HeadError::Closed | HeadError::TimedOut | HeadError::Io) => break,
        };
        let mut entry = Entry::new(shared.clock.now().as_secs());
        entry.bytes_in = len_u64(raw.len()) + 4;
        let flow = match parse_request_head(&raw) {
            Err(err) => {
                let refusal = Refusal::bad_request(grammar_message(err), "grammar");
                finish(&shared, &mut conn, &mut entry, &refusal, Framing::WithBody).await;
                ConnectionEnd::Close
            }
            Ok(head) => {
                entry.method = Some(head.method.clone());
                match handle(&shared, &mut conn, &head, &mut entry, listener).await {
                    Ok(flow) => {
                        shared.log.write(&entry);
                        flow
                    }
                    Err(Stop::Refuse(refusal)) => {
                        let framing = Framing::for_method(&head.method);
                        finish(&shared, &mut conn, &mut entry, &refusal, framing).await;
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
async fn finish(
    shared: &Shared,
    conn: &mut Conn<TcpStream>,
    entry: &mut Entry,
    refusal: &Refusal,
    framing: Framing,
) {
    let bytes = refusal.encode(framing);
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

impl Stop {
    /// A refusal gains the CORS fields; a connection closed with no answer
    /// has nothing to carry them.
    fn with_cors(self, cors: &Cors) -> Self {
        match self {
            Self::Refuse(refusal) => Self::Refuse(refusal.with_cors(cors)),
            Self::BodyStalled => Self::BodyStalled,
        }
    }
}

impl From<Refusal> for Stop {
    fn from(refusal: Refusal) -> Self {
        Self::Refuse(refusal)
    }
}

/// The route a path names (decision 1, after the grammar).
enum Route {
    Pod(PodPath),
    /// One of the admission routes the controller serves.
    Admission(AdmissionRoute),
    /// A tenant route path, forwarded to `tenant.sock` (Step 3b-2).
    Tenant,
    /// The steward route, forwarded to `tenant.sock` (forum tier).
    Steward,
    /// The front page or one of its assets, answered from memory.
    Web(WebTarget),
}

fn classify(
    path: &str,
    target: &str,
    web: &WebSurface,
    entry: &mut Entry,
) -> Result<Route, Refusal> {
    // `/` and everything at or under `/_stratum` end here, served or 404:
    // no later branch, and so no upstream, ever sees such a path. The
    // target is matched as received, so a query names nothing.
    if WebSurface::owns(path) {
        entry.route = RouteClass::Web;
        return web
            .resolve(target)
            .map(Route::Web)
            .ok_or_else(|| Refusal::not_found("not_found"));
    }
    if is_tenant_route(target) {
        entry.route = RouteClass::Tenant;
        return Ok(Route::Tenant);
    }
    if target == STEWARD_TARGET {
        entry.route = RouteClass::Steward;
        return Ok(Route::Steward);
    }
    if let Some(name) = path.strip_prefix(ADMISSION_PREFIX) {
        entry.route = RouteClass::Admission;
        // The allow-list names the routes the controller serves, exactly:
        // any other name, however well formed, is not forwarded.
        return AdmissionRoute::from_name(name)
            .map(Route::Admission)
            .ok_or_else(|| Refusal::not_found("not_found"));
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
                PATH_SHAPE,
            ))
        }
    }
}

/// The CORS route `route` is, if any.
fn cors_route(route: &Route, target: &str) -> Option<CorsRoute> {
    match route {
        Route::Pod(_) => Some(CorsRoute::Pod),
        Route::Admission(_) => Some(CorsRoute::Admission),
        Route::Steward => Some(CorsRoute::Steward),
        Route::Tenant if matches!(target, SESSION_ATTACH_TARGET | SESSION_VOICE_TARGET) => {
            Some(CorsRoute::SessionPost)
        }
        Route::Tenant | Route::Web(_) => None,
    }
}

/// Decision 2: `Host` must name the canonical authority and `Origin`, when
/// present, the canonical origin, or a listed browser origin where `cors`
/// allows it (a CORS route on the member listener), or a listed session
/// browser origin on `/api/v1/sessions/stream`.
fn check_host_origin(
    head: &RequestHead,
    directory: &Directory,
    cors: &Cors,
    listener: ListenerKind,
) -> Result<(), Refusal> {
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
    let session_stream_origin_ok = |o: &str| {
        listener == ListenerKind::Member
            && head.target == SESSION_STREAM_TARGET
            && directory.lists_session_browser_origin(o)
    };
    if head.get("origin").is_some_and(|o| {
        o != directory.origin.origin
            && cors.allowed.as_deref() != Some(o)
            && !session_stream_origin_ok(o)
    }) {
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
    listener: ListenerKind,
) -> Result<ConnectionEnd, Stop> {
    let current = shared.state.directory();
    if let Some(directory) = &current {
        entry.origin = head
            .get("origin")
            .filter(|origin| {
                directory.lists_browser_origin(origin)
                    || directory.lists_session_browser_origin(origin)
            })
            .map(str::to_owned);
    }
    let route = match classify(head.path(), &head.target, &shared.web, entry) {
        Ok(route) => route,
        // A malformed pod path is a pod route already: its 400 carries the
        // CORS fields when a directory is current to judge the `Origin` by.
        Err(refusal) if refusal.decision == PATH_SHAPE => {
            let cors = current.as_deref().map_or_else(Cors::default, |directory| {
                Cors::judge(head, directory, listener, Some(CorsRoute::Pod))
            });
            return Err(Stop::Refuse(refusal.with_cors(&cors)));
        }
        Err(refusal) => return Err(Stop::Refuse(refusal)),
    };
    // Without a directory the canonical origin is unknown, so decision 2
    // cannot be taken and the request is refused as decision 3 would.
    let directory =
        current.ok_or_else(|| Refusal::unavailable("no member directory", "no_directory"))?;
    let cors_route = cors_route(&route, &head.target);
    let cors = Cors::judge(head, &directory, listener, cors_route);
    check_host_origin(head, &directory, &cors, listener)
        .map_err(|refusal| refusal.with_cors(&cors))?;
    // 2a. A listed origin's preflight, answered here: before the lease,
    // the method and any membership decision, so it reveals nothing.
    if let (Some(route), true) = (cors_route, cors.allowed.is_some()) {
        if head.method == "OPTIONS" && head.get("access-control-request-method").is_some() {
            return preflight(shared, conn, head, entry, route, &cors).await;
        }
    }
    let result = match route {
        Route::Pod(path) => pod(shared, conn, head, entry, &directory, path, listener, &cors).await,
        Route::Admission(route) => {
            if listener == ListenerKind::Proxy {
                return Err(Stop::Refuse(Refusal::app_forbidden(
                    "admission routes are not served on the proxy listener",
                    "proxy_admission_forbidden",
                )));
            }
            admission(shared, conn, head, entry, &directory, route, &cors).await
        }
        Route::Steward => steward(shared, conn, head, entry, &directory, listener, &cors).await,
        Route::Tenant => tenant(shared, conn, head, entry, &directory, listener, &cors).await,
        Route::Web(target) => {
            web_surface(shared, conn, head, entry, &directory, target, listener).await
        }
    };
    result.map_err(|stop| stop.with_cors(&cors))
}

/// Decision 2a (forum tier): a preflight from a listed browser origin to a
/// CORS route on the member listener, answered by the gate and never
/// forwarded. It takes no rate token, no lease test, no permit and no
/// upstream exchange.
///
/// It is answered 204 when `Access-Control-Request-Method` appears once and
/// names a method the route takes, and every field
/// `Access-Control-Request-Headers` names is one the route takes
/// ([`CorsRoute::request_fields`]: [`POD_REQUEST_FIELDS`] on a pod path,
/// [`CONTROLLER_REQUEST_FIELDS`] on an admission or the steward route);
/// the answer carries [`Cors::preflight_fields`], the request's `Origin`,
/// the route's methods and request fields and [`PREFLIGHT_MAX_AGE_SECS`],
/// and never allows credentials. Anything else
/// is 403 `preflight_refused` without `Access-Control-Allow-Origin`, so the
/// browser sends nothing further. The answer is the same for every path of
/// the route, so it tells nothing about members or pods.
async fn preflight(
    shared: &Arc<Shared>,
    conn: &mut Conn<TcpStream>,
    head: &RequestHead,
    entry: &mut Entry,
    route: CorsRoute,
    cors: &Cors,
) -> Result<ConnectionEnd, Stop> {
    let (methods, _) = route.methods();
    let (fields, _) = route.request_fields();
    let mut asked = head.all("access-control-request-method");
    let method_ok = match (asked.next(), asked.next()) {
        (Some(method), None) => methods.contains(&method),
        _ => false,
    };
    let fields_ok = head
        .all("access-control-request-headers")
        .flat_map(|value| value.split(','))
        .map(|name| name.trim_matches([' ', '\t']))
        .filter(|name| !name.is_empty())
        .all(|name| {
            fields
                .iter()
                .any(|allowed| name.eq_ignore_ascii_case(allowed))
        });
    if !(method_ok && fields_ok) {
        return Err(Stop::Refuse(
            Refusal::new(
                403,
                "preflight_refused",
                "the preflight asks for a method or a header field this route does not take",
                "preflight_refused",
            )
            .with_header("Vary", "Origin"),
        ));
    }
    // A preflight has no body; one that declares one is answered and the
    // connection closed, so no unread byte is taken for the next request.
    let end = if head.close || head.content_length.is_some_and(|n| n > 0) {
        ConnectionEnd::Close
    } else {
        ConnectionEnd::KeepAlive
    };
    // 204 carries no `Content-Length` (RFC 9110, section 8.6): it has no
    // body by definition.
    let mut answer = String::from("HTTP/1.1 204 No Content\r\n");
    for (name, value) in cors.preflight_fields(route) {
        // Infallible: writing to a `String`.
        let _ = write!(answer, "{name}: {value}\r\n");
    }
    answer.push_str("X-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\n");
    if end == ConnectionEnd::Close {
        answer.push_str("Connection: close\r\n");
    }
    answer.push_str("\r\n");
    entry.decision = "preflight";
    if conn
        .write_all_within(answer.as_bytes(), shared.timeouts.body)
        .await
        .is_err()
    {
        return Ok(ConnectionEnd::Close);
    }
    entry.status = Some(204);
    entry.bytes_out = len_u64(answer.len());
    Ok(end)
}

/// The front page (`/`) or one of its assets, answered from what is
/// embedded in the binary. The grammar, the 404 for a target that names
/// nothing, the directory (503) and `Host` and `Origin` (421, 403) have
/// been decided. Then, in order:
///
/// 1. the proxy listener: 403 `app_forbidden`. The page is for a member's
///    browser, which reaches the member listener only;
/// 2. a method other than `GET` or `HEAD`: 405 with `Allow`;
/// 3. the answer, from memory: the page with a policy built from the
///    directory's canonical origin, or the asset, or 304 for an asset
///    whose entity tag `If-None-Match` names. `HEAD` gets the same head and
///    no body.
///
/// No `Authorization` is read, no signature checked, no token taken and no
/// upstream contacted. The directory's lease is not tested: the page holds
/// nothing a membership decision protects, and every request the page then
/// makes is judged on its own. The answer must be written within
/// [`WEB_RESPONSE_DEADLINE`], past which the connection is closed.
async fn web_surface(
    shared: &Arc<Shared>,
    conn: &mut Conn<TcpStream>,
    head: &RequestHead,
    entry: &mut Entry,
    directory: &Directory,
    target: WebTarget,
    listener: ListenerKind,
) -> Result<ConnectionEnd, Stop> {
    if listener == ListenerKind::Proxy {
        return Err(Stop::Refuse(Refusal::app_forbidden(
            "the front page is not served on the proxy listener",
            "proxy_web_forbidden",
        )));
    }
    if !matches!(head.method.as_str(), "GET" | "HEAD") {
        return Err(Stop::Refuse(Refusal::method_not_allowed("GET, HEAD")));
    }
    let end = if head.close {
        ConnectionEnd::Close
    } else {
        ConnectionEnd::KeepAlive
    };
    let response = match target {
        WebTarget::Page => shared.web.page(&directory.origin.origin, end),
        WebTarget::Asset(id) => shared.web.asset(id, head.all("if-none-match"), end),
    };
    let body = match Framing::for_method(&head.method) {
        Framing::WithBody => response.body,
        Framing::HeadOnly => &[],
    };
    let written = web::write(
        conn,
        &response.head,
        body,
        shared.timeouts.body,
        WEB_RESPONSE_DEADLINE,
    )
    .await;
    if written.is_err() {
        entry.decision = "web_timeout";
        return Ok(ConnectionEnd::Close);
    }
    entry.decision = response.decision;
    entry.status = Some(response.status);
    entry.bytes_out = len_u64(response.head.len()) + len_u64(body.len());
    Ok(end)
}

/// The methods a tenant route path takes (contract, "Tenant routes"):
/// `GET` on the catalogue and the session stream; `POST` on session
/// attach; `GET` and `POST` on `/api/v1/installations`, on
/// `/api/v1/installations/<id>` and on `/api/v1/installations/<id>/<action>`
/// (the controller answers 404 for a listed method on a path it does not
/// serve); and for the memory routes exactly what the controller serves:
/// `GET` and `POST` on the grants, `POST` on a revoke and on remote, `GET`
/// on a remote request.
fn tenant_methods(target: &str) -> (&'static [&'static str], &'static str) {
    match memory_route(target) {
        Some(MemoryRoute::Grants) => return (&["GET", "POST"], "GET, POST"),
        Some(MemoryRoute::Revoke | MemoryRoute::Remote) => return (&["POST"], "POST"),
        Some(MemoryRoute::RemoteStatus) => return (&["GET"], "GET"),
        None => {}
    }
    match target {
        "/api/v1/catalogue" | SESSION_STREAM_TARGET => (&["GET"], "GET"),
        SESSION_ATTACH_TARGET | SESSION_VOICE_TARGET => (&["POST"], "POST"),
        _ => (&["GET", "POST"], "GET, POST"),
    }
}

/// A tenant route (Step 3b-2, E3b.6): forwarded to the controller's
/// `tenant.sock` with the admission routes' 64 KiB body limit, after these
/// refusals, in order:
///
/// 1. the proxy listener: 403 `app_forbidden`;
/// 2. a claimed author that is a listed application key, or a key listed in
///    both roles: 403 `app_forbidden`;
/// 3. a method the route does not take (`HEAD` included): 405 with `Allow`;
/// 4. the directory lease has run out: 503, because the membership check
///    below rests on the directory;
/// 5. a claimed author that is not an `active` member: 403 `suspended` for
///    a `suspended` one, 403 for anyone else (an unknown, provisioned or
///    removed key, or no well-formed `Authorization`), before any signature
///    work;
/// 6. the signature, event ID, kind, tags, URL, method or time fails: 401,
///    as on a pod route, and no requester is logged;
/// 7. a declared body over 64 KiB: 413;
/// 8. the member's bucket or the node's is empty: 429 `rate_limited` with
///    `Retry-After`. A token is taken from each only here, after the
///    signature, so that no one can spend a member's tokens by naming their
///    key;
/// 9. once the body is held: an event with a `payload` tag that is not the
///    body's SHA-256: 401.
///
/// The requester is recorded for the log at 6, so it is always a verified
/// key. The controller verifies the request again, against its canonical
/// origin, keeps the replay record, and refuses any key that is not the
/// installation's owner. Only `Authorization`, `Content-Type` and
/// `Content-Length` are forwarded, as on admission routes.
async fn tenant(
    shared: &Arc<Shared>,
    conn: &mut Conn<TcpStream>,
    head: &RequestHead,
    entry: &mut Entry,
    directory: &Directory,
    listener: ListenerKind,
    cors: &Cors,
) -> Result<ConnectionEnd, Stop> {
    if listener == ListenerKind::Proxy {
        return Err(Stop::Refuse(Refusal::app_forbidden(
            "tenant routes are not served on the proxy listener",
            "proxy_tenant_forbidden",
        )));
    }
    let unverified = head
        .get("authorization")
        .and_then(|auth| UnverifiedRequest::parse(auth, &shared.policy).ok());
    let author = unverified.as_ref().map(UnverifiedRequest::claimed_author);
    if let Some(author) = &author {
        if directory.is_app_key(author) || directory.is_conflicted(author) {
            return Err(Stop::Refuse(Refusal::app_forbidden(
                "application keys are not admitted on tenant routes",
                "app_on_tenant",
            )));
        }
    }
    let (methods, allow) = tenant_methods(&head.target);
    if !methods.contains(&head.method.as_str()) {
        return Err(Stop::Refuse(Refusal::method_not_allowed(allow)));
    }
    if !shared.state.lease_current(&*shared.clock) {
        return Err(Stop::Refuse(Refusal::lease_expired()));
    }
    // Browser WebSocket upgrade on `/api/v1/sessions/stream` (D28): the browser
    // `WebSocket` API cannot set `Authorization` or `X-Stratum-Attach-Ticket`,
    // so when `Origin` is the canonical origin or listed in
    // `node.session_browser_origins` and no `Authorization` header is present,
    // allow the single-use ticket carried in `Sec-WebSocket-Protocol` under a
    // gate-wide rate limit.
    if let Some(origin) = browser_stream_origin(head, directory) {
        return browser_session_stream(shared, conn, head, entry, directory, origin).await;
    }
    let (Some(unverified), Some(author)) = (unverified, author) else {
        return Err(Stop::Refuse(Refusal::not_member()));
    };
    match directory.state(&author) {
        Some(DirectoryMemberState::Known(MemberState::Active)) => {}
        Some(DirectoryMemberState::Known(MemberState::Suspended)) => {
            return Err(Stop::Refuse(Refusal::suspended(
                "requester is suspended",
                "suspended_requester",
            )))
        }
        _ => return Err(Stop::Refuse(Refusal::not_member())),
    }
    // The signature, over the canonical URL of the target as received.
    // Until it holds, the author is only a claim: nothing is logged as the
    // requester, no token is taken and nothing is forwarded.
    let url = format!("{}{}", directory.origin.origin, head.target);
    let checked = unverified
        .verify_without_body(&RequestTarget::new(&head.method, &url), shared.clock.now())
        .map_err(|_| Refusal::unauthorized("signed request is not valid", "bad_signature"))?;
    let signer: DidNostr = checked.signer();
    entry.requester = Some(signer.to_hex());
    let length = controller_body_length(head)?;
    if let Some(limiter) = shared.tenant_limiter.as_ref() {
        limiter
            .try_take(shared.clock.monotonic(), &signer, ListenerKind::Member)
            .map_err(Refusal::tenant_rate_limited)?;
    }
    let body = read_admission_body(shared, conn, length, entry).await?;
    // The gate holds the whole body, so a digest the event commits to is
    // checked here and not left for the controller to find.
    if checked
        .claimed_payload()
        .is_some_and(|claimed| claimed != Sha256Digest::of(&body))
    {
        return Err(Stop::Refuse(Refusal::unauthorized(
            "signed request does not match its body",
            "payload_mismatch",
        )));
    }
    if head.target == SESSION_STREAM_TARGET {
        return relay_session_stream(shared, conn, head, entry, directory, None).await;
    }
    send_to_controller(shared, conn, head, entry, directory, body, cors).await
}

fn browser_stream_origin<'a>(head: &'a RequestHead, directory: &Directory) -> Option<&'a str> {
    if head.target != SESSION_STREAM_TARGET || head.get("authorization").is_some() {
        return None;
    }
    head.get("origin")
        .filter(|o| *o == directory.origin.origin || directory.lists_session_browser_origin(o))
}

async fn browser_session_stream(
    shared: &Arc<Shared>,
    conn: &mut Conn<TcpStream>,
    head: &RequestHead,
    entry: &mut Entry,
    directory: &Directory,
    origin: &str,
) -> Result<ConnectionEnd, Stop> {
    let valid_proto = head
        .get("sec-websocket-protocol")
        .and_then(parse_browser_ws_ticket)
        .is_some();
    if !valid_proto {
        return Err(Stop::Refuse(Refusal::unauthorized(
            "valid browser attach subprotocol is required",
            "missing_browser_ticket",
        )));
    }
    if let Err(retry_after) = shared
        .admission_limiter
        .check_browser_session(shared.clock.now(), directory.admission_requests_per_minute)
    {
        return Err(Stop::Refuse(
            Refusal::new(
                429,
                "rate_limited",
                "too many browser session attempts",
                "browser_session_rate_limited",
            )
            .with_header("Retry-After", retry_after.to_string()),
        ));
    }
    relay_session_stream(shared, conn, head, entry, directory, Some(origin)).await
}

/// Forwards an authenticated WebSocket upgrade for `/api/v1/sessions/stream`
/// to `tenant.sock`, relays a non-101 error cleanly, and on `101 Switching
/// Protocols` pumps raw bytes bidirectionally until either side closes.
async fn relay_session_stream(
    shared: &Arc<Shared>,
    conn: &mut Conn<TcpStream>,
    head: &RequestHead,
    entry: &mut Entry,
    directory: &Directory,
    browser_origin: Option<&str>,
) -> Result<ConnectionEnd, Stop> {
    let mut raw = format!(
        "GET {SESSION_STREAM_TARGET} HTTP/1.1\r\nHost: {}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n",
        directory.origin.authority
    )
    .into_bytes();
    for (src, dst) in [
        ("authorization", "Authorization"),
        ("sec-websocket-key", "Sec-WebSocket-Key"),
        ("sec-websocket-version", "Sec-WebSocket-Version"),
        ("sec-websocket-protocol", "Sec-WebSocket-Protocol"),
        (ATTACH_TICKET_HEADER, "X-Stratum-Attach-Ticket"),
    ] {
        if let Some(value) = head.get(src) {
            raw.extend_from_slice(format!("{dst}: {value}\r\n").as_bytes());
        }
    }
    if let Some(origin) = browser_origin {
        raw.extend_from_slice(format!("{BROWSER_SESSION_ORIGIN_HEADER}: {origin}\r\n").as_bytes());
    }
    raw.extend_from_slice(b"\r\n");

    let mut upstream = tokio::time::timeout(
        shared.timeouts.upstream,
        UnixStream::connect(&shared.tenant_sock),
    )
    .await
    .map_err(|_| Refusal::upstream(UpstreamError::Timeout, Side::Controller))?
    .map_err(|_| Refusal::upstream(UpstreamError::Connect, Side::Controller))?;

    tokio::time::timeout(shared.timeouts.upstream, upstream.write_all(&raw))
        .await
        .map_err(|_| Refusal::upstream(UpstreamError::Timeout, Side::Controller))?
        .map_err(|_| Refusal::upstream(UpstreamError::Io, Side::Controller))?;

    let mut upstream_buf = Vec::new();
    let deadline = Instant::now() + shared.timeouts.upstream;
    let head_end = loop {
        if let Some(pos) = upstream_buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if upstream_buf.len() > MAX_HEAD_BYTES {
            return Err(Stop::Refuse(Refusal::upstream(
                UpstreamError::Protocol,
                Side::Controller,
            )));
        }
        let mut chunk = [0u8; 2048];
        let n = tokio::time::timeout_at(deadline, upstream.read(&mut chunk))
            .await
            .map_err(|_| Refusal::upstream(UpstreamError::Timeout, Side::Controller))?
            .map_err(|_| Refusal::upstream(UpstreamError::Io, Side::Controller))?;
        if n == 0 {
            return Err(Stop::Refuse(Refusal::upstream(
                UpstreamError::Protocol,
                Side::Controller,
            )));
        }
        upstream_buf.extend_from_slice(&chunk[..n]);
    };

    let head_bytes = &upstream_buf[..head_end];
    let leftover_upstream = &upstream_buf[head_end + 4..];
    let parsed = parse_response_head(head_bytes)
        .ok_or_else(|| Refusal::upstream(UpstreamError::Protocol, Side::Controller))?;
    entry.status = Some(parsed.status);

    // Relay status line + headers back to the client.
    conn.write_all_within(&upstream_buf[..head_end + 4], shared.timeouts.body)
        .await
        .map_err(|_| Stop::BodyStalled)?;

    if parsed.status != 101 {
        entry.decision = "session_stream_refused";
        if !leftover_upstream.is_empty() {
            let _ = conn
                .write_all_within(leftover_upstream, shared.timeouts.body)
                .await;
        }
        let mut rest = Vec::new();
        if let Ok(Ok(_)) =
            tokio::time::timeout(shared.timeouts.upstream, upstream.read_to_end(&mut rest)).await
        {
            if !rest.is_empty() {
                let _ = conn.write_all_within(&rest, shared.timeouts.body).await;
            }
        }
        return Ok(ConnectionEnd::Close);
    }

    entry.decision = "session_stream_upgraded";
    pump_upgraded(conn, &mut upstream, entry, leftover_upstream).await;
    Ok(ConnectionEnd::Close)
}

/// Pumps an upgraded session stream until it ends, then records how: the
/// bytes each way and the decision. `leftover_upstream` is what the controller
/// sent behind its `101`. A client that was cut for not reading is reset
/// instead of closed politely.
async fn pump_upgraded(
    conn: &mut Conn<TcpStream>,
    upstream: &mut UnixStream,
    entry: &mut Entry,
    leftover_upstream: &[u8],
) {
    let leftover_client = conn.take_buffered();
    let end = {
        let (mut client_read, mut client_write) = conn.stream.split();
        let (mut upstream_read, mut upstream_write) = upstream.split();
        pump_session_stream(
            &mut client_read,
            &mut client_write,
            &mut upstream_read,
            &mut upstream_write,
            leftover_upstream,
            &leftover_client,
            SESSION_STREAM_STALL,
        )
        .await
    };
    entry.bytes_in += end.to_upstream;
    entry.bytes_out += end.to_client;
    entry.decision = end.outcome.decision();
    if end.outcome.abort() {
        // The client holds output it will not read. A graceful close would
        // queue its FIN behind that output and leave the connection open
        // for as long as the client likes; a reset ends it now.
        if conn.stream.set_zero_linger().is_ok() {
            conn.abandon();
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "the decisions are kept in one function, in the contract's order"
)]
#[expect(
    clippy::too_many_arguments,
    reason = "the request, its route, its listener and its CORS judgement are each needed"
)]
async fn pod(
    shared: &Arc<Shared>,
    conn: &mut Conn<TcpStream>,
    head: &RequestHead,
    entry: &mut Entry,
    directory: &Directory,
    path: PodPath,
    listener: ListenerKind,
    cors: &Cors,
) -> Result<ConnectionEnd, Stop> {
    let now = shared.clock.now();
    // 3. Lease, on the monotonic clock. An expired lease serves nothing
    // from a pod, the unsigned profile read included.
    if !shared.state.lease_current(&*shared.clock) {
        return Err(Stop::Refuse(Refusal::lease_expired()));
    }
    // 4. Method.
    let access = match head.method.as_str() {
        "GET" | "HEAD" => Access::Read,
        "DELETE" if path.is_root_acl() => {
            return Err(Stop::Refuse(Refusal::method_not_allowed("GET, HEAD, PUT")))
        }
        "PUT" => Access::Put,
        "DELETE" => Access::Delete,
        _ => {
            return Err(Stop::Refuse(Refusal::method_not_allowed(
                "GET, HEAD, PUT, DELETE",
            )))
        }
    };
    // Between 4 and 5: the unsigned profile read (member listener only). No
    // `Authorization` field at all (an empty or malformed one selects signed
    // processing), and the request target as received, query included, byte
    // for byte the profile path.
    if listener == ListenerKind::Member
        && access == Access::Read
        && head.get("authorization").is_none()
    {
        if let Some(owner) = profile_owner(head.target.as_bytes()) {
            return Ok(profile(shared, conn, head, entry, directory, &owner, cors).await);
        }
    }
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
    // 6. Membership / application-key check of the claimed author, before any
    // signature work.
    let owner = path.owner();
    let author = unverified.claimed_author();
    let is_acl = path.is_acl();
    match listener {
        ListenerKind::Proxy => {
            let allowed = !is_acl && directory.app_owner(&author) == Some(owner);
            if !allowed {
                return Err(Stop::Refuse(Refusal::app_forbidden(
                    "only a listed application key on its owner's non-ACL pod path is admitted here",
                    "app_forbidden",
                )));
            }
        }
        ListenerKind::Member => {
            if directory.is_app_key(&author) && !directory.is_conflicted(&author) {
                return Err(Stop::Refuse(Refusal::app_forbidden(
                    "application keys are admitted on the proxy listener only",
                    "app_on_member_listener",
                )));
            }
            match directory.requester(&author, &owner) {
                Standing::Admitted => {}
                Standing::Suspended => {
                    return Err(Stop::Refuse(Refusal::suspended(
                        "requester is suspended",
                        "suspended_requester",
                    )))
                }
                Standing::Unknown | Standing::Refused => {
                    return Err(Stop::Refuse(Refusal::not_member()))
                }
            }
        }
    }
    // 7. Signature, event ID, kind, tags, URL, method and time.
    let url = format!("{}{}", directory.origin.origin, head.target);
    let checked = unverified
        .verify_without_body(&RequestTarget::new(&head.method, &url), now)
        .map_err(|_| Refusal::unauthorized("signed request is not valid", "bad_signature"))?;
    let signer: DidNostr = checked.signer();
    entry.requester = Some(signer.to_hex());
    // 8. The owner: suspended is 403 whoever signs; otherwise active, or
    // provisioned and the signer; any other owner (an unknown state
    // included) is 404, as in Step 2.
    match directory.owner(&owner, &signer) {
        Standing::Admitted => {}
        Standing::Suspended => {
            return Err(Stop::Refuse(Refusal::suspended(
                "the pod's owner is suspended",
                "suspended_owner",
            )))
        }
        Standing::Unknown | Standing::Refused => {
            return Err(Stop::Refuse(Refusal::not_found("owner_not_member")))
        }
    }
    // Head rate-limit pre-check (E3b.11a): refuse 429 without taking a token
    // if an applicable bucket is already empty, so a client does not send a
    // body for nothing.
    let is_app = listener == ListenerKind::Proxy;
    if let Some(limiter) = shared.pod_limiter.as_ref() {
        limiter
            .peek_available(shared.clock.monotonic(), &signer, listener)
            .map_err(Refusal::rate_limited)?;
    }
    // The hold's 503 is tested here as well (its 401s stay at decision 10,
    // after the pause), before a token is taken and before the body is
    // read: a request it refuses is then not charged to
    // the member's signed-pod budget, so a client that waits out the hold
    // is not answered 429 afterwards. Only an authenticated active member
    // reaches this point (6 to 8), the refusal reads no body and reserves
    // nothing, and the hold ends 65 s after the start. The test is repeated
    // below against the clock read after the body.
    start_guard(
        shared,
        access,
        checked.created_at().as_secs(),
        shared.clock.now().as_secs(),
        GuardScope::HoldOnly,
    )?;
    // 9. The body: its size from Content-Length, before anything is read
    // (over the directory's limit, or over the listener's or whole budget so
    // that it could never fit, is 413); then its reservation from the body
    // budget(s); then the whole body. Then, with the clock read again because
    // the body may have taken minutes, the lease is tested once more,
    // membership/app_key, quota, pause/free space and rate limits are checked
    // and a write permit (if any) is taken, all under one lock.
    let length = head.content_length.unwrap_or(0);
    let listener_budget_cap = if is_app {
        shared.proxy_body_budget.total()
    } else {
        shared.body_budget.total()
    };
    if length > directory.max_pod_body_bytes
        || length > shared.body_budget.total()
        || length > listener_budget_cap
    {
        return Err(Stop::Refuse(too_large()));
    }
    // A `PUT` to an owner over quota, on the head alone: nothing is
    // reserved and no body byte is read; what came with the head is
    // discarded when the connection closes.
    if access == Access::Put && directory.over_quota(&owner) {
        return Err(Stop::Refuse(Refusal::over_quota()));
    }
    let budget_busy = || {
        Refusal::unavailable("the gate is holding too many request bodies", "body_budget")
            .with_header("Stratum-Busy", "gate")
            .with_header("Retry-After", BUDGET_RETRY_AFTER_SECS.to_string())
    };
    let proxy_reservation = if is_app {
        Some(
            shared
                .proxy_body_budget
                .try_reserve(length)
                .ok_or_else(budget_busy)?,
        )
    } else {
        None
    };
    let reservation = shared
        .body_budget
        .try_reserve(length)
        .ok_or_else(budget_busy)?;
    let body = read_pod_body(shared, conn, length, entry).await?;
    // Under the permit lock, against the directory held now: the lease,
    // both ends' membership or app_key listing, the owner's quota for a `PUT`,
    // for a write the pause and free space, the signed-pod rate limits, and
    // then the write permit.
    let ends = Ends {
        requester: &signer,
        owner: &owner,
        access,
        listener,
        is_acl,
    };
    let permit = shared
        .state
        .take_permit_with_rate_limit(&*shared.clock, ends, shared.pod_limiter.as_ref())
        .map_err(Refusal::write_refusal)?;
    // 10. The replay reservation, last, by a clock read immediately before
    // it: an event dated before this gate started, during its first
    // minute, is refused; so is one that has left the signing window while
    // its body arrived; and the cache purges by this same clock.
    let now = shared.clock.now();
    start_guard(
        shared,
        access,
        checked.created_at().as_secs(),
        now.as_secs(),
        GuardScope::Full,
    )?;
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
        drop(proxy_reservation);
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
    let mut answer = answer;
    confine_pod_answer(&mut answer.head);
    Ok(respond(shared, conn, head, entry, answer, cors).await)
}

/// The fields the gate sets itself on every answer relayed from a pod,
/// whatever the pod server sent under those names.
const POD_ANSWER_FIELDS: [(&str, &str); 3] = [
    ("X-Content-Type-Options", "nosniff"),
    ("Content-Security-Policy", "sandbox"),
    ("Cache-Control", "no-store"),
];

/// The only fields of a pod server's answer that are relayed, in lower
/// case; every other field is dropped, known or not. A pod's URLs share
/// their origin with the front page, and a browser applies some response
/// fields to the whole origin even on a `fetch` answer (`Clear-Site-Data`,
/// `Strict-Transport-Security`, `Alt-Svc`, `Accept-CH`, the reporting
/// fields), so a field is passed only because a pod client needs it:
///
/// - the representation: `Content-Type`, `Content-Encoding`;
/// - validators and ranges: `ETag`, `Last-Modified`, `Content-Range`,
///   `Accept-Ranges`;
/// - where a resource is and what belongs to it: `Location`, `Link`;
/// - what the caller may do: `WAC-Allow`, `Allow`, `Accept-Patch`,
///   `Accept-Post`, `Accept-Put`, `MS-Author-Via`, `Updates-Via`;
/// - refusals: `WWW-Authenticate`, `Retry-After`;
/// - `Date` and `Vary`.
///
/// `Content-Length` is listed because [`relay`] reads it to state the
/// length of a body-less answer; `relay` writes the framing itself and
/// never passes the pod server's. Adding a name here widens what a pod
/// server can say to a browser on the node's origin.
const POD_RELAYED_FIELDS: [&str; 20] = [
    "accept-patch",
    "accept-post",
    "accept-put",
    "accept-ranges",
    "allow",
    "content-encoding",
    "content-length",
    "content-range",
    "content-type",
    "date",
    "etag",
    "last-modified",
    "link",
    "location",
    "ms-author-via",
    "retry-after",
    "updates-via",
    "vary",
    "wac-allow",
    "www-authenticate",
];

/// Whether `name` is one of [`POD_RELAYED_FIELDS`], compared ASCII
/// case-insensitively.
fn is_pod_relayed_field(name: &str) -> bool {
    POD_RELAYED_FIELDS
        .iter()
        .any(|keep| name.eq_ignore_ascii_case(keep))
}

/// Which refusals [`start_guard`] may return.
#[derive(Clone, Copy, PartialEq, Eq)]
enum GuardScope {
    /// Only the 503 `start_hold`, tested early.
    HoldOnly,
    /// Every refusal, tested at decision 10.
    Full,
}

/// The start guard for a signed pod request dated `created`, at the gate's
/// clock `now` (whole seconds).
///
/// A mutation is held to a tighter rule than a read. Dated more than the
/// allowance ahead of this clock it is refused at all times (401
/// `clock_ahead`), so that any event accepted before a restart was dated
/// before (start + allowance); and a mutation dated before (start +
/// allowance) is refused until that event could no longer be fresh, because
/// the restart forgot whether it was spent: 503 `start_hold` with
/// `Retry-After` for one signed after the gate started, 401 `before_start`
/// for an older one. A mutation dated at the floor is inside the hold too: a
/// gate that restarts in the same whole second as the one that accepted an
/// event dated (second + allowance) has the same floor, and that event is
/// still fresh. A read keeps the strict test, because its allowance is nil.
///
/// With [`GuardScope::HoldOnly`] only the 503 is returned and every other
/// outcome is `Ok`: the early test before a rate token is taken.
fn start_guard(
    shared: &Shared,
    access: Access,
    created: u64,
    now: u64,
    scope: GuardScope,
) -> Result<(), Stop> {
    let hold_only = scope == GuardScope::HoldOnly;
    let start = shared.started_at.as_secs();
    let mutation = access != Access::Read;
    let allowance = if mutation {
        MUTATION_FUTURE_ALLOWANCE_SECS
    } else {
        0
    };
    if !hold_only && mutation && created > now.saturating_add(MUTATION_FUTURE_ALLOWANCE_SECS) {
        return Err(Stop::Refuse(Refusal::unauthorized(
            "the client's clock is ahead of this gate's; set it right and sign again",
            "clock_ahead",
        )));
    }
    let floor = start.saturating_add(allowance);
    let hold_ends = floor.saturating_add(REPLAY_RETENTION_SECS);
    let in_hold = if mutation {
        created <= floor && now <= hold_ends
    } else {
        created < floor && now < hold_ends
    };
    if !in_hold {
        return Ok(());
    }
    if mutation && created >= start {
        // Correctly clocked, signed after this gate started: only the hold
        // is in the way, so say when to try again.
        let wait = floor.saturating_add(1).saturating_sub(now).max(1);
        return Err(Stop::Refuse(
            Refusal::unavailable(
                "this gate has just started; resend the request shortly",
                "start_hold",
            )
            .with_header("Retry-After", wait.to_string())
            .with_header("Stratum-Hold", "start"),
        ));
    }
    if hold_only {
        return Ok(());
    }
    Err(Stop::Refuse(Refusal::unauthorized(
        "event is older than this gate's start",
        "before_start",
    )))
}

/// Confines an answer from a pod before it is relayed: a member's file
/// shares its origin with the front page, so it is never to be sniffed into
/// another type, never to run as a document with that origin, never to be
/// kept by a cache, and never to carry a field that acts on the origin.
/// Only [`POD_RELAYED_FIELDS`] are kept, then [`POD_ANSWER_FIELDS`] are
/// added, so the pod server's own values for those three are gone with
/// everything else; the unsigned profile read sets the same three.
fn confine_pod_answer(head: &mut crate::http::ResponseHead) {
    head.headers.retain(|(name, _)| is_pod_relayed_field(name));
    for (name, value) in POD_ANSWER_FIELDS {
        head.headers
            .push((name.to_owned(), value.as_bytes().to_vec()));
    }
}

/// An admission route: the method, the application-key refusal (E3b.9),
/// the route's rate limit, then the body and the controller, which
/// authenticates the request itself.
///
/// Every route is limited, for the whole gate, because the gate verifies
/// no signature here and so has no principal to count by: `notice` and
/// `redeem` each by the directory's `admission_requests_per_minute`,
/// `operation` and `confirm` by the bucket they share.
async fn admission(
    shared: &Arc<Shared>,
    conn: &mut Conn<TcpStream>,
    head: &RequestHead,
    entry: &mut Entry,
    directory: &Directory,
    route: AdmissionRoute,
    cors: &Cors,
) -> Result<ConnectionEnd, Stop> {
    if !matches!(head.method.as_str(), "GET" | "HEAD" | "POST") {
        return Err(Stop::Refuse(Refusal::method_not_allowed("GET, HEAD, POST")));
    }
    // An application key is never admitted on an admission route (E3b.9).
    if let Some(auth) = head.get("authorization") {
        if let Ok(unverified) = UnverifiedRequest::parse(auth, &shared.policy) {
            let author = unverified.claimed_author();
            if directory.is_app_key(&author) || directory.is_conflicted(&author) {
                return Err(Stop::Refuse(Refusal::app_forbidden(
                    "application keys are not admitted on admission routes",
                    "app_on_admission",
                )));
            }
        }
    }
    shared
        .admission_limiter
        .check(
            route,
            shared.clock.now(),
            shared.clock.monotonic(),
            directory.admission_requests_per_minute,
        )
        .map_err(Refusal::admission_rate_limited)?;
    let length = controller_body_length(head)?;
    let body = read_admission_body(shared, conn, length, entry).await?;
    send_to_controller(shared, conn, head, entry, directory, body, cors).await
}

/// The steward route (forum tier): forwarded to `tenant.sock`, which
/// authenticates it again, after these refusals in order (the grammar, the
/// directory, `Host` and `Origin`, and a listed origin's preflight have been
/// decided):
///
/// 1. the proxy listener: 403 `app_forbidden`;
/// 2. a method other than `POST`: 405 with `Allow: POST`;
/// 3. the directory lease has run out: 503;
/// 4. no `Authorization` field, or one that is not a NIP-98 event: 401;
/// 5. a claimed author that is a listed application key, or a key listed in
///    both roles: 403 `app_forbidden`;
/// 6. every request draws on a gate-wide budget of signature checks
///    (`admission_requests_per_minute`), whatever key it claims, so the
///    budget's state says nothing about who is a steward (review FT-3,
///    F1). Once it is spent, a claimed author that is not a steward in
///    force gets the same 401 as step 7, with no signature checked; a
///    claimed steward's key is still checked, as a claimed member's is on
///    a pod route (review FT-2, N3). The budget bounds the Schnorr
///    verifications forced for keys that are no steward; those for a
///    steward's key are not bounded before authentication (N4);
/// 7. the signature over `<canonical origin>/api/v1/steward/invitations`
///    and `POST`: 401, one answer whatever key the request claims. For a steward
///    in force, freshness aside: a stale event that verifies goes on, so
///    the controller can answer a resend with its stored response; any
///    other key's stale event is 401, as the controller answers it;
/// 8. a validly signed request by a key that is not a steward in force:
///    403 `forbidden`, the controller's body for it, byte for byte;
/// 9. a declared body over 64 KiB: 413; then, with the body read (at most
///    64 KiB, and only for a steward's verified signature), a `payload` tag
///    that is not its SHA-256: 401;
/// 10. the steward's own window at the directory's
///     `admission_requests_per_minute`, apart from `redeem`'s and every
///     other steward's, for a fresh event it has not counted: 429 with
///     `Retry-After`. The same event again, or a stale one, is a resend,
///     counted only in the gate-wide resend window at the same rate (429
///     too). Nothing before this point takes from the steward's window and
///     a resend never does, so no one but the steward, signing new events,
///     can spend it (review FT-1, L1; FT-2, N2).
///
/// Then `Authorization`, `Content-Type` and `Content-Length` go to the
/// controller with the body, as on an admission route, and the steward is
/// logged as the requester.
async fn steward(
    shared: &Arc<Shared>,
    conn: &mut Conn<TcpStream>,
    head: &RequestHead,
    entry: &mut Entry,
    directory: &Directory,
    listener: ListenerKind,
    cors: &Cors,
) -> Result<ConnectionEnd, Stop> {
    if listener == ListenerKind::Proxy {
        return Err(Stop::Refuse(Refusal::app_forbidden(
            "the steward route is not served on the proxy listener",
            "proxy_steward_forbidden",
        )));
    }
    if head.method != "POST" {
        return Err(Stop::Refuse(Refusal::method_not_allowed("POST")));
    }
    if !shared.state.lease_current(&*shared.clock) {
        return Err(Stop::Refuse(Refusal::lease_expired()));
    }
    let unverified = head
        .get("authorization")
        .and_then(|auth| UnverifiedRequest::parse(auth, &shared.policy).ok())
        .ok_or_else(|| {
            Stop::Refuse(Refusal::unauthorized(
                "a signed request is required",
                "steward_unsigned",
            ))
        })?;
    let author = unverified.claimed_author();
    if directory.is_app_key(&author) || directory.is_conflicted(&author) {
        return Err(Stop::Refuse(Refusal::app_forbidden(
            "application keys are not admitted on the steward route",
            "app_on_steward",
        )));
    }
    let bad_signature = || Refusal::unauthorized("signed request is not valid", "bad_signature");
    let now = shared.clock.now();
    let listed = directory.is_steward(&author);
    // Every claimed key draws on the budget, so its state, which anyone can
    // read with a key of their own, does not depend on whether the claimed
    // key is a steward (review FT-3, F1). Only a key that is no steward is
    // refused unchecked once it is spent: a steward is always checked.
    let budget = shared
        .admission_limiter
        .check_steward_stranger(now, directory.admission_requests_per_minute);
    if budget.is_err() && !listed {
        return Err(Stop::Refuse(bad_signature()));
    }
    let url = format!("{}{}", directory.origin.origin, head.target);
    let target = RequestTarget::new(&head.method, &url);
    let (checked, fresh) = match unverified.clone().verify_without_body(&target, now) {
        Ok(checked) => (checked, true),
        Err(
            VerifyRequestError::CreatedTooLongAgo { created_at, .. }
            | VerifyRequestError::CreatedTooFarInFuture { created_at, .. },
        ) if listed => (
            unverified
                .verify_without_body(&target, created_at)
                .map_err(|_| bad_signature())?,
            false,
        ),
        Err(_) => return Err(Stop::Refuse(bad_signature())),
    };
    if !listed {
        return Err(Stop::Refuse(Refusal::new(
            403,
            "forbidden",
            "signer is not a steward of this node",
            "not_steward",
        )));
    }
    let signer: DidNostr = checked.signer();
    entry.requester = Some(signer.to_hex());
    let length = controller_body_length(head)?;
    let body = read_admission_body(shared, conn, length, entry).await?;
    if checked
        .claimed_payload()
        .is_some_and(|claimed| claimed != Sha256Digest::of(&body))
    {
        return Err(Stop::Refuse(Refusal::unauthorized(
            "signed request does not match its body",
            "payload_mismatch",
        )));
    }
    let event = StewardEvent {
        steward: signer,
        id: checked.event_id(),
        fresh_until: fresh.then(|| {
            UnixTime::from_secs(
                checked
                    .created_at()
                    .as_secs()
                    .saturating_add(shared.policy.max_clock_skew().as_secs()),
            )
        }),
    };
    shared
        .admission_limiter
        .check_steward(
            event,
            &directory.stewards,
            now,
            directory.admission_requests_per_minute,
        )
        .map_err(Refusal::admission_rate_limited)?;
    send_to_controller(shared, conn, head, entry, directory, body, cors).await
}

/// The declared length of a body bound for the controller: 413 above
/// [`MAX_ADMISSION_BODY_BYTES`], decided from `Content-Length` with nothing
/// read.
fn controller_body_length(head: &RequestHead) -> Result<u64, Refusal> {
    let length = head.content_length.unwrap_or(0);
    if length > MAX_ADMISSION_BODY_BYTES {
        return Err(too_large());
    }
    Ok(length)
}

/// Forwards the request, with the `body` already read, to the controller's
/// `tenant.sock` with `Authorization`, `Content-Type` and `Content-Length`
/// only, then relays the answer with the CORS fields `cors` calls for: the
/// tail of an admission or tenant route.
async fn send_to_controller(
    shared: &Arc<Shared>,
    conn: &mut Conn<TcpStream>,
    head: &RequestHead,
    entry: &mut Entry,
    directory: &Directory,
    body: Vec<u8>,
    cors: &Cors,
) -> Result<ConnectionEnd, Stop> {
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
    if head.target == SESSION_ATTACH_TARGET {
        if let Some(origin) = head.get("origin") {
            headers.push((BROWSER_SESSION_ORIGIN_HEADER, origin.to_owned()));
        }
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
    Ok(respond(shared, conn, head, entry, answer, cors).await)
}

/// The unsigned profile read, between decisions 4 and 5. The parser and
/// decisions 1 to 4 have run; the target is byte for byte the profile path
/// of `owner` and there is no `Authorization` field.
///
/// Every outcome is written here, within one deadline of
/// [`PROFILE_DEADLINE`](crate::PROFILE_DEADLINE) from this point, and while
/// the slot is held for those that took one: past the deadline the
/// connection is closed with no answer. The owner and the lease are judged
/// against the directory held now, not the one read when the request
/// arrived: before forwarding, and again once the answer is in, so a
/// revision or the end of the lease that lands during the exchange
/// withholds the card. The caller writes the one log line.
async fn profile(
    shared: &Arc<Shared>,
    conn: &mut Conn<TcpStream>,
    head: &RequestHead,
    entry: &mut Entry,
    directory: &Directory,
    owner: &DidNostr,
    cors: &Cors,
) -> ConnectionEnd {
    let deadline = Instant::now() + shared.timeouts.profile;
    let framing = Framing::for_method(&head.method);
    if let Err(refusal) = shared.state.profile_check(&*shared.clock, owner) {
        let refusal = Refusal::profile_refusal(refusal).with_cors(cors);
        return refuse_within(shared, conn, entry, &refusal, framing, deadline).await;
    }
    let Ok(slot) = Arc::clone(&shared.profile_slots).try_acquire_owned() else {
        let refusal = Refusal::unavailable("too many unsigned reads in flight", "profile_busy")
            .with_cors(cors);
        return refuse_within(shared, conn, entry, &refusal, framing, deadline).await;
    };
    let fetched =
        tokio::time::timeout_at(deadline, fetch_profile(shared, head, directory, owner)).await;
    let end = match fetched {
        Err(_) => {
            entry.decision = "profile_timeout";
            ConnectionEnd::Close
        }
        Ok(Err(refusal)) => {
            let refusal = refusal.with_cors(cors);
            refuse_within(shared, conn, entry, &refusal, framing, deadline).await
        }
        Ok(Ok(card)) => match shared.state.profile_check(&*shared.clock, owner) {
            Err(refusal) => {
                let refusal = Refusal::profile_refusal(refusal).with_cors(cors);
                refuse_within(shared, conn, entry, &refusal, framing, deadline).await
            }
            Ok(()) => write_card(shared, conn, head, entry, &card, deadline, cors).await,
        },
    };
    drop(slot);
    end
}

/// Writes a refusal on the profile route within `deadline`, and leaves the
/// connection to be closed. A write that misses the deadline is logged as
/// `profile_timeout` with no status.
async fn refuse_within(
    shared: &Shared,
    conn: &mut Conn<TcpStream>,
    entry: &mut Entry,
    refusal: &Refusal,
    framing: Framing,
    deadline: Instant,
) -> ConnectionEnd {
    let bytes = refusal.encode(framing);
    let written = tokio::time::timeout_at(
        deadline,
        conn.write_all_within(&bytes, shared.timeouts.body),
    )
    .await;
    if matches!(written, Ok(Ok(()))) {
        entry.decision = refusal.decision;
        entry.status = Some(refusal.status);
        entry.bytes_out = len_u64(bytes.len());
    } else {
        entry.decision = "profile_timeout";
    }
    ConnectionEnd::Close
}

/// Writes a served card within `deadline`; the connection stays open
/// unless the caller asked to close it or the write missed the deadline.
async fn write_card(
    shared: &Shared,
    conn: &mut Conn<TcpStream>,
    head: &RequestHead,
    entry: &mut Entry,
    card: &Card,
    deadline: Instant,
    cors: &Cors,
) -> ConnectionEnd {
    let end = if head.close {
        ConnectionEnd::Close
    } else {
        ConnectionEnd::KeepAlive
    };
    let bytes = card.encode(end, &cors.fields());
    let written = tokio::time::timeout_at(
        deadline,
        conn.write_all_within(&bytes, shared.timeouts.body),
    )
    .await;
    if matches!(written, Ok(Ok(()))) {
        entry.decision = "profile";
        entry.status = Some(200);
        entry.bytes_out = len_u64(bytes.len());
        end
    } else {
        entry.decision = "profile_timeout";
        ConnectionEnd::Close
    }
}

/// A profile card the pod server served, as the gate will answer it.
#[derive(Debug)]
struct Card {
    /// The length a `GET` has.
    length: u64,
    etag: Option<Vec<u8>>,
    last_modified: Option<Vec<u8>>,
    /// Empty for `HEAD`.
    body: Vec<u8>,
}

impl Card {
    /// The whole answer: exactly the seven permitted fields (`ETag` and
    /// `Last-Modified` when upstream sent them), then the CORS fields in
    /// `cors` (none while no browser origin is listed), `Connection: close`
    /// when the connection ends, and the body (empty for `HEAD`).
    fn encode(&self, end: ConnectionEnd, cors: &[(&'static str, String)]) -> Vec<u8> {
        let mut out = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {PROFILE_CONTENT_TYPE}\r\nContent-Length: {}\r\n",
            self.length
        )
        .into_bytes();
        for (name, value) in [("ETag", &self.etag), ("Last-Modified", &self.last_modified)] {
            if let Some(value) = value {
                out.extend_from_slice(name.as_bytes());
                out.extend_from_slice(b": ");
                out.extend_from_slice(value);
                out.extend_from_slice(b"\r\n");
            }
        }
        out.extend_from_slice(
            b"X-Content-Type-Options: nosniff\r\nContent-Security-Policy: sandbox\r\nCache-Control: no-store\r\n",
        );
        for (name, value) in cors {
            out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
        }
        if end == ConnectionEnd::Close {
            out.extend_from_slice(b"Connection: close\r\n");
        }
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(&self.body);
        out
    }
}

/// An upstream field that appears more than once where one is expected.
#[derive(Debug, Clone, Copy)]
struct Repeated;

/// At most one value of `name` in an upstream head: `Ok(None)` when absent,
/// [`Repeated`] when there is more than one.
fn single<'a>(
    head: &'a crate::http::ResponseHead,
    name: &'static str,
) -> Result<Option<&'a [u8]>, Repeated> {
    let mut values = head.values(name);
    let first = values.next();
    if values.next().is_some() {
        return Err(Repeated);
    }
    Ok(first)
}

/// Sends the fixed profile request upstream and judges the answer: a
/// [`Card`], the 404 for anything but a small JSON-LD 200 that names exactly
/// `owner`, or 503 `pod_unavailable` when the pod server cannot be reached or
/// breaks off.
///
/// The request is always a `GET`, even for `HEAD`: the card is read in full
/// so that [`card_names_owner`] can judge it, and a `HEAD` is then answered
/// with the length and no body.
async fn fetch_profile(
    shared: &Shared,
    head: &RequestHead,
    directory: &Directory,
    owner: &DidNostr,
) -> Result<Card, Refusal> {
    let not_found = || Refusal::not_found("profile_not_served");
    // Only the fixed fields: `Host` and `Connection: close` are added by
    // the request builder. No `Authorization`, no body, no conditional or
    // range field, and JSON-LD whatever the caller asked for.
    let request = Outgoing {
        method: "GET".to_owned(),
        target: head.target.clone(),
        headers: vec![("Accept", PROFILE_CONTENT_TYPE.to_owned())],
        host: directory.origin.authority.clone(),
        body: Vec::new(),
    };
    let upstream = Target::Tcp(shared.upstream.clone());
    let answer = exchange(&upstream, &request, shared.timeouts.upstream)
        .await
        .map_err(|_| Refusal::pod_unavailable())?;
    if answer.head.status != 200 {
        return Err(not_found());
    }
    let json_ld = single(&answer.head, "content-type")
        .ok()
        .flatten()
        .is_some_and(|v| v.eq_ignore_ascii_case(PROFILE_CONTENT_TYPE.as_bytes()));
    if !json_ld {
        return Err(not_found());
    }
    let etag = single(&answer.head, "etag").map_err(|Repeated| not_found())?;
    let last_modified = single(&answer.head, "last-modified").map_err(|Repeated| not_found())?;
    let (etag, last_modified) = (etag.map(<[u8]>::to_vec), last_modified.map(<[u8]>::to_vec));
    let mut body = read_limited(answer, PROFILE_MAX_BYTES, shared.timeouts.upstream)
        .await
        .map_err(|_| Refusal::pod_unavailable())?
        .ok_or_else(not_found)?;
    // The card's own address, from the canonical origin and the owner, the
    // way the clients derive it: the WebID without its fragment.
    let webid = profile_webid(&directory.origin.origin, owner);
    let card_url = webid.strip_suffix("#me").unwrap_or(&webid);
    if !card_names_owner(&body, owner, Some(card_url)) {
        return Err(Refusal::not_found("profile_not_owner"));
    }
    let length = len_u64(body.len());
    if head.method == "HEAD" {
        body.clear();
    }
    Ok(Card {
        length,
        etag,
        last_modified,
        body,
    })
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
    mut answer: crate::upstream::Answer,
    cors: &Cors,
) -> ConnectionEnd {
    let extra = cors.relay_fields(&mut answer.head);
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
    match relay_with(
        answer,
        conn,
        end,
        shared.timeouts.upstream,
        shared.timeouts.body,
        &extra,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{is_dropped_response_field, ResponseHead};

    /// Fields that act on the whole origin, or on the browser beyond the
    /// one answer, when a browser sees them on a same-origin answer.
    const ORIGIN_WIDE: [&str; 30] = [
        "Clear-Site-Data",
        "NEL",
        "Report-To",
        "Reporting-Endpoints",
        "Strict-Transport-Security",
        "Alt-Svc",
        "Accept-CH",
        "Critical-CH",
        "Set-Cookie",
        "Set-Cookie2",
        "Refresh",
        "Service-Worker-Allowed",
        "Content-Security-Policy",
        "Content-Security-Policy-Report-Only",
        "X-Content-Type-Options",
        "Cache-Control",
        "Expires",
        "Pragma",
        "Access-Control-Allow-Origin",
        "Access-Control-Allow-Credentials",
        "Access-Control-Expose-Headers",
        "Cross-Origin-Opener-Policy",
        "Cross-Origin-Embedder-Policy",
        "Cross-Origin-Resource-Policy",
        "Origin-Agent-Cluster",
        "Permissions-Policy",
        "Document-Policy",
        "Timing-Allow-Origin",
        "SourceMap",
        "X-Unknown-To-The-Gate",
    ];

    #[test]
    fn the_relayed_fields_are_exactly_the_documented_list() {
        let mut sorted = POD_RELAYED_FIELDS;
        sorted.sort_unstable();
        assert_eq!(sorted, POD_RELAYED_FIELDS, "sorted, so a duplicate shows");
        for pair in POD_RELAYED_FIELDS.windows(2) {
            assert_ne!(pair[0], pair[1], "{} listed twice", pair[0]);
        }
        for name in POD_RELAYED_FIELDS {
            assert_eq!(name, name.to_ascii_lowercase(), "{name} in lower case");
            assert!(is_pod_relayed_field(name), "{name} kept");
            assert!(
                is_pod_relayed_field(&name.to_ascii_uppercase()),
                "{name} kept in upper case"
            );
            // `relay` would drop it anyway, and silently: only the framing
            // input may be both listed and dropped.
            assert_eq!(
                is_dropped_response_field(name),
                name == "content-length",
                "{name}: listed fields reach the caller"
            );
        }
        for (set, _) in POD_ANSWER_FIELDS {
            assert!(!is_pod_relayed_field(set), "{set} is the gate's to set");
        }
    }

    #[test]
    fn origin_wide_and_unknown_fields_are_not_relayed() {
        for name in ["Stratum-Busy", "Stratum-Hold"] {
            assert!(!is_pod_relayed_field(name), "{name} dropped");
        }
        for name in ORIGIN_WIDE {
            assert!(!is_pod_relayed_field(name), "{name} dropped");
            assert!(
                !is_pod_relayed_field(&name.to_ascii_lowercase()),
                "{name} dropped in lower case"
            );
        }
        // No prefix or substring match: a listed name with more around it
        // is another field.
        for name in ["ETag2", "X-ETag", "Link-Template", "Content-Type ", ""] {
            assert!(!is_pod_relayed_field(name), "{name:?} dropped");
        }
    }

    #[test]
    fn confining_keeps_listed_fields_in_order_then_adds_the_gates_three() {
        let mut headers: Vec<(String, Vec<u8>)> = vec![
            ("Content-Type".to_owned(), b"text/html".to_vec()),
            ("content-length".to_owned(), b"2".to_vec()),
            ("Cache-Control".to_owned(), b"public".to_vec()),
            ("ETag".to_owned(), b"\"e\"".to_vec()),
            ("Link".to_owned(), b"<a.acl>; rel=\"acl\"".to_vec()),
            ("link".to_owned(), b"<b>; rel=\"type\"".to_vec()),
        ];
        headers.extend(
            ORIGIN_WIDE
                .iter()
                .map(|name| ((*name).to_owned(), b"x".to_vec())),
        );
        let mut head = ResponseHead {
            status: 200,
            headers,
        };
        confine_pod_answer(&mut head);
        let got: Vec<(&str, &[u8])> = head
            .headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_slice()))
            .collect();
        let want: [(&str, &[u8]); 8] = [
            ("Content-Type", b"text/html"),
            ("content-length", b"2"),
            ("ETag", b"\"e\""),
            ("Link", b"<a.acl>; rel=\"acl\""),
            ("link", b"<b>; rel=\"type\""),
            ("X-Content-Type-Options", b"nosniff"),
            ("Content-Security-Policy", b"sandbox"),
            ("Cache-Control", b"no-store"),
        ];
        assert_eq!(got, want);
    }

    #[test]
    fn a_refusal_is_json_that_is_not_to_be_sniffed() {
        let refusal = Refusal::new(404, "not_found", "no such resource", "not_found");
        for framing in [Framing::WithBody, Framing::HeadOnly] {
            let raw = refusal.encode(framing);
            let text = String::from_utf8(raw).expect("UTF-8");
            let (head, _) = text.split_once("\r\n\r\n").expect("a head");
            let sniff: Vec<&str> = head
                .lines()
                .filter(|line| {
                    line.to_ascii_lowercase()
                        .starts_with("x-content-type-options:")
                })
                .collect();
            assert_eq!(sniff, ["X-Content-Type-Options: nosniff"], "{framing:?}");
            assert!(
                head.contains("\r\nContent-Type: application/json\r\n"),
                "{framing:?}: JSON"
            );
        }
    }
}
