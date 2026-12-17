//! Administrator routes for invitations and members (E2.1, E2.6, E2.25),
//! on the loopback API. Every mutation follows the Step 1 order:
//! signature, administrator, stored response by event ID, `node`, then the
//! store decides operation-ID retries and conflicts. Each committed
//! mutation is audited with actor, target, operation ID and outcome.
//!
//! Repair and cancel take the writer lock (E2.22) after authenticating, so
//! they wait for a provisioning call in flight and for a backup, and never
//! run while one holds it.
//!
//! An invitation for a `removed` or `cancelled` key is 409
//! `pod_data_present` while any of the key's pod data is on disk (E3a.20);
//! the test is [`crate::poddata::presence`], made at issue and again at
//! redemption.

use axum::http::StatusCode;
use axum::response::Response;
use serde::{Deserialize, Serialize};
use stratum_node_core::{DidNostr, InvitationId, MemberState, OperationId, UnixTime};
use stratum_store::{
    AuditDetail, InvitationError, InvitationState, Member, MemberError, Mutation, NewInvitation,
    Outcome, PodData,
};

use super::context::{require_admin, Mutating, RequestCtx};
use super::error::{from_stored, json, stored_json, ApiError};
use super::parse_body;
use crate::pod::pod_url;
use crate::server::App;

/// Audit action recorded, once per operation, when the administrator's
/// invitation is refused because invitations are disabled (E2.1).
pub const INVITATION_REFUSED_ACTION: &str = "invitation.refused";

/// Audit action recorded, once per operation, when the administrator's
/// revocation is refused because the invitation is no longer issued (E2.1).
pub const INVITATION_REVOKE_REFUSED_ACTION: &str = "invitation.revoke_refused";

/// The longest invitation lifetime the administrator may ask for: 30 days.
pub const MAX_INVITATION_TTL_SECS: u64 = 2_592_000;

/// The shortest invitation lifetime: one minute.
pub const MIN_INVITATION_TTL_SECS: u64 = 60;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct IssueRequest {
    node: DidNostr,
    operation_id: OperationId,
    subject: DidNostr,
    expires_in: Option<u64>,
}

#[derive(Debug, Serialize)]
struct IssueResponse {
    invitation: InvitationId,
    subject: DidNostr,
    expires_at: u64,
    origin: String,
    node: DidNostr,
}

#[derive(Debug, Serialize)]
struct InvitationEntry {
    invitation: InvitationId,
    subject: DidNostr,
    state: &'static str,
    issued_at: u64,
    expires_at: u64,
}

#[derive(Debug, Serialize)]
struct InvitationList {
    invitations: Vec<InvitationEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OperationRequest {
    node: DidNostr,
    operation_id: OperationId,
}

#[derive(Debug, Serialize)]
struct RevokeResponse {
    invitation: InvitationId,
    state: &'static str,
}

#[derive(Debug, Serialize)]
struct MemberEntry<'a> {
    did: DidNostr,
    state: MemberState,
    pod_url: &'a str,
    operation_id: &'a str,
    reserved_at: u64,
    activated_at: Option<u64>,
    last_error: Option<&'a str>,
}

#[derive(Debug, Serialize)]
struct MemberList<'a> {
    capacity: u32,
    used: u64,
    members: Vec<MemberEntry<'a>>,
    /// One line for each member row that does not decode (issue #99); such a
    /// row is not in `members`. Absent when every row decodes. `used` is
    /// counted by state in SQL and may or may not include the row, depending
    /// on which column is damaged.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    undecodable: Vec<String>,
}

#[derive(Debug, Serialize)]
struct StateResponse {
    did: DidNostr,
    state: MemberState,
}

fn invitation_error(err: InvitationError) -> ApiError {
    match err {
        InvitationError::NotBound => ApiError::forbidden("no administrator is bound"),
        InvitationError::NotAdministrator => ApiError::forbidden("signer is not the administrator"),
        InvitationError::UnknownInvitation => ApiError::not_found(),
        InvitationError::NotIssued { state } => ApiError::conflict(match state {
            InvitationState::Redeemed => "invitation was already redeemed",
            InvitationState::Expired => "invitation has expired",
            InvitationState::Revoked => "invitation was already revoked",
            _ => "invitation is not issued",
        }),
        InvitationError::OperationConflict(_) => {
            ApiError::conflict("operation id was used for a different request")
        }
        InvitationError::PodDataPresent => ApiError::pod_data_present(),
        InvitationError::WorkspacePresent => workspace_present(),
        other => ApiError::internal(&other),
    }
}

/// 409 `workspace_present`: a slot row or a slot marker still names the
/// key (E3b.29).
pub(super) fn workspace_present() -> ApiError {
    ApiError::coded(
        stratum_node_core::ErrorCode::WORKSPACE_PRESENT,
        "the key's earlier workspace has not been wiped",
    )
}

/// Whether a slot marker names `key`, from the controller's last reading
/// of the runner since this process started (plan §3.6.6). The store adds
/// its own rows to this at issue and at redemption.
///
/// With no reading yet the markers are unknown. A node whose store holds
/// no slot row has never had a slot recorded, so nothing can name the key
/// and the answer is `Absent`; a node that holds slot rows refuses with
/// 503 `runner_unavailable` until the runner has been read, because a
/// marker the store does not know (a restore) may name the key.
pub(super) fn workspace_evidence(
    app: &App,
    store: &stratum_store::Store,
    key: DidNostr,
) -> Result<stratum_store::WorkspaceEvidence, ApiError> {
    use crate::work::slots::Evidence;
    match app.slots().evidence_for(key) {
        Evidence::Present => Ok(stratum_store::WorkspaceEvidence::Present),
        Evidence::Absent => Ok(stratum_store::WorkspaceEvidence::Absent),
        Evidence::Unknown => {
            let rows = store
                .workspace_slots()
                .map_err(|e| ApiError::internal(&e))?;
            if rows.is_empty() {
                Ok(stratum_store::WorkspaceEvidence::Absent)
            } else {
                Err(ApiError::coded(
                    stratum_node_core::ErrorCode::RUNNER_UNAVAILABLE,
                    "the runner's workspace slots have not been read since this node started; \
                     nothing was stored: send the request again",
                ))
            }
        }
    }
}

fn operation_refusal(err: stratum_store::OperationError) -> ApiError {
    match err {
        stratum_store::OperationError::NotBound => ApiError::forbidden("no administrator is bound"),
        stratum_store::OperationError::NotAdministrator => {
            ApiError::forbidden("signer is not the administrator")
        }
        stratum_store::OperationError::OperationConflict(_) => {
            ApiError::conflict("operation id was used for a different request")
        }
        other => ApiError::internal(&other),
    }
}

/// The wire refusal for a store error on an administrator member route.
pub(super) fn member_error(err: MemberError) -> ApiError {
    match err {
        MemberError::NotBound => ApiError::forbidden("no administrator is bound"),
        MemberError::NotAdministrator => ApiError::forbidden("signer is not the administrator"),
        MemberError::UnknownMember => ApiError::not_found(),
        MemberError::InvalidTransition { from } => ApiError::conflict(match from {
            MemberState::Reserved => "member is reserved",
            MemberState::Provisioned => "member is provisioned",
            MemberState::Active => "member is active",
            MemberState::Cancelled => "member is cancelled",
            MemberState::Suspended => "member is suspended",
            MemberState::Removed => "member is removed",
            _ => "member state does not allow this",
        }),
        MemberError::OperationConflict(_) => {
            ApiError::conflict("operation id was used for a different request")
        }
        MemberError::Suspended => ApiError::suspended(),
        MemberError::ArchiveRequired => ApiError::coded(
            stratum_node_core::ErrorCode::ARCHIVE_REQUIRED,
            "no archive was taken in the member's current suspension",
        ),
        MemberError::ArchiveMismatch { .. } => {
            ApiError::conflict("the archive was taken in another suspension")
        }
        MemberError::GraceOutOfRange => {
            ApiError::conflict("membership.removal_grace_days gives a time that cannot be stored")
        }
        MemberError::WrongOperation => {
            ApiError::conflict("operation id is not this membership's operation")
        }
        other => ApiError::internal(&other),
    }
}

/// The path segment between `prefix` and `suffix`, if the path has exactly
/// that shape.
fn segment<'p>(path: &'p str, prefix: &str, suffix: &str) -> Option<&'p str> {
    path.strip_prefix(prefix)?.strip_suffix(suffix)
}

fn invitation_in_path(ctx: &RequestCtx) -> Result<InvitationId, ApiError> {
    segment(&ctx.path, "/api/v1/invitations/", "/revoke")
        .and_then(|text| text.parse().ok())
        .ok_or_else(ApiError::not_found)
}

/// A member key in a path: exactly 64 lowercase hex characters naming a
/// valid key, between `/api/v1/members/` and `suffix`.
pub(super) fn member_in_path(ctx: &RequestCtx, suffix: &str) -> Result<DidNostr, ApiError> {
    let text = segment(&ctx.path, "/api/v1/members/", suffix).ok_or_else(ApiError::not_found)?;
    let lowercase_hex = text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !lowercase_hex {
        return Err(ApiError::not_found());
    }
    DidNostr::from_hex(text).map_err(|_| ApiError::not_found())
}

/// `POST /api/v1/invitations` (E2.1).
pub(super) fn issue(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let mut core = app.core();
    let verified = match ctx.authenticate_mutation(&core.store, now, require_admin)? {
        Mutating::Stored(response) => return Ok(from_stored(response)),
        Mutating::Fresh(verified) => verified,
    };
    let request: IssueRequest = parse_body(ctx)?;
    if request.node != app.node_did {
        return Err(ApiError::forbidden("request names another node"));
    }
    if !core.runtime.invitations_enabled() {
        let mutation =
            Mutation::from_verified(&verified, now).with_operation_id(request.operation_id);
        let mut detail = AuditDetail::new();
        detail.insert("target".to_owned(), request.subject.to_string());
        detail.insert("outcome".to_owned(), "refused".to_owned());
        detail.insert("reason".to_owned(), "invitations_disabled".to_owned());
        let outcome = core
            .store
            .record_operation(&mutation, INVITATION_REFUSED_ACTION, &detail, |_| {
                ApiError::invitations_disabled().stored()
            })
            .map_err(operation_refusal)?;
        return Ok(from_stored(outcome.into_response()));
    }
    let ttl = request
        .expires_in
        .unwrap_or_else(|| u64::from(core.runtime.invitation_ttl_secs()));
    if !(MIN_INVITATION_TTL_SECS..=MAX_INVITATION_TTL_SECS).contains(&ttl) {
        return Err(ApiError::bad_request(
            "expires_in must be between 60 and 2592000 seconds",
        ));
    }
    let origin = core
        .runtime
        .running
        .config()
        .canonical_origin()
        .unwrap_or_default()
        .to_owned();
    let workspace = workspace_evidence(app, &core.store, request.subject)?;
    let mut raw = [0u8; 16];
    getrandom::fill(&mut raw).map_err(|_| ApiError::internal(&"random source failed"))?;
    let new = NewInvitation {
        id: InvitationId::from_bytes(raw),
        subject: request.subject,
        expires_at: UnixTime::from_secs(now.as_secs().saturating_add(ttl)),
        pod_data: app.pods.as_ref().map_or(PodData::Absent, |pods| {
            crate::poddata::presence(&pods.pod_data_dir, &request.subject)
        }),
        workspace,
    };
    let mutation = Mutation::from_verified(&verified, now).with_operation_id(request.operation_id);
    let node = app.node_did;
    let outcome = core
        .store
        .issue_invitation(&mutation, &new, |issued| {
            stored_json(
                StatusCode::OK,
                &IssueResponse {
                    invitation: issued.id(),
                    subject: issued.subject(),
                    expires_at: issued.expires_at().as_secs(),
                    origin: origin.clone(),
                    node,
                },
            )
        })
        .map_err(invitation_error)?;
    Ok(from_stored(outcome.into_response()))
}

/// `GET /api/v1/invitations` (E2.1).
pub(super) fn list_invitations(
    app: &App,
    ctx: &RequestCtx,
    now: UnixTime,
) -> Result<Response, ApiError> {
    let core = app.core();
    ctx.authenticate_admin(&core.store, now)?;
    let invitations = core
        .store
        .invitations()
        .map_err(|e| ApiError::internal(&e))?
        .into_iter()
        .map(|i| InvitationEntry {
            invitation: i.id(),
            subject: i.subject(),
            state: i.state(now).as_str(),
            issued_at: i.issued_at().as_secs(),
            expires_at: i.expires_at().as_secs(),
        })
        .collect();
    Ok(json(StatusCode::OK, &InvitationList { invitations }))
}

/// `POST /api/v1/invitations/{invitation}/revoke` (E2.1).
pub(super) fn revoke(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let id = invitation_in_path(ctx)?;
    let mut core = app.core();
    let verified = match ctx.authenticate_mutation(&core.store, now, require_admin)? {
        Mutating::Stored(response) => return Ok(from_stored(response)),
        Mutating::Fresh(verified) => verified,
    };
    let request: OperationRequest = parse_body(ctx)?;
    if request.node != app.node_did {
        return Err(ApiError::forbidden("request names another node"));
    }
    let mutation = Mutation::from_verified(&verified, now).with_operation_id(request.operation_id);
    let revoked = core.store.revoke_invitation(&mutation, id, |revoked| {
        stored_json(
            StatusCode::OK,
            &RevokeResponse {
                invitation: revoked.id(),
                state: InvitationState::Revoked.as_str(),
            },
        )
    });
    match revoked {
        Ok(outcome) => Ok(from_stored(outcome.into_response())),
        // An invitation that is no longer issued: the refusal is recorded
        // once for the operation, as `backup.refused` is in Step 1.
        Err(err @ InvitationError::NotIssued { state }) => {
            let refusal = invitation_error(err);
            let mut detail = AuditDetail::new();
            detail.insert("target".to_owned(), id.to_string());
            detail.insert("outcome".to_owned(), "refused".to_owned());
            detail.insert("reason".to_owned(), format!("invitation_{state}"));
            let outcome = core
                .store
                .record_operation(&mutation, INVITATION_REVOKE_REFUSED_ACTION, &detail, |_| {
                    refusal.stored()
                })
                .map_err(operation_refusal)?;
            Ok(from_stored(outcome.into_response()))
        }
        Err(err) => Err(invitation_error(err)),
    }
}

/// `GET /api/v1/members` (E2.6).
pub(super) fn list_members(
    app: &App,
    ctx: &RequestCtx,
    now: UnixTime,
) -> Result<Response, ApiError> {
    let core = app.core();
    ctx.authenticate_admin(&core.store, now)?;
    // Issue #99: a row that does not decode is reported beside the members
    // that do, where it used to fail the whole list with 500.
    let rows = core
        .store
        .members_lenient()
        .map_err(|e| ApiError::internal(&e))?;
    let undecodable = rows.undecodable().iter().map(ToString::to_string).collect();
    let members = rows.into_members();
    let used = core
        .store
        .slots_used()
        .map_err(|e| ApiError::internal(&e))?;
    let entries = members.iter().map(member_entry).collect();
    Ok(json(
        StatusCode::OK,
        &MemberList {
            capacity: core.runtime.max_tenants(),
            used,
            members: entries,
            undecodable,
        },
    ))
}

fn member_entry(member: &Member) -> MemberEntry<'_> {
    MemberEntry {
        did: member.did(),
        state: member.state(),
        pod_url: member.pod_url(),
        operation_id: member.operation_id().as_str(),
        reserved_at: member.reserved_at().as_secs(),
        activated_at: member.activated_at().map(UnixTime::as_secs),
        last_error: member.last_error(),
    }
}

/// Authenticates an administrator mutation on a member and parses its body.
/// Returns either a stored response to send or the verified mutation.
fn member_mutation(
    app: &App,
    ctx: &RequestCtx,
    now: UnixTime,
) -> Result<Result<Mutation, Response>, ApiError> {
    let core = app.core();
    let verified = match ctx.authenticate_mutation(&core.store, now, require_admin)? {
        Mutating::Stored(response) => return Ok(Err(from_stored(response))),
        Mutating::Fresh(verified) => verified,
    };
    let request: OperationRequest = parse_body(ctx)?;
    if request.node != app.node_did {
        return Err(ApiError::forbidden("request names another node"));
    }
    Ok(Ok(
        Mutation::from_verified(&verified, now).with_operation_id(request.operation_id)
    ))
}

fn state_response(member: &Member) -> stratum_store::StoredResponse {
    stored_json(
        StatusCode::OK,
        &StateResponse {
            did: member.did(),
            state: member.state(),
        },
    )
}

/// `POST /api/v1/members/{pk}/cancel` (E2.6): `reserved` → `cancelled`.
pub(super) fn cancel(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let did = member_in_path(ctx, "/cancel")?;
    let mutation = match member_mutation(app, ctx, now)? {
        Ok(mutation) => mutation,
        Err(stored) => return Ok(stored),
    };
    let _writer = app.pods.as_ref().map(|pods| pods.writer.blocking_lock());
    let mut core = app.core();
    let grace = core.runtime.running.config().removal_grace();
    let outcome = core
        .store
        .cancel_member(&mutation, did, grace, state_response)
        .map_err(member_error)?;
    if matches!(outcome, Outcome::Fresh { .. }) {
        app.revoke_sessions(did);
    }
    Ok(from_stored(outcome.into_response()))
}

/// `POST /api/v1/members/{pk}/repair` (E2.25): runs provisioning again.
///
/// Only a `reserved`, `provisioned` or `active` member is repaired; any
/// other is 409 `conflict` with no pod call (E3a.19). A repaired member's
/// pod is measured at once (E3a.21).
///
/// The pod admin route writes a root ACL only when it is missing, so a
/// repair restores a deleted ACL and leaves an existing one alone. A
/// `reserved` member becomes `provisioned`. A failed pod call records the
/// last error and answers 503 `pod_unavailable`; nothing is audited or
/// stored, so the request can be retried. The member is read again once
/// the writer lock is held, so a cancel that committed while this repair
/// waited is refused with no pod call. Under the same lock, and before the
/// pod call, the store's read-only lookup of the operation ID answers a
/// resend with its stored response and refuses a reuse bound to another
/// member, action, generation or body with 409, so neither reaches the
/// pod server (review R05).
pub(super) fn repair(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let did = member_in_path(ctx, "/repair")?;
    let mutation = match member_mutation(app, ctx, now)? {
        Ok(mutation) => mutation,
        Err(stored) => return Ok(stored),
    };
    let Some(pods) = app.pods.as_ref() else {
        return Err(ApiError::pod_unavailable("this node runs without pods"));
    };
    let origin = app
        .canonical_origin()
        .ok_or_else(|| ApiError::pod_unavailable("the node has no canonical origin yet"))?;
    let read_member = || {
        let current = app
            .core()
            .store
            .member(did)
            .map_err(|e| ApiError::internal(&e))?
            .ok_or_else(ApiError::not_found)?;
        // E3a.19: repair acts only on a member it may provision; a
        // cancelled, suspended or removed member is refused here, before
        // any call to the pod server.
        if !current.state().may_provision() {
            return Err(member_error(MemberError::InvalidTransition {
                from: current.state(),
            }));
        }
        Ok(current)
    };
    // Refuse early without waiting for the lock, then read again under it:
    // a cancel queued ahead of this repair may have committed meanwhile.
    read_member()?;
    let _writer = pods.writer.blocking_lock();
    if let Some(stored) = app
        .core()
        .store
        .member_operation_response(&mutation, did, stratum_store::action::MEMBER_REPAIRED)
        .map_err(member_error)?
    {
        return Ok(from_stored(stored));
    }
    let current = read_member()?;
    if let Err(err) = pods.client.provision(&did, &pod_url(&origin, &did)) {
        tracing::warn!(member = %did, error = %err, "repair: provisioning failed");
        crate::server::note_store_error(
            "record_provision_failure",
            app.core()
                .store
                .record_provision_failure(did, &err.to_string()),
        );
        return Err(ApiError::pod_unavailable(format!(
            "provisioning failed: {err}"
        )));
    }
    let outcome = {
        let mut core = app.core();
        let outcome = core
            .store
            .repair_member(&mutation, did, state_response)
            .map_err(member_error)?;
        if let Outcome::Fresh { value, .. } = &outcome {
            tracing::info!(member = %did, state = %value.state(), "member repaired");
            if current.state() == MemberState::Reserved {
                app.directory_changed();
            }
        }
        outcome
    };
    pods.measurer.request(did);
    Ok(from_stored(outcome.into_response()))
}
