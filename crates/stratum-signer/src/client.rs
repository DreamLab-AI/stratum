//! Typed clients for the two signer sockets.
//!
//! The clients are blocking and hold no runtime: each call connects, sends
//! one request, reads one answer and closes, all within the client's
//! timeout. From async code, call them inside `spawn_blocking`.

use std::io;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::de::DeserializeOwned;
use serde::Serialize;
use stratum_node_core::{DidNostr, SignedEvent};

use crate::http;
use crate::wire::{
    BootId, BootResponse, ChallengeKey, ChallengeRequest, CreateKeyRequest, CreateKeyResponse,
    DeleteSecretAnswer, ErrorBody, ExportRequest, ExportResponse, FederationUnwrapRequest,
    FederationUnwrapResponse, FederationWrapRequest, FederationWrapResponse, KeyListResponse,
    KeyState, KeyStateResponse, LeaseId, Nip98Request, Nip98Response, NodeSignRequest,
    OpenWindowRequest, ReleaseSecretRequest, ReleaseSecretResponse, RevisionRequest,
    SecretListResponse, SetSecretAnswer, SetSecretWire, StaleRevision,
};

/// The default time a client allows one call: connect, send, answer.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// Why a client call failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ClientError {
    /// The socket could not be reached or the exchange failed.
    #[error("signer socket i/o failed")]
    Io(#[source] io::Error),
    /// The signer refused with an error answer.
    #[error("signer refused: {status} {code}: {message}")]
    Refused {
        /// The HTTP status.
        status: u16,
        /// The `error.code`, one of [`codes`](crate::wire::codes).
        code: String,
        /// The `error.message`.
        message: String,
        /// For `stale_revision`: the key's current revision and state.
        current: Option<StaleRevision>,
    },
    /// The answer is not the route's JSON shape.
    #[error("signer answer is malformed")]
    Protocol,
}

impl ClientError {
    /// The refusal's `error.code`, if the signer refused.
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Refused { code, .. } => Some(code),
            _ => None,
        }
    }
}

/// One connection's exchange.
fn call<B: Serialize, T: DeserializeOwned>(
    socket: &Path,
    timeout: Duration,
    method: &str,
    target: &str,
    body: Option<&B>,
) -> Result<T, ClientError> {
    let deadline = Instant::now() + timeout;
    let body = body
        .map(serde_json::to_vec)
        .transpose()
        .map_err(|_| ClientError::Protocol)?;
    let mut stream = UnixStream::connect(socket).map_err(ClientError::Io)?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(ClientError::Io)?;
    let response = exchange(&mut stream, deadline, method, target, body.as_deref())
        .map_err(ClientError::Io)?;
    if response.status == 200 {
        return serde_json::from_slice(&response.body).map_err(|_| ClientError::Protocol);
    }
    let error: ErrorBody =
        serde_json::from_slice(&response.body).map_err(|_| ClientError::Protocol)?;
    let current = match (error.rev, error.state) {
        (Some(rev), Some(state)) => Some(StaleRevision { rev, state }),
        _ => None,
    };
    Err(ClientError::Refused {
        status: response.status,
        code: error.error.code,
        message: error.error.message,
        current,
    })
}

/// Sends one request on a connected stream and reads its answer.
///
/// A socket at its connection limit answers 503 `busy` without reading the
/// request and may have closed by the time the request is written. The
/// write then fails with a broken pipe or a reset although a complete
/// answer is waiting, so after such a failure the answer is still read,
/// and the write error is reported only when there is none.
fn exchange(
    stream: &mut UnixStream,
    deadline: Instant,
    method: &str,
    target: &str,
    body: Option<&[u8]>,
) -> std::io::Result<http::Response> {
    match http::write_request(stream, method, target, body) {
        Ok(()) => http::read_response(stream, deadline),
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
            ) =>
        {
            http::read_response(stream, deadline).map_err(|_| err)
        }
        Err(err) => Err(err),
    }
}

/// A client of `signer-admin.sock`, for the controller.
///
/// # Examples
///
/// ```no_run
/// use stratum_signer::client::AdminClient;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let admin = AdminClient::new("/run/signer-admin/signer-admin.sock");
/// let keys = admin.list_keys()?;
/// println!("signer boot {} node {}", keys.boot, keys.node);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct AdminClient {
    socket: PathBuf,
    timeout: Duration,
}

impl AdminClient {
    /// A client of the socket at `socket`, with [`DEFAULT_TIMEOUT`].
    pub fn new(socket: impl AsRef<Path>) -> Self {
        Self {
            socket: socket.as_ref().to_path_buf(),
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Replaces the per-call timeout.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn call<B: Serialize, T: DeserializeOwned>(
        &self,
        method: &str,
        target: &str,
        body: Option<&B>,
    ) -> Result<T, ClientError> {
        call(&self.socket, self.timeout, method, target, body)
    }

    /// `POST /v1/keys`: makes a key for an installation, disabled at
    /// revision 1. Repeating it for the same installation and attributes
    /// returns the same key.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] with `bad_request`, `installation_conflict`
    /// or `too_many_keys`; [`ClientError::Io`] and [`ClientError::Protocol`].
    pub fn create_key(&self, request: &CreateKeyRequest) -> Result<CreateKeyResponse, ClientError> {
        self.call("POST", "/v1/keys", Some(request))
    }

    fn change(
        &self,
        pk: &DidNostr,
        action: &str,
        rev: u64,
    ) -> Result<KeyStateResponse, ClientError> {
        self.call(
            "POST",
            &format!("/v1/keys/{}/{action}", pk.to_hex()),
            Some(&RevisionRequest { rev }),
        )
    }

    /// `POST /v1/keys/{pk}/enable` at key revision `rev`. Answers after the
    /// state is synced.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] with `unknown_key` or `stale_revision`
    /// (whose `current` carries the key's revision and state).
    pub fn enable(&self, pk: &DidNostr, rev: u64) -> Result<KeyStateResponse, ClientError> {
        self.change(pk, "enable", rev)
    }

    /// `POST /v1/keys/{pk}/disable` at key revision `rev`. Answers after the
    /// state is synced and every window of the key is closed.
    ///
    /// # Errors
    ///
    /// As for [`enable`](Self::enable).
    pub fn disable(&self, pk: &DidNostr, rev: u64) -> Result<KeyStateResponse, ClientError> {
        self.change(pk, "disable", rev)
    }

    /// `POST /v1/keys/{pk}/destroy` at key revision `rev`. Answers after the
    /// record is unlinked and the directory synced; a key the signer does
    /// not hold answers `destroyed`.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] with `stale_revision`.
    pub fn destroy(&self, pk: &DidNostr, rev: u64) -> Result<KeyStateResponse, ClientError> {
        self.change(pk, "destroy", rev)
    }

    /// `POST /v1/keys/{pk}/window`: opens the window for `lease` until
    /// `until` (Unix seconds by the signer's clock). Returns the boot
    /// identifier, which the caller compares with the one it last saw.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] with `unknown_key`, `key_not_enabled`,
    /// `bad_window` or `too_many_windows`.
    pub fn open_window(
        &self,
        pk: &DidNostr,
        lease: LeaseId,
        until: u64,
    ) -> Result<BootId, ClientError> {
        let answer: BootResponse = self.call(
            "POST",
            &format!("/v1/keys/{}/window", pk.to_hex()),
            Some(&OpenWindowRequest { lease, until }),
        )?;
        Ok(answer.boot)
    }

    /// `DELETE /v1/keys/{pk}/window/{lease}`: closes one window.
    ///
    /// # Errors
    ///
    /// [`ClientError::Io`] and [`ClientError::Protocol`].
    pub fn close_window(&self, pk: &DidNostr, lease: LeaseId) -> Result<BootId, ClientError> {
        let answer: BootResponse = self.call::<(), _>(
            "DELETE",
            &format!("/v1/keys/{}/window/{lease}", pk.to_hex()),
            None,
        )?;
        Ok(answer.boot)
    }

    /// `GET /v1/keys`: every application key, the damaged entries, the node
    /// key and the boot identifier. Readiness uses this route.
    ///
    /// # Errors
    ///
    /// [`ClientError::Io`] and [`ClientError::Protocol`].
    pub fn list_keys(&self) -> Result<KeyListResponse, ClientError> {
        self.call::<(), _>("GET", "/v1/keys", None)
    }

    /// `POST /v1/secrets`: gives the signer the member's signed request to
    /// set a secret, for it to verify and store.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] with `unknown_key`, `secret_invalid`,
    /// `secret_stale` or `secrets_unavailable`.
    pub fn set_secret(&self, request: &SetSecretWire) -> Result<SetSecretAnswer, ClientError> {
        self.call("POST", "/v1/secrets", Some(request))
    }

    /// `GET /v1/secrets`: every record, as names and request identities.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] with `secrets_unavailable`.
    pub fn list_secrets(&self) -> Result<SecretListResponse, ClientError> {
        self.call::<(), _>("GET", "/v1/secrets", None)
    }

    /// `DELETE /v1/secrets/{pk}/{name}`: removes one record.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] with `secret_invalid` or
    /// `secrets_unavailable`.
    pub fn delete_secret(
        &self,
        pk: &DidNostr,
        name: &str,
    ) -> Result<DeleteSecretAnswer, ClientError> {
        self.call::<(), _>(
            "DELETE",
            &format!("/v1/secrets/{}/{name}", pk.to_hex()),
            None,
        )
    }

    /// `POST /v1/node/sign`: a node signature for one purpose.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] with `bad_request`, `content_schema` or
    /// `bad_challenge`.
    pub fn sign_node(&self, request: &NodeSignRequest) -> Result<SignedEvent, ClientError> {
        self.call("POST", "/v1/node/sign", Some(request))
    }

    /// `POST /v1/federation/wrap`: seals and gift-wraps a federation rumor for
    /// a remote peer node.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] with `bad_request` or `internal`.
    pub fn wrap_federation(
        &self,
        request: &FederationWrapRequest,
    ) -> Result<FederationWrapResponse, ClientError> {
        self.call("POST", "/v1/federation/wrap", Some(request))
    }

    /// `POST /v1/federation/unwrap`: decrypts and verifies an inbound NIP-59
    /// gift-wrap addressed to this node.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] with `bad_request` when invalid or forged.
    pub fn unwrap_federation(
        &self,
        request: &FederationUnwrapRequest,
    ) -> Result<FederationUnwrapResponse, ClientError> {
        self.call("POST", "/v1/federation/unwrap", Some(request))
    }

    /// `POST /v1/challenge`: a restore proof by the node key or an
    /// application key, for `verify-restore`.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] with `unknown_key` or `bad_challenge`.
    pub fn challenge(
        &self,
        pk: ChallengeKey,
        challenge: &[u8],
    ) -> Result<SignedEvent, ClientError> {
        self.call(
            "POST",
            "/v1/challenge",
            Some(&ChallengeRequest {
                pk,
                challenge: hex::encode(challenge),
            }),
        )
    }

    /// `POST /v1/export`: the keystore encrypted to the signer's own
    /// recipients. Returns the answer with the ciphertext still in base64;
    /// [`decode_ciphertext`] decodes it.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] with `no_recipients`.
    pub fn export(&self) -> Result<ExportResponse, ClientError> {
        self.call("POST", "/v1/export", Some(&ExportRequest {}))
    }
}

/// Decodes the base64 ciphertext of an [`ExportResponse`].
///
/// # Errors
///
/// [`ClientError::Protocol`] when it is not standard padded base64.
pub fn decode_ciphertext(answer: &ExportResponse) -> Result<Vec<u8>, ClientError> {
    base64::engine::general_purpose::STANDARD
        .decode(&answer.ciphertext)
        .map_err(|_| ClientError::Protocol)
}

/// A client of `signer-app.sock`, for the pod proxy.
///
/// # Examples
///
/// ```no_run
/// use stratum_node_core::Sha256Digest;
/// use stratum_signer::client::AppClient;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # let pk = stratum_node_core::DidNostr::from_hex(&"79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// # let lease = "0123456789abcdef0123456789abcdef".parse()?;
/// let app = AppClient::new("/run/signer-app/signer-app.sock");
/// let body = b"{}";
/// let authorization = app.sign(
///     &pk,
///     lease,
///     "PUT",
///     "https://node.example/pods/79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798/reports/x.json",
///     Some(&Sha256Digest::of(body)),
/// )?;
/// assert!(authorization.starts_with("Nostr "));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct AppClient {
    socket: PathBuf,
    timeout: Duration,
}

impl AppClient {
    /// A client of the socket at `socket`, with [`DEFAULT_TIMEOUT`].
    pub fn new(socket: impl AsRef<Path>) -> Self {
        Self {
            socket: socket.as_ref().to_path_buf(),
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Replaces the per-call timeout.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// `POST /v1/nip98`: the `Authorization` header for one request signed
    /// as `pk` under `lease`. `payload` is the SHA-256 of the body, given
    /// exactly when the request has one (always for `PUT`).
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] with `key_disabled`, `no_window`,
    /// `outside_pod`, `payload_rule` or `bad_method`.
    pub fn sign(
        &self,
        pk: &DidNostr,
        lease: LeaseId,
        method: &str,
        url: &str,
        payload: Option<&stratum_node_core::Sha256Digest>,
    ) -> Result<String, ClientError> {
        let request = Nip98Request {
            pk: *pk,
            lease,
            method: method.to_owned(),
            url: url.to_owned(),
            payload_sha256: payload.map(stratum_node_core::Sha256Digest::to_hex),
        };
        let answer: Nip98Response = call(
            &self.socket,
            self.timeout,
            "POST",
            "/v1/nip98",
            Some(&request),
        )?;
        Ok(answer.authorization)
    }

    /// `POST /v1/secret`: the value of one secret, for one lease, once.
    /// The bytes are cleared when the returned buffer is dropped.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] with `secret_invalid`, `key_disabled`,
    /// `no_window`, `secret_released`, `no_secret` or `secrets_unavailable`;
    /// [`ClientError::Protocol`] when the answer is not base64.
    pub fn release_secret(
        &self,
        pk: &DidNostr,
        lease: LeaseId,
        name: &str,
    ) -> Result<zeroize::Zeroizing<Vec<u8>>, ClientError> {
        let request = ReleaseSecretRequest {
            pk: *pk,
            lease,
            name: name.to_owned(),
        };
        let answer: ReleaseSecretResponse = call(
            &self.socket,
            self.timeout,
            "POST",
            "/v1/secret",
            Some(&request),
        )?;
        base64::engine::general_purpose::STANDARD
            .decode(&answer.value)
            .map(zeroize::Zeroizing::new)
            .map_err(|_| ClientError::Protocol)
    }
}

/// Whether a key-state answer confirms `state` at exactly `rev`: the only
/// confirmation the contract counts.
pub fn confirms(answer: &KeyStateResponse, state: KeyState, rev: u64) -> bool {
    answer.state == state && answer.rev == rev
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    const BUSY: &[u8] = b"HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";

    /// The peer answers and closes before the request is written: the write
    /// meets a broken pipe, and the waiting answer is still the result.
    #[test]
    fn an_answer_written_before_the_request_survives_a_broken_pipe() {
        let (mut client, mut server) = UnixStream::pair().expect("pair");
        server.write_all(BUSY).expect("answer");
        drop(server);
        let deadline = Instant::now() + Duration::from_secs(2);
        let response = exchange(&mut client, deadline, "POST", "/v1/nip98", Some(b"{}"))
            .expect("the answer, not the write error");
        assert_eq!(response.status, 503);
        assert_eq!(response.body, b"{}");
    }

    /// A peer that closes with no answer still yields the write error.
    #[test]
    fn a_broken_pipe_with_no_answer_is_the_write_error() {
        let (mut client, server) = UnixStream::pair().expect("pair");
        drop(server);
        let deadline = Instant::now() + Duration::from_secs(2);
        let err = exchange(&mut client, deadline, "POST", "/v1/nip98", Some(b"{}"))
            .expect_err("no answer");
        assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe);
    }
}
