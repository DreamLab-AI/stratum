//! Step 4e for the client: `stratum memory grant` and `stratum memory
//! remote` against a stand-in gate whose scripted controller serves the
//! memory routes in the node-core wire shapes. The request a grantee signs
//! for the granting node is verified here with node-core's own verifier,
//! against the granting node's origin, as the granting node would.

mod gate_support;
mod support;

use gate_support::{RemoteOutcome, RemoteScript, StandInGate};
use serde_json::{json, Value as Json};
use stratum_node_cli::exit;
use stratum_node_core::{
    verify_request, DidNostr, ExpectedRequest, MemberState, MemoryRequestBody, RequestPolicy,
    UnixTime, MEMORY_FEDERATED_PATH,
};
use support::{key, Fixture, Run, NODE_SECRET_HEX, OPERATOR_SECRET_HEX};

/// The granting node's canonical origin, as the grantee is told it.
const GRANTING_ORIGIN: &str = "https://granting.stratum.example";

/// The member running the commands: the fixture's key.
fn member() -> DidNostr {
    key(OPERATOR_SECRET_HEX).public()
}

/// The peer node: the granting node, for `remote`; the grantee's node, for
/// `grant`.
fn peer() -> DidNostr {
    key("0000000000000000000000000000000000000000000000000000000000000003").public()
}

/// A principal on the peer.
fn grantee() -> DidNostr {
    key("0000000000000000000000000000000000000000000000000000000000000005").public()
}

/// The member on the granting node whose grant it is.
fn grantor() -> DidNostr {
    key("0000000000000000000000000000000000000000000000000000000000000007").public()
}

/// A gate for this node with the member active.
fn gate() -> StandInGate {
    let gate = StandInGate::start(key(NODE_SECRET_HEX).public());
    gate.add_member(member(), MemberState::Active);
    gate
}

/// Runs a member command against `gate`.
fn run(fx: &Fixture, gate: &StandInGate, args: &[&str]) -> Run {
    let env = gate.env();
    let pairs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    fx.run_env("http://127.0.0.1:9", args, &pairs)
}

/// The bodies of every request to `path` the gate saw, parsed.
fn bodies(gate: &StandInGate, method: &str, path: &str) -> Vec<Json> {
    gate.take()
        .into_iter()
        .filter(|req| req.method == method && req.target == path)
        .map(|req| serde_json::from_slice(&req.body).expect("a JSON body"))
        .collect()
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs()
}

/// The arguments of a grant of `notes` and `plans` to the grantee on the
/// peer, for seven days, without asking.
fn grant_args(peer: &str, grantee: &str) -> Vec<String> {
    [
        "memory",
        "grant",
        "create",
        "--peer",
        peer,
        "--grantee",
        grantee,
        "--namespace",
        "plans",
        "--namespace",
        "notes",
        "--expires-in",
        "7d",
        "--yes",
    ]
    .map(str::to_owned)
    .to_vec()
}

fn strs(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

/// A grant is the member's signed request naming this node, the peer, the
/// grantee, the namespaces, read access and an expiry; its identifier is
/// the request's event ID. The statement of what a grant cannot promise
/// is shown with --yes too, and the output names what the grantee needs.
#[test]
fn a_grant_is_signed_for_this_node_and_names_what_the_grantee_needs() {
    let fx = Fixture::new();
    let gate = gate();
    let args = grant_args(&peer().to_string(), &grantee().to_string());
    let out = run(&fx, &gate, &strs(&args));
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(
        out.stderr.contains("plaintext on the asking node"),
        "{}",
        out.stderr
    );
    assert!(
        out.stderr.contains("--expires-at"),
        "the retry flags: {}",
        out.stderr
    );
    assert!(
        out.stdout.contains("stratum memory remote search"),
        "{}",
        out.stdout
    );
    assert!(
        out.stdout.contains(&format!("--grantor {}", member())),
        "{}",
        out.stdout
    );
    let node = key(NODE_SECRET_HEX).public();
    assert!(
        out.stdout.contains(&format!("--peer {node}")),
        "{}",
        out.stdout
    );

    let requests: Vec<_> = gate
        .take()
        .into_iter()
        .filter(|req| req.target == "/api/v1/memory/grants")
        .collect();
    assert_eq!(requests.len(), 1);
    let body: Json = serde_json::from_slice(&requests[0].body).expect("json");
    assert_eq!(body["node"], json!(node));
    assert_eq!(body["peer"], json!(peer()));
    assert_eq!(body["grantee"], json!(grantee()));
    assert_eq!(body["namespaces"], json!(["plans", "notes"]), "as given");
    assert_eq!(body["access"], "read");
    let expires = body["expires_at"].as_u64().expect("expiry");
    let week = 7 * 86_400;
    assert!(expires.abs_diff(now() + week) < 60, "{expires}");
    assert_eq!(requests[0].signer, Some(member()));

    let grants = gate.with(|st| st.memory.grants.clone());
    assert_eq!(grants[0]["grant_id"], json!(requests[0].event_id));
    assert!(gate.violations().is_empty(), "{:?}", gate.violations());
}

/// A grant the rules refuse is refused before anything is sent: a grantee
/// who is the member or the peer node, 17 namespaces, an invalid name, an
/// expiry more than 90 days ahead.
#[test]
fn a_grant_the_rules_refuse_is_never_sent() {
    let fx = Fixture::new();
    let gate = gate();
    let peer_text = peer().to_string();
    let mut cases: Vec<Vec<String>> = vec![
        grant_args(&peer_text, &member().to_string()),
        grant_args(&peer_text, &peer_text),
    ];
    let mut star = grant_args(&peer_text, &grantee().to_string());
    star[8] = "*".to_owned();
    cases.push(star);
    let mut late = grant_args(&peer_text, &grantee().to_string());
    late[12] = "91d".to_owned();
    cases.push(late);
    let mut many = grant_args(&peer_text, &grantee().to_string());
    for index in 0..16 {
        many.push("--namespace".to_owned());
        many.push(format!("extra-{index}"));
    }
    cases.push(many);
    for args in &cases {
        let out = run(&fx, &gate, &strs(args));
        assert_eq!(out.code, i32::from(exit::USAGE), "{args:?}: {}", out.stderr);
    }
    assert!(
        bodies(&gate, "POST", "/api/v1/memory/grants").is_empty(),
        "nothing was sent"
    );

    // Positive control: the same grant to the grantee is sent.
    let out = run(
        &fx,
        &gate,
        &strs(&grant_args(&peer_text, &grantee().to_string())),
    );
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
}

/// A retry with the printed --operation-id and --expires-at sends the same
/// request, and the node answers the one it stored: one grant.
#[test]
fn a_grant_retried_with_its_operation_and_expiry_sends_the_same_request() {
    let fx = Fixture::new();
    let gate = gate();
    let at = (now() + 3600).to_string();
    let args = [
        "memory",
        "grant",
        "create",
        "--peer",
        &peer().to_string(),
        "--grantee",
        &grantee().to_string(),
        "--namespace",
        "notes",
        "--expires-at",
        &at,
        "--operation-id",
        "grant-retry-1",
        "--yes",
    ]
    .map(str::to_owned);
    let first = run(&fx, &gate, &strs(&args));
    assert_eq!(first.code, 0, "stderr: {}", first.stderr);
    let again = run(&fx, &gate, &strs(&args));
    assert_eq!(again.code, 0, "stderr: {}", again.stderr);
    let sent = bodies(&gate, "POST", "/api/v1/memory/grants");
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], sent[1], "the same body both times");
    assert_eq!(gate.with(|st| st.memory.grants.len()), 1, "one grant");
}

/// `grant list` shows the member's grants; `grant revoke` revokes one, and
/// revoking it again is a conflict.
#[test]
fn grants_are_listed_and_revoked() {
    let fx = Fixture::new();
    let gate = gate();
    let out = run(&fx, &gate, &["memory", "grant", "list"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("no memory grants"), "{}", out.stdout);

    let args = grant_args(&peer().to_string(), &grantee().to_string());
    assert_eq!(run(&fx, &gate, &strs(&args)).code, 0);
    let grant = gate.with(|st| {
        st.memory.grants[0]["grant_id"]
            .as_str()
            .expect("id")
            .to_owned()
    });

    let out = run(&fx, &gate, &["--json", "memory", "grant", "list"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert_eq!(out.json()["grants"][0]["grant_id"], json!(grant));
    assert_eq!(out.json()["grants"][0]["state"], "active");

    let out = run(&fx, &gate, &["memory", "grant", "revoke", &grant]);
    assert_eq!(out.code, i32::from(exit::NOT_CONFIRMED), "asks first");
    let out = run(&fx, &gate, &["memory", "grant", "revoke", &grant, "--yes"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("revoked (member)"), "{}", out.stdout);
    let revoke = bodies(
        &gate,
        "POST",
        &format!("/api/v1/memory/grants/{grant}/revoke"),
    );
    assert_eq!(revoke.len(), 1, "one revoke sent after confirmation");
    assert_eq!(revoke[0]["node"], json!(key(NODE_SECRET_HEX).public()));

    let out = run(&fx, &gate, &["memory", "grant", "revoke", &grant, "--yes"]);
    assert_eq!(
        out.code,
        i32::from(exit::CONFLICT),
        "stderr: {}",
        out.stderr
    );
}

/// An `ok` answer of one result whose snippet holds a terminal escape.
fn ok_answer() -> Json {
    json!({"v": 1, "status": "ok", "truncated": true, "results": [
        {"namespace": "notes", "key": "plan", "score": 0.71,
         "snippet": "ship on \u{1b}[31mFriday"}
    ]})
}

/// `memory remote search` arguments for the granting node and `notes`.
fn search_args(wait: &str) -> Vec<String> {
    [
        "memory",
        "remote",
        "search",
        "release plan",
        "--peer",
        &peer().to_string(),
        "--grantor",
        &grantor().to_string(),
        "--grantor-origin",
        GRANTING_ORIGIN,
        "--namespace",
        "notes",
        "--limit",
        "3",
        "--wait-secs",
        wait,
    ]
    .map(str::to_owned)
    .to_vec()
}

/// The request a member asks their node to carry holds a NIP-98
/// authorisation, by the member's key, for `POST <granting origin>/api/v1/
/// memory/federated` over the exact body sent; that body names the
/// granting node as `node` and this node as `peer`, the reverse of the
/// outer request. The answer is printed once, its text escaped.
#[test]
fn a_remote_search_is_signed_for_the_granting_node_and_its_answer_printed() {
    let fx = Fixture::new();
    let gate = gate();
    gate.with(|st| {
        st.memory.script = RemoteScript {
            pending_polls: 0,
            outcome: RemoteOutcome::Answered(ok_answer()),
        };
    });
    let out = run(&fx, &gate, &strs(&search_args("10")));
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("answer from"), "{}", out.stdout);
    assert!(out.stdout.contains("ok (truncated)"), "{}", out.stdout);
    assert!(out.stdout.contains("notes/plan"), "{}", out.stdout);
    assert!(!out.stdout.contains('\u{1b}'), "escaped: {:?}", out.stdout);
    assert!(out.stdout.contains("Friday"), "{}", out.stdout);

    let asked = gate.with(|st| st.memory.asked.clone());
    assert_eq!(asked.len(), 1);
    let (signer, outer) = &asked[0];
    let node = key(NODE_SECRET_HEX).public();
    assert_eq!(*signer, member());
    assert_eq!(
        outer["node"],
        json!(node),
        "the outer request names this node"
    );
    assert_eq!(
        outer["peer"],
        json!(peer()),
        "and the granting node as peer"
    );

    let authorization = outer["authorization"].as_str().expect("authorization");
    let text = outer["body"].as_str().expect("body");
    let url = format!("{GRANTING_ORIGIN}{MEMORY_FEDERATED_PATH}");
    let verified = verify_request(
        authorization,
        &ExpectedRequest::new("POST", &url, Some(text.as_bytes())),
        UnixTime::from_secs(now()),
        &RequestPolicy::new(),
    )
    .expect("the granting node would verify it");
    assert_eq!(verified.signer(), member(), "signed by the grantee's key");
    let own_url = format!("{}{MEMORY_FEDERATED_PATH}", gate_support::ORIGIN);
    assert!(
        verify_request(
            authorization,
            &ExpectedRequest::new("POST", &own_url, Some(text.as_bytes())),
            UnixTime::from_secs(now()),
            &RequestPolicy::new(),
        )
        .is_err(),
        "not valid for the asking node's own origin"
    );

    let inner: MemoryRequestBody = serde_json::from_str(text).expect("a request body");
    assert_eq!(inner.node, peer(), "the inner body names the granting node");
    assert_eq!(inner.peer, node, "and this node as the peer it comes from");
    assert_eq!(inner.grantor, grantor());
    assert_eq!(inner.namespace, "notes");
    assert_eq!(inner.query.as_deref(), Some("release plan"));
    assert_eq!(inner.limit, Some(3));
    assert!(!out.stdout.contains(authorization) && !out.stderr.contains(authorization));
    assert!(gate.violations().is_empty(), "{:?}", gate.violations());
}

/// Each answer status has its exit code; an expired request is 57; a wait
/// that ends first is 8 and names `memory remote show`.
#[test]
fn each_outcome_has_its_exit_code() {
    let fx = Fixture::new();
    for (outcome, code) in [
        (
            RemoteOutcome::Answered(json!({"v": 1, "status": "refused"})),
            exit::MEMORY_REFUSED,
        ),
        (
            RemoteOutcome::Answered(json!({"v": 1, "status": "stale"})),
            exit::MEMORY_STALE,
        ),
        (
            RemoteOutcome::Answered(json!({"v": 1, "status": "busy"})),
            exit::MEMORY_BUSY,
        ),
        (
            RemoteOutcome::Answered(json!({"v": 1, "status": "unavailable"})),
            exit::MEMORY_UNAVAILABLE,
        ),
        (RemoteOutcome::Expired, exit::MEMORY_EXPIRED),
        (
            RemoteOutcome::Answered(
                json!({"v": 1, "status": "ok", "truncated": false, "results": []}),
            ),
            exit::OK,
        ),
    ] {
        let gate = gate();
        gate.with(|st| {
            st.memory.script = RemoteScript {
                pending_polls: 0,
                outcome: outcome.clone(),
            };
        });
        let out = run(&fx, &gate, &strs(&search_args("10")));
        assert_eq!(out.code, i32::from(code), "{outcome:?}: {}", out.stderr);
    }

    let gate = gate();
    let out = run(&fx, &gate, &strs(&search_args("1")));
    assert_eq!(out.code, i32::from(exit::TIMED_OUT), "{}", out.stderr);
    assert!(out.stderr.contains("memory remote show"), "{}", out.stderr);
}

/// With --wait-secs 0 the request is sent and its identifier printed;
/// `memory remote show` reads the answer once, and then it is gone.
#[test]
fn an_answer_is_read_later_and_only_once() {
    let fx = Fixture::new();
    let gate = gate();
    gate.with(|st| {
        st.memory.script = RemoteScript {
            pending_polls: 1,
            outcome: RemoteOutcome::Answered(ok_answer()),
        };
    });
    let mut args = search_args("0");
    args.insert(0, "--json".to_owned());
    let out = run(&fx, &gate, &strs(&args));
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    let rumor = out.json()["rumor_id"].as_str().expect("rumor").to_owned();
    assert_eq!(out.json()["state"], "pending");

    let show = |args: &[&str]| run(&fx, &gate, args);
    let out = show(&["memory", "remote", "show", &rumor]);
    assert_eq!(out.code, 0, "pending: {}", out.stderr);
    assert!(out.stdout.contains("pending"), "{}", out.stdout);
    let out = show(&["--json", "memory", "remote", "show", &rumor]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert_eq!(out.json()["state"], "answered");
    assert_eq!(out.json()["answer"]["results"][0]["key"], "plan");
    let out = show(&["memory", "remote", "show", &rumor]);
    assert_eq!(out.code, i32::from(exit::NOT_FOUND), "shown once");

    let out = show(&["memory", "remote", "show", "not-a-rumor"]);
    assert_eq!(out.code, i32::from(exit::USAGE));
}

/// A retrieve names its key; a request its own rules refuse (a limit over
/// 10, a namespace of "*", an empty key) is never sent.
#[test]
fn a_retrieve_names_its_key_and_a_bad_request_is_never_sent() {
    let fx = Fixture::new();
    let gate = gate();
    let mut over = search_args("0");
    over[13] = "11".to_owned();
    let mut star = search_args("0");
    star[11] = "*".to_owned();
    for args in [over, star] {
        let out = run(&fx, &gate, &strs(&args));
        assert_eq!(out.code, i32::from(exit::USAGE), "{args:?}: {}", out.stderr);
    }
    let retrieve = |key: &str| {
        [
            "memory",
            "remote",
            "retrieve",
            key,
            "--peer",
            &peer().to_string(),
            "--grantor",
            &grantor().to_string(),
            "--grantor-origin",
            GRANTING_ORIGIN,
            "--namespace",
            "notes",
            "--wait-secs",
            "0",
        ]
        .map(str::to_owned)
        .to_vec()
    };
    let out = run(&fx, &gate, &strs(&retrieve("")));
    assert_eq!(out.code, i32::from(exit::USAGE), "{}", out.stderr);
    assert!(
        gate.with(|st| st.memory.asked.is_empty()),
        "nothing was sent"
    );

    let out = run(&fx, &gate, &strs(&retrieve("plan")));
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    let asked = gate.with(|st| st.memory.asked.clone());
    let inner: MemoryRequestBody =
        serde_json::from_str(asked[0].1["body"].as_str().expect("body")).expect("body");
    assert_eq!(inner.key.as_deref(), Some("plan"));
    assert_eq!(inner.query, None);
    assert_eq!(inner.limit, None);
}

/// The help texts: the memory command names the provisional kinds, grant
/// create says what a grant cannot promise, remote search lists its exit
/// codes, and the top-level table holds 53 to 57.
#[test]
fn the_memory_help_texts() {
    let fx = Fixture::new();
    let help = fx.run("http://127.0.0.1:9", &["memory", "--help"]);
    assert_eq!(help.code, 0);
    assert!(
        help.stdout.contains("24510 and 24511 (provisional"),
        "{}",
        help.stdout
    );
    let help = fx.run(
        "http://127.0.0.1:9",
        &["memory", "grant", "create", "--help"],
    );
    assert_eq!(help.code, 0);
    for needle in [
        "--expires-in",
        "--expires-at",
        "plaintext on the asking node",
        "at most 32",
    ] {
        assert!(help.stdout.contains(needle), "{needle}: {}", help.stdout);
    }
    let help = fx.run(
        "http://127.0.0.1:9",
        &["memory", "remote", "search", "--help"],
    );
    assert_eq!(help.code, 0);
    for needle in [
        "--grantor-origin",
        "--wait-secs",
        "53 refused",
        "57 expired",
    ] {
        assert!(help.stdout.contains(needle), "{needle}: {}", help.stdout);
    }
    let help = fx.run("http://127.0.0.1:9", &["--help"]);
    for code in [
        "53  memory remote",
        "54  memory remote",
        "55  memory remote",
        "56  memory remote",
        "57  memory remote",
    ] {
        assert!(help.stdout.contains(code), "{code}: {}", help.stdout);
    }
}
