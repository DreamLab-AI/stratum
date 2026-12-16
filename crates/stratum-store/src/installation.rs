//! Installations and the node's grant record (Step 3b-2).
//!
//! | From | To | By | Audit |
//! |---|---|---|---|
//! | — | `pending_consent` (no key) | [`Store::create_installation`] | `installation.created` |
//! | `pending_consent` (no key) | `pending_consent` with key, grant `offered` | [`Store::attach_installation_key`] | `key.created` |
//! | `pending_consent` | `active`, grant `consented` | [`Store::consent_installation`] | `consent.recorded`, `workspace.reserved` (a workspace installation without a slot yet), `key.enabled` |
//! | `pending_consent`, `active` | `withdrawn`, grant `withdrawn` | [`Store::withdraw_installation`] | `installation.withdrawn`, `key.disabled`, `lease.revoked`, `job.cancelled` |
//! | grant `withdrawn` | grant `cleanup_reported` | [`Store::report_cleanup`] | `grant.cleanup_reported` |
//! | `active` (key with `restore`) | `active` | [`Store::resume_installation_after_restore`] | `installation.resumed`, `schedule.missed` (a calendar schedule that passed occurrences meanwhile), `key.enabled` when the reason set empties |
//! | `pending_consent`, `active` (calendar schedule) | the same | [`Store::change_installation_schedule`] | `installation.schedule_changed` |
//! | `pending_consent`, `active` | `removed` | [`Store::remove_member`] | `installation.removed` |
//!
//! `withdrawn` and `removed` are terminal; a `withdrawn` installation stays
//! `withdrawn` when its member is removed. Intent comes first (D06): the
//! installation row is committed with no key, the controller has the
//! signer create the key, and [`Store::attach_installation_key`] records
//! the public key, the `app_key` row and the offered grant rows (whose
//! Turtle names the key's `did:nostr`) in one transaction. A restart
//! finishes the rows [`Store::installations_without_key`] lists.
//!
//! The grant rows are what the member's client said, signed, at a point in
//! time; the node never reads an ACL. They are kept in the manifest's
//! container order (insertion order), which is the order the combined
//! offered hash is computed over (plan Q11).

use std::collections::BTreeSet;
use std::fmt;

use rusqlite::{params, Connection, OptionalExtension, Row};
use stratum_node_core::{
    CalendarSchedule, DidNostr, MemberState, MinGap, MissedPolicy, UnixTime, CALENDAR_TZ_UTC,
    MIN_CALENDAR_GAP_SECS,
};

use crate::app_key::{self, fetch_app_key, AppKey, KeyDisableReason, NewAppKey};
use crate::application::{fetch_application, is_record_id, ApplicationState};
use crate::audit::{self, action, Actor, AuditDetail};
use crate::db::{
    bytes32_from_sql, did_from_sql, from_sql_int, time_from_sql, time_to_sql, to_sql_int,
    DatabaseError,
};
use crate::error::InstallationError;
use crate::job::{job_counts, operation_text, JobCounts, JobRef};
use crate::lease::{revoke_and_cancel, LeaseRef, Scope};
use crate::membership::{member, Member};
use crate::mutation::{self, Mutation, Outcome, ReplayCheck, StoredResponse};
use crate::schedule::{self, MissedReason};
use crate::schema::{
    DB_SCHEMA_VERSION, STEP10_SCHEMA_VERSION, STEP4_SCHEMA_VERSION, STEP7_SCHEMA_VERSION,
};
use crate::slot::{self, Reservation, WorkspaceSlot};
use crate::store::{mutation_detail, Store};

/// The most containers one grant names (contract "The manifest").
pub const MAX_GRANT_CONTAINERS: usize = 8;

/// The shortest non-zero schedule interval, in seconds.
pub const MIN_SCHEDULE_SECS: u64 = 300;

/// The longest schedule interval, in seconds.
pub const MAX_SCHEDULE_SECS: u64 = 604_800;

/// The state of an installation, as the schema's `CHECK` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum InstallationState {
    /// Created; the member has not consented yet.
    PendingConsent,
    /// Consented; jobs may run.
    Active,
    /// Withdrawn by the member; terminal.
    Withdrawn,
    /// Removed with the member; terminal.
    Removed,
}

impl InstallationState {
    /// Returns the stored and wire name of this state.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PendingConsent => "pending_consent",
            Self::Active => "active",
            Self::Withdrawn => "withdrawn",
            Self::Removed => "removed",
        }
    }

    pub(crate) fn parse(text: &str) -> Result<Self, DatabaseError> {
        match text {
            "pending_consent" => Ok(Self::PendingConsent),
            "active" => Ok(Self::Active),
            "withdrawn" => Ok(Self::Withdrawn),
            "removed" => Ok(Self::Removed),
            _ => Err(DatabaseError::corrupt("installation state")),
        }
    }
}

impl fmt::Display for InstallationState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The workspace mode of an installation, as the schema's `CHECK` names
/// it. An installation with a mode other than `none` gets a workspace slot
/// at consent ([`Store::consent_installation`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum WorkspaceMode {
    /// No workspace.
    None,
    /// The workspace mounted read-only.
    Read,
    /// The workspace mounted read-write.
    Write,
}

impl WorkspaceMode {
    /// Returns the stored and wire name of this mode.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Read => "read",
            Self::Write => "write",
        }
    }

    fn parse(text: &str) -> Result<Self, DatabaseError> {
        match text {
            "none" => Ok(Self::None),
            "read" => Ok(Self::Read),
            "write" => Ok(Self::Write),
            _ => Err(DatabaseError::corrupt("workspace mode")),
        }
    }
}

impl fmt::Display for WorkspaceMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The state of one granted container in the node's grant record, as the
/// schema's `CHECK` names it. Ordered by progress: `offered` <
/// `consented` < `withdrawn` < `cleanup_reported`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum GrantState {
    /// The node offered the authorisation.
    Offered,
    /// The member's consent says it is written and read back.
    Consented,
    /// The installation was withdrawn; the member's cleanup is pending.
    Withdrawn,
    /// The member's client reported the authorisation removed.
    CleanupReported,
}

impl GrantState {
    /// Returns the stored and wire name of this state.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Offered => "offered",
            Self::Consented => "consented",
            Self::Withdrawn => "withdrawn",
            Self::CleanupReported => "cleanup_reported",
        }
    }

    fn parse(text: &str) -> Result<Self, DatabaseError> {
        match text {
            "offered" => Ok(Self::Offered),
            "consented" => Ok(Self::Consented),
            "withdrawn" => Ok(Self::Withdrawn),
            "cleanup_reported" => Ok(Self::CleanupReported),
            _ => Err(DatabaseError::corrupt("grant state")),
        }
    }
}

impl fmt::Display for GrantState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What [`Store::create_installation`] records. The owner and generation
/// are the signer's current membership.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewInstallation {
    /// The installation's identifier: 32 lower-case hexadecimal characters
    /// from the operating system's generator.
    pub id: String,
    /// The application.
    pub application: String,
    /// 0 (manual only, or a calendar schedule) or 300 to 604800 seconds.
    pub schedule_secs: u64,
    /// The workspace mode.
    pub workspace_mode: WorkspaceMode,
    /// A calendar schedule (Step 4f); `schedule_secs` must then be 0.
    pub calendar: Option<NewCalendar>,
}

/// The calendar schedule of a new installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCalendar {
    /// The schedule, already parsed.
    pub schedule: CalendarSchedule,
    /// What becomes of missed occurrences.
    pub missed: MissedPolicy,
}

/// The most changes (set, pause, resume) one installation's schedule
/// takes in one window of [`SCHEDULE_CHANGE_WINDOW_SECS`].
///
/// Every change writes an audit record, and the only other limit on the
/// route is the gate's request rate per member, which allows millions a
/// day. Ten an hour is more than a person correcting a schedule needs.
pub const SCHEDULE_CHANGES_PER_HOUR: u64 = 10;

/// The length of the window [`SCHEDULE_CHANGES_PER_HOUR`] counts in, in
/// seconds. A window begins with the first change after the last one
/// ended.
pub const SCHEDULE_CHANGE_WINDOW_SECS: u64 = 3_600;

/// The bounds a schedule is checked against, from the node's configuration
/// and the application's manifest. The store holds the manifest as opaque
/// text, so the caller reads both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduleBounds {
    /// The smallest gap between two runs, in seconds: the larger of the
    /// node's `limits.job_min_interval_secs` and the manifest's
    /// `schedule.min_interval_secs`. The store never accepts less than
    /// [`MIN_CALENDAR_GAP_SECS`] whatever is given here.
    pub min_gap_secs: u64,
    /// The manifest says `"missed": "skip"`: only the `skip` policy is
    /// accepted, and no interval schedule, which always runs late.
    pub skip_only: bool,
}

impl ScheduleBounds {
    /// No bound beyond the fixed [`MIN_CALENDAR_GAP_SECS`].
    pub const NONE: Self = Self {
        min_gap_secs: 0,
        skip_only: false,
    };

    /// The floor in force: never below [`MIN_CALENDAR_GAP_SECS`].
    pub(crate) fn floor_secs(&self) -> u64 {
        self.min_gap_secs.max(MIN_CALENDAR_GAP_SECS)
    }

    /// Checks an interval schedule (`schedule_secs` above 0).
    pub(crate) fn check_interval(&self, schedule_secs: u64) -> Result<(), InstallationError> {
        if self.skip_only {
            return Err(InstallationError::ScheduleFixed);
        }
        self.check_gap(schedule_secs)
    }

    /// Checks a calendar schedule and its policy.
    ///
    /// `gap` is the schedule's [`MinGap`] from the time of the request,
    /// worked out by the caller before the write transaction begins: the
    /// search is cheap (a millisecond at most) but needs no database.
    pub(crate) fn check_calendar(
        &self,
        schedule: &CalendarSchedule,
        gap: MinGap,
        missed: MissedPolicy,
    ) -> Result<(), InstallationError> {
        if self.skip_only && missed != MissedPolicy::Skip {
            return Err(InstallationError::ScheduleFixed);
        }
        let floor_secs = self.floor_secs();
        if gap.secs < floor_secs {
            return Err(InstallationError::ScheduleTooFrequent {
                gap_secs: gap.secs,
                floor_secs,
                zone: schedule.tz().to_owned(),
                // Named only when the clock change is the whole reason: the
                // fields alone would have passed.
                clock_change: gap
                    .clock_change
                    .filter(|_| schedule.min_gap_secs() >= floor_secs),
            });
        }
        Ok(())
    }

    fn check_gap(&self, gap_secs: u64) -> Result<(), InstallationError> {
        let floor_secs = self.floor_secs();
        if gap_secs < floor_secs {
            return Err(InstallationError::ScheduleTooFrequent {
                gap_secs,
                floor_secs,
                zone: CALENDAR_TZ_UTC.to_owned(),
                clock_change: None,
            });
        }
        Ok(())
    }
}

/// The limits [`Store::create_installation`] applies, from the node's
/// configuration and the application's manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstallBounds {
    /// `limits.installations_per_tenant`: the most `pending_consent` and
    /// `active` installations the member may hold once this one is made.
    pub max_per_member: u64,
    /// The schedule's bounds.
    pub schedule: ScheduleBounds,
}

impl InstallBounds {
    /// No limit on installations and no schedule bound beyond the fixed
    /// floor: for callers with no configuration to read.
    pub const UNBOUNDED: Self = Self {
        max_per_member: u64::MAX,
        schedule: ScheduleBounds::NONE,
    };
}

/// A change to a calendar schedule ([`Store::change_installation_schedule`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ScheduleChange {
    /// Replace the schedule, and the policy when one is given.
    Set {
        /// The new schedule.
        schedule: CalendarSchedule,
        /// The new policy; `None` keeps the one in force.
        missed: Option<MissedPolicy>,
    },
    /// Stop making jobs until resumed.
    Pause,
    /// Make jobs again, from now.
    Resume,
}

impl ScheduleChange {
    /// The change as the `installation.schedule_changed` record names it.
    const fn as_str(&self) -> &'static str {
        match self {
            Self::Set { .. } => "set",
            Self::Pause => "pause",
            Self::Resume => "resume",
        }
    }
}

/// One container's offered authorisation, as `stratum-node-core` renders
/// it for the installation's key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferedContainer {
    /// The manifest's container path.
    pub path: String,
    /// The authorisation, as Turtle.
    pub turtle: String,
    /// The SHA-256 of `turtle`.
    pub sha256: [u8; 32],
}

/// The key [`Store::attach_installation_key`] records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallationKey {
    /// The public key the signer returned.
    pub pk: DidNostr,
    /// The canonical origin the key may sign for.
    pub origin: String,
}

/// One stored installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installation {
    id: String,
    application_id: String,
    owner: DidNostr,
    generation: u64,
    schedule_secs: u64,
    workspace_mode: WorkspaceMode,
    state: InstallationState,
    app_pk: Option<DidNostr>,
    created_at: UnixTime,
    activated_at: Option<UnixTime>,
    withdrawn_at: Option<UnixTime>,
    removed_at: Option<UnixTime>,
    calendar: Option<String>,
    /// The zone the calendar schedule is read in; `UTC` without one.
    tz: String,
    missed: MissedPolicy,
    paused: bool,
    cursor: Option<UnixTime>,
    floor: Option<UnixTime>,
    held: Option<UnixTime>,
    schedule_rev: u64,
}

impl Installation {
    /// Returns the installation's identifier.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Returns the application.
    pub fn application_id(&self) -> &str {
        &self.application_id
    }

    /// Returns the owner.
    pub fn owner(&self) -> DidNostr {
        self.owner
    }

    /// Returns the owner's generation the installation was made in.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns the schedule interval in seconds (0: manual only).
    pub fn schedule_secs(&self) -> u64 {
        self.schedule_secs
    }

    /// Returns the workspace mode.
    pub fn workspace_mode(&self) -> WorkspaceMode {
        self.workspace_mode
    }

    /// Returns the installation's state.
    pub fn state(&self) -> InstallationState {
        self.state
    }

    /// Returns the application key, once attached.
    pub fn app_pk(&self) -> Option<DidNostr> {
        self.app_pk
    }

    /// Returns when the installation was created.
    pub fn created_at(&self) -> UnixTime {
        self.created_at
    }

    /// Returns when consent made it `active`: the schedule's activation
    /// time.
    pub fn activated_at(&self) -> Option<UnixTime> {
        self.activated_at
    }

    /// Returns when it was withdrawn, if it was.
    pub fn withdrawn_at(&self) -> Option<UnixTime> {
        self.withdrawn_at
    }

    /// Returns when it was removed, if it was.
    pub fn removed_at(&self) -> Option<UnixTime> {
        self.removed_at
    }

    /// Returns the calendar schedule's five fields; `None` for a manual or
    /// interval installation.
    pub fn calendar(&self) -> Option<&str> {
        self.calendar.as_deref()
    }

    /// Returns the calendar schedule, parsed; `None` for a manual or
    /// interval installation.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`] when the stored text no longer parses.
    pub fn calendar_schedule(&self) -> Result<Option<CalendarSchedule>, DatabaseError> {
        self.calendar
            .as_deref()
            .map(|text| {
                CalendarSchedule::parse(text, &self.tz)
                    .map_err(|_| DatabaseError::corrupt("schedule_cron"))
            })
            .transpose()
    }

    /// Returns the name of the time zone the calendar schedule is read in:
    /// `UTC`, or an IANA name; `UTC` for an installation without a calendar
    /// schedule.
    pub fn tz(&self) -> &str {
        &self.tz
    }

    /// Returns what becomes of missed occurrences: `run_latest` for every
    /// installation without a calendar schedule.
    pub fn missed(&self) -> MissedPolicy {
        self.missed
    }

    /// Returns `true` while the member has paused the calendar schedule or sidecar.
    pub fn schedule_paused(&self) -> bool {
        self.paused
    }

    /// Returns the calendar schedule's cursor: the last occurrence
    /// considered, or the time the schedule last started from. `None`
    /// before consent and without a calendar schedule.
    pub fn schedule_cursor(&self) -> Option<UnixTime> {
        self.cursor
    }

    /// Returns the calendar schedule's durable floor: a backward clock step
    /// never resets `schedule_cursor` below this time (issue #46).
    pub fn schedule_floor(&self) -> Option<UnixTime> {
        self.floor
    }

    /// Returns the time the hold last recorded for this schedule ends
    /// (`schedule.cursor_held`): the cursor less the clock-step tolerance.
    /// It is cleared when the schedule moves, is reset, is changed, or the
    /// scheduler next finds nothing to run after the hold has ended, so it
    /// is stale only between those events.
    pub fn schedule_held_until(&self) -> Option<UnixTime> {
        self.held
    }

    /// Returns how many times the schedule has been set, paused or
    /// resumed, from 1.
    pub fn schedule_rev(&self) -> u64 {
        self.schedule_rev
    }
}

/// One granted container's record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantRecord {
    /// The container path.
    pub container_path: String,
    /// The offered authorisation, as Turtle.
    pub offered_turtle: String,
    /// The SHA-256 of `offered_turtle`.
    pub offered_sha256: [u8; 32],
    /// The record's state.
    pub state: GrantState,
    /// When consent covered it.
    pub consented_at: Option<UnixTime>,
    /// When withdrawal put its cleanup pending.
    pub withdrawn_at: Option<UnixTime>,
    /// When the member's client reported it cleaned.
    pub cleanup_reported_at: Option<UnixTime>,
}

/// What [`Store::attach_installation_key`] recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyAttached {
    /// The installation, with its key.
    pub installation: Installation,
    /// The new key, disabled at revision 1.
    pub key: AppKey,
    /// The offered grant rows, in manifest order.
    pub grants: Vec<GrantRecord>,
}

/// The member's signed consent, as [`Store::consent_installation`] takes
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Consent {
    /// The `grant_sha256` the body names.
    pub grant_sha256: [u8; 32],
    /// The consent request body, verbatim.
    pub request: Vec<u8>,
    /// The NIP-98 `Authorization` event, verbatim.
    pub event: Vec<u8>,
    /// The hash of the egress terms the member computed from what they were
    /// shown, if the body carried one. Compared with the node's own
    /// computation; never stored.
    pub egress_terms_sha256: Option<[u8; 32]>,
}

/// A consent as stored: the request body and its signature event,
/// verbatim ([`Store::consent_record`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsentRecord {
    /// The consent request body.
    pub request: Vec<u8>,
    /// The NIP-98 `Authorization` event.
    pub event: Vec<u8>,
}

/// What [`Store::consent_installation`] changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Consented {
    /// The installation, now `active`.
    pub installation: Installation,
    /// The key: enabled at its next revision when its reason set was
    /// empty. The controller has the signer enable it and confirms before
    /// answering.
    pub key: AppKey,
    /// The owner's workspace slot in this generation, for an installation
    /// whose workspace mode is not `none`: `reserved` now, or the
    /// `reserved` or `assigned` slot the owner already held. `None` for
    /// mode `none`.
    pub slot: Option<WorkspaceSlot>,
}

/// What [`Store::withdraw_installation`] changed, in its one transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Withdrawn {
    /// The installation, now `withdrawn`.
    pub installation: Installation,
    /// The key with the `withdrawal` reason, if one is attached and was not
    /// destroyed.
    pub key: Option<AppKey>,
    /// The containers whose cleanup is pending, in manifest order.
    pub cleanup_pending: Vec<String>,
    /// The leases revoked.
    pub revoked: Vec<LeaseRef>,
    /// The jobs cancelled.
    pub cancelled: Vec<JobRef>,
}

/// The member's cleanup report, as [`Store::report_cleanup`] takes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupReport {
    /// The containers now cleaned.
    pub containers: Vec<String>,
    /// The signed report (the NIP-98 event), verbatim.
    pub event: Vec<u8>,
}

/// What [`Store::report_cleanup`] changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupRecorded {
    /// The containers that moved to `cleanup_reported` now.
    pub reported: Vec<String>,
    /// The containers still pending, in manifest order; empty when every
    /// grant is reported.
    pub cleanup_pending: Vec<String>,
}

/// What [`Store::resume_installation_after_restore`] changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resumed {
    /// The installation.
    pub installation: Installation,
    /// The key without the `restore` reason; enabled at its next revision
    /// when no other reason remains.
    pub key: AppKey,
}

/// One installation with what the administrator's list and
/// `verify-restore` print: its application, key (and so its reasons), its
/// grant rows and its job counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallationSummary {
    /// The installation.
    pub installation: Installation,
    /// The application's name.
    pub application_name: String,
    /// The application's version.
    pub application_version: String,
    /// Desired supervision state. Absent for ordinary jobs.
    pub sidecar_enabled: Option<bool>,
    /// The key, once attached.
    pub key: Option<AppKey>,
    /// The grant rows, in manifest order.
    pub grants: Vec<GrantRecord>,
    /// Job counts by state.
    pub jobs: JobCounts,
}

impl InstallationSummary {
    /// The installation's grant state: the least advanced state among its
    /// containers, or `None` before the grant is offered.
    pub fn grant_state(&self) -> Option<GrantState> {
        self.grants.iter().map(|grant| grant.state).min()
    }

    /// The containers whose cleanup is pending.
    pub fn cleanup_pending(&self) -> Vec<String> {
        pending_paths(&self.grants)
    }
}

/// Which installation operation [`Store::installation_operation_response`]
/// looks up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum InstallationTarget<'a> {
    /// A create, bound to the signer's membership.
    Create,
    /// A transition of this installation (consent, withdraw, cleanup,
    /// resume, run).
    Installation(&'a str),
}

/// The columns [`read_installation`] reads, on a schema 11 file. Every
/// query names the table `i`.
pub(crate) const INSTALLATION_SELECT: &str = "
SELECT i.id, i.application_id, i.owner, i.generation, i.schedule_secs, i.workspace_mode, i.state,
       i.app_pk, i.created_at, i.activated_at, i.withdrawn_at, i.removed_at,
       i.schedule_cron, i.schedule_missed, i.schedule_paused, i.schedule_cursor, i.schedule_rev,
       i.schedule_tz, i.schedule_floor, i.schedule_hold_noted
FROM installation i
";

/// The same shape read from a schema 7 to 10 file opened read-only, which
/// has schedule columns but no `schedule_floor`.
const INSTALLATION_SELECT_V7_TO_V10: &str = "
SELECT i.id, i.application_id, i.owner, i.generation, i.schedule_secs, i.workspace_mode, i.state,
       i.app_pk, i.created_at, i.activated_at, i.withdrawn_at, i.removed_at,
       i.schedule_cron, i.schedule_missed, i.schedule_paused, i.schedule_cursor, i.schedule_rev,
       i.schedule_tz, i.activated_at, NULL
FROM installation i
";

/// The same shape read from a schema 4 to 6 file opened read-only, which
/// has no schedule columns: every installation there is manual or on an
/// interval.
const INSTALLATION_SELECT_BEFORE_V7: &str = "
SELECT i.id, i.application_id, i.owner, i.generation, i.schedule_secs, i.workspace_mode, i.state,
       i.app_pk, i.created_at, i.activated_at, i.withdrawn_at, i.removed_at,
       NULL, 'run_latest', 0, NULL, 1, 'UTC', NULL, NULL
FROM installation i
";

/// The installation columns for a file at `schema`.
const fn installation_select(schema: u32) -> &'static str {
    if schema < STEP7_SCHEMA_VERSION {
        INSTALLATION_SELECT_BEFORE_V7
    } else if schema <= STEP10_SCHEMA_VERSION {
        INSTALLATION_SELECT_V7_TO_V10
    } else {
        INSTALLATION_SELECT
    }
}

fn read_installation(row: &Row<'_>) -> Result<Installation, DatabaseError> {
    let mode: String = row.get(5)?;
    let state: String = row.get(6)?;
    let pk: Option<String> = row.get(7)?;
    Ok(Installation {
        id: row.get(0)?,
        application_id: row.get(1)?,
        owner: did_from_sql(&row.get::<_, String>(2)?)?,
        generation: from_sql_int(row.get(3)?, "generation")?,
        schedule_secs: from_sql_int(row.get(4)?, "schedule_secs")?,
        workspace_mode: WorkspaceMode::parse(&mode)?,
        state: InstallationState::parse(&state)?,
        app_pk: pk.as_deref().map(did_from_sql).transpose()?,
        created_at: time_from_sql(row.get(8)?)?,
        activated_at: row
            .get::<_, Option<i64>>(9)?
            .map(time_from_sql)
            .transpose()?,
        withdrawn_at: row
            .get::<_, Option<i64>>(10)?
            .map(time_from_sql)
            .transpose()?,
        removed_at: row
            .get::<_, Option<i64>>(11)?
            .map(time_from_sql)
            .transpose()?,
        calendar: row.get(12)?,
        missed: row
            .get::<_, String>(13)?
            .parse()
            .map_err(|_| DatabaseError::corrupt("schedule_missed"))?,
        paused: row.get(14)?,
        cursor: row
            .get::<_, Option<i64>>(15)?
            .map(time_from_sql)
            .transpose()?,
        schedule_rev: from_sql_int(row.get(16)?, "schedule_rev")?,
        tz: row.get(17)?,
        floor: row
            .get::<_, Option<i64>>(18)?
            .map(time_from_sql)
            .transpose()?,
        held: row
            .get::<_, Option<i64>>(19)?
            .map(time_from_sql)
            .transpose()?,
    })
}

pub(crate) fn fetch_installation(
    conn: &Connection,
    id: &str,
) -> Result<Option<Installation>, DatabaseError> {
    fetch_installation_at(conn, DB_SCHEMA_VERSION, id)
}

/// [`fetch_installation`] for a file at `schema`.
fn fetch_installation_at(
    conn: &Connection,
    schema: u32,
    id: &str,
) -> Result<Option<Installation>, DatabaseError> {
    let sql = format!("{} WHERE i.id = ?1", installation_select(schema));
    conn.query_row(&sql, [id], |row| Ok(read_installation(row)))
        .optional()?
        .transpose()
}

pub(crate) fn query_installations(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<Installation>, DatabaseError> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map(params, |row| Ok(read_installation(row)))?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter().collect()
}

fn grant_records(conn: &Connection, id: &str) -> Result<Vec<GrantRecord>, DatabaseError> {
    let mut stmt = conn.prepare_cached(
        "SELECT container_path, offered_turtle, offered_sha256, state, consented_at, \
         withdrawn_at, cleanup_reported_at FROM grant_record WHERE installation_id = ?1 \
         ORDER BY rowid",
    )?;
    let rows = stmt
        .query_map([id], |row| {
            Ok((|| {
                let sha: Vec<u8> = row.get(2)?;
                let state: String = row.get(3)?;
                let opt_time = |index: usize| -> Result<Option<UnixTime>, DatabaseError> {
                    row.get::<_, Option<i64>>(index)?
                        .map(time_from_sql)
                        .transpose()
                };
                Ok(GrantRecord {
                    container_path: row.get(0)?,
                    offered_turtle: row.get(1)?,
                    offered_sha256: bytes32_from_sql(&sha, "offered_sha256")?,
                    state: GrantState::parse(&state)?,
                    consented_at: opt_time(4)?,
                    withdrawn_at: opt_time(5)?,
                    cleanup_reported_at: opt_time(6)?,
                })
            })())
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter().collect()
}

fn pending_paths(grants: &[GrantRecord]) -> Vec<String> {
    grants
        .iter()
        .filter(|grant| grant.state == GrantState::Withdrawn)
        .map(|grant| grant.container_path.clone())
        .collect()
}

pub(crate) fn installation_detail(base: &AuditDetail, installation: &Installation) -> AuditDetail {
    let mut detail = base.clone();
    detail.insert("target".to_owned(), installation.id.clone());
    detail.insert(
        "application".to_owned(),
        installation.application_id.clone(),
    );
    detail.insert("owner".to_owned(), installation.owner.to_string());
    detail.insert("generation".to_owned(), installation.generation.to_string());
    detail
}

pub(crate) fn bound_installation(mutation: &Mutation, id: &str) -> Mutation {
    mutation.bound_to(format!("installation:{id}"))
}

/// Checks that the signer owns `installation` and is `active` in its
/// generation.
pub(crate) fn require_owner(
    tx: &Connection,
    mutation: &Mutation,
    installation: &Installation,
) -> Result<Member, InstallationError> {
    if installation.owner != mutation.actor() {
        return Err(InstallationError::NotOwner);
    }
    let owner = member(tx, installation.owner)?.ok_or(InstallationError::MemberNotActive)?;
    if owner.state() != MemberState::Active || owner.generation() != installation.generation {
        return Err(InstallationError::MemberNotActive);
    }
    Ok(owner)
}

/// The detail of `installation.created`: the installation, its schedule
/// and its workspace mode.
fn created_detail(
    base: &AuditDetail,
    created: &Installation,
    new: &NewInstallation,
) -> AuditDetail {
    let mut detail = installation_detail(base, created);
    detail.insert("schedule_secs".to_owned(), new.schedule_secs.to_string());
    if let Some(calendar) = &new.calendar {
        detail.insert(
            "schedule_cron".to_owned(),
            calendar.schedule.as_str().to_owned(),
        );
        detail.insert("schedule_tz".to_owned(), calendar.schedule.tz().to_owned());
        detail.insert(
            "schedule_missed".to_owned(),
            calendar.missed.as_str().to_owned(),
        );
    }
    detail.insert(
        "workspace".to_owned(),
        new.workspace_mode.as_str().to_owned(),
    );
    detail.insert("outcome".to_owned(), "pending_consent".to_owned());
    detail
}

/// How many installations `owner` holds that are `pending_consent` or
/// `active`: what `limits.installations_per_tenant` bounds.
fn live_installations_of(conn: &Connection, owner: DidNostr) -> Result<u64, DatabaseError> {
    let count: i64 = conn.query_row(
        "SELECT count(*) FROM installation \
         WHERE owner = ?1 AND state IN ('pending_consent', 'active')",
        [owner.to_string()],
        |row| row.get(0),
    )?;
    from_sql_int(count, "installation count")
}

/// Marks every `pending_consent` or `active` installation of `(owner,
/// generation)` `removed`, appending `installation.removed` for each,
/// inside the caller's `remove_member` transaction. `withdrawn`
/// installations are terminal and stay. Grant rows are left as they are:
/// nothing is inferred about an ACL from removal.
pub(crate) fn remove_member_installations(
    tx: &Connection,
    owner: DidNostr,
    generation: u64,
    actor: Actor,
    base: &AuditDetail,
    now: UnixTime,
) -> Result<Vec<Installation>, DatabaseError> {
    let sql = format!(
        "{INSTALLATION_SELECT} WHERE owner = ?1 AND generation = ?2 \
         AND state IN ('pending_consent', 'active') ORDER BY id"
    );
    let found = query_installations(
        tx,
        &sql,
        params![owner.to_string(), to_sql_int(generation)?],
    )?;
    let mut removed = Vec::with_capacity(found.len());
    for installation in found {
        let changed = tx.execute(
            "UPDATE installation SET state = 'removed', removed_at = ?2 \
             WHERE id = ?1 AND state IN ('pending_consent', 'active')",
            params![installation.id, time_to_sql(now)?],
        )?;
        if changed == 1 {
            let updated = fetch_installation(tx, &installation.id)?
                .ok_or(DatabaseError::corrupt("installation"))?;
            let mut detail = installation_detail(base, &updated);
            detail.insert("from".to_owned(), installation.state.as_str().to_owned());
            if let Some(pk) = updated.app_pk {
                detail.insert("key".to_owned(), pk.to_string());
            }
            audit::append(tx, now, actor, action::INSTALLATION_REMOVED, &detail)?;
            removed.push(updated);
        }
    }
    Ok(removed)
}

impl Store {
    /// Creates an installation: `— → pending_consent`, with no key yet
    /// (the member, `active`, signed; intent first).
    ///
    /// In one immediate transaction: the replay check (the operation ID
    /// bound to `installation.created` and the signer's membership and
    /// generation, so a resend carrying a freshly drawn identifier still
    /// replays), then the signer must be an `active` member; the
    /// identifier well formed and unused; the schedule 0 or 300 to 604800;
    /// the application `approved`. The row is inserted in the signer's
    /// generation, `installation.created` (target, application, owner,
    /// generation, schedule, workspace mode) is appended and `respond`'s
    /// response stored.
    ///
    /// Step 4f adds three checks, each of which writes nothing when it
    /// fails. The member may hold at most `bounds.max_per_member`
    /// installations that are `pending_consent` or `active`, this one
    /// included; `withdrawn` and `removed` ones do not count, and a member
    /// already above a lowered limit keeps theirs. A calendar schedule
    /// (`new.calendar`) excludes an interval, and is stored with its policy
    /// and `schedule_secs` 0; its cursor is set at consent. And the
    /// schedule, calendar or interval, must leave at least
    /// `bounds.schedule`'s floor between two runs and respect a manifest
    /// that forbids late runs.
    ///
    /// The route's full answer names the key and the grant, which exist
    /// only after [`attach_installation_key`](Self::attach_installation_key);
    /// so `respond` should store what lets a replay rebuild the answer
    /// from the rows (at least the installation identifier). The workspace
    /// mode is stored as given and nothing is reserved: the slot is taken
    /// at consent.
    ///
    /// # Errors
    ///
    /// [`InstallationError::MemberNotActive`],
    /// [`InstallationError::InvalidId`], [`InstallationError::AlreadyExists`],
    /// [`InstallationError::InvalidSchedule`],
    /// [`InstallationError::UnknownApplication`],
    /// [`InstallationError::ApplicationUnavailable`],
    /// [`InstallationError::MemberLimit`],
    /// [`InstallationError::ScheduleTooFrequent`],
    /// [`InstallationError::ScheduleFixed`],
    /// [`InstallationError::OperationConflict`] and
    /// [`InstallationError::Database`].
    pub fn create_installation<F>(
        &mut self,
        mutation: &Mutation,
        new: &NewInstallation,
        bounds: &InstallBounds,
        respond: F,
    ) -> Result<Outcome<Installation>, InstallationError>
    where
        F: FnOnce(&Installation) -> StoredResponse,
    {
        let tx = self.write()?;
        let owner = member(&tx, mutation.actor())?;
        let bound =
            mutation.bound_to_member(mutation.actor(), owner.as_ref().map(Member::generation));
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, &bound, action::INSTALLATION_CREATED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let owner = owner.ok_or(InstallationError::MemberNotActive)?;
        if owner.state() != MemberState::Active {
            return Err(InstallationError::MemberNotActive);
        }
        if !is_record_id(&new.id) {
            return Err(InstallationError::InvalidId);
        }
        if fetch_installation(&tx, &new.id)?.is_some() {
            return Err(InstallationError::AlreadyExists);
        }
        if new.schedule_secs != 0
            && (new.calendar.is_some()
                || !(MIN_SCHEDULE_SECS..=MAX_SCHEDULE_SECS).contains(&new.schedule_secs))
        {
            return Err(InstallationError::InvalidSchedule);
        }
        let application = fetch_application(&tx, &new.application)?
            .ok_or(InstallationError::UnknownApplication)?;
        if application.state() != ApplicationState::Approved {
            return Err(InstallationError::ApplicationUnavailable {
                state: application.state(),
            });
        }
        let held = live_installations_of(&tx, owner.did())?;
        if held >= bounds.max_per_member {
            return Err(InstallationError::MemberLimit {
                held,
                limit: bounds.max_per_member,
            });
        }
        match &new.calendar {
            Some(calendar) => {
                // The search is the dearest check (milliseconds for a sparse
                // schedule), so it runs last, after every refusal that
                // costs a lookup; it needs nothing from the database.
                let gap = calendar.schedule.min_gap_from(mutation.now());
                bounds
                    .schedule
                    .check_calendar(&calendar.schedule, gap, calendar.missed)?;
            }
            None if new.schedule_secs != 0 => {
                bounds.schedule.check_interval(new.schedule_secs)?;
            }
            None => {}
        }
        tx.execute(
            "INSERT INTO installation (id, application_id, owner, generation, schedule_secs, \
             workspace_mode, state, created_at, schedule_cron, schedule_missed, schedule_tz) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending_consent', ?7, ?8, ?9, ?10)",
            params![
                new.id,
                new.application,
                owner.did().to_string(),
                to_sql_int(owner.generation())?,
                to_sql_int(new.schedule_secs)?,
                new.workspace_mode.as_str(),
                time_to_sql(bound.now())?,
                new.calendar.as_ref().map(|c| c.schedule.as_str()),
                new.calendar
                    .as_ref()
                    .map_or(MissedPolicy::RunLatest, |c| c.missed)
                    .as_str(),
                new.calendar
                    .as_ref()
                    .map_or(CALENDAR_TZ_UTC, |c| c.schedule.tz())
            ],
        )?;
        let created =
            fetch_installation(&tx, &new.id)?.ok_or(DatabaseError::corrupt("installation"))?;
        let mut detail = created_detail(&mutation_detail(&bound), &created, new);
        detail.insert("version".to_owned(), application.version().to_owned());
        audit::append(
            &tx,
            bound.now(),
            Actor::Principal(owner.did()),
            action::INSTALLATION_CREATED,
            &detail,
        )?;
        let response = respond(&created);
        mutation::record(&tx, &bound, action::INSTALLATION_CREATED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: created,
            response,
        })
    }

    /// Records the key the signer created for an installation, and the
    /// grant the node offers it, in one immediate transaction (controller,
    /// under the writer lock): sets `installation.app_pk`, inserts the
    /// `app_key` row disabled at revision 1 (`key.created`, actor `system`,
    /// with the offered container paths), and inserts one `offered` grant
    /// row per container in the order given (the manifest's).
    ///
    /// Guards: the installation is `pending_consent` with no key; neither
    /// the public key nor the installation has an `app_key` row; the owner
    /// exists in the installation's generation; the grant names one to
    /// eight distinct containers. If the owner is suspended in that
    /// generation the new key also gets the `suspension` reason, as
    /// suspension gave every key the owner had.
    ///
    /// # Errors
    ///
    /// [`InstallationError::UnknownInstallation`],
    /// [`InstallationError::InvalidTransition`] (not `pending_consent`),
    /// [`InstallationError::KeyAlreadyAttached`],
    /// [`InstallationError::KeyExists`], [`InstallationError::MemberNotActive`]
    /// (owner gone or in another generation),
    /// [`InstallationError::InvalidGrant`] and
    /// [`InstallationError::Database`].
    pub fn attach_installation_key(
        &mut self,
        id: &str,
        key: &InstallationKey,
        offered: &[OfferedContainer],
        now: UnixTime,
    ) -> Result<KeyAttached, InstallationError> {
        let tx = self.write()?;
        let found = fetch_installation(&tx, id)?.ok_or(InstallationError::UnknownInstallation)?;
        if found.state != InstallationState::PendingConsent {
            return Err(InstallationError::InvalidTransition { from: found.state });
        }
        if found.app_pk.is_some() {
            return Err(InstallationError::KeyAlreadyAttached);
        }
        let key_taken: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM app_key WHERE pk = ?1) \
             OR EXISTS (SELECT 1 FROM installation WHERE app_pk = ?1)",
            [key.pk.to_string()],
            |row| row.get(0),
        )?;
        if key_taken {
            return Err(InstallationError::KeyExists);
        }
        let installation_keyed: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM app_key WHERE installation_id = ?1)",
            [id],
            |row| row.get(0),
        )?;
        if installation_keyed {
            return Err(InstallationError::KeyAlreadyAttached);
        }
        let owner = member(&tx, found.owner)?.ok_or(InstallationError::MemberNotActive)?;
        if owner.generation() != found.generation {
            return Err(InstallationError::MemberNotActive);
        }
        let paths: BTreeSet<&str> = offered.iter().map(|grant| grant.path.as_str()).collect();
        if offered.is_empty()
            || offered.len() > MAX_GRANT_CONTAINERS
            || paths.len() != offered.len()
        {
            return Err(InstallationError::InvalidGrant);
        }
        let changed = tx.execute(
            "UPDATE installation SET app_pk = ?2 \
             WHERE id = ?1 AND state = 'pending_consent' AND app_pk IS NULL",
            params![id, key.pk.to_string()],
        )?;
        if changed != 1 {
            return Err(InstallationError::KeyAlreadyAttached);
        }
        for grant in offered {
            tx.execute(
                "INSERT INTO grant_record (installation_id, container_path, offered_turtle, \
                 offered_sha256, state) VALUES (?1, ?2, ?3, ?4, 'offered')",
                params![id, grant.path, grant.turtle, &grant.sha256[..]],
            )?;
        }
        let new_key = NewAppKey {
            pk: key.pk,
            installation_id: id.to_owned(),
            owner: found.owner,
            generation: found.generation,
            origin: key.origin.clone(),
        };
        let mut extra = AuditDetail::new();
        extra.insert(
            "grant_offered".to_owned(),
            offered
                .iter()
                .map(|grant| grant.path.as_str())
                .collect::<Vec<_>>()
                .join(","),
        );
        let mut created = app_key::insert_key_in(&tx, Actor::System, &new_key, &extra, None, now)?;
        if owner.state() == MemberState::Suspended {
            if let Some(disabled) = app_key::add_reason_in(
                &tx,
                Actor::System,
                key.pk,
                KeyDisableReason::Suspension,
                None,
                now,
            )? {
                created = disabled;
            }
        }
        let installation =
            fetch_installation(&tx, id)?.ok_or(DatabaseError::corrupt("installation"))?;
        let grants = grant_records(&tx, id)?;
        tx.commit()?;
        Ok(KeyAttached {
            installation,
            key: created,
            grants,
        })
    }

    /// Records a member's consent: `pending_consent → active`, every grant
    /// row `offered → consented`, and the key enabled at its next revision
    /// when its reason set is empty, in one immediate transaction.
    ///
    /// The replay check binds the operation ID to `consent.recorded` and
    /// the installation. Then: the signer is the owner and `active` in the
    /// installation's generation; the installation is `pending_consent`
    /// with its key and grant rows; and `combine` applied to the grant rows
    /// (in manifest order) equals `consent.grant_sha256`. `combine` is the
    /// one definition of the combined offered hash in `stratum-node-core`
    /// (plan Q11), passed in so the store keeps no second copy. The request
    /// and its event are stored verbatim; `consent.recorded` (with the
    /// grant hash) and `key.enabled` are appended, and `respond`'s response
    /// stored.
    ///
    /// An installation whose workspace mode is not `none` also gets its
    /// owner's workspace slot, in the same transaction: the `reserved` or
    /// `assigned` slot the owner already holds in this generation is
    /// reused; otherwise the first `free` slot (by name) whose name is in
    /// `slots` becomes `reserved` for the owner and generation, with
    /// `workspace.reserved` (actor the member) appended after
    /// `consent.recorded`. `slots` is the controller's list of slots the
    /// runner last showed unmarked, sound and large enough; it is not
    /// consulted for mode `none`. When no candidate is `free`, or the
    /// owner's slot in this generation is `wipe_pending` or `quarantined`,
    /// the consent is refused and nothing is committed. Two consents
    /// cannot take one slot: the transaction is immediate, the reservation
    /// is guarded by `state = 'free'`, and the schema allows one slot per
    /// owner and generation.
    ///
    /// # Errors
    ///
    /// [`InstallationError::UnknownInstallation`],
    /// [`InstallationError::NotOwner`], [`InstallationError::MemberNotActive`],
    /// [`InstallationError::InvalidTransition`],
    /// [`InstallationError::KeyMissing`], [`InstallationError::GrantMismatch`],
    /// [`InstallationError::WorkspaceUnavailable`],
    /// [`InstallationError::OperationConflict`] and
    /// [`InstallationError::Database`].
    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "the consent is one transaction of guards in a fixed order; the two closures are the node's own computations of the grant hash and of the egress terms"
    )]
    pub fn consent_installation<C, E, F>(
        &mut self,
        mutation: &Mutation,
        id: &str,
        consent: &Consent,
        slots: &[&str],
        combine: C,
        egress: E,
        respond: F,
    ) -> Result<Outcome<Consented>, InstallationError>
    where
        C: FnOnce(&[GrantRecord]) -> [u8; 32],
        E: FnOnce(&crate::EgressInputs) -> crate::EgressOffer,
        F: FnOnce(&Consented) -> StoredResponse,
    {
        let tx = self.write()?;
        let bound = bound_installation(mutation, id);
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, &bound, action::CONSENT_RECORDED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let found = fetch_installation(&tx, id)?.ok_or(InstallationError::UnknownInstallation)?;
        let owner = require_owner(&tx, &bound, &found)?;
        if found.state != InstallationState::PendingConsent {
            return Err(InstallationError::InvalidTransition { from: found.state });
        }
        let pk = found.app_pk.ok_or(InstallationError::KeyMissing)?;
        let grants = grant_records(&tx, id)?;
        if grants.is_empty() {
            return Err(InstallationError::KeyMissing);
        }
        let expected = combine(&grants);
        if !bool::from(subtle::ConstantTimeEq::ct_eq(
            &expected[..],
            &consent.grant_sha256[..],
        )) {
            return Err(InstallationError::GrantMismatch);
        }
        // The node's own computation of the egress terms, from the rows of
        // this transaction, compared with the member's hash; what is
        // stored is the node's set.
        let egress_terms = crate::egress::consent_terms(
            &tx,
            id,
            &found.application_id,
            consent.egress_terms_sha256,
            bound.now(),
            egress,
        )?;
        if egress_terms == crate::egress::ConsentTerms::Mismatch {
            return Err(InstallationError::TermsChanged);
        }
        let at = time_to_sql(bound.now())?;
        let changed = tx.execute(
            "UPDATE installation SET state = 'active', activated_at = ?2, consent_request = ?3, \
             consent_event = ?4, \
             schedule_cursor = CASE WHEN schedule_cron IS NULL THEN NULL ELSE ?2 END, \
             schedule_floor = CASE WHEN schedule_cron IS NULL THEN NULL ELSE ?2 END \
             WHERE id = ?1 AND state = 'pending_consent'",
            params![id, at, consent.request, consent.event],
        )?;
        if changed != 1 {
            return Err(InstallationError::InvalidTransition { from: found.state });
        }
        tx.execute(
            "UPDATE grant_record SET state = 'consented', consented_at = ?2 \
             WHERE installation_id = ?1 AND state = 'offered'",
            params![id, at],
        )?;
        let actor = Actor::Principal(owner.did());
        let installation =
            fetch_installation(&tx, id)?.ok_or(DatabaseError::corrupt("installation"))?;
        let mut detail = installation_detail(&mutation_detail(&bound), &installation);
        detail.insert("grant_sha256".to_owned(), hex_lower(&consent.grant_sha256));
        detail.insert("key".to_owned(), pk.to_string());
        detail.insert("outcome".to_owned(), "active".to_owned());
        audit::append(&tx, bound.now(), actor, action::CONSENT_RECORDED, &detail)?;
        if let crate::egress::ConsentTerms::Recorded(terms) = &egress_terms {
            let mut egress_detail = installation_detail(&mutation_detail(&bound), &installation);
            egress_detail.insert("terms_sha256".to_owned(), hex_lower(&terms.terms_sha256));
            egress_detail.insert(
                "destinations".to_owned(),
                terms
                    .destinations
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
            );
            egress_detail.insert("secrets".to_owned(), terms.secrets.join(","));
            egress_detail.insert("lan".to_owned(), lan_text(&terms.lan));
            egress_detail.insert("actuates".to_owned(), terms.actuates.to_string());
            audit::append(
                &tx,
                bound.now(),
                actor,
                action::INSTALLATION_EGRESS_CONSENTED,
                &egress_detail,
            )?;
        }
        let slot = if installation.workspace_mode == WorkspaceMode::None {
            None
        } else {
            let mut base = mutation_detail(&bound);
            base.insert("installation".to_owned(), installation.id.clone());
            let holder = (installation.owner, installation.generation);
            match slot::reserve_for(&tx, holder, slots, actor, &base, bound.now())? {
                Reservation::Held(slot) | Reservation::Reserved(slot) => Some(slot),
                // Returning drops the transaction: the consent, its record
                // and the grant rows are rolled back with it.
                Reservation::Blocked(_) | Reservation::NoCandidate => {
                    return Err(InstallationError::WorkspaceUnavailable);
                }
            }
        };
        let key = app_key::enable_if_clear_in(
            &tx,
            actor,
            pk,
            operation_text(&bound).as_deref(),
            bound.now(),
        )?;
        let value = Consented {
            installation,
            key,
            slot,
        };
        let response = respond(&value);
        mutation::record(&tx, &bound, action::CONSENT_RECORDED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh { value, response })
    }

    /// Records a member's **second** consent to egress, for an `active`
    /// installation, in one immediate transaction: the node computes its
    /// offer from this transaction's rows, compares the member's hash in
    /// constant time and **replaces** the stored consent with its own
    /// computation. Nothing widens by itself; this is the one transition
    /// that can.
    ///
    /// The replay check binds the operation ID to
    /// `installation.egress_reconsented` and the installation. Then: the
    /// signer is the owner and `active` in the installation's generation, and
    /// the installation is `active`. One `installation.egress_reconsented`
    /// record is written, with the hash replaced and the hash now held.
    ///
    /// # Errors
    ///
    /// [`InstallationError::UnknownInstallation`],
    /// [`InstallationError::NotOwner`], [`InstallationError::MemberNotActive`],
    /// [`InstallationError::InvalidTransition`],
    /// [`InstallationError::TermsChanged`] (the hash differs, or is the hash
    /// of nothing because the node offers nothing),
    /// [`InstallationError::OperationConflict`] and
    /// [`InstallationError::Database`].
    pub fn reconsent_installation_egress<E, F>(
        &mut self,
        mutation: &Mutation,
        id: &str,
        presented: [u8; 32],
        egress: E,
        respond: F,
    ) -> Result<Outcome<crate::EgressConsentRecord>, InstallationError>
    where
        E: FnOnce(&crate::EgressInputs) -> crate::EgressOffer,
        F: FnOnce(&crate::EgressConsentRecord) -> StoredResponse,
    {
        if self.schema < DB_SCHEMA_VERSION {
            return Err(InstallationError::InvalidTransition {
                from: InstallationState::Active,
            });
        }
        let tx = self.write()?;
        let bound = bound_installation(mutation, id);
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, &bound, action::INSTALLATION_EGRESS_RECONSENTED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let found = fetch_installation(&tx, id)?.ok_or(InstallationError::UnknownInstallation)?;
        let owner = require_owner(&tx, &bound, &found)?;
        if found.state != InstallationState::Active {
            return Err(InstallationError::InvalidTransition { from: found.state });
        }
        let record = match crate::egress::reconsent_terms(
            &tx,
            id,
            &found.application_id,
            presented,
            bound.now(),
            egress,
        )? {
            crate::egress::Reconsent::Replaced { record, before } => (record, before),
            crate::egress::Reconsent::Mismatch | crate::egress::Reconsent::NothingOffered => {
                return Err(InstallationError::TermsChanged);
            }
        };
        let (record, before) = record;
        let mut detail = installation_detail(&mutation_detail(&bound), &found);
        detail.insert(
            "terms_sha256_before".to_owned(),
            before.map_or_else(String::new, |hash| hex_lower(&hash)),
        );
        detail.insert("terms_sha256".to_owned(), hex_lower(&record.terms_sha256));
        detail.insert(
            "destinations".to_owned(),
            record
                .destinations
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(","),
        );
        detail.insert("lan".to_owned(), lan_text(&record.lan));
        detail.insert("actuates".to_owned(), record.actuates.to_string());
        audit::append(
            &tx,
            bound.now(),
            Actor::Principal(owner.did()),
            action::INSTALLATION_EGRESS_RECONSENTED,
            &detail,
        )?;
        let response = respond(&record);
        mutation::record(
            &tx,
            &bound,
            action::INSTALLATION_EGRESS_RECONSENTED,
            &response,
        )?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: record,
            response,
        })
    }

    /// Withdraws an installation: `pending_consent` or `active` →
    /// `withdrawn` (the member, signed), with everything "Withdrawal, step
    /// by step" step 1 lists, in one immediate transaction.
    ///
    /// The replay check binds the operation ID to `installation.withdrawn`
    /// and the installation. Then: the signer is the owner and `active` in
    /// the installation's generation; the installation is
    /// `pending_consent` or `active`. Effects: the installation becomes
    /// `withdrawn`; its key (if attached and not destroyed) gains the
    /// `withdrawal` reason (`key.disabled`); every current lease is revoked
    /// and every `pending` or `running` job cancelled; every `offered` or
    /// `consented` grant row becomes `withdrawn` (the cleanup list);
    /// `installation.withdrawn` (with the cleanup list) is appended and
    /// `respond`'s response stored. The caller then publishes a directory
    /// revision.
    ///
    /// # Errors
    ///
    /// [`InstallationError::UnknownInstallation`],
    /// [`InstallationError::NotOwner`], [`InstallationError::MemberNotActive`],
    /// [`InstallationError::InvalidTransition`],
    /// [`InstallationError::OperationConflict`] and
    /// [`InstallationError::Database`].
    pub fn withdraw_installation<F>(
        &mut self,
        mutation: &Mutation,
        id: &str,
        respond: F,
    ) -> Result<Outcome<Withdrawn>, InstallationError>
    where
        F: FnOnce(&Withdrawn) -> StoredResponse,
    {
        let tx = self.write()?;
        let bound = bound_installation(mutation, id);
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, &bound, action::INSTALLATION_WITHDRAWN)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let found = fetch_installation(&tx, id)?.ok_or(InstallationError::UnknownInstallation)?;
        let owner = require_owner(&tx, &bound, &found)?;
        if !matches!(
            found.state,
            InstallationState::PendingConsent | InstallationState::Active
        ) {
            return Err(InstallationError::InvalidTransition { from: found.state });
        }
        let at = time_to_sql(bound.now())?;
        let changed = tx.execute(
            "UPDATE installation SET state = 'withdrawn', withdrawn_at = ?2 \
             WHERE id = ?1 AND state IN ('pending_consent', 'active')",
            params![id, at],
        )?;
        if changed != 1 {
            return Err(InstallationError::InvalidTransition { from: found.state });
        }
        let actor = Actor::Principal(owner.did());
        let operation_id = operation_text(&bound);
        let key = match found.app_pk {
            Some(pk) => match app_key::add_reason_in(
                &tx,
                actor,
                pk,
                KeyDisableReason::Withdrawal,
                operation_id.as_deref(),
                bound.now(),
            )? {
                Some(key) => Some(key),
                None => fetch_app_key(&tx, pk)?.filter(|key| !key.is_destroyed()),
            },
            None => None,
        };
        let mut base = mutation_detail(&bound);
        base.insert("cause".to_owned(), "withdrawal".to_owned());
        let (revoked, cancelled) =
            revoke_and_cancel(&tx, Scope::Installation(id), actor, &base, bound.now())?;
        tx.execute(
            "UPDATE grant_record SET state = 'withdrawn', withdrawn_at = ?2 \
             WHERE installation_id = ?1 AND state IN ('offered', 'consented')",
            params![id, at],
        )?;
        let cleanup_pending = pending_paths(&grant_records(&tx, id)?);
        let installation =
            fetch_installation(&tx, id)?.ok_or(DatabaseError::corrupt("installation"))?;
        let mut detail = installation_detail(&mutation_detail(&bound), &installation);
        detail.insert("from".to_owned(), found.state.as_str().to_owned());
        detail.insert("cleanup_pending".to_owned(), cleanup_pending.join(","));
        detail.insert("leases_revoked".to_owned(), revoked.len().to_string());
        detail.insert("jobs_cancelled".to_owned(), cancelled.len().to_string());
        detail.insert("outcome".to_owned(), "withdrawn".to_owned());
        audit::append(
            &tx,
            bound.now(),
            actor,
            action::INSTALLATION_WITHDRAWN,
            &detail,
        )?;
        let value = Withdrawn {
            installation,
            key,
            cleanup_pending,
            revoked,
            cancelled,
        };
        let response = respond(&value);
        mutation::record(&tx, &bound, action::INSTALLATION_WITHDRAWN, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh { value, response })
    }

    /// Records the member's cleanup report: each named grant row
    /// `withdrawn → cleanup_reported`, with the signed report verbatim, in
    /// one immediate transaction.
    ///
    /// The replay check binds the operation ID to `grant.cleanup_reported`
    /// and the installation. Then: the signer is the owner and `active` in
    /// the installation's generation (a suspended owner cannot clean up);
    /// the installation is `withdrawn`; every named container is one of its
    /// grant rows; at least one named row is `withdrawn` (rows already
    /// reported are left as they are). `grant.cleanup_reported` (the
    /// containers reported and those still pending) is appended and
    /// `respond`'s response stored.
    ///
    /// # Errors
    ///
    /// [`InstallationError::UnknownInstallation`],
    /// [`InstallationError::NotOwner`], [`InstallationError::MemberNotActive`],
    /// [`InstallationError::InvalidTransition`],
    /// [`InstallationError::UnknownContainer`],
    /// [`InstallationError::NothingToReport`],
    /// [`InstallationError::OperationConflict`] and
    /// [`InstallationError::Database`].
    pub fn report_cleanup<F>(
        &mut self,
        mutation: &Mutation,
        id: &str,
        report: &CleanupReport,
        respond: F,
    ) -> Result<Outcome<CleanupRecorded>, InstallationError>
    where
        F: FnOnce(&CleanupRecorded) -> StoredResponse,
    {
        let tx = self.write()?;
        let bound = bound_installation(mutation, id);
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, &bound, action::GRANT_CLEANUP_REPORTED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let found = fetch_installation(&tx, id)?.ok_or(InstallationError::UnknownInstallation)?;
        let owner = require_owner(&tx, &bound, &found)?;
        if found.state != InstallationState::Withdrawn {
            return Err(InstallationError::InvalidTransition { from: found.state });
        }
        let grants = grant_records(&tx, id)?;
        for path in &report.containers {
            if !grants.iter().any(|grant| &grant.container_path == path) {
                return Err(InstallationError::UnknownContainer { path: path.clone() });
            }
        }
        let at = time_to_sql(bound.now())?;
        let mut reported = Vec::new();
        for grant in &grants {
            if grant.state == GrantState::Withdrawn
                && report.containers.contains(&grant.container_path)
            {
                let changed = tx.execute(
                    "UPDATE grant_record SET state = 'cleanup_reported', cleanup_reported_at = ?3, \
                     cleanup_event = ?4 WHERE installation_id = ?1 AND container_path = ?2 \
                     AND state = 'withdrawn'",
                    params![id, grant.container_path, at, report.event],
                )?;
                if changed == 1 {
                    reported.push(grant.container_path.clone());
                }
            }
        }
        if reported.is_empty() {
            return Err(InstallationError::NothingToReport);
        }
        let cleanup_pending = pending_paths(&grant_records(&tx, id)?);
        let mut detail = installation_detail(&mutation_detail(&bound), &found);
        detail.insert("reported".to_owned(), reported.join(","));
        detail.insert("cleanup_pending".to_owned(), cleanup_pending.join(","));
        audit::append(
            &tx,
            bound.now(),
            Actor::Principal(owner.did()),
            action::GRANT_CLEANUP_REPORTED,
            &detail,
        )?;
        let value = CleanupRecorded {
            reported,
            cleanup_pending,
        };
        let response = respond(&value);
        mutation::record(&tx, &bound, action::GRANT_CLEANUP_REPORTED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh { value, response })
    }

    /// The owner's resume after a restore: removes the `restore` reason
    /// only from the installation's key, enabling it at its next revision
    /// when no other reason remains (contract "Restore").
    ///
    /// The replay check binds the operation ID to `installation.resumed`
    /// and the installation. Then: the signer is the owner and `active` in
    /// the installation's generation; the installation is `active` (a
    /// `withdrawn` or `removed` one cannot be resumed); its key holds
    /// `restore`. `installation.resumed` is appended, then `key.enabled`
    /// if the key's reason set became empty, and `respond`'s response
    /// stored. A calendar schedule's cursor is set to the request's time,
    /// so no occurrence that fell while the key was disabled runs; when
    /// any did fall, and the schedule is not paused, one `schedule.missed`
    /// (reason `key_disabled`) is appended after `installation.resumed`.
    ///
    /// # Errors
    ///
    /// [`InstallationError::UnknownInstallation`],
    /// [`InstallationError::NotOwner`], [`InstallationError::MemberNotActive`],
    /// [`InstallationError::InvalidTransition`],
    /// [`InstallationError::KeyMissing`], [`InstallationError::NotRestored`],
    /// [`InstallationError::OperationConflict`] and
    /// [`InstallationError::Database`].
    pub fn resume_installation_after_restore<F>(
        &mut self,
        mutation: &Mutation,
        id: &str,
        respond: F,
    ) -> Result<Outcome<Resumed>, InstallationError>
    where
        F: FnOnce(&Resumed) -> StoredResponse,
    {
        let tx = self.write()?;
        let bound = bound_installation(mutation, id);
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, &bound, action::INSTALLATION_RESUMED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let found = fetch_installation(&tx, id)?.ok_or(InstallationError::UnknownInstallation)?;
        let owner = require_owner(&tx, &bound, &found)?;
        if found.state != InstallationState::Active {
            return Err(InstallationError::InvalidTransition { from: found.state });
        }
        let pk = found.app_pk.ok_or(InstallationError::KeyMissing)?;
        let current = fetch_app_key(&tx, pk)?.ok_or(InstallationError::KeyMissing)?;
        if current.is_destroyed() || !current.has_reason(KeyDisableReason::Restore) {
            return Err(InstallationError::NotRestored);
        }
        let actor = Actor::Principal(owner.did());
        let mut detail = installation_detail(&mutation_detail(&bound), &found);
        detail.insert("key".to_owned(), pk.to_string());
        detail.insert("removed_reason".to_owned(), "restore".to_owned());
        audit::append(
            &tx,
            bound.now(),
            actor,
            action::INSTALLATION_RESUMED,
            &detail,
        )?;
        // A calendar schedule starts again from this moment: nothing that
        // fell while the key was disabled runs.
        schedule::restart_cursor(&tx, &found, MissedReason::KeyDisabled, bound.now())?;
        let key = app_key::clear_restore_in(
            &tx,
            actor,
            pk,
            operation_text(&bound).as_deref(),
            bound.now(),
        )?
        .ok_or(InstallationError::NotRestored)?;
        let installation =
            fetch_installation(&tx, id)?.ok_or(DatabaseError::corrupt("installation"))?;
        let value = Resumed { installation, key };
        let response = respond(&value);
        mutation::record(&tx, &bound, action::INSTALLATION_RESUMED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh { value, response })
    }

    /// Sets, pauses or resumes an installation's calendar schedule (the
    /// owner, signed; Step 4f).
    ///
    /// In one immediate transaction: the replay check (the operation ID
    /// bound to `installation.schedule_changed` and the installation), then
    /// the signer must be the owner and `active` in the installation's
    /// generation; the installation `pending_consent` or `active`; and it
    /// must have a calendar schedule: one made manual or on an interval is
    /// [`InstallationError::ScheduleFixed`], for it stays on that for life.
    /// A [`ScheduleChange::Set`] is checked against `bounds` as an install
    /// is. An installation takes at most [`SCHEDULE_CHANGES_PER_HOUR`]
    /// changes in the hour that begins with the first of them; one more is
    /// [`InstallationError::ScheduleChangedTooOften`], so a member cannot
    /// fill the audit log through this route. Then, whatever the change: `schedule_rev` rises by one and the
    /// cursor is set to the request's time (left unset before consent), so
    /// nothing that fell earlier runs and nothing is backfilled; a pause
    /// stops the scheduler making jobs and a resume starts it again from
    /// now. `installation.schedule_changed` (the change, the old and new
    /// text, the policy, paused or not, the revision) is appended and
    /// `respond`'s response stored. A job already made is left alone.
    ///
    /// # Errors
    ///
    /// [`InstallationError::UnknownInstallation`],
    /// [`InstallationError::NotOwner`], [`InstallationError::MemberNotActive`],
    /// [`InstallationError::InvalidTransition`],
    /// [`InstallationError::ScheduleFixed`],
    /// [`InstallationError::ScheduleTooFrequent`],
    /// [`InstallationError::ScheduleChangedTooOften`],
    /// [`InstallationError::OperationConflict`] and
    /// [`InstallationError::Database`]; each writes nothing.
    pub fn change_installation_schedule<F>(
        &mut self,
        mutation: &Mutation,
        id: &str,
        change: &ScheduleChange,
        bounds: &ScheduleBounds,
        respond: F,
    ) -> Result<Outcome<Installation>, InstallationError>
    where
        F: FnOnce(&Installation) -> StoredResponse,
    {
        let tx = self.write()?;
        let bound = bound_installation(mutation, id);
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, &bound, action::INSTALLATION_SCHEDULE_CHANGED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let found = fetch_installation(&tx, id)?.ok_or(InstallationError::UnknownInstallation)?;
        let owner = require_owner(&tx, &bound, &found)?;
        if !matches!(
            found.state,
            InstallationState::PendingConsent | InstallationState::Active
        ) {
            return Err(InstallationError::InvalidTransition { from: found.state });
        }
        let Some(old_text) = found.calendar.as_deref() else {
            return Err(InstallationError::ScheduleFixed);
        };
        // The hourly limit is a read, so it comes before the gap search too.
        let (window_from, window_changes) = change_window(&tx, id, bound.now())?;
        let (text, tz, missed, paused) = match change {
            ScheduleChange::Set { schedule, missed } => {
                let missed = missed.unwrap_or(found.missed);
                // Last, after the replay, existence, owner, state and
                // `schedule_fixed` refusals: a request that is refused
                // cheaply never pays for the search.
                let gap = schedule.min_gap_from(mutation.now());
                bounds.check_calendar(schedule, gap, missed)?;
                (schedule.as_str(), schedule.tz(), missed, found.paused)
            }
            ScheduleChange::Pause => (old_text, found.tz.as_str(), found.missed, true),
            ScheduleChange::Resume => (old_text, found.tz.as_str(), found.missed, false),
        };
        // The floor only rises, except that a floor already more than the
        // tolerance ahead of the clock (a change made while the clock was
        // stepped forward) is replaced by the time of this explicit act.
        let now = bound.now();
        let replaced_floor = found.floor.filter(|floor| {
            floor.as_secs()
                > now
                    .as_secs()
                    .saturating_add(schedule::CLOCK_STEP_SLACK_SECS)
        });
        let new_floor = match found.floor {
            Some(floor) if replaced_floor.is_none() => floor.max(now),
            _ => now,
        };
        let changed = tx.execute(
            "UPDATE installation SET schedule_cron = ?2, schedule_missed = ?3, \
             schedule_paused = ?4, schedule_rev = schedule_rev + 1, \
             schedule_cursor = CASE WHEN state = 'active' THEN ?5 ELSE NULL END, \
             schedule_hold_noted = NULL, \
             schedule_floor = CASE WHEN state = 'active' THEN ?9 ELSE NULL END, \
             schedule_changes_from = ?6, schedule_changes = ?7, schedule_tz = ?8 \
             WHERE id = ?1 AND state IN ('pending_consent', 'active') \
               AND schedule_cron IS NOT NULL",
            params![
                id,
                text,
                missed.as_str(),
                paused,
                time_to_sql(bound.now())?,
                time_to_sql(window_from)?,
                to_sql_int(window_changes)?,
                tz,
                time_to_sql(new_floor)?
            ],
        )?;
        if changed != 1 {
            return Err(InstallationError::InvalidTransition { from: found.state });
        }
        let updated = fetch_installation(&tx, id)?.ok_or(DatabaseError::corrupt("installation"))?;
        let mut detail = installation_detail(&mutation_detail(&bound), &updated);
        detail.insert("change".to_owned(), change.as_str().to_owned());
        detail.insert("old_cron".to_owned(), old_text.to_owned());
        detail.insert("new_cron".to_owned(), text.to_owned());
        detail.insert("old_tz".to_owned(), found.tz.clone());
        detail.insert("new_tz".to_owned(), tz.to_owned());
        detail.insert("old_missed".to_owned(), found.missed.as_str().to_owned());
        detail.insert("missed".to_owned(), missed.as_str().to_owned());
        detail.insert("paused".to_owned(), paused.to_string());
        detail.insert("rev".to_owned(), updated.schedule_rev.to_string());
        if let Some(floor) = replaced_floor.filter(|_| found.state == InstallationState::Active) {
            detail.insert("replaced_floor".to_owned(), floor.as_secs().to_string());
        }
        audit::append(
            &tx,
            bound.now(),
            Actor::Principal(owner.did()),
            action::INSTALLATION_SCHEDULE_CHANGED,
            &detail,
        )?;
        let response = respond(&updated);
        mutation::record(
            &tx,
            &bound,
            action::INSTALLATION_SCHEDULE_CHANGED,
            &response,
        )?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: updated,
            response,
        })
    }

    /// Lists the calendar installations the scheduler considers (Step 4f):
    /// `active`, with a calendar schedule that is not paused, whose owner
    /// is `active` in their generation, whose application is not
    /// `disabled`, and whose key is enabled, oldest first. Unlike an
    /// interval installation, one whose key is disabled (after a restore,
    /// until the owner resumes it) is not listed, so no job is made for it
    /// to run stale later.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn calendar_installations(&self) -> Result<Vec<Installation>, DatabaseError> {
        if self.schema < STEP7_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let sql = format!(
            "{INSTALLATION_SELECT} JOIN member m ON m.did = i.owner \
             JOIN application a ON a.id = i.application_id \
             JOIN app_key k ON k.pk = i.app_pk \
             WHERE {} ORDER BY i.created_at, i.id",
            schedule::CALENDAR_DUE
        );
        query_installations(&self.conn, &sql, [])
    }

    /// Returns the response stored for an installation operation that was
    /// already committed, writing nothing: the read-only form of the replay
    /// check, bound exactly as the operation binds it. `action` is the
    /// operation's audit action ([`action::INSTALLATION_CREATED`],
    /// [`action::CONSENT_RECORDED`], [`action::INSTALLATION_WITHDRAWN`],
    /// [`action::GRANT_CLEANUP_REPORTED`], [`action::INSTALLATION_RESUMED`],
    /// [`action::INSTALLATION_SCHEDULE_CHANGED`], or
    /// [`action::JOB_CREATED`] for `run`).
    ///
    /// # Errors
    ///
    /// [`InstallationError::OperationConflict`] when the operation ID was
    /// used by a different request, and [`InstallationError::Database`].
    pub fn installation_operation_response(
        &self,
        mutation: &Mutation,
        target: InstallationTarget<'_>,
        action: &str,
    ) -> Result<Option<StoredResponse>, InstallationError> {
        let bound = match target {
            InstallationTarget::Create => {
                let owner = member(&self.conn, mutation.actor())?;
                mutation.bound_to_member(mutation.actor(), owner.as_ref().map(Member::generation))
            }
            InstallationTarget::Installation(id) => bound_installation(mutation, id),
        };
        Ok(mutation::peek(&self.conn, &bound, action)?)
    }

    /// Reads one installation.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn installation(&self, id: &str) -> Result<Option<Installation>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(None);
        }
        fetch_installation_at(&self.conn, self.schema, id)
    }

    /// Lists an owner's installations in one generation, oldest first: the
    /// owner's `GET /api/v1/installations` passes the member's current
    /// generation, so a later generation starts with none.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn installations_of(
        &self,
        owner: DidNostr,
        generation: u64,
    ) -> Result<Vec<Installation>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let sql = format!(
            "{} WHERE i.owner = ?1 AND i.generation = ?2 ORDER BY i.created_at, i.id",
            installation_select(self.schema)
        );
        query_installations(
            &self.conn,
            &sql,
            params![owner.to_string(), to_sql_int(generation)?],
        )
    }

    /// Lists every installation, oldest first.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn installations(&self) -> Result<Vec<Installation>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let sql = format!(
            "{} ORDER BY i.created_at, i.id",
            installation_select(self.schema)
        );
        query_installations(&self.conn, &sql, [])
    }

    /// Lists the `pending_consent` installations with no key yet, oldest
    /// first: the rows a restart finishes by having the signer create the
    /// key and calling [`attach_installation_key`](Self::attach_installation_key).
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn installations_without_key(&self) -> Result<Vec<Installation>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let sql = format!(
            "{} WHERE i.state = 'pending_consent' AND i.app_pk IS NULL \
             ORDER BY i.created_at, i.id",
            installation_select(self.schema)
        );
        query_installations(&self.conn, &sql, [])
    }

    /// Lists the interval installations the scheduler runs: `active`, with
    /// a non-zero `schedule_secs`, whose owner is `active` in their
    /// generation and whose application is not `disabled`, oldest first.
    /// Calendar installations are listed by
    /// [`calendar_installations`](Self::calendar_installations).
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn scheduled_installations(&self) -> Result<Vec<Installation>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let sql = format!(
            "{} JOIN member m ON m.did = i.owner \
             JOIN application a ON a.id = i.application_id \
             WHERE i.state = 'active' AND i.schedule_secs > 0 \
               AND m.state = 'active' AND m.generation = i.generation \
               AND a.state <> 'disabled' \
             ORDER BY i.created_at, i.id",
            installation_select(self.schema)
        );
        query_installations(&self.conn, &sql, [])
    }

    /// Lists an installation's grant rows, in manifest order.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn grant_records(&self, id: &str) -> Result<Vec<GrantRecord>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        grant_records(&self.conn, id)
    }

    /// Returns the consent request body and its event, verbatim, once an
    /// installation is consented: the node's only record of the grant.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn consent_record(&self, id: &str) -> Result<Option<ConsentRecord>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(None);
        }
        let row = self
            .conn
            .query_row(
                "SELECT consent_request, consent_event FROM installation WHERE id = ?1",
                [id],
                |row| {
                    let request: Option<Vec<u8>> = row.get(0)?;
                    let event: Option<Vec<u8>> = row.get(1)?;
                    Ok(request.zip(event))
                },
            )
            .optional()?
            .flatten();
        Ok(row.map(|(request, event)| ConsentRecord { request, event }))
    }

    /// Summarises one installation (see [`InstallationSummary`]).
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn installation_summary(
        &self,
        id: &str,
    ) -> Result<Option<InstallationSummary>, DatabaseError> {
        match self.installation(id)? {
            Some(installation) => self.summarise(installation).map(Some),
            None => Ok(None),
        }
    }

    /// Summarises every installation, oldest first: the administrator's
    /// `GET /api/v1/installations` and what `verify-restore` prints (each
    /// installation with its owner, state and key reasons).
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn installation_summaries(&self) -> Result<Vec<InstallationSummary>, DatabaseError> {
        self.installations()?
            .into_iter()
            .map(|installation| self.summarise(installation))
            .collect()
    }

    fn summarise(&self, installation: Installation) -> Result<InstallationSummary, DatabaseError> {
        let application = fetch_application(&self.conn, &installation.application_id)?
            .ok_or(DatabaseError::corrupt("application"))?;
        let key = match installation.app_pk {
            Some(pk) => fetch_app_key(&self.conn, pk)?,
            None => None,
        };
        let grants = grant_records(&self.conn, &installation.id)?;
        let jobs = job_counts(&self.conn, &installation.id)?;
        Ok(InstallationSummary {
            application_name: application.name().to_owned(),
            application_version: application.version().to_owned(),
            sidecar_enabled: serde_json::from_str::<stratum_node_core::Manifest>(
                application.manifest_json(),
            )
            .ok()
            .filter(|m| m.profile == stratum_node_core::ManifestProfile::Sidecar)
            .map(|_| {
                installation.state() == InstallationState::Active
                    && !installation.schedule_paused()
                    && application.state() != ApplicationState::Disabled
            }),
            installation,
            key,
            grants,
            jobs,
        })
    }
}

/// The window a schedule change at `now` falls in, and the changes counted
/// in it with this one: the installation's current window while it is
/// less than [`SCHEDULE_CHANGE_WINDOW_SECS`] old, a new one from `now`
/// otherwise (also when the clock has gone back past the window's start).
///
/// # Errors
///
/// [`InstallationError::ScheduleChangedTooOften`] when the current window
/// already holds [`SCHEDULE_CHANGES_PER_HOUR`] changes.
fn change_window(
    conn: &Connection,
    id: &str,
    now: UnixTime,
) -> Result<(UnixTime, u64), InstallationError> {
    let (from, changes): (Option<i64>, i64) = conn
        .query_row(
            "SELECT schedule_changes_from, schedule_changes FROM installation WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(DatabaseError::from)?;
    let changes = from_sql_int(changes, "schedule_changes")?;
    let current = from
        .map(time_from_sql)
        .transpose()?
        .and_then(|from| {
            Some((
                from,
                from.as_secs().checked_add(SCHEDULE_CHANGE_WINDOW_SECS)?,
            ))
        })
        .filter(|(from, end)| *from <= now && now.as_secs() < *end);
    match current {
        Some((_, end)) if changes >= SCHEDULE_CHANGES_PER_HOUR => {
            Err(InstallationError::ScheduleChangedTooOften {
                retry_at: UnixTime::from_secs(end),
            })
        }
        Some((from, _)) => Ok((from, changes.saturating_add(1))),
        None => Ok((now, 1)),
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

/// The LAN destinations as an audit detail value.
fn lan_text(lan: &[stratum_node_core::LanDestination]) -> String {
    lan.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

// Sidecars have no interval or calendar. The same durable pause bit controls
// their supervisor. This keeps recovery and backups on the existing schema.
impl Store {
    /// Active service installations due a new lease generation. Existing jobs
    /// retain the runner's retry and settlement rules. Avoid a crash loop even
    /// for an image which exits successfully without serving requests.
    ///
    /// # Errors
    /// Returns a database error if the eligible installations cannot be read.
    pub fn sidecars_due(&self, now: UnixTime) -> Result<Vec<(String, u64, u64)>, DatabaseError> {
        if self.schema < STEP7_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let mut query = self.conn.prepare(
            "SELECT i.id, i.generation, COALESCE(last.period,0)
             FROM installation i JOIN application a ON i.application_id=a.id
             JOIN member m ON m.did=i.owner JOIN app_key k ON k.pk=i.app_pk
             LEFT JOIN job last ON last.installation_id=i.id AND last.period=(
               SELECT MAX(j.period) FROM job j WHERE j.installation_id=i.id)
             WHERE i.state='active' AND i.schedule_paused=0 AND i.schedule_cron IS NULL
             AND i.schedule_secs=0 AND m.state='active' AND m.generation=i.generation
             AND a.state <> 'disabled' AND k.enabled=1 AND k.destroyed=0 AND k.destroy_pending=0
             AND CASE WHEN json_valid(a.manifest_json) THEN json_extract(a.manifest_json,'$.profile') END = 'sidecar'
             AND (last.id IS NULL OR (last.updated_at <= ?1 AND last.state NOT IN ('pending','running')))
             ORDER BY last.updated_at, i.id LIMIT 64")?;
        let mut rows = query.query([time_to_sql(now)?.saturating_sub(30)])?;
        let mut due = Vec::new();
        while let Some(row) = rows.next()? {
            due.push((
                row.get(0)?,
                from_sql_int(row.get(1)?, "generation")?,
                from_sql_int(row.get(2)?, "period")? + 1,
            ));
        }
        Ok(due)
    }

    /// Atomically stop (revoking leases and cancelling pending starts), start,
    /// or reserve a member invocation of one sidecar. A replay can never
    /// re-deliver a call. Only a receipt is stored, never tool inputs/outputs.
    ///
    /// # Errors
    /// Rejects stale, unauthorised or invalid operations and failed writes.
    pub fn sidecar_operation(
        &mut self,
        mutation: &Mutation,
        id: &str,
        operation: SidecarOperation<'_>,
        response: StoredResponse,
    ) -> Result<Outcome<()>, InstallationError> {
        let tx = self.write()?;
        let bound = bound_installation(mutation, id);
        let action = match operation {
            SidecarOperation::Call(_) => action::SIDECAR_CALLED,
            SidecarOperation::SetRunning(_) => action::SIDECAR_CHANGED,
        };
        if let ReplayCheck::Replayed(stored) = mutation::check(&tx, &bound, action)? {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let found = fetch_installation(&tx, id)?.ok_or(InstallationError::UnknownInstallation)?;
        let owner = require_owner(&tx, &bound, &found)?;
        let application = fetch_application(&tx, found.application_id())?
            .ok_or(InstallationError::UnknownApplication)?;
        let manifest =
            serde_json::from_str::<stratum_node_core::Manifest>(application.manifest_json()).ok();
        let Some(manifest) =
            manifest.filter(|m| m.profile == stratum_node_core::ManifestProfile::Sidecar)
        else {
            return Err(InstallationError::ScheduleFixed);
        };
        if found.state() != InstallationState::Active
            || application.state() == ApplicationState::Disabled
        {
            return Err(InstallationError::InvalidTransition {
                from: found.state(),
            });
        }
        let actor = Actor::Principal(owner.did());
        let mut detail = mutation_detail(&bound);
        detail.insert("installation".into(), id.into());
        match operation {
            SidecarOperation::SetRunning(running) => {
                tx.execute(
                    "UPDATE installation SET schedule_paused=?2 WHERE id=?1",
                    params![id, !running],
                )?;
                detail.insert("running".into(), running.to_string());
                if !running {
                    revoke_and_cancel(&tx, Scope::Installation(id), actor, &detail, bound.now())?;
                }
            }
            SidecarOperation::Call(tool) => {
                if found.paused || !manifest.tools.iter().any(|t| t == tool) {
                    return Err(InstallationError::ScheduleFixed);
                }
                detail.insert("tool".into(), tool.into());
            }
        }
        audit::append(&tx, bound.now(), actor, action, &detail)?;
        mutation::record(&tx, &bound, action, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: (),
            response,
        })
    }
}

/// Member operation for an installation-scoped service.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum SidecarOperation<'a> {
    /// Change desired state without changing the owner's pod grant.
    SetRunning(bool),
    /// Reserve a single, declared tool invocation.
    Call(&'a str),
}
