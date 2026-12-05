//! The proxy socket's types: the poll query (Q7), the lease view's hex
//! members and the result idempotency key.

use serde_json::json;
use stratum_node_core::{DidNostr, JobOutcome, Sha256Digest};
use stratum_work_wire::lease::LeaseId;
use stratum_work_wire::proxy::{
    canonical_body_sha256, AppliedRevision, JobResult, LeaseView, LeaseViewQuery, Outcome,
    ResultReport, ViewLeaseState, MAX_WAIT_SECS,
};
use stratum_work_wire::{BootId, Epoch};

const APP: &str = "c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5";
const OWNER: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";

#[test]
fn e3b_12_the_poll_query_round_trips_and_refuses_malformed_parameters() {
    let boot = "01".repeat(16);
    let epoch = "02".repeat(16);
    let first = LeaseViewQuery::parse(&format!("proxy={boot}&wait=30")).expect("first poll");
    assert_eq!(first.applied, None, "no applied revision");
    assert_eq!(first.pod_auth_refused, 0, "count defaults to 0");
    let later = LeaseViewQuery::parse(&format!(
        "proxy={boot}&epoch={epoch}&after=12&wait=999&pod_auth_refused=4"
    ))
    .expect("later poll");
    assert_eq!(
        later.applied,
        Some(AppliedRevision {
            epoch: Epoch::from_bytes([2; 16]),
            rev: 12
        }),
        "applied"
    );
    assert_eq!(later.wait, MAX_WAIT_SECS, "wait clamped");
    assert_eq!(later.pod_auth_refused, 4, "count");
    for bad in [
        String::new(),
        format!("proxy={boot}&epoch={epoch}"),
        format!("proxy={boot}&after=1"),
        format!("proxy={boot}&proxy={boot}"),
        format!("proxy={boot}&gate={boot}"),
        format!("proxy={}", "AB".repeat(16)),
        format!("proxy={boot}&wait=-1"),
        format!("proxy={boot}&wait"),
        format!("proxy={boot}&pod_auth_refused=1e3"),
    ] {
        assert!(LeaseViewQuery::parse(&bad).is_err(), "{bad}");
    }
    let query = LeaseViewQuery {
        proxy: BootId::from_bytes([1; 16]),
        applied: None,
        wait: 0,
        pod_auth_refused: 0,
    };
    assert_eq!(
        LeaseViewQuery::parse(&query.to_query()).expect("round trip"),
        query,
        "round trip"
    );
}

#[test]
fn e3b_10_the_lease_view_carries_keys_as_bare_hex_and_ended_leases() {
    let view = json!({
        "epoch": "02".repeat(16),
        "rev": 3,
        "lease_secs": 300,
        "canonical_origin": "https://pod.example.org",
        "leases": [{
            "lease": "0a".repeat(16),
            "state": "ended",
            "secret_sha256": "ff".repeat(32),
            "installation": "0b".repeat(16),
            "app_pk": APP,
            "owner": OWNER,
            "generation": 1,
            "deadline": 1_800_000_000,
            "max_body_bytes": 65536,
            "containers": [{"path": "reports/", "modes": ["Read", "Write"], "operations": ["PUT"]}]
        }]
    });
    let parsed: LeaseView = serde_json::from_value(view.clone()).expect("parse");
    assert_eq!(parsed.leases[0].state, ViewLeaseState::Ended, "ended state");
    assert_eq!(
        parsed.leases[0].app_pk,
        DidNostr::from_hex(APP).expect("app"),
        "app key"
    );
    assert_eq!(
        serde_json::to_value(&parsed).expect("json"),
        view,
        "round trip, hex keys"
    );
    let mut did = view;
    did["leases"][0]["owner"] = json!(format!("did:nostr:{OWNER}"));
    assert!(
        serde_json::from_value::<LeaseView>(did).is_err(),
        "did text refused"
    );
}

fn report() -> ResultReport {
    ResultReport {
        length: Some(120),
        lease: LeaseId::from_bytes([1; 16]),
        outcome: Outcome::Created,
        resource: Some(format!("/pods/{OWNER}/reports/x-1.json")),
        sha256: Some(Sha256Digest::of(b"body")),
    }
}

#[test]
fn e3b_18_the_result_key_ignores_layout_and_changes_with_every_member() {
    let base = report();
    let key = canonical_body_sha256(&base);
    let text = serde_json::to_string(&base).expect("json");
    let value: serde_json::Value = serde_json::from_str(&text).expect("value");
    let reordered = format!(
        r#"{{ "sha256" : {}, "resource": {}, "outcome": "created", "lease": "{}", "length": 120 }}"#,
        value["sha256"], value["resource"], base.lease
    );
    let again: ResultReport = serde_json::from_str(&reordered).expect("parse");
    assert_eq!(canonical_body_sha256(&again), key, "layout does not matter");
    let variants = [
        ResultReport {
            length: Some(121),
            ..report()
        },
        ResultReport {
            length: None,
            ..report()
        },
        ResultReport {
            lease: LeaseId::from_bytes([2; 16]),
            ..report()
        },
        ResultReport {
            outcome: Outcome::Existing,
            ..report()
        },
        ResultReport {
            resource: None,
            ..report()
        },
        ResultReport {
            sha256: None,
            ..report()
        },
    ];
    for variant in variants {
        assert_ne!(canonical_body_sha256(&variant), key, "{variant:?}");
    }
    assert!(
        text.starts_with(r#"{"length":120,"lease":"#),
        "alphabetical member order: {text}"
    );
}

#[test]
fn e3b_18_result_bodies_refuse_unknown_members_and_unknown_outcomes() {
    let job = r#"{"length":null,"outcome":"not_granted","resource":null,"sha256":null}"#;
    let parsed: JobResult = serde_json::from_str(job).expect("job result");
    let forwarded = parsed.for_lease(LeaseId::from_bytes([5; 16]));
    assert_eq!(forwarded.outcome, Outcome::NotGranted, "outcome");
    assert_eq!(
        JobOutcome::from(forwarded.outcome),
        JobOutcome::NotGranted,
        "job outcome"
    );
    let with_lease = r#"{"lease":"00000000000000000000000000000000","length":null,"outcome":"created","resource":null,"sha256":null}"#;
    assert!(
        serde_json::from_str::<JobResult>(with_lease).is_err(),
        "a job may not name a lease"
    );
    let limits = r#"{"length":null,"outcome":"limits_not_applied","resource":null,"sha256":null}"#;
    assert!(
        serde_json::from_str::<JobResult>(limits).is_err(),
        "not a job's outcome"
    );
}
