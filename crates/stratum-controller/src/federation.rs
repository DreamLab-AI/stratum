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
//! - Delivery receipts (D07): each pass of the outbox worker first queues
//!   the receipts due for messages this node committed
//!   ([`queue_due_receipts`]), and a receipt that arrives moves the message
//!   it names to `committed` ([`accept_receipt`]).
//! - The signer (issue #90). The subscriptions start once the signer has
//!   answered, waiting at most [`SIGNER_WAIT`]. An unwrap that fails because
//!   the signer is unavailable (its socket cannot be reached, or it answers
//!   503 `busy` or 408) is not a rejection: the wrap is held and the unwrap
//!   retried while the signer is down, so it is committed once, as if it
//!   had arrived then. Only the signer's own answer about the wrap rejects
//!   it. The hold is bounded for a wrap the signer fails on while it
//!   answers everything else ([`unwrap_holding`]): after the second failed
//!   try each further failure is followed by a probe that does not involve
//!   the wrap (`GET /v1/keys`), and two answered probes with the wrap still
//!   failing drop it. So one wrap delays the ones behind it by at most
//!   [`UNWRAP_TRIES_WHILE_ANSWERING`] unwraps and
//!   [`UNWRAP_TRIES_WHILE_ANSWERING`] − 1 probes, each within the signer
//!   client's 10 s timeout, plus 0.3 s of pauses, while the signer is
//!   otherwise answering. While a wrap is held the inbox processor takes
//!   no other, so the subscription stops reading once its channel is full;
//!   a relay that then drops the connection replays its history on the
//!   reconnect, and the stored rows deduplicate it.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use rustls::ClientConfig;
use stratum_node_core::{
    is_receipted_kind, DidNostr, PeerState, SignedEvent, UnixTime, FEDERATION_RECEIPT_CONTENT,
    FEDERATION_RECEIPT_KIND, MEMORY_ANSWER_KIND, MEMORY_REQUEST_KIND,
};
use stratum_signer::client::ClientError;
use stratum_signer::wire::{codes, FederationUnwrapResponse, FederationWrapRequest};
use stratum_store::{
    DueReceipt, InboxCommit, NamedRecipient, NewInboxMessage, NewOutboxMessage, ReceiptCommit,
};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::memory::answer::{self, RequestWork};
use crate::memory::remote;
use crate::memory::tally::DueSender;
use crate::server::{note_store_error, until_shutdown, App};
use crate::signer_client::SignerBridgeError;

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
/// How long the subscriptions wait at start for the signer to answer
/// before they start anyway: 60 s. A wrap that arrives while it is still
/// unavailable is held, not rejected, so the bound only limits how long
/// the node stays off the relay.
pub(crate) const SIGNER_WAIT: Duration = Duration::from_secs(60);
/// How often that wait checks the signer.
const SIGNER_WAIT_TICK: Duration = Duration::from_millis(250);
/// The first pause before an unwrap the unavailable signer could not make
/// is tried again; it doubles up to [`UNWRAP_RETRY_MAX`].
const UNWRAP_RETRY_FIRST: Duration = Duration::from_millis(100);
/// The longest pause between two tries of one held unwrap.
const UNWRAP_RETRY_MAX: Duration = Duration::from_secs(2);
/// How many tries of one wrap fail before the signer is probed: from the
/// second failed try on, each failure is followed by a probe.
const UNWRAP_PROBE_AFTER: u32 = 2;
/// How many answered probes, each after a further failure of the same wrap,
/// show the wrap and not the signer is the cause. Two, so a signer that
/// flaps once does not cost a good wrap.
const UNWRAP_ANSWERED_PROBES: u32 = 2;
/// How many tries one wrap gets while the signer answers its probes: the
/// bound on how long one wrap holds the ones behind it.
pub(crate) const UNWRAP_TRIES_WHILE_ANSWERING: u32 =
    UNWRAP_PROBE_AFTER + UNWRAP_ANSWERED_PROBES - 1;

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
    let sub_task = tokio::spawn(async move {
        let probe = sub_app.clone();
        let waited = wait_until(
            move || {
                let probe = probe.clone();
                probe_off_thread(move || probe.signer.probe_answered())
            },
            SIGNER_WAIT,
            SIGNER_WAIT_TICK,
            sub_app.shutdown.subscribe(),
        )
        .await;
        if waited == Waited::ShuttingDown {
            return;
        }
        run_subscriptions(sub_app, tls, in_tx).await;
    });
    let prune_task = tokio::spawn(run_prune(app.clone()));

    let _ = tokio::join!(outbox_task, inbox_task, sub_task, prune_task);
}

/// How often the running total of dropped duplicates is logged at info level
/// after the first drop (issue #118, item 2).
const DUPLICATE_LOG_INTERVAL: Duration = Duration::from_secs(600);

/// Counts inbound federation messages dropped as duplicates (by the inbox
/// deduplication or by the held-after-restore drop) and decides when to say
/// so. Pure, with the clock passed in, so the rate limit can be tested.
#[derive(Debug)]
struct DuplicateTally {
    total: u64,
    last_logged: Option<std::time::Instant>,
}

impl DuplicateTally {
    const fn new() -> Self {
        Self {
            total: 0,
            last_logged: None,
        }
    }

    /// Records one drop at `now`. Returns the running total when a line
    /// should be logged: on the first drop, then at most once per `every`.
    fn record(&mut self, now: std::time::Instant, every: Duration) -> Option<u64> {
        self.total += 1;
        let due = self
            .last_logged
            .is_none_or(|last| now.saturating_duration_since(last) >= every);
        if due {
            self.last_logged = Some(now);
            Some(self.total)
        } else {
            None
        }
    }
}

static DUPLICATE_TALLY: std::sync::Mutex<DuplicateTally> =
    std::sync::Mutex::new(DuplicateTally::new());

/// Makes dropped duplicates visible at the default log level without
/// flooding: an info line on the first drop, then an aggregate at most once
/// per [`DUPLICATE_LOG_INTERVAL`]. The count is process-local.
fn note_dropped_duplicate() {
    let logged = DUPLICATE_TALLY.lock().map_or(None, |mut tally| {
        tally.record(std::time::Instant::now(), DUPLICATE_LOG_INTERVAL)
    });
    if let Some(dropped) = logged {
        tracing::info!(
            dropped,
            "inbound federation messages dropped as duplicates since start (a replay the node \
             already took, or a wrap that arrived while the node was held after a restore)"
        );
    }
}

/// How a wait for the signer ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Waited {
    /// The signer answered.
    Ready,
    /// The bound passed first.
    TimedOut,
    /// The node began shutting down first.
    ShuttingDown,
}

/// Runs a blocking signer probe on the blocking pool so it never parks an
/// async worker (issue #104). A probe that panics or is cancelled counts as
/// "not answered".
pub(crate) async fn probe_off_thread(probe: impl FnOnce() -> bool + Send + 'static) -> bool {
    tokio::task::spawn_blocking(probe).await.unwrap_or(false)
}

/// Waits until `ready` holds, checking every `tick`, for at most `limit`
/// (issue #90). Logs when it has to wait and how the wait ended. `ready`
/// is awaited, and shutdown pre-empts a check in progress, so a probe that
/// hangs cannot hold the node up (issue #104).
pub(crate) async fn wait_until<F, Fut>(
    ready: F,
    limit: Duration,
    tick: Duration,
    shutdown: watch::Receiver<bool>,
) -> Waited
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let first = tokio::select! {
        () = until_shutdown(shutdown.clone()) => return Waited::ShuttingDown,
        answered = ready() => answered,
    };
    if first {
        return Waited::Ready;
    }
    tracing::info!(
        limit_secs = limit.as_secs(),
        "federation subscriptions wait for the signer to answer before they start"
    );
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        if *shutdown.borrow() {
            return Waited::ShuttingDown;
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            tracing::warn!(
                limit_secs = limit.as_secs(),
                "the signer has not answered; starting federation subscriptions anyway (a wrap \
                 that cannot be unwrapped while it is unavailable is held until it answers)"
            );
            return Waited::TimedOut;
        }
        tokio::select! {
            () = until_shutdown(shutdown.clone()) => return Waited::ShuttingDown,
            () = tokio::time::sleep(tick.min(deadline - now)) => {}
        }
        let answered = tokio::select! {
            () = until_shutdown(shutdown.clone()) => return Waited::ShuttingDown,
            answered = ready() => answered,
        };
        if answered {
            tracing::info!("the signer answered; starting federation subscriptions");
            return Waited::Ready;
        }
    }
}

/// Whether an unwrap failed because the signer is unavailable, so the wrap
/// must be held and the unwrap tried again, rather than because of the
/// wrap (issue #90). Unavailable: the socket could not be reached or the
/// exchange failed, 503 `busy` (the socket is at its connection limit) and
/// 408 `request_timeout` (the request did not reach it in time). Every
/// other failure is the signer's answer about this wrap or one it would
/// give again (400 `bad_request` for a wrap that does not verify, 413 for
/// one too large, a malformed answer), and rejects the wrap.
pub(crate) fn signer_unavailable(err: &SignerBridgeError) -> bool {
    match err {
        SignerBridgeError::Client(ClientError::Io(_)) => true,
        SignerBridgeError::Client(ClientError::Refused { status, code, .. }) => {
            (*status == 503 && code == codes::BUSY)
                || (*status == 408 && code == codes::REQUEST_TIMEOUT)
        }
        _ => false,
    }
}

/// How a held unwrap ended ([`unwrap_holding`]).
#[derive(Debug)]
pub(crate) enum Held<T> {
    /// The signer unwrapped it.
    Unwrapped(T),
    /// The signer refused it, or failed in a way it would again.
    Rejected(SignerBridgeError),
    /// The signer answers its probes but keeps failing on this wrap as if
    /// unavailable: the wrap is the cause, and it is dropped.
    NotForThisWrap(SignerBridgeError),
    /// It fell outside the replay window while held.
    OutsideWindow,
    /// The node was held after a restore while the wrap waited for the
    /// signer: it is dropped without another try.
    NotAllowed,
    /// The node began shutting down while it was held.
    ShuttingDown,
    /// The blocking task that called the signer was lost.
    Lost,
}

/// Unwraps one inbound wrap, holding it while the signer is unavailable
/// (issue #90).
///
/// `unwrap` makes one try (`None` if the task making it was lost); `probe`
/// asks the signer something that does not involve the wrap and says
/// whether it answered; `in_window` says whether the wrap is still inside
/// the replay window and `allowed` whether the node may still take it
/// (it is not held after a restore), both checked before each try, so no
/// try is made once either fails.
///
/// The invariant: while the signer is down (its probes fail) the wrap is
/// held, with no limit but the replay window and shutdown, and never
/// dropped; while the signer answers its probes, the wrap gets at most
/// [`UNWRAP_TRIES_WHILE_ANSWERING`] tries before it is dropped as
/// [`Held::NotForThisWrap`]. A failed probe resets the count, so only
/// answered probes in a row, each after a further failure of this wrap,
/// drop it.
pub(crate) async fn unwrap_holding<T, U, UF, P, PF>(
    wrap: &str,
    mut unwrap: U,
    mut probe: P,
    in_window: impl Fn() -> bool,
    allowed: impl Fn() -> bool,
    shutdown: watch::Receiver<bool>,
) -> Held<T>
where
    U: FnMut() -> UF,
    UF: std::future::Future<Output = Option<Result<T, SignerBridgeError>>>,
    P: FnMut() -> PF,
    PF: std::future::Future<Output = bool>,
{
    let mut pause = UNWRAP_RETRY_FIRST;
    let mut failures = 0u32;
    let mut answered = 0u32;
    loop {
        if !allowed() {
            return Held::NotAllowed;
        }
        if !in_window() {
            return Held::OutsideWindow;
        }
        let err = match unwrap().await {
            None => return Held::Lost,
            Some(Ok(unwrapped)) => {
                if failures > 0 {
                    tracing::info!(
                        wrap,
                        "the signer answered; unwrapped the held inbound federation gift wrap"
                    );
                }
                return Held::Unwrapped(unwrapped);
            }
            Some(Err(err)) if signer_unavailable(&err) => err,
            Some(Err(err)) => return Held::Rejected(err),
        };
        failures = failures.saturating_add(1);
        if failures == 1 {
            tracing::warn!(
                wrap,
                error = %err,
                "signer unavailable; holding inbound federation gift wrap until it answers"
            );
        }
        if failures >= UNWRAP_PROBE_AFTER {
            if probe().await {
                answered += 1;
                if answered >= UNWRAP_ANSWERED_PROBES {
                    return Held::NotForThisWrap(err);
                }
            } else {
                answered = 0;
            }
        }
        tokio::select! {
            () = until_shutdown(shutdown.clone()) => return Held::ShuttingDown,
            () = tokio::time::sleep(pause) => {}
        }
        pause = (pause * 2).min(UNWRAP_RETRY_MAX);
    }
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
        queue_due_receipts(&app).await;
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

/// Most receipts queued in one pass of the outbox worker, as many as the
/// messages it sends in one.
const RECEIPT_BATCH: usize = 32;

/// Queues the delivery receipts that are due (D07), each wrapped by the
/// signer without the core lock. While egress is off or the node is held
/// after a restore none is made. A failure ends the pass and leaves the rest
/// due, so the next pass tries again.
pub(crate) async fn queue_due_receipts(app: &App) {
    let due = {
        let core = app.core();
        if !core.runtime.federation_allowed() {
            return;
        }
        match core.store.due_federation_receipts(RECEIPT_BATCH) {
            Ok(due) => due,
            Err(err) => {
                tracing::warn!(error = %err, "failed to read the federation receipts due");
                return;
            }
        }
    };
    for receipt in due {
        let worker = app.clone();
        let queued = tokio::task::spawn_blocking(move || queue_receipt(&worker, &receipt)).await;
        if !matches!(queued, Ok(true)) {
            return;
        }
    }
}

/// The receipt for `due`: the two tags and a fixed word, and nothing of the
/// message.
fn receipt_rumor(due: &DueReceipt, now: UnixTime) -> FederationWrapRequest {
    FederationWrapRequest {
        peer: due.sender,
        kind: FEDERATION_RECEIPT_KIND,
        tags: vec![
            vec!["p".to_owned(), due.sender.to_hex()],
            vec!["e".to_owned(), due.rumor_id.clone()],
        ],
        content: FEDERATION_RECEIPT_CONTENT.to_owned(),
        created_at: now,
    }
}

/// Wraps and queues one receipt; `false` when it could not be.
fn queue_receipt(app: &App, due: &DueReceipt) -> bool {
    let now = app.clock.now();
    let wrapped = match app.signer.wrap_federation(&receipt_rumor(due, now)) {
        Ok(wrapped) => wrapped,
        Err(err) => {
            tracing::warn!(error = %err, "federation receipt: signer wrap failed; will retry");
            return false;
        }
    };
    let Ok(wrap_json) = serde_json::to_string(&wrapped.wrap) else {
        return false;
    };
    let msg = NewOutboxMessage {
        rumor_id: wrapped.rumor_id,
        peer: due.sender,
        kind: FEDERATION_RECEIPT_KIND,
        wrap_json,
    };
    let mut core = app.core();
    // Egress may have gone off while the signer worked.
    if !core.runtime.federation_allowed() {
        return false;
    }
    match core.store.queue_federation_receipt(due, &msg, now) {
        Ok(_) => true,
        Err(err) => {
            tracing::warn!(peer = %due.sender, error = %err, "federation receipt not queued");
            false
        }
    }
}

/// Whether a message of a batch already read may still be sent. Since the
/// read, egress may have gone off, or the peer may have been withdrawn and
/// its queued messages cancelled.
fn may_still_send(app: &App, rumor_id: &str) -> bool {
    let core = app.core();
    core.runtime.federation_allowed()
        && core
            .store
            .federation_message_is_sendable(rumor_id)
            .unwrap_or_else(|err| {
                tracing::warn!(error = %err, "failed to read federation outbox");
                false
            })
}

async fn deliver_due(app: &App, tls: &Arc<ClientConfig>) {
    let now = app.clock.now();
    let due = {
        let core = app.core();
        let egress = core.runtime.federation_allowed();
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
        if !may_still_send(app, &entry.rumor_id) {
            continue;
        }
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
        // A relay subscription is an outbound connection: none is open
        // while the node is held after a restore or federation egress is
        // off, and the ones that were open are stopped below.
        let desired: HashSet<String> = {
            let core = app.core();
            if core.runtime.federation_allowed() {
                subscribed_relays(&core.store.federation_peers().unwrap_or_default())
            } else {
                HashSet::new()
            }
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
/// inbox (a delivery receipt goes to the outbox row it names instead) and,
/// for a memory request (Step 4e) that passes the node's own
/// checks, returns the work of answering it.
///
/// While the signer is unavailable ([`signer_unavailable`]) the wrap is
/// held and the unwrap tried again ([`unwrap_holding`]), until the signer
/// answers, the wrap leaves the replay window or the node shuts down; a
/// wrap abandoned at shutdown was never committed, so the relay's next
/// replay brings it back (issue #90). A wrap the signer fails on while it
/// answers its probes is dropped after a bounded number of tries.
pub(crate) async fn receive(app: &App, wrap: SignedEvent) -> Option<RequestWork> {
    let id = wrap.id().to_string();
    let allowed = || !app.core().runtime.restored;
    // While the node is held after a restore, a wrap that reaches it by any
    // path is dropped here: the signer is not asked to unwrap it and no
    // inbox, deduplication or audit row is written. The relay replays it
    // after the release. (With federation egress off but the node not
    // held, a wrap that arrives is still taken: egress gates what the node
    // sends and which relays it dials, not what it has been handed.)
    if !allowed() {
        tracing::debug!(wrap = %id, "dropped inbound federation wrap: the node is held after a restore");
        note_dropped_duplicate();
        return None;
    }
    let held = unwrap_holding(
        &id,
        || {
            let app = app.clone();
            let attempt = wrap.clone();
            async move {
                tokio::task::spawn_blocking(move || app.signer.unwrap_federation(&attempt))
                    .await
                    .ok()
            }
        },
        || {
            let app = app.clone();
            async move {
                tokio::task::spawn_blocking(move || app.signer.list_keys().is_ok())
                    .await
                    .unwrap_or(false)
            }
        },
        || !outside_replay_window(wrap.created_at(), app.clock.now()),
        allowed,
        app.shutdown.subscribe(),
    )
    .await;
    match held {
        Held::Unwrapped(resp) => accept(app, resp),
        Held::Rejected(err) => {
            tracing::warn!(error = %err, "rejected unverifiable inbound federation gift wrap");
            None
        }
        Held::NotForThisWrap(err) => {
            tracing::warn!(
                wrap = %id,
                error = %err,
                tries = UNWRAP_TRIES_WHILE_ANSWERING,
                "the signer answers but not for this wrap; dropped inbound federation gift wrap"
            );
            None
        }
        Held::OutsideWindow => {
            // Warn, not debug: a wrap dated ahead is a sender whose clock is
            // wrong, which its operator should be able to see.
            tracing::warn!(
                created_at = wrap.created_at().as_secs(),
                now = app.clock.now().as_secs(),
                "ignored inbound federation wrap outside the replay window (too old, or dated ahead)"
            );
            None
        }
        Held::NotAllowed | Held::ShuttingDown | Held::Lost => None,
    }
}

/// Commits one verified rumor and dispatches on its kind: a memory
/// request is returned as work, a memory answer is matched to the pending
/// request it names. The content
/// acted on is the rumor's own: the inbox row of a memory kind holds none.
fn accept(app: &App, unwrapped: FederationUnwrapResponse) -> Option<RequestWork> {
    let rumor = unwrapped.rumor;
    let now = app.clock.now();
    if rumor.kind == FEDERATION_RECEIPT_KIND {
        accept_receipt(app, unwrapped.sender, &rumor.tags, now);
        return None;
    }
    let recipient_member = named_recipient(&rumor.tags);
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
            if is_receipted_kind(msg.kind) {
                // A receipt may be due: the worker looks now.
                app.federation_wake.notify_waiters();
            }
            if msg.kind == MEMORY_REQUEST_KIND {
                return answer::admit(app, msg.sender, &msg.rumor_id, msg.content, now);
            }
            if msg.kind == MEMORY_ANSWER_KIND {
                remote::accept_answer(app, msg.sender, &rumor.tags, &msg.content, now);
            }
        }
        Ok(InboxCommit::Duplicate) => {
            note_dropped_duplicate();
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

/// Acts on a verified delivery receipt from `sender` (D07). Only the store's
/// own answer changes anything; a receipt that matches no waiting message
/// is dropped, as a relay replays what it holds on every reconnect.
fn accept_receipt(app: &App, sender: DidNostr, tags: &[Vec<String>], now: UnixTime) {
    let taken = app
        .core()
        .store
        .accept_federation_receipt(sender, receipted_message(tags), now);
    match taken {
        Ok(ReceiptCommit::Committed(entry)) => {
            tracing::info!(
                peer = %sender,
                rumor_id = %entry.rumor_id,
                "federation message committed by the peer"
            );
        }
        Ok(ReceiptCommit::Rejected { reason }) => {
            tracing::debug!(%sender, reason, "rejected federation receipt");
            count_rejection(app, sender, reason, now);
        }
        Ok(_) => tracing::debug!(%sender, "federation receipt for no waiting message"),
        Err(err) => {
            tracing::warn!(%sender, error = %err, "failed to record a federation receipt");
        }
    }
}

/// The message a receipt names: the value of its one `e` tag, which must be
/// a rumor ID (64 lower-case hex digits). `None` for no tag, several, or
/// one that is not exactly a name and an ID.
fn receipted_message(tags: &[Vec<String>]) -> Option<&str> {
    let mut named = tags
        .iter()
        .filter(|tag| tag.first().is_some_and(|name| name == "e"));
    let (Some(tag), None) = (named.next(), named.next()) else {
        return None;
    };
    match tag.as_slice() {
        [_, id] if id.len() == 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) => {
            Some(id)
        }
        _ => None,
    }
}

/// The member a rumor's `recipient_member` tag names. The tag must be exactly
/// the name and one DID. One that is not (no value, extra values, a value
/// that does not parse), a repeated one, or one whose name is a near miss
/// names nobody the node can check: the store refuses it, where reading it as
/// absent would take the message as the node's own.
fn named_recipient(tags: &[Vec<String>]) -> Option<NamedRecipient> {
    let mut named = tags
        .iter()
        .filter(|tag| tag.first().is_some_and(|name| means_recipient(name)));
    let first = named.next()?;
    if named.next().is_some() {
        return Some(NamedRecipient::Unreadable);
    }
    Some(match first.as_slice() {
        [name, member] if name == RECIPIENT_TAG => member
            .parse()
            .map_or(NamedRecipient::Unreadable, NamedRecipient::Member),
        _ => NamedRecipient::Unreadable,
    })
}

/// The rumor tag that names the member a message is for.
const RECIPIENT_TAG: &str = "recipient_member";

/// Whether a tag name is [`RECIPIENT_TAG`] or looks like a misspelling of
/// it: with case and everything but ASCII letters and digits ignored, it
/// starts as the tag does or ends as it does.
fn means_recipient(name: &str) -> bool {
    let letters: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    letters.starts_with("recip") || letters.ends_with("member")
}

/// The reasons the store rejects an inbound message for, as `'static`
/// strings for the tally.
fn rejection_reason(reason: &str) -> &'static str {
    match reason {
        "unknown_peer" => "unknown_peer",
        "peer_withdrawn" => "peer_withdrawn",
        "direction_not_allowed" => "direction_not_allowed",
        "kind_not_allowed" => "kind_not_allowed",
        "recipient_not_member" => "recipient_not_member",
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
mod receipt_tests {
    use super::receipted_message;

    #[test]
    fn a_receipt_names_exactly_one_message() {
        let id = "ab".repeat(32);
        let tag = |parts: &[&str]| parts.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();
        let p = tag(&["p", &id]);
        assert_eq!(
            receipted_message(&[p.clone(), tag(&["e", &id])]),
            Some(id.as_str())
        );
        for bad in [
            vec![p.clone()],
            vec![tag(&["e", &id]), tag(&["e", &id])],
            vec![tag(&["e"])],
            vec![tag(&["e", &id, "wss://relay.example"])],
            vec![tag(&["e", &id.to_uppercase()])],
            vec![tag(&["e", &id[..62]])],
        ] {
            assert_eq!(receipted_message(&bad), None, "{bad:?}");
        }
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

#[cfg(test)]
mod signer_tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use stratum_signer::client::ClientError;
    use stratum_signer::wire::codes;
    use tokio::sync::watch;

    use super::{
        probe_off_thread, signer_unavailable, unwrap_holding, wait_until, DuplicateTally, Held,
        Waited, UNWRAP_TRIES_WHILE_ANSWERING,
    };
    use crate::signer_client::SignerBridgeError;

    fn refused(status: u16, code: &str) -> SignerBridgeError {
        SignerBridgeError::Client(ClientError::Refused {
            status,
            code: code.to_owned(),
            message: String::new(),
            current: None,
        })
    }

    /// Issue #90: only a signer that cannot answer holds a wrap; the
    /// signer's own refusal of the wrap, and anything it would answer
    /// again, rejects it.
    #[test]
    fn issue_90_only_an_unavailable_signer_holds_a_wrap() {
        let io = SignerBridgeError::Client(ClientError::Io(std::io::Error::from(
            std::io::ErrorKind::ConnectionRefused,
        )));
        assert!(signer_unavailable(&io), "socket unreachable");
        assert!(signer_unavailable(&refused(503, codes::BUSY)));
        assert!(signer_unavailable(&refused(408, codes::REQUEST_TIMEOUT)));
        assert!(
            !signer_unavailable(&refused(400, codes::BAD_REQUEST)),
            "a wrap that does not verify is rejected"
        );
        assert!(
            !signer_unavailable(&refused(413, codes::PAYLOAD_TOO_LARGE)),
            "a wrap too large is rejected, never retried"
        );
        assert!(!signer_unavailable(&refused(500, codes::INTERNAL)));
        assert!(!signer_unavailable(&refused(503, codes::INTERNAL)));
        assert!(!signer_unavailable(&SignerBridgeError::Client(
            ClientError::Protocol
        )));
    }

    /// Issue #90: the subscriptions' start waits for the signer, at most
    /// the bound, and not past shutdown.
    #[tokio::test]
    async fn issue_90_the_start_waits_for_the_signer_within_a_bound() {
        let (_stop, shutdown) = watch::channel(false);
        let tick = Duration::from_millis(5);

        let checks = AtomicUsize::new(0);
        let ready_on_third = || async { checks.fetch_add(1, Ordering::SeqCst) >= 2 };
        assert_eq!(
            wait_until(
                ready_on_third,
                Duration::from_secs(5),
                tick,
                shutdown.clone()
            )
            .await,
            Waited::Ready
        );
        assert_eq!(checks.load(Ordering::SeqCst), 3, "checked until ready");

        assert_eq!(
            wait_until(|| async { true }, Duration::ZERO, tick, shutdown.clone()).await,
            Waited::Ready,
            "a signer that already answered costs no wait"
        );

        let started = tokio::time::Instant::now();
        assert_eq!(
            wait_until(
                || async { false },
                Duration::from_millis(60),
                tick,
                shutdown.clone()
            )
            .await,
            Waited::TimedOut
        );
        assert!(started.elapsed() >= Duration::from_millis(60));
        assert!(started.elapsed() < Duration::from_secs(5), "bounded");

        let (stop, stopping) = watch::channel(false);
        let waiting = tokio::spawn(wait_until(
            || async { false },
            Duration::from_secs(60),
            tick,
            stopping,
        ));
        tokio::time::sleep(Duration::from_millis(20)).await;
        stop.send_replace(true);
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), waiting)
                .await
                .expect("ends at shutdown")
                .expect("joined"),
            Waited::ShuttingDown
        );
    }

    /// Issue #104: the probe runs off the async worker. A fake signer that
    /// answers only on its Nth call is reached by the wait with nothing else
    /// calling it.
    #[tokio::test]
    async fn issue_104_the_wait_probes_until_the_signer_answers_on_its_nth_call() {
        let (_stop, shutdown) = watch::channel(false);
        let calls = Arc::new(AtomicUsize::new(0));
        let fake = Arc::clone(&calls);
        let waited = wait_until(
            move || {
                let fake = Arc::clone(&fake);
                probe_off_thread(move || fake.fetch_add(1, Ordering::SeqCst) + 1 >= 4)
            },
            Duration::from_secs(10),
            Duration::from_millis(5),
            shutdown,
        )
        .await;
        assert_eq!(waited, Waited::Ready);
        assert_eq!(calls.load(Ordering::SeqCst), 4, "probed until it answered");
    }

    /// Issue #104: a probe that blocks does not stop the wait honouring
    /// shutdown, on a single-threaded runtime where a blocking call made on
    /// the worker would hold everything up.
    #[tokio::test]
    async fn issue_104_a_blocking_probe_does_not_hold_up_shutdown() {
        let (stop, stopping) = watch::channel(false);
        let waiting = tokio::spawn(wait_until(
            || {
                probe_off_thread(|| {
                    std::thread::sleep(Duration::from_millis(1500));
                    false
                })
            },
            Duration::from_secs(60),
            Duration::from_millis(5),
            stopping,
        ));
        tokio::time::sleep(Duration::from_millis(50)).await;
        let signalled = tokio::time::Instant::now();
        stop.send_replace(true);
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), waiting)
                .await
                .expect("ends at shutdown")
                .expect("joined"),
            Waited::ShuttingDown
        );
        assert!(
            signalled.elapsed() < Duration::from_millis(800),
            "shutdown pre-empted the probe, took {:?}",
            signalled.elapsed()
        );
    }

    /// Issue #118: the first drop is reported, later ones at most once per
    /// interval, and the total counts every drop.
    #[test]
    fn issue_118_duplicate_drops_are_reported_first_then_once_per_interval() {
        let every = Duration::from_secs(600);
        let start = std::time::Instant::now();
        let mut tally = DuplicateTally::new();
        assert_eq!(
            tally.record(start, every),
            Some(1),
            "first drop is reported"
        );
        for n in 1..=50 {
            let at = start + Duration::from_secs(n);
            assert_eq!(tally.record(at, every), None, "within the interval");
        }
        assert_eq!(
            tally.record(start + Duration::from_secs(599), every),
            None,
            "just inside the interval"
        );
        assert_eq!(
            tally.record(start + Duration::from_secs(600), every),
            Some(53),
            "the aggregate carries every drop since start"
        );
        assert_eq!(tally.record(start + Duration::from_secs(700), every), None);
        assert_eq!(
            tally.record(start + Duration::from_secs(1200), every),
            Some(55)
        );
    }

    fn io() -> SignerBridgeError {
        SignerBridgeError::Client(ClientError::Io(std::io::Error::from(
            std::io::ErrorKind::ConnectionReset,
        )))
    }

    /// Runs [`unwrap_holding`] against scripted tries and probes: `tries`
    /// answers try `n` (`None` once the script runs out means the signer
    /// keeps failing as unavailable), `probes` answers probe `n` (`false`
    /// once it runs out), and the wrap leaves the replay window after
    /// `window` tries. Returns the outcome, the tries and the probes made.
    async fn script(
        tries: Vec<Result<u8, SignerBridgeError>>,
        probes: Vec<bool>,
        window: usize,
    ) -> (Held<u8>, usize, usize) {
        let (_stop, shutdown) = watch::channel(false);
        let try_answers = std::sync::Mutex::new(tries.into_iter());
        let probe_answers = std::sync::Mutex::new(probes.into_iter());
        let try_count = AtomicUsize::new(0);
        let probe_count = AtomicUsize::new(0);
        let held = unwrap_holding(
            "test",
            || {
                try_count.fetch_add(1, Ordering::SeqCst);
                let next = try_answers
                    .lock()
                    .expect("tries")
                    .next()
                    .unwrap_or_else(|| Err(io()));
                async move { Some(next) }
            },
            || {
                probe_count.fetch_add(1, Ordering::SeqCst);
                let next = probe_answers
                    .lock()
                    .expect("probes")
                    .next()
                    .unwrap_or(false);
                async move { next }
            },
            || try_count.load(Ordering::SeqCst) < window,
            || true,
            shutdown,
        )
        .await;
        (
            held,
            try_count.load(Ordering::SeqCst),
            probe_count.load(Ordering::SeqCst),
        )
    }

    /// Issue #90, the bound: while the signer answers its probes, one wrap
    /// it fails on as if unavailable gets [`UNWRAP_TRIES_WHILE_ANSWERING`]
    /// tries and is then dropped, within 0.3 s of pauses.
    #[tokio::test]
    async fn issue_90_a_wrap_the_answering_signer_keeps_failing_on_is_dropped() {
        let started = tokio::time::Instant::now();
        let (held, tried, probed) = script(Vec::new(), vec![true; 10], usize::MAX).await;
        assert!(matches!(held, Held::NotForThisWrap(_)), "{held:?}");
        assert_eq!(tried, 3);
        assert_eq!(UNWRAP_TRIES_WHILE_ANSWERING, 3);
        assert_eq!(probed, 2, "a probe after the second and third failure");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
    }

    /// Issue #90: while the signer is down (its probes fail) the wrap is
    /// held and never dropped; here it ends only by leaving the window.
    #[tokio::test]
    async fn issue_90_a_signer_that_is_down_holds_the_wrap_without_a_limit() {
        let (held, tried, probed) = script(Vec::new(), Vec::new(), 6).await;
        assert!(matches!(held, Held::OutsideWindow), "{held:?}");
        assert_eq!(tried, 6, "six tries and still held");
        assert_eq!(probed, 5);
    }

    /// Issue #90: a failed probe resets the count, so a signer that flaps
    /// needs two answered probes in a row, each after a further failure.
    #[tokio::test]
    async fn issue_90_a_flapping_signer_needs_two_answered_probes_in_a_row() {
        let (held, tried, probed) =
            script(Vec::new(), vec![true, false, true, true], usize::MAX).await;
        assert!(matches!(held, Held::NotForThisWrap(_)), "{held:?}");
        assert_eq!((tried, probed), (5, 4));
    }

    /// Issue #90: a held wrap is unwrapped once the signer answers it, and
    /// the signer's own refusal rejects at once, with no probe.
    #[tokio::test]
    async fn issue_90_a_held_wrap_is_unwrapped_and_a_refusal_rejects_at_once() {
        let (held, tried, _) = script(vec![Err(io()), Err(io()), Ok(7)], Vec::new(), 9).await;
        assert!(matches!(held, Held::Unwrapped(7)), "{held:?}");
        assert_eq!(tried, 3);
        let (held, tried, probed) =
            script(vec![Err(refused(400, codes::BAD_REQUEST))], vec![true], 9).await;
        assert!(matches!(held, Held::Rejected(_)), "{held:?}");
        assert_eq!((tried, probed), (1, 0));
    }

    /// 5a: a wrap held while the signer is down is dropped, without another
    /// try, once the node is held after a restore.
    #[tokio::test]
    async fn a_wrap_held_for_the_signer_is_dropped_once_the_node_is_held() {
        let (_stop, shutdown) = watch::channel(false);
        let tries = AtomicUsize::new(0);
        let held = unwrap_holding(
            "test",
            || {
                tries.fetch_add(1, Ordering::SeqCst);
                async { Some(Err::<u8, _>(io())) }
            },
            || async { false },
            || true,
            || tries.load(Ordering::SeqCst) < 2,
            shutdown,
        )
        .await;
        assert!(matches!(held, Held::NotAllowed), "{held:?}");
        assert_eq!(tries.load(Ordering::SeqCst), 2, "no try after the hold");
    }
}
