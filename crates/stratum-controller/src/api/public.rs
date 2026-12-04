//! Unauthenticated routes: liveness, readiness, schema, and preview before
//! binding.

use axum::http::StatusCode;
use axum::response::Response;
use stratum_node_config::{preview as preview_changes, schema as config_schema};
use stratum_node_core::{Revision, UnixTime};

use super::context::RequestCtx;
use super::error::{json, ApiError};
use super::parse_body;
use super::wire::{
    self, BuildInfo, PodStatus, PreviewRequest, PreviewResponse, ReadyResponse, SignerStatus,
};
use crate::configs;
use crate::pod::PINNED_POD_VERSION;
use crate::server::App;

/// The HTTP API version `/readyz` reports.
const API_VERSION: u32 = 1;

/// The lock-file hash supplied at build time, if any.
const BUILD_LOCK_SHA256: Option<&str> = option_env!("STRATUM_BUILD_LOCK_SHA256");

/// Reads the pod server's `NodeInfo` and the pod volume's free space, without
/// holding the core lock.
fn pod_status(app: &App) -> Option<PodStatus> {
    let pods = app.pods.as_ref()?;
    let free_bytes = pods.free_space.free_bytes(&pods.pod_data_dir).ok();
    Some(match pods.client.nodeinfo() {
        Ok(info) => PodStatus {
            reachable: true,
            version: info.version,
            open_registrations: info.open_registrations,
            free_bytes,
        },
        Err(err) => {
            tracing::warn!(error = %err, "pod server health check failed");
            PodStatus {
                reachable: false,
                version: None,
                open_registrations: None,
                free_bytes,
            }
        }
    })
}

/// Whether what the pod server reports degrades the node: open
/// registration, or a reachable server whose version is not the pinned one.
fn pod_degrades(status: Option<&PodStatus>) -> bool {
    status.is_some_and(|pod| {
        pod.open_registrations == Some(true)
            || (pod.reachable && pod.version.as_deref() != Some(PINNED_POD_VERSION))
    })
}

pub(super) async fn healthz() -> Response {
    json(StatusCode::OK, &serde_json::json!({ "status": "ok" }))
}

pub(super) async fn schema() -> Response {
    json(StatusCode::OK, config_schema())
}

pub(super) fn readyz(app: &App, _ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let pod = pod_status(app);
    // Probe the signer outside the core lock (E3b.35a). If it restarted with a
    // new boot identifier, reconcile keys and reopen windows (E3b.2).
    let (signer, signer_ok) = match app.signer.list_keys() {
        Ok(list) => {
            let boot = list.boot;
            let needs_reconcile =
                app.signer.last_boot() != Some(boot) || !app.signer.is_reconciled();
            let mut clean = list.damaged.is_empty();
            if needs_reconcile {
                let mut core = app.core();
                match app.signer.reconcile_keys(&mut core.store, now) {
                    Ok(summary) => {
                        clean = summary.is_clean();
                        if clean {
                            core.runtime.degraded.remove("signer");
                        } else {
                            core.runtime.degraded.insert("signer");
                        }
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "key reconcile on signer restart failed");
                        clean = false;
                    }
                }
            }
            (
                SignerStatus {
                    reachable: true,
                    boot: Some(boot.to_hex()),
                },
                clean,
            )
        }
        Err(err) => {
            tracing::warn!(error = %err, "signer health check failed");
            (
                SignerStatus {
                    reachable: false,
                    boot: None,
                },
                false,
            )
        }
    };
    let core = app.core();
    let store = &core.store;
    let head = store.head_revision().map_err(|e| ApiError::internal(&e))?;
    let active = store
        .active_revision()
        .map_err(|e| ApiError::internal(&e))?
        .unwrap_or(Revision::new(0));
    let bound = store
        .administrator()
        .map_err(|e| ApiError::internal(&e))?
        .is_some();
    let (status, http_status) =
        if !core.runtime.degraded.is_empty() || pod_degrades(pod.as_ref()) || !signer_ok {
            ("degraded", StatusCode::SERVICE_UNAVAILABLE)
        } else if bound {
            ("ready", StatusCode::OK)
        } else {
            ("unconfigured", StatusCode::OK)
        };
    let public_config_hash =
        (active.get() > 0).then(|| core.runtime.running.public_hash().to_hex());
    Ok(json(
        http_status,
        &ReadyResponse {
            status,
            version: env!("CARGO_PKG_VERSION"),
            image_digests: app.image_digests.as_ref(),
            head_revision: head,
            active_revision: active,
            public_config_hash,
            node_did: app.node_did,
            api_version: API_VERSION,
            restored: core.runtime.restored,
            pod,
            signer,
            build: BuildInfo {
                version: env!("CARGO_PKG_VERSION"),
                lock_sha256: BUILD_LOCK_SHA256,
            },
        },
    ))
}

pub(super) fn preview(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let core = app.core();
    let store = &core.store;
    if store
        .administrator()
        .map_err(|e| ApiError::internal(&e))?
        .is_some()
    {
        ctx.authenticate_admin(store, now)?;
    }
    let request: PreviewRequest = parse_body(ctx)?;
    let base_text = configs::revision_text(store, request.base_revision)
        .map_err(|e| ApiError::internal(&e))?
        .ok_or_else(|| ApiError::conflict("base revision does not exist"))?;
    let changes = wire::changes(request.changes);
    let result = preview_changes(&base_text, &changes)
        .map_err(|err| ApiError::invalid(wire::preview_error_list(&err)))?;
    Ok(json(
        StatusCode::OK,
        &PreviewResponse {
            base_revision: request.base_revision,
            text: result.text(),
            diff: result.diff(),
            changes: result.changes(),
            strictest_apply_class: result.strictest_apply_class(),
            errors: result.errors(),
        },
    ))
}
