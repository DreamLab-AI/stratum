//! The report application (contract, "The report application").

use std::io::Write;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use stratum_node_sdk::client::{JobError, LeaseClient, CUT_OFF};
use stratum_node_sdk::http::{Method, Request};
use stratum_node_sdk::stratum_node_core::{InstallationId, Sha256Digest, UnixTime};
use stratum_node_sdk::stratum_work_wire::proxy::{JobResult, Outcome, ResultAck};

/// The container the report reads the listing of.
pub const INPUT_CONTAINER: &str = "reports-input/";
/// The container the report writes into.
pub const OUTPUT_CONTAINER: &str = "reports/";
/// The file in [`INPUT_CONTAINER`] whose presence makes the report pause
/// between its read and its write.
pub const PAUSE_FILE: &str = "stratum-report.pause";
/// The file in [`INPUT_CONTAINER`] whose presence makes the report pause
/// after its write and before it reports the result, so a crash can land
/// between the two (E3b.18, "after the result write").
pub const PAUSE_BEFORE_RESULT_FILE: &str = "stratum-report.pause-result";
/// How often a paused report checks whether the pause file is still there.
pub const PAUSE_POLL: Duration = Duration::from_secs(1);

/// The body of `reports/<installation>-<period>.json`.
///
/// # Examples
///
/// ```
/// use stratum_node_sdk::stratum_node_core::{InstallationId, Sha256Digest};
/// use stratum_report::report::ReportBody;
///
/// let body = ReportBody {
///     installation: InstallationId::from_bytes([1; 16]),
///     period: 3,
///     period_start: None,
///     period_end: None,
///     listing_sha256: Sha256Digest::of(b""),
///     listing_length: 0,
/// };
/// let json = String::from_utf8(body.to_json()).unwrap();
/// assert!(json.starts_with(r#"{"installation":"01010101"#));
/// assert!(json.contains(r#""period_start":null"#));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportBody {
    /// The installation.
    pub installation: InstallationId,
    /// The period number.
    pub period: u64,
    /// The period's start, or `null` for a manual-only installation.
    pub period_start: Option<UnixTime>,
    /// The period's end, or `null` for a manual-only installation.
    pub period_end: Option<UnixTime>,
    /// The SHA-256 of the listing of `reports-input/` as read.
    pub listing_sha256: Sha256Digest,
    /// The listing's length in bytes.
    pub listing_length: u64,
}

impl ReportBody {
    /// The body's bytes: compact JSON, members in declaration order.
    ///
    /// # Panics
    ///
    /// Never: the body always serialises.
    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("a report body always serialises")
    }
}

/// How a run ended.
#[derive(Debug)]
#[non_exhaustive]
pub enum Finished {
    /// The result was reported and acknowledged.
    Reported {
        /// What was reported.
        result: JobResult,
        /// The controller's acknowledgement.
        ack: ResultAck,
    },
    /// The job ended without a result: a refusal, an exhausted retry
    /// window, or an answer the report cannot use.
    Failed(JobError),
}

impl Finished {
    /// The process exit code: 0 for `created`, `existing` or `conflict`;
    /// 3 for a reported `insufficient_storage` or `not_granted`; 2 for a
    /// refusal; 1 for anything else.
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Reported { result, .. } => match result.outcome {
                Outcome::Created | Outcome::Existing | Outcome::Conflict => 0,
                _ => 3,
            },
            Self::Failed(JobError::Refused { .. }) => 2,
            Self::Failed(_) => 1,
        }
    }

    /// One JSON line describing the run, for the job's standard output.
    pub fn to_line(&self) -> String {
        match self {
            Self::Reported { result, ack } => serde_json::json!({
                "outcome": result.outcome,
                "resource": result.resource,
                "sha256": result.sha256,
                "length": result.length,
                "job": ack.job,
                "state": ack.state,
            })
            .to_string(),
            Self::Failed(err) => serde_json::json!({ "error": err.to_string() }).to_string(),
        }
    }
}

/// What the write found.
enum Written {
    Done(JobResult),
    /// The resource existed at the `PUT` and was gone at the `GET`.
    Vanished,
}

/// Runs the report once: read, pause while [`PAUSE_FILE`] exists, write
/// with `If-None-Match: *`, follow the idempotency path on 412, pause while
/// [`PAUSE_BEFORE_RESULT_FILE`] exists, report. Progress lines (each pause)
/// go to `progress`.
pub fn run(client: &LeaseClient, progress: &mut dyn Write) -> Finished {
    let result = attempt(client, progress).and_then(|result| {
        pause_while_flagged(client, progress, PAUSE_BEFORE_RESULT_FILE)?;
        Ok(result)
    });
    match result {
        Ok(result) => match client.report(&result) {
            Ok(ack) => Finished::Reported { result, ack },
            Err(err) => Finished::Failed(err),
        },
        Err(err) => Finished::Failed(err),
    }
}

/// Everything up to the result; maps the two reportable refusals to their
/// results.
fn attempt(client: &LeaseClient, progress: &mut dyn Write) -> Result<JobResult, JobError> {
    let bare = |outcome| JobResult {
        length: None,
        outcome,
        resource: None,
        sha256: None,
    };
    match read_and_write(client, progress) {
        Ok(result) => Ok(result),
        Err(JobError::NotGranted) => Ok(bare(Outcome::NotGranted)),
        Err(JobError::InsufficientStorage) => Ok(bare(Outcome::InsufficientStorage)),
        Err(err) => Err(err),
    }
}

fn request(method: Method, target: &str) -> Result<Request, JobError> {
    Request::new(method, target).map_err(|err| JobError::Protocol(err.to_string()))
}

fn read_and_write(client: &LeaseClient, progress: &mut dyn Write) -> Result<JobResult, JobError> {
    let env = client.environment();
    let pod = env.pod().as_str();
    let listing = client.send(&request(Method::Get, &format!("{pod}{INPUT_CONTAINER}"))?)?;
    if listing.status() != 200 {
        return Err(JobError::unexpected(&listing));
    }
    let listing = listing.into_body();

    pause_while_flagged(client, progress, PAUSE_FILE)?;

    let bounds = env.period_bounds();
    let body = ReportBody {
        installation: env.installation(),
        period: env.period(),
        period_start: bounds.map(|b| b.start),
        period_end: bounds.map(|b| b.end),
        listing_sha256: Sha256Digest::of(&listing),
        listing_length: u64::try_from(listing.len()).unwrap_or(u64::MAX),
    }
    .to_json();
    let resource = format!(
        "{pod}{OUTPUT_CONTAINER}{}-{}.json",
        env.installation(),
        env.period()
    );
    // A resource that vanishes between the 412 and the read is written
    // again; twice in a row ends the attempt.
    for _ in 0..2 {
        if let Written::Done(result) = write_once(client, &resource, &body)? {
            return Ok(result);
        }
    }
    Err(JobError::Protocol(
        "the result resource kept vanishing after 412".to_owned(),
    ))
}

fn write_once(client: &LeaseClient, resource: &str, body: &[u8]) -> Result<Written, JobError> {
    let env = client.environment();
    let put = request(Method::Put, resource)?
        .if_none_match_any()
        .json(body.to_vec());
    let answer = client.send(&put)?;
    match answer.status() {
        200 | 201 | 204 => Ok(Written::Done(result(Outcome::Created, resource, body))),
        412 => {
            let existing = client.send(&request(Method::Get, resource)?)?;
            match existing.status() {
                200 => {
                    let bytes = existing.body();
                    let matches =
                        serde_json::from_slice::<serde_json::Value>(bytes).is_ok_and(|value| {
                            value.get("installation").and_then(|v| v.as_str())
                                == Some(env.installation().to_string().as_str())
                                && value.get("period").and_then(serde_json::Value::as_u64)
                                    == Some(env.period())
                        });
                    let outcome = if matches {
                        Outcome::Existing
                    } else {
                        Outcome::Conflict
                    };
                    Ok(Written::Done(result(outcome, resource, bytes)))
                }
                404 => Ok(Written::Vanished),
                _ => Err(JobError::unexpected(&existing)),
            }
        }
        _ => Err(JobError::unexpected(&answer)),
    }
}

fn result(outcome: Outcome, resource: &str, bytes: &[u8]) -> JobResult {
    JobResult {
        length: Some(u64::try_from(bytes.len()).unwrap_or(u64::MAX)),
        outcome,
        resource: Some(resource.to_owned()),
        sha256: Some(Sha256Digest::of(bytes)),
    }
}

/// Waits while `reports-input/<file>` exists, checking every second with
/// `HEAD`, and stops waiting at the retry cut-off (60 s before the
/// deadline) so what follows still has its chance. A withdrawal that lands
/// meanwhile surfaces as `lease_revoked` on the next check.
fn pause_while_flagged(
    client: &LeaseClient,
    progress: &mut dyn Write,
    file: &str,
) -> Result<(), JobError> {
    let env = client.environment();
    let target = format!("{}{INPUT_CONTAINER}{file}", env.pod().as_str());
    let cut_off = Duration::from_secs(env.deadline().as_secs()).saturating_sub(CUT_OFF);
    let mut announced = false;
    loop {
        let answer = client.send(&request(Method::Head, &target)?)?;
        match answer.status() {
            404 => return Ok(()),
            200 => {
                if !announced {
                    // Progress is best effort; a closed stream changes nothing.
                    let _ = writeln!(progress, "{}", serde_json::json!({ "paused": target }));
                    announced = true;
                }
                if client.clock().now().saturating_add(PAUSE_POLL) > cut_off {
                    return Ok(());
                }
                client.clock().sleep(PAUSE_POLL);
            }
            _ => return Err(JobError::unexpected(&answer)),
        }
    }
}
