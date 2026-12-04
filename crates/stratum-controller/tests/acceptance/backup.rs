//! E1.15: backup refusal, success, interruption and plaintext search.

use base64::Engine as _;
use serde_json::{json, Value};
use stratum_controller::{BackupStage, ManualClock, ServeOptions};
use stratum_node_core::{DidNostr, SignedEvent};
use stratum_store::Store;

use crate::common::{
    admin, apply, audit_len, backup_body, bind, bind_with, initial_changes, listing, loopback0,
    pq_identity, unseal, unseal_into, Server, Volume, T0,
};

/// The node key's 32 raw bytes, read from the signer's v2 keystore directory.
pub(crate) fn node_key_bytes(keys_dir: &std::path::Path, node_did: &DidNostr) -> Vec<u8> {
    let text = std::fs::read_to_string(keys_dir.join(node_did.to_hex())).expect("keystore");
    hex::decode(text.lines().nth(1).expect("key line")).expect("hex key")
}

/// Every encoding of a secret that must never appear.
pub(crate) fn encodings(raw: &[u8]) -> Vec<Vec<u8>> {
    let hex_lower = hex::encode(raw);
    let nsec = bech32::encode::<bech32::Bech32>(bech32::Hrp::parse("nsec").expect("hrp"), raw)
        .expect("bech32");
    vec![
        raw.to_vec(),
        hex_lower.clone().into_bytes(),
        hex_lower.to_uppercase().into_bytes(),
        nsec.into_bytes(),
        base64::engine::general_purpose::STANDARD
            .encode(raw)
            .into_bytes(),
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(raw)
            .into_bytes(),
        base64::engine::general_purpose::STANDARD
            .encode(&hex_lower)
            .into_bytes(),
    ]
}

pub(crate) fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// A bound node whose configuration and signer both list one fresh
/// post-quantum recipient.
pub(crate) fn node_with_recipient() -> (Volume, Server, String) {
    let (volume, server) = Server::fresh();
    let (identity, recipient) = pq_identity();
    volume.set_signer_recipients(std::slice::from_ref(&recipient));
    let mut changes = initial_changes(&volume);
    changes
        .as_array_mut()
        .expect("array")
        .push(json!({"path": "backup.age_recipients", "value": [recipient]}));
    bind_with(&server, &admin(), &changes);
    (volume, server, identity)
}

fn backup_dirs(volume: &Volume) -> Vec<String> {
    listing(&volume.backups)
}

/// E1.15: with no recipient the backup is refused, nothing is created, and
/// the refusal is recorded once as the stored result.
#[test]
fn e1_15_no_recipient_refuses_once() {
    let (volume, server) = Server::fresh();
    bind(&server, &volume);
    let before = audit_len(&server.state);
    let request = server.signed_post(&admin(), "/api/v1/backup", &backup_body(&server, "b1"));
    let first = server.send(&request);
    assert_eq!(first.status, 409, "refused: {}", first.text());
    assert_eq!(first.code(), "backup_refused", "code");
    assert!(backup_dirs(&volume).is_empty(), "no backup artefacts");
    assert_eq!(
        audit_len(&server.state),
        before + 1,
        "refusal recorded once"
    );
    let repeat = server.send(&request);
    assert_eq!(
        (repeat.status, &repeat.body),
        (first.status, &first.body),
        "same stored refusal"
    );
    let retry =
        server.send(&server.signed_post(&admin(), "/api/v1/backup", &backup_body(&server, "b1")));
    assert_eq!(
        retry.body, first.body,
        "operation-id retry gets the stored refusal"
    );
    assert_eq!(
        audit_len(&server.state),
        before + 1,
        "nothing added by repeats"
    );
    let store = Store::open(server.state.join("stratum.db")).expect("store");
    let refusals = store
        .audit_entries(0, 1000)
        .expect("entries")
        .iter()
        .filter(|e| e.record().action() == "backup.refused")
        .count();
    assert_eq!(refusals, 1, "one refusal record");
    assert!(backup_dirs(&volume).is_empty(), "still no artefacts");
}

/// E1.15: a backup holds exactly the four files, a manifest signed by the
/// node over their hashes and the snapshot's own audit tail, and no
/// plaintext key bytes. Review S43: the store snapshot and the
/// configuration are `age`-encrypted to the backup recipients (format 3);
/// no published file carries a SQLite header or the configuration text.
#[test]
fn e1_15_backup_succeeds_and_holds_no_plaintext_key() {
    let (volume, server, identity) = node_with_recipient();
    let request = server.signed_post(&admin(), "/api/v1/backup", &backup_body(&server, "full"));
    let resp = server.send(&request);
    assert_eq!(resp.status, 200, "backup: {}", resp.text());
    let body = resp.json();
    let dirs = backup_dirs(&volume);
    assert_eq!(dirs.len(), 1, "one backup directory: {dirs:?}");
    let name = &dirs[0];
    assert!(
        name.starts_with(&format!("backup-{T0}-")) && name.len() == "backup-".len() + 10 + 1 + 8,
        "name {name}"
    );
    let dir = volume.backups.join(name);
    assert_eq!(
        body["directory"],
        dir.display().to_string(),
        "directory reported"
    );
    assert_eq!(
        listing(&dir),
        [
            "manifest.json",
            "node-key.age",
            "stratum.db.age",
            "stratum.toml.age"
        ],
        "exact files"
    );

    let event =
        SignedEvent::from_json(&std::fs::read(dir.join("manifest.json")).expect("manifest"))
            .expect("signed event");
    assert_eq!(
        serde_json::to_value(&event).expect("json"),
        body["manifest"],
        "response carries the manifest"
    );
    let content = stratum_signer::verify_backup_manifest(&event, &server.node_did)
        .expect("signed by the node");
    let manifest: Value = serde_json::from_str(content).expect("manifest json");
    assert_eq!(manifest["format_version"], 3, "format version");
    assert_eq!(manifest["node_did"], server.node_did.to_string(), "node");
    assert_eq!(manifest["config_revision"], 1, "revision");
    assert_eq!(
        manifest["audit_checkpoint"], body["checkpoint"],
        "checkpoint reported"
    );
    for file in manifest["files"].as_array().expect("files") {
        let bytes = std::fs::read(dir.join(file["name"].as_str().expect("name"))).expect("file");
        assert_eq!(
            file["size"].as_u64(),
            Some(u64::try_from(bytes.len()).expect("len")),
            "size of {}",
            file["name"]
        );
        assert_eq!(
            file["sha256"],
            hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&bytes)),
            "hash of {}",
            file["name"]
        );
    }
    let head_text = std::fs::read_to_string(volume.state.join("stratum.toml")).expect("head");
    for file in listing(&dir) {
        let bytes = std::fs::read(dir.join(&file)).expect("file");
        assert!(
            !contains(&bytes, b"SQLite format 3"),
            "{file} holds no plaintext database"
        );
        assert!(
            !contains(&bytes, head_text.as_bytes()),
            "{file} holds no plaintext configuration"
        );
    }
    let work = tempfile::tempdir().expect("work");
    let plain_db = work.path().join("stratum.db");
    unseal_into(&dir.join("stratum.db.age"), &identity, &plain_db);
    let snapshot = Store::open_read_only(&plain_db).expect("snapshot");
    assert_eq!(
        snapshot.verify_audit().expect("snapshot chain").to_string(),
        manifest["audit_checkpoint"].as_str().expect("cp"),
        "checkpoint is the snapshot's own tail"
    );
    let config =
        String::from_utf8(unseal(&dir.join("stratum.toml.age"), &identity)).expect("config text");
    assert_eq!(config, head_text, "head text exported");
    assert!(
        listing(&volume.state)
            .iter()
            .all(|name| !name.starts_with(".backup-snapshot-")),
        "no plaintext snapshot left in the state directory"
    );

    let key = node_key_bytes(&volume.signer.keys, &server.node_did);
    for file in listing(&dir) {
        let bytes = std::fs::read(dir.join(&file)).expect("file");
        for needle in encodings(&key) {
            assert!(
                !contains(&bytes, &needle),
                "{file} holds no encoding of the key"
            );
        }
    }
    let before = audit_len(&server.state);
    let repeat = server.send(&request);
    assert_eq!(repeat.body, resp.body, "repeat returns the stored result");
    assert_eq!(backup_dirs(&volume).len(), 1, "no second directory");
    let retry =
        server.send(&server.signed_post(&admin(), "/api/v1/backup", &backup_body(&server, "full")));
    assert_eq!(
        retry.body, resp.body,
        "operation-id retry returns the stored result"
    );
    assert_eq!(
        backup_dirs(&volume).len(),
        1,
        "retry removed its own directory"
    );
    assert_eq!(audit_len(&server.state), before, "repeats add nothing");
}

/// E1.15: a failure at any staging step leaves no partial directory and
/// records nothing.
#[test]
fn e1_15_failure_during_staging_leaves_nothing() {
    for stage in [
        BackupStage::Snapshot,
        BackupStage::Config,
        BackupStage::Key,
        BackupStage::Manifest,
        BackupStage::Rename,
    ] {
        let (volume, server, _identity) = node_with_recipient();
        server.stop();
        let options = ServeOptions::new(&volume.state, volume.signer_admin())
            .with_listen(loopback0())
            .with_backup_fault(stage);
        let server = Server::try_start_with(options, &ManualClock::new(T0)).expect("start");
        let before = audit_len(&volume.state);
        let resp = server.send(&server.signed_post(
            &admin(),
            "/api/v1/backup",
            &backup_body(&server, "f"),
        ));
        assert_eq!(resp.status, 500, "{stage:?}: failed: {}", resp.text());
        assert_eq!(resp.code(), "internal", "{stage:?}: code");
        assert!(
            backup_dirs(&volume).is_empty(),
            "{stage:?}: no partial directory: {:?}",
            backup_dirs(&volume)
        );
        assert_eq!(
            audit_len(&volume.state),
            before,
            "{stage:?}: nothing recorded"
        );
    }
}

/// E1.15: staging directories left by a killed run are removed at start,
/// and finished backups are kept.
#[test]
fn e1_15_stale_staging_is_removed_at_start() {
    let (volume, server, _identity) = node_with_recipient();
    let ok =
        server.send(&server.signed_post(&admin(), "/api/v1/backup", &backup_body(&server, "keep")));
    assert_eq!(ok.status, 200, "backup");
    server.stop();
    let stale = volume.backups.join(".staging-backup-1-deadbeef");
    std::fs::create_dir(&stale).expect("stale staging");
    std::fs::write(stale.join("stratum.db"), b"partial").expect("partial file");
    let _server = Server::start(&volume.state, volume.signer_admin(), &ManualClock::new(T0));
    let names = backup_dirs(&volume);
    assert_eq!(
        names.len(),
        1,
        "only the finished backup remains: {names:?}"
    );
    assert!(names[0].starts_with("backup-"), "finished backup kept");
}

/// E1.15: a recipient applied later is used live, without a restart.
#[test]
fn e1_15_recipient_applied_live() {
    let (volume, server) = Server::fresh();
    bind(&server, &volume);
    let (_identity, recipient) = pq_identity();
    volume.set_signer_recipients(std::slice::from_ref(&recipient));
    let resp = apply(
        &server,
        &admin(),
        1,
        "r",
        &json!([{"path": "backup.age_recipients", "value": [recipient]}]),
    );
    assert_eq!(resp.json()["restart_required"], false, "live class");
    let backup =
        server.send(&server.signed_post(&admin(), "/api/v1/backup", &backup_body(&server, "live")));
    assert_eq!(
        backup.status,
        200,
        "backup with live recipient: {}",
        backup.text()
    );
    let did: DidNostr = backup.json()["manifest"]["pubkey"]
        .as_str()
        .map(|hex| format!("did:nostr:{hex}"))
        .expect("pubkey")
        .parse()
        .expect("did");
    assert_eq!(did, server.node_did, "manifest signed by the node key");
}

/// Round 3 review A22: start-up removes only directories named exactly as
/// a backup's staging directory and owned by this user. Other entries that
/// merely begin `.staging-` (a hand-made directory, near-miss names, a
/// regular file, a symbolic link to a directory) are kept, contents and
/// all. Before the fix every `.staging-*` entry was removed.
#[test]
fn a22_start_up_removes_only_exact_staging_directories() {
    let (volume, server, _identity) = node_with_recipient();
    server.stop();
    std::fs::create_dir_all(&volume.backups).expect("backup directory");
    let exact = volume.backups.join(".staging-backup-1-deadbeef");
    std::fs::create_dir(&exact).expect("stale staging");
    std::fs::write(exact.join("stratum.db"), b"partial").expect("partial file");
    let elsewhere = volume.dir.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).expect("link target");
    std::fs::write(elsewhere.join("keep"), b"keep").expect("target content");
    let mut kept = Vec::new();
    for dir in [
        ".staging-import",
        ".staging-backup-1-DEADBEEF",
        ".staging-backup-1-deadbeef0",
        ".staging-backup-x-deadbeef",
    ] {
        let path = volume.backups.join(dir);
        std::fs::create_dir(&path).expect("unrelated directory");
        std::fs::write(path.join("data"), b"keep").expect("unrelated content");
        kept.push(dir);
    }
    std::fs::write(volume.backups.join(".staging-backup-2-deadbeef"), b"keep")
        .expect("regular file with a staging name");
    kept.push(".staging-backup-2-deadbeef");
    std::os::unix::fs::symlink(
        &elsewhere,
        volume.backups.join(".staging-backup-3-deadbeef"),
    )
    .expect("symlink with a staging name");
    kept.push(".staging-backup-3-deadbeef");

    let _server = Server::start(&volume.state, volume.signer_admin(), &ManualClock::new(T0));
    let names = backup_dirs(&volume);
    assert!(
        !names.iter().any(|n| n == ".staging-backup-1-deadbeef"),
        "the exact staging directory is removed: {names:?}"
    );
    for name in &kept {
        assert!(names.iter().any(|n| n == name), "{name} kept: {names:?}");
    }
    for dir in &kept[..4] {
        assert_eq!(
            std::fs::read(volume.backups.join(dir).join("data")).expect("content kept"),
            b"keep",
            "{dir} contents kept"
        );
    }
    assert_eq!(
        std::fs::read(elsewhere.join("keep")).expect("link target kept"),
        b"keep",
        "symlink target untouched"
    );
}

/// Round 3 review A22: in a backup directory other users can write to, a
/// staging-named directory may be the operator's own finished backup
/// renamed by someone else, so start-up removes nothing there.
#[test]
fn a22_no_clean_up_in_a_backup_directory_others_can_write() {
    use std::os::unix::fs::PermissionsExt as _;

    let (volume, server, _identity) = node_with_recipient();
    server.stop();
    std::fs::create_dir_all(&volume.backups).expect("backup directory");
    let exact = volume.backups.join(".staging-backup-1-deadbeef");
    std::fs::create_dir(&exact).expect("staging-named directory");
    std::fs::set_permissions(&volume.backups, std::fs::Permissions::from_mode(0o777))
        .expect("chmod");
    let _server = Server::start(&volume.state, volume.signer_admin(), &ManualClock::new(T0));
    std::fs::set_permissions(&volume.backups, std::fs::Permissions::from_mode(0o700))
        .expect("chmod back");
    assert!(exact.is_dir(), "nothing removed from a shared directory");
}
