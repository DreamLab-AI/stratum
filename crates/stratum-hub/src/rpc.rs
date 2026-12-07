//! JSON-RPC message classification, the id table that lets many HTTP clients
//! share one child, and the replies the hub composes itself.

use std::collections::HashMap;
use std::sync::Mutex;

use serde_json::{json, Value};
use tokio::sync::oneshot;

/// Protocol versions the hub will echo to a client that asks for them, when
/// the child negotiated that version or a newer one. Any other request gets
/// the child's own version.
const KNOWN_PROTOCOL_VERSIONS: [&str; 3] = ["2024-11-05", "2025-03-26", "2025-06-18"];

/// The requests a client may send to a shared child, besides `initialize`,
/// which the hub answers itself. Anything else, `logging/setLevel`,
/// `resources/subscribe` and every `notifications/*` method included, would
/// change the shared child's state for every other client or name a request
/// in the hub's id space, and is refused with `-32601`.
const ALLOWED_METHODS: [&str; 9] = [
    "tools/list",
    "tools/call",
    "resources/list",
    "resources/read",
    "resources/templates/list",
    "prompts/list",
    "prompts/get",
    "completion/complete",
    "ping",
];

/// True if a client request with this method may be forwarded to a resident
/// child.
pub(crate) fn is_allowed_method(method: &str) -> bool {
    ALLOWED_METHODS.contains(&method)
}

/// What one incoming JSON-RPC message is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Kind {
    /// `initialize` request, with the client's id.
    Initialize(Value),
    /// Any other request, with the client's id.
    Request(Value),
    /// A message with a method and no id.
    Notification,
    /// A result or error: a client answering a server request.
    Response,
    /// Not a JSON-RPC message; the text says why.
    Invalid(&'static str),
}

/// Classifies one parsed message.
pub(crate) fn classify(msg: &Value) -> Kind {
    let Some(obj) = msg.as_object() else {
        return Kind::Invalid("message is not an object");
    };
    let id = obj.get("id").filter(|v| !v.is_null());
    match obj.get("method").and_then(Value::as_str) {
        Some("initialize") => id.map_or(Kind::Invalid("initialize must carry an id"), |id| {
            Kind::Initialize(id.clone())
        }),
        Some(_) => id.map_or(Kind::Notification, |id| Kind::Request(id.clone())),
        None if obj.contains_key("result") || obj.contains_key("error") => Kind::Response,
        None => Kind::Invalid("message has neither method nor result"),
    }
}

/// A JSON-RPC error object addressed to `id`.
pub(crate) fn error_response(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// The `initialize` reply: the child's cached result.
///
/// The protocol version is the client's own request when the hub knows it and
/// it is not newer than the version the child negotiated, so a client pinned
/// to an older revision is not told one it did not ask for, and a client is
/// never promised a revision the child does not speak. Capabilities the hub
/// cannot deliver (see [`strip_undeliverable`]) are removed.
pub(crate) fn initialize_reply(id: &Value, mut result: Value, requested: Option<&str>) -> Value {
    if let Some(obj) = result.as_object_mut() {
        let negotiated = obj
            .get("protocolVersion")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let (Some(requested), Some(negotiated)) = (requested, negotiated) {
            // Versions are dates, so text order is time order.
            if KNOWN_PROTOCOL_VERSIONS.contains(&requested) && requested <= negotiated.as_str() {
                obj.insert("protocolVersion".into(), json!(requested));
            }
        }
        if let Some(capabilities) = obj.get_mut("capabilities") {
            strip_undeliverable(capabilities);
        }
    }
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// Removes what the hub cannot do from a child's capabilities: it offers no
/// stream to a client (so no `listChanged` or `subscribe`) and forwards no
/// `logging/setLevel`.
fn strip_undeliverable(capabilities: &mut Value) {
    let Some(map) = capabilities.as_object_mut() else {
        return;
    };
    map.remove("logging");
    for (feature, keys) in [
        ("tools", &["listChanged"][..]),
        ("prompts", &["listChanged"]),
        ("resources", &["listChanged", "subscribe"]),
    ] {
        if let Some(inner) = map.get_mut(feature).and_then(Value::as_object_mut) {
            for key in keys {
                inner.remove(*key);
            }
        }
    }
}

/// Which hub id a message answers, if it is a response.
pub(crate) fn response_id(msg: &Value) -> Option<u64> {
    let answers = msg.get("result").is_some() || msg.get("error").is_some();
    answers
        .then(|| msg.get("id").and_then(Value::as_u64))
        .flatten()
}

/// The requests awaiting an answer from one child, by the hub's own id.
///
/// Clients choose their own JSON-RPC ids and two of them will collide, so the
/// hub rewrites every request to a fresh counter value before it reaches the
/// child and restores the client's id on the way back.
#[derive(Debug, Default)]
pub(crate) struct Pending {
    inner: Mutex<PendingInner>,
}

#[derive(Debug, Default)]
struct PendingInner {
    next: u64,
    waiting: HashMap<u64, oneshot::Sender<Value>>,
}

impl Pending {
    /// Reserves a hub id and a receiver for its answer.
    pub(crate) fn register(&self) -> (u64, oneshot::Receiver<Value>) {
        let mut inner = self.inner.lock().expect("pending table lock poisoned");
        inner.next += 1;
        let id = inner.next;
        let (tx, rx) = oneshot::channel();
        inner.waiting.insert(id, tx);
        (id, rx)
    }

    /// Hands `msg` to whoever waits on `id`. False if nobody does (a late or
    /// unsolicited answer).
    pub(crate) fn complete(&self, id: u64, msg: Value) -> bool {
        let sender = self
            .inner
            .lock()
            .expect("pending table lock poisoned")
            .waiting
            .remove(&id);
        sender.is_some_and(|tx| tx.send(msg).is_ok())
    }

    /// Forgets `id` after its waiter gave up.
    pub(crate) fn cancel(&self, id: u64) {
        self.inner
            .lock()
            .expect("pending table lock poisoned")
            .waiting
            .remove(&id);
    }

    /// Wakes every waiter with a closed channel: the child is gone.
    pub(crate) fn fail_all(&self) {
        self.inner
            .lock()
            .expect("pending table lock poisoned")
            .waiting
            .clear();
    }

    /// Requests waiting now.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.inner
            .lock()
            .expect("pending table lock poisoned")
            .waiting
            .len()
    }
}

/// Replaces `msg`'s `id` with `id`, in place.
pub(crate) fn set_id(msg: &mut Value, id: u64) {
    if let Some(obj) = msg.as_object_mut() {
        obj.insert("id".into(), json!(id));
    }
}

/// How a request body failed to parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BodyError {
    /// Not JSON.
    Syntax,
    /// A batch with no message, or with more than the allowed number.
    Batch,
}

/// A top-level array that refuses to hold more than [`MAX_BATCH`] elements,
/// so a flat array of millions of values is never materialised.
struct BoundedList(Vec<Value>);

impl<'de> serde::Deserialize<'de> for BoundedList {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = BoundedList;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a batch of JSON-RPC messages")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut list = Vec::new();
                while let Some(message) = seq.next_element::<Value>()? {
                    if list.len() == MAX_BATCH {
                        return Err(serde::de::Error::custom("batch too long"));
                    }
                    list.push(message);
                }
                Ok(BoundedList(list))
            }
        }
        deserializer.deserialize_seq(Visitor)
    }
}

/// Most messages one batch may carry.
pub(crate) const MAX_BATCH: usize = 64;

/// Parses a request body into its messages and whether it was a batch. A
/// batch longer than [`MAX_BATCH`] is refused after reading that many
/// elements, not after parsing the rest.
pub(crate) fn parse_body(body: &[u8]) -> Result<(Vec<Value>, bool), BodyError> {
    if body.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'[') {
        return match serde_json::from_slice::<BoundedList>(body) {
            Ok(BoundedList(list)) if !list.is_empty() => Ok((list, true)),
            Ok(_) => Err(BodyError::Batch),
            Err(error) if error.is_data() => Err(BodyError::Batch),
            Err(_) => Err(BodyError::Syntax),
        };
    }
    serde_json::from_slice::<Value>(body)
        .map(|message| (vec![message], false))
        .map_err(|_| BodyError::Syntax)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_every_shape() {
        assert_eq!(
            classify(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"})),
            Kind::Initialize(json!(1))
        );
        assert_eq!(
            classify(&json!({"id": "a", "method": "tools/list"})),
            Kind::Request(json!("a"))
        );
        assert_eq!(
            classify(&json!({"method": "notifications/initialized"})),
            Kind::Notification
        );
        assert_eq!(
            classify(&json!({"id": null, "method": "x"})),
            Kind::Notification,
            "a null id is no id"
        );
        assert_eq!(classify(&json!({"id": 3, "result": {}})), Kind::Response);
        for bad in [
            json!({"method": "initialize"}),
            json!([1]),
            json!({"id": 1}),
            json!("text"),
        ] {
            assert!(matches!(classify(&bad), Kind::Invalid(_)), "{bad}");
        }
    }

    #[test]
    fn initialize_reply_echoes_a_known_version_only() {
        let base = json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}});
        let older = initialize_reply(&json!(7), base.clone(), Some("2025-03-26"));
        assert_eq!(older["id"], 7);
        assert_eq!(older["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(older["result"]["capabilities"]["tools"], json!({}));
        let newer = json!({"protocolVersion": "2024-11-05", "capabilities": {}});
        let told = initialize_reply(&json!(7), newer, Some("2025-06-18"));
        assert_eq!(
            told["result"]["protocolVersion"], "2024-11-05",
            "a client newer than the child is told the child's version"
        );
        let unknown = initialize_reply(&json!(7), base.clone(), Some("1999-01-01"));
        assert_eq!(unknown["result"]["protocolVersion"], "2025-06-18");
        let absent = initialize_reply(&json!(7), base, None);
        assert_eq!(absent["result"]["protocolVersion"], "2025-06-18");
    }

    #[test]
    fn response_id_requires_a_result_or_an_error() {
        assert_eq!(response_id(&json!({"id": 5, "result": 1})), Some(5));
        assert_eq!(response_id(&json!({"id": 5, "error": {}})), Some(5));
        assert_eq!(response_id(&json!({"id": 5, "method": "m"})), None);
        assert_eq!(response_id(&json!({"id": "5", "result": 1})), None);
    }

    #[test]
    fn colliding_client_ids_get_distinct_hub_ids() {
        let pending = Pending::default();
        let (first, mut first_rx) = pending.register();
        let (second, mut second_rx) = pending.register();
        assert_ne!(first, second, "two registrations never share an id");
        assert_eq!(pending.len(), 2);

        // Answers arrive out of order and reach the right waiter.
        assert!(pending.complete(second, json!({"id": second, "result": "two"})));
        assert!(pending.complete(first, json!({"id": first, "result": "one"})));
        assert_eq!(first_rx.try_recv().expect("answered")["result"], "one");
        assert_eq!(second_rx.try_recv().expect("answered")["result"], "two");
        assert_eq!(pending.len(), 0);
    }

    #[test]
    fn a_late_or_unknown_answer_is_not_delivered() {
        let pending = Pending::default();
        let (id, _rx) = pending.register();
        pending.cancel(id);
        assert!(!pending.complete(id, json!({"result": 1})), "cancelled");
        assert!(!pending.complete(999, json!({"result": 1})), "unknown");
    }

    #[test]
    fn failing_everything_closes_every_waiter() {
        let pending = Pending::default();
        let (_, mut rx) = pending.register();
        pending.fail_all();
        assert!(rx.try_recv().is_err(), "the sender was dropped");
        assert_eq!(pending.len(), 0);
    }

    #[test]
    fn only_the_listed_client_methods_are_forwarded() {
        for method in [
            "tools/list",
            "tools/call",
            "resources/list",
            "resources/read",
            "resources/templates/list",
            "prompts/list",
            "prompts/get",
            "completion/complete",
            "ping",
        ] {
            assert!(is_allowed_method(method), "{method}");
        }
        for method in [
            "initialize",
            "notifications/cancelled",
            "notifications/initialized",
            "logging/setLevel",
            "resources/subscribe",
            "resources/unsubscribe",
            "sampling/createMessage",
            "roots/list",
            "tools/call ",
            "Tools/call",
            "",
        ] {
            assert!(!is_allowed_method(method), "{method:?}");
        }
    }

    #[test]
    fn capabilities_the_hub_cannot_deliver_are_removed() {
        let result = json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {
                "tools": {"listChanged": true},
                "resources": {"subscribe": true, "listChanged": true},
                "prompts": {"listChanged": true},
                "logging": {},
                "completions": {}
            }
        });
        let caps = &initialize_reply(&json!(1), result, None)["result"]["capabilities"];
        assert_eq!(
            *caps,
            json!({"tools": {}, "resources": {}, "prompts": {}, "completions": {}})
        );
    }

    #[test]
    fn a_batch_is_bounded_while_it_is_read() {
        assert_eq!(parse_body(b" [] "), Err(BodyError::Batch));
        let at_limit = format!("[{}]", vec!["{}"; MAX_BATCH].join(","));
        assert_eq!(
            parse_body(at_limit.as_bytes()).map(|(l, b)| (l.len(), b)),
            Ok((MAX_BATCH, true))
        );
        let over = format!("[{}]", vec!["0"; MAX_BATCH + 1].join(","));
        assert_eq!(parse_body(over.as_bytes()), Err(BodyError::Batch));
        let flat = format!("[{}]", vec!["0"; 2_000_000].join(","));
        assert_eq!(parse_body(flat.as_bytes()), Err(BodyError::Batch));
        assert_eq!(parse_body(b"[1,"), Err(BodyError::Syntax));
        assert_eq!(parse_body(b"nope"), Err(BodyError::Syntax));
        assert_eq!(
            parse_body(b"{\"a\":1}").map(|(l, b)| (l.len(), b)),
            Ok((1, false))
        );
        assert_eq!(parse_body(b"7"), Ok((vec![json!(7)], false)));
    }

    #[test]
    fn set_id_replaces_only_the_id() {
        let mut out = json!({"id": "client", "method": "m", "params": {"a": 1}});
        set_id(&mut out, 42);
        assert_eq!(out["id"], 42);
        assert_eq!(out["method"], "m");
        assert_eq!(out["params"]["a"], 1);
    }
}
