//! The read-only views, as data and as text (guided deployment, slice G1).
//!
//! Each view is one function on [`Session`] that asks the node and returns
//! a typed value together with the node's raw JSON, and one pure function
//! that turns the value into the lines the command prints. A command is
//! the first followed by [`Session::emit`] of the second, so a terminal UI
//! that calls the first and draws the value shows what the command shows.
//!
//! The raw JSON travels with the value because `--json` prints exactly what
//! the node answered; encoding the typed value again would reorder keys and
//! drop members the client does not name.
//!
//! The question each operation asks before it changes anything, and the
//! notices it prints, are in `questions.rs`.

use serde_json::Value as Json;
use stratum_node_core::{BackupList, DidNostr, MemberView, PeerList, SlotListResponse};

use crate::admin::{INVITATIONS, MEMBERS};
use crate::client::Client;
use crate::error::CliError;
use crate::exit;
use crate::federation::PEERS;
use crate::output::sanitize;
use crate::session::{Session, READYZ};
use crate::wire::{AuditRecordsResponse, CheckpointResponse, InvitationList, MemberList, Readyz};

/// `GET` route: backups.
const BACKUPS: &str = "/api/v1/backups";
/// `GET` route: the audit checkpoint.
const CHECKPOINT: &str = "/api/v1/audit/checkpoint";
/// `GET` route: bounded audit records page (G5, TU30).
const AUDIT_RECORDS: &str = "/api/v1/audit/records";

/// A node's answer, read as `T`, with the JSON it came as.
#[derive(Debug, Clone)]
pub(crate) struct View<T> {
    /// The answer, parsed.
    pub(crate) value: T,
    /// The answer as the node sent it, for `--json`.
    pub(crate) raw: Json,
}

/// `/readyz`, with the exit code the answer maps to.
#[derive(Debug)]
pub(crate) struct StatusView {
    /// The answer, parsed.
    pub(crate) ready: Readyz,
    /// The answer as the node sent it.
    pub(crate) raw: Json,
    /// [`exit::OK`], [`exit::UNCONFIGURED`] or [`exit::DEGRADED`].
    pub(crate) exit_code: u8,
}

impl Session {
    /// Reads `/readyz` the way `stratum status` does: any HTTP status is
    /// accepted, and only the pairs a node can produce are classified.
    pub(crate) fn status_view(&self) -> Result<StatusView, CliError> {
        let client = self.client()?;
        let response = client.get(READYZ, None)?;
        let status = response.status;
        let (ready, raw): (Readyz, Json) = response.parse()?;
        let exit_code = match (status, ready.status.as_str()) {
            (200, "ready") => exit::OK,
            (200, "unconfigured") => exit::UNCONFIGURED,
            (503, "degraded") => exit::DEGRADED,
            _ => {
                return Err(CliError::Protocol(format!(
                    "readyz answered HTTP {status} with status {:?}",
                    sanitize(&ready.status)
                )))
            }
        };
        Ok(StatusView {
            ready,
            raw,
            exit_code,
        })
    }

    /// Reads the member list. Signed.
    pub(crate) fn member_list_view(&self) -> Result<View<MemberList>, CliError> {
        let (key, client) = self.signed_client()?;
        let (value, raw) = client.get(MEMBERS, Some(&key))?.into_json()?;
        Ok(View { value, raw })
    }

    /// Reads one member. Signed.
    pub(crate) fn member_view(&self, member: &DidNostr) -> Result<View<MemberView>, CliError> {
        let (key, client) = self.signed_client()?;
        let (value, raw) = crate::lifecycle::read_member(&client, &key, member)?;
        Ok(View { value, raw })
    }

    /// Reads the invitation list. Signed.
    pub(crate) fn invitation_list_view(&self) -> Result<View<InvitationList>, CliError> {
        let (key, client) = self.signed_client()?;
        let (value, raw) = client.get(INVITATIONS, Some(&key))?.into_json()?;
        Ok(View { value, raw })
    }

    /// Reads the backups the node holds, each with whether its signed
    /// manifest verifies for the node. Signed.
    pub(crate) fn backup_list_view(&self) -> Result<View<BackupList>, CliError> {
        let (key, client) = self.signed_client()?;
        let (value, raw) = client.get(BACKUPS, Some(&key))?.into_json()?;
        Ok(View { value, raw })
    }

    /// Reads the federation peers and whether egress is enabled. Signed.
    pub(crate) fn peer_list_view(&self) -> Result<View<PeerList>, CliError> {
        let (key, client) = self.signed_client()?;
        let (value, raw) = client.get(PEERS, Some(&key))?.into_json()?;
        Ok(View { value, raw })
    }

    /// Reads the workspace slots. Signed.
    pub(crate) fn workspace_slots_view(&self) -> Result<View<SlotListResponse>, CliError> {
        let (key, client) = self.signed_client()?;
        let (value, raw) = crate::workspace::read_slots(&client, &key)?;
        Ok(View { value, raw })
    }

    /// Reads the audit checkpoint and checks that its text is its sequence
    /// and tail hash. Signed.
    pub(crate) fn audit_checkpoint_view(&self) -> Result<View<CheckpointResponse>, CliError> {
        let (key, client) = self.signed_client()?;
        let (value, raw): (CheckpointResponse, Json) =
            client.get(CHECKPOINT, Some(&key))?.into_json()?;
        if value.checkpoint != checkpoint_text(&value) {
            return Err(CliError::Protocol(
                "checkpoint text does not match its sequence and tail hash".to_owned(),
            ));
        }
        Ok(View { value, raw })
    }

    /// Reads a bounded page of audit records oldest first (TU30, TU32). Signed.
    pub(crate) fn audit_tail_view(
        &self,
        after: Option<u64>,
        limit: Option<usize>,
    ) -> Result<View<AuditRecordsResponse>, CliError> {
        let (key, client) = self.signed_client()?;
        let mut params = Vec::new();
        if let Some(seq) = after {
            params.push(format!("after={seq}"));
        }
        if let Some(n) = limit {
            params.push(format!("limit={n}"));
        }
        let path = if params.is_empty() {
            AUDIT_RECORDS.to_owned()
        } else {
            format!("{AUDIT_RECORDS}?{}", params.join("&"))
        };
        let (value, raw): (AuditRecordsResponse, Json) =
            client.get(&path, Some(&key))?.into_json()?;
        Ok(View { value, raw })
    }

    /// Loads the operator key, then builds the client: the order every
    /// signed command uses, so the same failure comes first.
    fn signed_client(&self) -> Result<(stratum_node_core::NostrSecretKey, Client), CliError> {
        let key = self.key()?;
        let client = self.client()?;
        Ok((key, client))
    }

    /// Writes a result the way every command does: the node's JSON under
    /// `--json`, otherwise `lines` on standard output.
    pub(crate) fn emit(&self, raw: &Json, lines: &[String]) -> Result<(), CliError> {
        self.output().json(raw)?;
        for line in lines {
            self.output().line(line)?;
        }
        Ok(())
    }
}

/// `<sequence>:<tail hash>`, the form of a checkpoint.
pub(crate) fn checkpoint_text(checkpoint: &CheckpointResponse) -> String {
    format!("{}:{}", checkpoint.sequence, checkpoint.tail_hash)
}

/// The lines `stratum status` prints.
pub(crate) fn status_lines(ready: &Readyz) -> Vec<String> {
    let mut lines = vec![
        format!("status: {}", ready.status),
        format!("node: {}", ready.node_did),
        format!("version: {}", sanitize(&ready.version)),
        format!("api version: {}", ready.api_version),
        format!(
            "revision: head {}, active {}",
            ready.head_revision, ready.active_revision
        ),
    ];
    if ready.restored {
        lines.push(RESTORE_HOLD_NOTICE.to_owned());
    }
    lines.push(format!(
        "public config hash: {}",
        ready
            .public_config_hash
            .as_deref()
            .map_or_else(|| "none".to_owned(), sanitize)
    ));
    lines
}

/// What a restore hold holds and how it is released, as `status` says it.
pub(crate) const RESTORE_HOLD_NOTICE: &str =
    "restore hold: ON. Federation and memory answers are held: no relay \
     connection is opened, no inbound wrap is taken and no federated request \
     is answered. Release it with `stratum federation release-hold` once \
     `stratumd verify-restore` has passed for this restore and the original \
     node is gone.";

/// The lines `stratum member list` prints.
pub(crate) fn member_list_lines(list: &MemberList) -> Vec<String> {
    let mut lines = vec![format!("capacity: {} of {} used", list.used, list.capacity)];
    for member in &list.members {
        lines.push(format!(
            "{}  {:<11}  {}",
            member.did,
            member.state,
            sanitize(&member.pod_url)
        ));
        lines.push(format!(
            "    operation {}, reserved {}, activated {}",
            sanitize(&member.operation_id),
            member.reserved_at,
            member
                .activated_at
                .map_or_else(|| "never".to_owned(), |t| t.to_string())
        ));
        if let Some(err) = &member.last_error {
            lines.push(format!("    last error: {}", sanitize(err)));
        }
    }
    for row in &list.undecodable {
        lines.push(format!(
            "UNREADABLE MEMBER ROW: {} (not listed above; the gate refuses this member until the row is repaired)",
            sanitize(row)
        ));
    }
    lines
}

/// The lines `stratum invite list` prints.
pub(crate) fn invitation_list_lines(list: &InvitationList) -> Vec<String> {
    let mut lines = Vec::new();
    if list.invitations.is_empty() {
        lines.push("no invitations".to_owned());
    }
    for entry in &list.invitations {
        lines.push(format!(
            "{}  {:<8}  {}  issued {}  expires {}",
            entry.invitation,
            sanitize(&entry.state),
            entry.subject,
            entry.issued_at,
            entry.expires_at
        ));
    }
    lines
}

/// The lines `stratum backup list` prints.
pub(crate) fn backup_list_lines(list: &BackupList) -> Vec<String> {
    let mut lines = Vec::new();
    if list.backups.is_empty() {
        lines.push("no backups held".to_owned());
    }
    for backup in &list.backups {
        lines.push(format!(
            "{}  created={}  format={}  checkpoint={}  size={}  manifest={}",
            sanitize(&backup.name),
            backup.created_at.as_secs(),
            backup
                .format_version
                .map_or_else(|| "unknown".to_owned(), |v| v.to_string()),
            backup
                .audit_checkpoint
                .as_deref()
                .map_or_else(|| "unknown".to_owned(), sanitize),
            backup
                .size_bytes
                .map_or_else(|| "unreadable".to_owned(), |n| format!("{n} bytes")),
            if backup.manifest_verifies {
                "verifies"
            } else {
                "DOES NOT VERIFY"
            },
        ));
    }
    lines
}

/// The lines `stratum federation peer list` prints.
pub(crate) fn peer_list_lines(list: &PeerList) -> Vec<String> {
    let mut lines = vec![format!(
        "federation egress: {}",
        if list.egress_enabled {
            "enabled"
        } else {
            "disabled"
        }
    )];
    if list.peers.is_empty() {
        lines.push("no federation peers configured".to_owned());
        return lines;
    }
    for peer in &list.peers {
        lines.push(format!(
            "{}  {}  {}  {}  kinds={:?}",
            peer.peer,
            peer.state.as_str(),
            peer.directions.as_str(),
            sanitize(&peer.relay_url),
            peer.allowed_kinds
        ));
    }
    lines
}

/// The lines `stratum workspace list` prints.
pub(crate) fn workspace_slot_lines(list: &SlotListResponse) -> Vec<String> {
    let mut lines = Vec::new();
    if list.slots.is_empty() {
        lines.push("no workspace slots".to_owned());
    }
    lines.extend(list.slots.iter().map(crate::workspace::describe_slot));
    lines
}

/// The lines `stratum audit checkpoint` prints.
pub(crate) fn checkpoint_lines(checkpoint: &CheckpointResponse) -> Vec<String> {
    vec![
        checkpoint_text(checkpoint),
        format!("node: {}", checkpoint.node_did),
    ]
}

/// The lines `stratum audit tail` prints (TU32).
pub(crate) fn audit_tail_lines(page: &AuditRecordsResponse) -> Vec<String> {
    if page.records.is_empty() {
        return vec![format!(
            "no audit records (latest sequence {}, node {})",
            page.latest_sequence, page.node_did
        )];
    }
    let mut lines = Vec::with_capacity(page.records.len() + 1);
    for rec in &page.records {
        let kind = sanitize(&rec.kind);
        let actor = sanitize(&rec.actor);
        let line = match &rec.subject {
            Some(subject) => format!(
                "#{}  {}  {}  actor={}  subject={}",
                rec.sequence,
                rec.time,
                kind,
                actor,
                sanitize(subject)
            ),
            None => format!("#{}  {}  {}  actor={}", rec.sequence, rec.time, kind, actor),
        };
        lines.push(line);
    }
    if page.has_more {
        lines.push(format!(
            "more records available (latest sequence {})",
            page.latest_sequence
        ));
    }
    lines
}
