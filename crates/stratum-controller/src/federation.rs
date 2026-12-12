//! Background LAN federation transport worker (Step 4a):
//! - Outbox retry & NIP-20 `OK` delivery over TLS 1.3 (`rustls` + `aws-lc-rs`).
//! - Inbound NIP-59 kind `1059` subscriptions per configured peer relay,
//!   unwrapping in `stratum-signer` and committing to SQLite with live trust
//!   enforcement and `(sender, recipient, rumor_id)` deduplication.
//! - Retention: an hourly prune deletes delivered and received messages older
//!   than [`RETENTION_SECS`]. The memory records of Step 4e have their own
//!   prune, [`run_memory_prune`], every minute and whether or not this
//!   worker runs. A relay replays everything it still holds on
//!   every reconnect and deduplication rests on the stored rows, so an
//!   inbound wrap older than [`REPLAY_WINDOW_SECS`] (shorter than the
//!   retention) is refused before it is unwrapped: a pruned message can never
//!   come back as new. The cost is that a node offline for longer than the
//!   window loses what was sent to it in that time.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use rustls::ClientConfig;
use stratum_node_core::{
    DidNostr, PeerState, SignedEvent, UnixTime, MEMORY_ANSWER_KIND, MEMORY_REQUEST_KIND,
};
use stratum_signer::wire::FederationUnwrapResponse;
use stratum_store::{InboxCommit, NewInboxMessage};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::memory::answer::{self, RequestWork};
use crate::memory::remote;
use crate::memory::tally::DueSender;
use crate::server::{note_store_error, until_shutdown, App};

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const PUBLISH_TIMEOUT: Duration = Duration::from_secs(10);
const RECONNECT_DELAY: Duration = Duration::from_secs(2);
const MAX_RETRY_BACKOFF_SECS: u64 = 30;
/// How long delivered and received federation messages are kept: 7 days.
pub(crate) const RETENTION_SECS: u64 = 7 * 24 * 60 * 60;
/// Inbound wraps older than this are refused unread: 6 days, inside the
/// retention, so a refused wrap is one whose row may already be pruned.
pub(crate) const REPLAY_WINDOW_SECS: u64 = 6 * 24 * 60 * 60;
/// How long an executed memory request's event ID is kept: one hour,
/// far past the signed request's 60-second freshness window, so a pruned
/// request can never be run again.
pub(crate) const MEMORY_SEEN_SECS: u64 = 60 * 60;
/// How often the prune runs.
const PRUNE_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// Rows deleted per table in one short write transaction.
const PRUNE_BATCH: usize = 500;

/// Runs the federation outbox delivery and inbound subscription workers until
/// shutdown. Returns immediately when `--federation-ca-file` was not passed.
pub(crate) async fn run(app: App) {
    let Some(tls) = app.federation_tls.clone() else {
        return;
    };
    let (in_tx, in_rx) = mpsc::channel::<SignedEvent>(128);
    let outbox_app = app.clone();
    let outbox_tls = Arc::clone(&tls);
    let inbound_app = app.clone();
    let sub_app = app.clone();

    let outbox_task = tokio::spawn(run_outbox(outbox_app, outbox_tls));
    let inbox_task = tokio::spawn(run_inbox_processor(inbound_app, in_rx));
    let sub_task = tokio::spawn(run_subscriptions(sub_app, tls, in_tx));
    let prune_task = tokio::spawn(run_prune(app.clone()));

    let _ = tokio::join!(outbox_task, inbox_task, sub_task, prune_task);
}

/// How far ahead of the node's clock an inbound wrap may be dated: ten
/// minutes, for the skew between two nodes' clocks. Far inside the one day
/// between the replay window and the retention, so a wrap dated ahead
/// cannot outlive its inbox row and be taken as new.
pub(crate) const FUTURE_SKEW_SECS: u64 = 10 * 60;

/// Whether an inbound wrap stamped `created_at` is outside what the node
/// accepts at `now`: older than [`REPLAY_WINDOW_SECS`], or dated more than
/// [`FUTURE_SKEW_SECS`] ahead.
pub(crate) fn outside_replay_window(created_at: UnixTime, now: UnixTime) -> bool {
    now.as_secs().saturating_sub(created_at.as_secs()) > REPLAY_WINDOW_SECS
        || created_at.as_secs().saturating_sub(now.as_secs()) > FUTURE_SKEW_SECS
}

/// Runs [`prune_pass`] now and then every [`PRUNE_INTERVAL`] until
/// shutdown.
async fn run_prune(app: App) {
    let shutdown = app.shutdown.subscribe();
    loop {
        prune_pass(&app).await;
        tokio::select! {
            () = until_shutdown(shutdown.clone()) => return,
            () = tokio::time::sleep(PRUNE_INTERVAL) => {}
        }
    }
}

/// One prune pass at the node's clock: messages past [`RETENTION_SECS`],
/// in short batches, each batch its own brief hold of the core lock.
pub(crate) async fn prune_pass(app: &App) {
    let cutoff = UnixTime::from_secs(app.clock.now().as_secs().saturating_sub(RETENTION_SECS));
    let (mut inbox, mut outbox) = (0usize, 0usize);
    loop {
        let app_clone = app.clone();
        let pass = tokio::task::spawn_blocking(move || {
            app_clone.core().store.prune_federation(cutoff, PRUNE_BATCH)
        })
        .await;
        match pass {
            Ok(Ok((i, o))) => {
                inbox += i;
                outbox += o;
                if i < PRUNE_BATCH && o < PRUNE_BATCH {
                    break;
                }
            }
            Ok(Err(err)) => {
                tracing::warn!(error = %err, "federation prune failed");
                break;
            }
            Err(_) => break,
        }
    }
    if inbox + outbox > 0 {
        tracing::info!(inbox, outbox, "pruned federation messages past retention");
    }
}

/// Runs [`prune_memory`] now and then every
/// [`MEMORY_PRUNE_INTERVAL`](crate::memory::MEMORY_PRUNE_INTERVAL) until
/// shutdown, on every node: a member can ask a peer without a federation
/// CA configured, and an answer another member's node sent must not rest
/// here past its ten minutes for want of the federation worker.
pub(crate) async fn run_memory_prune(app: App) {
    let shutdown = app.shutdown.subscribe();
    loop {
        prune_memory(&app).await;
        tokio::select! {
            () = until_shutdown(shutdown.clone()) => return,
            () = tokio::time::sleep(app.memory.prune_interval) => {}
        }
    }
}

/// Writes the aggregated refusal records that are due
/// ([`answer::flush_refusals`]), then deletes executed memory request
/// records older than [`MEMORY_SEEN_SECS`] and the asking side's requests
/// unchanged for
/// [`MEMORY_REMOTE_ANSWERED_SECS`](stratum_node_core::MEMORY_REMOTE_ANSWERED_SECS),
/// in short batches (Step 4e). Run every minute, so an unread answer is
/// gone at most a minute after its ten minutes end.
pub(crate) async fn prune_memory(app: &App) {
    let flush_app = app.clone();
    if tokio::task::spawn_blocking(move || {
        answer::flush_refusals(&flush_app);
        flush_rejections(&flush_app);
    })
    .await
    .is_err()
    {
        tracing::warn!("memory refusal and federation rejection records not flushed");
    }
    let now = app.clock.now().as_secs();
    let seen_cutoff = UnixTime::from_secs(now.saturating_sub(MEMORY_SEEN_SECS));
    let remote_cutoff =
        UnixTime::from_secs(now.saturating_sub(stratum_node_core::MEMORY_REMOTE_ANSWERED_SECS));
    let (mut seen, mut remote) = (0usize, 0usize);
    loop {
        let app_clone = app.clone();
        let pass = tokio::task::spawn_blocking(move || {
            app_clone
                .core()
                .store
                .prune_memory(seen_cutoff, remote_cutoff, PRUNE_BATCH)
        })
        .await;
        match pass {
            Ok(Ok((s, r))) => {
                seen += s;
                remote += r;
                if s < PRUNE_BATCH && r < PRUNE_BATCH {
                    break;
                }
            }
            Ok(Err(err)) => {
                tracing::warn!(error = %err, "memory request prune failed");
                break;
            }
            Err(_) => break,
        }
    }
    if seen + remote > 0 {
        tracing::info!(seen, remote, "pruned memory request records");
    }
}

fn backoff_secs(attempts_after_failure: u64) -> u64 {
    let shift = u32::try_from(attempts_after_failure.min(5)).unwrap_or(5);
    (1u64 << shift).min(MAX_RETRY_BACKOFF_SECS)
}

async fn run_outbox(app: App, tls: Arc<ClientConfig>) {
    let mut shutdown = app.shutdown.subscribe();
    loop {
        if *shutdown.borrow() {
            return;
        }
        deliver_due(&app, &tls).await;
        tokio::select! {
            () = until_shutdown(shutdown.clone()) => return,
            () = app.federation_wake.notified() => {}
            () = tokio::time::sleep(POLL_INTERVAL) => {}
        }
        if *shutdown.borrow_and_update() {
            return;
        }
    }
}

async fn deliver_due(app: &App, tls: &Arc<ClientConfig>) {
    let now = app.clock.now();
    let due = {
        let core = app.core();
        let egress =
            !core.runtime.restored && core.runtime.running.config().federation_egress_enabled();
        if !egress {
            return;
        }
        match core.store.due_federation_outbox(now, 32) {
            Ok(list) => list,
            Err(err) => {
                tracing::warn!(error = %err, "failed to read federation outbox");
                return;
            }
        }
    };

    for (entry, relay_url) in due {
        let wrap: SignedEvent = match serde_json::from_str(&entry.wrap_json) {
            Ok(ev) => ev,
            Err(err) => {
                tracing::warn!(rumor_id = %entry.rumor_id, error = %err, "invalid stored wrap_json");
                continue;
            }
        };
        let attempt_now = app.clock.now();
        match stratum_federation::publish_event(&relay_url, Arc::clone(tls), &wrap, PUBLISH_TIMEOUT)
            .await
        {
            Ok(outcome) if outcome.accepted => {
                tracing::info!(
                    peer = %entry.peer,
                    rumor_id = %entry.rumor_id,
                    relay = %relay_url,
                    protocol = %outcome.handshake.protocol,
                    kx_group = %outcome.handshake.kx_group,
                    "federation message delivered (NIP-20 OK)"
                );
                let mut core = app.core();
                if let Err(err) = core
                    .store
                    .mark_federation_published(&entry.rumor_id, attempt_now)
                {
                    tracing::warn!(rumor_id = %entry.rumor_id, error = %err, "failed to mark outbox published");
                }
            }
            Ok(outcome) => {
                let delay = backoff_secs(entry.attempts.saturating_add(1));
                let next_retry = UnixTime::from_secs(attempt_now.as_secs().saturating_add(delay));
                let reason = format!("relay rejected event: {}", outcome.message);
                tracing::warn!(peer = %entry.peer, rumor_id = %entry.rumor_id, %reason, "federation publish rejected");
                let mut core = app.core();
                note_store_error(
                    "record_federation_retry",
                    core.store.record_federation_retry(
                        &entry.rumor_id,
                        &reason,
                        next_retry,
                        attempt_now,
                    ),
                );
            }
            Err(err) => {
                let delay = backoff_secs(entry.attempts.saturating_add(1));
                let next_retry = UnixTime::from_secs(attempt_now.as_secs().saturating_add(delay));
                let reason = err.to_string();
                tracing::warn!(
                    peer = %entry.peer,
                    rumor_id = %entry.rumor_id,
                    relay = %relay_url,
                    %reason,
                    retry_in_secs = delay,
                    "federation publish failed; will retry"
                );
                let mut core = app.core();
                note_store_error(
                    "record_federation_retry",
                    core.store.record_federation_retry(
                        &entry.rumor_id,
                        &reason,
                        next_retry,
                        attempt_now,
                    ),
                );
            }
        }
    }
}

/// The relays worth listening on: those of peers that are trusted and
/// allowed to send to this node. A withdrawn peer's or an outbound-only
/// peer's messages are refused anyway, so its relay is not subscribed.
fn subscribed_relays(peers: &[stratum_store::FederationPeer]) -> HashSet<String> {
    peers
        .iter()
        .filter(|peer| peer.state == PeerState::Trusted && peer.directions.allows_inbound())
        .map(|peer| peer.relay_url.clone())
        .collect()
}

async fn run_subscriptions(app: App, tls: Arc<ClientConfig>, in_tx: mpsc::Sender<SignedEvent>) {
    let mut shutdown = app.shutdown.subscribe();
    let node_hex = app.node_did.to_hex();
    let mut active: HashMap<String, (watch::Sender<bool>, JoinHandle<()>)> = HashMap::new();

    loop {
        if *shutdown.borrow() {
            break;
        }
        let desired: HashSet<String> = {
            let core = app.core();
            subscribed_relays(&core.store.federation_peers().unwrap_or_default())
        };

        // Stop subscribers for relays no longer configured.
        let removed: Vec<String> = active
            .keys()
            .filter(|url| !desired.contains(*url))
            .cloned()
            .collect();
        for url in removed {
            if let Some((stop_tx, handle)) = active.remove(&url) {
                let _ = stop_tx.send(true);
                handle.abort();
            }
        }

        // Start subscribers for newly seen relays.
        for url in desired {
            if active.contains_key(&url) {
                continue;
            }
            let (stop_tx, stop_rx) = watch::channel(false);
            let sub_url = url.clone();
            let sub_tls = Arc::clone(&tls);
            let sub_hex = node_hex.clone();
            let sub_tx = in_tx.clone();
            let handle = tokio::spawn(async move {
                loop {
                    if *stop_rx.borrow() {
                        return;
                    }
                    match stratum_federation::subscribe_wraps(
                        &sub_url,
                        Arc::clone(&sub_tls),
                        &sub_hex,
                        &sub_tx,
                        stop_rx.clone(),
                    )
                    .await
                    {
                        Ok(_) => {
                            if *stop_rx.borrow() {
                                return;
                            }
                            tracing::info!(relay = %sub_url, "federation subscription ended; reconnecting");
                        }
                        Err(err) => {
                            tracing::warn!(relay = %sub_url, error = %err, "federation subscription error; reconnecting");
                        }
                    }
                    let mut wait_stop = stop_rx.clone();
                    tokio::select! {
                        () = until_shutdown(wait_stop.clone()) => return,
                        () = tokio::time::sleep(RECONNECT_DELAY) => {}
                    }
                    if *wait_stop.borrow_and_update() {
                        return;
                    }
                }
            });
            active.insert(url, (stop_tx, handle));
        }

        tokio::select! {
            () = until_shutdown(shutdown.clone()) => break,
            () = app.federation_wake.notified() => {}
            () = tokio::time::sleep(POLL_INTERVAL) => {}
        }
        if *shutdown.borrow_and_update() {
            break;
        }
    }

    for (_, (stop_tx, handle)) in active {
        let _ = stop_tx.send(true);
        let _ = handle.await;
    }
}

async fn run_inbox_processor(app: App, mut in_rx: mpsc::Receiver<SignedEvent>) {
    let shutdown = app.shutdown.subscribe();
    loop {
        let wrap = tokio::select! {
            () = until_shutdown(shutdown.clone()) => return,
            maybe = in_rx.recv() => match maybe {
                Some(ev) => ev,
                None => return,
            }
        };
        // A memory request is answered in its own task, so a slow read
        // never holds up the inbox.
        if let Some(work) = receive(&app, wrap).await {
            let task_app = app.clone();
            tokio::spawn(async move {
                work.run(&task_app).await;
            });
        }
    }
}

/// Takes one inbound wrap as the relay subscription delivers it: refuses
/// it past the replay window, unwraps it in the signer, commits it to the
/// inbox and, for a memory request (Step 4e) that passes the node's own
/// checks, returns the work of answering it.
pub(crate) async fn receive(app: &App, wrap: SignedEvent) -> Option<RequestWork> {
    if outside_replay_window(wrap.created_at(), app.clock.now()) {
        // Warn, not debug: a wrap dated ahead is a sender whose clock is
        // wrong, which its operator should be able to see.
        tracing::warn!(
            created_at = wrap.created_at().as_secs(),
            now = app.clock.now().as_secs(),
            "ignored inbound federation wrap outside the replay window (too old, or dated ahead)"
        );
        return None;
    }
    let app_clone = app.clone();
    let unwrap_res =
        tokio::task::spawn_blocking(move || app_clone.signer.unwrap_federation(&wrap)).await;
    let unwrapped = match unwrap_res {
        Ok(Ok(resp)) => resp,
        Ok(Err(err)) => {
            tracing::warn!(error = %err, "rejected unverifiable inbound federation gift wrap");
            return None;
        }
        Err(_) => return None,
    };
    accept(app, unwrapped)
}

/// Commits one verified rumor and dispatches on its kind: a memory
/// request is returned as work, a memory answer is matched to the pending
/// request it names. The content
/// acted on is the rumor's own: the inbox row of a memory kind holds none.
fn accept(app: &App, unwrapped: FederationUnwrapResponse) -> Option<RequestWork> {
    let rumor = unwrapped.rumor;
    let recipient_member = rumor.tags.iter().find_map(|tag| {
        if tag.first().map(String::as_str) == Some("recipient_member") {
            tag.get(1).and_then(|v| v.parse::<DidNostr>().ok())
        } else {
            None
        }
    });
    let now = app.clock.now();
    let msg = NewInboxMessage {
        sender: unwrapped.sender,
        recipient: app.node_did,
        rumor_id: rumor.id.clone(),
        kind: rumor.kind,
        content: rumor.content,
        recipient_member,
        created_at: UnixTime::from_secs(rumor.created_at),
    };
    let committed = app.core().store.commit_federation_inbox(&msg, now);
    match committed {
        Ok(InboxCommit::Committed(entry)) => {
            tracing::info!(
                sender = %entry.sender,
                rumor_id = %entry.rumor_id,
                kind = entry.kind,
                "committed inbound federation message"
            );
            if msg.kind == MEMORY_REQUEST_KIND {
                return answer::admit(app, msg.sender, &msg.rumor_id, msg.content, now);
            }
            if msg.kind == MEMORY_ANSWER_KIND {
                remote::accept_answer(app, msg.sender, &rumor.tags, &msg.content, now);
            }
        }
        Ok(InboxCommit::Duplicate) => {
            tracing::debug!(
                sender = %msg.sender,
                rumor_id = %msg.rumor_id,
                "deduplicated inbound federation message"
            );
        }
        Ok(InboxCommit::Rejected { reason }) => {
            tracing::debug!(
                sender = %msg.sender,
                rumor_id = %msg.rumor_id,
                %reason,
                "rejected inbound federation message"
            );
            count_rejection(app, msg.sender, &reason, now);
        }
        Err(err) => {
            tracing::warn!(
                sender = %msg.sender,
                rumor_id = %msg.rumor_id,
                error = %err,
                "failed to commit inbound federation message"
            );
        }
        _ => {}
    }
    None
}

/// The reasons the store rejects an inbound message for, as `'static`
/// strings for the tally.
fn rejection_reason(reason: &str) -> &'static str {
    match reason {
        "unknown_peer" => "unknown_peer",
        "peer_withdrawn" => "peer_withdrawn",
        "direction_not_allowed" => "direction_not_allowed",
        "kind_not_allowed" => "kind_not_allowed",
        _ => "other",
    }
}

/// Counts a rejected inbound message against its sender and writes the
/// sender's record when one is due: at most one `federation.message_rejected`
/// record per sender a minute, however many wraps it sends.
fn count_rejection(app: &App, sender: DidNostr, reason: &str, now: UnixTime) {
    let due = app
        .federation_rejections
        .count(sender, rejection_reason(reason), now);
    if let Some(due) = due {
        write_rejections(app, &due, now);
    }
}

fn write_rejections(app: &App, due: &DueSender, now: UnixTime) {
    let written =
        app.core()
            .store
            .record_federation_rejections(due.sender, due.since, &due.counts, now);
    if let Err(err) = written {
        tracing::warn!(error = %err, "federation rejections not audited");
    }
}

/// Writes the rejection records that are due at the node's clock, so the
/// counts of a sender that stopped are written too. Run by the memory prune
/// each minute.
pub(crate) fn flush_rejections(app: &App) {
    let now = app.clock.now();
    for due in app.federation_rejections.due(now) {
        write_rejections(app, &due, now);
    }
}

#[cfg(test)]
mod retention_tests {
    use stratum_node_core::UnixTime;

    use super::{outside_replay_window, FUTURE_SKEW_SECS, REPLAY_WINDOW_SECS, RETENTION_SECS};

    // The window must stay inside the retention, checked at compile time.
    const _: () = assert!(REPLAY_WINDOW_SECS < RETENTION_SECS);
    // A wrap dated ahead by the skew still expires before its row is pruned.
    const _: () = assert!(FUTURE_SKEW_SECS < RETENTION_SECS - REPLAY_WINDOW_SECS);
    // An executed request is remembered well past its freshness window.
    const _: () = assert!(super::MEMORY_SEEN_SECS > 60);

    #[test]
    fn wraps_are_refused_only_past_the_window() {
        let now = UnixTime::from_secs(10_000_000);
        let edge = UnixTime::from_secs(10_000_000 - REPLAY_WINDOW_SECS);
        assert!(!outside_replay_window(edge, now), "at the edge is accepted");
        assert!(outside_replay_window(
            UnixTime::from_secs(edge.as_secs() - 1),
            now
        ));
        assert!(
            !outside_replay_window(UnixTime::from_secs(10_000_100), now),
            "a wrap from slightly ahead of our clock is accepted"
        );
    }

    /// Finding 15: a wrap dated ahead by more than the skew could outlive
    /// its inbox row and be taken as new; it is refused.
    #[test]
    fn wraps_dated_beyond_the_skew_ahead_are_refused() {
        let now = UnixTime::from_secs(10_000_000);
        let edge = UnixTime::from_secs(10_000_000 + FUTURE_SKEW_SECS);
        assert!(!outside_replay_window(edge, now), "at the skew is accepted");
        assert!(outside_replay_window(
            UnixTime::from_secs(edge.as_secs() + 1),
            now
        ));
        assert!(outside_replay_window(
            UnixTime::from_secs(10_000_000 + 2 * 24 * 60 * 60),
            now
        ));
    }
}

#[cfg(test)]
mod subscription_tests {
    use std::collections::HashSet;

    use stratum_node_core::{FederationDirection, NostrSecretKey, PeerState, UnixTime};
    use stratum_store::FederationPeer;

    use super::subscribed_relays;

    fn peer(
        byte: u8,
        relay: &str,
        directions: FederationDirection,
        state: PeerState,
    ) -> FederationPeer {
        FederationPeer {
            peer: NostrSecretKey::from_hex(&format!("{byte:02x}").repeat(32))
                .expect("key")
                .public(),
            relay_url: relay.to_owned(),
            directions,
            allowed_kinds: vec![1],
            state,
            updated_at: UnixTime::from_secs(0),
        }
    }

    /// Finding 16: only a trusted peer that may send to this node keeps its
    /// relay subscribed; a relay it shares with such a peer stays.
    #[test]
    fn only_trusted_peers_that_may_send_are_subscribed() {
        let peers = [
            peer(
                1,
                "wss://a.example",
                FederationDirection::Both,
                PeerState::Trusted,
            ),
            peer(
                2,
                "wss://b.example",
                FederationDirection::Inbound,
                PeerState::Trusted,
            ),
            peer(
                3,
                "wss://c.example",
                FederationDirection::Outbound,
                PeerState::Trusted,
            ),
            peer(
                4,
                "wss://d.example",
                FederationDirection::Both,
                PeerState::Withdrawn,
            ),
            peer(
                5,
                "wss://a.example",
                FederationDirection::Outbound,
                PeerState::Trusted,
            ),
            peer(
                6,
                "wss://e.example",
                FederationDirection::Inbound,
                PeerState::Withdrawn,
            ),
            peer(
                7,
                "wss://e.example",
                FederationDirection::Both,
                PeerState::Trusted,
            ),
        ];
        assert_eq!(
            subscribed_relays(&peers),
            HashSet::from([
                "wss://a.example".to_owned(),
                "wss://b.example".to_owned(),
                "wss://e.example".to_owned(),
            ])
        );
        assert!(subscribed_relays(&peers[2..4]).is_empty());
    }
}
