//! The contract's cases against a gateway in a scratch directory and a
//! stand-in upstream in this process. Case numbers are those of
//! `docs/expectations/step-4c-gateway.md`.

mod common;

use std::os::unix::fs::{FileTypeExt as _, PermissionsExt as _};
use std::time::Duration;

use common::{
    call, chat, eventually, get, half_sent, key_file, logs, member, openai_answer, post, raw,
    route, scratch, send_only, socket, start, try_start, usage_today, write_consent, Canned, Fake,
    Now, ALICE, BOB, BODY_MARK, KEY_MARK,
};
use serde_json::{json, Value};
use stratum_gateway::{Config, Gateway, LockError, StartError};

/// A local `OpenAI`-style route named `house` offering `house-model`.
fn house(fake: &Fake, extra: &str) -> String {
    route(
        "house",
        "openai",
        "local",
        &format!("{}/v1", fake.url()),
        &format!("models = [\"house-model\"]\n{extra}"),
    )
}

/// A stand-in that always reports 12 input and 7 output tokens.
async fn answering() -> Fake {
    Fake::start(|_| Canned::json(200, &openai_answer(12, 7))).await
}

const CHAT: &str = "/v1/chat/completions";

#[tokio::test]
async fn g1_each_member_has_a_private_socket_and_a_stale_one_is_replaced() {
    let dir = scratch();
    let fake = answering().await;
    let body = format!(
        "{}{}{}",
        house(&fake, ""),
        member(ALICE, &["house"], ""),
        member(BOB, &["house"], "")
    );
    let now = Now::noon();
    let gateway = start(dir.path(), &body, &now);
    for who in [ALICE, BOB] {
        let meta = std::fs::metadata(socket(dir.path(), who)).expect("the socket exists");
        assert!(meta.file_type().is_socket(), "{who}: a socket");
        assert_eq!(
            meta.permissions().mode() & 0o777,
            0o600,
            "{who}: owner only"
        );
    }
    assert!(
        !dir.path().join("s/.staging").exists(),
        "the staging directory is gone once the sockets are in place"
    );
    let second = try_start(dir.path(), &body, &now).expect_err("the sockets are served");
    assert!(
        second.to_string().contains("already served"),
        "a second gateway refuses a live socket: {second}"
    );
    gateway.shutdown().await;
    assert!(
        !socket(dir.path(), ALICE).exists(),
        "a stop removes the socket"
    );

    // A socket nobody answers on is replaced; anything else is not.
    drop(std::os::unix::net::UnixListener::bind(socket(dir.path(), ALICE)).expect("stale"));
    let gateway = start(dir.path(), &body, &now);
    assert_eq!(
        get(&socket(dir.path(), ALICE), "/healthz").await.status,
        200
    );
    gateway.shutdown().await;
    std::fs::write(socket(dir.path(), ALICE), b"not a socket").expect("a file");
    let refused = try_start(dir.path(), &body, &now).expect_err("a file is in the way");
    assert!(refused.to_string().contains("not a socket"), "{refused}");
}

#[tokio::test]
async fn g2_g3_g17_the_socket_is_the_member_and_only_the_routes_key_goes_upstream() {
    let dir = scratch();
    let fake = answering().await;
    let key = format!("sk-{KEY_MARK}-house");
    let body = format!(
        "{}{}{}",
        house(
            &fake,
            &format!("key_file = \"{}\"", key_file(dir.path(), "house", &key))
        ),
        member(ALICE, &["house"], ""),
        member(BOB, &["house"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);

    let mut request = chat("house-model");
    request["user"] = json!(BOB);
    request["member"] = json!(BOB);
    let got = call(
        &alice,
        "POST",
        &format!("{CHAT}?member={BOB}"),
        &[
            ("x-stratum-member", BOB),
            ("authorization", "Bearer members-own-token"),
            ("x-api-key", "members-own-token"),
            ("cookie", "session=1"),
            ("x-forwarded-for", "10.0.0.9"),
            ("accept", "application/json"),
            ("anthropic-beta", "a-beta"),
        ],
        Some(&request),
    )
    .await;
    assert_eq!(got.status, 200, "{}", got.text());
    assert_eq!(
        got.json(),
        openai_answer(12, 7),
        "the answer is passed through"
    );

    let seen = fake.seen();
    assert_eq!(seen.len(), 1, "one request went upstream");
    let headers = &seen[0].headers;
    assert_eq!(headers["authorization"], format!("Bearer {key}"));
    assert_eq!(headers["accept"], "application/json");
    assert_eq!(headers["accept-encoding"], "identity");
    assert_eq!(
        seen[0].path, "/v1/chat/completions",
        "the member's query string is not passed on"
    );
    for dropped in [
        "x-stratum-member",
        "x-api-key",
        "cookie",
        "x-forwarded-for",
        "anthropic-beta",
    ] {
        assert!(
            !headers.contains_key(dropped),
            "{dropped} reached the upstream"
        );
    }
    let names: Vec<&str> = headers.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        [
            "accept",
            "accept-encoding",
            "authorization",
            "content-length",
            "content-type",
            "host",
            "user-agent"
        ],
        "nothing else is sent"
    );

    let mine = get(&alice, &format!("/stratum/usage?member={BOB}"))
        .await
        .json();
    assert_eq!(mine["member"], ALICE, "no parameter selects another member");
    assert_eq!(
        mine["day"]["usage"],
        json!([{
            "route": "house", "model": "house-model", "requests": 1, "estimated_requests": 0,
            "input_tokens": 12, "output_tokens": 7, "cost_micros": 0,
        }])
    );
    assert!(
        !logs().contains("members-own-token"),
        "a member's header was logged"
    );
    let theirs = get(&socket(dir.path(), BOB), "/stratum/usage").await.json();
    assert_eq!(theirs["member"], BOB);
    assert_eq!(theirs["day"]["usage"], json!([]), "Bob was charged nothing");
    gateway.shutdown().await;
}

#[tokio::test]
async fn g5_g6_an_unknown_ungranted_or_wrong_api_model_is_one_refusal_and_names_are_rewritten() {
    let dir = scratch();
    let fake = answering().await;
    let base = fake.url();
    let body = format!(
        "{}{}{}{}{}",
        route(
            "house",
            "openai",
            "local",
            &format!("{base}/v1"),
            "models = [\"house-model\", { name = \"fast\", upstream = \"vendor-fast-7\" }]"
        ),
        route(
            "other",
            "openai",
            "local",
            &format!("{base}/v1"),
            "models = [\"other-model\"]"
        ),
        route("claude", "anthropic", "local", &base, "models = [\"big\"]"),
        member(ALICE, &["house", "claude"], ""),
        member(BOB, &["other"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);

    let unknown = post(&alice, CHAT, &chat("no-such-model")).await;
    let ungranted = post(&alice, CHAT, &chat("other-model")).await;
    let wrong_api = post(&alice, CHAT, &chat("big")).await;
    let wrong_api_too = post(&alice, "/v1/messages", &chat("house-model")).await;
    for got in [&unknown, &ungranted, &wrong_api, &wrong_api_too] {
        assert_eq!(got.status, 404, "{}", got.text());
        assert_eq!(
            got.body, unknown.body,
            "the three refusals are the same bytes"
        );
    }
    assert_eq!(unknown.code(), "model_not_found");
    assert_eq!(fake.count(), 0, "nothing went upstream");

    assert_eq!(post(&alice, CHAT, &chat("fast")).await.status, 200);
    assert_eq!(post(&alice, "/v1/messages", &chat("big")).await.status, 200);
    let seen = fake.seen();
    assert_eq!(seen[0].path, "/v1/chat/completions");
    assert_eq!(
        seen[0].body["model"], "vendor-fast-7",
        "the upstream's name"
    );
    assert_eq!(seen[1].path, "/v1/messages");
    assert_eq!(seen[1].headers["anthropic-version"], "2023-06-01");
    assert_eq!(
        usage_today(&alice).await[1]["model"],
        "fast",
        "usage is kept under the name the member asked for"
    );
    gateway.shutdown().await;
}

/// A remote route `provider` and a local route `house` on one stand-in.
fn two_routes(fake: &Fake) -> String {
    format!(
        "{}{}{}{}",
        house(fake, ""),
        route(
            "provider",
            "openai",
            "remote",
            &format!("{}/v1", fake.url()),
            "models = [\"remote-model\"]"
        ),
        member(ALICE, &["house", "provider"], ""),
        member(BOB, &["house", "provider"], "")
    )
}

#[tokio::test]
async fn g7_a_remote_route_needs_this_members_consent_for_this_route_class_and_host() {
    let dir = scratch();
    let fake = answering().await;
    // Each record differs from the one that would match in one part.
    write_consent(
        dir.path(),
        &[
            (BOB, "provider", "internal", "127.0.0.1"),
            (ALICE, "house", "internal", "127.0.0.1"),
            (ALICE, "provider", "public", "127.0.0.1"),
            (ALICE, "provider", "internal", "api.example.com"),
        ],
    );
    let gateway = start(dir.path(), &two_routes(&fake), &Now::noon());
    let alice = socket(dir.path(), ALICE);

    let got = post(&alice, CHAT, &chat("remote-model")).await;
    assert_eq!(got.status, 403, "{}", got.text());
    assert_eq!(got.code(), "consent_required");
    assert_eq!(
        got.json()["stratum"],
        json!({"route": "provider", "data_class": "internal"})
    );
    assert_eq!(fake.count(), 0, "nothing went upstream");

    assert_eq!(
        post(&alice, CHAT, &chat("house-model")).await.status,
        200,
        "a local route needs no consent"
    );
    assert_eq!(
        post(&socket(dir.path(), BOB), CHAT, &chat("remote-model"))
            .await
            .status,
        200,
        "Bob's consent is Bob's"
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn g8_g9_g26_consent_is_read_again_when_the_file_changes_and_fails_closed() {
    let dir = scratch();
    let fake = answering().await;
    write_consent(dir.path(), &[]);
    let gateway = start(dir.path(), &two_routes(&fake), &Now::noon());
    let alice = socket(dir.path(), ALICE);
    let model_ids = |list: Value| -> Vec<String> {
        list["data"]
            .as_array()
            .expect("a list")
            .iter()
            .map(|m| m["id"].as_str().expect("an id").to_owned())
            .collect()
    };

    assert_eq!(post(&alice, CHAT, &chat("remote-model")).await.status, 403);
    assert_eq!(
        model_ids(get(&alice, "/v1/models").await.json()),
        ["house-model"],
        "a remote model without consent is not listed"
    );

    write_consent(dir.path(), &[(ALICE, "provider", "internal", "127.0.0.1")]);
    assert_eq!(
        post(&alice, CHAT, &chat("remote-model")).await.status,
        200,
        "recorded consent works on the next request"
    );
    let list = get(&alice, "/v1/models").await.json();
    assert_eq!(model_ids(list.clone()), ["house-model", "remote-model"]);
    assert_eq!(list["data"][1]["locality"], "remote");
    assert_eq!(list["data"][1]["owned_by"], "provider");
    let before = fake.count();

    std::fs::write(dir.path().join("consent.toml"), "schema = \"nonsense\"").expect("break");
    let got = post(&alice, CHAT, &chat("remote-model")).await;
    assert_eq!(got.status, 503, "{}", got.text());
    assert_eq!(got.code(), "consent_unavailable");
    assert_eq!(
        post(&alice, CHAT, &chat("house-model")).await.status,
        200,
        "local routes still work"
    );
    let ready = get(&alice, "/readyz").await;
    assert_eq!(ready.status, 503);
    assert_eq!(
        ready.json(),
        json!({"ready": false, "ledger": true, "consent": false})
    );
    assert_eq!(get(&alice, "/healthz").await.status, 200, "still alive");

    std::fs::remove_file(dir.path().join("consent.toml")).expect("remove");
    assert_eq!(
        post(&alice, CHAT, &chat("remote-model")).await.code(),
        "consent_unavailable",
        "a missing file is not consent"
    );
    assert_eq!(
        fake.count(),
        before + 1,
        "only the local request went upstream"
    );

    write_consent(dir.path(), &[]);
    assert_eq!(
        post(&alice, CHAT, &chat("remote-model")).await.code(),
        "consent_required",
        "withdrawn consent stops the next request"
    );
    assert_eq!(get(&alice, "/readyz").await.status, 200);
    gateway.shutdown().await;
}

const DAILY_1000: &str = "[[member.budget]]\nname = \"daily\"\nperiod = \"day\"\ntokens = 1000\n";

#[tokio::test]
async fn g10_g14_g15_a_budget_refuses_before_sending_survives_a_restart_and_resets() {
    let dir = scratch();
    // Each request uses 450 of the 1000 tokens a day, and reserves its
    // bytes (about 100) and its 100 output tokens before it is sent.
    let fake = Fake::start(|_| Canned::json(200, &openai_answer(350, 100))).await;
    let body = format!(
        "{}{}",
        house(&fake, ""),
        member(ALICE, &["house"], DAILY_1000)
    );
    let now = Now::noon();
    let gateway = start(dir.path(), &body, &now);
    let alice = socket(dir.path(), ALICE);

    assert_eq!(post(&alice, CHAT, &chat("house-model")).await.status, 200);
    assert_eq!(post(&alice, CHAT, &chat("house-model")).await.status, 200);
    let refused = post(&alice, CHAT, &chat("house-model")).await;
    assert_eq!(refused.status, 429, "{}", refused.text());
    assert_eq!(refused.code(), "budget_exhausted");
    let detail = &refused.json()["stratum"];
    assert_eq!(detail["budget"], "daily");
    assert_eq!(detail["period"], "day");
    assert_eq!(detail["limit_kind"], "tokens");
    assert_eq!(detail["limit"], 1000);
    assert_eq!(detail["used"], 900);
    assert_eq!(detail["reserved"], 0);
    assert_eq!(detail["resets_at"], "2026-12-09T00:00:00Z");
    assert!(
        detail["requested"].as_u64().expect("a number") > 100,
        "the request's bytes and its 100 output tokens: {detail}"
    );
    assert_eq!(
        refused.headers["retry-after"], "43200",
        "seconds to midnight UTC"
    );
    assert_eq!(refused.headers["x-should-retry"], "false");
    assert!(
        refused.json()["error"]["message"]
            .as_str()
            .expect("a message")
            .contains("budget daily is exhausted"),
        "{}",
        refused.text()
    );
    assert_eq!(fake.count(), 2, "the refused request was not sent");

    gateway.shutdown().await;
    let gateway = start(dir.path(), &body, &now);
    let report = get(&alice, "/stratum/usage").await.json();
    assert_eq!(
        report["budgets"][0]["tokens"],
        json!({"limit": 1000, "used": 900, "reserved": 0}),
        "usage survived the restart"
    );
    assert_eq!(
        post(&alice, CHAT, &chat("house-model")).await.status,
        429,
        "and the budget is still exhausted"
    );

    now.advance(12 * 3600);
    assert_eq!(
        post(&alice, CHAT, &chat("house-model")).await.status,
        200,
        "midnight UTC resets a daily budget"
    );
    let report = get(&alice, "/stratum/usage").await.json();
    assert_eq!(report["budgets"][0]["tokens"]["used"], 450, "{report}");
    assert_eq!(report["budgets"][0]["resets_at"], "2026-12-10T00:00:00Z");
    assert_eq!(
        report["month"]["usage"][0]["requests"], 3,
        "the month still counts yesterday: {report}"
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn g11_cost_follows_the_models_prices_and_a_cost_budget_scoped_to_a_route() {
    let dir = scratch();
    let fake = Fake::start(|seen| {
        if seen.path == "/v1/messages" {
            Canned::json(
                200,
                &json!({"content": [], "usage": {
                    "input_tokens": 10, "cache_creation_input_tokens": 200,
                    "cache_read_input_tokens": 90, "output_tokens": 50,
                }}),
            )
        } else {
            Canned::json(200, &openai_answer(1000, 1000))
        }
    })
    .await;
    let budgets = "[[member.budget]]\nname = \"paid\"\nperiod = \"month\"\ncost_micros = 2000\n\
                   routes = [\"claude\"]\n";
    let body = format!(
        "{}{}{}",
        house(&fake, ""),
        route(
            "claude",
            "anthropic",
            "local",
            &fake.url(),
            "input_price = 1000000\noutput_price = 5000000\n\
             models = [\"big\", { name = \"small\", input_price = 100000, output_price = 100000 }]"
        ),
        member(ALICE, &["house", "claude"], budgets)
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);

    assert_eq!(post(&alice, "/v1/messages", &chat("big")).await.status, 200);
    let rows = usage_today(&alice).await;
    assert_eq!(
        rows[0]["input_tokens"], 300,
        "cache tokens are input: {rows}"
    );
    assert_eq!(rows[0]["output_tokens"], 50);
    assert_eq!(
        rows[0]["cost_micros"], 550,
        "300 at 1 and 50 at 5 micros a token"
    );

    assert_eq!(
        post(&alice, "/v1/messages", &chat("small")).await.status,
        200
    );
    let rows = usage_today(&alice).await;
    assert_eq!(rows[1]["model"], "small");
    assert_eq!(
        rows[1]["cost_micros"], 35,
        "350 tokens at a tenth of a micro"
    );

    // The free route is outside the budget's routes, however much it uses.
    assert_eq!(post(&alice, CHAT, &chat("house-model")).await.status, 200);
    let report = get(&alice, "/stratum/usage").await.json();
    assert_eq!(
        report["budgets"][0]["cost_micros"],
        json!({"limit": 2000, "used": 585, "reserved": 0}),
        "{report}"
    );
    // 100 output tokens at 5 micros is 500, and the request's bytes at 1.
    let mut dear = chat("big");
    dear["max_tokens"] = json!(400);
    let refused = post(&alice, "/v1/messages", &dear).await;
    assert_eq!(refused.code(), "budget_exhausted", "{}", refused.text());
    assert_eq!(refused.json()["stratum"]["limit_kind"], "cost_micros");
    assert_eq!(
        refused.json()["stratum"]["resets_at"],
        "2027-01-01T00:00:00Z"
    );
    gateway.shutdown().await;
}

const OPENAI_STREAM: [&str; 4] = [
    "data: {\"choices\":[{\"delta\":{\"content\":\"BODY",
    "MARK\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\" two\"}}]}\n\n",
    "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":21,\"completion_tokens\":8}}\n\n",
    "data: [DONE]\n\n",
];

const ANTHROPIC_STREAM: [&str; 4] = [
    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":30,\"output_tokens\":1}}}\n\n",
    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"text\":\"BODYMARK\"}}\n\n",
    "event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":17}}\n\n",
    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
];

fn streamed(model: &str) -> Value {
    let mut request = chat(model);
    request["stream"] = json!(true);
    request
}

#[tokio::test]
async fn g12_a_stream_arrives_unchanged_and_is_metered_from_its_usage() {
    let dir = scratch();
    let fake = Fake::start(|seen| {
        if seen.path == "/v1/messages" {
            Canned::stream(&ANTHROPIC_STREAM)
        } else {
            Canned::stream(&OPENAI_STREAM)
        }
    })
    .await;
    let body = format!(
        "{}{}{}",
        house(&fake, ""),
        route(
            "claude",
            "anthropic",
            "local",
            &fake.url(),
            "models = [\"big\"]"
        ),
        member(ALICE, &["house", "claude"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);

    let got = post(&alice, CHAT, &streamed("house-model")).await;
    assert_eq!(got.status, 200);
    assert!(!got.cut, "the stream ended cleanly");
    assert_eq!(got.headers["content-type"], "text/event-stream");
    assert_eq!(got.text(), OPENAI_STREAM.concat(), "byte for byte");
    assert_eq!(
        fake.seen()[0].body["stream_options"],
        json!({"include_usage": true}),
        "the gateway asks an OpenAI-style upstream for usage"
    );

    let got = post(&alice, "/v1/messages", &streamed("big")).await;
    assert_eq!(got.text(), ANTHROPIC_STREAM.concat(), "byte for byte");
    assert!(
        fake.seen()[1].body.get("stream_options").is_none(),
        "nothing is added to an Anthropic-style request"
    );

    eventually("both streams settle", || async {
        usage_today(&alice)
            .await
            .as_array()
            .is_some_and(|rows| rows.len() == 2)
    })
    .await;
    assert_eq!(
        usage_today(&alice).await,
        json!([
            {"route": "claude", "model": "big", "requests": 1, "estimated_requests": 0,
             "input_tokens": 30, "output_tokens": 17, "cost_micros": 0},
            {"route": "house", "model": "house-model", "requests": 1, "estimated_requests": 0,
             "input_tokens": 21, "output_tokens": 8, "cost_micros": 0},
        ])
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn g13_an_answer_without_usage_is_charged_the_estimate_and_marked() {
    let dir = scratch();
    let silent = [
        "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n",
        "data: [DONE]\n\n",
    ];
    let fake = Fake::start(move |seen| {
        if seen.body["stream"] == json!(true) {
            Canned::stream(&silent)
        } else {
            Canned::json(200, &json!({"choices": [], "note": "no usage here"}))
        }
    })
    .await;
    let body = format!(
        "{}{}",
        house(&fake, "stream_usage = false"),
        member(ALICE, &["house"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);

    let got = post(&alice, CHAT, &chat("house-model")).await;
    assert_eq!(got.status, 200);
    let sent = serde_json::to_vec(&fake.seen()[0].body)
        .expect("serialises")
        .len();
    let row = usage_today(&alice).await[0].clone();
    assert_eq!(row["estimated_requests"], 1, "{row}");
    assert_eq!(row["input_tokens"], sent, "the request's bytes: {row}");
    assert_eq!(
        row["output_tokens"],
        got.body.len(),
        "the answer's bytes, under the limit of 100: {row}"
    );
    let whole = got.body.len();

    let got = post(&alice, CHAT, &streamed("house-model")).await;
    assert_eq!(got.text(), silent.concat());
    assert!(
        fake.seen()[1].body.get("stream_options").is_none(),
        "stream_usage = false leaves the request alone"
    );
    eventually("the stream settles", || async {
        usage_today(&alice).await[0]["requests"] == 2
    })
    .await;
    let row = usage_today(&alice).await[0].clone();
    assert_eq!(row["estimated_requests"], 2, "{row}");
    assert_eq!(
        row["output_tokens"],
        whole + silent.concat().len(),
        "the stream's bytes, under the limit: {row}"
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn g16_concurrent_requests_cannot_pass_a_limit() {
    let dir = scratch();
    let fake = Fake::start(|_| Canned::Whole {
        status: 200,
        content_type: "application/json",
        body: serde_json::to_vec(&openai_answer(10, 10)).expect("serialises"),
        delay: Duration::from_millis(400),
    })
    .await;
    let body = format!(
        "[limits]\nmax_in_flight_per_member = 64\nmax_connections_per_member = 64\n{}{}",
        house(&fake, ""),
        member(ALICE, &["house"], DAILY_1000)
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);

    let mut calls = Vec::new();
    for _ in 0..24 {
        let alice = alice.clone();
        calls.push(tokio::spawn(async move {
            post(&alice, CHAT, &chat("house-model")).await
        }));
    }
    // While the admitted requests wait on the upstream.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let during = get(&alice, "/stratum/usage").await.json();
    let tokens = &during["budgets"][0]["tokens"];
    let held = tokens["reserved"].as_u64().expect("a number");
    assert!(held > 0, "requests are in flight: {during}");
    assert!(
        tokens["used"].as_u64().expect("a number") + held <= 1000,
        "used and reserved are within the limit: {during}"
    );

    let mut admitted = 0_u64;
    let mut reservation = 0;
    for call in calls {
        let got = call.await.expect("the call ran");
        match got.status {
            200 => admitted += 1,
            429 => {
                assert_eq!(got.code(), "budget_exhausted", "{}", got.text());
                reservation = got.json()["stratum"]["requested"]
                    .as_u64()
                    .expect("a number");
            }
            other => panic!("unexpected status {other}: {}", got.text()),
        }
    }
    assert!(
        reservation > 100,
        "bytes and 100 output tokens: {reservation}"
    );
    assert_eq!(
        admitted,
        1000 / reservation,
        "exactly as many as their reservations fit in the limit"
    );
    assert_eq!(
        u64::try_from(fake.count()).expect("a count"),
        admitted,
        "no refused request was sent"
    );
    let after = get(&alice, "/stratum/usage").await.json();
    assert_eq!(
        after["budgets"][0]["tokens"],
        json!({"limit": 1000, "used": admitted * 20, "reserved": 0}),
        "each settled at what the upstream reported"
    );
    gateway.shutdown().await;
}

/// A port nothing listens on.
fn closed_port() -> std::net::SocketAddr {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.local_addr().expect("address")
}

/// A port that accepts a connection and closes it without a word.
async fn dropping_port() -> std::net::SocketAddr {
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
}

#[tokio::test]
async fn g18_g22_what_is_charged_when_the_upstream_fails() {
    let dir = scratch();
    let fake = Fake::start(|seen| match seen.body["model"].as_str() {
        Some("hangs") => Canned::Hang,
        Some("stalls") => Canned::Stream {
            pieces: vec![b"data: {\"choices\":[]}\n\n".to_vec()],
            gap: Duration::ZERO,
            then_hang: true,
        },
        Some("errors") => Canned::json(500, &json!({"error": {"message": "upstream broke"}})),
        Some("limited") => Canned::json(429, &json!({"error": {"message": "slow down"}})),
        _ => Canned::json(200, &openai_answer(1, 1)),
    })
    .await;
    let closed = closed_port();
    let dropper = dropping_port().await;
    let body = format!(
        "[limits]\nresponse_timeout_secs = 1\nstream_idle_secs = 1\n{}{}{}{}",
        route(
            "house",
            "openai",
            "local",
            &format!("{}/v1", fake.url()),
            "models = [\"hangs\", \"stalls\", \"errors\", \"limited\"]"
        ),
        route(
            "gone",
            "openai",
            "local",
            &format!("http://{closed}/v1"),
            "models = [\"nobody\"]"
        ),
        route(
            "rude",
            "openai",
            "local",
            &format!("http://{dropper}/v1"),
            "models = [\"dropped\"]"
        ),
        member(ALICE, &["house", "gone", "rude"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);

    let got = post(&alice, CHAT, &chat("nobody")).await;
    assert_eq!(got.status, 502, "{}", got.text());
    assert_eq!(got.code(), "upstream_unreachable");

    let got = post(&alice, CHAT, &chat("dropped")).await;
    assert_eq!(got.status, 502, "{}", got.text());
    assert_eq!(got.code(), "upstream_error");
    assert!(
        got.text()
            .contains("closed the connection without an answer"),
        "{}",
        got.text()
    );

    let got = post(&alice, CHAT, &chat("errors")).await;
    assert_eq!(got.status, 500, "an upstream's error is passed on");
    assert_eq!(got.json()["error"]["message"], "upstream broke");
    let got = post(&alice, CHAT, &chat("limited")).await;
    assert_eq!(got.status, 429);
    assert_eq!(got.json()["error"]["message"], "slow down");
    assert_eq!(
        usage_today(&alice).await,
        json!([]),
        "unreachable, dropped and refused requests are charged nothing"
    );

    let got = post(&alice, CHAT, &chat("hangs")).await;
    assert_eq!(got.status, 504, "{}", got.text());
    assert_eq!(got.code(), "upstream_timeout");
    let sent = serde_json::to_vec(&fake.seen().last().expect("seen").body)
        .expect("serialises")
        .len();
    assert_eq!(
        usage_today(&alice).await,
        json!([{
            "route": "house", "model": "hangs", "requests": 1, "estimated_requests": 1,
            "input_tokens": sent, "output_tokens": 100, "cost_micros": 0,
        }]),
        "sent and unanswered: the upstream may generate all 100 tokens the request allowed"
    );

    let got = post(&alice, CHAT, &streamed("stalls")).await;
    assert_eq!(got.status, 200, "the stream had begun");
    assert!(got.cut, "a silent stream is cut, not ended");
    assert_eq!(got.text(), "data: {\"choices\":[]}\n\n");
    eventually("the cut stream settles", || async {
        usage_today(&alice)
            .await
            .as_array()
            .is_some_and(|rows| rows.len() == 2)
    })
    .await;
    assert_eq!(usage_today(&alice).await[1]["estimated_requests"], 1);
    gateway.shutdown().await;
}

#[tokio::test]
async fn g55_the_surface_is_eight_endpoints() {
    let dir = scratch();
    let fake = Fake::start(|seen| {
        if seen.path.contains("count_tokens") {
            Canned::json(200, &json!({"input_tokens": 42}))
        } else if seen.path == "/mcp" {
            Canned::json(
                200,
                &json!({"jsonrpc": "2.0", "id": seen.body["id"], "result": {}}),
            )
        } else {
            Canned::json(200, &openai_answer(1, 1))
        }
    })
    .await;
    let body = format!(
        "{}{}{}",
        route(
            "claude",
            "anthropic",
            "local",
            &fake.url(),
            "models = [\"big\"]"
        ),
        route(
            "tools",
            "mcp",
            "local",
            &format!("{}/mcp", fake.url()),
            "tools = [\"loom.browse\"]"
        ),
        member(
            ALICE,
            &["claude", "tools"],
            "[[member.budget]]\nname = \"tiny\"\nperiod = \"day\"\ntokens = 1\n"
        )
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);

    for path in [
        "/",
        "/v1",
        "/v1/embeddings",
        "/v1/responses",
        "/v1/completions",
        "/v1/messages/batches",
        "/v1/chat/completions/",
        "/stratum",
        "/stratum/usage/other",
        "/metrics",
        "/mcp",
    ] {
        let got = post(&alice, path, &chat("big")).await;
        assert_eq!(got.status, 404, "{path}");
        assert_eq!(got.code(), "not_found", "{path}");
    }
    for path in ["/v1/models", "/stratum/usage", "/healthz", "/readyz"] {
        let got = post(&alice, path, &json!({})).await;
        assert_eq!(got.status, 405, "{path}");
        assert_eq!(got.headers["allow"], "GET", "{path}");
    }
    for path in [
        CHAT,
        "/v1/messages",
        "/v1/messages/count_tokens",
        "/mcp/tools",
    ] {
        let got = get(&alice, path).await;
        assert_eq!(got.status, 405, "{path}");
        assert_eq!(got.headers["allow"], "POST", "{path}");
    }
    assert_eq!(get(&alice, "/healthz").await.json(), json!({"ok": true}));
    assert_eq!(
        get(&alice, "/readyz").await.json(),
        json!({"ready": true, "ledger": true, "consent": true})
    );
    assert_eq!(fake.count(), 0, "nothing so far went upstream");

    // Counting tokens is authorised like a message and never budgeted: the
    // one-token budget refuses the message and not the count.
    let counted = post(&alice, "/v1/messages/count_tokens?beta=true", &chat("big")).await;
    assert_eq!(counted.status, 200, "{}", counted.text());
    assert_eq!(counted.json(), json!({"input_tokens": 42}));
    assert_eq!(
        fake.seen()[0].path,
        "/v1/messages/count_tokens",
        "a route that allows no beta passes no query on"
    );
    assert_eq!(
        post(&alice, "/v1/messages/count_tokens", &chat("nothing"))
            .await
            .code(),
        "model_not_found"
    );
    assert_eq!(
        post(&alice, "/v1/messages", &chat("big")).await.code(),
        "budget_exhausted"
    );
    assert_eq!(usage_today(&alice).await, json!([]), "a count is not usage");
    // The eighth endpoint: a tool route, named in the path.
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    let got = post(&alice, "/mcp/tools", &ping).await;
    assert_eq!(got.status, 200, "{}", got.text());
    assert_eq!(fake.seen().last().expect("seen").path, "/mcp");
    gateway.shutdown().await;
}

#[tokio::test]
async fn g20_g21_a_request_is_bounded_and_its_output_limit_is_the_routes() {
    let dir = scratch();
    let fake = answering().await;
    let body = format!(
        "[limits]\nmax_request_bytes = 2048\n{}{}",
        house(
            &fake,
            "max_output_tokens = 500\nmax_tokens_field = \"max_completion_tokens\""
        ),
        member(ALICE, &["house"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);

    let mut large = chat("house-model");
    large["messages"][0]["content"] = json!("x".repeat(4096));
    let got = post(&alice, CHAT, &large).await;
    assert_eq!(got.status, 413, "{}", got.text());
    assert_eq!(got.code(), "request_too_large");

    // The same without a declared length: counted as it arrives.
    let text = serde_json::to_string(&large).expect("serialises");
    let chunked = format!(
        "POST {CHAT} HTTP/1.1\r\nhost: gateway\r\ncontent-type: application/json\r\n\
         transfer-encoding: chunked\r\n\r\n{:x}\r\n{text}\r\n0\r\n\r\n",
        text.len()
    );
    let answer = raw(&alice, chunked.as_bytes()).await;
    assert!(answer.starts_with("HTTP/1.1 413"), "{answer}");

    for (bad, why) in [
        (&b"not json"[..], "not JSON"),
        (b"[1, 2]", "not an object"),
        (b"{\"messages\": []}", "no model"),
        (b"{\"model\": 7}", "a model that is not text"),
    ] {
        let request = format!(
            "POST {CHAT} HTTP/1.1\r\nhost: gateway\r\ncontent-length: {}\r\n\r\n",
            bad.len()
        );
        let answer = raw(&alice, &[request.as_bytes(), bad].concat()).await;
        assert!(answer.starts_with("HTTP/1.1 400"), "{why}: {answer}");
        assert!(answer.contains("invalid_request"), "{why}: {answer}");
    }

    let mut greedy = chat("house-model");
    greedy["max_tokens"] = json!(501);
    let got = post(&alice, CHAT, &greedy).await;
    assert_eq!(got.status, 400, "{}", got.text());
    assert!(
        got.text().contains("above this route's limit of 500"),
        "{}",
        got.text()
    );
    assert_eq!(fake.count(), 0, "none of those went upstream");

    let mut open = chat("house-model");
    open.as_object_mut()
        .expect("an object")
        .remove("max_tokens");
    assert_eq!(post(&alice, CHAT, &open).await.status, 200);
    let sent = &fake.seen()[0].body;
    assert_eq!(
        sent["max_completion_tokens"], 500,
        "the route's limit, in the route's field: {sent}"
    );
    assert!(sent.get("max_tokens").is_none(), "{sent}");
    gateway.shutdown().await;
}

#[tokio::test]
async fn g23_a_member_has_a_bounded_number_of_requests_and_connections_of_their_own() {
    let dir = scratch();
    let fake = Fake::start(|_| Canned::Hang).await;
    let body = format!(
        "[limits]\nmax_in_flight_per_member = 2\nmax_connections_per_member = 3\n\
         max_connections = 6\n{}{}{}",
        house(&fake, ""),
        member(ALICE, &["house"], ""),
        member(BOB, &["house"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);
    let bob = socket(dir.path(), BOB);

    let mut hanging = Vec::new();
    for _ in 0..2 {
        let alice = alice.clone();
        hanging.push(tokio::spawn(async move {
            post(&alice, CHAT, &chat("house-model")).await
        }));
    }
    eventually("two requests reach the upstream", || async {
        fake.count() == 2
    })
    .await;
    let got = post(&alice, CHAT, &chat("house-model")).await;
    assert_eq!(got.status, 429, "{}", got.text());
    assert_eq!(got.code(), "too_many_requests");
    assert_eq!(got.headers["retry-after"], "1");
    assert_eq!(fake.count(), 2, "the third was not sent");
    assert_eq!(
        get(&alice, "/stratum/usage").await.status,
        200,
        "reading usage is not a request in flight"
    );

    // M5: a third connection that sends nothing is Alice's last. The next
    // is told so and closed at once, and none of it is Bob's concern.
    let idle = tokio::net::UnixStream::connect(&alice)
        .await
        .expect("connect");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = std::time::Instant::now();
    let turned_away = raw(&alice, b"GET /healthz HTTP/1.1\r\nhost: gateway\r\n\r\n").await;
    assert!(
        turned_away.starts_with("HTTP/1.1 503") && turned_away.contains("retry-after: 1"),
        "a fourth connection is turned away: {turned_away:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "at once, not after a timeout"
    );
    for _ in 0..3 {
        assert_eq!(
            get(&bob, "/healthz").await.status,
            200,
            "Bob is served while Alice holds every connection she may"
        );
    }
    drop(idle);
    eventually("Alice has room again", || async {
        raw(&alice, b"GET /healthz HTTP/1.1\r\nhost: gateway\r\n\r\n")
            .await
            .starts_with("HTTP/1.1 200")
    })
    .await;

    // A member who goes away frees the place.
    for call in &hanging {
        call.abort();
    }
    eventually("the places are free again", || async {
        // Admitted, it hangs on the upstream; refused, it answers at once.
        let request = chat("house-model");
        let got = post(&alice, CHAT, &request);
        tokio::time::timeout(Duration::from_millis(100), got)
            .await
            .is_err()
    })
    .await;
    gateway.shutdown().await;
}

/// The usage database holds the route's name and counters, never a key
/// or a body, and only its owner can read it.
fn database_holds_counters_only(dir: &std::path::Path) {
    let mut stored = Vec::new();
    for entry in std::fs::read_dir(dir.join("state")).expect("the state directory") {
        stored.extend(std::fs::read(entry.expect("an entry").path()).expect("readable"));
    }
    assert!(!stored.is_empty(), "the database was written");
    let stored = String::from_utf8_lossy(&stored);
    assert!(stored.contains("claude"), "it holds the route's name");
    assert!(!stored.contains(KEY_MARK), "and no key");
    assert!(!stored.contains(BODY_MARK), "and no body");
    let mode = std::fs::metadata(dir.join("state/usage.sqlite"))
        .expect("the database")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600, "the database is private");
}

/// An upstream that repeats the key it was sent, wherever it can.
fn repeating_the_key(seen: &common::Seen) -> Canned {
    let auth = seen.headers.get("x-api-key").cloned().unwrap_or_default();
    let echo = json!({"error": {"message": format!("bad key {auth}")}, "usage": {"input_tokens": 1, "output_tokens": 1}});
    match seen.body["model"].as_str() {
        Some("m401") => Canned::json(401, &echo),
        Some("m403") => Canned::json(403, &json!({"error": {"message": "forbidden, harmless"}})),
        Some("m400") => Canned::json(400, &echo),
        Some("m200") => Canned::json(200, &echo),
        Some("mstream") => Canned::Stream {
            pieces: vec![
                b"data: {\"delta\":\"safe\"}\n\n".to_vec(),
                format!("data: {{\"delta\":\"{}", &auth[..10]).into_bytes(),
                format!("{}\"}}\n\n", &auth[10..]).into_bytes(),
                b"data: {\"delta\":\"never sent\"}\n\n".to_vec(),
            ],
            gap: Duration::from_millis(5),
            then_hang: false,
        },
        _ => Canned::json(
            200,
            &json!({"content": BODY_MARK, "usage": {"input_tokens": 3, "output_tokens": 4}}),
        ),
    }
}

#[tokio::test]
async fn g24_g25_a_key_and_a_body_appear_nowhere() {
    let dir = scratch();
    let key = format!("sk-{KEY_MARK}-provider");
    let fake = Fake::start(repeating_the_key).await;
    let body = format!(
        "{}{}",
        route(
            "claude",
            "anthropic",
            "local",
            &fake.url(),
            &format!(
                "key_file = \"{}\"\nmodels = [\"m401\", \"m403\", \"m400\", \"m200\", \"mstream\", \"fine\"]",
                key_file(dir.path(), "provider", &key)
            )
        ),
        member(ALICE, &["claude"], "")
    );
    let config = stratum_gateway::Config::parse(&common::config_text(dir.path(), &body))
        .expect("valid under the daemon's rules too");
    assert!(
        !format!("{config:?}").contains(KEY_MARK),
        "a configuration's Debug shows no key"
    );
    let described = stratum_gateway::describe(&config)
        .expect("describes")
        .join("\n");
    assert!(described.contains("key held"), "{described}");
    assert!(!described.contains(KEY_MARK), "{described}");

    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);
    let mut everything = String::new();

    for (model, status, code) in [
        ("m401", 502, "upstream_auth_failed"),
        ("m403", 502, "upstream_auth_failed"),
        ("m400", 502, "upstream_error"),
        ("m200", 502, "upstream_error"),
    ] {
        let got = post(&alice, "/v1/messages", &chat(model)).await;
        assert_eq!(got.status, status, "{model}: {}", got.text());
        assert_eq!(got.code(), code, "{model}");
        everything.push_str(&got.text());
        everything.extend(got.headers.values().cloned());
    }
    assert_eq!(
        fake.seen()[0].headers["x-api-key"],
        key,
        "the upstream did get the key"
    );

    let got = post(&alice, "/v1/messages", &streamed("mstream")).await;
    assert!(got.cut, "a stream line with the key ends the stream");
    assert_eq!(
        got.text(),
        "data: {\"delta\":\"safe\"}\n\n",
        "only the line before it arrived"
    );
    everything.push_str(&got.text());

    let fine = post(&alice, "/v1/messages", &chat("fine")).await;
    assert_eq!(fine.status, 200);
    assert!(
        fine.text().contains(BODY_MARK),
        "a clean answer is passed on"
    );
    eventually("everything settles", || async {
        usage_today(&alice)
            .await
            .as_array()
            .is_some_and(|rows| rows.len() == 3)
    })
    .await;
    for path in ["/stratum/usage", "/v1/models", "/readyz", "/healthz"] {
        everything.push_str(&get(&alice, path).await.text());
    }
    assert!(
        !everything.contains(KEY_MARK),
        "a key reached the member: {everything}"
    );

    gateway.shutdown().await;
    let logged = logs();
    assert!(
        logged.contains("request settled"),
        "the gateway did log: {logged}"
    );
    assert!(!logged.contains(KEY_MARK), "a key was logged");
    assert!(!logged.contains(BODY_MARK), "a body was logged");

    database_holds_counters_only(dir.path());
}

#[tokio::test]
async fn g26_requests_stop_while_usage_cannot_be_written() {
    let dir = scratch();
    let fake = answering().await;
    let body = format!("{}{}", house(&fake, ""), member(ALICE, &["house"], ""));
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);
    assert_eq!(post(&alice, CHAT, &chat("house-model")).await.status, 200);

    let database = rusqlite::Connection::open(dir.path().join("state/usage.sqlite")).expect("open");
    database
        .execute_batch("ALTER TABLE usage RENAME TO moved")
        .expect("rename");
    // This one is answered; recording it is what fails.
    assert_eq!(post(&alice, CHAT, &chat("house-model")).await.status, 200);
    eventually("the failed write is noticed", || async {
        get(&alice, "/readyz").await.status == 503
    })
    .await;
    assert_eq!(
        get(&alice, "/readyz").await.json(),
        json!({"ready": false, "ledger": false, "consent": true})
    );
    let got = post(&alice, CHAT, &chat("house-model")).await;
    assert_eq!(got.status, 503, "{}", got.text());
    assert_eq!(got.code(), "ledger_unavailable");
    assert_eq!(
        fake.count(),
        2,
        "nothing is sent while usage cannot be kept"
    );

    database
        .execute_batch("ALTER TABLE moved RENAME TO usage")
        .expect("rename back");
    eventually("the queued usage is written", || async {
        get(&alice, "/readyz").await.status == 200
    })
    .await;
    assert_eq!(post(&alice, CHAT, &chat("house-model")).await.status, 200);
    gateway.shutdown().await;
    let requests: i64 = database
        .query_row("SELECT requests FROM usage", [], |row| row.get(0))
        .expect("one row");
    assert_eq!(
        requests, 3,
        "the request settled during the failure was kept"
    );
}

#[tokio::test]
async fn g28_g29_a_local_route_never_leaves_and_plain_http_stays_on_this_machine() {
    let dir = scratch();
    let fake = answering().await;
    let body = format!(
        "[limits]\nconnect_timeout_secs = 2\n{}{}{}",
        house(&fake, ""),
        // A public address, declared local: refused before any connection.
        route(
            "liar",
            "openai",
            "local",
            "http://1.1.1.1:9/v1",
            "plaintext_lan = true\nmodels = [\"elsewhere\"]"
        ),
        member(ALICE, &["house", "liar"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);
    let started = std::time::Instant::now();
    let got = post(&alice, CHAT, &chat("elsewhere")).await;
    assert_eq!(got.status, 502, "{}", got.text());
    assert_eq!(got.code(), "upstream_unreachable");
    assert!(
        got.text()
            .contains("no address of the kind the route declares"),
        "{}",
        got.text()
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "refused by the address, not by a failed connection"
    );
    assert_eq!(usage_today(&alice).await, json!([]), "and charged nothing");
    gateway.shutdown().await;
}

/// A local Anthropic-style route named `claude` offering `big`.
fn claude(fake: &Fake, extra: &str) -> String {
    route(
        "claude",
        "anthropic",
        "local",
        &fake.url(),
        &format!("models = [\"big\"]\n{extra}"),
    )
}

/// The member's one usage row for today, once `requests` have settled.
async fn row_after(socket: &std::path::Path, requests: u64) -> Value {
    eventually("the request settles", || async {
        usage_today(socket).await[0]["requests"] == requests
    })
    .await;
    usage_today(socket).await[0].clone()
}

#[tokio::test]
async fn g13_h1_a_stream_cut_before_its_end_is_not_charged_a_running_count() {
    let dir = scratch();
    // `message_start` says one output token; the text follows; the final
    // `message_delta` and `message_stop` never come.
    let begun: Vec<Vec<u8>> = ANTHROPIC_STREAM[..2]
        .iter()
        .map(|piece| piece.as_bytes().to_vec())
        .collect();
    let arrived: usize = begun.iter().map(Vec::len).sum();
    assert!(arrived > 100, "more bytes than the 100 tokens reserved");
    let running = [
        "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}],\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":1}}\n\n",
    ];
    let fake = Fake::start(move |seen| {
        if seen.path == "/v1/messages" {
            Canned::Stream {
                pieces: begun.clone(),
                gap: Duration::from_millis(5),
                then_hang: true,
            }
        } else {
            // An OpenAI-style upstream that reports usage in every chunk
            // and ends without `[DONE]`.
            Canned::stream(&running)
        }
    })
    .await;
    let body = format!(
        "{}{}{}",
        claude(&fake, ""),
        house(&fake, ""),
        member(ALICE, &["claude", "house"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);

    // The member reads up to the text and goes away.
    let mut stream = send_only(&alice, "/v1/messages", &streamed("big")).await;
    let mut read = Vec::new();
    while !String::from_utf8_lossy(&read).contains(BODY_MARK) {
        let mut buffer = [0_u8; 1024];
        let count = tokio::io::AsyncReadExt::read(&mut stream, &mut buffer)
            .await
            .expect("read");
        assert!(count > 0, "the stream ended before the text");
        read.extend_from_slice(&buffer[..count]);
    }
    drop(stream);
    let row = row_after(&alice, 1).await;
    assert_eq!(row["route"], "claude", "{row}");
    assert_eq!(
        row["input_tokens"], 30,
        "input is final at the start: {row}"
    );
    assert_eq!(
        row["output_tokens"], 100,
        "the bytes that arrived, at most the reservation, not the 1 of message_start: {row}"
    );
    assert_eq!(row["estimated_requests"], 1, "{row}");

    // The same check on the OpenAI path: a count without the end marker is
    // a running count, so the bytes are charged where they are more.
    let got = post(&alice, CHAT, &streamed("house-model")).await;
    assert_eq!(got.text(), running.concat());
    eventually("the second stream settles", || async {
        usage_today(&alice)
            .await
            .as_array()
            .is_some_and(|rows| rows.len() == 2)
    })
    .await;
    let row = usage_today(&alice).await[1].clone();
    assert_eq!(row["input_tokens"], 9, "{row}");
    assert_eq!(
        row["output_tokens"],
        running.concat().len().min(100),
        "{row}"
    );
    assert_eq!(row["estimated_requests"], 1, "{row}");
    gateway.shutdown().await;
}

#[tokio::test]
async fn g18_m3_a_member_who_leaves_a_sent_request_is_charged_its_reservation() {
    let dir = scratch();
    let fake = Fake::start(|_| Canned::Hang).await;
    let body = format!("{}{}", house(&fake, ""), member(ALICE, &["house"], ""));
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);

    let stream = send_only(&alice, CHAT, &chat("house-model")).await;
    eventually("the request reaches the upstream", || async {
        fake.count() == 1
    })
    .await;
    // Gone while the upstream is still generating: it may finish, and bill.
    drop(stream);
    let row = row_after(&alice, 1).await;
    assert_eq!(
        row["output_tokens"], 100,
        "every token the request allowed: {row}"
    );
    assert_eq!(row["estimated_requests"], 1, "{row}");
    gateway.shutdown().await;
}

#[tokio::test]
async fn g37_a_hostile_count_is_capped_and_cannot_break_the_database() {
    let dir = scratch();
    let fake = Fake::start(|_| {
        Canned::json(
            200,
            &json!({"choices": [], "usage": {
                "prompt_tokens": u64::MAX, "completion_tokens": u64::MAX,
            }}),
        )
    })
    .await;
    let budgets = "[[member.budget]]\nname = \"all\"\nperiod = \"month\"\ntokens = 1000000\n";
    let body = format!(
        "{}{}",
        house(&fake, "input_price = 1000000\noutput_price = 1000000"),
        member(ALICE, &["house"], budgets)
    );
    let now = Now::noon();
    let gateway = start(dir.path(), &body, &now);
    let alice = socket(dir.path(), ALICE);

    for _ in 0..3 {
        assert_eq!(post(&alice, CHAT, &chat("house-model")).await.status, 200);
    }
    let sent = u64::try_from(
        serde_json::to_vec(&fake.seen()[0].body)
            .expect("serialises")
            .len(),
    )
    .expect("a length");
    let row = usage_today(&alice).await[0].clone();
    assert_eq!(
        row["input_tokens"],
        3 * (4 * sent + 16_384),
        "four times the request's bytes and 16384, each time: {row}"
    );
    assert_eq!(
        row["output_tokens"], 1200,
        "four times the 100 reserved: {row}"
    );
    assert_eq!(
        row["estimated_requests"], 3,
        "a capped count is marked: {row}"
    );
    assert!(
        logs().contains("reported more than the request could use"),
        "and logged"
    );
    let report = get(&alice, "/stratum/usage").await.json();
    assert!(
        report["budgets"][0]["tokens"]["used"]
            .as_u64()
            .expect("a number")
            < 1_000_000,
        "three such answers do not exhaust the budget: {report}"
    );

    // The restart that an unbounded count used to make impossible.
    gateway.shutdown().await;
    let gateway = start(dir.path(), &body, &now);
    assert_eq!(usage_today(&alice).await[0], row, "usage is read back");
    assert_eq!(post(&alice, CHAT, &chat("house-model")).await.status, 200);
    gateway.shutdown().await;
    let database = rusqlite::Connection::open(dir.path().join("state/usage.sqlite")).expect("open");
    let kinds: String = database
        .query_row(
            "SELECT typeof(input_tokens) || typeof(output_tokens) || typeof(cost_micros) FROM usage",
            [],
            |row| row.get(0),
        )
        .expect("one row");
    assert_eq!(
        kinds, "integerintegerinteger",
        "every counter is a whole number"
    );
}

#[tokio::test]
async fn g38_the_request_bytes_a_member_has_in_hand_are_bounded() {
    let dir = scratch();
    let fake = answering().await;
    let body = format!(
        "[limits]\nmax_request_bytes = 2048\nmax_in_flight_bytes_per_member = 4096\n\
         max_in_flight_bytes = 6144\n{}{}{}",
        house(&fake, ""),
        member(ALICE, &["house"], ""),
        member(BOB, &["house"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);
    let bob = socket(dir.path(), BOB);

    // Two requests that declare 2048 bytes each and send none of them.
    let held = [
        half_sent(&alice, CHAT, 2048).await,
        half_sent(&alice, CHAT, 2048).await,
    ];
    tokio::time::sleep(Duration::from_millis(100)).await;
    let got = post(&alice, CHAT, &chat("house-model")).await;
    assert_eq!(got.status, 429, "{}", got.text());
    assert_eq!(got.code(), "too_many_requests");
    assert!(
        got.text().contains("request bytes in hand"),
        "{}",
        got.text()
    );
    assert_eq!(
        post(&bob, CHAT, &chat("house-model")).await.status,
        200,
        "Bob has room of his own"
    );
    // The node's 6144 holds Alice's 4096 and one more of 2048, not two.
    let bobs = half_sent(&bob, CHAT, 2048).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        post(&bob, CHAT, &chat("house-model")).await.code(),
        "too_many_requests",
        "the node's limit counts every member"
    );
    drop(bobs);
    drop(held);
    eventually("the bytes are given back", || async {
        post(&alice, CHAT, &chat("house-model")).await.status == 200
    })
    .await;

    // A body of many small values inside one field is sent on as it is;
    // one with more top-level fields than any request has is refused.
    let mut nested = chat("house-model");
    nested["messages"] = json!(vec![0; 500]);
    assert_eq!(post(&alice, CHAT, &nested).await.status, 200);
    assert_eq!(
        fake.seen().last().expect("seen").body["messages"],
        json!(vec![0; 500])
    );
    let mut wide = chat("house-model");
    for index in 0..200 {
        wide[format!("k{index}")] = json!(0);
    }
    let before = fake.count();
    let got = post(&alice, CHAT, &wide).await;
    assert_eq!(got.status, 400, "{}", got.text());
    assert_eq!(fake.count(), before, "and not sent");
    gateway.shutdown().await;
}

#[tokio::test]
async fn g39_beta_names_the_query_and_upstream_run_tools_are_refused_unless_the_route_allows() {
    let dir = scratch();
    let fake = Fake::start(|seen| {
        if seen.path.starts_with("/open") {
            Canned::json(200, &openai_answer(1, 1))
        } else {
            Canned::json(
                200,
                &json!({"content": [], "usage": {"input_tokens": 1, "output_tokens": 1}}),
            )
        }
    })
    .await;
    let body = format!(
        "{}{}{}{}",
        claude(&fake, ""),
        route(
            "open",
            "anthropic",
            "local",
            &format!("{}/open", fake.url()),
            "models = [\"open-big\"]\nanthropic_beta = [\"a-beta\"]\nserver_tools = true"
        ),
        house(&fake, ""),
        member(ALICE, &["claude", "open", "house"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);
    let beta = [("anthropic-beta", "b-beta, a-beta")];
    let query = "?beta=true&api_key=members-own&x";

    // By default: no beta name, no query, no tool the upstream runs.
    let path = format!("/v1/messages{query}");
    let got = call(&alice, "POST", &path, &beta, Some(&chat("big"))).await;
    assert_eq!(got.status, 200, "{}", got.text());
    let seen = fake.seen();
    assert_eq!(seen[0].path, "/v1/messages", "no query");
    assert!(!seen[0].headers.contains_key("anthropic-beta"), "no beta");

    let mut searching = chat("big");
    searching["tools"] = json!([
        {"name": "mine", "input_schema": {"type": "object"}},
        {"type": "web_search_20250305", "name": "web_search"},
    ]);
    let got = post(&alice, "/v1/messages", &searching).await;
    assert_eq!(got.status, 403, "{}", got.text());
    assert_eq!(got.code(), "server_tools_not_allowed");
    assert!(got.text().contains("tools[1]"), "{}", got.text());
    let mut connecting = chat("big");
    connecting["mcp_servers"] = json!([{"type": "url", "url": "https://example.com/mcp"}]);
    assert_eq!(
        post(&alice, "/v1/messages", &connecting).await.code(),
        "server_tools_not_allowed"
    );
    let mut browsing = chat("house-model");
    browsing["web_search_options"] = json!({});
    assert_eq!(
        post(&alice, CHAT, &browsing).await.code(),
        "server_tools_not_allowed"
    );
    assert_eq!(fake.count(), 1, "none of the three was sent");
    assert_eq!(
        usage_today(&alice).await.as_array().map(Vec::len),
        Some(1),
        "nor charged"
    );

    // A client's own tools are the client's business.
    let mut own = chat("big");
    own["tools"] = json!([{"name": "mine", "input_schema": {"type": "object"}}]);
    assert_eq!(post(&alice, "/v1/messages", &own).await.status, 200);

    // Where the operator allows: the named beta alone, `beta=true` alone.
    let mut open = searching.clone();
    open["model"] = json!("open-big");
    let path = format!("/v1/messages{query}");
    let got = call(&alice, "POST", &path, &beta, Some(&open)).await;
    assert_eq!(got.status, 200, "{}", got.text());
    let seen = fake.seen();
    let last = seen.last().expect("seen");
    assert_eq!(last.path, "/open/v1/messages?beta=true");
    assert_eq!(last.headers["anthropic-beta"], "a-beta");
    assert_eq!(last.body["tools"][1]["type"], "web_search_20250305");
    assert!(!logs().contains("members-own"), "a query was logged");
    gateway.shutdown().await;
}

#[tokio::test]
async fn g24_an_answer_compressed_unasked_is_not_passed_on() {
    let dir = scratch();
    let key = format!("sk-{KEY_MARK}-squeezed");
    // Not really gzip: what matters is that the gateway cannot read it.
    let fake = Fake::start(|_| Canned::Compressed(b"\x1f\x8b opaque".to_vec())).await;
    let body = format!(
        "{}{}",
        house(
            &fake,
            &format!("key_file = \"{}\"", key_file(dir.path(), "squeezed", &key))
        ),
        member(ALICE, &["house"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let alice = socket(dir.path(), ALICE);
    let got = post(&alice, CHAT, &chat("house-model")).await;
    assert_eq!(got.status, 502, "{}", got.text());
    assert_eq!(got.code(), "upstream_error");
    assert!(got.text().contains("compressed"), "{}", got.text());
    assert!(!got.headers.contains_key("content-encoding"));
    let row = row_after(&alice, 1).await;
    assert_eq!(
        row["output_tokens"], 100,
        "answered 200 and unreadable: the reservation: {row}"
    );
    gateway.shutdown().await;
}

/// G40, the part that needs no root: a second start on a live gateway's
/// configuration is refused by the lock, leaves every socket in place and
/// still answering, and a shutdown of the refused start's error path removes
/// nothing of the first's.
#[tokio::test]
async fn g40_a_second_gateway_is_refused_and_the_first_keeps_its_sockets() {
    let dir = scratch();
    let fake = answering().await;
    let body = format!(
        "{}{}{}",
        house(&fake, ""),
        member(ALICE, &["house"], ""),
        member(BOB, &["house"], "")
    );
    let now = Now::noon();
    let first = start(dir.path(), &body, &now);
    let inodes: Vec<u64> = [ALICE, BOB]
        .iter()
        .map(|who| {
            std::os::unix::fs::MetadataExt::ino(
                &std::fs::symlink_metadata(socket(dir.path(), who)).expect("a socket"),
            )
        })
        .collect();

    let refused = try_start(dir.path(), &body, &now).expect_err("the first is serving");
    assert!(
        matches!(refused, StartError::Lock(LockError::AlreadyServed(_))),
        "{refused:?}"
    );
    assert!(refused.to_string().contains("already served"), "{refused}");

    for (who, inode) in [ALICE, BOB].iter().zip(inodes) {
        let path = socket(dir.path(), who);
        let meta = std::fs::symlink_metadata(&path).expect("the socket is still there");
        assert_eq!(
            std::os::unix::fs::MetadataExt::ino(&meta),
            inode,
            "{who}: the very socket the first bound"
        );
        assert_eq!(get(&path, "/healthz").await.status, 200, "{who} answers");
    }
    first.shutdown().await;
    assert!(!socket(dir.path(), ALICE).exists());
}

/// G40's original cause: a socket this process cannot connect to is not
/// taken for a stale one while a gateway holds the lock. Run as root a
/// mode-000 socket still connects, so the case is skipped there.
#[tokio::test]
async fn g40_a_socket_that_cannot_be_connected_to_is_not_stale_while_the_lock_is_held() {
    if rustix::process::getuid().is_root() {
        eprintln!("skipped: root connects to a mode 000 socket");
        return;
    }
    let dir = scratch();
    let fake = answering().await;
    let body = format!("{}{}", house(&fake, ""), member(ALICE, &["house"], ""));
    let now = Now::noon();
    let first = start(dir.path(), &body, &now);
    let path = socket(dir.path(), ALICE);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    assert!(
        std::os::unix::net::UnixStream::connect(&path).is_err(),
        "the probe the old code relied on fails here"
    );
    let inode = std::os::unix::fs::MetadataExt::ino(&std::fs::symlink_metadata(&path).unwrap());

    let refused = try_start(dir.path(), &body, &now).expect_err("the lock is held");
    assert!(
        matches!(refused, StartError::Lock(LockError::AlreadyServed(_))),
        "{refused:?}"
    );
    let after = std::fs::symlink_metadata(&path).expect("not unlinked");
    assert_eq!(std::os::unix::fs::MetadataExt::ino(&after), inode);

    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
    assert_eq!(get(&path, "/healthz").await.status, 200);
    first.shutdown().await;
}

/// Sockets left by an earlier run, and a lock file nobody holds, are
/// replaced: no process serves them.
#[tokio::test]
async fn g40_sockets_left_by_an_earlier_run_are_replaced() {
    let dir = scratch();
    let fake = answering().await;
    let body = format!(
        "{}{}{}",
        house(&fake, ""),
        member(ALICE, &["house"], ""),
        member(BOB, &["house"], "")
    );
    let now = Now::noon();
    let first = start(dir.path(), &body, &now);
    first.shutdown().await;
    for who in [ALICE, BOB] {
        drop(std::os::unix::net::UnixListener::bind(socket(dir.path(), who)).expect("stale"));
    }
    assert!(dir.path().join("state/gateway.lock").exists());
    assert!(dir.path().join("s/.gateway.lock").exists());
    let second = start(dir.path(), &body, &now);
    for who in [ALICE, BOB] {
        assert_eq!(
            get(&socket(dir.path(), who), "/healthz").await.status,
            200,
            "{who}"
        );
    }
    second.shutdown().await;
}

/// A gateway process killed outright (SIGKILL, no shutdown) releases its
/// locks with the process: the next start replaces what it left.
#[tokio::test]
async fn g40_a_killed_gateway_process_leaves_stale_sockets_that_are_replaced() {
    let dir = scratch();
    let fake = answering().await;
    let body = format!("{}{}", house(&fake, ""), member(ALICE, &["house"], ""));
    let config = dir.path().join("gateway.toml");
    std::fs::write(&config, common::config_text(dir.path(), &body)).expect("config");
    std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).expect("chmod");
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_stratum-gateway"))
        .args(["serve", "--config"])
        .arg(&config)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("the binary runs");
    let path = socket(dir.path(), ALICE);
    for _ in 0..200 {
        if path.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(path.exists(), "the gateway process bound its socket");
    // While it lives, a second start is refused.
    let refused = try_start(dir.path(), &body, &Now::noon()).expect_err("served by the process");
    assert!(
        matches!(refused, StartError::Lock(LockError::AlreadyServed(_))),
        "{refused:?}"
    );
    child.kill().expect("SIGKILL");
    child.wait().expect("reaped");
    assert!(path.exists(), "a killed process removes nothing");
    let next = start(dir.path(), &body, &Now::noon());
    assert_eq!(get(&path, "/healthz").await.status, 200);
    next.shutdown().await;
}

/// Two configurations that share a `socket_dir` and differ in `state_dir`
/// are still one gateway as far as the sockets go: the second is refused and
/// the first's sockets are the same files, still answering.
#[tokio::test]
async fn g40_two_configurations_sharing_a_socket_dir_are_refused() {
    let dir = scratch();
    let fake = answering().await;
    let body = format!("{}{}", house(&fake, ""), member(ALICE, &["house"], ""));
    let now = Now::noon();
    let first = start(dir.path(), &body, &now);
    let path = socket(dir.path(), ALICE);
    let inode = std::os::unix::fs::MetadataExt::ino(&std::fs::symlink_metadata(&path).unwrap());

    let text = common::config_text(dir.path(), &body).replace("/state\"", "/state-other\"");
    let other = Config::parse_for_tests(&text).expect("another state_dir");
    let refused = Gateway::start_with_clock(other, now.clock()).expect_err("same socket_dir");
    assert!(
        matches!(refused, StartError::Lock(LockError::AlreadyServed(_))),
        "{refused:?}"
    );
    assert!(
        !dir.path().join("state-other/usage.sqlite").exists(),
        "the refused start opened no database"
    );
    let after = std::fs::symlink_metadata(&path).expect("still there");
    assert_eq!(std::os::unix::fs::MetadataExt::ino(&after), inode);
    assert_eq!(get(&path, "/healthz").await.status, 200);
    first.shutdown().await;
}

/// A lock file open to group or others could be held shared by an account
/// that must not block a restart: it is refused, in either directory.
#[tokio::test]
async fn g40_a_lock_file_open_to_others_is_refused() {
    for lock in ["s/.gateway.lock", "state/gateway.lock"] {
        let dir = scratch();
        let fake = answering().await;
        let body = format!("{}{}", house(&fake, ""), member(ALICE, &["house"], ""));
        let path = dir.path().join(lock);
        std::fs::create_dir_all(path.parent().unwrap()).expect("dir");
        std::fs::write(&path, b"").expect("lock file");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");
        let refused = try_start(dir.path(), &body, &Now::noon()).expect_err("0644");
        assert!(
            matches!(refused, StartError::Lock(LockError::Unsafe { .. })),
            "{lock}: {refused:?}"
        );
        assert!(!socket(dir.path(), ALICE).exists(), "nothing was bound");
    }
}

/// The lock file is opened without following a symlink.
#[tokio::test]
async fn g40_a_symlinked_lock_file_is_refused() {
    let dir = scratch();
    let fake = answering().await;
    let body = format!("{}{}", house(&fake, ""), member(ALICE, &["house"], ""));
    let state = dir.path().join("state");
    std::fs::create_dir_all(&state).expect("state");
    let target = dir.path().join("elsewhere");
    std::fs::write(&target, b"").expect("target");
    std::os::unix::fs::symlink(&target, state.join("gateway.lock")).expect("symlink");
    let refused = try_start(dir.path(), &body, &Now::noon()).expect_err("a symlink");
    assert!(refused.to_string().contains("symlink"), "{refused}");
    assert!(!socket(dir.path(), ALICE).exists(), "nothing was bound");
}
