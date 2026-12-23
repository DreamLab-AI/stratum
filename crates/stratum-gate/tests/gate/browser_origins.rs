//! Forum tier, slice S1: browser origins (`docs/expectations/forum-tier.md`,
//! FT1 to FT29, FT70 and FT71). The gate answers a listed origin's
//! preflight itself and adds the CORS fields to pod and admission answers;
//! with `node.browser_origins` empty it answers byte for byte as alpha.13.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Duration;

use base64::Engine as _;
use stratum_node_core::{ExpectedRequest, NostrSecretKey, Sha256Digest, UnixTime, UnsignedEvent};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

use crate::common::{
    get_req, key, options, parse_reply, pk, put_req, send, send_raw, sign, sign_nonce, Behaviour,
    Dir, Harness, LogCapture, Reply, TenantAnswer, Upstream, HOST, ORIGIN, T0,
};
use crate::suspension::{apply, set_state};

/// The listed browser origin in these tests.
const FORUM: &str = "https://forum.example";

/// A second listed origin.
const OTHER: &str = "https://other.example";

/// An origin that is never listed.
const STRANGER: &str = "https://stranger.example";

/// `Access-Control-Expose-Headers`, as FT17 lists it.
const EXPOSED: &str = "ETag, Last-Modified, Location, Link, WAC-Allow, Allow, Accept-Patch, Accept-Post, Accept-Put, Content-Range, Accept-Ranges, Retry-After, WWW-Authenticate, MS-Author-Via, Updates-Via";

// ------------------------------------------------------------------- FT1

/// One request of the FT1 corpus: a name and the raw bytes to send.
struct Case {
    name: &'static str,
    raw: Vec<u8>,
}

fn with_origin(raw: &[u8], origin: &str) -> Vec<u8> {
    let text = String::from_utf8(raw.to_vec()).expect("utf-8 request");
    let (line, rest) = text.split_once("\r\n").expect("request line");
    format!("{line}\r\nOrigin: {origin}\r\n{rest}").into_bytes()
}

fn options_req(target: &str, origin: Option<&str>, method: Option<&str>) -> Vec<u8> {
    let mut r = format!("OPTIONS {target} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n");
    if let Some(origin) = origin {
        write!(r, "Origin: {origin}\r\n").expect("write to a string");
    }
    if let Some(method) = method {
        write!(r, "Access-Control-Request-Method: {method}\r\n").expect("write to a string");
        r.push_str("Access-Control-Request-Headers: authorization,content-type\r\n");
    }
    r.push_str("\r\n");
    r.into_bytes()
}

/// Requests that touch every route class the forum tier changes and every
/// `Origin` it distinguishes. Each signed request carries a nonce, so none
/// is a replay of another.
fn ft1_corpus(h: &Harness) -> Vec<Case> {
    let a = pk(&h.a);
    let pod = format!("/pods/{a}/");
    let file = format!("/pods/{a}/notes/x.txt");
    let now = h.now();
    let signed_get =
        |target: &str| get_req(target, Some(&sign_nonce(&h.a, "GET", target, None, now)));
    let mut cases = vec![
        Case { name: "signed GET, no Origin", raw: signed_get(&pod) },
        Case { name: "signed GET, canonical Origin", raw: with_origin(&signed_get(&pod), ORIGIN) },
        Case { name: "signed GET, foreign Origin", raw: with_origin(&signed_get(&pod), FORUM) },
        Case { name: "unsigned GET of a file", raw: get_req(&file, None) },
        Case {
            name: "signed HEAD",
            raw: format!(
                "HEAD {pod} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nAuthorization: {}\r\n\r\n",
                sign_nonce(&h.a, "HEAD", &pod, None, now)
            )
            .into_bytes(),
        },
        Case {
            name: "signed PUT",
            raw: put_req(&file, &sign_nonce(&h.a, "PUT", &file, Some(b"hi"), now), b"hi"),
        },
        Case { name: "non-member GET", raw: get_req(&pod, Some(&sign_nonce(&h.c, "GET", &pod, None, now))) },
        Case { name: "profile read", raw: get_req(&format!("/pods/{a}/profile/card.jsonld"), None) },
        Case { name: "path shape", raw: get_req(&format!("/pods/{a}/%41"), None) },
        Case { name: "outside the allow-list", raw: get_req("/elsewhere", None) },
        Case { name: "OPTIONS, foreign Origin, preflight shape", raw: options_req(&pod, Some(FORUM), Some("PUT")) },
        Case { name: "OPTIONS, no Origin, request method", raw: options_req(&pod, None, Some("PUT")) },
        Case { name: "OPTIONS, canonical Origin", raw: options_req(&pod, Some(ORIGIN), Some("PUT")) },
        Case { name: "OPTIONS, foreign Origin, no request method", raw: options_req(&pod, Some(FORUM), None) },
        Case { name: "admission notice", raw: get_req("/api/v1/admission/notice", None) },
        Case {
            name: "admission notice, foreign Origin",
            raw: with_origin(&get_req("/api/v1/admission/notice", None), FORUM),
        },
        Case { name: "OPTIONS admission", raw: options_req("/api/v1/admission/redeem", Some(FORUM), Some("POST")) },
        Case {
            name: "catalogue, foreign Origin",
            raw: with_origin(&get_req("/api/v1/catalogue", None), FORUM),
        },
        Case { name: "unknown _stratum path", raw: get_req("/_stratum/nothing", None) },
    ];
    // An answer whose Vary the gate relays.
    cases.push(Case {
        name: "signed GET, upstream Vary",
        raw: signed_get(&format!("/pods/{a}/vary")),
    });
    cases
}

/// Sends the corpus in order and returns every answer, framed by name.
async fn ft1_answers(h: &Harness) -> String {
    let mut out = String::new();
    for case in ft1_corpus(h) {
        if case.name == "signed GET, upstream Vary" {
            h.upstream.set(Behaviour::Respond(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nVary: Accept\r\nContent-Length: 2\r\n\r\nok"
                    .to_vec(),
            ));
        }
        let raw = send_raw(h.addr, &case.raw).await;
        out.push_str("=== ");
        out.push_str(case.name);
        out.push('\n');
        out.push_str(&String::from_utf8(raw).expect("answers are text"));
        out.push_str("\n=== end\n");
    }
    out
}

fn ft1_golden_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/ft1-alpha13-answers.txt")
}

/// FT1: with `node.browser_origins` empty, every gate answer is byte for
/// byte what alpha.13 gives. The pinned file was written by this test
/// (`STRATUM_WRITE_FT1=1`) against the alpha.13 gate, before any forum-tier
/// change; the corpus covers pod, profile, admission, tenant and web routes
/// with no `Origin`, the canonical one and a foreign one, and `OPTIONS` with
/// and without `Access-Control-Request-Method`. It is checked twice: with
/// the directory field absent (an alpha.13 controller) and present but
/// empty (an alpha.14 controller with the feature off).
#[tokio::test]
async fn ft1_an_empty_list_answers_byte_for_byte_as_alpha_13() {
    let absent = Harness::start().await;
    let got_absent = ft1_answers(&absent).await;
    let empty = Harness::start_with(|o| o, |d| d.browser_origins = Some(Vec::new())).await;
    let got_empty = ft1_answers(&empty).await;
    let path = ft1_golden_path();
    if std::env::var_os("STRATUM_WRITE_FT1").is_some() {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("data dir");
        std::fs::write(&path, &got_absent).expect("write the pinned answers");
    }
    let pinned = std::fs::read_to_string(&path).expect("the pinned alpha.13 answers");
    // The stand-in controller (axum) dates its answers by the wall clock
    // and the gate relays that field as it is; nothing else is masked.
    let undated = |text: &str| -> String {
        text.split_inclusive('\n')
            .map(|line| {
                if line.starts_with("date: ") {
                    "date: <stand-in wall clock>\r\n"
                } else {
                    line
                }
            })
            .collect()
    };
    let pinned = undated(&pinned);
    assert_eq!(undated(&got_absent), pinned, "field absent: alpha.13 bytes");
    assert_eq!(undated(&got_empty), pinned, "field empty: alpha.13 bytes");
    assert_eq!(
        pinned.matches("date: ").count(),
        1,
        "one dated answer, the controller's"
    );
    // The corpus reached both upstreams, so the forwarded answers are in it.
    assert!(
        pinned.contains("HTTP/1.1 201 Created"),
        "a pod answer was relayed"
    );
    assert!(
        pinned.contains("{\"ok\":true}"),
        "a controller answer was relayed"
    );
}

// ------------------------------------------------------------ helpers

/// A gate whose directory lists [`FORUM`] and [`OTHER`].
async fn listed() -> Harness {
    listed_with(|o| o, |_| {}).await
}

async fn listed_with(
    opts: impl FnOnce(stratum_gate::GateOptions) -> stratum_gate::GateOptions,
    dir_change: impl FnOnce(&mut Dir),
) -> Harness {
    Harness::start_with(opts, |d| {
        d.browser_origins = Some(vec![FORUM.to_owned(), OTHER.to_owned()]);
        dir_change(d);
    })
    .await
}

fn all<'a>(r: &'a Reply, name: &str) -> Vec<&'a str> {
    r.headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
        .collect()
}

/// The CORS fields of an answer to a listed `origin` (FT17, FT23):
/// `Access-Control-Allow-Origin` naming it once, the exposed list once,
/// `Vary` once and naming `Origin` once, never credentials, never `*`.
#[track_caller]
fn assert_cors(r: &Reply, origin: &str) {
    assert_eq!(
        all(r, "access-control-allow-origin"),
        [origin],
        "one allow-origin naming the request's: {r:?}"
    );
    assert_eq!(
        all(r, "access-control-expose-headers"),
        [EXPOSED],
        "the exposed list: {r:?}"
    );
    assert_vary_origin(r);
    assert!(
        all(r, "access-control-allow-credentials").is_empty(),
        "never credentials: {r:?}"
    );
    assert!(
        all(r, "access-control-allow-methods").is_empty()
            && all(r, "access-control-allow-headers").is_empty(),
        "preflight fields only on a preflight: {r:?}"
    );
}

/// `Vary` appears once and names `Origin` once.
#[track_caller]
fn assert_vary_origin(r: &Reply) {
    let vary = all(r, "vary");
    assert_eq!(vary.len(), 1, "one Vary: {r:?}");
    let origin = vary[0]
        .split(',')
        .filter(|t| t.trim().eq_ignore_ascii_case("origin"))
        .count();
    assert_eq!(origin, 1, "Vary names Origin once: {r:?}");
}

/// No `Access-Control-*` field at all.
#[track_caller]
fn assert_no_access_control(r: &Reply) {
    assert!(
        !r.headers
            .iter()
            .any(|(n, _)| n.to_ascii_lowercase().starts_with("access-control-")),
        "no Access-Control field: {r:?}"
    );
}

/// No CORS field at all: no `Access-Control-*` and no `Vary`.
#[track_caller]
fn assert_no_cors(r: &Reply) {
    assert_no_access_control(r);
    assert!(all(r, "vary").is_empty(), "no Vary: {r:?}");
}

fn preflight_req(target: &str, origin: &str, method: &str, fields: Option<&str>) -> Vec<u8> {
    let mut r = format!(
        "OPTIONS {target} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nOrigin: {origin}\r\nAccess-Control-Request-Method: {method}\r\n"
    );
    if let Some(fields) = fields {
        write!(r, "Access-Control-Request-Headers: {fields}\r\n").expect("write to a string");
    }
    r.push_str("\r\n");
    r.into_bytes()
}

fn method_req(method: &str, target: &str, auth: Option<&str>) -> Vec<u8> {
    let mut r = format!("{method} {target} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n");
    if let Some(auth) = auth {
        write!(r, "Authorization: {auth}\r\n").expect("write to a string");
    }
    r.push_str("\r\n");
    r.into_bytes()
}

fn log_lines(h: &Harness) -> Vec<serde_json::Value> {
    h.log
        .text()
        .lines()
        .map(|l| serde_json::from_str(l).expect("a log line is json"))
        .collect()
}

fn last_line(h: &Harness) -> serde_json::Value {
    log_lines(h).pop().expect("a log line")
}

/// Leaves the gate holding its directory with the lease run out.
async fn run_out_the_lease(h: &Harness) {
    h.controller.stop().await;
    h.clock.advance(300);
}

/// The answer with every CORS field removed, for comparing with the
/// alpha.13 answer to the same request.
fn without_cors(r: &Reply) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let headers = r
        .headers
        .iter()
        .filter(|(n, _)| {
            let n = n.to_ascii_lowercase();
            !n.starts_with("access-control-") && n != "vary"
        })
        .cloned()
        .collect();
    (r.status, headers, r.body.clone())
}

// ------------------------------------------------------------ preflight

/// FT9: a listed origin's preflight to a pod path is answered by the gate:
/// 204, no body, the origin named, the pod methods, the request fields,
/// ten minutes, `Vary: Origin`, `nosniff`, `no-store`. Nothing reaches the
/// pod server or the controller. `Accept` may be asked for (the forum's
/// builder asked for it to be tolerated).
#[tokio::test]
async fn ft9_a_listed_origins_pod_preflight_is_answered_by_the_gate() {
    let h = listed().await;
    let target = format!("/pods/{}/notes/x.txt", pk(&h.a));
    for fields in [
        Some("authorization, content-type"),
        Some("Authorization,Content-Type,If-Match,If-None-Match,Range,Accept"),
        None,
    ] {
        let raw = send_raw(h.addr, &preflight_req(&target, FORUM, "PUT", fields)).await;
        let text = String::from_utf8(raw.clone()).expect("text");
        assert_eq!(
            text,
            format!(
                "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: {FORUM}\r\nAccess-Control-Allow-Methods: GET, HEAD, PUT, DELETE\r\nAccess-Control-Allow-Headers: Accept, Authorization, Content-Type, If-Match, If-None-Match, Range\r\nAccess-Control-Max-Age: 600\r\nVary: Origin\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
            ),
            "{fields:?}: the whole answer, byte for byte"
        );
    }
    // The other listed origin is named for its own preflight.
    let r = send(h.addr, &preflight_req(&target, OTHER, "GET", None)).await;
    assert_eq!(r.status, 204, "other listed origin");
    assert_eq!(
        r.header("access-control-allow-origin"),
        Some(OTHER),
        "its own origin"
    );
    assert_eq!(h.upstream.count(), 0, "nothing reached the pod server");
    assert!(
        h.controller.tenant_requests().is_empty(),
        "nor the controller"
    );
    assert_eq!(stratum_gate::PREFLIGHT_MAX_AGE_SECS, 600, "the constant");
}

/// FT9: a preflight on a kept-alive connection leaves it open, and the
/// signed request after it on the same connection is served.
#[tokio::test]
async fn ft9_a_preflight_keeps_the_connection_for_the_request_after_it() {
    let h = listed().await;
    let target = format!("/pods/{}/", pk(&h.a));
    let preflight = format!(
        "OPTIONS {target} HTTP/1.1\r\nHost: {HOST}\r\nOrigin: {FORUM}\r\nAccess-Control-Request-Method: GET\r\nAccess-Control-Request-Headers: authorization\r\n\r\n"
    );
    let get = format!(
        "GET {target} HTTP/1.1\r\nHost: {HOST}\r\nOrigin: {FORUM}\r\nConnection: close\r\nAuthorization: {}\r\n\r\n",
        sign(&h.a, "GET", &target, None, h.now())
    );
    let mut stream = TcpStream::connect(h.addr).await.expect("connect");
    stream
        .write_all(format!("{preflight}{get}").as_bytes())
        .await
        .expect("write");
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut raw))
        .await
        .expect("closed after the second answer")
        .expect("read");
    let text = String::from_utf8(raw).expect("text");
    let (first, second) = text.split_once("\r\n\r\n").expect("two answers");
    assert!(first.starts_with("HTTP/1.1 204 "), "{first}");
    assert!(!first.contains("Connection: close"), "kept alive: {first}");
    let second = parse_reply(second.as_bytes()).expect("second answer");
    assert_eq!(second.status, 201, "the signed request is served");
    assert_cors(&second, FORUM);
}

/// FT10: the admission routes' preflight lists `GET, HEAD, POST`.
#[tokio::test]
async fn ft10_an_admission_preflight_lists_get_head_post() {
    let h = listed().await;
    for name in ["notice", "redeem", "operation", "confirm"] {
        let target = format!("/api/v1/admission/{name}");
        let r = send(
            h.addr,
            &preflight_req(&target, FORUM, "POST", Some("authorization,content-type")),
        )
        .await;
        assert_eq!(r.status, 204, "{name}");
        assert_eq!(
            r.header("access-control-allow-methods"),
            Some("GET, HEAD, POST"),
            "{name}"
        );
        assert_eq!(
            r.header("access-control-allow-origin"),
            Some(FORUM),
            "{name}"
        );
    }
    assert!(
        h.controller.tenant_requests().is_empty(),
        "nothing forwarded"
    );
}

/// FT11: the preflight answer is the same for a member's pod, a suspended
/// owner's pod, an unknown key's pod and a path that names nothing, and
/// still with the lease run out: it is decided before the lease, the
/// method and membership.
#[tokio::test]
async fn ft11_a_preflight_is_the_same_for_every_pod_and_without_a_lease() {
    let h = listed().await;
    let b = pk(&h.b);
    apply(&h, |d| set_state(d, &b, "suspended")).await;
    let unknown = pk(&key(9));
    let targets = [
        format!("/pods/{}/", pk(&h.a)),
        format!("/pods/{b}/x"),
        format!("/pods/{unknown}/x"),
        format!("/pods/{}/no/such/thing", pk(&h.a)),
        format!("/pods/{}.acl", pk(&h.a)),
    ];
    let answer = |raw: Vec<u8>| String::from_utf8(raw).expect("text");
    let first = answer(send_raw(h.addr, &preflight_req(&targets[0], FORUM, "PUT", None)).await);
    for target in &targets {
        let got = answer(send_raw(h.addr, &preflight_req(target, FORUM, "PUT", None)).await);
        assert_eq!(got, first, "{target}");
    }
    run_out_the_lease(&h).await;
    for target in &targets {
        let got = answer(send_raw(h.addr, &preflight_req(target, FORUM, "PUT", None)).await);
        assert_eq!(got, first, "{target}, lease run out");
    }
    // A request that is not a preflight is refused for the lease.
    let r = send(h.addr, &get_req(&targets[0], None)).await;
    assert_eq!(r.status, 503, "lease run out for anything else");
    assert_eq!(h.upstream.count(), 0, "nothing forwarded");
}

/// FT12: a preflight asking for a method the route does not take, or for
/// a field outside the list, is 403 `preflight_refused` with no
/// `Access-Control-Allow-Origin`, so the browser goes no further.
#[tokio::test]
async fn ft12_a_preflight_for_another_method_or_field_is_refused() {
    let h = listed().await;
    let pod = format!("/pods/{}/x", pk(&h.a));
    let cases: [(&str, &str, Option<&str>); 7] = [
        (pod.as_str(), "PATCH", None),
        (pod.as_str(), "POST", Some("authorization")),
        (pod.as_str(), "OPTIONS", None),
        (pod.as_str(), "put", None),
        ("/api/v1/admission/redeem", "DELETE", None),
        (pod.as_str(), "PUT", Some("authorization, x-pod-admin-key")),
        (pod.as_str(), "GET", Some("cookie")),
    ];
    for (target, method, fields) in cases {
        let r = send(h.addr, &preflight_req(target, FORUM, method, fields)).await;
        assert_eq!(r.status, 403, "{target} {method} {fields:?}");
        assert_eq!(r.error_code(), "preflight_refused", "{method} {fields:?}");
        assert_no_access_control(&r);
        assert_eq!(all(&r, "vary"), ["Origin"], "Vary: Origin");
        assert_eq!(last_line(&h)["decision"], "preflight_refused", "logged");
    }
    // Two request-method fields: refused, not guessed at.
    let raw = format!(
        "OPTIONS {pod} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nOrigin: {FORUM}\r\nAccess-Control-Request-Method: GET\r\nAccess-Control-Request-Method: PUT\r\n\r\n"
    );
    let r = send(h.addr, raw.as_bytes()).await;
    assert_eq!(r.status, 403, "two methods");
    assert_eq!(r.error_code(), "preflight_refused", "two methods");
    assert_eq!(h.upstream.count(), 0, "nothing forwarded");
    assert!(
        h.controller.tenant_requests().is_empty(),
        "nothing forwarded"
    );
}

/// FT13: an unlisted origin's preflight is 403 `origin_refused`, as in
/// alpha.13, with no `Access-Control-*` field. A listed origin's
/// `OPTIONS` without `Access-Control-Request-Method` is no preflight: 405
/// with the route's `Allow` and the CORS fields.
#[tokio::test]
async fn ft13_unlisted_preflight_and_options_without_a_request_method() {
    let h = listed().await;
    let pod = format!("/pods/{}/x", pk(&h.a));
    for target in [pod.as_str(), "/api/v1/admission/notice"] {
        let r = send(h.addr, &preflight_req(target, STRANGER, "GET", None)).await;
        assert_eq!(r.status, 403, "{target}");
        assert_eq!(r.error_code(), "forbidden", "alpha.13's code");
        assert_eq!(last_line(&h)["decision"], "origin_refused", "{target}");
        assert!(
            last_line(&h).get("origin").is_none(),
            "an unlisted origin is not logged"
        );
        assert_no_access_control(&r);
    }
    for (target, allow) in [
        (pod.as_str(), "GET, HEAD, PUT, DELETE"),
        ("/api/v1/admission/notice", "GET, HEAD, POST"),
    ] {
        let raw = format!(
            "OPTIONS {target} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nOrigin: {FORUM}\r\n\r\n"
        );
        let r = send(h.addr, raw.as_bytes()).await;
        assert_eq!(r.status, 405, "{target}");
        assert_eq!(r.header("allow"), Some(allow), "{target}");
        assert_eq!(r.error_code(), "method_not_allowed", "{target}");
        assert_cors(&r, FORUM);
    }
    assert_eq!(h.upstream.count(), 0, "nothing forwarded");
}

/// FT13 (review FT-1, L6): an `Origin` is matched byte for byte against
/// the listed entries, which the shared rule keeps in the one form a
/// browser sends (FT2): a request `Origin` that differs from a listed one
/// in case, a trailing slash or dot, a port (even the default 443), the
/// scheme, or that is `null` or empty, is an unlisted origin. Its
/// preflight and its signed request are each 403 (`origin_refused`) with
/// no `Access-Control-*` field, and nothing is forwarded. The listed
/// origin itself, sent exactly, is matched.
#[tokio::test]
async fn ft13_an_origin_unlike_a_listed_one_in_any_byte_is_refused() {
    let h = listed().await;
    let target = format!("/pods/{}/", pk(&h.a));
    for origin in [
        "https://Forum.example",
        "HTTPS://forum.example",
        "https://FORUM.EXAMPLE",
        "https://forum.example/",
        "https://forum.example.",
        "https://forum.example:443",
        "https://forum.example:8443",
        "http://forum.example",
        "null",
        "",
    ] {
        let r = send(h.addr, &preflight_req(&target, origin, "GET", None)).await;
        assert_eq!(r.status, 403, "preflight from {origin:?}");
        assert_eq!(last_line(&h)["decision"], "origin_refused", "{origin:?}");
        assert_no_access_control(&r);
        let r = send(h.addr, &with_origin(&h.signed_get(&h.a, &target), origin)).await;
        assert_eq!(r.status, 403, "request from {origin:?}");
        assert_eq!(r.error_code(), "forbidden", "{origin:?}");
        assert_eq!(last_line(&h)["decision"], "origin_refused", "{origin:?}");
        assert_no_access_control(&r);
    }
    assert_eq!(h.upstream.count(), 0, "nothing forwarded");
    // The positive control: the listed origin, exactly.
    let r = send(h.addr, &preflight_req(&target, FORUM, "GET", None)).await;
    assert_eq!(r.status, 204, "the listed origin's preflight");
    let r = send(h.addr, &with_origin(&h.signed_get(&h.a, &target), FORUM)).await;
    assert_eq!(r.status, 201, "the listed origin's request is relayed");
    assert_cors(&r, FORUM);
    assert_eq!(h.upstream.count(), 1, "one forwarded");
}

/// FT14: a listed origin's preflight to the front page, under
/// `/_stratum`, to a tenant route or outside the allow-list gets the answer
/// alpha.13 gives that path, byte for byte, with no CORS field.
#[tokio::test]
async fn ft14_a_preflight_off_the_cors_routes_gets_alpha_13s_answer() {
    let on = listed().await;
    let off = Harness::start().await;
    for target in [
        "/",
        "/_stratum/assets/nothing",
        "/_stratum",
        "/api/v1/catalogue",
        "/api/v1/installations",
        "/api/v1/memory/grants",
        "/api/v1/sessions/attach",
        "/api/v1/admission/other",
        "/api/v1/members",
        "/elsewhere",
    ] {
        let raw = preflight_req(target, FORUM, "POST", None);
        let got = send_raw(on.addr, &raw).await;
        let want = send_raw(off.addr, &raw).await;
        assert_eq!(
            String::from_utf8_lossy(&got),
            String::from_utf8_lossy(&want),
            "{target}"
        );
        assert_no_cors(&parse_reply(&got).expect("reply"));
    }
}

/// FT15: on the proxy listener a listed origin is foreign: its preflight
/// is refused as alpha.13 refuses it there, with no CORS field.
#[tokio::test]
async fn ft15_a_preflight_on_the_proxy_listener_is_refused_as_before() {
    let proxy =
        |o: stratum_gate::GateOptions| o.with_proxy_listen("127.0.0.1:0".parse().expect("addr"));
    let on = listed_with(proxy, |_| {}).await;
    let off = Harness::start_with(proxy, |_| {}).await;
    let addr = |h: &Harness| h.gate.as_ref().expect("gate").proxy_addr().expect("proxy");
    for target in [
        format!("/pods/{}/x", pk(&on.a)),
        "/api/v1/admission/notice".to_owned(),
    ] {
        let raw = preflight_req(&target, FORUM, "GET", None);
        let got = send_raw(addr(&on), &raw).await;
        let want = send_raw(addr(&off), &raw).await;
        assert_eq!(
            String::from_utf8_lossy(&got),
            String::from_utf8_lossy(&want),
            "{target}"
        );
        let r = parse_reply(&got).expect("reply");
        assert_eq!(r.status, 403, "{target}");
        assert_no_cors(&r);
    }
}

/// FT16: without a directory a preflight is 503 `gate_unavailable`, as
/// every route, with no CORS field: the gate cannot know the list.
#[tokio::test]
async fn ft16_without_a_directory_a_preflight_is_503() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let upstream = Upstream::start().await;
    let clock = stratum_gate::ManualClock::new(T0);
    let log = LogCapture::default();
    let gate = stratum_gate::start(options(&upstream, tmp.path(), &clock, &log))
        .await
        .expect("gate starts");
    let target = format!("/pods/{}/x", pk(&key(1)));
    let r = send(
        gate.local_addr(),
        &preflight_req(&target, FORUM, "GET", None),
    )
    .await;
    assert_eq!(r.status, 503, "no directory");
    assert_eq!(r.error_code(), "gate_unavailable", "code");
    assert_no_cors(&r);
    gate.shutdown().await;
}

// ----------------------------------------------- answers to a listed origin

/// Builds a request for a harness: signed requests are signed afresh for
/// each.
type Make = Box<dyn Fn(&Harness) -> Vec<u8>>;

/// FT17, FT24: a member's signed `GET` from a listed origin is forwarded and
/// relayed with the CORS fields. The pod server's own `Access-Control-*`
/// fields and cookie are dropped; `Origin` is not forwarded.
#[tokio::test]
async fn ft17_a_members_get_from_a_listed_origin_is_relayed_with_cors_fields() {
    let h = listed().await;
    let target = format!("/pods/{}/", pk(&h.a));
    let r = send(h.addr, &with_origin(&h.signed_get(&h.a, &target), FORUM)).await;
    assert_eq!(r.status, 201, "relayed");
    assert_eq!(r.header("etag"), Some("\"abc\""), "relayed field");
    assert_eq!(r.body, b"ok", "body");
    assert!(r.header("set-cookie").is_none(), "cookie dropped");
    assert!(r.header("x-pod").is_none(), "unlisted field dropped");
    assert_cors(&r, FORUM);
    assert_eq!(r.header("cache-control"), Some("no-store"), "confined");
    let sent = h.upstream.last().head.to_ascii_lowercase();
    assert!(!sent.contains("origin:"), "Origin is not forwarded: {sent}");
    assert_eq!(last_line(&h)["origin"], FORUM, "logged");
}

/// FT17: a relayed `Vary` is merged with `Origin`, never doubled.
#[tokio::test]
async fn ft17_a_relayed_vary_is_merged_with_origin() {
    let h = listed().await;
    let target = format!("/pods/{}/x", pk(&h.a));
    for (upstream_vary, want) in [
        ("Vary: Accept\r\n", "Accept, Origin"),
        ("Vary: Accept, origin\r\n", "Accept, origin"),
        (
            "Vary: Accept\r\nVary: Accept-Encoding\r\n",
            "Accept, Accept-Encoding, Origin",
        ),
        ("Vary: *\r\n", "*"),
        ("", "Origin"),
    ] {
        h.upstream.set(Behaviour::Respond(
            format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n{upstream_vary}Content-Length: 2\r\n\r\nok")
                .into_bytes(),
        ));
        let raw = get_req(
            &target,
            Some(&sign_nonce(&h.a, "GET", &target, None, h.now())),
        );
        let r = send(h.addr, &with_origin(&raw, FORUM)).await;
        assert_eq!(r.status, 200, "{upstream_vary:?}");
        assert_eq!(all(&r, "vary"), [want], "{upstream_vary:?}");
        assert_eq!(
            r.header("access-control-allow-origin"),
            Some(FORUM),
            "{upstream_vary:?}"
        );
    }
}

/// FT18: `PUT`, `DELETE` and `HEAD` from a listed origin behave as `GET`,
/// with alpha.13's decisions: the body limit and replay still apply.
#[tokio::test]
async fn ft18_put_delete_and_head_from_a_listed_origin() {
    let h = listed().await;
    let file = format!("/pods/{}/notes/x.txt", pk(&h.a));
    let put = with_origin(&h.signed_put(&h.a, &file, b"hello"), FORUM);
    let r = send(h.addr, &put).await;
    assert_eq!(r.status, 201, "PUT relayed");
    assert_cors(&r, FORUM);
    assert_eq!(h.upstream.last().body, b"hello", "body forwarded");
    let again = send(h.addr, &put).await;
    assert_eq!(again.status, 401, "replay refused");
    assert_cors(&again, FORUM);
    let delete = method_req(
        "DELETE",
        &file,
        Some(&sign_nonce(&h.a, "DELETE", &file, None, h.now())),
    );
    let r = send(h.addr, &with_origin(&delete, FORUM)).await;
    assert_eq!(r.status, 201, "DELETE relayed");
    assert_cors(&r, FORUM);
    let head = method_req(
        "HEAD",
        &file,
        Some(&sign_nonce(&h.a, "HEAD", &file, None, h.now())),
    );
    let r = send(h.addr, &with_origin(&head, FORUM)).await;
    assert_eq!(r.status, 201, "HEAD relayed");
    assert_cors(&r, FORUM);
    assert_eq!(h.upstream.count(), 3, "three forwarded");
}

/// FT19: every gate refusal made once the request is a CORS route, while
/// the directory lists the `Origin`, carries the CORS fields; status,
/// fields and body are otherwise alpha.13's answer to the same request.
#[tokio::test]
async fn ft19_refusals_on_a_cors_route_carry_the_cors_fields() {
    let changes = |d: &mut Dir| {
        let b = pk(&key(2));
        set_state(d, &b, "suspended");
        d.over_quota.push(pk(&key(1)));
    };
    let on = listed_with(|o| o, changes).await;
    let off = Harness::start_with(|o| o, changes).await;
    let (a, b, c) = (pk(&on.a), pk(&on.b), pk(&on.c));
    let big = vec![b'x'; 2000];
    let cases: Vec<(&str, u16, Make)> = vec![
        (
            "path shape",
            400,
            Box::new(move |_| get_req(&format!("/pods/{a}/%41"), None)),
        ),
        ("unsigned", 401, {
            let a = pk(&key(1));
            Box::new(move |_| get_req(&format!("/pods/{a}/x"), None))
        }),
        ("malformed authorization", 401, {
            let a = pk(&key(1));
            Box::new(move |_| get_req(&format!("/pods/{a}/x"), Some("Nostr !!")))
        }),
        ("non-member", 403, {
            let a = pk(&key(1));
            Box::new(move |h: &Harness| h.signed_get(&h.c, &format!("/pods/{a}/x")))
        }),
        ("suspended requester", 403, {
            let b = b.clone();
            Box::new(move |h: &Harness| h.signed_get(&h.b, &format!("/pods/{b}/x")))
        }),
        ("owner not a member", 404, {
            let c = c.clone();
            Box::new(move |h: &Harness| h.signed_get(&h.a, &format!("/pods/{c}/x")))
        }),
        ("method", 405, {
            let a = pk(&key(1));
            Box::new(move |_| method_req("POST", &format!("/pods/{a}/x"), None))
        }),
        ("root ACL delete", 405, {
            let a = pk(&key(1));
            Box::new(move |_| method_req("DELETE", &format!("/pods/{a}.acl"), None))
        }),
        ("too large", 413, {
            // 413 is decided on the head, before the quota test.
            let target = format!("/pods/{}/x", pk(&key(1)));
            Box::new(move |h: &Harness| {
                let auth = sign_nonce(&key(1), "PUT", &target, Some(&big), h.now());
                put_req(&target, &auth, &big)
            })
        }),
        ("over quota", 507, {
            let a = pk(&key(1));
            Box::new(move |h: &Harness| h.signed_put(&h.a, &format!("/pods/{a}/x"), b"hi"))
        }),
        (
            "admission body too large",
            413,
            Box::new(|_| {
                format!(
                "POST /api/v1/admission/redeem HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                64 * 1024 + 1
            )
            .into_bytes()
            }),
        ),
        (
            "admission method",
            405,
            Box::new(|_| method_req("DELETE", "/api/v1/admission/notice", None)),
        ),
    ];
    for (name, status, make) in &cases {
        let got = send(on.addr, &with_origin(&make(&on), FORUM)).await;
        let want = send(off.addr, &make(&off)).await;
        assert_eq!(got.status, *status, "{name}: {got:?}");
        assert_cors(&got, FORUM);
        assert_eq!(
            without_cors(&got),
            without_cors(&want),
            "{name}: alpha.13's answer"
        );
        if *status == 401 {
            assert_eq!(got.header("www-authenticate"), Some("Nostr"), "{name}");
        }
    }
    assert_eq!(on.upstream.count(), 0, "nothing forwarded");
    assert!(
        on.controller.tenant_requests().is_empty(),
        "nothing forwarded"
    );
}

/// FT19: refusals made before the request is classified (grammar, a path
/// outside the allow-list, an admission name not served) carry no CORS
/// field; without a directory see FT16.
#[tokio::test]
async fn ft19_refusals_before_classification_carry_no_cors_field() {
    let on = listed().await;
    let r = send(on.addr, &with_origin(&get_req("/elsewhere", None), FORUM)).await;
    assert_eq!(r.status, 404, "outside the allow-list");
    assert_no_cors(&r);
    let grammar = format!(
        "GET /pods/{} HTTP/1.0\r\nHost: {HOST}\r\nOrigin: {FORUM}\r\n\r\n",
        pk(&on.a)
    );
    let r = send(on.addr, grammar.as_bytes()).await;
    assert_eq!(r.status, 400, "grammar");
    assert_no_cors(&r);
    let r = send(
        on.addr,
        &with_origin(&get_req("/api/v1/admission/other", None), FORUM),
    )
    .await;
    assert_eq!(r.status, 404, "an admission name not served");
    assert_no_cors(&r);
}

/// FT19: 429 with `Retry-After`, 408 and the lease's 503 carry the CORS
/// fields too.
#[tokio::test]
async fn ft19_rate_limit_timeout_and_lease_refusals_carry_the_cors_fields() {
    let one = stratum_gate::PodRateLimits {
        per_principal_rate: 1,
        per_principal_burst: 1,
        app_keys_rate: 1,
        app_keys_burst: 1,
        node_rate: 1,
        node_burst: 1,
    };
    let h = listed_with(
        |o| o.with_pod_rate_limits(Some(one)),
        |d| d.admission_per_minute = 1,
    )
    .await;
    let target = format!("/pods/{}/x", pk(&h.a));
    let get = || {
        get_req(
            &target,
            Some(&sign_nonce(&h.a, "GET", &target, None, h.now())),
        )
    };
    assert_eq!(
        send(h.addr, &with_origin(&get(), FORUM)).await.status,
        201,
        "first"
    );
    let r = send(h.addr, &with_origin(&get(), FORUM)).await;
    assert_eq!(r.status, 429, "pod bucket empty");
    assert!(r.header("retry-after").is_some(), "Retry-After");
    assert_cors(&r, FORUM);

    let notice = with_origin(&get_req("/api/v1/admission/notice", None), FORUM);
    assert_eq!(send(h.addr, &notice).await.status, 200, "first notice");
    let r = send(h.addr, &notice).await;
    assert_eq!(r.status, 429, "admission bucket empty");
    assert_eq!(r.error_code(), "too_many_requests", "admission code");
    assert!(r.header("retry-after").is_some(), "Retry-After");
    assert_cors(&r, FORUM);

    // A pod body that stalls is 408, on a gate whose buckets are full.
    let slow = listed_with(
        |o| o.with_read_timeouts(Duration::from_secs(10), Duration::from_millis(300)),
        |_| {},
    )
    .await;
    let file = format!("/pods/{}/y", pk(&slow.b));
    let auth = sign_nonce(&slow.b, "PUT", &file, Some(b"0123456789"), slow.now());
    let raw = format!(
        "PUT {file} HTTP/1.1\r\nHost: {HOST}\r\nOrigin: {FORUM}\r\nAuthorization: {auth}\r\nContent-Length: 10\r\n\r\n01234"
    );
    let mut s = TcpStream::connect(slow.addr).await.expect("connect");
    s.write_all(raw.as_bytes()).await.expect("write");
    let mut buf = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut buf))
        .await
        .expect("closed")
        .expect("read");
    let r = parse_reply(&buf).expect("a 408");
    assert_eq!(r.status, 408, "stalled body");
    assert_cors(&r, FORUM);

    run_out_the_lease(&h).await;
    let r = send(h.addr, &with_origin(&get(), FORUM)).await;
    assert_eq!(r.status, 503, "lease run out");
    assert_eq!(r.error_code(), "gate_unavailable", "code");
    assert_cors(&r, FORUM);
}

/// FT20: the unsigned profile read from a listed origin is served as in
/// alpha.13 plus the CORS fields; its refusals carry them too; any other
/// unsigned read is 401.
#[tokio::test]
async fn ft20_the_profile_read_from_a_listed_origin() {
    let h = listed().await;
    let card = stratum_node_core::profile_card(
        &stratum_node_core::DidNostr::from_hex(&pk(&h.a)).expect("a key"),
    )
    .into_bytes();
    h.upstream.set(Behaviour::Respond(
        [
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/ld+json\r\nETag: \"c1\"\r\nContent-Length: {}\r\n\r\n",
                card.len()
            )
            .into_bytes(),
            card.clone(),
        ]
        .concat(),
    ));
    let target = format!("/pods/{}/profile/card.jsonld", pk(&h.a));
    let r = send(h.addr, &with_origin(&get_req(&target, None), FORUM)).await;
    assert_eq!(r.status, 200, "served");
    assert_eq!(r.body, card, "the card");
    assert_eq!(r.header("etag"), Some("\"c1\""), "ETag");
    assert_cors(&r, FORUM);
    // The same read with no Origin: alpha.13's seven fields, plus Vary.
    let plain = send(h.addr, &get_req(&target, None)).await;
    assert_eq!(plain.status, 200, "served");
    assert_eq!(all(&plain, "vary"), ["Origin"], "Vary only");
    assert!(
        plain.header("access-control-allow-origin").is_none(),
        "no allow-origin"
    );

    let stranger = format!("/pods/{}/profile/card.jsonld", pk(&h.c));
    let r = send(h.addr, &with_origin(&get_req(&stranger, None), FORUM)).await;
    assert_eq!(r.status, 404, "not a member's card");
    assert_cors(&r, FORUM);
    let other = format!("/pods/{}/profile/other", pk(&h.a));
    let r = send(h.addr, &with_origin(&get_req(&other, None), FORUM)).await;
    assert_eq!(r.status, 401, "no other unsigned read");
    assert_cors(&r, FORUM);
    run_out_the_lease(&h).await;
    let r = send(h.addr, &with_origin(&get_req(&target, None), FORUM)).await;
    assert_eq!(r.status, 503, "lease run out");
    assert_cors(&r, FORUM);
}

/// FT21: a non-member's signed request from a listed origin is 403 at
/// decision 6 with the CORS fields, and nothing is forwarded.
#[tokio::test]
async fn ft21_a_non_member_from_a_listed_origin_is_403_with_cors_fields() {
    let h = listed().await;
    let target = format!("/pods/{}/", pk(&h.c));
    let r = send(h.addr, &with_origin(&h.signed_get(&h.c, &target), FORUM)).await;
    assert_eq!(r.status, 403, "decision 6");
    assert_eq!(r.error_code(), "forbidden", "code");
    assert_eq!(last_line(&h)["decision"], "not_member", "decision");
    assert_cors(&r, FORUM);
    assert_eq!(h.upstream.count(), 0, "nothing forwarded");
}

/// FT22: a request signed for `<listed origin><path>` rather than
/// `<canonical origin><path>` is 401 and nothing is forwarded.
#[tokio::test]
async fn ft22_a_signature_over_the_listed_origin_is_refused() {
    let h = listed().await;
    let target = format!("/pods/{}/", pk(&h.a));
    let auth =
        h.a.sign_request(
            &ExpectedRequest::new("GET", &format!("{FORUM}{target}"), None),
            UnixTime::from_secs(h.now()),
            &[7u8; 32],
        )
        .expect("sign");
    let r = send(h.addr, &with_origin(&get_req(&target, Some(&auth)), FORUM)).await;
    assert_eq!(r.status, 401, "wrong URL");
    assert_eq!(last_line(&h)["decision"], "bad_signature", "decision");
    assert_cors(&r, FORUM);
    assert_eq!(h.upstream.count(), 0, "nothing forwarded");
}

/// FT23: `Access-Control-Allow-Credentials` never appears, and
/// `Access-Control-Allow-Origin` only ever names the request's own listed
/// origin: never `*`, never another listed one, never an unlisted one.
#[tokio::test]
async fn ft23_never_credentials_never_a_wildcard_never_another_origin() {
    let h = listed().await;
    let target = format!("/pods/{}/", pk(&h.a));
    let mut answers = Vec::new();
    for origin in [FORUM, OTHER, STRANGER, ORIGIN, "null", "*"] {
        answers.push((
            origin,
            send(h.addr, &with_origin(&h.signed_get(&h.a, &target), origin)).await,
        ));
        answers.push((
            origin,
            send(h.addr, &preflight_req(&target, origin, "GET", None)).await,
        ));
        answers.push((
            origin,
            send(
                h.addr,
                &with_origin(&get_req("/api/v1/admission/notice", None), origin),
            )
            .await,
        ));
    }
    for (origin, r) in &answers {
        assert!(
            r.header("access-control-allow-credentials").is_none(),
            "{origin}: {r:?}"
        );
        let allowed = all(r, "access-control-allow-origin");
        if [FORUM, OTHER].contains(origin) {
            assert_eq!(allowed, [*origin], "{origin}");
        } else {
            assert!(allowed.is_empty(), "{origin}: {r:?}");
        }
    }
}

/// FT25: every answer on a CORS route carries `Vary: Origin` while an
/// origin is listed, with or without `Origin`; answers on other routes
/// carry no new field when no listed origin is sent.
#[tokio::test]
async fn ft25_vary_on_cors_routes_and_nothing_new_elsewhere() {
    let on = listed().await;
    let off = Harness::start().await;
    let pod = format!("/pods/{}/", pk(&on.a));
    for origin in [None, Some(ORIGIN)] {
        let mut raw = get_req(&pod, Some(&sign_nonce(&on.a, "GET", &pod, None, on.now())));
        if let Some(origin) = origin {
            raw = with_origin(&raw, origin);
        }
        let r = send(on.addr, &raw).await;
        assert_eq!(r.status, 201, "{origin:?}");
        assert_eq!(all(&r, "vary"), ["Origin"], "{origin:?}");
        assert_no_access_control(&r);
        let r = send(on.addr, &get_req("/api/v1/admission/notice", None)).await;
        assert_eq!(all(&r, "vary"), ["Origin"], "notice {origin:?}");
        assert_no_access_control(&r);
    }
    // Off the CORS routes: byte for byte the feature-off answer.
    for (target, origin) in [
        ("/_stratum/nothing", None),
        ("/elsewhere", None),
        ("/api/v1/catalogue", None),
        ("/api/v1/catalogue", Some(ORIGIN)),
        ("/api/v1/catalogue", Some(STRANGER)),
    ] {
        let mut raw = get_req(target, None);
        if let Some(origin) = origin {
            raw = with_origin(&raw, origin);
        }
        let got = send_raw(on.addr, &raw).await;
        let want = send_raw(off.addr, &raw).await;
        assert_eq!(
            String::from_utf8_lossy(&got),
            String::from_utf8_lossy(&want),
            "{target} {origin:?}"
        );
    }
    let page_on = send(on.addr, &get_req("/", None)).await;
    let page_off = send(off.addr, &get_req("/", None)).await;
    assert_eq!(page_on.status, 200, "page");
    assert_eq!(
        page_on.headers, page_off.headers,
        "the page's fields are unchanged"
    );
}

/// FT26: a listed origin on a tenant route, the front page or an asset is
/// 403 `origin_refused`, as any foreign origin in alpha.13.
#[tokio::test]
async fn ft26_a_listed_origin_off_the_cors_routes_is_refused() {
    let h = listed().await;
    let page = send(h.addr, &get_req("/", None)).await;
    let body = String::from_utf8(page.body.clone()).expect("page");
    let start = body.find("/_stratum/assets/").expect("an asset URL");
    let end = start + body[start..].find('"').expect("quoted");
    let asset = body[start..end].to_owned();
    let tenant = "/api/v1/installations";
    let auth = sign(&h.a, "GET", tenant, None, h.now());
    for raw in [
        get_req("/", None),
        get_req(&asset, None),
        get_req("/api/v1/catalogue", None),
        get_req(tenant, Some(&auth)),
    ] {
        let r = send(h.addr, &with_origin(&raw, FORUM)).await;
        assert_eq!(r.status, 403, "{}", String::from_utf8_lossy(&raw));
        assert_eq!(r.error_code(), "forbidden", "alpha.13's code");
        assert_eq!(last_line(&h)["decision"], "origin_refused", "decision");
        assert_eq!(
            last_line(&h)["origin"],
            FORUM,
            "the listed origin is logged"
        );
        assert_no_cors(&r);
    }
    assert!(
        h.controller.tenant_requests().is_empty(),
        "nothing forwarded"
    );
}

/// FT27: the log records preflights with their route class and decision,
/// and the `Origin` of every request from a listed origin; never an
/// `Authorization` value, a query or a body.
#[tokio::test]
async fn ft27_the_log_records_preflights_and_the_listed_origin() {
    let h = listed().await;
    let pod = format!("/pods/{}/x", pk(&h.a));
    send(h.addr, &preflight_req(&pod, FORUM, "PUT", None)).await;
    let line = last_line(&h);
    assert_eq!(line["decision"], "preflight", "decision");
    assert_eq!(line["route"], "pod", "route class");
    assert_eq!(line["status"], 204, "status");
    assert_eq!(line["origin"], FORUM, "origin");
    assert_eq!(line["method"], "OPTIONS", "method");
    assert!(line["requester"].is_null(), "no requester");
    send(
        h.addr,
        &preflight_req("/api/v1/admission/redeem", OTHER, "PATCH", None),
    )
    .await;
    let line = last_line(&h);
    assert_eq!(line["decision"], "preflight_refused", "decision");
    assert_eq!(line["route"], "admission", "route class");
    assert_eq!(line["origin"], OTHER, "origin");
    let query = format!("{pod}?secret=1");
    let auth = sign(&h.a, "GET", &query, None, h.now());
    send(h.addr, &with_origin(&get_req(&query, Some(&auth)), FORUM)).await;
    let line = last_line(&h);
    assert_eq!(line["decision"], "forwarded", "forwarded");
    assert_eq!(line["origin"], FORUM, "origin");
    send(h.addr, &h.signed_get(&h.a, &pod)).await;
    assert!(last_line(&h).get("origin").is_none(), "no Origin, no key");
    let text = h.log.text();
    assert!(!text.contains("Nostr "), "no Authorization value");
    assert!(!text.contains("secret"), "no query");
}

/// FT28: the gate forwards only `GET`, `HEAD`, `PUT` and `DELETE` on pod
/// paths: `POST` and `PATCH`, signed or not, with no `Origin`, the
/// canonical one or a listed one, are 405; an unlisted origin is 403 first;
/// `DELETE` of the root ACL stays 405.
#[tokio::test]
async fn ft28_post_and_patch_to_a_pod_stay_405() {
    let h = listed().await;
    let target = format!("/pods/{}/x", pk(&h.a));
    for method in ["POST", "PATCH"] {
        for origin in [None, Some(ORIGIN), Some(FORUM)] {
            for signed in [false, true] {
                let auth = signed.then(|| sign_nonce(&h.a, method, &target, None, h.now()));
                let mut raw = method_req(method, &target, auth.as_deref());
                if let Some(origin) = origin {
                    raw = with_origin(&raw, origin);
                }
                let r = send(h.addr, &raw).await;
                assert_eq!(r.status, 405, "{method} {origin:?} {signed}");
                assert_eq!(
                    r.header("allow"),
                    Some("GET, HEAD, PUT, DELETE"),
                    "{method}"
                );
            }
        }
        let r = send(
            h.addr,
            &with_origin(&method_req(method, &target, None), STRANGER),
        )
        .await;
        assert_eq!(r.status, 403, "{method}, unlisted origin");
    }
    let acl = format!("/pods/{}.acl", pk(&h.a));
    let auth = sign(&h.a, "DELETE", &acl, None, h.now());
    let r = send(
        h.addr,
        &with_origin(&method_req("DELETE", &acl, Some(&auth)), FORUM),
    )
    .await;
    assert_eq!(r.status, 405, "root ACL");
    assert_eq!(h.upstream.count(), 0, "nothing forwarded");
}

// ------------------------------------------------------- the directory

/// Polls a preflight until it is answered `status`, within five seconds.
async fn preflight_becomes(h: &Harness, origin: &str, status: u16) {
    let target = format!("/pods/{}/x", pk(&h.a));
    for _ in 0..250 {
        if send(h.addr, &preflight_req(&target, origin, "GET", None))
            .await
            .status
            == status
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{origin}'s preflight never became {status}");
}

/// FT6 (gate half): a new list in the directory takes effect without a
/// restart: a newly listed origin's preflight is answered 204 and a removed
/// one's is refused 403.
#[tokio::test]
async fn ft6_a_changed_list_reaches_the_gate_without_a_restart() {
    let h = listed().await;
    let new = "https://new.example";
    preflight_becomes(&h, new, 403).await;
    apply(&h, |d| {
        d.browser_origins = Some(vec![new.to_owned(), OTHER.to_owned()]);
    })
    .await;
    preflight_becomes(&h, new, 204).await;
    preflight_becomes(&h, FORUM, 403).await;
    apply(&h, |d| d.browser_origins = Some(Vec::new())).await;
    preflight_becomes(&h, new, 403).await;
}

/// FT7 (gate half): an answer whose `browser_origins` holds a malformed
/// entry is refused whole; the gate keeps serving the directory it held,
/// so neither the list nor a member change in the same answer applies.
#[tokio::test]
async fn ft7_a_malformed_list_is_refused_whole_and_the_held_directory_kept() {
    let h = listed().await;
    let c = pk(&h.c);
    let target = format!("/pods/{c}/");
    h.controller.update(|d| {
        d.rev += 1;
        d.browser_origins = Some(vec!["http://forum.example".to_owned()]);
        d.members.push((c.clone(), "active"));
    });
    // Give the gate time to fetch and refuse the answer.
    let since = h.controller.queries().len();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        h.controller.queries().len() > since,
        "the gate polled again"
    );
    let r = send(h.addr, &preflight_req(&target, FORUM, "GET", None)).await;
    assert_eq!(r.status, 204, "the held list still serves");
    let r = send(h.addr, &h.signed_get(&h.c, &target)).await;
    assert_eq!(r.status, 403, "the member change was not applied");
    h.controller.update(|d| {
        d.rev += 1;
        d.browser_origins = Some(vec![FORUM.to_owned()]);
    });
    for _ in 0..250 {
        if send(h.addr, &h.signed_get(&h.c, &target)).await.status != 403 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the corrected answer was never applied");
}

// --------------------------------------------------- interoperability

/// A token built as the forum's `create_nip98_token_with_signer` builds it
/// (nostr-rust-forum 11e7ba2c,
/// `crates/nostr-bbs-client-core/src/auth/nip98.rs:150-197`): kind 27235;
/// tags `u`, `method`, `nonce` (`<milliseconds>-<counter>`), then
/// `payload` only with a body; empty content; the event serialised with
/// the fields in its struct's order; standard base64 with padding.
fn forum_token(
    key: &NostrSecretKey,
    url: &str,
    method: &str,
    body: Option<&[u8]>,
    at: u64,
    counter: u64,
) -> String {
    let mut event = UnsignedEvent::new(27235, UnixTime::from_secs(at))
        .with_tag(["u", url])
        .with_tag(["method", method])
        .with_tag(["nonce".to_owned(), format!("{}-{counter}", at * 1000 + 417)]);
    if let Some(body) = body {
        event = event.with_tag(["payload".to_owned(), Sha256Digest::of(body).to_hex()]);
    }
    let aux = [u8::try_from(counter).expect("a small counter"); 32];
    let signed = key.sign_event(&event, &aux).expect("sign");
    // The forum serialises its event struct, whose fields are in this
    // order; `json!` would sort them.
    let json = format!(
        r#"{{"id":"{}","pubkey":"{}","created_at":{at},"kind":27235,"tags":{},"content":"","sig":"{}"}}"#,
        signed.id().to_hex(),
        key.public().to_hex(),
        serde_json::to_string(signed.tags()).expect("tags"),
        hex::encode(signed.signature()),
    );
    base64::engine::general_purpose::STANDARD.encode(json)
}

fn ft70_fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/ft70-forum-nip98.json")
}

/// FT70: tokens shaped exactly as the forum builds them are accepted for a
/// member's `GET` of their pod root and `PUT` with a body. The tokens are
/// checked in as test data (`STRATUM_WRITE_FT70=1` rewrites them); they were
/// reconstructed from the builder's source, not captured from a browser.
#[tokio::test]
async fn ft70_a_forum_built_token_is_accepted() {
    let h = listed().await;
    let root = format!("/pods/{}/", pk(&h.a));
    let file = format!("/pods/{}/forum/upload.txt", pk(&h.a));
    let body = b"from the forum";
    let path = ft70_fixture_path();
    if std::env::var_os("STRATUM_WRITE_FT70").is_some() {
        let fixture = serde_json::json!({
            "source": "reconstructed from nostr-rust-forum 11e7ba2c, crates/nostr-bbs-client-core/src/auth/nip98.rs:150-197 (create_nip98_token_with_signer); not captured from a browser",
            "signer_secret_hex": "01".repeat(32),
            "created_at": T0,
            "get": {"url": format!("{ORIGIN}{root}"), "authorization": format!("Nostr {}", forum_token(&h.a, &format!("{ORIGIN}{root}"), "GET", None, T0, 1))},
            "put": {"url": format!("{ORIGIN}{file}"), "body": String::from_utf8_lossy(body), "authorization": format!("Nostr {}", forum_token(&h.a, &format!("{ORIGIN}{file}"), "PUT", Some(body), T0, 2))},
        });
        std::fs::write(
            &path,
            format!(
                "{}\n",
                serde_json::to_string_pretty(&fixture).expect("json")
            ),
        )
        .expect("write the fixture");
    }
    let fixture: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).expect("the fixture")).expect("json");
    assert_eq!(fixture["created_at"], T0, "signed at the harness clock");
    let get_auth = fixture["get"]["authorization"].as_str().expect("token");
    let put_auth = fixture["put"]["authorization"].as_str().expect("token");
    // The fixture has the forum's shape.
    for (auth, tags) in [
        (get_auth, vec!["u", "method", "nonce"]),
        (put_auth, vec!["u", "method", "nonce", "payload"]),
    ] {
        let b64 = auth.strip_prefix("Nostr ").expect("scheme");
        let json = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .expect("standard base64");
        let text = String::from_utf8(json).expect("utf-8");
        let keys: Vec<usize> = [
            "\"id\"",
            "\"pubkey\"",
            "\"created_at\"",
            "\"kind\"",
            "\"tags\"",
            "\"content\"",
            "\"sig\"",
        ]
        .iter()
        .map(|k| text.find(k).expect("field"))
        .collect();
        assert!(
            keys.windows(2).all(|w| w[0] < w[1]),
            "the forum's field order: {text}"
        );
        let event: serde_json::Value = serde_json::from_str(&text).expect("event");
        let names: Vec<&str> = event["tags"]
            .as_array()
            .expect("tags")
            .iter()
            .map(|t| t[0].as_str().expect("name"))
            .collect();
        assert_eq!(names, tags, "the forum's tags");
        let nonce = event["tags"][2][1].as_str().expect("nonce");
        assert!(
            nonce
                .split_once('-')
                .is_some_and(|(ms, n)| ms.parse::<u64>().is_ok() && n.parse::<u64>().is_ok()),
            "<ms>-<counter>: {nonce}"
        );
    }
    let r = send(h.addr, &with_origin(&get_req(&root, Some(get_auth)), FORUM)).await;
    assert_eq!(r.status, 201, "the forum's GET is accepted: {r:?}");
    assert!(
        h.upstream.last().head.contains(get_auth),
        "forwarded unchanged"
    );
    let r = send(h.addr, &with_origin(&put_req(&file, put_auth, body), FORUM)).await;
    assert_eq!(r.status, 201, "the forum's PUT is accepted: {r:?}");
    assert_eq!(h.upstream.last().body, body, "body forwarded");
    assert_cors(&r, FORUM);
}

/// FT71: the unsigned admission notice from a listed origin is forwarded
/// and relayed with the CORS fields (the controller's own CORS field and
/// cookie dropped); `redeem`, `operation` and `confirm` refused by the
/// controller with 401 are relayed with the CORS fields and
/// `WWW-Authenticate`.
#[tokio::test]
async fn ft71_admission_answers_to_a_listed_origin_carry_cors_fields() {
    let h = listed().await;
    let r = send(
        h.addr,
        &with_origin(&get_req("/api/v1/admission/notice", None), FORUM),
    )
    .await;
    assert_eq!(r.status, 200, "forwarded");
    assert_eq!(r.body, br#"{"ok":true}"#, "the controller's answer");
    assert!(r.header("set-cookie").is_none(), "cookie dropped");
    assert_cors(&r, FORUM);
    let sent = &h.controller.tenant_requests()[0];
    assert!(
        !sent
            .headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("origin")),
        "Origin is not forwarded"
    );
    h.controller.set_tenant_answer(Some(TenantAnswer {
        status: 401,
        headers: vec![
            ("content-type", "application/json"),
            ("www-authenticate", "Nostr"),
            ("access-control-allow-origin", "*"),
        ],
        body: r#"{"error":{"code":"unauthorized","message":"signed request required"}}"#,
    }));
    for name in ["redeem", "operation", "confirm"] {
        let raw = format!(
            "POST /api/v1/admission/{name} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nOrigin: {FORUM}\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}"
        );
        let r = send(h.addr, raw.as_bytes()).await;
        assert_eq!(r.status, 401, "{name}");
        assert_eq!(r.header("www-authenticate"), Some("Nostr"), "{name}");
        assert_eq!(r.error_code(), "unauthorized", "{name}");
        assert_cors(&r, FORUM);
    }
}

/// FT76 (review FT-1, L4): a preflight allows only the request fields the
/// route class takes. A pod path allows `Accept, Authorization,
/// Content-Type, If-Match, If-None-Match, Range`; an admission route and
/// the steward route, which forward only `Authorization`, `Content-Type`
/// and `Content-Length`, allow `Accept, Authorization, Content-Type`
/// (`Accept` because a browser asks for it, D2), and refuse a preflight
/// that asks for `If-Match`, `If-None-Match` or `Range`.
#[tokio::test]
async fn ft76_a_preflight_allows_only_the_fields_its_route_takes() {
    let h = listed().await;
    let pod = format!("/pods/{}/x", pk(&h.a));
    let r = send(
        h.addr,
        &preflight_req(&pod, FORUM, "PUT", Some("if-match, range, accept")),
    )
    .await;
    assert_eq!(r.status, 204, "pod");
    assert_eq!(
        r.header("access-control-allow-headers"),
        Some("Accept, Authorization, Content-Type, If-Match, If-None-Match, Range"),
        "pod"
    );
    for target in ["/api/v1/admission/redeem", "/api/v1/steward/invitations"] {
        let r = send(
            h.addr,
            &preflight_req(
                target,
                FORUM,
                "POST",
                Some("accept, authorization, content-type"),
            ),
        )
        .await;
        assert_eq!(r.status, 204, "{target}");
        assert_eq!(
            r.header("access-control-allow-headers"),
            Some("Accept, Authorization, Content-Type"),
            "{target}"
        );
        for field in ["if-match", "if-none-match", "range"] {
            let r = send(
                h.addr,
                &preflight_req(
                    target,
                    FORUM,
                    "POST",
                    Some(&format!("authorization, {field}")),
                ),
            )
            .await;
            assert_eq!(r.status, 403, "{target} {field}");
            assert_eq!(r.error_code(), "preflight_refused", "{target} {field}");
            assert_no_access_control(&r);
        }
    }
    assert!(
        h.controller.tenant_requests().is_empty(),
        "nothing forwarded"
    );
}

/// FT77 (review FT-1, L5): a browser may hold a preflight answer for
/// `Access-Control-Max-Age` (600 s) and skip the next preflight, but the
/// request it then sends is still judged by the directory the gate holds:
/// once the origin is removed, a member's signed request from it, with no
/// preflight before it, is 403 with no `Access-Control-Allow-Origin`, and
/// nothing is forwarded. Removal is effective at the gate at once.
#[tokio::test]
async fn ft77_a_cached_preflight_does_not_outlive_removal_at_the_gate() {
    let h = listed().await;
    let target = format!("/pods/{}/", pk(&h.a));
    let r = send(
        h.addr,
        &preflight_req(&target, FORUM, "GET", Some("authorization")),
    )
    .await;
    assert_eq!(r.status, 204, "listed");
    assert_eq!(r.header("access-control-max-age"), Some("600"), "max age");
    let r = send(h.addr, &with_origin(&h.signed_get(&h.a, &target), FORUM)).await;
    assert!(
        (200..300).contains(&r.status),
        "served while listed: {}",
        r.status
    );
    assert_cors(&r, FORUM);
    let forwarded = h.upstream.count();
    apply(&h, |d| d.browser_origins = Some(vec![OTHER.to_owned()])).await;
    let r = send(h.addr, &with_origin(&h.signed_get(&h.a, &target), FORUM)).await;
    assert_eq!(r.status, 403, "refused at once after removal");
    assert_eq!(r.error_code(), "forbidden", "alpha.13's code");
    assert!(
        r.header("access-control-allow-origin").is_none(),
        "the browser shows the page nothing"
    );
    assert_eq!(h.upstream.count(), forwarded, "nothing forwarded");
}

/// FT78 (review FT-1, L6): the WebSocket upgrade route
/// `/api/v1/sessions/stream` is no CORS route. A member's signed upgrade
/// with a listed `Origin` is 403 `forbidden` with no CORS field at all, as
/// is one with a foreign `Origin`; nothing reaches the controller.
#[tokio::test]
async fn ft78_the_websocket_route_gets_no_cors_and_refuses_a_listed_origin() {
    let h = listed().await;
    let target = "/api/v1/sessions/stream";
    for origin in [FORUM, STRANGER] {
        let auth = sign(&h.a, "GET", target, None, h.now());
        let raw = format!(
            "GET {target} HTTP/1.1\r\nHost: {HOST}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nOrigin: {origin}\r\nAuthorization: {auth}\r\n\r\n"
        );
        let r = send(h.addr, raw.as_bytes()).await;
        assert_eq!(r.status, 403, "{origin}");
        assert_eq!(r.error_code(), "forbidden", "{origin}");
        assert_eq!(last_line(&h)["decision"], "origin_refused", "{origin}");
        assert_no_cors(&r);
    }
    assert!(
        h.controller.tenant_requests().is_empty(),
        "nothing reached the controller"
    );
}

/// D28: `node.session_browser_origins` is opt-in and separate from
/// `node.browser_origins`. When listed, `POST /api/v1/sessions/attach` gets
/// preflight + CORS and forwards `x-stratum-browser-session-origin`, while
/// `GET /api/v1/sessions/stream` accepts a browser WebSocket ticket carried in
/// `Sec-WebSocket-Protocol` without an `Authorization` header. An origin in
/// `browser_origins` alone still cannot attach or stream.
#[tokio::test]
async fn d28_session_browser_origins_allows_attach_cors_and_browser_ws_ticket() {
    let h = Harness::start_with(
        |o| o,
        |d| {
            d.browser_origins = Some(vec![OTHER.to_owned()]);
            d.session_browser_origins = Some(vec![FORUM.to_owned()]);
        },
    )
    .await;

    // 1. Preflight on /api/v1/sessions/attach succeeds for session_browser_origins.
    let pre = format!(
        "OPTIONS /api/v1/sessions/attach HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nOrigin: {FORUM}\r\nAccess-Control-Request-Method: POST\r\nAccess-Control-Request-Headers: authorization, content-type\r\n\r\n"
    );
    let r = send(h.addr, pre.as_bytes()).await;
    assert_eq!(r.status, 204, "preflight accepted for session origin");
    assert_eq!(r.header("access-control-allow-origin"), Some(FORUM));
    assert_eq!(r.header("access-control-allow-methods"), Some("POST"));

    // 2. Pod-only origin (OTHER) is still refused on /api/v1/sessions/attach.
    let body = br#"{"cols":80,"rows":24,"session":"main"}"#;
    let auth_pod_only = sign(&h.a, "POST", "/api/v1/sessions/attach", Some(body), h.now());
    let req_pod_only = format!(
        "POST /api/v1/sessions/attach HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nOrigin: {OTHER}\r\nAuthorization: {auth_pod_only}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body.len(),
        std::str::from_utf8(body).unwrap()
    );
    let r = send(h.addr, req_pod_only.as_bytes()).await;
    assert_eq!(r.status, 403, "pod-only origin refused on session attach");
    assert_eq!(r.header("access-control-allow-origin"), None);

    // 3. Session origin POST /api/v1/sessions/attach succeeds with CORS and forwards origin header.
    let auth_ok = sign(&h.a, "POST", "/api/v1/sessions/attach", Some(body), h.now());
    let req_ok = format!(
        "POST /api/v1/sessions/attach HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nOrigin: {FORUM}\r\nAuthorization: {auth_ok}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body.len(),
        std::str::from_utf8(body).unwrap()
    );
    let r = send(h.addr, req_ok.as_bytes()).await;
    assert_eq!(r.status, 200, "session origin attach forwarded");
    assert_eq!(r.header("access-control-allow-origin"), Some(FORUM));
    let forwarded = h.controller.tenant_requests();
    assert_eq!(forwarded.len(), 1);
    assert!(
        forwarded[0]
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("x-stratum-browser-session-origin") && v == FORUM),
        "gate attested browser origin on attach: {:?}",
        forwarded[0].headers
    );

    // 4. Browser WS stream with malformed Sec-WebSocket-Protocol is 401 before controller.
    let bad_ws = format!(
        "GET /api/v1/sessions/stream HTTP/1.1\r\nHost: {HOST}\r\nOrigin: {FORUM}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Protocol: stratum.attach.v1\r\n\r\n"
    );
    let r = send(h.addr, bad_ws.as_bytes()).await;
    assert_eq!(r.status, 401, "missing ticket token refused at gate");
    assert_eq!(
        h.controller.tenant_requests().len(),
        1,
        "malformed browser WS did not reach controller"
    );

    // 5. Browser WS stream with valid Sec-WebSocket-Protocol reaches controller with attested origin.
    let ticket = "0123456789abcdef".repeat(4);
    let good_ws = format!(
        "GET /api/v1/sessions/stream HTTP/1.1\r\nHost: {HOST}\r\nOrigin: {FORUM}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Protocol: stratum.attach.v1, stratum.ticket.{ticket}\r\n\r\n"
    );
    {
        let mut s = TcpStream::connect(h.addr).await.expect("connect gate");
        s.write_all(good_ws.as_bytes()).await.expect("write ws");
        let mut buf = [0u8; 512];
        let n = tokio::time::timeout(Duration::from_secs(2), s.read(&mut buf))
            .await
            .expect("response arrives promptly")
            .expect("read");
        assert!(n > 0, "controller answer relayed");
    }
    let forwarded = h.controller.tenant_requests();
    assert_eq!(
        forwarded.len(),
        2,
        "valid browser WS forwarded to controller"
    );
    assert!(
        forwarded[1]
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("sec-websocket-protocol") && v.contains(&ticket)),
        "Sec-WebSocket-Protocol forwarded: {:?}",
        forwarded[1].headers
    );
    assert!(
        forwarded[1]
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("x-stratum-browser-session-origin") && v == FORUM),
        "gate attested browser origin on stream: {:?}",
        forwarded[1].headers
    );
}

#[tokio::test]
async fn voice_is_an_exact_session_only_post() {
    let h = Harness::start_with(
        |o| o,
        |d| {
            d.browser_origins = Some(vec![OTHER.to_owned()]);
            d.session_browser_origins = Some(vec![FORUM.to_owned()]);
        },
    )
    .await;
    let path = "/api/v1/sessions/voice";
    let body = br#"{"op":"speak","voice":"jarvis","text":"hello"}"#;
    for (origin, status) in [(OTHER, 403), (FORUM, 204)] {
        let pre=format!("OPTIONS {path} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nOrigin: {origin}\r\nAccess-Control-Request-Method: POST\r\nAccess-Control-Request-Headers: authorization, content-type\r\n\r\n");
        assert_eq!(send(h.addr, pre.as_bytes()).await.status, status);
        let auth = sign(&h.a, "POST", path, Some(body), h.now());
        let req=format!("POST {path} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nOrigin: {origin}\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",body.len(),std::str::from_utf8(body).unwrap());
        let r = send(h.addr, req.as_bytes()).await;
        assert_eq!(r.status, if origin == FORUM { 200 } else { 403 });
        assert_eq!(
            r.header("access-control-allow-origin"),
            (origin == FORUM).then_some(FORUM)
        );
    }
    assert_eq!(h.controller.tenant_requests().len(), 1);
}
