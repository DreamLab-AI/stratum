//! Step 3a: suspension and resumption through the real gate (E3a.4,
//! E3a.5, E3a.6, E3a.7).

use std::io::Write as _;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use crate::support::offline::pod_hash;
use crate::support::{
    eventually, exit, http, put_acl, random_bytes, root_acl, Stack, Tenant, Upstream,
};

/// `pod acl get` of `tenant`'s pod root, as bytes.
fn acl_of(stack: &Stack, tenant: &Tenant) -> Vec<u8> {
    stack
        .tenant(tenant, &["pod", "acl", "get"])
        .ok()
        .stdout
        .into_bytes()
}

/// E3a.4: B is suspended while A's ACL still grants B read. B's request
/// against A's pod is refused 403 `suspended`, and A's ACL is untouched.
#[test]
fn e3a_4_suspended_requester_is_refused_although_the_acl_grants() {
    let stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    let b = stack.new_tenant("b");
    stack.admit(&a);
    stack.admit(&b);
    stack.put(&a, "shared/x.txt", b"A grants B this").ok();
    put_acl(&stack, &a, "", &root_acl(&a, &[(&b, "acl:Read")]));
    assert_eq!(
        stack
            .get(&b, &a.pod("shared/x.txt"))
            .expect("B reads with A's grant"),
        b"A grants B this"
    );
    let acl_before = acl_of(&stack, &a);
    let acl_file = stack.dirs.pods.join(format!("pods/{}.acl", a.pk));
    let acl_disk_before = std::fs::read(&acl_file).expect("A's root ACL on disk");

    stack.suspend(&b.did);

    let refused = stack
        .get(&b, &a.pod("shared/x.txt"))
        .expect_err("a suspended B is refused");
    assert_eq!(refused.code, exit::SUSPENDED, "{refused}");
    let raw = stack.signed_as(&b, "GET", &a.pod("shared/x.txt"), None);
    assert_eq!(raw.status, 403, "{}", raw.text());
    assert_eq!(raw.code().as_deref(), Some("suspended"));

    // A's grant is unchanged, on the wire and on disk, and A still works.
    assert_eq!(acl_of(&stack, &a), acl_before, "A's ACL is unchanged");
    assert_eq!(
        std::fs::read(&acl_file).expect("A's root ACL on disk"),
        acl_disk_before
    );
    assert!(
        String::from_utf8_lossy(&acl_before).contains(&b.did),
        "A's ACL still names B"
    );
    assert_eq!(
        stack.get(&a, "shared/x.txt").expect("A reads"),
        b"A grants B this"
    );
}

/// E3a.5: with B's key file deleted, the administrator suspends B; nothing
/// reaches the pod server from the gate during the suspension, B's pod data
/// is unchanged, and the suspension is in force.
#[test]
fn e3a_5_suspension_needs_no_member_key_and_sends_nothing_to_the_pod_server() {
    let stack = Stack::fresh_with(Upstream::Recorded, &[]);
    let b = stack.new_tenant("b");
    stack.admit(&b);
    stack.put(&b, "data/kept.bin", &random_bytes(4096)).ok();

    // Positive control: a tenant request is seen by the recorder.
    let before_control = stack.recorder().upstream_bytes();
    stack.get(&b, "data/kept.bin").expect("B reads");
    assert!(
        stack.recorder().upstream_bytes() > before_control,
        "the recorder sees what the gate forwards"
    );

    let hash_before = pod_hash(&stack.dirs.pods, &b.pk);
    std::fs::remove_file(&b.key).expect("delete B's key file");
    let mark = stack.recorder().upstream_bytes();

    let report = stack.suspend(&b.did);
    let view = stack.show(&b.did);
    assert_eq!(view["state"], "suspended", "{view}");
    assert_eq!(view["suspension"], report["suspension"], "{view}");
    // The suspension is in force: B's signed request (made from the key
    // held in memory) is refused at the gate and goes no further.
    let raw = stack.signed_as(&b, "GET", &b.pod("data/kept.bin"), None);
    assert_eq!(raw.status, 403, "{}", raw.text());
    assert_eq!(raw.code().as_deref(), Some("suspended"));

    assert_eq!(
        stack.recorder().upstream_bytes(),
        mark,
        "nothing reached the pod server during the suspension: {:?}",
        stack.recorder().upstream_since(mark)
    );
    assert_eq!(
        pod_hash(&stack.dirs.pods, &b.pk),
        hash_before,
        "B's pod data is unchanged"
    );
    assert!(!b.key.exists(), "no key file was needed or written");
}

/// One request of a control loop: when it was answered and how.
#[derive(Debug, Clone)]
struct Seen {
    at: Instant,
    status: u16,
    code: Option<String>,
}

/// Sends signed GETs of `target` as `tenant` (each a new event) until
/// `stop` is set, logging each answer.
fn control_loop(stack: &Stack, tenant: &Tenant, target: &str, stop: &AtomicBool) -> Vec<Seen> {
    let mut log = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        let response = stack.signed_as(tenant, "GET", target, None);
        log.push(Seen {
            at: Instant::now(),
            status: response.status,
            code: response.code(),
        });
    }
    log
}

/// The first 403 `suspended` in `log`, after checking that every earlier
/// answer was a 200 (so no replay or other refusal stands in for it).
fn first_suspended(log: &[Seen], what: &str) -> Instant {
    let index = log
        .iter()
        .position(|seen| seen.status == 403)
        .unwrap_or_else(|| panic!("{what}: no 403 in {} answers", log.len()));
    assert!(
        log[..index].iter().all(|seen| seen.status == 200),
        "{what}: answers before the refusal were 200: {:?}",
        &log[..index]
    );
    assert!(
        log[index..]
            .iter()
            .all(|seen| seen.status == 403 && seen.code.as_deref() == Some("suspended")),
        "{what}: every answer from the first refusal on is 403 suspended: {:?}",
        &log[index..]
    );
    log[index].at
}

/// Milliseconds from `from` to `to`, negative when `to` came first.
fn signed_ms(from: Instant, to: Instant) -> i128 {
    if to >= from {
        i128::try_from((to - from).as_millis()).expect("fits")
    } else {
        -i128::try_from((from - to).as_millis()).expect("fits")
    }
}

/// An upload whose head and first half of the body have been sent.
struct Upload {
    stream: TcpStream,
    rest: Vec<u8>,
    target: String,
}

/// Starts a signed `PUT` of `len` random bytes to `target` as `tenant`,
/// sending the head and half the body.
fn start_upload(stack: &Stack, tenant: &Tenant, target: &str, len: usize) -> Upload {
    let body = random_bytes(len);
    let request = tenant.signed_request("PUT", target, Some((&body, "application/octet-stream")));
    let split = http::head_len(&request) + len / 2;
    let mut stream = TcpStream::connect(stack.gate()).expect("connect to the gate");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("read timeout");
    stream.write_all(&request[..split]).expect("send head");
    Upload {
        stream,
        rest: request[split..].to_vec(),
        target: target.to_owned(),
    }
}

impl Upload {
    /// Sends the rest of the body and reads the answer.
    fn finish(mut self) -> (String, http::Response) {
        self.stream.write_all(&self.rest).expect("send the rest");
        let response =
            http::read_response(&mut self.stream, Vec::new()).expect("an answer to the upload");
        (self.target, response)
    }
}

/// E3a.6, as far as it runs here: uploads in flight in each direction when
/// B's suspension lands are refused after the body and never forwarded; a
/// read already forwarded completes. The time from the suspension to the
/// first 403 `suspended` is measured for a request by B and one to B's pod
/// (the 2 s bound is the host trial's).
#[test]
fn e3a_6_uploads_in_flight_are_refused_after_the_body_and_never_forwarded() {
    let stack = Stack::fresh_with(Upstream::Recorded, &[]);
    let a = stack.new_tenant("a");
    let b = stack.new_tenant("b");
    stack.admit(&a);
    stack.admit(&b);
    // Each grants the other write, so that without the suspension every
    // upload below would be forwarded and stored.
    put_acl(
        &stack,
        &a,
        "",
        &root_acl(&a, &[(&b, "acl:Read, acl:Write")]),
    );
    put_acl(
        &stack,
        &b,
        "",
        &root_acl(&b, &[(&a, "acl:Read, acl:Write")]),
    );
    stack.put(&b, "seed.txt", b"seed").ok();
    let big = random_bytes(8 * 1024 * 1024);
    stack.put(&b, "big.bin", &big).ok();

    // A read forwarded before the suspension: head and first bytes only.
    let big_target = b.pod("big.bin");
    let mut reading = TcpStream::connect(stack.gate()).expect("connect");
    reading
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("read timeout");
    reading
        .write_all(&b.signed_request("GET", &big_target, None))
        .expect("send the read");
    let mut first = vec![0u8; 64 * 1024];
    let got = std::io::Read::read(&mut reading, &mut first).expect("first bytes of the read");
    first.truncate(got);
    assert!(first.starts_with(b"HTTP/1.1 200"), "the read is forwarded");

    let uploads = vec![
        start_upload(&stack, &b, &b.pod("inflight/own.bin"), 256 * 1024),
        start_upload(&stack, &a, &b.pod("inflight/from-a.bin"), 256 * 1024),
        start_upload(&stack, &b, &a.pod("inflight/from-b.bin"), 256 * 1024),
    ];
    let mark = stack.recorder().upstream_bytes();

    let stop = AtomicBool::new(false);
    let logs: Mutex<Vec<(String, Vec<Seen>)>> = Mutex::new(Vec::new());
    let (before, after) = thread::scope(|scope| {
        let by_b = scope.spawn(|| control_loop(&stack, &b, &b.pod("seed.txt"), &stop));
        let to_b = scope.spawn(|| control_loop(&stack, &a, &b.pod("seed.txt"), &stop));
        thread::sleep(Duration::from_millis(300));
        let before = Instant::now();
        let run = stack.member_action("suspend", &b.did, &[]).ok();
        let after = Instant::now();
        assert_eq!(run.json()["state"], "suspended", "{run}");
        eventually("the gate to refuse B", Duration::from_secs(30), || {
            (stack.show(&b.did)["enforcement"] == "enforced").then_some(())
        });
        thread::sleep(Duration::from_millis(200));
        stop.store(true, Ordering::Relaxed);
        let mut logs = logs.lock().expect("logs");
        logs.push(("by B".to_owned(), by_b.join().expect("loop by B")));
        logs.push(("to B's pod".to_owned(), to_b.join().expect("loop to B")));
        (before, after)
    });

    for (what, log) in logs.lock().expect("logs").iter() {
        let refused = first_suspended(log, what);
        eprintln!(
            "E3a.6 timing, request {what}: first 403 suspended {} ms after `member suspend` \
             was started, {} ms after it returned ({} control requests)",
            signed_ms(before, refused),
            signed_ms(after, refused),
            log.len()
        );
    }

    for upload in uploads {
        let (target, response) = upload.finish();
        assert_eq!(response.status, 403, "{target}: {}", response.text());
        assert_eq!(response.code().as_deref(), Some("suspended"), "{target}");
        let sent = stack.recorder().upstream_since(mark);
        assert!(
            !sent.contains(&format!("PUT {target} ")),
            "{target} was never forwarded"
        );
        let on_disk = stack.dirs.pods.join(target.trim_start_matches('/'));
        assert!(!on_disk.exists(), "{target} was not stored");
    }
    let log = stack.gate_log();
    assert!(
        log.matches("\"decision\":\"suspended_after_body\"").count() >= 3,
        "the gate refused the three uploads after their bodies:\n{log}"
    );

    // The read forwarded before the suspension runs to its end.
    let response = http::read_response(&mut reading, first).expect("the whole read");
    assert_eq!(response.status, 200);
    assert!(response.body == big, "the forwarded read completes intact");
}

/// E3a.7: resume returns B to `active` and P to `provisioned`; their own
/// access and others' access to their pods works again; a grant A withdrew
/// while B was suspended stays withdrawn.
#[test]
fn e3a_7_resume_returns_each_remembered_state_and_a_withdrawn_grant_stays_withdrawn() {
    let stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    let b = stack.new_tenant("b");
    let p = stack.new_tenant("p");
    stack.admit(&a);
    stack.admit(&b);
    stack.admit_provisioned(&p);
    stack.put(&a, "a.txt", b"A's").ok();
    stack.put(&b, "b.txt", b"B's").ok();
    stack.put(&p, "p.txt", b"P's").ok();
    put_acl(&stack, &a, "", &root_acl(&a, &[(&b, "acl:Read")]));
    put_acl(&stack, &b, "", &root_acl(&b, &[(&a, "acl:Read")]));
    assert_eq!(stack.get(&b, &a.pod("a.txt")).expect("B reads A's"), b"A's");
    assert_eq!(stack.get(&a, &b.pod("b.txt")).expect("A reads B's"), b"B's");

    stack.suspend(&b.did);
    stack.suspend(&p.did);
    for (who, target, run) in [
        ("B on own", b.pod("b.txt"), stack.get(&b, "b.txt")),
        ("A on B's", b.pod("b.txt"), stack.get(&a, &b.pod("b.txt"))),
        ("P on own", p.pod("p.txt"), stack.get(&p, "p.txt")),
    ] {
        let run = run.expect_err("refused while suspended");
        assert_eq!(run.code, exit::SUSPENDED, "{who} {target}: {run}");
    }
    // A withdraws B's grant during the suspension.
    put_acl(&stack, &a, "", &root_acl(&a, &[]));

    assert_eq!(stack.resume(&b.did), "active");
    assert_eq!(stack.resume(&p.did), "provisioned");
    assert_eq!(stack.show(&b.did)["state"], "active");
    assert_eq!(stack.show(&p.did)["state"], "provisioned");
    assert_eq!(stack.member_state(&p.did).as_deref(), Some("provisioned"));

    assert_eq!(stack.get(&b, "b.txt").expect("B reads own"), b"B's");
    stack.put(&b, "after.txt", b"B writes again").ok();
    assert_eq!(
        stack.get(&a, &b.pod("b.txt")).expect("A reads B's again"),
        b"B's"
    );
    assert_eq!(stack.get(&p, "p.txt").expect("P reads own"), b"P's");
    stack.put(&p, "after.txt", b"P writes again").ok();
    let withdrawn = stack
        .get(&b, &a.pod("a.txt"))
        .expect_err("the withdrawn grant stays withdrawn");
    assert_eq!(withdrawn.code, exit::FORBIDDEN, "{withdrawn}");
}
