//! `stratum federation`: administrator commands for LAN node-to-node federation
//! (Step 4a).

use stratum_node_core::{
    AddPeerRequest, DidNostr, FederationDirection, FederationMessageList, FederationPeerView,
    OutboxMessageView, PeerList, ReleaseHoldRequest, ReleaseHoldResponse,
    SendFederationMessageRequest, WithdrawPeerRequest,
};

use crate::error::CliError;
use crate::exit;
use crate::output::sanitize;
use crate::session::{operation_id, readyz, to_body, Confirmation, Session};

const PEERS: &str = "/api/v1/federation/peers";
const MESSAGES: &str = "/api/v1/federation/messages";
const RELEASE: &str = "/api/v1/restore/release";

/// Options for [`Session::federation_peer_add`].
#[derive(Debug, Clone)]
pub struct FederationAddPeerOptions {
    /// The peer node DID (`did:nostr:<hex>`).
    pub peer: DidNostr,
    /// The `wss://` relay URL.
    pub relay_url: String,
    /// Allowed directions (`both`, `inbound`, `outbound`).
    pub directions: FederationDirection,
    /// Allowed inner rumor kinds.
    pub allowed_kinds: Vec<u16>,
    /// Optional explicit operation ID.
    pub operation_id: Option<String>,
    /// Confirmation mode (`--yes`).
    pub confirmation: Confirmation,
}

/// Options for [`Session::federation_send`].
#[derive(Debug, Clone)]
pub struct FederationSendOptions {
    /// Recipient peer node DID.
    pub peer: DidNostr,
    /// Plaintext content to wrap via NIP-59.
    pub content: String,
    /// Inner rumor kind (default 14).
    pub kind: u16,
    /// Optional recipient member DID.
    pub recipient_member: Option<DidNostr>,
    /// Optional explicit operation ID.
    pub operation_id: Option<String>,
    /// Confirmation mode (`--yes`).
    pub confirmation: Confirmation,
}

impl Session {
    /// `stratum federation peer add`: introduces or updates a trusted
    /// federation peer.
    ///
    /// # Errors
    ///
    /// Returns [`CliError`] if the node is unreachable, the key is missing,
    /// confirmation is declined, or the node refuses the request.
    pub fn federation_peer_add(&self, options: &FederationAddPeerOptions) -> Result<u8, CliError> {
        let op = operation_id(options.operation_id.as_deref())?;
        let key = self.key()?;
        let client = self.client()?;
        let ready = readyz(&client)?;
        let question = format!(
            "trust federation peer {} via {} ({})?",
            options.peer,
            sanitize(&options.relay_url),
            options.directions.as_str()
        );
        if !self.confirmed(&question, options.confirmation)? {
            return Err(CliError::NotConfirmed);
        }
        let body = to_body(&AddPeerRequest {
            node: ready.node_did,
            operation_id: op,
            peer: options.peer,
            relay_url: options.relay_url.clone(),
            directions: options.directions,
            allowed_kinds: options.allowed_kinds.clone(),
        })?;
        let (peer, raw): (FederationPeerView, serde_json::Value) =
            client.post(PEERS, &body, Some(&key))?.into_json()?;
        self.output().json(&raw)?;
        self.output().line(&format!(
            "peer {} {} {} ({})",
            peer.peer,
            peer.state.as_str(),
            sanitize(&peer.relay_url),
            peer.directions.as_str()
        ))?;
        Ok(exit::OK)
    }

    /// `stratum federation peer list`: lists configured federation peers.
    ///
    /// # Errors
    ///
    /// Returns [`CliError`] if the node is unreachable, the key is missing, or
    /// the request is refused.
    pub fn federation_peer_list(&self) -> Result<u8, CliError> {
        let key = self.key()?;
        let client = self.client()?;
        let (list, raw): (PeerList, serde_json::Value) =
            client.get(PEERS, Some(&key))?.into_json()?;
        self.output().json(&raw)?;
        self.output().line(&format!(
            "federation egress: {}",
            if list.egress_enabled {
                "enabled"
            } else {
                "disabled"
            }
        ))?;
        if list.peers.is_empty() {
            self.output().line("no federation peers configured")?;
            return Ok(exit::OK);
        }
        for peer in &list.peers {
            self.output().line(&format!(
                "{}  {}  {}  {}  kinds={:?}",
                peer.peer,
                peer.state.as_str(),
                peer.directions.as_str(),
                sanitize(&peer.relay_url),
                peer.allowed_kinds
            ))?;
        }
        Ok(exit::OK)
    }

    /// `stratum federation peer withdraw`: withdraws trust from a federation
    /// peer.
    ///
    /// # Errors
    ///
    /// Returns [`CliError`] if the node is unreachable, the key is missing,
    /// confirmation is declined, or the request is refused.
    pub fn federation_peer_withdraw(
        &self,
        peer: DidNostr,
        op_id: Option<&str>,
        confirmation: Confirmation,
    ) -> Result<u8, CliError> {
        let op = operation_id(op_id)?;
        let key = self.key()?;
        let client = self.client()?;
        let ready = readyz(&client)?;
        let question = format!("withdraw trust from federation peer {peer}?");
        if !self.confirmed(&question, confirmation)? {
            return Err(CliError::NotConfirmed);
        }
        let body = to_body(&WithdrawPeerRequest {
            node: ready.node_did,
            operation_id: op,
            peer,
        })?;
        let path = format!("{PEERS}/{}/withdraw", peer.to_hex());
        let (view, raw): (FederationPeerView, serde_json::Value) =
            client.post(&path, &body, Some(&key))?.into_json()?;
        self.output().json(&raw)?;
        self.output()
            .line(&format!("peer {} {}", view.peer, view.state.as_str()))?;
        Ok(exit::OK)
    }

    /// `stratum federation release-hold`: the administrator releases a
    /// restored node from its hold (Step 5, 5a), so it may open relay
    /// connections, take inbound wraps and answer federated requests.
    ///
    /// # Errors
    ///
    /// Returns [`CliError`] if the node is unreachable, the key is missing,
    /// confirmation is declined, the node is not held (409), or the request
    /// is refused.
    pub fn federation_release_hold(
        &self,
        op_id: Option<&str>,
        confirmation: Confirmation,
    ) -> Result<u8, CliError> {
        let op = operation_id(op_id)?;
        let key = self.key()?;
        let client = self.client()?;
        let ready = readyz(&client)?;
        let question = format!(
            "release the restore hold on node {}? Only once the original node is gone.",
            ready.node_did
        );
        if !self.confirmed(&question, confirmation)? {
            return Err(CliError::NotConfirmed);
        }
        let body = to_body(&ReleaseHoldRequest {
            node: ready.node_did,
            operation_id: op,
        })?;
        let (answer, raw): (ReleaseHoldResponse, serde_json::Value) =
            client.post(RELEASE, &body, Some(&key))?.into_json()?;
        self.output().json(&raw)?;
        self.output().line(&format!(
            "restore hold released (audit record {})",
            answer.audit_sequence
        ))?;
        Ok(exit::OK)
    }

    /// `stratum federation send`: wraps and queues an outbound NIP-59
    /// federation message to a trusted peer.
    ///
    /// # Errors
    ///
    /// Returns [`CliError`] if the node is unreachable, the key is missing,
    /// confirmation is declined, or the node refuses the send.
    pub fn federation_send(&self, options: &FederationSendOptions) -> Result<u8, CliError> {
        let op = operation_id(options.operation_id.as_deref())?;
        let key = self.key()?;
        let client = self.client()?;
        let ready = readyz(&client)?;
        let question = format!(
            "send kind {} federation message to {}?",
            options.kind, options.peer
        );
        if !self.confirmed(&question, options.confirmation)? {
            return Err(CliError::NotConfirmed);
        }
        let body = to_body(&SendFederationMessageRequest {
            node: ready.node_did,
            operation_id: op,
            peer: options.peer,
            kind: options.kind,
            content: options.content.clone(),
            recipient_member: options.recipient_member,
        })?;
        let (entry, raw): (OutboxMessageView, serde_json::Value) =
            client.post(MESSAGES, &body, Some(&key))?.into_json()?;
        self.output().json(&raw)?;
        self.output().line(&format!(
            "queued rumor {} -> {} (state={}, relay_ok={})",
            entry.rumor_id,
            entry.peer,
            entry.state.as_str(),
            entry.relay_ok
        ))?;
        Ok(exit::OK)
    }

    /// `stratum federation messages`: lists outbox and inbox federation
    /// messages.
    ///
    /// # Errors
    ///
    /// Returns [`CliError`] if the node is unreachable, the key is missing, or
    /// the request is refused.
    pub fn federation_messages(&self) -> Result<u8, CliError> {
        let key = self.key()?;
        let client = self.client()?;
        let (list, raw): (FederationMessageList, serde_json::Value) =
            client.get(MESSAGES, Some(&key))?.into_json()?;
        self.output().json(&raw)?;
        self.output()
            .line(&format!("outbox ({}):", list.outbox.len()))?;
        for o in &list.outbox {
            self.output().line(&format!(
                "  {}  to={}  kind={}  state={}  attempts={}  relay_ok={}{}",
                o.rumor_id,
                o.peer,
                o.kind,
                o.state.as_str(),
                o.attempts,
                o.relay_ok,
                o.last_error
                    .as_deref()
                    .map(|e| format!("  err={}", sanitize(e)))
                    .unwrap_or_default()
            ))?;
        }
        self.output()
            .line(&format!("inbox ({}):", list.inbox.len()))?;
        for i in &list.inbox {
            self.output().line(&format!(
                "  {}  from={}  kind={}  content={}",
                i.rumor_id,
                i.sender,
                i.kind,
                sanitize(&i.content)
            ))?;
        }
        Ok(exit::OK)
    }
}
