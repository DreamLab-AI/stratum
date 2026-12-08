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
}
