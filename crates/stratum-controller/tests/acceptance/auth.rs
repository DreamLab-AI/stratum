//! E1.9 and E1.10: who may call what, cross-installation replay and the
//! clock window.

use serde_json::{json, Value};
use stratum_controller::ManualClock;
use stratum_node_core::NostrSecretKey;

use crate::common::{
    admin, apply_body, audit_len, backup_body, bind, challenge, head_revision, initial_changes,
    key, other, read_token, sign, Req, Server, Volume, T0, THIRD_HEX,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Who {
    Nobody,
    SecondKey,
    Administrator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Before,
    After,
}

const WHO: [Who; 3] = [Who::Nobody, Who::SecondKey, Who::Administrator];

fn signer(who: Who) -> Option<NostrSecretKey> {
    match who {
        Who::Nobody => None,
        Who::SecondKey => Some(other()),
        Who::Administrator => Some(admin()),
    }
}

fn build(server: &Server, who: Who, method: &str, path: &str, body: Option<&[u8]>) -> Req {
    let mut req = match body {
        Some(b) => Req::post(path, b),
        None => Req::new(method, path),
    };
    if let Some(k) = signer(who) {
        req = req.header(
            "Authorization",
            &sign(&k, method, &server.url(path), body, server.now()),
        );
    }
    req
}

/// The request for `route` as `who`, with a body that would succeed for an
/// entitled caller.
fn request(server: &Server, volume: &Volume, route: &str, who: Who, phase: Phase, op: &str) -> Req {
    let bound = phase == Phase::After;
    let head = head_revision(&server.state);
    match route {
        "GET /api/v1/config/preview" | "POST /api/v1/config/preview" => {
            let body =
                json!({"base_revision": head, "changes": [{"path": "node.name", "value": "p"}]})
                    .to_string();
            build(
                server,
                who,
                "POST",
                "/api/v1/config/preview",
                Some(body.as_bytes()),
            )
        }
        "POST /api/v1/bootstrap/challenge" => {
            let body = json!({"did": admin().public().to_string(), "base_revision": head, "changes": initial_changes(volume)}).to_string();
            build(
                server,
                who,
                "POST",
                "/api/v1/bootstrap/challenge",
                Some(body.as_bytes()),
            )
        }
        "POST /api/v1/bootstrap/claim" => {
            // A body issued to the administrator before binding; after
            // binding, the body of the original claim.
            let issued: Value = if bound {
                serde_json::from_str(
                    &std::fs::read_to_string(volume.dir.path().join("claim.json"))
                        .expect("saved claim"),
                )
                .expect("json")
            } else {
                challenge(server, &admin().public(), 0, &initial_changes(volume)).json()
            };
            let body = issued["claim_body"].as_str().expect("body").to_owned();
            let token = if bound {
                "0".repeat(64)
            } else {
                read_token(&server.state)
            };
            build(
                server,
                who,
                "POST",
                "/api/v1/bootstrap/claim",
                Some(body.as_bytes()),
            )
            .header("Stratum-Bootstrap-Token", &token)
        }
        "POST /api/v1/config/apply" => {
            let body = apply_body(
                server,
                head,
                op,
                &json!([{"path": "node.name", "value": op}]),
            );
            build(server, who, "POST", "/api/v1/config/apply", Some(&body))
        }
        "POST /api/v1/backup" => build(
            server,
            who,
            "POST",
            "/api/v1/backup",
            Some(&backup_body(server, op)),
        ),
        get => {
            let path = get.strip_prefix("GET ").expect("GET route");
            build(server, who, "GET", path, None)
        }
    }
}

const OPEN: [&str; 6] = [
    "GET /healthz",
    "GET /readyz",
    "GET /setup",
    "GET /setup/setup.js",
    "GET /setup/setup.css",
    "GET /api/v1/config/schema",
];

/// (route, [nobody, second key, administrator]) before binding. The
/// administrator's claim is the binding step itself and is run separately.
const BEFORE: [(&str, [u16; 3]); 7] = [
    ("POST /api/v1/config/preview", [200, 200, 200]),
    ("POST /api/v1/bootstrap/challenge", [200, 200, 200]),
    ("POST /api/v1/bootstrap/claim", [401, 403, 0]),
    ("GET /api/v1/config", [401, 403, 403]),
    ("POST /api/v1/config/apply", [401, 403, 403]),
    ("GET /api/v1/audit/checkpoint", [401, 403, 403]),
    ("POST /api/v1/backup", [401, 403, 403]),
];

const AFTER: [(&str, [u16; 3]); 7] = [
    ("POST /api/v1/config/preview", [401, 403, 200]),
    ("POST /api/v1/bootstrap/challenge", [401, 403, 409]),
    // The administrator re-sending the original claim body is a retry and
    // receives the stored result.
    ("POST /api/v1/bootstrap/claim", [401, 403, 200]),
    ("GET /api/v1/config", [401, 403, 200]),
    ("POST /api/v1/config/apply", [401, 403, 200]),
    ("GET /api/v1/audit/checkpoint", [401, 403, 200]),
    // No recipient is configured, so the administrator is refused with
    // backup_refused after authentication.
    ("POST /api/v1/backup", [401, 403, 409]),
];

/// E1.9: every route × {no header, second key, administrator} × {before,
/// after binding}.
#[test]
fn e1_9_route_authorisation_table() {
    let (volume, server) = Server::fresh();
    let mut op = 0;
    let mut check = |route: &str, who: Who, bound: bool, expected: u16| {
        op += 1;
        let resp = server.send(&request(
            &server,
            &volume,
            route,
            who,
            if bound { Phase::After } else { Phase::Before },
            &format!("op{op}"),
        ));
        assert_eq!(
            resp.status,
            expected,
            "{route} as {who:?} {} binding: {}",
            if bound { "after" } else { "before" },
            resp.text()
        );
        if expected == 401 {
            assert_eq!(resp.code(), "unauthorized", "{route} code");
        }
        if expected == 403 {
            assert_eq!(resp.code(), "forbidden", "{route} code");
        }
    };
    for bound in [false, true] {
        for route in OPEN {
            for who in WHO {
                check(route, who, bound, 200);
            }
        }
        let table = if bound { AFTER } else { BEFORE };
        for (route, expected) in table {
            for (who, status) in WHO.into_iter().zip(expected) {
                if status != 0 {
                    check(route, who, bound, status);
                }
            }
        }
        if !bound {
            // The administrator's claim: the binding itself.
            let token = read_token(&server.state);
            let issued = challenge(&server, &admin().public(), 0, &initial_changes(&volume));
            std::fs::write(volume.dir.path().join("claim.json"), issued.text())
                .expect("save claim");
            let resp = server.send(&crate::common::claim_request(
                &server,
                &admin(),
                &issued.json(),
                Some(&token),
            ));
            assert_eq!(
                resp.status,
                200,
                "administrator claim binds: {}",
                resp.text()
            );
        }
    }
}

/// E1.10: a mutating request replayed against a second installation with
/// the same administrator and the same URL is refused, and changes nothing
/// there.
#[test]
fn e1_10_replay_against_second_installation_is_refused() {
    let (va, a) = Server::fresh();
    let (vb, b) = Server::fresh();
    bind(&a, &va);
    bind(&b, &vb);
    assert_ne!(a.node_did, b.node_did, "two installations");
    let before = (head_revision(&vb.state), audit_len(&vb.state));
    let apply = a.signed_post(
        &admin(),
        "/api/v1/config/apply",
        &apply_body(&a, 1, "x1", &json!([{"path": "node.name", "value": "x"}])),
    );
    let backup = a.signed_post(&admin(), "/api/v1/backup", &backup_body(&a, "x2"));
    for (what, req) in [("apply", apply), ("backup", backup)] {
        // Same Host header and so the same signed URL, sent to B.
        let replayed = b.send(&req.clone().host(&a.host()));
        assert_eq!(
            replayed.status,
            403,
            "{what} replayed on B: {}",
            replayed.text()
        );
        assert_eq!(replayed.code(), "forbidden", "{what} code");
        assert_eq!(
            (head_revision(&vb.state), audit_len(&vb.state)),
            before,
            "{what}: B unchanged"
        );
        // The same request is accepted where it belongs.
        let original = a.send(&req);
        assert!(
            original.status == 200 || original.status == 409,
            "{what} on A: {}",
            original.text()
        );
    }
}

/// E1.10: the clock window is exactly ±60 s, checked on a read and on a
/// mutation with an injected clock.
#[test]
fn e1_10_clock_window_boundaries() {
    let (volume, server) = Server::fresh();
    bind(&server, &volume);
    let now = server.now();
    let url = server.url("/api/v1/config");
    for (offset, expected) in [(-61_i64, 401), (-60, 200), (0, 200), (60, 200), (61, 401)] {
        let at = now.checked_add_signed(offset).expect("time");
        let resp = server.send(
            &Req::get("/api/v1/config")
                .header("Authorization", &sign(&admin(), "GET", &url, None, at)),
        );
        assert_eq!(resp.status, expected, "GET signed at {offset:+} s");
    }
    let apply_url = server.url("/api/v1/config/apply");
    let mut base = 1;
    for (offset, expected) in [(-61_i64, 401), (-60, 200), (60, 200), (61, 401)] {
        let at = now.checked_add_signed(offset).expect("time");
        let body = apply_body(
            &server,
            base,
            &format!("w{}", offset + 100),
            &json!([{"path": "node.name", "value": format!("n{}", offset + 100)}]),
        );
        let resp = server.send(&Req::post("/api/v1/config/apply", &body).header(
            "Authorization",
            &sign(&admin(), "POST", &apply_url, Some(&body), at),
        ));
        assert_eq!(
            resp.status,
            expected,
            "apply signed at {offset:+} s: {}",
            resp.text()
        );
        if expected == 200 {
            base += 1;
        }
        assert_eq!(
            head_revision(&server.state),
            base,
            "head after {offset:+} s"
        );
    }
}

/// E1.9: a third key that never claimed is refused like the second key.
#[test]
fn e1_9_unrelated_key_is_refused_after_binding() {
    let volume = Volume::new();
    let server = Server::start(&volume.state, volume.signer_admin(), &ManualClock::new(T0));
    bind(&server, &volume);
    let resp = server.send(&server.signed_get(&key(THIRD_HEX), "/api/v1/audit/checkpoint"));
    assert_eq!(resp.status, 403, "third key refused");
}

/// The event ID (32 bytes) inside a request's `Authorization: Nostr …`
/// header.
fn event_id_of(req: &Req) -> Vec<u8> {
    use base64::Engine as _;

    let header = req
        .headers
        .iter()
        .find(|(name, _)| name == "Authorization")
        .map(|(_, value)| value.clone())
        .expect("authorization header");
    let encoded = header.strip_prefix("Nostr ").expect("Nostr scheme");
    let event: Value = serde_json::from_slice(
        &base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .expect("base64"),
    )
    .expect("event json");
    hex::decode(event["id"].as_str().expect("id")).expect("hex id")
}

/// Round 3 review X4: on administrator routes the order is signature, then
/// administrator, then the stored response by event ID. A stored response
/// planted in the replay table under a non-administrator's event ID (no
/// real path stores one, since only the administrator's requests are
/// recorded) must not be returned: the signer is refused first. Before the
/// fix the stored response was looked up, and returned, before the
/// administrator check.
#[test]
fn x4_administrator_is_checked_before_the_stored_response() {
    let (volume, server) = Server::fresh();
    bind(&server, &volume);
    let conn = rusqlite::Connection::open(volume.state.join("stratum.db")).expect("sqlite");
    for (path, body, action) in [
        (
            "/api/v1/config/apply",
            apply_body(&server, 1, "x4-apply", &json!([])),
            "config.applied",
        ),
        (
            "/api/v1/backup",
            backup_body(&server, "x4-backup"),
            "backup.created",
        ),
    ] {
        let request = server.signed_post(&other(), path, &body);
        conn.execute(
            "INSERT INTO request (event_id, operation_id, actor, request_sha256, action, status, \
             response, recorded_at) VALUES (?1, NULL, ?2, NULL, ?3, 200, ?4, ?5)",
            rusqlite::params![
                event_id_of(&request),
                other().public().to_string(),
                action,
                br#"{"planted":true}"#.to_vec(),
                i64::try_from(T0).expect("time"),
            ],
        )
        .expect("plant a stored response");
        let resp = server.send(&request);
        assert_eq!(
            (resp.status, resp.code()),
            (403, "forbidden".to_owned()),
            "{path}: signer refused before the replay lookup: {}",
            resp.text()
        );
        assert!(
            !resp.text().contains("planted"),
            "{path}: planted response not returned"
        );
    }
}
