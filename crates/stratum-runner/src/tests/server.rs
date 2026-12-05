//! `runner.sock` over a real Unix socket, driven by the controller's own
//! client (`RunnerClient`) and by raw requests.

use stratum_work_wire::runner::{ContainerState, RunnerClient};

use super::{blocking, daemon, did, image, lease, node, raw, request, serve_on};

#[tokio::test(flavor = "multi_thread")]
async fn e3b_35a_the_client_drives_every_route() {
    let served = serve_on(node(), daemon()).await;
    let client: RunnerClient = served.client();
    let (info, facts, absent, created, listed, everything, stopped, owner_stop, removed) =
        blocking(move || {
            let info = client.info().expect("info");
            let facts = client.image(&image(2)).expect("image");
            let absent = client.image(&image(9)).expect("absent image");
            let created = client.create(&request(did(2), lease(1))).expect("created");
            let listed = client.containers(Some(&did(2))).expect("listed");
            let everything = client.containers(None).expect("listed");
            let stopped = client.stop(&lease(1)).expect("stopped");
            let owner_stop = client.stop_owner(&did(2)).expect("owner stopped");
            let removed = client.remove(&lease(1));
            (
                info, facts, absent, created, listed, everything, stopped, owner_stop, removed,
            )
        })
        .await;
    assert_eq!(info.node, node(), "the node");
    assert!(info.slots.is_empty(), "no slots in 3b-2");
    assert_eq!(info.images, vec![image(1), image(2)], "the images");
    assert_eq!(info.daemon.cgroup_version, 2, "the daemon facts");
    assert_eq!(
        facts.map(|f| f.volumes),
        Some(vec!["/data".to_owned()]),
        "volumes"
    );
    assert!(absent.is_none(), "404 image_absent reads as None");
    assert!(created.limits_verified, "{created:?}");
    assert_eq!(listed.containers.len(), 1, "one container");
    let entry = &listed.containers[0];
    assert_eq!(
        (entry.lease, entry.owner, entry.generation),
        (lease(1), did(2), 1),
        "labels"
    );
    assert!(entry.started_at.is_some(), "started");
    assert_eq!(entry.slot, None, "no slot");
    assert_eq!(
        everything.containers, listed.containers,
        "the unscoped list"
    );
    assert_eq!(stopped.state, ContainerState::Exited, "stopped");
    assert_eq!(owner_stop.remaining.len(), 1, "remains, exited");
    assert!(removed.is_ok(), "removed after exit");
    assert_eq!(served.backend.container_count(), 0, "gone");
}

#[tokio::test(flavor = "multi_thread")]
async fn e3b_14_refusals_are_wire_errors() {
    let served = serve_on(node(), daemon()).await;
    let socket = served.socket.clone();
    let answers = blocking(move || {
        [
            raw(&socket, "GET", "/v1/nothing", None),
            raw(&socket, "PUT", "/v1/info", None),
            raw(&socket, "GET", "/v1/containers?owner=xyz", None),
            raw(&socket, "GET", "/v1/containers?all=1", None),
            raw(&socket, "POST", "/v1/containers/NOT-A-LEASE/stop", None),
            raw(&socket, "POST", "/v1/owners/abc/stop", None),
            raw(&socket, "GET", "/v1/images/latest", None),
            raw(
                &socket,
                "POST",
                &format!("/v1/containers/{}/stop", "ab".repeat(16)),
                None,
            ),
        ]
    })
    .await;
    let expected: [(u16, &str, Option<&str>); 8] = [
        (404, "not_found", None),
        (405, "bad_request", None),
        (400, "bad_request", Some("owner")),
        (400, "bad_request", Some("owner")),
        (400, "bad_request", Some("lease")),
        (400, "bad_request", Some("owner")),
        (400, "bad_request", Some("image_id")),
        (404, "not_found", None),
    ];
    for ((status, body), (want_status, want_code, want_field)) in answers.iter().zip(expected) {
        assert_eq!(*status, want_status, "{body}");
        let value: serde_json::Value = serde_json::from_str(body).expect("JSON");
        assert_eq!(value["error"]["code"], want_code, "{body}");
        assert_eq!(value["error"]["field"].as_str(), want_field, "{body}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e3b_14_a_create_body_over_64_kib_is_refused() {
    let served = serve_on(node(), daemon()).await;
    let socket = served.socket.clone();
    let (status, body) = blocking(move || {
        let big = vec![b' '; 70 * 1024];
        raw(&socket, "POST", "/v1/containers", Some(&big))
    })
    .await;
    assert_eq!(status, 400, "{body}");
    assert!(body.contains("\"field\":\"body\""), "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn e3b_23_a_create_whose_caller_disconnected_while_queued_is_never_begun() {
    let backend = daemon();
    backend.set_create_delay(std::time::Duration::from_millis(500));
    let served = serve_on(node(), backend).await;
    let client = served.client();
    let first = tokio::task::spawn_blocking(move || client.create(&request(did(2), lease(1))));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    // A complete, valid create for the same owner, with a not_after 30 s
    // away, queued behind the first; its caller goes away unanswered.
    let socket = served.socket.clone();
    blocking(move || {
        use std::io::Write as _;
        let body = serde_json::to_vec(&request(did(2), lease(2))).expect("json");
        let mut stream = std::os::unix::net::UnixStream::connect(&socket).expect("connects");
        let head = format!(
            "POST /v1/containers HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).expect("writes the head");
        stream.write_all(&body).expect("writes the body");
        let _ = stream.shutdown(std::net::Shutdown::Both);
    })
    .await;

    assert!(
        first.await.expect("joined").is_ok(),
        "the first create finished"
    );
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    let specs = served.backend.created_specs();
    assert_eq!(
        specs.iter().map(|s| s.name.clone()).collect::<Vec<_>>(),
        vec![stratum_work_wire::runner::container_name(
            &node(),
            &lease(1)
        )],
        "only the first create reached the daemon"
    );
    let second = stratum_work_wire::runner::container_name(&node(), &lease(2));
    assert!(
        !served
            .backend
            .calls()
            .iter()
            .any(|call| matches!(call, crate::fake::FakeCall::Inspect(name) if *name == second)),
        "the disconnected create was never begun"
    );
}
