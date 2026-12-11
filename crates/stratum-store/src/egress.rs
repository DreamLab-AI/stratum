//! Approved egress (Step 4f, slice 3): what the administrator approved,
//! what each member consented to, what the egress service reports and what
//! the day's budget has left.
//!
//! | Table | Written by | Read by |
//! |---|---|---|
//! | `application_egress` | [`Store::approve_application`](crate::Store::approve_application), [`Store::set_application_egress`](crate::Store::set_application_egress) | the egress view, the consent |
//! | `installation_egress` | [`Store::consent_installation`](crate::Store::consent_installation), in the consent's own transaction | the egress view, the member's view |
//! | `egress_usage` | [`Store::record_egress_usage`] | the audit of an ended lease |
//! | `egress_day` | [`Store::record_egress_usage`] | the view's byte cap |
//!
//! The store never reads a request for a destination: `installation_egress`
//! holds the set the node computed at the consent, passed in by the
//! controller as a closure's result, and what is compared with the
//! member's hash is the node's own computation, in the consent's
//! transaction.
//!
//! The egress service is the enforcement point and can misreport: the store
//! takes a report only as growth (the larger of what is held and what is
//! reported, per counter), and bounds how many rows one lease may hold, so
//! a compromised service cannot lower a figure, make the audit log grow
//! without limit, or change the owner's day budget by more than the bytes
//! it claims.

use rusqlite::{params, Connection, OptionalExtension};
use stratum_node_core::{DidNostr, EgressDestination, UnixTime};

use crate::audit::{self, action, Actor, AuditDetail};
use crate::db::{did_from_sql, from_sql_int, time_from_sql, time_to_sql, DatabaseError};
use crate::schema::DB_SCHEMA_VERSION;
use crate::store::Store;

/// The most distinct destinations one lease may hold usage rows for.
pub const MAX_USAGE_DESTINATIONS_PER_LEASE: usize = 16;

/// The most distinct refusals one lease may hold rows for.
pub const MAX_REFUSALS_PER_LEASE: usize = 9;

/// The most usage rows audited in one call, so that no one transaction is
/// unbounded.
const AUDIT_BATCH: i64 = 200;

/// Seconds in a UTC day.
pub const SECS_PER_DAY: u64 = 86_400;

/// What the consent's closure sees: the rows the node's computation of the
/// terms reads, taken in the consent's own transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressInputs {
    /// The application's manifest, as stored at approval.
    pub manifest_json: String,
    /// Whether the administrator approved the external class.
    pub approved_external: bool,
}

/// The terms the node computed for a consent: what the member must have
/// agreed to, and the hash to compare with theirs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressOffer {
    /// The destinations on offer; empty when there is nothing to consent to.
    pub destinations: Vec<EgressDestination>,
    /// The secret names the application declares.
    pub secrets: Vec<String>,
    /// The node's hash of the terms.
    pub terms_sha256: [u8; 32],
}

impl EgressOffer {
    /// The offer of an application with nothing to consent to: no
    /// destinations. A consent against it asks for no hash and stores
    /// nothing.
    pub fn none() -> Self {
        Self {
            destinations: Vec::new(),
            secrets: Vec::new(),
            terms_sha256: [0; 32],
        }
    }
}

/// What a consent stored: the node's computation, never the request's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressConsentRecord {
    /// The hash the member presented and the node confirmed.
    pub terms_sha256: [u8; 32],
    /// The destinations consented to.
    pub destinations: Vec<EgressDestination>,
    /// The secret names the consent covered.
    pub secrets: Vec<String>,
    /// When it was recorded.
    pub consented_at: UnixTime,
}

/// A current lease with a consent to egress, with the rows the view needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressLeaseInput {
    /// The lease.
    pub lease: String,
    /// The installation.
    pub installation: String,
    /// The application.
    pub application: String,
    /// The owner.
    pub owner: DidNostr,
    /// When the lease expires.
    pub deadline: UnixTime,
    /// The manifest, as stored at approval.
    pub manifest_json: String,
    /// Whether the external class is approved now.
    pub approved_external: bool,
    /// The destinations the member consented to.
    pub consented: Vec<EgressDestination>,
    /// The bytes the service has reported for this lease so far (carried,
    /// both ways), for the byte cap's arithmetic.
    pub bytes_so_far: u64,
}

/// One cumulative figure the egress service reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressUsageRow {
    /// The lease.
    pub lease: String,
    /// The destination host, or `-` for refusals past the cap.
    pub host: String,
    /// The destination port (1 for the `-` host).
    pub port: u16,
    /// Empty for bytes carried; a short reason for a refusal.
    pub reason: String,
    /// Tunnels opened (or refusals counted).
    pub tunnels: u64,
    /// Bytes from the job to the destination.
    pub bytes_up: u64,
    /// Bytes from the destination to the job.
    pub bytes_down: u64,
}

/// What [`Store::record_egress_usage`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EgressRecorded {
    /// Rows taken.
    pub taken: usize,
    /// Rows left out: unknown lease, or past a per-lease bound.
    pub left_out: usize,
    /// Audit records written for leases that have ended.
    pub audited: usize,
    /// Bytes added to owners' days.
    pub day_bytes_added: u64,
}

/// The most a single usage counter (a destination's bytes up, bytes down or
/// tunnels on one lease) may report: 2^40, one tebibyte. A row above it is
/// left out, never stored: the service is not trusted with its own counters,
/// and a value near `i64::MAX` would overflow the sums the caps are
/// computed from and stop egress for every lease on the node.
pub const MAX_REPORTED_COUNTER: u64 = 1 << 40;

fn sql_u64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn destinations_from_json(text: &str) -> Result<Vec<EgressDestination>, DatabaseError> {
    serde_json::from_str(text).map_err(|_| DatabaseError::corrupt("egress destinations"))
}

impl Store {
    /// Returns whether the administrator approved the external class for
    /// `application`. No row is off; so is a file older than schema 9.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn application_egress_external(&self, application: &str) -> Result<bool, DatabaseError> {
        if self.schema < DB_SCHEMA_VERSION {
            return Ok(false);
        }
        Ok(self
            .conn
            .query_row(
                "SELECT external FROM application_egress WHERE application_id = ?1",
                [application],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .is_some_and(|external| external == 1))
    }

    /// Returns what the member consented to for `installation`, if they
    /// consented to egress.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn installation_egress(
        &self,
        installation: &str,
    ) -> Result<Option<EgressConsentRecord>, DatabaseError> {
        if self.schema < DB_SCHEMA_VERSION {
            return Ok(None);
        }
        let row = self
            .conn
            .query_row(
                "SELECT terms_sha256, destinations_json, secrets_json, consented_at \
                 FROM installation_egress WHERE installation_id = ?1",
                [installation],
                |row| {
                    Ok((
                        row.get::<_, Vec<u8>>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                    ))
                },
            )
            .optional()?;
        row.map(|(sha, destinations, secrets, at)| {
            Ok(EgressConsentRecord {
                terms_sha256: sha
                    .try_into()
                    .map_err(|_| DatabaseError::corrupt("terms_sha256"))?,
                destinations: destinations_from_json(&destinations)?,
                secrets: serde_json::from_str(&secrets)
                    .map_err(|_| DatabaseError::corrupt("egress secrets"))?,
                consented_at: time_from_sql(at)?,
            })
        })
        .transpose()
    }

    /// Lists the current leases (`claimed` or `started`) of an `active`
    /// installation of an `active` member, in the generation the lease
    /// was claimed in, whose application is not `disabled` and whose
    /// installation has a consent to egress. The controller reduces each
    /// to what the lease may reach.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn egress_lease_inputs(&self) -> Result<Vec<EgressLeaseInput>, DatabaseError> {
        self.egress_lease_inputs_for(None)
    }

    /// [`egress_lease_inputs`](Self::egress_lease_inputs) for one lease.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn egress_lease_input(
        &self,
        lease: &str,
    ) -> Result<Option<EgressLeaseInput>, DatabaseError> {
        Ok(self
            .egress_lease_inputs_for(Some(lease))?
            .into_iter()
            .next())
    }

    fn egress_lease_inputs_for(
        &self,
        lease: Option<&str>,
    ) -> Result<Vec<EgressLeaseInput>, DatabaseError> {
        if self.schema < DB_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT l.id, l.installation_id, a.id, l.owner, l.deadline, a.manifest_json, \
             COALESCE(ae.external, 0), ie.destinations_json, \
             (SELECT COALESCE(SUM(u.bytes_up + u.bytes_down), 0) FROM egress_usage u \
              WHERE u.lease_id = l.id AND u.reason = '') \
             FROM lease l \
             JOIN installation i ON i.id = l.installation_id \
             JOIN member m ON m.did = i.owner \
             JOIN application a ON a.id = i.application_id \
             JOIN installation_egress ie ON ie.installation_id = i.id \
             LEFT JOIN application_egress ae ON ae.application_id = a.id \
             WHERE l.state IN ('claimed', 'started') \
               AND i.state = 'active' AND i.generation = l.generation \
               AND m.state = 'active' AND m.generation = l.generation \
               AND a.state <> 'disabled' \
               AND (?1 IS NULL OR l.id = ?1) \
             ORDER BY l.id",
        )?;
        let rows = stmt
            .query_map([lease], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, i64>(8)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(
                |(
                    lease,
                    installation,
                    application,
                    owner,
                    deadline,
                    manifest_json,
                    approved,
                    consented,
                    so_far,
                )| {
                    Ok(EgressLeaseInput {
                        lease,
                        installation,
                        application,
                        owner: did_from_sql(&owner)?,
                        deadline: time_from_sql(deadline)?,
                        manifest_json,
                        approved_external: approved == 1,
                        consented: destinations_from_json(&consented)?,
                        bytes_so_far: from_sql_int(so_far, "egress bytes")?,
                    })
                },
            )
            .collect()
    }

    /// Returns the bytes an owner's leases carried on `day` (days since the
    /// epoch, UTC).
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn egress_day_bytes(&self, owner: DidNostr, day: u64) -> Result<u64, DatabaseError> {
        if self.schema < DB_SCHEMA_VERSION {
            return Ok(0);
        }
        let bytes: Option<i64> = self
            .conn
            .query_row(
                "SELECT bytes FROM egress_day WHERE owner = ?1 AND day = ?2",
                params![owner.to_string(), sql_u64(day)],
                |row| row.get(0),
            )
            .optional()?;
        bytes.map_or(Ok(0), |bytes| from_sql_int(bytes, "egress day bytes"))
    }

    /// Takes the egress service's cumulative figures, then writes the audit
    /// records of leases that have ended, in one transaction.
    ///
    /// Each figure is kept as the larger of what is held and what is
    /// reported, so a report cannot lower anything; the growth in bytes is
    /// added to the owner's day (`now`'s UTC day). A row for a lease that
    /// does not exist is left out, as is a row that would give one lease
    /// more than [`MAX_USAGE_DESTINATIONS_PER_LEASE`] destinations or
    /// [`MAX_REFUSALS_PER_LEASE`] refusals. Then, for every unaudited row
    /// whose lease is no longer `claimed` or `started`, one `egress.used`
    /// (reason empty) or `egress.refused` record is written and the row
    /// marked, at most 200 a call.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn record_egress_usage(
        &mut self,
        now: UnixTime,
        rows: &[EgressUsageRow],
    ) -> Result<EgressRecorded, DatabaseError> {
        if self.schema < DB_SCHEMA_VERSION {
            return Ok(EgressRecorded::default());
        }
        let tx = self.write()?;
        let mut done = EgressRecorded::default();
        let day = now.as_secs() / SECS_PER_DAY;
        for row in rows {
            // Only a lease of an installation that consented to egress has
            // anything to report; no other lease can be given usage.
            let owner: Option<String> = tx
                .query_row(
                    "SELECT l.owner FROM lease l \
                     JOIN installation_egress ie ON ie.installation_id = l.installation_id \
                     WHERE l.id = ?1",
                    [&row.lease],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(owner) = owner else {
                done.left_out += 1;
                continue;
            };
            if row.host.is_empty()
                || row.port == 0
                || row.bytes_up > MAX_REPORTED_COUNTER
                || row.bytes_down > MAX_REPORTED_COUNTER
                || row.tunnels > MAX_REPORTED_COUNTER
            {
                done.left_out += 1;
                continue;
            }
            let held: Option<(i64, i64)> = tx
                .query_row(
                    "SELECT bytes_up, bytes_down FROM egress_usage \
                     WHERE lease_id = ?1 AND host = ?2 AND port = ?3 AND reason = ?4",
                    params![row.lease, row.host, row.port, row.reason],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if held.is_none()
                && !room_for(
                    &tx,
                    &row.lease,
                    if row.reason.is_empty() {
                        RowKind::Used
                    } else {
                        RowKind::Refused
                    },
                )?
            {
                done.left_out += 1;
                continue;
            }
            let (held_up, held_down) = held.unwrap_or((0, 0));
            let up = sql_u64(row.bytes_up);
            let down = sql_u64(row.bytes_down);
            let grown = u64::try_from(up.saturating_sub(held_up).max(0))
                .unwrap_or(0)
                .saturating_add(u64::try_from(down.saturating_sub(held_down).max(0)).unwrap_or(0));
            tx.execute(
                "INSERT INTO egress_usage (lease_id, host, port, reason, tunnels, bytes_up, \
                 bytes_down) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
                 ON CONFLICT (lease_id, host, port, reason) DO UPDATE SET \
                 tunnels = max(tunnels, excluded.tunnels), \
                 bytes_up = max(bytes_up, excluded.bytes_up), \
                 bytes_down = max(bytes_down, excluded.bytes_down)",
                params![
                    row.lease,
                    row.host,
                    row.port,
                    row.reason,
                    sql_u64(row.tunnels),
                    up,
                    down
                ],
            )?;
            if grown > 0 {
                tx.execute(
                    "INSERT INTO egress_day (owner, day, bytes) VALUES (?1, ?2, ?3) \
                     ON CONFLICT (owner, day) DO UPDATE SET \
                     bytes = min(bytes + excluded.bytes, 9223372036854775807)",
                    params![owner, sql_u64(day), sql_u64(grown)],
                )?;
                done.day_bytes_added = done.day_bytes_added.saturating_add(grown);
            }
            done.taken += 1;
        }
        done.audited = audit_ended(&tx, now)?;
        tx.commit()?;
        Ok(done)
    }
}

/// The two kinds of usage row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowKind {
    /// Bytes carried to a destination.
    Used,
    /// A refusal.
    Refused,
}

/// Whether a lease may take one more distinct row of the kind.
fn room_for(conn: &Connection, lease: &str, kind: RowKind) -> Result<bool, DatabaseError> {
    let (count, limit): (i64, usize) = if kind == RowKind::Used {
        (
            conn.query_row(
                "SELECT count(*) FROM egress_usage WHERE lease_id = ?1 AND reason = ''",
                [lease],
                |r| r.get(0),
            )?,
            MAX_USAGE_DESTINATIONS_PER_LEASE,
        )
    } else {
        (
            conn.query_row(
                "SELECT count(*) FROM egress_usage WHERE lease_id = ?1 AND reason <> ''",
                [lease],
                |r| r.get(0),
            )?,
            MAX_REFUSALS_PER_LEASE,
        )
    };
    Ok(usize::try_from(count).unwrap_or(usize::MAX) < limit)
}

/// Writes the records of rows whose lease has ended and marks them.
fn audit_ended(conn: &Connection, now: UnixTime) -> Result<usize, DatabaseError> {
    let mut stmt = conn.prepare(
        "SELECT u.lease_id, l.installation_id, u.host, u.port, u.reason, u.tunnels, \
         u.bytes_up, u.bytes_down \
         FROM egress_usage u JOIN lease l ON l.id = u.lease_id \
         WHERE u.audited = 0 AND l.state NOT IN ('claimed', 'started') \
         ORDER BY u.lease_id, u.host, u.port, u.reason LIMIT ?1",
    )?;
    let rows = stmt
        .query_map([AUDIT_BATCH], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, i64>(7)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    let written = rows.len();
    for (lease, installation, host, port, reason, tunnels, up, down) in rows {
        let mut detail = AuditDetail::new();
        detail.insert("lease".to_owned(), lease.clone());
        detail.insert("installation".to_owned(), installation);
        detail.insert("host".to_owned(), host.clone());
        detail.insert("port".to_owned(), port.to_string());
        let name = if reason.is_empty() {
            detail.insert("tunnels".to_owned(), tunnels.to_string());
            detail.insert("bytes_up".to_owned(), up.to_string());
            detail.insert("bytes_down".to_owned(), down.to_string());
            action::EGRESS_USED
        } else {
            detail.insert("reason".to_owned(), reason.clone());
            detail.insert("count".to_owned(), tunnels.to_string());
            action::EGRESS_REFUSED
        };
        audit::append(conn, now, Actor::System, name, &detail)?;
        conn.execute(
            "UPDATE egress_usage SET audited = 1 \
             WHERE lease_id = ?1 AND host = ?2 AND port = ?3 AND reason = ?4",
            params![lease, host, port, reason],
        )?;
    }
    Ok(written)
}

/// How the consent's egress step ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConsentTerms {
    /// The node's terms are empty; nothing was asked or stored.
    Empty,
    /// The member's hash matched the node's computation, which is stored.
    Recorded(EgressConsentRecord),
    /// The hash is missing or differs from the node's computation.
    Mismatch,
}

/// The consent's part of [`Store::consent_installation`]: reads the inputs,
/// asks the closure for the node's terms, compares the member's hash in
/// constant time and stores the node's computation, never the request's.
pub(crate) fn consent_terms<E>(
    conn: &Connection,
    installation: &str,
    application: &str,
    presented: Option<[u8; 32]>,
    now: UnixTime,
    egress: E,
) -> Result<ConsentTerms, DatabaseError>
where
    E: FnOnce(&EgressInputs) -> EgressOffer,
{
    let inputs: Option<(String, i64)> = conn
        .query_row(
            "SELECT a.manifest_json, COALESCE(ae.external, 0) FROM application a \
             LEFT JOIN application_egress ae ON ae.application_id = a.id WHERE a.id = ?1",
            [application],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let (manifest_json, approved) = inputs.ok_or(DatabaseError::corrupt("application"))?;
    let offer = egress(&EgressInputs {
        manifest_json,
        approved_external: approved == 1,
    });
    if offer.destinations.is_empty() {
        return Ok(ConsentTerms::Empty);
    }
    let matches = presented.is_some_and(|presented| {
        bool::from(subtle::ConstantTimeEq::ct_eq(
            &presented[..],
            &offer.terms_sha256[..],
        ))
    });
    if !matches {
        return Ok(ConsentTerms::Mismatch);
    }
    let destinations = serde_json::to_string(&offer.destinations)
        .map_err(|_| DatabaseError::corrupt("egress destinations"))?;
    let secrets = serde_json::to_string(&offer.secrets)
        .map_err(|_| DatabaseError::corrupt("egress secrets"))?;
    conn.execute(
        "INSERT INTO installation_egress (installation_id, terms_sha256, destinations_json, \
         secrets_json, consented_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            installation,
            &offer.terms_sha256[..],
            destinations,
            secrets,
            time_to_sql(now)?
        ],
    )?;
    Ok(ConsentTerms::Recorded(EgressConsentRecord {
        terms_sha256: offer.terms_sha256,
        destinations: offer.destinations,
        secrets: offer.secrets,
        consented_at: now,
    }))
}
