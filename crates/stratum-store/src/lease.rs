//! Leases: the node's record that one attempt may act now (Step 3b-2).
//!
//! | From | To | By | Audit |
//! |---|---|---|---|
//! | — (job `pending`) | `claimed` (job `running`) | [`Store::claim_lease`] | `lease.claimed` |
//! | `claimed` | `started` | [`Store::start_lease`] (counts the attempt) | `lease.started` |
//! | `started` | `ended` (job `succeeded`, `conflict` or `failed`) | [`Store::record_result`] | `job.succeeded`, `job.conflict`, or `lease.ended` + `job.failed` |
//! | `started` | `ended` (job `pending` or `failed`) | [`Store::end_lease_without_result`] | `lease.ended`, `job.failed` when final |
//! | `claimed`, `started` | `expired` (job `pending` or `failed`) | [`Store::expire_lease`], [`Store::expire_leases_after_restore`] | `lease.expired`, `job.failed` when final |
//! | `claimed` | `expired` (job `failed`, outcome `workspace_unavailable`) | [`Store::expire_lease`] with [`ExpiryCause::WorkspaceRefused`] | `lease.expired`, `job.failed` |
//! | `claimed`, `started` | `revoked` (job `cancelled`) | withdrawal, suspension, application disable, removal | `lease.revoked`, `job.cancelled` |
//!
//! A lease is **current** in `claimed` or `started` only. The store holds
//! the SHA-256 of the lease secret and never the secret; no audit record
//! holds either. A transition whose guard fails changes nothing and writes
//! no record, so a start acknowledgement, an exit or a deadline that
//! arrives for a lease that is not current, or for a terminal job, is
//! refused with nothing written (E3b.19, E3b.30).

use std::fmt;
use std::ops::ControlFlow;

use rusqlite::{params, Connection, OptionalExtension, Row};
use stratum_node_core::{DidNostr, MemberState, PodPath, UnixTime};

use crate::app_key::fetch_app_key;
use crate::application::{fetch_application, is_record_id, ApplicationState};
use crate::audit::{self, action, Actor, AuditDetail};
use crate::db::{
    bytes32_from_sql, did_from_sql, from_sql_int, time_from_sql, time_to_sql, to_sql_int,
    DatabaseError,
};
use crate::error::JobError;
use crate::installation::{fetch_installation, Installation, InstallationState};
use crate::job::{
    fetch_job, job_detail, next_eligible, read_job, Job, JobRef, JobState, ResultKind, JOB_COLUMNS,
    MAX_ATTEMPTS,
};
use crate::membership::member;
use crate::schedule;
use crate::schema::{STEP4_SCHEMA_VERSION, STEP7_SCHEMA_VERSION};
use crate::store::Store;

/// The state of a lease, as the schema's `CHECK` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LeaseState {
    /// Claimed; the container is not yet recorded started.
    Claimed,
    /// The container started with its limits verified, and the window is
    /// open.
    Started,
    /// Ended by a result or an exit.
    Ended,
    /// Revoked by withdrawal, suspension, application disable or removal.
    Revoked,
    /// Expired at its deadline, after a lost claim, or at a restore.
    Expired,
}

impl LeaseState {
    /// Every state, in the schema's order.
    pub const ALL: [Self; 5] = [
        Self::Claimed,
        Self::Started,
        Self::Ended,
        Self::Revoked,
        Self::Expired,
    ];

    /// Returns the stored and wire name of this state.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claimed => "claimed",
            Self::Started => "started",
            Self::Ended => "ended",
            Self::Revoked => "revoked",
            Self::Expired => "expired",
        }
    }

    fn parse(text: &str) -> Result<Self, DatabaseError> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == text)
            .ok_or_else(|| DatabaseError::corrupt("lease state"))
    }

    /// Returns `true` for `claimed` and `started`.
    pub const fn is_current(self) -> bool {
        matches!(self, Self::Claimed | Self::Started)
    }
}

impl fmt::Display for LeaseState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One stored lease. It holds the SHA-256 of the lease secret, never the
/// secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    id: String,
    job_id: String,
    installation_id: String,
    owner: DidNostr,
    generation: u64,
    attempt: u64,
    state: LeaseState,
    secret_sha256: [u8; 32],
    deadline: UnixTime,
    container_name: Option<String>,
    result_body_sha256: Option<[u8; 32]>,
    claimed_at: UnixTime,
    started_at: Option<UnixTime>,
    ended_at: Option<UnixTime>,
}

impl Lease {
    /// Returns the lease ID (32 lower-case hex, the signer's `LeaseId`).
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Returns the job.
    pub fn job_id(&self) -> &str {
        &self.job_id
    }

    /// Returns the installation.
    pub fn installation_id(&self) -> &str {
        &self.installation_id
    }

    /// Returns the installation's owner.
    pub fn owner(&self) -> DidNostr {
        self.owner
    }

    /// Returns the generation the lease was claimed in.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns the attempt number, from 1: the job's counted attempts plus
    /// one at the claim.
    pub fn attempt(&self) -> u64 {
        self.attempt
    }

    /// Returns the lease's state.
    pub fn state(&self) -> LeaseState {
        self.state
    }

    /// Returns the SHA-256 of the lease secret.
    pub fn secret_sha256(&self) -> [u8; 32] {
        self.secret_sha256
    }

    /// Returns the deadline (claim time plus the timeout, plan Q20).
    pub fn deadline(&self) -> UnixTime {
        self.deadline
    }

    /// Returns the container name the runner answered, once started.
    pub fn container_name(&self) -> Option<&str> {
        self.container_name.as_deref()
    }

    /// Returns the SHA-256 of the canonical result body, once a result is
    /// recorded.
    pub fn result_body_sha256(&self) -> Option<[u8; 32]> {
        self.result_body_sha256
    }

    /// Returns when the lease was claimed.
    pub fn claimed_at(&self) -> UnixTime {
        self.claimed_at
    }

    /// Returns when the lease was recorded started.
    pub fn started_at(&self) -> Option<UnixTime> {
        self.started_at
    }

    /// Returns when the lease stopped being current.
    pub fn ended_at(&self) -> Option<UnixTime> {
        self.ended_at
    }

    fn to_ref(&self) -> LeaseRef {
        LeaseRef {
            lease: self.id.clone(),
            job: self.job_id.clone(),
            installation: self.installation_id.clone(),
            owner: self.owner,
            generation: self.generation,
        }
    }
}

/// A lease a transaction revoked or expired: what the controller needs to
/// close its window, drop it from the proxy view and stop its container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseRef {
    /// The lease ID.
    pub lease: String,
    /// The job.
    pub job: String,
    /// The installation.
    pub installation: String,
    /// The owner.
    pub owner: DidNostr,
    /// The generation the lease was claimed in.
    pub generation: u64,
}

/// The arguments of [`Store::claim_lease`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimArgs {
    /// The new lease ID: 32 lower-case hex.
    pub lease: String,
    /// The SHA-256 of the lease secret the controller generated. The secret
    /// itself never reaches the store.
    pub secret_sha256: [u8; 32],
    /// The deadline: the claim time plus the manifest's `timeout_secs`.
    pub deadline: UnixTime,
    /// The claim time.
    pub now: UnixTime,
    /// `runner.max_concurrent_jobs`: the claim is refused when this many
    /// leases are already current, counted in the same transaction.
    pub max_current: u64,
    /// `runner.max_concurrent_jobs_per_tenant`: the claim is refused when
    /// the job's owner already holds this many current leases, counted in
    /// the same transaction.
    pub max_current_per_member: u64,
}

/// A job's result as the proxy relays it, without the lease ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobResult {
    /// The reported outcome.
    pub outcome: ResultKind,
    /// The result resource's path, for an outcome that names one.
    pub resource: Option<String>,
    /// The result resource's SHA-256, for an outcome that names one.
    pub sha256: Option<[u8; 32]>,
    /// The result resource's length, for an outcome that names one.
    pub length: Option<u64>,
}

impl JobResult {
    fn is_consistent(&self) -> bool {
        if !self.outcome.is_reported() {
            return false;
        }
        let named = self.resource.is_some() && self.sha256.is_some() && self.length.is_some();
        let none = self.resource.is_none() && self.sha256.is_none() && self.length.is_none();
        if self.outcome.names_resource() {
            named
        } else {
            none
        }
    }
}

/// What [`Store::record_result`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ResultOutcome {
    /// The result was recorded now; the job is in its final state. The
    /// stored acknowledgement is the bytes `respond` returned.
    Recorded {
        /// The job after the result.
        job: Box<Job>,
        /// The acknowledgement bytes, as stored.
        ack: Vec<u8>,
    },
    /// The lease already holds a result with this body hash: the stored
    /// acknowledgement, byte for byte. Nothing was written.
    Identical(Vec<u8>),
    /// A different body for a lease with a recorded result, or a result for
    /// a lease that is not `started` (or whose job is not `running`) and
    /// has none: 409. Nothing was written.
    Conflict,
}

/// The longest `resource` a job's result may name, in bytes. A longer one
/// is refused before anything is stored or audited.
pub const MAX_RESULT_RESOURCE_BYTES: usize = 1024;

/// One reported result, as [`Store::record_result`] takes it.
struct Reported<'a> {
    lease: &'a str,
    result: &'a JobResult,
    body_sha256: [u8; 32],
    now: UnixTime,
    writable: &'a [&'a str],
}

/// Whether `resource` is a place the lease's job could have written its
/// result: a pod path of at most [`MAX_RESULT_RESOURCE_BYTES`] bytes that
/// names a resource (not a container, not an ACL) in `owner`'s pod, inside
/// one of `containers` (each relative to the pod root and ending in `/`).
fn resource_allowed(resource: &str, owner: DidNostr, containers: &[String]) -> bool {
    if resource.len() > MAX_RESULT_RESOURCE_BYTES {
        return false;
    }
    let Ok(path) = PodPath::parse(resource) else {
        return false;
    };
    if path.owner() != owner || path.is_container() || path.is_acl() {
        return false;
    }
    let root = PodPath::pod_root(&owner);
    let Some(inner) = resource.strip_prefix(root.as_str()) else {
        return false;
    };
    containers
        .iter()
        .any(|container| container.ends_with('/') && inner.starts_with(container.as_str()))
}

/// The containers of `installation` a result may be written in: its
/// `consented` grants that `writable` also names.
fn result_containers(
    conn: &Connection,
    installation: &str,
    writable: &[&str],
) -> Result<Vec<String>, DatabaseError> {
    let mut stmt = conn.prepare(
        "SELECT container_path FROM grant_record \
         WHERE installation_id = ?1 AND state = 'consented' ORDER BY container_path",
    )?;
    let granted = stmt
        .query_map([installation], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(granted
        .into_iter()
        .filter(|path| writable.contains(&path.as_str()))
        .collect())
}

/// Decides what a reported result comes to, reading only: `Break` with the
/// answer when nothing is to be written, `Continue` with the `started`
/// lease and its `running` job when the result is to be recorded. The
/// order is the one [`Store::record_result`] documents: an unknown lease,
/// a lease that holds a result, a result that is refused, a lease that is
/// not current.
fn decide_result(
    conn: &Connection,
    report: &Reported<'_>,
) -> Result<ControlFlow<ResultOutcome, (Lease, Job)>, JobError> {
    let answer = |outcome| Ok(ControlFlow::Break(outcome));
    let found = fetch_lease(conn, report.lease)?.ok_or(JobError::UnknownLease)?;
    if let Some(stored) = found.result_body_sha256 {
        if stored != report.body_sha256 {
            return answer(ResultOutcome::Conflict);
        }
        let ack: Option<Vec<u8>> = conn.query_row(
            "SELECT result_response FROM lease WHERE id = ?1",
            [report.lease],
            |row| row.get(0),
        )?;
        return answer(ResultOutcome::Identical(
            ack.ok_or(DatabaseError::corrupt("result_response"))?,
        ));
    }
    if !report.result.is_consistent() {
        return Err(JobError::InvalidResult);
    }
    if let Some(resource) = &report.result.resource {
        let containers = result_containers(conn, &found.installation_id, report.writable)?;
        if !resource_allowed(resource, found.owner, &containers) {
            return Err(JobError::InvalidResult);
        }
    }
    if found.state != LeaseState::Started || report.now >= found.deadline {
        return answer(ResultOutcome::Conflict);
    }
    let job = fetch_job(conn, &found.job_id)?.ok_or(DatabaseError::corrupt("job"))?;
    if job.state() != JobState::Running {
        return answer(ResultOutcome::Conflict);
    }
    let owner_generation = member(conn, found.owner)?.map(|owner| owner.generation());
    if owner_generation != Some(found.generation) {
        return answer(ResultOutcome::Conflict);
    }
    Ok(ControlFlow::Continue((found, job)))
}

/// Why [`Store::expire_lease`] expires a lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ExpiryCause {
    /// A started sidecar failed to exchange within the supervisor grace period.
    SidecarUnresponsive,
    /// The deadline passed: a `claimed` or `started` lease, refused before
    /// its deadline.
    Deadline,
    /// The claiming controller process is gone, so the secret is lost and
    /// the claim cannot be resumed: a `claimed` lease only. When the
    /// runner lists the lease's container with a start time the attempt
    /// counts, in the same transaction; otherwise it does not.
    ClaimLost {
        /// The runner lists the container with a start time.
        container_started: bool,
    },
    /// The runner started the container, could not verify its cgroup
    /// limits and killed it (contract E3b.15): a `claimed` lease only. The
    /// attempt counts and fails with outcome
    /// [`ResultKind::LimitsNotApplied`], in the same transaction.
    LimitsNotApplied,
    /// The runner refused to create the container because the slot's
    /// marker or filesystem disagreed with the request
    /// (`workspace_mismatch`): a `claimed` lease only. No container
    /// started, so the attempt does not count; the job is `failed` at once
    /// with outcome [`ResultKind::WorkspaceUnavailable`], in the same
    /// transaction, whatever attempts it has left: another attempt would
    /// meet the same slot.
    WorkspaceRefused,
}

impl ExpiryCause {
    /// The cause as the `lease.expired` record names it.
    const fn as_str(self) -> &'static str {
        match self {
            Self::SidecarUnresponsive => "sidecar_unresponsive",
            Self::Deadline => "deadline",
            Self::ClaimLost { .. } => "claim_lost",
            Self::LimitsNotApplied => "limits_not_applied",
            Self::WorkspaceRefused => "workspace_refused",
        }
    }
}

/// One entry of the proxy's lease view ([`Store::lease_view`]): the lease
/// with the installation's key and the application's manifest joined in.
/// The controller reads `containers` and `max_body_bytes` from the
/// manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseViewEntry {
    /// The lease.
    pub lease: Lease,
    /// The installation's application key.
    pub app_pk: DidNostr,
    /// The application.
    pub application: String,
    /// The application's manifest, as stored at approval.
    pub manifest_json: String,
}

/// What a revocation covers.
#[derive(Clone, Copy)]
pub(crate) enum Scope<'a> {
    /// One installation (withdrawal).
    Installation(&'a str),
    /// Every installation of an owner (suspension, removal).
    Owner(DidNostr),
    /// Every installation of an application (application disable).
    Application(&'a str),
}

impl Scope<'_> {
    fn clause(&self) -> (&'static str, String) {
        match self {
            Self::Installation(id) => ("i.id = ?1", (*id).to_owned()),
            Self::Owner(did) => ("i.owner = ?1", did.to_string()),
            Self::Application(id) => ("i.application_id = ?1", (*id).to_owned()),
        }
    }
}

const LEASE_COLUMNS: &str = "l.id, l.job_id, l.installation_id, l.owner, l.generation, l.attempt, \
     l.state, l.secret_sha256, l.deadline, l.container_name, l.result_body_sha256, l.claimed_at, \
     l.started_at, l.ended_at";

fn read_lease(row: &Row<'_>) -> Result<Lease, DatabaseError> {
    let state: String = row.get(6)?;
    let secret: Vec<u8> = row.get(7)?;
    let body: Option<Vec<u8>> = row.get(10)?;
    Ok(Lease {
        id: row.get(0)?,
        job_id: row.get(1)?,
        installation_id: row.get(2)?,
        owner: did_from_sql(&row.get::<_, String>(3)?)?,
        generation: from_sql_int(row.get(4)?, "generation")?,
        attempt: from_sql_int(row.get(5)?, "attempt")?,
        state: LeaseState::parse(&state)?,
        secret_sha256: bytes32_from_sql(&secret, "secret_sha256")?,
        deadline: time_from_sql(row.get(8)?)?,
        container_name: row.get(9)?,
        result_body_sha256: body
            .as_deref()
            .map(|bytes| bytes32_from_sql(bytes, "result_body_sha256"))
            .transpose()?,
        claimed_at: time_from_sql(row.get(11)?)?,
        started_at: row
            .get::<_, Option<i64>>(12)?
            .map(time_from_sql)
            .transpose()?,
        ended_at: row
            .get::<_, Option<i64>>(13)?
            .map(time_from_sql)
            .transpose()?,
    })
}

fn query_leases(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<Lease>, DatabaseError> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map(params, |row| Ok(read_lease(row)))?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter().collect()
}

fn fetch_lease(conn: &Connection, id: &str) -> Result<Option<Lease>, DatabaseError> {
    let sql = format!("SELECT {LEASE_COLUMNS} FROM lease l WHERE l.id = ?1");
    conn.query_row(&sql, [id], |row| Ok(read_lease(row)))
        .optional()?
        .transpose()
}

fn lease_detail(base: &AuditDetail, lease: &Lease) -> AuditDetail {
    let mut detail = base.clone();
    detail.insert("target".to_owned(), lease.id.clone());
    detail.insert("job".to_owned(), lease.job_id.clone());
    detail.insert("installation".to_owned(), lease.installation_id.clone());
    detail.insert("owner".to_owned(), lease.owner.to_string());
    detail.insert("generation".to_owned(), lease.generation.to_string());
    detail.insert("attempt".to_owned(), lease.attempt.to_string());
    detail
}

/// The statement behind the claim's count of a member's current leases.
pub(crate) const OWNER_CURRENT_LEASES_SQL: &str =
    "SELECT count(*) FROM lease INDEXED BY lease_current_owner \
     WHERE owner = ?1 AND state IN ('claimed', 'started')";

/// The statement behind the claim's "does this installation hold a
/// current lease".
pub(crate) const INSTALLATION_CURRENT_LEASE_SQL: &str =
    "SELECT EXISTS (SELECT 1 FROM lease INDEXED BY lease_current_installation \
     WHERE installation_id = ?1 AND state IN ('claimed', 'started'))";

/// The statement behind the node's count of current leases. It names no
/// index, because a read-only handle on a file older than schema 7 has
/// none; on a current file the planner reads a partial index of the
/// current leases.
pub(crate) const CURRENT_LEASES_SQL: &str =
    "SELECT count(*) FROM lease WHERE state IN ('claimed', 'started')";

/// The statement behind [`Store::leases_before_claim`]'s most recently
/// claimed lease of an installation: rows are inserted at the claim and
/// never deleted, so the highest row number is the latest claim, whatever
/// the clock said.
pub(crate) fn latest_lease_sql() -> String {
    format!(
        "SELECT {LEASE_COLUMNS} FROM lease l INDEXED BY lease_installation \
         WHERE l.installation_id = ?1 ORDER BY l.rowid DESC LIMIT 1"
    )
}

/// The statement behind [`Store::leases_of_job`].
pub(crate) fn job_leases_sql() -> String {
    format!("SELECT {LEASE_COLUMNS} FROM lease l WHERE l.job_id = ?1 ORDER BY l.claimed_at, l.id")
}

/// How many current leases `owner` holds.
fn current_lease_count_of(conn: &Connection, owner: DidNostr) -> Result<u64, DatabaseError> {
    let count: i64 = conn.query_row(OWNER_CURRENT_LEASES_SQL, [owner.to_string()], |row| {
        row.get(0)
    })?;
    from_sql_int(count, "lease count")
}

/// Whether `installation` has a current lease.
fn installation_has_current_lease(
    conn: &Connection,
    installation: &str,
) -> Result<bool, DatabaseError> {
    Ok(
        conn.query_row(INSTALLATION_CURRENT_LEASE_SQL, [installation], |row| {
            row.get(0)
        })?,
    )
}

fn current_lease_count(conn: &Connection) -> Result<u64, DatabaseError> {
    let count: i64 = conn.query_row(CURRENT_LEASES_SQL, [], |row| row.get(0))?;
    from_sql_int(count, "lease count")
}

/// Revokes every current lease and cancels every `pending` or `running`
/// job in `scope`, inside the caller's transaction, appending
/// `lease.revoked` and `job.cancelled` (each with `base` merged in).
pub(crate) fn revoke_and_cancel(
    tx: &Connection,
    scope: Scope<'_>,
    actor: Actor,
    base: &AuditDetail,
    now: UnixTime,
) -> Result<(Vec<LeaseRef>, Vec<JobRef>), DatabaseError> {
    let (clause, key) = scope.clause();
    let at = time_to_sql(now)?;
    let sql = format!(
        "SELECT {LEASE_COLUMNS} FROM lease l JOIN installation i ON i.id = l.installation_id \
         WHERE {clause} AND l.state IN ('claimed', 'started') ORDER BY l.id"
    );
    let leases = query_leases(tx, &sql, [&key])?;
    let mut revoked = Vec::with_capacity(leases.len());
    for lease in leases {
        let changed = tx.execute(
            "UPDATE lease SET state = 'revoked', ended_at = ?2 \
             WHERE id = ?1 AND state IN ('claimed', 'started')",
            params![lease.id, at],
        )?;
        if changed == 1 {
            let mut detail = lease_detail(base, &lease);
            detail.insert("from".to_owned(), lease.state.as_str().to_owned());
            audit::append(tx, now, actor, action::LEASE_REVOKED, &detail)?;
            revoked.push(lease.to_ref());
        }
    }
    let sql = format!(
        "SELECT {JOB_COLUMNS}, i.owner \
         FROM job j JOIN installation i ON i.id = j.installation_id \
         WHERE {clause} AND j.state IN ('pending', 'running') ORDER BY j.id"
    );
    let jobs: Vec<(Job, DidNostr)> = {
        let mut stmt = tx.prepare(&sql)?;
        let rows = stmt
            .query_map([&key], |row| {
                Ok(read_job(row).and_then(|job| {
                    let owner: String = row.get(15)?;
                    Ok((job, did_from_sql(&owner)?))
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter().collect::<Result<Vec<_>, _>>()?
    };
    let mut cancelled = Vec::with_capacity(jobs.len());
    for (job, owner) in jobs {
        let changed = tx.execute(
            "UPDATE job SET state = 'cancelled', updated_at = ?2, \
             outcome = CASE WHEN state = 'running' THEN NULL ELSE outcome END \
             WHERE id = ?1 AND state IN ('pending', 'running')",
            params![job.id(), at],
        )?;
        if changed == 1 {
            let mut detail = job_detail(base, &job, owner);
            detail.insert("from".to_owned(), job.state().as_str().to_owned());
            audit::append(tx, now, actor, action::JOB_CANCELLED, &detail)?;
            cancelled.push(JobRef {
                job: job.id().to_owned(),
                installation: job.installation_id().to_owned(),
                owner,
            });
        }
    }
    Ok((revoked, cancelled))
}

/// What [`requeue_or_fail`] needs about the lease that stopped.
#[derive(Clone, Copy)]
struct AfterLease {
    /// The job's counted attempts after this lease.
    attempts: u64,
    /// The exit code the runner read, if any.
    exit_code: Option<i64>,
    /// What the attempt came to, when the controller names it; `None`
    /// clears an earlier attempt's outcome.
    outcome: Option<ResultKind>,
    actor: Actor,
    owner: DidNostr,
    now: UnixTime,
}

/// After a lease stops being current without success: the job returns to
/// `pending` (eligible after the retry delay) while it has attempts left,
/// and is `failed` (with `job.failed`) otherwise. `attempts` is the job's
/// counted attempts after this lease.
fn requeue_or_fail(
    tx: &Connection,
    job: &Job,
    after: &AfterLease,
    base: &AuditDetail,
) -> Result<Job, DatabaseError> {
    let AfterLease {
        attempts,
        exit_code,
        outcome,
        actor,
        owner,
        now,
    } = *after;
    let at = time_to_sql(now)?;
    if attempts >= MAX_ATTEMPTS {
        tx.execute(
            "UPDATE job SET state = 'failed', attempts = ?2, exit_code = coalesce(?3, exit_code), \
             outcome = ?5, next_eligible_at = NULL, updated_at = ?4 \
             WHERE id = ?1 AND state = 'running'",
            params![
                job.id(),
                to_sql_int(attempts)?,
                exit_code,
                at,
                outcome.map(ResultKind::as_str)
            ],
        )?;
        let updated = fetch_job(tx, job.id())?.ok_or(DatabaseError::corrupt("job"))?;
        let mut detail = job_detail(base, &updated, owner);
        detail.insert("attempts".to_owned(), attempts.to_string());
        detail.insert("reason".to_owned(), "attempts_exhausted".to_owned());
        audit::append(tx, now, actor, action::JOB_FAILED, &detail)?;
        Ok(updated)
    } else {
        let eligible = next_eligible(now, attempts)?;
        tx.execute(
            "UPDATE job SET state = 'pending', attempts = ?2, exit_code = coalesce(?3, exit_code), \
             outcome = ?6, next_eligible_at = ?4, updated_at = ?5 \
             WHERE id = ?1 AND state = 'running'",
            params![
                job.id(),
                to_sql_int(attempts)?,
                exit_code,
                time_to_sql(eligible)?,
                at,
                outcome.map(ResultKind::as_str)
            ],
        )?;
        Ok(fetch_job(tx, job.id())?.ok_or(DatabaseError::corrupt("job"))?)
    }
}

/// After a lease the runner refused for its workspace: the `running` job is
/// `failed` with outcome [`ResultKind::WorkspaceUnavailable`] and
/// `job.failed`, its counted attempts unchanged. It is not requeued: the
/// slot has to be put right by the administrator first.
fn fail_for_workspace(
    tx: &Connection,
    job: &Job,
    owner: DidNostr,
    now: UnixTime,
) -> Result<Job, DatabaseError> {
    let outcome = ResultKind::WorkspaceUnavailable;
    tx.execute(
        "UPDATE job SET state = 'failed', outcome = ?2, next_eligible_at = NULL, updated_at = ?3 \
         WHERE id = ?1 AND state = 'running'",
        params![job.id(), outcome.as_str(), time_to_sql(now)?],
    )?;
    let updated = fetch_job(tx, job.id())?.ok_or(DatabaseError::corrupt("job"))?;
    let mut detail = job_detail(&AuditDetail::new(), &updated, owner);
    detail.insert("attempts".to_owned(), updated.attempts().to_string());
    detail.insert("reason".to_owned(), outcome.as_str().to_owned());
    audit::append(tx, now, Actor::System, action::JOB_FAILED, &detail)?;
    Ok(updated)
}

/// Reads a lease and its `running` job, refusing a lease that is not in one
/// of `from` or whose job is not `running`.
fn current_with_job(
    tx: &Connection,
    lease: &str,
    from: &[LeaseState],
) -> Result<(Lease, Job), JobError> {
    let found = fetch_lease(tx, lease)?.ok_or(JobError::UnknownLease)?;
    if !from.contains(&found.state) {
        return Err(JobError::LeaseNotCurrent { state: found.state });
    }
    let job = fetch_job(tx, &found.job_id)?.ok_or(DatabaseError::corrupt("job"))?;
    if job.state() != JobState::Running {
        return Err(JobError::JobNotRunning { state: job.state() });
    }
    Ok((found, job))
}

/// The guards of [`Store::claim_lease`], all read in the caller's
/// transaction: the job and its installation when a lease may be claimed.
fn claimable(
    tx: &Connection,
    job: &str,
    args: &ClaimArgs,
) -> Result<(Job, Installation), JobError> {
    if !is_record_id(&args.lease) {
        return Err(JobError::InvalidId);
    }
    let found = fetch_job(tx, job)?.ok_or(JobError::UnknownJob)?;
    if found.state() != JobState::Pending {
        return Err(JobError::JobNotPending {
            state: found.state(),
        });
    }
    if found.attempts() >= MAX_ATTEMPTS {
        return Err(JobError::AttemptsExhausted);
    }
    if let Some(at) = found.next_eligible_at() {
        if at > args.now {
            return Err(JobError::NotYetEligible { at });
        }
    }
    let installation = fetch_installation(tx, found.installation_id())?
        .ok_or(DatabaseError::corrupt("installation"))?;
    if installation.state() != InstallationState::Active {
        return Err(JobError::InstallationNotActive {
            state: installation.state(),
        });
    }
    if installation.generation() != found.generation() {
        return Err(JobError::GenerationMismatch);
    }
    let owner = member(tx, installation.owner())?.ok_or(JobError::MemberNotActive)?;
    if owner.state() != MemberState::Active || owner.generation() != found.generation() {
        return Err(JobError::MemberNotActive);
    }
    let application = fetch_application(tx, installation.application_id())?
        .ok_or(DatabaseError::corrupt("application"))?;
    if application.state() == ApplicationState::Disabled {
        return Err(JobError::ApplicationDisabled);
    }
    let key = match installation.app_pk() {
        Some(pk) => fetch_app_key(tx, pk)?,
        None => None,
    };
    let key_ok = key.is_some_and(|key| {
        key.is_enabled()
            && !key.is_destroyed()
            && !key.is_destroy_pending()
            && key.generation() == found.generation()
    });
    if !key_ok {
        return Err(JobError::KeyNotEnabled);
    }
    if args.deadline <= args.now {
        return Err(JobError::InvalidDeadline);
    }
    let current = current_lease_count(tx)?;
    if current >= args.max_current {
        return Err(JobError::AtCapacity { current });
    }
    if installation_has_current_lease(tx, found.installation_id())? {
        return Err(JobError::InstallationBusy);
    }
    let held = current_lease_count_of(tx, installation.owner())?;
    if held >= args.max_current_per_member {
        return Err(JobError::MemberAtCapacity { current: held });
    }
    if schedule::is_late(tx, &found, &installation, args.now)? {
        return Err(JobError::TooLate);
    }
    if fetch_lease(tx, &args.lease)?.is_some() {
        return Err(JobError::LeaseExists);
    }
    Ok((found, installation))
}

impl Store {
    /// Claims a lease for a job's next attempt: lease `claimed`, job
    /// `pending → running` (controller, under the owner's lock).
    ///
    /// In one immediate transaction, all read together: the lease ID is
    /// well formed and unused; the job is `pending`, eligible at
    /// `args.now`, with attempts left; its installation is `active` in the
    /// job's generation; the owner is `active` in that generation; the
    /// installation's key is attached, enabled, not destroyed and not
    /// pending destruction; the application is not `disabled`; the deadline
    /// is after `args.now`; and fewer than `args.max_current` leases are
    /// current. The lease is inserted with attempt = counted attempts + 1,
    /// the job becomes `running`, and `lease.claimed` (actor `system`) is
    /// appended.
    ///
    /// Three more guards, counted in the same transaction (Step 4f): the
    /// job's installation has no current lease, whatever made its jobs
    /// ([`JobError::InstallationBusy`]), so an installation never runs two
    /// jobs at once; the owner holds fewer than
    /// `args.max_current_per_member` current leases
    /// ([`JobError::MemberAtCapacity`]); and a calendar job under the
    /// `skip` policy that never had a lease is not claimed more than 300 s
    /// after its scheduled time ([`JobError::TooLate`];
    /// [`skip_late_jobs`](Self::skip_late_jobs) then records it
    /// `skipped`).
    ///
    /// # Errors
    ///
    /// [`JobError::InvalidId`], [`JobError::UnknownJob`],
    /// [`JobError::JobNotPending`], [`JobError::AttemptsExhausted`],
    /// [`JobError::NotYetEligible`], [`JobError::InstallationNotActive`],
    /// [`JobError::GenerationMismatch`], [`JobError::MemberNotActive`],
    /// [`JobError::ApplicationDisabled`], [`JobError::KeyNotEnabled`],
    /// [`JobError::InvalidDeadline`], [`JobError::AtCapacity`],
    /// [`JobError::InstallationBusy`], [`JobError::MemberAtCapacity`],
    /// [`JobError::TooLate`], [`JobError::LeaseExists`] and
    /// [`JobError::Database`].
    pub fn claim_lease(&mut self, job: &str, args: &ClaimArgs) -> Result<Lease, JobError> {
        let tx = self.write()?;
        let (found, installation) = claimable(&tx, job, args)?;
        let attempt = found
            .attempts()
            .checked_add(1)
            .ok_or_else(DatabaseError::out_of_range)?;
        let at = time_to_sql(args.now)?;
        tx.execute(
            "INSERT INTO lease (id, job_id, installation_id, owner, generation, attempt, state, \
             secret_sha256, deadline, claimed_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'claimed', ?7, ?8, ?9)",
            params![
                args.lease,
                found.id(),
                found.installation_id(),
                installation.owner().to_string(),
                to_sql_int(found.generation())?,
                to_sql_int(attempt)?,
                &args.secret_sha256[..],
                time_to_sql(args.deadline)?,
                at
            ],
        )?;
        let changed = tx.execute(
            "UPDATE job SET state = 'running', updated_at = ?2 WHERE id = ?1 AND state = 'pending'",
            params![found.id(), at],
        )?;
        if changed != 1 {
            return Err(JobError::JobNotPending {
                state: found.state(),
            });
        }
        let lease = fetch_lease(&tx, &args.lease)?.ok_or(DatabaseError::corrupt("lease"))?;
        let mut detail = lease_detail(&AuditDetail::new(), &lease);
        detail.insert("deadline".to_owned(), args.deadline.as_secs().to_string());
        detail.insert("period".to_owned(), found.period().to_string());
        audit::append(&tx, args.now, Actor::System, action::LEASE_CLAIMED, &detail)?;
        tx.commit()?;
        Ok(lease)
    }

    /// Records a lease `claimed → started` and counts the attempt
    /// (controller, once the proxy holds the lease, the runner reports the
    /// container running with its limits verified and the window is open).
    ///
    /// In one immediate transaction: the lease must be `claimed`, its job
    /// `running`, and the owner `active` in the lease's generation. The
    /// container name and start time are stored, the job's counted attempts
    /// rise by one, and `lease.started` (actor `system`, with the container
    /// name) is appended.
    ///
    /// # Errors
    ///
    /// [`JobError::UnknownLease`], [`JobError::LeaseNotCurrent`],
    /// [`JobError::JobNotRunning`], [`JobError::MemberNotActive`] and
    /// [`JobError::Database`].
    pub fn start_lease(
        &mut self,
        lease: &str,
        container_name: &str,
        now: UnixTime,
    ) -> Result<Lease, JobError> {
        let tx = self.write()?;
        let (found, job) = current_with_job(&tx, lease, &[LeaseState::Claimed])?;
        let owner = member(&tx, found.owner)?.ok_or(JobError::MemberNotActive)?;
        if owner.state() != MemberState::Active || owner.generation() != found.generation {
            return Err(JobError::MemberNotActive);
        }
        let at = time_to_sql(now)?;
        let changed = tx.execute(
            "UPDATE lease SET state = 'started', container_name = ?2, started_at = ?3 \
             WHERE id = ?1 AND state = 'claimed'",
            params![found.id, container_name, at],
        )?;
        if changed != 1 {
            return Err(JobError::LeaseNotCurrent { state: found.state });
        }
        tx.execute(
            "UPDATE job SET attempts = attempts + 1, updated_at = ?2 \
             WHERE id = ?1 AND state = 'running'",
            params![job.id(), at],
        )?;
        let updated = fetch_lease(&tx, lease)?.ok_or(DatabaseError::corrupt("lease"))?;
        let mut detail = lease_detail(&AuditDetail::new(), &updated);
        detail.insert("container".to_owned(), container_name.to_owned());
        audit::append(&tx, now, Actor::System, action::LEASE_STARTED, &detail)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Records the result a job reported through the proxy: the
    /// acknowledgement (`POST /internal/v1/results`, E3b.18).
    ///
    /// The decision is made from a read first, and a write transaction is
    /// opened only for a result that will be recorded, where every check
    /// is made again. So a repeated result, a result for a lease that is
    /// not `started` and a refused result take no write lock:
    ///
    /// - a lease that already holds a result returns
    ///   [`ResultOutcome::Identical`] with the stored acknowledgement when
    ///   `body_sha256` matches, and [`ResultOutcome::Conflict`] when it does
    ///   not; neither writes anything, so one lease gets exactly one
    ///   `job.succeeded`;
    /// - a result whose fields do not fit its outcome, or whose `resource`
    ///   breaks the rule below, is [`JobError::InvalidResult`] and nothing
    ///   of it is stored or audited;
    /// - a lease that is not `started`, or whose job is not `running`, or
    ///   whose generation is not the owner's current one, is
    ///   [`ResultOutcome::Conflict`] and writes nothing;
    /// - otherwise, in one immediate transaction, the lease becomes `ended`
    ///   with the body hash and the acknowledgement `respond` returns, and
    ///   the job takes the state of [`ResultKind::job_state`] with the
    ///   outcome, resource, SHA-256, length and body hash; the record is
    ///   `job.succeeded`, `job.conflict`, or `lease.ended` then
    ///   `job.failed` (actor `system`, never the body).
    ///
    /// **The resource rule.** A job is not trusted: `resource` is text it
    /// chose. It is accepted only when it is at most
    /// [`MAX_RESULT_RESOURCE_BYTES`] long, is a valid pod path naming a
    /// resource (not a container and not an ACL), lies in the pod of the
    /// lease's owner, and lies inside a container that is both named in
    /// `writable` and a `consented` grant of the lease's installation.
    /// `writable` is the containers, relative to the pod root, that the
    /// installation's manifest grants with write access; the store holds
    /// the manifest as opaque text, so the caller reads it.
    ///
    /// `body_sha256` is the SHA-256 of the canonical result body the
    /// controller and the proxy agree on; the store does not compute it.
    ///
    /// # Errors
    ///
    /// [`JobError::UnknownLease`], [`JobError::InvalidResult`] (checked
    /// before anything is written) and [`JobError::Database`].
    pub fn record_result<F>(
        &mut self,
        lease: &str,
        result: &JobResult,
        body_sha256: [u8; 32],
        now: UnixTime,
        writable: &[&str],
        respond: F,
    ) -> Result<ResultOutcome, JobError>
    where
        F: FnOnce(&Job) -> Vec<u8>,
    {
        let report = Reported {
            lease,
            result,
            body_sha256,
            now,
            writable,
        };
        if let ControlFlow::Break(outcome) = decide_result(&self.conn, &report)? {
            return Ok(outcome);
        }
        let tx = self.write()?;
        // Another connection may have written since the read: decide again
        // inside the transaction that records the result.
        let (found, job) = match decide_result(&tx, &report)? {
            ControlFlow::Break(outcome) => return Ok(outcome),
            ControlFlow::Continue(current) => current,
        };
        let state = result.outcome.job_state();
        let at = time_to_sql(now)?;
        let length = result.length.map(to_sql_int).transpose()?;
        let changed = tx.execute(
            "UPDATE job SET state = ?2, outcome = ?3, result_resource = ?4, result_sha256 = ?5, \
             result_length = ?6, result_body_sha256 = ?7, next_eligible_at = NULL, updated_at = ?8 \
             WHERE id = ?1 AND state = 'running'",
            params![
                job.id(),
                state.as_str(),
                result.outcome.as_str(),
                result.resource,
                result.sha256.as_ref().map(|sha| &sha[..]),
                length,
                &body_sha256[..],
                at
            ],
        )?;
        if changed != 1 {
            return Ok(ResultOutcome::Conflict);
        }
        let updated_job = fetch_job(&tx, job.id())?.ok_or(DatabaseError::corrupt("job"))?;
        let ack = respond(&updated_job);
        let changed = tx.execute(
            "UPDATE lease SET state = 'ended', ended_at = ?2, result_body_sha256 = ?3, \
             result_response = ?4 WHERE id = ?1 AND state = 'started'",
            params![found.id, at, &body_sha256[..], ack],
        )?;
        if changed != 1 {
            return Ok(ResultOutcome::Conflict);
        }
        let mut detail = job_detail(&AuditDetail::new(), &updated_job, found.owner);
        detail.insert("lease".to_owned(), found.id.clone());
        detail.insert("attempt".to_owned(), found.attempt.to_string());
        detail.insert("outcome".to_owned(), result.outcome.as_str().to_owned());
        if let Some(resource) = &result.resource {
            detail.insert("resource".to_owned(), resource.clone());
        }
        if let Some(sha) = &result.sha256 {
            detail.insert("sha256".to_owned(), hex_lower(sha));
        }
        if let Some(length) = result.length {
            detail.insert("length".to_owned(), length.to_string());
        }
        match state {
            JobState::Succeeded => {
                audit::append(&tx, now, Actor::System, action::JOB_SUCCEEDED, &detail)?;
            }
            JobState::Conflict => {
                audit::append(&tx, now, Actor::System, action::JOB_CONFLICT, &detail)?;
            }
            _ => {
                let ended = fetch_lease(&tx, lease)?.ok_or(DatabaseError::corrupt("lease"))?;
                let mut lease_record = lease_detail(&AuditDetail::new(), &ended);
                lease_record.insert("outcome".to_owned(), result.outcome.as_str().to_owned());
                audit::append(&tx, now, Actor::System, action::LEASE_ENDED, &lease_record)?;
                detail.insert("reason".to_owned(), result.outcome.as_str().to_owned());
                audit::append(&tx, now, Actor::System, action::JOB_FAILED, &detail)?;
            }
        }
        tx.commit()?;
        Ok(ResultOutcome::Recorded {
            job: Box::new(updated_job),
            ack,
        })
    }

    /// Ends a `started` lease whose container exited without a result:
    /// lease `ended`, job `pending` (attempts left; eligible 30 s, then
    /// 120 s, after `now`) or `failed`.
    ///
    /// In one immediate transaction: the lease must be `started` and its
    /// job `running`. The exit code (if the runner read one) is stored on
    /// the job; `lease.ended` is appended, and `job.failed` when the job
    /// has used all its attempts (actor `system`). The controller still
    /// waits for the container to be shown stopped and the window closed
    /// before it claims again (facts it holds in memory, plan Q16).
    ///
    /// # Errors
    ///
    /// [`JobError::UnknownLease`], [`JobError::LeaseNotCurrent`],
    /// [`JobError::JobNotRunning`] and [`JobError::Database`].
    pub fn end_lease_without_result(
        &mut self,
        lease: &str,
        exit_code: Option<i64>,
        now: UnixTime,
    ) -> Result<Job, JobError> {
        let tx = self.write()?;
        let (found, job) = current_with_job(&tx, lease, &[LeaseState::Started])?;
        let changed = tx.execute(
            "UPDATE lease SET state = 'ended', ended_at = ?2 WHERE id = ?1 AND state = 'started'",
            params![found.id, time_to_sql(now)?],
        )?;
        if changed != 1 {
            return Err(JobError::LeaseNotCurrent { state: found.state });
        }
        let mut detail = lease_detail(&AuditDetail::new(), &found);
        if let Some(code) = exit_code {
            detail.insert("exit_code".to_owned(), code.to_string());
        }
        audit::append(&tx, now, Actor::System, action::LEASE_ENDED, &detail)?;
        let updated = requeue_or_fail(
            &tx,
            &job,
            &AfterLease {
                attempts: job.attempts(),
                exit_code,
                outcome: None,
                actor: Actor::System,
                owner: found.owner,
                now,
            },
            &AuditDetail::new(),
        )?;
        tx.commit()?;
        Ok(updated)
    }

    /// Expires a current lease: lease `expired`, job `pending` (attempts
    /// left) or `failed`, in one transaction.
    ///
    /// [`ExpiryCause::Deadline`] takes a `claimed` or `started` lease at or
    /// after its deadline. [`ExpiryCause::ClaimLost`] takes a `claimed`
    /// lease whose claiming process is gone, at any time, and counts the
    /// attempt in the same transaction when the runner lists its container
    /// with a start time (so a recovery can never count twice).
    /// [`ExpiryCause::LimitsNotApplied`] takes a `claimed` lease whose
    /// container the runner killed because its limits were not applied: the
    /// attempt counts and the job's outcome becomes
    /// [`ResultKind::LimitsNotApplied`]. [`ExpiryCause::WorkspaceRefused`]
    /// takes a `claimed` lease whose create the runner refused for its
    /// workspace: the attempt does not count and the job is `failed` at
    /// once with outcome [`ResultKind::WorkspaceUnavailable`]
    /// (`job.failed`, `reason = workspace_unavailable`), never requeued.
    /// Every other cause clears the job's
    /// outcome, so it always names the last attempt. The job
    /// must be `running`. `lease.expired` (with the cause and whether the
    /// attempt counted) is appended, and `job.failed` when the job has used
    /// all its attempts (actor `system`).
    ///
    /// # Errors
    ///
    /// [`JobError::UnknownLease`], [`JobError::LeaseNotCurrent`],
    /// [`JobError::JobNotRunning`], [`JobError::DeadlineNotReached`] and
    /// [`JobError::Database`].
    pub fn expire_lease(
        &mut self,
        lease: &str,
        cause: ExpiryCause,
        now: UnixTime,
    ) -> Result<Job, JobError> {
        self.expire_lease_with_exit_code(lease, cause, None, now)
    }

    /// [`expire_lease`](Self::expire_lease), also storing the exit code the
    /// runner read for the lease's container, when it showed the container
    /// exited.
    ///
    /// A container can exit before the controller records the lease
    /// `started`: a job that finishes within milliseconds is already
    /// exited when the runner answers the create, and the lease is expired
    /// as [`ExpiryCause::ClaimLost`] with `container_started: true`. The
    /// code is written in the same transaction as the job's return to
    /// `pending` (or `failed`), as
    /// [`end_lease_without_result`](Self::end_lease_without_result) writes
    /// it, so no reader sees the attempt ended without it. `None` leaves
    /// the job's earlier exit code as it is. The `lease.expired` record
    /// names the code when there is one. For
    /// [`ExpiryCause::WorkspaceRefused`] no container ran and the code is
    /// ignored.
    ///
    /// # Errors
    ///
    /// As [`expire_lease`](Self::expire_lease).
    pub fn expire_lease_with_exit_code(
        &mut self,
        lease: &str,
        cause: ExpiryCause,
        exit_code: Option<i64>,
        now: UnixTime,
    ) -> Result<Job, JobError> {
        let tx = self.write()?;
        let from: &[LeaseState] = match cause {
            ExpiryCause::SidecarUnresponsive => &[LeaseState::Started],
            ExpiryCause::Deadline => &[LeaseState::Claimed, LeaseState::Started],
            ExpiryCause::ClaimLost { .. }
            | ExpiryCause::LimitsNotApplied
            | ExpiryCause::WorkspaceRefused => &[LeaseState::Claimed],
        };
        let (found, job) = current_with_job(&tx, lease, from)?;
        if cause == ExpiryCause::Deadline && now < found.deadline {
            return Err(JobError::DeadlineNotReached {
                deadline: found.deadline,
            });
        }
        let counts = matches!(
            cause,
            ExpiryCause::ClaimLost {
                container_started: true
            } | ExpiryCause::LimitsNotApplied
        );
        let outcome =
            (cause == ExpiryCause::LimitsNotApplied).then_some(ResultKind::LimitsNotApplied);
        let changed = tx.execute(
            "UPDATE lease SET state = 'expired', ended_at = ?2 \
             WHERE id = ?1 AND state IN ('claimed', 'started')",
            params![found.id, time_to_sql(now)?],
        )?;
        if changed != 1 {
            return Err(JobError::LeaseNotCurrent { state: found.state });
        }
        let attempts = if counts {
            job.attempts()
                .checked_add(1)
                .ok_or_else(DatabaseError::out_of_range)?
        } else {
            job.attempts()
        };
        let mut detail = lease_detail(&AuditDetail::new(), &found);
        detail.insert("from".to_owned(), found.state.as_str().to_owned());
        detail.insert("cause".to_owned(), cause.as_str().to_owned());
        detail.insert("counted".to_owned(), counts.to_string());
        let exit_code = exit_code.filter(|_| cause != ExpiryCause::WorkspaceRefused);
        if let Some(code) = exit_code {
            detail.insert("exit_code".to_owned(), code.to_string());
        }
        audit::append(&tx, now, Actor::System, action::LEASE_EXPIRED, &detail)?;
        let updated = if cause == ExpiryCause::WorkspaceRefused {
            fail_for_workspace(&tx, &job, found.owner, now)?
        } else {
            requeue_or_fail(
                &tx,
                &job,
                &AfterLease {
                    attempts,
                    exit_code,
                    outcome,
                    actor: Actor::System,
                    owner: found.owner,
                    now,
                },
                &AuditDetail::new(),
            )?
        };
        tx.commit()?;
        Ok(updated)
    }

    /// Expires every current lease of a restored store, in one
    /// transaction: each `claimed` or `started` lease becomes `expired`
    /// and its `running` job returns to `pending` (eligible after the retry
    /// delay) or `failed` by its counted attempts (contract "Restore":
    /// leases do not survive a restore).
    ///
    /// Called by the offline restore in the staged store, beside
    /// [`mark_all_app_keys_restored_with_operation`](Self::mark_all_app_keys_restored_with_operation),
    /// so the store the controller first starts on holds no current lease.
    /// Every `lease.expired` (cause `restore`) and `job.failed` record has
    /// actor `operator` and names `operation_id` (the restore's own
    /// identifier). A second call finds no current lease and writes
    /// nothing.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn expire_leases_after_restore(
        &mut self,
        now: UnixTime,
        operation_id: &str,
    ) -> Result<Vec<LeaseRef>, DatabaseError> {
        let tx = self.write()?;
        let sql = format!(
            "SELECT {LEASE_COLUMNS} FROM lease l WHERE l.state IN ('claimed', 'started') \
             ORDER BY l.id"
        );
        let leases = query_leases(&tx, &sql, [])?;
        let mut base = AuditDetail::new();
        base.insert("operation_id".to_owned(), operation_id.to_owned());
        let mut expired = Vec::with_capacity(leases.len());
        for lease in leases {
            let changed = tx.execute(
                "UPDATE lease SET state = 'expired', ended_at = ?2 \
                 WHERE id = ?1 AND state IN ('claimed', 'started')",
                params![lease.id, time_to_sql(now)?],
            )?;
            if changed != 1 {
                continue;
            }
            let mut detail = lease_detail(&base, &lease);
            detail.insert("from".to_owned(), lease.state.as_str().to_owned());
            detail.insert("cause".to_owned(), "restore".to_owned());
            audit::append(&tx, now, Actor::Operator, action::LEASE_EXPIRED, &detail)?;
            if let Some(job) = fetch_job(&tx, &lease.job_id)? {
                if job.state() == JobState::Running {
                    requeue_or_fail(
                        &tx,
                        &job,
                        &AfterLease {
                            attempts: job.attempts(),
                            exit_code: None,
                            outcome: None,
                            actor: Actor::Operator,
                            owner: lease.owner,
                            now,
                        },
                        &base,
                    )?;
                }
            }
            expired.push(lease.to_ref());
        }
        tx.commit()?;
        Ok(expired)
    }

    /// Reads one lease.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn lease(&self, id: &str) -> Result<Option<Lease>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(None);
        }
        fetch_lease(&self.conn, id)
    }

    /// Lists a job's leases, oldest first.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn leases_of_job(&self, job: &str) -> Result<Vec<Lease>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        query_leases(&self.conn, &job_leases_sql(), [job])
    }

    /// Lists the earlier leases a claim for `job` waits on (scheduler;
    /// Step 4f): every lease of the job, oldest first, then the most
    /// recently claimed lease of the job's installation when it belongs to
    /// another job.
    ///
    /// Before the controller claims for `job` it must see each of these
    /// settled: its container shown stopped and its signing window closed.
    /// A lease that has expired or been revoked is no longer current, so
    /// the claim's own guards would let the installation's next job start
    /// while that container is still being stopped; this list is what
    /// makes the next job wait for it.
    ///
    /// Only the latest lease of the installation is needed beyond the
    /// job's own. An installation holds one current lease at a time, so
    /// its leases are claimed one after another, and each claim waited for
    /// the lease before it: once the latest is settled, so is every
    /// earlier one. That holds for leases claimed under this rule. Leases
    /// that a store written before Step 4f holds for one installation at
    /// the same time are not all listed here; the controller's container
    /// reconcile stops their containers.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn leases_before_claim(&self, job: &str) -> Result<Vec<Lease>, DatabaseError> {
        if self.schema < STEP7_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let mut leases = query_leases(&self.conn, &job_leases_sql(), [job])?;
        let Some(found) = fetch_job(&self.conn, job)? else {
            return Ok(leases);
        };
        let latest = query_leases(&self.conn, &latest_lease_sql(), [found.installation_id()])?;
        leases.extend(latest.into_iter().filter(|lease| lease.job_id != job));
        Ok(leases)
    }

    /// Lists every current (`claimed` or `started`) lease, by lease ID.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn current_leases(&self) -> Result<Vec<Lease>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT {LEASE_COLUMNS} FROM lease l WHERE l.state IN ('claimed', 'started') \
             ORDER BY l.id"
        );
        query_leases(&self.conn, &sql, [])
    }

    /// Lists an owner's current leases, by lease ID.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn current_leases_of(&self, owner: DidNostr) -> Result<Vec<Lease>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT {LEASE_COLUMNS} FROM lease l \
             WHERE l.owner = ?1 AND l.state IN ('claimed', 'started') ORDER BY l.id"
        );
        query_leases(&self.conn, &sql, [owner.to_string()])
    }

    /// Returns the number of current leases `owner` holds: what
    /// `runner.max_concurrent_jobs_per_tenant` bounds.
    /// [`claim_lease`](Self::claim_lease) counts again in its own
    /// transaction.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn current_lease_count_of(&self, owner: DidNostr) -> Result<u64, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(0);
        }
        current_lease_count_of(&self.conn, owner)
    }

    /// Returns the number of current leases: what
    /// `runner.max_concurrent_jobs` bounds. [`claim_lease`](Self::claim_lease)
    /// counts again in its own transaction.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn current_lease_count(&self) -> Result<u64, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(0);
        }
        current_lease_count(&self.conn)
    }

    /// Lists the current leases whose deadline is at or before `now`, by
    /// deadline: what [`expire_lease`](Self::expire_lease) with
    /// [`ExpiryCause::Deadline`] takes.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn leases_past_deadline(&self, now: UnixTime) -> Result<Vec<Lease>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT {LEASE_COLUMNS} FROM lease l \
             WHERE l.state IN ('claimed', 'started') AND l.deadline <= ?1 \
             ORDER BY l.deadline, l.id"
        );
        query_leases(&self.conn, &sql, [time_to_sql(now)?])
    }

    /// The proxy's lease view (plan Q13): every current lease, and every
    /// lease that `ended` (by a result or an exit) at or after
    /// `ended_since`, with the installation's key and the application's
    /// manifest joined in, by lease ID. The controller passes
    /// `now − 300 s`; the proxy serves only the result route on an `ended`
    /// lease, so a resubmitted result after a proxy restart reaches
    /// [`record_result`](Self::record_result). Revoked and expired leases
    /// leave the view at once.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn lease_view(&self, ended_since: UnixTime) -> Result<Vec<LeaseViewEntry>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT {LEASE_COLUMNS}, i.app_pk, a.id, a.manifest_json \
             FROM lease l \
             JOIN installation i ON i.id = l.installation_id \
             JOIN application a ON a.id = i.application_id \
             WHERE l.state IN ('claimed', 'started') \
                OR (l.state = 'ended' AND l.ended_at >= ?1) \
             ORDER BY l.id"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map([time_to_sql(ended_since)?], |row| {
                Ok(read_lease(row).and_then(|lease| {
                    let pk: Option<String> = row.get(14)?;
                    let pk = pk.ok_or(DatabaseError::corrupt("installation app_pk"))?;
                    Ok(LeaseViewEntry {
                        lease,
                        app_pk: did_from_sql(&pk)?,
                        application: row.get(15)?,
                        manifest_json: row.get(16)?,
                    })
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter().collect()
    }

    /// Returns `true` when a lease may still be launched: it is `claimed`,
    /// its job `running`, its installation `active` in the lease's
    /// generation, its owner `active` in it, its key enabled and not
    /// destroyed or pending destruction, and its application not
    /// `disabled`. The controller asks this under the owner's lock
    /// immediately before it opens a signing window and before it records
    /// `started`.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn lease_launchable(&self, lease: &str) -> Result<bool, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(false);
        }
        self.lease_authorised(lease, "claimed")
    }

    /// Whether a started worker still holds its owner's current authority.
    /// Also check the lease deadline before releasing a request or answer.
    ///
    /// # Errors
    /// Returns a database error if the lease or its authority cannot be read.
    pub fn lease_serving(&self, lease: &str) -> Result<bool, DatabaseError> {
        self.lease_authorised(lease, "started")
    }

    fn lease_authorised(&self, lease: &str, state: &str) -> Result<bool, DatabaseError> {
        let ok: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM lease l \
             JOIN job j ON j.id = l.job_id \
             JOIN installation i ON i.id = l.installation_id \
             JOIN member m ON m.did = i.owner \
             JOIN application a ON a.id = i.application_id \
             JOIN app_key k ON k.pk = i.app_pk \
             WHERE l.id = ?1 AND l.state = ?2 AND j.state = 'running' \
               AND i.state = 'active' AND i.generation = l.generation \
               AND m.state = 'active' AND m.generation = l.generation \
               AND a.state <> 'disabled' \
               AND k.enabled = 1 AND k.destroyed = 0 AND k.destroy_pending = 0)",
            params![lease, state],
            |row| row.get(0),
        )?;
        Ok(ok)
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}
