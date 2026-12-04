//! E1.7 and E1.8: the bootstrap claim.

use std::sync::Barrier;

use base64::Engine as _;
use serde_json::{json, Value};
use stratum_node_core::UnixTime;
use stratum_store::Store;

use crate::common::{
    admin, apply, audit_len, bind, challenge, claim_request, initial_changes, other, read_token,
    sign, Req, Server,
};

fn assert_unbound(server: &Server, what: &str) {
    assert_eq!(
        server.get("/readyz").json()["status"],
        "unconfigured",
        "{what}: nothing bound"
    );
    assert!(
        server.state.join("bootstrap-token").exists(),
        "{what}: token file kept"
    );
    let store = Store::open(server.state.join("stratum.db")).expect("store");
    assert!(
        store.administrator().expect("read").is_none(),
        "{what}: no administrator"
    );
    assert_eq!(
        store.head_revision().expect("head").get(),
        0,
        "{what}: no revision"
    );
}

fn issue(server: &Server, volume: &crate::common::Volume) -> Value {
    let issued = challenge(server, &admin().public(), 0, &initial_changes(volume));
    assert_eq!(issued.status, 200, "challenge: {}", issued.text());
    let body = issued.json();
    assert_eq!(body["method"], "POST", "method");
    assert_eq!(body["url"], server.url("/api/v1/bootstrap/claim"), "url");
    body
}

/// E1.7: the happy path binds exactly the claimant and commits revision 1.
#[test]
fn e1_7_valid_claim_binds_the_administrator() {
    let (volume, server) = Server::fresh();
    let claimed = bind(&server, &volume);
    assert_eq!(
        claimed["administrator"],
        admin().public().to_string(),
        "administrator"
    );
    assert_eq!(claimed["node_did"], server.node_did.to_string(), "node");
    assert_eq!(claimed["revision"], 1, "revision");
    assert_eq!(
        claimed["public_config_hash"].as_str().map(str::len),
        Some(64),
        "hash"
    );
    assert!(
        !server.state.join("bootstrap-token").exists(),
        "token file removed"
    );
    assert_eq!(server.get("/readyz").json()["status"], "ready", "ready");
}

/// E1.7: a wrong or missing token binds nothing.
#[test]
fn e1_7_wrong_or_missing_token_binds_nothing() {
    let (volume, server) = Server::fresh();
    let issued = issue(&server, &volume);
    let wrong = server.send(&claim_request(
        &server,
        &admin(),
        &issued,
        Some(&"0".repeat(64)),
    ));
    assert_eq!(wrong.status, 403, "wrong token: {}", wrong.text());
    assert_unbound(&server, "wrong token");
    let missing = server.send(&claim_request(&server, &admin(), &issued, None));
    assert_eq!(missing.status, 401, "missing token: {}", missing.text());
    assert_unbound(&server, "missing token");
    // The challenge was not consumed by either failure.
    let token = read_token(&server.state);
    let ok = server.send(&claim_request(&server, &admin(), &issued, Some(&token)));
    assert_eq!(ok.status, 200, "valid claim after failures: {}", ok.text());
}

/// E1.7: a second claim after binding binds nothing. The claim nonce is
/// the claim's operation ID (contract, signed-request profile), so the same
/// administrator re-signing the same body is a retry and gets the stored
/// result; any other second claim is refused.
#[test]
fn e1_7_second_claim_binds_nothing() {
    let (volume, server) = Server::fresh();
    let token = read_token(&server.state);
    let issued = issue(&server, &volume);
    let first = server.send(&claim_request(&server, &admin(), &issued, Some(&token)));
    assert_eq!(first.status, 200, "first claim");
    let len = audit_len(&server.state);
    let retry = server.send(&claim_request(&server, &admin(), &issued, Some(&token)));
    assert_eq!(
        retry.body, first.body,
        "same administrator, same body: stored result"
    );
    let by_other = server.send(&claim_request(&server, &other(), &issued, Some(&token)));
    assert_eq!(by_other.status, 403, "second claim by another key");
    let mut altered: Value =
        serde_json::from_str(issued["claim_body"].as_str().expect("body")).expect("json");
    altered["expires_at"] = json!(altered["expires_at"].as_u64().expect("expiry") + 1);
    let resp = server.send(
        &server
            .signed_post(
                &admin(),
                "/api/v1/bootstrap/claim",
                altered.to_string().as_bytes(),
            )
            .header("Stratum-Bootstrap-Token", &token),
    );
    assert_eq!(
        resp.status,
        409,
        "second claim with another body: {}",
        resp.text()
    );
    let new_challenge = challenge(&server, &other().public(), 1, &json!([]));
    assert_eq!(
        new_challenge.status, 401,
        "challenge after binding needs the administrator"
    );
    assert_eq!(audit_len(&server.state), len, "audit unchanged");
    let store = Store::open(server.state.join("stratum.db")).expect("store");
    assert_eq!(
        store.administrator().expect("read").map(|a| a.did()),
        Some(admin().public()),
        "administrator unchanged"
    );
    assert_eq!(
        store.head_revision().expect("head").get(),
        1,
        "one revision"
    );
}

/// E1.7 and E1.8: a replayed claim event returns the stored result and
/// binds nothing new; audit length is unchanged.
#[test]
fn e1_7_e1_8_replayed_claim_returns_stored_result() {
    let (volume, server) = Server::fresh();
    let token = read_token(&server.state);
    let issued = issue(&server, &volume);
    let request = claim_request(&server, &admin(), &issued, Some(&token));
    let first = server.send(&request);
    assert_eq!(first.status, 200, "first claim");
    let len = audit_len(&server.state);
    let repeat = server.send(&request);
    assert_eq!(repeat.status, first.status, "same status");
    assert_eq!(repeat.body, first.body, "same bytes");
    assert_eq!(audit_len(&server.state), len, "audit length unchanged");
    // A repeat without the (now consumed) token still gets the stored result.
    let mut tokenless = request;
    tokenless
        .headers
        .retain(|(n, _)| n != "Stratum-Bootstrap-Token");
    let again = server.send(&tokenless);
    assert_eq!(again.body, first.body, "stored result without token");
    assert_eq!(
        audit_len(&server.state),
        len,
        "audit length still unchanged"
    );
}

/// E1.8: a repeated identical apply returns the same bytes and audit length.
#[test]
fn e1_8_repeated_apply_returns_stored_result() {
    let (volume, server) = Server::fresh();
    bind(&server, &volume);
    let body = crate::common::apply_body(
        &server,
        1,
        "op-1",
        &json!([{"path": "node.name", "value": "renamed"}]),
    );
    let request = server.signed_post(&admin(), "/api/v1/config/apply", &body);
    let first = server.send(&request);
    assert_eq!(first.status, 200, "apply: {}", first.text());
    let len = audit_len(&server.state);
    let repeat = server.send(&request);
    assert_eq!(
        (repeat.status, &repeat.body),
        (first.status, &first.body),
        "same response"
    );
    assert_eq!(audit_len(&server.state), len, "audit unchanged");
    // A retry under the same operation ID as a new event also gets it.
    let retry = apply(
        &server,
        &admin(),
        1,
        "op-1",
        &json!([{"path": "node.name", "value": "renamed"}]),
    );
    assert_eq!(
        retry.body, first.body,
        "operation-id retry returns stored result"
    );
    assert_eq!(audit_len(&server.state), len, "audit unchanged after retry");
    assert_eq!(
        crate::common::head_revision(&server.state),
        2,
        "one revision"
    );
}

/// E1.7: an expired challenge binds nothing.
#[test]
fn e1_7_expired_challenge_binds_nothing() {
    let (volume, server) = Server::fresh();
    let token = read_token(&server.state);
    let issued = issue(&server, &volume);
    let expires = issued["expires_at"].as_u64().expect("expiry");
    server.clock.set(expires);
    let resp = server.send(&claim_request(&server, &admin(), &issued, Some(&token)));
    assert_eq!(resp.status, 409, "expired: {}", resp.text());
    assert_unbound(&server, "expired");
    server.clock.set(expires - 1);
    let live = server.send(&claim_request(&server, &admin(), &issued, Some(&token)));
    assert_eq!(
        live.status,
        200,
        "one second earlier is live: {}",
        live.text()
    );
}

/// E1.7: a signature over another URL or method, or a bad signature, binds
/// nothing.
#[test]
fn e1_7_wrong_url_method_or_signature_binds_nothing() {
    let (volume, server) = Server::fresh();
    let token = read_token(&server.state);
    let issued = issue(&server, &volume);
    let body = issued["claim_body"].as_str().expect("body").as_bytes();
    let now = server.now();
    let cases = [
        (
            "other host",
            sign(
                &admin(),
                "POST",
                "http://localhost/api/v1/bootstrap/claim",
                Some(body),
                now,
            ),
        ),
        (
            "other path",
            sign(
                &admin(),
                "POST",
                &server.url("/api/v1/config/apply"),
                Some(body),
                now,
            ),
        ),
        (
            "other method",
            sign(
                &admin(),
                "PUT",
                &server.url("/api/v1/bootstrap/claim"),
                Some(body),
                now,
            ),
        ),
        (
            "lowercase method",
            sign(
                &admin(),
                "post",
                &server.url("/api/v1/bootstrap/claim"),
                Some(body),
                now,
            ),
        ),
    ];
    for (what, auth) in cases {
        let resp = server.send(
            &Req::post("/api/v1/bootstrap/claim", body)
                .header("Authorization", &auth)
                .header("Stratum-Bootstrap-Token", &token),
        );
        assert_eq!(resp.status, 401, "{what}: {}", resp.text());
        assert_unbound(&server, what);
    }
    // Bad signature: flip one hex digit of the signature.
    let good = sign(
        &admin(),
        "POST",
        &server.url("/api/v1/bootstrap/claim"),
        Some(body),
        now,
    );
    let b64 = good.strip_prefix("Nostr ").expect("scheme");
    let mut event: Value = serde_json::from_slice(
        &base64::engine::general_purpose::STANDARD
            .decode(b64)
            .expect("base64"),
    )
    .expect("event json");
    let sig = event["sig"].as_str().expect("sig").to_owned();
    let flipped = format!(
        "{}{}",
        if sig.starts_with('0') { "1" } else { "0" },
        &sig[1..]
    );
    event["sig"] = Value::String(flipped);
    let forged = format!(
        "Nostr {}",
        base64::engine::general_purpose::STANDARD.encode(event.to_string())
    );
    let resp = server.send(
        &Req::post("/api/v1/bootstrap/claim", body)
            .header("Authorization", &forged)
            .header("Stratum-Bootstrap-Token", &token),
    );
    assert_eq!(resp.status, 401, "bad signature");
    assert_unbound(&server, "bad signature");
}

/// E1.7: an altered body, or a body naming another node, binds nothing even
/// when correctly signed.
#[test]
fn e1_7_altered_body_or_other_node_binds_nothing() {
    let (volume, server) = Server::fresh();
    let token = read_token(&server.state);
    let issued = issue(&server, &volume);
    let original: Value =
        serde_json::from_str(issued["claim_body"].as_str().expect("body")).expect("json");
    let mut later = original.clone();
    later["expires_at"] = json!(original["expires_at"].as_u64().expect("expiry") + 3600);
    let mut other_node = original;
    other_node["node"] = json!(other().public().to_string());
    let mut reordered_ws = issued["claim_body"].as_str().expect("body").to_owned();
    reordered_ws.push(' ');
    for (what, body) in [
        ("later expiry", later.to_string()),
        ("other node", other_node.to_string()),
        ("trailing whitespace", reordered_ws),
    ] {
        let resp = server.send(
            &server
                .signed_post(&admin(), "/api/v1/bootstrap/claim", body.as_bytes())
                .header("Stratum-Bootstrap-Token", &token),
        );
        assert!(
            resp.status == 403 || resp.status == 400,
            "{what}: refused, got {} {}",
            resp.status,
            resp.text()
        );
        assert_unbound(&server, what);
    }
    // A signer who is not the claimant binds nothing either.
    let wrong_signer = server.send(&claim_request(&server, &other(), &issued, Some(&token)));
    assert_eq!(wrong_signer.status, 403, "signer is not the claimant");
    assert_unbound(&server, "wrong signer");
}

/// E1.7: two concurrent valid claimants yield exactly one administrator.
#[test]
fn e1_7_two_concurrent_claimants_yield_one_administrator() {
    for round in 0..5 {
        let (volume, server) = Server::fresh();
        let token = read_token(&server.state);
        let changes = initial_changes(&volume);
        let a = challenge(&server, &admin().public(), 0, &changes).json();
        let b = challenge(&server, &other().public(), 0, &changes).json();
        let ra = claim_request(&server, &admin(), &a, Some(&token));
        let rb = claim_request(&server, &other(), &b, Some(&token));
        let barrier = Barrier::new(2);
        let (sa, sb) = std::thread::scope(|scope| {
            let ta = scope.spawn(|| {
                barrier.wait();
                server.send(&ra).status
            });
            let tb = scope.spawn(|| {
                barrier.wait();
                server.send(&rb).status
            });
            (ta.join().expect("thread a"), tb.join().expect("thread b"))
        });
        // The loser is refused as "already bound" by the store (409) or, if
        // the winner committed first, as "not the administrator" (403).
        let loser = if sa == 200 { sb } else { sa };
        assert!(
            (sa == 200) != (sb == 200) && (loser == 409 || loser == 403),
            "round {round}: exactly one wins, got {sa} and {sb}"
        );
        let store = Store::open(server.state.join("stratum.db")).expect("store");
        let bound = store.administrator().expect("read").expect("bound").did();
        let winner = if sa == 200 {
            admin().public()
        } else {
            other().public()
        };
        assert_eq!(bound, winner, "round {round}: winner is bound");
        assert_eq!(
            store.head_revision().expect("head").get(),
            1,
            "round {round}: one revision"
        );
    }
}

/// E1.7: an invalid initial config is refused at challenge time and does
/// not consume or add a challenge.
#[test]
fn e1_7_invalid_initial_config_does_not_consume_the_challenge() {
    let (volume, server) = Server::fresh();
    let token = read_token(&server.state);
    let issued = issue(&server, &volume);
    let outstanding = |s: &Server| {
        Store::open(s.state.join("stratum.db"))
            .expect("store")
            .outstanding_challenges(UnixTime::from_secs(s.now()))
            .expect("count")
    };
    assert_eq!(outstanding(&server), 1, "one challenge");
    for changes in [
        json!([{"path": "limits.max_body_bytes", "value": 5}]),
        json!([{"path": "listen.address", "value": "0.0.0.0:7460"}]),
        json!([{"path": "no.such", "value": 1}]),
        json!([{"path": "backup.age_recipients", "value": ["age1qqqq"]}]),
    ] {
        let resp = challenge(&server, &admin().public(), 0, &changes);
        assert_eq!(resp.status, 422, "{changes}: {}", resp.text());
        assert_eq!(resp.code(), "invalid", "code");
        assert!(
            resp.json()["error"]["errors"]
                .as_array()
                .is_some_and(|e| !e.is_empty()),
            "errors listed"
        );
        assert_eq!(
            outstanding(&server),
            1,
            "{changes}: no challenge added or consumed"
        );
    }
    let ok = server.send(&claim_request(&server, &admin(), &issued, Some(&token)));
    assert_eq!(ok.status, 200, "earlier challenge still claimable");
}

/// The challenge cap is enforced with 429.
#[test]
fn challenge_cap_gives_429() {
    let (volume, server) = Server::fresh();
    for _ in 0..16 {
        assert_eq!(issue(&server, &volume)["method"], "POST", "issued");
    }
    let resp = challenge(&server, &admin().public(), 0, &initial_changes(&volume));
    assert_eq!(resp.status, 429, "17th challenge");
    assert_eq!(resp.code(), "too_many_challenges", "code");
}

/// E1.8 (interop rule): a repeated signed request is matched by event ID
/// before the freshness check, so a resend after the clock window still
/// returns the stored result; a new request at that time is refused.
#[test]
fn e1_8_resend_after_the_clock_window_returns_stored_result() {
    let (volume, server) = Server::fresh();
    let token = read_token(&server.state);
    let issued = issue(&server, &volume);
    let claim = claim_request(&server, &admin(), &issued, Some(&token));
    let first = server.send(&claim);
    assert_eq!(first.status, 200, "claim");
    let body = crate::common::apply_body(
        &server,
        1,
        "late",
        &json!([{"path": "node.name", "value": "late"}]),
    );
    let apply = server.signed_post(&admin(), "/api/v1/config/apply", &body);
    let applied = server.send(&apply);
    assert_eq!(applied.status, 200, "apply");
    server.clock.advance(3600);
    let len = audit_len(&server.state);
    let claim_again = server.send(&claim);
    assert_eq!(
        (claim_again.status, &claim_again.body),
        (200, &first.body),
        "claim resend an hour later"
    );
    let apply_again = server.send(&apply);
    assert_eq!(
        (apply_again.status, &apply_again.body),
        (200, &applied.body),
        "apply resend an hour later"
    );
    assert_eq!(audit_len(&server.state), len, "nothing executed");
    // A stale request that was never seen is still refused for freshness.
    let unseen = crate::common::apply_body(
        &server,
        2,
        "unseen",
        &json!([{"path": "node.name", "value": "x"}]),
    );
    let stale = sign(
        &admin(),
        "POST",
        &server.url("/api/v1/config/apply"),
        Some(&unseen),
        server.now() - 3600,
    );
    let resp =
        server.send(&Req::post("/api/v1/config/apply", &unseen).header("Authorization", &stale));
    assert_eq!(resp.status, 401, "unseen stale request refused");
    // A resend whose body was altered does not match the stored event.
    let mut tampered = apply;
    tampered.body = Some(crate::common::apply_body(
        &server,
        1,
        "late",
        &json!([{"path": "node.name", "value": "other"}]),
    ));
    assert_eq!(server.send(&tampered).status, 401, "altered resend refused");
}

/// Round 3 review A11: when activating revision 1 fails after the claim
/// commits, readiness reports `degraded` and the process keeps running the
/// configuration the store's active marker names (none: the seed), instead
/// of the claimed one. The claimed configuration names a backup recipient,
/// so a backup tells which configuration is running: before the fix it was
/// built (the claimed configuration was installed in memory); now it is
/// refused for lack of a recipient. A restart activates the head and heals.
#[test]
fn a11_failed_activation_after_claim_keeps_memory_and_store_consistent() {
    use stratum_controller::ManualClock;

    use crate::common::{backup_body, bind_with, pq_identity, T0};

    let (volume, server) = Server::fresh();
    let conn = rusqlite::Connection::open(volume.state.join("stratum.db")).expect("sqlite");
    conn.execute_batch(
        "CREATE TRIGGER fail_activation BEFORE UPDATE OF active_revision ON config_state \
         BEGIN SELECT RAISE(ABORT, 'injected activation failure'); END;",
    )
    .expect("trigger");
    let (_identity, recipient) = pq_identity();
    volume.set_signer_recipients(std::slice::from_ref(&recipient));
    let mut changes = initial_changes(&volume);
    changes
        .as_array_mut()
        .expect("array")
        .push(json!({"path": "backup.age_recipients", "value": [recipient]}));
    bind_with(&server, &admin(), &changes);

    let ready = server.get("/readyz");
    assert_eq!(ready.status, 503, "degraded: {}", ready.text());
    assert_eq!(ready.json()["status"], "degraded", "status");
    assert_eq!(ready.json()["head_revision"], 1, "claim committed");
    assert_eq!(ready.json()["active_revision"], 0, "activation failed");
    assert_eq!(
        ready.json()["public_config_hash"],
        Value::Null,
        "no active configuration"
    );
    let backup =
        server.send(&server.signed_post(&admin(), "/api/v1/backup", &backup_body(&server, "a11")));
    assert_eq!(
        (backup.status, backup.code()),
        (409, "backup_refused".to_owned()),
        "the claimed configuration is not running: {}",
        backup.text()
    );

    server.stop();
    conn.execute_batch("DROP TRIGGER fail_activation")
        .expect("drop trigger");
    drop(conn);
    let server = Server::start(&volume.state, volume.signer_admin(), &ManualClock::new(T0));
    let ready = server.get("/readyz");
    assert_eq!(ready.json()["status"], "ready", "healed at restart");
    assert_eq!(ready.json()["active_revision"], 1, "head activated");
    let backup =
        server.send(&server.signed_post(&admin(), "/api/v1/backup", &backup_body(&server, "a11b")));
    assert_eq!(
        backup.status,
        200,
        "claimed configuration now running: {}",
        backup.text()
    );
}
