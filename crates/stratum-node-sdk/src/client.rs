//! The lease socket client and the retry table of "What a job sees".

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use stratum_work_wire::proxy::{JobResult, ResultAck, LEASE_RESULT_PATH, LEASE_SOCKET_NAME};

use crate::clock::{Clock, SystemClock};
use crate::env::JobEnvironment;
use crate::http::{self, Method, Request, Response};

/// The directory holding the lease socket inside a job container.
pub const DEFAULT_LEASE_DIR: &str = "/run/stratum";

/// The delays before the first, second, … retry; the last repeats.
pub const BACKOFF: [Duration; 5] = [
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(16),
    Duration::from_secs(30),
];

/// No retry starts later than this before the lease deadline.
pub const CUT_OFF: Duration = Duration::from_secs(60);

/// How long one exchange may take, connect to last byte, by default.
pub const DEFAULT_EXCHANGE_TIMEOUT: Duration = Duration::from_secs(120);

/// The `503` codes the job retries: pressure, a lease not yet started, an
/// outage, the pod server's replay cache.
pub const RETRIED_503_CODES: [&str; 6] = [
    "gate_unavailable",
    "busy",
    "lease_starting",
    "lease_expired",
    "pod_unavailable",
    "pod_auth_refused",
];

/// The lease socket's path in a lease directory.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use stratum_node_sdk::client::{socket_in, DEFAULT_LEASE_DIR};
///
/// assert_eq!(socket_in(Path::new(DEFAULT_LEASE_DIR)), Path::new("/run/stratum/pod.sock"));
/// ```
pub fn socket_in(lease_dir: &Path) -> PathBuf {
    lease_dir.join(LEASE_SOCKET_NAME)
}

/// What the job does with one answer, by the table of "What a job sees".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Verdict {
    /// Retry with a new request, after at least this long (`Retry-After`).
    Retry {
        /// The answer's `Retry-After`, if it gave one.
        retry_after: Option<Duration>,
    },
    /// End the job without a result: `401`, or a `403` with an error body
    /// (`lease_revoked`, `app_forbidden`, `outside_grant`, …).
    Refused,
    /// The pod server's empty `403`: the grant is missing or narrower than
    /// the manifest. Report `not_granted`.
    NotGranted,
    /// `507`: report `insufficient_storage` at once.
    InsufficientStorage,
    /// Anything else is the caller's to read: success, `404`, `405`, `412`,
    /// `413`, `400`, an unlisted `503`.
    Answer,
}

/// Classifies one answer to a request sent with `method`.
///
/// An answer to `HEAD` has no body, so its `error.code` cannot be read:
/// any `503` to a `HEAD` is retried (it changes nothing), and any `403` to
/// a `HEAD` ends the job without claiming `not_granted`.
///
/// # Examples
///
/// ```
/// use stratum_node_sdk::client::{classify, Verdict};
/// use stratum_node_sdk::http::{Method, Response};
///
/// let busy = Response::new(503, vec![], br#"{"error":{"code":"busy","message":"m"}}"#.to_vec());
/// assert_eq!(classify(Method::Get, &busy), Verdict::Retry { retry_after: None });
/// let revoked = Response::new(403, vec![], br#"{"error":{"code":"lease_revoked","message":"m"}}"#.to_vec());
/// assert_eq!(classify(Method::Get, &revoked), Verdict::Refused);
/// assert_eq!(classify(Method::Put, &Response::new(403, vec![], vec![])), Verdict::NotGranted);
/// assert_eq!(classify(Method::Head, &Response::new(403, vec![], vec![])), Verdict::Refused);
/// assert_eq!(classify(Method::Head, &Response::new(503, vec![], vec![])), Verdict::Retry { retry_after: None });
/// assert_eq!(classify(Method::Put, &Response::new(412, vec![], vec![])), Verdict::Answer);
/// ```
pub fn classify(method: Method, response: &Response) -> Verdict {
    let retry = Verdict::Retry {
        retry_after: response.retry_after(),
    };
    let head = method == Method::Head;
    match response.status() {
        502 | 504 | 429 => retry,
        503 if head => retry,
        503 => match response.error_code() {
            Some(code) if RETRIED_503_CODES.contains(&code.as_str()) => retry,
            _ => Verdict::Answer,
        },
        403 if !head && response.body().is_empty() => Verdict::NotGranted,
        401 | 403 => Verdict::Refused,
        507 => Verdict::InsufficientStorage,
        _ => Verdict::Answer,
    }
}

/// Why a request did not produce an answer for the caller.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum JobError {
    /// A refusal that ends the job at once, with no result.
    #[error("refused: {status} {}", code.as_deref().unwrap_or("(no code)"))]
    Refused {
        /// The status.
        status: u16,
        /// `error.code`, if the body had one.
        code: Option<String>,
    },
    /// The pod server's empty `403`.
    #[error("not granted: the pod server refused with an empty 403")]
    NotGranted,
    /// `507`.
    #[error("insufficient storage (507)")]
    InsufficientStorage,
    /// Every retry the cut-off allowed was used.
    #[error("gave up after {attempts} requests: {last}")]
    GaveUp {
        /// Requests sent.
        attempts: u32,
        /// The last answer or connection failure, without any body.
        last: String,
    },
    /// An answer the caller did not expect.
    #[error("unexpected answer: {status} {}", code.as_deref().unwrap_or("(no code)"))]
    Unexpected {
        /// The status.
        status: u16,
        /// `error.code`, if the body had one.
        code: Option<String>,
    },
    /// The request could not be built, or an answer did not parse.
    #[error("protocol: {0}")]
    Protocol(String),
}

impl JobError {
    /// The error for an answer the caller cannot use.
    pub fn unexpected(response: &Response) -> Self {
        Self::Unexpected {
            status: response.status(),
            code: response.error_code(),
        }
    }
}

/// A blocking client for the job's lease socket.
///
/// Every request presents the lease secret as `Authorization: Bearer`, on
/// its own connection. [`LeaseClient::send`] applies the retry table:
/// a retryable answer, or a connection that fails before an answer, is
/// retried with a **new** request after 2, 4, 8, 16, 30, 30 … s, or after
/// `Retry-After` if longer, and no retry starts later than 60 s before the
/// lease deadline. One request is one signature at the proxy, so a retry is
/// never the same request resent on a connection.
#[derive(Debug)]
pub struct LeaseClient {
    socket: PathBuf,
    env: JobEnvironment,
    clock: Arc<dyn Clock>,
    timeout: Duration,
    egress_socket: PathBuf,
}

impl LeaseClient {
    /// A client for the lease socket at `socket`, presenting `env`'s secret
    /// and measuring the cut-off against `env`'s deadline on the system
    /// clock.
    pub fn new(socket: impl Into<PathBuf>, env: JobEnvironment) -> Self {
        Self {
            socket: socket.into(),
            env,
            clock: Arc::new(SystemClock),
            timeout: DEFAULT_EXCHANGE_TIMEOUT,
            egress_socket: PathBuf::from(stratum_work_wire::egress::JOB_EGRESS_SOCKET_PATH),
        }
    }

    /// Replaces the path of the egress socket (tests); the job's is
    /// `/run/stratum-egress/egress.sock`.
    #[must_use]
    pub fn with_egress_socket(mut self, socket: impl Into<PathBuf>) -> Self {
        self.egress_socket = socket.into();
        self
    }

    /// Opens a tunnel to `host:port` through the lease's egress socket
    /// (Step 4f, slice 3), if the application has approved egress and the
    /// member consented to it. The tunnel is a plain byte stream: the job
    /// speaks TLS over it with its own trust roots.
    ///
    /// # Errors
    ///
    /// [`EgressError`](crate::egress::EgressError): the service's refusal
    /// carries its status and reason.
    pub fn egress_connect(
        &self,
        host: &str,
        port: u16,
    ) -> Result<std::os::unix::net::UnixStream, crate::egress::EgressError> {
        crate::egress::connect(&self.egress_socket, host, port, self.timeout)
    }

    /// Replaces the clock (tests).
    #[must_use]
    pub fn with_clock(mut self, clock: impl Clock + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    /// Replaces the timeout of one exchange.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The job's environment.
    pub fn environment(&self) -> &JobEnvironment {
        &self.env
    }

    /// The socket path.
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// The clock.
    pub fn clock(&self) -> &dyn Clock {
        self.clock.as_ref()
    }

    /// Sends `request` once, with no retry, and returns whatever came back.
    ///
    /// # Errors
    ///
    /// The connection or protocol failure.
    pub fn send_once(&self, request: &Request) -> io::Result<Response> {
        http::exchange(&self.socket, self.env.secret(), request, self.timeout)
    }

    /// Sends `request` under the retry table.
    ///
    /// # Errors
    ///
    /// [`JobError::Refused`], [`JobError::NotGranted`] and
    /// [`JobError::InsufficientStorage`] at once; [`JobError::GaveUp`] when
    /// the next retry would start later than 60 s before the deadline.
    pub fn send(&self, request: &Request) -> Result<Response, JobError> {
        let cut_off = Duration::from_secs(self.env.deadline().as_secs()).saturating_sub(CUT_OFF);
        let mut retries = 0usize;
        let mut attempts = 0u32;
        loop {
            attempts = attempts.saturating_add(1);
            let (retry_after, last) = match self.send_once(request) {
                Ok(response) => match classify(request.method(), &response) {
                    Verdict::Answer => return Ok(response),
                    Verdict::Refused => {
                        return Err(JobError::Refused {
                            status: response.status(),
                            code: response.error_code(),
                        })
                    }
                    Verdict::NotGranted => return Err(JobError::NotGranted),
                    Verdict::InsufficientStorage => return Err(JobError::InsufficientStorage),
                    Verdict::Retry { retry_after } => (
                        retry_after,
                        format!(
                            "{} {}",
                            response.status(),
                            response.error_code().unwrap_or_default()
                        ),
                    ),
                },
                // No answer: the proxy restarting, or an exchange cut short.
                // After a partial exchange the outcome is unknown, as after
                // 502 or 504, and the retry is the same conditional request.
                Err(err) => (None, format!("connection: {}", err.kind())),
            };
            let table = BACKOFF[retries.min(BACKOFF.len() - 1)];
            let delay = retry_after.map_or(table, |after| after.max(table));
            if self.clock.now().saturating_add(delay) > cut_off {
                return Err(JobError::GaveUp { attempts, last });
            }
            self.clock.sleep(delay);
            retries += 1;
        }
    }

    /// Asks for the secret `name` on `GET /_lease/v1/secrets/<name>`
    /// (Step 4f, slice 2), under the retry table, and returns its value in
    /// a buffer that is cleared when dropped.
    ///
    /// The value is given once per lease and name: asking again is refused
    /// with 409 `secret_released`, so a job that needs it twice keeps it.
    /// 503 `secret_unavailable` means the node recorded the release but the
    /// signer did not give the value (it was restarting): it is not
    /// retried, because the lease would be told it has the secret; end the
    /// attempt, and the next lease is given the value.
    /// It is the job's own memory from here on: write it nowhere, put it in
    /// no result and no log.
    ///
    /// # Errors
    ///
    /// As [`LeaseClient::send`], and [`JobError::Unexpected`] for any answer
    /// but 200: 404 for a name the manifest does not declare or no value
    /// set, 409 for a secret already given to this lease.
    pub fn secret(&self, name: &str) -> Result<zeroize::Zeroizing<Vec<u8>>, JobError> {
        let request = Request::new(
            Method::Get,
            &format!("{}{name}", stratum_work_wire::proxy::LEASE_SECRETS_PREFIX),
        )
        .map_err(|err| JobError::Protocol(err.to_string()))?;
        let response = self.send(&request)?;
        if response.status() != 200 {
            return Err(JobError::unexpected(&response));
        }
        Ok(zeroize::Zeroizing::new(response.into_body()))
    }

    /// Reports the attempt's result on `POST /_lease/v1/result`, under the
    /// retry table. The controller's answer for an identical resubmission is
    /// the stored acknowledgement, so a retry after a lost answer is safe.
    ///
    /// # Errors
    ///
    /// As [`LeaseClient::send`], and [`JobError::Unexpected`] for any answer
    /// but 200 with an acknowledgement (409 for a lease that is not current).
    pub fn report(&self, result: &JobResult) -> Result<ResultAck, JobError> {
        let body = serde_json::to_vec(result).map_err(|err| JobError::Protocol(err.to_string()))?;
        let request = Request::new(Method::Post, LEASE_RESULT_PATH)
            .map_err(|err| JobError::Protocol(err.to_string()))?
            .json(body);
        let response = self.send(&request)?;
        if response.status() != 200 {
            return Err(JobError::unexpected(&response));
        }
        serde_json::from_slice(response.body()).map_err(|err| JobError::Protocol(err.to_string()))
    }
}

impl LeaseClient {
    /// Report readiness, return the preceding answer if any and ask for work.
    /// Poll about once a second when idle. A delivery is never automatically
    /// replayed. Keep durable effects idempotent and store state in the pod.
    ///
    /// # Errors
    /// A refused or expired lease, failed exchange or malformed reply.
    pub fn exchange(
        &self,
        reply: Option<stratum_work_wire::proxy::ToolReply>,
    ) -> Result<Option<stratum_work_wire::proxy::Invocation>, JobError> {
        use stratum_work_wire::proxy::{Exchange, LEASE_EXCHANGE_PATH, MAX_EXCHANGE_BYTES};
        let idle = reply.is_none();
        let body = serde_json::to_vec(&Exchange { reply })
            .map_err(|e| JobError::Protocol(e.to_string()))?;
        if body.len() > MAX_EXCHANGE_BYTES {
            return Err(JobError::Protocol("oversized sidecar frame".into()));
        }
        let request = Request::new(Method::Post, LEASE_EXCHANGE_PATH)
            .map_err(|e| JobError::Protocol(e.to_string()))?
            .json(body);
        let response = if idle {
            self.send(&request)?
        } else {
            self.send_once(&request)
                .map_err(|e| JobError::Protocol(e.to_string()))?
        };
        if response.status() != 200 {
            return Err(JobError::unexpected(&response));
        }
        serde_json::from_slice(response.body()).map_err(|e| JobError::Protocol(e.to_string()))
    }
}
