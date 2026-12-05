//! E3b.30 (proxy): a lease secret appears in no log line, no answer to the
//! job and nothing sent to the gate, the signer or the controller. Every
//! log line at every level is captured by a global subscriber, so this
//! binary holds one test.

#[path = "proxy/support.rs"]
mod support;

use std::io::Write;
use std::sync::{Arc, Mutex, PoisonError};

use stratum_node_core::Sha256Digest;
use stratum_work_wire::lease::LeaseSecret;
use support::{gate_401, lease, pod, pod_server_401, request, Harness, SignerAnswer};

/// The secret of the lease under test: distinctive, so a hit is never an
/// accident.
const CANARY: &str = "5ec7e75ec7e75ec7e75ec7e75ec7e75ec7e75ec7e75ec7e75ec7e75ec7e75ec7";
/// A wrong secret a job presents.
const WRONG: &str = "baadf00dbaadf00dbaadf00dbaadf00dbaadf00dbaadf00dbaadf00dbaadf00d";

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn contains_secret(haystack: &[u8]) -> bool {
    let text = String::from_utf8_lossy(haystack).to_lowercase();
    text.contains(CANARY) || text.contains(WRONG)
}

/// Every flow the secret could leak through: refusals at each step, a
/// relayed write, the result route, both 401s and a signer refusal.
async fn every_flow(h: &Harness) -> Vec<support::Answer> {
    let upper = CANARY.to_uppercase();
    let get = |b: &str, target: &str| request("GET", target, Some(b), &[], None);
    let mut answers = Vec::new();
    for bytes in [
        get(WRONG, &pod("inputs/a")),
        get(&upper, &pod("inputs/a")),
        get(CANARY, &pod("private/a")),
        get(CANARY, &pod("reports/x.acl")),
        get(CANARY, &format!("{}?q=1", pod("inputs/a"))),
        get(CANARY, "/elsewhere"),
        request(
            "PUT",
            &pod("reports/big"),
            Some(CANARY),
            &[],
            Some(&[b'x'; 2000]),
        ),
        request(
            "PUT",
            &pod("reports/r"),
            Some(CANARY),
            &[("Content-Type", "text/plain")],
            Some(b"ok"),
        ),
        request(
            "POST",
            "/_lease/v1/result",
            Some(CANARY),
            &[],
            Some(br#"{"outcome":"created","resource":null,"sha256":null,"length":null}"#),
        ),
        request(
            "POST",
            "/_lease/v1/result",
            Some(CANARY),
            &[],
            Some(b"not json"),
        ),
        format!("GET /x HTTP/1.1\r\nAuthorization: Bearer {CANARY}\r\nHost: a\r\nHost: b\r\n\r\n")
            .into_bytes(),
    ] {
        answers.push(h.send(1, &bytes).await);
    }
    h.gate.answer_next(pod_server_401());
    answers.push(h.send(1, &get(CANARY, &pod("inputs/a"))).await);
    h.gate.answer_next(gate_401());
    answers.push(h.send(1, &get(CANARY, &pod("inputs/a"))).await);
    h.signer.answer_next(SignerAnswer::Refuse {
        status: 403,
        code: "key_disabled".to_owned(),
    });
    answers.push(h.send(1, &get(CANARY, &pod("inputs/a"))).await);
    answers
}

#[tokio::test]
async fn e3b_30_the_lease_secret_is_in_no_log_line_answer_or_upstream_byte() {
    let capture = Capture::default();
    let writer = capture.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::set_global_default(subscriber).expect("one global subscriber");

    let mut leased = lease(1);
    leased.secret_sha256 =
        Sha256Digest::from_bytes(LeaseSecret::from_hex(CANARY).expect("canary").sha256());
    let h = Harness::new(vec![leased.clone()]).await;
    let answers = every_flow(&h).await;
    h.publish(Vec::new()).await;
    // The lease's socket is gone with its directory; a held connection
    // would see lease_revoked.
    assert!(
        !h.socket(1).exists(),
        "the revoked lease's socket is removed"
    );

    let statuses: Vec<u16> = answers.iter().map(|a| a.status).collect();
    assert_eq!(
        statuses,
        [401, 401, 403, 403, 400, 404, 413, 201, 200, 400, 400, 503, 401, 403],
        "each flow reached the answer it was meant to"
    );
    for answer in &answers {
        assert!(
            !contains_secret(&answer.raw),
            "a secret in an answer: {}",
            answer.text()
        );
    }
    for sent in h.gate.requests() {
        assert!(!contains_secret(&sent.raw_head), "a secret in a gate head");
        assert!(!contains_secret(&sent.body), "a secret in a gate body");
    }
    for raw in h.signer.raw() {
        assert!(!contains_secret(&raw), "a secret sent to the signer");
    }
    for raw in h.controller.results() {
        assert!(!contains_secret(&raw), "a secret sent to the controller");
    }

    let logs = String::from_utf8_lossy(&capture.0.lock().unwrap_or_else(PoisonError::into_inner))
        .into_owned();
    for expected in [
        "lease secret missing or wrong",
        "lease request refused",
        "relayed as pod_auth_refused",
        "the gate answered 401",
        "lease directory removed",
    ] {
        assert!(
            logs.contains(expected),
            "the capture lacks {expected:?}; it holds:\n{logs}"
        );
    }
    assert!(
        !contains_secret(logs.as_bytes()),
        "a secret in the logs:\n{logs}"
    );
}
