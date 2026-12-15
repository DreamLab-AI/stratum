//! Test support: an in-process fake node speaking the Step 1 wire shapes, and
//! a fixture that runs the built `stratum` binary and checks every captured
//! output for the operator secret and the bootstrap token (E1.12).

#![allow(
    dead_code,
    unreachable_pub,
    clippy::allow_attributes,
    reason = "shared by several test crates, each using a different subset"
)]

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use serde::Deserialize;
use serde_json::{json, Value as Json};
use stratum_node_config::{preview, schema, Change, ConfigDocument};
use stratum_node_core::{
    verify_request, ChallengeId, ClaimBody, ClaimFields, DidNostr, EventId, ExpectedRequest,
    NostrSecretKey, RequestPolicy, Revision, Sha256Digest, UnixTime, UnsignedEvent,
};

/// The operator secret every fixture uses, as hex.
pub const OPERATOR_SECRET_HEX: &str =
    "5c0f6bd2a8e4e2f1a7d3b9c0e1f2a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4";
/// The node secret the fake node signs with.
pub const NODE_SECRET_HEX: &str =
    "1f2e3d4c5b6a79881f2e3d4c5b6a79881f2e3d4c5b6a79881f2e3d4c5b6a7988";
/// A second key, for "another claimant/node" cases.
pub const OTHER_SECRET_HEX: &str =
    "2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a";
/// The bootstrap token the fake node expects.
pub const TOKEN: &str = "9f8e7d6c5b4a39281706f5e4d3c2b1a09f8e7d6c5b4a39281706f5e4d3c2b1a0";

/// The claim route.
pub const CLAIM: &str = "/api/v1/bootstrap/claim";

/// Returns the current Unix time.
pub fn now() -> UnixTime {
    UnixTime::from_secs(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after 1970")
            .as_secs(),
    )
}

/// Returns the fake node's DID as text, for `--expect-node`.
pub fn node_did_text() -> String {
    key(NODE_SECRET_HEX).public().to_string()
}

/// Returns the key for a hex secret.
pub fn key(hex: &str) -> NostrSecretKey {
    NostrSecretKey::from_hex(hex).expect("valid test key")
}

/// Encodes 32 bytes as `nsec1…`.
pub fn nsec(secret_hex: &str) -> String {
    let bytes = hex::decode(secret_hex).expect("hex");
    bech32::encode::<bech32::Bech32>(bech32::Hrp::parse("nsec").expect("hrp"), &bytes)
        .expect("encode nsec")
}

/// Every encoding of a 32-byte secret that must never appear in output.
pub fn secret_forms(secret_hex: &str) -> Vec<String> {
    let bytes = hex::decode(secret_hex).expect("hex");
    let nsec = nsec(secret_hex);
    vec![
        secret_hex.to_owned(),
        secret_hex.to_uppercase(),
        nsec.clone(),
        nsec.to_uppercase(),
        // The bech32 data part alone, in case only the payload leaks.
        nsec["nsec1".len()..nsec.len() - 6].to_owned(),
        base64::engine::general_purpose::STANDARD.encode(&bytes),
        base64::engine::general_purpose::STANDARD_NO_PAD.encode(&bytes),
        base64::engine::general_purpose::URL_SAFE.encode(&bytes),
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&bytes),
    ]
}

/// One request as the fake node received it.
#[derive(Debug, Clone)]
pub struct Recorded {
    /// The request line, e.g. `POST /api/v1/backup HTTP/1.1`.
    pub request_line: String,
    pub method: String,
    pub path: String,
    /// Header names lowercased, in arrival order.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// `Some(signer)` when an `Authorization` header verified against the
    /// URL rebuilt from `Host` and the path, `None` when absent. A header
    /// that fails verification panics the test (via `auth_errors`).
    pub signer: Option<DidNostr>,
    /// Verification failures, as text.
    pub auth_error: Option<String>,
}

impl Recorded {
    /// Returns the value of a header, by case-insensitive name.
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    }

    /// Returns the sorted set of header names.
    pub fn header_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.headers.iter().map(|(n, _)| n.clone()).collect();
        names.sort();
        names
    }

    /// Returns the URL the node rebuilds: `http://<Host><path>`.
    pub fn url(&self) -> String {
        format!("http://{}{}", self.header("host").unwrap_or(""), self.path)
    }
}

/// How the fake node tampers with the challenge it issues.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tamper {
    None,
    OtherClaimant,
    OtherNode,
    Expired,
    ConfigHash,
    ClaimUrl,
    NonceMismatch,
    /// Preview and challenge use a text with an extra change the diff and
    /// change list do not show; the claim hash matches that text.
    PreviewText,
}

/// How the fake node echoes the bootstrap token it received.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reflect {
    None,
    /// In the claim error's message and validation details.
    InError,
    /// In an extra member of a successful claim response.
    InSuccess,
    /// As a mistyped member, so the client's decoding error quotes it.
    InMistypedField,
    /// Every signed request is refused with an error that echoes its
    /// `Authorization` value.
    Authorization,
}

/// How the fake node signs the backup manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Manifest {
    NodeKey,
    OtherKey,
    BadSignature,
    /// Validly signed by the node, but the content is not a manifest.
    UnrelatedContent,
    /// Validly signed by the node, with another `format`.
    WrongFormat,
    /// Validly signed by the node, naming another node in its content.
    WrongNodeInContent,
    /// Validly signed by the node, with an `audit_checkpoint` other than the
    /// response's `checkpoint`.
    CheckpointMismatch,
    /// A node with pods: format 2, the pod archive listed and described.
    WithPods,
    /// Format 2 without its `pod_archive` member.
    PodsWithoutFacts,
    /// Format 2 whose files omit the pod archive.
    PodsWithoutArchiveFile,
    /// Format 1 carrying a `pod_archive` member.
    FactsInFormatOne,
    /// Format 3 of a node without pods: the sealed store and configuration,
    /// the keystore, and the signer's export recipients.
    Sealed,
    /// Format 3 of a node with pods: the sealed files, the pod archive and
    /// its counts.
    SealedWithPods,
    /// Format 3 listing the plaintext file names of formats 1 and 2.
    SealedWithPlainFiles,
    /// Format 3 describing a pod archive it does not list.
    SealedFactsWithoutArchiveFile,
    /// Format 3 listing a pod archive it does not describe.
    SealedArchiveFileWithoutFacts,
    /// A format version no client reads yet: 4, with the format 3 files.
    FormatFour,
}

/// A stored Step 3a member operation: (action, member key hex, body bytes,
/// stored answer).
pub type StoredOperation = (String, String, Vec<u8>, (u16, String));

/// Mutable state of the fake node.
pub struct NodeState {
    pub node_key: NostrSecretKey,
    pub admin: Option<DidNostr>,
    pub status: String,
    pub head_revision: u64,
    pub text: String,
    pub issued: Option<ClaimBody>,
    pub tamper: Tamper,
    pub manifest: Manifest,
    pub backup_refused: bool,
    /// Commit the next claim but close the connection without answering.
    pub drop_next_claim_response: bool,
    /// Event ID → stored response, for replays.
    pub stored: HashMap<String, (u16, String)>,
    /// Route path → forced (status, body).
    pub overrides: HashMap<String, (u16, String)>,
    pub token_valid: bool,
    pub reflect: Reflect,
    /// Invitations, as the list route returns them.
    pub invitations: Vec<Json>,
    /// Members, as the list route returns them.
    pub members: Vec<Json>,
    /// The origin invitations name.
    pub origin: String,
    /// Step 3a member operations: operation ID → (action, member key hex,
    /// body bytes, stored answer). A resend with the same action, member
    /// and bytes gets the stored answer; anything else is 409.
    pub operations: HashMap<String, StoredOperation>,
    /// How many more reads of a suspended member report `enforcing`
    /// before the suspension is `enforced`.
    pub enforce_after_reads: u32,
    /// Lifecycle POSTs that commit and then close without answering, by
    /// action, once each.
    pub drop_next_lifecycle: Option<String>,
    /// The enforcement a suspension's answer reports: `enforcing`, or
    /// `enforced` as if the gate polled at once, so that the stored
    /// answer, replayed to a resend, says `enforced`.
    pub suspend_answer_enforcement: &'static str,
    /// How long to hold every `GET /api/v1/members/<pk>` before answering.
    pub stall_member_reads: Option<std::time::Duration>,
    /// Step 3b-2 applications, as `ApplicationView` JSON.
    pub applications: Vec<Json>,
    /// Refuse the next approval with (status, code), as the runner check
    /// does for an absent image or one with volumes.
    pub refuse_approval: Option<(u16, String)>,
    /// The administrator's installation list, as `InstallationView` JSON.
    pub installations: Vec<Json>,
    /// Every application request body received, parsed.
    pub application_bodies: Vec<Json>,
}

/// A fake node on an ephemeral loopback port.
pub struct FakeNode {
    pub port: u16,
    pub requests: Arc<Mutex<Vec<Recorded>>>,
    pub state: Arc<Mutex<NodeState>>,
}

impl FakeNode {
    /// Starts an unconfigured node.
    pub fn start() -> Self {
        Self::start_on("127.0.0.1")
    }

    /// Starts an unconfigured node listening on `ip`, an ephemeral port.
    pub fn start_on(ip: &str) -> Self {
        let listener = TcpListener::bind((ip, 0)).expect("bind fake node");
        let port = listener.local_addr().expect("addr").port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let state = Arc::new(Mutex::new(NodeState {
            node_key: key(NODE_SECRET_HEX),
            admin: None,
            status: "unconfigured".to_owned(),
            head_revision: 0,
            text: schema().seed_text(),
            issued: None,
            tamper: Tamper::None,
            manifest: Manifest::NodeKey,
            backup_refused: false,
            drop_next_claim_response: false,
            stored: HashMap::new(),
            overrides: HashMap::new(),
            token_valid: true,
            reflect: Reflect::None,
            invitations: Vec::new(),
            members: Vec::new(),
            origin: "https://stratum.test".to_owned(),
            operations: HashMap::new(),
            enforce_after_reads: 0,
            drop_next_lifecycle: None,
            suspend_answer_enforcement: "enforcing",
            stall_member_reads: None,
            applications: Vec::new(),
            refuse_approval: None,
            installations: Vec::new(),
            application_bodies: Vec::new(),
        }));
        let (reqs, st) = (Arc::clone(&requests), Arc::clone(&state));
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                handle_connection(stream, &reqs, &st);
            }
        });
        Self {
            port,
            requests,
            state,
        }
    }

    /// Starts a node already bound to the fixture operator, at revision 1.
    pub fn start_bound() -> Self {
        let node = Self::start();
        {
            let mut st = node.state.lock().expect("lock");
            st.admin = Some(key(OPERATOR_SECRET_HEX).public());
            "ready".clone_into(&mut st.status);
            st.head_revision = 1;
        }
        node
    }

    /// Returns `http://127.0.0.1:<port>`.
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Returns the node DID.
    pub fn did(&self) -> DidNostr {
        self.state.lock().expect("lock").node_key.public()
    }

    /// Returns and clears the recorded requests.
    pub fn take(&self) -> Vec<Recorded> {
        std::mem::take(&mut *self.requests.lock().expect("lock"))
    }

    /// Forces a response for a route.
    pub fn force(&self, path: &str, status: u16, body: &str) {
        self.state
            .lock()
            .expect("lock")
            .overrides
            .insert(path.to_owned(), (status, body.to_owned()));
    }

    /// Changes the state.
    pub fn with<R>(&self, f: impl FnOnce(&mut NodeState) -> R) -> R {
        f(&mut self.state.lock().expect("lock"))
    }
}

/// Reads one request, answers it and closes the connection.
fn handle_connection(stream: TcpStream, requests: &Mutex<Vec<Recorded>>, state: &Mutex<NodeState>) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let request_line = request_line.trim_end().to_owned();
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').expect("header line");
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
    }
    let length: usize = headers
        .iter()
        .find(|(n, _)| n == "content-length")
        .map_or(0, |(_, v)| v.parse().expect("content-length"));
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).expect("read body");
    let mut parts = request_line.split(' ');
    let method = parts.next().unwrap_or("").to_owned();
    let path = parts.next().unwrap_or("").to_owned();
    let mut recorded = Recorded {
        request_line: request_line.clone(),
        method,
        path,
        headers,
        body,
        signer: None,
        auth_error: None,
    };
    if let Some(auth) = recorded.header("authorization").map(str::to_owned) {
        let url = recorded.url();
        let body = (recorded.method == "POST").then_some(recorded.body.as_slice());
        match verify_request(
            &auth,
            &ExpectedRequest::new(&recorded.method, &url, body),
            now(),
            &RequestPolicy::new(),
        ) {
            Ok(verified) => recorded.signer = Some(verified.signer()),
            Err(err) => recorded.auth_error = Some(err.to_string()),
        }
    }
    requests.lock().expect("lock").push(recorded.clone());
    if recorded.method == "GET" && recorded.path.starts_with("/api/v1/members/") {
        let stall = state.lock().expect("lock").stall_member_reads;
        if let Some(stall) = stall {
            thread::sleep(stall);
        }
    }
    let reply = respond(&recorded, &mut state.lock().expect("lock"));
    let mut stream = stream;
    if let Some((status, body)) = reply {
        let head = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(body.as_bytes());
        let _ = stream.flush();
    }
    let _ = stream.shutdown(Shutdown::Both);
}

/// Builds an error body.
#[expect(
    clippy::unnecessary_wraps,
    reason = "every route arm returns an Option"
)]
fn error(status: u16, code: &str, message: &str) -> Option<(u16, String)> {
    Some((
        status,
        json!({"error": {"code": code, "message": message}}).to_string(),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewBody {
    base_revision: u64,
    changes: Vec<Change>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChallengeBody {
    did: DidNostr,
    base_revision: u64,
    changes: Vec<Change>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyBody {
    node: DidNostr,
    operation_id: String,
    base_revision: u64,
    changes: Vec<Change>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BackupBody {
    node: DidNostr,
    operation_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InviteBody {
    node: DidNostr,
    operation_id: String,
    subject: DidNostr,
    expires_in: u64,
}

/// The membership routes of Step 2.
fn membership(req: &Recorded, st: &mut NodeState) -> Option<(u16, String)> {
    if st.admin.is_none() || req.signer != st.admin {
        return error(401, "unauthorized", "administrator signature required");
    }
    let node = st.node_key.public();
    let path = req.path.as_str();
    match req.method.as_str() {
        "GET" if path == "/api/v1/invitations" => {
            Some((200, json!({"invitations": st.invitations}).to_string()))
        }
        "GET" if path == "/api/v1/members" => Some((
            200,
            json!({"capacity": 8, "used": st.members.len(), "members": st.members}).to_string(),
        )),
        "GET" if path.starts_with("/api/v1/members/") => member_view(path, st),
        "POST" if lifecycle_action(path).is_some() => lifecycle(req, st),
        "POST" if path == "/api/v1/invitations" => {
            let Ok(body) = serde_json::from_slice::<InviteBody>(&req.body) else {
                return error(400, "bad_request", "malformed invitation body");
            };
            if body.node != node || body.operation_id.is_empty() {
                return error(403, "forbidden", "wrong node");
            }
            let invitation = format!("{:032x}", st.invitations.len() + 1);
            let expires_at = now().as_secs() + body.expires_in;
            st.invitations.push(json!({
                "invitation": invitation,
                "subject": body.subject,
                "state": "issued",
                "issued_at": now(),
                "expires_at": expires_at,
            }));
            Some((
                200,
                json!({
                    "invitation": invitation,
                    "subject": body.subject,
                    "expires_at": expires_at,
                    "origin": st.origin,
                    "node": node,
                })
                .to_string(),
            ))
        }
        "POST" => {
            let Ok(body) = serde_json::from_slice::<BackupBody>(&req.body) else {
                return error(400, "bad_request", "malformed body");
            };
            if body.node != node || body.operation_id.is_empty() {
                return error(403, "forbidden", "wrong node");
            }
            let parts: Vec<&str> = path.trim_start_matches("/api/v1/").split('/').collect();
            match parts.as_slice() {
                ["invitations", id, "revoke"] => {
                    let Some(entry) = st.invitations.iter_mut().find(|i| i["invitation"] == *id)
                    else {
                        return error(404, "not_found", "no such invitation");
                    };
                    entry["state"] = json!("revoked");
                    Some((
                        200,
                        json!({"invitation": id, "state": "revoked"}).to_string(),
                    ))
                }
                ["members", pk, action @ ("repair" | "cancel")] => {
                    let did = format!("did:nostr:{pk}");
                    let Some(entry) = st.members.iter_mut().find(|m| m["did"] == did) else {
                        return error(404, "not_found", "no such member");
                    };
                    if *action == "cancel" {
                        entry["state"] = json!("cancelled");
                    }
                    Some((
                        200,
                        json!({"did": did, "state": entry["state"]}).to_string(),
                    ))
                }
                _ => error(404, "not_found", "no such route"),
            }
        }
        _ => error(404, "not_found", "no such route"),
    }
}

/// The Step 3b-2 administrator routes: approve, list and move applications,
/// and list installations.
fn applications(req: &Recorded, st: &mut NodeState) -> Option<(u16, String)> {
    if st.admin.is_none() || req.signer != st.admin {
        return error(401, "unauthorized", "administrator signature required");
    }
    let path = req.path.as_str();
    if req.method == "GET" {
        return match path {
            "/api/v1/applications" => {
                Some((200, json!({"applications": st.applications}).to_string()))
            }
            "/api/v1/installations" => {
                Some((200, json!({"installations": st.installations}).to_string()))
            }
            _ => error(404, "not_found", "no such route"),
        };
    }
    let Ok(body) = serde_json::from_slice::<Json>(&req.body) else {
        return error(400, "bad_request", "body is not JSON");
    };
    st.application_bodies.push(body.clone());
    let Some(object) = body.as_object() else {
        return error(400, "bad_request", "body is not an object");
    };
    if !object.contains_key("operation_id") || !object.contains_key("node") {
        return error(400, "bad_request", "unexpected body members");
    }
    if path == "/api/v1/applications" {
        if object.len() != 3 || !object.contains_key("manifest") {
            return error(400, "bad_request", "unexpected body members");
        }
        if let Some((status, code)) = st.refuse_approval.take() {
            return error(status, &code, "refused by the runner check");
        }
        let application = format!("{:032x}", 0xa0 + st.applications.len());
        let image = body["manifest"]["image_id"].clone();
        st.applications.push(json!({
            "application": application,
            "state": "approved",
            "manifest": body["manifest"],
            "image_id": image,
            "approved_at": now(),
            "installations": 0,
        }));
        return Some((
            200,
            json!({"application": application, "state": "approved", "image_id": image}).to_string(),
        ));
    }
    let parts: Vec<&str> = path
        .trim_start_matches("/api/v1/applications/")
        .split('/')
        .collect();
    let [id, action] = parts.as_slice() else {
        return error(404, "not_found", "no such route");
    };
    let Some(entry) = st.applications.iter_mut().find(|a| a["application"] == *id) else {
        return error(404, "not_found", "no such application");
    };
    let state = entry["state"].as_str().unwrap_or("").to_owned();
    let next = match (*action, state.as_str()) {
        ("withdraw", "approved") => "withdrawn",
        ("approve", "withdrawn") => "approved",
        ("disable", "approved" | "withdrawn") => "disabled",
        ("withdraw" | "approve" | "disable", _) => {
            return error(409, "conflict", "not from this state")
        }
        _ => return error(404, "not_found", "no such route"),
    };
    entry["state"] = json!(next);
    Some((200, json!({"state": next}).to_string()))
}

/// A Step 3a member, as the member list and the single-member read show it.
pub fn lifecycle_member(did: DidNostr, state: &str) -> Json {
    json!({
        "did": did,
        "state": state,
        "pod_url": format!("https://stratum.test/pods/{}/", did.to_hex()),
        "operation_id": format!("op-{}", &did.to_hex()[..8]),
        "reserved_at": 1_700_000_000,
        "activated_at": 1_700_000_020,
        "last_error": null,
        "generation": 1,
        "suspension": 0,
    })
}

/// `(member key hex, action)` for a Step 3a lifecycle route.
fn lifecycle_action(path: &str) -> Option<(String, String)> {
    let rest = path.strip_prefix("/api/v1/members/")?;
    let (pk, action) = rest.split_once('/')?;
    matches!(action, "suspend" | "resume" | "archive" | "remove")
        .then(|| (pk.to_owned(), action.to_owned()))
}

/// `GET /api/v1/members/<pk>`: never stored; enforcement is current.
fn member_view(path: &str, st: &mut NodeState) -> Option<(u16, String)> {
    let pk = path.trim_start_matches("/api/v1/members/");
    let did = format!("did:nostr:{pk}");
    let enforce_now = st.enforce_after_reads == 0;
    let Some(entry) = st.members.iter_mut().find(|m| m["did"] == did) else {
        return error(404, "not_found", "no such member");
    };
    if entry["state"] == "suspended" {
        if enforce_now {
            entry["enforcement"] = json!("enforced");
        } else {
            st.enforce_after_reads -= 1;
        }
    }
    let state = entry["state"].clone();
    let suspended = state == "suspended";
    Some((
        200,
        json!({
            "did": did,
            "state": state,
            "generation": entry["generation"].as_u64().unwrap_or(1),
            "suspension": entry["suspension"].as_u64().unwrap_or(0),
            "reserved_at": entry["reserved_at"],
            "provisioned_at": 1_700_000_010,
            "activated_at": entry["activated_at"],
            "suspended_at": if suspended { json!(1_700_000_900) } else { Json::Null },
            "cancelled_at": null,
            "removed_at": entry.get("removed_at").cloned().unwrap_or(Json::Null),
            "enforcement": if suspended { entry["enforcement"].clone() } else { Json::Null },
            "over_quota": entry.get("over_quota").cloned().unwrap_or(json!(false)),
            "pod_bytes": 4096,
            "measured_at": 1_700_000_600,
            "measurement_ms": 12,
            "purge_not_before": entry.get("purge_not_before").cloned().unwrap_or(Json::Null),
            "archive": entry.get("archive").cloned().unwrap_or(Json::Null),
        })
        .to_string(),
    ))
}

/// `POST /api/v1/members/<pk>/{suspend,resume,archive,remove}`.
#[expect(
    clippy::too_many_lines,
    reason = "the four transitions and the operation binding read best in one place"
)]
fn lifecycle(req: &Recorded, st: &mut NodeState) -> Option<(u16, String)> {
    let (pk, action) = lifecycle_action(&req.path)?;
    let body: Json = match serde_json::from_slice(&req.body) {
        Ok(Json::Object(map)) => Json::Object(map),
        _ => return error(400, "bad_request", "malformed body"),
    };
    let expected: &[&str] = if action == "remove" {
        &["node", "operation_id", "require_archive"]
    } else {
        &["node", "operation_id"]
    };
    let keys: Vec<&str> = body
        .as_object()
        .map(|m| m.keys().map(String::as_str).collect())
        .unwrap_or_default();
    if keys.len() != expected.len() || !expected.iter().all(|k| keys.contains(k)) {
        return error(400, "bad_request", "unexpected body members");
    }
    if body["node"] != json!(st.node_key.public()) {
        return error(403, "forbidden", "wrong node");
    }
    let operation = body["operation_id"].as_str().unwrap_or("").to_owned();
    if let Some((was_action, was_pk, was_body, answer)) = st.operations.get(&operation) {
        if *was_action == action && *was_pk == pk && *was_body == req.body {
            return Some(answer.clone());
        }
        return error(409, "conflict", "operation id reused for another request");
    }
    let did = format!("did:nostr:{pk}");
    let Some(entry) = st.members.iter_mut().find(|m| m["did"] == did) else {
        return error(404, "not_found", "no such member");
    };
    let state = entry["state"].as_str().unwrap_or("").to_owned();
    let answer = match action.as_str() {
        "suspend" if matches!(state.as_str(), "provisioned" | "active") => {
            let suspension = entry["suspension"].as_u64().unwrap_or(0) + 1;
            entry["suspended_from"] = json!(state);
            entry["state"] = json!("suspended");
            entry["suspension"] = json!(suspension);
            let enforcement = st.suspend_answer_enforcement;
            entry["enforcement"] = json!(enforcement);
            entry["archive"] = Json::Null;
            (
                200,
                json!({"state": "suspended", "enforcement": enforcement,
                    "directory_rev": 40 + suspension, "suspension": suspension})
                .to_string(),
            )
        }
        "resume" if state == "suspended" => {
            let back = entry["suspended_from"].clone();
            entry["state"] = back.clone();
            entry["enforcement"] = Json::Null;
            entry["archive"] = Json::Null;
            (200, json!({"state": back}).to_string())
        }
        "archive" if state == "suspended" && entry["enforcement"] == "enforced" => {
            let manifest = "ab".repeat(32);
            entry["archive"] = json!(manifest);
            (
                200,
                json!({"directory": "archive-20261204T120000Z", "entries": 4,
                    "bytes": 812, "manifest": manifest})
                .to_string(),
            )
        }
        "remove" if state == "suspended" => {
            let required = body["require_archive"] != json!(false);
            let archive = entry.get("archive").cloned().unwrap_or(Json::Null);
            if required && archive.is_null() {
                return error(
                    409,
                    "archive_required",
                    "no archive taken in this suspension",
                );
            }
            let recorded = if required { archive } else { json!("waived") };
            entry["state"] = json!("removed");
            entry["removed_at"] = json!(1_700_001_000);
            entry["purge_not_before"] = json!(1_702_593_000);
            (
                200,
                json!({"state": "removed", "purge_not_before": 1_702_593_000,
                    "archive": recorded})
                .to_string(),
            )
        }
        _ => {
            return error(
                409,
                "conflict",
                &format!("cannot {action} a {state} member"),
            )
        }
    };
    st.operations.insert(
        operation,
        (action.clone(), pk, req.body.clone(), answer.clone()),
    );
    if st.drop_next_lifecycle.as_deref() == Some(action.as_str()) {
        st.drop_next_lifecycle = None;
        return None;
    }
    Some(answer)
}

/// Returns the response for a request, or `None` to close silently.
#[expect(
    clippy::too_many_lines,
    reason = "the fake node's whole routing table in one match"
)]
fn respond(req: &Recorded, st: &mut NodeState) -> Option<(u16, String)> {
    if let Some(forced) = st.overrides.get(&req.path) {
        return Some(forced.clone());
    }
    if req.auth_error.is_some() {
        return error(401, "unauthorized", "bad signature");
    }
    if st.reflect == Reflect::Authorization {
        if let Some(auth) = req.header("authorization") {
            let token = auth.strip_prefix("Nostr ").unwrap_or("");
            return Some((
                403,
                json!({"error": {"code": "forbidden", "message": format!("refused {auth} / {token}"),
                    "errors": [{"path": token, "message": auth}]}})
                .to_string(),
            ));
        }
    }
    let admin_ok = st.admin.is_some() && req.signer == st.admin;
    let needs_admin = |st: &NodeState| st.admin.is_some() && !admin_ok;
    let public_hash = |text: &str| {
        ConfigDocument::parse(text)
            .map(|d| d.public_hash().to_string())
            .unwrap_or_default()
    };
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/readyz") => {
            let status = if st.status == "degraded" { 503 } else { 200 };
            let hash = (st.head_revision > 0).then(|| public_hash(&st.text));
            Some((
                status,
                json!({
                    "status": st.status,
                    "version": "0.1.0-alpha.1",
                    "image_digests": null,
                    "head_revision": st.head_revision,
                    "active_revision": st.head_revision,
                    "public_config_hash": hash,
                    "node_did": st.node_key.public(),
                    "api_version": 1,
                })
                .to_string(),
            ))
        }
        ("GET", "/api/v1/config/schema") => {
            Some((200, serde_json::to_string(schema()).expect("schema json")))
        }
        ("POST", "/api/v1/config/preview") => {
            if needs_admin(st) {
                return error(401, "unauthorized", "administrator signature required");
            }
            let Ok(body) = serde_json::from_slice::<PreviewBody>(&req.body) else {
                return error(400, "bad_request", "malformed preview body");
            };
            let Ok(p) = preview(&st.text, &body.changes) else {
                return error(400, "bad_request", "unusable changes");
            };
            let mut value = serde_json::to_value(&p).expect("preview json");
            value["base_revision"] = json!(body.base_revision);
            if st.tamper == Tamper::PreviewText {
                value["text"] = json!(lie_text(p.text()));
            }
            Some((200, value.to_string()))
        }
        ("POST", "/api/v1/bootstrap/challenge") => {
            if st.admin.is_some() {
                return error(409, "conflict", "already bound");
            }
            let Ok(body) = serde_json::from_slice::<ChallengeBody>(&req.body) else {
                return error(400, "bad_request", "malformed challenge body");
            };
            let Ok(p) = preview(&st.text, &body.changes) else {
                return error(400, "bad_request", "unusable changes");
            };
            if !p.is_valid() {
                return error(422, "invalid", "invalid initial configuration");
            }
            let other = key(OTHER_SECRET_HEX).public();
            let nonce = ChallengeId::from_bytes([7; 16]);
            let expires_at = match st.tamper {
                Tamper::Expired => UnixTime::from_secs(now().as_secs() - 10),
                _ => UnixTime::from_secs(now().as_secs() + 300),
            };
            let fields = ClaimFields {
                nonce,
                node: if st.tamper == Tamper::OtherNode {
                    other
                } else {
                    st.node_key.public()
                },
                claimant: if st.tamper == Tamper::OtherClaimant {
                    other
                } else {
                    body.did
                },
                expires_at,
                base_revision: Revision::new(body.base_revision),
                config_sha256: if st.tamper == Tamper::ConfigHash {
                    Sha256Digest::of(b"something else")
                } else if st.tamper == Tamper::PreviewText {
                    Sha256Digest::of(lie_text(p.text()).as_bytes())
                } else {
                    Sha256Digest::of(p.text().as_bytes())
                },
            };
            let claim = ClaimBody::new(fields);
            let claim_text = String::from_utf8(claim.as_bytes().to_vec()).expect("utf8");
            st.issued = Some(claim);
            p.text().clone_into(&mut st.text);
            let url = if st.tamper == Tamper::ClaimUrl {
                format!(
                    "http://{}/api/v1/bootstrap/claim-elsewhere",
                    req.header("host").unwrap_or("")
                )
            } else {
                format!("http://{}{CLAIM}", req.header("host").unwrap_or(""))
            };
            let challenge_id = if st.tamper == Tamper::NonceMismatch {
                ChallengeId::from_bytes([8; 16])
            } else {
                nonce
            };
            Some((
                200,
                json!({
                    "challenge_id": challenge_id,
                    "claim_body": claim_text,
                    "url": url,
                    "method": "POST",
                    "expires_at": expires_at,
                })
                .to_string(),
            ))
        }
        ("POST", CLAIM) => {
            let Some(signer) = req.signer else {
                return error(401, "unauthorized", "signature required");
            };
            let received = req
                .header("stratum-bootstrap-token")
                .unwrap_or("")
                .to_owned();
            if st.reflect == Reflect::InError {
                return Some((
                    401,
                    json!({"error": {"code": "unauthorized",
                        "message": format!("token {received} / {} refused", received.to_uppercase()),
                        "errors": [{"path": received, "message": format!("was {received}")}]}})
                    .to_string(),
                ));
            }
            let event = event_id(req);
            if let Some(stored) = st.stored.get(&event) {
                return Some(stored.clone());
            }
            if !st.token_valid || req.header("stratum-bootstrap-token") != Some(TOKEN) {
                return error(401, "unauthorized", "bad bootstrap token");
            }
            if st.admin.is_some() {
                return error(409, "conflict", "already bound");
            }
            let Some(issued) = st.issued.clone() else {
                return error(401, "unauthorized", "no challenge");
            };
            if issued.as_bytes() != req.body.as_slice() {
                return error(401, "unauthorized", "altered claim body");
            }
            if issued.check(now(), &st.node_key.public(), &signer).is_err() {
                return error(401, "unauthorized", "claim check failed");
            }
            st.admin = Some(signer);
            "ready".clone_into(&mut st.status);
            st.head_revision = 1;
            let mut answer = json!({
                "administrator": signer,
                "node_did": st.node_key.public(),
                "revision": 1,
                "public_config_hash": public_hash(&st.text),
            });
            match st.reflect {
                Reflect::InSuccess => answer["echo"] = json!(received),
                Reflect::InMistypedField => answer["revision"] = json!(received),
                Reflect::None | Reflect::InError | Reflect::Authorization => {}
            }
            let response = (200, answer.to_string());
            st.stored.insert(event, response.clone());
            if st.drop_next_claim_response {
                st.drop_next_claim_response = false;
                return None;
            }
            Some(response)
        }
        ("GET", "/api/v1/config") => {
            if !admin_ok {
                return error(401, "unauthorized", "administrator signature required");
            }
            Some((
                200,
                json!({
                    "head_revision": st.head_revision,
                    "active_revision": st.head_revision,
                    "public_config_hash": public_hash(&st.text),
                    "config": {},
                    "text": st.text,
                })
                .to_string(),
            ))
        }
        ("POST", "/api/v1/config/apply") => {
            if !admin_ok {
                return error(401, "unauthorized", "administrator signature required");
            }
            let Ok(body) = serde_json::from_slice::<ApplyBody>(&req.body) else {
                return error(400, "bad_request", "malformed apply body");
            };
            if body.node != st.node_key.public() || body.operation_id.is_empty() {
                return error(403, "forbidden", "wrong node");
            }
            if body.base_revision != st.head_revision {
                return error(409, "conflict", "stale base revision");
            }
            let Ok(p) = preview(&st.text, &body.changes) else {
                return error(400, "bad_request", "unusable changes");
            };
            if !p.is_valid() {
                return Some((
                    422,
                    json!({"error": {"code": "invalid", "message": "invalid configuration",
                        "errors": p.errors()}})
                    .to_string(),
                ));
            }
            st.head_revision += 1;
            p.text().clone_into(&mut st.text);
            Some((
                200,
                json!({
                    "revision": st.head_revision,
                    "public_config_hash": public_hash(&st.text),
                    "strictest_apply_class": p.strictest_apply_class(),
                    "restart_required": p.strictest_apply_class().is_some_and(|c| c.as_str() != "live"),
                })
                .to_string(),
            ))
        }
        ("GET", "/api/v1/audit/checkpoint") => {
            if !admin_ok {
                return error(401, "unauthorized", "administrator signature required");
            }
            let tail = "ab".repeat(32);
            Some((
                200,
                json!({
                    "sequence": 5,
                    "tail_hash": tail,
                    "checkpoint": format!("5:{tail}"),
                    "node_did": st.node_key.public(),
                })
                .to_string(),
            ))
        }
        ("GET", path)
            if path == "/api/v1/audit/records" || path.starts_with("/api/v1/audit/records?") =>
        {
            if !admin_ok {
                return error(401, "unauthorized", "administrator signature required");
            }
            Some((
                200,
                json!({
                    "node_did": st.node_key.public(),
                    "latest_sequence": 5,
                    "has_more": true,
                    "records": [
                        {
                            "sequence": 2,
                            "time": 1_700_000_002,
                            "kind": "config.applied",
                            "actor": st.admin.map_or_else(|| "system".to_owned(), |d| d.to_string()),
                            "subject": "2",
                        },
                        {
                            "sequence": 3,
                            "time": 1_700_000_003,
                            "kind": "member.reserved\u{202e}",
                            "actor": "system\x1b]8;;https://evil.example\x07",
                            "subject": "did:nostr:abc\x1b[31mred",
                        }
                    ]
                })
                .to_string(),
            ))
        }
        ("POST", "/api/v1/backup") => {
            if !admin_ok {
                return error(401, "unauthorized", "administrator signature required");
            }
            let Ok(body) = serde_json::from_slice::<BackupBody>(&req.body) else {
                return error(400, "bad_request", "malformed backup body");
            };
            if body.node != st.node_key.public() || body.operation_id.is_empty() {
                return error(403, "forbidden", "wrong node");
            }
            if st.backup_refused {
                return error(409, "backup_refused", "no backup recipient is configured");
            }
            let signer = match st.manifest {
                Manifest::OtherKey => key(OTHER_SECRET_HEX),
                _ => key(NODE_SECRET_HEX),
            };
            let tail = "cd".repeat(32);
            let checkpoint = format!("6:{tail}");
            let content = manifest_content(st.manifest, &signer.public(), &checkpoint);
            let event = signer
                .sign_event(
                    &UnsignedEvent::new(30078, now())
                        .with_tag(["d", "stratum.backup.v1"])
                        .with_content(content),
                    &[1; 32],
                )
                .expect("sign manifest");
            let mut manifest: Json = serde_json::from_str(&event.to_json()).expect("json");
            if st.manifest == Manifest::BadSignature {
                manifest["content"] = json!("{\"files\":{\"tampered\":true}}");
            }
            Some((
                200,
                json!({
                    "directory": "/var/lib/stratum/backups/backup-1-0a0b0c0d",
                    "manifest": manifest,
                    "checkpoint": checkpoint,
                })
                .to_string(),
            ))
        }
        (_, p) if p.starts_with("/api/v1/invitations") || p.starts_with("/api/v1/members") => {
            membership(req, st)
        }
        (_, p) if p.starts_with("/api/v1/applications") || p == "/api/v1/installations" => {
            applications(req, st)
        }
        _ => error(404, "not_found", "no such route"),
    }
}

/// The text a lying node claims: `text` with a node name nobody asked for.
fn lie_text(text: &str) -> String {
    let changed = preview(text, &[Change::new("node.name", "smuggled")]).expect("lie preview");
    changed.text().to_owned()
}

/// The manifest content for `kind`, in the controller's format (build
/// report decision 12) unless `kind` asks for a defect.
fn manifest_content(kind: Manifest, signer: &DidNostr, checkpoint: &str) -> String {
    let file = |name: &str| json!({"name": name, "sha256": "ef".repeat(32), "size": 10});
    let mut content = json!({
        "format": "stratum-backup",
        "format_version": 1,
        "node_did": signer,
        "created_at": now(),
        "config_revision": 3,
        "audit_checkpoint": checkpoint,
        "files": [file("stratum.db"), file("stratum.toml"), file("node-key.age")],
    });
    match kind {
        Manifest::UnrelatedContent => content = json!({"files": {}}),
        Manifest::WrongFormat => content["format"] = json!("something-else"),
        Manifest::WrongNodeInContent => content["node_did"] = json!(key(OTHER_SECRET_HEX).public()),
        Manifest::CheckpointMismatch => {
            content["audit_checkpoint"] = json!(format!("5:{}", "ab".repeat(32)));
        }
        Manifest::WithPods | Manifest::PodsWithoutFacts | Manifest::PodsWithoutArchiveFile => {
            content["format_version"] = json!(2);
            if kind != Manifest::PodsWithoutArchiveFile {
                content["files"]
                    .as_array_mut()
                    .expect("files")
                    .push(file("pods.tar.zst.age"));
            }
            if kind != Manifest::PodsWithoutFacts {
                content["pod_archive"] = json!({"entries": 12, "bytes": 3456});
            }
        }
        Manifest::FactsInFormatOne => {
            content["pod_archive"] = json!({"entries": 12, "bytes": 3456});
        }
        Manifest::Sealed
        | Manifest::SealedWithPods
        | Manifest::SealedWithPlainFiles
        | Manifest::SealedFactsWithoutArchiveFile
        | Manifest::SealedArchiveFileWithoutFacts => {
            content["format_version"] = json!(3);
            let mut files = if kind == Manifest::SealedWithPlainFiles {
                vec![
                    file("stratum.db"),
                    file("stratum.toml"),
                    file("node-key.age"),
                ]
            } else {
                vec![
                    file("stratum.db.age"),
                    file("stratum.toml.age"),
                    file("node-key.age"),
                ]
            };
            if matches!(
                kind,
                Manifest::SealedWithPods | Manifest::SealedArchiveFileWithoutFacts
            ) {
                files.push(file("pods.tar.zst.age"));
            }
            content["files"] = json!(files);
            if matches!(
                kind,
                Manifest::SealedWithPods | Manifest::SealedFactsWithoutArchiveFile
            ) {
                content["pod_archive"] = json!({"entries": 12, "bytes": 3456});
            }
            content["keystore_recipients"] = json!(["age1pq1first", "age1pq1second"]);
        }
        Manifest::FormatFour => {
            content["format_version"] = json!(4);
            content["files"] = json!([
                file("stratum.db.age"),
                file("stratum.toml.age"),
                file("node-key.age")
            ]);
        }
        Manifest::NodeKey | Manifest::OtherKey | Manifest::BadSignature => {}
    }
    content.to_string()
}

/// Returns the event ID inside a request's `Authorization` header.
fn event_id(req: &Recorded) -> String {
    let auth = req.header("authorization").unwrap_or("");
    let token = auth.strip_prefix("Nostr ").unwrap_or("");
    let json = base64::engine::general_purpose::STANDARD
        .decode(token)
        .unwrap_or_default();
    let value: Json = serde_json::from_slice(&json).unwrap_or(Json::Null);
    let id = value["id"].as_str().unwrap_or("").to_owned();
    assert!(
        id.parse::<EventId>().is_ok(),
        "authorization carries an event id"
    );
    id
}

/// The result of one run of the binary.
#[derive(Debug)]
pub struct Run {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Run {
    /// Parses standard output as JSON.
    pub fn json(&self) -> Json {
        serde_json::from_str(&self.stdout)
            .unwrap_or_else(|err| panic!("stdout is not JSON ({err}): {}", self.stdout))
    }
}

/// Every output captured in this process, for the E1.12 sweep.
static CAPTURED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// A temporary directory with an operator key file and a token file.
pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub key_file: PathBuf,
    pub token_file: PathBuf,
}

impl Fixture {
    /// Creates the key file (mode 0600) and token file.
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let key_file = dir.path().join("operator.nsec");
        write_mode(
            &key_file,
            format!("{}\n", nsec(OPERATOR_SECRET_HEX)).as_bytes(),
            0o600,
        );
        let token_file = dir.path().join("bootstrap-token");
        write_mode(&token_file, format!("{TOKEN}\n").as_bytes(), 0o600);
        Self {
            dir,
            key_file,
            token_file,
        }
    }

    /// Returns a path inside the fixture directory.
    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Runs `stratum` with `STRATUM_URL` set to `url` and the key file in
    /// `STRATUM_KEY_FILE`, standard input not a terminal, and checks the
    /// output for every form of the secret and the token.
    pub fn run(&self, url: &str, args: &[&str]) -> Run {
        self.run_env(url, args, &[])
    }

    /// As [`run`](Self::run), with extra environment variables.
    pub fn run_env(&self, url: &str, args: &[&str], env: &[(&str, &str)]) -> Run {
        let key_file = self.key_file.to_str().expect("utf8 path");
        let mut all = vec![("STRATUM_KEY_FILE", key_file)];
        all.extend_from_slice(env);
        Self::run_raw(url, args, &all)
    }

    /// As [`run`](Self::run), without `STRATUM_KEY_FILE`.
    #[expect(
        clippy::unused_self,
        reason = "called on the fixture like every other run"
    )]
    pub fn run_no_key(&self, url: &str, args: &[&str]) -> Run {
        Self::run_raw(url, args, &[])
    }

    /// Runs the binary with exactly `STRATUM_URL`, `RUST_BACKTRACE` and `env`.
    fn run_raw(url: &str, args: &[&str], env: &[(&str, &str)]) -> Run {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stratum"));
        command
            .args(args)
            .env_clear()
            .env("STRATUM_URL", url)
            .env("RUST_BACKTRACE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (name, value) in env {
            command.env(name, value);
        }
        let output = command.output().expect("run stratum");
        let run = Run {
            code: output.status.code().expect("exit code"),
            stdout: String::from_utf8(output.stdout).expect("utf8 stdout"),
            stderr: String::from_utf8(output.stderr).expect("utf8 stderr"),
        };
        assert_no_secrets(&run, OPERATOR_SECRET_HEX);
        CAPTURED
            .lock()
            .expect("lock")
            .push(format!("{}\n{}", run.stdout, run.stderr));
        run
    }
}

/// Asserts that neither stream holds the secret in any encoding, nor the
/// bootstrap token.
pub fn assert_no_secrets(run: &Run, secret_hex: &str) {
    let mut forms = secret_forms(secret_hex);
    forms.push(TOKEN.to_owned());
    forms.push(TOKEN.to_uppercase());
    for form in &forms {
        assert!(
            !run.stdout.contains(form.as_str()) && !run.stderr.contains(form.as_str()),
            "output contains a secret form {form:?}: stdout {:?} stderr {:?}",
            run.stdout,
            run.stderr
        );
    }
}

/// Returns how many outputs this test process has captured.
pub fn captured_count() -> usize {
    CAPTURED.lock().expect("lock").len()
}

/// Writes a file with a given mode set at creation.
pub fn write_mode(path: &Path, contents: &[u8], mode: u32) {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
        .expect("create file");
    file.write_all(contents).expect("write file");
}

/// Asserts the exact set of header names, and the fixed values of the
/// client's own headers.
pub fn assert_headers(req: &Recorded, port: u16, expected: &[&str]) {
    let mut want: Vec<String> = ["host", "user-agent", "accept"]
        .iter()
        .chain(expected)
        .map(|s| (*s).to_owned())
        .collect();
    want.sort();
    assert_eq!(req.header_names(), want, "headers of {}", req.request_line);
    assert_eq!(
        req.header("host"),
        Some(format!("127.0.0.1:{port}").as_str()),
        "host of {}",
        req.request_line
    );
    assert_eq!(
        req.header("accept"),
        Some("application/json"),
        "accept of {}",
        req.request_line
    );
    assert!(
        req.header("user-agent")
            .is_some_and(|ua| ua.starts_with("stratum/")),
        "user agent of {}",
        req.request_line
    );
    if expected.contains(&"content-type") {
        assert_eq!(
            req.header("content-type"),
            Some("application/json"),
            "content type of {}",
            req.request_line
        );
        assert_eq!(
            req.header("content-length"),
            Some(req.body.len().to_string().as_str()),
            "content length of {}",
            req.request_line
        );
    }
}

/// Asserts the request verified and was signed by the fixture operator.
pub fn assert_signed_by_operator(req: &Recorded) {
    assert_eq!(
        req.auth_error, None,
        "authorization of {}",
        req.request_line
    );
    assert_eq!(
        req.signer,
        Some(key(OPERATOR_SECRET_HEX).public()),
        "signer of {}",
        req.request_line
    );
}
