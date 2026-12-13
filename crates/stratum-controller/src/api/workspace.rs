//! Administrator workspace slot routes on the loopback API (Step 3b-3):
//!
//! | Route | Does |
//! |---|---|
//! | `GET /api/v1/workspace/slots` | every slot: state, owner, sizes, quarantine and the runner's last report |
//! | `POST /api/v1/members/{pk}/wipe-workspace` | wipes the member's slot that waits for a wipe, or a quarantined slot that names the member |
//! | `POST /api/v1/members/{pk}/release-workspace` | releases the slot of a removed or cancelled member before the grace ends, then wipes it: `reserved` or `assigned` → `wipe_pending` → `free`; pod data is not touched |
//! | `POST /api/v1/workspace/slots/{slot}/wipe` | wipes a quarantined slot, whoever its marker names |
//! | `POST /api/v1/workspace/slots/{slot}/reinstate` | returns a quarantined slot whose marker and filesystem match to `assigned` |
//!
//! The bodies are `stratum_node_core`'s `SlotListResponse`,
//! `WipeWorkspaceRequest`, `ReleaseWorkspaceRequest`,
//! `WipeWorkspaceResponse` (the answer to a release too),
//! `ReinstateSlotRequest` and `ReinstateSlotResponse`.
//!
//! [`router`] is merged into the loopback router in `api/mod.rs`, ahead of
//! its fallback and inside the loopback request policy, so every handler
//! here gets the policy, the security headers and the shared 404. Every
//! route authenticates the bound administrator; every `POST` follows the
//! Step 1 order (signature, administrator, stored response by event ID,
//! body and `node`: 403 `forbidden` when the signed body is addressed to
//! another node, before anything is read or stored), and the store binds
//! the operation ID to the slot.
//!
//! # A wipe
//!
//! Intent first, and **no controller lock across the runner call**, which
//! can take 30 minutes:
//!
//! 1. Under the owner's lock (when the row has an owner) and the slot
//!    lock: the store records the wipe begun (`wipe_begun_at`, so the slot
//!    is never reserved, mounted or treated as empty again until a wipe
//!    finishes) and the slot joins `App::wiping`. A finished operation
//!    sent again gets its stored answer here and nothing is wiped. Both
//!    locks are released.
//! 2. The runner wipes: expecting the row's owner and generation for a
//!    slot that waits for a wipe, or any marker for a quarantined slot.
//!    The runner itself refuses a marker it was not told to expect, a
//!    slot in use and a slot that is not mounted.
//! 3. Both locks again: the answer is applied, and the slot leaves
//!    `App::wiping` (through a drop guard, on every path).
//!
//! | Runner | Store | Administrator |
//! |---|---|---|
//! | wiped | `→ free`, the answer stored | 200 |
//! | `workspace_in_use` | unchanged | 409 `workspace_in_use` |
//! | `workspace_mismatch` | quarantined, owner cleared; the reason names whom the runner's marker names, or, when it shows none it can read, whom the row named; the record carries the wipe's operation | 409 `workspace_mismatch` |
//! | `workspace_wipe_incomplete` | unchanged | 409 `workspace_wipe_incomplete`, `error.errors` naming the entry |
//! | anything else, or no answer | unchanged | 503 `runner_unavailable`: the wipe may still be running; the same request sent again attaches to it |
//!
//! The names of a tenant's files reach the administrator in `error.errors`
//! and nowhere else: they are neither logged nor audited.

use std::sync::{Arc, PoisonError};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Extension, Router};
use serde::Serialize;
use stratum_node_core::{
    release_reason_is_valid, DidNostr, ErrorCode, MarkerView, QuarantineView, ReinstateSlotRequest,
    ReinstateSlotResponse, ReleaseWorkspaceRequest, SlotEntry, SlotListResponse, SlotRunnerView,
    UnixTime, WipeBlockedEntry, WipeWorkspaceRequest, WipeWorkspaceResponse,
};
use stratum_store::{
    MarkerIdentity, Mutation, OwnerRecord, Quarantine, QuarantineSlot, Released, SlotError,
    SlotState, StoredResponse, WipeFrom, WipeStart, WorkspaceSlot,
};
use stratum_work_wire::runner::{
    codes, is_slot_name, BlockedEntry, ClientError, RunnerClient, SlotMarker, WipeRequest,
    WIPE_TIMEOUT,
};

use super::context::{require_admin, Mutating, RequestCtx};
use super::error::{from_stored, json, json_bytes, stored_json, ApiError};
use super::installations::{serve, Answer, Refusal};
use super::lifecycle::check_node;
use super::members::member_in_path;
use super::parse_body;
use crate::convert::{ToWire, Unmapped};
use crate::server::App;
use crate::work::slots::{self, SlotSnapshot};
use crate::work::wake::WakeCause;

/// What the runner view says of a slot the runner does not list.
const NOT_LISTED: &str = "not_listed";

// ---------------------------------------------------------------- refusals

fn slot_error(err: SlotError) -> Refusal {
    Refusal::from(match err {
        SlotError::NotBound => ApiError::forbidden("no administrator is bound"),
        SlotError::NotAdministrator => ApiError::forbidden("signer is not the administrator"),
        SlotError::InvalidSlot | SlotError::UnknownSlot => ApiError::not_found(),
        SlotError::InvalidTransition { from } => ApiError::conflict(match from {
            SlotState::Free => "slot is free: there is nothing to do",
            SlotState::Reserved => "slot is reserved",
            SlotState::Assigned => "slot is assigned",
            SlotState::WipePending => {
                "slot waits for its owner's wipe: use the member's wipe-workspace"
            }
            SlotState::Quarantined => {
                "slot is quarantined: it is wiped only with quarantined set to true, \
                 and reinstated only while no wipe has begun"
            }
            _ => "the slot's state does not allow this",
        }),
        SlotError::OwnerMismatch => ApiError::conflict("the slot does not name this member"),
        SlotError::MemberNotDeparted => ApiError::conflict(
            "only a removed or cancelled member's workspace can be released; \
             suspend and remove the member first",
        ),
        SlotError::InvalidReason => {
            ApiError::bad_request("reason must be one to 200 characters with no control or invisible formatting character")
        }
        SlotError::OperationConflict(_) => {
            ApiError::conflict(
                "operation id was already used for a different request, by another member, \
                 or in an earlier membership",
            )
        }
        other => ApiError::internal(&other),
    })
}

fn mismatch(message: &'static str) -> Refusal {
    Refusal::from(ApiError::coded(ErrorCode::WORKSPACE_MISMATCH, message))
}

/// The 409 `workspace_wipe_incomplete` answer, its `error.errors` the
/// entries the wipe stopped at, each a `WipeBlockedEntry`.
fn wipe_incomplete(blocked: &[BlockedEntry]) -> Response {
    #[derive(Serialize)]
    struct Envelope<'a> {
        error: Inner<'a>,
    }
    #[derive(Serialize)]
    struct Inner<'a> {
        code: &'a str,
        message: &'a str,
        errors: Vec<WipeBlockedEntry>,
    }
    let code = ErrorCode::WORKSPACE_WIPE_INCOMPLETE;
    let body = serde_json::to_vec(&Envelope {
        error: Inner {
            code: code.as_str(),
            message: "the wipe stopped at an entry it could not remove; \
                      the slot keeps its state and its marker",
            errors: blocked
                .iter()
                .map(|entry| WipeBlockedEntry {
                    path: entry.path.clone(),
                    reason: entry.reason.clone(),
                })
                .collect(),
        },
    })
    .unwrap_or_default();
    let status = StatusCode::from_u16(code.status()).unwrap_or(StatusCode::CONFLICT);
    json_bytes(status, body)
}

// ------------------------------------------------------------ who may call

/// Authenticates an administrator `POST`, parses its body and refuses one
/// addressed to another node (403 `forbidden`, before anything is read or
/// stored). `addressed` reads the body's node and operation ID.
/// `Err(Ok(stored))` is a stored response to send as it is.
fn admin_post<T: serde::de::DeserializeOwned>(
    app: &App,
    ctx: &RequestCtx,
    now: UnixTime,
    addressed: impl FnOnce(&T) -> (DidNostr, stratum_node_core::OperationId),
) -> Result<Result<(Mutation, T), StoredResponse>, Refusal> {
    let core = app.core();
    let verified = match ctx.authenticate_mutation(&core.store, now, require_admin)? {
        Mutating::Stored(stored) => return Ok(Err(stored)),
        Mutating::Fresh(verified) => verified,
    };
    drop(core);
    let request: T = parse_body(ctx)?;
    let (node, operation_id) = addressed(&request);
    check_node(app, &node)?;
    let mutation = Mutation::from_verified(&verified, now).with_operation_id(operation_id);
    Ok(Ok((mutation, request)))
}

/// The slot in `/api/v1/workspace/slots/<slot><suffix>`: a slot name, or
/// 404.
fn slot_in_path(ctx: &RequestCtx, suffix: &str) -> Result<String, Refusal> {
    let slot = ctx
        .path
        .strip_prefix("/api/v1/workspace/slots/")
        .and_then(|rest| rest.strip_suffix(suffix))
        .filter(|slot| is_slot_name(slot))
        .ok_or_else(ApiError::not_found)?;
    Ok(slot.to_owned())
}

// -------------------------------------------------------------------- list

fn marker_view(marker: MarkerIdentity) -> MarkerView {
    MarkerView {
        owner: marker.owner,
        generation: marker.generation,
    }
}

/// One row joined with the runner's last report of its slot. `runner` is
/// `None` when the runner has not been read since start; a slot the
/// runner does not list shows the problem `not_listed`.
fn entry(row: &WorkspaceSlot, snapshot: Option<&SlotSnapshot>) -> Result<SlotEntry, Unmapped> {
    let runner =
        snapshot.map(
            |snapshot| match snapshot.slots.iter().find(|seen| seen.slot == row.slot()) {
                Some(seen) => SlotRunnerView {
                    marker: seen.marker.map(slots::identity).map(marker_view),
                    wiping: seen.wiping,
                    problem: seen.problem.map(|problem| problem.as_str().to_owned()),
                },
                None => SlotRunnerView {
                    marker: None,
                    wiping: false,
                    problem: Some(NOT_LISTED.to_owned()),
                },
            },
        );
    Ok(SlotEntry {
        slot: row.slot().to_owned(),
        state: row.state().to_wire()?,
        owner: row.owner(),
        generation: row.generation(),
        total_bytes: row.total_bytes(),
        usable_bytes: row.usable_bytes(),
        wipe_begun: row.wipe_begun_at().is_some(),
        quarantine: row.quarantine().map(|quarantine| QuarantineView {
            cause: quarantine.cause.as_str().to_owned(),
            marker: quarantine.marker.map(marker_view),
        }),
        runner,
    })
}

/// `GET /api/v1/workspace/slots`: every slot row with the runner's last
/// report. Never stored; reads the runner's view from memory and asks the
/// runner nothing.
fn list(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let rows = {
        let core = app.core();
        ctx.authenticate_admin(&core.store, now)?;
        core.store.workspace_slots()?
    };
    let snapshot = app.slots().snapshot();
    let slots = rows
        .iter()
        .map(|row| entry(row, snapshot.as_ref()))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json(StatusCode::OK, &SlotListResponse { slots }))
}

// -------------------------------------------------------------------- wipe

/// What a wipe request aims at.
#[derive(Debug, Clone, Copy)]
enum Aim {
    /// The slot that waits for this member's wipe.
    Pending { owner: DidNostr },
    /// A quarantined slot, with the option given; `names` is the member
    /// the request was addressed to, whom the slot must name.
    Quarantined { names: Option<DidNostr> },
}

/// The owner and generation `row` names: the pair it holds, or else the
/// marker its quarantine recorded.
fn named_by(row: &WorkspaceSlot) -> Option<MarkerIdentity> {
    row.owner()
        .zip(row.generation())
        .map(|(owner, generation)| MarkerIdentity { owner, generation })
        .or_else(|| row.quarantine().and_then(|quarantine| quarantine.marker))
}

/// Removes a slot from `App::wiping` when the wipe ends, however it ends.
struct Wiping {
    app: App,
    slot: String,
}

impl Drop for Wiping {
    fn drop(&mut self) {
        self.app
            .wiping()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.slot);
    }
}

/// What step 1 of a wipe came to.
enum Begun {
    /// The wipe is recorded begun; the row as it was then.
    Started { row: WorkspaceSlot, wiping: Wiping },
    /// The operation finished earlier: its stored answer.
    Replayed(StoredResponse),
}

/// The 409 for a release or a wipe that meets a reservation of its slot.
const RESERVING: &str =
    "a reservation of this member's slot is running; send the request again once it has finished";

/// Step 1: under the owner's lock and the slot lock, refuses a slot whose
/// wipe is running here or that does not name the member asked for, then
/// records the wipe begun. The store answers a finished operation before
/// it looks at the slot's state.
fn begin(app: &App, mutation: &Mutation, slot: &str, aim: Aim) -> Result<Begun, Refusal> {
    let first = app
        .core()
        .store
        .workspace_slot(slot)?
        .ok_or_else(ApiError::not_found)?;
    let owner = first.owner();
    let _owner = owner.map(|owner| app.owners().blocking_lock(owner));
    let _slot = app.slot_lock().blocking_lock();
    let mut core = app.core();
    let row = core
        .store
        .workspace_slot(slot)?
        .ok_or_else(ApiError::not_found)?;
    if row.owner() != owner {
        return Err(ApiError::conflict("the slot changed; send the request again").into());
    }
    let startable = matches!(
        (aim, row.state()),
        (Aim::Pending { .. }, SlotState::WipePending)
            | (Aim::Quarantined { .. }, SlotState::Quarantined)
    );
    if startable {
        if let Aim::Quarantined { names: Some(pk) } = aim {
            if named_by(&row).map(|named| named.owner) != Some(pk) {
                return Err(ApiError::conflict("the slot does not name this member").into());
            }
        }
        if app.is_wiping(slot) {
            return Err(ApiError::conflict("a wipe of this slot is already running").into());
        }
        if app.is_reserving(slot) {
            return Err(ApiError::conflict(RESERVING).into());
        }
        if app.runner().is_none() {
            return Err(Refusal::runner_unavailable(
                "this node has no runner; nothing was changed",
            ));
        }
    }
    let from = match aim {
        Aim::Pending { owner } => WipeFrom::WipePending { owner },
        Aim::Quarantined { .. } => WipeFrom::Quarantined,
    };
    match core
        .store
        .begin_wipe(mutation, slot, from)
        .map_err(slot_error)?
    {
        WipeStart::Started(row) => {
            app.wiping()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(slot.to_owned());
            Ok(Begun::Started {
                row,
                wiping: Wiping {
                    app: app.clone(),
                    slot: slot.to_owned(),
                },
            })
        }
        WipeStart::Replayed(stored) => Ok(Begun::Replayed(stored)),
        _ => Err(ApiError::internal(&"unknown wipe start").into()),
    }
}

/// The three steps of a wipe (module documentation). `slot` is a slot
/// name.
fn wipe(app: &App, mutation: &Mutation, slot: &str, aim: Aim) -> Answer {
    let (begun, wiping) = match begin(app, mutation, slot, aim)? {
        Begun::Started { row, wiping } => (row, wiping),
        Begun::Replayed(stored) => return Ok(from_stored(stored)),
    };
    let Some(runner) = app.runner() else {
        return Err(Refusal::runner_unavailable(
            "this node has no runner; the wipe is recorded begun and nothing was removed",
        ));
    };
    let owner = begun.owner();
    let request = match aim {
        Aim::Pending { .. } => WipeRequest {
            expect: begun
                .owner()
                .zip(begun.generation())
                .map(|(owner, generation)| SlotMarker { owner, generation }),
            quarantined: false,
        },
        Aim::Quarantined { .. } => WipeRequest {
            expect: None,
            quarantined: true,
        },
    };
    tracing::info!(slot, "workspace wipe begun");
    // Step 2: no lock is held.
    let answer = RunnerClient::new(runner.socket())
        .with_timeout(WIPE_TIMEOUT)
        .wipe(slot, &request);
    // Step 3. A server that began to stop while the runner worked records
    // nothing more: the store keeps the wipe begun, and the same request
    // after the next start finishes it.
    if *app.shutdown.borrow() {
        return Err(Refusal::runner_unavailable(
            "the node is stopping; send the same request again once it is up",
        ));
    }
    let _owner = owner.map(|owner| app.owners().blocking_lock(owner));
    let _slot = app.slot_lock().blocking_lock();
    let info = slots::refresh(app, runner.blocking());
    let finished = match answer {
        Ok(wiped) => {
            let outcome = app
                .core()
                .store
                .finish_wipe(mutation, slot, wiped.entries_removed, |row| {
                    stored_json(
                        StatusCode::OK,
                        &WipeWorkspaceResponse {
                            slot: row.slot().to_owned(),
                            entries_removed: wiped.entries_removed,
                        },
                    )
                })
                .map_err(slot_error)?;
            tracing::info!(
                slot,
                entries_removed = wiped.entries_removed,
                "workspace slot wiped and free"
            );
            // An installation waiting for a slot gets this one on the
            // slot pass this wake starts.
            app.work().wake(&WakeCause::Jobs);
            Ok(from_stored(outcome.into_response()))
        }
        Err(err) => refused_wipe(app, mutation, slot, &err, info.as_ref()),
    };
    drop(wiping);
    finished
}

/// The answer for a wipe the runner refused or did not answer. Only a
/// `workspace_mismatch` changes the store: the slot is quarantined with
/// its owner cleared, for the cause the runner named. The reason names
/// whom the marker the runner now reports names; when the runner shows no
/// marker it can read, it names whom the row named (its owner, or the
/// identity of the quarantine it already had), so the slot never stops
/// naming the key whose data it may hold. The audit record is the
/// administrator's and carries the wipe's operation ID (E3b.30).
fn refused_wipe(
    app: &App,
    mutation: &Mutation,
    slot: &str,
    err: &ClientError,
    info: Option<&stratum_work_wire::runner::Info>,
) -> Answer {
    match err.code() {
        Some(refusal) if refusal == ErrorCode::WORKSPACE_IN_USE.as_str() => {
            Err(Refusal::from(ApiError::coded(
                ErrorCode::WORKSPACE_IN_USE,
                "a container of the slot's owner, or one mounting the slot, still exists; \
                 nothing was removed",
            )))
        }
        Some(refusal) if refusal == slots::mismatch_code() => {
            let shown = info
                .and_then(|info| info.slots.iter().find(|seen| seen.slot == slot))
                .and_then(|seen| seen.marker);
            let cause = slots::cause_of_field(err.field());
            let now = app.clock.now();
            let mut core = app.core();
            if let Some(row) = core.store.workspace_slot(slot)? {
                let marker = shown.map(slots::identity).or_else(|| named_by(&row));
                core.store
                    .quarantine_slot_by(
                        mutation,
                        &QuarantineSlot {
                            slot: row.slot(),
                            from: row.state(),
                            owner: row.owner().zip(row.generation()),
                            quarantine: Quarantine { cause, marker },
                            owner_record: OwnerRecord::Clear,
                        },
                        now,
                    )
                    .map_err(slot_error)?;
            }
            drop(core);
            tracing::warn!(slot, cause = %cause, "the runner refused the wipe; the slot is quarantined");
            Err(mismatch(
                "the slot's marker or filesystem is not what the wipe expected; \
                 nothing was removed and the slot is quarantined",
            ))
        }
        Some(refusal) if refusal == ErrorCode::WORKSPACE_WIPE_INCOMPLETE.as_str() => {
            tracing::warn!(
                slot,
                blocked = err.blocked().len(),
                "the wipe stopped at an entry it could not remove"
            );
            Ok(wipe_incomplete(err.blocked()))
        }
        other => {
            if other != Some(codes::WIPE_RUNNING) {
                tracing::warn!(slot, error = %err, "the runner did not finish the wipe");
            }
            Err(Refusal::runner_unavailable(
                "the wipe may still be running; send the same request again",
            ))
        }
    }
}

/// Answers a finished wipe sent again without its slot, when the member
/// holds no slot at all: the store binds the operation to the slot, so each
/// row is asked. Nothing can start here, because no row waits for this
/// member's wipe. A member who holds a slot again (a later membership, in
/// any state but `free`) is refused: an operation ID that finished in an
/// earlier membership is not this request's retry. The exact request still
/// gets its stored answer before this is reached.
fn replay_without_slot(
    app: &App,
    mutation: &Mutation,
    pk: DidNostr,
) -> Result<Option<StoredResponse>, Refusal> {
    let _slot = app.slot_lock().blocking_lock();
    let mut core = app.core();
    if core
        .store
        .workspace_slots_naming(pk)?
        .iter()
        .any(|row| row.state() != SlotState::Free)
    {
        return Ok(None);
    }
    let rows = core.store.workspace_slots()?;
    for row in &rows {
        if let Ok(WipeStart::Replayed(stored)) =
            core.store
                .begin_wipe(mutation, row.slot(), WipeFrom::WipePending { owner: pk })
        {
            return Ok(Some(stored));
        }
    }
    Ok(None)
}

/// `POST /api/v1/members/{pk}/wipe-workspace` (E3b.29). Without
/// `quarantined`, wipes the slot that waits for this member's wipe after
/// a purge (`slot` is optional and must name it if given). With `slot`
/// and `quarantined: true`, wipes that quarantined slot, which must name
/// the member as its kept owner or in its quarantine's marker.
fn wipe_member(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let pk = member_in_path(ctx, "/wipe-workspace")?;
    let (mutation, request) = match admin_post::<WipeWorkspaceRequest>(app, ctx, now, |r| {
        (r.node, r.operation_id.clone())
    })? {
        Ok((mutation, request)) => (mutation.within_member(pk), request),
        Err(stored) => return Ok(from_stored(stored)),
    };
    if let Some(slot) = &request.slot {
        if !is_slot_name(slot) {
            return Err(ApiError::bad_request("slot is not a slot name").into());
        }
    }
    if request.quarantined {
        let Some(slot) = request.slot else {
            return Err(ApiError::bad_request("quarantined needs the slot to be named").into());
        };
        return wipe(app, &mutation, &slot, Aim::Quarantined { names: Some(pk) });
    }
    let waiting = app
        .core()
        .store
        .workspace_slots_naming(pk)?
        .into_iter()
        .find(|row| row.state() == SlotState::WipePending && row.owner() == Some(pk));
    match (waiting, request.slot) {
        (Some(row), Some(slot)) if row.slot() != slot => {
            Err(ApiError::conflict("slot is not the member's slot that waits for a wipe").into())
        }
        (Some(row), _) => wipe(app, &mutation, row.slot(), Aim::Pending { owner: pk }),
        (None, Some(slot)) => wipe(app, &mutation, &slot, Aim::Pending { owner: pk }),
        (None, None) => match replay_without_slot(app, &mutation, pk)? {
            Some(stored) => Ok(from_stored(stored)),
            None => Err(ApiError::conflict(
                "the member has no workspace slot that waits for a wipe",
            )
            .into()),
        },
    }
}

/// `POST /api/v1/workspace/slots/{slot}/wipe`: wipes a quarantined slot,
/// whoever its marker names, including no one. The body must say
/// `quarantined: true`; `slot`, if given, must be the slot in the path.
fn wipe_slot(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let slot = slot_in_path(ctx, "/wipe")?;
    let (mutation, request) = match admin_post::<WipeWorkspaceRequest>(app, ctx, now, |r| {
        (r.node, r.operation_id.clone())
    })? {
        Ok(parts) => parts,
        Err(stored) => return Ok(from_stored(stored)),
    };
    if !request.quarantined {
        return Err(ApiError::bad_request(
            "this route wipes a quarantined slot only: quarantined must be true",
        )
        .into());
    }
    if request.slot.as_deref().is_some_and(|named| named != slot) {
        return Err(ApiError::bad_request("slot is not the slot in the path").into());
    }
    wipe(app, &mutation, &slot, Aim::Quarantined { names: None })
}

// ----------------------------------------------------------------- release

/// `POST /api/v1/members/{pk}/release-workspace`: the administrator's
/// release of a `removed` or `cancelled` member's slot before the grace
/// ends. In one store transaction the member's `reserved` or `assigned`
/// slot becomes `wipe_pending` (`workspace.released`), and the ordinary
/// wipe then runs in the same request, with its intent first and the
/// runner's in-use refusal. Pod data, the member row and
/// `purge_not_before` are untouched.
///
/// Nothing is stored under the operation ID by the release itself: the
/// wipe stores its answer, so a crash between the two leaves a
/// `wipe_pending` slot that this request sent again, or the member's
/// `wipe-workspace`, finishes. A finished operation sent again gets the
/// wipe's stored answer.
///
/// Lock order is the wipe's: the owner's lock, then the slot lock, then the
/// store. Both locks are released before the wipe, which takes its own.
fn release_member(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let pk = member_in_path(ctx, "/release-workspace")?;
    let (mutation, request) = match admin_post::<ReleaseWorkspaceRequest>(app, ctx, now, |r| {
        (r.node, r.operation_id.clone())
    })? {
        Ok((mutation, request)) => (mutation.within_member(pk), request),
        Err(stored) => return Ok(from_stored(stored)),
    };
    if request
        .reason
        .as_deref()
        .is_some_and(|reason| !release_reason_is_valid(reason))
    {
        return Err(slot_error(SlotError::InvalidReason));
    }
    // Nothing is changed on a node that cannot then wipe.
    if app.runner().is_none() {
        return Err(Refusal::runner_unavailable(
            "this node has no runner; nothing was changed",
        ));
    }
    let released = {
        let _owner = app.owners().blocking_lock(pk);
        let _slot = app.slot_lock().blocking_lock();
        let mut core = app.core();
        // A reservation of the member's slot is out at the runner: moving
        // the row now would let the runner's marker land on a slot the store
        // no longer calls the member's. Nothing is changed; send it again.
        if core.store.workspace_slots_naming(pk)?.iter().any(|row| {
            row.state() == SlotState::Reserved
                && row.owner() == Some(pk)
                && app.is_reserving(row.slot())
        }) {
            return Err(ApiError::conflict(RESERVING).into());
        }
        core.store
            .release_workspace(&mutation, pk, request.reason.as_deref())
    };
    let rows = match released {
        Ok(Released::Slots(rows)) => rows,
        // A wipe finished under this operation ID for this member's slot:
        // the retry gets what it stored, and nothing was moved.
        Ok(Released::Replayed(stored)) => return Ok(from_stored(stored)),
        Ok(_) => return Err(ApiError::internal(&"unknown release outcome").into()),
        // A finished operation sent again after the member was admitted
        // again still gets its stored answer.
        Err(SlotError::MemberNotDeparted) => {
            return match replay_without_slot(app, &mutation, pk)? {
                Some(stored) => Ok(from_stored(stored)),
                None => Err(slot_error(SlotError::MemberNotDeparted)),
            };
        }
        Err(SlotError::OwnerMismatch) => return Err(ApiError::not_found().into()),
        Err(other) => return Err(slot_error(other)),
    };
    let Some(row) = rows.first() else {
        return match replay_without_slot(app, &mutation, pk)? {
            Some(stored) => Ok(from_stored(stored)),
            None => Err(ApiError::conflict("the member holds no workspace slot to release").into()),
        };
    };
    tracing::info!(slot = row.slot(), "workspace slot released");
    wipe(app, &mutation, row.slot(), Aim::Pending { owner: pk })
}

// --------------------------------------------------------------- reinstate

/// `POST /api/v1/workspace/slots/{slot}/reinstate`: a quarantined slot on
/// which no wipe has begun goes back to `assigned`, for the owner and
/// generation its row kept or its quarantine's marker recorded, when the
/// runner, asked now, reports that same marker on the slot, no problem
/// and no wipe; 409 `workspace_mismatch` otherwise, and when the member
/// no longer holds that generation. Holds the owner's lock and the slot
/// lock over one `info` call (10 s).
fn reinstate(app: &App, ctx: &RequestCtx, now: UnixTime) -> Answer {
    let slot = slot_in_path(ctx, "/reinstate")?;
    let (mutation, _request) = match admin_post::<ReinstateSlotRequest>(app, ctx, now, |r| {
        (r.node, r.operation_id.clone())
    })? {
        Ok(parts) => parts,
        Err(stored) => return Ok(from_stored(stored)),
    };
    let first = app
        .core()
        .store
        .workspace_slot(&slot)?
        .ok_or_else(ApiError::not_found)?;
    let Some(named) = named_by(&first) else {
        return Err(if first.state() == SlotState::Quarantined {
            mismatch("the slot's quarantine names no owner; it can only be wiped")
        } else {
            slot_error(SlotError::InvalidTransition {
                from: first.state(),
            })
        });
    };
    let _owner = app.owners().blocking_lock(named.owner);
    let _slot = app.slot_lock().blocking_lock();
    let row = app
        .core()
        .store
        .workspace_slot(&slot)?
        .ok_or_else(ApiError::not_found)?;
    if named_by(&row) != Some(named) {
        return Err(ApiError::conflict("the slot changed; send the request again").into());
    }
    let respond = |row: &WorkspaceSlot| match row.state().to_wire() {
        Ok(state) => stored_json(
            StatusCode::OK,
            &ReinstateSlotResponse {
                slot: row.slot().to_owned(),
                state,
                owner: named.owner,
                generation: named.generation,
            },
        ),
        Err(err) => ApiError::internal(&err).stored(),
    };
    if row.state() != SlotState::Quarantined || row.wipe_begun_at().is_some() {
        // Only a finished operation sent again can be answered: the store
        // looks that up before it refuses the state.
        let outcome = app
            .core()
            .store
            .reinstate_slot(
                &mutation,
                &slot,
                named,
                row.total_bytes().unwrap_or_default(),
                respond,
            )
            .map_err(slot_error)?;
        return Ok(from_stored(outcome.into_response()));
    }
    if app.is_wiping(&slot) {
        return Err(ApiError::conflict("a wipe of this slot is running").into());
    }
    let Some(runner) = app.runner() else {
        return Err(Refusal::runner_unavailable(
            "this node has no runner; nothing was changed",
        ));
    };
    let Some(info) = slots::refresh(app, runner.blocking()) else {
        return Err(Refusal::runner_unavailable(
            "the runner did not answer; nothing was changed",
        ));
    };
    let Some(seen) = info.slots.iter().find(|seen| seen.slot == slot) else {
        return Err(mismatch("the runner does not list the slot"));
    };
    if seen.wiping || seen.problem.is_some() {
        return Err(mismatch(
            "the runner reports a problem with the slot, or a wipe begun on it",
        ));
    }
    if seen.marker.map(slots::identity) != Some(named) {
        return Err(mismatch(
            "the slot's marker does not name the owner and generation the slot was quarantined with",
        ));
    }
    let outcome = app
        .core()
        .store
        .reinstate_slot(&mutation, &slot, named, seen.total_bytes, respond)
        .map_err(|err| match err {
            SlotError::OwnerMismatch => {
                mismatch("the member no longer holds that generation, or holds another slot in it")
            }
            other => slot_error(other),
        })?;
    if !outcome.is_replayed() {
        tracing::info!(slot, owner = %named.owner, generation = named.generation, "workspace slot reinstated");
        app.work().wake(&WakeCause::Jobs);
    }
    Ok(from_stored(outcome.into_response()))
}

// ------------------------------------------------------------------ router

type Ctx = Extension<Arc<RequestCtx>>;

async fn list_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, list).await
}

async fn wipe_member_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, wipe_member).await
}

async fn release_member_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, release_member).await
}

async fn wipe_slot_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, wipe_slot).await
}

async fn reinstate_route(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    serve(app, ctx, reinstate).await
}

/// The administrator's workspace slot routes, without state, fallback or
/// layers: `api::router` merges them before adding those.
pub(super) fn router() -> Router<App> {
    Router::new()
        .route("/api/v1/workspace/slots", get(list_route))
        .route(
            "/api/v1/members/{pk}/wipe-workspace",
            post(wipe_member_route),
        )
        .route(
            "/api/v1/members/{pk}/release-workspace",
            post(release_member_route),
        )
        .route("/api/v1/workspace/slots/{slot}/wipe", post(wipe_slot_route))
        .route(
            "/api/v1/workspace/slots/{slot}/reinstate",
            post(reinstate_route),
        )
}
