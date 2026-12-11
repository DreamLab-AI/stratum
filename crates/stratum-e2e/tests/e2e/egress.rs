//! Step 4f, slice 3, end to end: approved egress for jobs, with the real
//! binaries (`stratumd`, `stratum-gate`, `stratum-signer`, the pod server,
//! `stratum-pod-proxy`, `stratum-runner` on the fake engine, and
//! `stratum-egress-jobs`) and the real client.
//!
//! The job is `stratum-probe` in plan mode with its `egress` step: it opens
//! one tunnel through the lease's egress socket and prints the status and
//! reason the service answered.
//!
//! What this proves, and what it does not: the consent, the view, the mount,
//! the launch's wait for the service, the exact-destination rule and the
//! audit run here through real processes. A byte through a tunnel to a
//! destination is not run here: the real service refuses every address that
//! is not public, so no listener on this machine is reachable through it
//! (the service's own tests use an injected resolver and connector; a real
//! tunnel is host-only, SJ116 and SJ117). The probe's attempt at a listed
//! name therefore ends in a refusal after the allowlist (or, with a
//! resolver, a tunnel); what the tests require is that it is **not** refused
//! as unlisted.
//!
//! - SJ85, SJ87, SJ88, SJ89: the consent over raw signed requests.
//! - SJ91, SJ92, SJ94, SJ95, SJ98, SJ105, SJ107: one installation, one job
//!   with a socket, the destinations it may reach, and the audit.
//! - SJ94: a job whose lease no egress service holds gets no container.

use std::time::Duration;

use serde_json::{json, Value};
use stratum_store::JobState;

use crate::support::work::{image_id, probe_manifest, JobImage, Part, WorkStack};
use crate::support::{now_secs, path_str, random_hex16, write_file};

/// How long a job may take from its run to its result.
const JOB: Duration = Duration::from_secs(40);

const LISTED: &str = "api.example.invalid";
const UNLISTED: &str = "other.example.invalid";

/// The probe's manifest, declaring one external destination and a secret.
fn manifest(name: &str) -> Value {
    let mut manifest = probe_manifest(name, &image_id(name));
    manifest["secrets"] = json!([{"name": "api_token"}]);
    manifest["egress"] = json!({"external": [{"host": LISTED, "port": 443}]});
    manifest
}

/// `stratum application add`, approving the external class as asked.
fn approve(stack: &WorkStack, manifest: &Value, approve_egress: bool) -> String {
    let file = stack
        .node
        .dirs
        .work
        .join(format!("manifest-{}.json", random_hex16()));
    write_file(&file, manifest.to_string().as_bytes());
    let mut args = vec!["--json", "application", "add", path_str(&file), "--yes"];
    if approve_egress {
        args.extend(["--approve-egress", "external"]);
    }
    let run = stack.node.admin(&args).ok();
    let json = run.json();
    json["result"]["application"]
        .as_str()
        .unwrap_or_else(|| panic!("an application ID: {run}"))
        .to_owned()
}

fn set_approval(stack: &WorkStack, application: &str, on: bool) {
    stack
        .node
        .admin(&[
            "--json",
            "application",
            "egress",
            application,
            "--external",
            if on { "on" } else { "off" },
            "--yes",
        ])
        .ok();
}

/// The egress probe lines every container printed, in order.
fn egress_lines(stack: &WorkStack) -> Vec<Value> {
    stack
        .fake
        .job_output()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|line| line["probe"] == "egress")
        .collect()
}

fn installation_of(report: &Value) -> String {
    report["installation"]
        .as_str()
        .unwrap_or_else(|| panic!("an installation ID: {report}"))
        .to_owned()
}

/// A raw signed request as `tenant`, at the current time.
fn call(
    stack: &WorkStack,
    tenant: &crate::support::Tenant,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> (u16, Value) {
    let bytes = body.map(Value::to_string);
    stack.tenant_signed_at(
        tenant,
        method,
        path,
        bytes.as_deref().map(str::as_bytes),
        now_secs(),
    )
}

/// SJ91, SJ92, SJ94, SJ95, SJ98, SJ105, SJ107: the whole life of a job with
/// approved egress.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario walked in order: approve, consent, run, refuse, audit"
)]
fn sj94_a_job_with_approved_egress_gets_its_socket_and_reaches_only_its_list() {
    let t0 = now_secs();
    let mut stack = WorkStack::fresh_with_clock(
        vec![JobImage::probe("net", &[])],
        &["egress.external_enabled=true"],
        &t0.to_string(),
    );
    stack.start(Part::Egress);
    let app = approve(&stack, &manifest("net"), true);
    let a = stack.member("a", b"a's input");
    stack
        .node
        .put(
            &a,
            "reports-input/probe-plan.json",
            format!(
                r#"[["egress","--host","{LISTED}"],["egress","--host","{UNLISTED}"],["egress","--host","93.184.216.34"]]"#
            )
            .as_bytes(),
        )
        .ok();

    // The install prints the terms and consents to the client's hash; the
    // node stored the destinations it computed.
    let installed = stack.as_member(&a, &["--json", "app", "install", &app, "--yes"]).ok();
    let report = installed.json();
    assert_eq!(report["consented"], true, "{installed}");
    let ia = installation_of(&report);
    assert_eq!(
        report["egress"]["destinations"],
        json!([{"host": LISTED, "port": 443}]),
        "SJ86"
    );
    assert_eq!(report["egress"]["secrets"], json!(["api_token"]));
    assert_eq!(stack.audited("installation.egress_consented", &ia), 1);
    let shown = stack.as_member(&a, &["--json", "app", "egress", &ia]).ok().json();
    assert_eq!(shown["egress"]["consented"], json!([{"host": LISTED, "port": 443}]), "SJ107");
    assert_eq!(shown["egress"]["in_force"], shown["egress"]["consented"]);
    assert_eq!(shown["disabled"], false);

    // Run: the launch waits for the egress service to hold the lease, the
    // runner mounts the lease's egress directory, and the probe tries three
    // destinations.
    stack.run_period(&a, &ia, 0);
    // The probe reports no result, so its attempt is counted and the job
    // waits for the next one.
    let done = stack.wait_store_job(&ia, 0, JOB, |job| {
        job.state() == JobState::Pending && job.attempts() == 1
    });
    assert_eq!(done.attempts(), 1);
    let creates = stack.fake.creates();
    assert_eq!(creates.len(), 1, "one container");
    let mounts = creates[0]["HostConfig"]["Mounts"]
        .as_array()
        .expect("mounts");
    let egress_mount = mounts
        .iter()
        .find(|mount| mount["Target"] == "/run/stratum-egress")
        .unwrap_or_else(|| panic!("SJ95, the egress mount: {mounts:?}"));
    assert_eq!(egress_mount["ReadOnly"], true);
    let source = egress_mount["Source"].as_str().expect("source");
    assert!(
        source.starts_with(stack.dirs.egress_bridge.to_str().expect("utf-8")),
        "built from the runner's own egress bridge: {source}"
    );
    assert_eq!(creates[0]["HostConfig"]["NetworkMode"], "none", "no network of its own");
    assert_eq!(
        creates[0]["Labels"]["org.stratum.profile"], "job/2",
        "the profile of a job with egress"
    );

    let lines = egress_lines(&stack);
    assert_eq!(lines.len(), 3, "{lines:#?}");
    let by_host = |host: &str| {
        lines
            .iter()
            .find(|line| line["host"] == host)
            .unwrap_or_else(|| panic!("a line for {host}: {lines:#?}"))
    };
    assert_eq!(by_host(UNLISTED)["status"], 403, "SJ98");
    assert_eq!(by_host(UNLISTED)["reason"], "not_listed");
    assert_eq!(by_host("93.184.216.34")["status"], 403, "an IP literal is never listed");
    assert_eq!(by_host("93.184.216.34")["reason"], "not_listed");
    let listed = by_host(LISTED);
    assert_ne!(
        listed["reason"], "not_listed",
        "the listed name passed the allowlist: {listed}"
    );

    // When the lease has ended the controller writes one record per
    // destination and reason, and never a byte of content (SJ105). The
    // service reports every second.
    crate::support::eventually("the egress audit records", Duration::from_secs(20), || {
        (stack.audited("egress.refused", &ia) >= 2).then_some(())
    });
    let refused: Vec<_> = stack
        .audit()
        .into_iter()
        .filter(|(action, _)| action == "egress.refused")
        .map(|(_, detail)| detail)
        .collect();
    assert!(
        refused
            .iter()
            .any(|d| d.get("host").map(String::as_str) == Some(UNLISTED)
                && d.get("reason").map(String::as_str) == Some("not_listed")),
        "{refused:#?}"
    );
    for record in &refused {
        for key in record.keys() {
            assert!(
                ["lease", "installation", "host", "port", "reason", "count"].contains(&key.as_str()),
                "no other member: {key}"
            );
        }
    }
}

/// SJ94: the service does not hold the lease, so the job is given no
/// container; and a job without approved egress is launched without any
/// wait and without the mount.
#[test]
fn sj94_without_a_service_the_lease_expires_and_without_egress_nothing_waits() {
    let t0 = now_secs();
    let stack = WorkStack::fresh_with_clock(
        vec![JobImage::probe("net", &[]), JobImage::probe("plain", &[])],
        &["egress.external_enabled=true"],
        &t0.to_string(),
    );
    // No egress service is started.
    let app = approve(&stack, &manifest("net"), true);
    let a = stack.member("a", b"a's input");
    stack
        .node
        .put(&a, "reports-input/probe-plan.json", br#"[["pause","--millis","1"]]"#)
        .ok();
    let ia = installation_of(&stack.install(&a, &app, &[]));
    stack.run_period(&a, &ia, 0);
    // The launch waits for a service that is not there: no container.
    std::thread::sleep(Duration::from_secs(4));
    assert!(stack.fake.creates().is_empty(), "no container was created");
    // The lease's deadline passes: it expires from `claimed`, still without
    // a container, and the attempt is not counted (the runner never began).
    stack.set_clock(&(t0 + 3_600).to_string());
    crate::support::eventually("the lease to expire", Duration::from_secs(40), || {
        stack
            .audit()
            .iter()
            .any(|(action, detail)| {
                action == "lease.expired"
                    && detail.values().any(|v| v == &ia)
                    && detail.get("from").map(String::as_str) == Some("claimed")
            })
            .then_some(())
    });
    assert!(stack.fake.creates().is_empty(), "and never a container");

    // An application without egress: no wait, no mount. (The clock goes
    // back to the real time so that requests are signed within a minute
    // of it.)
    stack.set_clock(&now_secs().to_string());
    let mut plain = probe_manifest("plain", &image_id("plain"));
    plain["secrets"] = json!([{"name": "api_token"}]);
    let plain_app = approve(&stack, &plain, false);
    let b = stack.member("b", b"b's input");
    stack
        .node
        .put(&b, "reports-input/probe-plan.json", br#"[["pause","--millis","1"]]"#)
        .ok();
    let ib = installation_of(&stack.install(&b, &plain_app, &[]));
    stack.run_period(&b, &ib, 0);
    let ran = stack.wait_store_job(&ib, 0, JOB, |job| {
        job.state() == JobState::Pending && job.attempts() == 1
    });
    assert_eq!(ran.attempts(), 1);
    let creates = stack.fake.creates();
    assert_eq!(creates.len(), 1);
    let mounts = creates[0]["HostConfig"]["Mounts"].as_array().expect("mounts");
    assert!(
        mounts.iter().all(|m| m["Target"] != "/run/stratum-egress"),
        "no egress mount: {mounts:?}"
    );
    assert_eq!(creates[0]["Labels"]["org.stratum.profile"], "job/1");
}

/// SJ85, SJ87, SJ88, SJ89 over raw signed requests: the consent carries only
/// a hash; a hash that is missing or not the node's is `terms_changed` and
/// commits nothing; what is stored is the node's computation; and a later
/// approval moves nothing an installation consented to.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario of consents walked in order"
)]
fn sj87_sj88_sj89_the_consent_binds_what_the_node_computes() {
    let stack = WorkStack::fresh_with(
        vec![JobImage::probe("terms", &[])],
        &["egress.external_enabled=true"],
    );
    let app = approve(&stack, &manifest("terms"), true);
    let a = stack.member("a", b"a's input");

    let create = |op: &str| {
        let (status, answer) = call(
            &stack,
            &a,
            "POST",
            "/api/v1/installations",
            Some(&json!({"operation_id": op, "application": app, "schedule_secs": 0, "workspace": "none"})),
        );
        assert_eq!(status, 200, "{answer}");
        answer
    };
    let consent = |installation: &str, op: &str, extra: Value| {
        let mut body = json!({"operation_id": op, "read_back": true});
        for (key, value) in extra.as_object().expect("object") {
            body[key] = value.clone();
        }
        call(
            &stack,
            &a,
            "POST",
            &format!("/api/v1/installations/{installation}/consent"),
            Some(&body),
        )
    };

    let first = create("c-1");
    let i1 = first["installation"].as_str().expect("id").to_owned();
    let grant = first["grant"]["sha256"].clone();
    let offered_hash = first["egress"]["terms_sha256"].clone();
    assert_eq!(first["egress"]["destinations"], json!([{"host": LISTED, "port": 443}]));

    // No hash, and the hash of a wider set the member might have been shown:
    // `terms_changed`, and the installation is still waiting.
    let wider = {
        use stratum_node_core::{ApplicationId, EgressDestination, EgressTerms, InstallationId};
        EgressTerms::new(
            i1.parse::<InstallationId>().expect("id"),
            app.parse::<ApplicationId>().expect("id"),
            vec![
                EgressDestination::new(LISTED, 443).expect("name"),
                EgressDestination::new("evil.example.invalid", 443).expect("name"),
            ],
            vec!["api_token".to_owned()],
        )
        .sha256()
    };
    for (op, extra) in [
        ("c-a", json!({"grant_sha256": grant})),
        ("c-b", json!({"grant_sha256": grant, "egress_terms_sha256": wider})),
        ("c-c", json!({"grant_sha256": grant, "egress_terms_sha256": "00".repeat(32)})),
    ] {
        let (status, answer) = consent(&i1, op, extra);
        assert_eq!(
            (status, answer["error"]["code"].as_str()),
            (409, Some("terms_changed")),
            "SJ87 {op}: {answer}"
        );
    }
    let (status, shown) = call(&stack, &a, "GET", &format!("/api/v1/installations/{i1}"), None);
    assert_eq!(status, 200);
    assert_eq!(shown["state"], "pending_consent", "nothing was committed: {shown}");
    assert_eq!(stack.audited("installation.egress_consented", &i1), 0);

    // A consent that names destinations is not a consent body at all: the
    // body has no member for them (SJ88).
    let (status, answer) = consent(
        &i1,
        "c-d",
        json!({"grant_sha256": grant, "egress_terms_sha256": offered_hash,
               "destinations": [{"host": "evil.example.invalid", "port": 443}]}),
    );
    assert_eq!(status, 400, "an unknown member is refused: {answer}");
    let (status, shown) = call(&stack, &a, "GET", &format!("/api/v1/installations/{i1}"), None);
    assert_eq!((status, shown["state"].as_str()), (200, Some("pending_consent")));

    // The pending installation's view shows the offer, which is how the
    // terms are read again.
    let (status, view) = call(&stack, &a, "GET", &format!("/api/v1/installations/{i1}/egress"), None);
    assert_eq!(status, 200, "{view}");
    assert_eq!(view["offered"]["terms_sha256"], offered_hash);
    assert_eq!(view["consented"], json!([]));

    // The right hash: consent. What is stored is the node's own set.
    let (status, answer) = consent(
        &i1,
        "c-e",
        json!({"grant_sha256": grant, "egress_terms_sha256": offered_hash}),
    );
    assert_eq!(status, 200, "{answer}");
    let (_, view) = call(&stack, &a, "GET", &format!("/api/v1/installations/{i1}/egress"), None);
    assert_eq!(view["consented"], json!([{"host": LISTED, "port": 443}]));
    assert_eq!(view["terms_sha256"], offered_hash);
    assert_eq!(view["in_force"], view["consented"]);
    assert_eq!(stack.audited("installation.egress_consented", &i1), 1);

    // SJ85: the administrator withdraws the approval: nothing is in force
    // now; approving again restores exactly what was consented to.
    set_approval(&stack, &app, false);
    let (_, view) = call(&stack, &a, "GET", &format!("/api/v1/installations/{i1}/egress"), None);
    assert_eq!(view["consented"], json!([{"host": LISTED, "port": 443}]));
    assert_eq!(view["in_force"], json!([]), "SJ85: the approval narrows at once");
    assert_eq!(stack.audited("application.egress_changed", &app), 1);

    // SJ87/SJ89: with the approval off, a new installation is offered no
    // egress; it consents with no hash, and approving again gives it
    // nothing: it consented to nothing.
    let second = create("c-2");
    assert!(second["egress"].is_null(), "nothing is offered: {second}");
    let i2 = second["installation"].as_str().expect("id").to_owned();
    let (status, answer) = consent(&i2, "c-f", json!({"grant_sha256": second["grant"]["sha256"]}));
    assert_eq!(status, 200, "{answer}");
    set_approval(&stack, &app, true);
    let (_, view) = call(&stack, &a, "GET", &format!("/api/v1/installations/{i2}/egress"), None);
    assert_eq!(view["consented"], json!([]));
    assert_eq!(view["in_force"], json!([]), "SJ89: approving later gives it nothing");
    let (_, view) = call(&stack, &a, "GET", &format!("/api/v1/installations/{i1}/egress"), None);
    assert_eq!(view["in_force"], view["consented"], "and the first is as it was");

    // Another member cannot read it; the administrator's route is not a
    // member route.
    let b = stack.member("b", b"b's input");
    let (status, _) = call(&stack, &b, "GET", &format!("/api/v1/installations/{i1}/egress"), None);
    assert_eq!(status, 403);
    let (status, _) = call(
        &stack,
        &a,
        "POST",
        &format!("/api/v1/applications/{app}/egress"),
        Some(&json!({"node": stack.node.node_did, "operation_id": "x", "external": true})),
    );
    assert!(status == 403 || status == 404, "a member may not approve: {status}");
}

/// SJ91: the controller's egress socket is its own, and serves one route;
/// the pod proxy's socket does not serve it.
#[test]
fn sj91_the_egress_socket_serves_only_the_egress_route() {
    use std::io::{Read as _, Write as _};
    use std::os::unix::net::UnixStream;

    let stack = WorkStack::fresh_with(vec![JobImage::probe("sock", &[])], &[]);
    assert_ne!(stack.dirs.egress_run, stack.dirs.proxy, "two directories");
    assert!(stack.dirs.egress_socket().exists());
    assert!(stack.dirs.proxy_socket().exists());
    let ask = |socket: &std::path::Path, method: &str, path: &str, body: &str| -> String {
        let mut stream = UnixStream::connect(socket).expect("connect");
        stream.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .expect("write");
        let mut answer = String::new();
        let _ = stream.read_to_string(&mut answer);
        answer
    };
    let poll = format!(r#"{{"boot":"{}","held":[],"usage":[]}}"#, "ab".repeat(16));
    let served = ask(&stack.dirs.egress_socket(), "POST", "/internal/v1/egress", &poll);
    assert!(served.starts_with("HTTP/1.1 200"), "{served}");
    assert!(served.contains(r#""leases":[]"#), "{served}");
    for path in ["/internal/v1/leases", "/internal/v1/secrets/release", "/api/v1/installations"] {
        let refused = ask(&stack.dirs.egress_socket(), "GET", path, "");
        assert!(refused.starts_with("HTTP/1.1 404"), "{path}: {refused}");
    }
    // The proxy's socket does not serve the egress route.
    let refused = ask(&stack.dirs.proxy_socket(), "POST", "/internal/v1/egress", &poll);
    assert!(refused.starts_with("HTTP/1.1 404"), "{refused}");
    // A poll that is not an egress poll, or carries unknown members, is 400.
    let bad = ask(&stack.dirs.egress_socket(), "POST", "/internal/v1/egress", r#"{"boot":"x"}"#);
    assert!(bad.starts_with("HTTP/1.1 400"), "{bad}");
}
