//! E1.1: loopback-only bind and the request policy.

use serde_json::json;
use stratum_controller::{BootError, ManualClock, ServeOptions};

use crate::common::{listing, output_text, stratumd, Req, Resp, Server, Volume, T0};

fn assert_security_headers(resp: &Resp, what: &str) {
    assert_eq!(
        resp.header("content-security-policy"),
        Some("default-src 'self'; frame-ancestors 'none'"),
        "CSP on {what}"
    );
    assert_eq!(
        resp.header("x-content-type-options"),
        Some("nosniff"),
        "nosniff on {what}"
    );
    assert!(
        !resp
            .headers
            .iter()
            .any(|(n, _)| n.to_ascii_lowercase().starts_with("access-control-")),
        "no CORS header on {what}"
    );
}

/// E1.1: a fresh volume boots `unconfigured` on loopback.
#[test]
fn e1_1_fresh_volume_boots_unconfigured_on_loopback() {
    let (_volume, server) = Server::fresh();
    assert!(server.addr.ip().is_loopback(), "bound to loopback");
    let ready = server.get("/readyz");
    assert_eq!(ready.status, 200, "readyz status");
    assert_eq!(ready.json()["status"], "unconfigured", "readyz body");
    assert_security_headers(&ready, "readyz");
}

/// E1.1: a non-loopback listen address is refused at start-up and nothing
/// is created.
#[test]
fn e1_1_non_loopback_bind_is_refused() {
    for addr in ["0.0.0.0:0", "192.0.2.1:7460", "[::]:0"] {
        let volume = Volume::new();
        let options = ServeOptions::new(&volume.state).with_listen(addr.parse().expect("addr"));
        let result = Server::try_start_with(options, &ManualClock::new(T0));
        assert!(
            matches!(result, Err(BootError::NonLoopbackListen(_))),
            "{addr} must be refused"
        );
        assert!(
            !volume.state.exists(),
            "{addr}: state directory not created"
        );
    }
}

/// E1.1: the binary refuses a non-loopback `--listen` with a non-zero exit.
#[test]
fn e1_1_binary_refuses_non_loopback_listen() {
    let volume = Volume::new();
    let output = stratumd([
        "serve",
        "--state-dir",
        volume.state.to_str().expect("utf-8"),
        "--listen",
        "0.0.0.0:7460",
    ]);
    assert!(
        !output.status.success(),
        "exit status: {}",
        output_text(&output)
    );
    assert!(
        output_text(&output).contains("not a loopback address"),
        "reason printed: {}",
        output_text(&output)
    );
    assert!(listing(&volume.state).is_empty(), "nothing created");
}

/// E1.1: each `Host` header case.
#[test]
fn e1_1_host_header_cases() {
    let (_volume, server) = Server::fresh();
    let port = server.addr.port();
    let accepted = [
        format!("127.0.0.1:{port}"),
        "127.0.0.1".to_owned(),
        "localhost:9999".to_owned(),
        "localhost".to_owned(),
        "[::1]:1".to_owned(),
        "[::1]".to_owned(),
        "127.0.0.2".to_owned(),
        format!("127.255.255.254:{port}"),
    ];
    for host in &accepted {
        let resp = server.send(&Req::get("/healthz").host(host));
        assert_eq!(resp.status, 200, "host {host} accepted");
    }
    let refused = [
        "evil.example",
        "evil.example:7460",
        "127.0.0.1.evil.example",
        "localhost.evil.example",
        "128.0.0.1",
        "127.1",
        "127.0.0.01",
        "[::2]",
        "[::1",
        "LOCALHOST",
        "127.0.0.1:",
        "127.0.0.1:99999",
        "127.0.0.1:12ab",
        "0.0.0.0",
    ];
    for host in refused {
        let resp = server.send(&Req::get("/healthz").host(host));
        assert_eq!(resp.status, 403, "host {host} refused");
        assert_eq!(resp.code(), "forbidden", "host {host} code");
        assert_security_headers(&resp, host);
    }
    let missing = server.send(&Req::get("/healthz").host(""));
    assert_eq!(missing.status, 400, "missing host refused");
    let doubled = server.send(&Req::get("/healthz").header("Host", "localhost"));
    assert_eq!(doubled.status, 400, "two host headers refused");
}

/// E1.1: `Origin` must match the `Host` authority when present.
#[test]
fn e1_1_origin_header_cases() {
    let (_volume, server) = Server::fresh();
    let own = format!("http://{}", server.host());
    let ok = server.send(&Req::get("/readyz").header("Origin", &own));
    assert_eq!(ok.status, 200, "same-origin accepted");
    for origin in [
        "http://evil.example",
        "null",
        "https://127.0.0.1",
        "http://localhost",
        &format!("https://{}", server.host()),
        &format!("{own}/"),
    ] {
        let resp = server.send(&Req::get("/readyz").header("Origin", origin));
        assert_eq!(resp.status, 403, "origin {origin} refused");
        assert_eq!(resp.code(), "forbidden", "origin {origin} code");
    }
    let body = json!({"base_revision": 0, "changes": []}).to_string();
    let foreign = server.send(
        &Req::post("/api/v1/config/preview", body.as_bytes())
            .header("Origin", "http://evil.example"),
    );
    assert_eq!(foreign.status, 403, "foreign origin POST refused");
}

/// E1.1: mutating requests need a JSON body; bodies are capped; no CORS;
/// `Forwarded` headers are ignored.
#[test]
fn e1_1_content_type_body_cap_and_cors() {
    let (_volume, server) = Server::fresh();
    let body = json!({"base_revision": 0, "changes": []}).to_string();
    let plain = server.send(
        &Req::new("POST", "/api/v1/config/preview")
            .header("Content-Type", "text/plain")
            .body(body.as_bytes()),
    );
    assert_eq!(plain.status, 415, "text/plain refused");
    assert_eq!(plain.code(), "unsupported_media_type", "code");
    let form = server.send(
        &Req::new("POST", "/api/v1/config/preview")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body.as_bytes()),
    );
    assert_eq!(form.status, 415, "form refused");
    let none = server.send(&Req::new("POST", "/api/v1/config/preview").body(body.as_bytes()));
    assert_eq!(none.status, 415, "missing content type refused");
    let charset = server.send(
        &Req::new("POST", "/api/v1/config/preview")
            .header("Content-Type", "application/json; charset=utf-8")
            .body(body.as_bytes()),
    );
    assert_eq!(
        charset.status,
        200,
        "json with charset accepted: {}",
        charset.text()
    );

    let big = vec![b' '; 256 * 1024 + 1];
    let too_large = server.send(&Req::post("/api/v1/config/preview", &big));
    assert_eq!(too_large.status, 413, "oversized body refused");
    assert_eq!(too_large.code(), "payload_too_large", "code");
    assert_security_headers(&too_large, "413");

    let preflight = server.send(
        &Req::new("OPTIONS", "/api/v1/config/preview")
            .header("Origin", "http://evil.example")
            .header("Access-Control-Request-Method", "POST"),
    );
    assert_ne!(preflight.status, 200, "no CORS preflight success");
    assert_security_headers(&preflight, "preflight");

    let unknown = server.get("/nope");
    assert_eq!(unknown.status, 404, "unknown route");
    assert_eq!(unknown.code(), "not_found", "unknown route code");
    assert_security_headers(&unknown, "404");

    let forwarded = server.send(
        &Req::get("/healthz")
            .host("evil.example")
            .header("Forwarded", &format!("host={}", server.host()))
            .header("X-Forwarded-Host", &server.host()),
    );
    assert_eq!(
        forwarded.status, 403,
        "forwarded headers do not override Host"
    );
}
