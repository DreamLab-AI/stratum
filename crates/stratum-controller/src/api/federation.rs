//! Administrator federation routes on the loopback API (Step 4a):
//!
//! - `POST /api/v1/federation/peers`
//! - `GET /api/v1/federation/peers`
//! - `POST /api/v1/federation/peers/{peer}/withdraw`
//! - `POST /api/v1/restore/release` (Step 5, 5a): the administrator's
//!   signed release of the restore hold, with an `operation_id`; one
//!   `node.restore_released` audit record, a resend answered from the
//!   stored response, 409 `conflict` when the node is not held
//! - `POST /api/v1/federation/messages`: content of at most 4,096 bytes as
//!   it sits in the rumor, escaped (`federation_content_fits`), so the
//!   receiving signer can open the wrap
//! - `GET /api/v1/federation/messages`: the newest messages each way, at most
//!   [`LIST_ROWS`] rows and [`LIST_BYTES_PER_DIRECTION`] serialized bytes per
//!   direction, so the whole answer stays well under a client's 4 MiB
//!   response limit however full the store is (older rows age out through
//!   the federation worker's prune).

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use axum::{Extension, Router};
use stratum_node_core::{
    federation_content_fits, AddPeerRequest, DidNostr, FederationMessageList, FederationPeerView,
    InboxMessageView, OutboxMessageView, PeerList, PeerState, ReleaseHoldRequest,
    ReleaseHoldResponse, SendFederationMessageRequest, UnixTime, WithdrawPeerRequest,
    DEFAULT_FEDERATION_KIND, FEDERATION_RECEIPT_KIND,
};
use stratum_signer::wire::FederationWrapRequest;
use stratum_store::{
    FederationError, FederationPeer, InboxEntry, Mutation, NewOutboxMessage, NewPeer, OutboxEntry,
    StoredResponse,
};

use super::context::{require_admin, Mutating, RequestCtx};
use super::error::{from_stored, json, stored_json, ApiError};
use super::lifecycle::check_node;
use super::{blocking, parse_body, Ctx};
use crate::server::{App, Core};

pub(super) fn router() -> Router<App> {
    Router::new()
        .route("/api/v1/federation/peers", post(add_peer).get(list_peers))
        .route(
            "/api/v1/federation/peers/{peer}/withdraw",
            post(withdraw_peer),
        )
        .route(
            "/api/v1/federation/messages",
            post(send_message).get(list_messages),
        )
        .route("/api/v1/restore/release", post(release_hold))
}

fn peer_view(p: &FederationPeer) -> FederationPeerView {
    FederationPeerView {
        peer: p.peer,
        relay_url: p.relay_url.clone(),
        directions: p.directions,
        allowed_kinds: p.allowed_kinds.clone(),
        state: p.state,
        updated_at: p.updated_at,
    }
}

fn outbox_view(o: &OutboxEntry) -> OutboxMessageView {
    OutboxMessageView {
        rumor_id: o.rumor_id.clone(),
        peer: o.peer,
        kind: o.kind,
        state: o.state,
        attempts: u32::try_from(o.attempts).unwrap_or(u32::MAX),
        relay_ok: o.relay_ok,
        last_error: o.last_error.clone(),
        created_at: o.created_at,
        updated_at: o.updated_at,
    }
}

fn inbox_view(i: &InboxEntry) -> InboxMessageView {
    InboxMessageView {
        sender: i.sender,
        recipient: i.recipient,
        rumor_id: i.rumor_id.clone(),
        kind: i.kind,
        content: i.content.clone(),
        recipient_member: i.recipient_member,
        created_at: i.created_at,
        received_at: i.received_at,
    }
}

fn fed_error(err: FederationError) -> ApiError {
    match err {
        FederationError::NotBound => ApiError::forbidden("no administrator is bound"),
        FederationError::NotAdministrator => ApiError::forbidden("signer is not the administrator"),
        FederationError::InvalidRelayUrl => ApiError::bad_request("relay_url must use wss://"),
        FederationError::EmptyAllowedKinds => {
            ApiError::bad_request("allowed_kinds must not be empty")
        }
        FederationError::UnknownPeer => ApiError::not_found(),
        FederationError::PeerNotTrusted => {
            ApiError::forbidden("peer is not trusted for outbound delivery of this kind")
        }
        FederationError::AlreadyWithdrawn => ApiError::conflict("peer is already withdrawn"),
        FederationError::RestoreNotHeld => {
            ApiError::conflict("the node is not held after a restore")
        }
        FederationError::RestoreNotVerified => ApiError::conflict(
            "verify-restore has not passed for this restore; run `stratumd verify-restore` on the \
             node's host with the backup it was restored from, then release",
        ),
        FederationError::AuditChain(err) => {
            tracing::error!(error = %err, "restore hold kept: the audit chain does not verify");
            ApiError::conflict(
                "the audit chain does not verify, so the node stays held; run `stratumd \
                 verify-restore` on the node's host",
            )
        }
        FederationError::DuplicateOutbox => ApiError::conflict("rumor is already queued"),
        FederationError::OperationConflict(_) => {
            ApiError::conflict("operation id was used for a different request")
        }
        other => ApiError::internal(&other),
    }
}

fn parse_peer_path(raw: &str) -> Result<DidNostr, ApiError> {
    if let Ok(did) = raw.parse::<DidNostr>() {
        return Ok(did);
    }
    DidNostr::from_hex(raw).map_err(|_| ApiError::not_found())
}

async fn add_peer(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    blocking(app, move |app, now| handle_add_peer(app, &ctx, now)).await
}

fn handle_add_peer(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let mut core = app.core();
    let verified = match ctx.authenticate_mutation(&core.store, now, require_admin)? {
        Mutating::Stored(response) => return Ok(from_stored(response)),
        Mutating::Fresh(verified) => verified,
    };
    let req: AddPeerRequest = parse_body(ctx)?;
    check_node(app, &req.node)?;
    if req.peer == app.node_did {
        return Err(ApiError::bad_request(
            "a node cannot add itself as a federation peer",
        ));
    }
    let allowed_kinds = if req.allowed_kinds.is_empty() {
        vec![DEFAULT_FEDERATION_KIND]
    } else {
        req.allowed_kinds
    };
    let mut mutation = Mutation::new(verified.event_id(), verified.signer(), now)
        .with_operation_id(req.operation_id);
    if let Some(digest) = verified.payload() {
        mutation = mutation.with_request_sha256(digest);
    }
    let outcome = core
        .store
        .upsert_federation_peer(
            &mutation,
            &NewPeer {
                peer: req.peer,
                relay_url: req.relay_url,
                directions: req.directions,
                allowed_kinds,
            },
            |peer| stored_json(StatusCode::OK, &peer_view(peer)),
        )
        .map_err(fed_error)?;
    drop(core);
    app.federation_wake.notify_waiters();
    Ok(from_stored(outcome.response().clone()))
}

async fn list_peers(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    blocking(app, move |app, now| {
        let core = app.core();
        ctx.authenticate_admin(&core.store, now)?;
        let egress_enabled = core.runtime.federation_allowed();
        let peers = core
            .store
            .federation_peers()
            .map_err(|e| ApiError::internal(&e))?;
        let views: Vec<FederationPeerView> = peers.iter().map(peer_view).collect();
        Ok(json(
            StatusCode::OK,
            &PeerList {
                egress_enabled,
                peers: views,
            },
        ))
    })
    .await
}

async fn withdraw_peer(
    State(app): State<App>,
    Path(peer_param): Path<String>,
    Extension(ctx): Ctx,
) -> Response {
    blocking(app, move |app, now| {
        handle_withdraw_peer(app, &peer_param, &ctx, now)
    })
    .await
}

fn handle_withdraw_peer(
    app: &App,
    peer_param: &str,
    ctx: &RequestCtx,
    now: UnixTime,
) -> Result<Response, ApiError> {
    let path_peer = parse_peer_path(peer_param)?;
    let mut core = app.core();
    let verified = match ctx.authenticate_mutation(&core.store, now, require_admin)? {
        Mutating::Stored(response) => return Ok(from_stored(response)),
        Mutating::Fresh(verified) => verified,
    };
    let req: WithdrawPeerRequest = parse_body(ctx)?;
    check_node(app, &req.node)?;
    if req.peer != path_peer {
        return Err(ApiError::bad_request(
            "request body peer does not match path peer",
        ));
    }
    let mut mutation = Mutation::new(verified.event_id(), verified.signer(), now)
        .with_operation_id(req.operation_id);
    if let Some(digest) = verified.payload() {
        mutation = mutation.with_request_sha256(digest);
    }
    let outcome = core
        .store
        .withdraw_federation_peer(&mutation, req.peer, |peer| {
            stored_json(StatusCode::OK, &peer_view(peer))
        })
        .map_err(fed_error)?;
    drop(core);
    app.federation_wake.notify_waiters();
    Ok(from_stored(outcome.response().clone()))
}

async fn release_hold(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    blocking(app, move |app, now| handle_release_hold(app, &ctx, now)).await
}

/// `POST /api/v1/restore/release`: order as the other administrator
/// routes: signature, administrator, stored response by event ID, body and
/// `node`, then the store, which answers a resend of the operation from
/// its stored response and refuses any other reuse of the ID.
fn handle_release_hold(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let mut core = app.core();
    let verified = match ctx.authenticate_mutation(&core.store, now, require_admin)? {
        Mutating::Stored(response) => return stored_release(&core, response),
        Mutating::Fresh(verified) => verified,
    };
    let req: ReleaseHoldRequest = parse_body(ctx)?;
    check_node(app, &req.node)?;
    let mutation = Mutation::from_verified(&verified, now).with_operation_id(req.operation_id);
    let outcome = core
        .store
        .release_restore_hold(&mutation, |audit_sequence| {
            stored_json(
                StatusCode::OK,
                &ReleaseHoldResponse {
                    released: true,
                    audit_sequence,
                },
            )
        })
        .map_err(fed_error)?;
    if outcome.is_replayed() {
        return stored_release(&core, outcome.response().clone());
    }
    core.runtime.restored = false;
    drop(core);
    // The subscriptions and the outbox start within this wake, not at the
    // end of their poll interval.
    app.federation_wake.notify_waiters();
    Ok(from_stored(outcome.response().clone()))
}

/// The answer to a resend of a release: the stored response, unless the node
/// is held now. The stored response is looked up by event ID before the
/// release's binding to a restore is checked, so after a second restore it
/// would say `released: true` for a node that is held. That release was for
/// an earlier restore.
fn stored_release(core: &Core, stored: StoredResponse) -> Result<Response, ApiError> {
    if core
        .store
        .restore_hold()
        .map_err(|e| ApiError::internal(&e))?
        .is_held()
    {
        return Err(ApiError::conflict(
            "this release was for an earlier restore; the node has been restored since and is \
             held again, so it needs a new release",
        ));
    }
    Ok(from_stored(stored))
}

async fn send_message(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    blocking(app, move |app, now| handle_send_message(app, &ctx, now)).await
}

fn handle_send_message(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let (verified, req, kind) = {
        let core = app.core();
        let verified = match ctx.authenticate_mutation(&core.store, now, require_admin)? {
            Mutating::Stored(response) => return Ok(from_stored(response)),
            Mutating::Fresh(verified) => verified,
        };
        let req: SendFederationMessageRequest = parse_body(ctx)?;
        check_node(app, &req.node)?;
        if req.kind == FEDERATION_RECEIPT_KIND {
            return Err(ApiError::bad_request(
                "a delivery receipt is sent by the node itself, for a message it committed",
            ));
        }
        if !federation_content_fits(&req.content) {
            return Err(ApiError::bad_request(
                "federation message content exceeds 4096 bytes as escaped in the rumor \
                 (quotes, backslashes and control characters count twice or more)",
            ));
        }
        let egress = core.runtime.federation_allowed();
        if !egress {
            return Err(ApiError::forbidden(
                "federation egress is disabled (set federation.egress_enabled = true)",
            ));
        }
        let kind = req.kind;
        let peer = core
            .store
            .federation_peer(req.peer)
            .map_err(|e| ApiError::internal(&e))?
            .ok_or_else(ApiError::not_found)?;
        if peer.state != PeerState::Trusted
            || !peer.directions.allows_outbound()
            || !peer.allowed_kinds.contains(&kind)
        {
            return Err(ApiError::forbidden(
                "peer is not trusted for outbound delivery of this kind",
            ));
        }
        (verified, req, kind)
    };

    // Perform NIP-59 gift-wrapping in stratum-signer without holding the core lock.
    let mut tags = vec![vec!["p".to_owned(), req.peer.to_hex()]];
    if let Some(member) = req.recipient_member {
        tags.push(vec!["recipient_member".to_owned(), member.to_string()]);
    }
    let wrapped = app
        .signer
        .wrap_federation(&FederationWrapRequest {
            peer: req.peer,
            kind,
            tags,
            content: req.content,
            created_at: now,
        })
        .map_err(|err| {
            tracing::warn!(error = %err, "signer wrap_federation failed");
            ApiError::internal(&err)
        })?;
    let rumor_id = wrapped.rumor_id;
    let wrap_json = serde_json::to_string(&wrapped.wrap).map_err(|err| ApiError::internal(&err))?;

    let mut mutation = Mutation::new(verified.event_id(), verified.signer(), now)
        .with_operation_id(req.operation_id);
    if let Some(digest) = verified.payload() {
        mutation = mutation.with_request_sha256(digest);
    }

    let mut core = app.core();
    let outcome = core
        .store
        .queue_federation_message(
            &mutation,
            &NewOutboxMessage {
                rumor_id,
                peer: req.peer,
                kind,
                wrap_json,
            },
            |entry| stored_json(StatusCode::ACCEPTED, &outbox_view(entry)),
        )
        .map_err(fed_error)?;
    drop(core);
    app.federation_wake.notify_waiters();
    Ok(from_stored(outcome.response().clone()))
}

/// Most rows read from the store per direction for one listing.
pub(crate) const LIST_ROWS: usize = 1024;

/// Most serialized bytes of messages returned per direction in one listing:
/// two directions together stay near 2 MiB, half the CLI's response limit,
/// even when every message is 4 KiB of content that JSON escaping doubles.
pub(crate) const LIST_BYTES_PER_DIRECTION: usize = 1024 * 1024;

/// Keeps the leading items (newest first) whose serialized sizes fit in
/// `budget` bytes.
fn newest_within<T: serde::Serialize>(items: Vec<T>, budget: usize) -> Vec<T> {
    let mut used = 0usize;
    let mut kept = Vec::new();
    for item in items {
        // A comma or bracket per item on top of its own encoding.
        let size = serde_json::to_vec(&item).map_or(usize::MAX, |v| v.len().saturating_add(1));
        if used.saturating_add(size) > budget {
            break;
        }
        used += size;
        kept.push(item);
    }
    kept
}

/// Builds the listing from the newest stored rows, capped per direction.
fn capped_list(outbox: &[OutboxEntry], inbox: &[InboxEntry]) -> FederationMessageList {
    FederationMessageList {
        outbox: newest_within(
            outbox.iter().map(outbox_view).collect(),
            LIST_BYTES_PER_DIRECTION,
        ),
        inbox: newest_within(
            inbox.iter().map(inbox_view).collect(),
            LIST_BYTES_PER_DIRECTION,
        ),
    }
}

async fn list_messages(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    blocking(app, move |app, now| {
        let core = app.core();
        ctx.authenticate_admin(&core.store, now)?;
        let outbox = core
            .store
            .federation_outbox(LIST_ROWS)
            .map_err(|e| ApiError::internal(&e))?;
        let inbox = core
            .store
            .federation_inbox(LIST_ROWS)
            .map_err(|e| ApiError::internal(&e))?;
        Ok(json(StatusCode::OK, &capped_list(&outbox, &inbox)))
    })
    .await
}

/// Ensures `Arc` import stays used if needed by `Ctx` alias.
const _: Option<Arc<RequestCtx>> = None;

#[cfg(test)]
mod tests {
    use stratum_node_core::{
        DidNostr, NostrSecretKey, OutboxState, UnixTime, MAX_FEDERATION_CONTENT_BYTES,
    };
    use stratum_store::{InboxEntry, OutboxEntry};

    use super::{capped_list, LIST_ROWS};

    /// The CLI's response limit (`stratum-node-cli` `MAX_RESPONSE_BYTES`).
    const CLI_MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

    fn did(byte: u8) -> DidNostr {
        NostrSecretKey::from_hex(&format!("{byte:02x}").repeat(32))
            .expect("key")
            .public()
    }

    /// A full store of the worst case, maximum-size content made of quotes
    /// and backslashes that JSON escaping doubles, still lists under the CLI
    /// limit with room to spare.
    #[test]
    fn a_full_store_of_worst_case_messages_lists_under_the_cli_limit() {
        let content = "\"\\".repeat(MAX_FEDERATION_CONTENT_BYTES / 2);
        assert_eq!(content.len(), MAX_FEDERATION_CONTENT_BYTES);
        let inbox: Vec<InboxEntry> = (0..LIST_ROWS)
            .map(|i| InboxEntry {
                sender: did(1),
                recipient: did(2),
                rumor_id: format!("{i:064x}"),
                kind: 14,
                content: content.clone(),
                recipient_member: Some(did(3)),
                created_at: UnixTime::from_secs(1_700_000_000),
                received_at: UnixTime::from_secs(1_700_000_000),
            })
            .collect();
        let outbox: Vec<OutboxEntry> = (0..LIST_ROWS)
            .map(|i| OutboxEntry {
                rumor_id: format!("{i:064x}"),
                peer: did(1),
                kind: 14,
                wrap_json: content.clone(),
                state: OutboxState::Failed,
                attempts: 9,
                relay_ok: false,
                last_error: Some(content.clone()),
                next_retry_at: UnixTime::from_secs(1_700_000_000),
                created_at: UnixTime::from_secs(1_700_000_000),
                updated_at: UnixTime::from_secs(1_700_000_000),
            })
            .collect();
        let list = capped_list(&outbox, &inbox);
        let body = serde_json::to_vec(&list).expect("json");
        assert!(
            body.len() < CLI_MAX_RESPONSE_BYTES / 2 + 4096,
            "{} bytes is over the budget",
            body.len()
        );
        assert!(
            !list.inbox.is_empty() && list.inbox.len() < LIST_ROWS,
            "capped, not emptied"
        );
        assert_eq!(
            list.inbox[0].rumor_id,
            format!("{:064x}", 0),
            "the newest stays first"
        );
    }

    #[test]
    fn a_small_store_lists_whole() {
        let inbox = vec![InboxEntry {
            sender: did(1),
            recipient: did(2),
            rumor_id: "ab".repeat(32),
            kind: 14,
            content: "hello".to_owned(),
            recipient_member: None,
            created_at: UnixTime::from_secs(1),
            received_at: UnixTime::from_secs(1),
        }];
        let list = capped_list(&[], &inbox);
        assert_eq!(list.inbox.len(), 1);
        assert_eq!(list.outbox.len(), 0);
    }
}
