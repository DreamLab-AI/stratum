//! Background LAN federation transport worker (Step 4a):
//! - Outbox retry & NIP-20 `OK` delivery over TLS 1.3 (`rustls` + `aws-lc-rs`).
//! - Inbound NIP-59 kind `1059` subscriptions per configured peer relay,
//!   unwrapping in `stratum-signer` and committing to SQLite with live trust
//!   enforcement and `(sender, recipient, rumor_id)` deduplication.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use rustls::ClientConfig;
use stratum_node_core::{DidNostr, SignedEvent, UnixTime};
use stratum_store::{InboxCommit, NewInboxMessage};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::server::{until_shutdown, App};

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const PUBLISH_TIMEOUT: Duration = Duration::from_secs(10);
const RECONNECT_DELAY: Duration = Duration::from_secs(2);
const MAX_RETRY_BACKOFF_SECS: u64 = 30;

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

    let _ = tokio::join!(outbox_task, inbox_task, sub_task);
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
        let egress = !core.runtime.restored
            && core
                .runtime
                .running
                .config()
                .federation_egress_enabled();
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
        match stratum_federation::publish_event(
            &relay_url,
            Arc::clone(tls),
            &wrap,
            PUBLISH_TIMEOUT,
        )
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
                let _ = core.store.record_federation_retry(
                    &entry.rumor_id,
                    &reason,
                    next_retry,
                    attempt_now,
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
                let _ = core.store.record_federation_retry(
                    &entry.rumor_id,
                    &reason,
                    next_retry,
                    attempt_now,
                );
            }
        }
    }
}

async fn run_subscriptions(
    app: App,
    tls: Arc<ClientConfig>,
    in_tx: mpsc::Sender<SignedEvent>,
) {
    let mut shutdown = app.shutdown.subscribe();
    let node_hex = app.node_did.to_hex();
    let mut active: HashMap<String, (watch::Sender<bool>, JoinHandle<()>)> = HashMap::new();

    loop {
        if *shutdown.borrow() {
            break;
        }
        let desired: HashSet<String> = {
            let core = app.core();
            core.store
                .federation_peers()
                .unwrap_or_default()
                .into_iter()
                .map(|p| p.relay_url)
                .collect()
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
        let app_clone = app.clone();
        let unwrap_res = tokio::task::spawn_blocking(move || {
            app_clone.signer.unwrap_federation(&wrap)
        })
        .await;
        let unwrapped = match unwrap_res {
            Ok(Ok(resp)) => resp,
            Ok(Err(err)) => {
                tracing::warn!(error = %err, "rejected unverifiable inbound federation gift wrap");
                continue;
            }
            Err(_) => continue,
        };

        let recipient_member = unwrapped.rumor.tags.iter().find_map(|tag| {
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
            rumor_id: unwrapped.rumor.id.clone(),
            kind: unwrapped.rumor.kind,
            content: unwrapped.rumor.content,
            recipient_member,
            created_at: UnixTime::from_secs(unwrapped.rumor.created_at),
        };
        let mut core = app.core();
        match core.store.commit_federation_inbox(&msg, now) {
            Ok(InboxCommit::Committed(entry)) => {
                tracing::info!(
                    sender = %entry.sender,
                    rumor_id = %entry.rumor_id,
                    kind = entry.kind,
                    "committed inbound federation message"
                );
            }
            Ok(InboxCommit::Duplicate) => {
                tracing::debug!(
                    sender = %msg.sender,
                    rumor_id = %msg.rumor_id,
                    "deduplicated inbound federation message"
                );
            }
            Ok(InboxCommit::Rejected { reason }) => {
                tracing::warn!(
                    sender = %msg.sender,
                    rumor_id = %msg.rumor_id,
                    %reason,
                    "rejected inbound federation message"
                );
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
    }
}
