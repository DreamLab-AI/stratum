//! E3b.19 (job retry half) and E3b.11b (SDK half): the retry table of "What
//! a job sees", run against a scripted lease socket with a controlled clock.
//! Every retry is a new request on a new connection; none starts later than
//! 60 s before the lease deadline.

mod support;

use std::time::Duration;

use stratum_node_sdk::client::{
    classify, socket_in, JobError, LeaseClient, Verdict, BACKOFF, CUT_OFF, DEFAULT_LEASE_DIR,
    RETRIED_503_CODES,
};
use stratum_node_sdk::clock::ManualClock;
use stratum_node_sdk::env::JobEnvironment;
use stratum_node_sdk::http::{Method, Request};
use stratum_node_sdk::stratum_work_wire::proxy::{
    JobResult, Outcome, JOB_LEASE_SOCKET_PATH, LEASE_RESULT_PATH,
};
use support::{ScriptedLeaseSocket, Step};

const OWNER: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
const SECRET: &str = "5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e";
/// The clock's start, Unix seconds.
const T0: u64 = 1_800_000_000;

fn env(deadline: u64) -> JobEnvironment {
    JobEnvironment::from_lookup(|name| match name {
        "STRATUM_LEASE_SECRET" => Some(SECRET.to_owned()),
        "STRATUM_LEASE_DEADLINE" => Some(deadline.to_string()),
        "STRATUM_POD" => Some(format!("/pods/{OWNER}/")),
        "STRATUM_INSTALLATION" => Some("0b".repeat(16)),
        "STRATUM_PERIOD" => Some("4".to_owned()),
        _ => None,
    })
    .expect("environment")
}

/// A client whose deadline is `deadline_in` seconds after the clock's
/// start, against `script`.
fn setup(deadline_in: u64, script: Vec<Step>) -> (ScriptedLeaseSocket, LeaseClient, ManualClock) {
    let clock = ManualClock::at(Duration::from_secs(T0));
    let server = ScriptedLeaseSocket::start(&clock, script);
    let client = LeaseClient::new(server.path(), env(T0 + deadline_in))
        .with_clock(clock.clone())
        .with_timeout(Duration::from_secs(5));
    (server, client, clock)
}

fn get() -> Request {
    Request::new(Method::Get, &format!("/pods/{OWNER}/reports-input/")).expect("request")
}

fn secs(list: &[u64]) -> Vec<Duration> {
    list.iter().copied().map(Duration::from_secs).collect()
}

#[test]
fn e3b_19_the_default_socket_is_the_contract_path() {
    assert_eq!(
        socket_in(std::path::Path::new(DEFAULT_LEASE_DIR)),
        std::path::Path::new(JOB_LEASE_SOCKET_PATH)
    );
}

#[test]
fn e3b_19_every_retryable_answer_is_retried_with_a_new_request() {
    // The contract's list, written out: the constant must match it.
    let contract = [
        "gate_unavailable",
        "busy",
        "lease_starting",
        "lease_expired",
        "pod_unavailable",
        "pod_auth_refused",
    ];
    assert_eq!(RETRIED_503_CODES, contract);
    let mut answers: Vec<(String, Step)> = contract
        .iter()
        .map(|code| (format!("503 {code}"), Step::error(503, code)))
        .collect();
    answers.push(("502".to_owned(), Step::status(502, b"")));
    answers.push(("504".to_owned(), Step::status(504, b"")));
    answers.push(("429".to_owned(), Step::error(429, "rate_limited")));
    answers.push(("closed".to_owned(), Step::Close));
    for (name, answer) in answers {
        let (server, client, clock) = setup(3600, vec![answer, Step::status(200, b"listing")]);
        let response = client
            .send(&get())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(response.body(), b"listing", "{name}");
        let seen = server.recorded();
        assert_eq!(seen.len(), 2, "{name}: one new request per attempt");
        assert_eq!(
            seen[1].at.checked_sub(seen[0].at),
            Some(Duration::from_secs(2)),
            "{name}"
        );
        assert_eq!(clock.sleeps(), secs(&[2]), "{name}");
    }
}

#[test]
fn e3b_19_pod_auth_refused_is_retried_after_its_retry_after() {
    let (server, client, clock) = setup(
        3600,
        vec![
            Step::error(503, "pod_auth_refused").with_header("Retry-After", "5"),
            Step::error(503, "pod_auth_refused").with_header("Retry-After", "5"),
            Step::status(201, b""),
        ],
    );
    assert_eq!(client.send(&get()).expect("answer").status(), 201);
    // 5 > 2, then 5 > 4.
    assert_eq!(clock.sleeps(), secs(&[5, 5]));
    assert_eq!(server.recorded().len(), 3);
}

#[test]
fn e3b_19_backoff_is_2_4_8_16_then_30() {
    let mut script = vec![Step::error(503, "busy"); 7];
    script.push(Step::status(200, b""));
    let (server, client, clock) = setup(3600, script);
    client.send(&get()).expect("answer");
    assert_eq!(clock.sleeps(), secs(&[2, 4, 8, 16, 30, 30, 30]));
    assert_eq!(server.recorded().len(), 8);
    assert_eq!(BACKOFF.last(), Some(&Duration::from_secs(30)));
}

#[test]
fn e3b_19_retry_after_is_used_only_when_longer() {
    let (_server, client, clock) = setup(
        3600,
        vec![
            Step::error(429, "rate_limited").with_header("Retry-After", "10"),
            Step::error(503, "gate_unavailable").with_header("Retry-After", "1"),
            Step::status(200, b""),
        ],
    );
    client.send(&get()).expect("answer");
    assert_eq!(clock.sleeps(), secs(&[10, 4]));
}

#[test]
fn e3b_19_no_retry_starts_later_than_60_s_before_the_deadline() {
    // Deadline 80 s away: the cut-off is 20 s away. Retries at +2, +6, +14;
    // the next would be at +30 and is not made.
    let (server, client, clock) = setup(80, vec![Step::error(503, "busy"); 10]);
    let err = client.send(&get()).expect_err("gives up");
    assert!(
        matches!(err, JobError::GaveUp { attempts: 4, .. }),
        "{err:?}"
    );
    assert_eq!(clock.sleeps(), secs(&[2, 4, 8]));
    let cut_off = Duration::from_secs(T0 + 80).saturating_sub(CUT_OFF);
    let seen = server.recorded();
    assert_eq!(seen.len(), 4);
    for request in &seen[1..] {
        assert!(
            request.at <= cut_off,
            "a retry at {:?} after the cut-off",
            request.at
        );
    }
}

#[test]
fn e3b_19_a_retry_after_past_the_cut_off_ends_without_waiting() {
    let (server, client, clock) = setup(
        120,
        vec![Step::error(503, "gate_unavailable").with_header("Retry-After", "61")],
    );
    assert!(matches!(
        client.send(&get()),
        Err(JobError::GaveUp { attempts: 1, .. })
    ));
    assert_eq!(clock.sleeps(), secs(&[]));
    assert_eq!(server.recorded().len(), 1);
}

#[test]
fn e3b_19_a_retry_exactly_at_the_cut_off_is_made() {
    // Cut-off 2 s away: the first retry starts exactly at it.
    let (server, client, _clock) = setup(62, vec![Step::error(504, "x"), Step::status(200, b"")]);
    client.send(&get()).expect("answer");
    assert_eq!(server.recorded().len(), 2);
}

#[test]
fn e3b_19_refusals_end_the_job_at_once() {
    for (step, code) in [
        (Step::error(403, "lease_revoked"), Some("lease_revoked")),
        (Step::error(403, "app_forbidden"), Some("app_forbidden")),
        (Step::error(403, "outside_grant"), Some("outside_grant")),
        (Step::error(401, "unauthenticated"), Some("unauthenticated")),
    ] {
        let (server, client, clock) = setup(3600, vec![step, Step::status(200, b"")]);
        match client.send(&get()) {
            Err(JobError::Refused { code: got, .. }) => assert_eq!(got.as_deref(), code),
            other => panic!("{code:?}: {other:?}"),
        }
        assert_eq!(server.recorded().len(), 1, "{code:?}: no retry");
        assert_eq!(clock.sleeps(), secs(&[]));
    }
}

#[test]
fn e3b_19_an_empty_403_is_not_granted_and_507_is_insufficient_storage() {
    let (server, client, _) = setup(3600, vec![Step::status(403, b""), Step::status(200, b"")]);
    assert!(matches!(client.send(&get()), Err(JobError::NotGranted)));
    assert_eq!(server.recorded().len(), 1);
    let (server, client, _) = setup(
        3600,
        vec![
            Step::error(507, "insufficient_storage"),
            Step::status(200, b""),
        ],
    );
    assert!(matches!(
        client.send(&get()),
        Err(JobError::InsufficientStorage)
    ));
    assert_eq!(server.recorded().len(), 1);
}

#[test]
fn e3b_19_unlisted_answers_go_back_to_the_caller_unretried() {
    for step in [
        Step::status(412, b""),
        Step::status(404, b""),
        Step::status(405, b""),
        Step::error(413, "too_large"),
        Step::error(503, "something_else"),
        Step::status(503, b""),
    ] {
        let (server, client, clock) = setup(3600, vec![step.clone(), Step::status(200, b"")]);
        let response = client.send(&get()).expect("answer");
        assert_ne!(response.status(), 200, "{step:?}");
        assert_eq!(server.recorded().len(), 1, "{step:?}");
        assert_eq!(clock.sleeps(), secs(&[]));
    }
}

#[test]
fn e3b_11b_a_flat_out_job_completes_through_429s_from_the_proxy_and_the_gate() {
    // The proxy's and the gate's 429 look alike to the job: rate_limited with
    // Retry-After. Twelve in a row, then the write goes through.
    let mut script = Vec::new();
    for i in 0..12 {
        script.push(
            Step::error(429, "rate_limited")
                .with_header("Retry-After", if i % 2 == 0 { "1" } else { "3" }),
        );
    }
    script.push(Step::status(201, b""));
    let (server, client, clock) = setup(3600, script);
    let put = Request::new(Method::Put, &format!("/pods/{OWNER}/reports/x.json"))
        .expect("request")
        .if_none_match_any()
        .json(b"{}".to_vec());
    assert_eq!(client.send(&put).expect("completes").status(), 201);
    let seen = server.recorded();
    assert_eq!(seen.len(), 13);
    assert!(seen
        .iter()
        .all(|r| r.method == "PUT" && r.header("If-None-Match") == Some("*")));
    assert_eq!(clock.sleeps().len(), 12);
}

#[test]
fn e3b_19_every_request_presents_the_secret_including_the_result() {
    let ack = format!(r#"{{"job":"{}","state":"succeeded"}}"#, "0c".repeat(16));
    let (server, client, _) = setup(
        3600,
        vec![
            Step::error(503, "busy"),
            Step::status(200, b"x"),
            Step::Answer {
                status: 200,
                headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
                body: ack.into_bytes(),
            },
        ],
    );
    client.send(&get()).expect("answer");
    let result = JobResult {
        length: Some(5),
        outcome: Outcome::Created,
        resource: Some(format!("/pods/{OWNER}/reports/x.json")),
        sha256: None,
    };
    let acknowledgement = client.report(&result).expect("acknowledged");
    assert_eq!(acknowledgement.job.to_string(), "0c".repeat(16));
    let seen = server.recorded();
    assert_eq!(seen.len(), 3);
    for request in &seen {
        assert_eq!(
            request.header("Authorization"),
            Some(format!("Bearer {SECRET}").as_str())
        );
    }
    let report = &seen[2];
    assert_eq!(
        (report.method.as_str(), report.target.as_str()),
        ("POST", LEASE_RESULT_PATH)
    );
    let body: serde_json::Value = serde_json::from_slice(&report.body).expect("json");
    assert_eq!(
        body,
        serde_json::json!({"length":5,"outcome":"created","resource":format!("/pods/{OWNER}/reports/x.json"),"sha256":null})
    );
}

#[test]
fn e3b_19_a_refused_result_is_unexpected() {
    let (_server, client, _) = setup(3600, vec![Step::error(409, "conflict")]);
    let result = JobResult {
        length: None,
        outcome: Outcome::NotGranted,
        resource: None,
        sha256: None,
    };
    assert!(matches!(
        client.report(&result),
        Err(JobError::Unexpected { status: 409, .. })
    ));
}

#[test]
fn e3b_30_the_secret_is_in_no_error_and_no_debug_output() {
    let (_server, client, _) = setup(80, vec![Step::error(503, "busy"); 10]);
    let err = client.send(&get()).expect_err("gives up");
    let shown = format!("{err} {err:?} {client:?}");
    assert!(!shown.contains(SECRET), "{shown}");
}

#[test]
fn e3b_19_a_head_answer_has_no_body_so_503_is_retried_and_403_ends_the_job() {
    let head =
        Request::new(Method::Head, &format!("/pods/{OWNER}/reports-input/")).expect("request");
    let (server, client, clock) = setup(
        3600,
        vec![Step::error(503, "lease_starting"), Step::status(200, b"")],
    );
    assert_eq!(client.send(&head).expect("answer").status(), 200);
    assert_eq!(server.recorded().len(), 2);
    assert_eq!(clock.sleeps(), secs(&[2]));
    // The proxy's 403 lease_revoked to a HEAD carries no body: never
    // mistaken for the pod server's empty 403 (not_granted).
    let (server, client, _) = setup(3600, vec![Step::error(403, "lease_revoked")]);
    assert!(matches!(
        client.send(&head),
        Err(JobError::Refused { status: 403, .. })
    ));
    assert_eq!(server.recorded().len(), 1);
}

/// SJ76: `secret_unavailable` is the pod proxy's answer when the controller
/// has recorded a lease's release of a name but the signer did not give the
/// value. A retry would be told `secret_released`, so it is not retried: it
/// is the caller's to read, and the attempt should end.
#[test]
fn sj76_a_secret_that_could_not_be_released_is_not_retried() {
    let unavailable = stratum_node_sdk::http::Response::new(
        503,
        vec![],
        br#"{"error":{"code":"secret_unavailable","message":"m"}}"#.to_vec(),
    );
    assert_eq!(classify(Method::Get, &unavailable), Verdict::Answer);
    assert!(!RETRIED_503_CODES.contains(&"secret_unavailable"));
    // The code a job is told to retry is for a lease that has not started.
    let starting = stratum_node_sdk::http::Response::new(
        503,
        vec![],
        br#"{"error":{"code":"lease_starting","message":"m"}}"#.to_vec(),
    );
    assert!(matches!(
        classify(Method::Get, &starting),
        Verdict::Retry { .. }
    ));
}
