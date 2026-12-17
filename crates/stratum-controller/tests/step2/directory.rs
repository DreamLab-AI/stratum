//! The directory on `gate.sock` (E2.14's controller half) and low space
//! (E2.20).

use std::time::{Duration, Instant};

use serde_json::{json, Value};
use stratum_controller::ManualFreeSpace;

use crate::common::{
    active, admin, bind, gate_id, poll, provisioned, tenant_a, tenant_b, PodStandIn, Poll, Start,
    Volume, ORIGIN,
};

fn first(gate: &std::path::Path) -> Value {
    let resp = poll(
        gate,
        &Poll {
            gate: &gate_id(1),
            applied: None,
            drained: false,
            tainted: false,
            wait: 30,
        },
    );
    assert_eq!(resp.status, 200, "directory: {}", resp.text());
    resp.json()
}

/// E2.14: a gate with no epoch is answered at once with the whole
/// directory; a gate that is current waits up to `wait`; a change wakes a
/// waiting poll at once; another epoch is answered at once.
#[test]
fn e2_14_epoch_immediate_answer_and_long_poll() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod).run();
    bind(&node, &volume, &[]);
    let started = Instant::now();
    let answer = first(&node.gate);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "immediate with no epoch"
    );
    let epoch = answer["epoch"].as_str().expect("epoch").to_owned();
    assert_eq!(epoch.len(), 32, "16 bytes of hex");
    assert_eq!(answer["lease_secs"], 300, "lease");
    assert_eq!(answer["canonical_origin"], ORIGIN, "origin");
    assert_eq!(answer["pod_writes"], "open", "writes open");
    assert_eq!(answer["members"], json!([]), "no members");
    assert_eq!(
        answer["limits"],
        json!({"max_pod_body_bytes": 16_777_216, "admission_requests_per_minute": 30}),
        "limits"
    );
    let rev = answer["rev"].as_u64().expect("rev");
    assert!(rev >= 1, "counts from 1");

    // Current: waits for the whole `wait`.
    let started = Instant::now();
    let idle = poll(
        &node.gate,
        &Poll {
            gate: &gate_id(1),
            applied: Some((&epoch, rev)),
            drained: false,
            tainted: false,
            wait: 1,
        },
    );
    assert!(
        started.elapsed() >= Duration::from_millis(900),
        "waited for the long poll"
    );
    assert_eq!(idle.json()["rev"].as_u64(), Some(rev), "no change");

    // A change wakes a waiting poll.
    let socket = node.gate.clone();
    let epoch_for_poll = epoch.clone();
    let waiter = std::thread::spawn(move || {
        let started = Instant::now();
        let resp = poll(
            &socket,
            &Poll {
                gate: &gate_id(1),
                applied: Some((&epoch_for_poll, rev)),
                drained: false,
                tainted: false,
                wait: 30,
            },
        );
        (started.elapsed(), resp)
    });
    std::thread::sleep(Duration::from_millis(300));
    provisioned(&node, &tenant_a());
    let (elapsed, resp) = waiter.join().expect("waiter");
    assert!(
        elapsed < Duration::from_secs(20),
        "woken by the change, not the wait"
    );
    let changed = resp.json();
    assert!(
        changed["rev"].as_u64().expect("rev") > rev,
        "newer revision"
    );
    let pk = tenant_a().public().to_hex();
    assert_eq!(
        changed["members"],
        json!([{"pk": pk, "state": "provisioned", "over_quota": false}]),
        "provisioned member listed: {changed}"
    );

    // Another epoch: answered at once even with a high `after`.
    let started = Instant::now();
    let other = poll(
        &node.gate,
        &Poll {
            gate: &gate_id(1),
            applied: Some((&"ab".repeat(16), 1_000_000)),
            drained: false,
            tainted: false,
            wait: 30,
        },
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "immediate for another epoch"
    );
    assert_eq!(other.json()["epoch"], epoch.as_str(), "this epoch");
}

/// E2.14: a restarted controller has a new epoch and a lower revision, and
/// a gate holding the old epoch and a high revision is answered at once.
#[test]
fn e2_14_restart_gives_a_new_epoch() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod).run();
    bind(&node, &volume, &[]);
    active(&node, &tenant_a());
    for _ in 0..5 {
        node.admin_post(
            &admin(),
            "/api/v1/config/apply",
            json!({
                "node": node.did.to_string(),
                "operation_id": crate::common::op("apply"),
                "base_revision": node.store().head_revision().expect("head").get(),
                "changes": [{"path": "node.name", "value": crate::common::op("name")}],
            })
            .to_string()
            .as_bytes(),
        );
    }
    let before = first(&node.gate);
    let old_epoch = before["epoch"].as_str().expect("epoch").to_owned();
    let old_rev = before["rev"].as_u64().expect("rev");
    node.stop();
    let node = Start::new(&volume, &pod).run();
    let started = Instant::now();
    let after = poll(
        &node.gate,
        &Poll {
            gate: &gate_id(1),
            applied: Some((&old_epoch, old_rev)),
            drained: false,
            tainted: false,
            wait: 30,
        },
    )
    .json();
    assert!(started.elapsed() < Duration::from_secs(5), "immediate");
    assert_ne!(after["epoch"], old_epoch.as_str(), "new epoch");
    assert!(
        after["rev"].as_u64().expect("rev") < old_rev,
        "lower revision: {after}"
    );
    assert_eq!(
        after["members"],
        json!([{"pk": tenant_a().public().to_hex(), "state": "active", "over_quota": false}]),
        "membership read from the store"
    );
}

/// The directory lists `provisioned` and `active` members, each with
/// `over_quota` (always present since Step 3a); `reserved` ones are not
/// listed. Suspended members are covered by the Step 3a tests.
#[test]
fn directory_lists_provisioned_and_active_members_only() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod).run();
    bind(&node, &volume, &[]);
    active(&node, &tenant_a());
    provisioned(&node, &tenant_b());
    pod.set(|b| b.fail_next = u32::MAX);
    crate::common::admit(&node, &crate::common::stranger());
    let mut members: Vec<Value> = first(&node.gate)["members"]
        .as_array()
        .expect("array")
        .clone();
    members.sort_by_key(|m| m["pk"].as_str().unwrap_or_default().to_owned());
    let mut expected = vec![
        json!({"pk": tenant_a().public().to_hex(), "state": "active", "over_quota": false}),
        json!({"pk": tenant_b().public().to_hex(), "state": "provisioned", "over_quota": false}),
    ];
    expected.sort_by_key(|m| m["pk"].as_str().unwrap_or_default().to_owned());
    assert_eq!(members, expected, "reserved members are not listed");
}

/// E2.20: free space below `limits.min_pod_free_bytes` publishes
/// `low_space` and a new revision; space returning reopens writes.
#[test]
fn e2_20_low_space_is_published() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let space = ManualFreeSpace::new(10 * 1024 * 1024 * 1024);
    let mut start = Start::new(&volume, &pod);
    start.free_space = space.clone();
    let node = start.run();
    bind(
        &node,
        &volume,
        &[json!({"path": "limits.min_pod_free_bytes", "value": 5_000_000_000_u64})],
    );
    let open = first(&node.gate);
    assert_eq!(open["pod_writes"], "open", "open");
    let epoch = open["epoch"].as_str().expect("epoch").to_owned();
    let rev = open["rev"].as_u64().expect("rev");
    let socket = node.gate.clone();
    let waiter = std::thread::spawn(move || {
        poll(
            &socket,
            &Poll {
                gate: &gate_id(1),
                applied: Some((&epoch, rev)),
                drained: false,
                tainted: false,
                wait: 30,
            },
        )
        .json()
    });
    space.set(4_999_999_999);
    let low = waiter.join().expect("waiter");
    assert_eq!(low["pod_writes"], "low_space", "low: {low}");
    assert!(
        low["rev"].as_u64().expect("rev") > rev,
        "a change the gate sees"
    );
    let ready = node.admin(crate::common::Req::get("/readyz")).json();
    assert_eq!(
        ready["pod"]["free_bytes"], 4_999_999_999_u64,
        "readyz reports free bytes"
    );
    space.set(6_000_000_000);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if first(&node.gate)["pod_writes"] == "open" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "writes reopen when space returns"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Reads one HTTP/1.1 response from `stream` by its `Content-Length`,
/// leaving the connection open.
fn read_one(stream: &mut std::os::unix::net::UnixStream) -> (u16, Value) {
    use std::io::Read as _;
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).expect("response head");
        head.push(byte[0]);
    }
    let text = String::from_utf8_lossy(&head).into_owned();
    let status = text
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .expect("status");
    let length: usize = text
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse().expect("length"))
        })
        .expect("content-length");
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body).expect("body");
    (status, serde_json::from_slice(&body).expect("json"))
}

/// E2.14: a long poll outlives the connection's head deadline, and a gate
/// that keeps its connection open is answered again on it; the deadline
/// covers only the wait for each request head.
#[test]
fn e2_14_long_poll_and_kept_alive_connection_outlive_the_head_deadline() {
    use std::io::Write as _;

    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod)
        .tune(|options| {
            options.with_read_timeouts(Duration::from_millis(300), Duration::from_millis(300))
        })
        .run();
    bind(&node, &volume, &[]);
    let answer = first(&node.gate);
    let epoch = answer["epoch"].as_str().expect("epoch").to_owned();
    let rev = answer["rev"].as_u64().expect("rev");

    let mut stream = std::os::unix::net::UnixStream::connect(&node.gate).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("timeout");
    let request = |wait: u64| {
        format!(
            "GET {} HTTP/1.1\r\nHost: gate\r\n\r\n",
            Poll {
                // The gate `first` used: the node serves one gate (E3a.2).
                gate: &gate_id(1),
                applied: Some((&epoch, rev)),
                drained: false,
                tainted: false,
                wait,
            }
            .path()
        )
    };
    let started = Instant::now();
    stream
        .write_all(request(2).as_bytes())
        .expect("first request");
    let (status, body) = read_one(&mut stream);
    assert_eq!(status, 200, "long poll answered: {body}");
    assert!(
        started.elapsed() >= Duration::from_millis(1900),
        "waited the full two seconds, past the 300 ms head deadline"
    );
    std::thread::sleep(Duration::from_millis(100));
    stream
        .write_all(request(0).as_bytes())
        .expect("second request");
    let (status, body) = read_one(&mut stream);
    assert_eq!(status, 200, "kept-alive connection answered again: {body}");
    assert_eq!(body["epoch"], epoch.as_str(), "same epoch");
}

/// K17: the gate socket answers `GET /internal/v1/directory` only. `HEAD`
/// is 405 with `Allow: GET` and records no gate report.
///
/// That no report was recorded is shown through a backup: gate A reports,
/// then a `HEAD` names gate B. Had the `HEAD` been recorded, the backup
/// would take B as the paused gate and refuse A's drained report as a
/// changed boot identifier.
#[test]
fn k17_head_on_the_directory_is_refused_and_not_recorded() {
    let (_volume, _pod, node, _identity) =
        crate::backup::node_with_recipient(Duration::from_secs(10));
    let gate_a = gate_id(0xa1);
    let gate_b = gate_id(0xb2);
    let first = poll(
        &node.gate,
        &Poll {
            gate: &gate_a,
            applied: None,
            drained: false,
            tainted: false,
            wait: 0,
        },
    )
    .json();
    let epoch = first["epoch"].as_str().expect("epoch").to_owned();
    let rev = first["rev"].as_u64().expect("rev");

    // Gate A's long poll is recorded on arrival and answers at the pause.
    let socket = node.gate.clone();
    let (epoch_a, a) = (epoch.clone(), gate_a.clone());
    let long_poll = std::thread::spawn(move || {
        poll(
            &socket,
            &Poll {
                gate: &a,
                applied: Some((&epoch_a, rev)),
                drained: false,
                tainted: false,
                wait: 30,
            },
        )
    });
    std::thread::sleep(Duration::from_millis(300));

    let head_path = Poll {
        gate: &gate_b,
        applied: None,
        drained: true,
        tainted: false,
        wait: 0,
    }
    .path();
    let head = crate::common::send_unix(&node.gate, &crate::common::Req::new("HEAD", &head_path));
    assert_eq!(head.status, 405, "HEAD refused");
    assert_eq!(head.header("allow"), Some("GET"), "Allow names GET");

    let body = crate::backup::backup_body(&node);
    let req = node.admin_post_req(&admin(), "/api/v1/backup", &body);
    let addr = node.addr;
    let backup =
        std::thread::spawn(move || crate::common::send_tcp(addr, &req.host(&addr.to_string())));

    let paused = long_poll.join().expect("long poll");
    assert_eq!(paused.json()["pod_writes"], "paused", "the pause woke A");
    let paused_rev = paused.json()["rev"].as_u64().expect("rev");
    let drained = poll(
        &node.gate,
        &Poll {
            gate: &gate_a,
            applied: Some((&epoch, paused_rev)),
            drained: true,
            tainted: false,
            wait: 0,
        },
    );
    assert_eq!(drained.status, 200, "drained report: {}", drained.text());
    let backup = backup.join().expect("backup");
    assert_eq!(
        backup.status,
        200,
        "A was the paused gate: {}",
        backup.text()
    );
}

/// Forum tier FT6 (controller half) and FT7's wire: the directory always
/// carries `browser_origins`, empty by default; a live apply of
/// `node.browser_origins` moves the revision, so a gate's waiting poll is
/// answered at once with the new list rather than at the end of its wait,
/// and removing the entry is published the same way.
#[test]
fn ft6_a_live_browser_origins_apply_wakes_the_gate_with_the_new_list() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod).run();
    bind(&node, &volume, &[]);
    let answer = first(&node.gate);
    assert_eq!(answer["browser_origins"], json!([]), "empty by default");
    let mut epoch = answer["epoch"].as_str().expect("epoch").to_owned();
    let mut rev = answer["rev"].as_u64().expect("rev");
    for list in [json!(["https://forum.example"]), json!([])] {
        let socket = node.gate.clone();
        let epoch_for_poll = epoch.clone();
        let waiter = std::thread::spawn(move || {
            let started = Instant::now();
            let resp = poll(
                &socket,
                &Poll {
                    gate: &gate_id(1),
                    applied: Some((&epoch_for_poll, rev)),
                    drained: false,
                    tainted: false,
                    wait: 30,
                },
            );
            (started.elapsed(), resp)
        });
        std::thread::sleep(Duration::from_millis(300));
        let resp = node.admin_post(
            &admin(),
            "/api/v1/config/apply",
            json!({
                "node": node.did.to_string(),
                "operation_id": crate::common::op("origins"),
                "base_revision": node.store().head_revision().expect("head").get(),
                "changes": [{"path": "node.browser_origins", "value": list}],
            })
            .to_string()
            .as_bytes(),
        );
        assert_eq!(resp.status, 200, "applied: {}", resp.text());
        assert_eq!(
            resp.json()["restart_required"],
            false,
            "live: {}",
            resp.text()
        );
        let (elapsed, resp) = waiter.join().expect("waiter");
        assert!(
            elapsed < Duration::from_secs(20),
            "woken by the apply, not the wait"
        );
        // Another revision (a reconcile after the apply) may wake the poll
        // first; each later poll is answered at once until the list lands.
        let mut changed = resp.json();
        let deadline = Instant::now() + Duration::from_secs(20);
        while changed["browser_origins"] != list {
            assert!(Instant::now() < deadline, "the list never arrived");
            assert!(
                changed["rev"].as_u64().expect("rev") > rev,
                "newer revision: {changed}"
            );
            let held = (
                changed["epoch"].as_str().expect("epoch").to_owned(),
                changed["rev"].as_u64().expect("rev"),
            );
            changed = poll(
                &node.gate,
                &Poll {
                    gate: &gate_id(1),
                    applied: Some((&held.0, held.1)),
                    drained: false,
                    tainted: false,
                    wait: 1,
                },
            )
            .json();
        }
        assert!(
            changed["rev"].as_u64().expect("rev") > rev,
            "newer revision: {changed}"
        );
        epoch = changed["epoch"].as_str().expect("epoch").to_owned();
        rev = changed["rev"].as_u64().expect("rev");
    }
}

/// Applies `changes` as the administrator under `operation`, and returns
/// the answer.
fn apply_as(node: &crate::common::Node, operation: &str, changes: &Value) -> Value {
    let resp = node.admin_post(
        &admin(),
        "/api/v1/config/apply",
        json!({
            "node": node.did.to_string(),
            "operation_id": crate::common::op(operation),
            "base_revision": node.store().head_revision().expect("head").get(),
            "changes": changes,
        })
        .to_string()
        .as_bytes(),
    );
    assert_eq!(resp.status, 200, "applied: {}", resp.text());
    resp.json()
}

/// FT74 (origins): removing an entry from `node.browser_origins` reaches
/// the gate at once even when the same apply carries a restart-class
/// change, so the revision is not activated until the restart: the
/// directory revision rises and its list drops the entry. An entry added
/// in such an apply is not published before the restart: until then the
/// list is the entries in both the running configuration and the applied
/// one. A lower `limits.admission_requests_per_minute` in the same apply
/// is published at once too: the smaller of the two values (review FT-2,
/// N1).
#[test]
fn ft74_an_origin_removed_beside_a_restart_change_leaves_the_directory_at_once() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod).run();
    bind(
        &node,
        &volume,
        &[json!({
            "path": "node.browser_origins",
            "value": ["https://forum.example", "https://other.example"],
        })],
    );
    let before = first(&node.gate);
    assert_eq!(
        before["browser_origins"],
        json!(["https://forum.example", "https://other.example"]),
        "listed"
    );
    let mixed = apply_as(
        &node,
        "mixed-remove",
        &json!([
            {"path": "node.browser_origins", "value": ["https://forum.example", "https://new.example"]},
            {"path": "limits.admission_requests_per_minute", "value": 3},
            {"path": "listen.address", "value": "127.0.0.1:7999"},
        ]),
    );
    assert_eq!(mixed["restart_required"], true, "not live: {mixed}");
    let after = first(&node.gate);
    assert_eq!(
        after["browser_origins"],
        json!(["https://forum.example"]),
        "removed at once, the addition waits for the restart"
    );
    assert_eq!(
        after["limits"]["admission_requests_per_minute"], 3,
        "a lower admission rate counts at once (review FT-2, N1): {after}"
    );
    assert!(
        after["rev"].as_u64().expect("rev") > before["rev"].as_u64().expect("rev")
            || after["epoch"] != before["epoch"],
        "a newer directory: {after}"
    );
}

/// FT75 (controller half): the directory lists the stewards in force, an
/// empty list while none is, and a steward removed beside a restart-class
/// change is left out at once, as FT74 leaves out an origin.
#[test]
fn ft75_the_directory_lists_the_stewards_in_force() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod).run();
    bind(&node, &volume, &[]);
    assert_eq!(first(&node.gate)["stewards"], json!([]), "none listed");
    let (one, two) = ("44".repeat(32), "55".repeat(32));
    let keys: Vec<String> = [&one, &two]
        .iter()
        .map(|hex| {
            stratum_node_core::NostrSecretKey::from_hex(hex)
                .expect("key")
                .public()
                .to_hex()
        })
        .collect();
    apply_as(
        &node,
        "stewards",
        &json!([{"path": "membership.stewards", "value": keys}]),
    );
    assert_eq!(first(&node.gate)["stewards"], json!(keys), "listed");
    let mixed = apply_as(
        &node,
        "mixed",
        &json!([
            {"path": "membership.stewards", "value": [keys[1]]},
            {"path": "listen.address", "value": "127.0.0.1:7999"},
        ]),
    );
    assert_eq!(mixed["restart_required"], true, "not live: {mixed}");
    assert_eq!(
        first(&node.gate)["stewards"],
        json!([keys[1]]),
        "the removal is published at once"
    );
}

/// Issue #99: one member row that does not decode no longer stops the
/// directory or the member list for the others. The member of that row is in
/// neither (so the gate refuses it), and the member list names the row.
#[test]
fn issue_99_one_undecodable_member_row_leaves_the_others_served() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod).run();
    bind(&node, &volume, &[]);
    active(&node, &tenant_a());
    active(&node, &tenant_b());
    let damaged = tenant_a().public();

    // The state column has a CHECK constraint: the row is damaged with the
    // checks off, as on the host run that found this.
    let conn = rusqlite::Connection::open(node.state.join("stratum.db")).expect("raw connection");
    conn.execute_batch("PRAGMA ignore_check_constraints = ON")
        .expect("pragma");
    let changed = conn
        .execute(
            "UPDATE member SET state = 'bogus' WHERE did = ?1",
            [damaged.to_string()],
        )
        .expect("damage the row");
    assert_eq!(changed, 1, "one row damaged");
    drop(conn);

    let directory = first(&node.gate);
    assert_eq!(
        directory["members"],
        json!([{"pk": tenant_b().public().to_hex(), "state": "active", "over_quota": false}]),
        "the directory lists the sound member only"
    );

    let listed = node.admin_get(&admin(), "/api/v1/members");
    assert_eq!(listed.status, 200, "member list: {}", listed.text());
    let listed = listed.json();
    let dids: Vec<&str> = listed["members"]
        .as_array()
        .expect("members")
        .iter()
        .filter_map(|m| m["did"].as_str())
        .collect();
    assert_eq!(dids, [tenant_b().public().to_string()], "{listed}");
    let rows = listed["undecodable"].as_array().expect("undecodable");
    assert_eq!(rows.len(), 1, "{listed}");
    assert!(
        rows[0]
            .as_str()
            .is_some_and(|row| row.contains(&damaged.to_string())),
        "the row is named: {listed}"
    );
    // `used` is a count by state in SQL, so a row whose state is the damaged
    // column is not in it: this kind of damage frees the slot in the count.
    // Pinned here as observed, not as wanted.
    assert_eq!(listed["used"], 1, "{listed}");
}
