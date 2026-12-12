//! Step 3b-3 for the client (E3b.28, E3b.29): `stratum member
//! wipe-workspace`, `stratum workspace list|reinstate`, the member view's
//! workspace line and exit codes 47 to 50 against the fake loopback node;
//! and `stratum app install` with a workspace, and with a 503 at consent,
//! against the stand-in gate.

mod gate_support;
mod support;

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use gate_support::{AppInstallation, GateRequest, StandInGate, ORIGIN};
use serde_json::{json, Value as Json};
use stratum_node_cli::{exit, WIPE_REQUEST_TIMEOUT, WORKSPACE_STATEMENT};
use stratum_node_core::{render_offered, DidNostr, Manifest, MemberState};
use support::{
    assert_signed_by_operator, key, FakeNode, Fixture, Recorded, Run, NODE_SECRET_HEX,
    OPERATOR_SECRET_HEX, OTHER_SECRET_HEX,
};

/// The application the install tests approve.
const APP_ID: &str = "0123456789abcdef0123456789abcdef";
/// The installation the workspace install tests seed.
const SEEDED: &str = "000000000000000000000000000000a1";
/// The secret of the seeded installation's application key.
const APP_SECRET_HEX: &str = "00000000000000000000000000000000000000000000000000000000005eed99";
/// 1 GiB less the overhead of a small ext4: a usable size as a node gives it.
const USABLE: u64 = 1_077_936_128;
/// The least usable size the scripted node states at create.
const MIN_USABLE: u64 = 1_073_741_824;
/// The slot list route.
const SLOTS: &str = "/api/v1/workspace/slots";

/// The member the administrator's commands act on.
fn member() -> DidNostr {
    key(OTHER_SECRET_HEX).public()
}

/// The member's wipe route.
fn wipe_path() -> String {
    format!("/api/v1/members/{}/wipe-workspace", member().to_hex())
}

/// An error envelope as the node sends it.
fn refusal(code: &str, message: &str) -> String {
    json!({"error": {"code": code, "message": message}}).to_string()
}

/// Core's `WipeWorkspaceRequest` as the client writes it for `node`:
/// the node, the operation, then `rest` (the slot and the option).
fn wipe_body(node: &FakeNode, operation: &str, rest: &str) -> String {
    format!(
        r#"{{"node":"{}","operation_id":"{operation}",{rest}}}"#,
        node.did()
    )
}

/// The POSTs the node recorded, in order.
fn posts(requests: &[Recorded]) -> Vec<&Recorded> {
    requests.iter().filter(|r| r.method == "POST").collect()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).expect("utf8")
}

#[test]
fn e3b_29_wipe_workspace_prints_the_result_and_maps_each_code() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let did = member().to_string();
    node.force(
        &wipe_path(),
        200,
        r#"{"slot":"slot1","entries_removed":1234}"#,
    );
    let args = [
        "member",
        "wipe-workspace",
        did.as_str(),
        "--yes",
        "--operation-id",
        "wipe-1",
    ];
    let run = fx.run(&node.url(), &args);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert_eq!(run.stdout, "wiped slot1: 1234 entries removed\n");
    assert!(
        run.stderr.contains("--operation-id wipe-1"),
        "the retry is explained: {}",
        run.stderr
    );
    let requests = node.take();
    let sent = posts(&requests);
    assert_eq!(
        requests
            .iter()
            .map(|r| (r.method.as_str(), r.path.as_str()))
            .collect::<Vec<_>>(),
        [("GET", "/readyz"), ("POST", wipe_path().as_str())],
        "the node is read, to address the body to it, and the slot list is not"
    );
    assert_eq!(sent.len(), 1, "one request");
    assert_eq!(sent[0].path, wipe_path());
    assert_signed_by_operator(sent[0]);
    assert_eq!(
        text(&sent[0].body),
        wipe_body(&node, "wipe-1", r#""slot":null,"quarantined":false"#),
        "exactly core's WipeWorkspaceRequest, addressed to the node"
    );

    for (status, code, exit_code) in [
        (409, "workspace_in_use", exit::WORKSPACE_IN_USE),
        (409, "workspace_mismatch", exit::WORKSPACE_MISMATCH),
        (409, "conflict", exit::CONFLICT),
        (503, "runner_unavailable", exit::RUNNER_UNAVAILABLE),
        (404, "not_found", exit::NOT_FOUND),
    ] {
        node.force(
            &wipe_path(),
            status,
            &refusal(code, "refused by the script"),
        );
        let run = fx.run(&node.url(), &args);
        assert_eq!(run.code, i32::from(exit_code), "{code}: {}", run.stderr);
        assert!(
            run.stderr
                .contains(&format!("error: {code}: refused by the script")),
            "{code}: {}",
            run.stderr
        );
        assert!(
            run.stdout.is_empty(),
            "{code}: nothing is reported as wiped"
        );
    }
    assert_eq!(exit::WORKSPACE_IN_USE, 48);
    assert_eq!(exit::WORKSPACE_MISMATCH, 50);
}

#[test]
fn e3b_29_a_blocked_wipe_exits_49_and_prints_each_entry() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let did = member().to_string();
    node.force(
        &wipe_path(),
        409,
        &json!({"error": {
            "code": "workspace_wipe_incomplete",
            "message": "the wipe stopped at an entry it could not remove",
            "errors": [
                {"path": "data/cache", "reason": "mount_point"},
                {"path": "odd\u{1b}[2Jname", "reason": "not_owned"},
            ],
        }})
        .to_string(),
    );
    let args = ["member", "wipe-workspace", did.as_str(), "--yes"];
    let run = fx.run(&node.url(), &args);
    assert_eq!(run.code, 49, "stderr: {}", run.stderr);
    assert_eq!(exit::WORKSPACE_WIPE_INCOMPLETE, 49);
    assert!(
        run.stderr.contains("  data/cache: mount_point"),
        "{}",
        run.stderr
    );
    assert!(
        run.stderr.contains(r"  odd\u{1b}[2Jname: not_owned"),
        "a name from a slot cannot drive the terminal: {:?}",
        run.stderr
    );
    assert!(!run.stderr.contains('\u{1b}'), "{:?}", run.stderr);
    assert!(run.stderr.contains("hint: "), "{}", run.stderr);

    let mut json_args = vec!["--json"];
    json_args.extend_from_slice(&args);
    let run = fx.run(&node.url(), &json_args);
    assert_eq!(run.code, 49, "stderr: {}", run.stderr);
    // Notes come first on standard error; the report is its own line.
    let report: Json = run
        .stderr
        .lines()
        .find_map(|line| serde_json::from_str(line).ok())
        .expect("a json error report");
    assert_eq!(report["error"]["code"], "workspace_wipe_incomplete");
    assert_eq!(report["exit_code"], 49);
    assert_eq!(report["error"]["details"][0], "data/cache: mount_point");
    assert_eq!(report["error"]["details"].as_array().map(Vec::len), Some(2));
}

/// The slot list the scripted node serves: one slot in each state the
/// client prints differently.
fn slot_list() -> Json {
    json!({"slots": [
        {"slot": "slot0", "state": "assigned", "owner": member(), "generation": 3,
         "total_bytes": 1_182_793_728_u64, "usable_bytes": USABLE, "wipe_begun": false,
         "quarantine": null,
         "runner": {"marker": {"owner": member().to_hex(), "generation": 3},
                    "wiping": false, "problem": null}},
        {"slot": "slot1", "state": "free", "owner": null, "generation": null,
         "total_bytes": 1_182_793_728_u64, "usable_bytes": USABLE, "wipe_begun": false,
         "quarantine": null,
         "runner": {"marker": null, "wiping": false, "problem": null}},
        {"slot": "slot2", "state": "quarantined", "owner": null, "generation": null,
         "total_bytes": null, "usable_bytes": null, "wipe_begun": false,
         "quarantine": {"cause": "marker_on_free_slot",
                        "marker": {"owner": member().to_hex(), "generation": 2}},
         "runner": {"marker": {"owner": member().to_hex(), "generation": 2},
                    "wiping": false, "problem": "not_mounted"}},
        {"slot": "slot3", "state": "wipe_pending", "owner": member(), "generation": 1,
         "total_bytes": 1_182_793_728_u64, "usable_bytes": USABLE, "wipe_begun": true,
         "quarantine": null, "runner": null},
    ]})
}

#[test]
fn e3b_29_a_quarantined_slot_is_shown_then_wiped_on_the_slot_route_or_the_members() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    node.force(SLOTS, 200, &slot_list().to_string());
    let slot_route = format!("{SLOTS}/slot2/wipe");
    node.force(&slot_route, 200, r#"{"slot":"slot2","entries_removed":7}"#);
    let run = fx.run(
        &node.url(),
        &[
            "member",
            "wipe-workspace",
            "--slot",
            "slot2",
            "--quarantined",
            "--yes",
            "--operation-id",
            "q-1",
        ],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert_eq!(run.stdout, "wiped slot2: 7 entries removed\n");
    assert!(
        run.stderr.contains(&format!(
            "quarantined: marker_on_free_slot (marker then: {} generation 2)",
            member().to_hex()
        )),
        "the cause and whom the marker names are shown before the wipe: {}",
        run.stderr
    );
    assert!(
        run.stderr
            .contains("--operation-id q-1 --slot slot2 --quarantined"),
        "{}",
        run.stderr
    );
    let requests = node.take();
    let read: Vec<&str> = requests.iter().map(|r| r.path.as_str()).take(2).collect();
    assert_eq!(read, ["/readyz", SLOTS], "the node, then the list");
    let sent = posts(&requests);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].path, slot_route);
    assert_signed_by_operator(sent[0]);
    assert_eq!(
        text(&sent[0].body),
        wipe_body(&node, "q-1", r#""slot":null,"quarantined":true"#),
        "the slot route names the slot in its path"
    );

    // With a member, the members route carries the slot and the option.
    let did = member().to_string();
    node.force(&wipe_path(), 200, r#"{"slot":"slot2","entries_removed":0}"#);
    let run = fx.run(
        &node.url(),
        &[
            "--json",
            "member",
            "wipe-workspace",
            did.as_str(),
            "--slot",
            "slot2",
            "--quarantined",
            "--yes",
            "--operation-id",
            "q-2",
        ],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let report = run.json();
    assert_eq!(report["slot"], "slot2");
    assert_eq!(report["entries_removed"], 0);
    assert_eq!(report["quarantined"], true);
    assert_eq!(report["did"], json!(member()));
    assert_eq!(report["operation_id"], "q-2");
    let requests = node.take();
    let sent = posts(&requests);
    assert_eq!(sent[0].path, wipe_path());
    assert_eq!(
        text(&sent[0].body),
        wipe_body(&node, "q-2", r#""slot":"slot2","quarantined":true"#)
    );

    // An answer for another slot than the one asked for is refused.
    node.force(&wipe_path(), 200, r#"{"slot":"slot0","entries_removed":9}"#);
    let run = fx.run(
        &node.url(),
        &[
            "member",
            "wipe-workspace",
            did.as_str(),
            "--slot",
            "slot2",
            "--yes",
        ],
    );
    assert_eq!(run.code, i32::from(exit::REFUSED), "{}", run.stderr);
    assert_eq!(run.stdout, "");
}

#[test]
fn e3b_29_a_wipe_asks_first_and_sends_nothing_that_names_no_slot() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let did = member().to_string();
    node.force(SLOTS, 200, &slot_list().to_string());

    // No --yes and no terminal: nothing is sent.
    for args in [
        vec!["member", "wipe-workspace", did.as_str()],
        vec![
            "member",
            "wipe-workspace",
            "--slot",
            "slot2",
            "--quarantined",
        ],
        vec!["workspace", "reinstate", "slot2"],
    ] {
        let run = fx.run(&node.url(), &args);
        assert_eq!(
            run.code,
            i32::from(exit::NOT_CONFIRMED),
            "{args:?}: {}",
            run.stderr
        );
        assert!(
            run.stderr.contains("pass --yes"),
            "{args:?}: {}",
            run.stderr
        );
    }
    assert!(posts(&node.take()).is_empty(), "nothing was sent");

    // What names nothing to wipe, or no slot, never reaches the node.
    for args in [
        vec!["member", "wipe-workspace", "--yes"],
        vec!["member", "wipe-workspace", "--slot", "slot2", "--yes"],
        vec!["member", "wipe-workspace", "--quarantined", "--yes"],
        vec![
            "member",
            "wipe-workspace",
            did.as_str(),
            "--quarantined",
            "--yes",
        ],
        vec![
            "member",
            "wipe-workspace",
            "--slot",
            "slot2/../slot3",
            "--quarantined",
            "--yes",
        ],
        vec![
            "member",
            "wipe-workspace",
            did.as_str(),
            "--slot",
            "two",
            "--yes",
        ],
        vec!["workspace", "reinstate", "slot1000", "--yes"],
        vec!["workspace", "reinstate", "../slot1", "--yes"],
    ] {
        let run = fx.run(&node.url(), &args);
        assert_eq!(run.code, i32::from(exit::USAGE), "{args:?}: {}", run.stderr);
    }
    assert!(node.take().is_empty(), "no request at all was made");
}

/// The member's own route.
fn member_path() -> String {
    format!("/api/v1/members/{}", member().to_hex())
}

/// The release route.
fn release_path() -> String {
    format!("/api/v1/members/{}/release-workspace", member().to_hex())
}

/// A member view in `state`, as the node sends it.
fn member_view(state: &str) -> String {
    json!({
        "did": member(), "state": state, "generation": 1, "suspension": 1,
        "reserved_at": 1_700_000_000, "provisioned_at": 1_700_000_010,
        "activated_at": 1_700_000_020, "suspended_at": 1_700_000_100, "cancelled_at": null,
        "removed_at": 1_700_000_200, "enforcement": null, "over_quota": false,
        "pod_bytes": null, "measured_at": null, "measurement_ms": null,
        "purge_not_before": 1_702_592_200, "archive": null, "authorisation": null,
        "keys": null, "work": null, "workspace": null,
    })
    .to_string()
}

/// E3b.38: `member release-workspace` reads the member, then sends core's
/// `ReleaseWorkspaceRequest` signed and addressed to the node, with the
/// reason when given and without it when not, and prints the slot and the
/// entries removed.
#[test]
fn e3b_38_release_workspace_prints_the_result_and_sends_the_request() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let did = member().to_string();
    node.force(&member_path(), 200, &member_view("removed"));
    node.force(
        &release_path(),
        200,
        r#"{"slot":"slot1","entries_removed":1234}"#,
    );
    let run = fx.run(
        &node.url(),
        &[
            "member",
            "release-workspace",
            did.as_str(),
            "--yes",
            "--operation-id",
            "release-1",
            "--reason",
            "throwaway member",
        ],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(
        run.stdout
            .starts_with("released and wiped slot1: 1234 entries removed"),
        "{}",
        run.stdout
    );
    assert!(
        run.stderr
            .contains("--operation-id release-1 --reason 'throwaway member'"),
        "a retry repeats the reason: {}",
        run.stderr
    );
    let requests = node.take();
    assert_eq!(
        requests
            .iter()
            .map(|r| (r.method.as_str(), r.path.as_str()))
            .collect::<Vec<_>>(),
        [
            ("GET", "/readyz"),
            ("GET", member_path().as_str()),
            ("POST", release_path().as_str())
        ],
        "the node, then the member, then the release"
    );
    let sent = posts(&requests);
    assert_signed_by_operator(sent[0]);
    assert_eq!(
        text(&sent[0].body),
        format!(
            r#"{{"node":"{}","operation_id":"release-1","reason":"throwaway member"}}"#,
            node.did()
        ),
        "exactly core's ReleaseWorkspaceRequest, addressed to the node"
    );

    // Without a reason the member is absent from the body.
    let run = fx.run(
        &node.url(),
        &[
            "member",
            "release-workspace",
            did.as_str(),
            "-y",
            "--operation-id",
            "release-2",
        ],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let requests = node.take();
    assert_eq!(
        text(&posts(&requests)[0].body),
        format!(r#"{{"node":"{}","operation_id":"release-2"}}"#, node.did()),
        "no reason, none sent"
    );

    // A cancelled member may be released too.
    node.force(&member_path(), 200, &member_view("cancelled"));
    let run = fx.run(
        &node.url(),
        &["member", "release-workspace", did.as_str(), "--yes"],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
}

/// E3b.38: the client asks first, refuses a member that has not left
/// before asking, refuses a bad reason before any request, and maps the
/// node's refusals to their exit codes.
#[test]
fn e3b_38_release_workspace_asks_first_refuses_early_and_maps_codes() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let did = member().to_string();
    node.force(&member_path(), 200, &member_view("removed"));

    // No --yes and no terminal: the member is read, nothing is released.
    let run = fx.run(&node.url(), &["member", "release-workspace", did.as_str()]);
    assert_eq!(
        run.code,
        i32::from(exit::NOT_CONFIRMED),
        "stderr: {}",
        run.stderr
    );
    assert!(run.stderr.contains("pass --yes"), "{}", run.stderr);
    assert!(posts(&node.take()).is_empty(), "nothing was sent");

    // A reason the node would refuse never leaves the machine.
    let long = "x".repeat(201);
    for reason in ["", "two\nlines", long.as_str()] {
        let run = fx.run(
            &node.url(),
            &[
                "member",
                "release-workspace",
                did.as_str(),
                "--yes",
                "--reason",
                reason,
            ],
        );
        assert_eq!(
            run.code,
            i32::from(exit::USAGE),
            "{reason:?}: {}",
            run.stderr
        );
    }
    assert!(node.take().is_empty(), "no request at all was made");

    // A member who has not left is refused before the question.
    for state in ["active", "suspended"] {
        node.force(&member_path(), 200, &member_view(state));
        let run = fx.run(
            &node.url(),
            &["member", "release-workspace", did.as_str(), "--yes"],
        );
        assert_ne!(run.code, 0, "{state}: {}", run.stdout);
        assert!(
            run.stderr.contains("suspend and remove the member first"),
            "{state}: {}",
            run.stderr
        );
        assert!(posts(&node.take()).is_empty(), "{state}: nothing was sent");
    }

    node.force(&member_path(), 200, &member_view("removed"));
    for (status, code, exit_code) in [
        (409, "workspace_in_use", exit::WORKSPACE_IN_USE),
        (409, "workspace_mismatch", exit::WORKSPACE_MISMATCH),
        (409, "conflict", exit::CONFLICT),
        (503, "runner_unavailable", exit::RUNNER_UNAVAILABLE),
    ] {
        node.force(&release_path(), status, &refusal(code, "refused"));
        let run = fx.run(
            &node.url(),
            &["member", "release-workspace", did.as_str(), "--yes"],
        );
        assert_eq!(run.code, i32::from(exit_code), "{code}: {}", run.stderr);
    }
}

/// A node that answers `/readyz` at once and holds every other request
/// for `hold` before answering `body`.
fn slow_node(hold: Duration, body: &'static str) -> String {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
    let port = listener.local_addr().expect("addr").port();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            thread::spawn(move || {
                let Some((request_line, _raw)) = read_request(&stream) else {
                    return;
                };
                let body = if request_line.starts_with("GET /readyz ") {
                    json!({
                        "status": "ready",
                        "version": "0.1.0-alpha.1",
                        "image_digests": null,
                        "head_revision": 1,
                        "active_revision": 1,
                        "public_config_hash": null,
                        "node_did": key(NODE_SECRET_HEX).public(),
                        "api_version": 1,
                    })
                    .to_string()
                } else {
                    thread::sleep(hold);
                    body.to_owned()
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: \
                     {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.shutdown(Shutdown::Both);
            });
        }
    });
    format!("http://127.0.0.1:{port}")
}

#[test]
fn e3b_29_a_wipe_outlasts_the_ordinary_request_timeout() {
    assert_eq!(WIPE_REQUEST_TIMEOUT, Duration::from_secs(40 * 60));
    // Every other request gives up after 30 s; a wipe is held for longer.
    let hold = Duration::from_secs(32);
    let fx = Fixture::new();
    let url = slow_node(hold, r#"{"slot":"slot1","entries_removed":3}"#);
    let did = member().to_string();
    let started = Instant::now();
    let run = fx.run(&url, &["member", "wipe-workspace", did.as_str(), "--yes"]);
    assert!(started.elapsed() >= hold, "the node held the request");
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert_eq!(run.stdout, "wiped slot1: 3 entries removed\n");
}

#[test]
fn e3b_28_workspace_list_prints_one_line_per_slot() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    node.force(SLOTS, 200, &slot_list().to_string());
    let run = fx.run(&node.url(), &["workspace", "list"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let hex = member().to_hex();
    let did = member().to_string();
    let lines: Vec<&str> = run.stdout.lines().collect();
    assert_eq!(
        lines,
        [
            format!(
                "slot0  assigned  owner {did}  generation 3  usable {USABLE} bytes  runner \
                 marker {hex} generation 3  problem -"
            ),
            format!(
                "slot1  free  owner -  generation -  usable {USABLE} bytes  runner marker -  \
                 problem -"
            ),
            format!(
                "slot2  quarantined  owner -  generation -  usable -  quarantined: \
                 marker_on_free_slot (marker then: {hex} generation 2)  runner marker {hex} \
                 generation 2  problem not_mounted"
            ),
            format!(
                "slot3  wipe_pending  owner {did}  generation 1  usable {USABLE} bytes  runner: \
                 not read since the node started  wipe begun"
            ),
        ]
    );
    let requests = node.take();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert_signed_by_operator(&requests[0]);

    let run = fx.run(&node.url(), &["--json", "workspace", "list"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert_eq!(run.json(), slot_list(), "--json prints the node's answer");

    node.force(SLOTS, 200, r#"{"slots":[]}"#);
    let run = fx.run(&node.url(), &["workspace", "list"]);
    assert_eq!(run.stdout, "no workspace slots\n");

    // A runner that is wiping is said so.
    let mut wiping = slot_list();
    wiping["slots"][0]["runner"]["wiping"] = json!(true);
    node.force(SLOTS, 200, &wiping.to_string());
    let run = fx.run(&node.url(), &["workspace", "list"]);
    assert!(
        run.stdout
            .lines()
            .next()
            .is_some_and(|l| l.ends_with("  problem -  wiping")),
        "{}",
        run.stdout
    );
}

#[test]
fn e3b_28_workspace_reinstate_prints_the_owner_and_generation() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let path = format!("{SLOTS}/slot1/reinstate");
    let did = member().to_string();
    let answer = json!({"slot": "slot1", "state": "assigned", "owner": member(), "generation": 3});
    node.force(&path, 200, &answer.to_string());
    let args = [
        "workspace",
        "reinstate",
        "slot1",
        "--yes",
        "--operation-id",
        "re-1",
    ];
    let run = fx.run(&node.url(), &args);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert_eq!(
        run.stdout,
        format!("slot1 is assigned to {did} generation 3\n")
    );
    let requests = node.take();
    let sent = posts(&requests);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].path, path);
    assert_signed_by_operator(sent[0]);
    assert_eq!(
        text(&sent[0].body),
        format!(r#"{{"node":"{}","operation_id":"re-1"}}"#, node.did()),
        "exactly core's ReinstateSlotRequest, addressed to the node"
    );

    let mut json_args = vec!["--json"];
    json_args.extend_from_slice(&args);
    let report = fx.run(&node.url(), &json_args).json();
    assert_eq!(report["slot"], "slot1");
    assert_eq!(report["state"], "assigned");
    assert_eq!(report["owner"], json!(member()));
    assert_eq!(report["generation"], 3);
    assert_eq!(report["operation_id"], "re-1");

    // The marker or the filesystem does not match: exit 50, with the hint.
    node.force(
        &path,
        409,
        &refusal("workspace_mismatch", "the marker names another owner"),
    );
    let run = fx.run(&node.url(), &args);
    assert_eq!(run.code, 50, "stderr: {}", run.stderr);
    assert!(
        run.stderr.contains("stratum workspace list"),
        "{}",
        run.stderr
    );

    // An answer for another slot, or another state, is refused.
    for wrong in [
        json!({"slot": "slot2", "state": "assigned", "owner": member(), "generation": 3}),
        json!({"slot": "slot1", "state": "quarantined", "owner": member(), "generation": 3}),
    ] {
        node.force(&path, 200, &wrong.to_string());
        let run = fx.run(&node.url(), &args);
        assert_eq!(
            run.code,
            i32::from(exit::REFUSED),
            "{wrong}: {}",
            run.stderr
        );
        assert!(run.stdout.is_empty(), "{wrong}");
    }
}

#[test]
fn e3b_28_member_show_has_a_workspace_line() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let did = member().to_string();
    let path = format!("/api/v1/members/{}", member().to_hex());
    let mut view = json!({
        "did": member(), "state": "active", "generation": 3, "suspension": 0,
        "reserved_at": 1_700_000_000, "provisioned_at": 1_700_000_010,
        "activated_at": 1_700_000_020, "suspended_at": null, "cancelled_at": null,
        "removed_at": null, "enforcement": null, "over_quota": false, "pod_bytes": null,
        "measured_at": null, "measurement_ms": null, "purge_not_before": null,
        "archive": null, "authorisation": null, "keys": null, "work": null,
        "workspace": {"slot": "slot1", "state": "assigned", "usable_bytes": USABLE},
    });
    let show = |view: &Json| {
        node.force(&path, 200, &view.to_string());
        let run = fx.run(&node.url(), &["member", "show", did.as_str()]);
        assert_eq!(run.code, 0, "stderr: {}", run.stderr);
        run.stdout
            .lines()
            .find(|line| line.starts_with("workspace: "))
            .map_or_else(|| panic!("a workspace line: {}", run.stdout), str::to_owned)
    };
    assert_eq!(
        show(&view),
        format!("workspace: slot1, assigned, {USABLE} bytes usable")
    );
    // A member who has left: the slot still waiting for a wipe.
    view["state"] = json!("removed");
    view["workspace"] = json!({"slot": "slot1", "state": "wipe_pending", "usable_bytes": USABLE});
    assert_eq!(
        show(&view),
        format!("workspace: slot1, wipe_pending, {USABLE} bytes usable")
    );
    view["workspace"] = json!({"slot": "slot2", "state": "quarantined", "usable_bytes": null});
    assert_eq!(
        show(&view),
        "workspace: slot2, quarantined, usable size not measured"
    );
    view["workspace"] = Json::Null;
    assert_eq!(show(&view), "workspace: -");
}

#[test]
fn e3b_29_workspace_present_is_exit_47_at_invite_and_at_join() {
    assert_eq!(exit::WORKSPACE_PRESENT, 47);
    let present = refusal(
        "workspace_present",
        "the key's earlier workspace has not been wiped",
    );

    // `stratum invite create`, on the loopback API.
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let did = member().to_string();
    node.force("/api/v1/invitations", 409, &present);
    let run = fx.run(
        &node.url(),
        &["invite", "create", did.as_str(), "--expires-in", "1d"],
    );
    assert_eq!(run.code, 47, "stderr: {}", run.stderr);
    assert!(
        run.stderr.contains("error: workspace_present: "),
        "{}",
        run.stderr
    );
    assert!(
        run.stderr.contains("stratum member wipe-workspace"),
        "the hint names the command: {}",
        run.stderr
    );

    // `stratum join`, through the gate.
    let node_did = key(NODE_SECRET_HEX).public();
    let gate = StandInGate::start(node_did);
    let invitation = gate.invite(tenant()).to_hex();
    gate.force("POST", "/api/v1/admission/redeem", 409, &present);
    let node_text = node_did.to_string();
    let run = run_at(
        &fx,
        &gate.connect(),
        &[
            "join",
            "--invitation",
            invitation.as_str(),
            "--node",
            node_text.as_str(),
            "--yes",
        ],
    );
    assert_eq!(run.code, 47, "stderr: {}", run.stderr);
    assert!(
        run.stderr.contains("error: workspace_present: "),
        "{}",
        run.stderr
    );
}

// ---- `stratum app install`, through the gate ----

/// The tenant: the fixture's key.
fn tenant() -> DidNostr {
    key(OPERATOR_SECRET_HEX).public()
}

/// The report application's manifest, allowed a workspace up to `write`.
fn manifest() -> Json {
    json!({
        "name": "report",
        "version": "1.2.3",
        "image_id": format!("sha256:{}", "ab".repeat(32)),
        "profile": "job",
        "containers": [
            {"path": "reports/", "modes": ["Read", "Write"], "operations": ["GET", "HEAD", "PUT"]},
        ],
        "workspace": "write",
        "max_body_bytes": 1_048_576,
    })
}

/// The ACL of the granted container.
fn reports_acl() -> String {
    format!("/pods/{}/reports.acl", tenant().to_hex())
}

/// A gate with the tenant active, the owner's root ACL and the application
/// approved.
fn gate() -> StandInGate {
    let gate = StandInGate::start(key(NODE_SECRET_HEX).public());
    gate.add_member(tenant(), MemberState::Active);
    let pk = tenant().to_hex();
    gate.put(
        &format!("/pods/{pk}.acl"),
        "text/turtle",
        format!(
            "@prefix acl: <http://www.w3.org/ns/auth/acl#>.\n<#owner> a acl:Authorization; \
             acl:agent <did:nostr:{pk}>; acl:accessTo </pods/{pk}/>; acl:default </pods/{pk}/>; \
             acl:mode acl:Read, acl:Write, acl:Control.\n"
        )
        .as_bytes(),
    );
    gate.approve(APP_ID, &manifest());
    gate
}

/// Runs a tenant command, sent to `connect`.
fn run_at(fx: &Fixture, connect: &str, args: &[&str]) -> Run {
    fx.run_env(
        "http://127.0.0.1:9",
        args,
        &[("STRATUM_ORIGIN", ORIGIN), ("STRATUM_CONNECT", connect)],
    )
}

/// Makes the gate answer a create that asks for a workspace: the stand-in
/// refuses those, so the installation is put into its state and the create
/// answer scripted, with the least usable size as `min_usable_bytes`.
/// Returns the application key.
fn seed_workspace_install(gate: &StandInGate, min_usable_bytes: Option<u64>) -> DidNostr {
    let manifest: Manifest = serde_json::from_value(manifest()).expect("manifest");
    let app = key(APP_SECRET_HEX).public();
    let grant = render_offered(&app, &tenant(), &manifest.containers);
    let view = json!({
        "installation": SEEDED, "application": APP_ID, "owner": tenant(),
        "state": "pending_consent", "generation": 1, "schedule_secs": 0, "workspace": "write",
        "app_did": app, "created_at": 1_800_000_000, "activated_at": null, "withdrawn_at": null,
        "key_reasons": [], "grant": "offered", "cleanup_pending": [], "enforcement": null,
        "jobs": {"pending": 0, "running": 0, "succeeded": 0, "failed": 0,
                 "cancelled": 0, "conflict": 0, "skipped": 0},
    });
    let mut answer = json!({
        "installation": SEEDED, "app_did": app, "grant": grant, "state": "pending_consent",
    });
    if let Some(bytes) = min_usable_bytes {
        answer["workspace_min_usable_bytes"] = json!(bytes);
    }
    gate.with(|st| {
        st.apps.installations.insert(
            SEEDED.to_owned(),
            AppInstallation {
                view,
                manifest,
                app,
                grant,
                jobs: Vec::new(),
                egress: None,
                egress_hash: None,
                consented: None,
                reconsents: Vec::new(),
            },
        );
    });
    gate.force("POST", "/api/v1/installations", 200, &answer.to_string());
    app
}

/// The consent route of the seeded installation.
fn seeded_consent() -> String {
    format!("/api/v1/installations/{SEEDED}/consent")
}

/// The bodies of the consents among `requests`.
fn consent_bodies(requests: &[GateRequest]) -> Vec<Vec<u8>> {
    requests
        .iter()
        .filter(|r| r.method == "POST" && r.path().ends_with("/consent"))
        .map(|r| r.body.clone())
        .collect()
}

/// The pod writes among `requests`.
fn pod_writes(requests: &[GateRequest]) -> Vec<String> {
    requests
        .iter()
        .filter(|r| matches!(r.method.as_str(), "PUT" | "DELETE") && r.path().starts_with("/pods/"))
        .map(|r| format!("{} {}", r.method, r.path()))
        .collect()
}

/// How many times the stored ACL of the granted container names `app`.
fn grants_naming(gate: &StandInGate, app: &DidNostr) -> usize {
    let stored = gate.stored(&reports_acl()).unwrap_or_default();
    text(&stored).matches(&app.to_string()).count()
}

#[test]
fn e3b_28_install_states_the_least_usable_size_before_consent_and_the_slot_after() {
    let fx = Fixture::new();
    let gate = gate();
    seed_workspace_install(&gate, Some(MIN_USABLE));
    gate.force(
        "POST",
        &seeded_consent(),
        200,
        &json!({"state": "active", "workspace": {"slot": "slot1", "usable_bytes": USABLE}})
            .to_string(),
    );
    let args = ["app", "install", APP_ID, "--workspace", "write", "--yes"];
    let run = run_at(&fx, &gate.connect(), &args);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let before = format!(
        "workspace: write, at least {MIN_USABLE} bytes usable; the exact size is given after \
         consent. Workspaces are not backed up, and the operator can read them."
    );
    let after = format!("workspace slot1: {USABLE} bytes usable");
    let lines: Vec<&str> = run.stdout.lines().collect();
    let at = |wanted: &str| {
        lines
            .iter()
            .position(|line| *line == wanted)
            .unwrap_or_else(|| panic!("{wanted:?} in: {}", run.stdout))
    };
    let active = lines
        .iter()
        .position(|line| line.contains(": active; 1 container ACL(s) written"))
        .expect("the active line");
    assert!(at(&before) < active, "the size is stated before consent");
    assert!(active < at(&after), "the slot is stated after consent");
    assert!(before.ends_with(WORKSPACE_STATEMENT));
    let requests = gate.take();
    let create: Json = requests
        .iter()
        .find(|r| r.method == "POST" && r.path() == "/api/v1/installations")
        .map(|r| serde_json::from_slice(&r.body).expect("create body"))
        .expect("a create");
    assert_eq!(create["workspace"], "write");

    // The JSON report carries the same facts.
    let fx = Fixture::new();
    let mut json_args = vec!["--json"];
    json_args.extend_from_slice(&args);
    let report = run_at(&fx, &gate.connect(), &json_args).json();
    assert_eq!(report["workspace_mode"], "write");
    assert_eq!(report["workspace_min_usable_bytes"], MIN_USABLE);
    assert_eq!(report["workspace_statement"], WORKSPACE_STATEMENT);
    assert_eq!(report["workspace"]["slot"], "slot1");
    assert_eq!(report["workspace"]["usable_bytes"], USABLE);
    assert_eq!(report["consented"], true);
}

#[test]
fn e3b_28_an_install_with_no_slot_prepared_says_so_and_succeeds() {
    let fx = Fixture::new();
    let gate = gate();
    // An older node states no size; the consent's own answer has no slot.
    seed_workspace_install(&gate, None);
    let run = run_at(
        &fx,
        &gate.connect(),
        &["app", "install", APP_ID, "--workspace", "write", "--yes"],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(
        run.stdout
            .contains("workspace: write, of a size the node did not state; the exact size"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.ends_with(
            "no workspace slot could be prepared now; the node assigns one when a slot is free, \
             and jobs that need it fail until then\n"
        ),
        "{}",
        run.stdout
    );

    // Without a workspace nothing is said about one beyond the mode.
    let fx = Fixture::new();
    let plain = self::gate();
    let run = run_at(&fx, &plain.connect(), &["app", "install", APP_ID, "--yes"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(run.stdout.contains("\nworkspace: none\n"), "{}", run.stdout);
    assert!(!run.stdout.contains("slot"), "{}", run.stdout);
    assert!(!run.stdout.contains("backed up"), "{}", run.stdout);
}

/// Reads one HTTP request from `stream`, exactly as sent: the head, then
/// `Content-Length` bytes of body. Returns the request line and the bytes.
fn read_request(stream: &TcpStream) -> Option<(String, Vec<u8>)> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut raw = Vec::new();
    let mut request_line = String::new();
    let mut length = 0_usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        raw.extend_from_slice(line.as_bytes());
        if request_line.is_empty() {
            line.trim_end().clone_into(&mut request_line);
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().ok()?;
            }
        }
        if line.trim_end().is_empty() {
            break;
        }
    }
    let mut body = vec![0_u8; length];
    reader.read_exact(&mut body).ok()?;
    raw.extend_from_slice(&body);
    Some((request_line, raw))
}

/// A listener in front of the stand-in gate that plays a node between its
/// commit and its answer. Every request goes to the gate unchanged, and
/// every answer comes back unchanged, except a consent the gate accepted:
/// the gate has then recorded it, and the client is answered 503 `code`.
struct CommitsThenAnswers503 {
    port: u16,
    /// How many consents were answered 503 after the gate recorded them.
    replaced: Arc<Mutex<u32>>,
}

impl CommitsThenAnswers503 {
    fn start(gate: &StandInGate, code: &'static str) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let gate_port = gate.port;
        let replaced = Arc::new(Mutex::new(0));
        let counter = Arc::clone(&replaced);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let counter = Arc::clone(&counter);
                thread::spawn(move || relay(stream, gate_port, code, &counter));
            }
        });
        Self { port, replaced }
    }

    fn connect(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    fn replaced(&self) -> u32 {
        *self.replaced.lock().expect("lock")
    }
}

/// Relays one request to the gate; see [`CommitsThenAnswers503`].
fn relay(mut stream: TcpStream, gate_port: u16, code: &str, replaced: &Mutex<u32>) {
    let Some((request_line, raw)) = read_request(&stream) else {
        return;
    };
    let mut upstream = TcpStream::connect(("127.0.0.1", gate_port)).expect("reach the gate");
    upstream.write_all(&raw).expect("forward");
    let mut answer = Vec::new();
    let _ = upstream.read_to_end(&mut answer);
    let consent = request_line.starts_with("POST ") && request_line.contains("/consent ");
    if consent && answer.starts_with(b"HTTP/1.1 200 ") {
        *replaced.lock().expect("lock") += 1;
        let body = refusal(code, "the request was recorded; send it again");
        answer = format!(
            "HTTP/1.1 503 X\r\nContent-Type: application/json\r\nContent-Length: \
             {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes();
    }
    let _ = stream.write_all(&answer);
    let _ = stream.shutdown(Shutdown::Both);
}

#[test]
fn e3b_28_a_503_after_a_recorded_consent_keeps_the_grants_and_exits_45() {
    let fx = Fixture::new();
    let gate = gate();
    let app = seed_workspace_install(&gate, Some(MIN_USABLE));
    let node = CommitsThenAnswers503::start(&gate, "runner_unavailable");
    let args = [
        "app",
        "install",
        APP_ID,
        "--workspace",
        "write",
        "--yes",
        "--operation-id",
        "inst-1",
    ];
    let run = run_at(&fx, &node.connect(), &args);
    assert_eq!(run.code, 45, "stderr: {}", run.stderr);
    assert_eq!(exit::RUNNER_UNAVAILABLE, 45);
    assert_eq!(node.replaced(), 1, "the gate recorded the consent");
    assert_eq!(gate.installation(SEEDED)["state"], "active");
    assert!(
        run.stderr.contains(
            "consent recorded; the node is still preparing the workspace. The ACLs were kept: \
             run `stratum app install 0123456789abcdef0123456789abcdef` again with \
             --operation-id inst-1 --workspace write to finish"
        ),
        "{}",
        run.stderr
    );
    assert!(
        run.stderr.starts_with("operation id: inst-1"),
        "{}",
        run.stderr
    );
    assert!(
        !run.stdout.contains(": active"),
        "not reported as done: {}",
        run.stdout
    );
    assert_eq!(grants_naming(&gate, &app), 1, "the grant was kept");
    let first = gate.take();
    assert!(
        !pod_writes(&first).iter().any(|w| w.starts_with("DELETE")),
        "nothing was removed: {:?}",
        pod_writes(&first)
    );
    let sent = consent_bodies(&first);
    assert_eq!(sent.len(), 1);

    // The same command again: nothing is written, the same consent is sent,
    // and the node answers the one it recorded.
    let run = run_at(&fx, &gate.connect(), &args);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(
        run.stdout.contains(&format!(
            "installation {SEEDED}: active; consent was already recorded"
        )),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout
            .contains("no workspace slot could be prepared now"),
        "{}",
        run.stdout
    );
    let second = gate.take();
    assert!(pod_writes(&second).is_empty(), "{:?}", pod_writes(&second));
    assert_eq!(
        consent_bodies(&second),
        sent,
        "the rerun sends the same consent, byte for byte"
    );
    assert_eq!(grants_naming(&gate, &app), 1);
    assert_eq!(gate.violations(), Vec::<String>::new());
}

#[test]
fn e3b_28_a_503_from_the_signer_after_a_recorded_consent_exits_46_and_says_so_in_json() {
    let fx = Fixture::new();
    let gate = gate();
    let node = CommitsThenAnswers503::start(&gate, "signer_unavailable");
    let run = run_at(
        &fx,
        &node.connect(),
        &[
            "--json",
            "app",
            "install",
            APP_ID,
            "--yes",
            "--operation-id",
            "inst-2",
        ],
    );
    assert_eq!(run.code, 46, "stderr: {}", run.stderr);
    assert_eq!(node.replaced(), 1);
    let report: Json = run
        .stderr
        .lines()
        .find_map(|line| serde_json::from_str(line).ok())
        .expect("a json error report");
    assert_eq!(report["error"]["code"], "signer_unavailable");
    assert_eq!(report["exit_code"], 46);
    let message = report["error"]["message"].as_str().expect("message");
    assert!(
        message.contains("consent recorded; the node is still preparing the application key"),
        "{message}"
    );
    assert!(
        message.contains("--operation-id inst-2 to finish"),
        "{message}"
    );
    let writes = pod_writes(&gate.take());
    assert!(
        !writes.iter().any(|w| w.starts_with("DELETE")),
        "{writes:?}"
    );
    assert!(gate.stored(&reports_acl()).is_some(), "the grant was kept");
}

#[test]
fn e3b_28_a_503_before_consent_was_recorded_keeps_the_grants_and_asks_for_a_resend() {
    let fx = Fixture::new();
    let gate = gate();
    gate.with(|st| st.apps.refuse_consent = Some((503, "runner_unavailable".to_owned())));
    let args = [
        "app",
        "install",
        APP_ID,
        "--yes",
        "--operation-id",
        "inst-3",
    ];
    let run = run_at(&fx, &gate.connect(), &args);
    assert_eq!(run.code, 45, "stderr: {}", run.stderr);
    assert!(
        run.stderr.contains(
            "the consent was not recorded and nothing was committed. The ACLs were kept: run \
             `stratum app install 0123456789abcdef0123456789abcdef` again with --operation-id \
             inst-3 to send the consent again"
        ),
        "{}",
        run.stderr
    );
    let first = gate.take();
    let installation = first
        .iter()
        .find(|r| r.method == "POST" && r.path().ends_with("/consent"))
        .map(|r| {
            r.path()
                .trim_end_matches("/consent")
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_owned()
        })
        .expect("a consent was sent");
    assert_eq!(gate.installation(&installation)["state"], "pending_consent");
    let app = gate.app_key(&installation);
    assert_eq!(grants_naming(&gate, &app), 1, "the grant was kept");
    assert!(
        !pod_writes(&first).iter().any(|w| w.starts_with("DELETE")),
        "nothing was removed: {:?}",
        pod_writes(&first)
    );

    // The same command again sends the same consent, which is now recorded;
    // the grant is there once, not twice.
    let run = run_at(&fx, &gate.connect(), &args);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert_eq!(gate.installation(&installation)["state"], "active");
    assert_eq!(
        consent_bodies(&gate.take()),
        consent_bodies(&first),
        "the resend is the same consent, byte for byte"
    );
    assert_eq!(grants_naming(&gate, &app), 1);
    assert_eq!(gate.violations(), Vec::<String>::new());
}

#[test]
fn e3b_28_only_a_4xx_refusal_of_consent_removes_what_was_written() {
    let fx = Fixture::new();
    let gate = gate();
    gate.with(|st| st.apps.refuse_consent = Some((409, "workspace_unavailable".to_owned())));
    let run = run_at(&fx, &gate.connect(), &["app", "install", APP_ID, "--yes"]);
    assert_eq!(
        run.code,
        i32::from(exit::GRANT_NOT_CONFIRMED),
        "stderr: {}",
        run.stderr
    );
    assert!(
        run.stderr.contains("workspace_unavailable"),
        "{}",
        run.stderr
    );
    assert!(
        gate.stored(&reports_acl()).is_none(),
        "what the run wrote was removed"
    );

    // A 503 of another kind leaves the outcome unknown and the ACLs alone.
    let fx = Fixture::new();
    let gate = self::gate();
    gate.with(|st| st.apps.refuse_consent = Some((503, "pod_unavailable".to_owned())));
    let run = run_at(&fx, &gate.connect(), &["app", "install", APP_ID, "--yes"]);
    assert_eq!(run.code, i32::from(exit::POD_UNAVAILABLE), "{}", run.stderr);
    assert!(
        run.stderr.contains("the consent's outcome is unknown"),
        "{}",
        run.stderr
    );
    assert!(gate.stored(&reports_acl()).is_some());
}

/// The arguments of the install the replay tests run and rerun.
const REPLAY_ARGS: [&str; 8] = [
    "app",
    "install",
    APP_ID,
    "--workspace",
    "write",
    "--yes",
    "--operation-id",
    "inst-9",
];

/// A first run whose consent the node recorded and answered 503
/// `runner_unavailable` (exit 45), after which the node answers the create,
/// replayed under the same operation ID, as the real node does: with the
/// installation as it is now, `active`. Returns the gate and the
/// application key.
fn recorded_consent_then_active_replay(fx: &Fixture) -> (StandInGate, DidNostr) {
    let gate = gate();
    let app = seed_workspace_install(&gate, Some(MIN_USABLE));
    let node = CommitsThenAnswers503::start(&gate, "runner_unavailable");
    let run = run_at(fx, &node.connect(), &REPLAY_ARGS);
    assert_eq!(run.code, 45, "stderr: {}", run.stderr);
    assert_eq!(
        gate.installation(SEEDED)["state"],
        "active",
        "the first run's consent was recorded"
    );
    assert_eq!(
        grants_naming(&gate, &app),
        1,
        "the first run wrote the grant"
    );
    gate.take();
    let manifest: Manifest = serde_json::from_value(manifest()).expect("manifest");
    let grant = render_offered(&app, &tenant(), &manifest.containers);
    gate.force(
        "POST",
        "/api/v1/installations",
        200,
        &json!({
            "installation": SEEDED, "app_did": app, "grant": grant, "state": "active",
            "workspace_min_usable_bytes": MIN_USABLE,
        })
        .to_string(),
    );
    gate.force(
        "POST",
        &seeded_consent(),
        200,
        &json!({"state": "active", "workspace": {"slot": "slot1", "usable_bytes": USABLE}})
            .to_string(),
    );
    (gate, app)
}

/// E3b.28: after exit 45 at a recorded consent, the same command with the
/// same operation ID gets the create replayed as `active`. The client reads
/// the grant back, writes nothing, sends the same consent, prints the slot
/// and its usable size, and exits 0.
#[test]
fn e3b_28_a_create_replayed_as_active_completes_the_install_with_the_slot() {
    let fx = Fixture::new();
    let (gate, app) = recorded_consent_then_active_replay(&fx);
    let run = run_at(&fx, &gate.connect(), &REPLAY_ARGS);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let lines: Vec<&str> = run.stdout.lines().collect();
    let done = format!(
        "installation {SEEDED}: active; consent was already recorded; 1 container ACL(s) read \
         back as granted"
    );
    assert_eq!(
        &lines[lines.len() - 2..],
        [
            done.as_str(),
            &format!("workspace slot1: {USABLE} bytes usable")
        ],
        "the final lines: {}",
        run.stdout
    );
    let requests = gate.take();
    assert!(pod_writes(&requests).is_empty(), "nothing is written");
    assert!(
        requests
            .iter()
            .any(|r| r.method == "GET" && r.path() == reports_acl()),
        "the grant was read back"
    );
    assert_eq!(consent_bodies(&requests).len(), 1, "one consent, resent");
    assert_eq!(grants_naming(&gate, &app), 1);
    assert_eq!(gate.violations(), Vec::<String>::new());

    // The JSON report says the same.
    let mut json_args = vec!["--json"];
    json_args.extend_from_slice(&REPLAY_ARGS);
    let report = run_at(&fx, &gate.connect(), &json_args).json();
    assert_eq!(report["continued"], true);
    assert_eq!(report["state"], "active");
    assert_eq!(report["acls_read_back"], 1);
    assert_eq!(report["workspace"]["slot"], "slot1");
    assert_eq!(report["workspace"]["usable_bytes"], USABLE);
}

/// E3b.28: an `active` answer to a create is accepted only for the
/// installation this run asks for, with its grant in the pod. Without an
/// operation ID, with another schedule, or with the grant gone from the
/// ACL, the run is refused, sends no consent and writes nothing.
#[test]
fn e3b_28_a_create_replayed_as_active_is_refused_unless_it_is_this_runs_and_granted() {
    // No operation ID: a new create cannot be answered `active`.
    let fx = Fixture::new();
    let (gate, _app) = recorded_consent_then_active_replay(&fx);
    let run = run_at(
        &fx,
        &gate.connect(),
        &["app", "install", APP_ID, "--workspace", "write", "--yes"],
    );
    assert_eq!(run.code, i32::from(exit::REFUSED), "{}", run.stderr);
    assert!(
        run.stderr.contains("as active, not pending_consent"),
        "{}",
        run.stderr
    );

    // Another schedule than the installation's.
    let mut other = REPLAY_ARGS.to_vec();
    other.extend_from_slice(&["--schedule", "300"]);
    let run = run_at(&fx, &gate.connect(), &other);
    assert_eq!(run.code, i32::from(exit::REFUSED), "{}", run.stderr);
    assert!(
        run.stderr
            .contains("is active, but it is not the one this command asks for"),
        "{}",
        run.stderr
    );

    // The grant is no longer in the container's ACL.
    let pk = tenant().to_hex();
    gate.put(
        &reports_acl(),
        "text/turtle",
        format!(
            "@prefix acl: <http://www.w3.org/ns/auth/acl#>.\n<#owner> a acl:Authorization; \
             acl:agent <did:nostr:{pk}>; acl:accessTo </pods/{pk}/reports/>; \
             acl:default </pods/{pk}/reports/>; acl:mode acl:Read, acl:Write, acl:Control.\n"
        )
        .as_bytes(),
    );
    gate.take();
    let run = run_at(&fx, &gate.connect(), &REPLAY_ARGS);
    assert_eq!(
        run.code,
        i32::from(exit::GRANT_NOT_CONFIRMED),
        "{}",
        run.stderr
    );
    assert!(
        run.stderr
            .contains("does not hold the offered authorisation"),
        "{}",
        run.stderr
    );
    assert!(!run.stdout.contains(": active;"), "{}", run.stdout);
    let requests = gate.take();
    assert!(consent_bodies(&requests).is_empty(), "no consent is sent");
    assert!(pod_writes(&requests).is_empty(), "nothing is written");
}
