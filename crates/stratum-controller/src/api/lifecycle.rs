//! Administrator routes of the Step 3a member lifecycle (E3a.1, E3a.2,
//! E3a.7, E3a.16, E3a.17, E3a.25), on the loopback API:
//!
//! | Route | Does |
//! |---|---|
//! | `POST /api/v1/members/{pk}/suspend` | `provisioned` or `active` → `suspended` |
//! | `POST /api/v1/members/{pk}/resume` | `suspended` → the state it remembered |
//! | `POST /api/v1/members/{pk}/archive` | archives a suspended member whose suspension is enforced |
//! | `POST /api/v1/members/{pk}/remove` | `suspended` → `removed` |
//! | `GET /api/v1/members/{pk}` | one member as it is now; never stored |
//!
//! Every `POST` follows the Step 1 order: signature, administrator, stored
//! response by event ID, body and `node`, then the store, which binds the
//! operation ID to the action, the member, the member's generation and the
//! request body, answers a resend with the stored response and refuses any
//! other reuse with 409. These routes need a node with pods (503
//! `pod_unavailable` otherwise): a member cannot exist without one.
//!
//! Suspend, resume and remove change what the gate sees. Each takes the
//! directory lock before its store transaction and publishes the next
//! revision after the commit while still holding it (see
//! [`crate::directory`]), so `suspend` can name in its stored response the
//! revision that first lists the suspension.
//!
//! None of them asks the signer while it holds `Core` or the directory
//! lock: a signer call can take 10 s, once per key the member holds, and
//! held under `Core` it stalled `/readyz` and every other member's
//! request. Each commits, publishes and releases, and only then settles
//! the member's keys with the signer
//! ([`crate::keysync::sync_owner_released`]). `remove` does so holding
//! the writer lock, and nothing else, since it destroys keys.

use axum::http::StatusCode;
use axum::response::Response;
use serde::Serialize;
use stratum_node_core::{
    ArchiveResponse, Enforcement, MemberActionRequest, MemberState, MemberView, RemoveRequest,
    RemoveResponse, ResumeResponse, SuspendResponse, UnixTime,
};
use stratum_store::{action, ArchivePolicy, Member, Mutation, NewArchive, Outcome, Removal};

use super::admin::{discard, BackupRunning, ResumeWrites};
use super::context::{require_admin, Mutating, RequestCtx};
use super::error::{from_stored, json, stored_json, ApiError};
use super::members::{member_error, member_in_path};
use super::parse_body;
use crate::directory::SuspensionId;
use crate::keysync::PendingKeys;
use crate::server::{App, Pods};
use crate::work::wake::WakeCause;

/// The value of `other_members_grants` in a removal's answer: the node
/// cannot read ACLs, so grants other members gave the key stay as they are
/// (E3a.17).
pub(crate) const OTHER_GRANTS_UNTOUCHED: &str = "untouched";

/// The answer to `remove`: the wire [`RemoveResponse`] plus the key and the
/// fact a client prints about other members' grants.
#[derive(Debug, Serialize)]
struct RemoveAnswer {
    did: stratum_node_core::DidNostr,
    #[serde(flatten)]
    response: RemoveResponse,
    other_members_grants: &'static str,
}

/// The node's pods, or 503 for a node without them.
pub(super) fn require_pods(app: &App) -> Result<&Pods, ApiError> {
    app.pods
        .as_ref()
        .ok_or_else(|| ApiError::pod_unavailable("this node runs without pods"))
}

/// Authenticates a lifecycle `POST` and parses its body as `T`, whose
/// `node` and `operation_id` the caller reads. `Err(Ok(response))` is a
/// stored response to send as it is.
fn authenticated<T: serde::de::DeserializeOwned>(
    store: &stratum_store::Store,
    ctx: &RequestCtx,
    now: UnixTime,
) -> Result<Result<(stratum_node_core::VerifiedRequest, T), Response>, ApiError> {
    let verified = match ctx.authenticate_mutation(store, now, require_admin)? {
        Mutating::Stored(response) => return Ok(Err(from_stored(response))),
        Mutating::Fresh(verified) => verified,
    };
    let request: T = parse_body(ctx)?;
    Ok(Ok((verified, request)))
}

/// Refuses (403 `forbidden`) a signed body addressed to another node: the
/// same administrator may be bound on several nodes, and a request captured
/// on one must not act on another.
pub(super) fn check_node(app: &App, node: &stratum_node_core::DidNostr) -> Result<(), ApiError> {
    if *node == app.node_did {
        Ok(())
    } else {
        Err(ApiError::forbidden("request names another node"))
    }
}

/// `POST /api/v1/members/{pk}/suspend` (E3a.1): `provisioned` or `active`
/// → `suspended`, the suspension number raised, audited and published in
/// the same step. The stored answer is what was true then; `GET` is
/// current.
pub(super) fn suspend(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let did = member_in_path(ctx, "/suspend")?;
    let pods = require_pods(app)?;
    let mut core = app.core();
    let (verified, request) = match authenticated::<MemberActionRequest>(&core.store, ctx, now)? {
        Ok(parts) => parts,
        Err(stored) => return Ok(stored),
    };
    check_node(app, &request.node)?;
    let mutation = Mutation::from_verified(&verified, now).with_operation_id(request.operation_id);
    let reservation = pods.directory.reserve();
    let rev = reservation.next_rev();
    // On a node with work the parts cannot all be done yet: no runner list
    // has been taken for this suspension, so `work` is `stopping`.
    let enforcement = if app.runner().is_some() {
        Enforcement::Enforcing
    } else {
        pods.directory
            .enforcement_of_new(rev, app.clock.monotonic())
    };
    let outcome = core
        .store
        .suspend_member(&mutation, did, |member| {
            stored_json(
                StatusCode::OK,
                &SuspendResponse {
                    state: member.state(),
                    enforcement,
                    directory_rev: rev,
                    suspension: member.suspension(),
                },
            )
        })
        .map_err(member_error)?;
    if let Outcome::Fresh { value, .. } = &outcome {
        let published = reservation.publish_suspension(SuspensionId {
            did,
            generation: value.generation(),
            suspension: value.suspension(),
        });
        tracing::info!(member = %did, suspension = value.suspension(), rev = published, "member suspended");
        let cause = WakeCause::Suspension {
            owner: did,
            suspension: value.suspension(),
        };
        // Committed and published: release `Core` before the signer is
        // asked. The suspension's `keys` part stays `disabling` until the
        // signer's confirmation is recorded, so `enforced` still waits for
        // the keys.
        drop(core);
        app.revoke_sessions(did);
        app.work().wake(&cause);
        crate::keysync::sync_owner_released(app, did, value.generation(), PendingKeys::Defer);
    }
    Ok(from_stored(outcome.into_response()))
}

/// `POST /api/v1/members/{pk}/resume` (E3a.7): `suspended` → the state it
/// remembered; the suspension's enforcement record and any archive claim
/// end with it.
pub(super) fn resume(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let did = member_in_path(ctx, "/resume")?;
    let pods = require_pods(app)?;
    // The owner lock first (lock order): queued enforcement work for this
    // member holds it while it acts, so a resume cannot land between its
    // cause check and its stop.
    let owner = app.owners().blocking_lock(did);
    let mut core = app.core();
    let (verified, request) = match authenticated::<MemberActionRequest>(&core.store, ctx, now)? {
        Ok(parts) => parts,
        Err(stored) => return Ok(stored),
    };
    check_node(app, &request.node)?;
    let mutation = Mutation::from_verified(&verified, now).with_operation_id(request.operation_id);
    let reservation = pods.directory.reserve();
    let outcome = core
        .store
        .resume_member(&mutation, did, |member| {
            stored_json(
                StatusCode::OK,
                &ResumeResponse {
                    state: member.state(),
                },
            )
        })
        .map_err(member_error)?;
    if let Outcome::Fresh { value, .. } = &outcome {
        // The revision published here lists the member as resumed and none
        // of its application keys: a resumption raises each key's revision,
        // and the directory lists a key only once the signer's
        // confirmation at that revision is recorded. The signer is asked
        // after `Core`, the directory lock and the owner's lock are
        // released, and the revision that first lists a key is announced
        // when its confirmation is recorded.
        let published = reservation.publish_ended(did);
        tracing::info!(member = %did, state = %value.state(), rev = published, "member resumed");
        let cause = WakeCause::Suspension {
            owner: did,
            suspension: value.suspension(),
        };
        drop(core);
        drop(owner);
        app.work().wake(&cause);
        crate::keysync::sync_owner_released(app, did, value.generation(), PendingKeys::Defer);
    }
    Ok(from_stored(outcome.into_response()))
}

/// `POST /api/v1/members/{pk}/remove` (E3a.17): `suspended` → `removed`.
/// With `require_archive` (the default) an archive taken in the current
/// suspension must be recorded, or the answer is 409 `archive_required`;
/// without it the waiver is stored and audited. The slot is freed, the
/// key's unredeemed invitations revoked and `purge_not_before` fixed from
/// the grace configured now. The pod data stays until `stratumd purge`.
pub(super) fn remove(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let did = member_in_path(ctx, "/remove")?;
    let pods = require_pods(app)?;
    let mut core = app.core();
    let (verified, request) = match authenticated::<RemoveRequest>(&core.store, ctx, now)? {
        Ok(parts) => parts,
        Err(stored) => return Ok(stored),
    };
    check_node(app, &request.node)?;
    let mutation = Mutation::from_verified(&verified, now).with_operation_id(request.operation_id);
    let removal = Removal {
        archive: if request.require_archive {
            ArchivePolicy::Required
        } else {
            ArchivePolicy::Waived
        },
        grace: core.runtime.running.config().removal_grace(),
    };
    let reservation = pods.directory.reserve();
    let outcome = core
        .store
        .remove_member(&mutation, did, &removal, |member| {
            remove_answer(member).map_or_else(
                || ApiError::internal(&"removed member without a removal record").stored(),
                |answer| stored_json(StatusCode::OK, &answer),
            )
        })
        .map_err(member_error)?;
    if let Outcome::Fresh { value, .. } = &outcome {
        let published = reservation.publish_ended(did);
        let generation = value.generation();
        let suspension = value.suspension();
        let op_id = mutation.operation_id().map(|id| id.as_str().to_owned());
        tracing::info!(member = %did, rev = published, "member removed");
        // Committed and published: release `Core` before the signer is
        // asked, and wake the enforcement worker first, so neither waits
        // for the signer.
        drop(core);
        app.revoke_sessions(did);
        app.work().wake(&WakeCause::Suspension {
            owner: did,
            suspension,
        });
        // Keys are destroyed only under the writer lock (contract "Restore").
        // Try it without blocking removal behind a 90 s backup drain; if busy,
        // the key sync worker finishes the destroy once the writer lock frees.
        // `Core` is taken only to record each of the signer's answers.
        if let Ok(writer) = pods.writer.try_lock() {
            crate::keysync::sync_owner_released(
                app,
                did,
                generation,
                PendingKeys::Destroy {
                    _writer: &writer,
                    operation_id: op_id.as_deref(),
                    now,
                },
            );
        } else {
            app.signer.request_sync();
        }
    }
    Ok(from_stored(outcome.into_response()))
}

fn remove_answer(member: &Member) -> Option<RemoveAnswer> {
    Some(RemoveAnswer {
        did: member.did(),
        response: RemoveResponse {
            state: member.state(),
            purge_not_before: member.purge_not_before()?,
            archive: member.removal()?.to_wire(),
        },
        other_members_grants: OTHER_GRANTS_UNTOUCHED,
    })
}

/// `GET /api/v1/members/{pk}` (E3a.25): one member as it is now. It takes
/// no operation ID, is never stored, and reports the current enforcement
/// of a `suspended` member's current suspension.
///
/// The view, enforcement included, is built while the core lock is held,
/// so a resume or a new suspension (each holds that lock until its
/// revision is published) cannot fall between reading the member and
/// judging its suspension (review R17).
pub(super) fn show(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let did = member_in_path(ctx, "")?;
    let core = app.core();
    ctx.authenticate_admin(&core.store, now)?;
    let member = core
        .store
        .member(did)
        .map_err(|e| ApiError::internal(&e))?
        .ok_or_else(ApiError::not_found)?;
    let view = member_view(app, &core.store, &member).map_err(|e| ApiError::internal(&e))?;
    drop(core);
    Ok(json(StatusCode::OK, &view))
}

/// The gate's enforcement of `member`'s suspension (Step 3a's condition);
/// `None` unless it is `suspended`. A node without pods has no gate to
/// admit anyone, so a suspension there is enforced.
pub(super) fn enforcement_of(app: &App, member: &Member) -> Option<Enforcement> {
    if member.state() != MemberState::Suspended {
        return None;
    }
    Some(app.pods.as_ref().map_or(Enforcement::Enforced, |pods| {
        pods.directory.enforcement(
            SuspensionId {
                did: member.did(),
                generation: member.generation(),
                suspension: member.suspension(),
            },
            app.clock.monotonic(),
        )
    }))
}

/// One member as it is now. On a node with work, a suspended member's
/// `authorisation`, `keys` and `work` parts are filled and `enforcement`
/// is their conjunction (contract: "`enforced` is their conjunction"), so
/// `member suspend --wait` waits for every part. Without work the parts
/// are `null` and `enforcement` is Step 3a's. `workspace` is the member's
/// slot in its current generation, or else the most recently changed slot
/// that still names the key (one that waits for a wipe, or a quarantined
/// one whose marker names it); `null` when no slot names the key.
fn member_view(
    app: &App,
    store: &stratum_store::Store,
    member: &Member,
) -> Result<MemberView, stratum_store::DatabaseError> {
    let measurement = member.measurement();
    let parts = crate::work::parts::member_parts(app, store, member)?;
    let enforcement = match &parts {
        Some(parts) => Some(crate::work::parts::conjunction(*parts)),
        None => enforcement_of(app, member),
    };
    let slot = match store.workspace_slot_of(member.did(), member.generation())? {
        Some(row) => Some(row),
        None => store
            .workspace_slots_naming(member.did())?
            .into_iter()
            .find(|row| row.state() != stratum_store::SlotState::Free),
    };
    let workspace = slot.and_then(|row| match crate::convert::workspace_view(&row) {
        Ok(view) => Some(view),
        Err(err) => {
            tracing::error!(error = %err, "a workspace slot's state has no wire form");
            None
        }
    });
    Ok(MemberView {
        did: member.did(),
        state: member.state(),
        generation: member.generation(),
        suspension: member.suspension(),
        reserved_at: member.reserved_at(),
        provisioned_at: member.provisioned_at(),
        activated_at: member.activated_at(),
        suspended_at: member.suspended_at(),
        cancelled_at: member.cancelled_at(),
        removed_at: member.removed_at(),
        enforcement,
        authorisation: parts.map(|p| p.authorisation),
        keys: parts.map(|p| p.keys),
        work: parts.map(|p| p.work),
        workspace,
        over_quota: member.over_quota(),
        pod_bytes: measurement.map(|m| m.pod_bytes()),
        measured_at: measurement.map(|m| m.measured_at()),
        measurement_ms: measurement
            .map(|m| u64::try_from(m.duration().as_millis()).unwrap_or(u64::MAX)),
        purge_not_before: member.purge_not_before(),
        archive: member.archive().map(|claim| claim.reference()).or_else(|| {
            match member.removal() {
                Some(stratum_store::RemovalBasis::Archive(reference)) => Some(reference),
                _ => None,
            }
        }),
    })
}

/// `POST /api/v1/members/{pk}/archive` (E3a.16): the administrator's
/// encrypted archive of a suspended member's pod data.
///
/// Order: signature, administrator, stored response by event ID, body and
/// `node`; then the store's read-only lookup of the operation, so a resend
/// is answered before any work is repeated or any precondition tested
/// again. Then: the member must be `suspended` and its suspension
/// `enforced` (409 `conflict` otherwise), no replaced gate's lease may
/// still be running, counting from the controller's start and from the
/// last answer sent to any replaced gate (409 `conflict`, saying how long
/// to wait; see [`crate::directory`]), a backup recipient must be
/// configured (409 `backup_refused`), and no backup or other archive may
/// run (409 `conflict`). The archive then takes the writer lock, pauses pod
/// writes, waits for the gate that was paused to report itself drained and
/// untainted (503 `gate_unavailable` otherwise), reads only this member's
/// pod data, hashes and signs it, checks just before publishing that the
/// gate is still drained and that no replaced gate's lease has come into
/// play (503 `gate_unavailable` otherwise), resumes writes, and records
/// the archive against the generation and suspension number read before
/// the pause. If the store answers with a stored response, or refuses
/// because the member was resumed or removed meanwhile, the archive
/// directory just written is removed.
pub(super) fn archive(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let did = member_in_path(ctx, "/archive")?;
    let pods = require_pods(app)?;
    let core = app.core();
    let (verified, request) = match authenticated::<MemberActionRequest>(&core.store, ctx, now)? {
        Ok(parts) => parts,
        Err(stored) => return Ok(stored),
    };
    check_node(app, &request.node)?;
    let mutation = Mutation::from_verified(&verified, now).with_operation_id(request.operation_id);
    if let Some(stored) = core
        .store
        .member_operation_response(&mutation, did, action::MEMBER_ARCHIVED)
        .map_err(member_error)?
    {
        return Ok(from_stored(stored));
    }
    let member = core
        .store
        .member(did)
        .map_err(|e| ApiError::internal(&e))?
        .ok_or_else(ApiError::not_found)?;
    if member.state() != MemberState::Suspended {
        return Err(member_error(
            stratum_store::MemberError::InvalidTransition {
                from: member.state(),
            },
        ));
    }
    // Archive waits for authorisation only (Step 3a's gate condition and,
    // on a node with work, the proxy's), never for `keys` or `work`.
    if crate::work::parts::member_authorisation(app, &member) != Some(Enforcement::Enforced) {
        return Err(ApiError::conflict(
            "the member's suspension is not enforced yet",
        ));
    }
    if let Some(wait) = pods.directory.archive_hold(app.clock.monotonic()) {
        return Err(ApiError::conflict(replaced_gate_hold(wait)));
    }
    let config = core.runtime.running.config();
    if config.age_recipients().is_empty() {
        return Err(ApiError::backup_refused());
    }
    let recipients = config
        .age_recipients()
        .iter()
        .map(|r| r.parse::<stratum_signer::PqRecipient>())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| ApiError::internal(&e))?;
    let backup_dir = config.backup_dir().to_path_buf();
    drop(core);

    let _running = BackupRunning::claim(&pods.backup_running)
        .ok_or_else(|| ApiError::conflict("a backup or an archive is already running"))?;
    let _writer = pods.writer.blocking_lock();
    let before = pods.directory.last_accepted_report();
    let paused_rev = pods.directory.pause();
    let resume = ResumeWrites(&pods.directory);
    tracing::info!(member = %did, rev = paused_rev, "archive: pod writes paused; waiting for the gate");
    let drained = tokio::runtime::Handle::current().block_on(pods.directory.wait_drained(
        paused_rev,
        before,
        pods.drain_timeout,
        app.shutdown.subscribe(),
    ));
    let drained_gate = match drained {
        Ok(gate) => gate,
        Err(err) => {
            tracing::warn!(error = %err, "archive refused: the gate did not quiesce");
            return Err(ApiError::gate_unavailable(err.to_string()));
        }
    };
    let still_quiet = || {
        if let Some(wait) = pods.directory.archive_hold(app.clock.monotonic()) {
            return Err(replaced_gate_hold(wait));
        }
        pods.directory
            .still_drained(&drained_gate, paused_rev)
            .map_err(|err| err.to_string())
    };
    let job = crate::archive::ArchiveJob {
        signer: &app.signer,
        pod_data_dir: &pods.pod_data_dir,
        member: did,
        generation: member.generation(),
        suspension: member.suspension(),
        still_quiet: &still_quiet,
    };
    let created = match crate::archive::create(&job, &backup_dir, &recipients, now) {
        Ok(created) => created,
        Err(crate::archive::ArchiveError::GateUnavailable(reason)) => {
            tracing::warn!(reason = %reason, "archive refused: the gate did not stay quiet");
            return Err(ApiError::gate_unavailable(reason));
        }
        Err(err) => return Err(ApiError::internal(&err)),
    };
    drop(resume);
    record_archive(app, &mutation, did, &member, &created)
}

/// Why an archive must wait, `wait` being what is left of a replaced
/// gate's possible lease (review R03).
fn replaced_gate_hold(wait: std::time::Duration) -> String {
    let secs = wait
        .as_secs()
        .saturating_add(u64::from(wait.subsec_nanos() > 0));
    format!(
        "a replaced gate may still hold a lease; \
         archive is refused until it has run out: retry in {secs} s"
    )
}

/// Records a finished archive, or removes it if the store answers with a
/// stored response or a refusal.
fn record_archive(
    app: &App,
    mutation: &Mutation,
    did: stratum_node_core::DidNostr,
    member: &Member,
    created: &crate::archive::CreatedArchive,
) -> Result<Response, ApiError> {
    let reference = created.manifest.id();
    let body = ArchiveResponse {
        directory: created.path.display().to_string(),
        entries: created.facts.entries,
        bytes: created.facts.bytes,
        manifest: reference,
    };
    let new = NewArchive {
        reference,
        generation: member.generation(),
        suspension: member.suspension(),
    };
    let recorded = app
        .core()
        .store
        .record_archive(mutation, did, &new, |_| stored_json(StatusCode::OK, &body));
    match recorded {
        Ok(Outcome::Fresh { response, .. }) => {
            tracing::info!(member = %did, archive = %reference, "member archived");
            Ok(from_stored(response))
        }
        Ok(other) => {
            discard(&created.path);
            Ok(from_stored(other.into_response()))
        }
        Err(err) => {
            discard(&created.path);
            Err(member_error(err))
        }
    }
}
