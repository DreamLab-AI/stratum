//! The far side of a federated memory request, without a relay: a peer
//! node's signer that wraps requests to the node under test and unwraps
//! its answers, a stand-in grant socket, and the grantee's signed request.

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use stratum_node_core::{
    DidNostr, ExpectedRequest, FederationRumor, MemoryAnswer, MemoryRequestEnvelope,
    NostrSecretKey, SignedEvent, UnixTime, MEMORY_ANSWER_KIND, MEMORY_FEDERATED_PATH,
    MEMORY_REQUEST_KIND,
};
use stratum_signer::client::AdminClient;
use stratum_signer::wire::{FederationUnwrapRequest, FederationWrapRequest};

use crate::common::{Node, Volume, ORIGIN};

/// Runs `future` to completion on a runtime of its own.
pub(crate) fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(future)
}

/// A peer node's signer: its node key seals what it sends, and opens what
/// is sent to it.
pub(crate) struct PeerSigner {
    volume: Volume,
    pub(crate) did: DidNostr,
}

impl PeerSigner {
    pub(crate) fn start() -> Self {
        let volume = Volume::new();
        let did = AdminClient::new(&volume.signer_admin)
            .list_keys()
            .expect("peer signer answers")
            .node;
        Self { volume, did }
    }

    fn client(&self) -> AdminClient {
        AdminClient::new(&self.volume.signer_admin)
    }

    /// Gift-wraps a rumor to `to`; returns the wrap and the rumor ID.
    pub(crate) fn wrap(
        &self,
        to: DidNostr,
        kind: u16,
        tags: Vec<Vec<String>>,
        content: String,
        at: u64,
    ) -> (SignedEvent, String) {
        let wrapped = self
            .client()
            .wrap_federation(&FederationWrapRequest {
                peer: to,
                kind,
                tags,
                content,
                created_at: UnixTime::from_secs(at),
            })
            .expect("wrap");
        (wrapped.wrap, wrapped.rumor_id)
    }

    /// A memory request rumor to `to` carrying `content`.
    pub(crate) fn request(&self, to: DidNostr, content: String, at: u64) -> (SignedEvent, String) {
        self.wrap(
            to,
            MEMORY_REQUEST_KIND,
            vec![vec!["p".to_owned(), to.to_hex()]],
            content,
            at,
        )
    }

    /// Opens a wrap sent to this peer; returns the verified sender and
    /// rumor.
    pub(crate) fn unwrap(&self, wrap: &SignedEvent) -> (DidNostr, FederationRumor) {
        self.try_unwrap(wrap).expect("unwrap")
    }

    /// Opens a wrap sent to this peer, or reports why the peer's signer
    /// would not.
    pub(crate) fn try_unwrap(
        &self,
        wrap: &SignedEvent,
    ) -> Result<(DidNostr, FederationRumor), stratum_signer::client::ClientError> {
        let opened = self
            .client()
            .unwrap_federation(&FederationUnwrapRequest { wrap: wrap.clone() })?;
        Ok((opened.sender, opened.rumor))
    }
}

/// One answer the node queued for the peer, opened.
#[derive(Debug, Clone)]
pub(crate) struct Opened {
    pub(crate) rumor: FederationRumor,
    pub(crate) answer: MemoryAnswer,
}

impl Opened {
    /// The value of the first tag named `name`.
    pub(crate) fn tag(&self, name: &str) -> Option<&str> {
        self.rumor
            .tags
            .iter()
            .find(|tag| tag.first().map(String::as_str) == Some(name))
            .and_then(|tag| tag.get(1))
            .map(String::as_str)
    }
}

/// Every memory answer in `node`'s outbox for `peer`, oldest first,
/// opened with the peer's key.
pub(crate) fn answers(node: &Node, peer: &PeerSigner) -> Vec<Opened> {
    let mut entries = node.store().federation_outbox(1000).expect("outbox");
    entries.reverse();
    entries
        .into_iter()
        .filter(|entry| entry.kind == MEMORY_ANSWER_KIND && entry.peer == peer.did)
        .map(|entry| {
            let wrap: SignedEvent = serde_json::from_str(&entry.wrap_json).expect("wrap json");
            let (sender, rumor) = peer.unwrap(&wrap);
            assert_eq!(sender, node.did, "sealed by the node");
            let answer = serde_json::from_str(&rumor.content).expect("an answer");
            Opened { rumor, answer }
        })
        .collect()
}

/// Hands `wrap` to the node as its relay subscription would, and waits
/// until the request it carries is answered or dropped.
pub(crate) fn deliver(node: &Node, wrap: &SignedEvent) {
    block_on(node.handle().receive_federation_wrap(wrap.clone()));
}

static AUX: AtomicU64 = AtomicU64::new(1 << 40);

/// What the grantee signs: the method, the URL and the body.
pub(crate) struct Signed<'a> {
    pub(crate) key: &'a NostrSecretKey,
    pub(crate) method: &'a str,
    pub(crate) url: String,
    pub(crate) body: String,
    pub(crate) at: u64,
}

impl<'a> Signed<'a> {
    /// The ordinary request: `POST <origin>/api/v1/memory/federated` over
    /// `body` at `at`.
    pub(crate) fn new(key: &'a NostrSecretKey, body: &Value, at: u64) -> Self {
        Self {
            key,
            method: "POST",
            url: format!("{ORIGIN}{MEMORY_FEDERATED_PATH}"),
            body: body.to_string(),
            at,
        }
    }

    /// The envelope content carrying `sent_body`, which may differ from
    /// what was signed.
    pub(crate) fn content_with(&self, sent_body: &str) -> String {
        let mut aux = [0u8; 32];
        aux[..8].copy_from_slice(&AUX.fetch_add(1, Ordering::SeqCst).to_be_bytes());
        let authorization = self
            .key
            .sign_request(
                &ExpectedRequest::new(self.method, &self.url, Some(self.body.as_bytes())),
                UnixTime::from_secs(self.at),
                &aux,
            )
            .expect("signs");
        MemoryRequestEnvelope::new(authorization, sent_body.to_owned()).to_content()
    }

    /// The envelope content carrying the body that was signed.
    pub(crate) fn content(&self) -> String {
        self.content_with(&self.body)
    }
}

/// A search body from `peer` to `node` on behalf of `grantor`.
pub(crate) fn search(node: DidNostr, peer: DidNostr, grantor: DidNostr, namespace: &str) -> Value {
    json!({
        "node": node.to_string(),
        "peer": peer.to_string(),
        "grantor": grantor.to_string(),
        "op": "search",
        "namespace": namespace,
        "query": "release plan",
        "limit": 5,
    })
}

/// A retrieve body.
pub(crate) fn retrieve(
    node: DidNostr,
    peer: DidNostr,
    grantor: DidNostr,
    namespace: &str,
    key: &str,
) -> Value {
    json!({
        "node": node.to_string(),
        "peer": peer.to_string(),
        "grantor": grantor.to_string(),
        "op": "retrieve",
        "namespace": namespace,
        "key": key,
    })
}

/// How the stand-in grant socket answers a call.
#[derive(Clone)]
pub(crate) enum Behaviour {
    /// The structured body given, as a successful tool result.
    Body(Value),
    /// A failed tool result.
    Error,
    /// Reads the call and never answers.
    Hang,
    /// Signals `entered`, waits for `release`, then answers with the body.
    Gate {
        body: Value,
        entered: mpsc::SyncSender<()>,
        release: Arc<Mutex<mpsc::Receiver<()>>>,
    },
}

/// A stand-in for a member's grant socket: newline JSON-RPC on
/// `<dir>/<member hex>/memory-grant.sock`, recording every call.
pub(crate) struct StandIn {
    calls: Arc<Mutex<Vec<Value>>>,
}

impl StandIn {
    pub(crate) fn start(dir: &Path, member: DidNostr, behaviour: Behaviour) -> Self {
        let member_dir = dir.join(member.to_hex());
        std::fs::create_dir_all(&member_dir).expect("member directory");
        let listener = UnixListener::bind(member_dir.join("memory-grant.sock")).expect("bind");
        let calls: Arc<Mutex<Vec<Value>>> = Arc::default();
        let recorded = Arc::clone(&calls);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let behaviour = behaviour.clone();
                let recorded = Arc::clone(&recorded);
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let call: Value = serde_json::from_str(&line).expect("a JSON-RPC line");
                    recorded.lock().expect("calls").push(call);
                    let body = match behaviour {
                        Behaviour::Body(body) => body,
                        Behaviour::Error => json!({"success": false, "error": "broken"}),
                        Behaviour::Hang => {
                            std::thread::sleep(Duration::from_secs(30));
                            return;
                        }
                        Behaviour::Gate {
                            body,
                            entered,
                            release,
                        } => {
                            let _ = entered.send(());
                            let _ = release.lock().expect("release").recv();
                            body
                        }
                    };
                    let is_error = body["success"] != json!(true);
                    let answer = json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "result": {
                            "content": [{"type": "text", "text": body.to_string()}],
                            "structuredContent": body,
                            "isError": is_error,
                        }
                    });
                    let mut stream = stream;
                    let _ = writeln!(stream, "{answer}");
                });
            }
        });
        Self { calls }
    }

    /// The calls received so far.
    pub(crate) fn calls(&self) -> Vec<Value> {
        self.calls.lock().expect("calls").clone()
    }
}

/// A successful search body with one row per `(namespace, key)`.
pub(crate) fn rows(entries: &[(&str, &str)]) -> Value {
    let results: Vec<Value> = entries
        .iter()
        .map(|(namespace, key)| {
            json!({"namespace": namespace, "key": key, "score": 0.71, "snippet": format!("about {key}")})
        })
        .collect();
    json!({"success": true, "count": results.len(), "results": results})
}
