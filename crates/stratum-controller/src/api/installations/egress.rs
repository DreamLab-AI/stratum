//! The member's egress view (Step 4f, slice 3):
//! `GET /api/v1/installations/{id}/egress`.
//!
//! It answers what the member consented to, what a lease of the
//! installation may reach now (the consented set within the manifest, the
//! administrator's approval and the node's switch), the secret names the
//! consent covered, and the bytes their jobs carried today. For an
//! installation still waiting for consent it also answers what the node
//! would offer now, which is how a client reads the terms again after
//! `terms_changed`. Nothing here can be written.

use axum::http::StatusCode;
use stratum_node_core::{egress_in_force, InstallationEgressView, Sha256Digest, UnixTime};
use stratum_store::{InstallationState, SECS_PER_DAY};

use stratum_node_config::Config;
use stratum_node_core::{EgressApproval, EgressTerms};
use stratum_store::Store;

use super::{authenticate_read, installation_in_path, json, owned, Answer, ApiError, Refusal};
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
        EgressApproval {
            external: store.application_egress_external(application)?,
        },
        node_egress(config, tracker),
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
    let in_force = egress_in_force(terms.destinations(), &consented);
    let offered = (installation.state() == InstallationState::PendingConsent && !terms.is_empty())
        .then(|| terms.offered());
    let bytes_today = core
        .store
        .egress_day_bytes(signer, now.as_secs() / SECS_PER_DAY)?;
    let view = InstallationEgressView {
        consented,
        in_force,
        secrets: consent
            .as_ref()
            .map(|consent| consent.secrets.clone())
            .unwrap_or_default(),
        offered,
        terms_sha256: consent
            .as_ref()
            .map(|consent| Sha256Digest::from_bytes(consent.terms_sha256)),
        bytes_today,
        day_limit_bytes: config.egress_bytes_per_tenant_day(),
    };
    drop(core);
    Ok(json(StatusCode::OK, &view))
}

/// The node's own computation of the egress terms at a consent, from the
/// rows the store read in the consent's transaction: what the member's hash
/// is compared with, and what is stored if it matches. A manifest that does
/// not read offers nothing.
pub(super) fn offer(
    inputs: &stratum_store::EgressInputs,
    node: EgressApproval,
    installation: stratum_node_core::InstallationId,
    application: stratum_node_core::ApplicationId,
) -> stratum_store::EgressOffer {
    let Ok(manifest) = crate::convert::manifest(&inputs.manifest_json) else {
        return stratum_store::EgressOffer::none();
    };
    let terms = terms_from(
        &manifest,
        EgressApproval {
            external: inputs.approved_external,
        },
        node,
        installation,
        application,
    );
    stratum_store::EgressOffer {
        destinations: terms.destinations().to_vec(),
        secrets: terms.secrets().to_vec(),
        terms_sha256: *terms.sha256().as_bytes(),
    }
}
