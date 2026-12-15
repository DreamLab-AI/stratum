//! Schedules: the calendar cursor, interval periods, missed runs and late
//! jobs (Step 4f).
//!
//! One rule holds for every scheduled installation, calendar or interval:
//! **while a job of the installation is `pending` or `running`, the
//! scheduler makes no further job for it.** What falls due meanwhile is
//! considered when that job ends: at most the latest runs, and the rest are
//! counted in one `schedule.missed` record. No row is written for a
//! passed-over occurrence or period.
//!
//! # Calendar installations
//!
//! A calendar installation carries a **cursor**: the last occurrence the
//! node considered, or the moment the schedule last started from (consent,
//! a schedule change, a resume). An occurrence is considered once: when it
//! lies after the cursor and at or before the node's time, and no job of
//! the installation is `pending` or `running`. Considering moves the cursor
//! to the latest such occurrence, in the transaction that makes the job, so
//! an occurrence never yields two jobs: not across a restart, and not when
//! the clock is set back, because the job's unique (installation, period)
//! key refuses a second. The cursor refuses it too, but only while the clock
//! is set back by no more than `CLOCK_STEP_SLACK_SECS`: beyond that the
//! cursor is reset, and an occurrence with no job can get its one job when
//! its time comes again (SJ39).
//!
//! | What happens | Cursor | Job | Audit |
//! |---|---|---|---|
//! | Occurrences passed, no job in progress, policy `run_latest` | the latest | one, for the latest | `job.created`; `schedule.missed` when others were passed over |
//! | The same, policy `skip` | the latest | one, if the latest is at most 300 s old | as above; the latest counts as passed over when stale |
//! | Occurrences passed while a job is `pending` or `running` | unchanged | none | none; the rule above applies when the job ends, reason `overlap` |
//! | The owner is resumed after a suspension ([`after_owner_resumed`]) | the latest | one, for the latest, when the policy lets it run | `job.created`; `schedule.missed`, reason `suspended`, when others were passed over |
//! | The owner resumes the installation after a restore ([`restart_cursor`]) | the request's time (the floor is raised to it) | none | `schedule.missed`, reason `key_disabled` |
//! | A `skip` job waits more than 300 s for its first lease | — | `skipped`, outcome `late` | `job.skipped` |
//! | The cursor is more than 300 s after the node's time (the clock was stepped forward and back) | the node's time, or the floor when that is later and below the cursor | none | `schedule.cursor_reset` |
//! | The cursor and the floor are both more than 300 s after the node's time (a floor raised while the clock was stepped forward) | unchanged: the schedule is held until the clock is within 300 s of the cursor | none | one `schedule.cursor_held` per hold episode |
//!
//! One `schedule.missed` record carries the first, the last and the count,
//! counted to [`MISSED_COUNT_CAP`] and then marked `more`.
//!
//! # Interval installations
//!
//! An interval installation has no stored cursor: the highest period that
//! has a job is where it has got to ([`Store::consider_interval`]). When
//! periods have ended since, and no job of the installation is in
//! progress, the latest ended period gets a job and the earlier ones are
//! counted in one `schedule.missed` (with `first_period` and
//! `last_period`). A job whose period ends more than 300 s after the
//! node's time was made under a clock since set back, or by a member's
//! `run` for a period to come; it does not count as where the schedule has
//! got to, so it cannot stall the schedule until its time arrives.
//!
//! # Reads before writes
//!
//! The scheduler asks every second. Each question here is answered from a
//! read first; the write transaction is opened only when there is
//! something to write, and then decides again inside it.

use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};
use stratum_node_core::{
    CalendarSchedule, DidNostr, MissedPolicy, Occurrences, Schedule, UnixTime, MISSED_COUNT_CAP,
    MISSED_GRACE_SECS,
};

use crate::audit::{self, action, Actor, AuditDetail};
use crate::db::{from_sql_int, time_to_sql, to_sql_int, DatabaseError};
use crate::error::JobError;
use crate::installation::{
    fetch_installation, installation_detail, query_installations, Installation, InstallationState,
    INSTALLATION_SELECT,
};
use crate::job::{
    fetch_job, has_job_in_progress, insert_job, job_detail, job_for_period, query_jobs,
    require_runnable, Job, JobOrigin, NewJob, ResultKind, JOB_COLUMNS,
};
use crate::schema::STEP7_SCHEMA_VERSION;
use crate::store::Store;

/// How far past the node's time a schedule's position may lie before it is
/// taken to be left over from a stepped clock, in seconds.
///
/// A calendar cursor later than the node's time by more than this is set
/// back to the node's time ([`CalendarPass::Reset`]); an interval job whose
/// period ends later than this does not count as the schedule's position.
/// A smaller difference is left alone: the schedule is idle until the
/// clock catches up, which is at most this long.
pub const CLOCK_STEP_SLACK_SECS: u64 = 300;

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
    /// clock was stepped forward. For an interval installation it is also
    /// the reason for periods that ended while its owner was suspended or
    /// its application disabled: an interval keeps no cursor to tell them
    /// apart.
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

/// The occurrences one `schedule.missed` record covers. For an interval
/// installation an occurrence is the end of a period.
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
    /// The cursor lay more than [`CLOCK_STEP_SLACK_SECS`] after the node's
    /// time, as a clock stepped forward and back leaves it, and was set to
    /// the node's time (`schedule.cursor_reset`). No job was made; the
    /// schedule runs again from its next occurrence.
    Reset {
        /// The cursor as it was.
        from: UnixTime,
        /// The cursor now: the node's time, or the floor when that is
        /// later.
        to: UnixTime,
    },
    /// The cursor and the durable floor both lie more than
    /// [`CLOCK_STEP_SLACK_SECS`] after the node's time (the floor was raised
    /// while the clock was stepped forward, or the clock was stepped back
    /// past it). Nothing runs until the clock reaches `until`; one
    /// `schedule.cursor_held` record was written, and no second in this
    /// hold episode (a move, a reset or a schedule change starts a new one).
    Held {
        /// When the hold ends: 300 seconds before the cursor.
        until: UnixTime,
    },
}

/// What [`Store::consider_interval`] did for one installation.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum IntervalPass {
    /// No period has ended since the latest one with a job, or the
    /// installation is not one the scheduler runs now. Nothing was
    /// written.
    Idle,
    /// Periods have ended, but a job of the installation is `pending` or
    /// `running`: nothing was written, and they are considered when it
    /// ends.
    Waiting,
    /// The latest ended period got its job.
    Made {
        /// The job.
        job: Box<Job>,
        /// The record of the earlier ended periods passed over, when any
        /// were.
        missed: Option<MissedRun>,
        /// `true` when a job of the installation exists for a period that
        /// ends more than [`CLOCK_STEP_SLACK_SECS`] after the node's time
        /// and was left out of the reckoning.
        clock_stepped: bool,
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

/// Appends one `schedule.missed` record for `installation`. `periods` is
/// the first and last period passed over, for an interval installation.
fn append_missed(
    tx: &Connection,
    installation: &Installation,
    missed: &MissedRun,
    periods: Option<(u64, u64)>,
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
    if let Some((first, last)) = periods {
        detail.insert("first_period".to_owned(), first.to_string());
        detail.insert("last_period".to_owned(), last.to_string());
    } else {
        detail.insert(
            "policy".to_owned(),
            installation.missed().as_str().to_owned(),
        );
    }
    audit::append(tx, now, Actor::System, action::SCHEDULE_MISSED, &detail)?;
    Ok(())
}

/// The identifier of a job the store makes without a caller to draw one
/// (the catch-up job of an owner's resume): 32 hex digits from the
/// SHA-256 of the installation and the period, which are unique together.
fn derived_job_id(installation: &str, period: u64) -> String {
    use std::fmt::Write as _;

    let mut hasher = Sha256::new();
    hasher.update(b"stratum job of a resumed schedule\0");
    hasher.update(installation.as_bytes());
    hasher.update(b"\0");
    hasher.update(period.to_string().as_bytes());
    hasher.finalize()[..16]
        .iter()
        .fold(String::with_capacity(32), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

/// Makes the `pending` job of `occurrence` for a calendar installation,
/// unless its minute already has one (a member's `run`).
fn make_calendar_job(
    tx: &Connection,
    installation: &Installation,
    id: &str,
    occurrence: UnixTime,
    now: UnixTime,
) -> Result<Option<Box<Job>>, JobError> {
    let period = CalendarSchedule::period_of(occurrence);
    if job_for_period(tx, installation.id(), period)?.is_some() {
        return Ok(None);
    }
    let job = insert_job(
        tx,
        &NewJob {
            id: id.to_owned(),
            installation: installation.id().to_owned(),
            period,
        },
        installation,
        JobOrigin {
            actor: Actor::System,
            base: &AuditDetail::new(),
            scheduled_for: Some(occurrence),
        },
        now,
    )?;
    Ok(Some(Box::new(job)))
}

/// Sets an `active` installation's cursor.
fn set_cursor(tx: &Connection, id: &str, cursor: UnixTime) -> Result<(), DatabaseError> {
    tx.execute(
        "UPDATE installation SET schedule_cursor = ?2, schedule_hold_noted = NULL \
         WHERE id = ?1 AND state = 'active' AND schedule_cron IS NOT NULL",
        params![id, time_to_sql(cursor)?],
    )?;
    Ok(())
}

/// Sets an `active` installation's cursor and monotonically raises its
/// `schedule_floor` (used on explicit boundary transitions such as member
/// resume, so a backward clock step never re-opens suspended occurrences).
///
/// The floor only ever rises here: a floor already far ahead of `cursor`
/// (set while the clock was stepped forward) is kept, not replaced, so a
/// later backward step holds the schedule again instead of resetting it.
/// Only an owner's schedule change replaces a far floor. The hold note is
/// cleared, so the next hold is a new episode with its own record.
fn set_cursor_and_floor(tx: &Connection, id: &str, cursor: UnixTime) -> Result<(), DatabaseError> {
    let ts = time_to_sql(cursor)?;
    tx.execute(
        "UPDATE installation SET schedule_cursor = ?2, schedule_hold_noted = NULL, \
         schedule_floor = CASE WHEN schedule_floor IS NULL THEN ?2 ELSE max(schedule_floor, ?2) END \
         WHERE id = ?1 AND state = 'active' AND schedule_cron IS NOT NULL",
        params![id, ts],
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
/// none fell) and the cursor becomes `now`, so nothing earlier runs, whatever
/// the policy, and the durable floor is raised to `now` too. A later clock
/// step back of more than `CLOCK_STEP_SLACK_SECS` resets the cursor no
/// lower than the floor, unless the floor is itself that far ahead of the
/// clock (SJ39, SJ42). Does nothing for an installation without a calendar
/// schedule or one that is not `active`.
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
            append_missed(tx, installation, &missed, None, now)?;
        }
    }
    set_cursor_and_floor(tx, installation.id(), now)
}

/// Brings the calendar schedules of `(owner, generation)` up to `now` after
/// a suspension, inside the caller's `resume_member` transaction.
///
/// For each `active`, unpaused calendar installation with occurrences
/// since its cursor and no job in progress, the missed-run rule runs once,
/// here: the occurrences that will not run are counted in one
/// `schedule.missed` (reason `suspended`), the job for the latest is made
/// when the policy lets it run (`job.created`, actor `system`, with an
/// identifier derived from the installation and the period), and the
/// cursor moves to the latest. Nothing is left for the scheduler to
/// decide later, so a pass that comes late writes no second record.
///
/// An installation that cannot run now (its application is disabled, or
/// its key is still disabled for another reason) gets the record and no
/// job; its cursor stays just before the latest occurrence, for whatever
/// enables it again.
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
        if has_job_in_progress(tx, installation.id())? {
            // The scheduler considers these when that job ends.
            continue;
        }
        let runnable = match require_runnable(tx, installation.id(), Some(generation)) {
            Ok(_) => key_enabled(tx, &installation)?,
            Err(JobError::Database(err)) => return Err(err),
            Err(_) => false,
        };
        let passed = found.passed.map(|(first, last, count, more)| MissedRun {
            first,
            last,
            count,
            more,
            reason: MissedReason::Suspended,
        });
        if let Some(missed) = &passed {
            append_missed(tx, &installation, missed, None, now)?;
        }
        match (found.run, runnable) {
            (Some(occurrence), true) => {
                let id = derived_job_id(installation.id(), CalendarSchedule::period_of(occurrence));
                match make_calendar_job(tx, &installation, &id, occurrence, now) {
                    Ok(_) => {}
                    Err(JobError::Database(err)) => return Err(err),
                    Err(_) => return Err(DatabaseError::corrupt("job")),
                }
                set_cursor_and_floor(tx, installation.id(), found.latest)?;
            }
            // `last` is the occurrence before the one that would run.
            (Some(_), false) => {
                if let Some(missed) = &passed {
                    set_cursor_and_floor(tx, installation.id(), missed.last)?;
                }
            }
            (None, _) => set_cursor_and_floor(tx, installation.id(), found.latest)?,
        }
    }
    Ok(())
}

/// The statement behind [`is_late`]'s "has this job ever had a lease".
pub(crate) const JOB_HAS_LEASE_SQL: &str =
    "SELECT EXISTS (SELECT 1 FROM lease INDEXED BY lease_job WHERE job_id = ?1)";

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
    let leased: bool = conn.query_row(JOB_HAS_LEASE_SQL, [job.id()], |row| row.get(0))?;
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

/// What a calendar installation's occurrences call for at `now`.
enum CalendarPlan {
    Idle,
    Waiting,
    /// The cursor is too far past `now`: set it back to `target`
    /// (`max(now, floor)`).
    Reset {
        installation: Box<Installation>,
        cursor: UnixTime,
        target: UnixTime,
    },
    /// Clear an expired note even if an earlier job blocks the cursor.
    EndHold {
        waiting: bool,
    },
    /// The cursor and the floor are both too far past `now`: nothing runs
    /// until the clock reaches `until`. `record` is `true` when this hold
    /// has not been written to the audit log yet.
    Hold {
        installation: Box<Installation>,
        until: UnixTime,
        record: bool,
    },
    Move {
        installation: Box<Installation>,
        considered: Considered,
    },
}

/// Decides what [`Store::consider_calendar`] does, reading only.
fn plan_calendar(
    conn: &Connection,
    installation: &str,
    now: UnixTime,
) -> Result<CalendarPlan, JobError> {
    let found = match require_runnable(conn, installation, None) {
        Ok(found) => found,
        Err(JobError::Database(err)) => return Err(err.into()),
        Err(_) => return Ok(CalendarPlan::Idle),
    };
    let Some(schedule) = found.calendar_schedule()? else {
        return Ok(CalendarPlan::Idle);
    };
    if found.schedule_paused() || !key_enabled(conn, &found)? {
        return Ok(CalendarPlan::Idle);
    }
    let Some(cursor) = cursor_of(&found) else {
        return Ok(CalendarPlan::Idle);
    };
    if cursor.as_secs() > now.as_secs().saturating_add(CLOCK_STEP_SLACK_SECS) {
        let floor = found.schedule_floor().or_else(|| found.activated_at());
        let target = floor.map_or(now, |floor| now.max(floor));
        if target < cursor {
            return Ok(CalendarPlan::Reset {
                installation: Box::new(found),
                cursor,
                target,
            });
        }
        // The floor is at or past the cursor, more than the tolerance ahead
        // of the clock: a hold, audited once per hold episode (SJ42). The
        // planner takes the normal path again when `now + slack >= cursor`,
        // so that is when the hold ends.
        let until = UnixTime::from_secs(cursor.as_secs().saturating_sub(CLOCK_STEP_SLACK_SECS));
        let record = found.schedule_held_until() != Some(until);
        return Ok(CalendarPlan::Hold {
            installation: Box::new(found),
            until,
            record,
        });
    }
    let Some(considered) = consider(&schedule, found.missed(), cursor, now) else {
        // Nothing falls: a hold that has ended leaves its note behind.
        return Ok(if found.schedule_held_until().is_some() {
            CalendarPlan::EndHold { waiting: false }
        } else {
            CalendarPlan::Idle
        });
    };
    if has_job_in_progress(conn, installation)? {
        return Ok(if found.schedule_held_until().is_some() {
            CalendarPlan::EndHold { waiting: true }
        } else {
            CalendarPlan::Waiting
        });
    }
    Ok(CalendarPlan::Move {
        installation: Box::new(found),
        considered,
    })
}

/// What an interval installation's periods call for at `now`.
enum IntervalPlan {
    Idle,
    Waiting,
    Make {
        installation: Box<Installation>,
        schedule: Schedule,
        /// The period to run: the latest ended.
        run: u64,
        /// The earlier ended periods without a job, `first..run`.
        first: u64,
        clock_stepped: bool,
    },
}

/// The highest period of `installation` that has a job, among periods up
/// to `horizon`; and whether a job exists beyond it.
fn last_period_within(
    conn: &Connection,
    installation: &str,
    horizon: u64,
) -> Result<(Option<u64>, bool), DatabaseError> {
    let horizon = to_sql_int(horizon)?;
    let last: Option<i64> = conn.query_row(
        "SELECT max(period) FROM job WHERE installation_id = ?1 AND period <= ?2",
        params![installation, horizon],
        |row| row.get(0),
    )?;
    let beyond: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM job WHERE installation_id = ?1 AND period > ?2)",
        params![installation, horizon],
        |row| row.get(0),
    )?;
    Ok((
        last.map(|value| from_sql_int(value, "period"))
            .transpose()?,
        beyond,
    ))
}

/// Decides what [`Store::consider_interval`] does, reading only.
fn plan_interval(
    conn: &Connection,
    installation: &str,
    now: UnixTime,
) -> Result<IntervalPlan, JobError> {
    let found = match require_runnable(conn, installation, None) {
        Ok(found) => found,
        Err(JobError::Database(err)) => return Err(err.into()),
        Err(_) => return Ok(IntervalPlan::Idle),
    };
    if found.calendar().is_some() || found.schedule_secs() == 0 {
        return Ok(IntervalPlan::Idle);
    }
    let Some(schedule) = found
        .activated_at()
        .and_then(|at| Schedule::new(found.schedule_secs(), at).ok())
    else {
        return Ok(IntervalPlan::Idle);
    };
    // A period that ends within the slack counts; one that ends later was
    // made under another clock, or by hand for a period to come.
    let ahead = UnixTime::from_secs(now.as_secs().saturating_add(CLOCK_STEP_SLACK_SECS));
    let Some(horizon) = schedule.latest_ended(ahead) else {
        return Ok(IntervalPlan::Idle);
    };
    let (last, clock_stepped) = last_period_within(conn, installation, horizon)?;
    let Some(ended) = schedule.ended_periods(last, now) else {
        return Ok(IntervalPlan::Idle);
    };
    if has_job_in_progress(conn, installation)? {
        return Ok(IntervalPlan::Waiting);
    }
    Ok(IntervalPlan::Make {
        installation: Box::new(found),
        schedule,
        run: ended.run,
        first: ended.skip.start,
        clock_stepped,
    })
}

/// The `pending` calendar jobs under the `skip` policy that never had a
/// lease and whose scheduled time is before `?1`.
pub(crate) fn late_jobs_sql() -> String {
    format!(
        "SELECT {JOB_COLUMNS} FROM job j INDEXED BY job_pending \
         CROSS JOIN installation i ON i.id = j.installation_id \
         WHERE j.state = 'pending' AND j.scheduled_for IS NOT NULL AND j.scheduled_for < ?1 \
           AND i.schedule_missed = 'skip' \
           AND NOT EXISTS (SELECT 1 FROM lease l INDEXED BY lease_job WHERE l.job_id = j.id) \
         ORDER BY j.created_at, j.id"
    )
}

/// Marks one late job `skipped`, if it is still `pending` and unleased.
pub(crate) const SKIP_LATE_JOB_SQL: &str =
    "UPDATE job SET state = 'skipped', outcome = ?2, next_eligible_at = NULL, \
     updated_at = ?3 WHERE id = ?1 AND state = 'pending' \
       AND NOT EXISTS (SELECT 1 FROM lease INDEXED BY lease_job WHERE lease.job_id = job.id)";

/// Applies a [`CalendarPlan::Reset`] inside the caller's transaction: sets
/// the cursor and appends one `schedule.cursor_reset` record.
fn apply_reset(
    tx: &Connection,
    found: &Installation,
    now: UnixTime,
    (cursor, target): (UnixTime, UnixTime),
) -> Result<CalendarPass, DatabaseError> {
    set_cursor(tx, found.id(), target)?;
    let mut detail = installation_detail(&AuditDetail::new(), found);
    detail.insert("from".to_owned(), cursor.as_secs().to_string());
    detail.insert("to".to_owned(), target.as_secs().to_string());
    audit::append(
        tx,
        now,
        Actor::System,
        action::SCHEDULE_CURSOR_RESET,
        &detail,
    )?;
    Ok(CalendarPass::Reset {
        from: cursor,
        to: target,
    })
}

/// Records a hold inside the caller's transaction: one
/// `schedule.cursor_held` record, and the time the hold ends, so no second
/// record follows in this hold episode.
fn apply_hold(
    tx: &Connection,
    found: &Installation,
    now: UnixTime,
    until: UnixTime,
) -> Result<CalendarPass, DatabaseError> {
    tx.execute(
        "UPDATE installation SET schedule_hold_noted = ?2 WHERE id = ?1",
        params![found.id(), time_to_sql(until)?],
    )?;
    let mut detail = installation_detail(&AuditDetail::new(), found);
    detail.insert("until".to_owned(), until.as_secs().to_string());
    if let Some(floor) = found.schedule_floor().or_else(|| found.activated_at()) {
        detail.insert("floor".to_owned(), floor.as_secs().to_string());
    }
    if let Some(cursor) = cursor_of(found) {
        detail.insert("cursor".to_owned(), cursor.as_secs().to_string());
    }
    detail.insert("now".to_owned(), now.as_secs().to_string());
    audit::append(
        tx,
        now,
        Actor::System,
        action::SCHEDULE_CURSOR_HELD,
        &detail,
    )?;
    Ok(CalendarPass::Held { until })
}

impl Store {
    /// Considers a calendar installation's occurrences up to `now`
    /// (scheduler; Step 4f). Decided from a read; one immediate
    /// transaction, which decides again, only when there is something to
    /// write.
    ///
    /// The installation must still be one the scheduler runs
    /// ([`calendar_installations`](Self::calendar_installations)): `active`
    /// with an unpaused calendar schedule, its owner `active` in its
    /// generation, its application not `disabled`, its key enabled.
    /// Otherwise, or when no occurrence lies after the cursor and at or
    /// before `now` (which is also the case after the clock is set back by
    /// up to [`CLOCK_STEP_SLACK_SECS`]), the answer is
    /// [`CalendarPass::Idle`] and nothing is written.
    ///
    /// A cursor more than [`CLOCK_STEP_SLACK_SECS`] after `now` is what a
    /// clock stepped forward and then corrected leaves behind; left there
    /// it would stall the schedule until the clock reached it. It is set to
    /// `max(now, floor)`, where `floor` is the installation's durable
    /// `schedule_floor`, with one `schedule.cursor_reset` record (actor
    /// `system`, `from` and `to`), and the answer is
    /// [`CalendarPass::Reset`]. When that is not below the cursor, the
    /// floor itself lies more than [`CLOCK_STEP_SLACK_SECS`] ahead (a
    /// schedule change made while the clock was stepped forward): the
    /// schedule is held until the clock is within the tolerance of the
    /// cursor, with one
    /// `schedule.cursor_held` record per hold episode and [`CalendarPass::Held`]
    /// the first time, and [`CalendarPass::Idle`] after. No job is
    /// made, and an occurrence that already has a job gets no second one
    /// when its time comes again.
    ///
    /// While a job of the installation is `pending` or `running` the
    /// answer is [`CalendarPass::Waiting`]: the cursor does not move, so
    /// the occurrences are considered when that job ends. An expired hold
    /// note is cleared even while waiting, so a new hold is recorded.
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
        match plan_calendar(&self.conn, installation, now)? {
            CalendarPlan::Idle | CalendarPlan::Hold { record: false, .. } => {
                return Ok(CalendarPass::Idle)
            }
            CalendarPlan::Waiting => return Ok(CalendarPass::Waiting),
            CalendarPlan::Reset { .. }
            | CalendarPlan::Hold { .. }
            | CalendarPlan::EndHold { .. }
            | CalendarPlan::Move { .. } => {}
        }
        let tx = self.write()?;
        let (found, considered) = match plan_calendar(&tx, installation, now)? {
            CalendarPlan::Idle => return Ok(CalendarPass::Idle),
            CalendarPlan::Waiting => return Ok(CalendarPass::Waiting),
            CalendarPlan::Reset {
                installation: found,
                cursor,
                target,
            } => {
                let pass = apply_reset(&tx, &found, now, (cursor, target))?;
                tx.commit()?;
                return Ok(pass);
            }
            CalendarPlan::EndHold { waiting } => {
                tx.execute(
                    "UPDATE installation SET schedule_hold_noted = NULL WHERE id = ?1",
                    params![installation],
                )?;
                tx.commit()?;
                return Ok(if waiting {
                    CalendarPass::Waiting
                } else {
                    CalendarPass::Idle
                });
            }
            CalendarPlan::Hold {
                installation: found,
                until,
                record,
            } => {
                if !record {
                    return Ok(CalendarPass::Idle);
                }
                let pass = apply_hold(&tx, &found, now, until)?;
                tx.commit()?;
                return Ok(pass);
            }
            CalendarPlan::Move {
                installation: found,
                considered,
            } => (found, considered),
        };
        set_cursor(&tx, installation, considered.latest)?;
        let job = match considered.run {
            Some(occurrence) => make_calendar_job(&tx, &found, job_id, occurrence, now)?,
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
                append_missed(&tx, &found, &missed, None, now)?;
                Some(missed)
            }
            None => None,
        };
        tx.commit()?;
        Ok(CalendarPass::Moved { job, missed })
    }

    /// Considers an interval installation's periods up to `now`
    /// (scheduler). Decided from a read; one immediate transaction, which
    /// decides again, only when a job is to be made.
    ///
    /// The installation must be one the scheduler runs
    /// ([`scheduled_installations`](Self::scheduled_installations)):
    /// `active` on an interval, its owner `active` in its generation, its
    /// application not `disabled`. Otherwise, or when no period has ended
    /// since the highest period that has a job, the answer is
    /// [`IntervalPass::Idle`] and nothing is written.
    ///
    /// While a job of the installation is `pending` or `running` the
    /// answer is [`IntervalPass::Waiting`] and nothing is written (Step
    /// 4f): an installation runs one job at a time, so a job made now
    /// could only wait, and one made every period would queue without
    /// bound behind a run that outlasts its interval.
    ///
    /// Otherwise the latest ended period gets its job, `pending`
    /// (`job.created`, actor `system`), and the earlier ended periods
    /// without a job are counted in one `schedule.missed` (the end of the
    /// first and of the last as `first` and `last`, their numbers as
    /// `first_period` and `last_period`, the count to 1 000 and then
    /// `more`, and the reason: `overlap` when a job of the installation
    /// was in progress when the first of them ended, `downtime`
    /// otherwise). No row is written for a passed-over period, so a
    /// member's `run` may still name one.
    ///
    /// A job whose period ends more than [`CLOCK_STEP_SLACK_SECS`] after
    /// `now` is not counted as the highest period: it was made while the
    /// clock was ahead, or by a `run` for a period to come, and the
    /// schedule does not wait for it ([`IntervalPass::Made`] says so in
    /// `clock_stepped`). When its period does end it is that period's
    /// job, and no second one is made.
    ///
    /// `job_id` is the identifier for the job, drawn by the caller.
    ///
    /// # Errors
    ///
    /// [`JobError::InvalidId`], [`JobError::JobExists`] (the identifier is
    /// used by another job) and [`JobError::Database`]; each writes
    /// nothing.
    pub fn consider_interval(
        &mut self,
        installation: &str,
        job_id: &str,
        now: UnixTime,
    ) -> Result<IntervalPass, JobError> {
        match plan_interval(&self.conn, installation, now)? {
            IntervalPlan::Idle => return Ok(IntervalPass::Idle),
            IntervalPlan::Waiting => return Ok(IntervalPass::Waiting),
            IntervalPlan::Make { .. } => {}
        }
        let tx = self.write()?;
        let (found, schedule, run, first, clock_stepped) =
            match plan_interval(&tx, installation, now)? {
                IntervalPlan::Idle => return Ok(IntervalPass::Idle),
                IntervalPlan::Waiting => return Ok(IntervalPass::Waiting),
                IntervalPlan::Make {
                    installation: found,
                    schedule,
                    run,
                    first,
                    clock_stepped,
                } => (found, schedule, run, first, clock_stepped),
            };
        let job = insert_job(
            &tx,
            &NewJob {
                id: job_id.to_owned(),
                installation: installation.to_owned(),
                period: run,
            },
            &found,
            JobOrigin {
                actor: Actor::System,
                base: &AuditDetail::new(),
                scheduled_for: None,
            },
            now,
        )?;
        let passed = match (
            run.checked_sub(1).filter(|last| *last >= first),
            schedule.period_bounds(first),
        ) {
            (Some(last), Some((_, first_end))) => schedule
                .period_bounds(last)
                .map(|(_, last_end)| (last, first_end, last_end)),
            _ => None,
        };
        let missed = match passed {
            Some((last, first_end, last_end)) => {
                let count = last - first + 1;
                let reason = if job_spanned(&tx, installation, first_end)? {
                    MissedReason::Overlap
                } else {
                    MissedReason::Downtime
                };
                let missed = MissedRun {
                    first: first_end,
                    last: last_end,
                    count: count.min(MISSED_COUNT_CAP),
                    more: count > MISSED_COUNT_CAP,
                    reason,
                };
                append_missed(&tx, &found, &missed, Some((first, last)), now)?;
                Some(missed)
            }
            None => None,
        };
        tx.commit()?;
        Ok(IntervalPass::Made {
            job: Box::new(job),
            missed,
            clock_stepped,
        })
    }

    /// Records as `skipped`, with the outcome `late`, every `pending`
    /// calendar job whose installation's policy is `skip`, that has never
    /// had a lease, and whose scheduled time is more than 300 s before
    /// `now` (scheduler; Step 4f): the node was too full to start it in
    /// time, and the policy says a late run must not happen. The late jobs
    /// are looked for with a read; when there are any, one immediate
    /// transaction looks again and each job gets `job.skipped` (actor `system`, `outcome
    /// = late`) and no lease. A job that was claimed in time and waits for
    /// a retry is left alone. Returns the jobs skipped.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn skip_late_jobs(&mut self, now: UnixTime) -> Result<Vec<Job>, DatabaseError> {
        if self.schema < STEP7_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let Some(cutoff) = now.as_secs().checked_sub(MISSED_GRACE_SECS) else {
            return Ok(Vec::new());
        };
        let sql = late_jobs_sql();
        let cutoff = to_sql_int(cutoff)?;
        // Read first: there is almost never a late job, and the scheduler
        // asks every second.
        if query_jobs(&self.conn, &sql, [cutoff])?.is_empty() {
            return Ok(Vec::new());
        }
        let tx = self.write()?;
        let late = query_jobs(&tx, &sql, [cutoff])?;
        let mut skipped = Vec::with_capacity(late.len());
        for job in late {
            let changed = tx.execute(
                SKIP_LATE_JOB_SQL,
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
