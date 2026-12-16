//! Member-only catalogue and live dispatch. The owner and generation are
//! derived from NIP-98 authentication. A client cannot choose the worker.
use super::{
    authenticate_read, convert, from_stored, installation_error, installation_in_path, json,
    manifest_of, posted, random_id, run, signer_of, store, stored_json, ApiError, App, Ctx,
    Deserialize, Extension, IntoResponse, Posted, Refusal, RequestCtx, Response, State, StatusCode,
    Store, UnixTime, WakeCause,
};
use stratum_node_core::{ManifestProfile, OperationId};
use stratum_store::SidecarOperation;
use stratum_work_wire::proxy::{Invocation, ToolReply};
use tokio::sync::oneshot;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    operation_id: OperationId,
    running: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    operation_id: OperationId,
    tool: String,
    arguments: serde_json::Value,
}

fn live(store: &Store, app: &App, lease: &store::Lease, now: UnixTime) -> Result<bool, Refusal> {
    Ok(lease.deadline() > now
        && store.lease_serving(lease.id())?
        && app.work().broker.healthy(lease.id()))
}

pub(super) async fn discover(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    run(app, move |app, now| {
        let core = app.core();
        let (owner, generation) = authenticate_read(&core.store, &ctx, now)?;
        let mut services = Vec::new();
        let leases = core.store.current_leases_of(owner)?;
        for row in core.store.installations_of(owner, generation)? {
            if row.state() != store::InstallationState::Active {
                continue;
            }
            let Some(manifest) = manifest_of(&core.store, row.application_id())? else {
                continue;
            };
            if manifest.profile != ManifestProfile::Sidecar {
                continue;
            }
            let mut state = if row.schedule_paused() {
                "stopped"
            } else {
                "unavailable"
            };
            if !row.schedule_paused() {
                for lease in leases.iter().filter(|l| l.installation_id() == row.id()) {
                    if live(&core.store, app, lease, now)? {
                        state = "ready";
                        break;
                    }
                }
            }
            services.push(serde_json::json!({
                "installation":row.id(),"application":row.application_id(),"name":manifest.name,
                "version":manifest.version,"state":state,
                "tools":if state=="ready" {manifest.tools} else {Vec::new()},
            }));
        }
        Ok(json(
            StatusCode::OK,
            &serde_json::json!({"services":services}),
        ))
    })
    .await
}

pub(super) async fn change(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    run(app, move |app, now| {
        let id = installation_in_path(&ctx, "/service")?;
        let owner = signer_of(&ctx, now)?;
        let _guard = app.owners().blocking_lock(owner);
        let mut core = app.core();
        let Posted { mutation, request } =
            match posted::<Change>(&core.store, &ctx, now, |r| r.operation_id.clone())? {
                Ok(p) => p,
                Err(s) => return Ok(from_stored(s)),
            };
        let response = stored_json(
            StatusCode::OK,
            &serde_json::json!({"installation":id,"running":request.running}),
        );
        let mut stopping = Vec::new();
        if !request.running {
            for lease in core.store.current_leases_of(owner)? {
                if lease.installation_id() == id {
                    stopping.push(convert::lease_id(lease.id())?);
                }
            }
        }
        let outcome = core
            .store
            .sidecar_operation(
                &mutation,
                &id,
                SidecarOperation::SetRunning(request.running),
                response,
            )
            .map_err(installation_error)?;
        drop(core);
        if !outcome.is_replayed() {
            for lease in stopping {
                app.work().broker.forget(&lease.to_hex());
                crate::work::runner::lease_left(app, lease, owner);
            }
            app.work().wake(&WakeCause::Installation {
                installation: convert::installation_id(&id)?,
                owner,
            });
        }
        Ok(from_stored(outcome.into_response()))
    })
    .await
}

struct Wait {
    lease: String,
    answer: oneshot::Receiver<ToolReply>,
}

fn submit(app: &App, ctx: &RequestCtx) -> Result<Wait, Refusal> {
    let id = installation_in_path(ctx, "/invoke")?;
    let owner = signer_of(ctx, app.clock.now())?;
    let _guard = app.owners().blocking_lock(owner);
    let mut core = app.core();
    let now = app.clock.now();
    let Posted { mutation, request } =
        posted::<Call>(&core.store, ctx, now, |r| r.operation_id.clone())?
            .map_err(|_| ApiError::conflict("operation already submitted"))?;
    let row = core
        .store
        .installation(&id)?
        .ok_or_else(ApiError::not_found)?;
    if row.owner() != owner {
        return Err(ApiError::forbidden("not the installation owner").into());
    }
    let manifest =
        manifest_of(&core.store, row.application_id())?.ok_or_else(ApiError::not_found)?;
    if manifest.profile != ManifestProfile::Sidecar || !manifest.tools.contains(&request.tool) {
        return Err(ApiError::not_found().into());
    }
    let args = request.arguments;
    if !args.is_object() || serde_json::to_vec(&args).map_or(true, |v| v.len() > 16 * 1024) {
        return Err(ApiError::bad_request("expected a JSON object of at most 16 KiB").into());
    }
    let lease = core
        .store
        .current_leases_of(owner)?
        .into_iter()
        .find(|l| l.installation_id() == id)
        .ok_or_else(|| ApiError::conflict("sidecar offline"))?;
    if row.schedule_paused() || !live(&core.store, app, &lease, now)? {
        return Err(ApiError::conflict("sidecar not ready").into());
    }
    let call = Invocation {
        id: random_id()?,
        tool: request.tool.clone(),
        arguments: args,
    };
    let answer = app
        .work()
        .broker
        .reserve(lease.id(), call, || -> Result<(), Refusal> {
            let receipt = ApiError::conflict("operation already submitted").stored();
            let op = core
                .store
                .sidecar_operation(
                    &mutation,
                    &id,
                    SidecarOperation::Call(&request.tool),
                    receipt,
                )
                .map_err(installation_error)?;
            if op.is_replayed() {
                return Err(ApiError::conflict("operation already submitted").into());
            }
            Ok(())
        })?
        .ok_or_else(|| ApiError::conflict("sidecar busy or offline"))?;
    Ok(Wait {
        lease: lease.id().to_owned(),
        answer,
    })
}

pub(super) async fn invoke(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    let worker = app.clone();
    let wait = match tokio::task::spawn_blocking(move || submit(&worker, &ctx)).await {
        Ok(Ok(wait)) => wait,
        Ok(Err(e)) => return e.into_response(),
        Err(e) => return ApiError::internal(&e).into_response(),
    };
    let Ok(Ok(reply)) = tokio::time::timeout(crate::broker::TIMEOUT, wait.answer).await else {
        return ApiError::conflict("no answer, the operation may have run").into_response();
    };
    run(app, move |app, now| {
        let core = app.core();
        let lease = core
            .store
            .lease(&wait.lease)?
            .ok_or_else(ApiError::not_found)?;
        if !live(&core.store, app, &lease, now)? {
            return Err(ApiError::conflict("lease ended").into());
        }
        Ok(json(StatusCode::OK, &reply))
    })
    .await
}
