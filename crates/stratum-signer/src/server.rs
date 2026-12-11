//! The two sockets: binding, bounded accept loops, and routing.
//!
//! Each socket has its own accept thread and its own connections, each on
//! its own thread, at most [`MAX_CONNECTIONS`] at once; one beyond is
//! answered 503 `busy` and closed without being served. So administration never
//! queues behind application signing: the two share only the per-key lock,
//! which a signature holds for the time it takes to make, and which an
//! administrator takes ahead of every signing request that is waiting for
//! it. A disable of a key under a flood of signing requests therefore waits
//! for one signature, not for one per connection.

use std::fs;
use std::io;
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, PermissionsExt as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Instant;

use serde::de::DeserializeOwned;
use serde::Serialize;
use stratum_node_core::DidNostr;

use crate::custody::{Custody, KeyChange, Refusal};
use crate::http::{self, ReadError, Request, READ_DEADLINE, WRITE_DEADLINE};
use crate::wire::{
    codes, BootResponse, ChallengeRequest, CreateKeyRequest, ErrorBody, ErrorDetail, ExportRequest,
    FederationUnwrapRequest, FederationWrapRequest, LeaseId, Nip98Request, Nip98Response,
    Nip98Wire, NodeSignRequest, OpenWindowRequest, ReleaseSecretRequest, RevisionRequest,
    SetSecretWire,
};

/// The most connections each socket serves at once.
pub const MAX_CONNECTIONS: usize = 32;

/// The mode of both sockets: the signer, the controller and the proxy all
/// run as one user, and each socket's volume is mounted only where it must
/// be reached.
const SOCKET_MODE: u32 = 0o600;

/// Which socket a connection arrived on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Socket {
    /// `signer-admin.sock`, for the controller.
    Admin,
    /// `signer-app.sock`, for the pod proxy.
    App,
}

impl Socket {
    const fn name(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::App => "app",
        }
    }
}

/// Binds a Unix socket at `path` with mode `0600`.
///
/// The socket is bound under a private temporary name in the same
/// directory, set to its mode and renamed onto `path`, so it never exists
/// at `path` with a wider mode. A leftover socket at `path` (from a
/// previous run) is replaced; anything else there refuses the bind.
///
/// # Errors
///
/// [`io::ErrorKind::AlreadyExists`] when a non-socket holds the name, and
/// any error from binding, setting the mode or renaming.
pub fn bind_socket(path: &Path) -> io::Result<BoundSocket> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => {}
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "a non-socket file holds the socket name",
            ))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "socket path has no name"))?;
    let mut suffix = [0u8; 8];
    getrandom::fill(&mut suffix)
        .map_err(|_| io::Error::other("the system random source failed"))?;
    let temporary = dir.join(format!(
        ".{}.tmp-{}",
        name.to_string_lossy(),
        hex::encode(suffix)
    ));
    let listener = UnixListener::bind(&temporary)?;
    let placed = fs::set_permissions(&temporary, fs::Permissions::from_mode(SOCKET_MODE))
        .and_then(|()| fs::rename(&temporary, path));
    if let Err(err) = placed {
        let _ = fs::remove_file(&temporary);
        return Err(err);
    }
    let identity = SocketIdentity::of(path).ok();
    Ok(BoundSocket {
        path: path.to_path_buf(),
        identity,
        listener,
    })
}

/// A listening socket and the path it is reachable at. The listener's own
/// address is the temporary name it was bound under, so the path is kept
/// beside it.
#[derive(Debug)]
pub struct BoundSocket {
    path: PathBuf,
    identity: Option<SocketIdentity>,
    listener: UnixListener,
}

impl BoundSocket {
    /// The path the socket is reachable at.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Which file a path named when this process bound it, so that a clean stop
/// removes only its own socket and never one a restarted signer has since
/// put at the same path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SocketIdentity {
    dev: u64,
    ino: u64,
}

impl SocketIdentity {
    fn of(path: &Path) -> io::Result<Self> {
        let meta = fs::symlink_metadata(path)?;
        Ok(Self {
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }
}

/// The running sockets. Dropping it leaves them running; call
/// [`shutdown`](Self::shutdown) to stop accepting.
#[derive(Debug)]
pub struct Server {
    stop: Arc<AtomicBool>,
    accepts: Vec<(PathBuf, Option<SocketIdentity>, JoinHandle<()>)>,
}

impl Server {
    /// Serves `custody` on both sockets, each from its own accept thread.
    ///
    /// # Errors
    ///
    /// An error when a thread cannot be spawned.
    pub fn start(custody: &Arc<Custody>, admin: BoundSocket, app: BoundSocket) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let mut accepts = Vec::with_capacity(2);
        for (socket, bound) in [(Socket::Admin, admin), (Socket::App, app)] {
            let BoundSocket {
                path,
                identity,
                listener,
            } = bound;
            let custody = Arc::clone(custody);
            let stop = Arc::clone(&stop);
            let handle = thread::Builder::new()
                .name(format!("signer-{}-accept", socket.name()))
                .spawn(move || accept_loop(socket, &listener, &custody, &stop))?;
            accepts.push((path, identity, handle));
        }
        Ok(Self { stop, accepts })
    }

    /// Stops accepting on both sockets and waits for the accept threads.
    /// Connections already accepted finish their request. Each socket file
    /// this server bound is then removed, once its listener is closed; a file
    /// another process has since put at the path is left alone.
    pub fn shutdown(self) {
        self.stop.store(true, Ordering::SeqCst);
        for (path, identity, handle) in self.accepts {
            // Wake the blocked accept; the connection is closed at once.
            let _ = UnixStream::connect(&path);
            let _ = handle.join();
            if identity.is_some() && SocketIdentity::of(&path).ok() == identity {
                let _ = fs::remove_file(&path);
            }
        }
    }

    /// Runs until the accept threads end, which they do only on
    /// [`shutdown`](Self::shutdown) from another handle or a fatal accept
    /// error.
    pub fn wait(self) {
        for (_, _, handle) in self.accepts {
            let _ = handle.join();
        }
    }
}

/// Decrements the connection count when a connection ends.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn accept_loop(socket: Socket, listener: &UnixListener, custody: &Arc<Custody>, stop: &AtomicBool) {
    let active = Arc::new(AtomicUsize::new(0));
    loop {
        let stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                tracing::warn!(socket = socket.name(), error = %err, "accept failed");
                thread::sleep(std::time::Duration::from_millis(10));
                continue;
            }
        };
        if stop.load(Ordering::SeqCst) {
            return;
        }
        if active.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            active.fetch_sub(1, Ordering::SeqCst);
            refuse_busy(stream);
            continue;
        }
        let slot = Slot(Arc::clone(&active));
        let custody = Arc::clone(custody);
        let spawned = thread::Builder::new()
            .name(format!("signer-{}", socket.name()))
            .spawn(move || {
                let _slot = slot;
                serve_connection(socket, stream, &custody);
            });
        if let Err(err) = spawned {
            tracing::warn!(socket = socket.name(), error = %err, "cannot spawn a connection thread");
        }
    }
}

/// How long a refused connection is given to send its request and read the
/// refusal before the socket is closed on it.
const REFUSAL_LINGER: std::time::Duration = std::time::Duration::from_millis(100);

/// Answers 503 `busy` without serving the request.
///
/// The request is never parsed, but its bytes are read and thrown away (at
/// most [`http::MAX_REQUEST_BYTES`], for at most [`REFUSAL_LINGER`]) after
/// the answer is written and the write side shut. Closing a Unix socket
/// with unread bytes resets it, and the peer then sees an i/o error in
/// place of the refusal; a peer still writing its request would meet a
/// broken pipe. The wait is bounded, so a silent peer delays the accept
/// loop of its own socket by a tenth of a second and no more.
fn refuse_busy(mut stream: UnixStream) {
    use std::io::Read as _;

    let _ = stream.set_write_timeout(Some(REFUSAL_LINGER));
    let body = error_body(&Refusal::new(
        503,
        codes::BUSY,
        "the socket is at its connection limit",
    ));
    if http::write_response(&mut stream, 503, &body).is_err() {
        return;
    }
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let until = Instant::now() + REFUSAL_LINGER;
    let mut sink = [0u8; 1024];
    let mut seen = 0usize;
    while seen < http::MAX_REQUEST_BYTES {
        let Some(left) = until.checked_duration_since(Instant::now()) else {
            return;
        };
        if left.is_zero() || stream.set_read_timeout(Some(left)).is_err() {
            return;
        }
        match stream.read(&mut sink) {
            Ok(0) | Err(_) => return,
            Ok(n) => seen += n,
        }
    }
}

fn serve_connection(socket: Socket, mut stream: UnixStream, custody: &Custody) {
    let deadline = Instant::now() + READ_DEADLINE;
    let (status, body) = match http::read_request(&mut stream, deadline) {
        Ok(request) => route(socket, &request, custody),
        Err(ReadError::Closed) => return,
        Err(ReadError::TooLarge) => refusal(&Refusal::new(
            413,
            codes::PAYLOAD_TOO_LARGE,
            "the request exceeds 16 KiB",
        )),
        Err(ReadError::Timeout) => refusal(&Refusal::new(
            408,
            codes::REQUEST_TIMEOUT,
            "the request did not arrive within 5 s",
        )),
        Err(ReadError::Grammar) => refusal(&Refusal::new(
            400,
            codes::BAD_REQUEST,
            "the request breaks the http grammar",
        )),
    };
    let body = zeroize::Zeroizing::new(body);
    let _ = stream.set_write_timeout(Some(WRITE_DEADLINE));
    if http::write_response(&mut stream, status, &body).is_err() {
        tracing::debug!(socket = socket.name(), "client went away before the answer");
    }
}

fn error_body(refusal: &Refusal) -> Vec<u8> {
    let body = ErrorBody {
        error: ErrorDetail {
            code: refusal.code.to_owned(),
            message: refusal.message.to_owned(),
        },
        rev: refusal.current.map(|current| current.rev),
        state: refusal.current.map(|current| current.state),
    };
    serde_json::to_vec(&body).unwrap_or_else(|_| {
        br#"{"error":{"code":"internal","message":"the signer failed"}}"#.to_vec()
    })
}

fn refusal(refusal: &Refusal) -> (u16, Vec<u8>) {
    (refusal.status, error_body(refusal))
}

fn ok<T: Serialize>(value: &T) -> (u16, Vec<u8>) {
    match serde_json::to_vec(value) {
        Ok(body) => (200, body),
        Err(_) => refusal(&Refusal::new(500, codes::INTERNAL, "the signer failed")),
    }
}

fn not_found() -> (u16, Vec<u8>) {
    refusal(&Refusal::new(
        404,
        codes::NOT_FOUND,
        "no such route on this socket",
    ))
}

fn bad_request() -> Refusal {
    Refusal::new(
        400,
        codes::BAD_REQUEST,
        "the body is not this route's json shape",
    )
}

/// Parses a JSON body of the route's shape.
fn json<T: DeserializeOwned>(request: &Request) -> Result<T, Refusal> {
    serde_json::from_slice(&request.body).map_err(|_| bad_request())
}

/// Parses the body of `POST /v1/nip98`. An explicit `"payload_sha256":
/// null` breaks the body rule (the member must be absent without a body),
/// so it is 400 `payload_rule`; any other shape error is 400 `bad_request`.
fn nip98_body(request: &Request) -> Result<Nip98Request, Refusal> {
    let wire = json::<Nip98Wire>(request)?;
    Nip98Request::try_from(wire).map_err(|_| {
        Refusal::new(
            400,
            codes::PAYLOAD_RULE,
            "payload_sha256 must be absent, not null, when there is no body",
        )
    })
}

/// Parses a public-key path segment.
fn pk_segment(segment: &str) -> Option<DidNostr> {
    (segment.len() == 64)
        .then(|| DidNostr::from_hex(segment).ok())
        .flatten()
}

fn answer<T: Serialize>(result: Result<T, Refusal>) -> (u16, Vec<u8>) {
    match result {
        Ok(value) => ok(&value),
        Err(refused) => {
            tracing::debug!(
                code = refused.code,
                status = refused.status,
                "request refused"
            );
            refusal(&refused)
        }
    }
}

/// `POST /v1/secret` on the application socket. The answer is built by
/// hand so that the value never sits in a buffer this function does not
/// clear: the base64 text is a [`Zeroizing`](zeroize::Zeroizing) string and
/// the body is cleared by the connection once it is written.
fn release(request: &Request, custody: &Custody) -> (u16, Vec<u8>) {
    use base64::Engine as _;

    match json::<ReleaseSecretRequest>(request).and_then(|body| custody.release_secret(&body)) {
        Ok(value) => {
            let text = zeroize::Zeroizing::new(
                base64::engine::general_purpose::STANDARD.encode(value.as_slice()),
            );
            let mut body = Vec::with_capacity(text.len() + 16);
            body.extend_from_slice(br#"{"value":""#);
            body.extend_from_slice(text.as_bytes());
            body.extend_from_slice(br#""}"#);
            (200, body)
        }
        Err(refused) => {
            tracing::debug!(
                code = refused.code,
                status = refused.status,
                "release refused"
            );
            refusal(&refused)
        }
    }
}

/// Routes one request. A method and path not listed for this socket is
/// 404, whatever the request carries; a body on one of this socket's `GET`
/// or `DELETE` routes is 400.
fn route(socket: Socket, request: &Request, custody: &Custody) -> (u16, Vec<u8>) {
    let method = request.method.as_str();
    let segments: Vec<&str> = request
        .target
        .strip_prefix('/')
        .unwrap_or_default()
        .split('/')
        .collect();
    // Checked only once a bodyless route of this socket has matched, so an
    // unknown or other-socket route is 404 with or without a body.
    let has_body = !request.body.is_empty();
    match socket {
        Socket::App => match (method, segments.as_slice()) {
            ("POST", ["v1", "nip98"]) => answer(nip98_body(request).and_then(|body| {
                custody
                    .sign_nip98(&body)
                    .map(|authorization| Nip98Response { authorization })
            })),
            ("POST", ["v1", "secret"]) => release(request, custody),
            _ => not_found(),
        },
        Socket::Admin => match (method, segments.as_slice()) {
            ("POST", ["v1", "keys"]) => {
                answer(json::<CreateKeyRequest>(request).and_then(|body| custody.create_key(&body)))
            }
            ("GET", ["v1", "keys" | "secrets"]) if has_body => refusal(&bad_request()),
            ("GET", ["v1", "keys"]) => ok(&custody.list_keys()),
            ("POST", ["v1", "keys", pk, action]) => {
                let change = match *action {
                    "enable" => KeyChange::Enable,
                    "disable" => KeyChange::Disable,
                    "destroy" => KeyChange::Destroy,
                    "window" => {
                        let Some(pk) = pk_segment(pk) else {
                            return not_found();
                        };
                        return answer(json::<OpenWindowRequest>(request).and_then(|body| {
                            custody
                                .open_window(&pk, body.lease, body.until)
                                .map(|boot| BootResponse { boot })
                        }));
                    }
                    _ => return not_found(),
                };
                let Some(pk) = pk_segment(pk) else {
                    return not_found();
                };
                answer(
                    json::<RevisionRequest>(request)
                        .and_then(|body| custody.change_key(&pk, change, body.rev)),
                )
            }
            ("DELETE", ["v1", "keys", pk, "window", lease]) => {
                let (Some(pk), Ok(lease)) = (pk_segment(pk), lease.parse::<LeaseId>()) else {
                    return not_found();
                };
                if has_body {
                    return refusal(&bad_request());
                }
                answer(
                    custody
                        .close_window(&pk, lease)
                        .map(|boot| BootResponse { boot }),
                )
            }
            ("POST", ["v1", "node", "sign"]) => {
                answer(json::<NodeSignRequest>(request).and_then(|body| custody.sign_node(&body)))
            }
            ("POST", ["v1", "secrets"]) => {
                answer(json::<SetSecretWire>(request).and_then(|body| custody.set_secret(&body)))
            }
            ("GET", ["v1", "secrets"]) => answer(custody.list_secrets()),
            ("DELETE", ["v1", "secrets", pk, name]) => {
                let Some(pk) = pk_segment(pk) else {
                    return not_found();
                };
                if has_body {
                    return refusal(&bad_request());
                }
                answer(custody.delete_secret(&pk, name))
            }
            ("POST", ["v1", "challenge"]) => answer(
                json::<ChallengeRequest>(request)
                    .and_then(|body| custody.answer_challenge(body.pk, &body.challenge)),
            ),
            ("POST", ["v1", "export"]) => {
                answer(json::<ExportRequest>(request).and_then(|_| custody.export()))
            }
            ("POST", ["v1", "federation", "wrap"]) => answer(
                json::<FederationWrapRequest>(request)
                    .and_then(|body| custody.wrap_federation(&body)),
            ),
            ("POST", ["v1", "federation", "unwrap"]) => answer(
                json::<FederationUnwrapRequest>(request)
                    .and_then(|body| custody.unwrap_federation(&body)),
            ),
            _ => not_found(),
        },
    }
}
