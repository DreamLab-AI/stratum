//! Administrator workspace slot routes on the loopback API (Step 3b-3):
//!
//! | Route | Does |
//! |---|---|
//! | `GET /api/v1/workspace/slots` | every slot: state, owner, sizes, quarantine and the runner's last report |
//! | `POST /api/v1/members/{pk}/wipe-workspace` | wipes the member's slot that waits for a wipe, or a quarantined slot that names the member |
//! | `POST /api/v1/workspace/slots/{slot}/wipe` | wipes a quarantined slot, whoever its marker names |
//! | `POST /api/v1/workspace/slots/{slot}/reinstate` | returns a quarantined slot whose marker and filesystem match to `assigned` |
//!
//! The bodies are `stratum_node_core`'s `SlotListResponse`,
//! `WipeWorkspaceRequest`, `WipeWorkspaceResponse`, `ReinstateSlotRequest`
//! and `ReinstateSlotResponse`.
//!
//! [`router`] is merged into the loopback router in `api/mod.rs`, ahead of
//! its fallback and inside the loopback request policy, so every handler
//! here gets the policy, the security headers and the shared 404.
//!
//! Wave 0 of Step 3b-3 lands the four routes. Until wave 1 builds them
//! each answers the shared 404, exactly as an unknown route does, so a
//! node of this build shows no workspace route at all.

use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;

use super::error::ApiError;
use crate::server::App;

/// The answer of a route that is not built yet: the shared 404.
async fn not_built() -> Response {
    ApiError::not_found().into_response()
}

/// The administrator's workspace slot routes, without state, fallback or
/// layers: `api::router` merges them before adding those.
pub(super) fn router() -> Router<App> {
    Router::new()
        .route("/api/v1/workspace/slots", get(not_built))
        .route("/api/v1/members/{pk}/wipe-workspace", post(not_built))
        .route("/api/v1/workspace/slots/{slot}/wipe", post(not_built))
        .route("/api/v1/workspace/slots/{slot}/reinstate", post(not_built))
}
