//! The wire types of the administrator's backup listing and deletion
//! (Step 5, slice 5a): `GET /api/v1/backups` and
//! `POST /api/v1/backups/delete`.

use serde::{Deserialize, Serialize};

use crate::{DidNostr, OperationId, UnixTime};

/// The longest backup directory name the node gives or accepts:
/// `backup-` (7), up to 20 digits of the Unix time, `-` and 8 hex digits.
pub const MAX_BACKUP_NAME_LEN: usize = 7 + 20 + 1 + 8;

/// One backup the node holds, as `GET /api/v1/backups` lists it. It carries
/// no key material and no recipient identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupEntryView {
    /// The directory name, which `POST /api/v1/backups/delete` takes.
    pub name: String,
    /// When the backup was made: the Unix time the node put in its name.
    pub created_at: UnixTime,
    /// The backup format version the signed manifest names; `null` when the
    /// manifest does not verify.
    pub format_version: Option<u32>,
    /// The audit checkpoint (`<seq>:<hex>`) the signed manifest names;
    /// `null` when the manifest does not verify.
    pub audit_checkpoint: Option<String>,
    /// The total size of the files in the directory, in bytes.
    pub size_bytes: u64,
    /// Whether `manifest.json` is a validly signed backup manifest of this
    /// node in a format restore accepts. The files' hashes are not checked
    /// here: the pod archive can be very large, and `stratumd restore`
    /// checks them.
    pub manifest_verifies: bool,
}

/// Answer to `GET /api/v1/backups`, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupList {
    /// The finished backups in the node's backup directory.
    pub backups: Vec<BackupEntryView>,
}

/// Request body of `POST /api/v1/backups/delete`: the administrator's
/// signed deletion of one backup, binding this node's identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteBackupRequest {
    /// This node's DID.
    pub node: DidNostr,
    /// Idempotency operation ID.
    pub operation_id: OperationId,
    /// The backup's directory name, as `GET /api/v1/backups` lists it.
    pub name: String,
}

/// Answer to `POST /api/v1/backups/delete`, stored against the operation
/// ID: a resend of the request returns it unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteBackupResponse {
    /// Always `true`: the backup is deleted.
    pub deleted: bool,
    /// The name of the deleted backup.
    pub name: String,
    /// The sequence number of the `backup.deleted` audit record.
    pub audit_sequence: u64,
}
