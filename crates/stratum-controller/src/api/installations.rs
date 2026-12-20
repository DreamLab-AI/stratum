//! Tenant installation routes on `tenant.sock` (Step 3b-2), and the
//! helpers the administrator's routes (`api/catalogue.rs`) share with them.
//!
//! | Route | Does |
//! |---|---|
//! | `GET /api/v1/catalogue` | the approved applications and their manifests |
//! | `POST /api/v1/installations` | creates an installation: row, key, offered grant |
//! | `GET /api/v1/installations` | the signer's own installations |
//! | `GET /api/v1/installations/{id}` | one of them |
//! | `GET /api/v1/installations/{id}/jobs` | its jobs, newest period first |
//! | `POST /api/v1/installations/{id}/consent` | `pending_consent` → `active`, key enabled and confirmed |
//! | `POST /api/v1/installations/{id}/run` | the job for one period; for a calendar installation, the current minute when none is named |
//! | `POST /api/v1/installations/{id}/schedule` | sets, pauses or resumes a calendar schedule (Step 4f) |
//! | `POST /api/v1/installations/{id}/withdraw` | → `withdrawn`, answered `enforcing` |
//! | `POST /api/v1/installations/{id}/cleanup` | reports cleaned containers |
//! | `POST /api/v1/installations/{id}/resume` | removes the key's `restore` reason |
//! | `GET /api/v1/installations/{id}/egress` | what the member consented to, what is in force now and the day's bytes (Step 4f, slice 3); whether the node now offers more than the consent covers (slice 4) |
//! | `POST /api/v1/installations/{id}/egress-consent` | the member's second consent, to the terms on offer now, of an `active` installation (Step 4f, slice 4) |
//! | `GET /api/v1/installations/{id}/secrets` | the declared secrets, their states, and the signer's recipient with the node's signature (Step 4f, slice 2) |
//! | `POST /api/v1/installations/{id}/secret` | sets or replaces one secret: the value is an `age` file for the signer's recipient |
//! | `POST /api/v1/installations/{id}/secret-delete` | removes one secret |
//!
//! Wave 0 merged [`router`] into `tenant::router` (`api/tenant.rs`), ahead
//! of its fallback and inside the tenant socket's policy (`tenant::enforce`:
//! canonical origin set, single credential headers, a JSON body of at most
//! `TENANT_MAX_BODY` for `POST`). These routes are **never** on the loopback
//! router.
//!
//! **Who may call.** Every route verifies the signature over
//! `<canonical_origin><path>` and requires the signer to be an `active`
//! member: a `suspended` one is 403 `suspended`, anyone else 403. A route
//! naming an installation also requires the signer to be its owner, in the
//! member's current generation: another key, the administrator's included,
//! is 403 (E3b.6). Every `POST` binds its `operation_id` through the store
//! and answers a resend with the stored response.
//!
//! **Locks.** The owner lock first, then (create only) the writer lock,
//! then (consent's slot step only, Step 3b-3) the slot lock, then `Core`,
//! then the directory reservation where the route publishes a revision
//! (withdraw, resume). Consent holds the owner lock and the slot lock, and
//! never `Core`, over its one runner `reserve` call. The reservation follows `Core` because
//! every existing holder of both (suspend, resume, remove, the quota
//! measurement) takes them in that order (`directory::Directory::reserve`).
//! `Core` is released around the signer's key creation. Work the route
//! causes is a store transition plus a wake-up (`WorkHandles::wake`); no
//! route stops a container or closes a window itself.

use std::borrow::Cow;
use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Router};
use serde::{Deserialize, Serialize};
use stratum_node_config::Config;
use stratum_node_core::{
    calendar_time_text, render_offered, CalendarSchedule, Catalogue, CleanupRequest,
    CleanupResponse, ConsentRequest, ConsentResponse, ContainerPath, CreateInstallationRequest,
    CreateInstallationResponse, DidNostr, ErrorCode, GrantState, InstallationActionRequest,
    InstallationList, InstallationView, JobList, Manifest, MemberState, MissedPolicy, OfferedGrant,
    ResumeInstallationResponse, RunRequest, RunResponse, ScheduleAction, ScheduleRequest,
    ScheduleResponse, UnixTime, VerifiedRequest, WithdrawResponse, WorkspaceGrant, WorkspaceMode,
};
use stratum_signer::wire::CreateKeyRequest;
use stratum_store as store;
use stratum_store::{
    action, InstallationError, InstallationTarget, JobError, Mutation, Outcome, Store,
    StoredResponse,
};

use super::context::{Mutating, RequestCtx};
use super::error::{from_stored, json, json_bytes, stored_json, ApiError};
use super::lifecycle::{check_node, require_pods};
use super::{blocking, parse_body};
use crate::convert::{self, ToWire, Unmapped};
use crate::keysync::{self, PendingKeys};
use crate::server::App;
use crate::signer_client::key_unsettled;
use crate::work::parts::views;
use crate::work::slots::{self, Finished};
use crate::work::wake::WakeCause;

mod sidecar;
pub(super) use sidecar::voice_available;
// ------------------------------------------------------------------ refusals

/// A refusal of one of these routes: an [`ApiError`], or an error envelope
/// with a code `ApiError` has no constructor for (`invalid` with a field,
/// `runner_unavailable`, `signer_unavailable`). Every one is the standard
/// envelope `{"error":{"code","message"[,"field"]}}`.
#[derive(Debug)]
pub(super) enum Refusal {
    /// One of the shared errors.
    Api(ApiError),
    /// An envelope built here.
    Own {
        status: StatusCode,
        code: &'static str,
        message: Cow<'static, str>,
        field: Option<String>,
    },
}

impl From<ApiError> for Refusal {
    fn from(err: ApiError) -> Self {
        Self::Api(err)
    }
}

impl From<Unmapped> for Refusal {
    fn from(err: Unmapped) -> Self {
        Self::Api(ApiError::internal(&err))
    }
}

impl From<store::DatabaseError> for Refusal {
    fn from(err: store::DatabaseError) -> Self {
        Self::Api(ApiError::internal(&err))
    }
}

#[derive(Serialize)]
struct Envelope<'a> {
    error: EnvelopeInner<'a>,
}

#[derive(Serialize)]
struct EnvelopeInner<'a> {
    code: &'a str,
    message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    field: Option<&'a str>,
}

impl Refusal {
    /// 400 `invalid`: the manifest broke `rule` at `field` (plan Q6 (d)).
    /// The message names the rule and the field, never a value.
    pub(super) fn invalid_manifest(err: &stratum_node_core::ManifestError) -> Self {
        Self::Own {
            status: StatusCode::BAD_REQUEST,
            code: "invalid",
            message: Cow::Owned(format!(
                "manifest breaks the rule {} at {}",
                err.rule().as_str(),
                err.field()
            )),
            field: Some(err.field().to_owned()),
        }
    }

    /// 503 `runner_unavailable`: the node runs no work, or its runner did
    /// not answer, or refused. The runner's own code is never passed on.
    pub(super) fn runner_unavailable(message: &'static str) -> Self {
        Self::Api(ApiError::coded(ErrorCode::RUNNER_UNAVAILABLE, message))
    }

    /// 503 `signer_unavailable`: the signer did not make or confirm a key
    /// change. What was committed stays; a resend (or the key sync worker)
    /// finishes it.
    pub(super) fn signer_unavailable(message: &'static str) -> Self {
        Self::Api(ApiError::coded(ErrorCode::SIGNER_UNAVAILABLE, message))
    }

    /// The response.
    pub(super) fn into_response(self) -> Response {
        match self {
            Self::Api(err) => err.into_response(),
            Self::Own {
                status,
                code,
                message,
                field,
            } => {
                let body = serde_json::to_vec(&Envelope {
                    error: EnvelopeInner {
                        code,
                        message: &message,
                        field: field.as_deref(),
                    },
                })
                .unwrap_or_default();
                json_bytes(status, body)
            }
        }
    }
}

/// What a route handler returns.
pub(super) type Answer = Result<Response, Refusal>;

/// Runs `f` on a blocking thread and answers its result or its refusal.
pub(super) async fn run<F>(app: App, f: F) -> Response
where
    F: FnOnce(&App, UnixTime) -> Answer + Send + 'static,
{
    blocking(app, move |app, now| {
        Ok(f(app, now).unwrap_or_else(Refusal::into_response))
    })
    .await
}

/// A fresh 32-hex identifier from the operating system's generator (Q19).
pub(super) fn random_id() -> Result<String, Refusal> {
    crate::fsutil::random_hex(16).map_err(|e| Refusal::Api(ApiError::internal(&e)))
}

fn installation_error(err: InstallationError) -> Refusal {
    Refusal::Api(match err {
        InstallationError::UnknownInstallation => ApiError::not_found(),
        InstallationError::UnknownApplication => ApiError::coded(
            ErrorCode::APPLICATION_UNAVAILABLE,
            "the application is unknown",
        ),
        InstallationError::ApplicationUnavailable { .. } => ApiError::coded(
            ErrorCode::APPLICATION_UNAVAILABLE,
            "the application is not approved",
        ),
        InstallationError::NotOwner => {
            ApiError::forbidden("signer is not the installation's owner")
        }
        InstallationError::MemberNotActive => {
            ApiError::forbidden("signer is not an active member in the installation's generation")
        }
        InstallationError::InvalidSchedule => ApiError::bad_request(
            "schedule_secs must be 0 or between 300 and 604800 seconds, and 0 beside a calendar \
             schedule. A one-off UTC minute must still be in the future",
        ),
        InstallationError::MemberLimit { limit, .. } => ApiError::coded(
            ErrorCode::MEMBER_LIMIT,
            format!(
                "the member already holds {limit} installations that are active or waiting \
                 for consent, the most this node allows"
            ),
        ),
        InstallationError::ScheduleTooFrequent {
            gap_secs,
            floor_secs,
            zone,
            clock_change: Some(change),
        } => ApiError::coded(
            ErrorCode::SCHEDULE_TOO_FREQUENT,
            format!(
                "the schedule's closest two runs are {gap_secs} s apart, but only on the \
                 night {zone}'s clocks change (about {}); this application on this node needs \
                 at least {floor_secs} s",
                calendar_time_text(change)
            ),
        ),
        InstallationError::ScheduleTooFrequent {
            gap_secs,
            floor_secs,
            ..
        } => ApiError::coded(
            ErrorCode::SCHEDULE_TOO_FREQUENT,
            format!(
                "the schedule's closest two runs are {gap_secs} s apart; this application on \
                 this node needs at least {floor_secs} s"
            ),
        ),
        InstallationError::ScheduleChangedTooOften { retry_at } => ApiError::coded(
            ErrorCode::RATE_LIMITED,
            format!(
                "this installation's schedule has been changed {} times within an hour; the \
                 next change is accepted at {} (seconds since the Unix epoch)",
                stratum_store::SCHEDULE_CHANGES_PER_HOUR,
                retry_at.as_secs()
            ),
        ),
        InstallationError::ScheduleFixed => ApiError::coded(
            ErrorCode::SCHEDULE_FIXED,
            "the schedule cannot be what was asked: the installation has no calendar schedule \
             to change, or the application allows only the skip policy on a calendar schedule",
        ),
        InstallationError::InvalidTransition { from } => {
            ApiError::conflict(format!("installation is {}", from.as_str()))
        }
        InstallationError::KeyMissing => {
            ApiError::conflict("the installation has no application key yet")
        }
        InstallationError::GrantMismatch => {
            ApiError::conflict("grant_sha256 is not the grant this node offered")
        }
        InstallationError::TermsChanged => ApiError::coded(
            ErrorCode::TERMS_CHANGED,
            "the egress terms are not the ones this node computes now, or the consent named \
             none: read them again at GET …/egress; nothing was committed",
        ),
        InstallationError::UnknownContainer { .. } => {
            ApiError::bad_request("a named container is not granted by this installation")
        }
        InstallationError::NothingToReport => {
            ApiError::conflict("no named container has a pending cleanup")
        }
        InstallationError::NotRestored => {
            ApiError::conflict("the installation's key carries no restore reason")
        }
        InstallationError::OperationConflict(_) => {
            ApiError::conflict("operation id was used for a different request")
        }
        InstallationError::WorkspaceUnavailable => workspace_unavailable(),
        other => ApiError::internal(&other),
    })
}

fn job_error(err: JobError) -> Refusal {
    Refusal::Api(match err {
        JobError::UnknownInstallation => ApiError::not_found(),
        JobError::NotOwner => ApiError::forbidden("signer is not the installation's owner"),
        JobError::MemberNotActive | JobError::GenerationMismatch => {
            ApiError::forbidden("signer is not an active member in the installation's generation")
        }
        JobError::InstallationNotActive { state } => {
            ApiError::conflict(format!("installation is {}, not active", state.as_str()))
        }
        JobError::ApplicationDisabled => ApiError::coded(
            ErrorCode::APPLICATION_UNAVAILABLE,
            "application is disabled",
        ),
        JobError::InstallationBusy => ApiError::conflict(
            "a job of this installation is pending or running; an installation runs one job \
             at a time",
        ),
        JobError::OperationConflict(_) => {
            ApiError::conflict("operation id was used for a different request")
        }
        other => ApiError::internal(&other),
    })
}

// ------------------------------------------------------------- who may call

/// The `authorise` step of `authenticate_mutation` for tenant routes: the
/// signer is an `active` member; `suspended` is 403 `suspended`, anyone
/// else 403. Runs before any stored response is looked up.
pub(super) fn require_active_member(
    store: &Store,
    verified: &VerifiedRequest,
) -> Result<(), ApiError> {
    match store.member(verified.signer()) {
        Ok(Some(member)) if member.state() == MemberState::Active => Ok(()),
        Ok(Some(member)) if member.state() == MemberState::Suspended => Err(ApiError::suspended()),
        Ok(_) => Err(ApiError::forbidden("signer is not an active member")),
        Err(err) => Err(ApiError::internal(&err)),
    }
}

/// The signer of a request whose signature verifies (freshness aside),
/// for taking its owner lock before `Core`; a request that does not verify
/// gets the normal authentication refusal.
fn signer_of(ctx: &RequestCtx, now: UnixTime) -> Result<DidNostr, Refusal> {
    match ctx.verified_signer(now) {
        Some(signer) => Ok(signer),
        None => Err(Refusal::Api(match ctx.authenticate(now) {
            Err(err) => err,
            Ok(_) => ApiError::unauthorized("a signed request is required"),
        })),
    }
}

/// Authenticates a read: signature at `now`, then an `active` member.
/// Returns the member's current generation.
fn authenticate_read(
    store: &Store,
    ctx: &RequestCtx,
    now: UnixTime,
) -> Result<(DidNostr, u64), Refusal> {
    let verified = ctx.authenticate(now)?;
    require_active_member(store, &verified)?;
    let member = store
        .member(verified.signer())?
        .ok_or_else(|| ApiError::forbidden("signer is not an active member"))?;
    Ok((verified.signer(), member.generation()))
}

/// The installation identifier in `/api/v1/installations/<id><suffix>`.
fn installation_in_path(ctx: &RequestCtx, suffix: &str) -> Result<String, Refusal> {
    let id = ctx
        .path
        .strip_prefix("/api/v1/installations/")
        .and_then(|rest| rest.strip_suffix(suffix))
        .filter(|id| {
            id.len() == 32
                && id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        .ok_or_else(ApiError::not_found)?;
    Ok(id.to_owned())
}

/// The installation `id` as its owner `signer`, in generation `generation`,
/// may see it: unknown, or the signer's own from an earlier membership, is
/// 404; another owner's (the administrator's key included) is 403.
fn owned(
    store: &Store,
    id: &str,
    signer: DidNostr,
    generation: u64,
) -> Result<store::Installation, Refusal> {
    let installation = store.installation(id)?.ok_or_else(ApiError::not_found)?;
    if installation.owner() != signer {
        return Err(ApiError::forbidden("signer is not the installation's owner").into());
    }
    if installation.generation() != generation {
        return Err(ApiError::not_found().into());
    }
    Ok(installation)
}

// ------------------------------------------------------------------- views

/// One installation as the member's and the administrator's lists show it,
/// with engineer F's enforcement parts.
pub(super) fn view_of(
    app: &App,
    store: &Store,
    summary: &store::InstallationSummary,
) -> Result<InstallationView, Refusal> {
    let parts = views::installation_parts(app, store, &summary.installation)?;
    Ok(convert::installation_view(summary, parts)?)
}

/// `GET /api/v1/catalogue`: the approved applications and their manifests.
fn catalogue(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let core = app.core();
    authenticate_read(&core.store, ctx, now)?;
    let applications = core
        .store
        .approved_applications()?
        .iter()
        .map(convert::catalogue_entry)
        .collect::<Result<Vec<_>, _>>()?;
    drop(core);
    Ok(json(StatusCode::OK, &Catalogue { applications }))
}

/// `GET /api/v1/installations`: the signer's installations in its current
/// generation. Any of them still without a key is finished first.
fn list(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let (signer, generation) = {
        let core = app.core();
        authenticate_read(&core.store, ctx, now)?
    };
    finish_unkeyed(app, Some(signer), &ctx.origin, now);
    let core = app.core();
    let mut installations = Vec::new();
    for installation in core.store.installations_of(signer, generation)? {
        if let Some(summary) = core.store.installation_summary(installation.id())? {
            installations.push(view_of(app, &core.store, &summary)?);
        }
    }
    drop(core);
    Ok(json(StatusCode::OK, &InstallationList { installations }))
}

/// `GET /api/v1/installations/{id}`.
fn show(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let id = installation_in_path(ctx, "")?;
    let signer = {
        let core = app.core();
        let (signer, generation) = authenticate_read(&core.store, ctx, now)?;
        owned(&core.store, &id, signer, generation)?;
        signer
    };
    finish_unkeyed(app, Some(signer), &ctx.origin, now);
    let core = app.core();
    let summary = core
        .store
        .installation_summary(&id)?
        .ok_or_else(ApiError::not_found)?;
    let view = view_of(app, &core.store, &summary)?;
    drop(core);
    Ok(json(StatusCode::OK, &view))
}

/// `GET /api/v1/installations/{id}/jobs`.
fn jobs(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let id = installation_in_path(ctx, "/jobs")?;
    let core = app.core();
    let (signer, generation) = authenticate_read(&core.store, ctx, now)?;
    owned(&core.store, &id, signer, generation)?;
    let jobs = core
        .store
        .jobs_of(&id)?
        .iter()
        .map(convert::job_view)
        .collect::<Result<Vec<_>, _>>()?;
    drop(core);
    Ok(json(
        StatusCode::OK,
        &JobList {
            installation: convert::installation_id(&id)?,
            jobs,
        },
    ))
}

// ------------------------------------------------------------------ create

/// What the store keeps as `POST /api/v1/installations`'s response at the
/// intent commit: the key does not exist yet, so the answer the member
/// sees is built from the rows once the key is attached, on the first
/// request and on every resend alike.
#[derive(Debug, Serialize, Deserialize)]
struct CreatedIntent {
    installation: String,
}

/// 409 `workspace_unavailable`: no slot can be given (contract,
/// Installation; E3b.28a).
fn workspace_unavailable() -> ApiError {
    ApiError::coded(
        ErrorCode::WORKSPACE_UNAVAILABLE,
        "no workspace slot is available on this node",
    )
}

/// What a create request leads to once authenticated: an installation to
/// finish and answer, or a stored response to send as it is.
enum Intent {
    Installation(String),
    Answer(Response),
}

/// The installation a stored create response names, if it is one.
fn intent_of(stored: &StoredResponse) -> Option<String> {
    if stored.status() != StatusCode::OK.as_u16() {
        return None;
    }
    serde_json::from_slice::<CreatedIntent>(stored.body())
        .ok()
        .map(|intent| intent.installation)
}

fn intent_from(stored: StoredResponse) -> Intent {
    match intent_of(&stored) {
        Some(id) => Intent::Installation(id),
        None => Intent::Answer(from_stored(stored)),
    }
}

/// The requested workspace: no more than the manifest allows (400). A
/// mode other than `none` is then 409 `workspace_unavailable` on a node
/// without a runner or whose store has never recorded a slot, which is
/// every node without slots (E3b.28a). Otherwise it is accepted and
/// nothing is reserved: the slot is reserved at consent. An unknown or
/// unapproved application is left to the store, which refuses it 409
/// `application_unavailable`.
fn check_workspace(
    app: &App,
    store: &Store,
    request: &CreateInstallationRequest,
    manifest: Option<&Manifest>,
) -> Result<(), Refusal> {
    if manifest.is_some_and(|manifest| request.workspace > manifest.workspace) {
        return Err(ApiError::bad_request(
            "workspace is more than the application's manifest allows",
        )
        .into());
    }
    if request.workspace != WorkspaceMode::None
        && (app.runner().is_none() || store.workspace_slots()?.is_empty())
    {
        return Err(workspace_unavailable().into());
    }
    Ok(())
}

/// The bounds a schedule of an application is checked against (Step 4f):
/// the larger of the node's `limits.job_min_interval_secs` and the
/// manifest's `schedule.min_interval_secs` (the store adds the fixed
/// 300 s), and whether the manifest forbids late runs. Both are read at
/// each use, so a changed limit applies to the next request and to no
/// installation already made.
fn schedule_bounds(config: &Config, manifest: Option<&Manifest>) -> store::ScheduleBounds {
    let schedule = manifest.and_then(|manifest| manifest.schedule);
    store::ScheduleBounds {
        min_gap_secs: config
            .job_min_interval_secs()
            .max(schedule.and_then(|s| s.min_interval_secs).unwrap_or(0)),
        skip_only: schedule.is_some_and(|s| s.forbids_late_runs()),
    }
}

/// The stored manifest of `application`, if the application exists.
fn manifest_of(store: &Store, application: &str) -> Result<Option<Manifest>, Refusal> {
    Ok(store
        .application(application)?
        .map(|application| convert::manifest(application.manifest_json()))
        .transpose()?)
}

/// The calendar schedule a create asks for, with its policy: `schedule`
/// excludes an interval, and `missed` goes with `schedule` only. A policy
/// left out is `run_latest`, or `skip` where the manifest allows nothing
/// else.
fn requested_calendar(
    request: &CreateInstallationRequest,
    bounds: &store::ScheduleBounds,
) -> Result<Option<store::NewCalendar>, Refusal> {
    match (&request.schedule, request.missed) {
        (Some(_), _) if request.schedule_secs != 0 => Err(ApiError::bad_request(
            "schedule_secs and schedule exclude each other: an installation is on an interval \
             or on a calendar",
        )
        .into()),
        (None, Some(_)) => {
            Err(ApiError::bad_request("missed goes with a calendar schedule only").into())
        }
        (None, None) => Ok(None),
        (Some(schedule), missed) => Ok(Some(store::NewCalendar {
            schedule: schedule.clone(),
            missed: missed.unwrap_or(if bounds.skip_only {
                MissedPolicy::Skip
            } else {
                MissedPolicy::RunLatest
            }),
        })),
    }
}

/// The intent step of a create, under the owner and writer locks: the
/// signature, the active member, the stored response by event ID, then
/// the store's own replay lookup by operation ID, the workspace step, the
/// schedule's shape, and the row with no key. The store applies the
/// member's installation limit and the schedule's bounds in the
/// transaction that makes the row.
fn create_intent(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Intent, Refusal> {
    let mut core = app.core();
    let verified = match ctx.authenticate_mutation(&core.store, now, require_active_member)? {
        Mutating::Stored(stored) => return Ok(intent_from(stored)),
        Mutating::Fresh(verified) => verified,
    };
    let request: CreateInstallationRequest = parse_body(ctx)?;
    let mutation =
        Mutation::from_verified(&verified, now).with_operation_id(request.operation_id.clone());
    if let Some(stored) = core
        .store
        .installation_operation_response(
            &mutation,
            InstallationTarget::Create,
            action::INSTALLATION_CREATED,
        )
        .map_err(installation_error)?
    {
        return Ok(intent_from(stored));
    }
    let manifest = manifest_of(&core.store, &request.application.to_hex())?;
    if manifest
        .as_ref()
        .is_some_and(|m| m.profile == stratum_node_core::ManifestProfile::Sidecar)
        && (request.schedule_secs != 0 || request.schedule.is_some())
    {
        return Err(ApiError::bad_request("a supervised sidecar cannot take a schedule").into());
    }
    check_workspace(app, &core.store, &request, manifest.as_ref())?;
    let config = core.runtime.running.config();
    let bounds = store::InstallBounds {
        max_per_member: u64::from(config.installations_per_tenant()),
        schedule: schedule_bounds(config, manifest.as_ref()),
    };
    let new = store::NewInstallation {
        id: random_id()?,
        application: request.application.to_hex(),
        schedule_secs: request.schedule_secs,
        workspace_mode: convert::store_workspace_mode(request.workspace)?,
        calendar: requested_calendar(&request, &bounds.schedule)?,
    };
    let outcome = core
        .store
        .create_installation(&mutation, &new, &bounds, |installation| {
            stored_json(
                StatusCode::OK,
                &CreatedIntent {
                    installation: installation.id().to_owned(),
                },
            )
        })
        .map_err(installation_error)?;
    match outcome {
        Outcome::Fresh { value, .. } => {
            tracing::info!(installation = %value.id(), owner = %value.owner(), "installation created; its key is next");
            Ok(Intent::Installation(value.id().to_owned()))
        }
        Outcome::Replayed(stored) => Ok(intent_from(stored)),
        _ => Err(ApiError::internal(&"unknown store outcome").into()),
    }
}

/// `POST /api/v1/installations`: intent first (the row with no key), then
/// the signer makes the key, then the key and the offered grant rows are
/// recorded together. Owner lock, then the writer lock (so the key
/// reconcile cannot destroy the new key before a row names it), then
/// `Core`, which is released around the signer call. A resend, by event
/// ID or by operation ID, finishes a row still without a key and answers
/// from the rows.
fn create(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let signer = signer_of(ctx, now)?;
    let pods = require_pods(app)?;
    let _owner = app.owners().blocking_lock(signer);
    let _writer = pods.writer.blocking_lock();
    let id = match create_intent(app, ctx, now)? {
        Intent::Installation(id) => id,
        Intent::Answer(response) => return Ok(response),
    };
    finish_key(app, &id, &ctx.origin, now)?;
    created_answer(app, &id)
}

/// Makes and records the key of installation `id` if it is still
/// `pending_consent` with no key: the signer creates the key (disabled, at
/// revision 1), then one store transaction records it with the offered
/// grant rows, rendered for this key and the owner. The caller holds the
/// owner lock and the writer lock, and not `Core`.
fn finish_key(app: &App, id: &str, origin: &str, now: UnixTime) -> Result<(), Refusal> {
    let (installation, containers) = {
        let core = app.core();
        let Some(installation) = core.store.installation(id)? else {
            return Ok(());
        };
        if installation.state() != store::InstallationState::PendingConsent
            || installation.app_pk().is_some()
        {
            return Ok(());
        }
        let application = core
            .store
            .application(installation.application_id())?
            .ok_or_else(|| ApiError::internal(&"an installation names no stored application"))?;
        let manifest = convert::manifest(application.manifest_json())?;
        (installation, manifest.containers)
    };
    let owner = installation.owner();
    let created = app
        .signer
        .create_key(&CreateKeyRequest {
            installation: id.to_owned(),
            owner,
            generation: installation.generation(),
            origin: origin.to_owned(),
        })
        .map_err(|err| {
            tracing::warn!(installation = %id, error = %err, "the signer did not create the installation's key; a resend finishes it");
            Refusal::signer_unavailable(
                "the signer did not create the application key; send the request again",
            )
        })?;
    let offered = render_offered(&created.pk, &owner, &containers);
    let rows: Vec<store::OfferedContainer> = offered
        .containers
        .iter()
        .map(convert::store_offered_container)
        .collect();
    let key = store::InstallationKey {
        pk: created.pk,
        origin: origin.to_owned(),
    };
    let attached = app
        .core()
        .store
        .attach_installation_key(id, &key, &rows, now);
    match attached {
        Ok(_) => {
            tracing::info!(installation = %id, key = %created.pk, "installation key recorded; grant offered");
            Ok(())
        }
        Err(err) => {
            // The signer holds a key no row names: the key reconcile
            // destroys it once this request releases the writer lock.
            app.signer.request_sync();
            Err(installation_error(err))
        }
    }
}

/// Finishes every installation still without a key (of `owner` alone, or
/// of everyone with `None`): the restart rule of the contract's
/// Installation table. Takes each owner's lock, then the writer lock, one
/// owner at a time; call it with neither held and outside `Core`, on a
/// blocking thread. Failures are logged and left for the next call.
///
/// The member's list and show call it for their own rows; a call at
/// server start with `None` (on a blocking thread, the canonical origin as
/// `origin`) finishes everyone's.
pub(crate) fn finish_unkeyed(app: &App, owner: Option<DidNostr>, origin: &str, now: UnixTime) {
    let Some(pods) = app.pods.as_ref() else {
        return;
    };
    let pending = match app.core().store.installations_without_key() {
        Ok(pending) => pending,
        Err(err) => {
            tracing::warn!(error = %err, "installations without a key could not be read");
            return;
        }
    };
    for installation in pending
        .iter()
        .filter(|i| owner.is_none_or(|owner| i.owner() == owner))
    {
        let _owner = app.owners().blocking_lock(installation.owner());
        let _writer = pods.writer.blocking_lock();
        if let Err(refusal) = finish_key(app, installation.id(), origin, now) {
            tracing::warn!(installation = %installation.id(), refusal = ?refusal, "an installation's key is still pending");
        }
    }
}

/// The member's answer to a create, from the rows.
fn created_answer(app: &App, id: &str) -> Answer {
    let core = app.core();
    let installation = core
        .store
        .installation(id)?
        .ok_or_else(ApiError::not_found)?;
    let Some(app_did) = installation.app_pk() else {
        return Err(ApiError::conflict(format!(
            "installation is {} and has no application key",
            installation.state().as_str()
        ))
        .into());
    };
    let containers = core
        .store
        .grant_records(id)?
        .iter()
        .map(convert::offered_container)
        .collect::<Result<Vec<_>, _>>()?;
    // What the member is told before agreeing: the least usable size a
    // slot reserved for this installation will have.
    let workspace_min_usable_bytes = (installation.workspace_mode() != store::WorkspaceMode::None)
        .then(|| core.runtime.running.config().workspace_bytes_per_tenant());
    // The egress the application would have, computed now from the rows:
    // what the client shows, and recomputes the hash of, before consent.
    let terms = egress::terms_of(
        &core.store,
        core.runtime.running.config(),
        app.egress(),
        id,
        installation.application_id(),
    )?;
    let egress = (!terms.is_empty()).then(|| terms.offered());
    drop(core);
    Ok(json(
        StatusCode::OK,
        &CreateInstallationResponse {
            installation: convert::installation_id(id)?,
            app_did,
            grant: OfferedGrant::from_containers(containers),
            state: installation.state().to_wire()?,
            workspace_min_usable_bytes,
            egress,
        },
    ))
}

// --------------------------------------------------------------- mutations

/// The authenticated parts of a tenant `POST`: the mutation bound to the
/// body's operation ID, and the body.
struct Posted<T> {
    mutation: Mutation,
    request: T,
}

/// Authenticates a tenant `POST` in the Step 1 order: signature, active
/// member, stored response by event ID, then the body. `Err(Ok(stored))`
/// is a stored response.
fn posted<T: serde::de::DeserializeOwned>(
    store: &Store,
    ctx: &RequestCtx,
    now: UnixTime,
    operation_id: impl FnOnce(&T) -> stratum_node_core::OperationId,
) -> Result<Result<Posted<T>, StoredResponse>, Refusal> {
    let verified = match ctx.authenticate_mutation(store, now, require_active_member)? {
        Mutating::Stored(stored) => return Ok(Err(stored)),
        Mutating::Fresh(verified) => verified,
    };
    let request: T = parse_body(ctx)?;
    let mutation =
        Mutation::from_verified(&verified, now).with_operation_id(operation_id(&request));
    Ok(Ok(Posted { mutation, request }))
}

/// The verbatim `Authorization` header of a request: the NIP-98 event it
/// carries, stored with a consent or a cleanup report.
fn signature_event(ctx: &RequestCtx) -> Vec<u8> {
    ctx.authorization.clone().unwrap_or_default().into_bytes()
}

/// `POST /api/v1/installations/{id}/consent`: compares the combined offered
/// hash recomputed from the rows, then `active` with the key desired
/// enabled, then the signer's enable and its confirmation, then the
/// answer. A resend answers the stored response only once the enable is
/// confirmed; while the signer does not confirm it the answer is 503 and
/// the key sync worker keeps trying.
///
/// For an installation with a workspace the same transaction reserves a
/// slot for the owner, from the slots the runner last reported unmarked,
/// healthy and large enough: 503 `runner_unavailable` when the runner has
/// not been read since start, 409 `workspace_unavailable` when no slot is
/// free, and in both cases nothing is committed. The stored answer says
/// `workspace: null`; [`confirmed`] then finishes the reservation at the
/// runner and answers from the slot row.
#[expect(
    clippy::too_many_lines,
    reason = "the consent is one ordered procedure: authenticate, replay, slots, hash, commit, confirm"
)]
fn consent(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let id = installation_in_path(ctx, "/consent")?;
    let signer = signer_of(ctx, now)?;
    let owner = app.owners().blocking_lock(signer);
    let mut core = app.core();
    let held = |core| Held { core, owner };
    let Posted { mutation, request } =
        match posted::<ConsentRequest>(&core.store, ctx, now, |r| r.operation_id.clone())? {
            Ok(posted) => posted,
            Err(stored) => {
                return confirmed(app, held(core), &id, stored, Committed::Earlier);
            }
        };
    if !request.read_back {
        return Err(ApiError::bad_request(
            "read_back must be true: consent follows the client's read-back of every grant",
        )
        .into());
    }
    if let Some(stored) = core
        .store
        .installation_operation_response(
            &mutation,
            InstallationTarget::Installation(&id),
            action::CONSENT_RECORDED,
        )
        .map_err(installation_error)?
    {
        return confirmed(app, held(core), &id, stored, Committed::Earlier);
    }
    let generation = core
        .store
        .member(signer)?
        .map(|m| m.generation())
        .ok_or_else(|| ApiError::forbidden("signer is not an active member"))?;
    let installation = owned(&core.store, &id, signer, generation)?;
    let candidates = if installation.workspace_mode() == store::WorkspaceMode::None {
        Vec::new()
    } else {
        if !app.slots().is_known() {
            return Err(Refusal::runner_unavailable(
                "the runner's workspace slots have not been read since this node started; \
                 nothing was stored: send the request again",
            ));
        }
        // A quarantined slot, or a marker the runner shows, that names
        // this owner's generation: no other slot is reserved until the
        // administrator reinstates or wipes that one.
        if slots::named_elsewhere(&core.store, app.slots(), signer, generation) {
            return Err(installation_error(
                store::InstallationError::WorkspaceUnavailable,
            ));
        }
        let min = core.runtime.running.config().workspace_bytes_per_tenant();
        app.slots().candidates(min)
    };
    let slot_names: Vec<&str> = candidates.iter().map(String::as_str).collect();
    let consent = store::Consent {
        egress_terms_sha256: request.egress_terms_sha256.map(|hash| *hash.as_bytes()),
        grant_sha256: *request.grant_sha256.as_bytes(),
        request: ctx.body.as_deref().unwrap_or_default().to_vec(),
        event: signature_event(ctx),
    };
    let presented = consent.grant_sha256;
    let config = core.runtime.running.config().clone();
    let node_offers = crate::egress::node_egress(&config, app.egress());
    let installation_wire = convert::installation_id(&id)?;
    let application_wire = convert::application_id(installation.application_id())?;
    let outcome = core
        .store
        .consent_installation(
            &mutation,
            &id,
            &consent,
            &slot_names,
            |rows| convert::consent_combine(rows, &presented),
            |inputs| {
                egress::offer(
                    inputs,
                    node_offers,
                    &config,
                    installation_wire,
                    application_wire,
                )
            },
            |consented| match consented.installation.state().to_wire() {
                Ok(state) => stored_json(
                    StatusCode::OK,
                    &ConsentResponse {
                        state,
                        workspace: None,
                    },
                ),
                Err(err) => ApiError::internal(&err).stored(),
            },
        )
        .map_err(installation_error)?;
    let fresh = matches!(outcome, Outcome::Fresh { .. });
    if fresh {
        tracing::info!(installation = %id, owner = %signer, "consent recorded; installation active");
    }
    confirmed(
        app,
        held(core),
        &id,
        outcome.into_response(),
        if fresh {
            Committed::Now
        } else {
            Committed::Earlier
        },
    )
}

/// Whether a consent answer comes from a commit made by this request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Committed {
    /// This request committed the consent.
    Now,
    /// A stored response of an earlier request.
    Earlier,
}

/// What a consent holds when it reaches [`confirmed`]: `Core` and the
/// owner's lock. Both are released before the signer is asked and before
/// the slot step, which takes the owner's lock and the slot lock itself
/// and holds neither across the runner's `reserve`.
struct Held<'a> {
    core: std::sync::MutexGuard<'a, crate::server::Core>,
    owner: crate::work::owners::OwnerGuard,
}

/// Sends a consent answer once the installation's key, if it is desired
/// enabled, is confirmed enabled at its revision; otherwise asks the
/// signer now and answers 503 if it does not confirm. Wakes the workers
/// after a fresh consent and publishes a revision once a key is confirmed.
/// Then, for an installation with a workspace, [`workspace_answer`]
/// finishes the slot and puts it in the answer.
///
/// The signer is asked with neither `Core`, the directory lock nor the
/// owner's lock held ([`keysync::sync_owner_released`]): a signer slow to
/// answer one member's enable holds up no one else. The consent is
/// already committed by then, and the key it enabled is at a new
/// revision, so no directory revision lists it before the signer's
/// confirmation at that revision is recorded; the revision that first
/// lists it is announced with that record. The answer still waits for the
/// confirmation: the key is read again afterwards, and while it is not
/// settled the answer is 503 `signer_unavailable`, for this request and
/// for every resend, and the key sync worker keeps trying. The slot step
/// runs before the signer is asked; an unconfirmed key's 503 takes
/// precedence over whatever the slot step answered.
fn confirmed(
    app: &App,
    held: Held<'_>,
    id: &str,
    stored: StoredResponse,
    when: Committed,
) -> Answer {
    let Held { core, owner } = held;
    let fresh = when == Committed::Now;
    let installation = core.store.installation(id)?;
    let wake = installation.as_ref().map(|i| {
        convert::installation_id(i.id()).map(|installation| WakeCause::Installation {
            installation,
            owner: i.owner(),
        })
    });
    let wake = wake.transpose()?;
    // The installation's key, when the stored answer is a success and the
    // key is wanted enabled and not yet confirmed so.
    let unsettled = if stored.status() == StatusCode::OK.as_u16() {
        let key = match installation.as_ref().and_then(store::Installation::app_pk) {
            Some(pk) => core.store.app_key(pk)?,
            None => None,
        };
        key.filter(|k| k.is_enabled() && k.reasons().is_empty() && key_unsettled(k))
    } else {
        None
    };
    if fresh && unsettled.is_none() {
        app.directory_changed();
    }
    drop(core);
    if fresh {
        if let Some(cause) = &wake {
            app.work().wake(cause);
        }
        app.work().wake(&WakeCause::Jobs);
    }
    drop(owner);
    // The slot step first, straight after the locks are released: the
    // slot reconcile was woken above, and given a signer call's length it
    // would take the owner's reservation over. It would finish it just the
    // same, but this answer would then say `workspace: null`.
    let answer = match installation {
        Some(installation)
            if stored.status() == StatusCode::OK.as_u16()
                && installation.state() == store::InstallationState::Active
                && installation.workspace_mode() != store::WorkspaceMode::None =>
        {
            workspace_answer(app, &installation, stored)
        }
        _ => Ok(from_stored(stored)),
    };
    if let Some(key) = unsettled {
        // No lock is held from here until the key is read again.
        keysync::sync_owner_released(app, key.owner(), key.generation(), PendingKeys::Defer);
        let settled = app
            .core()
            .store
            .app_key(key.pk())?
            .is_some_and(|k| !key_unsettled(&k));
        if !settled {
            tracing::warn!(installation = %id, "the key's enable is not confirmed; the key sync worker retries");
            app.signer.request_sync();
            return Err(Refusal::signer_unavailable(
                "the application key's enable is not confirmed yet; send the request again",
            ));
        }
    }
    answer
}

/// The slot step of a consent answer (plan §3.6.3), after the commit and
/// with neither `Core` nor the owner's lock held: finishes the owner's
/// reservation at the runner and answers from the slot row. The owner's
/// lock and the slot lock are taken inside for the store steps and never
/// held across the runner's `reserve`, whose wait also ends when the
/// server begins to stop.
///
/// - `assigned`, and the runner's last reading shows the slot sound under
///   this owner's marker: the stored answer with `workspace` set to the
///   slot and its usable size.
/// - still `reserved` (the runner did not answer, or another reserve of
///   the slot is in flight), or `assigned` with no reading yet since this
///   start to show it: 503 `runner_unavailable`. The consent is recorded;
///   the resend, or the slot reconcile, finishes it.
/// - no slot (every candidate failed its check, or another slot names
///   this owner): the stored answer, whose `workspace` is `null`. The
///   installation is `active` and the slot reconcile gives it a slot once
///   one is free.
fn workspace_answer(
    app: &App,
    installation: &store::Installation,
    stored: StoredResponse,
) -> Answer {
    let Some(runner) = app.runner() else {
        return Ok(from_stored(stored));
    };
    let finished =
        slots::finish_reservation(app, runner, installation.owner(), installation.generation());
    match finished {
        Finished::Assigned(row) => {
            let mut answer: ConsentResponse = serde_json::from_slice(stored.body())
                .map_err(|e| Refusal::Api(ApiError::internal(&e)))?;
            answer.workspace = Some(WorkspaceGrant {
                slot: row.slot().to_owned(),
                usable_bytes: row.usable_bytes().unwrap_or_default(),
            });
            Ok(json(StatusCode::OK, &answer))
        }
        Finished::Pending(Some(missing)) => Err(Refusal::Api(ApiError::coded(
            ErrorCode::WORKSPACE_UNAVAILABLE,
            format!("consent recorded; {}", missing.message()),
        ))),
        Finished::Pending(None) => Err(Refusal::runner_unavailable(
            "consent recorded; the workspace slot is not prepared yet: send the request again",
        )),
        Finished::NoSlot => Ok(from_stored(stored)),
    }
}

/// The period a `run` names. A calendar installation's periods are minutes
/// since the epoch, so a request without one means the current minute
/// (Step 4f); every other installation must name its period. An
/// installation that is not the signer's is left to the store, which
/// refuses it without saying what kind it is.
fn run_period(
    store: &Store,
    id: &str,
    signer: DidNostr,
    request: &RunRequest,
    now: UnixTime,
) -> Result<u64, Refusal> {
    if let Some(period) = request.period {
        return Ok(period);
    }
    match store.installation(id)? {
        Some(installation) if installation.owner() == signer => {
            if installation.calendar().is_some() {
                Ok(CalendarSchedule::period_of(now))
            } else {
                Err(ApiError::bad_request(
                    "period is required: only an installation on a calendar schedule can be \
                     run for the current minute",
                )
                .into())
            }
        }
        _ => Ok(0),
    }
}

/// `POST /api/v1/installations/{id}/run`: the job for `period`, or the
/// existing one for that period. For a calendar installation `period` may
/// be left out (the current minute), a run in the minute of a scheduled
/// occurrence answers with that occurrence's job, and a run while another
/// job of the installation is `pending` or `running` is 409.
fn run_job(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let id = installation_in_path(ctx, "/run")?;
    let signer = signer_of(ctx, now)?;
    let _owner = app.owners().blocking_lock(signer);
    let mut core = app.core();
    let Posted { mutation, request } =
        match posted::<RunRequest>(&core.store, ctx, now, |r| r.operation_id.clone())? {
            Ok(posted) => posted,
            Err(stored) => return Ok(from_stored(stored)),
        };
    if let Some(row) = core.store.installation(&id)? {
        if row.owner() == signer
            && manifest_of(&core.store, row.application_id())?
                .is_some_and(|m| m.profile == stratum_node_core::ManifestProfile::Sidecar)
        {
            return Err(ApiError::bad_request(
                "a supervised sidecar uses start and stop instead of run",
            )
            .into());
        }
    }
    let period = run_period(&core.store, &id, signer, &request, now)?;
    let new = store::NewJob {
        id: random_id()?,
        installation: id.clone(),
        period,
    };
    let outcome = core
        .store
        .run_installation(&mutation, &new, |created| {
            let job = created.job();
            match (convert::job_id(job.id()), job.state().to_wire()) {
                (Ok(job), Ok(state)) => stored_json(StatusCode::OK, &RunResponse { job, state }),
                (Err(err), _) | (_, Err(err)) => ApiError::internal(&err).stored(),
            }
        })
        .map_err(job_error)?;
    let fresh = matches!(outcome, Outcome::Fresh { .. });
    drop(core);
    if fresh {
        tracing::info!(installation = %id, period, "run requested");
        app.work().wake(&WakeCause::Jobs);
    }
    Ok(from_stored(outcome.into_response()))
}

/// The change a schedule request asks for: `schedule` is required with
/// `set`, and `schedule` and `missed` go with `set` only.
fn schedule_change(request: ScheduleRequest) -> Result<store::ScheduleChange, Refusal> {
    match (request.action, request.schedule, request.missed) {
        (ScheduleAction::Set, Some(schedule), missed) => {
            Ok(store::ScheduleChange::Set { schedule, missed })
        }
        (ScheduleAction::Set, None, _) => {
            Err(ApiError::bad_request("schedule is required with the action set").into())
        }
        (ScheduleAction::Pause, None, None) => Ok(store::ScheduleChange::Pause),
        (ScheduleAction::Resume, None, None) => Ok(store::ScheduleChange::Resume),
        _ => Err(ApiError::bad_request("schedule and missed go with the action set only").into()),
    }
}

/// `POST /api/v1/installations/{id}/schedule` (Step 4f): the owner sets,
/// pauses or resumes the installation's calendar schedule. Every change
/// raises the schedule's revision and sets its cursor to this node's time,
/// so nothing that fell earlier runs; `set` is checked against the floor
/// and the manifest as an install is. An installation of another member
/// is 404, as one that does not exist; one made manual or on an interval
/// is 409 `schedule_fixed`. The scheduler is woken, and looks at the new
/// schedule on its next pass.
fn schedule(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let id = installation_in_path(ctx, "/schedule")?;
    let signer = signer_of(ctx, now)?;
    let _owner = app.owners().blocking_lock(signer);
    let mut core = app.core();
    let Posted { mutation, request } =
        match posted::<ScheduleRequest>(&core.store, ctx, now, |r| r.operation_id.clone())? {
            Ok(posted) => posted,
            Err(stored) => return Ok(from_stored(stored)),
        };
    check_node(app, &request.node)?;
    let change = schedule_change(request)?;
    let manifest = match core.store.installation(&id)? {
        Some(installation) => manifest_of(&core.store, installation.application_id())?,
        None => None,
    };
    let bounds = schedule_bounds(core.runtime.running.config(), manifest.as_ref());
    let outcome = core
        .store
        .change_installation_schedule(&mutation, &id, &change, &bounds, |updated| {
            match convert::schedule_view(updated) {
                Some(schedule) => stored_json(StatusCode::OK, &ScheduleResponse { schedule }),
                None => ApiError::internal(&"a changed schedule has no calendar").stored(),
            }
        })
        .map_err(|err| match err {
            // Not the signer's: the same answer as one that does not exist.
            InstallationError::NotOwner => Refusal::Api(ApiError::not_found()),
            other => installation_error(other),
        })?;
    let fresh = matches!(outcome, Outcome::Fresh { .. });
    drop(core);
    if fresh {
        tracing::info!(installation = %id, owner = %signer, "calendar schedule changed");
        app.work().wake(&WakeCause::Jobs);
    }
    Ok(from_stored(outcome.into_response()))
}

/// `POST /api/v1/installations/{id}/withdraw`: commits the withdrawal
/// (reason `withdrawal` on the key, live leases revoked, pending jobs
/// cancelled, the cleanup list) and the directory revision that drops the
/// key, answers `enforcing`, then wakes the enforcement worker, which
/// disables the key at the signer and stops the containers.
fn withdraw(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let id = installation_in_path(ctx, "/withdraw")?;
    let signer = signer_of(ctx, now)?;
    let pods = require_pods(app)?;
    let _owner = app.owners().blocking_lock(signer);
    let mut core = app.core();
    let Posted { mutation, .. } =
        match posted::<InstallationActionRequest>(&core.store, ctx, now, |r| {
            r.operation_id.clone()
        })? {
            Ok(posted) => posted,
            Err(stored) => return Ok(from_stored(stored)),
        };
    let reservation = pods.directory.reserve();
    let rev = reservation.next_rev();
    let outcome = core
        .store
        .withdraw_installation(&mutation, &id, |withdrawn| {
            withdraw_body(app, withdrawn, rev)
                .unwrap_or_else(|err| ApiError::internal(&err).stored())
        })
        .map_err(installation_error)?;
    if let Outcome::Fresh { value, .. } = &outcome {
        let published = reservation.publish();
        let cause = WakeCause::Installation {
            installation: convert::installation_id(value.installation.id())?,
            owner: value.installation.owner(),
        };
        drop(core);
        tracing::info!(installation = %id, rev = published, revoked = value.revoked.len(), cancelled = value.cancelled.len(), "installation withdrawn");
        app.signer.request_sync();
        app.work().wake(&cause);
    }
    Ok(from_stored(outcome.into_response()))
}

fn withdraw_body(
    app: &App,
    withdrawn: &store::Withdrawn,
    rev: u64,
) -> Result<StoredResponse, Unmapped> {
    Ok(stored_json(
        StatusCode::OK,
        &WithdrawResponse {
            state: withdrawn.installation.state().to_wire()?,
            authorisation: views::withdrawal_authorisation(app, withdrawn.installation.id(), rev),
            cleanup_pending: paths(&withdrawn.cleanup_pending)?,
        },
    ))
}

fn paths(paths: &[String]) -> Result<Vec<ContainerPath>, Unmapped> {
    paths.iter().map(|p| convert::container_path(p)).collect()
}

/// `POST /api/v1/installations/{id}/cleanup`: the containers the client
/// has cleaned, `withdrawn` → `cleanup_reported` each; one or several per
/// call. Refused while the owner is suspended.
fn cleanup(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let id = installation_in_path(ctx, "/cleanup")?;
    let signer = signer_of(ctx, now)?;
    let _owner = app.owners().blocking_lock(signer);
    let mut core = app.core();
    let Posted { mutation, request } =
        match posted::<CleanupRequest>(&core.store, ctx, now, |r| r.operation_id.clone())? {
            Ok(posted) => posted,
            Err(stored) => return Ok(from_stored(stored)),
        };
    if !request.read_back {
        return Err(ApiError::bad_request(
            "read_back must be true: cleanup follows the client's read-back of every ACL",
        )
        .into());
    }
    let report = store::CleanupReport {
        containers: request
            .containers
            .iter()
            .map(|c| c.as_str().to_owned())
            .collect(),
        event: signature_event(ctx),
    };
    let outcome = core
        .store
        .report_cleanup(&mutation, &id, &report, |recorded| {
            match paths(&recorded.cleanup_pending) {
                Ok(cleanup_pending) => stored_json(
                    StatusCode::OK,
                    &CleanupResponse {
                        grant: if cleanup_pending.is_empty() {
                            GrantState::CleanupReported
                        } else {
                            GrantState::Withdrawn
                        },
                        cleanup_pending,
                    },
                ),
                Err(err) => ApiError::internal(&err).stored(),
            }
        })
        .map_err(installation_error)?;
    drop(core);
    Ok(from_stored(outcome.into_response()))
}

/// `POST /api/v1/installations/{id}/resume`: after a restore, removes the
/// key's `restore` reason only, for an `active` installation of an
/// `active` owner in its generation; a key with another reason (a
/// withdrawal, an application disable, a suspension) stays disabled. The
/// key is confirmed with the signer before the revision that lists it.
///
/// The signer is asked after the commit, with neither `Core`, the
/// directory lock nor the owner's lock held
/// ([`keysync::sync_owner_released`]). A key the resumption enables is at
/// a new revision, so the revision published with the commit does not
/// list it; the one that first does is announced when the signer's
/// confirmation at that revision is recorded.
fn resume(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let id = installation_in_path(ctx, "/resume")?;
    let signer = signer_of(ctx, now)?;
    let pods = require_pods(app)?;
    let owner = app.owners().blocking_lock(signer);
    let mut core = app.core();
    let Posted { mutation, .. } =
        match posted::<InstallationActionRequest>(&core.store, ctx, now, |r| {
            r.operation_id.clone()
        })? {
            Ok(posted) => posted,
            Err(stored) => return Ok(from_stored(stored)),
        };
    let reservation = pods.directory.reserve();
    let outcome = core
        .store
        .resume_installation_after_restore(&mutation, &id, |resumed| {
            stored_json(
                StatusCode::OK,
                &ResumeInstallationResponse {
                    keys: convert::key_status(&resumed.key),
                },
            )
        })
        .map_err(installation_error)?;
    if let Outcome::Fresh { value, .. } = &outcome {
        let published = reservation.publish();
        tracing::info!(installation = %id, rev = published, "installation resumed after restore");
        drop(core);
        drop(owner);
        keysync::sync_owner_released(
            app,
            value.key.owner(),
            value.key.generation(),
            PendingKeys::Defer,
        );
    }
    Ok(from_stored(outcome.into_response()))
}

mod egress;
mod secrets;

// ------------------------------------------------------------------ router

type Ctx = Extension<Arc<RequestCtx>>;

/// Serves one route: `f` on a blocking thread.
pub(super) async fn serve(
    app: App,
    ctx: Arc<RequestCtx>,
    f: fn(&App, &RequestCtx, UnixTime) -> Answer,
) -> Response {
    run(app, move |app, now| f(app, &ctx, now)).await
}

async fn catalogue_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, catalogue).await
}

async fn list_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, list).await
}

async fn create_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, create).await
}

async fn show_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, show).await
}

async fn jobs_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, jobs).await
}

async fn consent_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, consent).await
}

async fn run_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, run_job).await
}

async fn schedule_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, schedule).await
}

async fn withdraw_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, withdraw).await
}

async fn cleanup_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, cleanup).await
}

async fn resume_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, resume).await
}

async fn egress_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, egress::show).await
}

async fn egress_consent_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, egress::reconsent).await
}

async fn secrets_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, secrets::list).await
}

async fn secret_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, secrets::set).await
}

async fn secret_delete_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, secrets::delete).await
}

/// The tenant routes, without state, fallback or layers: `tenant::router`
/// merges them before adding those.
pub(super) fn router() -> Router<App> {
    Router::new()
        .route("/api/v1/catalogue", get(catalogue_route))
        .route("/api/v1/installations", get(list_route).post(create_route))
        .route("/api/v1/installations/capabilities", get(sidecar::discover))
        .route("/api/v1/installations/{id}/service", post(sidecar::change))
        .route("/api/v1/sessions/voice", post(sidecar::session_voice))
        .route("/api/v1/installations/{id}/invoke", post(sidecar::invoke))
        .route("/api/v1/installations/{id}", get(show_route))
        .route("/api/v1/installations/{id}/jobs", get(jobs_route))
        .route("/api/v1/installations/{id}/consent", post(consent_route))
        .route("/api/v1/installations/{id}/run", post(run_route))
        .route("/api/v1/installations/{id}/schedule", post(schedule_route))
        .route("/api/v1/installations/{id}/withdraw", post(withdraw_route))
        .route("/api/v1/installations/{id}/cleanup", post(cleanup_route))
        .route("/api/v1/installations/{id}/resume", post(resume_route))
        .route("/api/v1/installations/{id}/egress", get(egress_route))
        .route(
            "/api/v1/installations/{id}/egress-consent",
            post(egress_consent_route),
        )
        .route("/api/v1/installations/{id}/secrets", get(secrets_route))
        .route("/api/v1/installations/{id}/secret", post(secret_route))
        .route(
            "/api/v1/installations/{id}/secret-delete",
            post(secret_delete_route),
        )
}
