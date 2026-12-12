//! Step 3b-3 tests for the findings of the correctness review of the slot
//! state machine (`docs/expectations/step-3b3-code-review-correctness.md`,
//! F1 to F7). Each test is named for its finding and failed before the
//! fix it evidences.
//!
//! The nodes and helpers are those of [`crate::slots`] and [`crate::api`].
//! A "restored store" is reached the way a restore reaches it: the store
//! holds what an earlier moment recorded, the runner's slots show what
//! happened since, and the controller is stopped and started again on
//! that store, so its first reading of the runner is the one that
//! finds the difference.

use std::io::{Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use stratum_store::{Actor, JobState, LeaseState, QuarantineCause, ResultKind, SlotState};
use stratum_work_wire::runner::{ContainerList, Info, SlotProblem};
use stratum_work_wire::testing::{ReserveBehaviour, RunnerCall, WipeBehaviour};

use crate::api::{member_release_path, member_wipe_path, post, purged, slot_wipe_path, wipes};
use crate::common::{admin, invite, op, send_tcp, tenant_a, tenant_b, Node};
use crate::slots::{
    approved, audit_count, change_slot, consent, consent_as, creates, facts, generation, install,
    installed_on, job, kick, leases, marker, member_action, reserves,
    restarted_with_the_runner_down, row, run, runner_marker, slot, slot_node, wait_for,
    wait_kicking, USABLE,
};
use crate::support::WorkNode;

fn reinstate_path(slot: &str) -> String {
    format!("/api/v1/workspace/slots/{slot}/reinstate")
}

/// Suspends, removes and purges `member` as [`purged`] does, and deletes
/// the member's pod data from the test's own pod directory as `stratumd
/// purge` does, so that an invitation is refused or accepted for the
/// workspace alone. Returns the generation that was purged.
fn purged_with_its_pod_data(work: &WorkNode, member: &stratum_node_core::NostrSecretKey) -> u64 {
    let generation = purged(&work.node, member);
    let pk = member.public().to_hex();
    let pods = work.volume.pods.join("pods");
    let dotted = format!("{pk}.");
    for entry in std::fs::read_dir(&pods).expect("the pods directory") {
        let entry = entry.expect("an entry");
        let name = entry.file_name().to_string_lossy().into_owned();
        if name != pk && !name.starts_with(&dotted) {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            std::fs::remove_dir_all(&path).expect("remove the pod directory");
        } else {
            std::fs::remove_file(&path).expect("remove a pod sidecar");
        }
    }
    generation
}

/// Lets a few slot passes run: for asserting that something did **not**
/// happen (no slot reserved, no row changed).
fn let_passes_run(node: &Node) {
    for _ in 0..3 {
        kick(node);
        std::thread::sleep(Duration::from_millis(400));
    }
}

/// F1 (high). A create is refused `workspace_mismatch` for `not_mounted`
/// (the host unmounted the slot, or mounted it late), and the runner
/// cannot be read again just then. Before, that one failed read
/// quarantined the slot with its owner cleared and no identity in the
/// reason: it could only be wiped, and the owner was given a second slot.
/// Now nothing is quarantined on a refusal alone. The job still fails
/// uncounted; the row stays `assigned`; the next reconcile that reads the
/// runner quarantines it with its owner kept; and once the slot is
/// mounted again the administrator reinstates it.
#[test]
fn e3b_28_f1_a_refused_create_with_the_runner_unreadable_leaves_the_slot_assigned() {
    let work = slot_node(vec![slot("slot0"), slot("slot1")]);
    let node = &work.node;
    let a = tenant_a().public();
    let application = approved(&work, 0xab, "write");
    let created = installed_on(node, &tenant_a(), &application, "write", "slot0");
    let generation_a = generation(node, a);

    // The lease is claimed and waits for the proxy to hold it; the test
    // decides when the create is sent by polling.
    let mut proxy = work.scripted_proxy(1);
    let id = run(node, &tenant_a(), &created.id, 1);
    wait_for("the claim", || {
        leases(node, &id)
            .iter()
            .any(|l| l.state() == LeaseState::Claimed)
    });
    // From here the runner's `info` is no reading of this node (it
    // answers for another one, as a runner being replaced does), so no
    // slot pass runs either; and the slot is no longer mounted.
    work.runner.set_node(tenant_b().public());
    change_slot(&work.runner, "slot0", |s| {
        s.problem = Some(SlotProblem::NotMounted);
    });
    wait_for("the job to fail", || {
        let _ = proxy.poll(0);
        job(node, &id).state() == JobState::Failed
    });

    let failed = job(node, &id);
    assert_eq!(failed.outcome(), Some(ResultKind::WorkspaceUnavailable));
    assert_eq!(failed.attempts(), 0, "the attempt is not counted");
    assert_eq!(
        leases(node, &id).pop().map(|l| l.state()),
        Some(LeaseState::Expired),
        "the lease expired"
    );
    let sent = creates(&work.runner);
    assert_eq!(sent.len(), 1, "one create, refused");
    assert_eq!(
        sent[0].mount.as_ref().map(|m| m.slot.as_str()),
        Some("slot0"),
        "it asked for the owner's slot"
    );
    assert_eq!(
        facts(node, "slot0"),
        (SlotState::Assigned, Some((a, generation_a)), None),
        "the row is left assigned to its owner: nothing shows whose data it is"
    );
    assert_eq!(
        audit_count(node, "workspace.quarantined"),
        0,
        "nothing was quarantined on the refusal alone"
    );
    assert_eq!(
        facts(node, "slot1"),
        (SlotState::Free, None, None),
        "and the owner was given no second slot"
    );

    // The runner answers for this node again: the reconcile reads the
    // slot under its own marker, not mounted, and keeps the owner.
    work.runner.set_node(node.did);
    wait_kicking(node, "the reconcile to quarantine the slot", || {
        facts(node, "slot0").0 == SlotState::Quarantined
    });
    assert_eq!(
        facts(node, "slot0"),
        (
            SlotState::Quarantined,
            Some((a, generation_a)),
            Some(QuarantineCause::NotMounted)
        ),
        "quarantined with its owner kept, for the fault the runner shows"
    );

    // Mounted again: the reinstate plan §4.1 row 5 exists for.
    change_slot(&work.runner, "slot0", |s| s.problem = None);
    let r = post(
        node,
        &reinstate_path("slot0"),
        &json!({"operation_id": op("reinstate")}),
    );
    assert_eq!(r.status, 200, "reinstate: {}", r.text());
    assert_eq!(
        facts(node, "slot0"),
        (SlotState::Assigned, Some((a, generation_a)), None),
        "the member's slot is back, its data never wiped"
    );
}

/// F2 (and F7's "reinstate in the F2 case" and "restart on a restored
/// store"). The review's restore sequence with three slots: live, B's
/// consent reserved slot1, the runner refused it `not_empty`, slot2 was
/// assigned instead and holds B's marker and data. The store is restored
/// from before that finished: slot1 `reserved` for B, slot2 and slot3
/// `free`. The controller starts on that store.
///
/// Before: the first pass quarantined slot1 and reserved slot3 for B,
/// quarantined slot2, and `workspace reinstate slot2` was then refused
/// for ever because B held slot3; B's data could only be wiped. Now no
/// slot is reserved for B while a marker or a quarantine names B's
/// generation, B waits without a slot, and the reinstate returns slot2
/// with its data.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "the review's restore sequence, read top to bottom"
)]
fn e3b_28_f2_no_replacement_is_reserved_while_a_marker_names_the_owner_and_reinstate_works() {
    let work = slot_node(vec![slot("slot1"), slot("slot2"), slot("slot3")]);
    let b = tenant_b().public();
    let generation_b = generation(&work.node, b);
    let application = approved(&work, 0xab, "write");

    // The backup's moment: B's consent has reserved slot1 and the runner
    // has not answered the reserve.
    work.runner.set_reserve(ReserveBehaviour::Down);
    let created = install(&work.node, &tenant_b(), &application, "write");
    let operation = op("consent");
    let r = consent_as(&work.node, &tenant_b(), &created, &operation);
    assert_eq!(
        (r.status, r.code().as_str()),
        (503, "runner_unavailable"),
        "{}",
        r.text()
    );
    assert_eq!(
        facts(&work.node, "slot1"),
        (SlotState::Reserved, Some((b, generation_b)), None),
        "the restored store: slot1 reserved for B"
    );

    // What happened after the backup, as the runner shows it: slot1 is
    // not empty, slot2 carries B's marker. The controller starts again
    // on the restored store with the runner not yet read.
    let (node, runner, _pod, volume) = restarted_with_the_runner_down(work);
    change_slot(&runner, "slot2", |s| {
        s.marker = Some(marker(b, generation_b));
    });
    runner.set_reserve(ReserveBehaviour::Mismatch("not_empty"));
    let _ = runner.take_calls();

    // Before the first reading since the start the consent's resend is
    // answered as an unreachable runner is, never with a slot.
    let r = consent_as(&node, &tenant_b(), &created, &operation);
    assert_eq!(
        (r.status, r.code().as_str()),
        (503, "runner_unavailable"),
        "before the first read: {}",
        r.text()
    );

    runner.come_up();
    wait_kicking(&node, "slot1 and slot2 to be quarantined", || {
        facts(&node, "slot1").0 == SlotState::Quarantined
            && facts(&node, "slot2").0 == SlotState::Quarantined
    });
    assert_eq!(
        facts(&node, "slot1"),
        (
            SlotState::Quarantined,
            None,
            Some(QuarantineCause::NotEmpty)
        ),
        "slot1 failed its emptiness check"
    );
    assert_eq!(
        row(&node, "slot1").quarantine().and_then(|q| q.marker),
        None,
        "a slot the runner refused to make B's names nobody"
    );
    let second = row(&node, "slot2");
    assert_eq!(
        (
            second.owner(),
            second.quarantine().map(|q| q.cause),
            second
                .quarantine()
                .and_then(|q| q.marker)
                .map(|m| (m.owner, m.generation))
        ),
        (
            None,
            Some(QuarantineCause::MarkerOnFreeSlot),
            Some((b, generation_b))
        ),
        "slot2 is quarantined naming B's generation"
    );

    // The runner would now accept any reserve. B is still given nothing.
    runner.set_reserve(ReserveBehaviour::Ok);
    let_passes_run(&node);
    assert_eq!(
        facts(&node, "slot3"),
        (SlotState::Free, None, None),
        "slot3 was never reserved for B"
    );
    assert!(
        reserves(&runner).iter().all(|(slot, ..)| slot != "slot3"),
        "and the runner was never asked to reserve it: {:?}",
        reserves(&runner)
    );
    assert_eq!(
        node.store()
            .workspace_slot_of(b, generation_b)
            .expect("read"),
        None,
        "B holds no slot while slot2 names it"
    );
    assert_eq!(runner_marker(&runner, "slot3"), None, "no marker written");
    // The consent stands, without a slot; a further workspace consent of
    // B's is refused with nothing reserved.
    let r = consent_as(&node, &tenant_b(), &created, &operation);
    assert_eq!(
        (r.status, r.json()),
        (200, json!({"state": "active", "workspace": null})),
        "the resend: {}",
        r.text()
    );
    let another = install(&node, &tenant_b(), &application, "write");
    let r = consent(&node, &tenant_b(), &another);
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "workspace_unavailable"),
        "{}",
        r.text()
    );
    assert_eq!(facts(&node, "slot3").0, SlotState::Free, "still free");

    // The administrator reads the marker and reinstates slot2 to B.
    let r = post(
        &node,
        &reinstate_path("slot2"),
        &json!({"operation_id": op("reinstate")}),
    );
    assert_eq!(
        (r.status, r.json()),
        (
            200,
            json!({"slot": "slot2", "state": "assigned", "owner": b.to_string(), "generation": generation_b})
        ),
        "reinstate: {}",
        r.text()
    );
    assert_eq!(
        facts(&node, "slot2"),
        (SlotState::Assigned, Some((b, generation_b)), None),
        "B has its slot and its data back"
    );
    wait_kicking(&node, "the consent to answer with the slot", || {
        consent_as(&node, &tenant_b(), &created, &operation).json()["workspace"]["slot"] == "slot2"
    });
    // And B's job mounts it.
    let mut proxy = stratum_work_wire::testing::ScriptedProxy::new(
        crate::support::proxy_dir(&volume).join(stratum_controller::PROXY_SOCKET_NAME),
        stratum_work_wire::BootId::from_bytes([1; 16]),
    );
    proxy.poll(0).expect("the proxy polls");
    let id = run(&node, &tenant_b(), &created.id, 1);
    wait_for("B's job to be created", || {
        let _ = proxy.poll(0);
        creates(&runner).iter().any(|c| c.owner == b)
    });
    assert_eq!(
        creates(&runner)
            .iter()
            .find(|c| c.owner == b)
            .and_then(|c| c.mount.as_ref().map(|m| m.slot.clone())),
        Some("slot2".to_owned()),
        "the reinstated slot is mounted"
    );
    assert_ne!(job(&node, &id).state(), JobState::Failed, "the job runs");
}

/// F3. An assigned slot's marker becomes unreadable. The quarantine
/// clears the owner column, and before it left `"marker": null`: the
/// store kept no trace of whose slot it was, purge moved nothing, and the
/// key was invited again while its old slot was quarantined (E3b.29).
/// Now the reason names the owner and generation the row held: the owner
/// is given no second slot, and after its removal and purge the key is
/// refused `workspace_present` until the slot is wiped.
#[test]
fn e3b_29_f3_an_unreadable_marker_keeps_the_former_owner_and_the_key_is_not_readmitted() {
    let work = slot_node(vec![slot("slot0"), slot("slot1")]);
    let node = &work.node;
    let a = tenant_a().public();
    let application = approved(&work, 0xab, "write");
    installed_on(node, &tenant_a(), &application, "write", "slot0");
    let generation_a = generation(node, a);

    change_slot(&work.runner, "slot0", |s| {
        s.marker = None;
        s.problem = Some(SlotProblem::MarkerUnreadable);
    });
    wait_kicking(node, "the slot to be quarantined", || {
        facts(node, "slot0").0 == SlotState::Quarantined
    });
    let quarantined = row(node, "slot0");
    assert_eq!(
        (
            quarantined.owner(),
            quarantined.quarantine().map(|q| q.cause)
        ),
        (None, Some(QuarantineCause::MarkerUnreadable)),
        "the owner column is cleared"
    );
    assert_eq!(
        quarantined
            .quarantine()
            .and_then(|q| q.marker)
            .map(|m| (m.owner, m.generation)),
        Some((a, generation_a)),
        "the reason names the owner and generation the row held"
    );
    let_passes_run(node);
    assert_eq!(
        facts(node, "slot1"),
        (SlotState::Free, None, None),
        "the owner is given no second slot while its old one names it"
    );

    // Removed and purged: nothing waits for a wipe, yet the key is still
    // named and is not invited again.
    purged_with_its_pod_data(&work, &tenant_a());
    assert_eq!(
        facts(node, "slot0").0,
        SlotState::Quarantined,
        "the purge leaves the quarantine as it is"
    );
    let before = node.audit_len();
    let r = invite(node, &a, None);
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "workspace_present"),
        "{}",
        r.text()
    );
    assert_eq!(node.audit_len(), before, "the refusal wrote nothing");

    // Wiped by its slot (it names A, who is no longer a member): the key
    // may come back.
    let r = post(
        node,
        &slot_wipe_path("slot0"),
        &json!({"operation_id": op("wipe"), "quarantined": true}),
    );
    assert_eq!(r.status, 200, "wipe: {}", r.text());
    let r = invite(node, &a, None);
    assert_eq!(r.status, 200, "invited once wiped: {}", r.text());
}

/// A minimal `runner.sock` server that answers `GET /v1/info` and
/// `GET /v1/containers` at once and never answers a reserve: it holds the
/// connection open. For the shutdown test, which needs a reserve that is
/// outstanding while every other call is quick.
struct StallingRunner {
    stop: Arc<AtomicBool>,
    reserves: Arc<AtomicUsize>,
    socket: std::path::PathBuf,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl StallingRunner {
    fn start(socket: &Path, info: &Info) -> Self {
        let listener = UnixListener::bind(socket).expect("bind the stalling runner");
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let reserves = Arc::new(AtomicUsize::new(0));
        let info = serde_json::to_vec(info).expect("info");
        let list = serde_json::to_vec(&ContainerList {
            containers: Vec::new(),
            workspaces: Vec::new(),
        })
        .expect("list");
        let thread = {
            let stop = Arc::clone(&stop);
            let reserves = Arc::clone(&reserves);
            std::thread::spawn(move || {
                // Connections of held reserves, kept open until the end.
                let mut held = Vec::new();
                while !stop.load(Ordering::SeqCst) {
                    let Ok((mut stream, _)) = listener.accept() else {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    };
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let Some(line) = request_line(&mut stream) else {
                        continue;
                    };
                    if line.starts_with("GET /v1/info") {
                        answer(&mut stream, 200, &info);
                    } else if line.starts_with("GET /v1/containers") {
                        answer(&mut stream, 200, &list);
                    } else if line.contains("/reserve") {
                        reserves.fetch_add(1, Ordering::SeqCst);
                        held.push(stream);
                    } else {
                        answer(
                            &mut stream,
                            404,
                            br#"{"error":{"code":"not_found","message":"no such route"}}"#,
                        );
                    }
                }
            })
        };
        Self {
            stop,
            reserves,
            socket: socket.to_path_buf(),
            thread: Some(thread),
        }
    }

    /// How many reserves have arrived (none was answered).
    fn reserves(&self) -> usize {
        self.reserves.load(Ordering::SeqCst)
    }
}

impl Drop for StallingRunner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = std::fs::remove_file(&self.socket);
    }
}

/// Reads one request (head and `Content-Length` body) and returns its
/// request line.
fn request_line(stream: &mut UnixStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let length = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buf.len() < head_end + length {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    head.lines().next().map(str::to_owned)
}

fn answer(stream: &mut UnixStream, status: u16, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status} Stalling\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
}

/// A node whose `slot0` is `reserved` for tenant A, its scripted runner
/// replaced by one that answers `info` at once and holds every reserve,
/// with the slot pass's reserve already out at that runner. Returns the
/// node, the stalling runner, what must outlive them, and A's generation.
fn node_with_a_reserve_outstanding() -> (
    Node,
    StallingRunner,
    (crate::common::PodStandIn, crate::common::Volume),
    u64,
) {
    let work = slot_node(vec![slot("slot0")]);
    let a = tenant_a().public();
    let generation_a = generation(&work.node, a);
    let application = approved(&work, 0xab, "write");
    work.runner.set_reserve(ReserveBehaviour::Down);
    let created = install(&work.node, &tenant_a(), &application, "write");
    let r = consent(&work.node, &tenant_a(), &created);
    assert_eq!(r.status, 503, "the reservation waits: {}", r.text());
    assert_eq!(
        facts(&work.node, "slot0"),
        (SlotState::Reserved, Some((a, generation_a)), None),
        "the consent left slot0 reserved for A"
    );
    let info = work.runner.client().info().expect("the runner's info");
    let WorkNode {
        node,
        runner,
        pod,
        volume,
    } = work;
    let socket = runner.socket().to_path_buf();
    drop(runner);
    let stalled = StallingRunner::start(&socket, &info);
    wait_kicking(&node, "the slot pass's reserve to reach the runner", || {
        stalled.reserves() > 0
    });
    (node, stalled, (pod, volume), generation_a)
}

/// F4, shutdown. The slot pass used to wait at shutdown for the runner's
/// `reserve` (up to 90 s), once per slot it tried, so a stop, and with it
/// a restore, could wait minutes. Now the wait for a reserve ends when
/// shutdown begins. With a reserve outstanding at a runner that never
/// answers it, the server stops within seconds, and nothing was recorded
/// for the unanswered reserve: the row is still `reserved`, which the
/// next start's reconcile finishes.
#[test]
fn e3b_28_f4_shutdown_returns_promptly_while_a_reserve_is_outstanding() {
    let (node, stalled, _kept, generation_a) = node_with_a_reserve_outstanding();
    let a = tenant_a().public();
    let state = node.state.clone();

    let began = Instant::now();
    node.stop();
    let took = began.elapsed();
    assert!(
        took < Duration::from_secs(10),
        "shutdown waited {took:?} for a reserve the runner never answered (its timeout is 90 s)"
    );
    assert!(stalled.reserves() > 0, "the reserve was out the whole time");
    let store = stratum_store::Store::open(state.join("stratum.db")).expect("open the store");
    let after = store
        .workspace_slot("slot0")
        .expect("read")
        .expect("the row");
    assert_eq!(
        (after.state(), after.owner().zip(after.generation())),
        (SlotState::Reserved, Some((a, generation_a))),
        "nothing was recorded for the unanswered reserve"
    );
}

/// F4, locks. The slot pass used to hold the owner's lock and the slot
/// lock across the runner's `reserve`, so for up to 90 s every slot route
/// and every consent of that owner waited behind it; the plan bounds a
/// runner call under those locks at the 10 s of an `info` read. Now the
/// reserve is made with neither lock held. While one is outstanding, the
/// slot list and a reinstate (which takes the owner's lock and the slot
/// lock) are answered at once.
#[test]
fn e3b_28_f4_no_lock_is_held_while_a_reserve_is_outstanding() {
    let (node, stalled, _kept, _generation) = node_with_a_reserve_outstanding();

    let began = Instant::now();
    let r = node.admin_get(&admin(), "/api/v1/workspace/slots");
    assert_eq!(r.status, 200, "list: {}", r.text());
    let r = post(
        &node,
        &reinstate_path("slot0"),
        &json!({"operation_id": op("reinstate")}),
    );
    assert_eq!(
        r.status,
        409,
        "a reserved slot is not reinstated: {}",
        r.text()
    );
    let took = began.elapsed();
    assert!(
        took < Duration::from_secs(3),
        "slot routes waited {took:?} behind the outstanding reserve"
    );
    assert!(stalled.reserves() > 0, "the reserve was out the whole time");
    node.stop();
}

/// Finding 12 (E3b.38). The release moves a `reserved` row to
/// `wipe_pending`, which the reservation in flight assumed nothing could do.
/// While the slot's reserve is out at the runner the release is refused 409
/// `conflict`, nothing moves and nothing is written; the member's slot is
/// still reserved for it.
#[test]
fn e3b_38_f12_a_release_is_refused_while_a_reservation_of_the_slot_is_out() {
    let (node, stalled, _kept, generation_a) = node_with_a_reserve_outstanding();
    let a = tenant_a().public();
    let r = member_action(&node, &tenant_a(), "suspend");
    assert_eq!(r.status, 200, "suspend: {}", r.text());
    let r = post(
        &node,
        &format!("/api/v1/members/{}/remove", a.to_hex()),
        &json!({"operation_id": op("remove"), "require_archive": false}),
    );
    assert_eq!(r.status, 200, "remove: {}", r.text());

    let audit = node.audit_len();
    let r = post(
        &node,
        &member_release_path(a),
        &json!({"operation_id": op("release")}),
    );
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "conflict"),
        "{}",
        r.text()
    );
    assert_eq!(
        facts(&node, "slot0"),
        (SlotState::Reserved, Some((a, generation_a)), None),
        "the row stayed reserved"
    );
    assert_eq!(node.audit_len(), audit, "nothing was written");
    assert!(stalled.reserves() > 0, "the reserve was out the whole time");
    node.stop();
}

/// F5 (E3b.30), with F3's wipe case. A wipe the runner refuses for the
/// slot's marker quarantines the slot. Before, that record carried the
/// administrator as actor and no operation. Now it carries the wipe's
/// operation ID and event. The runner shows no marker it can read, so the
/// reason names the owner the slot waited to be wiped for, and that key
/// is still refused an invitation.
#[test]
fn e3b_30_f5_a_quarantine_from_a_refused_wipe_is_recorded_with_the_wipes_operation() {
    let work = slot_node(vec![slot("slot0"), slot("slot1")]);
    let node = &work.node;
    let a = tenant_a().public();
    let application = approved(&work, 0xab, "write");
    installed_on(node, &tenant_a(), &application, "write", "slot0");
    let purged_generation = purged_with_its_pod_data(&work, &tenant_a());
    assert_eq!(facts(node, "slot0").0, SlotState::WipePending);

    change_slot(&work.runner, "slot0", |s| {
        s.marker = None;
        s.problem = Some(SlotProblem::MarkerUnreadable);
    });
    work.runner.set_wipe(WipeBehaviour::Mismatch);
    let operation = op("wipe");
    let r = post(
        node,
        &member_wipe_path(a),
        &json!({"operation_id": operation}),
    );
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "workspace_mismatch"),
        "{}",
        r.text()
    );

    let quarantined = row(node, "slot0");
    assert_eq!(
        (quarantined.state(), quarantined.owner()),
        (SlotState::Quarantined, None),
        "quarantined, owner cleared"
    );
    let record = node
        .store()
        .audit_entries(0, 1_000_000)
        .expect("audit")
        .into_iter()
        .map(|entry| entry.record().clone())
        .rfind(|record| record.action() == "workspace.quarantined")
        .expect("the quarantine's record");
    assert_eq!(
        record.actor(),
        Actor::Principal(admin().public()),
        "the administrator's act"
    );
    assert_eq!(
        record.detail().get("operation_id").map(String::as_str),
        Some(operation.as_str()),
        "the record carries the wipe's operation"
    );
    assert!(
        record.detail().contains_key("event_id"),
        "and the signed request: {:?}",
        record.detail()
    );
    assert_eq!(record.detail()["target"], "slot0");
    assert_eq!(record.detail()["generation"], purged_generation.to_string());

    // F3's wipe case: no marker can be read, so the reason names whom
    // the row named, and the key stays refused.
    assert_eq!(
        quarantined
            .quarantine()
            .and_then(|q| q.marker)
            .map(|m| (m.owner, m.generation)),
        Some((a, purged_generation)),
        "no marker can be read: the reason names whom the row named"
    );
    let r = invite(node, &a, None);
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "workspace_present"),
        "the key is still named by its old slot: {}",
        r.text()
    );
}

/// F6. After a start (a restore is one), until the runner has been read
/// the controller cannot tell whether an `assigned` row still matches its
/// slot. Before, a consent's resend answered with the slot from the row
/// alone. Now it answers as it does when the runner is unreachable (503
/// `runner_unavailable`), and with the slot once a reading shows it sound
/// under the owner's marker.
#[test]
fn e3b_28_f6_a_consent_resend_before_the_first_read_since_start_answers_no_slot() {
    let work = slot_node(vec![slot("slot0")]);
    let application = approved(&work, 0xab, "write");
    let created = install(&work.node, &tenant_a(), &application, "write");
    let operation = op("consent");
    let granted =
        json!({"state": "active", "workspace": {"slot": "slot0", "usable_bytes": USABLE}});
    let r = consent_as(&work.node, &tenant_a(), &created, &operation);
    assert_eq!((r.status, r.json()), (200, granted.clone()), "{}", r.text());

    let (node, runner, _pod, _volume) = restarted_with_the_runner_down(work);
    let r = consent_as(&node, &tenant_a(), &created, &operation);
    assert_eq!(
        (r.status, r.code().as_str()),
        (503, "runner_unavailable"),
        "no slot is answered before the runner has been read: {}",
        r.text()
    );
    assert_eq!(
        facts(&node, "slot0").0,
        SlotState::Assigned,
        "the row is untouched"
    );

    runner.come_up();
    wait_kicking(&node, "the resend to answer with the slot", || {
        consent_as(&node, &tenant_a(), &created, &operation).status == 200
    });
    let r = consent_as(&node, &tenant_a(), &created, &operation);
    assert_eq!((r.status, r.json()), (200, granted), "{}", r.text());
}

/// F7 (restore case 2, the window the controller tests did not show). The
/// store assigns slot0 to A while its marker names B (the slot was wiped
/// and given away after the backup). A's job is claimed before any slot
/// pass has seen the marker, and its create asks to mount slot0. The
/// runner refuses it, no container is made, the job fails uncounted, and
/// the slot is quarantined naming B, never mounted into A's job.
#[test]
fn e3b_28_f7_a_job_launched_before_the_reconcile_sees_another_owners_marker_is_refused() {
    let work = slot_node(vec![slot("slot0")]);
    let node = &work.node;
    let (a, b) = (tenant_a().public(), tenant_b().public());
    let application = approved(&work, 0xab, "write");
    let created = installed_on(node, &tenant_a(), &application, "write", "slot0");
    let generation_b = generation(node, b);

    let mut proxy = work.scripted_proxy(1);
    let id = run(node, &tenant_a(), &created.id, 1);
    wait_for("the claim", || {
        leases(node, &id)
            .iter()
            .any(|l| l.state() == LeaseState::Claimed)
    });
    // The marker now names B. The launch is already under way; the test
    // lets it send its create by polling.
    change_slot(&work.runner, "slot0", |s| {
        s.marker = Some(marker(b, generation_b));
    });
    wait_for("the job to fail", || {
        let _ = proxy.poll(0);
        job(node, &id).state() == JobState::Failed
    });
    let failed = job(node, &id);
    assert_eq!(failed.outcome(), Some(ResultKind::WorkspaceUnavailable));
    assert_eq!(failed.attempts(), 0, "the attempt is not counted");
    assert!(
        work.runner.containers().is_empty(),
        "no container was made: the slot was mounted into nobody"
    );
    wait_kicking(node, "the slot to be quarantined", || {
        facts(node, "slot0").0 == SlotState::Quarantined
    });
    let quarantined = row(node, "slot0");
    assert_eq!(quarantined.owner(), None, "A no longer holds it");
    assert_eq!(
        quarantined
            .quarantine()
            .and_then(|q| q.marker)
            .map(|m| (m.owner, m.generation)),
        Some((b, generation_b)),
        "the quarantine names whom the marker names"
    );
    assert_eq!(
        node.store()
            .workspace_slot_of(a, generation(node, a))
            .expect("read"),
        None,
        "and A is left without a slot rather than with B's data"
    );
}

// ------------------------------------------- requests bound to their node

/// Every mutating administrator route for applications and workspace
/// slots refuses a request addressed to another node: the same
/// administrator may be bound on two nodes, and a request captured on one
/// (signature, URL and body intact) must change nothing on the other.
///
/// Node B holds everything each request would act on: an image its runner
/// reports, an approved application, a slot that waits for its purged
/// owner's wipe and a quarantined slot whose marker matches. Each request
/// is signed by the administrator for node A (A's URL, A's DID in the
/// body) and sent to B under A's `Host`, so the signature verifies there.
/// B answers 403 `forbidden`, records nothing, asks its runner for
/// nothing and keeps every row; the same request addressed to B is
/// accepted.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario: seven requests replayed against one prepared node"
)]
fn a_request_addressed_to_another_node_is_refused_and_stores_nothing() {
    let origin = slot_node(vec![slot("slot0")]);
    let work = slot_node(vec![slot("slot0"), slot("slot1"), slot("slot2")]);
    let (a_node, node) = (&origin.node, &work.node);
    assert_ne!(a_node.did, node.did, "two nodes, one administrator");
    let (a, b) = (tenant_a().public(), tenant_b().public());

    let application = approved(&work, 0xab, "write");
    installed_on(node, &tenant_b(), &application, "write", "slot0");
    let generation_b = generation(node, b);
    change_slot(&work.runner, "slot0", |s| {
        s.problem = Some(SlotProblem::NotMounted);
    });
    wait_kicking(node, "slot0 to be quarantined", || {
        facts(node, "slot0").0 == SlotState::Quarantined
    });
    change_slot(&work.runner, "slot0", |s| s.problem = None);
    installed_on(node, &tenant_a(), &application, "write", "slot1");
    let purged_a = purged(node, &tenant_a());
    let quarantined = (
        SlotState::Quarantined,
        Some((b, generation_b)),
        Some(QuarantineCause::NotMounted),
    );
    let waiting = (SlotState::WipePending, Some((a, purged_a)), None);
    // The purge moved B's clock past the removal grace; both nodes tell
    // the same time, so a request signed on A is in B's window.
    a_node.clock.set(node.now());
    // A second image the runner reports, so an approval would be stored.
    work.runner.add_image(crate::slots::image(0xcd), Vec::new());
    let manifest = crate::slots::manifest(&crate::slots::image(0xcd), "write");

    let applications = |node: &Node| {
        let r = node.admin_get(&admin(), "/api/v1/applications");
        assert_eq!(r.status, 200, "list: {}", r.text());
        r.json()["applications"].clone()
    };
    // The reconcile reads the runner on its own timer and the enforcement
    // of the purge above stops the member's containers when it gets to it,
    // so only the calls these requests could cause are counted: an
    // approval looks the image up, a wipe wipes, a reinstate reserves.
    let asked = || {
        work.runner
            .calls()
            .iter()
            .filter(|call| {
                matches!(
                    call,
                    RunnerCall::Image(_) | RunnerCall::Reserve { .. } | RunnerCall::Wipe { .. }
                )
            })
            .count()
    };
    let before = (node.audit_len(), applications(node), asked());
    let requests = [
        (
            "approve an application",
            "/api/v1/applications".to_owned(),
            json!({"operation_id": op("replay"), "manifest": manifest}),
        ),
        (
            "withdraw",
            format!("/api/v1/applications/{application}/withdraw"),
            json!({"operation_id": op("replay")}),
        ),
        (
            "approve again",
            format!("/api/v1/applications/{application}/approve"),
            json!({"operation_id": op("replay")}),
        ),
        (
            "disable",
            format!("/api/v1/applications/{application}/disable"),
            json!({"operation_id": op("replay")}),
        ),
        (
            "wipe a member's workspace",
            member_wipe_path(a),
            json!({"operation_id": op("replay")}),
        ),
        (
            "wipe a quarantined slot",
            slot_wipe_path("slot0"),
            json!({"operation_id": op("replay"), "quarantined": true}),
        ),
        (
            "reinstate",
            reinstate_path("slot0"),
            json!({"operation_id": op("replay")}),
        ),
    ];
    for (what, path, body) in &requests {
        // Signed for node A: its URL, and its DID in the signed body.
        let mut addressed = body.clone();
        addressed["node"] = json!(a_node.did.to_string());
        let captured = a_node.admin_post_req(&admin(), path, addressed.to_string().as_bytes());
        // Sent to B under A's Host, so the signed URL is the one B sees.
        let replayed = send_tcp(node.addr, &captured.host(&a_node.addr.to_string()));
        assert_eq!(
            (replayed.status, replayed.code().as_str()),
            (403, "forbidden"),
            "{what} replayed on the other node: {}",
            replayed.text()
        );
        assert_eq!(node.audit_len(), before.0, "{what}: nothing was recorded");
        assert_eq!(
            applications(node),
            before.1,
            "{what}: no application changed"
        );
        assert_eq!(asked(), before.2, "{what}: the runner was asked nothing");
        assert!(wipes(&work.runner).is_empty(), "{what}: nothing was wiped");
        assert_eq!(facts(node, "slot0"), quarantined, "{what}: slot0 unchanged");
        assert_eq!(facts(node, "slot1"), waiting, "{what}: slot1 unchanged");
    }

    // The same requests, addressed to the node they are sent to, are
    // accepted: the refusals above were for the node alone.
    let [approve, withdraw, reapprove, disable, wipe_member, _wipe_slot, reinstate] = &requests;
    for (what, path, body) in [
        approve,
        withdraw,
        reapprove,
        reinstate,
        wipe_member,
        disable,
    ] {
        let r = post(node, path, body);
        assert_eq!(r.status, 200, "{what} on the node it names: {}", r.text());
    }
    assert_eq!(
        facts(node, "slot0"),
        (SlotState::Assigned, Some((b, generation_b)), None),
        "reinstated"
    );
    assert_eq!(facts(node, "slot1").0, SlotState::Free, "wiped");
}
