//! FR1 and FR3: no relay connection while the node is held or has
//! federation egress off, and subscriptions within one poll interval of the
//! release (a counting listener stands in for the relay). FR6: two nodes
//! and an in-process relay, with a backup, a stop and a restore of one of
//! them.

use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use stratum_controller::{restore_with_pods, verify_restore_and_record};
use stratum_federation::{server_config, RelayServer};
use stratum_node_core::{DidNostr, SignedEvent, UnixTime, DEFAULT_FEDERATION_KIND};

use crate::common::{
    admin, listing, pq_identity, write_0600, GateMode, GateSim, Node, PodStandIn, Volume, T0,
};
use crate::hold::{
    apply, audited, boot, inbox_rows, real_now, release, restored, trust, Egress, Held, Restore,
};
use crate::peer::{block_on, deliver, PeerSigner};

/// One poll interval of the federation workers, and the margin the tests
/// wait beyond it.
pub(crate) const POLL: Duration = Duration::from_secs(2);

/// A throwaway CA and a server certificate for `127.0.0.1`, made with the
/// `openssl` command as the relay's own tests do. Returns the CA file, the
/// certificate chain and the key.
pub(crate) fn make_certs(dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let ca_key = dir.join("ca.key");
    let ca_pem = dir.join("ca.pem");
    let srv_key = dir.join("srv.key");
    let srv_csr = dir.join("srv.csr");
    let srv_pem = dir.join("srv.pem");
    let ext = dir.join("ext.cnf");
    std::fs::write(&ext, "subjectAltName=IP:127.0.0.1\n").expect("extension file");
    let run = |args: &[&str]| {
        let status = Command::new("openssl")
            .args(args)
            .status()
            .expect("run openssl");
        assert!(status.success(), "openssl {args:?} failed");
    };
    let path = |p: &Path| p.to_str().expect("utf-8 path").to_owned();
    run(&[
        "req",
        "-x509",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:P-256",
        "-nodes",
        "-days",
        "1",
        "-subj",
        "/CN=stratum-test-ca",
        "-keyout",
        &path(&ca_key),
        "-out",
        &path(&ca_pem),
    ]);
    run(&[
        "req",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:P-256",
        "-nodes",
        "-subj",
        "/CN=127.0.0.1",
        "-keyout",
        &path(&srv_key),
        "-out",
        &path(&srv_csr),
    ]);
    run(&[
        "x509",
        "-req",
        "-in",
        &path(&srv_csr),
        "-CA",
        &path(&ca_pem),
        "-CAkey",
        &path(&ca_key),
        "-CAcreateserial",
        "-days",
        "1",
        "-extfile",
        &path(&ext),
        "-out",
        &path(&srv_pem),
    ]);
    (ca_pem, srv_pem, srv_key)
}

/// A TCP listener that counts the connections it accepts and either closes
/// them at once (`upstream` `None`) or forwards each to `upstream`.
struct Counting {
    addr: SocketAddr,
    count: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
}

impl Counting {
    fn start(upstream: Option<SocketAddr>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).expect("non-blocking");
        let addr = listener.local_addr().expect("address");
        let count = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (seen, halt) = (Arc::clone(&count), Arc::clone(&stop));
        std::thread::spawn(move || {
            while !halt.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((client, _)) => {
                        seen.fetch_add(1, Ordering::SeqCst);
                        if let Some(upstream) = upstream {
                            forward(client, upstream);
                        }
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        });
        Self { addr, count, stop }
    }

    fn url(&self) -> String {
        format!("wss://{}", self.addr)
    }

    fn connections(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }

    fn reset(&self) {
        self.count.store(0, Ordering::SeqCst);
    }
}

impl Drop for Counting {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// A TCP listener that counts the connections it accepts and holds each
/// open, silent, until [`Stalling::release`] closes those it has.
struct Stalling {
    addr: SocketAddr,
    held: Arc<Mutex<Vec<TcpStream>>>,
    count: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
}

impl Stalling {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).expect("non-blocking");
        let addr = listener.local_addr().expect("address");
        let held = Arc::new(Mutex::new(Vec::new()));
        let count = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (keep, seen, halt) = (Arc::clone(&held), Arc::clone(&count), Arc::clone(&stop));
        std::thread::spawn(move || {
            while !halt.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((client, _)) => {
                        keep.lock().expect("held").push(client);
                        seen.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        });
        Self {
            addr,
            held,
            count,
            stop,
        }
    }

    fn connections(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }

    fn release(&self) {
        self.held.lock().expect("held").clear();
    }
}

impl Drop for Stalling {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Copies bytes both ways between `client` and a fresh connection to
/// `upstream`, on two threads, until either side closes.
fn forward(client: TcpStream, upstream: SocketAddr) {
    let Ok(server) = TcpStream::connect(upstream) else {
        return;
    };
    client.set_nonblocking(false).expect("blocking");
    for (mut from, mut to) in [
        (
            client.try_clone().expect("clone"),
            server.try_clone().expect("clone"),
        ),
        (server, client),
    ] {
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while let Ok(n) = from.read(&mut buf) {
                if n == 0 || to.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            let _ = to.shutdown(std::net::Shutdown::Both);
        });
    }
}

/// Waits up to `limit` for `done`.
pub(crate) fn wait_for(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    done()
}

/// A CA file the nodes accept; nothing it vouches for is ever connected to.
fn ca_only(dir: &Path) -> PathBuf {
    make_certs(dir).0
}

/// FR1, FR3: a node that is held opens no relay connection, whatever its
/// peers and its egress setting; once released, it dials the peer's relay
/// within one poll interval. Positive control: the same node, released,
/// connects.
#[test]
fn fr1_fr3_a_held_node_dials_no_relay_and_a_released_one_does() {
    let certs = tempfile::tempdir().expect("temp dir");
    let relay = Counting::start(None);
    let s = Held::start(Egress::On, Some(ca_only(certs.path())));
    let peer = PeerSigner::start();
    trust(&s.node, peer.did, &relay.url());
    // The node that was running before the restart (not held, with the peer
    // already trusted) may have dialled the relay. The count is zeroed once
    // it is stopped and before the held node boots, so a dial the held node
    // makes at start-up is counted.
    let s = s.restart_restored_then(Restore::Step5, || relay.reset());
    assert!(restored(&s.node));
    std::thread::sleep(POLL * 3);
    assert_eq!(relay.connections(), 0, "no connection while held");

    let released = release(&s.node, &crate::common::op("release"));
    assert_eq!(released.status, 200, "release: {}", released.text());
    assert!(
        wait_for(POLL * 3, || relay.connections() > 0),
        "a connection within one poll interval of the release"
    );
}

/// FR1: with `federation.egress_enabled` off, and not held, the node opens
/// no relay connection (a relay subscription is an outbound connection);
/// when egress goes on it dials, and when it goes off again the
/// subscription is closed and no new one opens.
#[test]
fn fr1_a_node_with_egress_off_dials_no_relay() {
    let certs = tempfile::tempdir().expect("temp dir");
    let relay = Counting::start(None);
    let s = Held::start(Egress::Off, Some(ca_only(certs.path())));
    let peer = PeerSigner::start();
    trust(&s.node, peer.did, &relay.url());
    // The peer was added with egress off; give the workers their turns.
    std::thread::sleep(POLL * 3);
    assert_eq!(relay.connections(), 0, "no connection with egress off");

    apply(
        &s.node,
        &[json!({"path": "federation.egress_enabled", "value": true})],
    );
    assert!(
        wait_for(POLL * 3, || relay.connections() > 0),
        "egress on: it dials (positive control)"
    );

    apply(
        &s.node,
        &[json!({"path": "federation.egress_enabled", "value": false})],
    );
    std::thread::sleep(POLL * 2);
    let settled = relay.connections();
    std::thread::sleep(POLL * 3);
    assert_eq!(
        relay.connections(),
        settled,
        "egress off again: no further connection"
    );
}

/// Takes a backup through a stand-in gate; returns its directory.
fn backup(node: &Node, volume: &Volume) -> PathBuf {
    let gate = GateSim::start(
        node.gate.clone(),
        GateMode::Drains {
            hold: Duration::ZERO,
        },
    );
    gate.wait_connected();
    let before = listing(&volume.backups);
    let created = node.admin_post(
        &admin(),
        "/api/v1/backup",
        json!({"node": node.did.to_string(), "operation_id": crate::common::op("backup")})
            .to_string()
            .as_bytes(),
    );
    assert_eq!(created.status, 200, "backup: {}", created.text());
    drop(gate);
    let name = listing(&volume.backups)
        .into_iter()
        .find(|name| !before.contains(name))
        .expect("a new backup");
    volume.backups.join(name)
}

/// Sends `content` from `node` to `peer` through the administrator route.
pub(crate) fn send(node: &Node, peer: DidNostr, content: &str) {
    let sent = node.admin_post(
        &admin(),
        "/api/v1/federation/messages",
        json!({
            "node": node.did.to_string(),
            "peer": peer.to_string(),
            "kind": DEFAULT_FEDERATION_KIND,
            "content": content,
            "operation_id": crate::common::op("send"),
        })
        .to_string()
        .as_bytes(),
    );
    assert_eq!(sent.status, 202, "send: {}", sent.text());
}

pub(crate) fn inbox_has(node: &Node, content: &str) -> bool {
    node.store()
        .federation_inbox(100)
        .expect("inbox")
        .iter()
        .any(|row| row.content == content)
}

/// Restores `backup` onto a fresh volume as the node `did`, starts its
/// signer and then the node (with the federation CA `ca`), and returns the
/// volume and pod stand-in that must outlive it, and the node.
fn restore_and_start(
    backup: &Path,
    identity: &str,
    did: DidNostr,
    ca: &PathBuf,
) -> (Volume, PodStandIn, Node) {
    let mut target = Volume::new_empty();
    let identity_file = target.dir.path().join("identity");
    write_0600(&identity_file, identity);
    restore_with_pods(
        backup,
        &target.state,
        &target.keys,
        Some(&target.pods),
        &identity_file,
        &identity_file,
        &did,
        UnixTime::from_secs(T0 + 1000),
    )
    .expect("restore");
    target.start_signer();
    let (_, recorded) = verify_restore_and_record(
        &target.state,
        &target.signer_admin,
        &did,
        backup,
        Some(&target.pods),
        UnixTime::from_secs(T0 + 1001),
    )
    .expect("verify-restore");
    assert!(recorded.is_some(), "the pass is recorded");
    let pod = PodStandIn::start(target.pods.clone());
    let node = boot(&target, &pod, Some(ca));
    (target, pod, node)
}

/// While `a` is held: `b` sends to it, `a` stays off the relay (`path`
/// counts every connection `a` makes), takes nothing and queues nothing.
fn assert_quiet_while_held(a: &Node, b: &Node, path: &Counting) {
    send(b, a.did, "while A is held");
    assert!(
        wait_for(Duration::from_secs(10), || !b
            .store()
            .federation_outbox(10)
            .expect("outbox")
            .iter()
            .any(|row| row.state.as_str() == "queued")),
        "B's message reached the relay"
    );
    std::thread::sleep(POLL * 3);
    assert_eq!(path.connections(), 0, "the relay sees no connection from A");
    assert_eq!(inbox_rows(a), 0, "A takes nothing while held");
    assert_eq!(
        audited(a, "federation.message_received").len(),
        0,
        "nothing is audited as received"
    );
    let refused = a.admin_post(
        &admin(),
        "/api/v1/federation/messages",
        json!({
            "node": a.did.to_string(),
            "peer": b.did.to_string(),
            "kind": DEFAULT_FEDERATION_KIND,
            "content": "must not be queued",
            "operation_id": crate::common::op("send"),
        })
        .to_string()
        .as_bytes(),
    );
    assert_eq!(refused.status, 403, "A queues nothing while held");
}

/// FR6: nodes A and B on an in-process relay. A is backed up, stopped and
/// restored. While A is held the relay (behind a counting forwarder that
/// only A uses) sees no connection from A, and what B sends waits at the
/// relay. After the release, A takes what waited, A's new message is
/// accepted by B, and a wrap captured before the backup, delivered to B
/// again, is refused by B's deduplication.
#[test]
fn fr6_a_restored_node_stays_off_the_relay_until_released() {
    let certs = tempfile::tempdir().expect("temp dir");
    let (ca, cert, key) = make_certs(certs.path());
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let relay = rt
        .block_on(RelayServer::start(
            "127.0.0.1:0".parse().expect("address"),
            server_config(&cert, &key).expect("server config"),
        ))
        .expect("relay");
    let relay_url = format!("wss://{}", relay.local_addr());
    // Only A reaches the relay through this forwarder.
    let a_path = Counting::start(Some(relay.local_addr()));

    let (identity, recipient) = pq_identity();
    let a = Held::start_with(
        Egress::On,
        Some(ca.clone()),
        &[json!({"path": "backup.age_recipients", "value": [&recipient]})],
    );
    a.volume
        .set_signer_recipients(std::slice::from_ref(&recipient));
    let b = Held::start(Egress::On, Some(ca.clone()));
    trust(&a.node, b.node.did, &a_path.url());
    trust(&b.node, a.node.did, &relay_url);

    // Live: A to B, through the relay.
    send(&a.node, b.node.did, "before the backup");
    assert!(
        wait_for(Duration::from_secs(20), || inbox_has(
            &b.node,
            "before the backup"
        )),
        "B receives A's message through the relay"
    );
    assert!(
        a_path.connections() > 0,
        "positive control: A used the relay"
    );
    let captured: SignedEvent = {
        let outbox = a.node.store().federation_outbox(10).expect("outbox");
        assert_eq!(outbox.len(), 1);
        serde_json::from_str(&outbox[0].wrap_json).expect("wrap json")
    };

    // Back up A, stop it, restore it onto a fresh volume.
    let dir = backup(&a.node, &a.volume);
    let a_did = a.node.did;
    let Held { node, .. } = a;
    node.stop();
    // Zeroed after the original has stopped and before the restored node
    // boots, so a dial the held node makes at start-up is counted.
    a_path.reset();
    let (_target, _pod, a2) = restore_and_start(&dir, &identity, a_did, &ca);
    assert_eq!(a2.did, a_did, "the restored node is the same identity");
    assert!(restored(&a2), "held after the restore");

    // Held: B sends to A; A stays off the relay and takes nothing.
    assert_quiet_while_held(&a2, &b.node, &a_path);

    // Release.
    a2.clock.set(real_now());
    let released = release(&a2, &crate::common::op("release"));
    assert_eq!(released.status, 200, "release: {}", released.text());
    assert!(
        wait_for(Duration::from_secs(20), || inbox_has(
            &a2,
            "while A is held"
        )),
        "A takes what waited at the relay once released"
    );
    assert!(a_path.connections() > 0, "A uses the relay again");

    // A's new message is accepted by B.
    send(&a2, b.node.did, "after the release");
    assert!(
        wait_for(Duration::from_secs(20), || inbox_has(
            &b.node,
            "after the release"
        )),
        "B accepts A's new message"
    );

    // A wrap captured before the backup, delivered again, is refused.
    let rows = inbox_rows(&b.node);
    deliver(&b.node, &captured);
    block_on(async {});
    assert_eq!(
        inbox_rows(&b.node),
        rows,
        "B's deduplication refuses the replay"
    );

    drop(a2);
    rt.block_on(relay.shutdown());
}

/// Trusts `peer` for sending only, so the node opens no subscription to
/// `relay` and every connection there is a message being sent.
fn trust_outbound(node: &Node, peer: DidNostr, relay: SocketAddr) {
    let added = node.admin_post(
        &admin(),
        "/api/v1/federation/peers",
        json!({
            "node": node.did.to_string(),
            "peer": peer.to_string(),
            "relay_url": format!("wss://{relay}"),
            "directions": "outbound",
            "allowed_kinds": [DEFAULT_FEDERATION_KIND],
            "operation_id": crate::common::op("peer"),
        })
        .to_string()
        .as_bytes(),
    );
    assert_eq!(added.status, 200, "add peer: {}", added.text());
}

/// D07: a peer withdrawn while the worker is part-way through a batch is
/// sent nothing more from it, and the administrator reads each cancelled
/// message as `failed` with the reason. Positive control: the other peer's
/// message in the same batch is still tried.
#[test]
fn d07_a_withdrawal_cancels_the_rest_of_a_batch_and_tells_the_sender() {
    let certs = tempfile::tempdir().expect("temp dir");
    let relay = Stalling::start();
    let s = Held::start(Egress::On, Some(ca_only(certs.path())));
    let (gone, kept) = (PeerSigner::start(), PeerSigner::start());
    trust_outbound(&s.node, gone.did, relay.addr);
    trust_outbound(&s.node, kept.did, relay.addr);

    // The first message holds the worker while the next three queue up.
    send(&s.node, gone.did, "one");
    assert!(
        wait_for(POLL * 3, || relay.connections() == 1),
        "the first message is being sent"
    );
    send(&s.node, gone.did, "two");
    send(&s.node, gone.did, "three");
    send(&s.node, kept.did, "for the other peer");
    relay.release();
    assert!(
        wait_for(POLL * 3, || relay.connections() == 2),
        "the batch of three has begun"
    );

    let withdrawn = s.node.admin_post(
        &admin(),
        &format!("/api/v1/federation/peers/{}/withdraw", gone.did),
        json!({
            "node": s.node.did.to_string(),
            "peer": gone.did.to_string(),
            "operation_id": crate::common::op("withdraw"),
        })
        .to_string()
        .as_bytes(),
    );
    assert_eq!(withdrawn.status, 200, "withdraw: {}", withdrawn.text());

    let tried = || {
        relay.release();
        s.node
            .store()
            .federation_outbox(10)
            .expect("outbox")
            .iter()
            .any(|row| row.peer == kept.did && row.attempts > 0)
    };
    assert!(
        wait_for(POLL * 5, tried),
        "the other peer's message is tried"
    );
    std::thread::sleep(POLL * 2);
    // "one", then at most one of the withdrawn peer's two (the one being
    // sent at the withdrawal), then the other peer's.
    assert!(
        relay.connections() <= 3,
        "{} connections: the withdrawn peer was sent more",
        relay.connections()
    );

    let listed = s
        .node
        .admin_get(&admin(), "/api/v1/federation/messages")
        .json();
    let rows = listed["outbox"].as_array().expect("outbox");
    assert_eq!(rows.len(), 4);
    for row in rows {
        if row["peer"] == json!(gone.did.to_string()) {
            assert_eq!(row["state"], "failed", "{row}");
            assert_eq!(row["last_error"], "peer withdrawn before delivery", "{row}");
        } else {
            assert_eq!(row["state"], "queued", "{row}");
        }
    }
}
