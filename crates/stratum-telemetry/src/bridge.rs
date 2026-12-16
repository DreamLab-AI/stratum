//! The daemon's decisions, free of processes and clocks so they can be tested:
//! when to ask peers for telemetry, what to send them, and what to write for
//! local viewers.
//!
//! - **Watching.** A viewer read a frame file within [`DEMAND_GRACE`]. While
//!   watching, the daemon writes this host's own frame and history for local
//!   viewers and sends every peer a want each [`WANT_EVERY`].
//! - **Serving.** A peer's newest want arrived within [`WANT_TTL_SECS`]. While
//!   serving, the daemon sends that peer a frame each [`FRAME_EVERY`]. A want
//!   not seen before is also answered with the recorded slots the peer lacks,
//!   at most [`BACKFILL_SECS`] of them.
//! - **Idle.** Neither: nothing is sent, and the message list is read once a
//!   [`POLL_IDLE`] to notice a peer's want.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;
use stratum_node_core::{DidNostr, FederationMessageList};

use crate::files::{self, Rows};
use crate::node::Node;
use crate::wire::{self, Message};

/// A viewer that has not read a frame file for this long has gone. An
/// on-screen `systemscape --federation` reads every two seconds.
pub(crate) const DEMAND_GRACE: Duration = Duration::from_secs(60);
/// How often a watching host repeats its want to each peer.
pub(crate) const WANT_EVERY: Duration = Duration::from_secs(120);
/// How long a want keeps a peer sending: two repeats and a little, so one
/// lost want does not interrupt the frames.
pub(crate) const WANT_TTL_SECS: u64 = 330;
/// Message-list reads while watching or serving.
pub(crate) const POLL_ACTIVE: Duration = Duration::from_secs(20);
/// Message-list reads otherwise; this bounds how long a peer's want waits.
pub(crate) const POLL_IDLE: Duration = Duration::from_secs(60);
/// Frames sent to a peer that wants them: one per recorded slot, so that a
/// day of watching adds under 600 messages to each peer's federation inbox.
pub(crate) const FRAME_EVERY: Duration = Duration::from_secs(150);
/// A probe frame older than this is not sent: the probe has stalled.
pub(crate) const FRAME_FRESH: Duration = Duration::from_secs(30);
/// Recorded slots a want is answered with at most: what the view draws.
pub(crate) const BACKFILL_SECS: i64 = 2 * 3600;
/// Recorded slots kept in the telemetry directory's history files.
pub(crate) const KEEP_SECS: i64 = 24 * 3600;
/// How often this host's own history file is refreshed while watching.
pub(crate) const EXPORT_EVERY: Duration = Duration::from_secs(150);

/// A configured federation peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Peer {
    /// File name stem for this peer's frames and history.
    pub(crate) name: String,
    /// The peer node's DID; messages from any other sender are ignored.
    pub(crate) did: DidNostr,
}

/// What one tick of the daemon sees.
pub(crate) struct Tick<'a> {
    /// Monotonic now.
    pub(crate) now: Instant,
    /// Unix seconds now.
    pub(crate) unix: u64,
    /// A viewer opened a frame file since the last tick.
    pub(crate) demand_seen: bool,
    /// The probe's newest frame and when it arrived.
    pub(crate) latest: Option<&'a (Instant, String)>,
}

/// A peer's newest want.
struct PeerWant {
    rumor_id: String,
    received_at: u64,
    activity: bool,
}

/// Per-peer progress.
#[derive(Default)]
struct PeerState {
    want: Option<PeerWant>,
    serving: bool,
    frame_sent_at: Option<Instant>,
    frame_written: Option<u64>,
}

/// The daemon's state between ticks.
pub(crate) struct Bridge {
    name: String,
    dir: PathBuf,
    record: Option<PathBuf>,
    peers: Vec<Peer>,
    state: Vec<PeerState>,
    demand_at: Option<Instant>,
    activity_at: Option<Instant>,
    pub(crate) activity: crate::activity::Activity,
    watching: bool,
    want_sent_at: Option<Instant>,
    polled_at: Option<Instant>,
    local_written: Option<Instant>,
    exported_at: Option<Instant>,
    last_error: Option<String>,
}

impl Bridge {
    /// A bridge for host `name` writing into `dir`. `record` is the probe's
    /// slot file, when it records; without one, wants get no history.
    pub(crate) fn new(
        name: String,
        dir: PathBuf,
        record: Option<PathBuf>,
        peers: Vec<Peer>,
    ) -> Self {
        let state = peers.iter().map(|_| PeerState::default()).collect();
        Self {
            name,
            dir,
            record,
            peers,
            state,
            demand_at: None,
            activity_at: None,
            activity: crate::activity::Activity::default(),
            watching: false,
            want_sent_at: None,
            polled_at: None,
            local_written: None,
            exported_at: None,
            last_error: None,
        }
    }

    pub(crate) fn request_activity(&mut self, now: Instant) {
        self.activity_at = Some(now);
    }

    fn activity_requested(&self, now: Instant) -> bool {
        self.activity_at
            .is_some_and(|at| now.duration_since(at) < Duration::from_secs(20))
    }

    fn is_watching(&self, now: Instant) -> bool {
        self.demand_at
            .is_some_and(|at| now.duration_since(at) < DEMAND_GRACE)
    }

    fn wants_frames(&self, i: usize, unix: u64) -> bool {
        self.state[i]
            .want
            .as_ref()
            .is_some_and(|w| unix.saturating_sub(w.received_at) < WANT_TTL_SECS)
    }

    fn is_serving(&self, unix: u64) -> bool {
        (0..self.peers.len()).any(|i| self.wants_frames(i, unix))
    }

    /// Whether the probe should run: to record, or because frames are needed.
    pub(crate) fn needs_probe(&self, now: Instant, unix: u64) -> bool {
        self.record.is_some()
            || self.local_written.is_none()
            || self.is_watching(now)
            || self.is_serving(unix)
    }

    /// Advance one tick. Returns lines worth logging.
    pub(crate) fn step(&mut self, tick: &Tick<'_>, node: &mut dyn Node) -> Vec<String> {
        let mut log = Vec::new();
        if tick.demand_seen {
            self.demand_at = Some(tick.now);
        }
        let watching = self.is_watching(tick.now);
        if watching != self.watching {
            self.watching = watching;
            if watching {
                log.push("someone is watching: asking peers for telemetry".into());
                self.want_sent_at = None;
                self.exported_at = None;
                self.polled_at = None; // pick up frames already waiting
            } else {
                log.push("nobody is watching: peers stop within a few minutes".into());
            }
        }
        if watching {
            self.write_local(tick, &mut log);
        } else if self.local_written.is_none() {
            // One frame at start-up, so that a fresh directory is not empty:
            // a view with no file to read never signals that it is watching.
            self.write_local_frame(tick, &mut log);
        }
        // While an Activity viewer is present, renew on its next actual
        // read. A grace-period tick alone must never request agent counts.
        let activity_read = self.activity_at == Some(tick.now);
        if watching
            && (activity_read || !self.activity_requested(tick.now))
            && self
                .want_sent_at
                .is_none_or(|at| tick.now.duration_since(at) >= WANT_EVERY)
        {
            self.want_sent_at = Some(tick.now);
            self.send_wants(node, &mut log, tick.now);
        }
        let interval = if watching || self.is_serving(tick.unix) {
            POLL_ACTIVE
        } else {
            POLL_IDLE
        };
        if self
            .polled_at
            .is_none_or(|at| tick.now.duration_since(at) >= interval)
        {
            self.polled_at = Some(tick.now);
            match node.messages() {
                Ok(list) => self.absorb(&list, tick.unix, node, &mut log),
                Err(e) => self.error(format!("read messages: {e:#}"), &mut log),
            }
        }
        self.serve(tick, node, &mut log);
        log
    }

    fn error(&mut self, why: String, log: &mut Vec<String>) {
        if self.last_error.as_deref() != Some(why.as_str()) {
            log.push(why.clone());
            self.last_error = Some(why);
        }
    }

    /// This host's own frame and history, for viewers on this host.
    fn write_local(&mut self, tick: &Tick<'_>, log: &mut Vec<String>) {
        self.write_local_frame(tick, log);
        self.write_local_history(tick, log);
    }

    /// This host's newest frame as `<name>.json`, when the probe has a new one.
    fn write_local_frame(&mut self, tick: &Tick<'_>, log: &mut Vec<String>) {
        if let Some((at, line)) = tick.latest {
            if self.local_written != Some(*at) {
                self.local_written = Some(*at);
                let name = format!("{}.json", self.name);
                let enriched = if self.activity_requested(tick.now) {
                    self.activity.enrich(line, tick.now)
                } else {
                    None
                };
                let line = enriched.as_deref().unwrap_or(line);
                if let Err(e) =
                    files::write_atomic(&self.dir, &name, format!("{line}\n").as_bytes(), None)
                {
                    self.error(format!("write {name}: {e:#}"), log);
                }
            }
        }
    }

    /// This host's recorded slots as `<name>.history.jsonl`, every [`EXPORT_EVERY`].
    fn write_local_history(&mut self, tick: &Tick<'_>, log: &mut Vec<String>) {
        let Some(record) = &self.record else {
            return;
        };
        if self
            .exported_at
            .is_some_and(|at| tick.now.duration_since(at) < EXPORT_EVERY)
        {
            return;
        }
        self.exported_at = Some(tick.now);
        let rows = files::read_rows(record);
        if rows.is_empty() {
            return;
        }
        let name = format!("{}.history.jsonl", self.name);
        let keep_from = unix_i64(tick.unix) - KEEP_SECS;
        if let Err(e) = files::write_rows(&self.dir, &name, &rows, keep_from) {
            self.error(format!("write {name}: {e:#}"), log);
        }
    }

    /// The newest slot held for a peer, which its next history starts after.
    fn held_since(&self, peer: &Peer) -> i64 {
        files::read_rows(&self.dir.join(format!("{}.history.jsonl", peer.name)))
            .keys()
            .next_back()
            .copied()
            .unwrap_or(0)
    }

    fn send_wants(&mut self, node: &mut dyn Node, log: &mut Vec<String>, now: Instant) {
        let activity = self.activity_at == Some(now);
        for i in 0..self.peers.len() {
            let since = self.held_since(&self.peers[i]);
            let content = wire::want(&self.name, since, activity);
            if let Err(e) = node.send(&self.peers[i].did, &content) {
                let why = format!("want to {}: {e:#}", self.peers[i].name);
                self.error(why, log);
            }
        }
    }

    /// File what the message list holds: each peer's newest frame and want,
    /// and every history batch.
    fn absorb(
        &mut self,
        list: &FederationMessageList,
        unix: u64,
        node: &mut dyn Node,
        log: &mut Vec<String>,
    ) {
        self.last_error = None;
        let n = self.peers.len();
        let (mut frame_seen, mut want_seen) = (vec![false; n], vec![false; n]);
        let mut histories: Vec<Vec<Value>> = vec![Vec::new(); n];
        let keep_from = unix_i64(unix) - KEEP_SECS;
        // Newest first: the first frame and want per peer are the current ones.
        for entry in &list.inbox {
            let Some(i) = self.peers.iter().position(|p| p.did == entry.sender) else {
                continue;
            };
            match wire::parse(&entry.content) {
                Some(Message::Frame(line)) if !frame_seen[i] => {
                    frame_seen[i] = true;
                    let created = entry.created_at.as_secs();
                    if self.state[i].frame_written.is_none_or(|w| created > w) {
                        self.state[i].frame_written = Some(created);
                        let name = format!("{}.json", self.peers[i].name);
                        // The file's time is the frame's, so an old frame reads as old.
                        let taken = SystemTime::UNIX_EPOCH + Duration::from_secs(created);
                        let bytes = format!("{line}\n");
                        if let Err(e) =
                            files::write_atomic(&self.dir, &name, bytes.as_bytes(), Some(taken))
                        {
                            self.error(format!("write {name}: {e:#}"), log);
                        }
                    }
                }
                Some(Message::Want { since, activity }) if !want_seen[i] => {
                    want_seen[i] = true;
                    let seen_before = self.state[i]
                        .want
                        .as_ref()
                        .is_some_and(|w| w.rumor_id == entry.rumor_id);
                    if !seen_before {
                        let received_at = entry.received_at.as_secs();
                        self.state[i].want = Some(PeerWant {
                            rumor_id: entry.rumor_id.clone(),
                            received_at,
                            activity,
                        });
                        if unix.saturating_sub(received_at) < WANT_TTL_SECS {
                            self.send_history(i, since, unix, node, log);
                        }
                    }
                }
                Some(Message::History(rows)) => histories[i].extend(
                    rows.into_iter()
                        .filter(|r| wire::row_time(r).is_some_and(|t| t >= keep_from)),
                ),
                _ => {}
            }
        }
        for (i, rows) in histories.into_iter().enumerate() {
            if rows.is_empty() {
                continue;
            }
            let name = format!("{}.history.jsonl", self.peers[i].name);
            let mut held = files::read_rows(&self.dir.join(&name));
            if files::merge(&mut held, rows) {
                if let Err(e) = files::write_rows(&self.dir, &name, &held, keep_from) {
                    self.error(format!("write {name}: {e:#}"), log);
                }
            }
        }
    }

    /// Send peer `i` the recorded slots that opened after `since`, at most
    /// [`BACKFILL_SECS`] back.
    fn send_history(
        &mut self,
        i: usize,
        since: i64,
        unix: u64,
        node: &mut dyn Node,
        log: &mut Vec<String>,
    ) {
        let Some(record) = &self.record else {
            return;
        };
        let from = since.saturating_add(1).max(unix_i64(unix) - BACKFILL_SECS);
        let rows: Rows = files::read_rows(record);
        let rows: Vec<Value> = rows.range(from..).map(|(_, r)| r.clone()).collect();
        if rows.is_empty() {
            return;
        }
        let peer = &self.peers[i];
        let messages = wire::history(&self.name, &rows);
        for content in &messages {
            if let Err(e) = node.send(&peer.did, content) {
                let why = format!("history to {}: {e:#}", peer.name);
                self.error(why, log);
                return;
            }
        }
        log.push(format!(
            "sent {} recorded slots to {} in {} messages",
            rows.len(),
            peer.name,
            messages.len()
        ));
    }

    /// Frames to every peer whose want is fresh.
    fn serve(&mut self, tick: &Tick<'_>, node: &mut dyn Node, log: &mut Vec<String>) {
        for i in 0..self.peers.len() {
            let wanted = self.wants_frames(i, tick.unix);
            if wanted != self.state[i].serving {
                self.state[i].serving = wanted;
                self.state[i].frame_sent_at = None;
                log.push(if wanted {
                    format!("{} is watching: sending frames", self.peers[i].name)
                } else {
                    format!("{} stopped watching: frames stop", self.peers[i].name)
                });
            }
            if !wanted {
                continue;
            }
            let Some((at, line)) = tick.latest else {
                continue;
            };
            let due = self.state[i]
                .frame_sent_at
                .is_none_or(|t| tick.now.duration_since(t) >= FRAME_EVERY);
            if !due || tick.now.duration_since(*at) > FRAME_FRESH {
                continue;
            }
            let requested = self.state[i]
                .want
                .as_mut()
                .is_some_and(|w| std::mem::take(&mut w.activity));
            let content = requested
                .then(|| self.activity.enrich(line, tick.now))
                .flatten()
                .and_then(|frame| wire::frame(&self.name, &frame))
                .or_else(|| wire::frame(&self.name, line));
            let Some(content) = content else {
                self.error("frame too large for one message".into(), log);
                continue;
            };
            match node.send(&self.peers[i].did, &content) {
                Ok(()) => self.state[i].frame_sent_at = Some(tick.now),
                Err(e) => {
                    let why = format!("frame to {}: {e:#}", self.peers[i].name);
                    self.error(why, log);
                }
            }
        }
    }
}

fn unix_i64(unix: u64) -> i64 {
    i64::try_from(unix).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests;
