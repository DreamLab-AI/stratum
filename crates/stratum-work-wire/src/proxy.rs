//! `proxy.sock` and the lease socket's result route: the lease view, the
//! result report and its idempotency key.
//!
//! | Route | Request | Answer |
//! |---|---|---|
//! | `GET /internal/v1/leases?proxy=<boot>&epoch=<e>&after=<rev>&wait=<s>&pod_auth_refused=<n>` | [`LeaseViewQuery`] | [`LeaseView`], answered as `gate.sock` answers the gate |
//! | `POST /internal/v1/results` | [`ResultReport`] | [`ResultAck`]; 409 for a different body on a lease with a recorded result, or any result for a lease that is not current and has none |
//! | lease socket `POST /_lease/v1/result` | [`JobResult`] | the controller's answer, relayed |
//!
//! Types only: the `proxy.sock` client lives in `stratum-pod-proxy`, its
//! only caller, so this crate links neither tokio nor the gate.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use stratum_node_core::{
    ContainerGrant, DidNostr, InstallationId, JobId, JobOutcome, JobState, Sha256Digest, UnixTime,
};

use crate::ids::{hex_pk, BootId, Epoch};
use crate::lease::LeaseId;

/// The proxy socket's path inside the controller and proxy containers.
pub const PROXY_SOCKET_PATH: &str = "/run/proxy/proxy.sock";
/// The lease-view route.
pub const LEASES_PATH: &str = "/internal/v1/leases";
/// The results route on `proxy.sock`.
pub const RESULTS_PATH: &str = "/internal/v1/results";
/// The result route on a lease socket.
pub const LEASE_RESULT_PATH: &str = "/_lease/v1/result";

/// The path on `proxy.sock` at which the proxy asks the controller to
/// allow a secret to be released to a lease (Step 4f, slice 2).
pub const SECRET_RELEASE_PATH: &str = "/internal/v1/secrets/release";

/// The prefix of the lease-socket route a job reads a secret from:
/// `GET /_lease/v1/secrets/<name>`.
pub const LEASE_SECRETS_PREFIX: &str = "/_lease/v1/secrets/";
/// A lease socket's file name inside `<lease dir>/<lease>/`.
pub const LEASE_SOCKET_NAME: &str = "pod.sock";
/// The lease socket's path inside a job container.
pub const JOB_LEASE_SOCKET_PATH: &str = "/run/stratum/pod.sock";
/// How long one lease-view answer is good for, from the sending of the
/// poll: 300 s, as the gate's directory.
pub const LEASE_SECS: u64 = 300;
/// The longest wait a poll may ask for; the controller clamps a longer one.
pub const MAX_WAIT_SECS: u64 = 30;
/// The fallback after the last answer: the 300 s lease plus 10 s for the
/// two clocks' rates. After it the proxy refuses every lease request with
/// 503 `lease_expired`, and the controller counts revocations enforced.
pub const FALLBACK_SECS: u64 = 310;
/// How long an ended lease stays in the view for its result route.
pub const ENDED_RETENTION_SECS: u64 = 300;
/// The largest result body on a lease socket, in bytes.
pub const MAX_RESULT_BYTES: usize = 64 * 1024;

/// The revision a proxy has applied, sent with every poll after its
/// first answer in an epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AppliedRevision {
    /// The controller epoch the revision belongs to.
    pub epoch: Epoch,
    /// The revision.
    pub rev: u64,
}

/// The query of `GET /internal/v1/leases`.
///
/// `epoch` and `after` are given together or not at all. A poll in the
/// current epoch whose `after` is at or above the revision that first
/// listed a lease means the proxy holds that lease: it creates the lease
/// socket before it sends that poll. `pod_auth_refused` is the proxy's
/// cumulative count of pod-server 401s it relayed as 503, for `/readyz`.
///
/// # Examples
///
/// ```
/// use stratum_work_wire::{BootId, Epoch};
/// use stratum_work_wire::proxy::{AppliedRevision, LeaseViewQuery};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let query = LeaseViewQuery {
///     proxy: BootId::from_bytes([1; 16]),
///     applied: Some(AppliedRevision { epoch: Epoch::from_bytes([2; 16]), rev: 7 }),
///     wait: 30,
///     pod_auth_refused: 3,
/// };
/// let text = query.to_query();
/// assert_eq!(
///     text,
///     format!("proxy={}&epoch={}&after=7&wait=30&pod_auth_refused=3", "01".repeat(16), "02".repeat(16)),
/// );
/// assert_eq!(LeaseViewQuery::parse(&text)?, query);
/// assert!(LeaseViewQuery::parse("proxy=x").is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LeaseViewQuery {
    /// The proxy's boot identifier.
    pub proxy: BootId,
    /// The revision it has applied, if any in this epoch.
    pub applied: Option<AppliedRevision>,
    /// Seconds to park the poll when nothing is newer; at most
    /// [`MAX_WAIT_SECS`] is honoured.
    pub wait: u64,
    /// The cumulative count of `pod_auth_refused` answers.
    pub pod_auth_refused: u64,
}

impl LeaseViewQuery {
    /// Returns the query string, without the `?`.
    pub fn to_query(&self) -> String {
        let applied = self
            .applied
            .map(|a| format!("&epoch={}&after={}", a.epoch, a.rev))
            .unwrap_or_default();
        format!(
            "proxy={}{applied}&wait={}&pod_auth_refused={}",
            self.proxy, self.wait, self.pod_auth_refused
        )
    }

    /// Parses a query string (without the `?`). `wait` and
    /// `pod_auth_refused` default to 0; `wait` is clamped to
    /// [`MAX_WAIT_SECS`].
    ///
    /// # Errors
    ///
    /// [`QueryError`] for an unknown or repeated parameter, a parameter
    /// without a value, a malformed identifier or number, or `epoch` without
    /// `after` (or the reverse).
    pub fn parse(raw: &str) -> Result<Self, QueryError> {
        let mut proxy = None;
        let mut epoch = None;
        let mut after = None;
        let mut wait = None;
        let mut refused = None;
        for pair in raw.split('&').filter(|p| !p.is_empty()) {
            let (key, value) = pair.split_once('=').ok_or(QueryError)?;
            let slot = match key {
                "proxy" => &mut proxy,
                "epoch" => &mut epoch,
                "after" => &mut after,
                "wait" => &mut wait,
                "pod_auth_refused" => &mut refused,
                _ => return Err(QueryError),
            };
            if slot.replace(value).is_some() {
                return Err(QueryError);
            }
        }
        let proxy = proxy.ok_or(QueryError)?.parse().map_err(|_| QueryError)?;
        let applied = match (epoch, after) {
            (Some(epoch), Some(after)) => Some(AppliedRevision {
                epoch: epoch.parse().map_err(|_| QueryError)?,
                rev: number(after)?,
            }),
            (None, None) => None,
            _ => return Err(QueryError),
        };
        Ok(Self {
            proxy,
            applied,
            wait: wait
                .map(number)
                .transpose()?
                .unwrap_or(0)
                .min(MAX_WAIT_SECS),
            pod_auth_refused: refused.map(number).transpose()?.unwrap_or(0),
        })
    }
}

/// A decimal number of at most 20 digits.
fn number(text: &str) -> Result<u64, QueryError> {
    if text.is_empty() || text.len() > 20 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(QueryError);
    }
    text.parse().map_err(|_| QueryError)
}

/// A lease-view query string is malformed. The controller answers 400
/// `bad_request`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[error("lease view query is malformed")]
pub struct QueryError;

/// A lease's state in the view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum ViewLeaseState {
    /// Claimed: the proxy makes the lease socket and answers pod routes 503
    /// `lease_starting`.
    Claimed,
    /// Started: pod routes are served.
    Started,
    /// Ended within the last 300 s: only the result route is served, with
    /// no signing and no pod access; pod routes answer 403
    /// `lease_revoked`.
    Ended,
}

/// One lease in the view.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ViewLease {
    /// The lease.
    pub lease: LeaseId,
    /// Its state.
    pub state: ViewLeaseState,
    /// The SHA-256 of the lease secret's 32 bytes; compare a presented
    /// secret with `LeaseSecret::verify_presented`.
    pub secret_sha256: Sha256Digest,
    /// The installation.
    pub installation: InstallationId,
    /// The installation's application key, as 64 hex digits.
    #[serde(with = "hex_pk")]
    pub app_pk: DidNostr,
    /// The owner, as 64 hex digits.
    #[serde(with = "hex_pk")]
    pub owner: DidNostr,
    /// The owner's generation.
    pub generation: u64,
    /// The lease's deadline, Unix seconds; the proxy refuses after it.
    pub deadline: UnixTime,
    /// The largest body the job may send: already the smaller of the
    /// manifest's `max_body_bytes` and `limits.max_pod_body_bytes`.
    pub max_body_bytes: u64,
    /// The manifest's containers: the grant the proxy checks.
    pub containers: Vec<ContainerGrant>,
    /// The names of the secrets the manifest declares: the only ones the
    /// proxy will ask the controller to release to this lease. Absent when
    /// the manifest declares none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<String>,
}

/// The body of `POST /internal/v1/secrets/release` on `proxy.sock`: the
/// proxy asks the controller to allow one secret to be released to one
/// lease. The controller re-checks the lease, writes `secret.released`
/// before it answers 200, and the proxy then asks the signer.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretReleaseRequest {
    /// The lease the job holds.
    pub lease: LeaseId,
    /// The secret's name.
    pub name: String,
}

/// The answer to `GET /internal/v1/leases`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LeaseView {
    /// The controller's epoch.
    pub epoch: Epoch,
    /// The view's revision within the epoch.
    pub rev: u64,
    /// How long the answer is good for: [`LEASE_SECS`].
    pub lease_secs: u64,
    /// The node's public origin; the proxy signs `<origin><path>`.
    pub canonical_origin: String,
    /// The current leases, and those ended within the last 300 s.
    pub leases: Vec<ViewLease>,
}

/// What a job's attempt came to, as it reports it.
///
/// # Examples
///
/// ```
/// use stratum_node_core::JobOutcome;
/// use stratum_work_wire::proxy::Outcome;
///
/// assert_eq!(JobOutcome::from(Outcome::NotGranted), JobOutcome::NotGranted);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Outcome {
    /// The job created the period's result.
    Created,
    /// The result existed and names this installation and period.
    Existing,
    /// A resource at the result path does not match.
    Conflict,
    /// The pod refused the write with 507: the job is `failed` at once.
    InsufficientStorage,
    /// The pod server refused with an empty 403.
    NotGranted,
}

impl From<Outcome> for JobOutcome {
    fn from(outcome: Outcome) -> Self {
        match outcome {
            Outcome::Created => Self::Created,
            Outcome::Existing => Self::Existing,
            Outcome::Conflict => Self::Conflict,
            Outcome::InsufficientStorage => Self::InsufficientStorage,
            Outcome::NotGranted => Self::NotGranted,
        }
    }
}

/// The body of `POST /internal/v1/results`.
///
/// The members are declared in alphabetical order, absent values are
/// written as `null`, and unknown members are refused, so serialising the
/// struct is the canonical body ([`canonical_body_sha256`]).
///
/// # Examples
///
/// ```
/// use stratum_work_wire::lease::LeaseId;
/// use stratum_work_wire::proxy::{Outcome, ResultReport};
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let report = ResultReport {
///     length: None,
///     lease: LeaseId::from_bytes([1; 16]),
///     outcome: Outcome::NotGranted,
///     resource: None,
///     sha256: None,
/// };
/// assert_eq!(
///     serde_json::to_string(&report)?,
///     format!(r#"{{"length":null,"lease":"{}","outcome":"not_granted","resource":null,"sha256":null}}"#, "01".repeat(16)),
/// );
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResultReport {
    /// The result resource's length, in bytes.
    pub length: Option<u64>,
    /// The lease, taken by the proxy from the socket the result arrived on.
    pub lease: LeaseId,
    /// The outcome.
    pub outcome: Outcome,
    /// The result resource's pod path.
    pub resource: Option<String>,
    /// The result resource's SHA-256.
    pub sha256: Option<Sha256Digest>,
}

/// The body of `POST /_lease/v1/result` on a lease socket: the report
/// without the lease, which the socket names.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobResult {
    /// The result resource's length, in bytes.
    pub length: Option<u64>,
    /// The outcome.
    pub outcome: Outcome,
    /// The result resource's pod path.
    pub resource: Option<String>,
    /// The result resource's SHA-256.
    pub sha256: Option<Sha256Digest>,
}

impl JobResult {
    /// The report the proxy forwards for this result on `lease`'s socket.
    pub fn for_lease(self, lease: LeaseId) -> ResultReport {
        ResultReport {
            length: self.length,
            lease,
            outcome: self.outcome,
            resource: self.resource,
            sha256: self.sha256,
        }
    }
}

/// The answer to `POST /internal/v1/results`, stored and returned again for
/// an identical resubmission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ResultAck {
    /// The job.
    pub job: JobId,
    /// Its state after the result.
    pub state: JobState,
}

/// Returns the idempotency key of a result: the SHA-256 of the report
/// serialised compactly with its members in alphabetical order and absent
/// values as `null`.
///
/// The controller and the proxy both compute it from the parsed report, so
/// whitespace and member order in the job's bytes do not matter.
///
/// # Panics
///
/// Never: a report always serialises.
///
/// # Examples
///
/// ```
/// use stratum_work_wire::proxy::{canonical_body_sha256, ResultReport};
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let lease = "01".repeat(16);
/// let a: ResultReport = serde_json::from_str(&format!(
///     r#"{{"lease":"{lease}","outcome":"created","resource":"/pods/x/r.json","sha256":null,"length":5}}"#
/// ))?;
/// let b: ResultReport = serde_json::from_str(&format!(
///     r#"{{ "length": 5, "sha256": null, "resource": "/pods/x/r.json", "outcome": "created", "lease": "{lease}" }}"#
/// ))?;
/// assert_eq!(canonical_body_sha256(&a), canonical_body_sha256(&b));
/// # Ok(())
/// # }
/// ```
pub fn canonical_body_sha256(report: &ResultReport) -> Sha256Digest {
    let bytes = serde_json::to_vec(report).expect("a result report always serialises");
    Sha256Digest::from_bytes(Sha256::digest(&bytes).into())
}

/// A sidecar polls this route through its existing authenticated socket.
pub const LEASE_EXCHANGE_PATH: &str = "/_lease/v1/exchange";
/// Private pod-proxy to controller route.
pub const EXCHANGE_PATH: &str = "/internal/v1/exchange";
/// Maximum JSON frame in either direction, excluding the internal lease ID.
pub const MAX_EXCHANGE_BYTES: usize = 32 * 1024;

/// An invocation reserved by the member. Only one may be outstanding per lease.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invocation {
    /// Fresh dispatch identifier, scoped to this lease.
    pub id: String,
    /// One name in the approved manifest.
    pub tool: String,
    /// Object supplied by the installation owner.
    pub arguments: serde_json::Value,
}

/// An answer to a previously delivered invocation.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolReply {
    /// Dispatch identifier from this lease.
    pub id: String,
    /// Successful value or an application-level error.
    pub output: serde_json::Value,
    /// Whether this answer represents an application error.
    pub failed: bool,
}

/// A heartbeat, optionally completing an invocation. The controller
/// derives the lease from the authenticated proxy, never the caller.
#[derive(Default, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exchange {
    /// A reply, or none when idle.
    pub reply: Option<ToolReply>,
}

/// Internal message. Only the proxy supplies the lease identifier.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerExchange {
    /// The lease of the accepting socket.
    pub lease: LeaseId,
    /// Bounded job-supplied body.
    pub exchange: Exchange,
}

impl std::fmt::Debug for Invocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Invocation").finish_non_exhaustive()
    }
}
impl std::fmt::Debug for ToolReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolReply").finish_non_exhaustive()
    }
}
