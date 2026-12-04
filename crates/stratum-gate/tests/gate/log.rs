//! E2.16: one JSON line per request, never an `Authorization` value, a query
//! string or a body.

use crate::common::{get_req, pk, send, sign, Harness, HOST};

#[tokio::test]
async fn log_lines_hold_the_fields_and_nothing_secret() {
    let h = Harness::start().await;
    let before = h.log.text().lines().count();
    let secret_query = "token=s3cr3tquery";
    let body = b"body-secret-text";
    let target = format!("/pods/{}/x?{secret_query}", pk(&h.a));
    let auth = sign(&h.a, "PUT", &target, Some(body), h.now());
    let mut forwarded = format!(
        "PUT {target} HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: {auth}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    forwarded.extend_from_slice(body);
    let refused_auth = sign(&h.c, "GET", &target, None, h.now());
    let requests: Vec<Vec<u8>> = vec![
        forwarded,
        get_req(&target, Some(&refused_auth)),
        get_req(&format!("/.pods?{secret_query}"), None),
        get_req(&format!("/pods/{}/a%20b?{secret_query}", pk(&h.a)), None),
        format!("GET /x?{secret_query} HTTP/1.0\r\nHost: {HOST}\r\nAuthorization: {auth}\r\n\r\n")
            .into_bytes(),
        format!(
            "GET /pods/{}/x HTTP/1.1\r\nHost: wrong\r\nAuthorization: {auth}\r\n\r\n",
            pk(&h.a)
        )
        .into_bytes(),
    ];
    let expected = [
        (201, "forwarded", "pod"),
        (403, "not_member", "pod"),
        (404, "not_found", "other"),
        (400, "path_shape", "pod"),
        (400, "grammar", "unparsed"),
        (421, "misdirected", "pod"),
    ];
    for raw in &requests {
        send(h.addr, raw).await;
    }
    let text = h.log.text();
    let lines: Vec<&str> = text.lines().skip(before).collect();
    assert_eq!(lines.len(), requests.len(), "one line per request: {text}");
    let token = auth.strip_prefix("Nostr ").expect("scheme");
    let refused_token = refused_auth.strip_prefix("Nostr ").expect("scheme");
    for (line, (status, decision, route)) in lines.iter().zip(expected) {
        let v: serde_json::Value = serde_json::from_str(line).expect("json line");
        for field in [
            "time",
            "method",
            "route",
            "owner",
            "requester",
            "decision",
            "status",
            "bytes_in",
            "bytes_out",
        ] {
            assert!(v.get(field).is_some(), "{field} present in {line}");
        }
        assert_eq!(v["status"], status, "status in {line}");
        assert_eq!(v["decision"], decision, "decision in {line}");
        assert_eq!(v["route"], route, "route in {line}");
        assert!(
            !line.contains(token) && !line.contains(refused_token),
            "no authorization in {line}"
        );
        assert!(!line.contains("Nostr"), "no scheme in {line}");
        assert!(!line.contains("s3cr3t"), "no query in {line}");
        assert!(!line.contains("body-secret"), "no body in {line}");
    }
    let first: serde_json::Value = serde_json::from_str(lines[0]).expect("json");
    assert_eq!(first["owner"], pk(&h.a), "owner key");
    assert_eq!(first["requester"], pk(&h.a), "requester key");
    assert_eq!(first["method"], "PUT", "method");
    assert!(
        first["bytes_in"].as_u64().expect("n") > u64::try_from(body.len()).expect("small"),
        "bytes in counts head and body"
    );
    assert!(first["bytes_out"].as_u64().expect("n") > 0, "bytes out");
    assert_eq!(first["time"], h.now(), "time from the clock");
    let refused: serde_json::Value = serde_json::from_str(lines[1]).expect("json");
    assert!(
        refused["requester"].is_null(),
        "an unverified author is not logged as requester"
    );
}
