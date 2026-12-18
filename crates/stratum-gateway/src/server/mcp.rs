//! The JSON-RPC side of a route of the mcp API: what one request may say,
//! and what an answer must be before it is passed on.
//!
//! A request is one JSON-RPC message of the Model Context Protocol, read as
//! its top-level fields and no further, like every other body. Four methods
//! are carried and two notifications are answered here; nothing else
//! reaches the upstream. An answer is checked to be a response to the
//! request that was sent, and a `tools/list` answer is cut to the tools the
//! route names.

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{header, Response, StatusCode};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::Value;

use super::{invalid_request, Answer, Fields, Reply};
use crate::config::Route;

/// Methods that are forwarded.
const METHODS: [&str; 4] = ["initialize", "ping", "tools/list", "tools/call"];
/// Notifications the gateway answers itself: the Loom, like most servers,
/// does nothing with them, and a client sends the first at once after
/// `initialize`.
const NOTIFICATIONS: [&str; 2] = ["notifications/initialized", "notifications/cancelled"];
/// JSON-RPC's code for a method the server does not have.
const METHOD_NOT_FOUND: i64 = -32601;

/// What a request was, for the exchange that carries it.
#[derive(Debug)]
pub(super) struct Rpc {
    /// The `id` as a value, to compare with the answer's.
    id: Value,
    pub(super) method: String,
    /// The tool a `tools/call` names, once it has passed the route's list.
    pub(super) tool: Option<String>,
}

/// A request that may be sent: what it was, and the body to send.
pub(super) struct Message {
    pub(super) call: Rpc,
    pub(super) body: Vec<u8>,
}

/// A request the gateway answers itself, and the name of that decision.
pub(super) struct Local {
    pub(super) decision: &'static str,
    pub(super) reply: Reply,
}

fn bad(message: &str) -> Local {
    Local {
        decision: "invalid_request",
        reply: invalid_request(message),
    }
}

fn whole(status: StatusCode, body: Vec<u8>) -> Reply {
    let mut response = Response::new(Answer::Whole(Full::new(Bytes::from(body))));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    response
}

/// HTTP 200 with a JSON-RPC error carrying the caller's own `id` text, which
/// is what a stock client shows its model; an HTTP error reads as a broken
/// server.
fn not_carried(id: &str, message: &str, why: &'static str) -> Local {
    let error = serde_json::json!({
        "code": METHOD_NOT_FOUND,
        "message": message,
        "data": {"stratum": why},
    });
    let body = format!(r#"{{"jsonrpc":"2.0","id":{id},"error":{error}}}"#);
    Local {
        decision: why,
        reply: whole(StatusCode::OK, body.into_bytes()),
    }
}

/// Reads and checks one request body against `route`.
///
/// The body to send is rebuilt from the fields that were checked, so what
/// the upstream receives is exactly what was read, at both levels.
pub(super) fn read_message(body: &[u8], route: &Route) -> Result<Message, Local> {
    let Ok(mut fields) = serde_json::from_slice::<Fields>(body) else {
        return Err(bad(
            "the body must be one JSON-RPC message, an object of at most 128 fields; the \
             gateway does not carry batches",
        ));
    };
    if !matches!(fields.read::<String>("jsonrpc"), Some(Ok(version)) if version == "2.0") {
        return Err(bad("jsonrpc must be \"2.0\""));
    }
    let Some(Ok(method)) = fields.read::<String>("method") else {
        return Err(bad("method must be a string"));
    };
    let Some(raw_id) = fields.0.get("id") else {
        // No `id`: a notification.
        return if NOTIFICATIONS.contains(&method.as_str()) {
            Err(Local {
                decision: "notification_answered",
                reply: whole_empty(),
            })
        } else {
            Err(bad(
                "the gateway carries two notifications: initialized and cancelled",
            ))
        };
    };
    let id_text = raw_id.get().trim().to_owned();
    let id = match serde_json::from_str::<Value>(&id_text) {
        Ok(id @ Value::String(_)) => id,
        Ok(id @ Value::Number(_)) if id.is_i64() || id.is_u64() => id,
        _ => return Err(bad("id must be a string or a whole number")),
    };
    if !METHODS.contains(&method.as_str()) {
        return Err(not_carried(
            &id_text,
            "method not carried by this gateway",
            "method_not_allowed",
        ));
    }
    let mut tool = None;
    if method == "tools/call" {
        let Some(Ok(params)) = fields.read::<Fields>("params") else {
            return Err(bad("params of tools/call must be an object"));
        };
        let Some(Ok(name)) = params.read::<String>("name") else {
            return Err(bad("params.name of tools/call must be a string"));
        };
        if !route.tools.contains(&name) {
            return Err(not_carried(
                &id_text,
                "tool not carried by this route",
                "tool_not_allowed",
            ));
        }
        // The upstream is sent the nested fields that were checked.
        fields.set("params", &params.0);
        tool = Some(name);
    }
    Ok(Message {
        call: Rpc { id, method, tool },
        body: fields.to_body(),
    })
}

fn whole_empty() -> Reply {
    let mut response = Response::new(Answer::Whole(Full::new(Bytes::new())));
    *response.status_mut() = StatusCode::ACCEPTED;
    response
}

/// What an answer turned out to be.
pub(super) struct Checked {
    /// The body to send in place of the one received, if it was cut.
    pub(super) body: Option<Vec<u8>>,
    /// The JSON-RPC error code, if the answer is an error.
    pub(super) rpc_error: Option<i64>,
}

#[derive(Deserialize)]
struct ToolHead {
    name: String,
}

/// Checks that `bytes` answer `rpc`: a JSON-RPC 2.0 object with the request's
/// `id` (compared as values, since a server may write the same string with
/// other escapes) and exactly one of `result` and `error`. A `tools/list`
/// result is cut to the tools the route names. `Err` means the answer is not
/// a response to this request.
pub(super) fn check_answer(rpc: &Rpc, route: &Route, bytes: &[u8]) -> Result<Checked, ()> {
    let mut fields = serde_json::from_slice::<Fields>(bytes).map_err(|_| ())?;
    if !matches!(fields.read::<String>("jsonrpc"), Some(Ok(version)) if version == "2.0") {
        return Err(());
    }
    if fields.read::<Value>("id").and_then(Result::ok).as_ref() != Some(&rpc.id) {
        return Err(());
    }
    let (result, error) = (
        fields.0.contains_key("result"),
        fields.0.contains_key("error"),
    );
    if result == error {
        return Err(());
    }
    // An error is an object with an integer code, so that no code in the log
    // line only ever means a result.
    let rpc_error = match fields.read::<Value>("error") {
        Some(Ok(error)) => Some(error.get("code").and_then(Value::as_i64).ok_or(())?),
        Some(Err(())) => return Err(()),
        None => None,
    };
    if rpc.method != "tools/list" || !result {
        return Ok(Checked {
            body: None,
            rpc_error,
        });
    }
    let Some(Ok(mut list)) = fields.read::<Fields>("result") else {
        return Err(());
    };
    let kept: Vec<Box<RawValue>> = match list.read::<Vec<Box<RawValue>>>("tools") {
        // Nothing listed, so nothing to cut.
        None => {
            return Ok(Checked {
                body: None,
                rpc_error,
            })
        }
        Some(Err(())) => return Err(()),
        Some(Ok(tools)) => tools
            .into_iter()
            .filter(|tool| {
                serde_json::from_str::<ToolHead>(tool.get())
                    .is_ok_and(|head| route.tools.contains(&head.name))
            })
            .collect(),
    };
    list.set("tools", &kept);
    fields.set("result", &list.0);
    Ok(Checked {
        body: Some(fields.to_body()),
        rpc_error,
    })
}
