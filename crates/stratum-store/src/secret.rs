//! What the controller records of an installation's secrets (Step 4f,
//! slice 2): which names are set, missing or deleted, and the audit
//! records of setting, deleting, losing and releasing them.
//!
//! The signer holds the values. This table holds a name, a state, the
//! identifier of the request that set it and when; no value, no ciphertext
//! and no signature enters the store, and no audit record carries one.
//!
//! The order of a set is: the controller checks the member and the name,
//! the signer verifies the request and stores it, and only then does
//! [`Store::record_secret_set`] write the row and `secret.set`, so a row
//! says `set` only for a value the signer answered for. A crash between
//! the two leaves the signer holding a value the store does not know;
//! [`Store::reconcile_secrets`] adopts it.

use std::collections::BTreeMap;

use rusqlite::{params, Connection, OptionalExtension};
use stratum_node_core::{is_valid_secret_name, UnixTime};

use crate::audit::{self, action, Actor, AuditDetail};
use crate::db::{time_from_sql, time_to_sql, DatabaseError};
use crate::error::InstallationError;
use crate::installation::{
    bound_installation, fetch_installation, installation_detail, require_owner, InstallationState,
};
use crate::mutation::{self, Mutation, Outcome, ReplayCheck, StoredResponse};
use crate::schema::STEP8_SCHEMA_VERSION;
use crate::store::{mutation_detail, Store};

/// What the store records of one secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SecretRecordState {
    /// The signer answered for a value.
    Set,
    /// A value was set and the signer no longer holds it (`secret.lost`).
    Missing,
    /// The owner deleted it.
    Deleted,
}

impl SecretRecordState {
    /// The name the schema's `CHECK` uses.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Set => "set",
            Self::Missing => "missing",
            Self::Deleted => "deleted",
        }
    }

    fn parse(text: &str) -> Result<Self, DatabaseError> {
        match text {
            "set" => Ok(Self::Set),
            "missing" => Ok(Self::Missing),
            "deleted" => Ok(Self::Deleted),
            _ => Err(DatabaseError::corrupt("secret state")),
        }
    }
}

/// One row of `installation_secret`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretRecord {
    installation: String,
    name: String,
    state: SecretRecordState,
    event_id: Option<String>,
    set_at: Option<UnixTime>,
    updated_at: UnixTime,
}

impl SecretRecord {
    /// The installation.
    pub fn installation(&self) -> &str {
        &self.installation
    }

    /// The secret's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Where it stands.
    pub const fn state(&self) -> SecretRecordState {
        self.state
    }

    /// The identifier of the request the signer stored, when set.
    pub fn event_id(&self) -> Option<&str> {
        self.event_id.as_deref()
    }

    /// When the value now held was set, by this node's clock.
    pub const fn set_at(&self) -> Option<UnixTime> {
        self.set_at
    }

    /// When the row last changed.
    pub const fn updated_at(&self) -> UnixTime {
        self.updated_at
    }
}

/// What a secret request asks of the store; see
/// [`Store::precheck_secret_change`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SecretChange {
    /// `POST …/secret`: the value is set or replaced.
    Set,
    /// `POST …/secret-delete`: the value is removed.
    Delete,
}

const SECRET_COLUMNS: &str = "installation_id, name, state, event_id, set_at, updated_at";

fn read_secret(row: &rusqlite::Row<'_>) -> Result<SecretRecord, DatabaseError> {
    let state: String = row.get(2)?;
    Ok(SecretRecord {
        installation: row.get(0)?,
        name: row.get(1)?,
        state: SecretRecordState::parse(&state)?,
        event_id: row.get(3)?,
        set_at: row
            .get::<_, Option<i64>>(4)?
            .map(time_from_sql)
            .transpose()?,
        updated_at: time_from_sql(row.get(5)?)?,
    })
}

fn fetch_secret(
    conn: &Connection,
    installation: &str,
    name: &str,
) -> Result<Option<SecretRecord>, DatabaseError> {
    conn.query_row(
        &format!(
            "SELECT {SECRET_COLUMNS} FROM installation_secret \
             WHERE installation_id = ?1 AND name = ?2"
        ),
        params![installation, name],
        |row| Ok(read_secret(row)),
    )
    .optional()?
    .transpose()
}

/// A secret the signer holds, as its list reports it: the installation it
/// belongs to, the name and the identifier of the stored request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldSecret {
    /// The installation the signer's key belongs to.
    pub installation: String,
    /// The secret's name.
    pub name: String,
    /// The event identifier of the request the signer stored.
    pub event_id: String,
}

/// What [`Store::reconcile_secrets`] changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecretsReconciled {
    /// Rows that said `set` and the signer does not hold, now `missing`
    /// (one `secret.lost` each): installation and name.
    pub lost: Vec<(String, String)>,
    /// Secrets the signer holds that the store did not record as set, now
    /// `set` (one `secret.set` each): installation and name.
    pub adopted: Vec<(String, String)>,
}

/// Why [`Store::record_secret_release`] refused.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SecretReleaseError {
    /// The lease is not one a secret may be released to: it is not
    /// `started`, its job is not running, its installation or owner is no
    /// longer `active` in the lease's generation, its key is not enabled,
    /// its application is disabled, or its deadline has passed.
    #[error("the lease may not be given a secret")]
    LeaseNotCurrent,
    /// The application's manifest does not declare the name.
    #[error("the name is not declared by the application")]
    NotDeclared,
    /// A release was already recorded for this lease and name. Once per
    /// lease and name is kept here, in the store, so a signer restart or a
    /// window that closes and opens again does not give a job a second
    /// copy, and a job that keeps asking writes no further record.
    #[error("this lease has been given this secret")]
    AlreadyReleased,
    /// The store failed.
    #[error(transparent)]
    Database(#[from] DatabaseError),
}

impl From<rusqlite::Error> for SecretReleaseError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(error.into())
    }
}

impl Store {
    /// Every secret row of an installation, ordered by name. Empty for a
    /// file older than schema 8.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn installation_secrets(
        &self,
        installation: &str,
    ) -> Result<Vec<SecretRecord>, DatabaseError> {
        if self.schema < STEP8_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {SECRET_COLUMNS} FROM installation_secret \
             WHERE installation_id = ?1 ORDER BY name"
        ))?;
        let rows = stmt
            .query_map([installation], |row| Ok(read_secret(row)))?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter().collect()
    }

    /// Records that the signer stored a value for `name` of installation
    /// `id`, by the request `event_id` that the signer verified: the row
    /// becomes `set`, `secret.set` is written (actor the owner) and the
    /// response is stored for the operation, in one transaction. Setting
    /// again replaces the row.
    ///
    /// # Errors
    ///
    /// [`InstallationError::UnknownInstallation`],
    /// [`InstallationError::NotOwner`],
    /// [`InstallationError::MemberNotActive`],
    /// [`InstallationError::InvalidTransition`] for an installation that is
    /// not `pending_consent` or `active`,
    /// [`InstallationError::InvalidId`] for a name outside the grammar or a
    /// malformed event identifier,
    /// [`InstallationError::OperationConflict`] and
    /// [`InstallationError::Database`]; each writes nothing.
    pub fn record_secret_set<F>(
        &mut self,
        mutation: &Mutation,
        id: &str,
        name: &str,
        event_id: &str,
        respond: F,
    ) -> Result<Outcome<SecretRecord>, InstallationError>
    where
        F: FnOnce(&SecretRecord) -> StoredResponse,
    {
        if !is_valid_secret_name(name) || event_id.len() != 64 {
            return Err(InstallationError::InvalidId);
        }
        self.record_secret_change(mutation, id, name, Some(event_id), respond)
    }

    /// Records that the signer no longer holds `name` of installation `id`
    /// at the owner's request: the row becomes `deleted`, `secret.deleted`
    /// is written, and the response is stored, in one transaction. A name
    /// never set is recorded `deleted` too, so a resend finds its answer.
    ///
    /// # Errors
    ///
    /// As [`record_secret_set`](Self::record_secret_set).
    pub fn record_secret_deleted<F>(
        &mut self,
        mutation: &Mutation,
        id: &str,
        name: &str,
        respond: F,
    ) -> Result<Outcome<SecretRecord>, InstallationError>
    where
        F: FnOnce(&SecretRecord) -> StoredResponse,
    {
        if !is_valid_secret_name(name) {
            return Err(InstallationError::InvalidId);
        }
        self.record_secret_change(mutation, id, name, None, respond)
    }

    /// The checks of [`record_secret_set`](Self::record_secret_set) and
    /// [`record_secret_deleted`](Self::record_secret_deleted) that need no
    /// write, run before the signer is asked: the operation ID (a finished
    /// operation answers with its stored response, a different request is a
    /// conflict), the installation, its owner and the installation's state.
    /// Nothing is written. The record call after the signer stays
    /// authoritative; this only keeps a request that cannot be recorded from
    /// changing the signer first.
    ///
    /// `change` says whether the request is a set or a delete. Returns the
    /// stored response of a finished operation, or `None` to go on.
    ///
    /// # Errors
    ///
    /// The refusals of the record calls that need no event ID:
    /// [`InstallationError::InvalidId`], [`InstallationError::UnknownInstallation`],
    /// [`InstallationError::NotOwner`], [`InstallationError::MemberNotActive`],
    /// [`InstallationError::InvalidTransition`],
    /// [`InstallationError::OperationConflict`] and
    /// [`InstallationError::Database`].
    pub fn precheck_secret_change(
        &self,
        mutation: &Mutation,
        id: &str,
        name: &str,
        change: SecretChange,
    ) -> Result<Option<StoredResponse>, InstallationError> {
        if !is_valid_secret_name(name) {
            return Err(InstallationError::InvalidId);
        }
        let act = match change {
            SecretChange::Set => action::SECRET_SET,
            SecretChange::Delete => action::SECRET_DELETED,
        };
        let bound = bound_installation(mutation, id);
        if let Some(stored) = mutation::peek(&self.conn, &bound, act)? {
            return Ok(Some(stored));
        }
        let found =
            fetch_installation(&self.conn, id)?.ok_or(InstallationError::UnknownInstallation)?;
        require_owner(&self.conn, &bound, &found)?;
        if !matches!(
            found.state(),
            InstallationState::PendingConsent | InstallationState::Active
        ) {
            return Err(InstallationError::InvalidTransition {
                from: found.state(),
            });
        }
        Ok(None)
    }

    fn record_secret_change<F>(
        &mut self,
        mutation: &Mutation,
        id: &str,
        name: &str,
        set_by: Option<&str>,
        respond: F,
    ) -> Result<Outcome<SecretRecord>, InstallationError>
    where
        F: FnOnce(&SecretRecord) -> StoredResponse,
    {
        let act = if set_by.is_some() {
            action::SECRET_SET
        } else {
            action::SECRET_DELETED
        };
        let tx = self.write()?;
        let bound = bound_installation(mutation, id);
        if let ReplayCheck::Replayed(stored) = mutation::check(&tx, &bound, act)? {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let found = fetch_installation(&tx, id)?.ok_or(InstallationError::UnknownInstallation)?;
        let owner = require_owner(&tx, &bound, &found)?;
        if !matches!(
            found.state(),
            InstallationState::PendingConsent | InstallationState::Active
        ) {
            return Err(InstallationError::InvalidTransition {
                from: found.state(),
            });
        }
        let now = bound.now();
        let previous = fetch_secret(&tx, id, name)?;
        let (state, set_at) = match set_by {
            Some(_) => (SecretRecordState::Set, Some(time_to_sql(now)?)),
            None => (SecretRecordState::Deleted, None),
        };
        tx.execute(
            "INSERT INTO installation_secret \
             (installation_id, name, state, event_id, set_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT (installation_id, name) DO UPDATE SET \
               state = excluded.state, event_id = excluded.event_id, \
               set_at = excluded.set_at, updated_at = excluded.updated_at",
            params![id, name, state.as_str(), set_by, set_at, time_to_sql(now)?],
        )?;
        let row = fetch_secret(&tx, id, name)?.ok_or(DatabaseError::corrupt("secret"))?;
        let mut detail = installation_detail(&mutation_detail(&bound), &found);
        detail.insert("name".to_owned(), name.to_owned());
        detail.insert(
            "previous".to_owned(),
            previous.map_or("none", |p| p.state.as_str()).to_owned(),
        );
        if let Some(event) = set_by {
            detail.insert("request".to_owned(), event.to_owned());
        }
        audit::append(&tx, now, Actor::Principal(owner.did()), act, &detail)?;
        let response = respond(&row);
        mutation::record(&tx, &bound, act, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: row,
            response,
        })
    }

    /// Allows the signer to be asked for `name` for lease `lease`: checks
    /// in one transaction that the lease is `started`, its job running, its
    /// installation and owner `active` in the lease's generation, its key
    /// enabled, its application not disabled and its deadline not past, and
    /// that `declares` says the application's manifest (given as stored)
    /// declares the name; then writes `secret.released` (actor `system`).
    ///
    /// The record is written **before** the signer is asked, so the log can
    /// say a secret was released that the signer then refused, and never
    /// the other way. A refusal writes nothing.
    ///
    /// Once per lease and name: a `(lease, name)` row is inserted in the
    /// same transaction, and a second ask finds it and is refused before
    /// anything is written or the signer asked. This holds across a signer
    /// restart and a window that closes and opens again, and it bounds the
    /// audit log: one `secret.released` record per lease and name, however
    /// often a job asks. The price is that a release the signer then failed
    /// to make is not retried on that lease: the job fails or ends and its
    /// next lease is given the value.
    ///
    /// # Errors
    ///
    /// [`SecretReleaseError::LeaseNotCurrent`],
    /// [`SecretReleaseError::NotDeclared`],
    /// [`SecretReleaseError::AlreadyReleased`] and
    /// [`SecretReleaseError::Database`].
    pub fn record_secret_release<F>(
        &mut self,
        lease: &str,
        name: &str,
        now: UnixTime,
        declares: F,
    ) -> Result<(), SecretReleaseError>
    where
        F: FnOnce(&str) -> bool,
    {
        if !is_valid_secret_name(name) || self.schema < STEP8_SCHEMA_VERSION {
            return Err(SecretReleaseError::NotDeclared);
        }
        let tx = self.write()?;
        let row: Option<(String, String, String, String)> = tx
            .query_row(
                "SELECT l.installation_id, l.owner, a.id, a.manifest_json \
                 FROM lease l \
                 JOIN job j ON j.id = l.job_id \
                 JOIN installation i ON i.id = l.installation_id \
                 JOIN member m ON m.did = i.owner \
                 JOIN application a ON a.id = i.application_id \
                 JOIN app_key k ON k.pk = i.app_pk \
                 WHERE l.id = ?1 AND l.state = 'started' AND j.state = 'running' \
                   AND l.deadline > ?2 \
                   AND i.state = 'active' AND i.generation = l.generation \
                   AND m.state = 'active' AND m.generation = l.generation \
                   AND a.state <> 'disabled' \
                   AND k.enabled = 1 AND k.destroyed = 0 AND k.destroy_pending = 0",
                params![lease, time_to_sql(now)?],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let Some((installation, owner, application, manifest_json)) = row else {
            return Err(SecretReleaseError::LeaseNotCurrent);
        };
        if !declares(&manifest_json) {
            return Err(SecretReleaseError::NotDeclared);
        }
        let first = tx.execute(
            "INSERT OR IGNORE INTO secret_release (lease_id, name, released_at) \
             VALUES (?1, ?2, ?3)",
            params![lease, name, time_to_sql(now)?],
        )?;
        if first == 0 {
            return Err(SecretReleaseError::AlreadyReleased);
        }
        let mut detail = AuditDetail::new();
        detail.insert("target".to_owned(), installation);
        detail.insert("application".to_owned(), application);
        detail.insert("owner".to_owned(), owner);
        detail.insert("lease".to_owned(), lease.to_owned());
        detail.insert("name".to_owned(), name.to_owned());
        audit::append(&tx, now, Actor::System, action::SECRET_RELEASED, &detail)?;
        tx.commit()?;
        Ok(())
    }

    /// Brings the rows into line with what the signer holds, in one
    /// transaction.
    ///
    /// A row that says `set` for a secret the signer does not hold becomes
    /// `missing` and writes `secret.lost`. A secret the signer holds for a
    /// known installation whose row is not `set` becomes `set` and writes
    /// `secret.set` (actor `system`, `reason = reconciled`); one whose row
    /// is `set` with another request identifier takes the signer's
    /// identifier without a record. A held secret of an unknown
    /// installation is left alone.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn reconcile_secrets(
        &mut self,
        held: &[HeldSecret],
        now: UnixTime,
    ) -> Result<SecretsReconciled, DatabaseError> {
        let mut out = SecretsReconciled::default();
        if self.schema < STEP8_SCHEMA_VERSION {
            return Ok(out);
        }
        let tx = self.write()?;
        // Only live installations: a withdrawal or a removal destroys the
        // key, and with it the signer's records, so the rows of the
        // installations that are over would be reported lost for ever.
        let live: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT id FROM installation WHERE state IN ('pending_consent', 'active')",
            )?;
            let ids = stmt
                .query_map([], |row| row.get(0))?
                .collect::<Result<Vec<String>, _>>()?;
            ids
        };
        let is_live = |installation: &str| live.iter().any(|id| id == installation);
        let held: BTreeMap<(&str, &str), &str> = held
            .iter()
            .map(|h| {
                (
                    (h.installation.as_str(), h.name.as_str()),
                    h.event_id.as_str(),
                )
            })
            .collect();
        let mut stmt = tx.prepare(&format!(
            "SELECT {SECRET_COLUMNS} FROM installation_secret ORDER BY installation_id, name"
        ))?;
        let rows = stmt
            .query_map([], |row| Ok(read_secret(row)))?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        for row in rows.iter().filter(|row| is_live(&row.installation)) {
            let key = (row.installation.as_str(), row.name.as_str());
            match (row.state, held.get(&key)) {
                (SecretRecordState::Set, None) => {
                    tx.execute(
                        "UPDATE installation_secret SET state = 'missing', updated_at = ?3 \
                         WHERE installation_id = ?1 AND name = ?2",
                        params![row.installation, row.name, time_to_sql(now)?],
                    )?;
                    secret_audit(&tx, now, action::SECRET_LOST, row, None)?;
                    out.lost.push((row.installation.clone(), row.name.clone()));
                }
                (SecretRecordState::Set, Some(event)) if row.event_id.as_deref() != Some(event) => {
                    tx.execute(
                        "UPDATE installation_secret SET event_id = ?3, updated_at = ?4 \
                         WHERE installation_id = ?1 AND name = ?2",
                        params![row.installation, row.name, event, time_to_sql(now)?],
                    )?;
                }
                (SecretRecordState::Missing | SecretRecordState::Deleted, Some(event)) => {
                    adopt(&tx, now, &row.installation, &row.name, event, Some(row))?;
                    out.adopted
                        .push((row.installation.clone(), row.name.clone()));
                }
                _ => {}
            }
        }
        for ((installation, name), event) in &held {
            let known = rows
                .iter()
                .any(|r| r.installation == *installation && r.name == *name);
            if known || !is_live(installation) {
                continue;
            }
            adopt(&tx, now, installation, name, event, None)?;
            out.adopted
                .push(((*installation).to_owned(), (*name).to_owned()));
        }
        tx.commit()?;
        Ok(out)
    }
}

fn adopt(
    tx: &Connection,
    now: UnixTime,
    installation: &str,
    name: &str,
    event: &str,
    previous: Option<&SecretRecord>,
) -> Result<(), DatabaseError> {
    tx.execute(
        "INSERT INTO installation_secret \
         (installation_id, name, state, event_id, set_at, updated_at) \
         VALUES (?1, ?2, 'set', ?3, ?4, ?4) \
         ON CONFLICT (installation_id, name) DO UPDATE SET \
           state = 'set', event_id = excluded.event_id, \
           set_at = excluded.set_at, updated_at = excluded.updated_at",
        params![installation, name, event, time_to_sql(now)?],
    )?;
    let mut detail = AuditDetail::new();
    detail.insert("target".to_owned(), installation.to_owned());
    detail.insert("name".to_owned(), name.to_owned());
    detail.insert("request".to_owned(), event.to_owned());
    detail.insert("reason".to_owned(), "reconciled".to_owned());
    detail.insert(
        "previous".to_owned(),
        previous.map_or("none", |p| p.state.as_str()).to_owned(),
    );
    audit::append(tx, now, Actor::System, action::SECRET_SET, &detail)?;
    Ok(())
}

fn secret_audit(
    tx: &Connection,
    now: UnixTime,
    act: &str,
    row: &SecretRecord,
    extra: Option<(&str, &str)>,
) -> Result<(), DatabaseError> {
    let mut detail = AuditDetail::new();
    detail.insert("target".to_owned(), row.installation.clone());
    detail.insert("name".to_owned(), row.name.clone());
    if let Some(event) = &row.event_id {
        detail.insert("request".to_owned(), event.clone());
    }
    if let Some((key, value)) = extra {
        detail.insert(key.to_owned(), value.to_owned());
    }
    audit::append(tx, now, Actor::System, act, &detail)?;
    Ok(())
}
