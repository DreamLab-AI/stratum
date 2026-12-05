//! The report application against a scripted lease socket that models the
//! owner's pod: E3b.8b's outcomes through the SDK, E3b.18's idempotency path
//! (one resource, never overwritten), E3b.19's retries, and the pause file.

#[path = "../../stratum-node-sdk/tests/support/mod.rs"]
mod support;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sha2::{Digest, Sha256};
use stratum_node_sdk::client::LeaseClient;
use stratum_node_sdk::clock::ManualClock;
use stratum_node_sdk::env::JobEnvironment;
use stratum_node_sdk::stratum_node_core::UnixTime;
use stratum_node_sdk::stratum_work_wire::proxy::{Outcome, LEASE_RESULT_PATH};
use stratum_report::report::{self, Finished, ReportBody, PAUSE_BEFORE_RESULT_FILE, PAUSE_FILE};
use support::{Recorded, ScriptedLeaseSocket, Step};

const OWNER: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
const SECRET: &str = "7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a";
const T0: u64 = 1_800_000_000;
const LISTING: &[u8] = b"@prefix ldp: <http://www.w3.org/ns/ldp#>.\n<> ldp:contains <a.csv>.\n";

fn installation() -> String {
    "0d".repeat(16)
}

fn pod() -> String {
    format!("/pods/{OWNER}/")
}

fn resource() -> String {
    format!("{}reports/{}-9.json", pod(), installation())
}

/// Whether the installation is scheduled (and so has period bounds).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Schedule {
    Scheduled,
    Manual,
}

fn env(schedule: Schedule) -> JobEnvironment {
    let bounds = schedule == Schedule::Scheduled;
    JobEnvironment::from_lookup(|name| match name {
        "STRATUM_LEASE_SECRET" => Some(SECRET.to_owned()),
        "STRATUM_LEASE_DEADLINE" => Some((T0 + 600).to_string()),
        "STRATUM_POD" => Some(pod()),
        "STRATUM_INSTALLATION" => Some(installation()),
        "STRATUM_PERIOD" => Some("9".to_owned()),
        "STRATUM_PERIOD_START" if bounds => Some("1799999100".to_owned()),
        "STRATUM_PERIOD_END" if bounds => Some("1799999400".to_owned()),
        _ => None,
    })
    .expect("environment")
}

/// The pod as the proxy and pod server would answer it, with hooks to
/// inject answers.
#[derive(Default)]
struct Pod {
    files: BTreeMap<String, Vec<u8>>,
    /// Answers given instead of the pod's, consumed in order, keyed by
    /// "METHOD target".
    inject: BTreeMap<String, Vec<Step>>,
    /// A PUT that stores the resource and then answers 502.
    store_then_502: bool,
    /// HEADs of the pause file left before it disappears.
    pause_heads: usize,
    /// HEADs of the before-result pause file left before it disappears.
    result_pause_heads: usize,
}

fn ack() -> Step {
    Step::status(
        200,
        format!(r#"{{"job":"{}","state":"succeeded"}}"#, "0e".repeat(16)).as_bytes(),
    )
}

fn answer(pod: &mut Pod, request: &Recorded) -> Step {
    let key = format!("{} {}", request.method, request.target);
    if let Some(list) = pod.inject.get_mut(&key) {
        if !list.is_empty() {
            return list.remove(0);
        }
    }
    let pause = format!("{}reports-input/{PAUSE_FILE}", self::pod());
    match (request.method.as_str(), request.target.as_str()) {
        ("GET", t) if t == format!("{}reports-input/", self::pod()) => Step::status(200, LISTING),
        ("HEAD", t) if t == pause => {
            if pod.pause_heads > 0 {
                pod.pause_heads -= 1;
                Step::status(200, b"")
            } else {
                Step::status(404, b"")
            }
        }
        ("PUT", t) => {
            if request.header("If-None-Match") != Some("*") {
                return Step::error(400, "test_requires_if_none_match");
            }
            if pod.files.contains_key(t) {
                return Step::status(412, b"");
            }
            pod.files.insert(t.to_owned(), request.body.clone());
            if std::mem::take(&mut pod.store_then_502) {
                return Step::status(502, b"");
            }
            Step::status(201, b"")
        }
        ("GET", t) => match pod.files.get(t) {
            Some(body) => Step::status(200, body),
            None => Step::status(404, b""),
        },
        ("HEAD", t) if t == format!("{}reports-input/{PAUSE_BEFORE_RESULT_FILE}", self::pod()) => {
            if pod.result_pause_heads > 0 {
                pod.result_pause_heads -= 1;
                Step::status(200, b"")
            } else {
                Step::status(404, b"")
            }
        }
        ("POST", LEASE_RESULT_PATH) => ack(),
        _ => Step::status(404, b""),
    }
}

fn run(
    pod: Pod,
    schedule: Schedule,
) -> (
    Finished,
    Vec<Recorded>,
    Arc<Mutex<Pod>>,
    ManualClock,
    String,
) {
    let clock = ManualClock::at(Duration::from_secs(T0));
    let shared = Arc::new(Mutex::new(pod));
    let state = Arc::clone(&shared);
    let server = ScriptedLeaseSocket::with_responder(
        &clock,
        Box::new(move |request| answer(&mut state.lock().expect("pod"), request)),
    );
    let client = LeaseClient::new(server.path(), env(schedule))
        .with_clock(clock.clone())
        .with_timeout(Duration::from_secs(5));
    let mut progress = Vec::new();
    let finished = report::run(&client, &mut progress);
    let progress = String::from_utf8(progress).expect("utf-8");
    (finished, server.recorded(), shared, clock, progress)
}

fn reported(recorded: &[Recorded]) -> Option<serde_json::Value> {
    recorded
        .iter()
        .find(|r| r.method == "POST" && r.target == LEASE_RESULT_PATH)
        .map(|r| serde_json::from_slice(&r.body).expect("result json"))
}

fn puts(recorded: &[Recorded]) -> usize {
    recorded.iter().filter(|r| r.method == "PUT").count()
}

#[test]
fn e3b_8b_the_report_writes_its_period_once_and_reports_created() {
    let (finished, recorded, pod, _, _) = run(Pod::default(), Schedule::Scheduled);
    assert_eq!(finished.exit_code(), 0, "{}", finished.to_line());
    let stored = pod
        .lock()
        .expect("pod")
        .files
        .get(&resource())
        .cloned()
        .expect("written");
    let body: ReportBody = serde_json::from_slice(&stored).expect("report body");
    assert_eq!(body.installation.to_string(), installation());
    assert_eq!(body.period, 9);
    assert_eq!(
        body.period_start.map(UnixTime::as_secs),
        Some(1_799_999_100)
    );
    assert_eq!(body.period_end.map(UnixTime::as_secs), Some(1_799_999_400));
    assert_eq!(
        body.listing_sha256.to_hex(),
        hex::encode(Sha256::digest(LISTING))
    );
    assert_eq!(
        body.listing_length,
        u64::try_from(LISTING.len()).expect("len")
    );
    let result = reported(&recorded).expect("reported");
    assert_eq!(
        result,
        serde_json::json!({
            "length": stored.len(),
            "outcome": "created",
            "resource": resource(),
            "sha256": hex::encode(Sha256::digest(&stored)),
        })
    );
    assert_eq!(puts(&recorded), 1);
    assert!(recorded
        .iter()
        .all(|r| r.header("Authorization") == Some(format!("Bearer {SECRET}").as_str())));
}

#[test]
fn e3b_8b_a_manual_installation_writes_null_bounds() {
    let (finished, _, pod, _, _) = run(Pod::default(), Schedule::Manual);
    assert_eq!(finished.exit_code(), 0);
    let stored = pod
        .lock()
        .expect("pod")
        .files
        .get(&resource())
        .cloned()
        .expect("written");
    let value: serde_json::Value = serde_json::from_slice(&stored).expect("json");
    assert_eq!(value["period_start"], serde_json::Value::Null);
    assert_eq!(value["period_end"], serde_json::Value::Null);
}

#[test]
fn e3b_18_an_existing_result_for_this_period_is_existing_and_left_alone() {
    // An earlier attempt wrote it from a different listing.
    let earlier = format!(
        r#"{{"installation":"{}","period":9,"period_start":null,"period_end":null,"listing_sha256":"{}","listing_length":1}}"#,
        installation(),
        "00".repeat(32)
    );
    let mut pod = Pod::default();
    pod.files.insert(resource(), earlier.clone().into_bytes());
    let (finished, recorded, pod, _, _) = run(pod, Schedule::Scheduled);
    assert_eq!(finished.exit_code(), 0);
    let result = reported(&recorded).expect("reported");
    assert_eq!(result["outcome"], "existing");
    assert_eq!(
        result["sha256"],
        hex::encode(Sha256::digest(earlier.as_bytes()))
    );
    assert_eq!(result["length"], earlier.len());
    assert_eq!(
        pod.lock().expect("pod").files[&resource()],
        earlier.as_bytes(),
        "never overwritten"
    );
    assert_eq!(puts(&recorded), 1);
}

#[test]
fn e3b_18_a_resource_for_another_period_or_unparsable_is_conflict() {
    for existing in [
        format!(r#"{{"installation":"{}","period":8}}"#, installation()),
        format!(r#"{{"installation":"{}","period":9}}"#, "ff".repeat(16)),
        "not json".to_owned(),
    ] {
        let mut pod = Pod::default();
        pod.files.insert(resource(), existing.clone().into_bytes());
        let (finished, recorded, pod, _, _) = run(pod, Schedule::Scheduled);
        assert_eq!(finished.exit_code(), 0, "{existing}");
        assert_eq!(
            reported(&recorded).expect("reported")["outcome"],
            "conflict",
            "{existing}"
        );
        assert_eq!(
            pod.lock().expect("pod").files[&resource()],
            existing.as_bytes()
        );
    }
}

#[test]
fn e3b_18_after_a_502_the_retry_is_the_same_conditional_put_and_finds_existing() {
    let pod = Pod {
        store_then_502: true,
        ..Pod::default()
    };
    let (finished, recorded, pod, clock, _) = run(pod, Schedule::Scheduled);
    assert_eq!(finished.exit_code(), 0, "{}", finished.to_line());
    let put_bodies: Vec<&Recorded> = recorded.iter().filter(|r| r.method == "PUT").collect();
    assert_eq!(put_bodies.len(), 2);
    assert_eq!(put_bodies[0].body, put_bodies[1].body);
    assert!(put_bodies
        .iter()
        .all(|r| r.header("If-None-Match") == Some("*")));
    let stored = pod.lock().expect("pod").files[&resource()].clone();
    let result = reported(&recorded).expect("reported");
    assert_eq!(result["outcome"], "existing");
    assert_eq!(result["sha256"], hex::encode(Sha256::digest(&stored)));
    assert_eq!(clock.sleeps(), vec![Duration::from_secs(2)]);
}

#[test]
fn e3b_19_the_report_rides_out_pod_auth_refused_and_a_gate_pause() {
    let mut pod = Pod::default();
    pod.inject.insert(
        format!("GET {}reports-input/", self::pod()),
        vec![Step::error(503, "gate_unavailable").with_header("Retry-After", "20")],
    );
    pod.inject.insert(
        format!("PUT {}", resource()),
        vec![
            Step::error(503, "pod_auth_refused").with_header("Retry-After", "5"),
            Step::error(503, "pod_auth_refused").with_header("Retry-After", "5"),
            Step::error(429, "rate_limited").with_header("Retry-After", "1"),
        ],
    );
    let (finished, recorded, _, clock, _) = run(pod, Schedule::Scheduled);
    assert_eq!(finished.exit_code(), 0, "{}", finished.to_line());
    assert_eq!(reported(&recorded).expect("reported")["outcome"], "created");
    assert_eq!(
        clock.sleeps(),
        [20, 5, 5, 8].map(Duration::from_secs).to_vec(),
        "each retry is a new request after max(table, Retry-After)"
    );
}

#[test]
fn e3b_8b_an_empty_403_reports_not_granted() {
    let mut pod = Pod::default();
    pod.inject
        .insert(format!("PUT {}", resource()), vec![Step::status(403, b"")]);
    let (finished, recorded, _, _, _) = run(pod, Schedule::Scheduled);
    assert_eq!(finished.exit_code(), 3);
    assert_eq!(
        reported(&recorded).expect("reported"),
        serde_json::json!({"length":null,"outcome":"not_granted","resource":null,"sha256":null})
    );
}

#[test]
fn e3b_19_a_507_reports_insufficient_storage_at_once() {
    let mut pod = Pod::default();
    pod.inject.insert(
        format!("PUT {}", resource()),
        vec![Step::error(507, "insufficient_storage")],
    );
    let (finished, recorded, _, clock, _) = run(pod, Schedule::Scheduled);
    assert_eq!(finished.exit_code(), 3);
    assert_eq!(
        reported(&recorded).expect("reported")["outcome"],
        "insufficient_storage"
    );
    assert_eq!(puts(&recorded), 1);
    assert_eq!(clock.sleeps(), Vec::<Duration>::new());
    match finished {
        Finished::Reported { result, .. } => {
            assert_eq!(result.outcome, Outcome::InsufficientStorage);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn e3b_19_a_revoked_lease_ends_the_job_without_a_result() {
    let mut pod = Pod::default();
    pod.inject.insert(
        format!("GET {}reports-input/", self::pod()),
        vec![Step::error(403, "lease_revoked")],
    );
    let (finished, recorded, _, _, _) = run(pod, Schedule::Scheduled);
    assert_eq!(finished.exit_code(), 2);
    assert_eq!(reported(&recorded), None);
    assert_eq!(recorded.len(), 1);
}

#[test]
fn e3b_18_the_pause_file_holds_the_write_until_it_goes() {
    let pod = Pod {
        pause_heads: 3,
        ..Pod::default()
    };
    let (finished, recorded, _, clock, progress) = run(pod, Schedule::Scheduled);
    assert_eq!(finished.exit_code(), 0);
    assert_eq!(clock.sleeps(), vec![Duration::from_secs(1); 3]);
    assert_eq!(progress.lines().count(), 1, "{progress}");
    assert!(progress.contains("paused"));
    let order: Vec<&str> = recorded.iter().map(|r| r.method.as_str()).collect();
    assert_eq!(
        order,
        ["GET", "HEAD", "HEAD", "HEAD", "HEAD", "PUT", "HEAD", "POST"]
    );
}

#[test]
fn e3b_21_a_withdrawal_during_the_pause_ends_the_job_before_any_write() {
    let mut pod = Pod {
        pause_heads: 100,
        ..Pod::default()
    };
    let pause = format!("HEAD {}reports-input/{PAUSE_FILE}", self::pod());
    pod.inject.insert(
        pause,
        vec![
            Step::status(200, b""),
            Step::status(200, b""),
            Step::error(403, "lease_revoked"),
        ],
    );
    let (finished, recorded, pod, _, _) = run(pod, Schedule::Scheduled);
    assert_eq!(finished.exit_code(), 2);
    assert_eq!(puts(&recorded), 0);
    assert_eq!(reported(&recorded), None);
    assert!(pod.lock().expect("pod").files.is_empty());
}

#[test]
fn e3b_18_the_pause_ends_at_the_retry_cut_off() {
    // Deadline T0 + 600: the cut-off is T0 + 540, so at most 540 one-second
    // waits, then the write is attempted.
    let pod = Pod {
        pause_heads: usize::MAX,
        ..Pod::default()
    };
    let (finished, recorded, _, clock, _) = run(pod, Schedule::Scheduled);
    assert_eq!(finished.exit_code(), 0);
    assert_eq!(clock.sleeps().len(), 540);
    assert_eq!(puts(&recorded), 1);
}

#[test]
fn e3b_18_the_result_pause_holds_the_report_after_the_write() {
    let pod = Pod {
        result_pause_heads: 2,
        ..Pod::default()
    };
    let (finished, recorded, pod, clock, progress) = run(pod, Schedule::Scheduled);
    assert_eq!(finished.exit_code(), 0);
    assert_eq!(clock.sleeps(), vec![Duration::from_secs(1); 2]);
    assert!(progress.contains(PAUSE_BEFORE_RESULT_FILE), "{progress}");
    let order: Vec<&str> = recorded.iter().map(|r| r.method.as_str()).collect();
    assert_eq!(
        order,
        ["GET", "HEAD", "PUT", "HEAD", "HEAD", "HEAD", "POST"]
    );
    assert!(
        pod.lock().expect("pod").files.contains_key(&resource()),
        "written before the pause"
    );
}
