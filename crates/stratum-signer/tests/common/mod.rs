//! A signer served in-process on two sockets in a temporary directory.

#![allow(
    dead_code,
    reason = "each test binary uses a different part of the harness"
)]

use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use age::secrecy::ExposeSecret as _;
use base64::Engine as _;
use stratum_node_core::{DidNostr, NostrSecretKey, SignedEvent, UnixTime};
use stratum_signer::client::{AdminClient, AppClient};
use stratum_signer::server::{bind_socket, Server};
use stratum_signer::wire::{CreateKeyRequest, LeaseId};
use stratum_signer::{Clock, Custody, ManualClock, PqIdentity};

/// The origin every test key is made for.
pub(crate) const ORIGIN: &str = "https://node.example";

/// The fixed time the manual clock starts at.
pub(crate) const T0: u64 = 1_764_720_000;

/// A running signer.
pub(crate) struct Harness {
    pub(crate) dir: tempfile::TempDir,
    pub(crate) custody: Arc<Custody>,
    pub(crate) server: Option<Server>,
    pub(crate) admin: AdminClient,
    pub(crate) app: AppClient,
    pub(crate) admin_path: PathBuf,
    pub(crate) app_path: PathBuf,
    pub(crate) clock: ManualClock,
}

impl Harness {
    pub(crate) fn keys(&self) -> PathBuf {
        self.dir.path().join("keys")
    }

    pub(crate) fn secrets(&self) -> PathBuf {
        self.dir.path().join("secrets")
    }

    /// Starts a signer on a fresh keys directory.
    pub(crate) fn start() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("keys")).expect("keys dir");
        std::fs::create_dir(dir.path().join("admin")).expect("admin dir");
        std::fs::create_dir(dir.path().join("app")).expect("app dir");
        Self::start_in(dir)
    }

    /// Starts a signer on an existing directory (a restart).
    pub(crate) fn start_in(dir: tempfile::TempDir) -> Self {
        let (clock, handle) = Clock::manual(UnixTime::from_secs(T0));
        let custody = Arc::new(
            Custody::open_with_clock(&dir.path().join("keys"), clock)
                .expect("custody opens")
                .with_secrets(&dir.path().join("secrets"))
                .expect("secrets open"),
        );
        let admin_path = dir.path().join("admin").join("signer-admin.sock");
        let app_path = dir.path().join("app").join("signer-app.sock");
        let admin_listener = bind_socket(&admin_path).expect("bind admin");
        let app_listener = bind_socket(&app_path).expect("bind app");
        let server = Server::start(&custody, admin_listener, app_listener).expect("server starts");
        Self {
            dir,
            custody,
            server: Some(server),
            admin: AdminClient::new(&admin_path).with_timeout(Duration::from_secs(10)),
            app: AppClient::new(&app_path).with_timeout(Duration::from_secs(10)),
            admin_path,
            app_path,
            clock: handle,
        }
    }

    /// Stops this signer and starts another on the same directory: a
    /// restart, with every window gone and a new boot identifier.
    pub(crate) fn restart(mut self) -> Self {
        if let Some(server) = self.server.take() {
            server.shutdown();
        }
        let Self { dir, custody, .. } = self;
        drop(custody);
        Self::start_in(dir)
    }

    /// Creates and enables an application key for `owner`; returns its pk.
    pub(crate) fn enabled_key(&self, installation: &str, owner: &DidNostr) -> DidNostr {
        let created = self
            .admin
            .create_key(&CreateKeyRequest {
                installation: installation.to_owned(),
                owner: *owner,
                generation: 1,
                origin: ORIGIN.to_owned(),
            })
            .expect("create");
        self.admin.enable(&created.pk, 2).expect("enable");
        created.pk
    }
}

/// A member key for the owner of a pod.
pub(crate) fn owner(seed: u8) -> DidNostr {
    NostrSecretKey::from_hex(&format!("{seed:02x}").repeat(32))
        .expect("valid key")
        .public()
}

pub(crate) fn lease(seed: u8) -> LeaseId {
    LeaseId::from_bytes([seed; 16])
}

pub(crate) fn pod_url(owner: &DidNostr, rest: &str) -> String {
    format!("{ORIGIN}/pods/{}/{rest}", owner.to_hex())
}

/// Decodes an `Authorization: Nostr …` value into its event.
pub(crate) fn event_of(authorization: &str) -> SignedEvent {
    let token = authorization.strip_prefix("Nostr ").expect("scheme");
    let json = base64::engine::general_purpose::STANDARD
        .decode(token)
        .expect("base64");
    SignedEvent::from_json(&json).expect("a valid signed event")
}

/// Sends raw bytes to a socket and returns the status and body.
pub(crate) fn raw(socket: &Path, request: &[u8]) -> (u16, String) {
    let mut stream = UnixStream::connect(socket).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("timeout");
    stream.write_all(request).expect("write");
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer);
    let text = String::from_utf8_lossy(&answer).into_owned();
    let status = text
        .get(9..12)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .unwrap_or_default();
    (status, body)
}

/// Sends one request with an optional JSON body.
pub(crate) fn send(socket: &Path, method: &str, target: &str, body: Option<&str>) -> (u16, String) {
    let request = match body {
        Some(body) => format!(
            "{method} {target} HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ),
        None => format!("{method} {target} HTTP/1.1\r\nHost: x\r\n\r\n"),
    };
    raw(socket, request.as_bytes())
}

/// The `error.code` of an error body.
pub(crate) fn code_of(body: &str) -> String {
    let value: serde_json::Value = serde_json::from_str(body).expect("json body");
    value["error"]["code"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

pub(crate) fn fresh_identity() -> PqIdentity {
    age::pq::Identity::generate()
        .to_string()
        .expose_secret()
        .parse()
        .expect("a generated pq identity parses")
}

/// Every secret hex in the keys directory: the second line of each key
/// file.
pub(crate) fn secrets_in(keys: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(keys).expect("read keys") {
        let path = entry.expect("entry").path();
        let name = path
            .file_name()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        if name.len() == 64 {
            let content = std::fs::read_to_string(&path).expect("read key");
            if let Some(line) = content.lines().nth(1) {
                out.push(line.to_owned());
            }
        }
    }
    out
}
