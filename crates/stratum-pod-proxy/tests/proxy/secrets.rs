//! Step 4f, slice 2, SJ56: `GET /_lease/v1/secrets/<name>` on a lease
//! socket. The proxy checks what it can see, asks the controller, then the
//! signer, and the answer is the value, never an environment or a log.

use stratum_work_wire::proxy::ViewLeaseState;

use crate::support::{lease, request, with_state, Harness, SignerAnswer};

/// `secret-value`, in base64.
const VALUE_B64: &str = "c2VjcmV0LXZhbHVl";

fn get(n: u8, name: &str) -> Vec<u8> {
    request(
        "GET",
        &format!("/_lease/v1/secrets/{name}"),
        Some(&Harness::bearer(n)),
        &[],
        None,
    )
}

#[tokio::test]
async fn sj56_a_started_lease_is_given_a_listed_secret_after_the_controller_agrees() {
    let h = Harness::new(vec![lease(1)]).await;
    h.signer
        .answer_next(SignerAnswer::Value(VALUE_B64.to_owned()));
    let answer = h.send(1, &get(1, "api_token")).await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert_eq!(answer.body, b"secret-value");
    assert_eq!(answer.get("Content-Type"), Some("application/octet-stream"));
    assert_eq!(answer.get("Cache-Control"), Some("no-store"));

    // The controller was asked first, with the lease and the name only.
    let releases = h.controller.releases();
    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0]["name"], "api_token");
    assert_eq!(
        releases[0]["lease"],
        crate::support::lease_id(1).to_string()
    );
    assert_eq!(releases[0].as_object().map(serde_json::Map::len), Some(2));
    // Then the signer, for this lease's own key and lease.
    let calls: Vec<_> = h
        .signer
        .calls()
        .into_iter()
        .filter(|call| call["route"] == "secret")
        .collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["name"], "api_token");
    assert_eq!(calls[0]["lease"], crate::support::lease_id(1).to_string());
    assert_eq!(calls[0]["pk"], crate::support::APP_1);
    // Nothing was forwarded to the gate: a secret is not a pod request.
    assert!(h.gate.requests().is_empty());
}

#[tokio::test]
async fn sj56_a_lease_that_has_not_started_or_has_ended_is_refused_before_anyone_is_asked() {
    let h = Harness::new(vec![
        with_state(lease(1), ViewLeaseState::Claimed),
        with_state(lease(2), ViewLeaseState::Ended),
    ])
    .await;
    let claimed = h.send(1, &get(1, "api_token")).await;
    assert_eq!(
        (claimed.status, claimed.code().as_deref()),
        (503, Some("lease_starting"))
    );
    let ended = h.send(2, &get(2, "api_token")).await;
    assert_eq!(
        (ended.status, ended.code().as_deref()),
        (403, Some("lease_revoked"))
    );
    assert_eq!(h.controller.releases().len(), 0);
    assert_eq!(h.signer.calls().len(), 0);
}

#[tokio::test]
async fn sj56_a_name_the_view_does_not_list_a_bad_method_and_a_bad_secret_are_refused() {
    let h = Harness::new(vec![lease(1)]).await;
    for name in ["other", "Api", "..", "a%2fb"] {
        let answer = h.send(1, &get(1, name)).await;
        assert_eq!(answer.status, 404, "{name}: {}", answer.text());
    }
    let post = request(
        "POST",
        "/_lease/v1/secrets/api_token",
        Some(&Harness::bearer(1)),
        &[],
        Some(b"x"),
    );
    assert_eq!(h.send(1, &post).await.status, 405);
    let no_bearer = request("GET", "/_lease/v1/secrets/api_token", None, &[], None);
    assert_eq!(h.send(1, &no_bearer).await.status, 401);
    let other_lease = request(
        "GET",
        "/_lease/v1/secrets/api_token",
        Some(&Harness::bearer(2)),
        &[],
        None,
    );
    assert_eq!(h.send(1, &other_lease).await.status, 401);
    let query = request(
        "GET",
        "/_lease/v1/secrets/api_token?x=1",
        Some(&Harness::bearer(1)),
        &[],
        None,
    );
    assert_eq!(h.send(1, &query).await.status, 400);
    assert_eq!(h.controller.releases().len(), 0);
    assert_eq!(h.signer.calls().len(), 0);
}

#[tokio::test]
async fn sj56_a_controller_that_refuses_keeps_the_signer_out_of_it() {
    let h = Harness::new(vec![lease(1)]).await;
    h.controller
        .answer_releases(409, r#"{"error":{"code":"conflict","message":"x"}}"#);
    let refused = h.send(1, &get(1, "api_token")).await;
    assert_eq!(
        (refused.status, refused.code().as_deref()),
        (403, Some("lease_revoked"))
    );
    h.controller
        .answer_releases(404, r#"{"error":{"code":"not_found","message":"x"}}"#);
    assert_eq!(h.send(1, &get(1, "api_token")).await.status, 404);
    // SJ76 (N2): once the controller has been asked it may have recorded
    // the release, so a failure of its answer is not one a job retries.
    h.controller.answer_releases(500, "{}");
    let failed = h.send(1, &get(1, "api_token")).await;
    assert_eq!(
        (failed.status, failed.code().as_deref()),
        (503, Some("secret_unavailable")),
        "{}",
        failed.text()
    );
    // SJ76: a release the controller has already recorded for this lease
    // and name is the job's own 409, not the lease being over.
    h.controller.answer_releases(
        409,
        r#"{"error":{"code":"secret_released","message":"this lease has been given this secret"}}"#,
    );
    let again = h.send(1, &get(1, "api_token")).await;
    assert_eq!(
        (again.status, again.code().as_deref()),
        (409, Some("secret_released")),
        "{}",
        again.text()
    );
    assert_eq!(h.controller.releases().len(), 4, "it was asked each time");
    assert!(
        h.signer.calls().is_empty(),
        "the signer is asked only after the controller agrees"
    );
}

#[tokio::test]
async fn sj56_what_the_signer_refuses_the_job_sees_as_its_own_refusal() {
    let h = Harness::new(vec![lease(1)]).await;
    for (code, status, expected) in [
        ("no_secret", 404, "not_found"),
        ("secret_released", 409, "secret_released"),
        ("no_window", 503, "secret_unavailable"),
        ("key_disabled", 403, "key_disabled"),
        ("internal", 503, "secret_unavailable"),
    ] {
        h.signer.answer_next(SignerAnswer::Refuse {
            status: 400,
            code: code.to_owned(),
        });
        let answer = h.send(1, &get(1, "api_token")).await;
        assert_eq!(
            (answer.status, answer.code().as_deref()),
            (status, Some(expected)),
            "{code}: {}",
            answer.text()
        );
    }
}

#[tokio::test]
async fn sj76_a_controller_that_stops_answering_after_the_ask_is_secret_unavailable_not_a_retried_502(
) {
    let h = Harness::new(vec![lease(1)]).await;
    h.controller.stop();
    let failed = h.send(1, &get(1, "api_token")).await;
    assert_eq!(
        (failed.status, failed.code().as_deref()),
        (503, Some("secret_unavailable")),
        "{}",
        failed.text()
    );
    assert_eq!(h.signer.calls().len(), 0);
}
