//! Workspace slots: which owner and generation holds which slot (Step
//! 3b-3).
//!
//! | From | To | By | Audit |
//! |---|---|---|---|
//! | — | `free`, or `quarantined` when a marker is already there | [`Store::record_slot_seen`] | `workspace.recorded`, `workspace.quarantined` |
//! | `free` | `reserved` | [`Store::consent_installation`] (the member), [`Store::reserve_slot`] (the reconcile) | `workspace.reserved` |
//! | `reserved` | `assigned` | [`Store::assign_slot`] | `workspace.assigned` |
//! | `reserved`, `assigned` | `wipe_pending` | [`Store::finish_purge`] | `workspace.wipe_pending` |
//! | `reserved`, `assigned` | `wipe_pending` | [`Store::release_workspace`] (an administrator, owner `removed` or `cancelled`, before or after the grace) | `workspace.released` |
//! | any | `quarantined` | [`Store::quarantine_slot`], [`Store::quarantine_slot_by`] (an administrator's request) | `workspace.quarantined` |
//! | `wipe_pending`, `quarantined` | the same, wipe begun | [`Store::begin_wipe`] | `workspace.wipe.begun`, once per wipe |
//! | `wipe_pending`, `quarantined` (wipe begun) | `free` | [`Store::finish_wipe`] | `workspace.wipe.done` |
//! | `quarantined` (no wipe begun) | `assigned` | [`Store::reinstate_slot`] | `workspace.reinstated` |
//!
//! The store records assignment; the marker beside each slot, which only
//! the runner writes, records ownership. The store never reads a marker or
//! a slot: what the runner saw is a parameter ([`SlotSeen`],
//! [`MarkerIdentity`], [`WorkspaceEvidence`]).
//!
//! Every write is one immediate transaction guarded by the slot's state,
//! owner and generation; a failed guard changes nothing and writes no
//! audit record (E3b.30). One slot per owner and generation, and one owner
//! per slot, are the schema's `UNIQUE (owner, generation)` and the
//! `state = 'free'` guard of every reservation.
//!
//! # Quarantine
//!
//! A quarantined slot keeps its owner and generation in the row only when
//! the data is shown to be that owner's: it was `assigned`, its marker
//! matched and a filesystem check failed ([`OwnerRecord::Keep`]). Every
//! other quarantine clears them, because a restored store may not hold the
//! member a marker names (the owner column references `member`) and a kept
//! pair would block a replacement reservation. What the marker named is
//! kept in `quarantine_reason` as fixed JSON, written and read only here:
//!
//! ```json
//! {"v":1,"cause":"marker_mismatch","marker":{"owner":"<64 hex>","generation":3}}
//! ```
//!
//! `marker` is the identity the slot is quarantined with: the owner and
//! generation the runner's marker named, or, when the runner showed none
//! it could read and the slot was its owner's (the caller decides), the
//! owner and generation the row held. It is `null` when neither names
//! anyone. Re-admission ([`Store::issue_invitation`], [`Store::redeem`])
//! and [`Store::workspace_slots_naming`] read both the owner column and
//! that identity, so a key whose slot was quarantined with its owner
//! cleared is still named by it after its purge, which moves only
//! `reserved` and `assigned` rows.
//!
//! While a quarantine names an owner's exact generation, in the row or in
//! its reason, no other slot is reserved for that owner and generation
//! ([`Store::consent_installation`], [`Store::reserve_slot`]): a
//! replacement would make [`Store::reinstate_slot`] impossible, leaving a
//! wipe of the owner's data as the only way out.
//!
//! No audit record holds a file name from a slot: a record names the slot,
//! the owner and generation when known, the cause and the marker's
//! identity. The one text an operator writes is the optional `reason` of
//! `workspace.released` ([`Store::release_workspace`]), bounded and free of
//! control characters.

use std::fmt;

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use stratum_node_core::{release_reason_is_valid, DidNostr, MemberState, UnixTime};

use crate::audit::{self, action, Actor, AuditDetail};
use crate::db::{
    did_from_sql, from_sql_int, time_from_sql, time_to_sql, to_sql_int, DatabaseError,
};
use crate::error::SlotError;
use crate::membership::{member, require_administrator, AdminRefusal, Member};
use crate::mutation::{self, Mutation, Outcome, ReplayCheck, StoredResponse};
use crate::schema::STEP4_SCHEMA_VERSION;
use crate::store::{mutation_detail, Store};

/// The version of the JSON kept in `quarantine_reason`.
const REASON_VERSION: u32 = 1;

/// The state of a workspace slot, as the schema's `CHECK` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SlotState {
    /// Held by no one; may be reserved.
    Free,
    /// Reserved for an owner and generation; the runner has not yet
    /// confirmed it empty and written its marker.
    Reserved,
    /// Assigned: the marker names the owner and generation, and jobs may
    /// mount it.
    Assigned,
    /// Its owner's pod data was purged, or the administrator released the
    /// slot of a departed owner; the administrator's wipe is due.
    WipePending,
    /// The store and the runner disagree about it, or its filesystem
    /// failed a check; mounted into nobody until the administrator
    /// reinstates or wipes it.
    Quarantined,
}

impl SlotState {
    /// Every state, in the schema's order.
    pub const ALL: [Self; 5] = [
        Self::Free,
        Self::Reserved,
        Self::Assigned,
        Self::WipePending,
        Self::Quarantined,
    ];

    /// Returns the stored and wire name of this state.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Free => "free",
            Self::Reserved => "reserved",
            Self::Assigned => "assigned",
            Self::WipePending => "wipe_pending",
            Self::Quarantined => "quarantined",
        }
    }

    fn parse(text: &str) -> Result<Self, DatabaseError> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == text)
            .ok_or_else(|| DatabaseError::corrupt("workspace slot state"))
    }
}

impl fmt::Display for SlotState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why a slot was quarantined, as `quarantine_reason` and the audit record
/// name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum QuarantineCause {
    /// The slot was first seen already holding a marker.
    MarkerUnrecorded,
    /// A `free` slot holds a marker (a restored store older than the
    /// reservation).
    MarkerOnFreeSlot,
    /// The marker names another owner or generation than the row, or
    /// records a wipe begun.
    MarkerMismatch,
    /// An `assigned` slot has no marker.
    MarkerMissing,
    /// The marker could not be read.
    MarkerUnreadable,
    /// The marker was written by another node.
    MarkerOtherNode,
    /// The runner no longer reports the slot.
    SlotMissing,
    /// The slot is not a mount point.
    NotMounted,
    /// The slot's filesystem is not ext4.
    NotExt4,
    /// The slot's root is not owned by the tenant-mapped job user.
    WrongOwner,
    /// The slot's total size differs from the marker's.
    SizeChanged,
    /// The slot was not empty when its reservation was checked.
    NotEmpty,
    /// The tenant daemon resolves the slot to another filesystem than the
    /// runner sees.
    DaemonViewDiffers,
}

impl QuarantineCause {
    /// Every cause.
    pub const ALL: [Self; 13] = [
        Self::MarkerUnrecorded,
        Self::MarkerOnFreeSlot,
        Self::MarkerMismatch,
        Self::MarkerMissing,
        Self::MarkerUnreadable,
        Self::MarkerOtherNode,
        Self::SlotMissing,
        Self::NotMounted,
        Self::NotExt4,
        Self::WrongOwner,
        Self::SizeChanged,
        Self::NotEmpty,
        Self::DaemonViewDiffers,
    ];

    /// Returns the stored and wire name of this cause.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MarkerUnrecorded => "marker_unrecorded",
            Self::MarkerOnFreeSlot => "marker_on_free_slot",
            Self::MarkerMismatch => "marker_mismatch",
            Self::MarkerMissing => "marker_missing",
            Self::MarkerUnreadable => "marker_unreadable",
            Self::MarkerOtherNode => "marker_other_node",
            Self::SlotMissing => "slot_missing",
            Self::NotMounted => "not_mounted",
            Self::NotExt4 => "not_ext4",
            Self::WrongOwner => "wrong_owner",
            Self::SizeChanged => "size_changed",
            Self::NotEmpty => "not_empty",
            Self::DaemonViewDiffers => "daemon_view_differs",
        }
    }

    fn parse(text: &str) -> Result<Self, DatabaseError> {
        Self::ALL
            .into_iter()
            .find(|cause| cause.as_str() == text)
            .ok_or_else(|| DatabaseError::corrupt("quarantine cause"))
    }
}

impl fmt::Display for QuarantineCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The owner and generation a marker names, as the runner read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MarkerIdentity {
    /// The owner the marker names.
    pub owner: DidNostr,
    /// The generation the marker names.
    pub generation: u64,
}

/// Why a slot is quarantined and what its marker named then.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Quarantine {
    /// The cause.
    pub cause: QuarantineCause,
    /// The owner and generation the quarantine names: what the runner's
    /// marker named, or, for a slot that was its owner's and whose marker
    /// the runner could not show, the pair the row held. `None` when
    /// neither names anyone.
    pub marker: Option<MarkerIdentity>,
}

/// One stored workspace slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSlot {
    slot: String,
    state: SlotState,
    owner: Option<DidNostr>,
    generation: Option<u64>,
    total_bytes: Option<u64>,
    usable_bytes: Option<u64>,
    wipe_begun_at: Option<UnixTime>,
    quarantine: Option<Quarantine>,
    updated_at: UnixTime,
}

impl WorkspaceSlot {
    /// Returns the slot's name.
    pub fn slot(&self) -> &str {
        &self.slot
    }

    /// Returns the slot's state.
    pub fn state(&self) -> SlotState {
        self.state
    }

    /// Returns the owner the row holds: always set while `reserved`,
    /// `assigned` or `wipe_pending`, never while `free`, and while
    /// `quarantined` only when the owner was kept.
    pub fn owner(&self) -> Option<DidNostr> {
        self.owner
    }

    /// Returns the owner's generation; set exactly when the owner is.
    pub fn generation(&self) -> Option<u64> {
        self.generation
    }

    /// Returns the filesystem's total size in bytes, once known.
    pub fn total_bytes(&self) -> Option<u64> {
        self.total_bytes
    }

    /// Returns the usable size in bytes: measured at the reservation once
    /// `assigned`, as last seen empty before that.
    pub fn usable_bytes(&self) -> Option<u64> {
        self.usable_bytes
    }

    /// Returns when a wipe of the slot began, until it finishes.
    pub fn wipe_begun_at(&self) -> Option<UnixTime> {
        self.wipe_begun_at
    }

    /// Returns why the slot is quarantined; set exactly while
    /// `quarantined`.
    pub fn quarantine(&self) -> Option<Quarantine> {
        self.quarantine
    }

    /// Returns when the row last changed.
    pub fn updated_at(&self) -> UnixTime {
        self.updated_at
    }

    /// The owner and generation the row holds.
    fn holder(&self) -> Option<(DidNostr, u64)> {
        self.owner.zip(self.generation)
    }
}

/// One slot as the runner reported it, for [`Store::record_slot_seen`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotSeen<'a> {
    /// The slot's name.
    pub slot: &'a str,
    /// The owner and generation the slot's marker names, if it names any.
    pub marker: Option<MarkerIdentity>,
    /// Whether any marker exists: one naming an owner, a wipe-only one, an
    /// unreadable one or another node's.
    pub any_marker: bool,
    /// The filesystem's total size in bytes; 0 when the runner could not
    /// read it.
    pub total_bytes: u64,
    /// The usable size in bytes, when the runner could tell.
    pub usable_bytes: Option<u64>,
}

/// Whether a quarantine keeps the slot's owner and generation in the row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum OwnerRecord {
    /// Clear them; the marker's identity stays in the quarantine reason.
    Clear,
    /// Keep them: the slot was `assigned`, its marker matched and a
    /// filesystem check failed, so the data is the owner's. Accepted only
    /// from `assigned`.
    Keep,
}

/// What [`Store::quarantine_slot`] takes: the slot, the row as the caller
/// read it (the guard), and what to record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuarantineSlot<'a> {
    /// The slot's name.
    pub slot: &'a str,
    /// The state the caller read; the quarantine is refused from any
    /// other.
    pub from: SlotState,
    /// The owner and generation the caller read in the row; the quarantine
    /// is refused when the row holds another pair.
    pub owner: Option<(DidNostr, u64)>,
    /// The cause and the marker's identity.
    pub quarantine: Quarantine,
    /// Whether the row keeps its owner and generation.
    pub owner_record: OwnerRecord,
}

/// Which slot state [`Store::begin_wipe`] starts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum WipeFrom {
    /// The slot is `wipe_pending` for this owner (the member's wipe after
    /// a purge).
    WipePending {
        /// The owner the wipe names.
        owner: DidNostr,
    },
    /// The slot is `quarantined` and the administrator gave the option.
    Quarantined,
}

/// What [`Store::release_workspace`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Released {
    /// Every slot of the member's current generation that is `wipe_pending`
    /// now; empty when the member holds none.
    Slots(Vec<WorkspaceSlot>),
    /// A wipe already finished under this operation ID for one of the
    /// member's slots: its stored response. Nothing was changed.
    Replayed(StoredResponse),
}

/// What [`Store::begin_wipe`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WipeStart {
    /// The wipe may run: the slot records a wipe begun, now or by an
    /// earlier call that did not finish.
    Started(WorkspaceSlot),
    /// The operation already finished; this is the response
    /// [`Store::finish_wipe`] stored. Nothing is to be wiped.
    Replayed(StoredResponse),
}

/// Whether a marker on any slot names a key, as the controller computed it
/// from the runner's last answer.
///
/// The store never reads a marker. The controller passes the answer at
/// issue and again at redemption, as it does for [`PodData`](crate::PodData).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum WorkspaceEvidence {
    /// No marker names the key.
    Absent,
    /// A marker names the key, wipe begun or not.
    Present,
}

/// What a reservation inside another transaction came to.
pub(crate) enum Reservation {
    /// The owner already holds a `reserved` or `assigned` slot in this
    /// generation; nothing was written.
    Held(WorkspaceSlot),
    /// A `free` candidate was reserved now.
    Reserved(WorkspaceSlot),
    /// The owner's slot in this generation is `wipe_pending` or
    /// `quarantined`, or a quarantined slot whose owner was cleared names
    /// this owner and generation in its reason.
    Blocked(SlotState),
    /// No candidate is `free`.
    NoCandidate,
}

const SLOT_SELECT: &str = "
SELECT slot, state, owner, generation, total_bytes, usable_bytes, wipe_begun_at,
       quarantine_reason, updated_at
FROM workspace_slot
";

/// The JSON kept in `quarantine_reason`. Field order is the stored order.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReasonWire {
    v: u32,
    cause: String,
    marker: Option<MarkerWire>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MarkerWire {
    owner: String,
    generation: u64,
}

fn encode_reason(quarantine: &Quarantine) -> Result<String, DatabaseError> {
    let wire = ReasonWire {
        v: REASON_VERSION,
        cause: quarantine.cause.as_str().to_owned(),
        marker: quarantine.marker.map(|marker| MarkerWire {
            owner: marker.owner.to_hex(),
            generation: marker.generation,
        }),
    };
    serde_json::to_string(&wire).map_err(|_| DatabaseError::corrupt("quarantine reason"))
}

fn decode_reason(text: &str) -> Result<Quarantine, DatabaseError> {
    let corrupt = || DatabaseError::corrupt("quarantine reason");
    let wire: ReasonWire = serde_json::from_str(text).map_err(|_| corrupt())?;
    if wire.v != REASON_VERSION {
        return Err(corrupt());
    }
    let marker = wire
        .marker
        .map(|marker| {
            DidNostr::from_hex(&marker.owner)
                .map(|owner| MarkerIdentity {
                    owner,
                    generation: marker.generation,
                })
                .map_err(|_| corrupt())
        })
        .transpose()?;
    Ok(Quarantine {
        cause: QuarantineCause::parse(&wire.cause)?,
        marker,
    })
}

fn optional_int(value: Option<i64>, what: &'static str) -> Result<Option<u64>, DatabaseError> {
    value.map(|value| from_sql_int(value, what)).transpose()
}

fn read_slot(row: &Row<'_>) -> Result<WorkspaceSlot, DatabaseError> {
    let state = SlotState::parse(&row.get::<_, String>(1)?)?;
    let owner: Option<String> = row.get(2)?;
    let reason: Option<String> = row.get(7)?;
    // The reason is written with the state and cleared with it, so either
    // without the other is not something this module wrote.
    let quarantine = match (state, reason) {
        (SlotState::Quarantined, Some(text)) => Some(decode_reason(&text)?),
        (_, None) if state != SlotState::Quarantined => None,
        _ => return Err(DatabaseError::corrupt("quarantine reason")),
    };
    Ok(WorkspaceSlot {
        slot: row.get(0)?,
        state,
        owner: owner.as_deref().map(did_from_sql).transpose()?,
        generation: optional_int(row.get(3)?, "generation")?,
        total_bytes: optional_int(row.get(4)?, "total_bytes")?,
        usable_bytes: optional_int(row.get(5)?, "usable_bytes")?,
        wipe_begun_at: row
            .get::<_, Option<i64>>(6)?
            .map(time_from_sql)
            .transpose()?,
        quarantine,
        updated_at: time_from_sql(row.get(8)?)?,
    })
}

fn query_slots(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<WorkspaceSlot>, DatabaseError> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map(params, |row| Ok(read_slot(row)))?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter().collect()
}

fn fetch_slot(conn: &Connection, slot: &str) -> Result<Option<WorkspaceSlot>, DatabaseError> {
    let sql = format!("{SLOT_SELECT} WHERE slot = ?1");
    conn.query_row(&sql, [slot], |row| Ok(read_slot(row)))
        .optional()?
        .transpose()
}

fn fetch_slot_of(
    conn: &Connection,
    owner: DidNostr,
    generation: u64,
) -> Result<Option<WorkspaceSlot>, DatabaseError> {
    let sql = format!("{SLOT_SELECT} WHERE owner = ?1 AND generation = ?2");
    conn.query_row(
        &sql,
        params![owner.to_string(), to_sql_int(generation)?],
        |row| Ok(read_slot(row)),
    )
    .optional()?
    .transpose()
}

/// Reads a slot that must exist: the row an update just changed.
fn reread(conn: &Connection, slot: &str) -> Result<WorkspaceSlot, DatabaseError> {
    fetch_slot(conn, slot)?.ok_or(DatabaseError::corrupt("workspace slot"))
}

/// Whether `name` is `slot` followed by one to three digits: the host
/// script's grammar, and the only text a slot contributes to an audit
/// record.
fn is_slot_name(name: &str) -> bool {
    name.strip_prefix("slot").is_some_and(|digits| {
        (1..=3).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit())
    })
}

/// The audit detail of a slot record: `base`, the slot as target, and the
/// owner and generation the row held before the change, when it held any.
fn slot_detail(base: &AuditDetail, slot: &str, holder: Option<(DidNostr, u64)>) -> AuditDetail {
    let mut detail = base.clone();
    detail.insert("target".to_owned(), slot.to_owned());
    if let Some((owner, generation)) = holder {
        detail.insert("owner".to_owned(), owner.to_string());
        detail.insert("generation".to_owned(), generation.to_string());
    }
    detail
}

/// Adds a quarantine's cause and marker identity to an audit detail.
fn insert_quarantine(detail: &mut AuditDetail, quarantine: &Quarantine) {
    detail.insert("cause".to_owned(), quarantine.cause.as_str().to_owned());
    if let Some(marker) = quarantine.marker {
        detail.insert("marker_owner".to_owned(), marker.owner.to_string());
        detail.insert(
            "marker_generation".to_owned(),
            marker.generation.to_string(),
        );
    }
}

/// Whether `row` is the member's own slot in the sense that matters for the
/// operation-ID replay of a wipe or release: the request names a member (the
/// member-scoped routes) and the row names that member, as owner or as the
/// quarantine's marker, in any state but `free`. A wipe that finished under
/// an operation ID leaves its slot `free`, so while the member holds a slot
/// again, in whatever state, a finished operation found only by its ID is an
/// earlier membership's, not this request's retry, and is a conflict. A
/// request that names no member (the quarantined-slot route) is never held to
/// this: a finished wipe resent for a slot quarantined again is answered from
/// the store, as it always was. Another member's slot is not this request's
/// concern, so that member's retry of a finished operation is still answered.
fn wipe_waits_for(row: &WorkspaceSlot, mutation: &Mutation) -> bool {
    row.state != SlotState::Free
        && mutation.member().is_some_and(|member| {
            row.owner == Some(member)
                || row
                    .quarantine
                    .and_then(|quarantine| quarantine.marker)
                    .is_some_and(|marker| marker.owner == member)
        })
}

fn bound_slot(mutation: &Mutation, slot: &str) -> Mutation {
    mutation.bound_to_slot(slot)
}

fn admin_refusal(refusal: AdminRefusal) -> SlotError {
    match refusal {
        AdminRefusal::NotBound => SlotError::NotBound,
        AdminRefusal::NotAdministrator => SlotError::NotAdministrator,
        AdminRefusal::Database(error) => SlotError::Database(error),
    }
}

/// Whether any slot row names `key`, in the owner column or in a
/// quarantine marker, in a state that blocks its re-admission: `reserved`,
/// `assigned`, `wipe_pending` or `quarantined`, or with a wipe begun.
pub(crate) fn names_key(conn: &Connection, key: DidNostr) -> Result<bool, DatabaseError> {
    let named: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM workspace_slot \
         WHERE (owner = ?1 OR json_extract(quarantine_reason, '$.marker.owner') = ?2) \
           AND (state IN ('reserved', 'assigned', 'wipe_pending', 'quarantined') \
                OR wipe_begun_at IS NOT NULL))",
        params![key.to_string(), key.to_hex()],
        |row| row.get(0),
    )?;
    Ok(named)
}

/// Whether a quarantined slot whose owner was cleared names exactly
/// `(owner, generation)` in its reason.
fn quarantine_names_pair(
    conn: &Connection,
    owner: DidNostr,
    generation: u64,
) -> Result<bool, DatabaseError> {
    let named: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM workspace_slot \
         WHERE state = 'quarantined' \
           AND json_extract(quarantine_reason, '$.marker.owner') = ?1 \
           AND json_extract(quarantine_reason, '$.marker.generation') = ?2)",
        params![owner.to_hex(), to_sql_int(generation)?],
        |row| row.get(0),
    )?;
    Ok(named)
}

/// Reserves a slot for `(owner, generation)` inside the caller's
/// transaction: the pair's own `reserved` or `assigned` row is reused;
/// otherwise the first `free` row, by slot name, whose name is in
/// `candidates` becomes `reserved` and `workspace.reserved` (with `base`
/// merged in) is appended. Nothing is reserved while a quarantined slot
/// names the pair, by the owner it kept or in its reason: the slot may
/// hold the owner's data, and a second slot would bar its reinstatement.
pub(crate) fn reserve_for(
    tx: &Connection,
    (owner, generation): (DidNostr, u64),
    candidates: &[&str],
    actor: Actor,
    base: &AuditDetail,
    now: UnixTime,
) -> Result<Reservation, DatabaseError> {
    if let Some(held) = fetch_slot_of(tx, owner, generation)? {
        return Ok(match held.state {
            SlotState::Reserved | SlotState::Assigned => Reservation::Held(held),
            state => Reservation::Blocked(state),
        });
    }
    if quarantine_names_pair(tx, owner, generation)? {
        return Ok(Reservation::Blocked(SlotState::Quarantined));
    }
    let sql = format!("{SLOT_SELECT} WHERE state = 'free' ORDER BY slot");
    let free = query_slots(tx, &sql, [])?;
    let Some(chosen) = free
        .into_iter()
        .find(|row| candidates.contains(&row.slot.as_str()))
    else {
        return Ok(Reservation::NoCandidate);
    };
    let changed = tx.execute(
        "UPDATE workspace_slot SET state = 'reserved', owner = ?2, generation = ?3, \
         updated_at = ?4 \
         WHERE slot = ?1 AND state = 'free' AND owner IS NULL AND wipe_begun_at IS NULL",
        params![
            chosen.slot,
            owner.to_string(),
            to_sql_int(generation)?,
            time_to_sql(now)?
        ],
    )?;
    if changed != 1 {
        return Ok(Reservation::NoCandidate);
    }
    let mut detail = slot_detail(base, &chosen.slot, Some((owner, generation)));
    detail.insert("from".to_owned(), SlotState::Free.as_str().to_owned());
    detail.insert(
        "outcome".to_owned(),
        SlotState::Reserved.as_str().to_owned(),
    );
    audit::append(tx, now, actor, action::WORKSPACE_RESERVED, &detail)?;
    Ok(Reservation::Reserved(reread(tx, &chosen.slot)?))
}

/// Moves every `reserved` or `assigned` slot of `(owner, generation)` to
/// `wipe_pending`, appending `workspace.wipe_pending` for each, inside the
/// caller's purge transaction. A `reserved` slot goes too: a crash between
/// the reservation and the marker may have left a marker on it.
pub(crate) fn mark_wipe_pending(
    tx: &Connection,
    owner: DidNostr,
    generation: u64,
    actor: Actor,
    now: UnixTime,
) -> Result<Vec<WorkspaceSlot>, DatabaseError> {
    move_to_wipe_pending(
        tx,
        (owner, generation),
        actor,
        action::WORKSPACE_WIPE_PENDING,
        &AuditDetail::new(),
        now,
    )
}

/// Moves every `reserved` or `assigned` row of `(owner, generation)` to
/// `wipe_pending` and appends `action` for each, with `base` merged into
/// the record, inside the caller's transaction. A row in any other state
/// is left alone, so a repeat moves nothing and writes nothing.
fn move_to_wipe_pending(
    tx: &Connection,
    (owner, generation): (DidNostr, u64),
    actor: Actor,
    action: &str,
    base: &AuditDetail,
    now: UnixTime,
) -> Result<Vec<WorkspaceSlot>, DatabaseError> {
    let sql = format!(
        "{SLOT_SELECT} WHERE owner = ?1 AND generation = ?2 \
         AND state IN ('reserved', 'assigned') ORDER BY slot"
    );
    let held = query_slots(
        tx,
        &sql,
        params![owner.to_string(), to_sql_int(generation)?],
    )?;
    let mut moved = Vec::with_capacity(held.len());
    for row in held {
        let changed = tx.execute(
            "UPDATE workspace_slot SET state = 'wipe_pending', updated_at = ?2 \
             WHERE slot = ?1 AND state IN ('reserved', 'assigned')",
            params![row.slot, time_to_sql(now)?],
        )?;
        if changed == 1 {
            let mut detail = slot_detail(base, &row.slot, row.holder());
            detail.insert("from".to_owned(), row.state.as_str().to_owned());
            detail.insert(
                "outcome".to_owned(),
                SlotState::WipePending.as_str().to_owned(),
            );
            audit::append(tx, now, actor, action, &detail)?;
            moved.push(reread(tx, &row.slot)?);
        }
    }
    Ok(moved)
}

/// Checks that a wipe may act on `found`: `wipe_pending` for the owner the
/// wipe names, or `quarantined` with the option.
fn check_wipe_source(found: &WorkspaceSlot, from: WipeFrom) -> Result<(), SlotError> {
    match (from, found.state) {
        (WipeFrom::WipePending { owner }, SlotState::WipePending) => {
            if found.owner == Some(owner) {
                Ok(())
            } else {
                Err(SlotError::OwnerMismatch)
            }
        }
        (WipeFrom::Quarantined, SlotState::Quarantined) => Ok(()),
        (_, state) => Err(SlotError::InvalidTransition { from: state }),
    }
}

/// Quarantines a slot inside the caller's transaction, appending
/// `workspace.quarantined` with `base` merged in. See
/// [`Store::quarantine_slot`] for the guard.
fn quarantine_in(
    tx: &Connection,
    request: &QuarantineSlot<'_>,
    actor: Actor,
    base: &AuditDetail,
    now: UnixTime,
) -> Result<WorkspaceSlot, SlotError> {
    let found = fetch_slot(tx, request.slot)?.ok_or(SlotError::UnknownSlot)?;
    if found.state != request.from {
        return Err(SlotError::InvalidTransition { from: found.state });
    }
    if found.holder() != request.owner {
        return Err(SlotError::OwnerMismatch);
    }
    let keep = request.owner_record == OwnerRecord::Keep;
    if keep && found.state != SlotState::Assigned {
        return Err(SlotError::InvalidTransition { from: found.state });
    }
    let sql = if keep {
        "UPDATE workspace_slot SET state = 'quarantined', quarantine_reason = ?3, \
         updated_at = ?4 WHERE slot = ?1 AND state = ?2"
    } else {
        "UPDATE workspace_slot SET state = 'quarantined', owner = NULL, generation = NULL, \
         quarantine_reason = ?3, updated_at = ?4 WHERE slot = ?1 AND state = ?2"
    };
    let changed = tx.execute(
        sql,
        params![
            request.slot,
            found.state.as_str(),
            encode_reason(&request.quarantine)?,
            time_to_sql(now)?
        ],
    )?;
    if changed != 1 {
        return Err(SlotError::InvalidTransition { from: found.state });
    }
    let mut detail = slot_detail(base, request.slot, found.holder());
    detail.insert("from".to_owned(), found.state.as_str().to_owned());
    insert_quarantine(&mut detail, &request.quarantine);
    detail.insert("owner_kept".to_owned(), keep.to_string());
    detail.insert(
        "outcome".to_owned(),
        SlotState::Quarantined.as_str().to_owned(),
    );
    audit::append(tx, now, actor, action::WORKSPACE_QUARANTINED, &detail)?;
    Ok(reread(tx, request.slot)?)
}

impl Store {
    /// Lists every workspace slot, by slot name.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn workspace_slots(&self) -> Result<Vec<WorkspaceSlot>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let sql = format!("{SLOT_SELECT} ORDER BY slot");
        query_slots(&self.conn, &sql, [])
    }

    /// Reads one workspace slot.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn workspace_slot(&self, slot: &str) -> Result<Option<WorkspaceSlot>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(None);
        }
        fetch_slot(&self.conn, slot)
    }

    /// Reads the slot whose row holds `owner` in `generation`, in any
    /// state: at most one, by the schema's `UNIQUE (owner, generation)`.
    /// A quarantined slot whose owner was cleared is not found here.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn workspace_slot_of(
        &self,
        owner: DidNostr,
        generation: u64,
    ) -> Result<Option<WorkspaceSlot>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(None);
        }
        fetch_slot_of(&self.conn, owner, generation)
    }

    /// Lists every slot that names `owner`, in any generation: in the
    /// owner column, or in the marker a quarantine recorded. Most recently
    /// changed first.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`].
    pub fn workspace_slots_naming(
        &self,
        owner: DidNostr,
    ) -> Result<Vec<WorkspaceSlot>, DatabaseError> {
        if self.schema < STEP4_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let sql = format!(
            "{SLOT_SELECT} WHERE owner = ?1 \
             OR json_extract(quarantine_reason, '$.marker.owner') = ?2 \
             ORDER BY updated_at DESC, slot"
        );
        query_slots(&self.conn, &sql, params![owner.to_string(), owner.to_hex()])
    }

    /// Records a slot the runner reports and the store has never seen:
    /// `free` with the sizes seen, or, when it already holds a marker of
    /// any kind, `quarantined` with cause
    /// [`QuarantineCause::MarkerUnrecorded`] and the marker's identity.
    /// Returns `None`, writing nothing, when the store holds the slot.
    ///
    /// One immediate transaction; `workspace.recorded` (actor `system`,
    /// the slot, its state and sizes) is appended, and
    /// `workspace.quarantined` after it for a marked slot.
    ///
    /// # Errors
    ///
    /// [`SlotError::InvalidSlot`] for a name that is not `slot` followed by
    /// one to three digits, and [`SlotError::Database`].
    pub fn record_slot_seen(
        &mut self,
        seen: &SlotSeen<'_>,
        now: UnixTime,
    ) -> Result<Option<WorkspaceSlot>, SlotError> {
        if !is_slot_name(seen.slot) {
            return Err(SlotError::InvalidSlot);
        }
        let tx = self.write()?;
        if fetch_slot(&tx, seen.slot)?.is_some() {
            return Ok(None);
        }
        let quarantine = (seen.any_marker || seen.marker.is_some()).then_some(Quarantine {
            cause: QuarantineCause::MarkerUnrecorded,
            marker: seen.marker,
        });
        let state = if quarantine.is_some() {
            SlotState::Quarantined
        } else {
            SlotState::Free
        };
        let reason = quarantine.as_ref().map(encode_reason).transpose()?;
        tx.execute(
            "INSERT INTO workspace_slot (slot, state, total_bytes, usable_bytes, \
             quarantine_reason, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                seen.slot,
                state.as_str(),
                to_sql_int(seen.total_bytes)?,
                seen.usable_bytes.map(to_sql_int).transpose()?,
                reason,
                time_to_sql(now)?
            ],
        )?;
        let mut detail = slot_detail(&AuditDetail::new(), seen.slot, None);
        detail.insert("total_bytes".to_owned(), seen.total_bytes.to_string());
        if let Some(usable) = seen.usable_bytes {
            detail.insert("usable_bytes".to_owned(), usable.to_string());
        }
        detail.insert("outcome".to_owned(), state.as_str().to_owned());
        audit::append(&tx, now, Actor::System, action::WORKSPACE_RECORDED, &detail)?;
        if let Some(quarantine) = &quarantine {
            let mut detail = slot_detail(&AuditDetail::new(), seen.slot, None);
            insert_quarantine(&mut detail, quarantine);
            detail.insert("owner_kept".to_owned(), "false".to_owned());
            detail.insert("outcome".to_owned(), state.as_str().to_owned());
            audit::append(
                &tx,
                now,
                Actor::System,
                action::WORKSPACE_QUARANTINED,
                &detail,
            )?;
        }
        let recorded = reread(&tx, seen.slot)?;
        tx.commit()?;
        Ok(Some(recorded))
    }

    /// The reconcile's reservation: gives an owner who has an `active`
    /// installation with a workspace, and no slot in this generation, the
    /// first `free` slot (by name) among `slots`. Returns `None`, writing
    /// nothing, when no candidate is `free`.
    ///
    /// In one immediate transaction: the owner must be `active`,
    /// `provisioned` or `suspended` in `generation`, with an `active`
    /// installation of that generation whose workspace mode is not `none`,
    /// and no slot row may hold the pair in any state. The slot becomes
    /// `reserved` and `workspace.reserved` (actor `system`) is appended.
    ///
    /// # Errors
    ///
    /// [`SlotError::OwnerMismatch`] when the owner is not such a member or
    /// has no such installation, [`SlotError::InvalidTransition`] (with
    /// its state) when a row already holds the pair or a quarantined
    /// slot's reason names it, and [`SlotError::Database`].
    pub fn reserve_slot(
        &mut self,
        owner: DidNostr,
        generation: u64,
        slots: &[&str],
        now: UnixTime,
    ) -> Result<Option<WorkspaceSlot>, SlotError> {
        let tx = self.write()?;
        let entitled: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM member m \
             JOIN installation i ON i.owner = m.did AND i.generation = m.generation \
             WHERE m.did = ?1 AND m.generation = ?2 \
               AND m.state IN ('active', 'provisioned', 'suspended') \
               AND i.state = 'active' AND i.workspace_mode <> 'none')",
            params![owner.to_string(), to_sql_int(generation)?],
            |row| row.get(0),
        )?;
        if !entitled {
            return Err(SlotError::OwnerMismatch);
        }
        let reserved = match reserve_for(
            &tx,
            (owner, generation),
            slots,
            Actor::System,
            &AuditDetail::new(),
            now,
        )? {
            Reservation::Reserved(slot) => slot,
            Reservation::Held(held) => {
                return Err(SlotError::InvalidTransition { from: held.state });
            }
            Reservation::Blocked(from) => return Err(SlotError::InvalidTransition { from }),
            Reservation::NoCandidate => return Ok(None),
        };
        tx.commit()?;
        Ok(Some(reserved))
    }

    /// Reserves a workspace slot for an `active` member in `generation`
    /// without requiring an active application installation (Step 4b
    /// interactive workspace attach).
    ///
    /// If `(owner, generation)` already holds a `reserved` or `assigned`
    /// slot, returns it without writing. If a blocked or quarantined slot
    /// holds or names the pair, returns [`SlotError::InvalidTransition`].
    /// Otherwise moves the first `free` slot (by name) among `slots` to
    /// `reserved` and appends `workspace.reserved` (actor
    /// [`Actor::Principal`]). Returns `Ok(None)` when no candidate is
    /// `free`.
    ///
    /// # Errors
    ///
    /// [`SlotError::OwnerMismatch`] when the owner is not an `active`
    /// member in `generation`, [`SlotError::InvalidTransition`] when a
    /// blocked or quarantined slot names the pair, and
    /// [`SlotError::Database`].
    pub fn reserve_workspace_slot(
        &mut self,
        owner: DidNostr,
        generation: u64,
        slots: &[&str],
        now: UnixTime,
    ) -> Result<Option<WorkspaceSlot>, SlotError> {
        let tx = self.write()?;
        let active: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM member \
             WHERE did = ?1 AND generation = ?2 AND state = 'active')",
            params![owner.to_string(), to_sql_int(generation)?],
            |row| row.get(0),
        )?;
        if !active {
            return Err(SlotError::OwnerMismatch);
        }
        let reserved = match reserve_for(
            &tx,
            (owner, generation),
            slots,
            Actor::Principal(owner),
            &AuditDetail::new(),
            now,
        )? {
            Reservation::Reserved(slot) => {
                tx.commit()?;
                Some(slot)
            }
            Reservation::Held(held) => Some(held),
            Reservation::Blocked(from) => return Err(SlotError::InvalidTransition { from }),
            Reservation::NoCandidate => None,
        };
        Ok(reserved)
    }

    /// Records that the runner checked a reserved slot empty and wrote its
    /// marker: `reserved → assigned` for exactly that owner and
    /// generation, storing the sizes the runner measured.
    ///
    /// One immediate transaction; `workspace.assigned` (actor `system`,
    /// with the sizes) is appended. A slot already `assigned` to the same
    /// pair is returned as it is and nothing is written, so a repeat after
    /// a crash records the transition once.
    ///
    /// # Errors
    ///
    /// [`SlotError::UnknownSlot`], [`SlotError::InvalidTransition`] for
    /// any state but `reserved`, [`SlotError::OwnerMismatch`] when the
    /// slot is reserved for, or assigned to, another owner or generation,
    /// and [`SlotError::Database`].
    pub fn assign_slot(
        &mut self,
        slot: &str,
        owner: DidNostr,
        generation: u64,
        total_bytes: u64,
        usable_bytes: u64,
        now: UnixTime,
    ) -> Result<WorkspaceSlot, SlotError> {
        let tx = self.write()?;
        let found = fetch_slot(&tx, slot)?.ok_or(SlotError::UnknownSlot)?;
        if !matches!(found.state, SlotState::Reserved | SlotState::Assigned) {
            return Err(SlotError::InvalidTransition { from: found.state });
        }
        if found.holder() != Some((owner, generation)) {
            return Err(SlotError::OwnerMismatch);
        }
        if found.state == SlotState::Assigned {
            return Ok(found);
        }
        let changed = tx.execute(
            "UPDATE workspace_slot SET state = 'assigned', total_bytes = ?4, usable_bytes = ?5, \
             updated_at = ?6 \
             WHERE slot = ?1 AND state = 'reserved' AND owner = ?2 AND generation = ?3",
            params![
                slot,
                owner.to_string(),
                to_sql_int(generation)?,
                to_sql_int(total_bytes)?,
                to_sql_int(usable_bytes)?,
                time_to_sql(now)?
            ],
        )?;
        if changed != 1 {
            return Err(SlotError::InvalidTransition { from: found.state });
        }
        let mut detail = slot_detail(&AuditDetail::new(), slot, found.holder());
        detail.insert("from".to_owned(), found.state.as_str().to_owned());
        detail.insert("total_bytes".to_owned(), total_bytes.to_string());
        detail.insert("usable_bytes".to_owned(), usable_bytes.to_string());
        detail.insert(
            "outcome".to_owned(),
            SlotState::Assigned.as_str().to_owned(),
        );
        audit::append(&tx, now, Actor::System, action::WORKSPACE_ASSIGNED, &detail)?;
        let assigned = reread(&tx, slot)?;
        tx.commit()?;
        Ok(assigned)
    }

    /// Quarantines a slot: any state → `quarantined`, with the cause and
    /// the identity it names kept in the row's reason.
    ///
    /// In one immediate transaction: the slot must be in
    /// [`QuarantineSlot::from`] and hold exactly [`QuarantineSlot::owner`]
    /// (both as the caller read them). With [`OwnerRecord::Clear`] the
    /// owner and generation are cleared; [`OwnerRecord::Keep`] is accepted
    /// only from `assigned`. The sizes and a wipe already begun stay as
    /// they are, so a half-wiped slot is still recorded half-wiped. A slot
    /// already `quarantined` may be quarantined again, which replaces its
    /// reason (a wipe the runner refused for its marker).
    /// `workspace.quarantined` (the cause, the identity named, the owner
    /// and generation the row held, and whether they were kept) is
    /// appended.
    ///
    /// For a quarantine an administrator's request led to, use
    /// [`quarantine_slot_by`](Self::quarantine_slot_by), whose record
    /// carries the operation.
    ///
    /// # Errors
    ///
    /// [`SlotError::UnknownSlot`], [`SlotError::InvalidTransition`] (the
    /// state differs, or the owner was to be kept from a state other than
    /// `assigned`), [`SlotError::OwnerMismatch`] and
    /// [`SlotError::Database`].
    pub fn quarantine_slot(
        &mut self,
        request: &QuarantineSlot<'_>,
        actor: Actor,
        now: UnixTime,
    ) -> Result<WorkspaceSlot, SlotError> {
        let tx = self.write()?;
        let quarantined = quarantine_in(&tx, request, actor, &AuditDetail::new(), now)?;
        tx.commit()?;
        Ok(quarantined)
    }

    /// Quarantines a slot as the consequence of an administrator's signed
    /// request (a wipe the runner refused for the slot's marker or
    /// filesystem): as [`quarantine_slot`](Self::quarantine_slot), with
    /// the administrator as the actor and the request's operation ID and
    /// event ID on the `workspace.quarantined` record (E3b.30).
    ///
    /// The signer must be the bound administrator. Nothing is stored under
    /// the operation ID: the wipe it belongs to has not finished, and the
    /// same request sent again runs the wipe again.
    ///
    /// # Errors
    ///
    /// [`SlotError::NotBound`], [`SlotError::NotAdministrator`] and the
    /// errors of [`quarantine_slot`](Self::quarantine_slot).
    pub fn quarantine_slot_by(
        &mut self,
        mutation: &Mutation,
        request: &QuarantineSlot<'_>,
        now: UnixTime,
    ) -> Result<WorkspaceSlot, SlotError> {
        let tx = self.write()?;
        let bound = bound_slot(mutation, request.slot);
        let admin = require_administrator(&tx, &bound).map_err(admin_refusal)?;
        let quarantined = quarantine_in(
            &tx,
            request,
            Actor::Principal(admin),
            &mutation_detail(&bound),
            now,
        )?;
        tx.commit()?;
        Ok(quarantined)
    }

    /// Releases a departed member's workspace slot before the grace ends:
    /// `reserved` or `assigned` → `wipe_pending`, by the administrator,
    /// for a member that is `removed` or `cancelled`, at any time (before
    /// or after `purge_not_before`). The wipe itself is the existing one
    /// ([`begin_wipe`](Self::begin_wipe), [`finish_wipe`](Self::finish_wipe)),
    /// which the caller runs next.
    ///
    /// In one immediate transaction: the signer must be the bound
    /// administrator, the operation ID must not have finished a different
    /// request ([`SlotError::OperationConflict`], checked before anything
    /// moves, as the wipe will bind it), the member must exist and be `removed` or
    /// `cancelled`, and `reason`, if given, must be valid (see
    /// [`release_reason_is_valid`]). The member's current-generation
    /// `reserved` and `assigned` rows become `wipe_pending` and
    /// `workspace.released` (the slot, owner, generation, prior state, the
    /// member's state and `purge_not_before`, the operation and event ID,
    /// and the reason) is appended for each. The member row, its pod
    /// fields and `purge_not_before` are not touched, and neither is a
    /// `quarantined` slot, which keeps its own path.
    ///
    /// Nothing is stored under the operation ID: the wipe that follows
    /// stores the response. A repeat finds nothing to move and writes
    /// nothing, so a release that is retried after a crash has one record.
    ///
    /// Returns [`Released::Slots`]: every slot of the member's current
    /// generation that is `wipe_pending` now, including one that already
    /// was (after a purge, or an earlier release); empty when the member
    /// holds none. Or [`Released::Replayed`] when this exact signed request
    /// (its event ID) was answered before. A wipe that finished under the
    /// operation ID for a slot the member's current generation holds is a
    /// [`SlotError::OperationConflict`]: it finished an earlier generation's
    /// work, and the data now in the slot is still to be wiped.
    ///
    /// # Errors
    ///
    /// [`SlotError::NotBound`], [`SlotError::NotAdministrator`],
    /// [`SlotError::OwnerMismatch`] (the key holds no membership),
    /// [`SlotError::MemberNotDeparted`], [`SlotError::InvalidReason`] and
    /// [`SlotError::Database`].
    pub fn release_workspace(
        &mut self,
        mutation: &Mutation,
        owner: DidNostr,
        reason: Option<&str>,
    ) -> Result<Released, SlotError> {
        let tx = self.write()?;
        let found = member(&tx, owner)?;
        let bound = mutation.bound_to_member(owner, found.as_ref().map(Member::generation));
        let admin = require_administrator(&tx, &bound).map_err(admin_refusal)?;
        let found = found.ok_or(SlotError::OwnerMismatch)?;
        if !matches!(found.state(), MemberState::Removed | MemberState::Cancelled) {
            return Err(SlotError::MemberNotDeparted);
        }
        if let Some(text) = reason {
            if !release_reason_is_valid(text) {
                return Err(SlotError::InvalidReason);
            }
        }
        let generation = found.generation();
        // The wipe that follows stores its answer under this operation ID,
        // bound to the slot. An ID that finished a different request is
        // refused here, before anything moves.
        let candidates = query_slots(
            &tx,
            &format!(
                "{SLOT_SELECT} WHERE owner = ?1 AND generation = ?2 \
                 AND state IN ('reserved', 'assigned', 'wipe_pending') ORDER BY slot"
            ),
            params![owner.to_string(), to_sql_int(generation)?],
        )?;
        for row in &candidates {
            // A wipe that finished under this operation ID for this
            // member's slot: the request is a replay, answered with what the
            // wipe stored, and nothing moves.
            //
            // The member's current generation holds this slot, so a wipe
            // that finished under the ID earlier was a previous
            // generation's: the ID is a conflict (the event itself still
            // gets its stored answer).
            if let Some(stored) = mutation::peek_pending(
                &tx,
                &bound_slot(mutation, &row.slot),
                action::WORKSPACE_WIPE_DONE,
                mutation::Work::Waiting,
            )? {
                return Ok(Released::Replayed(stored));
            }
        }
        let mut base = mutation_detail(&bound);
        base.insert("member_state".to_owned(), found.state().as_str().to_owned());
        if let Some(not_before) = found.purge_not_before() {
            base.insert(
                "purge_not_before".to_owned(),
                not_before.as_secs().to_string(),
            );
        }
        if let Some(text) = reason {
            base.insert("reason".to_owned(), text.to_owned());
        }
        move_to_wipe_pending(
            &tx,
            (owner, generation),
            Actor::Principal(admin),
            action::WORKSPACE_RELEASED,
            &base,
            bound.now(),
        )?;
        let sql = format!(
            "{SLOT_SELECT} WHERE owner = ?1 AND generation = ?2 \
             AND state = 'wipe_pending' ORDER BY slot"
        );
        let waiting = query_slots(
            &tx,
            &sql,
            params![owner.to_string(), to_sql_int(generation)?],
        )?;
        tx.commit()?;
        Ok(Released::Slots(waiting))
    }

    /// Records the administrator's intent to wipe a slot, before the
    /// runner deletes anything (intent first).
    ///
    /// In one immediate transaction: the replay check, bound to
    /// `workspace.wipe.done` and the slot, so a finished operation returns
    /// [`WipeStart::Replayed`] with the response
    /// [`finish_wipe`](Self::finish_wipe) stored, whatever the slot holds
    /// now. The exception is a request that names a member
    /// ([`Mutation::within_member`]) whose slot now waits for that member's
    /// wipe: an operation ID that finished an earlier generation's wipe is
    /// then [`SlotError::OperationConflict`], and only the request's own
    /// event ID is answered from the store. Then the signer must be the bound administrator, and the slot
    /// `wipe_pending` for the owner named ([`WipeFrom::WipePending`]) or
    /// `quarantined` ([`WipeFrom::Quarantined`]). The time is recorded as
    /// the wipe's start if none is, and `workspace.wipe.begun` appended;
    /// a call for a wipe already begun writes nothing, so a wipe that is
    /// retried has one record. Nothing is stored under the operation ID
    /// until the wipe finishes.
    ///
    /// # Errors
    ///
    /// [`SlotError::NotBound`], [`SlotError::NotAdministrator`],
    /// [`SlotError::UnknownSlot`], [`SlotError::InvalidTransition`] (the
    /// slot is in another state than `from` names),
    /// [`SlotError::OwnerMismatch`] (it is `wipe_pending` for another
    /// owner), [`SlotError::OperationConflict`] and
    /// [`SlotError::Database`].
    pub fn begin_wipe(
        &mut self,
        mutation: &Mutation,
        slot: &str,
        from: WipeFrom,
    ) -> Result<WipeStart, SlotError> {
        let tx = self.write()?;
        let bound = bound_slot(mutation, slot);
        let waiting = if fetch_slot(&tx, slot)?.is_some_and(|row| wipe_waits_for(&row, mutation)) {
            mutation::Work::Waiting
        } else {
            mutation::Work::None
        };
        if let ReplayCheck::Replayed(stored) =
            mutation::check_pending(&tx, &bound, action::WORKSPACE_WIPE_DONE, waiting)?
        {
            tx.commit()?;
            return Ok(WipeStart::Replayed(stored));
        }
        let admin = require_administrator(&tx, &bound).map_err(admin_refusal)?;
        let found = fetch_slot(&tx, slot)?.ok_or(SlotError::UnknownSlot)?;
        check_wipe_source(&found, from)?;
        if found.wipe_begun_at.is_some() {
            return Ok(WipeStart::Started(found));
        }
        let changed = tx.execute(
            "UPDATE workspace_slot SET wipe_begun_at = ?3, updated_at = ?3 \
             WHERE slot = ?1 AND state = ?2 AND wipe_begun_at IS NULL",
            params![slot, found.state.as_str(), time_to_sql(bound.now())?],
        )?;
        if changed != 1 {
            return Err(SlotError::InvalidTransition { from: found.state });
        }
        let mut detail = slot_detail(&mutation_detail(&bound), slot, found.holder());
        detail.insert("from".to_owned(), found.state.as_str().to_owned());
        if let Some(quarantine) = &found.quarantine {
            insert_quarantine(&mut detail, quarantine);
        }
        detail.insert("outcome".to_owned(), "begun".to_owned());
        audit::append(
            &tx,
            bound.now(),
            Actor::Principal(admin),
            action::WORKSPACE_WIPE_BEGUN,
            &detail,
        )?;
        let begun = reread(&tx, slot)?;
        tx.commit()?;
        Ok(WipeStart::Started(begun))
    }

    /// Records that the runner emptied a slot and deleted its marker: the
    /// slot becomes `free`, with its owner, generation, sizes, wipe start
    /// and quarantine reason cleared.
    ///
    /// In one immediate transaction: the replay check, bound as
    /// [`begin_wipe`](Self::begin_wipe) binds it; the signer must be the
    /// bound administrator; the slot must be `wipe_pending` or
    /// `quarantined` with a wipe begun. `workspace.wipe.done` (the owner
    /// and generation or the marker's identity, and the number of entries
    /// removed, never a name) is appended and `respond`'s response stored.
    ///
    /// # Errors
    ///
    /// [`SlotError::NotBound`], [`SlotError::NotAdministrator`],
    /// [`SlotError::UnknownSlot`], [`SlotError::InvalidTransition`] (any
    /// other state, or no wipe begun), [`SlotError::OperationConflict`]
    /// and [`SlotError::Database`].
    pub fn finish_wipe<F>(
        &mut self,
        mutation: &Mutation,
        slot: &str,
        entries_removed: u64,
        respond: F,
    ) -> Result<Outcome<WorkspaceSlot>, SlotError>
    where
        F: FnOnce(&WorkspaceSlot) -> StoredResponse,
    {
        let tx = self.write()?;
        let bound = bound_slot(mutation, slot);
        let waiting = if fetch_slot(&tx, slot)?.is_some_and(|row| wipe_waits_for(&row, mutation)) {
            mutation::Work::Waiting
        } else {
            mutation::Work::None
        };
        if let ReplayCheck::Replayed(stored) =
            mutation::check_pending(&tx, &bound, action::WORKSPACE_WIPE_DONE, waiting)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let admin = require_administrator(&tx, &bound).map_err(admin_refusal)?;
        let found = fetch_slot(&tx, slot)?.ok_or(SlotError::UnknownSlot)?;
        let wipeable = matches!(found.state, SlotState::WipePending | SlotState::Quarantined);
        if !wipeable || found.wipe_begun_at.is_none() {
            return Err(SlotError::InvalidTransition { from: found.state });
        }
        let changed = tx.execute(
            "UPDATE workspace_slot SET state = 'free', owner = NULL, generation = NULL, \
             total_bytes = NULL, usable_bytes = NULL, wipe_begun_at = NULL, \
             quarantine_reason = NULL, updated_at = ?3 \
             WHERE slot = ?1 AND state = ?2 AND wipe_begun_at IS NOT NULL",
            params![slot, found.state.as_str(), time_to_sql(bound.now())?],
        )?;
        if changed != 1 {
            return Err(SlotError::InvalidTransition { from: found.state });
        }
        let mut detail = slot_detail(&mutation_detail(&bound), slot, found.holder());
        detail.insert("from".to_owned(), found.state.as_str().to_owned());
        if let Some(quarantine) = &found.quarantine {
            insert_quarantine(&mut detail, quarantine);
        }
        detail.insert("entries_removed".to_owned(), entries_removed.to_string());
        detail.insert("outcome".to_owned(), SlotState::Free.as_str().to_owned());
        audit::append(
            &tx,
            bound.now(),
            Actor::Principal(admin),
            action::WORKSPACE_WIPE_DONE,
            &detail,
        )?;
        let value = reread(&tx, slot)?;
        let response = respond(&value);
        mutation::record(&tx, &bound, action::WORKSPACE_WIPE_DONE, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh { value, response })
    }

    /// Returns a quarantined slot to its owner: `quarantined → assigned`,
    /// by the administrator, once the runner again shows the owner's
    /// marker on a sound filesystem (the controller checks that; `seen` is
    /// the marker it read and `total_bytes` the size it saw).
    ///
    /// In one immediate transaction: the replay check, bound to
    /// `workspace.reinstated` and the slot; the signer must be the bound
    /// administrator; the slot must be `quarantined` with no wipe begun;
    /// the owner and generation the row kept, or, when it kept none, the
    /// marker its quarantine recorded, must equal `seen`; the owner must
    /// hold a membership in that generation (any state that holds a
    /// tenant slot); and no other slot may hold the pair. The slot becomes
    /// `assigned` to `seen` with `total_bytes`, its usable size as it
    /// was, and its reason cleared. `workspace.reinstated` is appended and
    /// `respond`'s response stored.
    ///
    /// # Errors
    ///
    /// [`SlotError::NotBound`], [`SlotError::NotAdministrator`],
    /// [`SlotError::UnknownSlot`], [`SlotError::InvalidTransition`] (not
    /// `quarantined`, or a wipe has begun), [`SlotError::OwnerMismatch`]
    /// (the identities differ, the membership is not held, or the pair
    /// holds another slot), [`SlotError::OperationConflict`] and
    /// [`SlotError::Database`].
    pub fn reinstate_slot<F>(
        &mut self,
        mutation: &Mutation,
        slot: &str,
        seen: MarkerIdentity,
        total_bytes: u64,
        respond: F,
    ) -> Result<Outcome<WorkspaceSlot>, SlotError>
    where
        F: FnOnce(&WorkspaceSlot) -> StoredResponse,
    {
        let tx = self.write()?;
        let bound = bound_slot(mutation, slot);
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, &bound, action::WORKSPACE_REINSTATED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let admin = require_administrator(&tx, &bound).map_err(admin_refusal)?;
        let found = fetch_slot(&tx, slot)?.ok_or(SlotError::UnknownSlot)?;
        let Some(quarantine) = found.quarantine else {
            return Err(SlotError::InvalidTransition { from: found.state });
        };
        if found.wipe_begun_at.is_some() {
            return Err(SlotError::InvalidTransition { from: found.state });
        }
        let recorded = match found.holder() {
            Some((owner, generation)) => Some(MarkerIdentity { owner, generation }),
            None => quarantine.marker,
        };
        if recorded != Some(seen) {
            return Err(SlotError::OwnerMismatch);
        }
        let holds_membership = member(&tx, seen.owner)?.is_some_and(|member| {
            member.generation() == seen.generation && member.state().holds_slot()
        });
        if !holds_membership {
            return Err(SlotError::OwnerMismatch);
        }
        if fetch_slot_of(&tx, seen.owner, seen.generation)?.is_some_and(|other| other.slot != slot)
        {
            return Err(SlotError::OwnerMismatch);
        }
        let changed = tx.execute(
            "UPDATE workspace_slot SET state = 'assigned', owner = ?2, generation = ?3, \
             total_bytes = ?4, quarantine_reason = NULL, updated_at = ?5 \
             WHERE slot = ?1 AND state = 'quarantined' AND wipe_begun_at IS NULL",
            params![
                slot,
                seen.owner.to_string(),
                to_sql_int(seen.generation)?,
                to_sql_int(total_bytes)?,
                time_to_sql(bound.now())?
            ],
        )?;
        if changed != 1 {
            return Err(SlotError::InvalidTransition { from: found.state });
        }
        let mut detail = slot_detail(
            &mutation_detail(&bound),
            slot,
            Some((seen.owner, seen.generation)),
        );
        detail.insert("from".to_owned(), found.state.as_str().to_owned());
        detail.insert("cause".to_owned(), quarantine.cause.as_str().to_owned());
        detail.insert("total_bytes".to_owned(), total_bytes.to_string());
        detail.insert(
            "outcome".to_owned(),
            SlotState::Assigned.as_str().to_owned(),
        );
        audit::append(
            &tx,
            bound.now(),
            Actor::Principal(admin),
            action::WORKSPACE_REINSTATED,
            &detail,
        )?;
        let value = reread(&tx, slot)?;
        let response = respond(&value);
        mutation::record(&tx, &bound, action::WORKSPACE_REINSTATED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh { value, response })
    }
}

#[cfg(test)]
mod tests {
    use stratum_node_core::NostrSecretKey;

    use super::{
        decode_reason, encode_reason, is_slot_name, MarkerIdentity, Quarantine, QuarantineCause,
        SlotState,
    };

    #[test]
    fn the_quarantine_reason_is_the_fixed_json_and_reads_back() {
        let owner = NostrSecretKey::from_hex(&"07".repeat(32))
            .expect("fixed test key is valid")
            .public();
        let named = Quarantine {
            cause: QuarantineCause::MarkerMismatch,
            marker: Some(MarkerIdentity {
                owner,
                generation: 3,
            }),
        };
        let text = encode_reason(&named).expect("encodes");
        assert_eq!(
            text,
            format!(
                "{{\"v\":1,\"cause\":\"marker_mismatch\",\"marker\":{{\"owner\":\"{}\",\"generation\":3}}}}",
                owner.to_hex()
            ),
            "the stored shape"
        );
        assert_eq!(decode_reason(&text).ok(), Some(named), "reads back");

        let unnamed = Quarantine {
            cause: QuarantineCause::SlotMissing,
            marker: None,
        };
        let text = encode_reason(&unnamed).expect("encodes");
        assert_eq!(
            text, r#"{"v":1,"cause":"slot_missing","marker":null}"#,
            "no marker is null"
        );
        assert_eq!(decode_reason(&text).ok(), Some(unnamed), "reads back");
    }

    #[test]
    fn a_reason_this_module_did_not_write_does_not_decode() {
        for text in [
            "",
            "not json",
            r#"{"v":2,"cause":"slot_missing","marker":null}"#,
            r#"{"v":1,"cause":"no_such_cause","marker":null}"#,
            r#"{"v":1,"cause":"slot_missing","marker":{"owner":"zz","generation":1}}"#,
            r#"{"v":1,"cause":"slot_missing","marker":null,"path":"a/b"}"#,
        ] {
            assert!(decode_reason(text).is_err(), "{text:?} must not decode");
        }
    }

    #[test]
    fn every_cause_and_state_round_trips_by_name() {
        for cause in QuarantineCause::ALL {
            assert_eq!(
                QuarantineCause::parse(cause.as_str()).ok(),
                Some(cause),
                "{cause}"
            );
        }
        for state in SlotState::ALL {
            assert_eq!(
                SlotState::parse(state.as_str()).ok(),
                Some(state),
                "{state}"
            );
        }
    }

    #[test]
    fn slot_names_follow_the_host_scripts_grammar() {
        for name in ["slot0", "slot12", "slot999"] {
            assert!(is_slot_name(name), "{name} is a slot name");
        }
        for name in [
            "", "slot", "slot1000", "slot-1", "slot1a", "Slot1", "slot 1", "../slot1", "slot１",
        ] {
            assert!(!is_slot_name(name), "{name:?} is not a slot name");
        }
    }
}
