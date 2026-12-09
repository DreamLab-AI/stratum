//! Forum tier, slice S1: browser origins (`docs/expectations/forum-tier.md`,
//! FT1 to FT29, FT70 and FT71). The gate answers a listed origin's
//! preflight itself and adds the CORS fields to pod and admission answers;
//! with `node.browser_origins` empty it answers byte for byte as alpha.13.

use std::path::PathBuf;

use crate::common::*;

/// The listed browser origin in these tests.
const FORUM: &str = "https://forum.example";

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
        r.push_str(&format!("Origin: {origin}\r\n"));
    }
    if let Some(method) = method {
        r.push_str(&format!("Access-Control-Request-Method: {method}\r\n"));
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
        Case { name: "profile read", raw: get_req(&format!("/pods/{a}/profile/card"), None) },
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
    assert_eq!(got_absent, pinned, "field absent: alpha.13 bytes");
    assert_eq!(got_empty, pinned, "field empty: alpha.13 bytes");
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
