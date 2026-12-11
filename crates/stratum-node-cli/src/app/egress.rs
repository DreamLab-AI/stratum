//! Approved egress, the member's side (Step 4f, slices 3 and 4): reading the
//! terms the node offers, recomputing their hash, printing them and
//! sending **only the client's own hash** at consent; and `stratum app
//! egress`, and `stratum app egress-consent` for the second consent that a
//! widened approval needs.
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
    ApplicationId, Catalogue, EgressTerms, InstallationEgressView, InstallationId, Manifest,
    OfferedEgress, OperationId, ReconsentRequest, ReconsentResponse, Sha256Digest,
};

use super::{Tenant, CATALOGUE, INSTALLATIONS};
use crate::error::CliError;
use crate::exit;
use crate::origin::GateTarget;
use crate::output::sanitize;
use crate::session::{to_body, Confirmation, Session};

type Json = serde_json::Value;

/// What `app install` prints about an application with approved egress,
/// before it asks: [`stratum_node_core::EGRESS_STATEMENT`], which the
/// node's terms hash covers, so the words printed are the words consented
/// to.
///
/// # Examples
///
/// ```
/// assert!(stratum_node_cli::EGRESS_STATEMENT.contains("whatever it can read"));
/// ```
pub use stratum_node_core::EGRESS_STATEMENT;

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
    let declared_lan = manifest
        .egress
        .as_ref()
        .map(|egress| egress.lan.as_slice())
        .unwrap_or_default();
    if let Some(extra) = terms
        .lan()
        .iter()
        .find(|destination| !declared_lan.contains(destination))
    {
        return Err(CliError::TermsChanged(format!(
            "the node offers the LAN destination {extra}, which the application's manifest does \
             not declare; nothing was written"
        )));
    }
    if terms.actuates()
        && !manifest
            .egress
            .as_ref()
            .is_some_and(|egress| egress.actuates)
    {
        return Err(CliError::TermsChanged(
            "the node says the application acts on something outside the node, which its \
             manifest does not declare; nothing was written"
                .to_owned(),
        ));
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
    if !terms.lan().is_empty() {
        lines.push("on your local network (LAN):".to_owned());
        lines.extend(
            terms
                .lan()
                .iter()
                .map(|destination| format!("  {}", sanitize(&destination.to_string()))),
        );
    }
    if terms.actuates() {
        lines.push(
            "this application says it ACTS on something outside the node (it switches a device \
             or sends a message): consenting covers that"
                .to_owned(),
        );
    }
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
    fn list<T: ToString>(what: &str, items: &[T]) -> String {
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
    }
    let mut lines = vec![
        list("consented", &view.consented),
        list("in force now", &view.in_force),
    ];
    if !view.consented_lan.is_empty() || !view.in_force_lan.is_empty() {
        lines.push(list("consented (LAN)", &view.consented_lan));
        lines.push(list("in force now (LAN)", &view.in_force_lan));
    }
    if view.actuates_consented {
        lines.push(format!(
            "acts on something outside the node: consented, {}",
            if view.actuates_in_force {
                "in force now"
            } else {
                "not in force now"
            }
        ));
    }
    if let Some(offered) = &view.offered {
        lines.push(list(
            "offered now (not yet consented)",
            &offered.destinations,
        ));
        if !offered.lan.is_empty() {
            lines.push(list("offered now (LAN)", &offered.lan));
        }
        if offered.actuates {
            lines.push("offered now: acts on something outside the node".to_owned());
        }
        lines.push(format!("offered terms sha256: {}", offered.terms_sha256));
    }
    if view.reconsent {
        lines.push(
            "the node now offers more than you consented to, and nothing of it is in force: \
             `stratum app egress-consent` shows it and asks"
                .to_owned(),
        );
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

/// The operation ID of a second consent: derived from the installation, the
/// hash the node **holds now** and the hash of the terms it is to, so that
/// the same step is the same request (the node answers the stored response)
/// and any other step is another one. The held hash is part of it because
/// the same terms can be offered twice with a different consent in between
/// (consent to A, then to T2, then to T3, then T2 offered again): without it
/// the last would be taken for a resend of the first and nothing would be
/// written.
fn reconsent_operation_id(
    installation: &InstallationId,
    held: Option<&Sha256Digest>,
    terms: &Sha256Digest,
) -> Result<OperationId, CliError> {
    let held = held.map_or_else(|| "none".to_owned(), ToString::to_string);
    let digest = Sha256Digest::of(
        format!("stratum app egress-consent\n{installation}\n{held}\n{terms}").as_bytes(),
    )
    .to_hex();
    format!("reconsent-{}", &digest[..32])
        .parse()
        .map_err(|err| CliError::Local(format!("derived consent operation id: {err}")))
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

impl Session {
    /// `stratum app egress-consent <installation>`: the second consent. When
    /// the administrator has approved more for the application, or the node
    /// has switched a class on, since the member consented, nothing of it
    /// is in force until the member agrees to it. This command reads what
    /// the node offers now, checks it against the application's manifest
    /// and its own recomputation of the hash (exit 67 on a difference),
    /// prints the terms and the statement, asks, and sends **its own hash**.
    /// With nothing more offered it says so and changes nothing. Signed.
    ///
    /// # Errors
    ///
    /// [`CliError::TermsChanged`] (exit 67) when the node's terms do not
    /// match what it sent or the manifest, or the node answers
    /// `terms_changed`; [`CliError::NotConfirmed`]; key, transport,
    /// protocol and server errors.
    pub fn app_egress_consent(
        &self,
        target: &GateTarget,
        installation: &InstallationId,
        confirmation: Confirmation,
    ) -> Result<u8, CliError> {
        self.with_tenant(target, |tenant: &Tenant<'_>| {
            let (view, _raw): (InstallationEgressView, Json) =
                tenant.get(&format!("{INSTALLATIONS}/{installation}/egress"))?;
            let (Some(offered), true) = (&view.offered, view.reconsent) else {
                self.output().json(&json!({
                    "installation": installation,
                    "reconsent": false,
                }))?;
                return self
                    .output()
                    .line(&format!(
                        "installation {installation}: the node offers nothing beyond what you \
                         consented to"
                    ))
                    .map(|()| exit::OK);
            };
            let (installation_view, _raw) = tenant.installation(installation)?;
            let (catalogue, _raw): (Catalogue, Json) = tenant.get(CATALOGUE)?;
            let Some(entry) = catalogue
                .applications
                .iter()
                .find(|entry| entry.application == installation_view.application)
            else {
                return Err(CliError::Usage(format!(
                    "application {} is not in this node's catalogue, so its manifest cannot be \
                     checked against what the node offers",
                    installation_view.application
                )));
            };
            let terms = check_offered(
                offered,
                *installation,
                installation_view.application,
                &entry.manifest,
            )?;
            for line in preview(&terms) {
                self.output().line(&line)?;
            }
            let question = format!(
                "consent installation {installation} to these egress terms? Jobs of it can then \
                 reach everything listed above"
            );
            if !self.confirmed(&question, confirmation)? {
                return Err(CliError::NotConfirmed);
            }
            let operation =
                reconsent_operation_id(installation, view.terms_sha256.as_ref(), &terms.sha256())?;
            tenant.note_operation(&operation, "")?;
            let body = to_body(&ReconsentRequest {
                operation_id: operation.clone(),
                // The client's own hash of the terms it printed.
                egress_terms_sha256: terms.sha256(),
            })?;
            let answer: Result<(ReconsentResponse, Json), CliError> = tenant.post(
                &format!("{INSTALLATIONS}/{installation}/egress-consent"),
                &body,
            );
            let (answer, _raw) = match answer {
                Ok(answer) => answer,
                Err(CliError::Server { code, .. }) if code == "terms_changed" => {
                    return Err(CliError::TermsChanged(format!(
                        "the egress terms of installation {installation} are not the ones you \
                         were shown: nothing was consented. `stratum app egress {installation}` \
                         shows what the node offers now"
                    )));
                }
                Err(err) => return Err(err),
            };
            if answer.terms_sha256 != terms.sha256() {
                return Err(CliError::Refused(format!(
                    "the node holds terms with hash {} for installation {installation}, not the \
                     {} you were shown",
                    answer.terms_sha256,
                    terms.sha256()
                )));
            }
            self.output().json(&json!({
                "operation_id": operation.as_str(),
                "installation": installation,
                "reconsent": true,
                "terms_sha256": answer.terms_sha256,
            }))?;
            self.output().line(&format!(
                "installation {installation}: consented again; egress terms sha256 {}",
                answer.terms_sha256
            ))?;
            Ok(exit::OK)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SJ155: the operation of a second consent depends on the consent the
    /// node holds, so the sequence A, T2, T3, T2 has three different ones.
    #[test]
    fn sj155_the_second_consent_operation_depends_on_what_is_held() {
        let installation = InstallationId::from_bytes([1; 16]);
        let (a, t2, t3) = (
            Sha256Digest::of(b"a"),
            Sha256Digest::of(b"t2"),
            Sha256Digest::of(b"t3"),
        );
        let first = reconsent_operation_id(&installation, Some(&a), &t2).expect("an id");
        let second = reconsent_operation_id(&installation, Some(&t2), &t3).expect("an id");
        let third = reconsent_operation_id(&installation, Some(&t3), &t2).expect("an id");
        assert_ne!(first, third, "the same terms again are not a resend");
        assert_ne!(first, second);
        assert_ne!(second, third);
        // The same step sent again is the same operation.
        assert_eq!(
            first,
            reconsent_operation_id(&installation, Some(&a), &t2).expect("an id")
        );
        // No consent held is its own case.
        assert_ne!(
            reconsent_operation_id(&installation, None, &t2).expect("an id"),
            first
        );
        assert_ne!(
            reconsent_operation_id(&InstallationId::from_bytes([2; 16]), Some(&a), &t2)
                .expect("an id"),
            first
        );
    }
}
