//! The JSON-RPC side of a route of the mcp API: what one request may say,
//! and what an answer must be before it is passed on.
//!
//! A request is one JSON-RPC message of the Model Context Protocol, read as
//! its top-level fields and no further, like every other body. Four methods
//! are carried and two notifications are answered here; nothing else
//! reaches the upstream. An answer is checked to be a response to the
//! request that was sent, and a `tools/list` answer is cut to the tools the
//! route names.

use std::fmt;

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{header, Response, StatusCode};
use nostr_bbs_core::governance::canonical_json_string;
use serde::de::{self, Deserializer as _, SeqAccess, Visitor};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::Value;

use super::{invalid_request, Answer, Fields, Reply};
use crate::config::{DecisionMode, Route, ToolDecisions};
use crate::decision::{self, Call, Decision, CITATION_KEY};
use crate::tool_class::{needs_decision, tool_class, ToolClass};

/// Methods that are forwarded.
const METHODS: [&str; 4] = ["initialize", "ping", "tools/list", "tools/call"];
/// Notifications the gateway answers itself: the Loom, like most servers,
/// does nothing with them, and a client sends the first at once after
/// `initialize`.
const NOTIFICATIONS: [&str; 2] = ["notifications/initialized", "notifications/cancelled"];
/// JSON-RPC's code for a method the server does not have.
const METHOD_NOT_FOUND: i64 = -32601;
/// The first of the codes JSON-RPC leaves to a server: the call was read and
/// is refused until a decision allows it.
const DECISION_REQUIRED: i64 = -32000;

/// The longest arguments, and the longest citation, read for a decision. It
/// keeps such a call no dearer in memory than any other of the largest size.
const MAX_DECIDED_BYTES: usize = 64 * 1024;

/// The longest `id` a request may have, as JSON text.
const MAX_ID_BYTES: usize = 1024;

/// Reads an `id`, a string or a whole number, from at most `most` bytes of
/// JSON text. An array or object is refused by its first byte: built into a
/// tree it would take some hundred times the memory of its text.
fn read_id(text: &str, most: usize) -> Option<Value> {
    if text.len() > most || text.starts_with(['[', '{']) {
        return None;
    }
    let id: Value = serde_json::from_str(text).ok()?;
    (id.is_string() || id.is_i64() || id.is_u64()).then_some(id)
}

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
    /// The decision that lets it be sent, once that is spent. Set only in
    /// enforce mode, for a tool that needs one.
    pub(super) cited: Option<Cited>,
}

/// What a tool call is held to besides its route's list.
pub(super) struct Gate<'a> {
    pub(super) member: &'a str,
    pub(super) rules: &'a ToolDecisions,
    /// Unix seconds.
    pub(super) now: i64,
}

/// A decision that approves a call, and the answer if it was used before.
pub(super) struct Cited {
    pub(super) decision: Decision,
    /// The digest of the call it approves.
    pub(super) digest: String,
    pub(super) used: Local,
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

/// HTTP 200 with a JSON-RPC error that says a decision is needed, why the one
/// cited (if any) does not do, and the digest a decision must carry.
fn undecided(id: &str, reason: &'static str, digest: Option<&str>) -> Local {
    let error = serde_json::json!({
        "code": DECISION_REQUIRED,
        "message": "this tool needs a signed decision for exactly this call",
        "data": {"stratum": "decision_required", "reason": reason, "call_digest": digest},
    });
    let body = format!(r#"{{"jsonrpc":"2.0","id":{id},"error":{error}}}"#);
    Local {
        decision: "decision_required",
        reply: whole(StatusCode::OK, body.into_bytes()),
    }
}

/// Takes the citation of a decision out of `params._meta`, so that it never
/// reaches an upstream. A `_meta` it was alone in goes with it.
fn take_citation(params: &mut Fields) -> Option<String> {
    let mut meta = params.read::<Fields>("_meta")?.ok()?;
    let cited = meta.0.remove(CITATION_KEY)?;
    if meta.0.is_empty() {
        params.remove("_meta");
    } else {
        params.set("_meta", &meta.0);
    }
    Some(cited.get().to_owned())
}

/// A call that its citation approves.
struct Decided {
    decision: Decision,
    digest: String,
    /// The arguments as they were hashed, if the call has any.
    arguments: Option<String>,
}

/// Whether `cited` approves this call. `Err` is the reason, and the digest a
/// decision must carry when it could be worked out.
///
/// The digest needs the arguments as a tree, which takes some two hundred
/// times their length for the worst text. So only arguments of at most
/// [`MAX_DECIDED_BYTES`] are read; longer ones are refused by length.
fn decide(
    tool: &str,
    params: &Fields,
    route: &Route,
    gate: &Gate<'_>,
    cited: Option<&str>,
) -> Result<Decided, (&'static str, Option<String>)> {
    let sent = params.0.get("arguments");
    if sent.is_some_and(|raw| raw.get().len() > MAX_DECIDED_BYTES) {
        return Err(("arguments_too_long", None));
    }
    let arguments = sent
        .map_or(Ok(Value::Null), |raw| serde_json::from_str(raw.get()))
        .map_err(|_| ("unreadable_arguments", None))?;
    let digest = Call {
        member: gate.member,
        route: &route.name,
        tool,
        arguments: &arguments,
    }
    .digest();
    let verified = match cited {
        None => Err("no_decision"),
        Some(cited) if cited.len() > MAX_DECIDED_BYTES => Err("malformed"),
        Some(cited) => decision::verify(cited, &digest, gate.member, gate.rules, gate.now),
    };
    match verified {
        Err(reason) => Err((reason, Some(digest))),
        Ok(decision) => Ok(Decided {
            decision,
            digest,
            arguments: sent.is_some().then(|| canonical_json_string(&arguments)),
        }),
    }
}

/// Holds a call of `tool` to its class. `Ok(None)` when it may go as it is.
///
/// In enforce mode a decided call is cut to what the decision is about: its
/// name and its arguments, written as they were hashed. A repeated key, a
/// number two parsers read differently or a field beside `arguments` then
/// cannot make the upstream do something other than what was approved.
fn hold_to_class(
    id_text: &str,
    tool: &str,
    params: &mut Fields,
    route: &Route,
    gate: &Gate<'_>,
) -> Result<Option<Cited>, Local> {
    let cited = take_citation(params);
    let class = tool_class(tool);
    if !needs_decision(class) {
        return Ok(None);
    }
    let verdict = if cited.is_none() && gate.rules.mode == DecisionMode::Report {
        // The report needs no digest, so the arguments are not read at all.
        Err(("no_decision", None))
    } else {
        decide(tool, params, route, gate, cited.as_deref())
    };
    if gate.rules.mode == DecisionMode::Report {
        tracing::warn!(
            member = &gate.member[..8],
            route = %route.name,
            tool,
            class = class.map_or("unclassified", ToolClass::as_str),
            decision = verdict.as_ref().map_or_else(|(reason, _)| *reason, |_| "approved"),
            would_refuse = verdict.is_err(),
            "a tool that needs a decision was called; tool_decisions reports and does not refuse"
        );
        return Ok(None);
    }
    let Decided {
        decision,
        digest,
        arguments,
    } = verdict.map_err(|(reason, digest)| undecided(id_text, reason, digest.as_deref()))?;
    params
        .0
        .retain(|name, _| matches!(name.as_str(), "name" | "arguments"));
    if let Some(arguments) = arguments {
        params.set_raw("arguments", arguments);
    }
    Ok(Some(Cited {
        used: undecided(id_text, "already_used", Some(&digest)),
        decision,
        digest,
    }))
}

/// Reads and checks one request body against `route`, and a tool call
/// against its class.
///
/// The body to send is rebuilt from the fields that were checked, so what
/// the upstream receives is exactly what was read, at both levels.
pub(super) fn read_message(body: &[u8], route: &Route, gate: &Gate<'_>) -> Result<Message, Local> {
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
    let id_text = raw_id.get().trim();
    let Some(id) = read_id(id_text, MAX_ID_BYTES) else {
        return Err(bad(
            "id must be a string or a whole number, of at most 1024 bytes",
        ));
    };
    let id_text = id_text.to_owned();
    if !METHODS.contains(&method.as_str()) {
        return Err(not_carried(
            &id_text,
            "method not carried by this gateway",
            "method_not_allowed",
        ));
    }
    let mut tool = None;
    let mut cited = None;
    if method == "tools/call" {
        let Some(Ok(mut params)) = fields.read::<Fields>("params") else {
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
        cited = hold_to_class(&id_text, &name, &mut params, route, gate)?;
        if cited.is_some() {
            fields
                .0
                .retain(|name, _| matches!(name.as_str(), "jsonrpc" | "id" | "method" | "params"));
        }
        // The upstream is sent the nested fields that were checked.
        fields.set("params", &params.0);
        tool = Some(name);
    }
    Ok(Message {
        call: Rpc { id, method, tool },
        body: fields.to_body(),
        cited,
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

/// Why an answer is not carried, as the member is told.
const NOT_AN_ANSWER: &str = "the upstream's answer was not a JSON-RPC response to this request";
const TOO_LONG_A_LIST: &str =
    "the upstream listed more tools than the gateway reads: 4096, or 1 MiB of them";

/// The most tools a server may list, and the longest its list may be as JSON
/// text: far above any server's, and what keeps the list from costing more
/// memory than the answer that holds it.
const MAX_LISTED_TOOLS: usize = 4096;
const MAX_LISTED_BYTES: usize = 1024 * 1024;

/// Reads a list of tools, keeping the text of those the route names.
struct Carried<'r> {
    route: &'r Route,
    /// How many it has read.
    listed: &'r mut usize,
}

impl<'de> Visitor<'de> for Carried<'_> {
    type Value = Vec<&'de RawValue>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an array of tools")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Self::Value, A::Error> {
        let mut kept = Vec::new();
        while let Some(tool) = list.next_element::<&RawValue>()? {
            *self.listed += 1;
            if *self.listed > MAX_LISTED_TOOLS {
                return Err(de::Error::custom("too many tools"));
            }
            if serde_json::from_str::<ToolHead>(tool.get())
                .is_ok_and(|head| self.route.tools.contains(&head.name))
            {
                kept.push(tool);
            }
        }
        Ok(kept)
    }
}

#[derive(Deserialize)]
struct ToolHead {
    name: String,
}

/// Checks that `bytes` answer `rpc`: a JSON-RPC 2.0 object with the request's
/// `id` (compared as values, since a server may write the same string with
/// other escapes) and exactly one of `result` and `error`. A `tools/list`
/// result is cut to the tools the route names, and one over
/// [`MAX_LISTED_TOOLS`] or [`MAX_LISTED_BYTES`] is refused. `Err` says what
/// is wrong with the answer.
pub(super) fn check_answer(
    rpc: &Rpc,
    route: &Route,
    bytes: &[u8],
) -> Result<Checked, &'static str> {
    let mut fields = serde_json::from_slice::<Fields>(bytes).map_err(|_| NOT_AN_ANSWER)?;
    if !matches!(fields.read::<String>("jsonrpc"), Some(Ok(version)) if version == "2.0") {
        return Err(NOT_AN_ANSWER);
    }
    // A server may write each character of the same `id` as a six-byte escape.
    let id = fields
        .0
        .get("id")
        .and_then(|raw| read_id(raw.get().trim(), 6 * MAX_ID_BYTES));
    if id.as_ref() != Some(&rpc.id) {
        return Err(NOT_AN_ANSWER);
    }
    let (result, error) = (
        fields.0.contains_key("result"),
        fields.0.contains_key("error"),
    );
    if result == error {
        return Err(NOT_AN_ANSWER);
    }
    // An error is an object with an integer code, so that no code in the log
    // line only ever means a result. The rest of it is not looked into.
    let rpc_error = match fields.read::<Fields>("error") {
        Some(Ok(error)) => match error.read::<i64>("code") {
            Some(Ok(code)) => Some(code),
            _ => return Err(NOT_AN_ANSWER),
        },
        Some(Err(())) => return Err(NOT_AN_ANSWER),
        None => None,
    };
    if rpc.method != "tools/list" || !result {
        return Ok(Checked {
            body: None,
            rpc_error,
        });
    }
    let Some(Ok(mut list)) = fields.read::<Fields>("result") else {
        return Err(NOT_AN_ANSWER);
    };
    let Some(tools) = list.0.remove("tools") else {
        // Nothing listed, so nothing to cut.
        return Ok(Checked {
            body: None,
            rpc_error,
        });
    };
    if tools.get().len() > MAX_LISTED_BYTES {
        return Err(TOO_LONG_A_LIST);
    }
    let mut listed = 0;
    let kept = serde_json::Deserializer::from_str(tools.get())
        .deserialize_seq(Carried {
            route,
            listed: &mut listed,
        })
        .map_err(|_| {
            if listed > MAX_LISTED_TOOLS {
                TOO_LONG_A_LIST
            } else {
                NOT_AN_ANSWER
            }
        })?;
    list.set("tools", &kept);
    fields.set("result", &list.0);
    Ok(Checked {
        body: Some(fields.to_body()),
        rpc_error,
    })
}
