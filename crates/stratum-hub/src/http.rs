//! The resident listener: MCP streamable HTTP over a Unix socket.
//!
//! `POST /<name>/mcp` carries one JSON-RPC message or a batch for the named
//! resident server. The hub answers `initialize` itself from the child's
//! cached result, answers every client notification `202 Accepted` without
//! forwarding it (the child is shared, so a client's `notifications/cancelled`
//! would reach other clients' requests), forwards the allowlisted requests
//! under a remapped id (anything else is `-32601`, whatever its id), and
//! returns each reply as `application/json` with the client's id restored.
//! `GET /<name>/mcp` is `405` (the hub offers no server-initiated stream) and
//! `DELETE` is `200`. `GET /healthz` reports every server's state.
//!
//! Everything from the socket is hostile: the path selects a configured
//! server by name and nothing else, and every size and time is bounded.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt as _, Full, LengthLimitError, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{self, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::{json, Value};
use tokio::net::UnixListener;
use tokio::sync::{watch, Semaphore};
use tokio::time::Instant;

use crate::config::{is_valid_name, Limits};
use crate::per_connection::PerConnection;
use crate::resident::{Failure, Resident};
use crate::rpc::{self, BodyError, Kind};

/// Largest request head hyper will buffer, in bytes.
const MAX_HEAD_BYTES: usize = 64 * 1024;
/// Time added to the sum of the request limits for the whole connection, to
/// cover writing the answer to a client that reads slowly.
const WRITE_ALLOWANCE: Duration = Duration::from_secs(30);
/// The session header of the streamable HTTP transport.
const SESSION_HEADER: &str = "mcp-session-id";
/// JSON-RPC code for a failure of the hub or its child.
const SERVER_ERROR: i64 = -32000;

/// What the resident listener serves.
#[derive(Debug)]
pub(crate) struct HttpState {
    pub(crate) residents: BTreeMap<String, Arc<Resident>>,
    pub(crate) per_connection: Vec<Arc<PerConnection>>,
    pub(crate) limits: Limits,
}

/// Accepts connections until `shutdown` changes.
pub(crate) async fn serve(
    listener: UnixListener,
    state: Arc<HttpState>,
    mut shutdown: watch::Receiver<bool>,
) {
    let permits = Arc::new(Semaphore::new(state.limits.max_http_connections));
    let lifetime = state.limits.header_timeout()
        + state.limits.body_timeout()
        + state.limits.request_timeout()
        + WRITE_ALLOWANCE;
    loop {
        // The permit comes first, so a flood waits in the kernel's backlog
        // instead of becoming tasks.
        let permit = tokio::select! {
            permit = Arc::clone(&permits).acquire_owned() => match permit {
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
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let _permit = permit;
            let mut builder = http1::Builder::new();
            builder
                .timer(TokioTimer::new())
                .header_read_timeout(state.limits.header_timeout())
                .keep_alive(false)
                .max_buf_size(MAX_HEAD_BYTES);
            let service = {
                let state = Arc::clone(&state);
                service_fn(move |request| handle(Arc::clone(&state), request))
            };
            let connection = builder.serve_connection(TokioIo::new(stream), service);
            // A client's disconnect or a malformed head is not the hub's
            // concern; the timeout bounds everything else.
            let _ = tokio::time::timeout(lifetime, connection).await;
        });
    }
}

type Reply = Response<Full<Bytes>>;

fn reply(status: StatusCode, session: Option<&str>, body: Option<&Value>) -> Reply {
    let bytes = body.map_or_else(Vec::new, |value| {
        serde_json::to_vec(value).expect("a JSON value always serialises")
    });
    let mut response = Response::new(Full::new(Bytes::from(bytes)));
    *response.status_mut() = status;
    if body.is_some() {
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
    }
    if let Some(session) = session.and_then(|s| HeaderValue::from_str(s).ok()) {
        response.headers_mut().insert(SESSION_HEADER, session);
    }
    response
}

fn rpc_error(status: StatusCode, code: i64, message: &str) -> Reply {
    reply(
        status,
        None,
        Some(&rpc::error_response(&Value::Null, code, message)),
    )
}

fn not_found() -> Reply {
    rpc_error(StatusCode::NOT_FOUND, SERVER_ERROR - 1, "no such server")
}

fn method_not_allowed(allow: &'static str) -> Reply {
    let mut response = rpc_error(StatusCode::METHOD_NOT_ALLOWED, -32600, "method not allowed");
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static(allow));
    response
}

async fn handle(state: Arc<HttpState>, request: Request<Incoming>) -> Result<Reply, Infallible> {
    let path = request.uri().path();
    let answer = if path == "/healthz" {
        if request.method() == Method::GET {
            healthz(&state)
        } else {
            method_not_allowed("GET")
        }
    } else if let Some(name) = server_name(path) {
        match state.residents.get(name).map(Arc::clone) {
            None => not_found(),
            Some(resident) => match *request.method() {
                Method::POST => post(&state.limits, &resident, request).await,
                Method::DELETE => reply(StatusCode::OK, None, None),
                _ => method_not_allowed("POST, DELETE"),
            },
        }
    } else {
        not_found()
    };
    Ok(answer)
}

/// The server a path `/<name>/mcp` selects, if the path has that exact shape
/// and the name is well formed.
fn server_name(path: &str) -> Option<&str> {
    let rest = path.strip_prefix('/')?;
    let name = rest.strip_suffix("/mcp")?;
    is_valid_name(name).then_some(name)
}

fn healthz(state: &HttpState) -> Reply {
    let mut servers: Vec<Value> = state.residents.values().map(|r| r.health_json()).collect();
    servers.extend(state.per_connection.iter().map(|p| p.health_json()));
    reply(
        StatusCode::OK,
        None,
        Some(&json!({"ok": true, "servers": servers})),
    )
}

/// The request's body, within the size and time limits, or the refusal to
/// send.
async fn read_body(limits: &Limits, request: Request<Incoming>) -> Result<Bytes, Reply> {
    let collected = tokio::time::timeout(
        limits.body_timeout(),
        Limited::new(request.into_body(), limits.max_body_bytes).collect(),
    )
    .await;
    match collected {
        Ok(Ok(collected)) => Ok(collected.to_bytes()),
        Ok(Err(error)) if error.downcast_ref::<LengthLimitError>().is_some() => Err(rpc_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            -32600,
            "request body too large",
        )),
        Ok(Err(_)) => Err(rpc_error(
            StatusCode::BAD_REQUEST,
            -32600,
            "unreadable request body",
        )),
        Err(_) => Err(rpc_error(
            StatusCode::REQUEST_TIMEOUT,
            -32600,
            "request body too slow",
        )),
    }
}

async fn post(limits: &Limits, resident: &Resident, request: Request<Incoming>) -> Reply {
    let declared = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > u64::try_from(limits.max_body_bytes).unwrap_or(u64::MAX)) {
        return rpc_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            -32600,
            "request body too large",
        );
    }
    let session = request
        .headers()
        .get(SESSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .filter(|s| s.len() <= 128 && s.bytes().all(|b| b.is_ascii_graphic()))
        .map(str::to_owned);

    // The body comes first: a place among the requests in flight is taken
    // only by a caller that has delivered a whole request, so slow bodies
    // cannot hold every place.
    let body = match read_body(limits, request).await {
        Ok(body) => body,
        Err(refusal) => return refusal,
    };
    let (messages, batch) = match rpc::parse_body(&body) {
        Ok(parsed) => parsed,
        Err(BodyError::Syntax) => return rpc_error(StatusCode::BAD_REQUEST, -32700, "parse error"),
        Err(BodyError::Batch) => {
            return rpc_error(StatusCode::BAD_REQUEST, -32600, "empty or oversized batch")
        }
    };
    drop(body);
    let Some(admitted) = resident.try_admit() else {
        let mut busy = rpc_error(StatusCode::SERVICE_UNAVAILABLE, SERVER_ERROR, "server busy");
        busy.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
        return busy;
    };
    // Kept until the child answers or an abandoned request's cancellation is
    // sent: the resident takes it for that.
    let mut permit = Some(admitted);

    let deadline = Instant::now() + limits.request_timeout();
    let mut session = session;
    let mut replies = Vec::new();
    for message in messages {
        match rpc::classify(&message) {
            Kind::Initialize(id) => {
                session.get_or_insert_with(new_session_id);
                match resident.initialize_result(deadline).await {
                    Ok(result) => {
                        let requested = message
                            .pointer("/params/protocolVersion")
                            .and_then(Value::as_str);
                        replies.push(rpc::initialize_reply(&id, result, requested));
                    }
                    Err(failure) => replies.push(failed(&id, failure)),
                }
            }
            Kind::Notification => {
                // Never forwarded. The child is shared, so a client's
                // `notifications/cancelled` would name a request id in the
                // hub's id space and cancel another client's call; the
                // others (roots, progress) mean nothing to a shared child.
                // The hub sent its own `notifications/initialized` already.
                // The method is the client's text and is not logged.
                tracing::debug!("client notification not forwarded");
            }
            Kind::Request(id) => {
                let method = message
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if Instant::now() >= deadline {
                    // The batch's time is spent: what is left is reported as
                    // timed out and never sent, so it is not executed too.
                    replies.push(failed(&id, Failure::Timeout));
                    continue;
                }
                if !rpc::is_allowed_method(method) {
                    // Includes a `notifications/*` method that carries an id.
                    replies.push(rpc::error_response(&id, -32601, "method not found"));
                    continue;
                }
                match resident.request(message, deadline, &mut permit).await {
                    Ok(mut answer) => {
                        if let Some(object) = answer.as_object_mut() {
                            object.insert("id".into(), id);
                        }
                        replies.push(answer);
                    }
                    Err(failure) => replies.push(failed(&id, failure)),
                }
            }
            // A client answering a server request: the hub never sends one.
            Kind::Response => {}
            Kind::Invalid(why) => replies.push(rpc::error_response(&Value::Null, -32600, why)),
        }
    }

    if replies.is_empty() {
        return reply(StatusCode::ACCEPTED, session.as_deref(), None);
    }
    let body = if batch {
        Value::Array(replies)
    } else {
        replies.swap_remove(0)
    };
    reply(StatusCode::OK, session.as_deref(), Some(&body))
}

fn failed(id: &Value, failure: Failure) -> Value {
    rpc::error_response(id, SERVER_ERROR, failure.message())
}

fn new_session_id() -> String {
    let mut bytes = [0_u8; 16];
    // The operating system's generator failing is not recoverable here, and
    // a predictable session id is worse than a refused request.
    getrandom::fill(&mut bytes).expect("the system random number generator is available");
    hex::encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_mcp_path_selects_a_server() {
        assert_eq!(server_name("/web/mcp"), Some("web"));
        assert_eq!(server_name("/web-researcher/mcp"), Some("web-researcher"));
        for bad in [
            "/",
            "/web",
            "/web/",
            "/web/mcp/",
            "/web/mcp/extra",
            "//mcp",
            "/../mcp",
            "/Web/mcp",
            "/we%62/mcp",
            "/a/b/mcp",
            "/healthz",
        ] {
            assert_eq!(server_name(bad), None, "{bad}");
        }
    }

    #[test]
    fn session_ids_are_unique_hex() {
        let a = new_session_id();
        let b = new_session_id();
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }
}
