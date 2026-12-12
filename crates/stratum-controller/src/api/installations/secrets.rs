//! The member's secret routes (Step 4f, slice 2):
//!
//! | Route | Does |
//! |---|---|
//! | `GET /api/v1/installations/{id}/secrets` | the declared names with their state, and the recipient with the node's signature |
//! | `POST /api/v1/installations/{id}/secret` | sets or replaces one value |
//! | `POST /api/v1/installations/{id}/secret-delete` | removes one |
//!
//! **What the controller sees.** A value arrives as an `age` file made on
//! the member's machine to the signer's recipient, inside a request the
//! member signed. The controller verifies the signature as it does for
//! every route, checks the member, the installation and that the manifest
//! declares the name, and hands the exact `Authorization` and body to the
//! signer, which verifies the member's signature itself, decrypts to check
//! the length, and stores the request as received. The controller never
//! holds a key that can decrypt the value. It **can** still plant or
//! replace one if it is compromised: the signer takes a key's owner and
//! origin from the controller when the key is made, and the controller
//! chooses which key each lease is given, so it can re-key an installation
//! (or invent one) and set a value of its own. An attestation of the
//! job-to-key binding by something other than the controller is open work
//! (`docs/expectations/step-4f.md`).
//!
//! **Order.** The signer is asked first and the store written second, so a
//! row says `set` only for a value the signer answered for; a crash
//! between the two leaves a value the store does not know, which the
//! reconcile against the signer's list adopts. No `Core` lock is held
//! across a signer call.

use axum::http::StatusCode;
use stratum_node_core::{
    DeleteSecretRequest, ErrorCode, ManifestSecret, SecretResponse, SecretState, SecretView,
    SecretsResponse, SetSecretRequest, UnixTime,
};
use stratum_signer::client::ClientError;
use stratum_signer::wire::{codes as signer_codes, SetSecretWire};
use stratum_store::{Mutation, SecretChange, SecretRecord, SecretRecordState, StoredResponse};

use super::{
    authenticate_read, check_node, from_stored, installation_in_path, json, manifest_of, owned,
    posted, signer_of, stored_json, Answer, ApiError, Posted, Refusal,
};
use crate::server::App;

/// The view of one declared secret, with the row's state.
fn view(declared: &ManifestSecret, row: Option<&SecretRecord>) -> SecretView {
    let (state, set_at) = match row.map(|row| (row.state(), row.set_at())) {
        Some((SecretRecordState::Set, set_at)) => (SecretState::Set, set_at),
        Some((SecretRecordState::Missing, _)) => (SecretState::Missing, None),
        _ => (SecretState::Unset, None),
    };
    SecretView {
        name: declared.name.clone(),
        required: declared.required,
        description: declared.description.clone(),
        state,
        set_at,
    }
}

fn undeclared() -> Refusal {
    Refusal::Api(ApiError::coded(
        ErrorCode::SECRET_UNDECLARED,
        "the application's manifest does not declare this secret",
    ))
}

/// What the signer's refusal means to the member. The signer's messages
/// are fixed and say nothing about its identity or its records, and these
/// say no more.
fn signer_refusal(err: &ClientError) -> Refusal {
    match err {
        ClientError::Refused { code, .. } if code == signer_codes::SECRET_INVALID => {
            Refusal::Api(ApiError::coded(
                ErrorCode::SECRET_INVALID,
                "the signer did not accept the secret",
            ))
        }
        ClientError::Refused { code, .. } if code == signer_codes::PAYLOAD_TOO_LARGE => {
            Refusal::Api(ApiError::coded(
                ErrorCode::SECRET_INVALID,
                "the secret request is too large for the signer",
            ))
        }
        ClientError::Refused { code, .. } if code == signer_codes::SECRET_STALE => {
            Refusal::Api(ApiError::coded(
                ErrorCode::SECRET_STALE,
                "a request signed later is stored for this secret",
            ))
        }
        other => {
            tracing::warn!(error = %other, "the signer could not take a secret request");
            Refusal::signer_unavailable("the signer did not take the secret request")
        }
    }
}

/// `GET /api/v1/installations/{id}/secrets`.
pub(super) fn list(app: &App, ctx: &super::RequestCtx, now: UnixTime) -> Answer {
    let id = installation_in_path(ctx, "/secrets")?;
    let (manifest, rows) = {
        let core = app.core();
        let (signer, generation) = authenticate_read(&core.store, ctx, now)?;
        let installation = owned(&core.store, &id, signer, generation)?;
        let manifest = manifest_of(&core.store, installation.application_id())?
            .ok_or_else(|| Refusal::Api(ApiError::not_found()))?;
        (manifest, core.store.installation_secrets(&id)?)
    };
    // The signer is asked with no lock held.
    let recipient_event = app.signer.secret_recipient().map_err(|err| {
        tracing::warn!(error = %err, "the signer could not sign the secret recipient");
        Refusal::signer_unavailable("the signer could not state the secret recipient")
    })?;
    let recipient = recipient_event.content().to_owned();
    let secrets = manifest
        .secrets
        .iter()
        .map(|declared| {
            view(
                declared,
                rows.iter().find(|row| row.name() == declared.name),
            )
        })
        .collect();
    Ok(json(
        StatusCode::OK,
        &SecretsResponse {
            secrets,
            recipient,
            recipient_event,
        },
    ))
}

/// The store's read-only checks of a secret change, run before the signer is
/// asked (see `Store::precheck_secret_change`).
fn precheck(
    app: &App,
    mutation: &Mutation,
    id: &str,
    name: &str,
    change: SecretChange,
) -> Result<Option<StoredResponse>, Refusal> {
    app.core()
        .store
        .precheck_secret_change(mutation, id, name, change)
        .map_err(super::installation_error)
}

/// `POST /api/v1/installations/{id}/secret`.
pub(super) fn set(app: &App, ctx: &super::RequestCtx, now: UnixTime) -> Answer {
    let id = installation_in_path(ctx, "/secret")?;
    let signer = signer_of(ctx, now)?;
    let _owner = app.owners().blocking_lock(signer);
    let Posted { mutation, request } = {
        let core = app.core();
        match posted::<SetSecretRequest>(&core.store, ctx, now, |r| r.operation_id.clone())? {
            Ok(posted) => posted,
            Err(stored) => return Ok(from_stored(stored)),
        }
    };
    check_node(app, &request.node)?;
    let declared = {
        let core = app.core();
        let member = core
            .store
            .member(signer)?
            .ok_or_else(|| ApiError::forbidden("signer is not an active member"))?;
        let installation = owned(&core.store, &id, signer, member.generation())?;
        let manifest = manifest_of(&core.store, installation.application_id())?
            .ok_or_else(|| Refusal::Api(ApiError::not_found()))?;
        manifest
            .secrets
            .into_iter()
            .find(|declared| declared.name == request.name)
            .ok_or_else(undeclared)?
    };
    // What the record call would refuse is found before the signer is
    // changed: a finished operation, a conflicting operation ID, an
    // installation that is no longer open and an owner who is not active.
    if let Some(stored) = precheck(app, &mutation, &id, &request.name, SecretChange::Set)? {
        return Ok(from_stored(stored));
    }
    // The exact bytes the member signed. A body that is not UTF-8 is not a
    // JSON text and was refused when it was parsed.
    let body = ctx
        .body
        .as_deref()
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .ok_or_else(|| ApiError::bad_request("the body is not text"))?;
    let authorization = ctx
        .authorization
        .as_deref()
        .ok_or_else(|| ApiError::unauthorized("a signed request is required"))?;
    let answer = app
        .signer
        .set_secret(&SetSecretWire {
            installation: id.clone(),
            authorization: authorization.to_owned(),
            body: body.to_owned(),
        })
        .map_err(|err| signer_refusal(&err))?;
    let outcome = {
        let mut core = app.core();
        core.store
            .record_secret_set(&mutation, &id, &request.name, &answer.event_id, |row| {
                stored_json(
                    StatusCode::OK,
                    &SecretResponse {
                        secret: view(&declared, Some(row)),
                    },
                )
            })
            .map_err(super::installation_error)?
    };
    tracing::info!(installation = %id, owner = %signer, name = %request.name, "secret set");
    Ok(from_stored(outcome.into_response()))
}

/// `POST /api/v1/installations/{id}/secret-delete`.
pub(super) fn delete(app: &App, ctx: &super::RequestCtx, now: UnixTime) -> Answer {
    let id = installation_in_path(ctx, "/secret-delete")?;
    let signer = signer_of(ctx, now)?;
    let _owner = app.owners().blocking_lock(signer);
    let Posted { mutation, request } = {
        let core = app.core();
        match posted::<DeleteSecretRequest>(&core.store, ctx, now, |r| r.operation_id.clone())? {
            Ok(posted) => posted,
            Err(stored) => return Ok(from_stored(stored)),
        }
    };
    check_node(app, &request.node)?;
    let (declared, app_pk) = {
        let core = app.core();
        let member = core
            .store
            .member(signer)?
            .ok_or_else(|| ApiError::forbidden("signer is not an active member"))?;
        let installation = owned(&core.store, &id, signer, member.generation())?;
        let manifest = manifest_of(&core.store, installation.application_id())?
            .ok_or_else(|| Refusal::Api(ApiError::not_found()))?;
        let declared = manifest
            .secrets
            .into_iter()
            .find(|declared| declared.name == request.name)
            .ok_or_else(undeclared)?;
        (declared, installation.app_pk())
    };
    if let Some(stored) = precheck(app, &mutation, &id, &request.name, SecretChange::Delete)? {
        return Ok(from_stored(stored));
    }
    // An installation whose key does not exist yet holds nothing at the
    // signer.
    if let Some(pk) = app_pk {
        app.signer
            .delete_secret(&pk, &request.name)
            .map_err(|err| signer_refusal(&err))?;
    }
    let outcome = {
        let mut core = app.core();
        core.store
            .record_secret_deleted(&mutation, &id, &request.name, |row| {
                stored_json(
                    StatusCode::OK,
                    &SecretResponse {
                        secret: view(&declared, Some(row)),
                    },
                )
            })
            .map_err(super::installation_error)?
    };
    tracing::info!(installation = %id, owner = %signer, name = %request.name, "secret deleted");
    Ok(from_stored(outcome.into_response()))
}
