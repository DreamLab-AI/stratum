//! Application key records, disable reasons, key revisions and signer
//! confirmations (Step 3b-1: E3b.2, E3b.4, E3b.30, E3b.31).
//!
//! Each installation owns one application key recorded in the `app_key` table.
//! The store owns the desired state (whether the key is enabled, its disable
//! reasons, its monotonically rising `key_rev`, and whether it is destroyed or
//! marked for destruction) and caches the last state the signer confirmed
//! (`confirmed_state`, `confirmed_rev`, `confirmed_boot`). The signer knows
//! only enabled or disabled at a revision; the disable reasons live here.
//!
//! Every transition is conditional on the key's current state and generation,
//! and appends its audit record (`key.created`, `key.enabled`, `key.disabled`,
//! `key.destroyed`) in the same immediate transaction; a transition whose
//! guard fails changes nothing and writes no audit record (E3b.30).

use std::fmt;

use rusqlite::{params, Connection, OptionalExtension, Row};
use stratum_node_core::{DidNostr, UnixTime};

use crate::audit::{self, action, Actor, AuditDetail};
use crate::db::{
    did_from_sql, from_sql_int, time_from_sql, time_to_sql, to_sql_int, DatabaseError,
};
use crate::store::Store;

/// Why an application key is disabled.
///
/// Reasons form a set on each key: adding one disables the key immediately
/// (dropping it from [`Store::directory_app_keys`]) and raises `key_rev`;
/// removing one re-enables the key only once the reason set is empty and the
/// key is neither destroyed nor marked for destruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum KeyDisableReason {
    /// The key's owner is suspended.
    Suspension,
    /// The key's application was disabled by the administrator.
    Application,
    /// The installation was withdrawn by its owner.
    Withdrawal,
    /// The key was restored from a backup and awaits the owner's `resume`.
    Restore,
}

impl KeyDisableReason {
    /// Returns the wire and audit name of this reason.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Suspension => "suspension",
            Self::Application => "application",
            Self::Withdrawal => "withdrawal",
            Self::Restore => "restore",
        }
    }

    const fn column(self) -> &'static str {
        match self {
            Self::Suspension => "reason_suspension",
            Self::Application => "reason_application",
            Self::Withdrawal => "reason_withdrawal",
            Self::Restore => "reason_restore",
        }
    }
}

impl fmt::Display for KeyDisableReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The state the signer last confirmed for an application key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ConfirmedKeyState {
    /// Signer confirmed the key enabled.
    Enabled,
    /// Signer confirmed the key disabled.
    Disabled,
    /// Signer confirmed the key destroyed.
    Destroyed,
}

impl ConfirmedKeyState {
    /// Returns the stored name of this state.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
            Self::Destroyed => "destroyed",
        }
    }

    fn parse(text: &str) -> Result<Self, DatabaseError> {
        match text {
            "enabled" => Ok(Self::Enabled),
            "disabled" => Ok(Self::Disabled),
            "destroyed" => Ok(Self::Destroyed),
            _ => Err(DatabaseError::corrupt("confirmed_state")),
        }
    }
}

impl fmt::Display for ConfirmedKeyState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The signer's last confirmed state for an application key, with the key
/// revision and signer boot identifier it was confirmed under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyConfirmation {
    /// Confirmed state at the signer.
    pub state: ConfirmedKeyState,
    /// Key revision confirmed.
    pub rev: u64,
    /// Signer boot identifier under which the confirmation was observed.
    pub boot: String,
}

/// Parameters for recording a newly minted application key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAppKey {
    /// The application key's public identity (`did:nostr`).
    pub pk: DidNostr,
    /// The installation identifier this key belongs to.
    pub installation_id: String,
    /// The owning member's `did:nostr`.
    pub owner: DidNostr,
    /// The owner's membership generation.
    pub generation: u64,
    /// The canonical origin this key may sign for.
    pub origin: String,
}

/// One stored application key record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppKey {
    pk: DidNostr,
    installation_id: String,
    owner: DidNostr,
    generation: u64,
    origin: String,
    key_rev: u64,
    enabled: bool,
    reasons: Vec<KeyDisableReason>,
    destroyed: bool,
    destroy_pending: bool,
    confirmed: Option<KeyConfirmation>,
    created_at: UnixTime,
    destroyed_at: Option<UnixTime>,
}

impl AppKey {
    /// Returns the application key's `did:nostr`.
    pub fn pk(&self) -> DidNostr {
        self.pk
    }

    /// Returns the installation identifier.
    pub fn installation_id(&self) -> &str {
        &self.installation_id
    }

    /// Returns the owning member's `did:nostr`.
    pub fn owner(&self) -> DidNostr {
        self.owner
    }

    /// Returns the membership generation the key was created in.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns the canonical origin this key may sign for.
    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// Returns the current key revision in the store.
    pub fn key_rev(&self) -> u64 {
        self.key_rev
    }

    /// Returns `true` when the store's desired state for this key is enabled.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Returns the disable reasons currently held on this key, in a fixed
    /// canonical order.
    pub fn reasons(&self) -> &[KeyDisableReason] {
        &self.reasons
    }

    /// Returns `true` if `reason` is currently set on this key.
    pub fn has_reason(&self, reason: KeyDisableReason) -> bool {
        self.reasons.contains(&reason)
    }

    /// Returns `true` once the key has been destroyed.
    pub fn is_destroyed(&self) -> bool {
        self.destroyed
    }

    /// Returns `true` when the key has been marked for destruction at the
    /// signer (for example by member removal) and is not yet destroyed.
    pub fn is_destroy_pending(&self) -> bool {
        self.destroy_pending
    }

    /// Returns the signer's last confirmed state, if any.
    pub fn confirmed(&self) -> Option<&KeyConfirmation> {
        self.confirmed.as_ref()
    }

    /// Returns when the key record was created.
    pub fn created_at(&self) -> UnixTime {
        self.created_at
    }

    /// Returns when the key was marked destroyed, if it has been.
    pub fn destroyed_at(&self) -> Option<UnixTime> {
        self.destroyed_at
    }
}

/// One entry for the gate directory's `app_keys` list: an enabled, confirmed
/// application key and its active owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DirectoryAppKey {
    /// The application key's `did:nostr`.
    pub pk: DidNostr,
    /// The owning member's `did:nostr`.
    pub owner: DidNostr,
}

/// Errors returned by application key store transitions.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AppKeyError {
    /// No `app_key` row exists for this public key.
    #[error("unknown application key")]
    UnknownKey,
    /// A key with this public key or installation already exists.
    #[error("application key or installation already exists")]
    AlreadyExists,
    /// The owning member does not exist or is at a different generation.
    #[error("owner does not match the given generation")]
    GenerationMismatch,
    /// The key's current state did not satisfy the transition's guard.
    #[error("application key transition guard failed")]
    InvalidTransition,
    /// The database rejected the operation.
    #[error("database error")]
    Database(#[from] DatabaseError),
}

impl From<rusqlite::Error> for AppKeyError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(DatabaseError::from(error))
    }
}

const APP_KEY_SELECT: &str = "
SELECT pk, installation_id, owner, generation, origin, key_rev, enabled,
       reason_suspension, reason_application, reason_withdrawal, reason_restore,
       destroyed, destroy_pending, confirmed_state, confirmed_rev, confirmed_boot,
       created_at, destroyed_at
FROM app_key
";

fn read_app_key(row: &Row<'_>) -> Result<AppKey, DatabaseError> {
    let pk = did_from_sql(&row.get::<_, String>(0)?)?;
    let installation_id: String = row.get(1)?;
    let owner = did_from_sql(&row.get::<_, String>(2)?)?;
    let generation = from_sql_int(row.get(3)?, "generation")?;
    let origin: String = row.get(4)?;
    let key_rev = from_sql_int(row.get(5)?, "key_rev")?;
    let enabled = row.get::<_, i64>(6)? != 0;
    let mut reasons = Vec::new();
    if row.get::<_, i64>(7)? != 0 {
        reasons.push(KeyDisableReason::Suspension);
    }
    if row.get::<_, i64>(8)? != 0 {
        reasons.push(KeyDisableReason::Application);
    }
    if row.get::<_, i64>(9)? != 0 {
        reasons.push(KeyDisableReason::Withdrawal);
    }
    if row.get::<_, i64>(10)? != 0 {
        reasons.push(KeyDisableReason::Restore);
    }
    let destroyed = row.get::<_, i64>(11)? != 0;
    let destroy_pending = row.get::<_, i64>(12)? != 0;
    let confirmed_state: Option<String> = row.get(13)?;
    let confirmed_rev: Option<i64> = row.get(14)?;
    let confirmed_boot: Option<String> = row.get(15)?;
    let confirmed = match (confirmed_state, confirmed_rev, confirmed_boot) {
        (Some(state), Some(rev), Some(boot)) => Some(KeyConfirmation {
            state: ConfirmedKeyState::parse(&state)?,
            rev: from_sql_int(rev, "confirmed_rev")?,
            boot,
        }),
        (None, None, None) => None,
        _ => return Err(DatabaseError::corrupt("confirmed key state")),
    };
    let created_at = time_from_sql(row.get(16)?)?;
    let destroyed_at = row
        .get::<_, Option<i64>>(17)?
        .map(time_from_sql)
        .transpose()?;
    Ok(AppKey {
        pk,
        installation_id,
        owner,
        generation,
        origin,
        key_rev,
        enabled,
        reasons,
        destroyed,
        destroy_pending,
        confirmed,
        created_at,
        destroyed_at,
    })
}

pub(crate) fn fetch_app_key(
    conn: &Connection,
    pk: DidNostr,
) -> Result<Option<AppKey>, DatabaseError> {
    let sql = format!("{APP_KEY_SELECT} WHERE pk = ?1");
    conn.query_row(&sql, [pk.to_string()], |row| Ok(read_app_key(row)))
        .optional()?
        .transpose()
}

fn key_detail(key: &AppKey, operation_id: Option<&str>) -> AuditDetail {
    let mut detail = AuditDetail::new();
    detail.insert("target".to_owned(), key.pk.to_string());
    detail.insert("installation".to_owned(), key.installation_id.clone());
    detail.insert("owner".to_owned(), key.owner.to_string());
    detail.insert("generation".to_owned(), key.generation.to_string());
    detail.insert("rev".to_owned(), key.key_rev.to_string());
    if let Some(op) = operation_id {
        detail.insert("operation_id".to_owned(), op.to_owned());
    }
    detail
}

/// Adds the `suspension` disable reason to every undestroyed key of
/// `(owner, generation)` inside the caller's `suspend_member` transaction.
pub(crate) fn suspend_member_keys(
    tx: &Connection,
    actor: Actor,
    owner: DidNostr,
    generation: u64,
    operation_id: Option<&str>,
    now: UnixTime,
) -> Result<(), DatabaseError> {
    let sql = format!(
        "{APP_KEY_SELECT} WHERE owner = ?1 AND generation = ?2 AND destroyed = 0 \
         AND reason_suspension = 0 ORDER BY pk"
    );
    let mut stmt = tx.prepare(&sql)?;
    let rows: Vec<AppKey> = stmt
        .query_map(params![owner.to_string(), to_sql_int(generation)?], |row| {
            Ok(read_app_key(row))
        })?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);

    for key in rows {
        let next_rev = key
            .key_rev
            .checked_add(1)
            .ok_or_else(DatabaseError::out_of_range)?;
        let changed = tx.execute(
            "UPDATE app_key SET reason_suspension = 1, enabled = 0, key_rev = ?2 \
             WHERE pk = ?1 AND generation = ?3 AND destroyed = 0 AND reason_suspension = 0",
            params![
                key.pk.to_string(),
                to_sql_int(next_rev)?,
                to_sql_int(generation)?
            ],
        )?;
        if changed == 1 {
            let updated = fetch_app_key(tx, key.pk)?.ok_or(DatabaseError::corrupt("app_key"))?;
            let mut detail = key_detail(&updated, operation_id);
            detail.insert(
                "reason".to_owned(),
                KeyDisableReason::Suspension.as_str().to_owned(),
            );
            audit::append(tx, now, actor, action::KEY_DISABLED, &detail)?;
        }
    }
    Ok(())
}

/// Removes the `suspension` disable reason from every undestroyed key of
/// `(owner, generation)` inside the caller's `resume_member` transaction.
/// Any key whose reason set becomes empty (and is not pending destruction) is
/// re-enabled at the next key revision with a `key.enabled` audit record.
pub(crate) fn resume_member_keys(
    tx: &Connection,
    actor: Actor,
    owner: DidNostr,
    generation: u64,
    operation_id: Option<&str>,
    now: UnixTime,
) -> Result<(), DatabaseError> {
    let sql = format!(
        "{APP_KEY_SELECT} WHERE owner = ?1 AND generation = ?2 AND destroyed = 0 \
         AND reason_suspension = 1 ORDER BY pk"
    );
    let mut stmt = tx.prepare(&sql)?;
    let rows: Vec<AppKey> = stmt
        .query_map(params![owner.to_string(), to_sql_int(generation)?], |row| {
            Ok(read_app_key(row))
        })?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);

    for key in rows {
        // A key whose installation is not `active` (never consented, or
        // withdrawn or removed) was not enabled before the suspension, so
        // the resume leaves it disabled (E3b.26). A key with no
        // installation row (the 3b-1 fixture) keeps the 3b-1 rule.
        let installation_active = installation_allows_enable(tx, &key.installation_id)?;
        let becomes_enabled = !key.destroy_pending
            && installation_active
            && !key.has_reason(KeyDisableReason::Application)
            && !key.has_reason(KeyDisableReason::Withdrawal)
            && !key.has_reason(KeyDisableReason::Restore);
        let next_rev = if becomes_enabled {
            key.key_rev
                .checked_add(1)
                .ok_or_else(DatabaseError::out_of_range)?
        } else {
            key.key_rev
        };
        let changed = tx.execute(
            "UPDATE app_key SET reason_suspension = 0, enabled = ?2, key_rev = ?3 \
             WHERE pk = ?1 AND generation = ?4 AND destroyed = 0 AND reason_suspension = 1",
            params![
                key.pk.to_string(),
                i64::from(becomes_enabled),
                to_sql_int(next_rev)?,
                to_sql_int(generation)?
            ],
        )?;
        if changed == 1 && becomes_enabled {
            let updated = fetch_app_key(tx, key.pk)?.ok_or(DatabaseError::corrupt("app_key"))?;
            let detail = key_detail(&updated, operation_id);
            audit::append(tx, now, actor, action::KEY_ENABLED, &detail)?;
        }
    }
    Ok(())
}

/// Marks every undestroyed key of `(owner, generation)` for destruction inside
/// the caller's `remove_member` transaction.
pub(crate) fn mark_member_keys_destroy_pending(
    tx: &Connection,
    owner: DidNostr,
    generation: u64,
) -> Result<(), DatabaseError> {
    tx.execute(
        "UPDATE app_key SET destroy_pending = 1, enabled = 0 \
         WHERE owner = ?1 AND generation = ?2 AND destroyed = 0",
        params![owner.to_string(), to_sql_int(generation)?],
    )?;
    Ok(())
}

/// Whether a key's installation lets the key be enabled: `true` when the
/// installation is `active`, or when no installation row names the key.
fn installation_allows_enable(
    tx: &Connection,
    installation_id: &str,
) -> Result<bool, DatabaseError> {
    let state: Option<String> = tx
        .query_row(
            "SELECT state FROM installation WHERE id = ?1",
            [installation_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(state.is_none_or(|state| state == "active"))
}

/// Inserts a newly minted key, disabled at revision 1, and appends
/// `key.created` with `extra` merged into its detail, inside the caller's
/// transaction. The caller has checked that neither the public key nor the
/// installation has a key.
pub(crate) fn insert_key_in(
    tx: &Connection,
    actor: Actor,
    new_key: &NewAppKey,
    extra: &AuditDetail,
    operation_id: Option<&str>,
    now: UnixTime,
) -> Result<AppKey, DatabaseError> {
    tx.execute(
        "INSERT INTO app_key (pk, installation_id, owner, generation, origin, key_rev, \
         enabled, created_at) VALUES (?1, ?2, ?3, ?4, ?5, 1, 0, ?6)",
        params![
            new_key.pk.to_string(),
            new_key.installation_id,
            new_key.owner.to_string(),
            to_sql_int(new_key.generation)?,
            new_key.origin,
            time_to_sql(now)?,
        ],
    )?;
    let created = fetch_app_key(tx, new_key.pk)?.ok_or(DatabaseError::corrupt("app_key"))?;
    let mut detail = key_detail(&created, operation_id);
    detail.extend(extra.iter().map(|(k, v)| (k.clone(), v.clone())));
    audit::append(tx, now, actor, action::KEY_CREATED, &detail)?;
    Ok(created)
}

/// Adds `reason` to an undestroyed key that lacks it, disabling the key at
/// the next revision and appending `key.disabled` with the reason, inside
/// the caller's transaction. Returns `None`, writing nothing, when the key
/// is unknown, destroyed or already holds the reason.
///
/// Used by the `application` (application disable) and `withdrawal`
/// (installation withdrawal) paths.
pub(crate) fn add_reason_in(
    tx: &Connection,
    actor: Actor,
    pk: DidNostr,
    reason: KeyDisableReason,
    operation_id: Option<&str>,
    now: UnixTime,
) -> Result<Option<AppKey>, DatabaseError> {
    let Some(current) = fetch_app_key(tx, pk)? else {
        return Ok(None);
    };
    if current.destroyed || current.has_reason(reason) {
        return Ok(None);
    }
    let next_rev = current
        .key_rev
        .checked_add(1)
        .ok_or_else(DatabaseError::out_of_range)?;
    let col = reason.column();
    let sql = format!(
        "UPDATE app_key SET {col} = 1, enabled = 0, key_rev = ?2 \
         WHERE pk = ?1 AND generation = ?3 AND destroyed = 0 AND {col} = 0"
    );
    let changed = tx.execute(
        &sql,
        params![
            pk.to_string(),
            to_sql_int(next_rev)?,
            to_sql_int(current.generation)?
        ],
    )?;
    if changed != 1 {
        return Ok(None);
    }
    let updated = fetch_app_key(tx, pk)?.ok_or(DatabaseError::corrupt("app_key"))?;
    let mut detail = key_detail(&updated, operation_id);
    detail.insert("reason".to_owned(), reason.as_str().to_owned());
    audit::append(tx, now, actor, action::KEY_DISABLED, &detail)?;
    Ok(Some(updated))
}

/// Enables a key whose reason set is empty and which is neither enabled,
/// destroyed nor pending destruction, at the next revision, appending
/// `key.enabled`, inside the caller's transaction (consent). Returns the
/// key as it stands; it is unchanged when any guard fails.
pub(crate) fn enable_if_clear_in(
    tx: &Connection,
    actor: Actor,
    pk: DidNostr,
    operation_id: Option<&str>,
    now: UnixTime,
) -> Result<AppKey, DatabaseError> {
    let current = fetch_app_key(tx, pk)?.ok_or(DatabaseError::corrupt("app_key"))?;
    if current.destroyed
        || current.destroy_pending
        || current.enabled
        || !current.reasons.is_empty()
    {
        return Ok(current);
    }
    let next_rev = current
        .key_rev
        .checked_add(1)
        .ok_or_else(DatabaseError::out_of_range)?;
    let changed = tx.execute(
        "UPDATE app_key SET enabled = 1, key_rev = ?2 \
         WHERE pk = ?1 AND destroyed = 0 AND destroy_pending = 0 AND enabled = 0 \
           AND reason_suspension = 0 AND reason_application = 0 \
           AND reason_withdrawal = 0 AND reason_restore = 0",
        params![pk.to_string(), to_sql_int(next_rev)?],
    )?;
    let updated = fetch_app_key(tx, pk)?.ok_or(DatabaseError::corrupt("app_key"))?;
    if changed == 1 {
        let detail = key_detail(&updated, operation_id);
        audit::append(tx, now, actor, action::KEY_ENABLED, &detail)?;
    }
    Ok(updated)
}

/// Removes the `restore` reason from an undestroyed key that holds it,
/// enabling the key at the next revision (with `key.enabled`) when its
/// reason set becomes empty and it is not pending destruction, inside the
/// caller's transaction (the owner's resume after a restore). Returns
/// `None`, writing nothing, when the key does not hold the reason.
pub(crate) fn clear_restore_in(
    tx: &Connection,
    actor: Actor,
    pk: DidNostr,
    operation_id: Option<&str>,
    now: UnixTime,
) -> Result<Option<AppKey>, DatabaseError> {
    let reason = KeyDisableReason::Restore;
    let Some(current) = fetch_app_key(tx, pk)? else {
        return Ok(None);
    };
    if current.destroyed || !current.has_reason(reason) {
        return Ok(None);
    }
    let becomes_enabled =
        !current.destroy_pending && current.reasons.iter().all(|&existing| existing == reason);
    let next_rev = if becomes_enabled {
        current
            .key_rev
            .checked_add(1)
            .ok_or_else(DatabaseError::out_of_range)?
    } else {
        current.key_rev
    };
    let changed = tx.execute(
        "UPDATE app_key SET reason_restore = 0, enabled = ?2, key_rev = ?3 \
         WHERE pk = ?1 AND destroyed = 0 AND reason_restore = 1",
        params![
            pk.to_string(),
            i64::from(becomes_enabled),
            to_sql_int(next_rev)?
        ],
    )?;
    if changed != 1 {
        return Ok(None);
    }
    let updated = fetch_app_key(tx, pk)?.ok_or(DatabaseError::corrupt("app_key"))?;
    if becomes_enabled {
        let detail = key_detail(&updated, operation_id);
        audit::append(tx, now, actor, action::KEY_ENABLED, &detail)?;
    }
    Ok(Some(updated))
}

impl Store {
    /// Records a newly minted application key in the store, disabled at
    /// revision 1, and appends a `key.created` audit record.
    ///
    /// Conditional on `new_key.owner` existing at `new_key.generation`. If
    /// the guard fails or the key/installation already exists, nothing is
    /// written and no audit record is appended.
    ///
    /// # Errors
    ///
    /// [`AppKeyError::GenerationMismatch`], [`AppKeyError::AlreadyExists`] and
    /// [`AppKeyError::Database`].
    pub fn record_app_key(
        &mut self,
        actor: Actor,
        new_key: &NewAppKey,
        operation_id: Option<&str>,
        now: UnixTime,
    ) -> Result<AppKey, AppKeyError> {
        let tx = self.write()?;
        let owner_gen: Option<i64> = tx
            .query_row(
                "SELECT generation FROM member WHERE did = ?1",
                [new_key.owner.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        if owner_gen != Some(to_sql_int(new_key.generation)?) {
            return Err(AppKeyError::GenerationMismatch);
        }
        let exists: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM app_key WHERE pk = ?1 OR installation_id = ?2)",
            params![new_key.pk.to_string(), new_key.installation_id],
            |row| row.get(0),
        )?;
        if exists {
            return Err(AppKeyError::AlreadyExists);
        }
        tx.execute(
            "INSERT INTO app_key (pk, installation_id, owner, generation, origin, key_rev, \
             enabled, created_at) VALUES (?1, ?2, ?3, ?4, ?5, 1, 0, ?6)",
            params![
                new_key.pk.to_string(),
                new_key.installation_id,
                new_key.owner.to_string(),
                to_sql_int(new_key.generation)?,
                new_key.origin,
                time_to_sql(now)?,
            ],
        )?;
        let created = fetch_app_key(&tx, new_key.pk)?.ok_or(DatabaseError::corrupt("app_key"))?;
        let detail = key_detail(&created, operation_id);
        audit::append(&tx, now, actor, action::KEY_CREATED, &detail)?;
        tx.commit()?;
        Ok(created)
    }

    /// Enables an application key whose disable-reason set is empty and which
    /// is neither enabled, destroyed nor pending destruction, raising
    /// `key_rev` by 1 and appending `key.enabled`.
    ///
    /// # Errors
    ///
    /// [`AppKeyError::UnknownKey`], [`AppKeyError::GenerationMismatch`],
    /// [`AppKeyError::InvalidTransition`] and [`AppKeyError::Database`].
    pub fn enable_app_key(
        &mut self,
        actor: Actor,
        pk: DidNostr,
        generation: u64,
        operation_id: Option<&str>,
        now: UnixTime,
    ) -> Result<AppKey, AppKeyError> {
        let tx = self.write()?;
        let current = fetch_app_key(&tx, pk)?.ok_or(AppKeyError::UnknownKey)?;
        if current.generation != generation {
            return Err(AppKeyError::GenerationMismatch);
        }
        if current.destroyed
            || current.destroy_pending
            || current.enabled
            || !current.reasons.is_empty()
        {
            return Err(AppKeyError::InvalidTransition);
        }
        let next_rev = current
            .key_rev
            .checked_add(1)
            .ok_or_else(DatabaseError::out_of_range)?;
        let changed = tx.execute(
            "UPDATE app_key SET enabled = 1, key_rev = ?2 \
             WHERE pk = ?1 AND generation = ?3 AND destroyed = 0 AND destroy_pending = 0 \
               AND enabled = 0 AND reason_suspension = 0 AND reason_application = 0 \
               AND reason_withdrawal = 0 AND reason_restore = 0",
            params![
                pk.to_string(),
                to_sql_int(next_rev)?,
                to_sql_int(generation)?
            ],
        )?;
        if changed != 1 {
            return Err(AppKeyError::InvalidTransition);
        }
        let updated = fetch_app_key(&tx, pk)?.ok_or(DatabaseError::corrupt("app_key"))?;
        let detail = key_detail(&updated, operation_id);
        audit::append(&tx, now, actor, action::KEY_ENABLED, &detail)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Adds a disable `reason` to an undestroyed application key, disables it,
    /// raises `key_rev` by 1, and appends `key.disabled`.
    ///
    /// Conditional on the key existing at `generation`, not being destroyed,
    /// and not already holding `reason`.
    ///
    /// # Errors
    ///
    /// [`AppKeyError::UnknownKey`], [`AppKeyError::GenerationMismatch`],
    /// [`AppKeyError::InvalidTransition`] and [`AppKeyError::Database`].
    pub fn disable_app_key(
        &mut self,
        actor: Actor,
        pk: DidNostr,
        generation: u64,
        reason: KeyDisableReason,
        operation_id: Option<&str>,
        now: UnixTime,
    ) -> Result<AppKey, AppKeyError> {
        let tx = self.write()?;
        let current = fetch_app_key(&tx, pk)?.ok_or(AppKeyError::UnknownKey)?;
        if current.generation != generation {
            return Err(AppKeyError::GenerationMismatch);
        }
        if current.destroyed || current.has_reason(reason) {
            return Err(AppKeyError::InvalidTransition);
        }
        let next_rev = current
            .key_rev
            .checked_add(1)
            .ok_or_else(DatabaseError::out_of_range)?;
        let col = reason.column();
        let sql = format!(
            "UPDATE app_key SET {col} = 1, enabled = 0, key_rev = ?2 \
             WHERE pk = ?1 AND generation = ?3 AND destroyed = 0 AND {col} = 0"
        );
        let changed = tx.execute(
            &sql,
            params![
                pk.to_string(),
                to_sql_int(next_rev)?,
                to_sql_int(generation)?
            ],
        )?;
        if changed != 1 {
            return Err(AppKeyError::InvalidTransition);
        }
        let updated = fetch_app_key(&tx, pk)?.ok_or(DatabaseError::corrupt("app_key"))?;
        let mut detail = key_detail(&updated, operation_id);
        detail.insert("reason".to_owned(), reason.as_str().to_owned());
        audit::append(&tx, now, actor, action::KEY_DISABLED, &detail)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Removes `reason` from an undestroyed application key. If the reason
    /// set becomes empty (and the key is not pending destruction), re-enables
    /// the key at `key_rev + 1` and appends `key.enabled`.
    ///
    /// Only the reasons the lifecycle removes may be cleared: `suspension`
    /// (by resume) and `restore` (by the owner's resume after a restore).
    /// `withdrawal` ends in destruction and `application` is never lifted (a
    /// new version is a new application), so clearing either is refused with
    /// [`AppKeyError::InvalidTransition`], changing nothing and writing no
    /// audit record.
    ///
    /// Removing a reason while another remains changes the reason set and
    /// writes no audit record: the contract's audit for a removed reason is
    /// `key.enabled`, written when the set becomes empty.
    ///
    /// # Errors
    ///
    /// [`AppKeyError::UnknownKey`], [`AppKeyError::GenerationMismatch`],
    /// [`AppKeyError::InvalidTransition`] and [`AppKeyError::Database`].
    pub fn clear_app_key_disable_reason(
        &mut self,
        actor: Actor,
        pk: DidNostr,
        generation: u64,
        reason: KeyDisableReason,
        operation_id: Option<&str>,
        now: UnixTime,
    ) -> Result<AppKey, AppKeyError> {
        let tx = self.write()?;
        let current = fetch_app_key(&tx, pk)?.ok_or(AppKeyError::UnknownKey)?;
        if current.generation != generation {
            return Err(AppKeyError::GenerationMismatch);
        }
        let removable = matches!(
            reason,
            KeyDisableReason::Suspension | KeyDisableReason::Restore
        );
        if !removable || current.destroyed || !current.has_reason(reason) {
            return Err(AppKeyError::InvalidTransition);
        }
        let becomes_enabled =
            !current.destroy_pending && current.reasons.iter().all(|&existing| existing == reason);
        let next_rev = if becomes_enabled {
            current
                .key_rev
                .checked_add(1)
                .ok_or_else(DatabaseError::out_of_range)?
        } else {
            current.key_rev
        };
        let col = reason.column();
        let sql = format!(
            "UPDATE app_key SET {col} = 0, enabled = ?2, key_rev = ?3 \
             WHERE pk = ?1 AND generation = ?4 AND destroyed = 0 AND {col} = 1"
        );
        let changed = tx.execute(
            &sql,
            params![
                pk.to_string(),
                i64::from(becomes_enabled),
                to_sql_int(next_rev)?,
                to_sql_int(generation)?
            ],
        )?;
        if changed != 1 {
            return Err(AppKeyError::InvalidTransition);
        }
        let updated = fetch_app_key(&tx, pk)?.ok_or(DatabaseError::corrupt("app_key"))?;
        if becomes_enabled {
            let detail = key_detail(&updated, operation_id);
            audit::append(&tx, now, actor, action::KEY_ENABLED, &detail)?;
        }
        tx.commit()?;
        Ok(updated)
    }

    /// Marks one undestroyed application key for destruction: the intent,
    /// recorded before the signer is asked (a withdrawn installation's key,
    /// once its disable is confirmed). The key reconcile then destroys it
    /// on the signer and records it with
    /// [`mark_app_key_destroyed`](Self::mark_app_key_destroyed); a crash in
    /// between leaves the intent for the next reconcile. The key stays
    /// disabled and its revision is unchanged, so a confirmed disable still
    /// counts. Marking a key already pending writes nothing. No audit record
    /// is written here: `key.destroyed` records the destruction.
    ///
    /// # Errors
    ///
    /// [`AppKeyError::UnknownKey`], [`AppKeyError::GenerationMismatch`],
    /// [`AppKeyError::InvalidTransition`] (destroyed, or still enabled) and
    /// [`AppKeyError::Database`].
    pub fn mark_app_key_destroy_pending(
        &mut self,
        pk: DidNostr,
        generation: u64,
    ) -> Result<AppKey, AppKeyError> {
        let tx = self.write()?;
        let current = fetch_app_key(&tx, pk)?.ok_or(AppKeyError::UnknownKey)?;
        if current.generation != generation {
            return Err(AppKeyError::GenerationMismatch);
        }
        if current.destroyed || current.enabled {
            return Err(AppKeyError::InvalidTransition);
        }
        if current.destroy_pending {
            return Ok(current);
        }
        let changed = tx.execute(
            "UPDATE app_key SET destroy_pending = 1 \
             WHERE pk = ?1 AND generation = ?2 AND destroyed = 0 AND enabled = 0",
            params![pk.to_string(), to_sql_int(generation)?],
        )?;
        if changed != 1 {
            return Err(AppKeyError::InvalidTransition);
        }
        let updated = fetch_app_key(&tx, pk)?.ok_or(DatabaseError::corrupt("app_key"))?;
        tx.commit()?;
        Ok(updated)
    }

    /// Marks an undestroyed application key as destroyed (after the signer has
    /// destroyed it), raising `key_rev` by 1 and appending `key.destroyed`.
    ///
    /// # Errors
    ///
    /// [`AppKeyError::UnknownKey`], [`AppKeyError::GenerationMismatch`],
    /// [`AppKeyError::InvalidTransition`] and [`AppKeyError::Database`].
    pub fn mark_app_key_destroyed(
        &mut self,
        actor: Actor,
        pk: DidNostr,
        generation: u64,
        operation_id: Option<&str>,
        now: UnixTime,
    ) -> Result<AppKey, AppKeyError> {
        let tx = self.write()?;
        let current = fetch_app_key(&tx, pk)?.ok_or(AppKeyError::UnknownKey)?;
        if current.generation != generation {
            return Err(AppKeyError::GenerationMismatch);
        }
        if current.destroyed {
            return Err(AppKeyError::InvalidTransition);
        }
        let next_rev = current
            .key_rev
            .checked_add(1)
            .ok_or_else(DatabaseError::out_of_range)?;
        let changed = tx.execute(
            "UPDATE app_key SET destroyed = 1, destroy_pending = 0, enabled = 0, \
             key_rev = ?2, destroyed_at = ?3 \
             WHERE pk = ?1 AND generation = ?4 AND destroyed = 0",
            params![
                pk.to_string(),
                to_sql_int(next_rev)?,
                time_to_sql(now)?,
                to_sql_int(generation)?
            ],
        )?;
        if changed != 1 {
            return Err(AppKeyError::InvalidTransition);
        }
        let updated = fetch_app_key(&tx, pk)?.ok_or(DatabaseError::corrupt("app_key"))?;
        let detail = key_detail(&updated, operation_id);
        audit::append(&tx, now, actor, action::KEY_DESTROYED, &detail)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Records the signer's confirmation of an application key's state at a
    /// key revision and signer boot identifier.
    ///
    /// # Errors
    ///
    /// [`AppKeyError::UnknownKey`] and [`AppKeyError::Database`].
    pub fn record_app_key_confirmation(
        &mut self,
        pk: DidNostr,
        confirmation: &KeyConfirmation,
    ) -> Result<AppKey, AppKeyError> {
        let tx = self.write()?;
        let current = fetch_app_key(&tx, pk)?.ok_or(AppKeyError::UnknownKey)?;
        // Never overwrite a confirmation from the same boot with a lower rev.
        let keep_old = current
            .confirmed
            .as_ref()
            .is_some_and(|old| old.boot == confirmation.boot && confirmation.rev < old.rev);
        if !keep_old {
            tx.execute(
                "UPDATE app_key SET confirmed_state = ?2, confirmed_rev = ?3, confirmed_boot = ?4 \
                 WHERE pk = ?1",
                params![
                    pk.to_string(),
                    confirmation.state.as_str(),
                    to_sql_int(confirmation.rev)?,
                    confirmation.boot,
                ],
            )?;
        }
        let updated = fetch_app_key(&tx, pk)?.ok_or(DatabaseError::corrupt("app_key"))?;
        tx.commit()?;
        Ok(updated)
    }

    /// Marks every undestroyed application key disabled with reason `restore`
    /// at its revision plus one, clearing cached signer confirmations, and
    /// appends one `key.disabled` (`reason = restore`) audit record per key,
    /// each naming `operation_id` (the restore's own identifier), so every
    /// record carries actor, target, generation and operation as E3b.30
    /// asks.
    ///
    /// Called during offline restore to match `StagedKeystore::install_into`,
    /// which writes every restored application key disabled at `rev + 1`
    /// (E3b.4).
    ///
    /// # Errors
    ///
    /// [`AppKeyError::Database`].
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_store::Store;
    /// use stratum_node_core::UnixTime;
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # let dir = tempfile::tempdir()?;
    /// let mut store = Store::open(dir.path().join("stratum.db"))?;
    /// // A fresh store holds no application keys, so none is restored.
    /// let restored = store.mark_all_app_keys_restored_with_operation(
    ///     UnixTime::from_secs(1_700_000_000),
    ///     "restore-1",
    /// )?;
    /// assert!(restored.is_empty());
    /// # Ok(())
    /// # }
    /// ```
    pub fn mark_all_app_keys_restored_with_operation(
        &mut self,
        now: UnixTime,
        operation_id: &str,
    ) -> Result<Vec<AppKey>, AppKeyError> {
        self.restore_app_keys(operation_id, now)
    }

    fn restore_app_keys(
        &mut self,
        operation_id: &str,
        now: UnixTime,
    ) -> Result<Vec<AppKey>, AppKeyError> {
        let tx = self.write()?;
        let sql = format!("{APP_KEY_SELECT} WHERE destroyed = 0 ORDER BY pk");
        let mut stmt = tx.prepare(&sql)?;
        let rows: Vec<AppKey> = stmt
            .query_map([], |row| Ok(read_app_key(row)))?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);

        let mut updated_keys = Vec::with_capacity(rows.len());
        for key in rows {
            let next_rev = key
                .key_rev
                .checked_add(1)
                .ok_or_else(DatabaseError::out_of_range)?;
            tx.execute(
                "UPDATE app_key SET reason_restore = 1, enabled = 0, key_rev = ?2, \
                 confirmed_state = NULL, confirmed_rev = NULL, confirmed_boot = NULL \
                 WHERE pk = ?1 AND destroyed = 0",
                params![key.pk.to_string(), to_sql_int(next_rev)?],
            )?;
            let updated = fetch_app_key(&tx, key.pk)?.ok_or(DatabaseError::corrupt("app_key"))?;
            let mut detail = key_detail(&updated, Some(operation_id));
            detail.insert(
                "reason".to_owned(),
                KeyDisableReason::Restore.as_str().to_owned(),
            );
            audit::append(&tx, now, Actor::Operator, action::KEY_DISABLED, &detail)?;
            updated_keys.push(updated);
        }
        tx.commit()?;
        Ok(updated_keys)
    }

    /// Reads one application key by its public key.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn app_key(&self, pk: DidNostr) -> Result<Option<AppKey>, DatabaseError> {
        if self.schema < crate::schema::STEP4_SCHEMA_VERSION {
            return Ok(None);
        }
        fetch_app_key(&self.conn, pk)
    }

    /// Lists every application key record in the store, ordered by public key.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn app_keys(&self) -> Result<Vec<AppKey>, DatabaseError> {
        if self.schema < crate::schema::STEP4_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let sql = format!("{APP_KEY_SELECT} ORDER BY pk");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map([], |row| Ok(read_app_key(row)))?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter().collect()
    }

    /// Lists every undestroyed application key in the store (enabled or
    /// disabled), ordered by public key. Used for backup consistency checks
    /// and `verify-restore` (E3b.4).
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn undestroyed_app_keys(&self) -> Result<Vec<AppKey>, DatabaseError> {
        if self.schema < crate::schema::STEP4_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let sql = format!("{APP_KEY_SELECT} WHERE destroyed = 0 ORDER BY pk");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map([], |row| Ok(read_app_key(row)))?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter().collect()
    }

    /// Lists the application keys to publish in the gate directory's
    /// `app_keys` field: undestroyed, enabled, confirmed enabled at the
    /// current key revision, with an empty disable-reason set, whose owner is
    /// `active` in the key's generation, and whose application (if present) is
    /// not `disabled`.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn directory_app_keys(&self) -> Result<Vec<DirectoryAppKey>, DatabaseError> {
        if self.schema < crate::schema::STEP4_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT k.pk, k.owner
             FROM app_key k
             JOIN member m ON m.did = k.owner
             LEFT JOIN installation i ON i.id = k.installation_id
             LEFT JOIN application a ON a.id = i.application_id
             WHERE k.destroyed = 0
               AND k.destroy_pending = 0
               AND k.enabled = 1
               AND k.reason_suspension = 0
               AND k.reason_application = 0
               AND k.reason_withdrawal = 0
               AND k.reason_restore = 0
               AND k.confirmed_state = 'enabled'
               AND k.confirmed_rev = k.key_rev
               AND m.state = 'active'
               AND m.generation = k.generation
               AND (a.state IS NULL OR a.state <> 'disabled')
             ORDER BY k.pk",
        )?;
        let rows = stmt
            .query_map([], |row| {
                let pk: String = row.get(0)?;
                let owner: String = row.get(1)?;
                Ok((pk, owner))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(|(pk, owner)| {
                Ok(DirectoryAppKey {
                    pk: did_from_sql(&pk)?,
                    owner: did_from_sql(&owner)?,
                })
            })
            .collect()
    }
}
