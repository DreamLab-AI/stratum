//! Delivery receipts between nodes (D07; contract:
//! `docs/expectations/federation-receipts.md`).
//!
//! On the receiving node, [`Store::commit_federation_inbox`] marks a message
//! as due a receipt in the transaction that commits it, and
//! [`Store::queue_federation_receipt`] clears the mark in the transaction
//! that queues the receipt, so one commit gives one receipt across a stop.
//! On the sending node, [`Store::accept_federation_receipt`] moves the
//! message to `committed`, only for the peer it was sent to.

use rusqlite::{params, Connection};
use stratum_node_core::{
    is_receipted_kind, DidNostr, OutboxState, UnixTime, FEDERATION_RECEIPT_KIND,
};

use crate::audit::{self, action, Actor, AuditDetail};
use crate::db::{did_from_sql, time_to_sql, to_sql_int, DatabaseError};
use crate::error::FederationError;
use crate::federation::{
    fetch_outbox, fetch_peer, inbound_refusal, queue_outbox, NewOutboxMessage, OutboxEntry,
};
use crate::schema::STEP11_SCHEMA_VERSION;
use crate::store::Store;

/// A committed inbound message whose sender is due a delivery receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueReceipt {
    /// The node that sent the message, and the receipt's recipient.
    pub sender: DidNostr,
    /// The message's rumor ID, which the receipt names.
    pub rumor_id: String,
}

/// What a verified delivery receipt did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReceiptCommit {
    /// The message it names is now `committed`.
    Committed(OutboxEntry),
    /// It names no message of this node that was sent to its sender and
    /// waits for one: nothing was written.
    Unchanged,
    /// The sender is unknown, withdrawn, not allowed inbound or not allowed
    /// the receipt kind: nothing was written. The caller counts it, as it
    /// does an [`InboxCommit::Rejected`](crate::InboxCommit::Rejected).
    Rejected {
        /// Short machine-readable reason.
        reason: &'static str,
    },
}

/// Clears every receipt still due to `peer` in the caller's transaction:
/// nothing crosses to a withdrawn peer, then or after it is trusted again.
pub(crate) fn clear_due(tx: &Connection, peer: DidNostr) -> Result<(), DatabaseError> {
    tx.execute(
        "UPDATE federation_inbox SET receipt = 'none' WHERE sender = ?1 AND receipt = 'due'",
        params![peer.to_string()],
    )?;
    Ok(())
}

impl Store {
    /// The messages due a delivery receipt, oldest first, whose sender is
    /// trusted, allowed outbound and allowed the receipt kind now.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails or stored data is corrupt.
    pub fn due_federation_receipts(&self, limit: usize) -> Result<Vec<DueReceipt>, DatabaseError> {
        if self.schema <= STEP11_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let limit = to_sql_int(u64::try_from(limit).map_err(|_| DatabaseError::out_of_range())?)?;
        let mut stmt = self.conn.prepare(
            "SELECT i.sender, i.rumor_id FROM federation_inbox i \
             JOIN federation_peer p ON p.peer = i.sender \
             WHERE i.receipt = 'due' AND p.state = 'trusted' \
               AND p.directions IN ('outbound', 'both') \
               AND EXISTS (SELECT 1 FROM json_each(p.allowed_kinds) WHERE value = ?1) \
             ORDER BY i.received_at, i.rumor_id LIMIT ?2",
        )?;
        let mut rows = stmt.query(params![i64::from(FEDERATION_RECEIPT_KIND), limit])?;
        let mut due = Vec::new();
        while let Some(row) = rows.next()? {
            due.push(DueReceipt {
                sender: did_from_sql(&row.get::<_, String>(0)?)?,
                rumor_id: row.get(1)?,
            });
        }
        Ok(due)
    }

    /// Queues the wrapped receipt `msg` for the message `due` and clears the
    /// message's mark, in one transaction with the
    /// `federation.message_queued` record, which names the message as
    /// `receipt_for`. Returns `None`, and writes nothing, when the message is
    /// no longer due one.
    ///
    /// # Errors
    ///
    /// [`FederationError::KindNotAllowed`] unless `msg` is of the receipt
    /// kind and for the message's sender, and as
    /// [`queue_federation_system_message`](Self::queue_federation_system_message).
    /// Nothing is written on an error, so the receipt stays due.
    pub fn queue_federation_receipt(
        &mut self,
        due: &DueReceipt,
        msg: &NewOutboxMessage,
        now: UnixTime,
    ) -> Result<Option<OutboxEntry>, FederationError> {
        if msg.kind != FEDERATION_RECEIPT_KIND || msg.peer != due.sender {
            return Err(FederationError::KindNotAllowed);
        }
        let tx = self.write()?;
        let marked = tx.execute(
            "UPDATE federation_inbox SET receipt = 'sent' \
             WHERE sender = ?1 AND rumor_id = ?2 AND receipt = 'due'",
            params![due.sender.to_string(), due.rumor_id],
        )?;
        if marked == 0 {
            return Ok(None);
        }
        let detail = AuditDetail::from([("receipt_for".to_owned(), due.rumor_id.clone())]);
        let entry = queue_outbox(&tx, Actor::System, msg, &detail, now)?;
        tx.commit()?;
        Ok(Some(entry))
    }

    /// Takes a verified delivery receipt from `sender` for the message
    /// `rumor_id` (`None` when the receipt does not name exactly one).
    ///
    /// The message becomes `committed`, with one
    /// `federation.message_committed` record, when the peer is trusted,
    /// allowed inbound and allowed the receipt kind, and the message is one
    /// this node sent **to that peer**, of a receipted kind, and `queued` or
    /// `published`. `queued` counts because the receipt can arrive before
    /// the relay's own answer is recorded. Anything else writes nothing, so
    /// a receipt that is repeated, late or for another's message has no
    /// effect.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails or stored data is corrupt.
    pub fn accept_federation_receipt(
        &mut self,
        sender: DidNostr,
        rumor_id: Option<&str>,
        now: UnixTime,
    ) -> Result<ReceiptCommit, DatabaseError> {
        let tx = self.write()?;
        let peer = fetch_peer(&tx, sender)?;
        if let Some(reason) = inbound_refusal(peer.as_ref(), FEDERATION_RECEIPT_KIND) {
            return Ok(ReceiptCommit::Rejected { reason });
        }
        let Some(rumor_id) = rumor_id else {
            return Ok(ReceiptCommit::Unchanged);
        };
        let waiting = fetch_outbox(&tx, rumor_id)?.is_some_and(|message| {
            message.peer == sender
                && is_receipted_kind(message.kind)
                && matches!(message.state, OutboxState::Queued | OutboxState::Published)
        });
        if !waiting {
            return Ok(ReceiptCommit::Unchanged);
        }
        tx.execute(
            "UPDATE federation_outbox \
             SET state = 'committed', last_error = NULL, updated_at = ?2 WHERE rumor_id = ?1",
            params![rumor_id, time_to_sql(now)?],
        )?;
        let entry = fetch_outbox(&tx, rumor_id)?.ok_or(DatabaseError::corrupt("federation row"))?;
        let detail = AuditDetail::from([
            ("peer".to_owned(), sender.to_string()),
            ("rumor_id".to_owned(), entry.rumor_id.clone()),
            (
                "outcome".to_owned(),
                OutboxState::Committed.as_str().to_owned(),
            ),
        ]);
        audit::append(
            &tx,
            now,
            Actor::System,
            action::FEDERATION_MESSAGE_COMMITTED,
            &detail,
        )?;
        tx.commit()?;
        Ok(ReceiptCommit::Committed(entry))
    }
}
