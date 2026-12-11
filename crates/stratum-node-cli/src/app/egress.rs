//! Approved egress, the member's side (Step 4f, slice 3): reading the
//! terms the node offers, recomputing their hash, printing them and
//! sending **only the client's own hash** at consent; and `stratum app
//! egress`.
//!
//! # The consent binds what the node enforces
//!
//! The node answers a create with the destinations, the secret names and
//! its hash of them. This client does not trust that hash and does not echo
//! it: it rebuilds the terms from the destinations and names it is about to
//! show ([`OfferedEgress::terms`]), computes the hash itself, refuses (exit
//! 67, before anything is written) if the node's hash is not the same, and
//! refuses if the node offers a destination the application's manifest
//! does not declare, or secret names other than the manifest's. The
//! consent then carries the client's hash and nothing else. The node
//! recomputes the terms from its own rows when the consent arrives and
//! answers `terms_changed` (exit 67) when they differ, and the set it
//! enforces is the one it computed, so a request that adds a destination
//! changes nothing that is enforced.
//!
//! What this cannot defend: a node whose controller is compromised can show
//! the member one list and enforce another, because the controller writes
//! the egress service's view. The member consents to what the node says it
//! will do; the administrator and the operator are trusted to run the node
//! as described (see [`EGRESS_STATEMENT`]).

use serde_json::json;
use stratum_node_core::{
    ApplicationId, EgressTerms, InstallationEgressView, InstallationId, Manifest, OfferedEgress,
};

use super::{Tenant, INSTALLATIONS};
use crate::error::CliError;
use crate::exit;
use crate::origin::GateTarget;
use crate::output::sanitize;
use crate::session::Session;

/// What `app install` prints about an application with approved egress,
/// before it asks.
///
/// # Examples
///
/// ```
/// assert!(stratum_node_cli::EGRESS_STATEMENT.contains("whatever it can read"));
/// ```
pub const EGRESS_STATEMENT: &str = "While it runs, this application's job can send whatever it \
     can read, the secrets you set for it included, to exactly these destinations, and to no \
     others. The node's controller decides what the egress service allows, and the node's \
     operator can read the traffic's metadata and the job's memory; Stratum states this and \
     does not prevent it. Nothing is stored on this machine about it.";

/// Recomputes the terms the node offered for `installation` of
/// `application` and checks them against the manifest the client holds.
///
/// # Errors
///
/// [`CliError::TermsChanged`] when the node's hash is not the one this
/// client computes from what it was shown, when a destination is not one
/// the manifest declares, or when the secret names are not the manifest's.
pub(super) fn check_offered(
    offered: &OfferedEgress,
    installation: InstallationId,
    application: ApplicationId,
    manifest: &Manifest,
) -> Result<EgressTerms, CliError> {
    let terms = offered.terms(installation, application);
    if terms.sha256() != offered.terms_sha256 {
        return Err(CliError::TermsChanged(
            "the node's hash of the egress terms is not the hash of the terms it sent; nothing \
             was written"
                .to_owned(),
        ));
    }
    let declared = manifest
        .egress
        .as_ref()
        .map(|egress| egress.external.as_slice())
        .unwrap_or_default();
    if let Some(extra) = terms
        .destinations()
        .iter()
        .find(|destination| !declared.contains(destination))
    {
        return Err(CliError::TermsChanged(format!(
            "the node offers the destination {extra}, which the application's manifest does not \
             declare; nothing was written"
        )));
    }
    let mut names: Vec<&str> = manifest
        .secrets
        .iter()
        .map(|secret| secret.name.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    if terms.secrets().iter().map(String::as_str).ne(names) {
        return Err(CliError::TermsChanged(
            "the secret names the node offers are not the ones the application's manifest \
             declares; nothing was written"
                .to_owned(),
        ));
    }
    Ok(terms)
}

/// The lines `app install` prints for terms: the destinations, the secret
/// names, the statement and the hash.
pub(super) fn preview(terms: &EgressTerms) -> Vec<String> {
    let mut lines = vec!["egress: this application may connect to:".to_owned()];
    lines.extend(
        terms
            .destinations()
            .iter()
            .map(|destination| format!("  {}", sanitize(&destination.to_string()))),
    );
    if terms.secrets().is_empty() {
        lines.push("secrets it may be given: none".to_owned());
    } else {
        lines.push(format!(
            "secrets it may be given: {}",
            terms
                .secrets()
                .iter()
                .map(|name| sanitize(name))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    lines.push(EGRESS_STATEMENT.to_owned());
    lines.push(format!("egress terms sha256: {}", terms.sha256()));
    lines
}

/// The lines of `app egress`.
fn describe(view: &InstallationEgressView) -> Vec<String> {
    let list = |what: &str, items: &[stratum_node_core::EgressDestination]| {
        if items.is_empty() {
            format!("{what}: none")
        } else {
            format!(
                "{what}: {}",
                items
                    .iter()
                    .map(|d| sanitize(&d.to_string()))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    };
    let mut lines = vec![
        list("consented", &view.consented),
        list("in force now", &view.in_force),
    ];
    if let Some(offered) = &view.offered {
        lines.push(list(
            "offered now (not yet consented)",
            &offered.destinations,
        ));
        lines.push(format!("offered terms sha256: {}", offered.terms_sha256));
    }
    if let Some(hash) = &view.terms_sha256 {
        lines.push(format!("consented terms sha256: {hash}"));
    }
    lines.push(format!(
        "carried today: {} of {} bytes",
        view.bytes_today, view.day_limit_bytes
    ));
    lines
}

impl Session {
    /// `stratum app egress <installation>`: what the member consented to,
    /// what a job of the installation may reach now, the secret names the
    /// consent covered and the bytes carried today. Signed.
    ///
    /// Exits 68 (`egress_disabled`) when the member consented to
    /// destinations and none is in force now: the node's switch is off, the
    /// administrator withdrew the approval, or the manifest no longer lists
    /// them. The list was printed.
    ///
    /// # Errors
    ///
    /// Key, transport, protocol and server errors.
    pub fn app_egress(
        &self,
        target: &GateTarget,
        installation: &InstallationId,
    ) -> Result<u8, CliError> {
        self.with_tenant(target, |tenant: &Tenant<'_>| {
            let (view, _raw): (InstallationEgressView, _) =
                tenant.get(&format!("{INSTALLATIONS}/{installation}/egress"))?;
            let disabled = !view.consented.is_empty() && view.in_force.is_empty();
            self.output().json(&json!({
                "installation": installation,
                "egress": view,
                "disabled": disabled,
            }))?;
            self.output()
                .line(&format!("installation: {installation}"))?;
            for line in describe(&view) {
                self.output().line(&line)?;
            }
            Ok(if disabled {
                exit::EGRESS_DISABLED
            } else {
                exit::OK
            })
        })
    }
}
