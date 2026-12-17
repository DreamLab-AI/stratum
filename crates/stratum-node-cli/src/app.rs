//! `stratum app …`: a member's applications, through the gate. The
//! catalogue, installing with the ACL preview, conditional writes and
//! read-back, the installation reads, manual runs, calendar schedules,
//! withdrawal with its ACL cleanup, and resume after a restore.

use std::collections::HashMap;
use std::fmt::Write as _;

use serde::de::DeserializeOwned;
use serde_json::{json, Value as Json};
use stratum_node_core::{
    calendar_time_text, check_schedule_secs, render_offered, ApplicationId, CalendarSchedule,
    Catalogue, CatalogueEntry, CleanupRequest, CleanupResponse, ConsentRequest, ConsentResponse,
    ContainerPath, CreateInstallationRequest, CreateInstallationResponse, DidNostr, EgressTerms,
    GrantState, InstallationActionRequest, InstallationId, InstallationList, InstallationState,
    InstallationView, JobList, MissedPolicy, NostrSecretKey, OfferedGrant, OperationId, PodPath,
    ResumeInstallationResponse, RunRequest, RunResponse, ScheduleAction, ScheduleRequest,
    ScheduleResponse, ScheduleView, Sha256Digest, UnixTime, WithdrawResponse, WorkspaceMode,
    CALENDAR_TZ_UTC, MISSED_GRACE_SECS,
};

use crate::acl::{self, AclDocument, Authorisation, Governing};
use crate::client::{self, MAX_RESPONSE_BYTES};
use crate::error::CliError;
use crate::exit;
use crate::gate::{GateClient, Precondition, Request, Route, ANY, JSON};
use crate::origin::GateTarget;
use crate::output::sanitize;
use crate::session::{operation_id, to_body, Confirmation, Session};
use crate::wire::NoticeResponse;

mod egress;
mod secret;
mod sidecar;

pub(crate) const PROVIDER_NOTICE: &str = concat!(
    "Shared tools may send signed arguments to an operator-approved provider and spend your budget. ",
    "Only submit data approved for that provider."
);

pub(crate) fn has_shared(tools: &[String]) -> bool {
    tools.iter().any(|tool| tool.starts_with("shared_"))
}

pub use sidecar::ServiceAction;

pub use egress::EGRESS_STATEMENT;
pub use secret::{SecretDeleteOptions, SecretSetOptions, SecretSource, SECRET_STATEMENT};

/// `GET` route: the catalogue of approved applications.
const CATALOGUE: &str = "/api/v1/catalogue";
/// The installations route; each installation is `INSTALLATIONS/<id>`.
const INSTALLATIONS: &str = "/api/v1/installations";
/// `GET` route, unsigned: the admission notice, which names the node.
const NOTICE: &str = "/api/v1/admission/notice";
/// The media type an ACL is written with.
const TURTLE: &str = "text/turtle";
/// The largest ACL read.
const MAX_ACL_BYTES: u64 = 1024 * 1024;
/// How many times one container's write starts again from its read, after
/// the governing ACL changed or a conditional write lost a race.
pub(crate) const MAX_ACL_ATTEMPTS: u32 = 5;

/// The statement `app install` prints before it asks (ADR D12, contract
/// "The client previews").
///
/// # Examples
///
/// ```
/// assert!(stratum_node_cli::OPERATOR_STATEMENT.contains("root on the host"));
/// ```
pub const OPERATOR_STATEMENT: &str = "The node's operator has root on the host: they can read \
     workspaces, the tenant daemon's data (where this application's containers run) and backups, \
     which hold your pod. Stratum states this; it does not prevent it.";

/// What `app install` prints, with the least usable size, before it asks
/// about an installation that is given a workspace.
///
/// # Examples
///
/// ```
/// assert!(stratum_node_cli::WORKSPACE_STATEMENT.contains("not backed up"));
/// ```
pub const WORKSPACE_STATEMENT: &str = "the exact size is given after consent. Workspaces are not \
     backed up, and the operator can read them.";

/// What `app install` and `app schedule` print about every calendar
/// schedule before they ask: the three things a crontab line does not say
/// by itself.
///
/// # Examples
///
/// ```
/// let statement = stratum_node_cli::SCHEDULE_STATEMENT;
/// assert!(statement.contains("UTC"));
/// assert!(statement.contains("--tz"));
/// assert!(statement.contains("at most the latest missed run"));
/// assert!(statement.contains("never two runs at once"));
/// ```
pub const SCHEDULE_STATEMENT: &str = "Times are read in UTC unless a zone is given with --tz (`app schedule set` keeps the installation's zone unless --tz says otherwise); in a zone they follow its clock changes: a time that does not exist runs once, at the change, and a time that happens twice runs once, at the earlier instant. After the node was down, or while the member was suspended, at most the latest missed run is made up, once. There are never two runs at once: a run still going when the next is due delays it.";

/// What `app install` prints when the node recorded the consent but could
/// prepare no workspace slot.
const NO_SLOT_NOTICE: &str = "no workspace slot could be prepared now; the node assigns one when \
     a slot is free, and jobs that need it fail until then";

/// Options for [`Session::app_install`].
///
/// # Examples
///
/// ```
/// use stratum_node_cli::{Confirmation, InstallOptions};
/// use stratum_node_core::WorkspaceMode;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// // `stratum app install <application> --schedule 3600 --yes`
/// let options = InstallOptions {
///     application: "0123456789abcdef0123456789abcdef".parse()?,
///     schedule_secs: 3600,
///     calendar: None,
///     missed: None,
///     workspace: WorkspaceMode::None,
///     operation_id: None,
///     confirmation: Confirmation::Assumed,
/// };
/// assert_eq!(options.schedule_secs, 3600);
///
/// // `stratum app install <application> --calendar "30 6 * * 1-5" --yes`
/// let weekdays = InstallOptions {
///     schedule_secs: 0,
///     calendar: Some("30 6 * * 1-5".parse()?),
///     ..options
/// };
/// assert!(weekdays.calendar.is_some());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct InstallOptions {
    /// The application to install, as the catalogue lists it.
    pub application: ApplicationId,
    /// The schedule interval in seconds: 0 for manual runs only or with a
    /// calendar schedule, otherwise 300 to 604800.
    pub schedule_secs: u64,
    /// A calendar schedule, read in UTC; `schedule_secs` must then be 0.
    pub calendar: Option<CalendarSchedule>,
    /// What becomes of missed runs of a calendar schedule; `None` takes
    /// `skip` where the application's manifest allows nothing else, and
    /// `run_latest` otherwise. Only with `calendar`.
    pub missed: Option<MissedPolicy>,
    /// The workspace asked for; no more than the manifest allows. Every mode
    /// other than `none` is refused by a node without workspace slots, or
    /// with none free.
    pub workspace: WorkspaceMode,
    /// The operation ID of the create request; random when `None`. Pass the
    /// one a previous run printed, with the same application, schedule,
    /// missed-run policy and workspace, to continue that installation
    /// rather than create another.
    /// The consent's operation ID is derived from it, so a continued run
    /// sends the same consent again and the node answers the one it
    /// recorded.
    pub operation_id: Option<String>,
    /// Whether to ask before writing the grant.
    pub confirmation: Confirmation,
}

/// One container of an install: what governs it now and the ACL the client
/// would write.
#[derive(Debug, Clone)]
struct Planned {
    /// The granted container.
    container: PodPath,
    /// Its ACL.
    acl: PodPath,
    /// What governs the container now.
    fingerprint: Fingerprint,
    /// The container's own ACL, byte for byte, if it has one.
    previous: Option<Vec<u8>>,
    /// The new ACL's statements.
    document: AclDocument,
    /// The new ACL's text.
    text: String,
}

/// Which ACL governs a container, and its entity tag: what the reread
/// before a write compares.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Fingerprint {
    /// The container's own ACL.
    Own(String),
    /// An ancestor's ACL.
    Inherited(PodPath, String),
    /// A planned ancestor ACL of this install, not yet written.
    Planned(PodPath),
    /// No ACL.
    Nothing,
}

/// An ACL this run wrote, kept so it can be removed again.
#[derive(Debug, Clone)]
struct Written {
    /// The ACL path.
    acl: PodPath,
    /// The container's own ACL before the write, or `None` if the client
    /// created it.
    previous: Option<Vec<u8>>,
    /// The entity tag read back after the write.
    etag: String,
}

/// The result of a conditional `PUT`.
enum Put {
    /// Written.
    Done,
    /// 412: the condition did not hold.
    Lost,
}

/// A tenant's context for one command: the gate, the key and its DID.
struct Tenant<'a> {
    session: &'a Session,
    gate: GateClient,
    key: NostrSecretKey,
    owner: DidNostr,
}

impl Session {
    /// `stratum app catalogue`: lists the applications this node has
    /// approved, each with its manifest's name, version, image ID, granted
    /// containers and the most workspace it may be given. Signed.
    ///
    /// # Errors
    ///
    /// Key, transport, protocol and server errors (`suspended` while the
    /// membership is suspended).
    pub fn app_catalogue(&self, target: &GateTarget) -> Result<u8, CliError> {
        self.with_tenant(target, |tenant| {
            let (catalogue, raw): (Catalogue, Json) = tenant.get(CATALOGUE)?;
            self.output().json(&raw)?;
            if catalogue.applications.is_empty() {
                self.output()
                    .line("no applications are approved on this node")?;
            }
            for entry in &catalogue.applications {
                for line in describe_entry(entry) {
                    self.output().line(&line)?;
                }
            }
            Ok(exit::OK)
        })
    }

    /// `stratum app install <application> [--schedule <secs> | --calendar
    /// "<cron>"] [--missed run-latest|skip] [--workspace none|read|write]
    /// [--yes]`: installs an application in the caller's pod. Signed.
    ///
    /// **Calendar schedules.** `calendar` is one UTC minute or five cron fields, read in
    /// UTC, already parsed by the node's own parser
    /// ([`CalendarSchedule`]), so a schedule the node would refuse for its
    /// form never leaves the client. The preview shows the schedule,
    /// up to three upcoming runs in UTC, the missed-run rule in force and
    /// [`SCHEDULE_STATEMENT`]. A schedule that runs more often than the
    /// node or the application allows, or a policy the application
    /// forbids, is refused by the node (`schedule_too_frequent`,
    /// `schedule_fixed`: exit 58), and so is an installation past the
    /// member's limit (`member_limit`: exit 59); nothing was stored.
    ///
    /// 1. Reads the catalogue entry, and creates the installation
    ///    (`pending_consent`), which gives the application's key and the
    ///    offered grant.
    /// 2. Renders the grant again from the manifest with
    ///    [`render_offered`] and refuses unless every byte and hash matches
    ///    the offer.
    /// 3. For each granted container, reads the ACL that governs it now
    ///    (its own, or the nearest ancestor's) and builds its new ACL: the
    ///    owner's control, every rule of its own ACL unchanged, inherited
    ///    `acl:default` rules materialised, `acl:accessTo`-only ones not
    ///    copied, and the offered rule. A statement the client does not
    ///    evaluate is refused, and the application is never given
    ///    `Control`.
    /// 4. Prints the diff of each ACL, the owner, the application, its
    ///    version and image ID and [`OPERATOR_STATEMENT`], and asks.
    /// 5. For each container: checks the installation is still
    ///    `pending_consent`, rereads the governing ACL and starts again if
    ///    its entity tag changed, writes with `If-Match` (or
    ///    `If-None-Match: *` when the container had no ACL), starts again on
    ///    412, and reads the ACL back, comparing parsed statements.
    /// 6. Sends consent only if every read-back matched. On a mismatch, a
    ///    refused consent or an installation that is no longer
    ///    `pending_consent`, removes what it wrote.
    ///
    /// The operation ID of the create request is printed first; declining
    /// leaves the installation `pending_consent` with nothing written.
    ///
    /// **Workspaces.** For a workspace other than `none`, the preview
    /// states the mode, the least usable size the node gives
    /// (`workspace_min_usable_bytes` of the create answer) and
    /// [`WORKSPACE_STATEMENT`]. After consent the client prints the slot and
    /// its exact usable size, or, when the node could prepare no slot, that
    /// it assigns one when a slot is free; both exit 0.
    ///
    /// **A 503 at consent.** The node records a consent before its runner
    /// prepares the workspace and its signer enables the key, so
    /// `runner_unavailable` or `signer_unavailable` does not say whether the
    /// consent stands. The client then reads the installation and never
    /// removes the ACLs: `active` means the consent is recorded,
    /// `pending_consent` that nothing was committed. Either way the error
    /// says which, and running `install` again with the same
    /// `--operation-id` finishes it: a run that finds the installation
    /// already `active` writes nothing and sends the same consent again.
    /// Only a 4xx refusal of consent removes what was written.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] for a schedule out of range, an interval beside
    /// a calendar schedule, a missed-run policy without a calendar
    /// schedule, a workspace above the manifest's or an application not in
    /// the catalogue;
    /// [`CliError::NotConfirmed`]; [`CliError::Refused`] for an offer that
    /// is not the one the manifest renders, or an ACL that would give the
    /// application `Control`; [`CliError::AclNotEvaluated`];
    /// [`CliError::ReadBackMismatch`]; [`CliError::ConsentRefused`]; and
    /// key, transport, protocol and server errors (`workspace_unavailable`,
    /// `application_unavailable`, `precondition_failed` when a container
    /// kept changing, and `runner_unavailable` or `signer_unavailable` at
    /// consent, whose message says whether the consent was recorded).
    pub fn app_install(
        &self,
        target: &GateTarget,
        options: &InstallOptions,
    ) -> Result<u8, CliError> {
        check_schedule_secs(options.schedule_secs).map_err(|_| {
            CliError::Usage(
                "--schedule must be 0 (manual runs only) or 300 to 604800 seconds".to_owned(),
            )
        })?;
        if options.calendar.is_some() && options.schedule_secs != 0 {
            return Err(CliError::Usage(
                "--schedule and --calendar exclude each other: an installation runs on an \
                 interval or on a calendar"
                    .to_owned(),
            ));
        }
        if options.missed.is_some() && options.calendar.is_none() {
            return Err(CliError::Usage(
                "--missed goes with --calendar: an interval always makes up its latest missed \
                 run"
                .to_owned(),
            ));
        }
        let operation = operation_id(options.operation_id.as_deref())?;
        self.with_tenant(target, |tenant| tenant.install(options, &operation))
    }

    /// `stratum app list`: lists the caller's installations with their
    /// state, grant and job counts, and any ACL cleanup still pending.
    /// Signed.
    ///
    /// # Errors
    ///
    /// Key, transport, protocol and server errors.
    pub fn app_list(&self, target: &GateTarget) -> Result<u8, CliError> {
        self.with_tenant(target, |tenant| {
            let (list, raw): (InstallationList, Json) = tenant.get(INSTALLATIONS)?;
            for view in &list.installations {
                if view.owner != tenant.owner {
                    return Err(CliError::Refused(format!(
                        "the node listed installation {} of {} among yours",
                        view.installation, view.owner
                    )));
                }
            }
            self.output().json(&raw)?;
            if list.installations.is_empty() {
                self.output().line("no installations")?;
            }
            for view in &list.installations {
                self.output().line(&summary_line(view))?;
            }
            Ok(exit::OK)
        })
    }

    /// `stratum app show <installation>`: prints one installation: state,
    /// application and key, schedule, workspace, key-disable reasons, grant
    /// and pending cleanup, the enforcement parts while a withdrawal or
    /// suspension is being enforced, and job counts. Signed.
    ///
    /// # Errors
    ///
    /// [`CliError::Refused`] for an answer naming another installation or
    /// owner, and key, transport, protocol and server errors.
    pub fn app_show(
        &self,
        target: &GateTarget,
        installation: &InstallationId,
    ) -> Result<u8, CliError> {
        self.with_tenant(target, |tenant| {
            let (view, raw) = tenant.installation(installation)?;
            self.output().json(&raw)?;
            for line in describe_view(&view) {
                self.output().line(&line)?;
            }
            Ok(exit::OK)
        })
    }

    /// `stratum app jobs <installation>`: lists the installation's jobs:
    /// period, state, attempts, outcome and the result the job reported.
    /// Signed.
    ///
    /// # Errors
    ///
    /// Key, transport, protocol and server errors.
    pub fn app_jobs(
        &self,
        target: &GateTarget,
        installation: &InstallationId,
    ) -> Result<u8, CliError> {
        self.with_tenant(target, |tenant| {
            let path = format!("{INSTALLATIONS}/{installation}/jobs");
            let (jobs, raw): (JobList, Json) = tenant.get(&path)?;
            if jobs.installation != *installation {
                return Err(CliError::Refused(format!(
                    "asked for the jobs of {installation}, the node answered with {}",
                    jobs.installation
                )));
            }
            self.output().json(&raw)?;
            if jobs.jobs.is_empty() {
                self.output().line("no jobs")?;
            }
            for job in &jobs.jobs {
                let mut line = format!(
                    "period {}  {}  job {}  attempts {}",
                    job.period, job.state, job.job, job.attempts
                );
                if let Some(outcome) = job.outcome {
                    let _ = write!(line, "  outcome {outcome}");
                }
                if let Some(resource) = &job.resource {
                    let _ = write!(line, "  resource {}", sanitize(resource));
                }
                if let Some(sha256) = &job.sha256 {
                    let _ = write!(line, "  sha256 {sha256}");
                }
                if let Some(length) = job.length {
                    let _ = write!(line, "  {length} bytes");
                }
                if let Some(code) = job.exit_code {
                    let _ = write!(line, "  exit {code}");
                }
                if let Some(at) = job.next_eligible_at {
                    let _ = write!(line, "  next attempt after {at}");
                }
                if let Some(at) = job.scheduled_for {
                    let _ = write!(line, "  scheduled for {}", calendar_time_text(at));
                }
                self.output().line(&line)?;
            }
            Ok(exit::OK)
        })
    }

    /// `stratum app run <installation> [--period <n>] [--yes]`: creates the
    /// job for period `n` if none exists. Asks first. Signed. A period that
    /// already has a job answers that job.
    ///
    /// Without a period the node takes the current minute, which only an
    /// installation on a calendar schedule has: a run in the minute of a
    /// scheduled run answers that run's job, and a run while another job
    /// of the installation is pending or running is refused (`conflict`),
    /// because an installation never runs two jobs at once. A manual or
    /// interval installation must name its period.
    ///
    /// # Errors
    ///
    /// [`CliError::NotConfirmed`], and key, transport, protocol and server
    /// errors.
    pub fn app_run(
        &self,
        target: &GateTarget,
        installation: &InstallationId,
        period: Option<u64>,
        operation_id_arg: Option<&str>,
        confirmation: Confirmation,
    ) -> Result<u8, CliError> {
        let operation = operation_id(operation_id_arg)?;
        let named = period.map_or_else(
            || "the current minute".to_owned(),
            |period| format!("period {period}"),
        );
        self.with_tenant(target, |tenant| {
            if !self.confirmed(
                &format!("run {named} of installation {installation} now?"),
                confirmation,
            )? {
                return Err(CliError::NotConfirmed);
            }
            tenant.note_operation(&operation, "")?;
            let body = to_body(&RunRequest {
                operation_id: operation.clone(),
                period,
            })?;
            let (answer, _raw): (RunResponse, Json) =
                tenant.post(&format!("{INSTALLATIONS}/{installation}/run"), &body)?;
            self.output().json(&json!({
                "operation_id": operation.as_str(),
                "installation": installation,
                "period": period,
                "job": answer.job,
                "state": answer.state,
            }))?;
            self.output()
                .line(&format!("{named}: job {} is {}", answer.job, answer.state))?;
            Ok(exit::OK)
        })
    }

    /// `stratum app schedule <installation> show`: prints the
    /// installation's schedule. For a calendar schedule: the date or fields
    /// and their zone, the missed-run rule, whether it is paused, its
    /// revision and, unless it is paused, up to three upcoming runs in UTC.
    /// Signed.
    ///
    /// # Errors
    ///
    /// Key, transport, protocol and server errors.
    pub fn app_schedule_show(
        &self,
        target: &GateTarget,
        installation: &InstallationId,
    ) -> Result<u8, CliError> {
        self.with_tenant(target, |tenant| {
            let (view, _raw) = tenant.installation(installation)?;
            if view.sidecar_enabled.is_some() {
                self.output().json(
                    &json!({"installation":installation,"sidecar_enabled":view.sidecar_enabled}),
                )?;
                self.output().line(&view_schedule_text(&view))?;
                return Ok(exit::OK);
            }
            let now = client::now()?;
            let next = view
                .schedule
                .as_ref()
                .filter(|schedule| !schedule.paused)
                .and_then(|schedule| schedule.calendar().ok())
                .map(|calendar| next_runs(&calendar, now))
                .unwrap_or_default();
            self.output().json(&json!({
                "installation": installation,
                "schedule_secs": view.schedule_secs,
                "schedule": view.schedule,
                "next_runs": next,
            }))?;
            self.output()
                .line(&format!("installation: {installation}"))?;
            if let Some(schedule) = &view.schedule {
                for line in describe_schedule(schedule, &next) {
                    self.output().line(&line)?;
                }
            } else {
                self.output()
                    .line(&format!("schedule: {}", interval_text(view.schedule_secs)))?;
                self.output().line(
                    "this installation has no calendar schedule, and cannot be given one: \
                     install the application again with --calendar",
                )?;
            }
            Ok(exit::OK)
        })
    }

    /// The time zone the installation's calendar schedule is read in now:
    /// what `schedule set` keeps when `--tz` is not given. The wire form of a
    /// schedule has no way to say "the zone in force" (an absent `tz` is
    /// `UTC`), so the client reads it and sends the zone explicitly.
    ///
    /// # Errors
    ///
    /// Key, transport, protocol and server errors. An installation with no
    /// calendar schedule answers `UTC`: the node then refuses the change
    /// itself (`schedule_fixed`, exit 58), as it always has.
    pub fn app_schedule_zone(
        &self,
        target: &GateTarget,
        installation: &InstallationId,
    ) -> Result<String, CliError> {
        let mut zone = None;
        self.with_tenant(target, |tenant| {
            let (view, _raw) = tenant.installation(installation)?;
            zone = view.schedule.map(|schedule| schedule.tz);
            Ok(exit::OK)
        })?;
        Ok(zone.unwrap_or_else(|| CALENDAR_TZ_UTC.to_owned()))
    }

    /// `stratum app schedule <installation> set --calendar "<cron>"
    /// [--missed run-latest|skip]`, `… pause` and `… resume`: changes the
    /// installation's calendar schedule. Asks first. Signed.
    ///
    /// `set` shows the new schedule, up to three upcoming runs in UTC and
    /// [`SCHEDULE_STATEMENT`] before it asks. Every change starts the
    /// schedule again from the node's time: nothing that fell earlier
    /// runs, and nothing is run to make up for a pause. A paused schedule
    /// makes no run; `stratum app run` still works.
    ///
    /// # Errors
    ///
    /// [`CliError::NotConfirmed`]; [`CliError::Refused`] when the node
    /// names an origin other than the one it was reached at, or answers
    /// with a schedule that is not the one asked for; and key, transport,
    /// protocol and server errors (`schedule_too_frequent` and
    /// `schedule_fixed`: exit 58; `not_found` for an installation that is
    /// not the caller's).
    pub fn app_schedule_change(
        &self,
        target: &GateTarget,
        installation: &InstallationId,
        options: &ScheduleOptions,
    ) -> Result<u8, CliError> {
        let operation = operation_id(options.operation_id.as_deref())?;
        self.with_tenant(target, |tenant| {
            tenant.change_schedule(installation, options, &operation)
        })
    }

    /// `stratum app withdraw <installation> [--yes]`: withdraws the
    /// installation, then removes its authorisation from every granted
    /// container's ACL and reports the cleanup, as
    /// [`app_cleanup`](Self::app_cleanup) does. Asks first. Signed.
    ///
    /// The node answers at once with `authorisation: enforcing`: its gate
    /// and proxy refuse the key once they take the new revision, or within
    /// 310 s. The ACL cleanup is the member's part: if it is interrupted,
    /// every `stratum app` command shows it pending until
    /// `stratum app cleanup` finishes it.
    ///
    /// # Errors
    ///
    /// [`CliError::NotConfirmed`]; [`CliError::CleanupPending`] (or
    /// [`CliError::AclNotEvaluated`]) when a container's ACL could not be
    /// cleaned; key, transport, protocol and server errors (`suspended`
    /// while the membership is suspended).
    pub fn app_withdraw(
        &self,
        target: &GateTarget,
        installation: &InstallationId,
        operation_id_arg: Option<&str>,
        confirmation: Confirmation,
    ) -> Result<u8, CliError> {
        let operation = operation_id(operation_id_arg)?;
        self.with_tenant(target, |tenant| {
            let question = format!(
                "withdraw installation {installation}? Its key is disabled and its jobs stop; \
                 then its authorisation is removed from each granted container's ACL"
            );
            if !self.confirmed(&question, confirmation)? {
                return Err(CliError::NotConfirmed);
            }
            tenant.note_operation(&operation, "")?;
            let body = to_body(&InstallationActionRequest {
                operation_id: operation.clone(),
            })?;
            let (answer, raw): (WithdrawResponse, Json) =
                tenant.post(&format!("{INSTALLATIONS}/{installation}/withdraw"), &body)?;
            if answer.state != InstallationState::Withdrawn {
                return Err(CliError::Refused(format!(
                    "the node reports installation {installation} as {} after withdraw",
                    answer.state
                )));
            }
            self.output().line(&format!(
                "installation {installation}: withdrawn; authorisation {}",
                answer.authorisation
            ))?;
            let (view, _raw) = tenant.installation(installation)?;
            let report = tenant.cleanup(&view, &answer.cleanup_pending)?;
            self.output().json(&json!({
                "operation_id": operation.as_str(),
                "installation": installation,
                "withdraw": raw,
                "cleanup": report.json(),
            }))?;
            report.finish(installation)
        })
    }

    /// `stratum app cleanup <installation> [--yes]`: finishes a withdrawn
    /// installation's ACL cleanup. Asks first. Signed.
    ///
    /// For each container the node lists as pending, the client reads its
    /// ACL, removes only the installation's authorisation, writes the ACL
    /// back with `If-Match` (starting again on 412), reads it back and
    /// compares the parsed statements, and reports that container cleaned
    /// at once, so an interruption keeps what was done. An ACL that no
    /// longer holds the authorisation counts as clean. Nothing is kept on
    /// this machine: the pending list is the node's.
    ///
    /// # Errors
    ///
    /// [`CliError::NotConfirmed`]; [`CliError::CleanupPending`] when a
    /// container could not be cleaned, or [`CliError::AclNotEvaluated`]
    /// when its ACL holds a statement the client does not evaluate; key,
    /// transport, protocol and server errors.
    pub fn app_cleanup(
        &self,
        target: &GateTarget,
        installation: &InstallationId,
        confirmation: Confirmation,
    ) -> Result<u8, CliError> {
        self.with_tenant(target, |tenant| {
            let (view, _raw) = tenant.installation(installation)?;
            if view.grant != GrantState::Withdrawn || view.cleanup_pending.is_empty() {
                self.output().json(&json!({
                    "installation": installation,
                    "grant": view.grant,
                    "cleanup_pending": [],
                }))?;
                self.output().line(&format!(
                    "installation {installation}: no ACL cleanup is pending (grant {})",
                    view.grant
                ))?;
                return Ok(exit::OK);
            }
            let question = format!(
                "remove installation {installation}'s authorisation from {} container ACL(s)?",
                view.cleanup_pending.len()
            );
            if !self.confirmed(&question, confirmation)? {
                return Err(CliError::NotConfirmed);
            }
            let report = tenant.cleanup(&view, &view.cleanup_pending)?;
            self.output().json(&json!({
                "installation": installation,
                "cleanup": report.json(),
            }))?;
            report.finish(installation)
        })
    }

    /// `stratum app resume <installation> [--yes]`: after a restore, enables
    /// the installation's key again by removing its `restore` reason. Asks
    /// first. Signed. Only an `active` installation of an `active` member
    /// can be resumed.
    ///
    /// # Errors
    ///
    /// [`CliError::NotConfirmed`], and key, transport, protocol and server
    /// errors (`conflict` for an installation that cannot be resumed).
    pub fn app_resume(
        &self,
        target: &GateTarget,
        installation: &InstallationId,
        operation_id_arg: Option<&str>,
        confirmation: Confirmation,
    ) -> Result<u8, CliError> {
        let operation = operation_id(operation_id_arg)?;
        self.with_tenant(target, |tenant| {
            if !self.confirmed(
                &format!("enable installation {installation}'s key again after the restore?"),
                confirmation,
            )? {
                return Err(CliError::NotConfirmed);
            }
            tenant.note_operation(&operation, "")?;
            let body = to_body(&InstallationActionRequest {
                operation_id: operation.clone(),
            })?;
            let (answer, _raw): (ResumeInstallationResponse, Json) =
                tenant.post(&format!("{INSTALLATIONS}/{installation}/resume"), &body)?;
            self.output().json(&json!({
                "operation_id": operation.as_str(),
                "installation": installation,
                "keys": answer.keys,
            }))?;
            self.output()
                .line(&format!("installation {installation}: key {}", answer.keys))?;
            Ok(exit::OK)
        })
    }

    /// Runs `command` as the key's tenant, then shows every withdrawn grant
    /// whose cleanup is not yet reported, whatever the command's outcome
    /// (contract "Grant": every `stratum app` command shows it).
    fn with_tenant(
        &self,
        target: &GateTarget,
        command: impl FnOnce(&Tenant<'_>) -> Result<u8, CliError>,
    ) -> Result<u8, CliError> {
        let key = self.key()?;
        let tenant = Tenant {
            session: self,
            gate: GateClient::new(target.clone())?.with_busy_retries(*self.output()),
            owner: key.public(),
            key,
        };
        let result = command(&tenant);
        tenant.show_pending_cleanup();
        result
    }
}

impl Tenant<'_> {
    /// `GET path` on a tenant route, parsed as `T`.
    fn get<T: DeserializeOwned>(&self, path: &str) -> Result<(T, Json), CliError> {
        self.gate
            .fetch(
                &Request::new("GET", path, JSON),
                Some(&self.key),
                MAX_RESPONSE_BYTES,
            )?
            .into_json(Route::Admission)
    }

    /// `POST path` with a JSON body on a tenant route, parsed as `T`.
    fn post<T: DeserializeOwned>(&self, path: &str, body: &[u8]) -> Result<(T, Json), CliError> {
        self.gate
            .fetch(
                &Request::new("POST", path, JSON).with_body(body, JSON),
                Some(&self.key),
                MAX_RESPONSE_BYTES,
            )?
            .into_json(Route::Admission)
    }

    /// Notes the operation ID before a `POST`, for a retry.
    fn note_operation(
        &self,
        operation: &stratum_node_core::OperationId,
        flags: &str,
    ) -> Result<(), CliError> {
        self.session.output().note(&format!(
            "operation id: {operation} (to retry after a lost response, pass --operation-id \
             {operation}{flags}: the retry must send the same request)"
        ))
    }

    /// The node behind the gate, from its unsigned admission notice, which
    /// must name the origin the client was given.
    fn node(&self) -> Result<DidNostr, CliError> {
        let (notice, _raw): (NoticeResponse, Json) = self
            .gate
            .fetch(&Request::new("GET", NOTICE, JSON), None, MAX_RESPONSE_BYTES)?
            .into_json(Route::Admission)?;
        let origin = self.gate.target().origin().as_str();
        if notice.origin != origin {
            return Err(CliError::Refused(format!(
                "the node reports its origin as {}, not {origin}",
                sanitize(&notice.origin)
            )));
        }
        Ok(notice.node)
    }

    /// Prints what a schedule change will do and returns its action, the
    /// question to ask, and the flags a retry must repeat.
    fn preview_schedule_change(
        &self,
        installation: &InstallationId,
        command: &ScheduleCommand,
        now: UnixTime,
    ) -> Result<(ScheduleAction, String, String), CliError> {
        let output = self.session.output();
        Ok(match command {
            ScheduleCommand::Set { calendar, missed } => {
                output.line(&format!("installation: {installation}"))?;
                output.line(&format!("new schedule: {calendar} ({})", calendar.tz()))?;
                output.line(&format!(
                    "next runs: {}",
                    runs_text(&next_runs(calendar, now))
                ))?;
                output.line(&match missed {
                    Some(policy) => format!("missed runs: {}", missed_text(*policy)),
                    None => "missed runs: the rule in force is kept".to_owned(),
                })?;
                output.line(SCHEDULE_STATEMENT)?;
                (
                    ScheduleAction::Set,
                    format!("set this schedule on installation {installation}?"),
                    format!(
                        " --calendar \"{calendar}\"{}{}",
                        // A retry names the zone it was made in, UTC too: the
                        // zone in force is not a thing the wire can say.
                        format_args!(" --tz \"{}\"", calendar.tz()),
                        missed.map(missed_flag).unwrap_or_default()
                    ),
                )
            }
            ScheduleCommand::Pause => (
                ScheduleAction::Pause,
                format!(
                    "pause the schedule of installation {installation}? No run is made until it \
                     is resumed; `stratum app run` still works"
                ),
                String::new(),
            ),
            ScheduleCommand::Resume => (
                ScheduleAction::Resume,
                format!(
                    "resume the schedule of installation {installation}? It starts again from \
                     now; nothing that fell during the pause runs"
                ),
                String::new(),
            ),
        })
    }

    /// Sets, pauses or resumes `installation`'s calendar schedule.
    fn change_schedule(
        &self,
        installation: &InstallationId,
        options: &ScheduleOptions,
        operation: &OperationId,
    ) -> Result<u8, CliError> {
        let output = self.session.output();
        let now = client::now()?;
        let (action, question, flags) =
            self.preview_schedule_change(installation, &options.command, now)?;
        if !self.session.confirmed(&question, options.confirmation)? {
            return Err(CliError::NotConfirmed);
        }
        let node = self.node()?;
        self.note_operation(operation, &flags)?;
        let (schedule, missed) = match &options.command {
            ScheduleCommand::Set { calendar, missed } => (Some(calendar.clone()), *missed),
            ScheduleCommand::Pause | ScheduleCommand::Resume => (None, None),
        };
        let body = to_body(&ScheduleRequest {
            node,
            operation_id: operation.clone(),
            action,
            schedule,
            missed,
        })?;
        let (answer, _raw): (ScheduleResponse, Json) =
            self.post(&format!("{INSTALLATIONS}/{installation}/schedule"), &body)?;
        let now_is = &answer.schedule;
        check_schedule_answer(&options.command, now_is)?;
        let next = now_is
            .calendar()
            .ok()
            .filter(|_| !now_is.paused)
            .map(|calendar| next_runs(&calendar, now))
            .unwrap_or_default();
        output.json(&json!({
            "operation_id": operation.as_str(),
            "installation": installation,
            "action": action.as_str(),
            "schedule": now_is,
            "next_runs": next,
        }))?;
        for line in describe_schedule(now_is, &next) {
            output.line(&line)?;
        }
        Ok(exit::OK)
    }

    /// `GET /api/v1/installations/<id>`, checked to name `installation` and
    /// this owner.
    fn installation(
        &self,
        installation: &InstallationId,
    ) -> Result<(InstallationView, Json), CliError> {
        let (view, raw): (InstallationView, Json) =
            self.get(&format!("{INSTALLATIONS}/{installation}"))?;
        if view.installation != *installation || view.owner != self.owner {
            return Err(CliError::Refused(format!(
                "asked for installation {installation} of {}, the node answered with {} of {}",
                self.owner, view.installation, view.owner
            )));
        }
        Ok((view, raw))
    }

    /// Notes every withdrawn grant whose cleanup is not reported. Any
    /// failure is ignored: while the owner is suspended the list is
    /// refused, and the contract does not show it then.
    fn show_pending_cleanup(&self) {
        let Ok((list, _raw)) = self.get::<InstallationList>(INSTALLATIONS) else {
            return;
        };
        for view in &list.installations {
            if view.owner != self.owner
                || view.grant != GrantState::Withdrawn
                || view.cleanup_pending.is_empty()
            {
                continue;
            }
            let paths: Vec<&str> = view
                .cleanup_pending
                .iter()
                .map(ContainerPath::as_str)
                .collect();
            // Nowhere useful to report a failed note.
            let _noted = self.session.output().note(&format!(
                "installation {} was withdrawn and its ACL cleanup is pending for {}: run \
                 `stratum app cleanup {}`",
                view.installation,
                paths.join(", "),
                view.installation
            ));
        }
    }

    /// Reads an ACL: `None` for 404, else its bytes and entity tag.
    fn read_acl(&self, acl: &PodPath) -> Result<Option<(Vec<u8>, String)>, CliError> {
        let response = self.gate.fetch(
            &Request::new("GET", acl.as_str(), ANY),
            Some(&self.key),
            MAX_ACL_BYTES,
        )?;
        if response.head.status == 404 {
            return Ok(None);
        }
        if !response.head.is_success() {
            return Err(response.into_error(Route::Pod));
        }
        let Some(etag) = response.head.etag.clone() else {
            return Err(CliError::Protocol(format!(
                "{acl} was read without an entity tag, so it cannot be written conditionally"
            )));
        };
        Ok(Some((response.body, etag)))
    }

    /// Writes `body` to `acl` under `precondition`.
    fn put_acl(
        &self,
        acl: &PodPath,
        body: &[u8],
        precondition: Precondition<'_>,
    ) -> Result<Put, CliError> {
        let request = Request::new("PUT", acl.as_str(), ANY)
            .with_body(body, TURTLE)
            .with_precondition(precondition);
        let response = self
            .gate
            .fetch(&request, Some(&self.key), MAX_RESPONSE_BYTES)?;
        if response.head.status == 412 {
            return Ok(Put::Lost);
        }
        if !response.head.is_success() {
            return Err(response.into_error(Route::Pod));
        }
        Ok(Put::Done)
    }

    /// Parses an ACL read from `acl`.
    fn parse(&self, acl: &PodPath, bytes: &[u8]) -> Result<AclDocument, CliError> {
        let origin = self.gate.target().origin();
        acl::parse(&origin.url(acl.as_str()), acl, &origin.as_str(), bytes)
    }

    /// Reads what governs `container`, nearest first: its own ACL, then each
    /// ancestor's. An ancestor ACL this install has planned but not written
    /// is taken from `planned`. Only a 404 moves up a level; any other
    /// failure is an error, never a miss.
    fn read_governing(
        &self,
        container: &PodPath,
        planned: &HashMap<PodPath, AclDocument>,
    ) -> Result<(Governing, Fingerprint, Option<Vec<u8>>), CliError> {
        for candidate in acl::governing_candidates(container) {
            let Some(acl) = candidate.acl_path() else {
                continue;
            };
            let own = candidate == *container;
            if !own {
                if let Some(document) = planned.get(&acl) {
                    return Ok((
                        Governing::Inherited {
                            acl: acl.clone(),
                            document: document.clone(),
                        },
                        Fingerprint::Planned(acl),
                        None,
                    ));
                }
            }
            let Some((bytes, etag)) = self.read_acl(&acl)? else {
                continue;
            };
            let document = self.parse(&acl, &bytes)?;
            return Ok(if own {
                (
                    Governing::Own(document),
                    Fingerprint::Own(etag),
                    Some(bytes),
                )
            } else {
                (
                    Governing::Inherited {
                        acl: acl.clone(),
                        document,
                    },
                    Fingerprint::Inherited(acl, etag),
                    None,
                )
            });
        }
        Ok((Governing::Nothing, Fingerprint::Nothing, None))
    }

    /// The one authorisation the node offered for `container`, parsed with
    /// the container's ACL as base.
    fn offered_authorisation(
        &self,
        container: &PodPath,
        acl: &PodPath,
        offered_text: &str,
    ) -> Result<Authorisation, CliError> {
        let offered = self
            .parse(acl, offered_text.as_bytes())
            .map_err(|_| {
                CliError::Protocol(format!("the offered rule for {container} does not parse"))
            })?
            .authorisations;
        let [offered] = <[Authorisation; 1]>::try_from(offered).map_err(|_| {
            CliError::Protocol(format!(
                "the offered rule for {container} is not exactly one authorisation"
            ))
        })?;
        Ok(offered)
    }

    /// Reads every granted container's ACL and checks that it stands as an
    /// earlier run left it: present, holding the offered authorisation
    /// exactly, and giving the application key no `Control`. Nothing is
    /// written. Returns how many ACLs were read.
    ///
    /// This is the read-back of a run that writes nothing: an installation
    /// found `active` is reported as complete only if its grant is in the
    /// pod now.
    fn verify_granted(
        &self,
        installation: &InstallationId,
        app: &DidNostr,
        grant: &OfferedGrant,
    ) -> Result<usize, CliError> {
        for offered in &grant.containers {
            let container = offered.path.under(&self.owner);
            let acl = container
                .acl_path()
                .ok_or_else(|| CliError::Protocol(format!("{container} has no ACL path")))?;
            let wanted = self.offered_authorisation(&container, &acl, &offered.turtle)?;
            let fix = format!(
                "installation {installation} is active without it: `stratum app withdraw \
                 {installation}` withdraws it, and a new install writes the grant again"
            );
            let Some((bytes, _etag)) = self.read_acl(&acl)? else {
                return Err(CliError::ReadBackMismatch(format!(
                    "{container}: its ACL {acl} is absent, so the grant is not in the pod; {fix}"
                )));
            };
            let back = self.parse(&acl, &bytes).map_err(|err| {
                CliError::ReadBackMismatch(format!(
                    "{container}: its ACL {acl} could not be read back ({err}); {fix}"
                ))
            })?;
            if !back.authorisations.contains(&wanted) {
                return Err(CliError::ReadBackMismatch(format!(
                    "{container}: its ACL {acl} does not hold the offered authorisation; {fix}"
                )));
            }
            acl::check_no_app_control(&back, app, &container)?;
        }
        Ok(grant.containers.len())
    }

    /// Plans one container's ACL from what governs it now.
    fn plan(
        &self,
        container: &PodPath,
        app: &DidNostr,
        offered_text: &str,
        planned: &HashMap<PodPath, AclDocument>,
    ) -> Result<Planned, CliError> {
        let acl = container
            .acl_path()
            .ok_or_else(|| CliError::Protocol(format!("{container} has no ACL path")))?;
        let url = self.gate.target().origin().url(acl.as_str());
        let offered = self.offered_authorisation(container, &acl, offered_text)?;
        let (governing, fingerprint, previous) = self.read_governing(container, planned)?;
        let document = acl::materialise(&acl::Materialise {
            owner: &self.owner,
            app,
            container,
            url: &url,
            governing: &governing,
            offered: &offered,
        })?;
        let text = acl::serialise(&document)?;
        // The text must say exactly what was built.
        let reparsed = self.parse(&acl, text.as_bytes())?;
        if !reparsed.same_statements(&document) {
            return Err(CliError::Local(format!(
                "the ACL built for {container} does not parse back to its own statements"
            )));
        }
        Ok(Planned {
            container: container.clone(),
            acl,
            fingerprint,
            previous,
            document,
            text,
        })
    }

    /// The preview lines of one container.
    fn describe_plan(planned: &Planned) -> Vec<String> {
        let governed = match &planned.fingerprint {
            Fingerprint::Own(_) => "governed now by its own ACL, which is kept".to_owned(),
            Fingerprint::Inherited(acl, _) | Fingerprint::Planned(acl) => format!(
                "governed now by {acl}: its rules that reach this container by acl:default are \
                 copied into a new ACL, so every principal keeps exactly its access"
            ),
            Fingerprint::Nothing => "governed now by no ACL".to_owned(),
        };
        let old = planned
            .previous
            .as_deref()
            .map(String::from_utf8_lossy)
            .unwrap_or_default();
        let mut lines = vec![
            format!("container {} (ACL {})", planned.container, planned.acl),
            format!("  {governed}"),
        ];
        lines.extend(
            acl::diff(&old, &planned.text)
                .into_iter()
                .map(|line| format!("  {}", sanitize(&line))),
        );
        lines
    }

    /// `app install`, after the local checks.
    #[expect(
        clippy::too_many_lines,
        reason = "the install sequence reads best as one ordered procedure"
    )]
    fn install(
        &self,
        options: &InstallOptions,
        operation: &stratum_node_core::OperationId,
    ) -> Result<u8, CliError> {
        let output = self.session.output();
        let (catalogue, _raw): (Catalogue, Json) = self.get(CATALOGUE)?;
        let Some(entry) = catalogue
            .applications
            .into_iter()
            .find(|entry| entry.application == options.application)
        else {
            return Err(CliError::Usage(format!(
                "application {} is not in this node's catalogue: only approved applications can \
                 be installed; `stratum app catalogue` lists them",
                options.application
            )));
        };
        let manifest = &entry.manifest;
        if options.workspace > manifest.workspace {
            return Err(CliError::Usage(format!(
                "--workspace {} is more than application {} allows ({})",
                options.workspace, options.application, manifest.workspace
            )));
        }
        // The policy sent with a calendar schedule: the one asked for, or
        // the only one the application's manifest allows, or run_latest.
        // It is always written, so the signed request says which.
        let missed = options.calendar.as_ref().map(|_| {
            options.missed.unwrap_or_else(|| {
                if manifest.schedule.is_some_and(|s| s.forbids_late_runs()) {
                    MissedPolicy::Skip
                } else {
                    MissedPolicy::RunLatest
                }
            })
        });
        let schedule_flag = match (&options.calendar, options.schedule_secs) {
            (Some(calendar), _) => format!(
                " --calendar \"{calendar}\"{}{}",
                zone_flag(calendar),
                options.missed.map(missed_flag).unwrap_or_default()
            ),
            (None, 0) => String::new(),
            (None, secs) => format!(" --schedule {secs}"),
        };
        let workspace_flag = if options.workspace == WorkspaceMode::None {
            String::new()
        } else {
            format!(" --workspace {}", options.workspace)
        };
        self.note_operation(operation, &format!("{schedule_flag}{workspace_flag}"))?;
        let body = to_body(&CreateInstallationRequest {
            operation_id: operation.clone(),
            application: options.application,
            schedule_secs: options.schedule_secs,
            workspace: options.workspace,
            schedule: options.calendar.clone(),
            missed,
        })?;
        let (created, _raw): (CreateInstallationResponse, Json) =
            self.post(INSTALLATIONS, &body)?;
        let installation = created.installation;
        // A create is answered `pending_consent`. The one exception is a
        // create replayed under an earlier run's operation ID after that
        // run's consent was recorded: the node answers with the
        // installation as it is now, `active`, and the checks below decide
        // whether it is the installation this run asked for.
        let replayed_active =
            created.state == InstallationState::Active && options.operation_id.is_some();
        if created.state != InstallationState::PendingConsent && !replayed_active {
            return Err(CliError::Refused(format!(
                "the node reports installation {installation} as {}, not pending_consent",
                created.state
            )));
        }
        let app = created.app_did;
        if app == self.owner {
            return Err(CliError::Refused(
                "the node offered your own key as the application key".to_owned(),
            ));
        }
        let expected = render_offered(&app, &self.owner, &manifest.containers);
        if created.grant != expected {
            return Err(CliError::Refused(format!(
                "the grant the node offered for installation {installation} is not the one the \
                 manifest renders for key {app} (offered sha256 {}, rendered {})",
                created.grant.sha256, expected.sha256
            )));
        }
        let grant: OfferedGrant = created.grant;
        let flags = format!("{schedule_flag}{workspace_flag}");
        // The egress terms: rebuilt from what will be shown, compared with
        // the node's hash and with the manifest, and consented to by the
        // client's own hash.
        let egress_terms = created
            .egress
            .as_ref()
            .map(|offered| {
                egress::check_offered(offered, installation, options.application, manifest)
            })
            .transpose()?;
        let egress_hash = egress_terms.as_ref().map(EgressTerms::sha256);

        // A run continued with an earlier run's operation ID may find that
        // run's consent recorded: nothing is written, and the same consent
        // is sent again for the node's answer.
        if options.operation_id.is_some() {
            let (view, _raw) = self.installation(&installation)?;
            if view.state == InstallationState::Active {
                // The installation must be the one this run asks for: the
                // operation ID alone does not say so.
                let same_calendar = match (&options.calendar, &view.schedule) {
                    (None, None) => true,
                    (Some(asked), Some(held)) => {
                        asked.as_str() == held.cron && Some(held.missed) == missed
                    }
                    _ => false,
                };
                if view.application != options.application
                    || view.schedule_secs != options.schedule_secs
                    || !same_calendar
                    || view.workspace != options.workspace
                    || view.app_did != Some(app)
                {
                    return Err(CliError::Refused(format!(
                        "installation {installation} is active, but it is not the one this \
                         command asks for: the node holds application {}, schedule {} and \
                         workspace {}. Run install again with the flags of the run that made it, \
                         or without --operation-id for a new installation",
                        view.application,
                        sanitize(&view_schedule_text(&view)),
                        view.workspace
                    )));
                }
                output.note(&format!(
                    "installation {installation} is already active: an earlier run's consent \
                     was recorded. Nothing is written; asking the node for its answer again"
                ))?;
                let read_back = self.verify_granted(&installation, &app, &grant)?;
                let offer = Offer {
                    grant: &grant,
                    egress: egress_hash,
                };
                let consent =
                    self.consent(options, operation, &installation, &offer, &flags, &[])?;
                output.json(&json!({
                    "operation_id": operation.as_str(),
                    "installation": installation,
                    "application": entry.application,
                    "owner": self.owner,
                    "app_did": app,
                    "grant_sha256": grant.sha256,
                    "continued": true,
                    "consented": true,
                    "acls_read_back": read_back,
                    "state": consent.state,
                    "workspace_mode": options.workspace,
                    "workspace": consent.workspace,
                }))?;
                output.line(&format!(
                    "installation {installation}: active; consent was already recorded; \
                     {read_back} container ACL(s) read back as granted"
                ))?;
                return self.finish_workspace(options, &consent);
            }
            if replayed_active {
                return Err(CliError::Refused(format!(
                    "the node answered the create with installation {installation} as active, \
                     and reports it as {} when read",
                    view.state
                )));
            }
        }

        // Plan every container before asking, in manifest order; a granted
        // container nested in another sees that one's planned ACL.
        let mut planned_documents: HashMap<PodPath, AclDocument> = HashMap::new();
        let mut plans = Vec::with_capacity(grant.containers.len());
        for offered in &grant.containers {
            let container = offered.path.under(&self.owner);
            let plan = self.plan(&container, &app, &offered.turtle, &planned_documents)?;
            planned_documents.insert(plan.acl.clone(), plan.document.clone());
            plans.push(plan);
        }

        let mut preview = vec![
            format!("installation: {installation} (pending consent)"),
            format!("owner: {}", self.owner),
            format!(
                "application: {} {} (version {})",
                entry.application,
                sanitize(&manifest.name),
                sanitize(&manifest.version)
            ),
            format!("image: {}", manifest.image_id),
            format!("application key: {app}"),
        ];
        if !manifest.tools.is_empty() {
            preview.push(format!(
                "Supervised sidecar: starts after consent and restarts automatically. Tools: {}",
                sanitize(&manifest.tools.join(", "))
            ));
        }
        if has_shared(&manifest.tools) {
            preview.push(PROVIDER_NOTICE.to_string());
        }
        let next = match &options.calendar {
            Some(calendar) => next_runs(calendar, client::now()?),
            None => Vec::new(),
        };
        match (&options.calendar, missed) {
            (Some(calendar), Some(policy)) => {
                preview.push(format!("schedule: {calendar} ({})", calendar.tz()));
                preview.push(format!("next runs: {}", runs_text(&next)));
                preview.push(format!("missed runs: {}", missed_text(policy)));
                preview.push(SCHEDULE_STATEMENT.to_owned());
            }
            _ if !manifest.tools.is_empty() => {}
            _ => preview.push(format!(
                "schedule: {}",
                interval_text(options.schedule_secs)
            )),
        }
        preview.extend([
            workspace_preview(options.workspace, created.workspace_min_usable_bytes),
            format!("grant sha256: {}", grant.sha256),
        ]);
        if let Some(terms) = &egress_terms {
            preview.extend(egress::preview(terms));
        }
        for plan in &plans {
            preview.extend(Self::describe_plan(plan));
        }
        preview.push(OPERATOR_STATEMENT.to_owned());
        for line in &preview {
            output.line(line)?;
        }
        let mut report = json!({
            "operation_id": operation.as_str(),
            "installation": installation,
            "application": entry.application,
            "name": manifest.name,
            "version": manifest.version,
            "image_id": manifest.image_id,
            "profile":manifest.profile, "tools":manifest.tools,
            "provider_statement":has_shared(&manifest.tools).then_some(PROVIDER_NOTICE),
            "owner": self.owner,
            "app_did": app,
            "grant_sha256": grant.sha256,
            "egress": created.egress,
            "egress_statement": created.egress.as_ref().map(|_| EGRESS_STATEMENT),
            "statement": OPERATOR_STATEMENT,
            "schedule_secs": options.schedule_secs,
            "schedule": options.calendar,
            "missed": missed,
            "next_runs": next,
            "workspace_mode": options.workspace,
            "workspace_min_usable_bytes": created.workspace_min_usable_bytes,
            "workspace_statement": if options.workspace == WorkspaceMode::None {
                Json::Null
            } else {
                Json::from(WORKSPACE_STATEMENT)
            },
            "containers": plans.iter().map(|plan| json!({
                "path": plan.container,
                "acl": plan.acl,
                "governed_by": match &plan.fingerprint {
                    Fingerprint::Own(_) => Json::from(plan.acl.as_str()),
                    Fingerprint::Inherited(acl, _) | Fingerprint::Planned(acl) => Json::from(acl.as_str()),
                    Fingerprint::Nothing => Json::Null,
                },
                "acl_text": plan.text,
                "diff": acl::diff(
                    &plan.previous.as_deref().map(String::from_utf8_lossy).unwrap_or_default(),
                    &plan.text,
                ),
            })).collect::<Vec<_>>(),
            "consented": false,
            "state": InstallationState::PendingConsent,
        });
        let question = format!(
            "write these ACLs and consent to installation {installation} of {}?",
            sanitize(&manifest.name)
        );
        if !self.session.confirmed(&question, options.confirmation)? {
            output.json(&report)?;
            output.note(&format!(
                "nothing was written; installation {installation} stays pending_consent. Withdraw \
                 it with `stratum app withdraw {installation}`, or continue it by running install \
                 again with --operation-id {operation}{schedule_flag}{workspace_flag}"
            ))?;
            return Err(CliError::NotConfirmed);
        }

        let mut written: Vec<Written> = Vec::new();
        for (index, approved) in plans.iter().enumerate() {
            let offered_text = &grant.containers[index].turtle;
            if let Err(err) = self.write_container(
                &installation,
                &app,
                approved,
                offered_text,
                options,
                &mut written,
            ) {
                let left = self.remove_written(&written);
                return Err(with_removal(err, &left));
            }
        }

        let offer = Offer {
            grant: &grant,
            egress: egress_hash,
        };
        let consent = self.consent(options, operation, &installation, &offer, &flags, &written)?;
        report["consented"] = Json::Bool(true);
        report["state"] = json!(consent.state);
        report["workspace"] = json!(consent.workspace);
        output.json(&report)?;
        output.line(&format!(
            "installation {installation}: active; {} container ACL(s) written and read back",
            written.len()
        ))?;
        self.finish_workspace(options, &consent)
    }

    /// Sends the consent and reads its answer, which must be `active`.
    ///
    /// The consent's operation ID is derived from the create's, so a
    /// continued run sends the same bytes and the node answers the consent
    /// it recorded. A definite refusal removes `written`. After a 503
    /// `runner_unavailable` or `signer_unavailable` the installation is
    /// read, the ACLs stay, and the error says whether the consent was
    /// recorded. Any other failure leaves the outcome unknown and the ACLs
    /// in place.
    fn consent(
        &self,
        options: &InstallOptions,
        operation: &OperationId,
        installation: &InstallationId,
        offer: &Offer<'_>,
        flags: &str,
        written: &[Written],
    ) -> Result<ConsentResponse, CliError> {
        let output = self.session.output();
        let grant = offer.grant;
        let body = to_body(&ConsentRequest {
            operation_id: consent_operation_id(operation)?,
            grant_sha256: grant.sha256,
            read_back: true,
            // The client's own hash of the terms it printed, never the
            // node's string.
            egress_terms_sha256: offer.egress,
        })?;
        let consent: Result<(ConsentResponse, Json), CliError> =
            self.post(&format!("{INSTALLATIONS}/{installation}/consent"), &body);
        let consent = match consent {
            Ok((answer, _raw)) => answer,
            Err(CliError::Server { code, .. }) if code == "terms_changed" => {
                let left = self.remove_written(written);
                return Err(with_removal(
                    CliError::TermsChanged(format!(
                        "the egress terms of installation {installation} are not the ones you \
                         were shown: nothing was consented and the ACLs were removed. \
                         `stratum app egress {installation}` shows the terms the node offers now; \
                         run install again to read and agree to them"
                    )),
                    &left,
                ));
            }
            Err(err) if is_definite_refusal(&err) => {
                let left = self.remove_written(written);
                return Err(with_removal(
                    CliError::ConsentRefused(format!(
                        "the node refused consent to installation {installation}: {err}"
                    )),
                    &left,
                ));
            }
            Err(CliError::Server {
                status: 503,
                code,
                message,
                details,
            }) if code == "runner_unavailable" || code == "signer_unavailable" => {
                let found = self.consent_after_503(options, operation, installation, &code, flags);
                return Err(CliError::Server {
                    status: 503,
                    code,
                    message: format!("{message}; {found}"),
                    details,
                });
            }
            // A lost answer, or another 5xx from behind the gate: the
            // consent may have been recorded, so the ACLs stay, and the
            // person is told how to find out.
            Err(err) => {
                output.note(&format!(
                    "the consent's outcome is unknown; the ACLs were left in place. `stratum app \
                     show {installation}` reports whether it is active, and `stratum app \
                     withdraw {installation}` removes them if not"
                ))?;
                return Err(err);
            }
        };
        if consent.state != InstallationState::Active {
            return Err(CliError::Refused(format!(
                "the node reports installation {installation} as {} after consent",
                consent.state
            )));
        }
        Ok(consent)
    }

    /// After a 503 at consent, reads the installation and says what stands.
    /// Nothing is removed: `active` means the consent is recorded,
    /// `pending_consent` that nothing was committed, and in both the rerun
    /// needs the ACLs as they are.
    fn consent_after_503(
        &self,
        options: &InstallOptions,
        operation: &OperationId,
        installation: &InstallationId,
        code: &str,
        flags: &str,
    ) -> String {
        let preparing = if code == "runner_unavailable" {
            "the workspace"
        } else {
            "the application key"
        };
        let rerun = format!(
            "run `stratum app install {}` again with --operation-id {operation}{flags}",
            options.application
        );
        match self.installation(installation) {
            Ok((view, _raw)) if view.state == InstallationState::Active => format!(
                "consent recorded; the node is still preparing {preparing}. The ACLs were kept: \
                 {rerun} to finish"
            ),
            Ok((view, _raw)) if view.state == InstallationState::PendingConsent => format!(
                "the consent was not recorded and nothing was committed. The ACLs were kept: \
                 {rerun} to send the consent again"
            ),
            Ok((view, _raw)) => format!(
                "the installation is now {}. The ACLs were left in place: `stratum app withdraw \
                 {installation}` removes them",
                view.state
            ),
            Err(read) => format!(
                "whether the consent was recorded could not be read ({read}). The ACLs were left \
                 in place: `stratum app show {installation}` reports whether it is active, and \
                 {rerun} to continue"
            ),
        }
    }

    /// Prints what the consent's answer says about the workspace: the slot
    /// and its exact usable size, or that no slot could be prepared yet.
    /// Both are success: the installation is active.
    fn finish_workspace(
        &self,
        options: &InstallOptions,
        consent: &ConsentResponse,
    ) -> Result<u8, CliError> {
        let output = self.session.output();
        match &consent.workspace {
            Some(grant) => output.line(&format!(
                "workspace {}: {} bytes usable",
                sanitize(&grant.slot),
                grant.usable_bytes
            ))?,
            None if options.workspace != WorkspaceMode::None => output.line(NO_SLOT_NOTICE)?,
            None => {}
        }
        Ok(exit::OK)
    }

    /// Writes one container's ACL: the reread, the conditional write and
    /// the read-back, starting again from the read when the governing ACL
    /// changed or the write lost a race.
    fn write_container(
        &self,
        installation: &InstallationId,
        app: &DidNostr,
        approved: &Planned,
        offered_text: &str,
        options: &InstallOptions,
        written: &mut Vec<Written>,
    ) -> Result<(), CliError> {
        let output = self.session.output();
        let mut approved_text = approved.text.clone();
        let none = HashMap::new();
        for attempt in 1..=MAX_ACL_ATTEMPTS {
            let plan = self.plan(&approved.container, app, offered_text, &none)?;
            if plan.text != approved_text {
                output.note(&format!(
                    "the ACL governing {} changed since the preview; the new ACL is:",
                    plan.container
                ))?;
                for line in Self::describe_plan(&plan) {
                    output.note(&line)?;
                }
                if !self.session.confirmed(
                    &format!("write this ACL for {}?", plan.container),
                    options.confirmation,
                )? {
                    return Err(CliError::NotConfirmed);
                }
                approved_text.clone_from(&plan.text);
            }
            let (view, _raw) = self.installation(installation)?;
            if view.state != InstallationState::PendingConsent {
                return Err(CliError::ConsentRefused(format!(
                    "installation {installation} is {} and no longer pending_consent, so no more \
                     of its grant is written",
                    view.state
                )));
            }
            // Reread immediately before the write.
            let (_governing, fingerprint, _previous) =
                self.read_governing(&plan.container, &none)?;
            if fingerprint != plan.fingerprint {
                output.note(&format!(
                    "the ACL governing {} changed while it was being written; reading it again \
                     (attempt {attempt} of {MAX_ACL_ATTEMPTS})",
                    plan.container
                ))?;
                continue;
            }
            let precondition = match &plan.fingerprint {
                Fingerprint::Own(etag) => Precondition::IfMatch(etag),
                _ => Precondition::CreateOnly,
            };
            match self.put_acl(&plan.acl, plan.text.as_bytes(), precondition)? {
                Put::Lost => {
                    output.note(&format!(
                        "{} changed before the write landed; reading it again (attempt {attempt} \
                         of {MAX_ACL_ATTEMPTS})",
                        plan.acl
                    ))?;
                    continue;
                }
                Put::Done => {}
            }
            let Some((bytes, etag)) = self.read_acl(&plan.acl)? else {
                return Err(CliError::ReadBackMismatch(format!(
                    "{}: its ACL {} was absent when read back; consent was not sent",
                    plan.container, plan.acl
                )));
            };
            let back = self.parse(&plan.acl, &bytes).map_err(|err| {
                CliError::ReadBackMismatch(format!(
                    "{}: its ACL did not read back as written ({err}); consent was not sent",
                    plan.container
                ))
            })?;
            if !back.same_statements(&plan.document) {
                return Err(CliError::ReadBackMismatch(format!(
                    "{}: its ACL {} did not read back with the statements written and was left \
                     in place; consent was not sent",
                    plan.container, plan.acl
                )));
            }
            acl::check_no_app_control(&back, app, &plan.container)?;
            // Record the rollback ETag only after confirming the read-back
            // matches what we wrote, so rollback can never delete or overwrite
            // a concurrent editor's ACL.
            written.push(Written {
                acl: plan.acl.clone(),
                previous: plan.previous.clone(),
                etag,
            });
            output.note(&format!("{}: ACL written and read back", plan.container))?;
            return Ok(());
        }
        Err(CliError::Server {
            status: 412,
            code: "precondition_failed".to_owned(),
            message: format!(
                "the ACL governing {} changed {MAX_ACL_ATTEMPTS} times while it was being \
                 written; nothing more was written",
                approved.container
            ),
            details: Vec::new(),
        })
    }

    /// Removes what this run wrote, newest first: an ACL the client created
    /// is deleted, one it replaced gets its earlier bytes back, each only if
    /// it is still what the client read back. Returns what could not be
    /// removed.
    fn remove_written(&self, written: &[Written]) -> Vec<String> {
        let mut left = Vec::new();
        for entry in written.iter().rev() {
            let precondition = Precondition::IfMatch(&entry.etag);
            let result = match &entry.previous {
                None => self
                    .gate
                    .fetch(
                        &Request::new("DELETE", entry.acl.as_str(), ANY)
                            .with_precondition(precondition),
                        Some(&self.key),
                        MAX_RESPONSE_BYTES,
                    )
                    .map(|response| response.head.status),
                Some(previous) => self
                    .gate
                    .fetch(
                        &Request::new("PUT", entry.acl.as_str(), ANY)
                            .with_body(previous, TURTLE)
                            .with_precondition(precondition),
                        Some(&self.key),
                        MAX_RESPONSE_BYTES,
                    )
                    .map(|response| response.head.status),
            };
            match result {
                Ok(status) if (200..300).contains(&status) => {}
                Ok(status) => left.push(format!("{} (HTTP {status})", entry.acl)),
                Err(err) => left.push(format!("{} ({err})", entry.acl)),
            }
        }
        left
    }

    /// Cleans every container in `pending` for the withdrawn installation
    /// `view`, reporting each to the node as soon as it is clean.
    fn cleanup(
        &self,
        view: &InstallationView,
        pending: &[ContainerPath],
    ) -> Result<CleanupReport, CliError> {
        let output = self.session.output();
        let installation = view.installation;
        let mut report = CleanupReport::default();
        for path in pending {
            let outcome = match &view.app_did {
                // No key was ever recorded, so no grant naming it was
                // written by this or any client.
                None => Ok(()),
                Some(app) => self.clean_container(&path.under(&self.owner), app),
            };
            match outcome {
                Ok(()) => {
                    let body = to_body(&CleanupRequest {
                        operation_id: operation_id(None)?,
                        containers: vec![path.clone()],
                        read_back: true,
                    })?;
                    let (answer, _raw): (CleanupResponse, Json) =
                        self.post(&format!("{INSTALLATIONS}/{installation}/cleanup"), &body)?;
                    output.note(&format!("{path}: cleaned, read back and reported"))?;
                    report.cleaned.push(path.clone());
                    report.grant = Some(answer.grant);
                    report.pending = answer.cleanup_pending;
                }
                Err(err) => {
                    output.note(&format!("{path}: not cleaned: {err}"))?;
                    report.not_evaluated |= matches!(err, CliError::AclNotEvaluated(_));
                    report.failed.push((path.clone(), err.to_string()));
                }
            }
        }
        if report.grant.is_none() {
            report.pending = pending.to_vec();
            report.grant = Some(view.grant);
        }
        Ok(report)
    }

    /// Removes the installation's authorisation from one container's ACL,
    /// with `If-Match`, then reads it back.
    fn clean_container(&self, container: &PodPath, app: &DidNostr) -> Result<(), CliError> {
        let output = self.session.output();
        let acl = container
            .acl_path()
            .ok_or_else(|| CliError::Protocol(format!("{container} has no ACL path")))?;
        for attempt in 1..=MAX_ACL_ATTEMPTS {
            let Some((bytes, etag)) = self.read_acl(&acl)? else {
                return Ok(());
            };
            let document = self.parse(&acl, &bytes)?;
            let others = acl::other_mentions(&document, app);
            if others > 0 {
                output.note(&format!(
                    "{acl}: {others} other authorisation(s) name the application key; they were \
                     not written by this installation and are left as they are"
                ))?;
            }
            let Some(cleaned) = acl::remove_installation(&document, app) else {
                return Ok(());
            };
            let text = acl::serialise(&cleaned)?;
            match self.put_acl(&acl, text.as_bytes(), Precondition::IfMatch(&etag))? {
                Put::Lost => {
                    output.note(&format!(
                        "{acl} changed before the edit landed; reading it again (attempt \
                         {attempt} of {MAX_ACL_ATTEMPTS})"
                    ))?;
                    continue;
                }
                Put::Done => {}
            }
            let Some((back, _etag)) = self.read_acl(&acl)? else {
                return Err(CliError::Protocol(format!(
                    "{acl} was absent when read back"
                )));
            };
            if !self.parse(&acl, &back)?.same_statements(&cleaned) {
                return Err(CliError::Protocol(format!(
                    "{acl} did not read back with the statements written"
                )));
            }
            return Ok(());
        }
        Err(CliError::Protocol(format!(
            "{acl} changed {MAX_ACL_ATTEMPTS} times while it was being edited"
        )))
    }
}

/// What a cleanup did.
#[derive(Debug, Default)]
struct CleanupReport {
    cleaned: Vec<ContainerPath>,
    failed: Vec<(ContainerPath, String)>,
    pending: Vec<ContainerPath>,
    grant: Option<GrantState>,
    not_evaluated: bool,
}

impl CleanupReport {
    /// The report as JSON.
    fn json(&self) -> Json {
        json!({
            "cleaned": self.cleaned,
            "failed": self.failed.iter().map(|(path, why)| json!({"path": path, "error": why})).collect::<Vec<_>>(),
            "cleanup_pending": self.pending,
            "grant": self.grant,
        })
    }

    /// Prints the outcome and returns the exit: success when nothing is
    /// pending.
    fn finish(&self, installation: &InstallationId) -> Result<u8, CliError> {
        if self.pending.is_empty() && self.failed.is_empty() {
            return Ok(exit::OK);
        }
        let paths: Vec<&str> = self
            .pending
            .iter()
            .map(ContainerPath::as_str)
            .chain(self.failed.iter().map(|(path, _)| path.as_str()))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let message = format!(
            "installation {installation}: ACL cleanup is still pending for {}",
            paths.join(", ")
        );
        if self.not_evaluated {
            return Err(CliError::AclNotEvaluated(message));
        }
        Err(CliError::CleanupPending(message))
    }
}

/// Whether a failed consent was certainly not recorded: a 4xx refusal, or
/// the gate's 503 `gate_unavailable`, which forwarded nothing. A transport
/// failure or any other 5xx (`bad_gateway`, `gateway_timeout`, `internal`)
/// leaves the outcome unknown: the node may have committed the consent
/// before the answer was lost.
fn is_definite_refusal(err: &CliError) -> bool {
    match err {
        CliError::Server { status, code, .. } => {
            (400..500).contains(status) || (*status == 503 && code == "gate_unavailable")
        }
        _ => false,
    }
}

/// The operation ID of the consent that belongs to the create `operation`:
/// `consent-` and 32 hex digits of a SHA-256 over the create's ID.
///
/// The node answers a consent sent again only when it carries the same
/// operation ID and bytes, so the ID cannot be random: a run continued with
/// `--operation-id` must arrive at the one the first run sent. It differs
/// from the create's own ID, which the node has bound to the create.
fn consent_operation_id(operation: &OperationId) -> Result<OperationId, CliError> {
    let digest =
        Sha256Digest::of(format!("stratum app install consent\n{}", operation.as_str()).as_bytes())
            .to_hex();
    format!("consent-{}", &digest[..32])
        .parse()
        .map_err(|err| CliError::Local(format!("derived consent operation id: {err}")))
}

/// The preview's workspace line: the mode alone for `none`, otherwise the
/// mode, the least usable size the node gives and [`WORKSPACE_STATEMENT`].
fn workspace_preview(mode: WorkspaceMode, min_usable_bytes: Option<u64>) -> String {
    if mode == WorkspaceMode::None {
        return format!("workspace: {mode}");
    }
    match min_usable_bytes {
        Some(bytes) => {
            format!("workspace: {mode}, at least {bytes} bytes usable; {WORKSPACE_STATEMENT}")
        }
        None => {
            format!("workspace: {mode}, of a size the node did not state; {WORKSPACE_STATEMENT}")
        }
    }
}

/// What a consent is for: the grant the member was shown and the client's
/// hash of the egress terms it printed, if the application has egress.
struct Offer<'a> {
    grant: &'a OfferedGrant,
    egress: Option<Sha256Digest>,
}

/// Adds what could not be removed to an install failure.
fn with_removal(err: CliError, left: &[String]) -> CliError {
    if left.is_empty() {
        return err;
    }
    let tail = format!("; NOT removed: {}", left.join(", "));
    match err {
        CliError::ReadBackMismatch(message) => {
            CliError::ReadBackMismatch(format!("{message}{tail}"))
        }
        CliError::ConsentRefused(message) => CliError::ConsentRefused(format!("{message}{tail}")),
        CliError::TermsChanged(message) => CliError::TermsChanged(format!("{message}{tail}")),
        CliError::AclNotEvaluated(message) => CliError::AclNotEvaluated(format!("{message}{tail}")),
        CliError::Refused(message) => CliError::Refused(format!("{message}{tail}")),
        other => CliError::ConsentRefused(format!("{other}{tail}")),
    }
}

/// The human lines of one catalogue entry.
fn describe_entry(entry: &CatalogueEntry) -> Vec<String> {
    let manifest = &entry.manifest;
    let mut lines = vec![format!(
        "{}  {} {}  image {}  workspace up to {}",
        entry.application,
        sanitize(&manifest.name),
        sanitize(&manifest.version),
        manifest.image_id,
        manifest.workspace
    )];
    if !manifest.tools.is_empty() {
        lines.push(format!(
            "  supervised sidecar · tools {}",
            sanitize(&manifest.tools.join(", "))
        ));
    }
    if has_shared(&manifest.tools) {
        lines.push(PROVIDER_NOTICE.to_string());
    }
    for container in &manifest.containers {
        let modes: Vec<&str> = container.modes.iter().map(|m| m.as_str()).collect();
        let operations: Vec<&str> = container.operations.iter().map(|o| o.as_str()).collect();
        lines.push(format!(
            "  {}  {}  ({})",
            container.path,
            modes.join(", "),
            operations.join(", ")
        ));
    }
    if let Some(schedule) = manifest.schedule {
        if let Some(secs) = schedule.min_interval_secs {
            lines.push(format!("  schedule: at least {secs} s between two runs"));
        }
        if schedule.forbids_late_runs() {
            lines.push(
                "  schedule: never run late (calendar schedules with --missed skip only)"
                    .to_owned(),
            );
        }
    }
    lines
}

/// A change `stratum app schedule` makes.
///
/// # Examples
///
/// ```
/// use stratum_node_cli::{Confirmation, ScheduleCommand, ScheduleOptions};
/// use stratum_node_core::MissedPolicy;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// // `stratum app schedule <installation> set --calendar "0 6 * * *" --missed skip --yes`
/// let options = ScheduleOptions {
///     command: ScheduleCommand::Set {
///         calendar: "0 6 * * *".parse()?,
///         missed: Some(MissedPolicy::Skip),
///     },
///     operation_id: None,
///     confirmation: Confirmation::Assumed,
/// };
/// assert!(matches!(options.command, ScheduleCommand::Set { .. }));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ScheduleCommand {
    /// Replace the schedule, and the missed-run policy when one is given.
    Set {
        /// The new schedule, read in the zone it carries.
        calendar: CalendarSchedule,
        /// The new policy; `None` keeps the one in force.
        missed: Option<MissedPolicy>,
    },
    /// Make no run until resumed.
    Pause,
    /// Make runs again, from now.
    Resume,
}

/// Options for [`Session::app_schedule_change`].
#[derive(Debug, Clone)]
pub struct ScheduleOptions {
    /// The change.
    pub command: ScheduleCommand,
    /// The operation ID of the request; random when `None`. Pass the one a
    /// previous run printed, with the same change, to send it again.
    pub operation_id: Option<String>,
    /// Whether to ask first.
    pub confirmation: Confirmation,
}

/// Refuses an answer to a schedule change that is not the schedule asked
/// for.
fn check_schedule_answer(command: &ScheduleCommand, now_is: &ScheduleView) -> Result<(), CliError> {
    let as_asked = match command {
        ScheduleCommand::Set { calendar, missed } => {
            now_is.cron == calendar.as_str()
                && now_is.tz == calendar.tz()
                && missed.is_none_or(|policy| policy == now_is.missed)
        }
        ScheduleCommand::Pause => now_is.paused,
        ScheduleCommand::Resume => !now_is.paused,
    };
    if as_asked {
        return Ok(());
    }
    Err(CliError::Refused(format!(
        "the node answered with a schedule that is not the one asked for: {} ({}), {}{}",
        sanitize(&now_is.cron),
        sanitize(&now_is.tz),
        now_is.missed,
        if now_is.paused { ", paused" } else { "" }
    )))
}

/// Up to three upcoming runs of `calendar` after `now`.
fn next_runs(calendar: &CalendarSchedule, now: UnixTime) -> Vec<UnixTime> {
    let mut runs = Vec::with_capacity(3);
    let mut after = now;
    while runs.len() < 3 {
        let Some(next) = calendar.next_after(after) else {
            break;
        };
        runs.push(next);
        after = next;
    }
    runs
}

/// Runs as `2026-12-09 06:30 UTC; 2026-12-10 06:30 UTC; …`.
fn runs_text(runs: &[UnixTime]) -> String {
    if runs.is_empty() {
        return "none".to_owned();
    }
    runs.iter()
        .map(|run| calendar_time_text(*run))
        .collect::<Vec<_>>()
        .join("; ")
}

/// The missed-run rule of `policy`, in words.
fn missed_text(policy: MissedPolicy) -> String {
    match policy {
        MissedPolicy::Skip => {
            format!("skip: a run more than {MISSED_GRACE_SECS} s late is not made at all")
        }
        _ => "run-latest: at most the latest missed run is made up, once, however late".to_owned(),
    }
}

/// The `--tz` flag that goes with a schedule when it is not read in UTC.
fn zone_flag(calendar: &CalendarSchedule) -> String {
    if calendar.tz() == "UTC" {
        String::new()
    } else {
        format!(" --tz \"{}\"", calendar.tz())
    }
}

/// The `--missed` flag that names `policy`, with its leading space.
fn missed_flag(policy: MissedPolicy) -> String {
    match policy {
        MissedPolicy::Skip => " --missed skip".to_owned(),
        _ => " --missed run-latest".to_owned(),
    }
}

/// An interval schedule in words.
fn interval_text(schedule_secs: u64) -> String {
    if schedule_secs == 0 {
        "manual runs only".to_owned()
    } else {
        format!("every {schedule_secs} s")
    }
}

/// An installation's schedule on one line: its calendar text where it has
/// one, with its zone, policy and pause, otherwise its interval.
fn view_schedule_text(view: &InstallationView) -> String {
    if let Some(enabled) = view.sidecar_enabled {
        return if enabled {
            "sidecar supervision enabled".into()
        } else {
            "sidecar supervision off".into()
        };
    }
    match &view.schedule {
        Some(schedule) => {
            let mut text = format!(
                "{} ({}), missed runs: {}",
                sanitize(&schedule.cron),
                sanitize(&schedule.tz),
                match schedule.missed {
                    MissedPolicy::Skip => "skip",
                    _ => "run-latest",
                }
            );
            if schedule.paused {
                text.push_str(", paused");
            }
            text
        }
        None => interval_text(view.schedule_secs),
    }
}

/// The human lines of a calendar schedule, for `app schedule`.
fn describe_schedule(schedule: &ScheduleView, next: &[UnixTime]) -> Vec<String> {
    let mut lines = vec![
        format!(
            "schedule: {} ({})",
            sanitize(&schedule.cron),
            sanitize(&schedule.tz)
        ),
        format!("missed runs: {}", missed_text(schedule.missed)),
        format!("paused: {}", if schedule.paused { "yes" } else { "no" }),
        format!("revision: {}", schedule.rev),
    ];
    if schedule.paused {
        lines.push("next runs: none while paused; `stratum app run` still works".to_owned());
    } else if schedule.calendar().is_ok() {
        lines.push(format!("next runs: {}", runs_text(next)));
    } else {
        lines.push("next runs: this client cannot evaluate the schedule's zone".to_owned());
    }
    lines
}

/// One line per installation for `app list` and `stratum installations`.
pub(crate) fn summary_line(view: &InstallationView) -> String {
    let mut line = format!(
        "{}  {}  application {}  grant {}  jobs {} (pending {}, running {}, succeeded {}, failed {})",
        view.installation,
        view.state,
        view.application,
        view.grant,
        view.jobs.total(),
        view.jobs.pending,
        view.jobs.running,
        view.jobs.succeeded,
        view.jobs.failed,
    );
    if view.sidecar_enabled.is_some() {
        let _ = write!(line, "  {}", view_schedule_text(view));
    } else if view.schedule.is_some() {
        let _ = write!(line, "  schedule {}", view_schedule_text(view));
    }
    if !view.key_reasons.is_empty() {
        let reasons: Vec<&str> = view.key_reasons.iter().map(|r| r.as_str()).collect();
        let _ = write!(line, "  key disabled: {}", reasons.join(", "));
    }
    if view.grant == GrantState::Withdrawn && !view.cleanup_pending.is_empty() {
        let paths: Vec<&str> = view
            .cleanup_pending
            .iter()
            .map(ContainerPath::as_str)
            .collect();
        let _ = write!(line, "  ACL cleanup pending: {}", paths.join(", "));
    }
    line
}

/// The human lines of `app show`.
fn describe_view(view: &InstallationView) -> Vec<String> {
    let time = |t: Option<stratum_node_core::UnixTime>| {
        t.map_or_else(|| "-".to_owned(), |t| t.to_string())
    };
    let mut lines = vec![
        format!("installation: {}", view.installation),
        format!("state: {}", view.state),
        format!("application: {}", view.application),
        format!("owner: {}", view.owner),
        format!("generation: {}", view.generation),
        format!(
            "application key: {}",
            view.app_did
                .map_or_else(|| "-".to_owned(), |d| d.to_string())
        ),
        format!("schedule: {}", view_schedule_text(view)),
        format!("workspace: {}", view.workspace),
        format!("created at: {}", view.created_at),
        format!("activated at: {}", time(view.activated_at)),
        format!("withdrawn at: {}", time(view.withdrawn_at)),
        format!(
            "key disabled by: {}",
            if view.key_reasons.is_empty() {
                "-".to_owned()
            } else {
                view.key_reasons
                    .iter()
                    .map(|r| r.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        ),
        format!(
            "grant: {} (as your client reported it to the node)",
            view.grant
        ),
    ];
    if view.grant == GrantState::Withdrawn && !view.cleanup_pending.is_empty() {
        let paths: Vec<&str> = view
            .cleanup_pending
            .iter()
            .map(ContainerPath::as_str)
            .collect();
        lines.push(format!(
            "ACL cleanup pending: {} (run `stratum app cleanup {}`)",
            paths.join(", "),
            view.installation
        ));
    }
    if let Some(parts) = &view.enforcement {
        lines.push(format!(
            "enforcement: authorisation {}, keys {}, work {}",
            parts.authorisation, parts.keys, parts.work
        ));
    }
    lines.push(format!(
        "jobs: {} (pending {}, running {}, succeeded {}, failed {}, cancelled {}, conflict {}, skipped {})",
        view.jobs.total(),
        view.jobs.pending,
        view.jobs.running,
        view.jobs.succeeded,
        view.jobs.failed,
        view.jobs.cancelled,
        view.jobs.conflict,
        view.jobs.skipped
    ));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(text: &str) -> OperationId {
        text.parse().expect("operation id")
    }

    #[test]
    fn e3b_28_the_consent_operation_id_is_derived_from_the_creates() {
        let create = id("inst-1");
        let consent = consent_operation_id(&create).expect("derived");
        assert_eq!(
            consent,
            consent_operation_id(&create).expect("derived"),
            "a continued run arrives at the same consent"
        );
        assert_ne!(
            consent, create,
            "the node bound the create's ID to the create"
        );
        assert_ne!(
            consent,
            consent_operation_id(&id("inst-2")).expect("derived")
        );
        let text = consent.as_str();
        assert_eq!(text.len(), 40);
        let digits = text.strip_prefix("consent-").expect("prefix");
        assert!(digits
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        // The longest create ID still gives a valid consent ID.
        let longest = id(&"x".repeat(stratum_node_core::OPERATION_ID_MAX_LEN));
        assert_eq!(
            consent_operation_id(&longest)
                .expect("derived")
                .as_str()
                .len(),
            40
        );
    }

    #[test]
    fn e3b_28_the_workspace_preview_states_the_size_and_that_it_is_not_backed_up() {
        assert_eq!(
            workspace_preview(WorkspaceMode::None, Some(1)),
            "workspace: none"
        );
        assert_eq!(
            workspace_preview(WorkspaceMode::None, None),
            "workspace: none"
        );
        assert_eq!(
            workspace_preview(WorkspaceMode::Write, Some(10_737_418_240)),
            "workspace: write, at least 10737418240 bytes usable; the exact size is given after \
             consent. Workspaces are not backed up, and the operator can read them."
        );
        let unstated = workspace_preview(WorkspaceMode::Read, None);
        assert!(unstated.starts_with("workspace: read, of a size the node did not state; "));
        assert!(unstated.ends_with(WORKSPACE_STATEMENT));
    }
}
