//! A stand-in gate for the tenant commands: plain HTTP on loopback, the
//! Step 2 request grammar, `Host` and signed-URL checks against a canonical
//! origin, the admission routes, and an in-memory pod store that serves
//! listings in the JSON-LD shape the pod server was observed to write. It
//! can misbehave on request.

#![allow(
    dead_code,
    unreachable_pub,
    clippy::allow_attributes,
    reason = "shared by several test crates, each using a different subset"
)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use base64::Engine as _;
use serde_json::{json, Value as Json};
use stratum_node_core::{
    admission_notice_v1_sha256, render_offered, verify_request, AdmissionClaim, ApplicationId,
    DidNostr, EgressDestination, EgressTerms, ExpectedRequest, InstallationId, InvitationId,
    LanDestination, Manifest, MemberState, NostrSecretKey, OfferedGrant, RequestPolicy,
    Sha256Digest, UnixTime, ADMISSION_NOTICE_V1,
};

/// The canonical origin the stand-in gate serves.
pub const ORIGIN: &str = "https://stratum.test";
/// Its authority, the only `Host` accepted.
pub const AUTHORITY: &str = "stratum.test";

/// One request as the stand-in received it.
#[derive(Debug, Clone)]
pub struct GateRequest {
    pub method: String,
    /// The request target as received (path and query).
    pub target: String,
    /// Header names lowercased, duplicates kept, in arrival order.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// The verified signer, when an `Authorization` header verified.
    pub signer: Option<DidNostr>,
    /// The event ID in the `Authorization` header, if any.
    pub event_id: Option<String>,
    /// The raw `Authorization` value.
    pub authorization: Option<String>,
}

impl GateRequest {
    /// Returns the first value of a header.
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    }

    /// Returns the path part of the target.
    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or("")
    }
}

/// A member of the stand-in node.
#[derive(Debug, Clone)]
pub struct Member {
    pub state: MemberState,
    pub operation_id: String,
    /// How many more operation polls answer `reserved` before the member is
    /// provisioned.
    pub polls_left: u32,
    pub last_error: Option<String>,
}

/// A stored pod resource.
#[derive(Debug, Clone)]
pub struct Stored {
    pub content_type: String,
    pub bytes: Vec<u8>,
}

/// A forced response.
#[derive(Debug, Clone)]
pub struct Forced {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// The mutable state of the stand-in.
pub struct GateState {
    /// The canonical origin this gate serves: [`ORIGIN`] unless the gate
    /// was started with [`StandInGate::start_at`].
    pub origin: String,
    pub node: DidNostr,
    pub members: HashMap<DidNostr, Member>,
    /// Invitation (hex) → (subject, used).
    pub invitations: HashMap<String, (DidNostr, bool)>,
    /// Pod path → resource. Containers are keys ending in `/` with empty
    /// bytes.
    pub pods: BTreeMap<String, Stored>,
    /// Event ID → stored redeem response.
    pub stored: HashMap<String, (u16, String)>,
    /// Every event ID presented so far: a second presentation is refused
    /// with 401, as the gate's replay cache and the pod server do.
    pub seen_events: BTreeSet<String>,
    pub requests: Vec<GateRequest>,
    /// Everything that broke the grammar or the signing rules.
    pub violations: Vec<String>,
    pub polls_to_provision: u32,
    pub notice_node: Option<DidNostr>,
    pub notice_origin: Option<String>,
    pub notice_text: Option<String>,
    pub notice_hash: Option<String>,
    /// Commit the next redemption but close without answering.
    pub drop_next_redeem: bool,
    /// (method, path) → forced response.
    pub forced: HashMap<(String, String), Forced>,
    /// Container → extra `ldp:contains` entries.
    pub extra_children: HashMap<String, Vec<Json>>,
    /// Paths answered with a redirect.
    pub redirects: BTreeSet<String>,
    /// Paths deleted just before their first `GET` is answered.
    pub vanish_on_get: BTreeSet<String>,
    /// Paths whose bytes change right after their first `GET`.
    pub change_after_get: BTreeSet<String>,
    /// Error bodies echo the `Authorization` value they received.
    pub echo_authorization: bool,
    /// The probe reads back other bytes.
    pub corrupt_probe: bool,
    /// Refuse this many more signed pod requests with 503 `gate_unavailable`
    /// and `Retry-After: 0`. Use `busy_field` to mark a gate refusal.
    pub busy_next: u32,
    /// A field the 503s of `busy_next` also carry (`Stratum-Hold: start`, as
    /// a gate that has just started sends).
    pub busy_field: Option<(String, String)>,
    pub rate_limited_next: u32,
    pub rate_limit_retry_after: u64,
    /// Owners whose pods are over quota: `PUT` is 507 before the body.
    pub over_quota: BTreeSet<DidNostr>,
    /// (method, path) → a response sent once instead of handling the
    /// request, then forgotten.
    pub fail_once: HashMap<(String, String), Forced>,
    /// The next `PUT` of the path loses a race: another writer stores
    /// these bytes first, and the `PUT` is answered 412.
    pub lose_race_once: HashMap<String, Stored>,
    /// (method, path) → handle the request (so a write commits) and then
    /// close without answering, once.
    pub drop_once: BTreeSet<(String, String)>,
    /// Suspend this member just after the first `HEAD` of a pod resource is
    /// answered (an export's verification pass).
    pub suspend_after_head: Option<DidNostr>,
    /// Departed (removed or cancelled) keys whose earlier pod data is still
    /// on disk: their redemption is 409 `pod_data_present`.
    pub pod_data_present: BTreeSet<DidNostr>,
    /// Path → (GETs still to answer as stored, then the bytes it holds, or
    /// `None` to delete it): another writer changes it after the client
    /// has read it that many times.
    pub swap_after_gets: HashMap<String, (u32, Option<Vec<u8>>)>,
    /// Path → bytes stored instead of the body of the next `PUT`, which is
    /// still answered as a success: the read-back then differs.
    pub tamper_next_put: HashMap<String, Vec<u8>>,
    /// The scripted controller behind the tenant routes.
    pub apps: Apps,
    /// The scripted controller behind the Step 4e memory routes.
    pub memory: MemoryRoutes,
    /// Keys the stand-in's steward route accepts (forum tier).
    pub stewards: BTreeSet<DidNostr>,
    /// Invitations the steward route has issued.
    pub steward_issued: u8,
}

/// The scripted controller behind the Step 4e member routes: grants on this
/// node, and requests its members carry to a granting node with their
/// answers, in the node-core wire shapes.
#[derive(Default)]
pub struct MemoryRoutes {
    /// Every grant, oldest first, as `MemoryGrantView` JSON.
    pub grants: Vec<Json>,
    /// Requests carried to a peer, by rumor ID.
    pub remote: BTreeMap<String, RemoteEntry>,
    /// Every `RemoteMemoryRequest` body received, parsed, with its signer.
    pub asked: Vec<(DidNostr, Json)>,
    /// How each new request is answered.
    pub script: RemoteScript,
    /// Refuse the next grant with (status, code, message).
    pub refuse_grant: Option<(u16, String, String)>,
}

/// How the scripted node answers a request it carried.
#[derive(Debug, Clone, Default)]
pub enum RemoteOutcome {
    /// Never answered while the test runs.
    #[default]
    Pending,
    /// Answered with this `MemoryAnswer` JSON.
    Answered(Json),
    /// Expired with no answer.
    Expired,
}

/// The answer each new request gets, after `pending_polls` reads that
/// show it pending.
#[derive(Debug, Clone, Default)]
pub struct RemoteScript {
    pub pending_polls: u32,
    pub outcome: RemoteOutcome,
}

/// One request a member asked the scripted node to carry.
#[derive(Debug, Clone)]
pub struct RemoteEntry {
    pub member: DidNostr,
    pub peer: DidNostr,
    pub polls_left: u32,
    pub outcome: RemoteOutcome,
    /// An answer is shown once; the row is then gone.
    pub read: bool,
}

/// The scripted controller behind the Step 3b-2 tenant routes: the
/// catalogue, installations, consent, runs, withdrawal, cleanup and resume,
/// with the node-core wire shapes.
#[derive(Default)]
pub struct Apps {
    /// Catalogue entries: (application ID, manifest JSON).
    pub catalogue: Vec<(String, Json)>,
    /// Installations by ID.
    pub installations: BTreeMap<String, AppInstallation>,
    /// Operation ID → (route, body, stored reply): a resend with the same
    /// route and body gets the reply; anything else is 409.
    pub operations: HashMap<String, (String, Vec<u8>, u16, String)>,
    /// Installations created so far, for IDs and application keys.
    pub created: u32,
    /// Refuse the next consent with (status, code).
    pub refuse_consent: Option<(u16, String)>,
    /// After this many more reads of an installation, it is withdrawn, as
    /// by the member's other device.
    pub withdraw_after_reads: Option<u32>,
    /// Offer a grant whose text differs from what the manifest renders.
    pub tamper_grant: bool,
    /// Offer the owner's own key as the application key.
    pub offer_owner_key: bool,
    /// Every consent body received, parsed.
    pub consents: Vec<Json>,
    /// Every cleanup body received, parsed.
    pub cleanups: Vec<Json>,
    /// The scripted secrets of Step 4f, slice 2.
    pub secrets: SecretsScript,
    /// The scripted egress of Step 4f, slice 3.
    pub egress: EgressScript,
}

/// How the scripted controller spoils the terms it offers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tamper {
    /// The terms as the node computes them.
    #[default]
    None,
    /// The hash is not the hash of the terms sent.
    Hash,
    /// A destination the manifest does not declare, with a matching hash.
    ExtraDestination,
    /// A secret name the manifest does not declare, with a matching hash.
    ExtraSecret,
    /// A LAN destination the manifest does not declare, with a matching
    /// hash.
    ExtraLan,
    /// The declaration that the application acts, which its manifest does
    /// not make, with a matching hash.
    ExtraActuation,
}

/// What the scripted controller says of egress: whether the application
/// is approved for it, how it spoils the offer, what is in force and
/// whether it refuses the consent for its terms.
#[derive(Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "a script of independent switches the tests flip one at a time"
)]
pub struct EgressScript {
    /// The administrator approved the application's external list.
    pub approved: bool,
    /// The administrator approved its LAN list.
    pub lan: bool,
    /// The administrator approved its declaration that it acts.
    pub actuation: bool,
    /// How the offer is spoiled.
    pub tamper: Tamper,
    /// Answer the next consent `409 terms_changed`.
    pub terms_changed_next: bool,
    /// What `GET …/egress` says is in force; `None` means all consented.
    pub in_force: Option<Vec<Json>>,
    /// Bytes carried today.
    pub bytes_today: u64,
}

/// What the scripted controller says and keeps of secrets: the recipient it
/// states and the node-signed event over it (the test builds both), the
/// state of each secret, and every set and delete body received.
#[derive(Default)]
pub struct SecretsScript {
    /// The recipient the answer states; empty answers 503.
    pub recipient: String,
    /// The node's signed event over it, as JSON.
    pub recipient_event: Json,
    /// Secret name → state (`set`, `missing`); absent is `unset`.
    pub states: BTreeMap<String, String>,
    /// Every `POST …/secret` body received, parsed.
    pub sets: Vec<Json>,
    /// Every `POST …/secret-delete` body received, parsed.
    pub deletes: Vec<Json>,
}

/// One installation of the scripted controller.
pub struct AppInstallation {
    /// The `InstallationView` JSON the routes answer with.
    pub view: Json,
    /// The application's manifest.
    pub manifest: Manifest,
    /// The installation's application key.
    pub app: DidNostr,
    /// The grant offered at creation.
    pub grant: OfferedGrant,
    /// Its jobs, as `JobView` JSON.
    pub jobs: Vec<Json>,
    /// The egress terms the node offered at creation, as
    /// `OfferedEgress` JSON, if the application has any.
    pub egress: Option<Json>,
    /// The hash a consent must carry, as the node computes it.
    pub egress_hash: Option<String>,
    /// What the member consented to, as `OfferedEgress` JSON: the offer at
    /// the time of the consent, or of the last second consent.
    pub consented: Option<Json>,
    /// Every second-consent body received, parsed.
    pub reconsents: Vec<Json>,
}

/// A stand-in gate on an ephemeral loopback port.
pub struct StandInGate {
    pub port: u16,
    pub state: Arc<Mutex<GateState>>,
}

impl StandInGate {
    /// Starts a gate for the node `node`, serving [`ORIGIN`].
    pub fn start(node: DidNostr) -> Self {
        Self::start_at(node, ORIGIN)
    }

    /// Starts a gate for the node `node` whose canonical origin is
    /// `origin`: the only origin it accepts in `Host` and in a signed URL.
    pub fn start_at(node: DidNostr, origin: &str) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind stand-in gate");
        let port = listener.local_addr().expect("addr").port();
        let state = Arc::new(Mutex::new(GateState {
            origin: origin.to_owned(),
            node,
            members: HashMap::new(),
            invitations: HashMap::new(),
            pods: BTreeMap::new(),
            stored: HashMap::new(),
            seen_events: BTreeSet::new(),
            requests: Vec::new(),
            violations: Vec::new(),
            polls_to_provision: 1,
            notice_node: None,
            notice_origin: None,
            notice_text: None,
            notice_hash: None,
            drop_next_redeem: false,
            forced: HashMap::new(),
            extra_children: HashMap::new(),
            redirects: BTreeSet::new(),
            vanish_on_get: BTreeSet::new(),
            change_after_get: BTreeSet::new(),
            echo_authorization: false,
            corrupt_probe: false,
            busy_next: 0,
            busy_field: None,
            rate_limited_next: 0,
            rate_limit_retry_after: 0,
            over_quota: BTreeSet::new(),
            fail_once: HashMap::new(),
            lose_race_once: HashMap::new(),
            drop_once: BTreeSet::new(),
            suspend_after_head: None,
            pod_data_present: BTreeSet::new(),
            swap_after_gets: HashMap::new(),
            tamper_next_put: HashMap::new(),
            apps: Apps::default(),
            memory: MemoryRoutes::default(),
            stewards: BTreeSet::new(),
            steward_issued: 0,
        }));
        let st = Arc::clone(&state);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let st = Arc::clone(&st);
                thread::spawn(move || handle(stream, &st));
            }
        });
        Self { port, state }
    }

    /// Returns `127.0.0.1:<port>`, for `--connect`.
    pub fn connect(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    /// Returns the environment that points tenant commands at this gate.
    pub fn env(&self) -> Vec<(String, String)> {
        vec![
            ("STRATUM_ORIGIN".to_owned(), ORIGIN.to_owned()),
            ("STRATUM_CONNECT".to_owned(), self.connect()),
        ]
    }

    /// Changes the state.
    pub fn with<R>(&self, f: impl FnOnce(&mut GateState) -> R) -> R {
        f(&mut self.state.lock().expect("lock"))
    }

    /// Returns and clears the recorded requests.
    pub fn take(&self) -> Vec<GateRequest> {
        std::mem::take(&mut self.state.lock().expect("lock").requests)
    }

    /// Returns the violations recorded so far.
    pub fn violations(&self) -> Vec<String> {
        self.state.lock().expect("lock").violations.clone()
    }

    /// Issues an invitation for `subject` and returns its identifier.
    pub fn invite(&self, subject: DidNostr) -> InvitationId {
        let id = InvitationId::from_bytes([0x5a; 16]);
        self.with(|st| st.invitations.insert(id.to_hex(), (subject, false)));
        id
    }

    /// Makes `owner` a member in `state` with a provisioned pod.
    pub fn add_member(&self, owner: DidNostr, state: MemberState) {
        self.with(|st| {
            st.members.insert(
                owner,
                Member {
                    state,
                    operation_id: format!("op-{}", &owner.to_hex()[..16]),
                    polls_left: 0,
                    last_error: None,
                },
            );
            provision(st, owner);
        });
    }

    /// Writes a resource directly into the store.
    pub fn put(&self, path: &str, content_type: &str, bytes: &[u8]) {
        self.with(|st| {
            st.pods.insert(
                path.to_owned(),
                Stored {
                    content_type: content_type.to_owned(),
                    bytes: bytes.to_vec(),
                },
            );
        });
    }

    /// Answers the next `method path` with `status` and `body` instead of
    /// handling it, once.
    pub fn fail_once(&self, method: &str, path: &str, status: u16, body: &str) {
        self.with(|st| {
            st.fail_once.insert(
                (method.to_owned(), path.to_owned()),
                Forced {
                    status,
                    headers: Vec::new(),
                    body: body.to_owned(),
                },
            );
        });
    }

    /// Has the next `PUT path` lose a race to another writer, who stores
    /// `bytes` as `content_type` just before it: the `PUT` is answered 412
    /// and the competing bytes are what the store then holds.
    pub fn lose_race_once(&self, path: &str, content_type: &str, bytes: &[u8]) {
        self.with(|st| {
            st.lose_race_once.insert(
                path.to_owned(),
                Stored {
                    content_type: content_type.to_owned(),
                    bytes: bytes.to_vec(),
                },
            );
        });
    }

    /// Handles the next `method path` and then closes without answering,
    /// once: the write commits but its answer is lost.
    pub fn drop_once(&self, method: &str, path: &str) {
        self.with(|st| {
            st.drop_once.insert((method.to_owned(), path.to_owned()));
        });
    }

    /// Lists an approved application in the catalogue.
    pub fn approve(&self, application: &str, manifest: &Json) {
        self.with(|st| {
            st.apps
                .catalogue
                .push((application.to_owned(), manifest.clone()));
        });
    }

    /// Returns a copy of an installation's view.
    pub fn installation(&self, id: &str) -> Json {
        self.with(|st| st.apps.installations[id].view.clone())
    }

    /// Returns an installation's application key.
    pub fn app_key(&self, id: &str) -> DidNostr {
        self.with(|st| st.apps.installations[id].app)
    }

    /// Returns the bytes stored at a pod path, if any.
    pub fn stored(&self, path: &str) -> Option<Vec<u8>> {
        self.with(|st| st.pods.get(path).map(|s| s.bytes.clone()))
    }

    /// Has another writer change `path` after the client has read it `gets`
    /// more times: to `bytes`, or deleted with `None`.
    pub fn swap_after_gets(&self, path: &str, gets: u32, bytes: Option<&[u8]>) {
        self.with(|st| {
            st.swap_after_gets
                .insert(path.to_owned(), (gets, bytes.map(<[u8]>::to_vec)));
        });
    }

    /// Forces a response for a method and path.
    pub fn force(&self, method: &str, path: &str, status: u16, body: &str) {
        self.with(|st| {
            st.forced.insert(
                (method.to_owned(), path.to_owned()),
                Forced {
                    status,
                    headers: Vec::new(),
                    body: body.to_owned(),
                },
            );
        });
    }
}

/// Creates the pod root and root ACL of `owner`.
fn provision(st: &mut GateState, owner: DidNostr) {
    let pk = owner.to_hex();
    st.pods
        .entry(format!("/pods/{pk}/"))
        .or_insert_with(|| Stored {
            content_type: String::new(),
            bytes: Vec::new(),
        });
    st.pods
        .entry(format!("/pods/{pk}.acl"))
        .or_insert_with(|| Stored {
            content_type: "text/turtle".to_owned(),
            bytes: format!(
                "@prefix acl: <http://www.w3.org/ns/auth/acl#>.\n<#owner> a acl:Authorization; \
                 acl:agent <did:nostr:{pk}>; acl:accessTo </pods/{pk}/>; acl:default </pods/{pk}/>; \
                 acl:mode acl:Read, acl:Write, acl:Control.\n"
            )
            .into_bytes(),
        });
}

/// The entity tag of `bytes`: their quoted SHA-256.
pub fn etag(bytes: &[u8]) -> String {
    format!("\"{}\"", Sha256Digest::of(bytes))
}

/// Reads one request, answers it and closes the connection.
#[expect(
    clippy::too_many_lines,
    reason = "the whole request grammar check in one place, in the order the gate applies it"
)]
fn handle(stream: TcpStream, state: &Mutex<GateState>) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let request_line = line.trim_end().to_owned();
    let mut headers = Vec::new();
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 {
            return;
        }
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':').expect("header line");
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
    }
    let mut parts = request_line.split(' ');
    let method = parts.next().unwrap_or("").to_owned();
    let target = parts.next().unwrap_or("").to_owned();
    let version = parts.next().unwrap_or("").to_owned();
    let count = |name: &str| headers.iter().filter(|(n, _)| n == name).count();
    let mut violations = Vec::new();
    if version != "HTTP/1.1" {
        violations.push(format!("{request_line}: not HTTP/1.1"));
    }
    if !target.starts_with('/') {
        violations.push(format!("{request_line}: target not in origin form"));
    }
    // The first five are the grammar's; `accept` and `user-agent` would only
    // repeat if the client library added its own beside the client's.
    for name in [
        "host",
        "authorization",
        "content-length",
        "content-type",
        "origin",
        "accept",
        "user-agent",
    ] {
        if count(name) > 1 {
            violations.push(format!("{request_line}: more than one {name}"));
        }
    }
    for name in ["transfer-encoding", "upgrade", "expect"] {
        if count(name) > 0 {
            violations.push(format!("{request_line}: carries {name}"));
        }
    }
    for (name, value) in &headers {
        if name == "connection"
            && !matches!(value.to_ascii_lowercase().as_str(), "keep-alive" | "close")
        {
            violations.push(format!("{request_line}: connection {value}"));
        }
    }
    if method == "PUT" && count("content-length") == 0 {
        violations.push(format!("{request_line}: PUT without content-length"));
    }
    let length: usize = headers
        .iter()
        .find(|(n, _)| n == "content-length")
        .map_or(0, |(_, v)| v.parse().expect("content-length"));
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).expect("read body");

    let origin = state.lock().expect("lock").origin.clone();
    let authority = origin
        .split_once("://")
        .map_or(origin.as_str(), |(_, authority)| authority);
    let host = headers
        .iter()
        .find(|(n, _)| n == "host")
        .map(|(_, v)| v.clone());
    if host.as_deref() != Some(authority) {
        violations.push(format!("{request_line}: host {host:?}"));
    }
    let authorization = headers
        .iter()
        .find(|(n, _)| n == "authorization")
        .map(|(_, v)| v.clone());
    let mut signer = None;
    let mut event_id = None;
    if let Some(auth) = &authorization {
        event_id = Some(event_id_of(auth));
        let url = format!("{origin}{target}");
        let signed_body = matches!(method.as_str(), "PUT" | "POST").then_some(body.as_slice());
        match verify_request(
            auth,
            &ExpectedRequest::new(&method, &url, signed_body),
            now(),
            &RequestPolicy::new(),
        ) {
            Ok(verified) => signer = Some(verified.signer()),
            Err(err) => violations.push(format!("{request_line}: signature {err}")),
        }
    }
    let request = GateRequest {
        method,
        target,
        headers,
        body,
        signer,
        event_id,
        authorization,
    };
    let reply = {
        let mut st = state.lock().expect("lock");
        st.requests.push(request.clone());
        let bad = !violations.is_empty();
        st.violations.extend(violations);
        if bad {
            Some(envelope(
                400,
                "bad_request",
                "the stand-in gate refused the request",
            ))
        } else {
            let reply = respond(&request, &mut st);
            let key = (request.method.clone(), request.path().to_owned());
            if st.drop_once.remove(&key) {
                None
            } else {
                reply
            }
        }
    };
    let mut stream = stream;
    if let Some(reply) = reply {
        let mut head = format!("HTTP/1.1 {} X\r\n", reply.status);
        for (name, value) in &reply.headers {
            let _ = write!(head, "{name}: {value}\r\n");
        }
        let _ = write!(
            head,
            "Content-Length: {}
Connection: close

",
            reply.body.len()
        );
        let _ = stream.write_all(head.as_bytes());
        if request.method != "HEAD" {
            let _ = stream.write_all(&reply.body);
        }
        let _ = stream.flush();
    }
    let _ = stream.shutdown(Shutdown::Both);
}

/// A response the stand-in sends.
struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

/// An error in the envelope.
fn envelope(status: u16, code: &str, message: &str) -> Reply {
    Reply {
        status,
        headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
        body: json!({"error": {"code": code, "message": message}})
            .to_string()
            .into_bytes(),
    }
}

/// A pod server error: plain text, not the envelope.
fn plain(status: u16, text: &str) -> Reply {
    Reply {
        status,
        headers: vec![("Content-Type".to_owned(), "text/plain".to_owned())],
        body: text.as_bytes().to_vec(),
    }
}

/// A JSON success.
fn ok_json(value: &Json) -> Reply {
    Reply {
        status: 200,
        headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
        body: value.to_string().into_bytes(),
    }
}

/// The steward route (forum tier): a listed signer's `{node, operation_id,
/// subject, expires_in?}` is answered 201 with an invitation and its join
/// link; any other signer 403, no signature 401, another node 400.
fn steward_issue(req: &GateRequest, st: &mut GateState) -> Reply {
    let Some(signer) = req.signer else {
        return envelope(401, "unauthorized", "signature required");
    };
    if !st.stewards.contains(&signer) {
        return envelope(403, "forbidden", "signer is not a steward of this node");
    }
    let Ok(body) = serde_json::from_slice::<Json>(&req.body) else {
        return envelope(400, "bad_request", "not json");
    };
    if body["node"] != json!(st.node) {
        return envelope(400, "bad_request", "request names another node");
    }
    st.steward_issued += 1;
    let invitation = format!("{:032x}", 0xabc0 + u32::from(st.steward_issued));
    let expires_in = body["expires_in"].as_u64().unwrap_or(86_400);
    Reply {
        status: 201,
        headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
        body: json!({
            "invitation": invitation,
            "subject": body["subject"],
            "expires_at": now().as_secs() + expires_in,
            "origin": st.origin,
            "node": st.node,
            "join_url": format!("{}/#/join/{invitation}", st.origin),
        })
        .to_string()
        .into_bytes(),
    }
}

/// Routes one request.
#[allow(
    clippy::too_many_lines,
    reason = "one arm per stand-in route reads better whole"
)]
fn respond(req: &GateRequest, st: &mut GateState) -> Option<Reply> {
    let origin = st.origin.clone();
    let path = req.path().to_owned();
    // A redemption looks up its stored response first (E2.5), so it checks
    // replays itself.
    if path != "/api/v1/admission/redeem" {
        if let Some(event) = &req.event_id {
            if !st.seen_events.insert(event.clone()) {
                st.violations.push(format!(
                    "{} {}: event presented twice",
                    req.method, req.target
                ));
                return Some(envelope(401, "unauthorized", "event already used"));
            }
        }
    }
    if st.rate_limited_next > 0 && path.starts_with("/pods/") && req.authorization.is_some() {
        st.rate_limited_next -= 1;
        let mut reply = envelope(
            429,
            "rate_limited",
            "signed pod request rate limit exceeded",
        );
        reply.headers.push((
            "Retry-After".to_owned(),
            st.rate_limit_retry_after.to_string(),
        ));
        return Some(reply);
    }
    if st.busy_next > 0 && path.starts_with("/pods/") && req.authorization.is_some() {
        st.busy_next -= 1;
        let mut reply = envelope(503, "gate_unavailable", "writes are paused");
        reply
            .headers
            .push(("Retry-After".to_owned(), "0".to_owned()));
        if let Some(field) = st.busy_field.clone() {
            reply.headers.push(field);
        }
        return Some(reply);
    }
    if req.method == "PUT" {
        if let Some(competing) = st.lose_race_once.remove(&path) {
            st.pods.insert(path.clone(), competing);
            return Some(envelope(412, "precondition_failed", "the resource changed"));
        }
    }
    if let Some(forced) = st.fail_once.remove(&(req.method.clone(), path.clone())) {
        return Some(Reply {
            status: forced.status,
            headers: forced.headers,
            body: forced.body.into_bytes(),
        });
    }
    if let Some(forced) = st.forced.get(&(req.method.clone(), path.clone())) {
        let mut body = forced.body.clone();
        if st.echo_authorization {
            body = body.replace("{auth}", req.authorization.as_deref().unwrap_or(""));
        }
        return Some(Reply {
            status: forced.status,
            headers: forced.headers.clone(),
            body: body.into_bytes(),
        });
    }
    if st.echo_authorization && req.authorization.is_some() {
        let auth = req.authorization.clone().unwrap_or_default();
        let token = auth.strip_prefix("Nostr ").unwrap_or("").to_owned();
        return Some(Reply {
            status: 403,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: json!({"error": {"code": "forbidden",
                "message": format!("refused {auth} and {token}"),
                "errors": [{"path": token, "message": auth}]}})
            .to_string()
            .into_bytes(),
        });
    }
    match (req.method.as_str(), path.as_str()) {
        ("GET", "/api/v1/admission/notice") => {
            let text = st
                .notice_text
                .clone()
                .unwrap_or_else(|| ADMISSION_NOTICE_V1.to_owned());
            let hash = st
                .notice_hash
                .clone()
                .unwrap_or_else(|| Sha256Digest::of(text.as_bytes()).to_hex());
            Some(ok_json(&json!({
                "node": st.notice_node.unwrap_or(st.node),
                "origin": st.notice_origin.clone().unwrap_or_else(|| st.origin.clone()),
                "notice": text,
                "notice_sha256": hash,
            })))
        }
        ("POST", "/api/v1/admission/redeem") => redeem(req, st),
        ("POST", "/api/v1/steward/invitations") => Some(steward_issue(req, st)),
        ("GET", "/api/v1/admission/operation") => {
            let Some(signer) = req.signer else {
                return Some(envelope(401, "unauthorized", "signature required"));
            };
            let Some(member) = st.members.get_mut(&signer) else {
                return Some(envelope(404, "not_found", "no membership"));
            };
            if member.state == MemberState::Reserved {
                if member.polls_left == 0 {
                    member.state = MemberState::Provisioned;
                } else {
                    member.polls_left -= 1;
                }
            }
            let member = member.clone();
            if member.state == MemberState::Provisioned {
                provision(st, signer);
            }
            Some(ok_json(&operation_json(&origin, &signer, &member)))
        }
        ("POST", "/api/v1/admission/confirm") => {
            let Some(signer) = req.signer else {
                return Some(envelope(401, "unauthorized", "signature required"));
            };
            let body: Json = serde_json::from_slice(&req.body).unwrap_or(Json::Null);
            let node = st.node;
            let Some(member) = st.members.get_mut(&signer) else {
                return Some(envelope(403, "forbidden", "not a member"));
            };
            if body["node"] != json!(node) || body["operation_id"] != json!(member.operation_id) {
                return Some(envelope(400, "bad_request", "wrong confirmation body"));
            }
            if !matches!(member.state, MemberState::Provisioned | MemberState::Active) {
                return Some(envelope(409, "conflict", "not provisioned"));
            }
            member.state = MemberState::Active;
            Some(ok_json(&json!({
                "did": signer,
                "state": "active",
                "pod_url": format!("{origin}/pods/{}/", signer.to_hex()),
            })))
        }
        _ if path == "/api/v1/catalogue"
            || path.starts_with("/api/v1/installations")
            || path.starts_with("/api/v1/memory/") =>
        {
            Some(tenant(req, st, &path))
        }
        _ if path.starts_with("/pods/") => Some(pod(req, st, &path)),
        _ => Some(envelope(404, "not_found", "no such route")),
    }
}

/// The operation response for a member.
fn operation_json(origin: &str, did: &DidNostr, member: &Member) -> Json {
    json!({
        "operation_id": member.operation_id,
        "did": did,
        "state": member.state,
        "pod_url": format!("{origin}/pods/{}/", did.to_hex()),
        "last_error": member.last_error,
    })
}

/// `POST /api/v1/admission/redeem`.
fn redeem(req: &GateRequest, st: &mut GateState) -> Option<Reply> {
    let origin = st.origin.clone();
    let Some(signer) = req.signer else {
        return Some(envelope(401, "unauthorized", "signature required"));
    };
    let event = req.event_id.clone().unwrap_or_default();
    if let Some((status, body)) = st.stored.get(&event) {
        return Some(Reply {
            status: *status,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: body.clone().into_bytes(),
        });
    }
    if !st.seen_events.insert(event.clone()) {
        st.violations.push(format!(
            "{} {}: event presented twice",
            req.method, req.target
        ));
        return Some(envelope(401, "unauthorized", "event already used"));
    }
    let Ok(claim) = AdmissionClaim::parse(&req.body) else {
        return Some(envelope(400, "bad_request", "not an admission claim"));
    };
    if claim
        .check(&st.node, &signer, &admission_notice_v1_sha256())
        .is_err()
    {
        return Some(envelope(403, "invitation_refused", "claim refused"));
    }
    let departed = match st.members.get(&signer) {
        Some(member) if matches!(member.state, MemberState::Removed | MemberState::Cancelled) => {
            true
        }
        Some(member) => return Some(ok_json(&operation_json(&origin, &signer, member))),
        None => false,
    };
    // A departed key may be admitted again under a new invitation, once
    // its earlier pod data is gone (as the node decides at redemption).
    if departed && st.pod_data_present.contains(&signer) {
        return Some(envelope(
            409,
            "pod_data_present",
            "this key's earlier pod data has not been purged",
        ));
    }
    let key = claim.invitation().to_hex();
    match st.invitations.get_mut(&key) {
        Some((subject, used)) if *subject == signer && !*used => *used = true,
        _ => return Some(envelope(403, "invitation_refused", "invitation refused")),
    }
    let member = Member {
        state: MemberState::Reserved,
        operation_id: format!("op-{}", &signer.to_hex()[..16]),
        polls_left: st.polls_to_provision,
        last_error: None,
    };
    let body = json!({
        "operation_id": member.operation_id,
        "did": signer,
        "state": "reserved",
        "pod_url": format!("{origin}/pods/{}/", signer.to_hex()),
    })
    .to_string();
    if departed {
        // The purged pod held nothing; the new generation starts empty.
        let prefix = format!("/pods/{}", signer.to_hex());
        st.pods.retain(|path, _| !path.starts_with(&prefix));
    }
    st.members.insert(signer, member);
    st.stored.insert(event, (200, body.clone()));
    if st.drop_next_redeem {
        st.drop_next_redeem = false;
        return None;
    }
    Some(Reply {
        status: 200,
        headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
        body: body.into_bytes(),
    })
}

/// The owner key in a pod path.
fn owner_of(path: &str) -> Option<DidNostr> {
    let rest = path.strip_prefix("/pods/")?;
    DidNostr::from_hex(rest.get(..64)?).ok()
}

/// The pod routes.
#[expect(
    clippy::too_many_lines,
    reason = "the stand-in pod server's whole routing table in one match"
)]
fn pod(req: &GateRequest, st: &mut GateState, path: &str) -> Reply {
    if req.authorization.is_none() {
        if let Some(reply) = unsigned_profile(req, st) {
            return reply;
        }
    }
    let Some(signer) = req.signer else {
        return Reply {
            status: 401,
            headers: vec![("WWW-Authenticate".to_owned(), "Nostr".to_owned())],
            body: Vec::new(),
        };
    };
    let Some(owner) = owner_of(path) else {
        return envelope(404, "not_found", "not a pod path");
    };
    let suspended = |who: &DidNostr| {
        st.members
            .get(who)
            .is_some_and(|m| m.state == MemberState::Suspended)
    };
    if suspended(&signer) || suspended(&owner) {
        return envelope(403, "suspended", "the membership is suspended");
    }
    if req.method == "PUT" && st.over_quota.contains(&owner) {
        return envelope(507, "insufficient_storage", "the pod is over its quota");
    }
    let member_ok = st
        .members
        .get(&signer)
        .is_some_and(|m| matches!(m.state, MemberState::Provisioned | MemberState::Active));
    if !member_ok || owner != signer {
        return plain(403, "forbidden");
    }
    if st.redirects.contains(path) {
        return Reply {
            status: 302,
            headers: vec![(
                "Location".to_owned(),
                "https://elsewhere.example/stolen".to_owned(),
            )],
            body: Vec::new(),
        };
    }
    match req.method.as_str() {
        "GET" | "HEAD" => {
            if req.method == "GET" && st.vanish_on_get.remove(path) {
                st.pods.remove(path);
            }
            if path.ends_with('/') {
                if !st.pods.contains_key(path) && !st.pods.keys().any(|k| k.starts_with(path)) {
                    return plain(404, "not found");
                }
                let body = listing(st, path);
                return Reply {
                    status: 200,
                    headers: vec![("Content-Type".to_owned(), "application/ld+json".to_owned())],
                    body: body.to_string().into_bytes(),
                };
            }
            if req.method == "HEAD" {
                if let Some(who) = st.suspend_after_head.take() {
                    if let Some(member) = st.members.get_mut(&who) {
                        member.state = MemberState::Suspended;
                    }
                }
            }
            let Some(stored) = st.pods.get(path).cloned() else {
                if req.method == "GET" {
                    swap_after_get(st, path);
                }
                return plain(404, "not found");
            };
            let mut bytes = stored.bytes.clone();
            if st.corrupt_probe && path.contains("stratum-join-probe-") {
                bytes.push(b'!');
            }
            if req.method == "GET" && st.change_after_get.remove(path) {
                let mut changed = stored.bytes.clone();
                changed.extend_from_slice(b" changed");
                st.pods.insert(
                    path.to_owned(),
                    Stored {
                        content_type: stored.content_type.clone(),
                        bytes: changed,
                    },
                );
            }
            if req.method == "GET" {
                swap_after_get(st, path);
            }
            Reply {
                status: 200,
                headers: vec![
                    ("Content-Type".to_owned(), stored.content_type.clone()),
                    ("ETag".to_owned(), etag(&stored.bytes)),
                ],
                body: bytes,
            }
        }
        "PUT" => {
            let existing = st.pods.get(path).cloned();
            if let Some(expected) = req.header("if-match") {
                if existing.as_ref().map(|s| etag(&s.bytes)).as_deref() != Some(expected) {
                    return plain(412, "precondition failed");
                }
            }
            if req.header("if-none-match") == Some("*") && existing.is_some() {
                return plain(412, "precondition failed");
            }
            let content_type = req.header("content-type").unwrap_or("").to_owned();
            let bytes = st
                .tamper_next_put
                .remove(path)
                .unwrap_or_else(|| req.body.clone());
            let tag = etag(&bytes);
            st.pods.insert(
                path.to_owned(),
                Stored {
                    content_type,
                    bytes,
                },
            );
            Reply {
                status: if existing.is_some() { 204 } else { 201 },
                headers: vec![("ETag".to_owned(), tag)],
                body: Vec::new(),
            }
        }
        "DELETE" => {
            if let Some(expected) = req.header("if-match") {
                let current = st.pods.get(path).map(|s| etag(&s.bytes));
                if current.as_deref() != Some(expected) {
                    return plain(412, "precondition failed");
                }
            }
            if st.pods.remove(path).is_some() {
                Reply {
                    status: 204,
                    headers: Vec::new(),
                    body: Vec::new(),
                }
            } else {
                plain(404, "not found")
            }
        }
        _ => envelope(405, "method_not_allowed", "method not allowed"),
    }
}

/// Counts one answered `GET` of `path` towards its scripted change.
fn swap_after_get(st: &mut GateState, path: &str) {
    let Some((left, _)) = st.swap_after_gets.get_mut(path) else {
        return;
    };
    *left = left.saturating_sub(1);
    if *left > 0 {
        return;
    }
    let Some((_, bytes)) = st.swap_after_gets.remove(path) else {
        return;
    };
    match bytes {
        Some(bytes) => {
            st.pods.insert(
                path.to_owned(),
                Stored {
                    content_type: "text/turtle".to_owned(),
                    bytes,
                },
            );
        }
        None => {
            st.pods.remove(path);
        }
    }
}

/// The tenant routes of the scripted controller, as the gate forwards them:
/// application keys and members who are not `active` are refused first.
fn tenant(req: &GateRequest, st: &mut GateState, path: &str) -> Reply {
    let Some(signer) = req.signer else {
        return envelope(401, "unauthorized", "a signed request is required");
    };
    match st.members.get(&signer).map(|m| m.state) {
        Some(MemberState::Active) => {}
        Some(MemberState::Suspended) => {
            return envelope(403, "suspended", "the membership is suspended")
        }
        _ => return envelope(403, "forbidden", "not an active member"),
    }
    let body: Json = if req.body.is_empty() {
        Json::Null
    } else {
        match serde_json::from_slice(&req.body) {
            Ok(body) => body,
            Err(_) => return envelope(400, "bad_request", "body is not JSON"),
        }
    };
    if req.method == "POST" {
        let Some(operation) = body["operation_id"].as_str() else {
            return envelope(400, "bad_request", "operation_id is required");
        };
        if let Some((route, bytes, status, reply)) = st.apps.operations.get(operation) {
            if route == path && *bytes == req.body {
                return json_reply(*status, reply.clone());
            }
            return envelope(409, "conflict", "operation id used for another request");
        }
        let reply = tenant_post(req, st, path, signer, &body);
        let operation = operation.to_owned();
        if (200..300).contains(&reply.status) {
            st.apps.operations.insert(
                operation,
                (
                    path.to_owned(),
                    req.body.clone(),
                    reply.status,
                    String::from_utf8_lossy(&reply.body).into_owned(),
                ),
            );
        }
        return reply;
    }
    let parts: Vec<&str> = path.trim_start_matches("/api/v1/").split('/').collect();
    match (req.method.as_str(), parts.as_slice()) {
        ("GET", ["catalogue"]) => {
            let applications: Vec<Json> = st
                .apps
                .catalogue
                .iter()
                .map(|(id, manifest)| json!({"application": id, "manifest": manifest}))
                .collect();
            ok_json(&json!({ "applications": applications }))
        }
        ("GET", ["installations"]) => {
            let owner = json!(signer);
            let views: Vec<Json> = st
                .apps
                .installations
                .values()
                .filter(|i| i.view["owner"] == owner)
                .map(|i| i.view.clone())
                .collect();
            ok_json(&json!({ "installations": views }))
        }
        ("GET", ["installations", id]) => {
            let flip = match st.apps.withdraw_after_reads.as_mut() {
                Some(0) => true,
                Some(left) => {
                    *left -= 1;
                    false
                }
                None => false,
            };
            let Some(inst) = owned(st, id, signer) else {
                return envelope(404, "not_found", "no such installation");
            };
            if flip {
                withdraw(inst);
            }
            let view = inst.view.clone();
            if flip {
                st.apps.withdraw_after_reads = None;
            }
            ok_json(&view)
        }
        ("GET", ["memory", ..]) => memory_get(st, &parts, signer),
        ("GET", ["installations", id, "jobs"]) => {
            let Some(inst) = owned(st, id, signer) else {
                return envelope(404, "not_found", "no such installation");
            };
            ok_json(&json!({"installation": id, "jobs": inst.jobs}))
        }
        ("GET", ["installations", id, "secrets"]) => secrets_view(st, id, signer),
        ("GET", ["installations", id, "egress"]) => egress_view(st, id, signer),
        _ => envelope(404, "not_found", "no such route"),
    }
}

/// The egress terms the scripted controller offers for a new installation
/// of `manifest`: `None` for an application that declares none or is not
/// approved for it. Returns the `OfferedEgress` JSON as it is sent (spoiled
/// as the script says) and the hash a consent must carry (the true one).
fn scripted_terms(
    st: &GateState,
    manifest: &Manifest,
    installation: &str,
    application: &str,
) -> (Option<Json>, Option<String>) {
    let Some(declared) = manifest.egress.as_ref() else {
        return (None, None);
    };
    let script = &st.apps.egress;
    // An application that says it acts is offered nothing without the
    // approval of that.
    if declared.actuates && !script.actuation {
        return (None, None);
    }
    let external = if script.approved {
        declared.external.clone()
    } else {
        Vec::new()
    };
    let lan = if script.lan {
        declared.lan.clone()
    } else {
        Vec::new()
    };
    if external.is_empty() && lan.is_empty() {
        return (None, None);
    }
    let actuates = declared.actuates;
    let installation: InstallationId = installation.parse().expect("installation id");
    let application: ApplicationId = application.parse().expect("application id");
    let secrets: Vec<String> = manifest.secrets.iter().map(|s| s.name.clone()).collect();
    let true_terms = EgressTerms::new(installation, application, external.clone(), secrets.clone())
        .with_lan(lan.clone());
    let true_terms = if actuates {
        true_terms.with_actuation()
    } else {
        true_terms
    };
    let mut sent_destinations = external;
    let mut sent_lan = lan;
    let mut sent_actuates = actuates;
    let mut sent_secrets = secrets;
    match script.tamper {
        Tamper::None | Tamper::Hash => {}
        Tamper::ExtraDestination => {
            sent_destinations.push(EgressDestination::new("evil.example.org", 443).expect("name"));
        }
        Tamper::ExtraSecret => sent_secrets.push("stolen".to_owned()),
        Tamper::ExtraLan => {
            sent_lan.push(LanDestination::new("192.168.1.1", 80).expect("a literal"));
        }
        Tamper::ExtraActuation => sent_actuates = true,
    }
    let sent = EgressTerms::new(installation, application, sent_destinations, sent_secrets)
        .with_lan(sent_lan);
    let sent = if sent_actuates {
        sent.with_actuation()
    } else {
        sent
    };
    let mut offered = serde_json::to_value(sent.offered()).expect("json");
    if script.tamper == Tamper::Hash {
        offered["terms_sha256"] = json!(Sha256Digest::of(b"another"));
    }
    (Some(offered), Some(true_terms.sha256().to_string()))
}

/// Whether `now` offers a destination of either class, or the actuation
/// declaration, that `consented` does not hold.
fn widened(now: &Json, consented: &Json) -> bool {
    let holds = |key: &str, item: &Json| {
        consented[key]
            .as_array()
            .is_some_and(|list| list.contains(item))
    };
    ["destinations", "lan"].iter().any(|key| {
        now[*key]
            .as_array()
            .is_some_and(|list| list.iter().any(|item| !holds(key, item)))
    }) || (now["actuates"] == json!(true) && consented["actuates"] != json!(true))
}

/// `GET …/egress` of the scripted controller (Step 4f, slices 3 and 4).
fn egress_view(st: &mut GateState, id: &str, signer: DidNostr) -> Reply {
    let (in_force, bytes_today) = (st.apps.egress.in_force.clone(), st.apps.egress.bytes_today);
    let Some(inst) = owned(st, id, signer) else {
        return envelope(404, "not_found", "no such installation");
    };
    let application = inst.view["application"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let manifest = inst.manifest.clone();
    let consented_terms = inst.consented.clone();
    let hash = inst.egress_hash.clone();
    let active = inst.view["state"] == json!("active");
    let pending_offer = inst.egress.clone();
    let now_offer = scripted_terms(st, &manifest, id, &application).0;
    let consented = if active { consented_terms } else { None };
    let list =
        |terms: &Option<Json>, key: &str| terms.as_ref().map_or(json!([]), |t| t[key].clone());
    let mut view = json!({
        "in_force": in_force.map_or(list(&consented, "destinations"), Json::Array),
        "consented": list(&consented, "destinations"),
        "secrets": list(&consented, "secrets"),
        "bytes_today": bytes_today,
        "day_limit_bytes": 1_073_741_824_u64,
    });
    if let Some(consented) = &consented {
        if consented["lan"].as_array().is_some_and(|l| !l.is_empty()) {
            view["consented_lan"] = consented["lan"].clone();
            view["in_force_lan"] = consented["lan"].clone();
        }
        if consented["actuates"] == json!(true) {
            view["actuates_consented"] = json!(true);
            view["actuates_in_force"] = json!(true);
        }
        if let Some(hash) = &hash {
            view["terms_sha256"] = json!(hash);
        }
    }
    if !active {
        if let Some(offered) = pending_offer {
            view["offered"] = offered;
        }
    } else if let (Some(now), Some(held)) = (&now_offer, &consented) {
        if widened(now, held) {
            view["offered"] = now.clone();
            view["reconsent"] = json!(true);
        }
    }
    ok_json(&view)
}

/// `GET …/secrets` of the scripted controller (Step 4f, slice 2): the
/// declared secrets with their scripted states, the recipient and the
/// node-signed event over it.
fn secrets_view(st: &mut GateState, id: &str, signer: DidNostr) -> Reply {
    let script = &st.apps.secrets;
    let (recipient, event, states) = (
        script.recipient.clone(),
        script.recipient_event.clone(),
        script.states.clone(),
    );
    let Some(inst) = owned(st, id, signer) else {
        return envelope(404, "not_found", "no such installation");
    };
    if recipient.is_empty() {
        return envelope(503, "signer_unavailable", "no recipient");
    }
    let secrets: Vec<Json> = inst
        .manifest
        .secrets
        .iter()
        .map(|declared| {
            json!({
                "name": declared.name,
                "required": declared.required,
                "state": states.get(&declared.name).map_or("unset", String::as_str),
            })
        })
        .collect();
    ok_json(&json!({
        "secrets": secrets,
        "recipient": recipient,
        "recipient_event": event,
    }))
}

/// The installation `id` if `signer` owns it.
fn owned<'a>(st: &'a mut GateState, id: &str, signer: DidNostr) -> Option<&'a mut AppInstallation> {
    let inst = st.apps.installations.get_mut(id)?;
    (inst.view["owner"] == json!(signer)).then_some(inst)
}

/// Withdraws an installation as the controller commits it.
fn withdraw(inst: &mut AppInstallation) {
    let paths: Vec<Json> = inst
        .manifest
        .containers
        .iter()
        .map(|c| json!(c.path.as_str()))
        .collect();
    inst.view["state"] = json!("withdrawn");
    inst.view["grant"] = json!("withdrawn");
    inst.view["cleanup_pending"] = json!(paths);
    inst.view["withdrawn_at"] = json!(now());
    inst.view["key_reasons"] = json!(["withdrawal"]);
    inst.view["enforcement"] =
        json!({"authorisation": "enforcing", "keys": "disabling", "work": "stopping"});
}

/// The tenant `POST` routes.
#[expect(
    clippy::too_many_lines,
    reason = "the scripted controller's whole tenant route table in one match"
)]
fn tenant_post(
    req: &GateRequest,
    st: &mut GateState,
    path: &str,
    signer: DidNostr,
    body: &Json,
) -> Reply {
    let parts: Vec<&str> = path.trim_start_matches("/api/v1/").split('/').collect();
    match parts.as_slice() {
        ["memory", ..] => memory_post(req, st, &parts, signer, body),
        ["installations"] => {
            let application = body["application"].as_str().unwrap_or("").to_owned();
            let Some((_, manifest)) = st
                .apps
                .catalogue
                .iter()
                .find(|(id, _)| *id == application)
                .cloned()
            else {
                return envelope(409, "application_unavailable", "not approved");
            };
            if body["workspace"].as_str().unwrap_or("none") != "none" {
                return envelope(409, "workspace_unavailable", "no workspace slot");
            }
            let manifest: Manifest = serde_json::from_value(manifest).expect("test manifest");
            st.apps.created += 1;
            let n = st.apps.created;
            let id = format!("{n:032x}");
            let app = if st.apps.offer_owner_key {
                signer
            } else {
                NostrSecretKey::from_hex(&format!("{:064x}", 0x5eed_0000 + n))
                    .expect("app key")
                    .public()
            };
            let mut grant = render_offered(&app, &signer, &manifest.containers);
            if st.apps.tamper_grant {
                grant.containers[0].turtle = grant.containers[0]
                    .turtle
                    .replace("acl:Read", "acl:Read, acl:Control");
            }
            let view = json!({
                "installation": id,
                "application": application,
                "owner": signer,
                "state": "pending_consent",
                "generation": 1,
                "schedule_secs": body["schedule_secs"],
                // Step 4f: a calendar schedule as the controller shows it.
                "schedule": match body.get("schedule") {
                    Some(schedule) if !schedule.is_null() => json!({
                        "cron": schedule["cron"],
                        "tz": schedule["tz"],
                        "missed": body.get("missed").cloned().unwrap_or(json!("run_latest")),
                        "paused": false,
                        "rev": 1,
                    }),
                    _ => Json::Null,
                },
                "workspace": "none",
                "app_did": app,
                "created_at": now(),
                "activated_at": null,
                "withdrawn_at": null,
                "key_reasons": [],
                "grant": "offered",
                "cleanup_pending": [],
                "enforcement": null,
                "jobs": {"pending": 0, "running": 0, "succeeded": 0, "failed": 0,
                         "cancelled": 0, "conflict": 0, "skipped": 0},
            });
            let (egress, egress_hash) = scripted_terms(st, &manifest, &id, &application);
            let mut answer = json!({
                "installation": id,
                "app_did": app,
                "grant": grant,
                "state": "pending_consent",
            });
            if let Some(offered) = &egress {
                answer["egress"] = offered.clone();
            }
            st.apps.installations.insert(
                id,
                AppInstallation {
                    view,
                    manifest,
                    app,
                    grant,
                    jobs: Vec::new(),
                    egress,
                    egress_hash,
                    consented: None,
                    reconsents: Vec::new(),
                },
            );
            ok_json(&answer)
        }
        ["installations", id, action] => {
            let refuse_consent = st.apps.refuse_consent.take();
            let mut st_egress_terms_changed = (*action == "consent" || *action == "egress-consent")
                && std::mem::take(&mut st.apps.egress.terms_changed_next);
            let st_node = st.node;
            match *action {
                "consent" => st.apps.consents.push(body.clone()),
                "cleanup" => st.apps.cleanups.push(body.clone()),
                _ => {}
            }
            // The offer as it stands now, for a second consent.
            let mut second_offer = if *action == "egress-consent" {
                st.apps
                    .installations
                    .get(*id)
                    .and_then(|inst| {
                        let application = inst.view["application"].as_str()?.to_owned();
                        Some((inst.manifest.clone(), application))
                    })
                    .and_then(|(manifest, application)| {
                        let (offer, hash) = scripted_terms(st, &manifest, id, &application);
                        offer.zip(hash)
                    })
            } else {
                None
            };
            let Some(inst) = owned(st, id, signer) else {
                return envelope(404, "not_found", "no such installation");
            };
            match *action {
                "consent" => {
                    if let Some((status, code)) = refuse_consent {
                        return envelope(status, &code, "consent refused by the script");
                    }
                    if inst.view["state"] != json!("pending_consent") {
                        return envelope(409, "conflict", "not pending_consent");
                    }
                    if body["grant_sha256"] != json!(inst.grant.sha256)
                        || body["read_back"] != json!(true)
                    {
                        return envelope(409, "conflict", "not the offered grant");
                    }
                    let spoiled = std::mem::take(&mut st_egress_terms_changed);
                    if spoiled
                        || inst
                            .egress_hash
                            .as_ref()
                            .is_some_and(|hash| body["egress_terms_sha256"] != json!(hash))
                    {
                        return envelope(409, "terms_changed", "the egress terms moved");
                    }
                    inst.view["state"] = json!("active");
                    inst.view["grant"] = json!("consented");
                    inst.view["activated_at"] = json!(now());
                    inst.consented = inst.egress.clone();
                    ok_json(&json!({"state": "active", "workspace": null}))
                }
                "egress-consent" => {
                    // Slice 4: the second consent, to the offer as it is now.
                    inst.reconsents.push(body.clone());
                    if inst.view["state"] != json!("active") {
                        return envelope(409, "conflict", "not active");
                    }
                    if std::mem::take(&mut st_egress_terms_changed) {
                        return envelope(409, "terms_changed", "the egress terms moved");
                    }
                    let Some(now_offer) = second_offer.take() else {
                        return envelope(409, "terms_changed", "nothing is offered");
                    };
                    let (offer, hash) = now_offer;
                    if body["egress_terms_sha256"] != json!(hash) {
                        return envelope(409, "terms_changed", "the egress terms moved");
                    }
                    inst.consented = Some(offer);
                    inst.egress_hash = Some(hash.clone());
                    ok_json(&json!({"terms_sha256": hash}))
                }
                "schedule" => {
                    // Step 4f: set, pause or resume a calendar schedule.
                    if body["node"] != json!(st_node) {
                        return envelope(403, "forbidden", "request names another node");
                    }
                    if inst.view["schedule"].is_null() {
                        return envelope(409, "schedule_fixed", "no calendar schedule");
                    }
                    match body["action"].as_str() {
                        Some("set") => {
                            inst.view["schedule"]["cron"] = body["schedule"]["cron"].clone();
                            inst.view["schedule"]["tz"] = body["schedule"]["tz"].clone();
                            if let Some(missed) = body.get("missed").filter(|m| !m.is_null()) {
                                inst.view["schedule"]["missed"] = missed.clone();
                            }
                        }
                        Some("pause") => inst.view["schedule"]["paused"] = json!(true),
                        Some("resume") => inst.view["schedule"]["paused"] = json!(false),
                        _ => return envelope(400, "bad_request", "unknown action"),
                    }
                    inst.view["schedule"]["rev"] =
                        json!(inst.view["schedule"]["rev"].as_u64().unwrap_or(1) + 1);
                    ok_json(&json!({"schedule": inst.view["schedule"]}))
                }
                "secret" | "secret-delete" => {
                    // Step 4f, slice 2: set or delete a secret.
                    if body["node"] != json!(st_node) {
                        return envelope(403, "forbidden", "request names another node");
                    }
                    let name = body["name"].as_str().unwrap_or_default().to_owned();
                    let declared = inst
                        .manifest
                        .secrets
                        .iter()
                        .find(|s| s.name == name)
                        .map(|s| (s.name.clone(), s.required));
                    let Some((declared_name, required)) = declared else {
                        return envelope(400, "secret_undeclared", "not declared");
                    };
                    let view = |state: &str| {
                        json!({"secret": {
                            "name": declared_name, "required": required, "state": state,
                        }})
                    };
                    if *action == "secret" {
                        st.apps.secrets.sets.push(body.clone());
                        st.apps.secrets.states.insert(name, "set".to_owned());
                        ok_json(&view("set"))
                    } else {
                        st.apps.secrets.deletes.push(body.clone());
                        st.apps.secrets.states.remove(&name);
                        ok_json(&view("unset"))
                    }
                }
                "run" => {
                    // Step 4f: without a period, the current minute of a
                    // calendar installation; any other must name one.
                    if body.get("period").is_none() && inst.view["schedule"].is_null() {
                        return envelope(400, "bad_request", "period is required");
                    }
                    let period = body["period"]
                        .as_u64()
                        .unwrap_or_else(|| now().as_secs() / 60);
                    let job = format!("{:032x}", 0xab00 + period);
                    if !inst.jobs.iter().any(|j| j["period"] == json!(period)) {
                        inst.jobs.push(json!({
                            "job": job, "period": period, "state": "pending", "attempts": 0,
                            "created_at": now(), "next_eligible_at": null, "outcome": null,
                            "resource": null, "sha256": null, "length": null, "exit_code": null,
                        }));
                        inst.view["jobs"]["pending"] =
                            json!(inst.view["jobs"]["pending"].as_u64().unwrap_or(0) + 1);
                    }
                    ok_json(&json!({"job": job, "state": "pending"}))
                }
                "withdraw" => {
                    if !matches!(
                        inst.view["state"].as_str(),
                        Some("pending_consent" | "active")
                    ) {
                        return envelope(409, "conflict", "cannot be withdrawn");
                    }
                    withdraw(inst);
                    ok_json(&json!({
                        "state": "withdrawn",
                        "authorisation": "enforcing",
                        "cleanup_pending": inst.view["cleanup_pending"],
                    }))
                }
                "cleanup" => {
                    if inst.view["grant"] != json!("withdrawn") {
                        return envelope(409, "conflict", "no cleanup pending");
                    }
                    let cleaned: Vec<Json> =
                        body["containers"].as_array().cloned().unwrap_or_default();
                    let pending: Vec<Json> = inst.view["cleanup_pending"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|p| !cleaned.contains(p))
                        .collect();
                    if pending.is_empty() {
                        inst.view["grant"] = json!("cleanup_reported");
                    }
                    inst.view["cleanup_pending"] = json!(pending);
                    ok_json(&json!({"grant": inst.view["grant"], "cleanup_pending": pending}))
                }
                "resume" => {
                    if inst.view["state"] != json!("active") {
                        return envelope(409, "conflict", "only an active installation resumes");
                    }
                    inst.view["key_reasons"] = json!([]);
                    ok_json(&json!({"keys": "enabled"}))
                }
                _ => envelope(404, "not_found", "no such route"),
            }
        }
        _ => envelope(404, "not_found", "no such route"),
    }
}

/// The memory `POST` routes: create and revoke a grant, carry a request.
fn memory_post(
    req: &GateRequest,
    st: &mut GateState,
    parts: &[&str],
    signer: DidNostr,
    body: &Json,
) -> Reply {
    if body["node"] != json!(st.node) {
        return envelope(400, "bad_request", "node does not name this node");
    }
    let at = now().as_secs();
    match parts {
        ["memory", "grants"] => {
            if let Some((status, code, message)) = st.memory.refuse_grant.take() {
                return envelope(status, &code, &message);
            }
            let mut namespaces: Vec<String> = body["namespaces"]
                .as_array()
                .map(|names| {
                    names
                        .iter()
                        .filter_map(|name| name.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            namespaces.sort_unstable();
            namespaces.dedup();
            for grant in &mut st.memory.grants {
                if grant["grantor"] == json!(signer)
                    && grant["peer"] == body["peer"]
                    && grant["grantee"] == body["grantee"]
                    && grant["state"] == "active"
                {
                    grant["state"] = json!("revoked");
                    grant["revoked_reason"] = json!("replaced");
                }
            }
            let view = json!({
                "grant_id": req.event_id.clone().unwrap_or_default(),
                "grantor": signer,
                "peer": body["peer"],
                "grantee": body["grantee"],
                "namespaces": namespaces,
                "access": body["access"],
                "expires_at": body["expires_at"],
                "state": "active",
                "created_at": at,
                "updated_at": at,
            });
            st.memory.grants.push(view.clone());
            ok_json(&view)
        }
        ["memory", "grants", id, "revoke"] => {
            let Some(grant) =
                st.memory.grants.iter_mut().find(|grant| {
                    grant["grant_id"] == json!(id) && grant["grantor"] == json!(signer)
                })
            else {
                return envelope(404, "not_found", "no such grant");
            };
            if grant["state"] == "revoked" {
                return envelope(409, "conflict", "memory grant is already revoked");
            }
            grant["state"] = json!("revoked");
            grant["revoked_reason"] = json!("member");
            grant["updated_at"] = json!(at);
            ok_json(grant)
        }
        ["memory", "remote"] => {
            st.memory.asked.push((signer, body.clone()));
            let rumor =
                Sha256Digest::of(req.event_id.as_deref().unwrap_or("").as_bytes()).to_string();
            let Ok(peer) = serde_json::from_value::<DidNostr>(body["peer"].clone()) else {
                return envelope(400, "bad_request", "peer is not a did:nostr");
            };
            let script = st.memory.script.clone();
            st.memory.remote.insert(
                rumor.clone(),
                RemoteEntry {
                    member: signer,
                    peer,
                    polls_left: script.pending_polls,
                    outcome: script.outcome,
                    read: false,
                },
            );
            json_reply(202, json!({"rumor_id": rumor, "peer": peer}).to_string())
        }
        _ => envelope(404, "not_found", "no such route"),
    }
}

/// The memory `GET` routes: the signer's grants, and a carried request.
fn memory_get(st: &mut GateState, parts: &[&str], signer: DidNostr) -> Reply {
    match parts {
        ["memory", "grants"] => {
            let grants: Vec<Json> = st
                .memory
                .grants
                .iter()
                .rev()
                .filter(|grant| grant["grantor"] == json!(signer))
                .cloned()
                .collect();
            ok_json(&json!({ "grants": grants }))
        }
        ["memory", "remote", rumor] => {
            let Some(entry) = st
                .memory
                .remote
                .get_mut(*rumor)
                .filter(|entry| entry.member == signer && !entry.read)
            else {
                return envelope(404, "not_found", "no such request");
            };
            let mut view = json!({"rumor_id": rumor, "peer": entry.peer, "state": "pending"});
            if entry.polls_left > 0 {
                entry.polls_left -= 1;
                return ok_json(&view);
            }
            match &entry.outcome {
                RemoteOutcome::Pending => {}
                RemoteOutcome::Answered(answer) => {
                    view["state"] = json!("answered");
                    view["answer"] = answer.clone();
                    entry.read = true;
                }
                RemoteOutcome::Expired => view["state"] = json!("expired"),
            }
            ok_json(&view)
        }
        _ => envelope(404, "not_found", "no such route"),
    }
}

/// A JSON reply with `status`.
fn json_reply(status: u16, body: String) -> Reply {
    Reply {
        status,
        headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
        body: body.into_bytes(),
    }
}

/// The unsigned profile read, as the Step 3a gate forwards it: only a
/// `GET` or `HEAD` whose target is byte for byte
/// `/pods/<pk>/profile/card.jsonld`, for an owner who is `provisioned`,
/// `active` or `suspended`, served when the card is `application/ld+json`,
/// and its JSON-LD ACL grants `foaf:Agent` read. The real gate also checks
/// that the card names its owner; this stand-in does not, so that the
/// client's own handling of what a gate sends is tested. Every other
/// answer is the same bare 404. `None` for a request that is not this read.
fn unsigned_profile(req: &GateRequest, st: &GateState) -> Option<Reply> {
    if !matches!(req.method.as_str(), "GET" | "HEAD") {
        return None;
    }
    let owner = stratum_node_core::profile_owner(req.target.as_bytes())?;
    let not_found = Reply {
        status: 404,
        headers: Vec::new(),
        body: Vec::new(),
    };
    let listed = st.members.get(&owner).is_some_and(|m| {
        matches!(
            m.state,
            MemberState::Provisioned | MemberState::Active | MemberState::Suspended
        )
    });
    let card = st.pods.get(&req.target);
    let acl = st.pods.get(&format!("{}.acl", req.target));
    let public =
        acl.is_some_and(|acl| String::from_utf8_lossy(&acl.bytes).contains("\"acl:agentClass\""));
    match card {
        Some(card) if listed && public && card.content_type == "application/ld+json" => {
            Some(Reply {
                status: 200,
                headers: vec![
                    ("Content-Type".to_owned(), "application/ld+json".to_owned()),
                    ("ETag".to_owned(), etag(&card.bytes)),
                    ("X-Content-Type-Options".to_owned(), "nosniff".to_owned()),
                    ("Cache-Control".to_owned(), "no-store".to_owned()),
                ],
                body: card.bytes.clone(),
            })
        }
        _ => Some(not_found),
    }
}

/// The JSON-LD listing of a container: its direct children, plus any extra
/// entries the test asked for.
fn listing(st: &GateState, container: &str) -> Json {
    let mut children = BTreeSet::new();
    for key in st.pods.keys() {
        let Some(rest) = key.strip_prefix(container) else {
            continue;
        };
        if rest.is_empty() {
            continue;
        }
        match rest.find('/') {
            Some(index) => children.insert(format!("{container}{}", &rest[..=index])),
            None => children.insert(key.clone()),
        };
    }
    let mut contains: Vec<Json> = children
        .into_iter()
        .map(|child| {
            let kind = if child.ends_with('/') {
                json!(["ldp:Container", "ldp:BasicContainer", "ldp:Resource"])
            } else {
                json!(["ldp:Resource"])
            };
            json!({"@id": child, "@type": kind})
        })
        .collect();
    if let Some(extra) = st.extra_children.get(container) {
        contains.extend(extra.iter().cloned());
    }
    json!({
        "@context": {"ldp": "http://www.w3.org/ns/ldp#"},
        "@id": container,
        "@type": ["ldp:Container", "ldp:BasicContainer", "ldp:Resource"],
        "ldp:contains": contains,
    })
}

/// Returns the event ID inside an `Authorization` value.
fn event_id_of(auth: &str) -> String {
    let token = auth.strip_prefix("Nostr ").unwrap_or("");
    let json = base64::engine::general_purpose::STANDARD
        .decode(token)
        .unwrap_or_default();
    let value: Json = serde_json::from_slice(&json).unwrap_or(Json::Null);
    value["id"].as_str().unwrap_or("").to_owned()
}

/// The current Unix time.
fn now() -> UnixTime {
    UnixTime::from_secs(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after 1970")
            .as_secs(),
    )
}

/// Returns the key for a hex secret.
pub fn key(hex: &str) -> NostrSecretKey {
    NostrSecretKey::from_hex(hex).expect("valid test key")
}
