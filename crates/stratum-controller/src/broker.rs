//! A private mailbox per live lease. Hold Core before locking the mailboxes,
//! never in reverse. No guard is held across a wait. Neither request nor
//! reply content is logged, journalled or carried over to a replacement.
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use stratum_work_wire::proxy::{Exchange, Invocation, ToolReply};
use tokio::sync::oneshot;

const HEARTBEAT: Duration = Duration::from_secs(12);
pub(crate) const TIMEOUT: Duration = Duration::from_secs(8);

pub(crate) struct Broker {
    boot: Instant,
    mailboxes: Mutex<HashMap<String, Mailbox>>,
}
impl Default for Broker {
    fn default() -> Self {
        Self {
            boot: Instant::now(),
            mailboxes: Mutex::default(),
        }
    }
}
const STALL: Duration = Duration::from_secs(30);

impl std::fmt::Debug for Broker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Broker")
    }
}

struct Mailbox {
    seen: Instant,
    pending: Option<Pending>,
}
struct Pending {
    id: String,
    queued: Option<Invocation>,
    sender: oneshot::Sender<ToolReply>,
    since: Instant,
}
impl Broker {
    fn slots(&self) -> std::sync::MutexGuard<'_, HashMap<String, Mailbox>> {
        let mut slots = self
            .mailboxes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slots.retain(|_, s| s.seen.elapsed() < STALL);
        slots
    }
    pub(crate) fn healthy(&self, lease: &str) -> bool {
        self.slots()
            .get(lease)
            .is_some_and(|s| s.seen.elapsed() < HEARTBEAT)
    }
    pub(crate) fn forget(&self, lease: &str) {
        self.slots().remove(lease);
    }
    pub(crate) fn stalled(&self, lease: &str) -> bool {
        self.boot.elapsed() >= STALL && !self.slots().contains_key(lease)
    }
    pub(crate) fn reserve<E>(
        &self,
        lease: &str,
        call: Invocation,
        commit: impl FnOnce() -> Result<(), E>,
    ) -> Result<Option<oneshot::Receiver<ToolReply>>, E> {
        let mut slots = self.slots();
        let Some(slot) = slots.get_mut(lease) else {
            return Ok(None);
        };
        if slot.seen.elapsed() >= HEARTBEAT
            || slot
                .pending
                .as_ref()
                .is_some_and(|p| !p.sender.is_closed() && p.since.elapsed() < TIMEOUT)
        {
            return Ok(None);
        }
        commit()?;
        let (sender, receiver) = oneshot::channel();
        slot.pending = Some(Pending {
            id: call.id.clone(),
            queued: Some(call),
            sender,
            since: Instant::now(),
        });
        Ok(Some(receiver))
    }
    pub(crate) fn exchange(&self, lease: String, request: Exchange) -> Option<Invocation> {
        let mut slots = self.slots();
        let now = Instant::now();
        let slot = slots.entry(lease).or_insert(Mailbox {
            seen: now,
            pending: None,
        });
        slot.seen = now;
        let pending = slot.pending.as_mut()?;
        if pending.sender.is_closed() || pending.since.elapsed() >= TIMEOUT {
            slot.pending = None;
            return None;
        }
        if let Some(reply) = request.reply {
            if pending.queued.is_none() && reply.id == pending.id {
                if let Some(done) = slot.pending.take() {
                    let _ = done.sender.send(reply);
                }
            }
        }
        slot.pending.as_mut()?.queued.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_expires_before_replacement_and_restarts_get_grace() {
        let mut broker = Broker::default();
        let lease = "lease";
        assert!(!broker.stalled(lease));
        broker.boot = Instant::now().checked_sub(STALL).expect("past heartbeat");
        assert!(broker.stalled(lease));
        broker.exchange(lease.into(), Exchange::default());
        assert!(broker.healthy(lease));
        broker.slots().get_mut(lease).expect("slot").seen = Instant::now()
            .checked_sub(HEARTBEAT)
            .expect("past heartbeat");
        assert!(!broker.healthy(lease));
        assert!(!broker.stalled(lease));
        broker.slots().get_mut(lease).expect("slot").seen =
            Instant::now().checked_sub(STALL).expect("past heartbeat");
        assert!(broker.stalled(lease));
    }
}
