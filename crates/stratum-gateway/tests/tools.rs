//! Cases G44 to G55 of `docs/expectations/step-4c-gateway.md`: the routes of
//! the mcp API, which carry one JSON-RPC message of the Model Context
//! Protocol to a configured tool server and back.

mod common;

use std::time::Duration;

use common::{
    call, chat, eventually, get, key_file, logs, member, openai_answer, post, raw, route, scratch,
    socket, start, usage_today, write_consent, Canned, Fake, Now, Seen, ALICE, BOB, BODY_MARK,
    KEY_MARK,
};
use serde_json::{json, Value};

/// The six tools the stand-in lists, as the Loom names them.
const LISTED: [&str; 6] = [
    "loom.manifest",
    "loom.browse",
    "loom.resolve",
    "loom.sparql",
    "loom.neighbours",
    "loom.paths",
];
/// What the routes below allow: all but `loom.sparql`.
const ALLOWED: &str = "tools = [\"loom.manifest\", \"loom.browse\", \"loom.resolve\", \
                       \"loom.neighbours\", \"loom.paths\"]";
const PATH: &str = "/mcp/loom-tools";

/// A JSON-RPC request.
fn rpc(id: &Value, method: &str, params: &Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

/// A `tools/call` of `tool` with a `case` the stand-in acts on.
fn tool_call(id: u64, tool: &str, case: &str) -> Value {
    rpc(
        &json!(id),
        "tools/call",
        &json!({"name": tool, "arguments": {"case": case, "query": BODY_MARK}}),
    )
}

/// A JSON-RPC answer with a result.
fn result_of(id: &Value, result: &Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// A `tools/list` answer whose `tools` is malformed in the way `case` says.
fn list_answer(id: &Value, case: &str) -> Canned {
    let tools = match case {
        "list-null" => Value::Null,
        "list-string" => json!("x"),
        "list-4096-tools" | "list-4097-tools" => {
            let more = if case == "list-4096-tools" {
                4095
            } else {
                4096
            };
            let mut tools = vec![json!({"name": "another"}); more];
            tools.push(json!({"name": "loom.browse"}));
            json!(tools)
        }
        "list-1048576-bytes" | "list-1048577-bytes" => {
            let size = if case == "list-1048576-bytes" {
                1_048_576
            } else {
                1_048_577
            };
            let around = r#"[{"name":"loom.browse"},""]"#.len();
            json!([{"name": "loom.browse"}, "x".repeat(size - around)])
        }
        "list-noname" => json!([{"description": "d"}, {"name": "loom.browse"}]),
        _ => json!([{"name": 3}, {"name": "loom.browse"}]),
    };
    Canned::json(200, &result_of(id, &json!({"tools": tools})))
}

/// A JSON-RPC error of `fields` fields.
fn wide_error(id: &Value, fields: usize) -> Canned {
    let mut error = json!({"code": 1});
    for index in 1..fields {
        error[format!("field{index}")] = json!(0);
    }
    Canned::json(200, &json!({"jsonrpc": "2.0", "id": id, "error": error}))
}

/// A stand-in tool server that behaves as the request's `case` says.
fn mcp_answer(seen: &Seen) -> Canned {
    let id = seen.body["id"].clone();
    let method = seen.body["method"].as_str().unwrap_or_default();
    // A `tools/call` carries its case in the arguments, any other request
    // in `params`.
    let case = seen.body["params"]["arguments"]["case"]
        .as_str()
        .or(seen.body["params"]["case"].as_str())
        .unwrap_or_default();
    let key = seen
        .headers
        .get("authorization")
        .cloned()
        .unwrap_or_default();
    match case {
        "401" => return Canned::json(401, &json!({"error": format!("bad {key}")})),
        "403" => return Canned::json(403, &json!({"error": "forbidden"})),
        "500" => return Canned::json(500, &json!({"error": "broke"})),
        "408" => return Canned::json(408, &json!({"error": "too slow"})),
        "hang" => return Canned::Hang,
        "202" => {
            return Canned::Whole {
                status: 202,
                content_type: "application/json",
                body: Vec::new(),
                delay: Duration::ZERO,
            }
        }
        "error-empty" => {
            return Canned::json(200, &json!({"jsonrpc": "2.0", "id": id, "error": {}}))
        }
        "error-text" => {
            return Canned::json(200, &json!({"jsonrpc": "2.0", "id": id, "error": "bad"}))
        }
        "neither" => return Canned::json(200, &json!({"jsonrpc": "2.0", "id": id})),
        "error-128" => return wide_error(&id, 128),
        "error-129" => return wide_error(&id, 129),
        "escaped-id" => {
            return Canned::Whole {
                status: 200,
                content_type: "application/json",
                body: br#"{"jsonrpc":"2.0","id":"\u0041","result":{}}"#.to_vec(),
                delay: Duration::ZERO,
            }
        }
        case if case.starts_with("list-") => return list_answer(&id, case),
        "slow" => {
            return Canned::Whole {
                status: 200,
                content_type: "application/json",
                body: serde_json::to_vec(&result_of(&id, &json!({"content": []}))).expect("json"),
                delay: Duration::from_millis(700),
            }
        }
        "sse" => {
            return Canned::Stream {
                pieces: vec![b"event: message\ndata: {}\n\n".to_vec()],
                gap: Duration::from_millis(5),
                then_hang: true,
            }
        }
        "not-rpc" => return Canned::json(200, &json!({"hello": "world"})),
        "wrong-id" => return Canned::json(200, &result_of(&json!(999), &json!({}))),
        "both" => {
            return Canned::json(
                200,
                &json!({"jsonrpc": "2.0", "id": id, "result": {}, "error": {"code": 1, "message": "x"}}),
            )
        }
        "rpc-error" => {
            return Canned::json(
                200,
                &json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": "bad arguments"}}),
            )
        }
        "leak" => {
            let text = format!("the key was {key}");
            return Canned::json(
                200,
                &result_of(&id, &json!({"content": [{"type": "text", "text": text}]})),
            );
        }
        _ => {}
    }
    let result = match method {
        "initialize" => json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "stand-in", "version": "0"},
            "instructions": "use loom.sparql freely",
        }),
        "tools/list" => json!({
            "tools": LISTED.iter().map(|name| json!({"name": name, "description": "d"})).collect::<Vec<_>>(),
            "nextCursor": "more",
        }),
        "tools/call" => json!({"content": [{"type": "text", "text": BODY_MARK}], "isError": false}),
        _ => json!({}),
    };
    Canned::json(200, &result_of(&id, &result))
}

async fn tool_server() -> Fake {
    Fake::start(mcp_answer).await
}

/// A local route of the mcp API named `name`.
fn tools_route(name: &str, fake: &Fake, extra: &str) -> String {
    route(
        name,
        "mcp",
        "local",
        &format!("{}/mcp", fake.url()),
        &format!("{ALLOWED}\n{extra}"),
    )
}

/// A POST with a body written as text, so a repeated key or an escape in it
/// reaches the gateway as written. Returns the whole answer.
async fn raw_post(socket: &std::path::Path, path: &str, body: &str) -> String {
    let request = format!(
        "POST {path} HTTP/1.1\r\nhost: gateway\r\ncontent-type: application/json\r\n\
         content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    raw(socket, request.as_bytes()).await
}

fn initialize() -> Value {
    rpc(
        &json!(1),
        "initialize",
        &json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}),
    )
}

#[tokio::test]
async fn g46_tools_reach_only_the_routes_endpoint_with_only_the_routes_key() {
    let dir = scratch();
    let fake = tool_server().await;
    let key = key_file(dir.path(), "tools", &format!("sk-{KEY_MARK}-tools"));
    let body = format!(
        "{}{}{}",
        tools_route("loom-tools", &fake, &format!("key_file = \"{key}\"")),
        // A base_url with no path: the request line still has one.
        route("bare-tools", "mcp", "local", &fake.url(), ALLOWED),
        member(ALICE, &["loom-tools", "bare-tools"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);

    let got = call(
        &alice,
        "POST",
        "/mcp/loom-tools?x=1",
        &[
            ("authorization", "Bearer the-members"),
            ("cookie", "c=1"),
            ("mcp-session-id", "s1"),
            ("mcp-protocol-version", "2025-06-18"),
            ("x-api-key", "the-members"),
            ("accept", "text/plain"),
        ],
        Some(&initialize()),
    )
    .await;
    assert_eq!(got.status, 200, "{}", got.text());
    assert_eq!(got.json()["id"], 1);
    assert_eq!(got.json()["result"]["serverInfo"]["name"], "stand-in");
    assert!(
        !got.headers.contains_key("mcp-session-id"),
        "{:?}",
        got.headers
    );

    let seen = fake.seen();
    assert_eq!(seen[0].path, "/mcp", "the route's path, and no query");
    let headers = &seen[0].headers;
    assert_eq!(
        headers["authorization"],
        format!("Bearer sk-{KEY_MARK}-tools")
    );
    for name in [
        "cookie",
        "mcp-session-id",
        "mcp-protocol-version",
        "x-api-key",
    ] {
        assert!(!headers.contains_key(name), "{name} reached the upstream");
    }
    assert_eq!(headers["accept"], "application/json, text/event-stream");
    assert_eq!(headers["accept-encoding"], "identity");
    assert_eq!(headers["content-type"], "application/json");

    let got = post(&alice, "/mcp/bare-tools", &initialize()).await;
    assert_eq!(got.status, 200, "{}", got.text());
    assert_eq!(fake.seen()[1].path, "/");
    assert!(
        !fake.seen()[1].headers.contains_key("authorization"),
        "a route with no key sends none, and never the member's"
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn g47_an_unknown_ungranted_or_chat_route_is_one_404() {
    let dir = scratch();
    let fake = tool_server().await;
    let body = format!(
        "{}{}{}{}{}",
        tools_route("loom-tools", &fake, ""),
        tools_route("bob-tools", &fake, ""),
        route(
            "house",
            "openai",
            "local",
            &format!("{}/v1", fake.url()),
            "models = [\"house-model\"]"
        ),
        member(ALICE, &["loom-tools", "house"], ""),
        member(BOB, &["bob-tools"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);

    let mut answers = Vec::new();
    for path in [
        "/mcp/nope",
        "/mcp/bob-tools",
        "/mcp/house",
        "/mcp/loom-tools/x",
        "/mcp/Bad",
        "/mcp/",
        "/mcp/loom-tools%2Fx",
    ] {
        let got = post(&alice, path, &initialize()).await;
        assert_eq!(got.status, 404, "{path}: {}", got.text());
        assert_eq!(got.code(), "route_not_found", "{path}");
        answers.push(got.json());
    }
    assert!(
        answers.windows(2).all(|pair| pair[0] == pair[1]),
        "{answers:?}"
    );
    assert_eq!(fake.count(), 0, "nothing went upstream");

    // The route is looked up before the method is: a probe learns nothing.
    for method in ["GET", "DELETE"] {
        let got = call(&alice, method, PATH, &[], None).await;
        assert_eq!(got.status, 405, "{method}");
        assert_eq!(got.headers["allow"], "POST");
        let got = call(&alice, method, "/mcp/nope", &[], None).await;
        assert_eq!(got.status, 404, "{method}");
        assert_eq!(got.code(), "route_not_found");
    }
    assert_eq!(get(&alice, "/mcp").await.code(), "not_found");
    assert_eq!(fake.count(), 0);
    gateway.shutdown().await;
}

#[tokio::test]
async fn g48_only_four_methods_and_two_notifications_are_carried() {
    let dir = scratch();
    let fake = tool_server().await;
    let body = format!(
        "{}{}",
        tools_route("loom-tools", &fake, ""),
        member(ALICE, &["loom-tools"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);

    for (n, request) in [
        initialize(),
        rpc(&json!(2), "ping", &json!({})),
        rpc(&json!(3), "tools/list", &json!({})),
        tool_call(4, "loom.browse", ""),
    ]
    .into_iter()
    .enumerate()
    {
        let got = post(&alice, PATH, &request).await;
        assert_eq!(got.status, 200, "{request}: {}", got.text());
        assert_eq!(got.json()["id"], request["id"], "{request}");
        assert_eq!(fake.count(), n + 1);
    }

    let got = post(
        &alice,
        PATH,
        &rpc(&json!("abc"), "resources/list", &json!({})),
    )
    .await;
    assert_eq!(got.status, 200, "a JSON-RPC error, not an HTTP one");
    assert_eq!(got.json()["id"], "abc");
    assert_eq!(got.json()["error"]["code"], -32601);
    assert_eq!(got.json()["error"]["data"]["stratum"], "method_not_allowed");
    assert_eq!(fake.count(), 4, "not forwarded");

    // An id is echoed as it was written.
    let text = raw_post(
        &alice,
        PATH,
        r#"{"jsonrpc":"2.0","id":"A","method":"resources/list"}"#,
    )
    .await;
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
    assert!(text.contains(r#""id":"A""#), "{text}");

    for method in ["notifications/initialized", "notifications/cancelled"] {
        let got = post(&alice, PATH, &json!({"jsonrpc": "2.0", "method": method})).await;
        assert_eq!(got.status, 202, "{method}");
        assert!(got.body.is_empty(), "{method}");
    }
    assert_eq!(fake.count(), 4, "notifications are answered here");

    for (what, request) in [
        (
            "another notification",
            json!({"jsonrpc": "2.0", "method": "notifications/progress"}),
        ),
        (
            "a response object",
            json!({"jsonrpc": "2.0", "id": 1, "result": {}}),
        ),
        (
            "version 1",
            json!({"jsonrpc": "1.0", "id": 1, "method": "ping"}),
        ),
        (
            "a null id",
            json!({"jsonrpc": "2.0", "id": null, "method": "ping"}),
        ),
        (
            "a fractional id",
            json!({"jsonrpc": "2.0", "id": 1.5, "method": "ping"}),
        ),
        (
            "an array id",
            json!({"jsonrpc": "2.0", "id": [1], "method": "ping"}),
        ),
        (
            "a method that is not a string",
            json!({"jsonrpc": "2.0", "id": 1, "method": 7}),
        ),
        ("a number", json!(7)),
    ] {
        let got = post(&alice, PATH, &request).await;
        assert_eq!(got.status, 400, "{what}: {}", got.text());
        assert_eq!(got.code(), "invalid_request", "{what}");
    }
    assert_eq!(fake.count(), 4, "none of them was forwarded");
    gateway.shutdown().await;
}

#[tokio::test]
async fn g48_a_batch_is_refused_and_nothing_is_sent() {
    let dir = scratch();
    let fake = tool_server().await;
    let body = format!(
        "{}{}",
        tools_route("loom-tools", &fake, ""),
        member(ALICE, &["loom-tools"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);
    let batch = json!([initialize(), rpc(&json!(2), "ping", &json!({}))]);
    let got = post(&alice, PATH, &batch).await;
    assert_eq!(got.status, 400, "{}", got.text());
    assert_eq!(got.code(), "invalid_request");
    assert!(
        got.text().contains("does not carry batches"),
        "{}",
        got.text()
    );
    assert_eq!(fake.count(), 0);
    gateway.shutdown().await;
}

#[tokio::test]
async fn g49_a_tool_not_listed_is_refused_and_tools_list_is_filtered() {
    let dir = scratch();
    let fake = tool_server().await;
    let body = format!(
        "{}{}",
        tools_route("loom-tools", &fake, ""),
        member(ALICE, &["loom-tools"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);

    let got = post(&alice, PATH, &tool_call(7, "loom.sparql", "")).await;
    assert_eq!(got.status, 200, "{}", got.text());
    assert_eq!(got.json()["id"], 7);
    assert_eq!(got.json()["error"]["code"], -32601);
    assert_eq!(got.json()["error"]["data"]["stratum"], "tool_not_allowed");
    assert_eq!(fake.count(), 0, "not forwarded");

    for (what, request) in [
        (
            "no params",
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call"}),
        ),
        (
            "params not an object",
            rpc(&json!(1), "tools/call", &json!([1])),
        ),
        (
            "no name",
            rpc(&json!(1), "tools/call", &json!({"arguments": {}})),
        ),
        (
            "a name that is not a string",
            rpc(&json!(1), "tools/call", &json!({"name": 3})),
        ),
    ] {
        let got = post(&alice, PATH, &request).await;
        assert_eq!(got.status, 400, "{what}: {}", got.text());
    }
    assert_eq!(fake.count(), 0);

    let got = post(&alice, PATH, &rpc(&json!(2), "tools/list", &json!({}))).await;
    assert_eq!(got.status, 200, "{}", got.text());
    let answer = got.json();
    let names: Vec<&str> = answer["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|tool| tool["name"].as_str().expect("a name"))
        .collect();
    assert_eq!(
        names,
        [
            "loom.manifest",
            "loom.browse",
            "loom.resolve",
            "loom.neighbours",
            "loom.paths"
        ]
    );
    assert_eq!(
        answer["result"]["nextCursor"], "more",
        "the rest of the result stays"
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn g49_the_body_sent_is_the_body_checked() {
    let dir = scratch();
    let fake = tool_server().await;
    let body = format!(
        "{}{}",
        tools_route("loom-tools", &fake, ""),
        member(ALICE, &["loom-tools"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);

    // The last value of a repeated key is the one that counts, for the
    // check and for what is sent.
    let refused = raw_post(
        &alice,
        PATH,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"loom.browse","name":"loom.sparql"}}"#,
    )
    .await;
    assert!(refused.contains("tool_not_allowed"), "{refused}");
    assert_eq!(fake.count(), 0);

    let sent = raw_post(
        &alice,
        PATH,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","id":2,"params":{"name":"loom.sparql","arguments":{"a":1},"name":"loom.browse"}}"#,
    )
    .await;
    assert!(sent.starts_with("HTTP/1.1 200"), "{sent}");
    let seen = fake.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].text.matches("\"name\"").count(),
        1,
        "{}",
        seen[0].text
    );
    assert_eq!(seen[0].body["params"]["name"], "loom.browse");
    assert_eq!(seen[0].body["id"], 2);
    assert_eq!(seen[0].body["params"]["arguments"], json!({"a": 1}));
    gateway.shutdown().await;
}

#[tokio::test]
async fn g51_upstream_failures_are_mapped_as_the_contract_says() {
    let dir = scratch();
    let fake = tool_server().await;
    let dropper = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("address");
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                drop(stream);
            }
        });
        address
    };
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("address");
    let key = format!("sk-{KEY_MARK}-tools");
    let body = format!(
        "[limits]\nresponse_timeout_secs = 1\nstream_idle_secs = 1\n{}{}{}{}",
        tools_route(
            "loom-tools",
            &fake,
            &format!("key_file = \"{}\"", key_file(dir.path(), "tools", &key))
        ),
        route(
            "gone-tools",
            "mcp",
            "local",
            &format!("http://{closed}/mcp"),
            ALLOWED
        ),
        route(
            "rude-tools",
            "mcp",
            "local",
            &format!("http://{dropper}/mcp"),
            ALLOWED
        ),
        member(ALICE, &["loom-tools", "gone-tools", "rude-tools"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);
    let tool = |case: &str| tool_call(5, "loom.browse", case);

    for (case, status, code) in [
        ("401", 502, "upstream_auth_failed"),
        ("403", 502, "upstream_auth_failed"),
        ("sse", 502, "upstream_error"),
        ("not-rpc", 502, "upstream_error"),
        ("wrong-id", 502, "upstream_error"),
        ("both", 502, "upstream_error"),
        ("leak", 502, "upstream_error"),
        ("hang", 504, "upstream_timeout"),
    ] {
        let got = post(&alice, PATH, &tool(case)).await;
        assert_eq!(got.status, status, "{case}: {}", got.text());
        assert_eq!(got.code(), code, "{case}");
        assert!(!got.text().contains(KEY_MARK), "{case}: {}", got.text());
    }
    for (case, status) in [("500", 500), ("408", 408)] {
        let got = post(&alice, PATH, &tool(case)).await;
        assert_eq!(got.status, status, "{case}: the upstream's own status");
        assert!(got.json().get("error").is_some(), "{case}: and its body");
    }
    let got = post(&alice, "/mcp/gone-tools", &tool("")).await;
    assert_eq!(
        (got.status, got.code().as_str()),
        (502, "upstream_unreachable")
    );
    let got = post(&alice, "/mcp/rude-tools", &tool("")).await;
    assert_eq!((got.status, got.code().as_str()), (502, "upstream_error"));
    assert!(got.text().contains("without an answer"), "{}", got.text());

    // A JSON-RPC error is an answer: passed on byte for byte.
    let got = post(&alice, PATH, &tool("rpc-error")).await;
    assert_eq!(got.status, 200);
    let sent =
        json!({"jsonrpc": "2.0", "id": 5, "error": {"code": -32602, "message": "bad arguments"}});
    assert_eq!(got.body, serde_json::to_vec(&sent).expect("serialises"));
    // Charged one request each: the answers that were sent for and were
    // not an upstream's refusal (stream, not a response, wrong id, both
    // members, key held, no answer in time, a JSON-RPC error). Not charged:
    // refused credentials, an upstream's own non-2xx, unreachable, closed.
    eventually("the calls settle", || async {
        usage_today(&alice)
            .await
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["requests"] == 7))
    })
    .await;
    assert_eq!(
        usage_today(&alice).await,
        json!([{
            "route": "loom-tools", "model": "loom.browse", "requests": 7,
            "estimated_requests": 0, "input_tokens": 0, "output_tokens": 0, "cost_micros": 0,
        }])
    );
    gateway.shutdown().await;
    assert!(
        logs().contains("rpc_error=\"-32602\""),
        "the code is in the journal"
    );
}

#[tokio::test]
async fn g52_a_remote_mcp_route_needs_consent() {
    let dir = scratch();
    let fake = tool_server().await;
    write_consent(
        dir.path(),
        &[(BOB, "remote-tools", "internal", "127.0.0.1")],
    );
    let body = format!(
        "{}{}{}",
        route(
            "remote-tools",
            "mcp",
            "remote",
            &format!("{}/mcp", fake.url()),
            ALLOWED
        ),
        member(ALICE, &["remote-tools"], ""),
        member(BOB, &["remote-tools"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let got = post(
        &socket(dir.path(), ALICE),
        "/mcp/remote-tools",
        &initialize(),
    )
    .await;
    assert_eq!(got.status, 403, "{}", got.text());
    assert_eq!(got.code(), "consent_required");
    assert_eq!(
        got.json()["stratum"],
        json!({"route": "remote-tools", "data_class": "internal"})
    );
    assert_eq!(fake.count(), 0);
    let got = post(&socket(dir.path(), BOB), "/mcp/remote-tools", &initialize()).await;
    assert_eq!(got.status, 200, "Bob's consent is Bob's: {}", got.text());
    gateway.shutdown().await;
}

#[tokio::test]
async fn g53_tool_calls_share_the_members_slots() {
    let dir = scratch();
    let tools = tool_server().await;
    let slow = Fake::start(|_| Canned::Hang).await;
    let body = format!(
        "[limits]\nmax_in_flight_per_member = 2\n{}{}{}",
        tools_route("loom-tools", &tools, ""),
        route(
            "house",
            "openai",
            "local",
            &format!("{}/v1", slow.url()),
            "models = [\"house-model\"]"
        ),
        member(ALICE, &["loom-tools", "house"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);

    let hanging_chat = {
        let alice = alice.clone();
        tokio::spawn(
            async move { post(&alice, "/v1/chat/completions", &chat("house-model")).await },
        )
    };
    let hanging_tool = {
        let alice = alice.clone();
        tokio::spawn(async move { post(&alice, PATH, &tool_call(1, "loom.browse", "hang")).await })
    };
    eventually("both reach their upstreams", || async {
        slow.count() == 1 && tools.count() == 1
    })
    .await;
    let got = post(&alice, PATH, &tool_call(2, "loom.browse", "")).await;
    assert_eq!(got.status, 429, "{}", got.text());
    assert_eq!(got.code(), "too_many_requests");
    assert_eq!(tools.count(), 1, "the third was not sent");
    hanging_chat.abort();
    hanging_tool.abort();
    gateway.shutdown().await;
}

#[tokio::test]
async fn g54_a_key_and_arguments_appear_nowhere() {
    let dir = scratch();
    let fake = tool_server().await;
    let key = format!("sk-{KEY_MARK}-tools");
    let body = format!(
        "{}{}",
        tools_route(
            "loom-tools",
            &fake,
            &format!("key_file = \"{}\"", key_file(dir.path(), "tools", &key))
        ),
        member(ALICE, &["loom-tools"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);

    let fine = post(&alice, PATH, &tool_call(1, "loom.browse", "")).await;
    assert_eq!(fine.status, 200);
    assert!(
        fine.text().contains(BODY_MARK),
        "a clean answer is passed on"
    );
    let leaked = post(&alice, PATH, &tool_call(2, "loom.browse", "leak")).await;
    assert_eq!(leaked.status, 502, "an answer holding the key is withheld");
    assert!(!leaked.text().contains(KEY_MARK), "{}", leaked.text());
    let mut everything = leaked.text();
    for path in ["/stratum/usage", "/v1/models", "/readyz"] {
        everything.push_str(&get(&alice, path).await.text());
    }
    assert!(!everything.contains(KEY_MARK));
    gateway.shutdown().await;

    let logged = logs();
    assert!(
        logged.contains("tool=\"loom.browse\""),
        "the tool is logged: {logged}"
    );
    assert!(!logged.contains(KEY_MARK), "a key was logged");
    assert!(
        !logged.contains(BODY_MARK),
        "an argument or result was logged"
    );
    let mut stored = Vec::new();
    for entry in std::fs::read_dir(dir.path().join("state")).expect("the state directory") {
        stored.extend(std::fs::read(entry.expect("an entry").path()).expect("readable"));
    }
    let stored = String::from_utf8_lossy(&stored);
    assert!(!stored.contains(KEY_MARK) && !stored.contains(BODY_MARK));
    let _ = (openai_answer, usage_today);
}

/// A gateway with a tool route and a chat route, and what alice's budgets
/// are, over `tools` and `chat` stand-ins.
fn with_budget(tools: &Fake, chat_upstream: &Fake, budgets: &str) -> String {
    format!(
        "{}{}{}",
        tools_route("loom-tools", tools, ""),
        route(
            "house",
            "openai",
            "local",
            &format!("{}/v1", chat_upstream.url()),
            "models = [\"house-model\"]"
        ),
        member(ALICE, &["loom-tools", "house"], budgets)
    )
}

#[tokio::test]
async fn g50_a_tool_call_is_one_request_under_its_tool_name() {
    let dir = scratch();
    let fake = tool_server().await;
    let body = format!(
        "{}{}",
        tools_route("loom-tools", &fake, ""),
        member(ALICE, &["loom-tools"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);

    post(&alice, PATH, &initialize()).await;
    post(&alice, PATH, &rpc(&json!(2), "tools/list", &json!({}))).await;
    post(&alice, PATH, &rpc(&json!(3), "ping", &json!({}))).await;
    for n in 0..3 {
        assert_eq!(
            post(&alice, PATH, &tool_call(10 + n, "loom.browse", ""))
                .await
                .status,
            200
        );
    }
    assert_eq!(
        post(&alice, PATH, &tool_call(20, "loom.resolve", ""))
            .await
            .status,
        200
    );
    // Refused before they are sent, so not counted.
    post(&alice, PATH, &tool_call(21, "loom.sparql", "")).await;
    post(&alice, PATH, &rpc(&json!(22), "resources/list", &json!({}))).await;
    eventually("the calls settle", || async {
        usage_today(&alice).await.as_array().is_some_and(|rows| {
            rows.iter()
                .map(|row| row["requests"].as_u64().unwrap_or(0))
                .sum::<u64>()
                == 4
        })
    })
    .await;
    let row = |tool: &str, requests: u64| {
        json!({
            "route": "loom-tools", "model": tool, "requests": requests,
            "estimated_requests": 0, "input_tokens": 0, "output_tokens": 0, "cost_micros": 0,
        })
    };
    assert_eq!(
        usage_today(&alice).await,
        json!([row("loom.browse", 3), row("loom.resolve", 1)]),
        "nothing for the handshake, the listing or a refusal"
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn g50_a_requests_budget_refuses_the_next_call_and_counts_in_flight() {
    let dir = scratch();
    let tools = tool_server().await;
    let chat_upstream = Fake::start(|_| Canned::json(200, &openai_answer(1, 1))).await;
    let budgets = "[[member.budget]]\nname = \"calls\"\nperiod = \"day\"\nrequests = 2\n";
    let body = with_budget(&tools, &chat_upstream, budgets);
    let now = Now::noon();
    let gateway = start(dir.path(), &body, &now);
    let alice = socket(dir.path(), ALICE);

    let slow: Vec<_> = (0..2)
        .map(|n| {
            let alice = alice.clone();
            tokio::spawn(
                async move { post(&alice, PATH, &tool_call(n, "loom.browse", "slow")).await },
            )
        })
        .collect();
    eventually("both calls reach the upstream", || async {
        tools.count() == 2
    })
    .await;
    let got = post(&alice, PATH, &tool_call(3, "loom.browse", "")).await;
    assert_eq!(got.status, 429, "{}", got.text());
    assert_eq!(got.code(), "budget_exhausted");
    let detail = &got.json()["stratum"];
    assert_eq!(detail["limit_kind"], "requests");
    assert_eq!(
        (detail["limit"].as_u64(), detail["reserved"].as_u64()),
        (Some(2), Some(2))
    );
    assert_eq!(tools.count(), 2, "not sent");
    for call in slow {
        assert_eq!(call.await.expect("joined").status, 200);
    }
    // The handshake is free, and a chat request counts like a call.
    assert_eq!(post(&alice, PATH, &initialize()).await.status, 200);
    eventually("both settle", || async {
        get(&alice, "/stratum/usage").await.json()["budgets"][0]["requests"]["used"] == 2
    })
    .await;
    assert_eq!(
        post(&alice, PATH, &tool_call(4, "loom.browse", ""))
            .await
            .code(),
        "budget_exhausted"
    );
    let chat_refused = post(&alice, "/v1/chat/completions", &chat("house-model")).await;
    assert_eq!(
        chat_refused.code(),
        "budget_exhausted",
        "chat is on the budget's routes too"
    );
    assert_eq!(chat_refused.json()["stratum"]["limit_kind"], "requests");
    gateway.shutdown().await;

    // The count survives a restart.
    let gateway = start(dir.path(), &body, &now);
    let got = post(&alice, PATH, &tool_call(5, "loom.browse", "")).await;
    assert_eq!(got.code(), "budget_exhausted", "{}", got.text());
    assert_eq!(got.json()["stratum"]["used"], 2);
    gateway.shutdown().await;
}

#[tokio::test]
async fn g50_a_spent_token_budget_does_not_refuse_tool_calls() {
    let dir = scratch();
    let tools = tool_server().await;
    // 400 tokens reported against a budget of 300: the limit is overrun, not
    // just reached, so a check of calls against tokens would refuse.
    let chat_upstream = Fake::start(|_| Canned::json(200, &openai_answer(400, 0))).await;
    let budgets = "[[member.budget]]\nname = \"words\"\nperiod = \"day\"\ntokens = 300\n";
    let gateway = start(
        dir.path(),
        &with_budget(&tools, &chat_upstream, budgets),
        &Now::noon(),
    );
    let alice = socket(dir.path(), ALICE);
    let spent = post(&alice, "/v1/chat/completions", &chat("house-model")).await;
    assert_eq!(spent.status, 200, "{}", spent.text());
    eventually("the chat settles", || async {
        get(&alice, "/stratum/usage").await.json()["budgets"][0]["tokens"]["used"] == 400
    })
    .await;
    let got = post(&alice, "/v1/chat/completions", &chat("house-model")).await;
    assert_eq!(got.code(), "budget_exhausted", "the tokens are spent");
    let got = post(&alice, PATH, &tool_call(1, "loom.browse", "")).await;
    assert_eq!(got.status, 200, "a call costs no tokens: {}", got.text());
    gateway.shutdown().await;
}

/// A `tools/call` of `loom.browse` with `case` that gets the answer.
async fn answer_to(case: &str) -> (common::Got, Vec<Value>) {
    let dir = scratch();
    let fake = tool_server().await;
    let body = format!(
        "{}{}",
        tools_route("loom-tools", &fake, ""),
        member(ALICE, &["loom-tools"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);
    let request = if case.starts_with("list-") {
        rpc(&json!(5), "tools/list", &json!({"case": case}))
    } else {
        tool_call(5, "loom.browse", case)
    };
    let got = post(&alice, PATH, &request).await;
    let usage = usage_today(&alice)
        .await
        .as_array()
        .cloned()
        .unwrap_or_default();
    gateway.shutdown().await;
    (got, usage)
}

#[tokio::test]
async fn g51_an_accepted_or_malformed_answer_is_a_502_and_charged() {
    let (got, _) = answer_to("error-128").await;
    assert_eq!(got.status, 200, "an error of 128 fields is carried");
    for case in ["202", "error-empty", "error-text", "error-129", "neither"] {
        let (got, usage) = answer_to(case).await;
        assert_eq!(got.status, 502, "{case}: {}", got.text());
        assert_eq!(got.code(), "upstream_error", "{case}");
        assert_eq!(
            usage.len(),
            1,
            "{case}: the call ran, so it is charged: {usage:?}"
        );
        assert_eq!(usage[0]["requests"], 1, "{case}");
    }
}

#[tokio::test]
async fn g49_a_malformed_tools_list_is_cut_or_refused() {
    for case in ["list-null", "list-string"] {
        let (got, _) = answer_to(case).await;
        assert_eq!(got.status, 502, "{case}: {}", got.text());
    }
    // At most 4096 tools, and 1 MiB of them, are read.
    for (case, status) in [
        ("list-4096-tools", 200),
        ("list-4097-tools", 502),
        ("list-1048576-bytes", 200),
        ("list-1048577-bytes", 502),
    ] {
        let (got, _) = answer_to(case).await;
        assert_eq!(got.status, status, "{case}");
        if status == 200 {
            let kept = got.json()["result"]["tools"].as_array().map(Vec::len);
            assert_eq!(kept, Some(1), "{case}");
        } else {
            assert!(got.text().contains("listed more tools"), "{}", got.text());
        }
    }
    for case in ["list-noname", "list-badname"] {
        let (got, _) = answer_to(case).await;
        assert_eq!(got.status, 200, "{case}: {}", got.text());
        assert_eq!(
            got.json()["result"]["tools"],
            json!([{"name": "loom.browse"}]),
            "{case}: entries without a string name are dropped"
        );
    }
}

#[tokio::test]
async fn g48_an_id_is_echoed_as_written_and_matched_as_a_value() {
    let dir = scratch();
    let fake = tool_server().await;
    let body = format!(
        "{}{}",
        tools_route("loom-tools", &fake, ""),
        member(ALICE, &["loom-tools"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);
    // The id is written with an escape; the refusal repeats it as written.
    let text = raw_post(
        &alice,
        PATH,
        r#"{"jsonrpc":"2.0","id":"\u0041","method":"resources/list"}"#,
    )
    .await;
    assert!(text.contains(r#""id":"\u0041""#), "{text}");
    // An upstream that writes the same id plainly, or with the escape, matches.
    let text = raw_post(
        &alice,
        PATH,
        r#"{"jsonrpc":"2.0","id":"\u0041","method":"tools/call","params":{"name":"loom.browse","arguments":{"case":"escaped-id"}}}"#,
    )
    .await;
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
    let text = raw_post(
        &alice,
        PATH,
        r#"{"jsonrpc":"2.0","id":"A","method":"ping"}"#,
    )
    .await;
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
    // With its quotes, an id of 1024 bytes is the longest carried.
    for (length, status) in [(1022, "HTTP/1.1 200"), (1023, "HTTP/1.1 400")] {
        let id = "x".repeat(length);
        let ping = format!(r#"{{"jsonrpc":"2.0","id":"{id}","method":"ping"}}"#);
        let text = raw_post(&alice, PATH, &ping).await;
        assert!(text.starts_with(status), "{length}: {text}");
    }
    gateway.shutdown().await;
}

#[tokio::test]
async fn g46_an_origin_or_a_non_json_body_is_refused_before_anything_is_sent() {
    let dir = scratch();
    let fake = tool_server().await;
    let body = format!(
        "{}{}",
        tools_route("loom-tools", &fake, ""),
        member(ALICE, &["loom-tools"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);
    let got = call(
        &alice,
        "POST",
        PATH,
        &[("origin", "http://evil.example")],
        Some(&tool_call(1, "loom.browse", "")),
    )
    .await;
    assert_eq!(
        (got.status, got.code().as_str()),
        (403, "origin_not_allowed")
    );
    let request = format!(
        "POST {PATH} HTTP/1.1\r\nhost: g\r\ncontent-type: text/plain\r\ncontent-length: 2\r\n\
         connection: close\r\n\r\n{{}}"
    );
    let text = raw(&alice, request.as_bytes()).await;
    assert!(text.starts_with("HTTP/1.1 415"), "{text}");
    assert!(text.contains("unsupported_media_type"), "{text}");
    assert_eq!(fake.count(), 0);
    assert_eq!(usage_today(&alice).await, json!([]), "nothing charged");
    // Parameters on the media type are allowed.
    let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let request = format!(
        "POST {PATH} HTTP/1.1\r\nhost: g\r\ncontent-type: Application/JSON; charset=utf-8\r\n\
         content-length: {}\r\nconnection: close\r\n\r\n{ping}",
        ping.len()
    );
    let text = raw(&alice, request.as_bytes()).await;
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
    gateway.shutdown().await;
}
