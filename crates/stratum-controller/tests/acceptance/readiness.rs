//! E1.13: readiness and the public-config hash.

use std::collections::BTreeMap;

use serde_json::json;
use stratum_controller::{ManualClock, ServeOptions};

use crate::common::{admin, apply, bind, loopback0, Server, Volume, T0};

/// E1.13: a fresh node reports 200 `unconfigured` with every field.
#[test]
fn e1_13_unconfigured() {
    let (_volume, server) = Server::fresh();
    let resp = server.get("/readyz");
    assert_eq!(resp.status, 200, "status code");
    let r = resp.json();
    assert_eq!(r["status"], "unconfigured", "status");
    assert_eq!(r["version"], env!("CARGO_PKG_VERSION"), "version");
    assert!(r["image_digests"].is_null(), "no digests supplied");
    assert_eq!(
        (r["head_revision"].as_u64(), r["active_revision"].as_u64()),
        (Some(0), Some(0)),
        "revisions"
    );
    assert!(r["public_config_hash"].is_null(), "no hash");
    assert_eq!(r["node_did"], server.node_did.to_string(), "node");
    assert_eq!(r["api_version"], 1, "api version");
    assert_eq!(r["restored"], false, "not restored");
    let health = server.get("/healthz");
    assert_eq!(
        (health.status, health.json()),
        (200, json!({"status": "ok"})),
        "healthz"
    );
}

/// E1.13: a bound node reports 200 `ready` with the active hash, and
/// supplied image digests.
#[test]
fn e1_13_ready_with_digests() {
    let volume = Volume::new();
    let mut digests = BTreeMap::new();
    digests.insert("stratumd".to_owned(), format!("sha256:{}", "ab".repeat(32)));
    let options = ServeOptions::new(&volume.state, volume.signer_admin())
        .with_listen(loopback0())
        .with_image_digests(Some(digests.clone()));
    let server = Server::try_start_with(options, &ManualClock::new(T0)).expect("start");
    let claimed = bind(&server, &volume);
    let r = server.get("/readyz").json();
    assert_eq!(r["status"], "ready", "status");
    assert_eq!(r["image_digests"], json!(digests), "digests");
    assert_eq!(
        (r["head_revision"].as_u64(), r["active_revision"].as_u64()),
        (Some(1), Some(1)),
        "revisions"
    );
    assert_eq!(
        r["public_config_hash"], claimed["public_config_hash"],
        "active hash"
    );
}

/// E1.13: a projection that cannot be written at boot gives 503 `degraded`.
#[test]
fn e1_13_degraded_when_projection_fails() {
    let (volume, server) = Server::fresh();
    bind(&server, &volume);
    server.stop();
    let path = volume.state.join("stratum.toml");
    std::fs::remove_file(&path).expect("remove");
    std::fs::create_dir(&path).expect("directory in the way");
    std::fs::write(path.join("blocker"), b"x").expect("non-empty");
    let server = Server::start(&volume.state, volume.signer_admin(), &ManualClock::new(T0));
    let resp = server.get("/readyz");
    assert_eq!(resp.status, 503, "degraded status code");
    assert_eq!(resp.json()["status"], "degraded", "degraded");
}

/// E1.13: an audit chain that fails verification at boot gives 503
/// `degraded`.
#[test]
fn e1_13_degraded_when_audit_fails() {
    let (volume, server) = Server::fresh();
    bind(&server, &volume);
    server.stop();
    let conn = rusqlite::Connection::open(volume.state.join("stratum.db")).expect("sqlite");
    conn.execute("UPDATE audit SET record = CAST(replace(CAST(record AS TEXT), 'test-node', 'xest-node') AS BLOB) WHERE seq = 1", [])
        .expect("tamper");
    conn.execute("UPDATE audit SET record = CAST(replace(CAST(record AS TEXT), 'system', 'operator') AS BLOB) WHERE seq = 1", [])
        .expect("tamper");
    drop(conn);
    let server = Server::start(&volume.state, volume.signer_admin(), &ManualClock::new(T0));
    let resp = server.get("/readyz");
    assert_eq!(resp.status, 503, "degraded status code");
    assert_eq!(resp.json()["status"], "degraded", "degraded");
}

/// E1.13: changing a secret reference leaves the public hash unchanged;
/// changing anything else changes it.
#[test]
fn e1_13_secret_reference_change_keeps_the_hash() {
    let (volume, server) = Server::fresh();
    let claimed = bind(&server, &volume);
    let original = claimed["public_config_hash"].clone();
    let secret = apply(
        &server,
        &admin(),
        1,
        "s1",
        &json!([{"path": "secrets.pod_admin_key_ref", "value": "vault:pod/admin"}]),
    );
    assert_eq!(secret.status, 200, "apply: {}", secret.text());
    assert_eq!(
        secret.json()["public_config_hash"],
        original,
        "secret reference not hashed"
    );
    let config = server
        .send(&server.signed_get(&admin(), "/api/v1/config"))
        .json();
    assert_eq!(
        config["public_config_hash"], original,
        "head hash unchanged"
    );
    assert!(
        config["config"].get("secrets.pod_admin_key_ref").is_none(),
        "public view omits the reference"
    );
    let named = apply(
        &server,
        &admin(),
        2,
        "s2",
        &json!([{"path": "node.name", "value": "renamed"}]),
    );
    assert_ne!(
        named.json()["public_config_hash"],
        original,
        "public change changes the hash"
    );
}
