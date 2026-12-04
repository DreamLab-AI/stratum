//! E1.5: the projection is repaired from the store at boot, and bootstrap
//! stays closed.

use serde_json::json;
use stratum_store::Store;

use crate::common::{admin, bind, challenge, head_revision, Server, Volume};

fn repaired_records(state: &std::path::Path) -> usize {
    let store = Store::open(state.join("stratum.db")).expect("store");
    store
        .audit_entries(0, 10_000)
        .expect("entries")
        .iter()
        .filter(|e| e.record().action() == "config.projection_repaired")
        .count()
}

fn bound_volume() -> (Volume, Server, String) {
    let (volume, server) = Server::fresh();
    bind(&server, &volume);
    let head = std::fs::read_to_string(volume.state.join("stratum.toml")).expect("projection");
    (volume, server, head)
}

fn reboot_and_check(
    volume: &Volume,
    server: Server,
    head: &str,
    what: &str,
    expected_repairs: usize,
) {
    let clock = server.clock.clone();
    server.stop();
    let server = Server::start(&volume.state, volume.signer_admin(), &clock);
    let on_disk = std::fs::read_to_string(volume.state.join("stratum.toml")).expect("projection");
    assert_eq!(on_disk, head, "{what}: file rewritten from the store");
    assert_eq!(
        repaired_records(&volume.state),
        expected_repairs,
        "{what}: repair audited"
    );
    assert_eq!(head_revision(&volume.state), 1, "{what}: state unchanged");
    assert!(
        !volume.state.join("bootstrap-token").exists(),
        "{what}: no token written"
    );
    assert_eq!(
        server.get("/readyz").json()["status"],
        "ready",
        "{what}: still bound"
    );
    let resp = challenge(&server, &admin().public(), 1, &json!([]));
    assert_eq!(resp.status, 401, "{what}: bootstrap closed without auth");
    let body =
        json!({"did": admin().public().to_string(), "base_revision": 1, "changes": []}).to_string();
    let signed =
        server.send(&server.signed_post(&admin(), "/api/v1/bootstrap/challenge", body.as_bytes()));
    assert_eq!(
        signed.status, 409,
        "{what}: bootstrap closed for the administrator"
    );
}

/// E1.5: a removed file (a crash between commit and projection) is
/// repaired at boot.
#[test]
fn e1_5_removed_file_is_repaired() {
    let (volume, server, head) = bound_volume();
    std::fs::remove_file(volume.state.join("stratum.toml")).expect("remove");
    reboot_and_check(&volume, server, &head, "removed", 1);
}

/// E1.5: a corrupted file is overwritten from the store.
#[test]
fn e1_5_corrupted_file_is_overwritten() {
    let (volume, server, head) = bound_volume();
    std::fs::write(volume.state.join("stratum.toml"), b"\x00\xff not toml [[[").expect("corrupt");
    reboot_and_check(&volume, server, &head, "corrupted", 1);
}

/// E1.5: a hand-edited (valid) file is overwritten and never becomes state.
#[test]
fn e1_5_hand_edited_file_is_overwritten() {
    let (volume, server, head) = bound_volume();
    let edited = head.replace("name = \"test-node\"", "name = \"hand-edited\"");
    assert_ne!(edited, head, "edit applied");
    std::fs::write(volume.state.join("stratum.toml"), edited).expect("edit");
    reboot_and_check(&volume, server, &head, "hand-edited", 1);
}

/// E1.5: an intact file is left alone and nothing is audited.
#[test]
fn e1_5_intact_file_is_not_rewritten() {
    let (volume, server, head) = bound_volume();
    reboot_and_check(&volume, server, &head, "intact", 0);
}
