//! Member-only catalogue and live dispatch. The owner and generation are
//! derived from NIP-98 authentication. A client cannot choose the worker.
use super::{
    authenticate_read, convert, from_stored, installation_error, installation_in_path, json,
    manifest_of, posted, random_id, run, signer_of, store, stored_json, ApiError, App, Ctx,
    Deserialize, Extension, IntoResponse, Posted, Refusal, RequestCtx, Response, State, StatusCode,
    Store, UnixTime, WakeCause,
};
use stratum_node_core::{ManifestProfile, NostrSecretKey, OperationId};
use stratum_store::SidecarOperation;
use stratum_work_wire::attest;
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

mod provider;
mod voice;
pub(in crate::api) use voice::available as voice_available;

#[derive(Clone, Copy)]
enum Route {
    Installation,
    Voice,
}

/// Adds the controller's signed attestation of the frame's owner,
/// generation, dispatch, tool and operation (`attest`), and of what the
/// call does: the digest of the signed `stratum_provider.data_class`,
/// `input_type` and the JSON value its `input` string holds
/// ([`attest::call_digest`]), omitted when `data_class` is absent or the
/// input is not canonical JSON. So a service behind the operator broker
/// can check them against this key rather than believe the broker.
/// Returns `None`, and the frame is not sent, if a field is missing or no
/// randomness is available.
fn attested(frame: &mut serde_json::Value, key: &NostrSecretKey, now: UnixTime) -> Option<()> {
    let mut aux = zeroize::Zeroizing::new([0u8; 32]);
    getrandom::fill(aux.as_mut_slice()).ok()?;
    let q = &frame["request"]["stratum_provider"];
    let op = q["input_type"].as_str().map(str::to_owned);
    let call = q["data_class"].as_str().and_then(|space| {
        let input = serde_json::from_str(q["input"].as_str()?).ok()?;
        attest::call_digest(space, op.as_deref(), &input)
    });
    let json = attest::sign(
        key,
        &attest::Dispatch {
            actor: frame["owner"].as_str()?,
            generation: frame["generation"].as_u64()?,
            dispatch: frame["dispatch"].as_str()?,
            tool: frame["tool"].as_str()?,
            op: op.as_deref(),
            call: call.as_deref(),
        },
        now,
        &aux,
    )
    .ok()?;
    frame["attestation"] = json.into();
    Some(())
}

struct Wait {
    voice: Option<voice::Kind>,
    shared: Option<serde_json::Value>,
    lease: String,
    answer: oneshot::Receiver<ToolReply>,
}

fn submit(app: &App, ctx: &RequestCtx, route: Route) -> Result<Wait, Refusal> {
    let owner = signer_of(ctx, app.clock.now())?;
    let _guard = app.owners().blocking_lock(owner);
    let mut core = app.core();
    let now = app.clock.now();
    let (id, Posted { mutation, request }, voice) = if matches!(route, Route::Voice) {
        let (id, post, kind) = voice::prepare(app, &core.store, ctx, now)?;
        (id, post, Some(kind))
    } else {
        let id = installation_in_path(ctx, "/invoke")?;
        let post = posted::<Call>(&core.store, ctx, now, |r| r.operation_id.clone())?
            .map_err(|_| ApiError::conflict("operation already submitted"))?;
        (id, post, None)
    };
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
    // Keep a separate copy of the signed request. The sandbox may veto
    // dispatch but cannot replace the input, identity or destination.
    let shared = (request.tool.starts_with("shared_")
        && call.arguments.get("stratum_provider").is_some())
    .then(|| {
        serde_json::json!({
            "owner":owner.to_hex(), "generation":row.generation(),
            "application":row.application_id(),"installation":id,"lease":lease.id(),
            "dispatch":call.id,"tool":call.tool,"request":call.arguments,
        })
    });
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
        voice,
        shared,
        lease: lease.id().to_owned(),
        answer,
    })
}

pub(super) async fn invoke(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    dispatch(app, ctx, Route::Installation).await
}

pub(super) async fn session_voice(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    let mut response = dispatch(app, ctx, Route::Voice).await;
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

async fn dispatch(app: App, ctx: std::sync::Arc<RequestCtx>, route: Route) -> Response {
    let worker = app.clone();
    let wait = match tokio::task::spawn_blocking(move || submit(&worker, &ctx, route)).await {
        Ok(Ok(wait)) => wait,
        Ok(Err(e)) => return e.into_response(),
        Err(e) => return ApiError::internal(&e).into_response(),
    };
    let Ok(Ok(mut reply)) = tokio::time::timeout(crate::broker::TIMEOUT, wait.answer).await else {
        return ApiError::conflict("no answer, the operation may have run").into_response();
    };
    if wait.voice.is_some() && (reply.failed || wait.shared.is_none()) {
        return voice::unavailable().into_response();
    }
    if let Some(mut shared) = wait.shared.filter(|_| !reply.failed) {
        if reply.output != serde_json::json!({"dispatch":true}) {
            return ApiError::conflict("provider dispatch refused").into_response();
        }
        let Some(path) = &app.provider_socket else {
            return ApiError::conflict("provider unavailable").into_response();
        };
        let check = app.clone();
        let id = wait.lease.clone();
        if !matches!(
            tokio::task::spawn_blocking(move || {
                let core = check.core();
                let Some(lease) = core.store.lease(&id).ok().flatten() else {
                    return false;
                };
                live(&core.store, &check, &lease, check.clock.now()).unwrap_or(false)
                    && (wait.voice.is_none()
                        || voice::eligible(&core.store, lease.owner(), lease.generation())
                            .unwrap_or(false))
            })
            .await,
            Ok(true)
        ) {
            return ApiError::conflict("lease ended").into_response();
        }
        if let Some(key) = &app.provider_attestation {
            if attested(&mut shared, key, app.clock.now()).is_none() {
                return ApiError::conflict("provider unavailable").into_response();
            }
        }
        let Some(output) = provider::request(path, &shared).await else {
            return ApiError::conflict("provider refused or unavailable").into_response();
        };
        reply.output = output;
    }
    run(app, move |app, now| {
        let core = app.core();
        let lease = core
            .store
            .lease(&wait.lease)?
            .ok_or_else(ApiError::not_found)?;
        if !live(&core.store, app, &lease, now)? {
            return Err(ApiError::conflict("lease ended").into());
        }
        if let Some(kind) = wait.voice {
            if !voice::eligible(&core.store, lease.owner(), lease.generation())?
                || !kind.valid(&reply.output)
            {
                return Err(voice::unavailable().into());
            }
            return Ok(json(StatusCode::OK, &reply.output));
        }
        Ok(json(StatusCode::OK, &reply))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::{attest, attested, NostrSecretKey, UnixTime};

    /// The attestation added to a provider frame names exactly the frame's
    /// owner, generation, dispatch, tool and operation, signed by the
    /// controller's key; the rest of the frame is untouched.
    #[test]
    fn a_provider_frame_carries_the_controllers_attestation_of_its_identity() {
        let key = NostrSecretKey::from_hex(&"05".repeat(32)).expect("key");
        let owner = "ab".repeat(32);
        let dispatch = "cd".repeat(16);
        let mut frame = serde_json::json!({
            "owner":owner, "generation":6, "application":"app", "installation":"inst",
            "lease":"l", "dispatch":dispatch, "tool":"shared_memory",
            "request":{"stratum_provider":{"revision":1,"data_class":"team-alpha",
                "input_type":"put","input":"{ \"value\" : \"meet at ten\" }"}},
        });
        let before = frame.clone();
        let now = UnixTime::from_secs(1_800_000_000);
        attested(&mut frame, &key, now).expect("attested");
        let json = frame["attestation"]
            .as_str()
            .expect("attestation")
            .to_owned();
        frame.as_object_mut().expect("object").remove("attestation");
        assert_eq!(frame, before, "nothing else changes");
        let seen = attest::verify(&json, &key.public(), now).expect("verifies");
        assert_eq!(
            (
                seen.actor,
                seen.generation,
                seen.dispatch,
                seen.tool,
                seen.op,
                seen.call
            ),
            (
                owner.clone(),
                6,
                dispatch.clone(),
                "shared_memory".to_owned(),
                Some("put".to_owned()),
                // What the broker forwards: the parsed input, which the
                // store re-encodes canonically.
                attest::call_digest(
                    "team-alpha",
                    Some("put"),
                    &serde_json::json!({"value":"meet at ten"})
                )
            )
        );
        // A plain-text input (a speech request) or a missing data class is
        // signed without a call binding, not refused.
        for request in [
            serde_json::json!({"stratum_provider":{"data_class":"private","input":"Ready."}}),
            serde_json::json!({"stratum_provider":{"input_type":"put","input":"{}"}}),
        ] {
            let mut frame = serde_json::json!({
                "owner":owner, "generation":6, "dispatch":dispatch,
                "tool":"shared_speech", "request":request,
            });
            attested(&mut frame, &key, now).expect("attested");
            let seen = attest::verify(
                frame["attestation"].as_str().expect("attestation"),
                &key.public(),
                now,
            )
            .expect("verifies");
            assert_eq!(seen.call, None);
        }
        let mut broken = serde_json::json!({"owner":"x","generation":"six"});
        assert!(
            attested(&mut broken, &key, now).is_none(),
            "a malformed frame is not signed"
        );
    }
}
