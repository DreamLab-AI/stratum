//! One member's listener: authorising, budgeting, forwarding and metering.
//!
//! Everything from the socket is hostile. The member is the socket the
//! request arrived on; the request's model selects a configured route and
//! nothing else, and no header or field of the request is read for who is
//! asking. Bodies are held in memory for the life of the request and are
//! never logged or stored.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::fmt;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use http_body_util::{BodyExt as _, Full, LengthLimitError, Limited};
use hyper::body::{Body, Bytes, Frame, Incoming};
use hyper::header::{self, HeaderName, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::{json, Map, Value};
use tokio::net::UnixListener;
use tokio::sync::{mpsc, watch, OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

use crate::config::{Api, AuthStyle, Config, Locality, Member, Model, Route};
use crate::consent::{Consents, Verdict};
use crate::ledger::{Ask, Hold, Ledger, Prices, Refusal};
use crate::meter::{self, Lines};
use crate::upstream::Dialer;

/// Largest request head hyper will buffer, in bytes.
const MAX_HEAD_BYTES: usize = 64 * 1024;
/// Time added to the sum of the request limits for the whole connection, to
/// cover writing the answer to a client that reads slowly.
const WRITE_ALLOWANCE: Duration = Duration::from_secs(30);
/// The Anthropic API version sent when the member names none.
const ANTHROPIC_VERSION: &str = "2023-06-01";
/// Pieces of a streamed answer waiting for the member to read them.
const STREAM_BACKLOG: usize = 16;
/// The request headers of a member that reach an upstream.
const FORWARDED_REQUEST_HEADERS: [&str; 3] = ["accept", "anthropic-version", "anthropic-beta"];
/// The answer headers of an upstream that reach a member.
const FORWARDED_ANSWER_HEADERS: [&str; 5] = [
    "content-type",
    "content-encoding",
    "retry-after",
    "request-id",
    "x-request-id",
];

/// What every listener shares.
#[derive(Debug)]
pub(crate) struct Shared {
    pub(crate) config: Config,
    pub(crate) ledger: Arc<Ledger>,
    pub(crate) consents: Consents,
    pub(crate) dialer: Dialer,
    /// A model name of an API to its route and its place in that route.
    pub(crate) models: BTreeMap<(Api, String), (usize, usize)>,
    /// One per member, in the configuration's order.
    pub(crate) in_flight: Vec<Arc<Semaphore>>,
}

impl Shared {
    pub(crate) fn new(
        config: Config,
        ledger: Arc<Ledger>,
        consents: Consents,
        dialer: Dialer,
    ) -> Self {
        let mut models = BTreeMap::new();
        for (route_index, route) in config.routes.iter().enumerate() {
            for (model_index, model) in route.models.iter().enumerate() {
                models.insert((route.api, model.name.clone()), (route_index, model_index));
            }
        }
        let in_flight = config
            .members
            .iter()
            .map(|_| Arc::new(Semaphore::new(config.limits.max_in_flight_per_member)))
            .collect();
        Self {
            config,
            ledger,
            consents,
            dialer,
            models,
            in_flight,
        }
    }
}

/// A streamed answer was cut: the member's connection is closed without the
/// end of the body, so the client sees an incomplete answer, not a short one.
#[derive(Debug)]
pub(crate) struct Cut;

impl fmt::Display for Cut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the upstream's answer was cut")
    }
}

impl std::error::Error for Cut {}

/// An answer's body: whole, or pieces of an upstream's stream.
#[derive(Debug)]
pub(crate) enum Answer {
    Whole(Full<Bytes>),
    Stream(mpsc::Receiver<Result<Bytes, Cut>>),
}

impl Body for Answer {
    type Data = Bytes;
    type Error = Cut;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Cut>>> {
        match self.get_mut() {
            Self::Whole(full) => Pin::new(full)
                .poll_frame(cx)
                .map_err(|never| match never {}),
            Self::Stream(pieces) => pieces
                .poll_recv(cx)
                .map(|piece| piece.map(|piece| piece.map(Frame::data))),
        }
    }
}

type Reply = Response<Answer>;

/// Accepts connections on one member's socket until `shutdown` changes.
/// `alive` is held by every task this starts, so the gateway can wait for
/// them to end.
pub(crate) async fn serve(
    listener: UnixListener,
    shared: Arc<Shared>,
    member: usize,
    connections: Arc<Semaphore>,
    mut shutdown: watch::Receiver<bool>,
    alive: mpsc::Sender<()>,
) {
    let limits = &shared.config.limits;
    let lifetime = limits.header_timeout()
        + limits.body_timeout()
        + limits.request_timeout()
        + WRITE_ALLOWANCE;
    let header_timeout = limits.header_timeout();
    loop {
        // The permit comes first, so a flood waits in the kernel's backlog
        // instead of becoming tasks.
        let permit = tokio::select! {
            permit = Arc::clone(&connections).acquire_owned() => match permit {
                Ok(permit) => permit,
                Err(_) => return,
            },
            _ = shutdown.changed() => return,
        };
        let stream = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => stream,
                Err(error) => {
                    tracing::warn!(kind = ?error.kind(), "accept failed");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
            _ = shutdown.changed() => return,
        };
        let shared = Arc::clone(&shared);
        let mut stop = shutdown.clone();
        let alive = alive.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let mut builder = http1::Builder::new();
            builder
                .timer(TokioTimer::new())
                .header_read_timeout(header_timeout)
                .keep_alive(false)
                .max_buf_size(MAX_HEAD_BYTES);
            let service = {
                let shared = Arc::clone(&shared);
                let stop = stop.clone();
                let alive = alive.clone();
                service_fn(move |request| {
                    let call = Call {
                        shared: Arc::clone(&shared),
                        member,
                        stop: stop.clone(),
                        alive: alive.clone(),
                    };
                    async move { Ok::<_, Infallible>(call.handle(request).await) }
                })
            };
            let connection = builder.serve_connection(TokioIo::new(stream), service);
            // Dropping the connection drops the request in hand, which
            // settles its reservation.
            tokio::select! {
                _ = tokio::time::timeout(lifetime, connection) => {}
                _ = stop.changed() => {}
            }
        });
    }
}

fn json_reply(status: StatusCode, body: &Value) -> Reply {
    let bytes = serde_json::to_vec(body).expect("a JSON value always serialises");
    let mut response = Response::new(Answer::Whole(Full::new(Bytes::from(bytes))));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

/// A refusal in a shape both client families read: `error.message`, with
/// `error.type` and `error.code` holding the gateway's code.
fn refuse(status: StatusCode, code: &str, message: &str, detail: Option<Value>) -> Reply {
    let mut body = json!({
        "type": "error",
        "error": {"type": code, "code": code, "message": message},
    });
    if let Some(detail) = detail {
        body["stratum"] = detail;
    }
    json_reply(status, &body)
}

fn method_not_allowed(allow: &'static str) -> Reply {
    let mut response = refuse(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "method not allowed",
        None,
    );
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static(allow));
    response
}

fn budget_refusal(refusal: &Refusal) -> Reply {
    let message = format!(
        "budget {} is exhausted: {} used and {} reserved of {} {}, and this request would \
         reserve {}; it resets at {}",
        refusal.budget,
        refusal.used,
        refusal.reserved,
        refusal.limit,
        refusal.limit_kind,
        refusal.requested,
        refusal.resets_at
    );
    let mut response = refuse(
        StatusCode::TOO_MANY_REQUESTS,
        "budget_exhausted",
        &message,
        Some(json!({
            "budget": refusal.budget,
            "period": refusal.period.as_str(),
            "limit_kind": refusal.limit_kind,
            "limit": refusal.limit,
            "used": refusal.used,
            "reserved": refusal.reserved,
            "requested": refusal.requested,
            "resets_at": refusal.resets_at,
        })),
    );
    let headers = response.headers_mut();
    headers.insert(header::RETRY_AFTER, HeaderValue::from(refusal.retry_after));
    // Both client families' SDKs stop retrying on this.
    headers.insert("x-should-retry", HeaderValue::from_static("false"));
    response
}

/// Which upstream call a request is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Endpoint {
    ChatCompletions,
    Messages,
    CountTokens,
}

impl Endpoint {
    fn api(self) -> Api {
        match self {
            Self::ChatCompletions => Api::Openai,
            Self::Messages | Self::CountTokens => Api::Anthropic,
        }
    }

    /// The path after the route's base URL.
    fn suffix(self) -> &'static str {
        match self {
            Self::ChatCompletions => "/chat/completions",
            Self::Messages => "/v1/messages",
            Self::CountTokens => "/v1/messages/count_tokens",
        }
    }

    /// Whether the call generates tokens, and so is budgeted and metered.
    fn metered(self) -> bool {
        !matches!(self, Self::CountTokens)
    }

    fn name(self) -> &'static str {
        match self {
            Self::ChatCompletions => "chat_completions",
            Self::Messages => "messages",
            Self::CountTokens => "count_tokens",
        }
    }
}

/// How the member asked for the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Delivery {
    /// One body, read whole before it is forwarded.
    Whole,
    /// Server-sent events, forwarded as they arrive.
    Stream,
}

/// A request shaped for its upstream.
struct Shaped {
    body: Vec<u8>,
    delivery: Delivery,
    /// The output tokens to reserve: the output limit times `n`.
    output_tokens: u64,
}

/// One request on one member's socket.
struct Call {
    shared: Arc<Shared>,
    member: usize,
    stop: watch::Receiver<bool>,
    alive: mpsc::Sender<()>,
}

impl Call {
    fn member(&self) -> &Member {
        &self.shared.config.members[self.member]
    }

    async fn handle(self, request: Request<Incoming>) -> Reply {
        let path = request.uri().path().to_owned();
        let endpoint = match path.as_str() {
            "/v1/chat/completions" => Some(Endpoint::ChatCompletions),
            "/v1/messages" => Some(Endpoint::Messages),
            "/v1/messages/count_tokens" => Some(Endpoint::CountTokens),
            _ => None,
        };
        if let Some(endpoint) = endpoint {
            if request.method() != Method::POST {
                return method_not_allowed("POST");
            }
            return self.forward(endpoint, request).await;
        }
        let answer = match path.as_str() {
            "/healthz" => Some(json_reply(StatusCode::OK, &json!({"ok": true}))),
            "/readyz" => Some(self.readyz()),
            "/v1/models" => Some(self.models()),
            "/stratum/usage" => Some(json_reply(
                StatusCode::OK,
                &self
                    .shared
                    .ledger
                    .report(&self.member().id, &self.member().budgets),
            )),
            _ => None,
        };
        match answer {
            Some(_) if request.method() != Method::GET => method_not_allowed("GET"),
            Some(answer) => answer,
            None => refuse(StatusCode::NOT_FOUND, "not_found", "no such endpoint", None),
        }
    }

    fn readyz(&self) -> Reply {
        let ledger = self.shared.ledger.writable();
        let consent = self.shared.consents.refresh().is_none();
        let ready = ledger && consent;
        let status = if ready {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        };
        json_reply(
            status,
            &json!({"ready": ready, "ledger": ledger, "consent": consent}),
        )
    }

    /// Whether the member may use `route` now, or why not.
    fn usable(&self, route: &Route) -> Verdict {
        match route.locality {
            Locality::Local => Verdict::Recorded,
            Locality::Remote => self.shared.consents.verdict(&self.member().id, route),
        }
    }

    fn models(&self) -> Reply {
        let config = &self.shared.config;
        let mut data = Vec::new();
        for route in config.granted(self.member()) {
            if self.usable(route) != Verdict::Recorded {
                continue;
            }
            for model in &route.models {
                data.push(json!({
                    "id": model.name,
                    "object": "model",
                    "type": "model",
                    "display_name": model.name,
                    "owned_by": route.name,
                    "api": route.api.as_str(),
                    "locality": route.locality.as_str(),
                }));
            }
        }
        let first = data.first().map(|model| model["id"].clone());
        let last = data.last().map(|model| model["id"].clone());
        json_reply(
            StatusCode::OK,
            &json!({
                "object": "list",
                "data": data,
                "has_more": false,
                "first_id": first,
                "last_id": last,
            }),
        )
    }

    /// The route and model a request's `model` selects for this member.
    fn select(&self, api: Api, name: &str) -> Option<(&Route, &Model)> {
        let &(route_index, model_index) = self.shared.models.get(&(api, name.to_owned()))?;
        if !self.member().routes.contains(&route_index) {
            return None;
        }
        let route = &self.shared.config.routes[route_index];
        Some((route, &route.models[model_index]))
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one request's checks, in the order the contract lists them"
    )]
    async fn forward(self, endpoint: Endpoint, request: Request<Incoming>) -> Reply {
        let shared = Arc::clone(&self.shared);
        let limits = &shared.config.limits;
        let member = self.member().id.clone();
        let short = &member[..8];
        let refused = |code: &'static str| {
            tracing::info!(
                member = short,
                endpoint = endpoint.name(),
                decision = code,
                "refused"
            );
        };

        let Ok(slot) = Arc::clone(&shared.in_flight[self.member]).try_acquire_owned() else {
            refused("too_many_requests");
            let mut response = refuse(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_requests",
                "too many requests in flight for this member",
                None,
            );
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
            return response;
        };
        if endpoint.metered() && !shared.ledger.writable() {
            refused("ledger_unavailable");
            return refuse(
                StatusCode::SERVICE_UNAVAILABLE,
                "ledger_unavailable",
                "usage cannot be recorded, so no request is sent",
                None,
            );
        }

        let (parts, body) = request.into_parts();
        let declared = parts
            .headers
            .get(header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok());
        let most = u64::try_from(limits.max_request_bytes).unwrap_or(u64::MAX);
        if declared.is_some_and(|length| length > most) {
            refused("request_too_large");
            return too_large();
        }
        let body = match read_request(body, limits.max_request_bytes, limits.body_timeout()).await {
            Ok(body) => body,
            Err(refusal) => {
                refused("unreadable_request");
                return refusal;
            }
        };
        let Ok(Value::Object(mut fields)) = serde_json::from_slice::<Value>(&body) else {
            refused("invalid_request");
            return invalid_request("the body must be a JSON object");
        };
        drop(body);
        let Some(name) = fields.get("model").and_then(Value::as_str) else {
            refused("invalid_request");
            return invalid_request("the body must name a model");
        };

        // Unknown, not granted and wrong API are one answer: a member
        // learns nothing of routes that are not theirs.
        let Some((route, model)) = self.select(endpoint.api(), name) else {
            refused("model_not_found");
            return refuse(
                StatusCode::NOT_FOUND,
                "model_not_found",
                "no route granted to this member offers that model on this endpoint",
                None,
            );
        };
        match self.usable(route) {
            Verdict::Recorded => {}
            Verdict::Missing => {
                refused("consent_required");
                let message = format!(
                    "route {} is remote and carries data of class {}; no consent is recorded \
                     for this member",
                    route.name, route.data_class
                );
                return refuse(
                    StatusCode::FORBIDDEN,
                    "consent_required",
                    &message,
                    Some(json!({"route": route.name, "data_class": route.data_class})),
                );
            }
            Verdict::Unavailable => {
                refused("consent_unavailable");
                return refuse(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "consent_unavailable",
                    "consent records cannot be read, so no remote route is used",
                    None,
                );
            }
        }

        let outgoing = match shape(endpoint, route, model, &mut fields) {
            Ok(outgoing) => outgoing,
            Err(message) => {
                refused("invalid_request");
                return invalid_request(&message);
            }
        };
        let hold = if endpoint.metered() {
            let ask = Ask {
                member: &member,
                budgets: &self.member().budgets,
                route: &route.name,
                model: &model.name,
                input_tokens: u64::try_from(outgoing.body.len()).unwrap_or(u64::MAX),
                output_tokens: outgoing.output_tokens,
                prices: Prices {
                    input: model.input_price,
                    output: model.output_price,
                },
            };
            match shared.ledger.reserve(&ask) {
                Ok(hold) => Some(hold),
                Err(refusal) => {
                    refused("budget_exhausted");
                    return budget_refusal(&refusal);
                }
            }
        } else {
            None
        };

        let exchange = Exchange {
            shared: Arc::clone(&shared),
            route,
            endpoint,
            member: short,
            hold,
            deadline: Instant::now() + limits.request_timeout(),
        };
        let delivery = outgoing.delivery;
        let upstream = build_request(route, endpoint, &parts, outgoing.body);
        exchange
            .run(
                upstream,
                delivery,
                slot,
                self.stop.clone(),
                self.alive.clone(),
            )
            .await
    }
}

fn too_large() -> Reply {
    refuse(
        StatusCode::PAYLOAD_TOO_LARGE,
        "request_too_large",
        "request body too large",
        None,
    )
}

fn invalid_request(message: &str) -> Reply {
    refuse(StatusCode::BAD_REQUEST, "invalid_request", message, None)
}

/// The request's body, within the size and time limits, or the refusal.
async fn read_request(body: Incoming, most: usize, within: Duration) -> Result<Bytes, Reply> {
    match tokio::time::timeout(within, Limited::new(body, most).collect()).await {
        Ok(Ok(collected)) => Ok(collected.to_bytes()),
        Ok(Err(error)) if error.downcast_ref::<LengthLimitError>().is_some() => Err(too_large()),
        Ok(Err(_)) => Err(invalid_request("unreadable request body")),
        Err(_) => Err(refuse(
            StatusCode::REQUEST_TIMEOUT,
            "request_timeout",
            "request body too slow",
            None,
        )),
    }
}

/// A whole number in a request field, if the field is present.
fn whole(fields: &Map<String, Value>, field: &str) -> Result<Option<u64>, String> {
    match fields.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("{field} must be a whole number")),
    }
}

/// Rewrites the request for its upstream: the upstream's model name, an
/// output limit within the route's, and usage asked for on an `OpenAI`
/// stream. The body is serialised again, so its key order is not kept.
fn shape(
    endpoint: Endpoint,
    route: &Route,
    model: &Model,
    fields: &mut Map<String, Value>,
) -> Result<Shaped, String> {
    fields.insert("model".to_owned(), Value::String(model.upstream.clone()));
    if !endpoint.metered() {
        let body = serde_json::to_vec(fields).map_err(|_| "unserialisable body".to_owned())?;
        return Ok(Shaped {
            body,
            delivery: Delivery::Whole,
            output_tokens: 0,
        });
    }
    let asked = match endpoint {
        Endpoint::ChatCompletions => {
            whole(fields, "max_tokens")?.max(whole(fields, "max_completion_tokens")?)
        }
        Endpoint::Messages | Endpoint::CountTokens => whole(fields, "max_tokens")?,
    };
    let limit = match asked {
        Some(asked) if asked > route.max_output_tokens => {
            return Err(format!(
                "max_tokens {asked} is above this route's limit of {}",
                route.max_output_tokens
            ));
        }
        Some(asked) => asked,
        None => {
            // Written in, so the reservation is a limit the upstream is
            // asked to keep.
            fields.insert(
                route.max_tokens_field.as_str().to_owned(),
                Value::from(route.max_output_tokens),
            );
            route.max_output_tokens
        }
    };
    let choices = match endpoint {
        Endpoint::ChatCompletions => whole(fields, "n")?.unwrap_or(1),
        Endpoint::Messages | Endpoint::CountTokens => 1,
    };
    if choices == 0 {
        return Err("n must be at least 1".to_owned());
    }
    let stream = fields.get("stream").and_then(Value::as_bool) == Some(true);
    if stream && endpoint == Endpoint::ChatCompletions && route.stream_usage {
        let options = fields
            .entry("stream_options")
            .or_insert_with(|| Value::Object(Map::new()));
        if !options.is_object() {
            *options = Value::Object(Map::new());
        }
        options["include_usage"] = Value::Bool(true);
    }
    let body = serde_json::to_vec(fields).map_err(|_| "unserialisable body".to_owned())?;
    Ok(Shaped {
        body,
        delivery: if stream {
            Delivery::Stream
        } else {
            Delivery::Whole
        },
        output_tokens: limit.saturating_mul(choices),
    })
}

/// The `Host` value for a route: the name, with the port when it is not the
/// scheme's own, and an IPv6 address in brackets.
fn host_header(route: &Route) -> String {
    let host = if route.host.contains(':') {
        format!("[{}]", route.host)
    } else {
        route.host.clone()
    };
    let default = if route.tls { 443 } else { 80 };
    if route.port == default {
        host
    } else {
        format!("{host}:{}", route.port)
    }
}

/// The request sent upstream. From the member it carries the body and three
/// headers; everything else, the key included, comes from the route.
fn build_request(
    route: &Route,
    endpoint: Endpoint,
    parts: &hyper::http::request::Parts,
    body: Vec<u8>,
) -> Request<Full<Bytes>> {
    let mut target = format!("{}{}", route.path_prefix, endpoint.suffix());
    if let Some(query) = parts.uri.query() {
        target.push('?');
        target.push_str(query);
    }
    let mut request = Request::new(Full::new(Bytes::from(body)));
    *request.method_mut() = Method::POST;
    // A member's query cannot break out of the target: hyper parsed it.
    *request.uri_mut() = target.parse().unwrap_or_else(|_| {
        format!("{}{}", route.path_prefix, endpoint.suffix())
            .parse()
            .expect("a configured path prefix and a fixed suffix form a URI")
    });
    let headers = request.headers_mut();
    if let Ok(host) = HeaderValue::from_str(&host_header(route)) {
        headers.insert(header::HOST, host);
    }
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    // The answer is read for usage, so it must not be compressed.
    headers.insert(
        header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    headers.insert(
        header::USER_AGENT,
        HeaderValue::from_static(concat!("stratum-gateway/", env!("CARGO_PKG_VERSION"))),
    );
    for name in FORWARDED_REQUEST_HEADERS {
        if let Some(value) = parts.headers.get(name) {
            headers.insert(HeaderName::from_static(name), value.clone());
        }
    }
    if route.api == Api::Anthropic && !headers.contains_key("anthropic-version") {
        headers.insert(
            "anthropic-version",
            HeaderValue::from_static(ANTHROPIC_VERSION),
        );
    }
    if let Some(key) = &route.key {
        let (name, text) = match route.auth {
            AuthStyle::Bearer => (header::AUTHORIZATION, format!("Bearer {}", key.expose())),
            AuthStyle::XApiKey => (
                HeaderName::from_static("x-api-key"),
                key.expose().to_owned(),
            ),
        };
        // Validated as visible ASCII when the key file was read.
        if let Ok(mut value) = HeaderValue::from_str(&text) {
            value.set_sensitive(true);
            headers.insert(name, value);
        }
    }
    request
}

/// One authorised request's exchange with its upstream.
struct Exchange<'a> {
    shared: Arc<Shared>,
    route: &'a Route,
    endpoint: Endpoint,
    member: &'a str,
    hold: Option<Hold>,
    deadline: Instant,
}

impl Exchange<'_> {
    fn log(&self, status: StatusCode, decision: &'static str) {
        tracing::info!(
            member = self.member,
            endpoint = self.endpoint.name(),
            route = %self.route.name,
            status = status.as_u16(),
            decision,
            "request"
        );
    }

    fn fail(&self, status: StatusCode, code: &'static str, message: &str) -> Reply {
        self.log(status, code);
        refuse(status, code, message, None)
    }

    /// Whether `bytes` hold the route's key.
    fn leaks(&self, bytes: &[u8]) -> bool {
        self.route
            .key
            .as_ref()
            .is_some_and(|key| meter::contains(bytes, key.expose().as_bytes()))
    }

    async fn run(
        mut self,
        request: Request<Full<Bytes>>,
        delivery: Delivery,
        slot: OwnedSemaphorePermit,
        stop: watch::Receiver<bool>,
        alive: mpsc::Sender<()>,
    ) -> Reply {
        let limits = &self.shared.config.limits;
        let mut sender = match self.shared.dialer.connect(self.route).await {
            Ok(sender) => sender,
            Err(why) => {
                tracing::warn!(route = %self.route.name, reason = why.reason(), "upstream unreachable");
                return self.fail(
                    StatusCode::BAD_GATEWAY,
                    "upstream_unreachable",
                    why.reason(),
                );
            }
        };
        if let Some(hold) = &mut self.hold {
            hold.sent();
        }
        let wait = limits
            .response_timeout()
            .min(self.deadline.saturating_duration_since(Instant::now()));
        let response = match tokio::time::timeout(wait, sender.send_request(request)).await {
            Ok(Ok(response)) => response,
            Ok(Err(_)) => {
                // Closed without an answer: nothing is known to have been
                // generated, so nothing is charged.
                if let Some(hold) = self.hold.take() {
                    hold.release();
                }
                return self.fail(
                    StatusCode::BAD_GATEWAY,
                    "upstream_error",
                    "the upstream closed the connection without an answer",
                );
            }
            // Charged the estimate when the reservation drops: the upstream
            // may still be generating.
            Err(_) => {
                return self.fail(
                    StatusCode::GATEWAY_TIMEOUT,
                    "upstream_timeout",
                    "the upstream did not answer in time",
                );
            }
        };
        let (head, body) = response.into_parts();
        let status = head.status;
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            if let Some(hold) = self.hold.take() {
                hold.release();
            }
            tracing::warn!(route = %self.route.name, status = status.as_u16(), "the upstream refused the route's key");
            return self.fail(
                StatusCode::BAD_GATEWAY,
                "upstream_auth_failed",
                "the upstream refused this route's credentials; tell the node's operator",
            );
        }
        let event_stream = head
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.trim_start().starts_with("text/event-stream"));
        if status.is_success() && delivery == Delivery::Stream && event_stream {
            self.log(status, "streaming");
            return self.pump(&head, body, slot, stop, alive);
        }
        self.whole(&head, body).await
    }

    /// Reads a whole answer, meters it, and forwards it unless it holds the
    /// route's key.
    async fn whole(mut self, head: &hyper::http::response::Parts, body: Incoming) -> Reply {
        let limits = &self.shared.config.limits;
        let status = head.status;
        let idle = limits.stream_idle();
        let most = limits.max_response_bytes;
        let collected = self.collect(body, most, idle).await;
        if !status.is_success() {
            // An upstream's refusal is not billed.
            if let Some(hold) = self.hold.take() {
                hold.release();
            }
        }
        let bytes = match collected {
            Ok(bytes) => bytes,
            Err(Collect::TooLarge) => {
                return self.fail(
                    StatusCode::BAD_GATEWAY,
                    "upstream_error",
                    "the upstream's answer was too large",
                )
            }
            Err(Collect::Timeout) => {
                return self.fail(
                    StatusCode::GATEWAY_TIMEOUT,
                    "upstream_timeout",
                    "the upstream stopped answering",
                )
            }
            Err(Collect::Broken) => {
                return self.fail(
                    StatusCode::BAD_GATEWAY,
                    "upstream_error",
                    "the upstream's answer ended early",
                )
            }
        };
        if let Some(hold) = &mut self.hold {
            let reported = meter::from_body(self.route.api, &bytes);
            if let Some(tokens) = reported.input {
                hold.report_input(tokens);
            }
            if let Some(tokens) = reported.output {
                hold.report_output(tokens);
            }
        }
        if self.leaks(&bytes) {
            tracing::error!(route = %self.route.name, "an upstream answer held the route's key and was withheld");
            return self.fail(
                StatusCode::BAD_GATEWAY,
                "upstream_error",
                "the upstream's answer was withheld",
            );
        }
        self.log(status, "forwarded");
        let mut response = Response::new(Answer::Whole(Full::new(bytes)));
        *response.status_mut() = status;
        copy_answer_headers(&head.headers, response.headers_mut());
        response
    }

    /// Reads a whole answer, counting its bytes against the reservation.
    async fn collect(
        &mut self,
        mut body: Incoming,
        most: usize,
        idle: Duration,
    ) -> Result<Bytes, Collect> {
        let mut bytes = Vec::new();
        loop {
            let until = self.deadline.min(Instant::now() + idle);
            let frame = match tokio::time::timeout_at(until, body.frame()).await {
                Err(_) => return Err(Collect::Timeout),
                Ok(None) => return Ok(Bytes::from(bytes)),
                Ok(Some(Err(_))) => return Err(Collect::Broken),
                Ok(Some(Ok(frame))) => frame,
            };
            let Ok(data) = frame.into_data() else {
                continue;
            };
            if let Some(hold) = &mut self.hold {
                hold.received(u64::try_from(data.len()).unwrap_or(u64::MAX));
            }
            if bytes.len() + data.len() > most {
                return Err(Collect::TooLarge);
            }
            bytes.extend_from_slice(&data);
        }
    }

    /// Starts the task that carries a streamed answer to the member, and
    /// returns the response that reads from it. The task owns the
    /// reservation and settles it when the stream ends, however it ends.
    fn pump(
        mut self,
        head: &hyper::http::response::Parts,
        mut body: Incoming,
        slot: OwnedSemaphorePermit,
        mut stop: watch::Receiver<bool>,
        alive: mpsc::Sender<()>,
    ) -> Reply {
        let (pieces, answer) = mpsc::channel(STREAM_BACKLOG);
        let mut response = Response::new(Answer::Stream(answer));
        *response.status_mut() = head.status;
        copy_answer_headers(&head.headers, response.headers_mut());
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));

        let limits = &self.shared.config.limits;
        let idle = limits.stream_idle();
        let most = limits.max_stream_bytes;
        let mut lines = Lines::new(self.route.api, limits.max_line_bytes);
        let route = self.route.clone();
        let mut hold = self.hold.take();
        let deadline = self.deadline;
        tokio::spawn(async move {
            let _slot = slot;
            let _alive = alive;
            let leaks = |bytes: &[u8]| {
                route
                    .key
                    .as_ref()
                    .is_some_and(|key| meter::contains(bytes, key.expose().as_bytes()))
            };
            let mut total: u64 = 0;
            let cut = loop {
                let until = deadline.min(Instant::now() + idle);
                let frame = tokio::select! {
                    frame = tokio::time::timeout_at(until, body.frame()) => frame,
                    _ = stop.changed() => break Some("shutdown"),
                    () = pieces.closed() => break Some("the member went away"),
                };
                let data = match frame {
                    Err(_) => break Some("the upstream went silent"),
                    Ok(None) => break None,
                    Ok(Some(Err(_))) => break Some("the upstream's stream broke"),
                    Ok(Some(Ok(frame))) => match frame.into_data() {
                        Ok(data) => data,
                        Err(_) => continue,
                    },
                };
                let length = u64::try_from(data.len()).unwrap_or(u64::MAX);
                total = total.saturating_add(length);
                let ready = lines.push(&data);
                if let Some(hold) = &mut hold {
                    hold.received(length);
                    let reported = lines.reported();
                    if let Some(tokens) = reported.input {
                        hold.report_input(tokens);
                    }
                    if let Some(tokens) = reported.output {
                        hold.report_output(tokens);
                    }
                }
                if leaks(&ready) {
                    break Some("a line held the route's key");
                }
                if total > most {
                    break Some("the stream passed max_stream_bytes");
                }
                if !ready.is_empty() && pieces.send(Ok(Bytes::from(ready))).await.is_err() {
                    break Some("the member went away");
                }
            };
            match cut {
                None => {
                    let rest = lines.finish();
                    if let Some(hold) = &mut hold {
                        let reported = lines.reported();
                        if let Some(tokens) = reported.input {
                            hold.report_input(tokens);
                        }
                        if let Some(tokens) = reported.output {
                            hold.report_output(tokens);
                        }
                    }
                    if !rest.is_empty() && !leaks(&rest) {
                        let _ = pieces.send(Ok(Bytes::from(rest))).await;
                    }
                }
                Some(why) => {
                    tracing::warn!(route = %route.name, why, "stream cut");
                    let _ = pieces.send(Err(Cut)).await;
                }
            }
            // Settles from the last report, or the estimate.
            drop(hold);
        });
        response
    }
}

/// Why a whole answer could not be read.
#[derive(Debug, Clone, Copy)]
enum Collect {
    TooLarge,
    Timeout,
    Broken,
}

fn copy_answer_headers(from: &hyper::HeaderMap, to: &mut hyper::HeaderMap) {
    for name in FORWARDED_ANSWER_HEADERS {
        if let Some(value) = from.get(name) {
            to.insert(HeaderName::from_static(name), value.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::MaxTokensField;

    fn route(api: Api) -> (Route, Model) {
        let model = Model {
            name: "fast".to_owned(),
            upstream: "vendor-model-7".to_owned(),
            input_price: 0,
            output_price: 0,
        };
        let route = Route {
            name: "r".to_owned(),
            api,
            locality: Locality::Local,
            data_class: "internal".to_owned(),
            tls: false,
            host: "127.0.0.1".to_owned(),
            port: 8085,
            path_prefix: "/v1".to_owned(),
            plaintext_lan: false,
            key: None,
            auth: AuthStyle::Bearer,
            models: vec![model.clone()],
            max_output_tokens: 1000,
            stream_usage: true,
            max_tokens_field: MaxTokensField::MaxTokens,
        };
        (route, model)
    }

    fn shape_for(endpoint: Endpoint, body: Value) -> Result<(Value, Shaped), String> {
        let (route, model) = route(endpoint.api());
        let Value::Object(mut fields) = body else {
            return Err("the test body is not an object".to_owned());
        };
        let shaped = shape(endpoint, &route, &model, &mut fields)?;
        let sent = serde_json::from_slice(&shaped.body).expect("the shaped body is JSON");
        Ok((sent, shaped))
    }

    #[test]
    fn the_model_is_renamed_and_a_missing_limit_is_written_in() {
        let (sent, shaped) = shape_for(
            Endpoint::ChatCompletions,
            json!({"model": "fast", "messages": []}),
        )
        .expect("shaped");
        assert_eq!(sent["model"], "vendor-model-7");
        assert_eq!(sent["max_tokens"], 1000, "the route's limit");
        assert_eq!(shaped.output_tokens, 1000);
        assert_eq!(shaped.delivery, Delivery::Whole);
        assert!(sent.get("stream_options").is_none(), "{sent}");
    }

    #[test]
    fn a_limit_is_kept_multiplied_by_n_and_refused_above_the_route() {
        let (sent, shaped) = shape_for(
            Endpoint::ChatCompletions,
            json!({"model": "fast", "max_completion_tokens": 200, "n": 3}),
        )
        .expect("shaped");
        assert_eq!(sent["max_completion_tokens"], 200);
        assert!(sent.get("max_tokens").is_none(), "nothing is written in");
        assert_eq!(shaped.output_tokens, 600, "200 for each of 3 choices");

        for body in [
            json!({"model": "fast", "max_tokens": 1001}),
            json!({"model": "fast", "max_tokens": 5, "max_completion_tokens": 1001}),
            json!({"model": "fast", "max_tokens": -1}),
            json!({"model": "fast", "max_tokens": "many"}),
            json!({"model": "fast", "n": 0}),
        ] {
            assert!(
                shape_for(Endpoint::ChatCompletions, body.clone()).is_err(),
                "{body}"
            );
        }
    }

    #[test]
    fn an_openai_stream_asks_for_usage_and_keeps_the_members_other_options() {
        let (sent, shaped) = shape_for(
            Endpoint::ChatCompletions,
            json!({"model": "fast", "stream": true, "stream_options": {"other": 1}}),
        )
        .expect("shaped");
        assert_eq!(shaped.delivery, Delivery::Stream);
        assert_eq!(
            sent["stream_options"],
            json!({"other": 1, "include_usage": true})
        );
        let (sent, _) = shaped_messages_stream();
        assert!(
            sent.get("stream_options").is_none(),
            "the anthropic API reports usage unasked: {sent}"
        );
    }

    fn shaped_messages_stream() -> (Value, Shaped) {
        shape_for(
            Endpoint::Messages,
            json!({"model": "fast", "stream": true, "max_tokens": 10}),
        )
        .expect("shaped")
    }

    #[test]
    fn counting_tokens_reserves_nothing_and_adds_no_limit() {
        let (sent, shaped) = shape_for(
            Endpoint::CountTokens,
            json!({"model": "fast", "messages": []}),
        )
        .expect("shaped");
        assert_eq!(sent, json!({"model": "vendor-model-7", "messages": []}));
        assert_eq!(shaped.output_tokens, 0);
    }

    #[test]
    fn the_host_header_names_a_port_only_when_it_is_not_the_default() {
        let (mut route, _) = route(Api::Openai);
        assert_eq!(host_header(&route), "127.0.0.1:8085");
        route.port = 80;
        assert_eq!(host_header(&route), "127.0.0.1");
        route.host = "::1".to_owned();
        route.tls = true;
        route.port = 8443;
        assert_eq!(host_header(&route), "[::1]:8443");
        route.port = 443;
        assert_eq!(host_header(&route), "[::1]");
    }
}
