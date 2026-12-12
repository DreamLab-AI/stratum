//! Refusals before any grant is identified, counted per peer (Step 4e).
//!
//! A federated request refused before a grant is identified (the node
//! cannot answer, or the envelope, signature, freshness, binding or grant
//! lookup failed) carries nothing authenticated beyond the peer that sent
//! it. Recording each one would let a trusted peer write a permanent,
//! hash-chained audit row per request. Instead they are counted here, and
//! a peer has at most one `memory_grant.refused` record of them a minute:
//! the first refusal after a quiet minute is written at once, the rest
//! are written together when the minute has passed, by the next refusal
//! or by the memory prune that runs every minute.
//!
//! The counts are in memory, like the rate counters: a restart loses at
//! most a minute of them.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, PoisonError};

use stratum_node_core::{DidNostr, UnixTime};

/// The least time between two records for one peer: one minute.
pub(crate) const TALLY_SECS: u64 = 60;

/// Counts waiting to be written as one record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DueTally {
    /// The peer the refusals came from.
    pub(crate) peer: DidNostr,
    /// When the first of them happened.
    pub(crate) since: UnixTime,
    /// How many of each reason.
    pub(crate) counts: BTreeMap<&'static str, u64>,
}

/// One peer's counts since its last record.
#[derive(Debug, Default)]
struct PeerTally {
    written_at: Option<u64>,
    since: Option<UnixTime>,
    counts: BTreeMap<&'static str, u64>,
}

impl PeerTally {
    /// Whether a record may be written at `now`: none was in the last
    /// minute.
    fn may_write(&self, now: u64) -> bool {
        self.written_at
            .is_none_or(|at| now.saturating_sub(at) >= TALLY_SECS)
    }

    /// Takes the counts as a record written at `now`.
    fn take(&mut self, peer: DidNostr, now: UnixTime) -> Option<DueTally> {
        if self.counts.is_empty() {
            return None;
        }
        self.written_at = Some(now.as_secs());
        Some(DueTally {
            peer,
            since: self.since.take().unwrap_or(now),
            counts: std::mem::take(&mut self.counts),
        })
    }
}

/// The counts of every peer that refused recently.
#[derive(Debug, Default)]
pub(crate) struct RefusalTally {
    peers: Mutex<HashMap<DidNostr, PeerTally>>,
}

impl RefusalTally {
    /// Counts one refusal of `reason` from `peer` at `now`, and returns
    /// the counts to write now when the peer had no record in the last
    /// minute.
    pub(crate) fn count(
        &self,
        peer: DidNostr,
        reason: &'static str,
        now: UnixTime,
    ) -> Option<DueTally> {
        let mut peers = self.peers.lock().unwrap_or_else(PoisonError::into_inner);
        let tally = peers.entry(peer).or_default();
        *tally.counts.entry(reason).or_default() += 1;
        tally.since.get_or_insert(now);
        if tally.may_write(now.as_secs()) {
            tally.take(peer, now)
        } else {
            None
        }
    }

    /// The counts of every peer whose last record is a minute old or
    /// more, to write now. Peers with nothing counted and no record in
    /// the last minute are forgotten, so the map holds only peers that
    /// refused recently.
    pub(crate) fn due(&self, now: UnixTime) -> Vec<DueTally> {
        let secs = now.as_secs();
        let mut peers = self.peers.lock().unwrap_or_else(PoisonError::into_inner);
        peers.retain(|_, tally| !(tally.counts.is_empty() && tally.may_write(secs)));
        let mut due: Vec<DueTally> = peers
            .iter_mut()
            .filter(|(_, tally)| tally.may_write(secs))
            .filter_map(|(peer, tally)| tally.take(*peer, now))
            .collect();
        due.sort_by_key(|tally| tally.peer.to_hex());
        due
    }
}

/// The most senders [`SenderTally`] tracks apart; the rest share one entry.
pub(crate) const MAX_TRACKED_SENDERS: usize = 64;

/// Counts waiting to be written as one record for one sender (or, with
/// `sender` `None`, for every sender past the cap).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DueSender {
    /// The sender the rejections came from; `None` for the shared entry.
    pub(crate) sender: Option<DidNostr>,
    /// When the first of them happened.
    pub(crate) since: UnixTime,
    /// How many of each reason.
    pub(crate) counts: BTreeMap<&'static str, u64>,
}

/// Rejections of inbound federation messages, counted per sender, like
/// [`RefusalTally`] but for senders nobody has vouched for: an unknown key
/// costs nothing to mint, so at most [`MAX_TRACKED_SENDERS`] are tracked
/// apart and every other sender is counted together, under `None`. The map
/// is therefore bounded, and so is the number of records a minute.
#[derive(Debug)]
pub(crate) struct SenderTally {
    senders: Mutex<HashMap<Option<DidNostr>, PeerTally>>,
    cap: usize,
}

impl Default for SenderTally {
    fn default() -> Self {
        Self::with_cap(MAX_TRACKED_SENDERS)
    }
}

impl SenderTally {
    /// A tally that tracks at most `cap` senders apart.
    pub(crate) fn with_cap(cap: usize) -> Self {
        Self {
            senders: Mutex::new(HashMap::new()),
            cap,
        }
    }

    /// Counts one rejection of `reason` from `sender` at `now`, and returns
    /// the counts to write now when the sender (or the shared entry) had no
    /// record in the last minute.
    pub(crate) fn count(
        &self,
        sender: DidNostr,
        reason: &'static str,
        now: UnixTime,
    ) -> Option<DueSender> {
        let mut senders = self.senders.lock().unwrap_or_else(PoisonError::into_inner);
        let key = if senders.contains_key(&Some(sender))
            || senders.keys().filter(|key| key.is_some()).count() < self.cap
        {
            Some(sender)
        } else {
            None
        };
        let tally = senders.entry(key).or_default();
        *tally.counts.entry(reason).or_default() += 1;
        tally.since.get_or_insert(now);
        if tally.may_write(now.as_secs()) {
            tally.take_for(key, now)
        } else {
            None
        }
    }

    /// The counts of every entry whose last record is a minute old or more,
    /// to write now. Entries with nothing counted and no record in the last
    /// minute are forgotten.
    pub(crate) fn due(&self, now: UnixTime) -> Vec<DueSender> {
        let secs = now.as_secs();
        let mut senders = self.senders.lock().unwrap_or_else(PoisonError::into_inner);
        senders.retain(|_, tally| !(tally.counts.is_empty() && tally.may_write(secs)));
        let mut due: Vec<DueSender> = senders
            .iter_mut()
            .filter(|(_, tally)| tally.may_write(secs))
            .filter_map(|(key, tally)| tally.take_for(*key, now))
            .collect();
        due.sort_by_key(|tally| tally.sender.map(|did| did.to_hex()));
        due
    }
}

impl PeerTally {
    /// [`PeerTally::take`] for an entry that may be the shared one.
    fn take_for(&mut self, sender: Option<DidNostr>, now: UnixTime) -> Option<DueSender> {
        if self.counts.is_empty() {
            return None;
        }
        self.written_at = Some(now.as_secs());
        Some(DueSender {
            sender,
            since: self.since.take().unwrap_or(now),
            counts: std::mem::take(&mut self.counts),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use stratum_node_core::{NostrSecretKey, UnixTime};

    use super::{RefusalTally, TALLY_SECS};

    const T: u64 = 1_800_000_000;

    fn peer(byte: u8) -> stratum_node_core::DidNostr {
        NostrSecretKey::from_hex(&format!("{byte:02x}").repeat(32))
            .expect("key")
            .public()
    }

    fn at(secs: u64) -> UnixTime {
        UnixTime::from_secs(T + secs)
    }

    /// The first refusal is written at once; the rest of the minute are
    /// held, then written together once the minute has passed, and a
    /// peer then quiet for a minute is forgotten.
    #[test]
    fn one_record_a_minute_per_peer_and_nothing_lost() {
        let tally = RefusalTally::default();
        let first = tally
            .count(peer(1), "grant", at(0))
            .expect("written at once");
        assert_eq!(first.counts, BTreeMap::from([("grant", 1)]));
        assert_eq!(first.since, at(0));
        assert_eq!(tally.count(peer(1), "grant", at(5)), None);
        assert_eq!(tally.count(peer(1), "stale", at(10)), None);
        assert!(
            tally.due(at(TALLY_SECS - 1)).is_empty(),
            "inside the minute"
        );

        let other = tally.count(peer(2), "envelope", at(20));
        assert!(other.is_some(), "another peer has its own minute");

        let due = tally.due(at(TALLY_SECS));
        assert_eq!(due.len(), 1, "{due:?}");
        assert_eq!(due[0].peer, peer(1));
        assert_eq!(due[0].since, at(5));
        assert_eq!(due[0].counts, BTreeMap::from([("grant", 1), ("stale", 1)]));
        assert!(tally.due(at(2 * TALLY_SECS)).is_empty(), "nothing left");
        assert_eq!(
            tally.peers.lock().expect("lock").len(),
            0,
            "quiet peers are forgotten"
        );
    }

    /// A refusal after the minute has passed writes the held counts with
    /// it, so a busy peer gets one record a minute without the prune.
    #[test]
    fn a_refusal_after_the_minute_writes_what_was_held() {
        let tally = RefusalTally::default();
        assert!(tally.count(peer(1), "grant", at(0)).is_some());
        assert_eq!(tally.count(peer(1), "signature", at(30)), None);
        let next = tally
            .count(peer(1), "grant", at(TALLY_SECS))
            .expect("the minute passed");
        assert_eq!(
            next.counts,
            BTreeMap::from([("grant", 1), ("signature", 1)])
        );
        assert_eq!(next.since, at(30));
    }

    /// Finding 16 (adjacent): wraps from one unknown key within a minute
    /// make one record carrying the count, and a key minted for every wrap
    /// is held to the cap, the rest counted together.
    #[test]
    fn one_record_a_minute_per_sender_and_a_cap_on_distinct_senders() {
        use super::SenderTally;
        let tally = SenderTally::with_cap(2);
        let first = tally
            .count(peer(1), "unknown_peer", at(0))
            .expect("the first is written at once");
        assert_eq!(first.sender, Some(peer(1)));
        for n in 1..=9 {
            assert_eq!(tally.count(peer(1), "unknown_peer", at(n)), None);
        }
        let due = tally.due(at(TALLY_SECS));
        assert_eq!(due.len(), 1, "{due:?}");
        assert_eq!(due[0].counts, BTreeMap::from([("unknown_peer", 9)]));

        // Distinct senders beyond the cap share one entry.
        assert!(tally.count(peer(2), "unknown_peer", at(100)).is_some());
        let shared = tally
            .count(peer(3), "peer_withdrawn", at(101))
            .expect("the shared entry is written at once the first time");
        assert_eq!(shared.sender, None);
        for byte in 4..=50 {
            assert_eq!(tally.count(peer(byte), "unknown_peer", at(102)), None);
        }
        assert_eq!(
            tally.senders.lock().expect("lock").len(),
            3,
            "two tracked senders and the shared entry, however many keys"
        );
        let later = tally.due(at(100 + TALLY_SECS + 1));
        let other = later.iter().find(|d| d.sender.is_none()).expect("shared");
        assert_eq!(other.counts, BTreeMap::from([("unknown_peer", 47)]));
    }
}
