//! `stratum steward invite` (forum tier): a steward, a key the node lists in
//! `membership.stewards`, issues an invitation through the gate's steward
//! route, within the node's free capacity.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value as Json};
use stratum_node_core::{DidNostr, InvitationId, OperationId};

use crate::client::MAX_RESPONSE_BYTES;
use crate::error::CliError;
use crate::exit;
use crate::gate::{GateClient, Request, Route, JSON};
use crate::origin::GateTarget;
use crate::output::sanitize;
use crate::session::{operation_id, to_body, Session};
use crate::wire::NoticeResponse;

/// `GET` route: the node's identity and admission notice, unsigned.
const NOTICE: &str = "/api/v1/admission/notice";

/// `POST` route: a steward's invitation.
pub const STEWARD_INVITATIONS: &str = "/api/v1/steward/invitations";

/// The longest lifetime a steward may ask for: seven days, the most
/// `membership.steward_invitation_ttl_secs` allows. The node refuses one
/// above its own setting with 400.
pub const MAX_STEWARD_INVITATION_LIFETIME: Duration = Duration::from_secs(604_800);

/// Options for [`Session::steward_invite`].
#[derive(Debug, Clone)]
pub struct StewardInviteOptions {
    /// The identity invited (`<subject>`).
    pub subject: DidNostr,
    /// The invitation's lifetime (`--expires-in`); the node's
    /// `membership.steward_invitation_ttl_secs` when `None`.
    pub expires_in: Option<Duration>,
    /// The operation ID; random when `None`.
    pub operation_id: Option<String>,
    /// Refuse unless the node's notice names this node DID
    /// (`--expect-node`).
    pub expect_node: Option<DidNostr>,
}

#[derive(Debug, Serialize)]
struct StewardRequest<'a> {
    node: DidNostr,
    operation_id: &'a OperationId,
    subject: DidNostr,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_in: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct StewardResponse {
    invitation: InvitationId,
    subject: DidNostr,
    expires_at: u64,
    origin: String,
    node: DidNostr,
    join_url: String,
}

impl Session {
    /// `stratum steward invite <subject> --origin <url>`: issues an
    /// invitation for `subject` as a steward, signed with the key in
    /// `--key-file`, and prints the invitation and the join link
    /// `<origin>/#/join/<invitation>` the invitee opens.
    ///
    /// It reads the node's DID from the unsigned admission notice first,
    /// then sends one signed `POST` to the steward route. The answer must
    /// name the subject, the node and the origin asked for, and the join
    /// link must be built from them. The key is never printed, and the
    /// `Authorization` value is withheld from every message.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] for a lifetime over seven days or under one
    /// second, [`CliError::Refused`] when the node or the answer names
    /// another node, origin or subject, and key, transport, protocol and
    /// server errors: `forbidden` (the key is not a steward), `no_capacity`
    /// (exit [`exit::NO_CAPACITY`]), `self_invitation` (exit
    /// [`exit::SELF_INVITATION`]), `subject_removed` (exit
    /// [`exit::SUBJECT_REMOVED`]), `subject_is_member` (exit
    /// [`exit::SUBJECT_IS_MEMBER`]), `invitations_disabled`,
    /// `workspace_present`, `bad_request` (a lifetime
    /// over the node's setting), `too_many_requests`, `unauthorized`.
    pub fn steward_invite(
        &self,
        target: &GateTarget,
        options: &StewardInviteOptions,
    ) -> Result<u8, CliError> {
        if let Some(lifetime) = options.expires_in {
            if lifetime > MAX_STEWARD_INVITATION_LIFETIME || lifetime.is_zero() {
                return Err(CliError::Usage(
                    "--expires-in must be between 1 second and 7 days".to_owned(),
                ));
            }
        }
        let operation_id = operation_id(options.operation_id.as_deref())?;
        let key = self.key()?;
        let gate = GateClient::new(target.clone())?;
        let origin = target.origin().as_str();
        let (notice, _raw): (NoticeResponse, Json) = gate
            .fetch(&Request::new("GET", NOTICE, JSON), None, MAX_RESPONSE_BYTES)?
            .into_json(Route::Admission)?;
        if notice.origin != origin {
            return Err(CliError::Refused(format!(
                "the node reports its origin as {}, not {origin}",
                sanitize(&notice.origin)
            )));
        }
        if let Some(expected) = options.expect_node {
            if notice.node != expected {
                return Err(CliError::Refused(format!(
                    "the node at this origin is {}, not {expected}",
                    notice.node
                )));
            }
        }
        self.output().note(&format!(
            "operation id: {operation_id} (to retry after a lost response, pass --operation-id {operation_id})"
        ))?;
        let body = to_body(&StewardRequest {
            node: notice.node,
            operation_id: &operation_id,
            subject: options.subject,
            expires_in: options.expires_in.map(|d| d.as_secs()),
        })?;
        let (issued, _raw): (StewardResponse, Json) = gate
            .fetch(
                &Request::new("POST", STEWARD_INVITATIONS, JSON).with_body(&body, JSON),
                Some(&key),
                MAX_RESPONSE_BYTES,
            )?
            .into_json(Route::Admission)?;
        if issued.subject != options.subject || issued.node != notice.node {
            return Err(CliError::Refused(format!(
                "the node issued an invitation for {} on {}, not for {} on {}",
                issued.subject, issued.node, options.subject, notice.node
            )));
        }
        let join_url = format!("{origin}/#/join/{}", issued.invitation);
        if issued.origin != origin || issued.join_url != join_url {
            return Err(CliError::Refused(format!(
                "the node's join link is {}, not {join_url}",
                sanitize(&issued.join_url)
            )));
        }
        self.output().json(&json!({
            "operation_id": operation_id.as_str(),
            "invitation": issued.invitation,
            "subject": issued.subject,
            "expires_at": issued.expires_at,
            "origin": origin,
            "node": issued.node,
            "join_url": join_url,
        }))?;
        self.output()
            .line(&format!("invitation: {}", issued.invitation))?;
        self.output()
            .line(&format!("subject: {}", issued.subject))?;
        self.output()
            .line(&format!("expires at: {} (unix time)", issued.expires_at))?;
        self.output().line(&format!("node: {}", issued.node))?;
        self.output().line(
            "the invitee opens this link with a signing extension holding their key, or runs \
             `stratum join` with the invitation and node above:",
        )?;
        self.output().line(&format!("  {join_url}"))?;
        Ok(exit::OK)
    }
}
