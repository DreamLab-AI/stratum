//! Plan risk 1: a lease secret never appears in a log line, an error body,
//! a `Debug` output or a normalised profile. The canary is the secret
//! every test request in this binary carries.

use serde_json::json;

use super::{
    blocking, capture_logs, daemon, did, lease, logs, node, raw, request, request_json, serve_on,
    BRIDGE, CANARY,
};
use crate::backend::ContainerSpec;
use crate::profile::{build_spec, normalise};

fn assert_clean(what: &str, text: &str) {
    assert!(
        !text.to_ascii_lowercase().contains(CANARY),
        "{what} carries the lease secret"
    );
}

/// Bodies that carry the canary, each refused at a different step, then
/// one accepted.
fn canary_bodies() -> Vec<(&'static str, Vec<u8>)> {
    let mut bodies: Vec<(&str, Vec<u8>)> = Vec::new();
    let mut extra = request_json(did(2), lease(1));
    extra["env"]["STRATUM_EXTRA"] = json!(CANARY);
    bodies.push((
        "an extra name holding the canary",
        serde_json::to_vec(&extra).expect("json"),
    ));
    let mut upper = request_json(did(2), lease(1));
    upper["env"]["STRATUM_LEASE_SECRET"] = json!(CANARY.to_uppercase());
    bodies.push((
        "a secret in upper case",
        serde_json::to_vec(&upper).expect("json"),
    ));
    let mut long = request_json(did(2), lease(1));
    long["env"]["STRATUM_LEASE_SECRET"] = json!(format!("{CANARY}0"));
    bodies.push((
        "a secret one digit long",
        serde_json::to_vec(&long).expect("json"),
    ));
    let mut wrong_type = request_json(did(2), lease(1));
    wrong_type["lease"] = json!(CANARY);
    bodies.push((
        "the canary as the lease",
        serde_json::to_vec(&wrong_type).expect("json"),
    ));
    let mut over = request_json(did(2), lease(1));
    over["limits"]["pids"] = json!(100_000);
    bodies.push((
        "an over-ceiling limit",
        serde_json::to_vec(&over).expect("json"),
    ));
    let mut expired = request_json(did(2), lease(1));
    expired["not_after"] = json!(1);
    bodies.push((
        "an expired create",
        serde_json::to_vec(&expired).expect("json"),
    ));
    bodies.push((
        "an identity conflict",
        serde_json::to_vec(&request_json(did(2), lease(9))).expect("json"),
    ));
    let truncated = serde_json::to_vec(&request_json(did(2), lease(1))).expect("json");
    bodies.push((
        "a truncated body",
        truncated[..truncated.len() - 3].to_vec(),
    ));
    bodies.push((
        "a valid create",
        serde_json::to_vec(&request_json(did(2), lease(1))).expect("json"),
    ));
    bodies
}

#[tokio::test(flavor = "multi_thread")]
async fn e3b_30_the_lease_secret_never_appears_in_answers_logs_or_debug_output() {
    capture_logs();
    let backend = daemon();
    let mut conflicting = build_spec(&node(), BRIDGE, &request(did(2), lease(9)));
    conflicting.memory_swap = -1;
    backend.adopt(
        conflicting,
        stratum_work_wire::runner::ContainerState::Running,
    );
    let served = serve_on(node(), backend).await;
    let socket = served.socket.clone();

    let bodies = canary_bodies();

    let answers = blocking(move || {
        bodies
            .into_iter()
            .map(|(what, body)| (what, raw(&socket, "POST", "/v1/containers", Some(&body))))
            .collect::<Vec<_>>()
    })
    .await;
    for (what, (status, body)) in &answers {
        assert_clean(&format!("the answer to {what} ({status})"), body);
    }
    let statuses: Vec<u16> = answers.iter().map(|(_, (status, _))| *status).collect();
    assert_eq!(
        statuses,
        vec![400, 400, 400, 400, 400, 409, 409, 400, 200],
        "each step reached"
    );

    // The secret did reach the container's environment: the positive
    // control that the search above can find it.
    let specs = served.backend.created_specs();
    let spec: &ContainerSpec = specs.last().expect("one create reached the daemon");
    let env: Vec<&str> = spec.env.expose().iter().map(|v| v.as_str()).collect();
    assert!(
        env.contains(&format!("STRATUM_LEASE_SECRET={CANARY}").as_str()),
        "the secret passes into the container's environment"
    );

    // Debug output of everything that held it.
    assert_clean(
        "the request's Debug",
        &format!("{:?}", request(did(2), lease(1))),
    );
    assert_clean("the spec's Debug", &format!("{spec:?}"));
    assert_clean(
        "the recorded calls' Debug",
        &format!("{:?}", served.backend.calls()),
    );

    // A normalised profile of an inspect holding it.
    let inspect = json!({"Config": {"Env": [format!("STRATUM_LEASE_SECRET={CANARY}")]}});
    let profile = normalise(&inspect).expect("normalises");
    assert_clean(
        "the normalised profile",
        &serde_json::to_string(&profile).expect("json"),
    );

    // Every log line every test in this binary wrote so far, at trace.
    let logged = logs();
    assert!(
        logged.contains("create refused"),
        "the log capture works: {logged}"
    );
    assert_clean("the runner's log", &logged);
}
