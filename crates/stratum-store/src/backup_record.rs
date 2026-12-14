//! The audit record of a deleted backup (Step 5, slice 5a).

use crate::audit::{self, action, Actor, AuditDetail};
use crate::db::DatabaseError;
use crate::error::BackupDeleteError;
use crate::membership::{require_administrator, AdminRefusal};
use crate::mutation::{self, Mutation, Outcome, ReplayCheck, ReplayCheckError, StoredResponse};
use crate::store::{mutation_detail, Store};

impl Store {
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
    ///    renames it to a name no listing shows) and returns the audit
    ///    checkpoint the backup holds, as text, for the record. Its error
    ///    ends the transaction with nothing recorded;
    /// 4. one `backup.deleted` audit record naming the directory and that
    ///    checkpoint, and the stored response `respond` builds from the
    ///    record's sequence number;
    /// 5. the commit.
    ///
    /// A failure or crash between step 3 and the commit leaves the backup
    /// out of service with no record; the same operation, sent again,
    /// finds it and records the deletion. The caller finishes removing the
    /// backup's files after this returns, on a fresh outcome and on a
    /// replayed one.
    ///
    /// # Errors
    ///
    /// See [`BackupDeleteError`].
    pub fn record_backup_deleted<E, X, F>(
        &mut self,
        mutation: &Mutation,
        name: &str,
        effect: X,
        respond: F,
    ) -> Result<Outcome<u64>, BackupDeleteError<E>>
    where
        X: FnOnce() -> Result<String, E>,
        F: FnOnce(u64) -> StoredResponse,
    {
        let tx = self.write()?;
        // Bound to the name, so one operation ID cannot be replayed against
        // another backup.
        let bound = mutation.bound_to(format!("backup-delete:{name}"));
        match mutation::check(&tx, &bound, action::BACKUP_DELETED) {
            Ok(ReplayCheck::Replayed(stored)) => {
                tx.commit().map_err(DatabaseError::from)?;
                return Ok(Outcome::Replayed(stored));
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
        let checkpoint = effect().map_err(BackupDeleteError::Effect)?;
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
        let response = respond(appended.sequence());
        mutation::record(&tx, &bound, action::BACKUP_DELETED, &response)?;
        tx.commit().map_err(DatabaseError::from)?;
        Ok(Outcome::Fresh {
            value: appended.sequence(),
            response,
        })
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
