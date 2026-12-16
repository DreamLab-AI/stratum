use std::cell::RefCell;
use std::path::Path;

use serde_json::json;
use stratum_node_core::{InboxMessageView, UnixTime};

use super::*;

const PEER_A: &str = "did:nostr:c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5";
const NODE: &str = "did:nostr:f9308a019258c31049344f85f89d5229b531c845836f99b08601f113bce036f9";
/// Not a configured peer (the secp256k1 generator's x coordinate, a valid key).
const STRANGER: &str = "did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
const T0: u64 = 1_795_000_000;
/// `T0` as a signed slot time.
const NOW: i64 = 1_795_000_000;

/// A node that records sends and serves a fixed message list.
#[derive(Default)]
struct FakeNode {
    sent: Vec<(DidNostr, String)>,
    inbox: RefCell<Vec<InboxMessageView>>,
    polls: usize,
}

impl Node for FakeNode {
    fn send(&mut self, peer: &DidNostr, content: &str) -> anyhow::Result<()> {
        self.sent.push((*peer, content.to_owned()));
        Ok(())
    }
    fn messages(&mut self) -> anyhow::Result<FederationMessageList> {
        self.polls += 1;
        Ok(FederationMessageList {
            outbox: Vec::new(),
            inbox: self.inbox.borrow().clone(),
        })
    }
}

impl FakeNode {
    /// Add a message as the newest in the list.
    fn receive(&self, from: &str, id: &str, content: &str, created: u64, received: u64) {
        self.inbox.borrow_mut().insert(
            0,
            InboxMessageView {
                sender: from.parse().unwrap(),
                recipient: NODE.parse().unwrap(),
                rumor_id: id.to_owned(),
                kind: 14,
                content: content.to_owned(),
                recipient_member: None,
                created_at: UnixTime::from_secs(created),
                received_at: UnixTime::from_secs(received),
            },
        );
    }

    fn take(&mut self) -> Vec<(DidNostr, String)> {
        std::mem::take(&mut self.sent)
    }
}

fn did(s: &str) -> DidNostr {
    s.parse().unwrap()
}

fn row(t: i64) -> Value {
    json!({"v": 1, "t": t, "secs": 150, "n": 30, "power_w": 400.0, "cpu_pct": 20.0})
}

/// A bridge for `ws-node` with peer `peer-a`, recording into `record`.
fn bridge(dir: &Path, record: Option<PathBuf>) -> Bridge {
    let peers = vec![Peer {
        name: "peer-a".into(),
        did: did(PEER_A),
    }];
    Bridge::new("ws-node".into(), dir.to_path_buf(), record, peers)
}

/// Run ticks one second apart from `start` for `secs` seconds.
#[expect(
    clippy::too_many_arguments,
    clippy::fn_params_excessive_bools,
    reason = "a test driver: each argument is one dimension of the scenario"
)]
fn run(
    bridge: &mut Bridge,
    node: &mut FakeNode,
    start: Instant,
    unix0: u64,
    from: u64,
    secs: u64,
    demand: bool,
    latest: Option<&(Instant, String)>,
) -> Vec<String> {
    let mut log = Vec::new();
    for s in from..from + secs {
        let tick = Tick {
            now: start + Duration::from_secs(s),
            unix: unix0 + s,
            demand_seen: demand,
            latest,
        };
        log.extend(bridge.step(&tick, node));
    }
    log
}

#[test]
fn an_idle_host_sends_nothing_and_reads_the_list_once_a_minute() {
    let dir = tempfile::tempdir().unwrap();
    let mut node = FakeNode::default();
    let mut b = bridge(dir.path(), None);
    let start = Instant::now();
    assert!(
        b.needs_probe(start, T0),
        "the probe runs until the first frame is on disk"
    );
    let frame = (start, r#"{"v":1,"snapshot":{}}"#.to_owned());
    let log = run(&mut b, &mut node, start, T0, 0, 300, false, Some(&frame));
    assert_eq!(log.len(), 0, "{log:?}");
    assert_eq!(node.sent.len(), 0, "nothing sent");
    assert_eq!(node.polls, 5, "one read a minute");
    let own = std::fs::read_to_string(dir.path().join("ws-node.json")).unwrap();
    assert_eq!(
        own.trim(),
        frame.1,
        "one frame at start-up, so a viewer has a file to open"
    );
    assert!(
        !b.needs_probe(start, T0),
        "no recording, nobody watching, first frame written: no probe"
    );
}

#[test]
fn a_viewer_asks_each_peer_and_repeats_until_it_leaves() {
    let dir = tempfile::tempdir().unwrap();
    files::write_rows(
        dir.path(),
        "peer-a.history.jsonl",
        &[(NOW - 300, row(NOW - 300))].into(),
        0,
    )
    .unwrap();
    let mut node = FakeNode::default();
    let mut b = bridge(dir.path(), None);
    let start = Instant::now();
    let frame = (start, r#"{"v":1,"snapshot":{}}"#.to_owned());

    let log = run(&mut b, &mut node, start, T0, 0, 1, true, Some(&frame));
    assert!(log.iter().any(|l| l.starts_with("someone is watching")));
    let sent = node.take();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, did(PEER_A));
    assert_eq!(
        wire::parse(&sent[0].1),
        Some(Message::Want {
            since: NOW - 300,
            activity: false
        }),
        "the want names the newest slot already held"
    );
    let own = std::fs::read_to_string(dir.path().join("ws-node.json")).unwrap();
    assert_eq!(own.trim(), frame.1, "this host's frame for local viewers");
    assert!(b.needs_probe(start, T0));

    // Still watching: one repeat at two minutes, none before.
    run(&mut b, &mut node, start, T0, 1, 119, true, Some(&frame));
    assert_eq!(node.take().len(), 0, "no repeat before two minutes");
    run(&mut b, &mut node, start, T0, 120, 1, true, Some(&frame));
    assert_eq!(node.take().len(), 1);

    // The viewer goes: wants stop after the grace period.
    let log = run(&mut b, &mut node, start, T0, 121, 600, false, Some(&frame));
    assert!(log.iter().any(|l| l.starts_with("nobody is watching")));
    assert_eq!(node.take().len(), 0, "no wants once nobody watches");
}

#[test]
fn a_peer_want_gets_missing_history_once_and_frames_until_it_lapses() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let record = state.path().join("telemetry.jsonl");
    // Three hours of slots recorded here; the peer already has up to 90 min ago.
    let rows: Rows = (0..72)
        .map(|k| NOW - 3 * 3600 + k * 150)
        .map(|t| (t, row(t)))
        .collect();
    files::write_rows(state.path(), "telemetry.jsonl", &rows, 0).unwrap();
    let mut node = FakeNode::default();
    let mut b = bridge(dir.path(), Some(record));
    let start = Instant::now();
    let since = NOW - 5400;
    node.receive(PEER_A, "w1", &wire::want("peer-a", since, false), T0, T0);

    let frame = (start, r#"{"v":1,"snapshot":{}}"#.to_owned());
    let log = run(&mut b, &mut node, start, T0, 0, 1, false, Some(&frame));
    assert!(
        log.iter()
            .any(|l| l == "peer-a is watching: sending frames"),
        "{log:?}"
    );
    let sent = node.take();
    let mut history = Vec::new();
    let mut frames = 0;
    for (to, content) in &sent {
        assert_eq!(*to, did(PEER_A));
        match wire::parse(content) {
            Some(Message::History(rows)) => history.extend(rows),
            Some(Message::Frame(_)) => frames += 1,
            other => panic!("unexpected {other:?}"),
        }
    }
    let times: Vec<i64> = history.iter().filter_map(wire::row_time).collect();
    assert!(
        times.iter().all(|t| *t > since),
        "only slots after the peer's newest"
    );
    assert_eq!(
        times.len(),
        35,
        "every slot after the peer's newest, up to the last closed one"
    );
    assert_eq!(frames, 1, "and a frame straight away");

    // The same want on later reads sends no history again; frames each minute.
    let fresh = |s: u64| (start + Duration::from_secs(s), frame.1.clone());
    for s in 1..300 {
        let f = fresh(s);
        run(&mut b, &mut node, start, T0, s, 1, false, Some(&f));
    }
    let sent = node.take();
    assert!(sent
        .iter()
        .all(|(_, c)| matches!(wire::parse(c), Some(Message::Frame(_)))));
    assert_eq!(sent.len(), 1, "a frame every 150 s: the next at 150 s");

    // No new want: frames stop once the old one is WANT_TTL_SECS old.
    let mut log = Vec::new();
    for s in 300..900 {
        let f = fresh(s);
        log.extend(run(&mut b, &mut node, start, T0, s, 1, false, Some(&f)));
    }
    assert!(log
        .iter()
        .any(|l| l == "peer-a stopped watching: frames stop"));
    let last = node.take();
    assert_eq!(
        last.len(),
        1,
        "one more frame at 300 s, then none: {last:?}"
    );
}

#[test]
fn peer_frames_keep_their_own_time_and_strangers_are_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let mut node = FakeNode::default();
    let mut b = bridge(dir.path(), None);
    node.receive(
        PEER_A,
        "f1",
        r#"STRATUM_TELEMETRY:peer-a:{"v":1,"snapshot":{"cpu_pct":1.0}}"#,
        T0 - 3600,
        T0 - 3600,
    );
    node.receive(
        PEER_A,
        "f2",
        r#"STRATUM_TELEMETRY:peer-a:{"v":1,"snapshot":{"cpu_pct":2.0}}"#,
        T0 - 600,
        T0 - 600,
    );
    node.receive(
        STRANGER,
        "x",
        r#"STRATUM_TELEMETRY:peer-a:{"v":1,"snapshot":{"cpu_pct":9.0}}"#,
        T0,
        T0,
    );
    run(&mut b, &mut node, Instant::now(), T0, 0, 1, false, None);
    let path = dir.path().join("peer-a.json");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("\"cpu_pct\":2.0"),
        "the newest frame from the configured DID: {text}"
    );
    let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
    assert_eq!(
        mtime,
        SystemTime::UNIX_EPOCH + Duration::from_secs(T0 - 600),
        "written with the frame's time"
    );
    assert!(!dir.path().join("vps.json").exists());
}

#[test]
fn history_batches_merge_into_the_peer_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut node = FakeNode::default();
    let mut b = bridge(dir.path(), None);
    let first: Vec<Value> = (1..=3).map(|k| row(NOW - k * 150)).collect();
    let second: Vec<Value> = (3..=5).map(|k| row(NOW - k * 150)).collect();
    let old = vec![row(NOW - KEEP_SECS - 150)];
    for (i, rows) in [first, second, old].iter().enumerate() {
        for (j, content) in wire::history("peer-a", rows).iter().enumerate() {
            node.receive(PEER_A, &format!("h{i}{j}"), content, T0, T0);
        }
    }
    run(&mut b, &mut node, Instant::now(), T0, 0, 1, false, None);
    let held = files::read_rows(&dir.path().join("peer-a.history.jsonl"));
    let times: Vec<i64> = held.keys().copied().collect();
    assert_eq!(
        times,
        (1..=5).rev().map(|k| NOW - k * 150).collect::<Vec<_>>(),
        "merged, deduplicated, old dropped"
    );
}

#[test]
fn only_an_activity_open_requests_counts_and_grace_never_repeats_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut node = FakeNode::default();
    let mut b = bridge(dir.path(), None);
    let start = Instant::now();
    b.request_activity(start);
    run(&mut b, &mut node, start, T0, 0, 1, true, None);
    let sent = node.take();
    assert_eq!(sent.len(), 1);
    assert!(matches!(
        wire::parse(&sent[0].1),
        Some(Message::Want { activity: true, .. })
    ));
    let next = (start + WANT_EVERY)
        .checked_sub(Duration::from_secs(1))
        .unwrap();
    b.request_activity(next);
    run(&mut b, &mut node, start, T0, 119, 1, true, None);
    run(&mut b, &mut node, start, T0, 120, 61, false, None);
    for (_, msg) in node.take() {
        assert!(!msg.contains("activity"), "{msg}");
    }
}

#[test]
fn activity_is_one_shot_inside_a_due_frame_for_the_requesting_peer() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    let dir = tempfile::tempdir().unwrap();
    let mut node = FakeNode::default();
    let mut b = bridge(dir.path(), None);
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    b.activity.port = Some(server.local_addr().unwrap().port());
    let handle = std::thread::spawn(move || {
        let (mut conn, _) = server.accept().unwrap();
        let mut line = Vec::new();
        while !line.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            conn.read_exact(&mut byte).unwrap();
            line.push(byte[0]);
        }
        assert!(line.starts_with(b"GET /metrics "));
        conn.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nsystemscape_activity_sessions{state=\"active\"} 7\nsystemscape_activity_sessions{state=\"stuck\"} 0\nsystemscape_activity_sessions{state=\"error\"} 2\nprivate text\n# EOF\n").unwrap();
    });
    let start = Instant::now();
    node.receive(PEER_A, "w1", &wire::want("peer-a", NOW, true), T0, T0);
    for offset in [0, 150] {
        let frame = (
            start + Duration::from_secs(offset),
            r#"{"v":1,"snapshot":{"cpu_pct":4}}"#.into(),
        );
        run(&mut b, &mut node, start, T0, offset, 1, false, Some(&frame));
        let sent = node.take();
        assert_eq!(sent.len(), 1);
        let Some(Message::Frame(text)) = wire::parse(&sent[0].1) else {
            panic!("expected frame")
        };
        let data: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(data["snapshot"]["cpu_pct"], 4);
        if offset == 0 {
            assert_eq!(data["activity"]["active"], 7);
        } else {
            assert!(data.get("activity").is_none());
        }
        assert!(!text.contains("private"));
    }
    handle.join().unwrap();
}
