//! One member's listener: authorising, budgeting, forwarding and metering.
//!
//! Everything from the socket is hostile. The member is the socket the
//! request arrived on; the request's model (or, for a tool route, the name in
//! the path `/mcp/<route>`) selects a configured route and nothing else, and
//! no header or field of the request is read for who is asking. Bodies are
//! held in memory for the life of the request and are never logged or stored.
//!
//! A request body is split into its top-level fields and no further (a tool
//! call's `params` is split once more, to check the tool's name), so the
//! memory it takes is about its own size whatever is nested inside it; the
//! bytes a member, and the node, may have in hand at once are bounded.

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
use serde::de::{self, DeserializeOwned, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{json, Value};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, watch, OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

use crate::config::{Api, AuthStyle, Config, Locality, Member, Model, Route};
use crate::consent::{Consents, Verdict};
use crate::decision::Spent;
use crate::ledger::{Ask, Charge, Clock, Hold, Ledger, Prices, Refusal};
use crate::meter::{self, Lines};
use crate::upstream::Dialer;

mod mcp;

/// Largest request head hyper will buffer, in bytes.
const MAX_HEAD_BYTES: usize = 64 * 1024;
/// Time added to the sum of the request limits for the whole connection, to
/// cover writing the answer to a client that reads slowly.
const WRITE_ALLOWANCE: Duration = Duration::from_secs(30);
/// The Anthropic API version sent when the member names none.
const ANTHROPIC_VERSION: &str = "2023-06-01";
/// Pieces of a streamed answer waiting for the member to read them.
const STREAM_BACKLOG: usize = 16;
/// The request headers of a member that reach an upstream as they are.
/// `anthropic-beta` reaches one only through [`allowed_beta`].
const FORWARDED_REQUEST_HEADERS: [&str; 2] = ["accept", "anthropic-version"];
/// Most top-level fields of a request body. Both APIs define a few dozen.
const MAX_FIELDS: usize = 128;
/// Most choices (`n`) one request may ask for.
const MAX_CHOICES: u64 = 128;
/// What a connection over a member's limit is sent before it is closed.
const TURNED_AWAY: &[u8] = b"HTTP/1.1 503 Service Unavailable\r\nretry-after: 1\r\n\
    connection: close\r\ncontent-length: 0\r\n\r\n";
/// Tool types of the Anthropic API that the client runs, by prefix. Every
/// other typed tool is taken to be one the upstream runs.
const ANTHROPIC_CLIENT_TOOLS: [&str; 4] = ["bash_", "text_editor_", "computer_", "memory_"];
/// The answer headers of an upstream that reach a member.
const FORWARDED_ANSWER_HEADERS: [&str; 4] =
    ["content-type", "retry-after", "request-id", "x-request-id"];

/// What every listener shares.
#[derive(Debug)]
pub(crate) struct Shared {
    pub(crate) config: Config,
    pub(crate) ledger: Arc<Ledger>,
    pub(crate) consents: Consents,
    pub(crate) dialer: Dialer,
    /// The decisions already used; held only in enforce mode.
    pub(crate) spent: Option<Arc<Spent>>,
    pub(crate) clock: Clock,
    /// A model name of an API to its route and its place in that route.
    pub(crate) models: BTreeMap<(Api, String), (usize, usize)>,
    /// Requests in flight: one per member, in the configuration's order.
    pub(crate) in_flight: Vec<Arc<Semaphore>>,
    /// Connections served: one per member.
    pub(crate) connections: Vec<Arc<Semaphore>>,
    /// Request-body bytes in hand: one per member, then the node's.
    pub(crate) bytes: Vec<Arc<Semaphore>>,
    pub(crate) all_bytes: Arc<Semaphore>,
}

impl Shared {
    pub(crate) fn new(
        config: Config,
        ledger: Arc<Ledger>,
        consents: Consents,
        dialer: Dialer,
        spent: Option<Spent>,
        clock: Clock,
    ) -> Self {
        let mut models = BTreeMap::new();
        for (route_index, route) in config.routes.iter().enumerate() {
            for (model_index, model) in route.models.iter().enumerate() {
                models.insert((route.api, model.name.clone()), (route_index, model_index));
            }
        }
        let each = |permits: usize| -> Vec<Arc<Semaphore>> {
            config
                .members
                .iter()
                .map(|_| Arc::new(Semaphore::new(permits)))
                .collect()
        };
        let in_flight = each(config.limits.max_in_flight_per_member);
        let connections = each(config.limits.max_connections_per_member);
        let bytes = each(config.limits.max_in_flight_bytes_per_member);
        let all_bytes = Arc::new(Semaphore::new(config.limits.max_in_flight_bytes));
        Self {
            config,
            ledger,
            consents,
            dialer,
            spent: spent.map(Arc::new),
            clock,
            models,
            in_flight,
            connections,
            bytes,
            all_bytes,
        }
    }

    /// Records that the decision a call cites is used, or says why the call
    /// may not be sent.
    async fn spend(
        &self,
        cited: mcp::Cited,
        refused: &(dyn Fn(&'static str) + Sync),
    ) -> Result<(), Reply> {
        let now = self.clock.unix();
        let Some(spent) = self.spent.clone() else {
            return Ok(());
        };
        let mcp::Cited {
            decision,
            digest,
            used,
        } = cited;
        // The write waits for the disk; keep it off the runtime's threads.
        let written = tokio::task::spawn_blocking(move || spent.spend(&decision, &digest, now));
        match written.await {
            Ok(Ok(true)) => Ok(()),
            Ok(Ok(false)) => {
                refused(used.decision);
                Err(used.reply)
            }
            Ok(Err(_)) | Err(_) => {
                refused("decision_unavailable");
                Err(refuse(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "decision_unavailable",
                    "the use of the decision cannot be recorded, so no request is sent",
                    None,
                ))
            }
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
///
/// A member has `max_connections_per_member` connections and no share in
/// anyone else's: the configuration is refused unless `max_connections`
/// covers every member's, so a member who opens connections and sends
/// nothing uses up only their own.
pub(crate) async fn serve(
    listener: UnixListener,
    shared: Arc<Shared>,
    member: usize,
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
        let stream: UnixStream = tokio::select! {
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
        // Over the limit: told so and closed here, without a task.
        let Ok(permit) = Arc::clone(&shared.connections[member]).try_acquire_owned() else {
            let _ = stream.try_write(TURNED_AWAY);
            continue;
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
    /// One JSON-RPC message to a route of the mcp API.
    Mcp,
}

impl Endpoint {
    fn api(self) -> Api {
        match self {
            Self::ChatCompletions => Api::Openai,
            Self::Messages | Self::CountTokens => Api::Anthropic,
            Self::Mcp => Api::Mcp,
        }
    }

    /// The path after the route's base URL.
    fn suffix(self) -> &'static str {
        match self {
            Self::ChatCompletions => "/chat/completions",
            Self::Messages => "/v1/messages",
            Self::CountTokens => "/v1/messages/count_tokens",
            // The route's `base_url` is the endpoint itself.
            Self::Mcp => "",
        }
    }

    /// Whether the call generates tokens, and so is budgeted and metered.
    fn metered(self) -> bool {
        !matches!(self, Self::CountTokens | Self::Mcp)
    }

    fn name(self) -> &'static str {
        match self {
            Self::ChatCompletions => "chat_completions",
            Self::Messages => "messages",
            Self::CountTokens => "count_tokens",
            Self::Mcp => "mcp",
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

/// A request body's top-level fields, each value kept as the text it
/// arrived as. Nothing nested is built into a tree, so a body of many small
/// values costs about its own size and not many times it; a duplicate key
/// keeps its last value, so none reaches an upstream twice.
struct Fields(BTreeMap<String, Box<RawValue>>);

impl<'de> Deserialize<'de> for Fields {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Top;

        impl<'de> Visitor<'de> for Top {
            type Value = Fields;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Fields, A::Error> {
                let mut fields = BTreeMap::new();
                while let Some(name) = map.next_key::<String>()? {
                    fields.insert(name, map.next_value::<Box<RawValue>>()?);
                    if fields.len() > MAX_FIELDS {
                        return Err(de::Error::custom("too many fields"));
                    }
                }
                Ok(Fields(fields))
            }
        }

        deserializer.deserialize_map(Top)
    }
}

impl Fields {
    /// A field read as `T`: absent, read, or not a `T`.
    fn read<T: DeserializeOwned>(&self, name: &str) -> Option<Result<T, ()>> {
        self.0
            .get(name)
            .map(|raw| serde_json::from_str(raw.get()).map_err(|_| ()))
    }

    /// Whether a field is present and not `null`.
    fn holds(&self, name: &str) -> bool {
        self.0
            .get(name)
            .is_some_and(|raw| raw.get().trim() != "null")
    }

    /// A whole number in a field, if the field is present.
    fn whole(&self, field: &str) -> Result<Option<u64>, String> {
        match self.read::<Option<u64>>(field) {
            None => Ok(None),
            Some(Ok(value)) => Ok(value),
            Some(Err(())) => Err(format!("{field} must be a whole number")),
        }
    }

    /// Drops a field.
    fn remove(&mut self, name: &str) {
        self.0.remove(name);
    }

    fn set<T: Serialize + ?Sized>(&mut self, name: &str, value: &T) {
        let text = serde_json::to_string(value).expect("a value the gateway writes serialises");
        self.set_raw(name, text);
    }

    /// Sets a field to JSON text the gateway wrote.
    fn set_raw(&mut self, name: &str, text: String) {
        let raw = RawValue::from_string(text).expect("and is JSON");
        self.0.insert(name.to_owned(), raw);
    }

    /// The body to send: every field, its value as it arrived unless the
    /// gateway set it.
    fn to_body(&self) -> Vec<u8> {
        let room: usize = self
            .0
            .iter()
            .map(|(name, value)| name.len() + value.get().len() + 8)
            .sum();
        let mut body = Vec::with_capacity(room + 2);
        serde_json::to_writer(&mut body, &self.0).expect("raw fields serialise");
        body
    }
}

/// The `type` of one tool definition; everything else in it is skipped.
#[derive(Deserialize)]
struct ToolHead {
    #[serde(rename = "type", default)]
    kind: Option<String>,
}

/// Whether a tool of this type is run by the client. An unknown type is
/// taken to be the upstream's.
fn client_tool(api: Api, kind: Option<&str>) -> bool {
    match (api, kind) {
        (_, None | Some("custom")) | (Api::Openai, Some("function")) => true,
        (Api::Anthropic, Some(kind)) => ANTHROPIC_CLIENT_TOOLS
            .iter()
            .any(|prefix| kind.starts_with(prefix)),
        (Api::Openai | Api::Mcp, Some(_)) => false,
    }
}

/// Walks a `tools` array one definition at a time, keeping none of it, and
/// yields the position of the first tool the upstream would run.
struct ToolScan(Api);

impl<'de> Visitor<'de> for ToolScan {
    type Value = Option<usize>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an array of tool definitions")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut tools: A) -> Result<Option<usize>, A::Error> {
        let mut found = None;
        let mut position = 0;
        while let Some(tool) = tools.next_element::<ToolHead>()? {
            if found.is_none() && !client_tool(self.0, tool.kind.as_deref()) {
                found = Some(position);
            }
            position += 1;
        }
        Ok(found)
    }
}

/// What in a request asks the upstream to act for the member beyond
/// generating tokens (a tool it runs itself, a connector), if anything.
/// `Err` is a `tools` field that is not an array of definitions.
fn server_side(api: Api, fields: &Fields) -> Result<Option<String>, String> {
    let connectors: &[&str] = match api {
        Api::Anthropic => &["mcp_servers", "container"],
        Api::Openai => &["web_search_options"],
        Api::Mcp => &[],
    };
    if let Some(field) = connectors.iter().find(|field| fields.holds(field)) {
        return Ok(Some((*field).to_owned()));
    }
    if !fields.holds("tools") {
        return Ok(None);
    }
    let raw = fields.0.get("tools").map_or("[]", |raw| raw.get());
    let found = serde_json::Deserializer::from_str(raw)
        .deserialize_seq(ToolScan(api))
        .map_err(|_| "tools must be an array of tool definitions".to_owned())?;
    Ok(found.map(|position| format!("tools[{position}]")))
}

/// The places a request holds until it is over.
struct Room {
    /// One of the member's requests in flight.
    slot: OwnedSemaphorePermit,
    /// The body's bytes, of the member's and of the node's; given back once
    /// the request has been sent.
    bytes: Option<[OwnedSemaphorePermit; 2]>,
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
        if let Some(name) = path.strip_prefix("/mcp/") {
            return self.tools(name, request).await;
        }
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

    /// `POST /mcp/<route>`: one JSON-RPC message to a route of the mcp API.
    ///
    /// The route comes from the path and nothing else. Unknown, not granted
    /// and not an mcp route are one answer, and it comes before the method
    /// gate and before any slot is taken, so probing for names costs nothing
    /// and teaches nothing.
    async fn tools(self, name: &str, request: Request<Incoming>) -> Reply {
        let shared = Arc::clone(&self.shared);
        let limits = &shared.config.limits;
        let member = self.member().id.clone();
        let short = &member[..8];
        let refused = |code: &'static str| {
            tracing::info!(
                member = short,
                endpoint = Endpoint::Mcp.name(),
                decision = code,
                "refused"
            );
        };
        let route = crate::config::is_valid_name(name)
            .then(|| {
                shared
                    .config
                    .granted(self.member())
                    .find(|route| route.api == Api::Mcp && route.name == name)
            })
            .flatten();
        let Some(route) = route else {
            refused("route_not_found");
            return refuse(
                StatusCode::NOT_FOUND,
                "route_not_found",
                "no route granted to this member serves tools at that name",
                None,
            );
        };
        if request.method() != Method::POST {
            refused("method_not_allowed");
            return method_not_allowed("POST");
        }
        if let Some(refusal) = browser_refusal(request.headers(), &refused) {
            return refusal;
        }
        let Ok(slot) = Arc::clone(&shared.in_flight[self.member]).try_acquire_owned() else {
            refused("too_many_requests");
            return busy("too many requests in flight for this member");
        };
        let (parts, body, room) = match self.take_body(request, slot, &refused).await {
            Ok(taken) => taken,
            Err(refusal) => return refusal,
        };
        if let Some(refusal) = self.consent_gate(route, &refused) {
            return refusal;
        }
        let gate = mcp::Gate {
            member: &member,
            rules: &shared.config.tool_decisions,
            now: shared.clock.unix(),
        };
        let rpc = match mcp::read_message(&body, route, &gate) {
            Ok(rpc) => rpc,
            Err(mcp::Local { decision, reply }) => {
                if decision == "notification_answered" {
                    tracing::info!(
                        member = short,
                        endpoint = Endpoint::Mcp.name(),
                        decision,
                        "answered"
                    );
                } else {
                    refused(decision);
                }
                return reply;
            }
        };
        // The request body is not kept while the upstream is waited on: what
        // is sent is the checked copy in `rpc`.
        drop(body);
        let hold = match self
            .admit_call(route, rpc.call.tool.as_deref(), rpc.cited, &refused)
            .await
        {
            Ok(hold) => hold,
            Err(refusal) => return refusal,
        };
        let exchange = Exchange {
            shared: Arc::clone(&shared),
            route,
            endpoint: Endpoint::Mcp,
            member: short,
            hold,
            rpc: Some(rpc.call),
            deadline: Instant::now() + limits.request_timeout(),
        };
        let upstream = build_request(route, Endpoint::Mcp, &parts, rpc.body);
        exchange
            .run(
                upstream,
                Delivery::Whole,
                room,
                self.stop.clone(),
                self.alive.clone(),
            )
            .await
    }

    /// Reserves one request for a call of a tool and spends the decision it
    /// cites. Only a call is counted, under the tool's name; the handshake
    /// and the listing are authorised and logged and cost nothing.
    async fn admit_call(
        &self,
        route: &Route,
        tool: Option<&str>,
        cited: Option<mcp::Cited>,
        refused: &(dyn Fn(&'static str) + Sync),
    ) -> Result<Option<Hold>, Reply> {
        let Some(tool) = tool else {
            return Ok(None);
        };
        let hold = self.reserve_call(route, tool, &refused)?;
        // Last, so that a call refused for another reason spends no
        // decision. Dropping `hold` unsent charges nothing.
        if let Some(cited) = cited {
            self.shared.spend(cited, refused).await?;
        }
        Ok(Some(hold))
    }

    /// Reserves one request for a call of `tool` on `route`, or says why
    /// not: the ledger cannot be written, or a budget has no request left.
    fn reserve_call(
        &self,
        route: &Route,
        tool: &str,
        refused: &dyn Fn(&'static str),
    ) -> Result<Hold, Reply> {
        let shared = &self.shared;
        if !shared.ledger.writable() {
            refused("ledger_unavailable");
            return Err(refuse(
                StatusCode::SERVICE_UNAVAILABLE,
                "ledger_unavailable",
                "usage cannot be recorded, so no request is sent",
                None,
            ));
        }
        let ask = Ask {
            charge: Charge::Call,
            member: &self.member().id,
            budgets: &self.member().budgets,
            route: &route.name,
            model: tool,
            input_tokens: 0,
            output_tokens: 0,
            prices: Prices {
                input: 0,
                output: 0,
            },
        };
        shared.ledger.reserve(&ask).map_err(|refusal| {
            refused("budget_exhausted");
            budget_refusal(&refusal)
        })
    }

    /// Takes the request's body within the member's byte permits, and
    /// returns it with its head and the room it holds. The refusal is the
    /// answer to send.
    async fn take_body(
        &self,
        request: Request<Incoming>,
        slot: OwnedSemaphorePermit,
        refused: &(dyn Fn(&'static str) + Sync),
    ) -> Result<(hyper::http::request::Parts, Bytes, Room), Reply> {
        let limits = &self.shared.config.limits;
        let (parts, body) = request.into_parts();
        let declared = parts
            .headers
            .get(header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok());
        let most = u64::try_from(limits.max_request_bytes).unwrap_or(u64::MAX);
        if declared.is_some_and(|length| length > most) {
            refused("request_too_large");
            return Err(too_large());
        }
        // Room for the body is taken before any of it is read: its declared
        // length, or the largest it may be.
        let need = u32::try_from(declared.unwrap_or(most).max(1)).unwrap_or(u32::MAX);
        let own = Arc::clone(&self.shared.bytes[self.member]).try_acquire_many_owned(need);
        let all = Arc::clone(&self.shared.all_bytes).try_acquire_many_owned(need);
        let (Ok(own), Ok(all)) = (own, all) else {
            refused("too_many_requests");
            return Err(busy(
                "too many request bytes in hand; send fewer or smaller requests at once",
            ));
        };
        let room = Room {
            slot,
            bytes: Some([own, all]),
        };
        match read_request(body, limits.max_request_bytes, limits.body_timeout()).await {
            Ok(body) => Ok((parts, body, room)),
            Err(refusal) => {
                refused("unreadable_request");
                Err(refusal)
            }
        }
    }

    /// The refusal for a remote route the member has no consent for, if
    /// that is the case.
    fn consent_gate(&self, route: &Route, refused: &dyn Fn(&'static str)) -> Option<Reply> {
        match self.usable(route) {
            Verdict::Recorded => None,
            Verdict::Missing => {
                refused("consent_required");
                let message = format!(
                    "route {} is remote and carries data of class {}; no consent is recorded \
                     for this member",
                    route.name, route.data_class
                );
                Some(refuse(
                    StatusCode::FORBIDDEN,
                    "consent_required",
                    &message,
                    Some(json!({"route": route.name, "data_class": route.data_class})),
                ))
            }
            Verdict::Unavailable => {
                refused("consent_unavailable");
                Some(refuse(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "consent_unavailable",
                    "consent records cannot be read, so no remote route is used",
                    None,
                ))
            }
        }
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
            return busy("too many requests in flight for this member");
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

        let (parts, body, room) = match self.take_body(request, slot, &refused).await {
            Ok(taken) => taken,
            Err(refusal) => return refusal,
        };
        let Ok(mut fields) = serde_json::from_slice::<Fields>(&body) else {
            refused("invalid_request");
            return invalid_request(
                "the body must be a JSON object of at most 128 top-level fields",
            );
        };
        drop(body);
        let Some(Ok(name)) = fields.read::<String>("model") else {
            refused("invalid_request");
            return invalid_request("the body must name a model");
        };

        // Unknown, not granted and wrong API are one answer: a member
        // learns nothing of routes that are not theirs.
        let Some((route, model)) = self.select(endpoint.api(), &name) else {
            refused("model_not_found");
            return refuse(
                StatusCode::NOT_FOUND,
                "model_not_found",
                "no route granted to this member offers that model on this endpoint",
                None,
            );
        };
        if let Some(refusal) = self.consent_gate(route, &refused) {
            return refusal;
        }

        if endpoint.metered() && route.server_tools == crate::config::ServerTools::Refused {
            match server_side(endpoint.api(), &fields) {
                Ok(None) => {}
                Ok(Some(what)) => {
                    refused("server_tools_not_allowed");
                    let message = format!(
                        "route {} does not allow a request to make the upstream act beyond \
                         generating tokens ({what}); ask the node's operator",
                        route.name
                    );
                    return refuse(
                        StatusCode::FORBIDDEN,
                        "server_tools_not_allowed",
                        &message,
                        None,
                    );
                }
                Err(message) => {
                    refused("invalid_request");
                    return invalid_request(&message);
                }
            }
        }
        let outgoing = match shape(endpoint, route, model, &mut fields) {
            Ok(outgoing) => {
                drop(fields);
                outgoing
            }
            Err(message) => {
                refused("invalid_request");
                return invalid_request(&message);
            }
        };
        let hold = if endpoint.metered() {
            let ask = Ask {
                charge: Charge::Tokens,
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
            rpc: None,
            deadline: Instant::now() + limits.request_timeout(),
        };
        let delivery = outgoing.delivery;
        let upstream = build_request(route, endpoint, &parts, outgoing.body);
        exchange
            .run(
                upstream,
                delivery,
                room,
                self.stop.clone(),
                self.alive.clone(),
            )
            .await
    }
}

/// 429 `too_many_requests`: the member is over a limit on what they have in
/// hand at once, and may try again at once.
fn busy(message: &str) -> Reply {
    let mut response = refuse(
        StatusCode::TOO_MANY_REQUESTS,
        "too_many_requests",
        message,
        None,
    );
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
    response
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

/// Rewrites the request for its upstream: the upstream's model name, an
/// output limit within the route's, and usage asked for on an `OpenAI`
/// stream. Every other field is sent as the text it arrived as.
fn shape(
    endpoint: Endpoint,
    route: &Route,
    model: &Model,
    fields: &mut Fields,
) -> Result<Shaped, String> {
    fields.set("model", model.upstream.as_str());
    if !endpoint.metered() {
        return Ok(Shaped {
            body: fields.to_body(),
            delivery: Delivery::Whole,
            output_tokens: 0,
        });
    }
    let mut named = Vec::with_capacity(2);
    named.push(fields.whole("max_tokens")?);
    if endpoint == Endpoint::ChatCompletions {
        named.push(fields.whole("max_completion_tokens")?);
    }
    // A route with no `max_tokens_field` keeps the member's own choice of
    // field when the request used `max_completion_tokens` alone (a reasoning
    // model refuses `max_tokens`); otherwise the limit is written to
    // `max_tokens`. A field the operator named always wins.
    let only_completion = named.len() == 2 && named[0].is_none() && named[1].is_some();
    // A zero in either field is refused, not ignored in favour of the other:
    // what an upstream does with a zero limit is its own.
    if named.contains(&Some(0)) {
        return Err("the output limit must be at least 1".to_owned());
    }
    let asked = named.into_iter().flatten().max();
    let limit = match asked {
        Some(asked) if asked > route.max_output_tokens => {
            return Err(format!(
                "max_tokens {asked} is above this route's limit of {}",
                route.max_output_tokens
            ));
        }
        Some(asked) => asked,
        None => route.max_output_tokens,
    };
    // The limit is written into the one field this route's upstream honours
    // (above), and the other is dropped: an upstream that reads only one of the two
    // would otherwise apply its own default and ignore the small figure the
    // reservation was made on.
    let configured = match route.max_tokens_field {
        Some(field) => field.as_str(),
        None if only_completion => "max_completion_tokens",
        None => "max_tokens",
    };
    for name in ["max_tokens", "max_completion_tokens"] {
        if name != configured {
            fields.remove(name);
        }
    }
    fields.set(configured, &limit);
    let choices = match endpoint {
        Endpoint::ChatCompletions => fields.whole("n")?.unwrap_or(1),
        Endpoint::Messages | Endpoint::CountTokens | Endpoint::Mcp => 1,
    };
    if choices == 0 || choices > MAX_CHOICES {
        return Err(format!("n must be between 1 and {MAX_CHOICES}"));
    }
    let stream = matches!(fields.read::<bool>("stream"), Some(Ok(true)));
    if stream && endpoint == Endpoint::ChatCompletions && route.stream_usage {
        // The member's other options are kept, each as it arrived.
        let mut options = match fields.read::<Fields>("stream_options") {
            Some(Ok(options)) => options,
            _ => Fields(BTreeMap::new()),
        };
        options.set("include_usage", &true);
        fields.set("stream_options", &options.0);
    }
    Ok(Shaped {
        body: fields.to_body(),
        delivery: if stream {
            Delivery::Stream
        } else {
            Delivery::Whole
        },
        output_tokens: limit.saturating_mul(choices),
    })
}

/// The one query a member may pass on: `beta=true`, on an Anthropic-style
/// route whose operator allows a beta. Nothing else a member writes after
/// the `?` reaches an upstream.
fn allowed_query(route: &Route, query: Option<&str>) -> Option<&'static str> {
    let asked = query?.split('&').any(|pair| pair == "beta=true");
    (asked && route.api == Api::Anthropic && !route.anthropic_beta.is_empty())
        .then_some("beta=true")
}

/// The member's `anthropic-beta` names that the route's operator allows,
/// as one header value, if any are.
fn allowed_beta(route: &Route, headers: &hyper::HeaderMap) -> Option<HeaderValue> {
    if route.api != Api::Anthropic || route.anthropic_beta.is_empty() {
        return None;
    }
    let mut kept: Vec<&str> = Vec::new();
    for value in headers.get_all("anthropic-beta") {
        let Ok(text) = value.to_str() else { continue };
        for name in text.split(',').map(str::trim) {
            if route.anthropic_beta.contains(name) && !kept.contains(&name) {
                kept.push(name);
            }
        }
    }
    if kept.is_empty() {
        return None;
    }
    HeaderValue::from_str(&kept.join(",")).ok()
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

/// The request sent upstream. From the member it carries the body, two
/// headers, and the beta names and query the route allows; everything else,
/// the key included, comes from the route.
fn build_request(
    route: &Route,
    endpoint: Endpoint,
    parts: &hyper::http::request::Parts,
    body: Vec<u8>,
) -> Request<Full<Bytes>> {
    let mut target = format!("{}{}", route.path_prefix, endpoint.suffix());
    if target.is_empty() {
        // A `base_url` with no path: the request line still needs one.
        target.push('/');
    }
    if let Some(query) = allowed_query(route, parts.uri.query()) {
        target.push('?');
        target.push_str(query);
    }
    let mut request = Request::new(Full::new(Bytes::from(body)));
    *request.method_mut() = Method::POST;
    *request.uri_mut() = target
        .parse()
        .expect("a configured path prefix, a fixed suffix and a fixed query form a URI");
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
    if endpoint == Endpoint::Mcp {
        // Nothing of the member's but the body: the gateway says what it
        // accepts, as a streamable-HTTP client must.
        headers.insert(
            header::ACCEPT,
            HeaderValue::from_static("application/json, text/event-stream"),
        );
    } else {
        for name in FORWARDED_REQUEST_HEADERS {
            if let Some(value) = parts.headers.get(name) {
                headers.insert(HeaderName::from_static(name), value.clone());
            }
        }
    }
    if let Some(beta) = allowed_beta(route, &parts.headers) {
        headers.insert("anthropic-beta", beta);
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
    /// What a tool route's request was, so its answer can be checked.
    rpc: Option<mcp::Rpc>,
    deadline: Instant,
}

impl Exchange<'_> {
    fn log(&self, status: StatusCode, decision: &'static str) {
        self.log_with(status, decision, None);
    }

    /// The `request` line. A tool route's carries the method, the tool and
    /// the JSON-RPC error code of the answer, which the ledger does not keep.
    fn log_with(&self, status: StatusCode, decision: &'static str, rpc_error: Option<i64>) {
        if let Some(rpc) = &self.rpc {
            tracing::info!(
                member = self.member,
                endpoint = self.endpoint.name(),
                route = %self.route.name,
                status = status.as_u16(),
                decision,
                method = %rpc.method,
                tool = rpc.tool.as_deref().unwrap_or("-"),
                rpc_error = rpc_error.map_or_else(|| "none".to_owned(), |code| code.to_string()),
                "request"
            );
            return;
        }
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
        mut room: Room,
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
            // Charged its whole reservation when it drops: the upstream may
            // generate, and bill, every token the request allowed.
            Err(_) => {
                return self.fail(
                    StatusCode::GATEWAY_TIMEOUT,
                    "upstream_timeout",
                    "the upstream did not answer in time",
                );
            }
        };
        // The request has been written: its bytes are no longer in hand.
        drop(room.bytes.take());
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
        // Asked for uncompressed; an answer that is compressed anyway can be
        // neither metered nor searched for the key, so it is not passed on.
        let encoded = head
            .headers
            .get(header::CONTENT_ENCODING)
            .is_some_and(|value| !value.as_bytes().eq_ignore_ascii_case(b"identity"));
        if encoded {
            if !status.is_success() {
                if let Some(hold) = self.hold.take() {
                    hold.release();
                }
            }
            return self.fail(
                StatusCode::BAD_GATEWAY,
                "upstream_error",
                "the upstream's answer was compressed, which the gateway cannot meter",
            );
        }
        if self.rpc.is_some()
            && status.is_success()
            && (status == StatusCode::ACCEPTED || !is_json(&head.headers))
        {
            // Not read: a stream would hold the member's slot until it
            // went idle, and a 202 answers a notification, which the gateway
            // never forwards. The request ran, so it stays charged.
            return self.fail(
                StatusCode::BAD_GATEWAY,
                "upstream_error",
                "the upstream answered tools with something other than a JSON answer, such \
                 as a stream or a 202, which the gateway does not carry",
            );
        }
        if status.is_success() && delivery == Delivery::Stream && event_stream {
            self.log(status, "streaming");
            return self.pump(&head, body, room.slot, stop, alive);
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
            // Read to its end: what it reported is final.
            hold.ended();
        }
        if self.leaks(&bytes) {
            tracing::error!(route = %self.route.name, "an upstream answer held the route's key and was withheld");
            return self.fail(
                StatusCode::BAD_GATEWAY,
                "upstream_error",
                "the upstream's answer was withheld",
            );
        }
        let mut bytes = bytes;
        let mut rpc_error = None;
        if let (Some(rpc), true) = (&self.rpc, status.is_success()) {
            match mcp::check_answer(rpc, self.route, &bytes) {
                Ok(checked) => {
                    rpc_error = checked.rpc_error;
                    if let Some(cut) = checked.body {
                        bytes = Bytes::from(cut);
                    }
                }
                Err(()) => {
                    return self.fail(
                        StatusCode::BAD_GATEWAY,
                        "upstream_error",
                        "the upstream's answer was not a JSON-RPC response to this request",
                    );
                }
            }
        }
        self.log_with(status, "forwarded", rpc_error);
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
        if let Some(hold) = &mut hold {
            hold.streamed();
        }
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
                    note(hold, &lines);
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
                        note(hold, &lines);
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
            // Settles from the final report if the end marker was read, and
            // otherwise from the estimate.
            drop(hold);
        });
        response
    }
}

/// The refusal for a tool request a browser page could have sent: one that
/// names an `Origin`, or whose body is not declared JSON. A browser cannot
/// send `application/json` across origins without a preflight the gateway
/// never answers, and no harness sends `Origin`.
fn browser_refusal(headers: &hyper::HeaderMap, refused: &dyn Fn(&'static str)) -> Option<Reply> {
    if headers.contains_key(header::ORIGIN) {
        refused("origin_not_allowed");
        return Some(refuse(
            StatusCode::FORBIDDEN,
            "origin_not_allowed",
            "a request that names an origin is not carried on a tool route",
            None,
        ));
    }
    if !is_json_type(headers.get(header::CONTENT_TYPE)) {
        refused("unsupported_media_type");
        return Some(refuse(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            "content-type must be application/json",
            None,
        ));
    }
    None
}

/// Whether an answer's `content-type` is JSON, whatever its parameters.
fn is_json(headers: &hyper::HeaderMap) -> bool {
    is_json_type(headers.get(header::CONTENT_TYPE))
}

/// Whether a `content-type` value's media type is `application/json`,
/// whatever its parameters.
fn is_json_type(value: Option<&HeaderValue>) -> bool {
    value
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"))
}

/// Passes what a stream has reported so far to the reservation. The counts
/// are running counts until the stream's end marker has been read.
fn note(hold: &mut Hold, lines: &Lines) {
    let reported = lines.reported();
    if let Some(tokens) = reported.input {
        hold.report_input(tokens);
    }
    if let Some(tokens) = reported.output {
        hold.report_output(tokens);
    }
    if lines.ended() {
        hold.ended();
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
            max_tokens_field: None,
            anthropic_beta: std::collections::BTreeSet::new(),
            server_tools: crate::config::ServerTools::Refused,
            tools: Vec::new(),
        };
        (route, model)
    }

    fn fields_of(body: &Value) -> Fields {
        serde_json::from_slice(&serde_json::to_vec(body).expect("serialises"))
            .expect("the test body is an object")
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "each caller writes its body in place"
    )]
    fn shape_for(endpoint: Endpoint, body: Value) -> Result<(Value, Shaped), String> {
        let (route, model) = route(endpoint.api());
        let mut fields = fields_of(&body);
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
        assert_eq!(sent["max_completion_tokens"], 200, "the member's own field");
        assert!(
            sent.get("max_tokens").is_none(),
            "the other field is dropped"
        );
        assert_eq!(shaped.output_tokens, 600, "200 for each of 3 choices");

        for body in [
            json!({"model": "fast", "max_tokens": 1001}),
            json!({"model": "fast", "max_tokens": 5, "max_completion_tokens": 1001}),
            json!({"model": "fast", "max_tokens": -1}),
            json!({"model": "fast", "max_tokens": "many"}),
            json!({"model": "fast", "n": 0}),
            json!({"model": "fast", "n": 129}),
            json!({"model": "fast", "max_tokens": 5.5}),
            json!({"model": "fast", "max_tokens": 0}),
            json!({"model": "fast", "max_completion_tokens": 0}),
            json!({"model": "fast", "max_tokens": 5, "max_completion_tokens": 0}),
        ] {
            assert!(
                shape_for(Endpoint::ChatCompletions, body.clone()).is_err(),
                "{body}"
            );
        }
    }

    /// The member's small figure in the field the upstream ignores must not
    /// become the reservation while the upstream applies its own default.
    #[test]
    fn a_limit_in_the_field_the_route_does_not_use_moves_to_the_one_it_does() {
        let (sent, shaped) = shape_for(
            Endpoint::ChatCompletions,
            json!({"model": "fast", "max_completion_tokens": 1}),
        )
        .expect("shaped");
        assert_eq!(sent["max_completion_tokens"], 1, "kept where it was sent");
        assert!(sent.get("max_tokens").is_none(), "{sent}");
        assert_eq!(shaped.output_tokens, 1);

        // A route whose field the operator named forces the rename.
        let (mut named_route, model) = route(Api::Openai);
        named_route.max_tokens_field = Some(MaxTokensField::MaxTokens);
        let mut fields = fields_of(&json!({"model": "fast", "max_completion_tokens": 7}));
        let shaped =
            shape(Endpoint::ChatCompletions, &named_route, &model, &mut fields).expect("shaped");
        let sent: Value = serde_json::from_slice(&shaped.body).expect("json");
        assert_eq!(sent["max_tokens"], 7, "explicit max_tokens_field wins");
        assert!(sent.get("max_completion_tokens").is_none(), "{sent}");

        // Both given: the larger is the limit, in the configured field alone.
        let (sent, shaped) = shape_for(
            Endpoint::ChatCompletions,
            json!({"model": "fast", "max_tokens": 5, "max_completion_tokens": 900}),
        )
        .expect("shaped");
        assert_eq!(sent["max_tokens"], 900);
        assert!(sent.get("max_completion_tokens").is_none(), "{sent}");
        assert_eq!(shaped.output_tokens, 900);

        // The mirror: a route whose field is max_completion_tokens.
        let (mut route, model) = route(Api::Openai);
        route.max_tokens_field = Some(MaxTokensField::MaxCompletionTokens);
        let mut fields = fields_of(&json!({"model": "fast", "max_tokens": 3}));
        let shaped = shape(Endpoint::ChatCompletions, &route, &model, &mut fields).expect("shaped");
        let sent: Value = serde_json::from_slice(&shaped.body).expect("json");
        assert_eq!(sent["max_completion_tokens"], 3);
        assert!(sent.get("max_tokens").is_none(), "{sent}");
        assert_eq!(shaped.output_tokens, 3);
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
    fn a_body_is_split_at_the_top_level_and_what_is_inside_is_sent_as_it_arrived() {
        let text = br#"{"model":"fast","max_tokens":7,"messages":[ {"content":"a  b"} ],"model":"other","Model":"shadow"}"#;
        let mut fields: Fields = serde_json::from_slice(text).expect("an object");
        assert_eq!(
            fields.read::<String>("model"),
            Some(Ok("other".to_owned())),
            "a duplicate key keeps its last value"
        );
        let (route, model) = route(Api::Openai);
        let shaped = shape(Endpoint::ChatCompletions, &route, &model, &mut fields).expect("shaped");
        assert_eq!(
            String::from_utf8(shaped.body).expect("text"),
            r#"{"Model":"shadow","max_tokens":7,"messages":[ {"content":"a  b"} ],"model":"vendor-model-7"}"#,
            "one model field, the gateway's, last; nested text untouched"
        );

        for bad in [&b"[1]"[..], b"7", b"{\"a\":}", b"{\"model\":\"m\"} x"] {
            assert!(serde_json::from_slice::<Fields>(bad).is_err(), "{bad:?}");
        }
        let mut many = String::from("{");
        for index in 0..=MAX_FIELDS {
            many.push_str("\"k");
            many.push_str(&index.to_string());
            many.push_str("\":0,");
        }
        many.push_str("\"model\":\"m\"}");
        assert!(
            serde_json::from_str::<Fields>(&many).is_err(),
            "more top-level fields than any request has"
        );
        // Deep nesting is skipped over without recursion, not followed: it
        // costs the gateway nothing and is the upstream's to refuse.
        let deep = format!("{{\"a\":{}{}}}", "[".repeat(100_000), "]".repeat(100_000));
        assert!(serde_json::from_str::<Fields>(&deep).is_ok(), "skipped");
    }

    #[test]
    fn a_tool_the_upstream_runs_is_found_and_a_clients_own_is_not() {
        let found = |api, body: Value| server_side(api, &fields_of(&body));
        for body in [
            json!({"model": "m"}),
            json!({"model": "m", "tools": null, "mcp_servers": null}),
            json!({"tools": [{"name": "mine", "input_schema": {}}, {"type": "custom", "name": "x"}]}),
            json!({"tools": [{"type": "bash_20250124", "name": "bash"}, {"type": "text_editor_20250728", "name": "e"}]}),
        ] {
            assert_eq!(found(Api::Anthropic, body.clone()), Ok(None), "{body}");
        }
        assert_eq!(
            found(
                Api::Anthropic,
                json!({"tools": [{"name": "mine"}, {"type": "web_search_20250305", "name": "web_search"}]})
            ),
            Ok(Some("tools[1]".to_owned()))
        );
        assert_eq!(
            found(
                Api::Anthropic,
                json!({"tools": [{"type": "something_new_20270101"}]})
            ),
            Ok(Some("tools[0]".to_owned())),
            "an unknown type is taken to be the upstream's"
        );
        assert_eq!(
            found(
                Api::Anthropic,
                json!({"mcp_servers": [{"url": "https://example.com"}]})
            ),
            Ok(Some("mcp_servers".to_owned()))
        );
        assert_eq!(
            found(
                Api::Openai,
                json!({"tools": [{"type": "function", "function": {"name": "f"}}]})
            ),
            Ok(None)
        );
        assert_eq!(
            found(Api::Openai, json!({"tools": [{"type": "web_search"}]})),
            Ok(Some("tools[0]".to_owned()))
        );
        assert_eq!(
            found(Api::Openai, json!({"web_search_options": {}})),
            Ok(Some("web_search_options".to_owned()))
        );
        for bad in [
            json!({"tools": "all"}),
            json!({"tools": [7]}),
            json!({"tools": [{"type": 7}]}),
        ] {
            assert!(found(Api::Anthropic, bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_an_allowed_beta_and_its_query_pass() {
        let (mut route, _) = route(Api::Anthropic);
        let mut headers = hyper::HeaderMap::new();
        headers.append("anthropic-beta", HeaderValue::from_static("a-beta, other"));
        headers.append("anthropic-beta", HeaderValue::from_static("third,a-beta"));
        assert_eq!(
            allowed_beta(&route, &headers),
            None,
            "none allowed by default"
        );
        assert_eq!(allowed_query(&route, Some("beta=true")), None);
        route.anthropic_beta = ["a-beta".to_owned(), "third".to_owned()].into();
        assert_eq!(
            allowed_beta(&route, &headers),
            Some(HeaderValue::from_static("a-beta,third")),
            "the allowed names, once each"
        );
        assert_eq!(
            allowed_query(&route, Some("key=1&beta=true&x")),
            Some("beta=true"),
            "and nothing else of the query"
        );
        assert_eq!(allowed_query(&route, Some("beta=false&key=1")), None);
        assert_eq!(allowed_query(&route, None), None);
        route.api = Api::Openai;
        assert_eq!(
            allowed_beta(&route, &headers),
            None,
            "not on an OpenAI route"
        );
        assert_eq!(allowed_query(&route, Some("beta=true")), None);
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
