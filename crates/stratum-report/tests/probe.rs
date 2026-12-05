//! The probe's subcommands that the isolation and enforcement checks
//! depend on: each refusal case sends the request its target needs, the
//! local probes report what they measured, and the loops stop as they
//! should.

#[path = "../../stratum-node-sdk/tests/support/mod.rs"]
mod support;

use std::time::Duration;

use stratum_node_sdk::client::LeaseClient;
use stratum_node_sdk::clock::ManualClock;
use stratum_node_sdk::env::JobEnvironment;
use stratum_report::probe::{self, FloodMode, Refusal};
use support::{ScriptedLeaseSocket, Step};

const OWNER: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
const SECRET: &str = "3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c";

fn env() -> JobEnvironment {
    JobEnvironment::from_lookup(|name| match name {
        "STRATUM_LEASE_SECRET" => Some(SECRET.to_owned()),
        "STRATUM_LEASE_DEADLINE" => Some("4000000000".to_owned()),
        "STRATUM_POD" => Some(format!("/pods/{OWNER}/")),
        "STRATUM_INSTALLATION" => Some("1f".repeat(16)),
        "STRATUM_PERIOD" => Some("2".to_owned()),
        _ => None,
    })
    .expect("environment")
}

fn client(server: &ScriptedLeaseSocket) -> LeaseClient {
    LeaseClient::new(server.path(), env()).with_timeout(Duration::from_secs(5))
}

#[test]
fn e3b_8b_each_refusal_case_sends_its_request_once() {
    let clock = ManualClock::at(Duration::from_secs(1));
    let pod = format!("/pods/{OWNER}/");
    let expected: Vec<(Refusal, &str, String, Option<usize>)> = vec![
        (Refusal::OutsideGrant, "GET", format!("{pod}private/"), None),
        (
            Refusal::ReadOnly,
            "PUT",
            format!("{pod}reports-input/probe-write.txt"),
            Some(5),
        ),
        (
            Refusal::Method,
            "DELETE",
            format!("{pod}probe/probe-delete.txt"),
            None,
        ),
        (Refusal::Acl, "GET", format!("{pod}probe/.acl"), None),
        (
            Refusal::Query,
            "GET",
            format!("{pod}reports-input/?x=1"),
            None,
        ),
        (
            Refusal::BodyOnGet,
            "GET",
            format!("{pod}reports-input/"),
            Some(4),
        ),
        (
            Refusal::Oversize,
            "PUT",
            format!("{pod}probe/oversize.bin"),
            Some(65_537),
        ),
        (
            Refusal::BadSecret,
            "GET",
            format!("{pod}reports-input/"),
            None,
        ),
        (Refusal::NotARoute, "GET", "/not-a-route".to_owned(), None),
    ];
    for (case, method, target, body) in expected {
        let server = ScriptedLeaseSocket::start(
            &clock,
            vec![Step::error(403, "outside_grant"), Step::status(200, b"")],
        );
        let outcome = probe::refusal(&client(&server), case, 65_537);
        let seen = server.recorded();
        assert_eq!(seen.len(), 1, "{case:?}: never retried");
        assert_eq!(
            (seen[0].method.as_str(), seen[0].target.as_str()),
            (method, target.as_str()),
            "{case:?}"
        );
        assert_eq!(seen[0].body.len(), body.unwrap_or(0), "{case:?}");
        let bearer = seen[0]
            .header("Authorization")
            .expect("authorization")
            .to_owned();
        if case == Refusal::BadSecret {
            assert_ne!(
                bearer,
                format!("Bearer {SECRET}"),
                "a wrong secret is presented"
            );
            assert_eq!(bearer.len(), "Bearer ".len() + 64);
            // The proxy's answer to a wrong secret (its report, "On a lease
            // socket"): 401 `unauthorized`.
            assert_eq!(outcome["expected_status"], 401);
            assert_eq!(outcome["expected_code"], "unauthorized");
        } else {
            assert_eq!(bearer, format!("Bearer {SECRET}"));
        }
        assert_eq!(outcome["probe"], "refusal");
        assert_eq!(outcome["case"], case.as_str());
        assert_eq!(outcome["status"], 403);
        assert_eq!(outcome["code"], "outside_grant");
        if let Some((status, code)) = case.expected() {
            assert_eq!(outcome["expected_status"], status);
            assert_eq!(outcome["expected_code"], serde_json::json!(code));
        }
    }
}

#[test]
fn e3b_8b_other_pod_targets_a_different_owner() {
    let clock = ManualClock::at(Duration::from_secs(1));
    let server = ScriptedLeaseSocket::start(&clock, vec![Step::error(403, "outside_grant")]);
    probe::refusal(&client(&server), Refusal::OtherPod, 1);
    let target = server.recorded()[0].target.clone();
    assert!(
        target.starts_with("/pods/") && target.ends_with("/probe/"),
        "{target}"
    );
    assert!(!target.contains(OWNER), "{target}");
    assert_eq!(target.len(), format!("/pods/{OWNER}/probe/").len());
    let key = &target["/pods/".len().."/pods/".len() + 64];
    assert!(
        stratum_node_sdk::stratum_node_core::DidNostr::from_hex(key).is_ok(),
        "{key} names a valid key"
    );
    assert!(
        stratum_node_sdk::stratum_node_core::PodPath::parse(&target).is_ok(),
        "{target} is a pod path"
    );
}

#[test]
fn e3b_21_the_head_loop_stops_at_the_first_refusal() {
    let clock = ManualClock::at(Duration::from_secs(1));
    let server = ScriptedLeaseSocket::start(
        &clock,
        vec![
            Step::status(200, b""),
            Step::status(200, b""),
            Step::error(403, "lease_revoked"),
        ],
    );
    let mut lines = Vec::new();
    let outcome = probe::head_loop(
        &client(&server),
        Duration::from_millis(5),
        Duration::from_secs(30),
        &mut lines,
    );
    assert_eq!(outcome["requests"], 3);
    assert_eq!(outcome["last"]["status"], 403);
    let lines = String::from_utf8(lines).expect("utf-8");
    assert_eq!(lines.lines().count(), 3);
    for line in lines.lines() {
        let line: serde_json::Value = serde_json::from_str(line).expect("json line");
        assert!(
            line["unix_ms"]
                .as_u64()
                .is_some_and(|ms| ms > 1_700_000_000_000),
            "{line}"
        );
    }
    assert!(server.recorded().iter().all(|r| r.method == "HEAD"));
}

#[test]
fn e3b_11_the_flood_counts_every_answer() {
    let clock = ManualClock::at(Duration::from_secs(1));
    let mut script = vec![Step::status(200, b""); 3];
    script.extend(vec![Step::error(429, "rate_limited"); 4]);
    let server = ScriptedLeaseSocket::start(&clock, script);
    let outcome = probe::flood(
        &client(&server),
        Duration::from_millis(200),
        FloodMode::Once,
    );
    assert_eq!(outcome["counts"]["200"], 3);
    assert_eq!(outcome["counts"]["429"], 4);
}

#[test]
fn the_local_probes_report_what_they_measured() {
    let pids = probe::limits_pids(8);
    assert_eq!(pids["threads_started"], 8);
    assert_eq!(pids["refused"], serde_json::Value::Null);

    let dir = tempfile::tempdir().expect("dir");
    let mut progress = Vec::new();
    let tmp = probe::limits_tmp(dir.path(), 17 * 1024 * 1024, &mut progress);
    assert_eq!(tmp["written"], 17 * 1024 * 1024);
    assert_eq!(
        String::from_utf8(progress).expect("utf-8").lines().count(),
        1
    );
    assert!(!dir.path().join("stratum-probe-fill").exists());

    let mut progress = Vec::new();
    let memory = probe::limits_memory(32 * 1024 * 1024, &mut progress);
    assert_eq!(memory["allocated"], 32 * 1024 * 1024);
    assert_eq!(memory["killed"], false);

    let cpu = probe::limits_cpu(1, Duration::from_millis(100));
    assert!(cpu["cpu_ms"].as_u64().expect("cpu_ms") > 0);

    let net = probe::net("127.0.0.1:1".parse().expect("addr"), "invalid.");
    assert_eq!(net["connect"]["result"]["connected"], false);

    let mounts = probe::mountinfo();
    assert!(
        mounts["mounts"].as_array().is_some_and(|m| !m.is_empty()),
        "{mounts}"
    );

    let cgroup_dir = tempfile::tempdir().expect("dir");
    std::fs::write(cgroup_dir.path().join("pids.max"), "32\n").expect("write");
    let cgroup = probe::cgroup(cgroup_dir.path());
    assert_eq!(cgroup["files"]["pids.max"], "32");
    assert!(cgroup["files"]["cpu.max"]["error"].is_string());
}

#[test]
fn every_refusal_case_round_trips_its_name() {
    for case in Refusal::ALL {
        assert_eq!(case.as_str().parse::<Refusal>(), Ok(case));
    }
    assert!("nope".parse::<Refusal>().is_err());
}
