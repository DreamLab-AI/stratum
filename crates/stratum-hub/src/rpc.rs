//! JSON-RPC message classification, the id table that lets many HTTP clients
//! share one child, and the replies the hub composes itself.

use std::collections::HashMap;
use std::sync::Mutex;

use serde_json::{json, Value};
use tokio::sync::oneshot;

/// Protocol versions the hub will echo to a client that asks for them. Any
/// other request gets the child's own version.
const KNOWN_PROTOCOL_VERSIONS: [&str; 3] = ["2024-11-05", "2025-03-26", "2025-06-18"];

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

/// True for the client's `notifications/initialized`. The hub initialises
/// each child once itself, so a client's copy is not forwarded.
pub(crate) fn is_initialized_notification(msg: &Value) -> bool {
    msg.get("method").and_then(Value::as_str) == Some("notifications/initialized")
        && msg.get("id").is_none()
}

/// A JSON-RPC error object addressed to `id`.
pub(crate) fn error_response(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// The `initialize` reply: the child's cached result, with the protocol
/// version set to the client's own request when the hub knows it, so a client
/// pinned to an older revision is not told a version it did not ask for.
pub(crate) fn initialize_reply(id: &Value, mut result: Value, requested: Option<&str>) -> Value {
    if let (Some(requested), Some(obj)) = (requested, result.as_object_mut()) {
        if KNOWN_PROTOCOL_VERSIONS.contains(&requested) {
            obj.insert("protocolVersion".into(), json!(requested));
        }
    }
    json!({"jsonrpc": "2.0", "id": id, "result": result})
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

/// `msg` with its `id` replaced by `id`.
pub(crate) fn with_id(mut msg: Value, id: u64) -> Value {
    if let Some(obj) = msg.as_object_mut() {
        obj.insert("id".into(), json!(id));
    }
    msg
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
    fn initialized_notification_is_recognised_only_without_an_id() {
        assert!(is_initialized_notification(
            &json!({"method": "notifications/initialized"})
        ));
        assert!(!is_initialized_notification(
            &json!({"id": 1, "method": "notifications/initialized"})
        ));
        assert!(!is_initialized_notification(
            &json!({"method": "notifications/progress"})
        ));
    }

    #[test]
    fn initialize_reply_echoes_a_known_version_only() {
        let base = json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}});
        let older = initialize_reply(&json!(7), base.clone(), Some("2025-03-26"));
        assert_eq!(older["id"], 7);
        assert_eq!(older["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(older["result"]["capabilities"]["tools"], json!({}));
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
    fn with_id_replaces_only_the_id() {
        let out = with_id(
            json!({"id": "client", "method": "m", "params": {"a": 1}}),
            42,
        );
        assert_eq!(out["id"], 42);
        assert_eq!(out["method"], "m");
        assert_eq!(out["params"]["a"], 1);
    }
}
