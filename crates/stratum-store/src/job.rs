//! Jobs: one run of one installation for one period (Step 3b-2).
//!
//! | From | To | By | Audit |
//! |---|---|---|---|
//! | — | `pending` | [`Store::create_job`] (scheduler, an interval period), [`Store::consider_calendar`] (scheduler, a calendar occurrence), [`Store::run_installation`] (the member's `run`) | `job.created` |
//! | `pending` with no lease | `skipped`, outcome `late` | [`Store::skip_late_jobs`] (scheduler: a calendar job under the `skip` policy not claimed within 300 s) | `job.skipped` |
//! | — or `pending` with no lease | `skipped` | [`Store::skip_periods`] (scheduler) | `job.skipped` |
//! | `pending` | `running` | [`Store::claim_lease`] | `lease.claimed` |
//! | `running` | `succeeded`, `conflict`, `failed` | [`Store::record_result`] | `job.succeeded`, `job.conflict`, `lease.ended` + `job.failed` |
//! | `running` | `pending`, `failed` | [`Store::end_lease_without_result`], [`Store::expire_lease`], [`Store::expire_leases_after_restore`] | `lease.ended` / `lease.expired`, `job.failed` when final |
//! | `pending` | `failed` | [`Store::fail_job_above_ceiling`] (launch: the manifest asks for a limit above a lowered ceiling), [`Store::fail_job_workspace_unavailable`] (the scheduler: the owner has no workspace slot a job may mount) | `job.failed` |
//! | `running` | `failed` | [`Store::expire_lease`] with [`ExpiryCause::WorkspaceRefused`](crate::ExpiryCause::WorkspaceRefused) (the runner refused the create for its workspace) | `lease.expired`, `job.failed` |
//! | `pending`, `running` | `cancelled` | withdrawal, suspension, application disable, removal | `job.cancelled` |
//!
//! One job exists per (installation, period): the schema's `UNIQUE`
//! constraint, and a create for a period that has a job returns
//! [`JobCreate::Existing`] and writes nothing. A job carries the generation
//! of its installation. An interval job's period counts intervals from the
//! installation's anchor; a calendar job's period is its occurrence in
//! whole minutes since the Unix epoch, and the job records the occurrence
//! as `scheduled_for`. An attempt counts once its container has started
//! ([`Store::start_lease`]); a job gets at most [`MAX_ATTEMPTS`].

use std::fmt;
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension, Row};
use stratum_node_core::{DidNostr, OperationId, UnixTime};

use crate::application::{fetch_application, is_record_id, ApplicationState};
use crate::audit::{self, action, Actor, AuditDetail};
use crate::db::{
    bytes32_from_sql, from_sql_int, time_from_sql, time_to_sql, to_sql_int, DatabaseError,
};
use crate::error::JobError;
use crate::installation::{fetch_installation, Installation, InstallationState};
use crate::membership::member;
use crate::mutation::{self, Mutation, Outcome, ReplayCheck, StoredResponse};
use crate::schema::{DB_SCHEMA_VERSION, STEP4_SCHEMA_VERSION};
use crate::store::{mutation_detail, Store};
use stratum_node_core::MemberState;

/// The most attempts a job gets (contract "Job, attempt and lease").
pub const MAX_ATTEMPTS: u64 = 3;

/// The wait before the next attempt after an attempt ended or expired with
/// fewer than two attempts counted.
pub const FIRST_RETRY_DELAY: Duration = Duration::from_secs(30);

/// The wait before the third attempt.
pub const SECOND_RETRY_DELAY: Duration = Duration::from_secs(120);

/// The state of a job, as the schema's `CHECK` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum JobState {
    /// Waiting for a lease.
    Pending,
    /// Holds a current lease.
    Running,
    /// A result `created` or `existing` was recorded.
    Succeeded,
    /// Out of attempts, or a result that ends the job at once.
    Failed,
    /// Cancelled by withdrawal, suspension, application disable or removal.
    Cancelled,
    /// A result `conflict` was recorded.
    Conflict,
    /// The scheduler skipped the period.
    Skipped,
}

impl JobState {
    /// Every state, in the schema's order.
    pub const ALL: [Self; 7] = [
        Self::Pending,
        Self::Running,
        Self::Succeeded,
        Self::Failed,
        Self::Cancelled,
        Self::Conflict,
        Self::Skipped,
    ];

    /// Returns the stored and wire name of this state.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Conflict => "conflict",
            Self::Skipped => "skipped",
        }
    }

    pub(crate) fn parse(text: &str) -> Result<Self, DatabaseError> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == text)
            .ok_or_else(|| DatabaseError::corrupt("job state"))
    }

    /// Returns `true` for a state no transition leaves.
    pub const fn is_terminal(self) -> bool {
        !matches!(self, Self::Pending | Self::Running)
    }
}

impl fmt::Display for JobState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What a job's last attempt came to (`job.outcome`): one of the five
/// outcomes a job reports through the proxy (`outcome` in the result body,
/// [`ResultKind::REPORTED`]), or one of the four the controller records
/// itself ([`LimitsNotApplied`](Self::LimitsNotApplied),
/// [`LimitAboveCeiling`](Self::LimitAboveCeiling),
/// [`WorkspaceUnavailable`](Self::WorkspaceUnavailable),
/// [`Late`](Self::Late)), which [`Store::record_result`] refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ResultKind {
    /// The job created its result resource.
    Created,
    /// The result resource existed with this installation and period.
    Existing,
    /// The result resource existed and did not match.
    Conflict,
    /// The pod refused the write with 507.
    InsufficientStorage,
    /// The pod refused the write because the grant does not cover it.
    NotGranted,
    /// The runner killed the container because its cgroup limits were
    /// missing or different; the attempt failed
    /// ([`ExpiryCause::LimitsNotApplied`](crate::ExpiryCause::LimitsNotApplied)).
    /// Never reported by a job.
    LimitsNotApplied,
    /// The job was failed without a launch: its application's manifest
    /// asks for a limit above the node's current ceiling
    /// ([`Store::fail_job_above_ceiling`]). Never reported by a job.
    LimitAboveCeiling,
    /// The job was failed because its installation asks for a workspace
    /// and no slot could be mounted: the owner holds none, it is
    /// `wipe_pending` or `quarantined`
    /// ([`Store::fail_job_workspace_unavailable`]), or the runner refused
    /// the create for it
    /// ([`ExpiryCause::WorkspaceRefused`](crate::ExpiryCause::WorkspaceRefused)).
    /// Never reported by a job.
    WorkspaceUnavailable,
    /// The job was skipped without a lease: it is a calendar job whose
    /// installation's policy is `skip`, and no lease was claimed within
    /// 300 s of its scheduled time ([`Store::skip_late_jobs`]). Never
    /// reported by a job.
    Late,
}

impl ResultKind {
    /// Every outcome, reported or recorded by the controller.
    pub const ALL: [Self; 9] = [
        Self::Created,
        Self::Existing,
        Self::Conflict,
        Self::InsufficientStorage,
        Self::NotGranted,
        Self::LimitsNotApplied,
        Self::LimitAboveCeiling,
        Self::WorkspaceUnavailable,
        Self::Late,
    ];

    /// The outcomes a job may report through the proxy.
    pub const REPORTED: [Self; 5] = [
        Self::Created,
        Self::Existing,
        Self::Conflict,
        Self::InsufficientStorage,
        Self::NotGranted,
    ];

    /// Returns the stored and wire name of this outcome.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Existing => "existing",
            Self::Conflict => "conflict",
            Self::InsufficientStorage => "insufficient_storage",
            Self::NotGranted => "not_granted",
            Self::LimitsNotApplied => "limits_not_applied",
            Self::LimitAboveCeiling => "limit_above_ceiling",
            Self::WorkspaceUnavailable => "workspace_unavailable",
            Self::Late => "late",
        }
    }

    /// Returns `true` for an outcome a job may report through the proxy
    /// ([`REPORTED`](Self::REPORTED)).
    pub const fn is_reported(self) -> bool {
        !matches!(
            self,
            Self::LimitsNotApplied
                | Self::LimitAboveCeiling
                | Self::WorkspaceUnavailable
                | Self::Late
        )
    }

    pub(crate) fn parse(text: &str) -> Result<Self, DatabaseError> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == text)
            .ok_or_else(|| DatabaseError::corrupt("job outcome"))
    }

    /// Returns `true` when the result names a resource, with its SHA-256
    /// and length (`created`, `existing`, `conflict`).
    pub const fn names_resource(self) -> bool {
        matches!(self, Self::Created | Self::Existing | Self::Conflict)
    }

    /// The job state a reported outcome leads to: `succeeded` for
    /// `created` and `existing`, `conflict` for `conflict`, and `failed` at
    /// once for `insufficient_storage` and `not_granted`. Of the outcomes
    /// the controller records, `late` is `skipped` and the others are
    /// `failed`.
    pub const fn job_state(self) -> JobState {
        match self {
            Self::Created | Self::Existing => JobState::Succeeded,
            Self::Conflict => JobState::Conflict,
            Self::InsufficientStorage
            | Self::NotGranted
            | Self::LimitsNotApplied
            | Self::LimitAboveCeiling
            | Self::WorkspaceUnavailable => JobState::Failed,
            Self::Late => JobState::Skipped,
        }
    }
}

impl fmt::Display for ResultKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A job to create: [`Store::create_job`], [`Store::run_installation`] and
/// [`Store::skip_periods`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewJob {
    /// The job's identifier: 32 lower-case hexadecimal characters from the
    /// operating system's generator.
    pub id: String,
    /// The installation.
    pub installation: String,
    /// The period.
    pub period: u64,
}

/// One stored job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    id: String,
    installation_id: String,
    period: u64,
    generation: u64,
    state: JobState,
    attempts: u64,
    next_eligible_at: Option<UnixTime>,
    outcome: Option<ResultKind>,
    result_resource: Option<String>,
    result_sha256: Option<[u8; 32]>,
    result_length: Option<u64>,
    exit_code: Option<i64>,
    created_at: UnixTime,
    updated_at: UnixTime,
    scheduled_for: Option<UnixTime>,
}

impl Job {
    /// Returns the job's identifier.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Returns the installation.
    pub fn installation_id(&self) -> &str {
        &self.installation_id
    }

    /// Returns the period.
    pub fn period(&self) -> u64 {
        self.period
    }

    /// Returns the generation of the installation the job was made in.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns the job's state.
    pub fn state(&self) -> JobState {
        self.state
    }

    /// Returns how many attempts have counted (started).
    pub fn attempts(&self) -> u64 {
        self.attempts
    }

    /// Returns the earliest time of the next attempt, if one is set.
    pub fn next_eligible_at(&self) -> Option<UnixTime> {
        self.next_eligible_at
    }

    /// Returns the reported outcome, once a result is recorded.
    pub fn outcome(&self) -> Option<ResultKind> {
        self.outcome
    }

    /// Returns the result resource's path, if the result named one.
    pub fn result_resource(&self) -> Option<&str> {
        self.result_resource.as_deref()
    }

    /// Returns the result resource's SHA-256, if the result named one.
    pub fn result_sha256(&self) -> Option<[u8; 32]> {
        self.result_sha256
    }

    /// Returns the result resource's length, if the result named one.
    pub fn result_length(&self) -> Option<u64> {
        self.result_length
    }

    /// Returns the exit code of the last attempt that exited without a
    /// result, if any.
    pub fn exit_code(&self) -> Option<i64> {
        self.exit_code
    }

    /// Returns when the job was created.
    pub fn created_at(&self) -> UnixTime {
        self.created_at
    }

    /// Returns when the job last changed.
    pub fn updated_at(&self) -> UnixTime {
        self.updated_at
    }

    /// Returns the calendar occurrence the scheduler made the job for;
    /// `None` for an interval period and for a member's `run`.
    pub fn scheduled_for(&self) -> Option<UnixTime> {
        self.scheduled_for
    }
}

/// What a job create found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum JobCreate {
    /// The job was created now, `pending`.
    Created(Job),
    /// A job already exists for the installation and period; nothing was
    /// written.
    Existing(Job),
}

impl JobCreate {
    /// Returns the job, created or existing.
    pub fn job(&self) -> &Job {
        match self {
            Self::Created(job) | Self::Existing(job) => job,
        }
    }
}

/// A job a transaction cancelled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRef {
    /// The job.
    pub job: String,
    /// Its installation.
    pub installation: String,
    /// The installation's owner.
    pub owner: DidNostr,
}

/// Job counts by state for one installation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JobCounts {
    /// `pending` jobs.
    pub pending: u64,
    /// `running` jobs.
    pub running: u64,
    /// `succeeded` jobs.
    pub succeeded: u64,
    /// `failed` jobs.
    pub failed: u64,
    /// `cancelled` jobs.
    pub cancelled: u64,
    /// `conflict` jobs.
    pub conflict: u64,
    /// `skipped` jobs.
    pub skipped: u64,
}

impl JobCounts {
    /// Returns the count for one state.
    pub fn get(&self, state: JobState) -> u64 {
        match state {
            JobState::Pending => self.pending,
            JobState::Running => self.running,
            JobState::Succeeded => self.succeeded,
            JobState::Failed => self.failed,
            JobState::Cancelled => self.cancelled,
            JobState::Conflict => self.conflict,
            JobState::Skipped => self.skipped,
        }
    }

    fn slot(&mut self, state: JobState) -> &mut u64 {
        match state {
            JobState::Pending => &mut self.pending,
            JobState::Running => &mut self.running,
            JobState::Succeeded => &mut self.succeeded,
            JobState::Failed => &mut self.failed,
            JobState::Cancelled => &mut self.cancelled,
            JobState::Conflict => &mut self.conflict,
            JobState::Skipped => &mut self.skipped,
        }
    }
}

/// The columns [`read_job`] reads, on a schema 7 file. Every query names
/// the table `j`.
pub(crate) const JOB_COLUMNS: &str = "j.id, j.installation_id, j.period, j.generation, j.state, \
     j.attempts, j.next_eligible_at, j.outcome, j.result_resource, j.result_sha256, \
     j.result_length, j.exit_code, j.created_at, j.updated_at, j.scheduled_for";

/// The same shape read from a schema 4 to 6 file opened read-only, which
/// has no `scheduled_for`.
const JOB_COLUMNS_BEFORE_V7: &str = "j.id, j.installation_id, j.period, j.generation, j.state, \
     j.attempts, j.next_eligible_at, j.outcome, j.result_resource, j.result_sha256, \
     j.result_length, j.exit_code, j.created_at, j.updated_at, NULL";

/// `SELECT … FROM job j` for a file at `schema`.
fn job_select(schema: u32) -> String {
    let columns = if schema < DB_SCHEMA_VERSION {
        JOB_COLUMNS_BEFORE_V7
    } else {
        JOB_COLUMNS
    };
    format!("SELECT {columns} FROM job j")
}

pub(crate) fn read_job(row: &Row<'_>) -> Result<Job, DatabaseError> {
    let state: String = row.get(4)?;
    let outcome: Option<String> = row.get(7)?;
    let sha: Option<Vec<u8>> = row.get(9)?;
    Ok(Job {
        id: row.get(0)?,
        installation_id: row.get(1)?,
        period: from_sql_int(row.get(2)?, "period")?,
        generation: from_sql_int(row.get(3)?, "generation")?,
        state: JobState::parse(&state)?,
        attempts: from_sql_int(row.get(5)?, "attempts")?,
        next_eligible_at: row
            .get::<_, Option<i64>>(6)?
            .map(time_from_sql)
            .transpose()?,
        outcome: outcome.as_deref().map(ResultKind::parse).transpose()?,
        result_resource: row.get(8)?,
        result_sha256: sha
            .as_deref()
            .map(|bytes| bytes32_from_sql(bytes, "result_sha256"))
            .transpose()?,
        result_length: row
            .get::<_, Option<i64>>(10)?
            .map(|value| from_sql_int(value, "result_length"))
            .transpose()?,
        exit_code: row.get(11)?,
        created_at: time_from_sql(row.get(12)?)?,
        updated_at: time_from_sql(row.get(13)?)?,
        scheduled_for: row
            .get::<_, Option<i64>>(14)?
            .map(time_from_sql)
            .transpose()?,
    })
}

pub(crate) fn fetch_job(conn: &Connection, id: &str) -> Result<Option<Job>, DatabaseError> {
    fetch_job_at(conn, DB_SCHEMA_VERSION, id)
}

/// [`fetch_job`] for a file at `schema`.
fn fetch_job_at(conn: &Connection, schema: u32, id: &str) -> Result<Option<Job>, DatabaseError> {
    let sql = format!("{} WHERE j.id = ?1", job_select(schema));
    conn.query_row(&sql, [id], |row| Ok(read_job(row)))
        .optional()?
        .transpose()
}

pub(crate) fn job_for_period(
    conn: &Connection,
    installation: &str,
    period: u64,
) -> Result<Option<Job>, DatabaseError> {
    let sql = format!(
        "{} WHERE j.installation_id = ?1 AND j.period = ?2",
        job_select(DB_SCHEMA_VERSION)
    );
    conn.query_row(&sql, params![installation, to_sql_int(period)?], |row| {
        Ok(read_job(row))
    })
    .optional()?
    .transpose()
}

pub(crate) fn query_jobs(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<Job>, DatabaseError> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map(params, |row| Ok(read_job(row)))?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter().collect()
}

/// The audit detail of a job record: target, installation, owner,
/// generation and period, and the occurrence of a calendar job.
pub(crate) fn job_detail(base: &AuditDetail, job: &Job, owner: DidNostr) -> AuditDetail {
    let mut detail = base.clone();
    detail.insert("target".to_owned(), job.id.clone());
    detail.insert("installation".to_owned(), job.installation_id.clone());
    detail.insert("owner".to_owned(), owner.to_string());
    detail.insert("generation".to_owned(), job.generation.to_string());
    detail.insert("period".to_owned(), job.period.to_string());
    if let Some(occurrence) = job.scheduled_for {
        detail.insert("scheduled_for".to_owned(), occurrence.as_secs().to_string());
    }
    detail
}

/// The earliest next attempt after an attempt ends at `now` with
/// `attempts` counted: 30 s after the first (or an uncounted one), 120 s
/// after the second.
pub(crate) fn next_eligible(now: UnixTime, attempts: u64) -> Result<UnixTime, DatabaseError> {
    let delay = if attempts >= 2 {
        SECOND_RETRY_DELAY
    } else {
        FIRST_RETRY_DELAY
    };
    now.as_secs()
        .checked_add(delay.as_secs())
        .map(UnixTime::from_secs)
        .ok_or_else(DatabaseError::out_of_range)
}

/// Checks that `installation` may get a new job: it exists, is `active`,
/// is in `generation`, and its owner is `active` in that generation.
pub(crate) fn require_runnable(
    tx: &Connection,
    installation: &str,
    generation: Option<u64>,
) -> Result<Installation, JobError> {
    let found = fetch_installation(tx, installation)?.ok_or(JobError::UnknownInstallation)?;
    if generation.is_some_and(|generation| generation != found.generation()) {
        return Err(JobError::GenerationMismatch);
    }
    if found.state() != InstallationState::Active {
        return Err(JobError::InstallationNotActive {
            state: found.state(),
        });
    }
    let owner = member(tx, found.owner())?.ok_or(JobError::MemberNotActive)?;
    if owner.state() != MemberState::Active || owner.generation() != found.generation() {
        return Err(JobError::MemberNotActive);
    }
    if fetch_application(tx, found.application_id())?
        .is_some_and(|app| app.state() == ApplicationState::Disabled)
    {
        return Err(JobError::ApplicationDisabled);
    }
    Ok(found)
}

/// Whether `installation` has a job that is `pending` or `running`.
pub(crate) fn has_job_in_progress(
    conn: &Connection,
    installation: &str,
) -> Result<bool, DatabaseError> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM job \
         WHERE installation_id = ?1 AND state IN ('pending', 'running'))",
        [installation],
        |row| row.get(0),
    )?)
}

/// Who makes a job, and for which calendar occurrence if any.
#[derive(Clone, Copy)]
pub(crate) struct JobOrigin<'a> {
    pub(crate) actor: Actor,
    pub(crate) base: &'a AuditDetail,
    /// The occurrence a scheduler-made calendar job is for.
    pub(crate) scheduled_for: Option<UnixTime>,
}

/// Inserts a job in `state` (`pending` or `skipped`) and appends its
/// record, inside the caller's transaction.
pub(crate) fn insert_job(
    tx: &Connection,
    new: &NewJob,
    installation: &Installation,
    state: JobState,
    origin: JobOrigin<'_>,
    now: UnixTime,
) -> Result<Job, JobError> {
    let JobOrigin {
        actor,
        base,
        scheduled_for,
    } = origin;
    if !is_record_id(&new.id) {
        return Err(JobError::InvalidId);
    }
    if fetch_job(tx, &new.id)?.is_some() {
        return Err(JobError::JobExists);
    }
    let at = time_to_sql(now)?;
    tx.execute(
        "INSERT INTO job (id, installation_id, period, generation, state, attempts, \
         created_at, updated_at, scheduled_for) VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?6, ?7)",
        params![
            new.id,
            new.installation,
            to_sql_int(new.period)?,
            to_sql_int(installation.generation())?,
            state.as_str(),
            at,
            scheduled_for.map(time_to_sql).transpose()?
        ],
    )?;
    let job = fetch_job(tx, &new.id)?.ok_or(DatabaseError::corrupt("job"))?;
    let audit_action = if state == JobState::Skipped {
        action::JOB_SKIPPED
    } else {
        action::JOB_CREATED
    };
    let detail = job_detail(base, &job, installation.owner());
    audit::append(tx, now, actor, audit_action, &detail)?;
    Ok(job)
}

/// Job counts by state for one installation.
pub(crate) fn job_counts(
    conn: &Connection,
    installation: &str,
) -> Result<JobCounts, DatabaseError> {
    let mut stmt = conn.prepare_cached(
        "SELECT state, count(*) FROM job WHERE installation_id = ?1 GROUP BY state",
    )?;
    let rows = stmt
        .query_map([installation], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut counts = JobCounts::default();
    for (state, count) in rows {
        *counts.slot(JobState::parse(&state)?) = from_sql_int(count, "job count")?;
    }
    Ok(counts)
}

impl Store {
    /// Creates the job for an installation and period: `— → pending`, by
    /// the scheduler (or any internal caller acting as `actor`).
    ///
    /// In one immediate transaction: the installation must exist, be
    /// `active` and be in `generation`, and its owner must be `active` in
    /// that generation. If a job exists for the period it is returned as
    /// [`JobCreate::Existing`] and nothing is written. Otherwise the job is
    /// inserted `pending` with no attempts and `job.created` (target,
    /// installation, owner, generation, period) is appended.
    ///
    /// # Errors
    ///
    /// [`JobError::UnknownInstallation`], [`JobError::GenerationMismatch`],
    /// [`JobError::InstallationNotActive`], [`JobError::MemberNotActive`],
    /// [`JobError::InvalidId`], [`JobError::JobExists`] (the identifier is
    /// used by another job) and [`JobError::Database`].
    pub fn create_job(
        &mut self,
        new: &NewJob,
        generation: u64,
        actor: Actor,
        now: UnixTime,
    ) -> Result<JobCreate, JobError> {
        let tx = self.write()?;
        let installation = require_runnable(&tx, &new.installation, Some(generation))?;
        if let Some(existing) = job_for_period(&tx, &new.installation, new.period)? {
            return Ok(JobCreate::Existing(existing));
        }
        let job = insert_job(
            &tx,
            new,
            &installation,
            JobState::Pending,
            JobOrigin {
                actor,
                base: &AuditDetail::new(),
                scheduled_for: None,
            },
            now,
        )?;
        tx.commit()?;
        Ok(JobCreate::Created(job))
    }

    /// The member's `POST /api/v1/installations/{id}/run`: creates the job
    /// for the period named, or returns the existing one.
    ///
    /// In one immediate transaction: the replay check (the operation ID
    /// bound to `job.created` and the installation; the period is in the
    /// request digest), then the signer must be the installation's owner,
    /// the installation `active` and the owner `active` in its generation.
    /// An existing job for the period is returned as
    /// [`JobCreate::Existing`] with no audit record; a new one is inserted
    /// `pending` with `job.created` (actor the owner). In both cases
    /// `respond`'s response is stored.
    ///
    /// For a calendar installation (Step 4f) a new job is refused while
    /// another job of the installation is `pending` or `running`
    /// ([`JobError::InstallationBusy`], nothing written); the existing job
    /// of the period named is still returned, so a `run` in the minute of
    /// a scheduled occurrence answers with that occurrence's job. A paused
    /// schedule does not stop a `run`.
    ///
    /// # Errors
    ///
    /// [`JobError::UnknownInstallation`], [`JobError::NotOwner`],
    /// [`JobError::InstallationNotActive`], [`JobError::MemberNotActive`],
    /// [`JobError::InstallationBusy`],
    /// [`JobError::InvalidId`], [`JobError::JobExists`],
    /// [`JobError::OperationConflict`] and [`JobError::Database`].
    pub fn run_installation<F>(
        &mut self,
        mutation: &Mutation,
        new: &NewJob,
        respond: F,
    ) -> Result<Outcome<JobCreate>, JobError>
    where
        F: FnOnce(&JobCreate) -> StoredResponse,
    {
        let tx = self.write()?;
        let bound = mutation.bound_to(format!("installation:{}", new.installation));
        if let ReplayCheck::Replayed(stored) = mutation::check(&tx, &bound, action::JOB_CREATED)? {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let found =
            fetch_installation(&tx, &new.installation)?.ok_or(JobError::UnknownInstallation)?;
        if found.owner() != bound.actor() {
            return Err(JobError::NotOwner);
        }
        let installation = require_runnable(&tx, &new.installation, None)?;
        let value = if let Some(existing) = job_for_period(&tx, &new.installation, new.period)? {
            JobCreate::Existing(existing)
        } else {
            if installation.calendar().is_some() && has_job_in_progress(&tx, &new.installation)? {
                return Err(JobError::InstallationBusy);
            }
            JobCreate::Created(insert_job(
                &tx,
                new,
                &installation,
                JobState::Pending,
                JobOrigin {
                    actor: Actor::Principal(bound.actor()),
                    base: &mutation_detail(&bound),
                    scheduled_for: None,
                },
                bound.now(),
            )?)
        };
        let response = respond(&value);
        mutation::record(&tx, &bound, action::JOB_CREATED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh { value, response })
    }

    /// Records periods as `skipped` (scheduler): for each entry, a period
    /// with no job gets a new `skipped` job, and a `pending` job that has
    /// never had a lease becomes `skipped`; a period whose job has had a
    /// lease or is in any other state is left as it is.
    ///
    /// One immediate transaction for every entry. Each installation named
    /// must exist, be `active`, be in `generation`, with its owner `active`
    /// in it. Each skip appends `job.skipped` (actor `system`). Returns the
    /// jobs that became `skipped`.
    ///
    /// # Errors
    ///
    /// As for [`create_job`](Self::create_job); on any error nothing is
    /// written.
    pub fn skip_periods(
        &mut self,
        skips: &[NewJob],
        generation: u64,
        now: UnixTime,
    ) -> Result<Vec<Job>, JobError> {
        let tx = self.write()?;
        let mut skipped = Vec::new();
        for new in skips {
            let installation = require_runnable(&tx, &new.installation, Some(generation))?;
            match job_for_period(&tx, &new.installation, new.period)? {
                None => skipped.push(insert_job(
                    &tx,
                    new,
                    &installation,
                    JobState::Skipped,
                    JobOrigin {
                        actor: Actor::System,
                        base: &AuditDetail::new(),
                        scheduled_for: None,
                    },
                    now,
                )?),
                Some(job) if job.state == JobState::Pending => {
                    let changed = tx.execute(
                        "UPDATE job SET state = 'skipped', updated_at = ?2 \
                         WHERE id = ?1 AND state = 'pending' \
                           AND NOT EXISTS (SELECT 1 FROM lease WHERE lease.job_id = job.id)",
                        params![job.id, time_to_sql(now)?],
                    )?;
                    if changed == 1 {
                        let updated =
                            fetch_job(&tx, &job.id)?.ok_or(DatabaseError::corrupt("job"))?;
                        let detail =
                            job_detail(&AuditDetail::new(), &updated, installation.owner());
                        audit::append(&tx, now, Actor::System, action::JOB_SKIPPED, &detail)?;
                        skipped.push(updated);
                    }
                }
                Some(_) => {}
            }
        }
        tx.commit()?;
        Ok(skipped)
    }

    /// Reads one job.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn job(&self, id: &str) -> Result<Option<Job>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(None);
        }
        fetch_job_at(&self.conn, self.schema, id)
    }

    /// Lists an installation's jobs, newest period first
    /// (`GET /api/v1/installations/{id}/jobs`).
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn jobs_of(&self, installation: &str) -> Result<Vec<Job>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let sql = format!(
            "{} WHERE j.installation_id = ?1 ORDER BY j.period DESC",
            job_select(self.schema)
        );
        query_jobs(&self.conn, &sql, [installation])
    }

    /// Returns the highest period that has a job (in any state) for an
    /// installation, or `None` when it has none: the scheduler's "last
    /// seen" period.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn last_period(&self, installation: &str) -> Result<Option<u64>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(None);
        }
        let max: Option<i64> = self.conn.query_row(
            "SELECT max(period) FROM job WHERE installation_id = ?1",
            [installation],
            |row| row.get(0),
        )?;
        max.map(|value| from_sql_int(value, "period")).transpose()
    }

    /// Lists up to `limit` jobs a lease may be claimed for at `now`, in
    /// the order they are to be claimed: `pending`, eligible
    /// (`next_eligible_at` unset or at or before `now`), with attempts
    /// left, whose installation is `active` in the job's generation, whose
    /// owner is `active` in it, whose key is enabled and whose application
    /// is not `disabled`. A claim re-checks all of this in its own
    /// transaction.
    ///
    /// Three rules shape the list (Step 4f):
    ///
    /// - **One job of an installation at a time.** An installation that
    ///   holds a current lease is left out, and of several eligible jobs of
    ///   one installation only the oldest is listed.
    /// - **A share per member.** Each job listed takes a turn number: the
    ///   current leases its owner holds, plus its place among that owner's
    ///   listed jobs, oldest first. A job whose turn is above
    ///   `max_per_member` (`runner.max_concurrent_jobs_per_tenant`) is left
    ///   out, so a member at the cap does not crowd the list.
    /// - **Fewest leases first.** The list is ordered by turn, then by the
    ///   job's creation time: the member with the fewest current leases is
    ///   claimed for first, whichever job is older, and one member's
    ///   second job waits behind every other member's first.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn eligible_jobs(
        &self,
        now: UnixTime,
        limit: usize,
        max_per_member: u64,
    ) -> Result<Vec<Job>, DatabaseError> {
        if self.schema < DB_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let per_member = i64::try_from(max_per_member).unwrap_or(i64::MAX);
        let sql = format!(
            "WITH eligible AS ( \
               SELECT {JOB_COLUMNS}, i.owner AS owner_did, \
                      row_number() OVER (PARTITION BY j.installation_id \
                                         ORDER BY j.created_at, j.id) AS nth \
               FROM job j \
               JOIN installation i ON i.id = j.installation_id \
               JOIN member m ON m.did = i.owner \
               JOIN application a ON a.id = i.application_id \
               JOIN app_key k ON k.pk = i.app_pk \
               WHERE j.state = 'pending' \
                 AND (j.next_eligible_at IS NULL OR j.next_eligible_at <= ?1) \
                 AND j.attempts < ?2 \
                 AND i.state = 'active' AND i.generation = j.generation \
                 AND m.state = 'active' AND m.generation = i.generation \
                 AND a.state <> 'disabled' \
                 AND k.enabled = 1 AND k.destroyed = 0 AND k.destroy_pending = 0 \
                 AND NOT EXISTS (SELECT 1 FROM lease l \
                                 WHERE l.installation_id = j.installation_id \
                                   AND l.state IN ('claimed', 'started')) \
             ), ranked AS ( \
               SELECT e.*, \
                      (SELECT count(*) FROM lease l \
                       WHERE l.owner = e.owner_did AND l.state IN ('claimed', 'started')) \
                      + row_number() OVER (PARTITION BY e.owner_did \
                                           ORDER BY e.created_at, e.id) AS turn \
               FROM eligible e WHERE e.nth = 1 \
             ) \
             SELECT id, installation_id, period, generation, state, attempts, \
                    next_eligible_at, outcome, result_resource, result_sha256, result_length, \
                    exit_code, created_at, updated_at, scheduled_for \
             FROM ranked WHERE turn <= ?4 ORDER BY turn, created_at, id LIMIT ?3"
        );
        query_jobs(
            &self.conn,
            &sql,
            params![
                time_to_sql(now)?,
                to_sql_int(MAX_ATTEMPTS)?,
                limit,
                per_member
            ],
        )
    }

    /// Lists the `pending` jobs of an installation, oldest first.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn pending_jobs_of(&self, installation: &str) -> Result<Vec<Job>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let sql = format!(
            "{} WHERE j.installation_id = ?1 AND j.state = 'pending' ORDER BY j.created_at, j.id",
            job_select(self.schema)
        );
        query_jobs(&self.conn, &sql, [installation])
    }

    /// Fails a `pending` job that cannot be launched because its
    /// application's manifest asks for a limit above the node's current
    /// ceiling (contract "Containers and limits": launch refuses such a
    /// manifest, in case the ceiling was lowered since the approval).
    /// `pending → failed` with outcome
    /// [`ResultKind::LimitAboveCeiling`], no next attempt, and `job.failed`
    /// (actor `system`, `reason = limit_above_ceiling`, the attempts
    /// counted so far), in one immediate transaction. The caller checks the
    /// manifest; the store only guards the state.
    ///
    /// # Errors
    ///
    /// [`JobError::UnknownJob`], [`JobError::JobNotPending`] (nothing is
    /// written) and [`JobError::Database`].
    pub fn fail_job_above_ceiling(&mut self, job: &str, now: UnixTime) -> Result<Job, JobError> {
        self.fail_pending_job(job, ResultKind::LimitAboveCeiling, now)
    }

    /// Fails a `pending` job whose installation asks for a workspace the
    /// owner cannot be given now: the owner holds no slot in the job's
    /// generation, or the slot is `wipe_pending` or `quarantined` (the
    /// scheduler decides; a job whose slot is still `reserved` is left
    /// `pending`). `pending → failed` with outcome
    /// [`ResultKind::WorkspaceUnavailable`], no next attempt and no lease,
    /// and `job.failed` (actor `system`, `reason = workspace_unavailable`,
    /// the attempts counted so far), in one immediate transaction. The
    /// failure is visible to the owner and the job leaves the scheduler's
    /// window. The caller reads the slot; the store only guards the job's
    /// state.
    ///
    /// # Errors
    ///
    /// [`JobError::UnknownJob`], [`JobError::JobNotPending`] (nothing is
    /// written) and [`JobError::Database`].
    pub fn fail_job_workspace_unavailable(
        &mut self,
        job: &str,
        now: UnixTime,
    ) -> Result<Job, JobError> {
        self.fail_pending_job(job, ResultKind::WorkspaceUnavailable, now)
    }

    /// Fails a `pending` job that holds no current lease, with `outcome`
    /// as both its outcome and the `job.failed` record's reason.
    fn fail_pending_job(
        &mut self,
        job: &str,
        outcome: ResultKind,
        now: UnixTime,
    ) -> Result<Job, JobError> {
        let tx = self.write()?;
        let found = fetch_job(&tx, job)?.ok_or(JobError::UnknownJob)?;
        if found.state != JobState::Pending {
            return Err(JobError::JobNotPending { state: found.state });
        }
        let changed = tx.execute(
            "UPDATE job SET state = 'failed', outcome = ?2, next_eligible_at = NULL, \
             updated_at = ?3 WHERE id = ?1 AND state = 'pending' \
               AND NOT EXISTS (SELECT 1 FROM lease WHERE lease.job_id = job.id \
                               AND lease.state IN ('claimed', 'started'))",
            params![found.id, outcome.as_str(), time_to_sql(now)?],
        )?;
        if changed != 1 {
            return Err(JobError::JobNotPending { state: found.state });
        }
        let updated = fetch_job(&tx, job)?.ok_or(DatabaseError::corrupt("job"))?;
        let owner = fetch_installation(&tx, &updated.installation_id)?
            .ok_or(DatabaseError::corrupt("installation"))?
            .owner();
        let mut detail = job_detail(&AuditDetail::new(), &updated, owner);
        detail.insert("attempts".to_owned(), updated.attempts.to_string());
        detail.insert("reason".to_owned(), outcome.as_str().to_owned());
        audit::append(&tx, now, Actor::System, action::JOB_FAILED, &detail)?;
        tx.commit()?;
        Ok(updated)
    }
}

/// The operation ID text of a mutation, for key records.
pub(crate) fn operation_text(mutation: &Mutation) -> Option<String> {
    mutation
        .operation_id()
        .map(OperationId::as_str)
        .map(str::to_owned)
}
