//! The catalogue: applications the administrator approved (Step 3b-2).
//!
//! | From | To | By | Audit |
//! |---|---|---|---|
//! | — | `approved` | [`Store::approve_application`] | `application.approved` |
//! | `approved` | `withdrawn` | [`Store::withdraw_application`] | `application.withdrawn` |
//! | `withdrawn` | `approved` | [`Store::reapprove_application`] | `application.approved` |
//! | `approved`, `withdrawn` | `disabled` | [`Store::disable_application`] | `application.disabled`, `key.disabled`, `lease.revoked`, `job.cancelled` |
//!
//! `disabled` is terminal. Each transition is one immediate transaction:
//! the replay check (the operation ID bound to the action and the
//! application), the administrator check, the guard on the current state,
//! the write, its audit records and the stored response. A failed guard
//! changes nothing and writes no record (E3b.30). The store never checks
//! the image or the manifest: the controller validates the manifest and
//! asks the runner about the image before it calls
//! [`Store::approve_application`], and stores the manifest as opaque JSON
//! text.

use std::fmt;

use rusqlite::{params, Connection, OptionalExtension, Row};
use stratum_node_core::UnixTime;

use crate::app_key::{self, AppKey, KeyDisableReason};
use crate::audit::{self, action, Actor, AuditDetail};
use crate::db::{did_from_sql, from_sql_int, time_from_sql, time_to_sql, DatabaseError};
use crate::error::ApplicationError;
use crate::job::JobRef;
use crate::lease::{revoke_and_cancel, LeaseRef, Scope};
use crate::membership::{require_administrator, AdminRefusal};
use crate::mutation::{self, Mutation, Outcome, ReplayCheck, StoredResponse};
use crate::schema::STEP4_SCHEMA_VERSION;
use crate::store::{mutation_detail, Store};

/// Returns `true` when `id` is 32 lower-case hexadecimal characters, the
/// form of application, installation, job and lease identifiers (plan
/// Q19).
pub(crate) fn is_record_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The state of an application, as the schema's `CHECK` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ApplicationState {
    /// Members may install it.
    Approved,
    /// No new installations; existing ones keep running.
    Withdrawn,
    /// Emergency stop; terminal.
    Disabled,
}

impl ApplicationState {
    /// Returns the stored and wire name of this state.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::Withdrawn => "withdrawn",
            Self::Disabled => "disabled",
        }
    }

    pub(crate) fn parse(text: &str) -> Result<Self, DatabaseError> {
        match text {
            "approved" => Ok(Self::Approved),
            "withdrawn" => Ok(Self::Withdrawn),
            "disabled" => Ok(Self::Disabled),
            _ => Err(DatabaseError::corrupt("application state")),
        }
    }
}

impl fmt::Display for ApplicationState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What [`Store::approve_application`] records for a new application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewApplication {
    /// The application's identifier: 32 lower-case hexadecimal characters
    /// from the operating system's generator.
    pub id: String,
    /// The manifest's `name`.
    pub name: String,
    /// The manifest's `version`.
    pub version: String,
    /// The image ID the runner reported present (`sha256:` and 64 hex).
    pub image_id: String,
    /// The validated manifest, as JSON text. The store does not parse it.
    pub manifest_json: String,
    /// What the administrator approves with the application (Step 4f,
    /// slices 3 and 4): the manifest's external list, its LAN list, and its
    /// declaration that it acts on something outside the node. Off unless
    /// asked.
    pub egress: stratum_node_core::EgressApproval,
}

/// One stored application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Application {
    id: String,
    name: String,
    version: String,
    image_id: String,
    manifest_json: String,
    state: ApplicationState,
    approved_at: UnixTime,
    withdrawn_at: Option<UnixTime>,
    disabled_at: Option<UnixTime>,
    updated_at: UnixTime,
}

impl Application {
    /// Returns the application's identifier.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Returns the manifest's `name`.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the manifest's `version`.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Returns the image ID recorded at approval.
    pub fn image_id(&self) -> &str {
        &self.image_id
    }

    /// Returns the manifest as the JSON text recorded at approval.
    pub fn manifest_json(&self) -> &str {
        &self.manifest_json
    }

    /// Returns the application's state.
    pub fn state(&self) -> ApplicationState {
        self.state
    }

    /// Returns when the application was last approved.
    pub fn approved_at(&self) -> UnixTime {
        self.approved_at
    }

    /// Returns when the application was last withdrawn, if it was.
    pub fn withdrawn_at(&self) -> Option<UnixTime> {
        self.withdrawn_at
    }

    /// Returns when the application was disabled, if it was.
    pub fn disabled_at(&self) -> Option<UnixTime> {
        self.disabled_at
    }

    /// Returns when the row last changed.
    pub fn updated_at(&self) -> UnixTime {
        self.updated_at
    }
}

/// One entry of [`Store::applications`]: an application and the number of
/// installations of it, in any state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationListing {
    /// The application.
    pub application: Application,
    /// How many installations name it.
    pub installations: u64,
}

/// What [`Store::disable_application`] changed, in its one transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationDisabled {
    /// The application, now `disabled`.
    pub application: Application,
    /// Every key that gained the `application` reason, at its new revision.
    /// The controller tells the signer to disable each.
    pub keys: Vec<AppKey>,
    /// Every lease revoked. The controller stops their containers.
    pub revoked: Vec<LeaseRef>,
    /// Every job cancelled (`pending` or `running`).
    pub cancelled: Vec<JobRef>,
}

const APPLICATION_SELECT: &str = "
SELECT id, name, version, image_id, manifest_json, state, approved_at, withdrawn_at,
       disabled_at, updated_at
FROM application
";

/// The replay target of [`Store::approve_application`]. The controller
/// draws a new identifier for each attempt, so a resend must not be bound
/// to it.
const APPROVE_TARGET: &str = "application:approve";

fn read_application(row: &Row<'_>) -> Result<Application, DatabaseError> {
    let state: String = row.get(5)?;
    Ok(Application {
        id: row.get(0)?,
        name: row.get(1)?,
        version: row.get(2)?,
        image_id: row.get(3)?,
        manifest_json: row.get(4)?,
        state: ApplicationState::parse(&state)?,
        approved_at: time_from_sql(row.get(6)?)?,
        withdrawn_at: row
            .get::<_, Option<i64>>(7)?
            .map(time_from_sql)
            .transpose()?,
        disabled_at: row
            .get::<_, Option<i64>>(8)?
            .map(time_from_sql)
            .transpose()?,
        updated_at: time_from_sql(row.get(9)?)?,
    })
}

pub(crate) fn fetch_application(
    conn: &Connection,
    id: &str,
) -> Result<Option<Application>, DatabaseError> {
    let sql = format!("{APPLICATION_SELECT} WHERE id = ?1");
    conn.query_row(&sql, [id], |row| Ok(read_application(row)))
        .optional()?
        .transpose()
}

fn admin_error(refusal: AdminRefusal) -> ApplicationError {
    match refusal {
        AdminRefusal::NotBound => ApplicationError::NotBound,
        AdminRefusal::NotAdministrator => ApplicationError::NotAdministrator,
        AdminRefusal::Database(error) => ApplicationError::Database(error),
    }
}

fn application_detail(mutation: &Mutation, application: &Application) -> AuditDetail {
    let mut detail = mutation_detail(mutation);
    detail.insert("target".to_owned(), application.id.clone());
    detail.insert("name".to_owned(), application.name.clone());
    detail.insert("version".to_owned(), application.version.clone());
    detail.insert("image_id".to_owned(), application.image_id.clone());
    detail
}

fn bound(mutation: &Mutation, id: Option<&str>) -> Mutation {
    match id {
        Some(id) => mutation.bound_to(format!("application:{id}")),
        None => mutation.bound_to(APPROVE_TARGET.to_owned()),
    }
}

impl Store {
    /// Approves a new application: `— → approved` (administrator).
    ///
    /// In one immediate transaction: the replay check (the operation ID
    /// bound to `application.approved` and a fixed approval target, so a
    /// resend that carries a freshly drawn identifier still replays), the
    /// administrator check, then the identifier must be well formed and
    /// unused. The row is inserted `approved`, an `application.approved`
    /// record (target, name, version, image ID, event and operation ID) is
    /// appended and `respond`'s response stored.
    ///
    /// The controller has already validated the manifest and checked
    /// through the runner that the image is present and declares no
    /// volumes; nothing is stored on those refusals.
    ///
    /// # Errors
    ///
    /// [`ApplicationError::NotBound`], [`ApplicationError::NotAdministrator`],
    /// [`ApplicationError::InvalidId`], [`ApplicationError::AlreadyExists`],
    /// [`ApplicationError::OperationConflict`] and
    /// [`ApplicationError::Database`].
    pub fn approve_application<F>(
        &mut self,
        mutation: &Mutation,
        new: &NewApplication,
        respond: F,
    ) -> Result<Outcome<Application>, ApplicationError>
    where
        F: FnOnce(&Application) -> StoredResponse,
    {
        let tx = self.write()?;
        let bound = bound(mutation, None);
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, &bound, action::APPLICATION_APPROVED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let admin = require_administrator(&tx, &bound).map_err(admin_error)?;
        if !is_record_id(&new.id) {
            return Err(ApplicationError::InvalidId);
        }
        if fetch_application(&tx, &new.id)?.is_some() {
            return Err(ApplicationError::AlreadyExists);
        }
        let now = time_to_sql(bound.now())?;
        tx.execute(
            "INSERT INTO application (id, name, version, image_id, manifest_json, state, \
             approved_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, 'approved', ?6, ?6)",
            params![
                new.id,
                new.name,
                new.version,
                new.image_id,
                new.manifest_json,
                now
            ],
        )?;
        if !new.egress.is_off() {
            tx.execute(
                "INSERT INTO application_egress (application_id, external, lan, actuation, \
                 updated_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    new.id,
                    i64::from(new.egress.external),
                    i64::from(new.egress.lan),
                    i64::from(new.egress.actuation),
                    now
                ],
            )?;
        }
        let created =
            fetch_application(&tx, &new.id)?.ok_or(DatabaseError::corrupt("application"))?;
        let mut detail = application_detail(&bound, &created);
        detail.insert("outcome".to_owned(), "approved".to_owned());
        if new.egress.external {
            detail.insert("egress_external".to_owned(), "true".to_owned());
        }
        if new.egress.lan {
            detail.insert("egress_lan".to_owned(), "true".to_owned());
        }
        if new.egress.actuation {
            detail.insert("egress_actuation".to_owned(), "true".to_owned());
        }
        audit::append(
            &tx,
            bound.now(),
            Actor::Principal(admin),
            action::APPLICATION_APPROVED,
            &detail,
        )?;
        let response = respond(&created);
        mutation::record(&tx, &bound, action::APPLICATION_APPROVED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: created,
            response,
        })
    }

    /// Withdraws an approved application: `approved → withdrawn`
    /// (administrator). No new installation of it is accepted; existing
    /// installations keep running and no key is touched.
    ///
    /// One immediate transaction as for
    /// [`approve_application`](Self::approve_application), with the
    /// operation ID bound to `application.withdrawn` and the application.
    ///
    /// # Errors
    ///
    /// [`ApplicationError::UnknownApplication`],
    /// [`ApplicationError::InvalidTransition`] from any state but
    /// `approved`, and the administrator, replay and database errors of
    /// [`approve_application`](Self::approve_application).
    pub fn withdraw_application<F>(
        &mut self,
        mutation: &Mutation,
        id: &str,
        respond: F,
    ) -> Result<Outcome<Application>, ApplicationError>
    where
        F: FnOnce(&Application) -> StoredResponse,
    {
        self.move_application(
            mutation,
            id,
            ApplicationState::Approved,
            ApplicationState::Withdrawn,
            action::APPLICATION_WITHDRAWN,
            respond,
        )
    }

    /// Approves a withdrawn application again: `withdrawn → approved`
    /// (administrator). Touches no key.
    ///
    /// One immediate transaction as for
    /// [`approve_application`](Self::approve_application), with the
    /// operation ID bound to `application.approved` and the application;
    /// the record is `application.approved` with `from = withdrawn`.
    ///
    /// # Errors
    ///
    /// [`ApplicationError::UnknownApplication`],
    /// [`ApplicationError::InvalidTransition`] from any state but
    /// `withdrawn`, and the administrator, replay and database errors of
    /// [`approve_application`](Self::approve_application).
    pub fn reapprove_application<F>(
        &mut self,
        mutation: &Mutation,
        id: &str,
        respond: F,
    ) -> Result<Outcome<Application>, ApplicationError>
    where
        F: FnOnce(&Application) -> StoredResponse,
    {
        self.move_application(
            mutation,
            id,
            ApplicationState::Withdrawn,
            ApplicationState::Approved,
            action::APPLICATION_APPROVED,
            respond,
        )
    }

    fn move_application<F>(
        &mut self,
        mutation: &Mutation,
        id: &str,
        from: ApplicationState,
        to: ApplicationState,
        audit_action: &'static str,
        respond: F,
    ) -> Result<Outcome<Application>, ApplicationError>
    where
        F: FnOnce(&Application) -> StoredResponse,
    {
        let tx = self.write()?;
        let bound = bound(mutation, Some(id));
        if let ReplayCheck::Replayed(stored) = mutation::check(&tx, &bound, audit_action)? {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let admin = require_administrator(&tx, &bound).map_err(admin_error)?;
        let current = fetch_application(&tx, id)?.ok_or(ApplicationError::UnknownApplication)?;
        if current.state != from {
            return Err(ApplicationError::InvalidTransition {
                from: current.state,
            });
        }
        let now = time_to_sql(bound.now())?;
        let sql = match to {
            ApplicationState::Withdrawn => {
                "UPDATE application SET state = 'withdrawn', withdrawn_at = ?2, updated_at = ?2 \
                 WHERE id = ?1 AND state = 'approved'"
            }
            ApplicationState::Approved => {
                "UPDATE application SET state = 'approved', approved_at = ?2, updated_at = ?2 \
                 WHERE id = ?1 AND state = 'withdrawn'"
            }
            ApplicationState::Disabled => return Err(ApplicationError::InvalidTransition { from }),
        };
        if tx.execute(sql, params![id, now])? != 1 {
            return Err(ApplicationError::InvalidTransition { from });
        }
        let updated = fetch_application(&tx, id)?.ok_or(DatabaseError::corrupt("application"))?;
        let mut detail = application_detail(&bound, &updated);
        detail.insert("from".to_owned(), from.as_str().to_owned());
        detail.insert("outcome".to_owned(), to.as_str().to_owned());
        audit::append(
            &tx,
            bound.now(),
            Actor::Principal(admin),
            audit_action,
            &detail,
        )?;
        let response = respond(&updated);
        mutation::record(&tx, &bound, audit_action, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: updated,
            response,
        })
    }

    /// Disables an application: `approved` or `withdrawn` → `disabled`
    /// (administrator; emergency stop, terminal).
    ///
    /// In the same immediate transaction: every undestroyed key of every
    /// installation of the application gains the `application` reason at
    /// its next revision (`key.disabled`, reason `application`), every
    /// current lease of those installations is revoked (`lease.revoked`)
    /// and every `pending` or `running` job of them is cancelled
    /// (`job.cancelled`); then `application.disabled` is appended and
    /// `respond`'s response stored. Every record carries the request's
    /// operation ID. The `application` reason is never removed
    /// ([`Store::clear_app_key_disable_reason`] refuses it): a new version
    /// is a new application.
    ///
    /// # Errors
    ///
    /// [`ApplicationError::UnknownApplication`],
    /// [`ApplicationError::InvalidTransition`] from `disabled`, and the
    /// administrator, replay and database errors of
    /// [`approve_application`](Self::approve_application).
    pub fn disable_application<F>(
        &mut self,
        mutation: &Mutation,
        id: &str,
        respond: F,
    ) -> Result<Outcome<ApplicationDisabled>, ApplicationError>
    where
        F: FnOnce(&ApplicationDisabled) -> StoredResponse,
    {
        let tx = self.write()?;
        let bound = bound(mutation, Some(id));
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, &bound, action::APPLICATION_DISABLED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let admin = require_administrator(&tx, &bound).map_err(admin_error)?;
        let current = fetch_application(&tx, id)?.ok_or(ApplicationError::UnknownApplication)?;
        if current.state == ApplicationState::Disabled {
            return Err(ApplicationError::InvalidTransition {
                from: current.state,
            });
        }
        let now = time_to_sql(bound.now())?;
        let changed = tx.execute(
            "UPDATE application SET state = 'disabled', disabled_at = ?2, updated_at = ?2 \
             WHERE id = ?1 AND state IN ('approved', 'withdrawn')",
            params![id, now],
        )?;
        if changed != 1 {
            return Err(ApplicationError::InvalidTransition {
                from: current.state,
            });
        }
        let actor = Actor::Principal(admin);
        let operation_id = bound.operation_id().map(|op| op.as_str().to_owned());
        let pks: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT k.pk FROM app_key k JOIN installation i ON i.id = k.installation_id \
                 WHERE i.application_id = ?1 AND k.destroyed = 0 AND k.reason_application = 0 \
                 ORDER BY k.pk",
            )?;
            let rows = stmt
                .query_map([id], |row| row.get(0))?
                .collect::<Result<Vec<_>, _>>()?;
            rows
        };
        let mut keys = Vec::with_capacity(pks.len());
        for pk in pks {
            let pk = did_from_sql(&pk)?;
            if let Some(key) = app_key::add_reason_in(
                &tx,
                actor,
                pk,
                KeyDisableReason::Application,
                operation_id.as_deref(),
                bound.now(),
            )? {
                keys.push(key);
            }
        }
        let mut base = mutation_detail(&bound);
        base.insert("cause".to_owned(), "application".to_owned());
        let (revoked, cancelled) =
            revoke_and_cancel(&tx, Scope::Application(id), actor, &base, bound.now())?;
        let updated = fetch_application(&tx, id)?.ok_or(DatabaseError::corrupt("application"))?;
        let mut detail = application_detail(&bound, &updated);
        detail.insert("from".to_owned(), current.state.as_str().to_owned());
        detail.insert("outcome".to_owned(), "disabled".to_owned());
        detail.insert("keys_disabled".to_owned(), keys.len().to_string());
        detail.insert("leases_revoked".to_owned(), revoked.len().to_string());
        detail.insert("jobs_cancelled".to_owned(), cancelled.len().to_string());
        audit::append(
            &tx,
            bound.now(),
            actor,
            action::APPLICATION_DISABLED,
            &detail,
        )?;
        let value = ApplicationDisabled {
            application: updated,
            keys,
            revoked,
            cancelled,
        };
        let response = respond(&value);
        mutation::record(&tx, &bound, action::APPLICATION_DISABLED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh { value, response })
    }

    /// Sets the administrator's approval of the external egress class for
    /// an application (administrator; Step 4f, slice 3).
    ///
    /// One immediate transaction as for
    /// [`approve_application`](Self::approve_application), with the
    /// operation ID bound to `application.egress_changed` and the
    /// application. A change writes one `application.egress_changed`
    /// record (`from`, `to`); setting what is already set writes none. The
    /// approval can be set on an application in any state but narrowing it
    /// is what matters on a `disabled` one, so it is allowed there too.
    /// What is in force for a lease is recomputed at the egress service's
    /// next poll; an installation consented earlier is never widened by it.
    ///
    /// # Errors
    ///
    /// [`ApplicationError::UnknownApplication`], and the administrator,
    /// replay and database errors of
    /// [`approve_application`](Self::approve_application).
    pub fn set_application_egress<F>(
        &mut self,
        mutation: &Mutation,
        id: &str,
        approval: stratum_node_core::EgressApproval,
        respond: F,
    ) -> Result<Outcome<stratum_node_core::EgressApproval>, ApplicationError>
    where
        F: FnOnce(stratum_node_core::EgressApproval) -> StoredResponse,
    {
        let tx = self.write()?;
        let bound = bound(mutation, Some(id));
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, &bound, action::APPLICATION_EGRESS_CHANGED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let admin = require_administrator(&tx, &bound).map_err(admin_error)?;
        let current = fetch_application(&tx, id)?.ok_or(ApplicationError::UnknownApplication)?;
        let before = crate::egress::approval_of(&tx, id)?;
        let now = time_to_sql(bound.now())?;
        if before != approval {
            tx.execute(
                "INSERT INTO application_egress (application_id, external, lan, actuation, \
                 updated_at) VALUES (?1, ?2, ?3, ?4, ?5) \
                 ON CONFLICT (application_id) DO UPDATE SET \
                 external = excluded.external, lan = excluded.lan, \
                 actuation = excluded.actuation, updated_at = excluded.updated_at",
                params![
                    id,
                    i64::from(approval.external),
                    i64::from(approval.lan),
                    i64::from(approval.actuation),
                    now
                ],
            )?;
            let mut detail = application_detail(&bound, &current);
            for (class, was, is) in [
                ("external", before.external, approval.external),
                ("lan", before.lan, approval.lan),
                ("actuation", before.actuation, approval.actuation),
            ] {
                if was != is {
                    detail.insert(format!("from_{class}"), was.to_string());
                    detail.insert(format!("to_{class}"), is.to_string());
                }
            }
            audit::append(
                &tx,
                bound.now(),
                Actor::Principal(admin),
                action::APPLICATION_EGRESS_CHANGED,
                &detail,
            )?;
        }
        let response = respond(approval);
        mutation::record(&tx, &bound, action::APPLICATION_EGRESS_CHANGED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: approval,
            response,
        })
    }

    /// Returns the response stored for an application operation that was
    /// already committed, writing nothing: the read-only form of the replay
    /// check. `id` is `None` for an approval (bound to the fixed approval
    /// target) and the application for the other transitions; `action` is
    /// the operation's audit action.
    ///
    /// # Errors
    ///
    /// [`ApplicationError::OperationConflict`] when the operation ID was
    /// used by a different request, and [`ApplicationError::Database`].
    pub fn application_operation_response(
        &self,
        mutation: &Mutation,
        id: Option<&str>,
        action: &str,
    ) -> Result<Option<StoredResponse>, ApplicationError> {
        let bound = bound(mutation, id);
        Ok(mutation::peek(&self.conn, &bound, action)?)
    }

    /// Reads one application.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn application(&self, id: &str) -> Result<Option<Application>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(None);
        }
        fetch_application(&self.conn, id)
    }

    /// Lists every application with its installation count, ordered by
    /// approval time then identifier (`GET /api/v1/applications`).
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn applications(&self) -> Result<Vec<ApplicationListing>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT a.id, a.name, a.version, a.image_id, a.manifest_json, a.state, \
             a.approved_at, a.withdrawn_at, a.disabled_at, a.updated_at, \
             (SELECT count(*) FROM installation i WHERE i.application_id = a.id) \
             FROM application a ORDER BY a.approved_at, a.id",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(read_application(row).and_then(|application| {
                    Ok(ApplicationListing {
                        application,
                        installations: from_sql_int(row.get(10)?, "installation count")?,
                    })
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter().collect()
    }

    /// Lists the `approved` applications, ordered by approval time then
    /// identifier: the member's catalogue (`GET /api/v1/catalogue`).
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn approved_applications(&self) -> Result<Vec<Application>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let sql = format!("{APPLICATION_SELECT} WHERE state = 'approved' ORDER BY approved_at, id");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map([], |row| Ok(read_application(row)))?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::is_record_id;

    #[test]
    fn record_ids_are_32_lower_case_hex() {
        assert!(is_record_id(&"0a".repeat(16)));
        assert!(!is_record_id(&"0A".repeat(16)));
        assert!(!is_record_id(&"0a".repeat(15)));
        assert!(!is_record_id(&"0g".repeat(16)));
        assert!(!is_record_id(""));
    }
}
