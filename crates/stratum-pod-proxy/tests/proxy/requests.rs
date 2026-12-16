//! E3b.10: what the proxy refuses without asking the signer, what it
//! forwards, how it signs, and how it relays.

use std::time::Duration;

use stratum_node_core::{AclMode, PodMethod, Sha256Digest, UnixTime};
use stratum_work_wire::proxy::ViewLeaseState;

use crate::support::{
    created, gate_401, grant, lease, lease_id, pod, pod_server_401, request, with_state, Harness,
    Job, SignerAnswer, APP_1, AUTHORITY, NOW, ORIGIN, OTHER, OWNER, SIGNED,
};

fn bearer(n: u8) -> String {
    Harness::bearer(n)
}

/// Every refusal in `cases` is answered with its status and code, and the
/// signer and the gate hear nothing.
async fn assert_refused_unsigned(h: &Harness, n: u8, cases: &[(&str, Vec<u8>, u16, Option<&str>)]) {
    for (what, bytes, status, code) in cases {
        let answer = h.send(n, bytes).await;
        assert_eq!(answer.status, *status, "{what}: {}", answer.text());
        if let Some(code) = code {
            assert_eq!(
                answer.code().as_deref(),
                Some(*code),
                "{what}: {}",
                answer.text()
            );
        }
    }
    assert!(
        h.signer.calls().is_empty(),
        "the signer was asked: {:?}",
        h.signer.calls()
    );
    assert!(
        h.gate.requests().is_empty(),
        "the gate was sent: {:?}",
        h.gate.requests()
    );
}

#[tokio::test]
async fn e3b_10_put_is_signed_after_the_body_and_only_the_stated_fields_go_either_way() {
    let h = Harness::new(vec![lease(1)]).await;
    let body = br#"{"period":7}"#;
    let bytes = request(
        "PUT",
        &pod("reports/r7.json"),
        Some(&bearer(1)),
        &[
            ("Content-Type", "application/json"),
            ("If-None-Match", "*"),
            ("If-Match", "\"x\""),
            ("Origin", "https://evil.example"),
            ("X-Extra", "1"),
            ("Cookie", "c=1"),
            ("Connection", "keep-alive"),
            ("Accept", "*/*"),
        ],
        Some(body),
    );
    let answer = h.send(1, &bytes).await;
    assert_eq!(answer.status, 201, "relayed status: {}", answer.text());
    assert_eq!(answer.body, b"done", "relayed body");
    assert_eq!(answer.get("ETag"), Some("\"v1\""), "etag relayed");
    assert_eq!(
        answer.get("Content-Type"),
        Some("text/plain"),
        "content-type relayed"
    );
    assert_eq!(answer.get("Content-Length"), Some("4"), "length generated");
    for dropped in [
        "Set-Cookie",
        "X-Upstream",
        "Access-Control-Allow-Origin",
        "WWW-Authenticate",
    ] {
        assert_eq!(
            answer.get(dropped),
            None,
            "{dropped} must not be relayed: {}",
            answer.text()
        );
    }

    let calls = h.signer.calls();
    assert_eq!(calls.len(), 1, "one signature");
    let call = &calls[0];
    assert_eq!(call["pk"], APP_1, "signed as the lease's key");
    assert_eq!(call["lease"], lease_id(1).to_hex(), "under the lease");
    assert_eq!(call["method"], "PUT", "method");
    assert_eq!(
        call["url"],
        format!("{ORIGIN}{}", pod("reports/r7.json")),
        "canonical url"
    );
    assert_eq!(
        call["payload_sha256"],
        Sha256Digest::of(body).to_hex(),
        "hash of the whole body"
    );

    let sent = h.gate.requests();
    assert_eq!(sent.len(), 1, "sent once");
    let sent = &sent[0];
    assert_eq!(
        (sent.method.as_str(), sent.target.as_str()),
        ("PUT", pod("reports/r7.json").as_str()),
        "line"
    );
    assert_eq!(
        sent.get("host"),
        Some(AUTHORITY),
        "host is the canonical authority"
    );
    assert_eq!(
        sent.get("authorization"),
        Some(SIGNED),
        "the signer's authorization"
    );
    assert_eq!(
        sent.get("content-type"),
        Some("application/json"),
        "content-type"
    );
    assert_eq!(sent.get("if-none-match"), Some("*"), "if-none-match");
    assert_eq!(sent.get("if-match"), Some("\"x\""), "if-match");
    assert_eq!(
        sent.get("content-length"),
        Some(body.len().to_string().as_str()),
        "generated length"
    );
    assert_eq!(sent.get("connection"), Some("close"), "one exchange");
    let mut names = sent.names();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "authorization",
            "connection",
            "content-length",
            "content-type",
            "host",
            "if-match",
            "if-none-match"
        ],
        "nothing else is forwarded"
    );
    assert_eq!(sent.body, body, "the body as held");
}

#[tokio::test]
async fn e3b_10_get_has_no_payload_and_no_length_and_an_empty_put_has_both() {
    let h = Harness::new(vec![lease(1)]).await;
    let answer = h
        .send(
            1,
            &request(
                "GET",
                &pod("inputs/a.csv"),
                Some(&bearer(1)),
                &[("Content-Length", "0")],
                None,
            ),
        )
        .await;
    assert_eq!(answer.status, 201, "{}", answer.text());
    let answer = h
        .send(
            1,
            &request(
                "PUT",
                &pod("reports/empty"),
                Some(&bearer(1)),
                &[],
                Some(b""),
            ),
        )
        .await;
    assert_eq!(answer.status, 201, "{}", answer.text());

    let calls = h.signer.calls();
    assert_eq!(calls[0]["method"], "GET", "get first");
    assert!(
        calls[0].get("payload_sha256").is_none(),
        "no payload hash on GET: {}",
        calls[0]
    );
    assert_eq!(
        calls[1]["payload_sha256"],
        Sha256Digest::of(b"").to_hex(),
        "an empty PUT has a body and so a payload"
    );
    let sent = h.gate.requests();
    assert_eq!(sent[0].get("content-length"), None, "no length on GET");
    assert_eq!(
        sent[1].get("content-length"),
        Some("0"),
        "length 0 on an empty PUT"
    );
}

#[tokio::test]
async fn e3b_10_secret_on_the_wrong_socket_is_refused() {
    let h = Harness::new(vec![lease(1), lease(2)]).await;
    let get = |b: Option<&str>| request("GET", &pod("inputs/a"), b, &[], None);
    let upper = bearer(1).to_uppercase();
    let padded = format!(" {}", bearer(1));
    let cases = [
        (
            "lease 1's secret on lease 2's socket",
            get(Some(&bearer(1))),
            401,
            Some("unauthorized"),
        ),
        ("no secret", get(None), 401, Some("unauthorized")),
        (
            "a wrong secret",
            get(Some(&"ab".repeat(32))),
            401,
            Some("unauthorized"),
        ),
        ("upper case", get(Some(&upper)), 401, Some("unauthorized")),
        (
            "an extra space after the scheme",
            get(Some(&padded)),
            401,
            Some("unauthorized"),
        ),
        (
            "nostr scheme",
            request(
                "GET",
                &pod("inputs/a"),
                None,
                &[("Authorization", "Nostr abc")],
                None,
            ),
            401,
            Some("unauthorized"),
        ),
    ];
    assert_refused_unsigned(&h, 2, &cases).await;
    // Lease 2's own secret on lease 2's socket is served.
    let answer = h.send(2, &get(Some(&bearer(2)))).await;
    assert_eq!(answer.status, 201, "own secret: {}", answer.text());
}

#[tokio::test]
async fn e3b_10_a_path_outside_the_grant_is_refused() {
    let h = Harness::new(vec![lease(1)]).await;
    let get = |target: &str| request("GET", target, Some(&bearer(1)), &[], None);
    let other = format!("/pods/{OTHER}/reports/x");
    let cases = [
        (
            "no granted container",
            get(&pod("private/x")),
            403,
            Some("outside_grant"),
        ),
        ("the pod root", get(&pod("")), 403, Some("outside_grant")),
        (
            "a prefix that is not the container",
            get(&pod("reportsX/a")),
            403,
            Some("outside_grant"),
        ),
        (
            "another owner's pod",
            get(&other),
            403,
            Some("outside_grant"),
        ),
        (
            "encoded separator",
            get(&pod("inputs%2F..%2Fprivate/x")),
            403,
            Some("outside_grant"),
        ),
        (
            "encoded dot segment",
            get(&pod("inputs/%2e%2e/private/x")),
            403,
            Some("outside_grant"),
        ),
        (
            "dot-dot segment",
            get(&pod("inputs/../private/x")),
            403,
            Some("outside_grant"),
        ),
        (
            "dot segment",
            get(&pod("inputs/./a")),
            403,
            Some("outside_grant"),
        ),
        (
            "empty segment",
            get(&pod("inputs//a")),
            403,
            Some("outside_grant"),
        ),
        (
            "upper-case owner",
            get(&format!("/pods/{}/inputs/a", OWNER.to_uppercase())),
            403,
            Some("outside_grant"),
        ),
        (
            "query string",
            get(&format!("{}?x=1", pod("inputs/a"))),
            400,
            Some("bad_request"),
        ),
        (
            "empty query string",
            get(&format!("{}?", pod("inputs/a"))),
            400,
            Some("bad_request"),
        ),
        (
            "a query on another route",
            get("/admin?x=1"),
            400,
            Some("bad_request"),
        ),
        ("not a pod route", get("/admin"), 404, Some("not_found")),
        (
            "the result route by GET",
            get("/_lease/v1/result"),
            404,
            Some("not_found"),
        ),
    ];
    assert_refused_unsigned(&h, 1, &cases).await;
}

#[tokio::test]
async fn e3b_10_a_write_to_an_acl_target_is_refused() {
    let h = Harness::new(vec![lease(1)]).await;
    let put = |target: &str| request("PUT", target, Some(&bearer(1)), &[], Some(b"x"));
    let get = |target: &str| request("GET", target, Some(&bearer(1)), &[], None);
    let root_acl = format!("/pods/{OWNER}.acl");
    let cases = [
        (
            "a resource's acl",
            put(&pod("reports/r.json.acl")),
            403,
            Some("outside_grant"),
        ),
        (
            "the container's own acl",
            put(&pod("reports/.acl")),
            403,
            Some("outside_grant"),
        ),
        (
            "a sibling acl of the container",
            put(&pod("reports.acl")),
            403,
            Some("outside_grant"),
        ),
        ("the root acl", put(&root_acl), 403, Some("outside_grant")),
        (
            "reading an acl",
            get(&pod("reports/.acl")),
            403,
            Some("outside_grant"),
        ),
    ];
    assert_refused_unsigned(&h, 1, &cases).await;
}

#[tokio::test]
async fn e3b_10_a_method_outside_the_grant_is_refused() {
    let h = Harness::new(vec![lease(1)]).await;
    let cases = [
        (
            "DELETE where only GET, HEAD, PUT are granted",
            request("DELETE", &pod("reports/r"), Some(&bearer(1)), &[], None),
            405,
            Some("method_not_allowed"),
        ),
        (
            "PUT on a read-only container",
            request("PUT", &pod("inputs/a"), Some(&bearer(1)), &[], Some(b"x")),
            405,
            Some("method_not_allowed"),
        ),
        (
            "HEAD where only GET is granted",
            request("HEAD", &pod("inputs/a"), Some(&bearer(1)), &[], None),
            405,
            None,
        ),
        (
            "POST is never a pod operation",
            request("POST", &pod("reports/r"), Some(&bearer(1)), &[], Some(b"x")),
            405,
            Some("method_not_allowed"),
        ),
        (
            "PATCH",
            request(
                "PATCH",
                &pod("reports/r"),
                Some(&bearer(1)),
                &[],
                Some(b"x"),
            ),
            405,
            Some("method_not_allowed"),
        ),
    ];
    assert_refused_unsigned(&h, 1, &cases).await;
}

#[tokio::test]
async fn e3b_10_the_longest_granted_container_governs() {
    let mut nested = lease(1);
    nested.containers.push(grant(
        "reports/locked/",
        &[AclMode::Read],
        &[PodMethod::Get],
    ));
    let h = Harness::new(vec![nested]).await;
    let answer = h
        .send(
            1,
            &request(
                "PUT",
                &pod("reports/locked/x"),
                Some(&bearer(1)),
                &[],
                Some(b"x"),
            ),
        )
        .await;
    assert_eq!(
        answer.status,
        405,
        "the inner read-only grant decides: {}",
        answer.text()
    );
    let answer = h
        .send(
            1,
            &request(
                "PUT",
                &pod("reports/open/x"),
                Some(&bearer(1)),
                &[],
                Some(b"x"),
            ),
        )
        .await;
    assert_eq!(
        answer.status,
        201,
        "the outer grant elsewhere: {}",
        answer.text()
    );
}

#[tokio::test]
async fn e3b_10_lease_state_body_and_size_refusals() {
    let mut late = lease(4);
    late.deadline = UnixTime::from_secs(NOW);
    let h = Harness::new(vec![
        lease(1),
        with_state(lease(2), ViewLeaseState::Claimed),
        with_state(lease(3), ViewLeaseState::Ended),
        late,
    ])
    .await;
    let get = |n: u8| request("GET", &pod("inputs/a"), Some(&bearer(n)), &[], None);
    for (n, status, code) in [
        (2, 503, "lease_starting"),
        (3, 403, "lease_revoked"),
        (4, 403, "lease_revoked"),
    ] {
        let answer = h.send(n, &get(n)).await;
        assert_eq!(
            (answer.status, answer.code().as_deref()),
            (status, Some(code)),
            "lease {n}: {}",
            answer.text()
        );
    }
    let cases = [
        (
            "a body on GET",
            request("GET", &pod("inputs/a"), Some(&bearer(1)), &[], Some(b"x")),
            400,
            Some("bad_request"),
        ),
        (
            "a body on DELETE",
            request(
                "DELETE",
                &pod("reports/a"),
                Some(&bearer(1)),
                &[],
                Some(b"x"),
            ),
            400,
            Some("bad_request"),
        ),
        (
            "a body over the lease's limit",
            request(
                "PUT",
                &pod("reports/a"),
                Some(&bearer(1)),
                &[],
                Some(&[b'x'; 1025]),
            ),
            413,
            Some("payload_too_large"),
        ),
        (
            "a PUT without a length",
            request("PUT", &pod("reports/a"), Some(&bearer(1)), &[], None),
            400,
            Some("bad_request"),
        ),
    ];
    assert_refused_unsigned(&h, 1, &cases).await;
}

#[tokio::test]
async fn e3b_10_revoke_between_head_and_body_is_refused_before_signing() {
    let h = Harness::new(vec![lease(1), lease(2)]).await;
    let body = b"0123456789";
    let mut job = Job::connect(&h.socket(1)).await;
    let full = request("PUT", &pod("reports/r"), Some(&bearer(1)), &[], Some(body));
    let (head, rest) = full.split_at(full.len() - body.len());
    job.send(head).await;
    // The head has passed every check; the lease is revoked before the
    // body arrives.
    tokio::time::sleep(Duration::from_millis(200)).await;
    h.publish(vec![lease(2)]).await;
    job.send(rest).await;
    let answer = job.answer().await;
    assert_eq!(
        (answer.status, answer.code().as_deref()),
        (403, Some("lease_revoked")),
        "{}",
        answer.text()
    );
    assert!(
        h.signer.calls().is_empty(),
        "nothing signed after the revocation"
    );
    assert!(h.gate.requests().is_empty(), "nothing forwarded");
}

#[tokio::test]
async fn e3b_10_a_job_supplied_authorization_or_host_never_reaches_the_gate() {
    let h = Harness::new(vec![lease(1)]).await;
    // The job's own Authorization is its lease secret; any other scheme is
    // refused before anything else.
    let answer = h
        .send(
            1,
            &request(
                "GET",
                &pod("inputs/a"),
                None,
                &[("Authorization", SIGNED)],
                None,
            ),
        )
        .await;
    assert_eq!(
        answer.status,
        401,
        "a job cannot present a signature: {}",
        answer.text()
    );
    // A job's Host is parsed (the grammar requires one) and replaced.
    let mut bytes =
        format!("GET {} HTTP/1.1\r\nHost: evil.example\r\n", pod("inputs/a")).into_bytes();
    bytes.extend_from_slice(format!("Authorization: Bearer {}\r\n\r\n", bearer(1)).as_bytes());
    let answer = h.send(1, &bytes).await;
    assert_eq!(answer.status, 201, "{}", answer.text());
    let sent = h.gate.requests();
    assert_eq!(sent.len(), 1, "one forwarded");
    assert_eq!(
        sent[0].get("host"),
        Some(AUTHORITY),
        "the job's Host is dropped"
    );
    assert_eq!(
        sent[0].get("authorization"),
        Some(SIGNED),
        "only the signer's Authorization"
    );
    let raw = String::from_utf8_lossy(&sent[0].raw_head).into_owned();
    assert!(
        !raw.contains("evil.example"),
        "the job's Host went upstream: {raw}"
    );
    assert!(
        !raw.contains(&bearer(1)),
        "the lease secret went upstream: {raw}"
    );
    assert!(
        !raw.contains("Bearer"),
        "the job's Authorization went upstream: {raw}"
    );
    // Two Host fields are refused by the grammar.
    let mut twice =
        format!("GET {} HTTP/1.1\r\nHost: a\r\nHost: b\r\n", pod("inputs/a")).into_bytes();
    twice.extend_from_slice(format!("Authorization: Bearer {}\r\n\r\n", bearer(1)).as_bytes());
    let answer = h.send(1, &twice).await;
    assert_eq!(answer.status, 400, "duplicate Host: {}", answer.text());
    // Hop-by-hop and framing fields from the job are refused or dropped.
    let answer = h
        .send(
            1,
            &request(
                "PUT",
                &pod("reports/a"),
                Some(&bearer(1)),
                &[("Transfer-Encoding", "chunked")],
                Some(b"x"),
            ),
        )
        .await;
    assert_eq!(answer.status, 400, "transfer-encoding: {}", answer.text());
    let answer = h
        .send(
            1,
            &request(
                "GET",
                &pod("inputs/a"),
                Some(&bearer(1)),
                &[("Upgrade", "h2c")],
                None,
            ),
        )
        .await;
    assert_eq!(answer.status, 400, "upgrade: {}", answer.text());
    assert_eq!(h.gate.requests().len(), 1, "nothing more was forwarded");
}

#[tokio::test]
async fn e3b_10_a_body_slower_than_the_deadline_is_408() {
    let mut h = Harness::peers(vec![lease(1)]).await;
    h.timeouts.body = Duration::from_millis(600);
    h.start_proxy().await;
    let mut job = Job::connect(&h.socket(1)).await;
    let full = request(
        "PUT",
        &pod("reports/r"),
        Some(&bearer(1)),
        &[],
        Some(&[b'x'; 20]),
    );
    let (head, rest) = full.split_at(full.len() - 20);
    job.send(head).await;
    // A byte every 100 ms never stalls, but the whole body would take 2 s.
    let dribble = async {
        for byte in rest {
            if !job.try_send(std::slice::from_ref(byte)).await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        job
    };
    let job = dribble.await;
    let answer = job.answer().await;
    assert_eq!(answer.status, 408, "{}", answer.text());
    assert!(h.signer.calls().is_empty(), "never signed");
}

#[tokio::test]
async fn e3b_10_a_job_that_stalls_its_body_is_408() {
    let mut h = Harness::peers(vec![lease(1)]).await;
    h.timeouts.stall = Duration::from_millis(300);
    h.start_proxy().await;
    let mut job = Job::connect(&h.socket(1)).await;
    let full = request(
        "PUT",
        &pod("reports/r"),
        Some(&bearer(1)),
        &[],
        Some(b"0123456789"),
    );
    job.send(&full[..full.len() - 5]).await;
    let answer = job.answer().await;
    assert_eq!(answer.status, 408, "{}", answer.text());
    assert!(h.signer.calls().is_empty(), "never signed");
}

#[tokio::test]
async fn e3b_10_pod_server_401_is_503_pod_auth_refused_and_counted_and_gate_401_is_relayed() {
    let h = Harness::new(vec![lease(1)]).await;
    let get = request("GET", &pod("inputs/a"), Some(&bearer(1)), &[], None);
    h.gate.answer_next(pod_server_401());
    let answer = h.send(1, &get).await;
    assert_eq!(
        (answer.status, answer.code().as_deref()),
        (503, Some("pod_auth_refused")),
        "{}",
        answer.text()
    );
    assert_eq!(answer.get("Retry-After"), Some("5"), "retry after 5 s");
    assert_eq!(h.proxy().pod_auth_refused(), 1, "counted");

    h.gate.answer_next(gate_401());
    let answer = h.send(1, &get).await;
    assert_eq!(
        answer.status,
        401,
        "the gate's 401 as it is: {}",
        answer.text()
    );
    assert_eq!(answer.code().as_deref(), Some("unauthorized"), "its body");
    assert_eq!(answer.get("WWW-Authenticate"), None, "not a relayed field");
    assert_eq!(h.proxy().pod_auth_refused(), 1, "not counted");

    // E3b.35a: the count travels on the next poll.
    let rev = h.controller.publish(vec![lease(1)]);
    let poll = h.wait_applied(rev).await;
    let next = h
        .controller
        .wait_poll("carrying the count", |p| p.query.pod_auth_refused == 1)
        .await;
    assert!(
        poll.query.pod_auth_refused <= 1 && next.query.pod_auth_refused == 1,
        "count on the poll"
    );
    assert_eq!(
        h.signer.calls().len(),
        2,
        "both were signed; nothing about the key changed"
    );
}

#[tokio::test]
async fn e3b_10_signer_refusals_are_not_forwarded() {
    let h = Harness::new(vec![lease(1)]).await;
    let get = request("GET", &pod("inputs/a"), Some(&bearer(1)), &[], None);
    for (code, status, relayed) in [
        ("key_disabled", 403, "key_disabled"),
        ("no_window", 503, "lease_starting"),
        ("outside_pod", 403, "outside_pod"),
        ("payload_rule", 502, "bad_gateway"),
    ] {
        h.signer.answer_next(SignerAnswer::Refuse {
            status: if code == "payload_rule" { 400 } else { 403 },
            code: code.to_owned(),
        });
        let answer = h.send(1, &get).await;
        assert_eq!(
            (answer.status, answer.code().as_deref()),
            (status, Some(relayed)),
            "{code}"
        );
    }
    assert!(
        h.gate.requests().is_empty(),
        "nothing unsigned was forwarded"
    );
}

#[tokio::test]
async fn e3b_10_result_route_goes_to_the_controller_unsigned_with_the_socket_lease() {
    let h = Harness::new(vec![lease(1), with_state(lease(2), ViewLeaseState::Ended)]).await;
    let result =
        br#"{"outcome":"created","resource":"/pods/x/reports/r.json","sha256":null,"length":5}"#;
    let post = |n: u8, body: &[u8]| {
        request(
            "POST",
            "/_lease/v1/result",
            Some(&bearer(n)),
            &[("Content-Type", "application/json")],
            Some(body),
        )
    };
    let answer = h.send(1, &post(1, result)).await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert_eq!(answer.get("X-Internal"), None, "only the stated fields");
    assert!(
        String::from_utf8_lossy(&answer.body).contains("succeeded"),
        "the controller's answer"
    );

    // An ended lease still serves its result route, and only that.
    let answer = h.send(2, &post(2, result)).await;
    assert_eq!(answer.status, 200, "ended lease result: {}", answer.text());
    let answer = h
        .send(
            2,
            &request("GET", &pod("inputs/a"), Some(&bearer(2)), &[], None),
        )
        .await;
    assert_eq!(
        answer.code().as_deref(),
        Some("lease_revoked"),
        "no pod access on an ended lease"
    );

    let results = h.controller.results();
    assert_eq!(results.len(), 2, "two reports");
    let first: serde_json::Value = serde_json::from_slice(&results[0]).expect("json");
    assert_eq!(
        first["lease"],
        lease_id(1).to_hex(),
        "lease from the socket"
    );
    assert_eq!(first["outcome"], "created", "outcome");
    let second: serde_json::Value = serde_json::from_slice(&results[1]).expect("json");
    assert_eq!(
        second["lease"],
        lease_id(2).to_hex(),
        "lease from the socket"
    );

    // A body naming a lease, or not a result, is refused and not sent.
    let named = format!(
        r#"{{"lease":"{}","outcome":"created","resource":null,"sha256":null,"length":null}}"#,
        lease_id(2).to_hex()
    );
    let answer = h.send(1, &post(1, named.as_bytes())).await;
    assert_eq!(
        answer.status,
        400,
        "a lease member is refused: {}",
        answer.text()
    );
    let answer = h
        .send(
            1,
            &request(
                "POST",
                "/_lease/v1/result?x=1",
                Some(&bearer(1)),
                &[],
                Some(result),
            ),
        )
        .await;
    assert_eq!(
        answer.status,
        400,
        "a query on the result route: {}",
        answer.text()
    );
    let answer = h.send(1, &post(1, b"[]")).await;
    assert_eq!(answer.status, 400, "not a result: {}", answer.text());
    let answer = h.send(1, &post(1, &vec![b' '; 64 * 1024 + 1])).await;
    assert_eq!(answer.status, 413, "over 64 KiB: {}", answer.text());
    assert_eq!(
        h.controller.results().len(),
        2,
        "none of them reached the controller"
    );

    // The controller's refusal is relayed. The body differs from the one
    // lease 1 has recorded: an identical one is answered by the proxy from
    // the acknowledgement it holds, as the controller itself would answer.
    h.controller
        .answer_results(409, r#"{"error":{"code":"conflict","message":"x"}}"#);
    let other =
        br#"{"outcome":"existing","resource":"/pods/x/reports/r.json","sha256":null,"length":5}"#;
    let answer = h.send(1, &post(1, other)).await;
    assert_eq!(answer.status, 409, "{}", answer.text());
    assert_eq!(answer.code().as_deref(), Some("conflict"), "relayed");

    assert!(h.signer.calls().is_empty(), "a result is never signed");
    assert!(
        h.gate.requests().is_empty(),
        "a result never goes to the gate"
    );
    let _ = created;
}

#[tokio::test]
async fn e3b_10_an_unreachable_signer_or_gate_is_502_and_nothing_is_retried() {
    let mut h = Harness::peers(vec![lease(1)]).await;
    // A port with nothing listening: the gate is down.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = closed.local_addr().expect("addr").to_string();
    drop(closed);
    h.gate.addr = addr;
    h.start_proxy().await;
    let get = request("GET", &pod("inputs/a"), Some(&bearer(1)), &[], None);
    let answer = h.send(1, &get).await;
    assert_eq!(
        (answer.status, answer.code().as_deref()),
        (502, Some("bad_gateway")),
        "gate down: {}",
        answer.text()
    );
    assert_eq!(
        h.signer.calls().len(),
        1,
        "signed once, sent once, not retried"
    );
    std::fs::remove_file(h.root.path().join("signer.sock")).expect("remove signer socket");
    let answer = h.send(1, &get).await;
    assert_eq!(
        (answer.status, answer.code().as_deref()),
        (502, Some("bad_gateway")),
        "signer down: {}",
        answer.text()
    );
    assert_eq!(h.signer.calls().len(), 1, "the signer heard nothing more");
}

#[tokio::test]
async fn e3b_10_a_gate_that_never_answers_is_504_after_the_upstream_bound() {
    let mut h = Harness::peers(vec![lease(1)]).await;
    h.timeouts.upstream = Duration::from_millis(300);
    h.start_proxy().await;
    h.gate.hold();
    let answer = h
        .send(
            1,
            &request("GET", &pod("inputs/a"), Some(&bearer(1)), &[], None),
        )
        .await;
    h.gate.release();
    assert_eq!(
        (answer.status, answer.code().as_deref()),
        (504, Some("gateway_timeout")),
        "{}",
        answer.text()
    );
    assert_eq!(h.signer.calls().len(), 1, "signed once");
    assert_eq!(h.gate.requests().len(), 1, "sent once, not retried");
}

#[tokio::test]
async fn sidecar_exchanges_require_the_live_socket_secret_and_cannot_choose_a_lease() {
    let h = Harness::new(vec![lease(1), with_state(lease(2), ViewLeaseState::Ended)]).await;
    let post = |n, body: &[u8]| {
        request(
            "POST",
            "/_lease/v1/exchange",
            Some(&bearer(n)),
            &[("Content-Type", "application/json")],
            Some(body),
        )
    };
    let poll = br#"{"reply":null}"#;
    assert_eq!(h.send(1, &post(2, poll)).await.status, 401);
    assert_ne!(h.send(2, &post(2, poll)).await.status, 200);
    assert_eq!(
        h.send(1, &post(1, br#"{"lease":"other","reply":null}"#))
            .await
            .status,
        400
    );
    assert_eq!(h.controller.results().len(), 0);
    let response = h.send(1, &post(1, poll)).await;
    assert_eq!(response.status, 200, "{}", response.text());
    assert_eq!(response.body, b"null");
    let forwarded = h.controller.results();
    assert_eq!(forwarded.len(), 1);
    let frame: serde_json::Value = serde_json::from_slice(&forwarded[0]).expect("exchange");
    assert_eq!(frame["lease"], lease_id(1).to_hex());
    assert_eq!(frame["exchange"], serde_json::json!({"reply":null}));
}
