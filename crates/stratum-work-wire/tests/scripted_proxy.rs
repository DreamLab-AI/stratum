//! `ScriptedProxy` against a stand-in `proxy.sock`: the second poll carries
//! the applied epoch and revision (how the controller learns the proxy
//! holds a lease, Q7), and a result is posted as the canonical report.

use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::sync::{Arc, Mutex};

use stratum_work_wire::lease::LeaseId;
use stratum_work_wire::proxy::{LeaseViewQuery, Outcome, ResultReport};
use stratum_work_wire::testing::ScriptedProxy;
use stratum_work_wire::BootId;

/// Serves `answers` in order, recording each request's head line and body.
fn serve(listener: UnixListener, answers: Vec<String>, seen: Arc<Mutex<Vec<(String, String)>>>) {
    std::thread::spawn(move || {
        for answer in answers {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = stream.read(&mut chunk).expect("read");
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf).to_string();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let length = head
                        .lines()
                        .find_map(|l| l.strip_prefix("Content-Length: "))
                        .map_or(0, |v| v.parse::<usize>().expect("length"));
                    if body.len() >= length {
                        let line = head.lines().next().expect("line").to_owned();
                        seen.lock().expect("lock").push((line, body.to_owned()));
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            );
            stream.write_all(reply.as_bytes()).expect("write");
        }
    });
}

#[test]
fn e3b_12_the_scripted_proxy_reports_its_applied_revision_and_relays_results() {
    let dir = tempfile::tempdir().expect("dir");
    let socket = dir.path().join("proxy.sock");
    let listener = UnixListener::bind(&socket).expect("bind");
    let epoch = "0e".repeat(16);
    let view = |rev: u64| {
        format!(
            r#"{{"epoch":"{epoch}","rev":{rev},"lease_secs":300,"canonical_origin":"https://x.test","leases":[]}}"#
        )
    };
    let ack = format!(r#"{{"job":"{}","state":"succeeded"}}"#, "0f".repeat(16));
    let seen = Arc::new(Mutex::new(Vec::new()));
    serve(listener, vec![view(4), view(5), ack], Arc::clone(&seen));

    let boot = BootId::from_bytes([0xb0; 16]);
    let mut proxy = ScriptedProxy::new(&socket, boot);
    proxy.set_pod_auth_refused(2);
    assert_eq!(proxy.poll(0).expect("first").rev, 4, "first answer");
    assert_eq!(proxy.poll(0).expect("second").rev, 5, "second answer");
    let report = ResultReport {
        length: None,
        lease: LeaseId::from_bytes([1; 16]),
        outcome: Outcome::NotGranted,
        resource: None,
        sha256: None,
    };
    let answer = proxy.report(&report).expect("ack");
    assert_eq!(answer.state.as_str(), "succeeded", "ack read");

    let seen = seen.lock().expect("lock").clone();
    let query = |line: &str| {
        let target = line.split(' ').nth(1).expect("target");
        LeaseViewQuery::parse(target.split_once('?').expect("query").1).expect("parse")
    };
    let first = query(&seen[0].0);
    assert_eq!(first.proxy, boot, "boot sent");
    assert_eq!(first.applied, None, "nothing applied on the first poll");
    assert_eq!(first.pod_auth_refused, 2, "count sent");
    let second = query(&seen[1].0);
    let applied = second.applied.expect("applied on the second poll");
    assert_eq!(
        (applied.epoch.to_string(), applied.rev),
        (epoch, 4),
        "epoch and after"
    );
    assert_eq!(
        seen[2].0, "POST /internal/v1/results HTTP/1.1",
        "result route"
    );
    assert_eq!(
        seen[2].1,
        serde_json::to_string(&report).expect("json"),
        "the canonical report"
    );
}
