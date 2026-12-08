//! Calendar schedules: the cursor, missed runs and late jobs (Step 4f).
//!
//! A calendar installation carries a **cursor**: the last occurrence the
//! node considered, or the moment the schedule last started from (consent,
//! a schedule change, a resume). An occurrence is considered once: when it
//! lies after the cursor and at or before the node's time, and no job of
//! the installation is `pending` or `running`. Considering moves the cursor
//! to the latest such occurrence, in the transaction that makes the job, so
//! an occurrence never yields two jobs: not across a restart, and not when
//! the clock is set back, because the cursor and the job's unique
//! (installation, period) key both refuse it.
//!
//! | What happens | Cursor | Job | Audit |
//! |---|---|---|---|
//! | Occurrences passed, no job in progress, policy `run_latest` | the latest | one, for the latest | `job.created`; `schedule.missed` when others were passed over |
//! | The same, policy `skip` | the latest | one, if the latest is at most 300 s old | as above; the latest counts as passed over when stale |
//! | Occurrences passed while a job is `pending` or `running` | unchanged | none | none; the rule above applies when the job ends, reason `overlap` |
//! | The owner is resumed after a suspension ([`after_owner_resumed`]) | just before the latest, or the latest when it will not run | none here; the scheduler's next pass makes it | `schedule.missed`, reason `suspended` |
//! | The owner resumes the installation after a restore ([`restart_cursor`]) | the request's time | none | `schedule.missed`, reason `key_disabled` |
//! | A `skip` job waits more than 300 s for its first lease | — | `skipped`, outcome `late` | `job.skipped` |
//!
//! No row is written for a passed-over occurrence: one `schedule.missed`
//! record carries the first, the last and the count, counted to
//! [`MISSED_COUNT_CAP`] and then marked `more`.

use rusqlite::{params, Connection};
use stratum_node_core::{
    CalendarSchedule, DidNostr, MissedPolicy, Occurrences, UnixTime, MISSED_COUNT_CAP,
    MISSED_GRACE_SECS,
};

use crate::audit::{self, action, Actor, AuditDetail};
use crate::db::{time_to_sql, to_sql_int, DatabaseError};
use crate::error::JobError;
use crate::installation::{
    fetch_installation, installation_detail, query_installations, Installation, InstallationState,
    INSTALLATION_SELECT,
};
use crate::job::{
    fetch_job, has_job_in_progress, insert_job, job_detail, job_for_period, query_jobs,
    require_runnable, Job, JobOrigin, JobState, NewJob, ResultKind, JOB_COLUMNS,
};
use crate::schema::DB_SCHEMA_VERSION;
use crate::store::Store;

/// The condition under which the scheduler considers a calendar
/// installation, over `installation i`, `member m`, `application a` and
/// `app_key k`.
pub(crate) const CALENDAR_DUE: &str = "i.state = 'active' AND i.schedule_cron IS NOT NULL \
     AND i.schedule_paused = 0 \
     AND m.state = 'active' AND m.generation = i.generation \
     AND a.state <> 'disabled' \
     AND k.enabled = 1 AND k.destroyed = 0 AND k.destroy_pending = 0";

/// Why occurrences of a calendar schedule passed without a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MissedReason {
    /// Nothing considered them in time: the controller was down, or its
    /// clock was stepped forward.
    Downtime,
    /// An earlier job of the installation was still `pending` or `running`
    /// when the first of them fell.
    Overlap,
    /// The owner was suspended.
    Suspended,
    /// The installation's key was disabled after a restore, until the
    /// owner resumed it.
    KeyDisabled,
}

impl MissedReason {
    /// Returns the reason as the `schedule.missed` record names it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Downtime => "downtime",
            Self::Overlap => "overlap",
            Self::Suspended => "suspended",
            Self::KeyDisabled => "key_disabled",
        }
    }
}

/// The occurrences one `schedule.missed` record covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MissedRun {
    /// The earliest occurrence passed over.
    pub first: UnixTime,
    /// The latest occurrence passed over.
    pub last: UnixTime,
    /// How many were passed over, counted to [`MISSED_COUNT_CAP`].
    pub count: u64,
    /// `true` when more than `count` were passed over.
    pub more: bool,
    /// Why.
    pub reason: MissedReason,
}

/// What [`Store::consider_calendar`] did for one installation.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CalendarPass {
    /// Nothing to consider: no occurrence since the cursor, or the
    /// installation is not one the scheduler runs now. Nothing was
    /// written.
    Idle,
    /// Occurrences have passed, but a job of the installation is `pending`
    /// or `running`: the cursor did not move and nothing was written.
    Waiting,
    /// The cursor moved to the latest occurrence.
    Moved {
        /// The job made for the latest occurrence, when one was made now.
        job: Option<Box<Job>>,
        /// The record of the occurrences passed over, when any were.
        missed: Option<MissedRun>,
    },
}

/// What considering a span of occurrences comes to.
struct Considered {
    /// The occurrence to make a job for, if one is to run.
    run: Option<UnixTime>,
    /// The occurrences passed over, if any.
    passed: Option<(UnixTime, UnixTime, u64, bool)>,
    /// The latest occurrence in the span.
    latest: UnixTime,
}

/// Applies the missed-run rule to the occurrences of `schedule` after
/// `cursor` and at or before `now`. `None` when the span holds none.
fn consider(
    schedule: &CalendarSchedule,
    policy: MissedPolicy,
    cursor: UnixTime,
    now: UnixTime,
) -> Option<Considered> {
    // One more than the cap is counted, so that "exactly the cap passed
    // over, and the latest runs" is told from "more than the cap".
    let Occurrences {
        first,
        last: latest,
        count,
        more,
    } = schedule.occurrences_between(cursor, now, MISSED_COUNT_CAP + 1)?;
    let fresh = now.as_secs().saturating_sub(latest.as_secs()) <= MISSED_GRACE_SECS;
    let runs = policy == MissedPolicy::RunLatest || fresh;
    // How many occurrences are passed over: all of them, or all but the
    // latest when it runs. `None` when that is more than was counted.
    let passed_over = if more {
        None
    } else if runs {
        Some(count - 1)
    } else {
        Some(count)
    };
    let passed = match passed_over {
        Some(0) => None,
        over => {
            let last = if runs {
                schedule
                    .latest_at_or_before(UnixTime::from_secs(latest.as_secs().saturating_sub(1)))
                    .unwrap_or(first)
            } else {
                latest
            };
            let capped = over.is_none_or(|n| n > MISSED_COUNT_CAP);
            Some((
                first,
                last,
                over.map_or(MISSED_COUNT_CAP, |n| n.min(MISSED_COUNT_CAP)),
                capped,
            ))
        }
    };
    Some(Considered {
        run: runs.then_some(latest),
        passed,
        latest,
    })
}

/// Appends one `schedule.missed` record for `installation`.
fn append_missed(
    tx: &Connection,
    installation: &Installation,
    missed: &MissedRun,
    now: UnixTime,
) -> Result<(), DatabaseError> {
    let mut detail = installation_detail(&AuditDetail::new(), installation);
    detail.insert("first".to_owned(), missed.first.as_secs().to_string());
    detail.insert("last".to_owned(), missed.last.as_secs().to_string());
    detail.insert("count".to_owned(), missed.count.to_string());
    if missed.more {
        detail.insert("more".to_owned(), "true".to_owned());
    }
    detail.insert("reason".to_owned(), missed.reason.as_str().to_owned());
    detail.insert(
        "policy".to_owned(),
        installation.missed().as_str().to_owned(),
    );
    audit::append(tx, now, Actor::System, action::SCHEDULE_MISSED, &detail)?;
    Ok(())
}

/// Sets an `active` installation's cursor.
fn set_cursor(tx: &Connection, id: &str, cursor: UnixTime) -> Result<(), DatabaseError> {
    tx.execute(
        "UPDATE installation SET schedule_cursor = ?2 \
         WHERE id = ?1 AND state = 'active' AND schedule_cron IS NOT NULL",
        params![id, time_to_sql(cursor)?],
    )?;
    Ok(())
}

/// The cursor of an `active` calendar installation: the stored one, or its
/// activation time for a row that has none.
fn cursor_of(installation: &Installation) -> Option<UnixTime> {
    installation
        .schedule_cursor()
        .or_else(|| installation.activated_at())
}

/// Starts a calendar installation's schedule again from `now`, inside the
/// caller's transaction: every occurrence since the cursor is passed over
/// (one `schedule.missed` with `reason`, unless the schedule is paused or
/// none fell) and the cursor becomes `now`, so nothing earlier ever runs,
/// whatever the policy. Does nothing for an installation without a
/// calendar schedule or one that is not `active`.
pub(crate) fn restart_cursor(
    tx: &Connection,
    installation: &Installation,
    reason: MissedReason,
    now: UnixTime,
) -> Result<(), DatabaseError> {
    let Some(schedule) = installation.calendar_schedule()? else {
        return Ok(());
    };
    if installation.state() != InstallationState::Active {
        return Ok(());
    }
    if !installation.schedule_paused() {
        let passed = cursor_of(installation)
            .and_then(|cursor| schedule.occurrences_between(cursor, now, MISSED_COUNT_CAP));
        if let Some(found) = passed {
            let missed = MissedRun {
                first: found.first,
                last: found.last,
                count: found.count,
                more: found.more,
                reason,
            };
            append_missed(tx, installation, &missed, now)?;
        }
    }
    set_cursor(tx, installation.id(), now)
}

/// Brings the calendar schedules of `(owner, generation)` up to `now` after
/// a suspension, inside the caller's `resume_member` transaction.
///
/// For each `active`, unpaused calendar installation with occurrences
/// since its cursor: the ones that will not run are counted in one
/// `schedule.missed` (reason `suspended`), and the cursor is left just
/// before the latest when the policy lets it run (so the scheduler's next
/// pass makes exactly that job) or on the latest when it does not. The job
/// is the scheduler's to make: this transaction draws no identifier.
pub(crate) fn after_owner_resumed(
    tx: &Connection,
    owner: DidNostr,
    generation: u64,
    now: UnixTime,
) -> Result<(), DatabaseError> {
    let sql = format!(
        "{INSTALLATION_SELECT} WHERE i.owner = ?1 AND i.generation = ?2 AND i.state = 'active' \
         AND i.schedule_cron IS NOT NULL AND i.schedule_paused = 0 ORDER BY i.created_at, i.id"
    );
    let installations = query_installations(
        tx,
        &sql,
        params![owner.to_string(), to_sql_int(generation)?],
    )?;
    for installation in installations {
        let (Some(schedule), Some(cursor)) =
            (installation.calendar_schedule()?, cursor_of(&installation))
        else {
            continue;
        };
        let Some(found) = consider(&schedule, installation.missed(), cursor, now) else {
            continue;
        };
        let Some((first, last, count, more)) = found.passed else {
            continue;
        };
        let missed = MissedRun {
            first,
            last,
            count,
            more,
            reason: MissedReason::Suspended,
        };
        append_missed(tx, &installation, &missed, now)?;
        // `last` is the occurrence before the one that will run, or the
        // latest itself when nothing will.
        set_cursor(tx, installation.id(), last)?;
    }
    Ok(())
}

/// Whether `job` is a calendar job under the `skip` policy that never had
/// a lease and whose scheduled time is more than [`MISSED_GRACE_SECS`]
/// before `now`: one to record `skipped`, not to claim.
pub(crate) fn is_late(
    conn: &Connection,
    job: &Job,
    installation: &Installation,
    now: UnixTime,
) -> Result<bool, DatabaseError> {
    let Some(occurrence) = job.scheduled_for() else {
        return Ok(false);
    };
    if installation.missed() != MissedPolicy::Skip
        || now.as_secs().saturating_sub(occurrence.as_secs()) <= MISSED_GRACE_SECS
    {
        return Ok(false);
    }
    let leased: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM lease WHERE job_id = ?1)",
        [job.id()],
        |row| row.get(0),
    )?;
    Ok(!leased)
}

/// Whether a job of `installation` was `pending` or `running` at `time`
/// and has ended since: what makes a passed occurrence an overlap.
fn job_spanned(
    conn: &Connection,
    installation: &str,
    time: UnixTime,
) -> Result<bool, DatabaseError> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM job \
         WHERE installation_id = ?1 AND created_at <= ?2 AND updated_at >= ?2)",
        params![installation, time_to_sql(time)?],
        |row| row.get(0),
    )?)
}

/// Whether the installation's key is enabled: attached, not destroyed and
/// not pending destruction.
fn key_enabled(conn: &Connection, installation: &Installation) -> Result<bool, DatabaseError> {
    let Some(pk) = installation.app_pk() else {
        return Ok(false);
    };
    Ok(crate::app_key::fetch_app_key(conn, pk)?
        .is_some_and(|key| key.is_enabled() && !key.is_destroyed() && !key.is_destroy_pending()))
}

impl Store {
    /// Considers a calendar installation's occurrences up to `now`
    /// (scheduler; Step 4f), in one immediate transaction.
    ///
    /// The installation must still be one the scheduler runs
    /// ([`calendar_installations`](Self::calendar_installations)): `active`
    /// with an unpaused calendar schedule, its owner `active` in its
    /// generation, its application not `disabled`, its key enabled.
    /// Otherwise, or when no occurrence lies after the cursor and at or
    /// before `now` (which is also the case after the clock is set back),
    /// the answer is [`CalendarPass::Idle`] and nothing is written.
    ///
    /// While a job of the installation is `pending` or `running` the
    /// answer is [`CalendarPass::Waiting`]: the cursor does not move, so
    /// the occurrences are considered when that job ends.
    ///
    /// Otherwise the cursor moves to the latest occurrence and, in the same
    /// transaction:
    ///
    /// - a job is made for the latest occurrence, `pending`, with
    ///   `scheduled_for` set and its period the occurrence in minutes since
    ///   the epoch (`job.created`, actor `system`), under `run_latest`
    ///   always and under `skip` only if the occurrence is at most 300 s
    ///   old. If the period already has a job (a member's `run` in that
    ///   minute) none is made;
    /// - when any occurrence was passed over, one `schedule.missed` is
    ///   appended with the first, the last, the count (to 1 000, then
    ///   `more`), the policy and the reason: `overlap` when a job of the
    ///   installation was in progress when the first of them fell,
    ///   `downtime` otherwise.
    ///
    /// `job_id` is the identifier for the job, drawn by the caller; it is
    /// unused when no job is made.
    ///
    /// # Errors
    ///
    /// [`JobError::InvalidId`], [`JobError::JobExists`] (the identifier is
    /// used by another job) and [`JobError::Database`]; each writes
    /// nothing.
    pub fn consider_calendar(
        &mut self,
        installation: &str,
        job_id: &str,
        now: UnixTime,
    ) -> Result<CalendarPass, JobError> {
        let tx = self.write()?;
        let found = match require_runnable(&tx, installation, None) {
            Ok(found) => found,
            Err(JobError::Database(err)) => return Err(err.into()),
            Err(_) => return Ok(CalendarPass::Idle),
        };
        let Some(schedule) = found.calendar_schedule()? else {
            return Ok(CalendarPass::Idle);
        };
        if found.schedule_paused() || !key_enabled(&tx, &found)? {
            return Ok(CalendarPass::Idle);
        }
        let Some(cursor) = cursor_of(&found) else {
            return Ok(CalendarPass::Idle);
        };
        let Some(considered) = consider(&schedule, found.missed(), cursor, now) else {
            return Ok(CalendarPass::Idle);
        };
        if has_job_in_progress(&tx, installation)? {
            return Ok(CalendarPass::Waiting);
        }
        set_cursor(&tx, installation, considered.latest)?;
        let job = match considered.run {
            Some(occurrence) => {
                let period = CalendarSchedule::period_of(occurrence);
                if job_for_period(&tx, installation, period)?.is_some() {
                    None
                } else {
                    Some(Box::new(insert_job(
                        &tx,
                        &NewJob {
                            id: job_id.to_owned(),
                            installation: installation.to_owned(),
                            period,
                        },
                        &found,
                        JobState::Pending,
                        JobOrigin {
                            actor: Actor::System,
                            base: &AuditDetail::new(),
                            scheduled_for: Some(occurrence),
                        },
                        now,
                    )?))
                }
            }
            None => None,
        };
        let missed = match considered.passed {
            Some((first, last, count, more)) => {
                let reason = if job_spanned(&tx, installation, first)? {
                    MissedReason::Overlap
                } else {
                    MissedReason::Downtime
                };
                let missed = MissedRun {
                    first,
                    last,
                    count,
                    more,
                    reason,
                };
                append_missed(&tx, &found, &missed, now)?;
                Some(missed)
            }
            None => None,
        };
        tx.commit()?;
        Ok(CalendarPass::Moved { job, missed })
    }

    /// Records as `skipped`, with the outcome `late`, every `pending`
    /// calendar job whose installation's policy is `skip`, that has never
    /// had a lease, and whose scheduled time is more than 300 s before
    /// `now` (scheduler; Step 4f): the node was too full to start it in
    /// time, and the policy says a late run must not happen. One immediate
    /// transaction; each job gets `job.skipped` (actor `system`, `outcome
    /// = late`) and no lease. A job that was claimed in time and waits for
    /// a retry is left alone. Returns the jobs skipped.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn skip_late_jobs(&mut self, now: UnixTime) -> Result<Vec<Job>, DatabaseError> {
        if self.schema < DB_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let Some(cutoff) = now.as_secs().checked_sub(MISSED_GRACE_SECS) else {
            return Ok(Vec::new());
        };
        let tx = self.write()?;
        let sql = format!(
            "SELECT {JOB_COLUMNS} FROM job j JOIN installation i ON i.id = j.installation_id \
             WHERE j.state = 'pending' AND j.scheduled_for IS NOT NULL AND j.scheduled_for < ?1 \
               AND i.schedule_missed = 'skip' \
               AND NOT EXISTS (SELECT 1 FROM lease l WHERE l.job_id = j.id) \
             ORDER BY j.created_at, j.id"
        );
        let late = query_jobs(&tx, &sql, [to_sql_int(cutoff)?])?;
        let mut skipped = Vec::with_capacity(late.len());
        for job in late {
            let changed = tx.execute(
                "UPDATE job SET state = 'skipped', outcome = ?2, next_eligible_at = NULL, \
                 updated_at = ?3 WHERE id = ?1 AND state = 'pending' \
                   AND NOT EXISTS (SELECT 1 FROM lease WHERE lease.job_id = job.id)",
                params![job.id(), ResultKind::Late.as_str(), time_to_sql(now)?],
            )?;
            if changed != 1 {
                continue;
            }
            let updated = fetch_job(&tx, job.id())?.ok_or(DatabaseError::corrupt("job"))?;
            let owner = fetch_installation(&tx, updated.installation_id())?
                .ok_or(DatabaseError::corrupt("installation"))?
                .owner();
            let mut detail = job_detail(&AuditDetail::new(), &updated, owner);
            detail.insert("outcome".to_owned(), ResultKind::Late.as_str().to_owned());
            audit::append(&tx, now, Actor::System, action::JOB_SKIPPED, &detail)?;
            skipped.push(updated);
        }
        tx.commit()?;
        Ok(skipped)
    }
}
