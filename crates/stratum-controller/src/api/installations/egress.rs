//! The member's egress view (Step 4f, slices 3 and 4):
//! `GET /api/v1/installations/{id}/egress`, and the member's second
//! consent, `POST /api/v1/installations/{id}/egress-consent`.
//!
//! The view answers what the member consented to, what a lease of the
//! installation may reach now (the consented set within the manifest, the
//! administrator's approval and the node's switch), the secret names the
//! consent covered, and the bytes their jobs carried today. For an
//! installation still waiting for consent it also answers what the node
//! would offer now, which is how a client reads the terms again after
//! `terms_changed`. For an `active` installation whose offer has **widened**
//! since the consent (the administrator approved more, or the node
//! switched a class on) it answers `reconsent: true` and the terms on
//! offer; nothing is widened until the member consents to exactly those
//! terms, by hash, at the second route. The view itself can write nothing.

use axum::http::StatusCode;
use stratum_node_core::{
    egress_in_force, egress_widens, lan_in_force, EgressConsented, InstallationEgressView,
    ReconsentRequest, Sha256Digest, UnixTime,
};
use stratum_store::{action, InstallationState, SECS_PER_DAY};

use stratum_node_config::Config;
use stratum_node_core::{EgressApproval, EgressTerms};
use stratum_store::Store;

use super::{
    authenticate_read, installation_error, installation_in_path, json, owned, posted, signer_of,
    stored_json, Answer, ApiError, Posted, Refusal,
};
use crate::egress::{node_egress, terms_from, EgressTracker};
use crate::server::App;

/// The terms the node offers a member for `installation` of
/// `application`, from the rows, the running configuration and the
/// tracker: what a consent must have been shown.
pub(super) fn terms_of(
    store: &Store,
    config: &Config,
    tracker: &EgressTracker,
    installation: &str,
    application: &str,
) -> Result<EgressTerms, Refusal> {
    let row = store
        .application(application)?
        .ok_or_else(ApiError::not_found)?;
    let manifest = crate::convert::manifest(row.manifest_json())?;
    Ok(terms_from(
        &manifest,
        store.application_egress_approval(application)?,
        node_egress(config, tracker),
        config,
        crate::convert::installation_id(installation)?,
        crate::convert::application_id(application)?,
    ))
}

/// `GET /api/v1/installations/{id}/egress`.
pub(super) fn show(app: &App, ctx: &super::RequestCtx, now: UnixTime) -> Answer {
    let id = installation_in_path(ctx, "/egress")?;
    let core = app.core();
    let (signer, generation) = authenticate_read(&core.store, ctx, now)?;
    let installation = owned(&core.store, &id, signer, generation)?;
    let config = core.runtime.running.config();
    let consent = core.store.installation_egress(&id)?;
    let terms = terms_of(
        &core.store,
        config,
        app.egress(),
        &id,
        installation.application_id(),
    )?;
    let consented = consent
        .as_ref()
        .map(|consent| consent.destinations.clone())
        .unwrap_or_default();
    let consented_lan = consent
        .as_ref()
        .map(|consent| consent.lan.clone())
        .unwrap_or_default();
    let actuates_consented = consent.as_ref().is_some_and(|consent| consent.actuates);
    let in_force = egress_in_force(terms.destinations(), &consented);
    let in_force_lan = lan_in_force(terms.lan(), &consented_lan);
    let actuates_in_force = terms.actuates() && actuates_consented;
    // What the node offers, by class, as the widening test reads it.
    let offer = stratum_node_core::EgressOffered {
        external: terms.destinations().to_vec(),
        lan: terms.lan().to_vec(),
        actuates: terms.actuates(),
    };
    let widened = installation.state() == InstallationState::Active
        && egress_widens(
            &offer,
            &EgressConsented {
                external: &consented,
                lan: &consented_lan,
                actuates: actuates_consented,
            },
        );
    let offered = ((installation.state() == InstallationState::PendingConsent
        && !terms.is_empty())
        || widened)
        .then(|| terms.offered());
    let bytes_today = core
        .store
        .egress_day_bytes(signer, now.as_secs() / SECS_PER_DAY)?;
    let view = InstallationEgressView {
        consented,
        in_force,
        consented_lan,
        in_force_lan,
        actuates_consented,
        actuates_in_force,
        secrets: consent
            .as_ref()
            .map(|consent| consent.secrets.clone())
            .unwrap_or_default(),
        offered,
        reconsent: widened,
        terms_sha256: consent
            .as_ref()
            .map(|consent| Sha256Digest::from_bytes(consent.terms_sha256)),
        bytes_today,
        day_limit_bytes: config.egress_bytes_per_tenant_day(),
    };
    drop(core);
    Ok(json(StatusCode::OK, &view))
}

/// `POST /api/v1/installations/{id}/egress-consent`: the member consents
/// again, to the terms the node offers **now**, of an installation that is
/// already `active`. The body carries the hash the client computed from
/// what it showed the member; the node computes its own offer in the
/// transaction, compares in constant time and stores its own computation
/// in place of the earlier consent. A hash that differs, or an offer that
/// is empty, is 409 `terms_changed` with nothing written.
pub(super) fn reconsent(app: &App, ctx: &super::RequestCtx, now: UnixTime) -> Answer {
    let id = installation_in_path(ctx, "/egress-consent")?;
    let signer = signer_of(ctx, now)?;
    let owner = app.owners().blocking_lock(signer);
    let mut core = app.core();
    let Posted { mutation, request } =
        match posted::<ReconsentRequest>(&core.store, ctx, now, |r| r.operation_id.clone())? {
            Ok(posted) => posted,
            Err(stored) => return Ok(super::from_stored(stored)),
        };
    let generation = core
        .store
        .member(signer)?
        .map(|m| m.generation())
        .ok_or_else(|| ApiError::forbidden("signer is not an active member"))?;
    let installation = owned(&core.store, &id, signer, generation)?;
    let config = core.runtime.running.config().clone();
    let node = node_egress(&config, app.egress());
    let installation_wire = crate::convert::installation_id(&id)?;
    let application_wire = crate::convert::application_id(installation.application_id())?;
    let outcome = core
        .store
        .reconsent_installation_egress(
            &mutation,
            &id,
            *request.egress_terms_sha256.as_bytes(),
            |inputs| offer(inputs, node, &config, installation_wire, application_wire),
            |record| {
                stored_json(
                    StatusCode::OK,
                    &stratum_node_core::ReconsentResponse {
                        terms_sha256: Sha256Digest::from_bytes(record.terms_sha256),
                    },
                )
            },
        )
        .map_err(installation_error)?;
    if let stratum_store::Outcome::Fresh { .. } = &outcome {
        tracing::info!(installation = %id, owner = %signer, action = action::INSTALLATION_EGRESS_RECONSENTED, "egress consent renewed");
    }
    drop(core);
    drop(owner);
    Ok(super::from_stored(outcome.into_response()))
}

/// The node's own computation of the egress terms at a consent, from the
/// rows the store read in the consent's transaction: what the member's hash
/// is compared with, and what is stored if it matches. A manifest that does
/// not read offers nothing.
pub(super) fn offer(
    inputs: &stratum_store::EgressInputs,
    node: EgressApproval,
    config: &Config,
    installation: stratum_node_core::InstallationId,
    application: stratum_node_core::ApplicationId,
) -> stratum_store::EgressOffer {
    let Ok(manifest) = crate::convert::manifest(&inputs.manifest_json) else {
        return stratum_store::EgressOffer::none();
    };
    let terms = terms_from(
        &manifest,
        inputs.approval,
        node,
        config,
        installation,
        application,
    );
    stratum_store::EgressOffer {
        destinations: terms.destinations().to_vec(),
        lan: terms.lan().to_vec(),
        actuates: terms.actuates(),
        secrets: terms.secrets().to_vec(),
        terms_sha256: *terms.sha256().as_bytes(),
    }
}
