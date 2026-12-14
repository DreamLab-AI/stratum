//! The audit record of a deleted backup (Step 5, slice 5a).

use crate::audit::{self, action, Actor, AuditDetail};
use crate::db::DatabaseError;
use crate::error::BackupDeleteError;
use crate::membership::{require_administrator, AdminRefusal};
use crate::mutation::{self, Mutation, Outcome, ReplayCheck, ReplayCheckError, StoredResponse};
use crate::store::{mutation_detail, Store};

/// What the filesystem step of a backup deletion did, as the store needs to
/// know it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum BackupTaken {
    /// The backup was renamed out of service by this call. If the record
    /// cannot be written the caller's `undo` puts it back.
    Renamed {
        /// The audit checkpoint the backup's manifest names, as text.
        checkpoint: String,
    },
    /// The backup was already out of service: an earlier attempt stopped
    /// after the rename. The store records the deletion unless the chain
    /// already holds one for this name.
    Tombstone {
        /// The audit checkpoint the tombstone's manifest names, as text.
        checkpoint: String,
    },
}

/// What [`Store::record_backup_deleted`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum BackupDeletion {
    /// The deletion was recorded now, or the operation was a resend.
    Recorded(Outcome<u64>),
    /// A `backup.deleted` record for this name was already in the chain (an
    /// earlier operation recorded it and stopped before the files were
    /// gone). Nothing was written; `sequence` is that record's.
    AlreadyRecorded {
        /// The sequence number of the existing record.
        sequence: u64,
    },
}

impl Store {
    /// The sequence number of the `backup.deleted` record that names the
    /// backup directory `name`, if the chain holds one. The chain has no
    /// index by action or detail, so this reads it from the start; it is
    /// for start-up and for a deletion that meets a half-removed backup.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`] for storage failures.
    pub fn backup_deletion_sequence(&self, name: &str) -> Result<Option<u64>, DatabaseError> {
        audit::find_backup_deleted(&self.conn, name)
    }

    /// Records the administrator's deletion of one backup directory, with
    /// the filesystem step done inside the same write transaction.
    ///
    /// In one transaction, in this order:
    ///
    /// 1. the replay check: a resend of the same signed request, or of the
    ///    same operation ID for the same `name`, answers with the stored
    ///    response and runs nothing, so `effect` is never run twice for one
    ///    operation. Any other use of the operation ID is
    ///    [`BackupDeleteError::OperationConflict`];
    /// 2. the administrator check;
    /// 3. `effect`, which takes the backup out of service (the controller
    ///    renames it to a name no listing shows) and says what it found. Its
    ///    error ends the transaction with nothing recorded and nothing
    ///    undone, as a crash would;
    /// 4. when `effect` found a backup already out of service, a look for a
    ///    `backup.deleted` record for `name`: if there is one, nothing is
    ///    written and the answer is [`BackupDeletion::AlreadyRecorded`], so a
    ///    backup is never recorded as deleted twice;
    /// 5. one `backup.deleted` audit record naming the directory and the
    ///    checkpoint, and the stored response `respond` builds from the
    ///    record's sequence number;
    /// 6. the commit.
    ///
    /// If anything in steps 4 to 6 fails and `effect` had renamed the backup
    /// itself, the transaction is rolled back and `undo` is called to put
    /// the backup back, so a failed request leaves the backup listed and
    /// unrecorded. A crash between step 3 and the commit leaves it out of
    /// service with no record, and the same operation sent again records it.
    /// The caller finishes removing the files after this returns, on a fresh
    /// outcome, a replayed one and an already recorded one.
    ///
    /// # Errors
    ///
    /// See [`BackupDeleteError`].
    pub fn record_backup_deleted<E, X, U, F>(
        &mut self,
        mutation: &Mutation,
        name: &str,
        effect: X,
        undo: U,
        respond: F,
    ) -> Result<BackupDeletion, BackupDeleteError<E>>
    where
        X: FnOnce() -> Result<BackupTaken, E>,
        U: FnOnce(),
        F: FnOnce(u64) -> Result<StoredResponse, E>,
    {
        let tx = self.write()?;
        // Bound to the name, so one operation ID cannot be replayed against
        // another backup.
        let bound = mutation.bound_to(format!("backup-delete:{name}"));
        match mutation::check(&tx, &bound, action::BACKUP_DELETED) {
            Ok(ReplayCheck::Replayed(stored)) => {
                tx.commit().map_err(DatabaseError::from)?;
                return Ok(BackupDeletion::Recorded(Outcome::Replayed(stored)));
            }
            Ok(ReplayCheck::Fresh) => {}
            Err(ReplayCheckError::Conflict) => {
                return Err(BackupDeleteError::OperationConflict(
                    crate::mutation::OperationConflictError,
                ));
            }
            Err(ReplayCheckError::Database(error)) => return Err(error.into()),
        }
        let admin = match require_administrator(&tx, &bound) {
            Ok(admin) => admin,
            Err(AdminRefusal::NotBound) => return Err(BackupDeleteError::NotBound),
            Err(AdminRefusal::NotAdministrator) => return Err(BackupDeleteError::NotAdministrator),
            Err(AdminRefusal::Database(error)) => return Err(error.into()),
        };
        let (checkpoint, renamed) = match effect().map_err(BackupDeleteError::Effect)? {
            BackupTaken::Renamed { checkpoint } => (checkpoint, true),
            BackupTaken::Tombstone { checkpoint } => {
                let existing = audit::find_backup_deleted(&tx, name)?;
                if let Some(sequence) = existing {
                    return Ok(BackupDeletion::AlreadyRecorded { sequence });
                }
                (checkpoint, false)
            }
        };
        let written = (|| {
            let mut detail: AuditDetail = mutation_detail(&bound);
            detail.insert("directory".to_owned(), name.to_owned());
            detail.insert("checkpoint".to_owned(), checkpoint);
            let appended = audit::append(
                &tx,
                bound.now(),
                Actor::Principal(admin),
                action::BACKUP_DELETED,
                &detail,
            )?;
            let response = respond(appended.sequence()).map_err(BackupDeleteError::Effect)?;
            mutation::record(&tx, &bound, action::BACKUP_DELETED, &response)?;
            tx.commit().map_err(DatabaseError::from)?;
            Ok::<_, BackupDeleteError<E>>(Outcome::Fresh {
                value: appended.sequence(),
                response,
            })
        })();
        match written {
            Ok(outcome) => Ok(BackupDeletion::Recorded(outcome)),
            Err(error) => {
                // The transaction was dropped by the closure, so nothing is
                // recorded: the backup goes back where it was.
                if renamed {
                    undo();
                }
                Err(error)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use stratum_node_core::UnixTime;

    use super::*;
    use crate::audit::AppendAuditError;

    #[test]
    fn the_deleted_action_is_reserved_to_the_store_method() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut store = Store::open(dir.path().join("stratum.db")).expect("open");
        let refused = store.append_audit(
            UnixTime::from_secs(1_700_000_000),
            Actor::Operator,
            action::BACKUP_DELETED,
            &AuditDetail::new(),
        );
        assert!(matches!(refused, Err(AppendAuditError::InvalidAction(_))));
    }
}
