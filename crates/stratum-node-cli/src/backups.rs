//! `stratum backup list` and `stratum backup delete` (Step 5, slice 5a):
//! the administrator's view of the backups the node holds.

use stratum_node_core::{BackupList, DeleteBackupRequest, DeleteBackupResponse};

use crate::error::CliError;
use crate::exit;
use crate::output::sanitize;
use crate::session::{operation_id, readyz, to_body, Confirmation, Session};

const BACKUPS: &str = "/api/v1/backups";
const DELETE: &str = "/api/v1/backups/delete";

impl Session {
    /// `stratum backup list`: the backups the node holds, newest first, with
    /// each one's creation time, format, audit checkpoint, size and whether
    /// its signed manifest verifies for the node. Nothing secret.
    ///
    /// # Errors
    ///
    /// Returns [`CliError`] if the node is unreachable, the key is missing,
    /// or the node refuses the request.
    pub fn backup_list(&self) -> Result<u8, CliError> {
        let key = self.key()?;
        let client = self.client()?;
        let (list, raw): (BackupList, serde_json::Value) =
            client.get(BACKUPS, Some(&key))?.into_json()?;
        self.output().json(&raw)?;
        if list.backups.is_empty() {
            self.output().line("no backups held")?;
        }
        for backup in &list.backups {
            self.output().line(&format!(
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
            ))?;
        }
        Ok(exit::OK)
    }

    /// `stratum backup delete <name>`: the administrator's signed deletion
    /// of one backup, with an operation ID. Deleting is permanent: a copy
    /// kept off the node is the operator's.
    ///
    /// # Errors
    ///
    /// Returns [`CliError`] if the node is unreachable, the key is missing,
    /// confirmation is declined, the name is not a backup name (400), no
    /// such backup exists (404), the entry cannot be deleted or a backup is
    /// running (409), or the request is refused.
    pub fn backup_delete(
        &self,
        name: &str,
        op_id: Option<&str>,
        confirmation: Confirmation,
    ) -> Result<u8, CliError> {
        let op = operation_id(op_id)?;
        let key = self.key()?;
        let client = self.client()?;
        let ready = readyz(&client)?;
        let question = format!(
            "delete backup {} on node {}? This is permanent: keep a copy off the node first.",
            sanitize(name),
            ready.node_did
        );
        if !self.confirmed(&question, confirmation)? {
            return Err(CliError::NotConfirmed);
        }
        self.output().note(&format!(
            "operation id: {op} (to retry after a lost response, pass --operation-id {op})"
        ))?;
        let body = to_body(&DeleteBackupRequest {
            node: ready.node_did,
            operation_id: op,
            name: name.to_owned(),
        })?;
        let (answer, raw): (DeleteBackupResponse, serde_json::Value) =
            client.post(DELETE, &body, Some(&key))?.into_json()?;
        self.output().json(&raw)?;
        self.output().line(&format!(
            "backup {} deleted (audit record {})",
            sanitize(&answer.name),
            answer.audit_sequence
        ))?;
        Ok(exit::OK)
    }
}
