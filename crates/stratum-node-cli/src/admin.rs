//! `stratum invite …` and `stratum member …`: the administrator's
//! membership commands on the loopback API.

use std::time::Duration;

use serde_json::{json, Value as Json};
use stratum_node_config::ConfigDocument;
use stratum_node_core::{DidNostr, InvitationId, MemberState};

use crate::client::Client;
use crate::error::CliError;
use crate::exit;
use crate::origin::{CanonicalOrigin, ConnectAddress, Scheme};
use crate::output::sanitize;
use crate::questions::member_action_question;
use crate::session::{check_expected_node, operation_id, readyz, to_body, Confirmation, Session};
use crate::views::{invitation_list_lines, member_list_lines};
use crate::wire::{
    ConfigResponse, InviteRequest, InviteResponse, MemberActionResponse, OperationRequest,
    RevokeResponse,
};

/// `POST` and `GET` route: invitations.
pub(crate) const INVITATIONS: &str = "/api/v1/invitations";
/// `GET` route: members.
pub(crate) const MEMBERS: &str = "/api/v1/members";
/// `GET` route: the effective configuration, for the default invitation
/// lifetime.
const CONFIG: &str = "/api/v1/config";

/// The longest invitation lifetime the node accepts: 30 days.
pub const MAX_INVITATION_LIFETIME: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// The connect address printed in the invitee's command line when none is
/// given: the gate's default loopback port.
const DEFAULT_GATE_CONNECT: &str = "127.0.0.1:7461";

/// Options for [`Session::invite_create`].
#[derive(Debug, Clone)]
pub struct InviteOptions {
    /// The identity invited (`<did>`).
    pub subject: DidNostr,
    /// The invitation's lifetime (`--expires-in`); the node's
    /// `membership.invitation_ttl_secs` when `None`.
    pub expires_in: Option<Duration>,
    /// The operation ID; random when `None`.
    pub operation_id: Option<String>,
    /// Refuse unless `/readyz` reports this node DID (`--expect-node`).
    pub expect_node: Option<DidNostr>,
    /// The gate address the invitee should connect to, printed in the
    /// `stratum join` command line (`--connect`); `127.0.0.1:7461` when `None`.
    /// Not used when the canonical origin is itself a loopback `http://`
    /// address.
    pub gate: Option<ConnectAddress>,
}

/// Parses a duration written as a whole number of seconds, or a number
/// followed by `s`, `m`, `h` or `d`.
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use stratum_node_cli::parse_duration;
///
/// assert_eq!(parse_duration("7d"), Ok(Duration::from_secs(7 * 86_400)));
/// assert_eq!(parse_duration("90m"), Ok(Duration::from_secs(5_400)));
/// assert_eq!(parse_duration("3600"), Ok(Duration::from_secs(3_600)));
/// assert!(parse_duration("1w").is_err());
/// ```
///
/// # Errors
///
/// A message naming the accepted forms when `text` is none of them.
pub fn parse_duration(text: &str) -> Result<Duration, String> {
    let fail = || format!("{text:?} is not a duration: use seconds, or a number with s, m, h or d");
    let (digits, unit) = match text.char_indices().last() {
        Some((index, c)) if c.is_ascii_alphabetic() => (&text[..index], c),
        _ => (text, 's'),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(fail());
    }
    let count: u64 = digits.parse().map_err(|_| fail())?;
    let scale: u64 = match unit {
        's' => 1,
        'm' => 60,
        'h' => 3_600,
        'd' => 86_400,
        _ => return Err(fail()),
    };
    count
        .checked_mul(scale)
        .map(Duration::from_secs)
        .ok_or_else(fail)
}

impl Session {
    /// `stratum invite create <did> [--expires-in <duration>]`: issues an
    /// invitation for one identity and prints its identifier, subject,
    /// expiry, the canonical origin and node DID, and the `stratum join`
    /// command line the invitee runs. Signed by the administrator.
    ///
    /// Without `--expires-in` the lifetime is the node's configured
    /// `membership.invitation_ttl_secs`, read from the effective
    /// configuration. The response must name the requested subject and the
    /// node `/readyz` reported.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] for a lifetime over 30 days or under one second,
    /// [`CliError::Refused`] when the response names another subject or
    /// node, and key, transport, protocol and server errors
    /// (`invitations_disabled` among them; `pod_data_present` and
    /// `workspace_present` for a key whose earlier pod data has not been
    /// purged, or whose earlier workspace slot has not been wiped).
    pub fn invite_create(&self, options: &InviteOptions) -> Result<u8, CliError> {
        if let Some(lifetime) = options.expires_in {
            if lifetime > MAX_INVITATION_LIFETIME || lifetime.is_zero() {
                return Err(CliError::Usage(
                    "--expires-in must be between 1 second and 30 days".to_owned(),
                ));
            }
        }
        let operation_id = operation_id(options.operation_id.as_deref())?;
        let key = self.key()?;
        let client = self.client()?;
        let ready = readyz(&client)?;
        check_expected_node(ready.node_did, options.expect_node.as_ref())?;
        // The configuration is read only when the lifetime is not given;
        // it also supplies `membership.max_tenants` for the D22 note.
        let (expires_in, max_tenants) = if let Some(lifetime) = options.expires_in {
            (lifetime.as_secs(), None)
        } else {
            let (ttl, max) = configured_membership(&client, &key)?;
            (ttl, Some(max))
        };
        self.output().note(&format!(
            "operation id: {operation_id} (to retry after a lost response, pass --operation-id {operation_id})"
        ))?;
        let body = to_body(&InviteRequest {
            node: ready.node_did,
            operation_id: &operation_id,
            subject: options.subject,
            expires_in,
        })?;
        let (invite, _raw): (InviteResponse, Json) =
            client.post(INVITATIONS, &body, Some(&key))?.into_json()?;
        if invite.subject != options.subject || invite.node != ready.node_did {
            return Err(CliError::Refused(format!(
                "the node issued an invitation for {} on {}, not for {} on {}",
                invite.subject, invite.node, options.subject, ready.node_did
            )));
        }
        let origin: CanonicalOrigin = invite.origin.parse().map_err(|err| {
            CliError::Protocol(format!(
                "the invitation names origin {}: {err}",
                sanitize(&invite.origin)
            ))
        })?;
        let command = join_command(
            &invite.invitation,
            &invite.node,
            &origin,
            options.gate.as_ref(),
        );
        self.output().json(&json!({
            "operation_id": operation_id.as_str(),
            "invitation": invite.invitation,
            "subject": invite.subject,
            "expires_at": invite.expires_at,
            "origin": origin.as_str(),
            "node": invite.node,
            "join_command": command,
        }))?;
        self.output()
            .line(&format!("invitation: {}", invite.invitation))?;
        self.output()
            .line(&format!("subject: {}", invite.subject))?;
        self.output()
            .line(&format!("expires at: {} (unix time)", invite.expires_at))?;
        self.output().line(&format!("origin: {origin}"))?;
        self.output().line(&format!("node: {}", invite.node))?;
        self.output()
            .line("the invitee runs, with their own key in --key-file or STRATUM_KEY_FILE:")?;
        self.output().line(&format!("  {command}"))?;
        if let Some(note) = hub_check_note(max_tenants) {
            self.output().note(&note)?;
        }
        Ok(exit::OK)
    }

    /// `stratum invite list`: lists invitations with their state. Signed.
    ///
    /// # Errors
    ///
    /// Key, transport, protocol and server errors.
    pub fn invite_list(&self) -> Result<u8, CliError> {
        let view = self.invitation_list_view()?;
        self.emit(&view.raw, &invitation_list_lines(&view.value))?;
        Ok(exit::OK)
    }

    /// `stratum invite revoke <invitation>`: revokes an invitation that is
    /// still `issued`. Signed.
    ///
    /// # Errors
    ///
    /// [`CliError::Refused`] when the response names another invitation or
    /// state, and key, transport, protocol and server errors.
    pub fn invite_revoke(
        &self,
        invitation: &InvitationId,
        operation_id_arg: Option<&str>,
    ) -> Result<u8, CliError> {
        let operation_id = operation_id(operation_id_arg)?;
        let key = self.key()?;
        let client = self.client()?;
        let ready = readyz(&client)?;
        let body = to_body(&OperationRequest {
            node: ready.node_did,
            operation_id: &operation_id,
        })?;
        let path = format!("{INVITATIONS}/{invitation}/revoke");
        let (revoked, _raw): (RevokeResponse, Json) =
            client.post(&path, &body, Some(&key))?.into_json()?;
        if revoked.invitation != *invitation || revoked.state != "revoked" {
            return Err(CliError::Refused(format!(
                "the node reports invitation {} as {}, not {invitation} as revoked",
                revoked.invitation,
                sanitize(&revoked.state)
            )));
        }
        self.output().json(&json!({
            "operation_id": operation_id.as_str(),
            "invitation": revoked.invitation,
            "state": "revoked",
        }))?;
        self.output()
            .line(&format!("invitation {invitation}: revoked"))?;
        Ok(exit::OK)
    }

    /// `stratum member list`: lists members with their state, pod URL and
    /// the last provisioning error, and the capacity in use. Signed.
    ///
    /// # Errors
    ///
    /// Key, transport, protocol and server errors.
    pub fn member_list(&self) -> Result<u8, CliError> {
        let view = self.member_list_view()?;
        self.emit(&view.raw, &member_list_lines(&view.value))?;
        Ok(exit::OK)
    }

    /// `stratum member repair <did> [--yes]`: runs provisioning again for a
    /// member, which restores a missing root ACL and leaves an existing one
    /// alone. Asks first. Signed.
    ///
    /// # Errors
    ///
    /// [`CliError::NotConfirmed`], [`CliError::Refused`] when the response
    /// names another member, and key, transport, protocol and server errors.
    pub fn member_repair(
        &self,
        member: &DidNostr,
        operation_id_arg: Option<&str>,
        confirmation: Confirmation,
    ) -> Result<u8, CliError> {
        self.member_action(member, "repair", operation_id_arg, confirmation)
    }

    /// `stratum member cancel <did> [--yes]`: cancels a `reserved` member,
    /// releasing its slot; the invitation stays used. Asks first. Signed.
    ///
    /// # Errors
    ///
    /// [`CliError::NotConfirmed`], [`CliError::Refused`] when the response
    /// names another member or a state other than `cancelled`, and key,
    /// transport, protocol and server errors.
    pub fn member_cancel(
        &self,
        member: &DidNostr,
        operation_id_arg: Option<&str>,
        confirmation: Confirmation,
    ) -> Result<u8, CliError> {
        self.member_action(member, "cancel", operation_id_arg, confirmation)
    }

    /// Repair or cancel.
    fn member_action(
        &self,
        member: &DidNostr,
        action: &str,
        operation_id_arg: Option<&str>,
        confirmation: Confirmation,
    ) -> Result<u8, CliError> {
        let operation_id = operation_id(operation_id_arg)?;
        let key = self.key()?;
        let client = self.client()?;
        let ready = readyz(&client)?;
        if !self.confirmed(&member_action_question(action, member), confirmation)? {
            return Err(CliError::NotConfirmed);
        }
        self.output().note(&format!(
            "operation id: {operation_id} (to retry after a lost response, pass --operation-id {operation_id})"
        ))?;
        let body = to_body(&OperationRequest {
            node: ready.node_did,
            operation_id: &operation_id,
        })?;
        let path = format!("{MEMBERS}/{}/{action}", member.to_hex());
        let (done, _raw): (MemberActionResponse, Json) =
            client.post(&path, &body, Some(&key))?.into_json()?;
        if done.did != *member || (action == "cancel" && done.state != MemberState::Cancelled) {
            return Err(CliError::Refused(format!(
                "the node reports {} as {} after {action}",
                done.did, done.state
            )));
        }
        self.output().json(&json!({
            "operation_id": operation_id.as_str(),
            "did": done.did,
            "state": done.state,
        }))?;
        self.output()
            .line(&format!("{}: {}", done.did, done.state))?;
        Ok(exit::OK)
    }
}

/// Reads `membership.invitation_ttl_secs` and `membership.max_tenants`
/// from the node's effective configuration.
fn configured_membership(
    client: &Client,
    key: &stratum_node_core::NostrSecretKey,
) -> Result<(u64, u32), CliError> {
    let (config, _raw): (ConfigResponse, Json) = client.get(CONFIG, Some(key))?.into_json()?;
    let document = ConfigDocument::parse(&config.text).map_err(|_| {
        CliError::Protocol("the node's configuration text does not parse".to_owned())
    })?;
    let config = document.config();
    Ok((
        u64::from(config.invitation_ttl_secs()),
        config.max_tenants(),
    ))
}

/// D22 (ruled 20 December 2026): a node may not admit a second member while
/// a node-shared hub server holds credentials. The hub is a host daemon the
/// node does not know about, so the node cannot refuse the admission; the
/// administrator is given the exact host command that checks it, with the
/// node's `membership.max_tenants` when it was read. Nothing when that is
/// 1, since then the node admits no second member.
fn hub_check_note(max_tenants: Option<u32>) -> Option<String> {
    let max = match max_tenants {
        Some(1) => return None,
        Some(n) => n.to_string(),
        None => "<membership.max_tenants>".to_owned(),
    };
    Some(format!(
        "D22: the node cannot see a hub on its host. If this host runs stratum-hub, check it \
         before the invitee joins, on the host as root (a node-shared hub server holding \
         credentials forbids a second member; stratum-host.sh check item 11 runs the same \
         check):\n  stratum-hub --check --config /etc/stratum/hub.toml --max-tenants {max}"
    ))
}

/// Builds the command line the invitee runs.
fn join_command(
    invitation: &InvitationId,
    node: &DidNostr,
    origin: &CanonicalOrigin,
    gate: Option<&ConnectAddress>,
) -> String {
    let origin_text = origin.as_str();
    let mut words = vec![
        "stratum".to_owned(),
        "join".to_owned(),
        "--invitation".to_owned(),
        invitation.to_string(),
        "--node".to_owned(),
        node.to_string(),
        "--origin".to_owned(),
        shell_word(&origin_text),
    ];
    let local_http = origin.scheme() == Scheme::Http
        && format!("http://{}", origin.authority())
            .parse::<crate::url::LoopbackUrl>()
            .is_ok();
    if gate.is_some() || !local_http {
        let connect = gate.map_or_else(
            || DEFAULT_GATE_CONNECT.to_owned(),
            ConnectAddress::authority,
        );
        words.push("--connect".to_owned());
        words.push(shell_word(&connect));
    }
    words.join(" ")
}

/// Quotes `word` for a POSIX shell when it holds anything but characters
/// every shell takes literally.
fn shell_word(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:/@%+=,".contains(&b));
    if plain {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A node that admits one tenant has no second member to refuse.
    #[test]
    fn the_d22_note_is_left_out_only_for_a_single_tenant_node() {
        assert_eq!(hub_check_note(Some(1)), None);
        assert!(hub_check_note(Some(2)).is_some_and(|n| n.ends_with("--max-tenants 2")));
        assert!(hub_check_note(None)
            .is_some_and(|n| n.ends_with("--max-tenants <membership.max_tenants>")));
    }

    #[test]
    fn durations_parse_in_four_units_only() {
        assert_eq!(parse_duration("45s"), Ok(Duration::from_secs(45)));
        assert_eq!(parse_duration("2h"), Ok(Duration::from_secs(7_200)));
        for bad in [
            "",
            "d",
            "-1d",
            "1.5d",
            "1 d",
            "1dd",
            "99999999999999999999d",
        ] {
            assert!(parse_duration(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_join_command_quotes_what_a_shell_would_read() {
        let invitation = InvitationId::from_bytes([1; 16]);
        let node =
            DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")
                .expect("key");
        let https: CanonicalOrigin = "https://pod.example".parse().expect("origin");
        let line = join_command(&invitation, &node, &https, None);
        assert!(
            line.ends_with("--origin https://pod.example --connect 127.0.0.1:7461"),
            "{line}"
        );
        let v6: CanonicalOrigin = "https://[::1]:9443".parse().expect("origin");
        let gate: ConnectAddress = "[::1]:7461".parse().expect("connect");
        let line = join_command(&invitation, &node, &v6, Some(&gate));
        assert!(
            line.contains("--origin 'https://[::1]:9443' --connect '[::1]:7461'"),
            "{line}"
        );
        let local: CanonicalOrigin = "http://127.0.0.1:7461".parse().expect("origin");
        let line = join_command(&invitation, &node, &local, None);
        assert!(!line.contains("--connect"), "{line}");
    }
}
