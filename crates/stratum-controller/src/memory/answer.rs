//! The granting node's answer to a federated memory request (Step 4e).
//!
//! A request arrives as a rumor of [`MEMORY_REQUEST_KIND`] from a peer
//! the inbox already accepted (steps 1 to 3 of the design: the replay
//! window, the signer's unwrap, and the peer and kind checks in
//! `commit_federation_inbox`, which stores the row with empty content).
//! What follows is checked in this order, and the first failure decides:
//!
//! | Step | Check | On failure |
//! |---|---|---|
//! | 4 | egress on, node not restored, peer allows outbound and the answer kind | counted, nothing sent |
//! | 5 | at most 120 requests a minute from the peer | dropped, counted, not audited |
//! | 6 | the envelope parses within its size caps | `refused`, counted |
//! | 7 | the grantee's NIP-98 authorisation verifies for `POST <own origin>/api/v1/memory/federated` over the body | `stale` for freshness, `refused` otherwise, counted |
//! | 8 | the body names this node and the verified sender, and its operation is well formed | `refused`, counted |
//! | 9 | a live grant from the body's grantor, for this peer and the signer | `refused`, counted |
//! | 10 | the signed request was not executed before | audited, nothing sent |
//! | 11 | the grantor is `active` | `refused` |
//! | 12 | the grant names the namespace | `refused` |
//! | 13 | at most 30 reads a minute under the grant | `busy` |
//! | 14 | the read through the grantor's grant socket, at most 2 at once per grantor and 4 on the node | `unavailable` |
//! | 15 | the grant and the grantor checked again as the answer is queued | `refused`, the read discarded |
//!
//! A node held after a restore never reaches this table: from Step 5 the wrap
//! is dropped before the signer opens it (`federation::receive`).
//!
//! Steps 9, 11 and 12 give the same bytes, so an asker cannot tell an
//! unknown member, a missing grant and an ungranted namespace apart.
//!
//! A refusal at steps 4 and 6 to 9 comes before any grant is identified:
//! nothing in it is authenticated beyond the peer. It is answered where
//! the design answers it, but its answer writes no audit record, and the
//! refusal is counted ([`tally`](crate::memory::tally)) and recorded as
//! one aggregated `memory_grant.refused` record per peer at most once a
//! minute, naming the peer and the counts of each reason only. The
//! executed-request table takes a request only once its grant is found
//! (step 10 after step 9), so a peer cannot fill it with keys of its own.
//!
//! Every later answer that is not `ok` is audited as its own
//! `memory_grant.refused` record with a local reason the asker never
//! sees and the grant's principals; an `ok` answer is audited as
//! `memory_grant.read` by the store in the transaction that queues it.
//! Neither record holds the query, the key or any content.
//!
//! Steps 4 and 5 run in the inbox loop, before the rest is handed to its
//! own task, so a slow read never holds up the inbox. The peer's rate is
//! counted before step 4's check, so a flood from a peer writes nothing
//! past its rate even while the node cannot answer.

use std::sync::atomic::Ordering;

use stratum_node_core::{
    fit_memory_answer, verify_request, DidNostr, EventId, ExpectedRequest, MemberState,
    MemoryAnswer, MemoryAnswerStatus, MemoryRequestBody, MemoryRequestEnvelope, PeerState,
    RequestPolicy, UnixTime, VerifyRequestError, MEMORY_ANSWER_KIND, MEMORY_FEDERATED_PATH,
};
use stratum_signer::wire::FederationWrapRequest;
use stratum_store::{
    Actor, MemoryAnswerCommit, MemoryRead, MemoryRefusal, MemoryRefusalTally, NewOutboxMessage,
};

use crate::memory::sidecar::SidecarError;
use crate::memory::tally::DueTally;
use crate::server::App;

/// A request that passed steps 4 and 5, waiting for the rest.
#[derive(Debug)]
pub(crate) struct RequestWork {
    sender: DidNostr,
    rumor_id: String,
    content: String,
}

/// The principals a refusal record names, as far as the checks got.
#[derive(Debug, Clone, Copy, Default)]
struct Known {
    request_event: Option<EventId>,
    grantor: Option<DidNostr>,
    grantee: Option<DidNostr>,
}

/// The end of the checks before any read.
#[derive(Debug)]
enum Verdict {
    /// Before any grant was identified: answer `status` (never `ok`)
    /// without an audit record, and count the reason for the peer.
    Unverified(MemoryAnswerStatus, &'static str),
    /// Send nothing; audit the reason.
    Silent(&'static str, Known),
    /// Answer `status` (never `ok`); audit the reason.
    Answer(MemoryAnswerStatus, &'static str, Known),
    /// Read under the grant.
    Read(Box<Admitted>),
}

/// A request every check before the read admitted.
#[derive(Debug)]
struct Admitted {
    grant_id: EventId,
    grantor: DidNostr,
    body: MemoryRequestBody,
    known: Known,
}

/// Steps 5 and 4, in the inbox loop: whether the request goes on.
///
/// Returns `None` when the node cannot answer or the peer is over its
/// rate; both are counted, and the first is recorded in the peer's
/// aggregated refusal record.
pub(crate) fn admit(
    app: &App,
    sender: DidNostr,
    rumor_id: &str,
    content: String,
    now: UnixTime,
) -> Option<RequestWork> {
    // The rate first, so a flood costs no audit row even while the node
    // cannot answer.
    if !app.memory.peer_rate.admit(sender, now) {
        let dropped = app.memory.dropped.fetch_add(1, Ordering::Relaxed) + 1;
        tracing::warn!(peer = %sender, dropped, "memory request over the peer's rate; dropped");
        return None;
    }
    let mut core = app.core();
    let egress = core.runtime.federation_allowed();
    let reason = if egress {
        match core.store.federation_peer(sender) {
            Ok(Some(peer))
                if peer.state == PeerState::Trusted
                    && peer.directions.allows_outbound()
                    && peer.allowed_kinds.contains(&MEMORY_ANSWER_KIND) =>
            {
                None
            }
            Ok(_) => Some("peer_outbound"),
            Err(err) => {
                tracing::warn!(error = %err, "memory request: peer lookup failed");
                return None;
            }
        }
    } else {
        Some("egress")
    };
    if let Some(reason) = reason {
        tally_refusal(app, &mut core.store, sender, reason, now);
        return None;
    }
    drop(core);
    Some(RequestWork {
        sender,
        rumor_id: rumor_id.to_owned(),
        content,
    })
}

/// Counts a refusal before any grant was identified, and writes the
/// peer's aggregated record when one is due.
fn tally_refusal(
    app: &App,
    store: &mut stratum_store::Store,
    peer: DidNostr,
    reason: &'static str,
    now: UnixTime,
) {
    tracing::info!(peer = %peer, reason, "memory request refused before any grant");
    if let Some(due) = app.memory.refusals.count(peer, reason, now) {
        write_tally(store, &due, now);
    }
}

/// Writes one aggregated refusal record, logging a failure.
fn write_tally(store: &mut stratum_store::Store, due: &DueTally, now: UnixTime) {
    let tally = MemoryRefusalTally {
        peer: due.peer,
        since: due.since,
        counts: &due.counts,
    };
    if let Err(err) = store.record_memory_refusal_tally(&tally, now) {
        tracing::warn!(error = %err, peer = %due.peer, "memory refusals not audited");
    }
}

/// Writes every peer's aggregated refusal record that is due at the
/// node's clock. Run by the memory prune each minute, so the counts of a
/// peer that stopped are written too.
pub(crate) fn flush_refusals(app: &App) {
    let now = app.clock.now();
    let due = app.memory.refusals.due(now);
    if due.is_empty() {
        return;
    }
    let mut core = app.core();
    for tally in &due {
        write_tally(&mut core.store, tally, now);
    }
}

/// Appends a `memory_grant.refused` record, logging a failure.
fn refuse_record(
    store: &mut stratum_store::Store,
    peer: DidNostr,
    rumor_id: &str,
    reason: &'static str,
    known: Known,
    now: UnixTime,
) {
    let refusal = MemoryRefusal {
        peer,
        rumor_id,
        reason,
        request_event: known.request_event,
        grantor: known.grantor,
        grantee: known.grantee,
    };
    if let Err(err) = store.record_memory_refusal(&refusal, now) {
        tracing::warn!(error = %err, reason, "memory request: refusal not audited");
    }
    tracing::info!(peer = %peer, rumor_id, reason, "memory request refused");
}

/// Steps 6 to 8: the envelope, the signature and the body. Every failure
/// is [`Verdict::Unverified`].
fn authenticate(
    app: &App,
    sender: DidNostr,
    content: &str,
    now: UnixTime,
) -> Result<(MemoryRequestBody, Known), Verdict> {
    let refused = |reason| Verdict::Unverified(MemoryAnswerStatus::Refused, reason);
    let envelope = MemoryRequestEnvelope::parse(content).map_err(|_| refused("envelope"))?;
    let origin = app.canonical_origin().ok_or(Verdict::Unverified(
        MemoryAnswerStatus::Unavailable,
        "no_origin",
    ))?;
    let url = format!("{origin}{MEMORY_FEDERATED_PATH}");
    let expected = ExpectedRequest::new("POST", &url, Some(envelope.body().as_bytes()));
    let verified = verify_request(
        envelope.authorization(),
        &expected,
        now,
        &RequestPolicy::new(),
    )
    .map_err(|err| match err {
        VerifyRequestError::CreatedTooLongAgo { .. }
        | VerifyRequestError::CreatedTooFarInFuture { .. } => {
            Verdict::Unverified(MemoryAnswerStatus::Stale, "stale")
        }
        _ => refused("signature"),
    })?;
    let body: MemoryRequestBody =
        serde_json::from_str(envelope.body()).map_err(|_| refused("body"))?;
    if body.node != app.node_did || body.peer != sender {
        return Err(refused("binding"));
    }
    body.operation().map_err(|_| refused("body"))?;
    let known = Known {
        request_event: Some(verified.event_id()),
        grantor: Some(body.grantor),
        grantee: Some(verified.signer()),
    };
    Ok((body, known))
}

/// Steps 6 to 13: everything before the read.
fn decide(app: &App, work: &RequestWork, now: UnixTime) -> Verdict {
    let (body, known) = match authenticate(app, work.sender, &work.content, now) {
        Ok(found) => found,
        Err(verdict) => return verdict,
    };
    let no_grant = Verdict::Unverified(MemoryAnswerStatus::Refused, "grant");
    let (Some(event), Some(grantee)) = (known.request_event, known.grantee) else {
        return no_grant;
    };
    let mut core = app.core();
    let grant = match core
        .store
        .live_memory_grant(body.grantor, work.sender, grantee, now)
    {
        Ok(Some(grant)) => grant,
        Ok(None) => return no_grant,
        Err(err) => {
            tracing::warn!(error = %err, "memory request: grant lookup failed");
            return Verdict::Unverified(MemoryAnswerStatus::Unavailable, "store");
        }
    };
    // Only now, with a grant naming this signer, is the request recorded
    // as executed: a key no grant names never enters the table.
    match core.store.record_memory_request_seen(event, now) {
        Ok(true) => {}
        Ok(false) => return Verdict::Silent("replay", known),
        Err(err) => {
            tracing::warn!(error = %err, "memory request: replay table failed");
            return Verdict::Answer(MemoryAnswerStatus::Unavailable, "store", known);
        }
    }
    match core.store.member(grant.grantor) {
        Ok(Some(member)) if member.state() == MemberState::Active => {}
        Ok(_) => {
            return Verdict::Answer(MemoryAnswerStatus::Refused, "grantor_state", known);
        }
        Err(err) => {
            tracing::warn!(error = %err, "memory request: member lookup failed");
            return Verdict::Answer(MemoryAnswerStatus::Unavailable, "store", known);
        }
    }
    if !grant.allows(&body.namespace) {
        return Verdict::Answer(MemoryAnswerStatus::Refused, "namespace", known);
    }
    drop(core);
    if !app.memory.grant_rate.admit(grant.grant_id, now) {
        return Verdict::Answer(MemoryAnswerStatus::Busy, "grant_rate", known);
    }
    Verdict::Read(Box::new(Admitted {
        grant_id: grant.grant_id,
        grantor: grant.grantor,
        body,
        known,
    }))
}

/// A length or count as stored: `usize` to `u64`, which cannot fail on
/// the targets the node runs on.
fn byte_count(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// The answer rumor for a request: kind [`MEMORY_ANSWER_KIND`], tagged with
/// the asker and the request it answers.
pub(crate) fn answer_rumor(
    asker: DidNostr,
    request_rumor: &str,
    answer: &MemoryAnswer,
    now: UnixTime,
) -> FederationWrapRequest {
    FederationWrapRequest {
        peer: asker,
        kind: MEMORY_ANSWER_KIND,
        tags: vec![
            vec!["p".to_owned(), asker.to_hex()],
            vec!["e".to_owned(), request_rumor.to_owned()],
        ],
        content: answer.to_content(),
        created_at: now,
    }
}

/// Wraps `answer` for the asker in the signer, off the async threads.
async fn wrap(
    app: &App,
    work: &RequestWork,
    answer: &MemoryAnswer,
    now: UnixTime,
) -> Option<NewOutboxMessage> {
    let request = answer_rumor(work.sender, &work.rumor_id, answer, now);
    let signer_app = app.clone();
    let wrapped =
        tokio::task::spawn_blocking(move || signer_app.signer.wrap_federation(&request)).await;
    let wrapped = match wrapped {
        Ok(Ok(wrapped)) => wrapped,
        Ok(Err(err)) => {
            tracing::warn!(error = %err, "memory answer: signer wrap failed");
            return None;
        }
        Err(_) => return None,
    };
    let wrap_json = serde_json::to_string(&wrapped.wrap).ok()?;
    Some(NewOutboxMessage {
        rumor_id: wrapped.rumor_id,
        peer: work.sender,
        kind: MEMORY_ANSWER_KIND,
        wrap_json,
    })
}

impl RequestWork {
    /// Steps 6 to 16: decides, reads, and queues the answer for the
    /// asker. Returns the content queued, or `None` when nothing was.
    pub(crate) async fn run(self, app: &App) -> Option<String> {
        let now = app.clock.now();
        let admitted = match decide(app, &self, now) {
            Verdict::Read(admitted) => admitted,
            Verdict::Silent(reason, known) => {
                refuse_record(
                    &mut app.core().store,
                    self.sender,
                    &self.rumor_id,
                    reason,
                    known,
                    now,
                );
                return None;
            }
            Verdict::Answer(status, reason, known) => {
                return self.refuse(app, status, reason, known, now).await;
            }
            Verdict::Unverified(status, reason) => {
                return self.refuse_unverified(app, status, reason, now).await;
            }
        };
        let Some(sidecar) = app.memory.sidecar.as_ref() else {
            return self
                .refuse(
                    app,
                    MemoryAnswerStatus::Unavailable,
                    "disabled",
                    admitted.known,
                    now,
                )
                .await;
        };
        let Ok(op) = admitted.body.operation() else {
            return self
                .refuse(
                    app,
                    MemoryAnswerStatus::Refused,
                    "body",
                    admitted.known,
                    now,
                )
                .await;
        };
        let read = sidecar
            .read(admitted.grantor, &admitted.body.namespace, op)
            .await;
        let read = match read {
            Ok(read) => read,
            Err(err) => {
                tracing::warn!(error = %err, grantor = %admitted.grantor, "memory read failed");
                // The asker sees `unavailable` either way; the reason is
                // local.
                let reason = match err {
                    SidecarError::Busy => "grantor_busy",
                    _ => "sidecar",
                };
                return self
                    .refuse(
                        app,
                        MemoryAnswerStatus::Unavailable,
                        reason,
                        admitted.known,
                        now,
                    )
                    .await;
            }
        };
        let answer = fit_memory_answer(MemoryAnswer {
            status: MemoryAnswerStatus::Ok,
            truncated: read.truncated,
            results: read.results,
        });
        self.queue_read(app, &admitted, &answer).await
    }

    /// Steps 15 and 16 for a read: queues the answer if the grant still
    /// holds, or a refusal if it went while the read ran (MG17).
    async fn queue_read(
        self,
        app: &App,
        admitted: &Admitted,
        answer: &MemoryAnswer,
    ) -> Option<String> {
        let now = app.clock.now();
        let msg = wrap(app, &self, answer, now).await?;
        let read = MemoryRead {
            grant_id: admitted.grant_id,
            op: admitted.body.op,
            namespace: admitted.body.namespace.clone(),
            results: byte_count(answer.results.len()),
            request_event: admitted.known.request_event.unwrap_or(admitted.grant_id),
        };
        let committed = app.core().store.queue_memory_answer(&read, &msg, now);
        match committed {
            Ok(MemoryAnswerCommit::Queued(_)) => {
                app.federation_wake.notify_waiters();
                Some(answer.to_content())
            }
            Ok(_) => {
                self.refuse(
                    app,
                    MemoryAnswerStatus::Refused,
                    "grant_gone",
                    admitted.known,
                    now,
                )
                .await
            }
            Err(err) => {
                tracing::warn!(error = %err, "memory answer not queued");
                None
            }
        }
    }

    /// Queues a status answer for a request refused before any grant was
    /// identified, without an audit record of its own, and counts the
    /// reason for the peer's aggregated record.
    async fn refuse_unverified(
        &self,
        app: &App,
        status: MemoryAnswerStatus,
        reason: &'static str,
        now: UnixTime,
    ) -> Option<String> {
        let answer = MemoryAnswer::status(status);
        let msg = wrap(app, self, &answer, now).await;
        let mut core = app.core();
        tally_refusal(app, &mut core.store, self.sender, reason, now);
        let msg = msg?;
        match core.store.queue_memory_status_answer(&msg, now) {
            Ok(_) => {
                drop(core);
                app.federation_wake.notify_waiters();
                Some(answer.to_content())
            }
            Err(err) => {
                tracing::warn!(error = %err, "memory refusal not queued");
                None
            }
        }
    }

    /// Queues a status answer for the asker and audits the reason.
    async fn refuse(
        &self,
        app: &App,
        status: MemoryAnswerStatus,
        reason: &'static str,
        known: Known,
        now: UnixTime,
    ) -> Option<String> {
        let answer = MemoryAnswer::status(status);
        let msg = wrap(app, self, &answer, now).await;
        let mut core = app.core();
        refuse_record(
            &mut core.store,
            self.sender,
            &self.rumor_id,
            reason,
            known,
            now,
        );
        let msg = msg?;
        match core
            .store
            .queue_federation_system_message(Actor::System, &msg, now)
        {
            Ok(_) => {
                drop(core);
                app.federation_wake.notify_waiters();
                Some(answer.to_content())
            }
            Err(err) => {
                tracing::warn!(error = %err, "memory refusal not queued");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use stratum_node_core::{
        DidNostr, MemoryAnswer, MemoryAnswerStatus, NostrSecretKey, UnixTime, MEMORY_ANSWER_KIND,
    };

    use super::answer_rumor;

    #[test]
    fn the_answer_rumor_names_the_asker_and_the_request() {
        let asker: DidNostr = NostrSecretKey::from_hex(&"22".repeat(32))
            .expect("key")
            .public();
        let request = "ab".repeat(32);
        let rumor = answer_rumor(
            asker,
            &request,
            &MemoryAnswer::status(MemoryAnswerStatus::Refused),
            UnixTime::from_secs(1_800_000_000),
        );
        assert_eq!(rumor.kind, MEMORY_ANSWER_KIND);
        assert_eq!(rumor.peer, asker);
        assert_eq!(
            rumor.tags,
            vec![
                vec!["p".to_owned(), asker.to_hex()],
                vec!["e".to_owned(), request],
            ]
        );
        assert_eq!(rumor.content, r#"{"v":1,"status":"refused"}"#);
    }
}
