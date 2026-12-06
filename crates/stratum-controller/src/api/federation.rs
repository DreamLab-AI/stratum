//! Administrator federation routes on the loopback API (Step 4a):
//!
//! - `POST /api/v1/federation/peers`
//! - `GET /api/v1/federation/peers`
//! - `POST /api/v1/federation/peers/{peer}/withdraw`
//! - `POST /api/v1/federation/messages`
//! - `GET /api/v1/federation/messages`

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use axum::{Extension, Router};
use stratum_node_core::{
    AddPeerRequest, DidNostr, FederationMessageList, FederationPeerView, InboxMessageView,
    OutboxMessageView, PeerList, PeerState, SendFederationMessageRequest, UnixTime,
    WithdrawPeerRequest, DEFAULT_FEDERATION_KIND, MAX_FEDERATION_CONTENT_BYTES,
};
use stratum_signer::wire::FederationWrapRequest;
use stratum_store::{
    FederationError, FederationPeer, InboxEntry, Mutation, NewOutboxMessage, NewPeer, OutboxEntry,
};

use super::context::{require_admin, Mutating, RequestCtx};
use super::error::{from_stored, json, stored_json, ApiError};
use super::lifecycle::check_node;
use super::{blocking, parse_body, Ctx};
use crate::server::App;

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
        let egress_enabled = !core.runtime.restored
            && core
                .runtime
                .running
                .config()
                .federation_egress_enabled();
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
        if req.content.len() > MAX_FEDERATION_CONTENT_BYTES {
            return Err(ApiError::bad_request(
                "federation message content exceeds 4096 bytes",
            ));
        }
        let egress = !core.runtime.restored
            && core
                .runtime
                .running
                .config()
                .federation_egress_enabled();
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
    let wrap_json =
        serde_json::to_string(&wrapped.wrap).map_err(|err| ApiError::internal(&err))?;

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

async fn list_messages(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    blocking(app, move |app, now| {
        let core = app.core();
        ctx.authenticate_admin(&core.store, now)?;
        let outbox = core
            .store
            .federation_outbox()
            .map_err(|e| ApiError::internal(&e))?;
        let inbox = core
            .store
            .federation_inbox()
            .map_err(|e| ApiError::internal(&e))?;
        Ok(json(
            StatusCode::OK,
            &FederationMessageList {
                outbox: outbox.iter().map(outbox_view).collect(),
                inbox: inbox.iter().map(inbox_view).collect(),
            },
        ))
    })
    .await
}

/// Ensures `Arc` import stays used if needed by `Ctx` alias.
const _: Option<Arc<RequestCtx>> = None;
