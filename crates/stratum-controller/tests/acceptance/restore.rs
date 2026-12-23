//! E1.16: backup → restore → verify-restore, and one failing test per
//! rejection. Offline commands run through the `stratumd` binary.

use std::path::{Path, PathBuf};

use serde_json::json;
use stratum_controller::ManualClock;
use stratum_node_core::{DidNostr, UnsignedEvent};
use stratum_store::Store;

use crate::backup::node_with_recipient;
use crate::common::{
    admin, apply, apply_body, audit_len, backup_body, listing, other, output_text, pq_identity,
    stratumd, write_0600, Req, Resp, Server, T0,
};

/// A finished backup: its directory, the identity that decrypts it, the
/// node DID, an apply request recorded before the backup (for the replay
/// check) and its response.
struct Fixture {
    _volume: crate::common::Volume,
    work: tempfile::TempDir,
    backup: PathBuf,
    identity_file: PathBuf,
    node: DidNostr,
    recorded: Req,
    recorded_response: Resp,
}

fn fixture() -> Fixture {
    fixture_after(|_| ()).0
}

/// Takes a backup through the running node and returns its directory.
fn take_backup(server: &Server, operation: &str) -> PathBuf {
    let resp = server.send(&server.signed_post(
        &admin(),
        "/api/v1/backup",
        &backup_body(server, operation),
    ));
    assert_eq!(resp.status, 200, "backup: {}", resp.text());
    PathBuf::from(resp.json()["directory"].as_str().expect("directory"))
}

/// The fixture, with `before` run on the node just before its backup.
fn fixture_after<T>(before: impl FnOnce(&Server) -> T) -> (Fixture, T) {
    let (volume, server, identity) = node_with_recipient();
    let body = apply_body(
        &server,
        1,
        "before-backup",
        &json!([{"path": "node.name", "value": "backed-up"}]),
    );
    let recorded = server
        .signed_post(&admin(), "/api/v1/config/apply", &body)
        .host(&server.host());
    let recorded_response = server.send(&recorded);
    assert_eq!(recorded_response.status, 200, "apply before backup");
    let extra = before(&server);
    let backup = take_backup(&server, "for-restore");
    let node = server.node_did;
    server.stop();
    let work = tempfile::tempdir().expect("work dir");
    let identity_file = work.path().join("identity.txt");
    write_0600(&identity_file, &format!("# test identity\n{identity}\n"));
    let fixture = Fixture {
        _volume: volume,
        work,
        backup,
        identity_file,
        node,
        recorded,
        recorded_response,
    };
    (fixture, extra)
}

impl Fixture {
    /// A writable copy of the backup directory.
    fn copy(&self, name: &str) -> PathBuf {
        let dest = self.work.path().join(name);
        std::fs::create_dir(&dest).expect("copy dir");
        for file in listing(&self.backup) {
            std::fs::copy(self.backup.join(&file), dest.join(&file)).expect("copy file");
        }
        dest
    }

    fn restore(
        from: &Path,
        dest: &Path,
        keys_dir: &Path,
        identity: &Path,
        did: &str,
    ) -> (bool, String) {
        let output = stratumd([
            "restore".as_ref(),
            "--from".as_ref(),
            from.as_os_str(),
            "--state-dir".as_ref(),
            dest.as_os_str(),
            "--keys-dir".as_ref(),
            keys_dir.as_os_str(),
            "--identity-file".as_ref(),
            identity.as_os_str(),
            "--signer-identity-file".as_ref(),
            identity.as_os_str(),
            "--expect-node-did".as_ref(),
            std::ffi::OsStr::new(did),
        ]);
        (output.status.success(), output_text(&output))
    }

    fn verify(&self, state: &Path, signer_admin: &Path, did: &str) -> (bool, String) {
        Self::verify_against(&self.backup, state, signer_admin, did)
    }

    fn verify_against(
        backup: &Path,
        state: &Path,
        signer_admin: &Path,
        did: &str,
    ) -> (bool, String) {
        let output = stratumd([
            "verify-restore".as_ref(),
            "--state-dir".as_ref(),
            state.as_os_str(),
            "--signer-admin-socket".as_ref(),
            signer_admin.as_os_str(),
            "--expect-node-did".as_ref(),
            std::ffi::OsStr::new(did),
            "--backup".as_ref(),
            backup.as_os_str(),
        ]);
        (output.status.success(), output_text(&output))
    }

    /// Restores `from` into a fresh destination and asserts it is refused
    /// with `reason`, leaving the destination absent and no staging behind.
    fn refused(&self, from: &Path, identity: &Path, did: &str, reason: &str) {
        let dest = self.work.path().join("refused-dest");
        let keys = self.work.path().join("refused-keys");
        let (ok, text) = Self::restore(from, &dest, &keys, identity, did);
        assert!(!ok, "{reason}: refused: {text}");
        assert!(text.contains(reason), "reason {reason:?} in: {text}");
        assert!(!dest.exists(), "{reason}: destination untouched");
        assert!(!keys.exists(), "{reason}: keys destination untouched");
        let leftovers: Vec<String> = listing(self.work.path())
            .into_iter()
            .filter(|n| n.starts_with(".stratum-restore-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "{reason}: no staging left: {leftovers:?}"
        );
    }
}

/// E1.16: end to end: backup, restore into an absent directory,
/// verify-restore, start the restored node.
#[test]
fn e1_16_backup_restore_verify_end_to_end() {
    let f = fixture();
    let dest = f.work.path().join("restored");
    let keys = f.work.path().join("restored-keys");
    let did = f.node.to_string();
    let (ok, text) = Fixture::restore(&f.backup, &dest, &keys, &f.identity_file, &did);
    assert!(ok, "restore: {text}");
    assert_eq!(
        listing(&dest),
        ["stratum.db", "stratum.toml"],
        "restored state directory holds no legacy node-key"
    );
    let restored_signer = crate::common::TestSigner::start(
        keys,
        f.work.path().join("restored-admin.sock"),
        f.work.path().join("restored-app.sock"),
    );
    let (ok, text) = f.verify(&dest, &restored_signer.admin_sock, &did);
    assert!(ok, "verify-restore: {text}");
    assert!(
        text.contains("extends backup checkpoint"),
        "prefix check reported: {text}"
    );

    let store = Store::open(dest.join("stratum.db")).expect("restored store");
    let actions: Vec<String> = store
        .audit_entries(0, 1000)
        .expect("entries")
        .iter()
        .map(|e| e.record().action().to_owned())
        .collect();
    assert!(
        actions.iter().any(|a| a == "bootstrap.challenges_expired"),
        "challenges expired"
    );
    assert_eq!(
        actions[actions.len() - 2..],
        ["node.restored", "node.restore_verified"],
        "the restore, then its verification, recorded last"
    );
    assert_eq!(
        store
            .outstanding_challenges(stratum_node_core::UnixTime::from_secs(T0))
            .expect("count"),
        0,
        "no challenge"
    );
    drop(store);

    let server = Server::start(&dest, &restored_signer.admin_sock, &ManualClock::new(T0));
    assert_eq!(server.node_did, f.node, "same node DID");
    let ready = server.get("/readyz").json();
    assert_eq!(ready["status"], "ready", "ready");
    assert_eq!(ready["restored"], true, "restored flag");
    assert!(
        !dest.join("bootstrap-token").exists(),
        "bootstrap stays closed"
    );
    // The replay table was kept: the request recorded before the backup
    // returns its stored response and executes nothing.
    let len = audit_len(&dest);
    // The request carries the original Host header, so its signature still
    // matches; the store answers it from the replay table.
    let replay = server.send(&f.recorded);
    assert_eq!(replay.status, 200, "replay answered: {}", replay.text());
    assert_eq!(
        replay.body, f.recorded_response.body,
        "stored response returned"
    );
    assert_eq!(audit_len(&dest), len, "replay executed nothing");
    // An applied configuration no longer clears the restored flag (Step 5,
    // 5a): the hold ends only with the administrator's signed release.
    let applied = apply(
        &server,
        &admin(),
        2,
        "after-restore",
        &json!([{"path": "node.name", "value": "restored"}]),
    );
    assert_eq!(
        applied.status,
        200,
        "apply after restore: {}",
        applied.text()
    );
    assert_eq!(
        server.get("/readyz").json()["restored"],
        true,
        "an apply leaves the hold in place"
    );
    let release = server.send(
        &server.signed_post(
            &admin(),
            "/api/v1/restore/release",
            json!({"node": f.node.to_string(), "operation_id": "release-after-restore"})
                .to_string()
                .as_bytes(),
        ),
    );
    assert_eq!(release.status, 200, "release: {}", release.text());
    assert_eq!(
        server.get("/readyz").json()["restored"],
        false,
        "the release clears the flag"
    );
}

/// The administrator's signed release of `server`'s restore hold.
fn release_hold(server: &Server, node: &str, operation: &str) -> Resp {
    server.send(
        &server.signed_post(
            &admin(),
            "/api/v1/restore/release",
            json!({"node": node, "operation_id": operation})
                .to_string()
                .as_bytes(),
        ),
    )
}

/// D08: the hold ends only after `stratumd verify-restore` has passed for
/// this restore. Without a pass the release is refused, before and after a
/// restart; a failed `verify-restore` (wrong node, unreachable signer) is no
/// pass; the same backup restored again needs its own.
#[test]
fn d08_the_release_is_refused_until_verify_restore_passes_for_this_restore() {
    let f = fixture();
    let did = f.node.to_string();
    let restore_as = |name: &str| {
        let dest = f.work.path().join(name);
        let keys = f.work.path().join(format!("{name}-keys"));
        let (ok, text) = Fixture::restore(&f.backup, &dest, &keys, &f.identity_file, &did);
        assert!(ok, "restore: {text}");
        let signer = crate::common::TestSigner::start(
            keys,
            f.work.path().join(format!("{name}-admin.sock")),
            f.work.path().join(format!("{name}-app.sock")),
        );
        (dest, signer)
    };
    let refused = |server: &Server, operation: &str| {
        let r = release_hold(server, &did, operation);
        assert_eq!(r.status, 409, "{operation}: {}", r.text());
        assert!(
            r.text().contains("verify-restore"),
            "it says what is missing: {}",
            r.text()
        );
        assert_eq!(
            server.get("/readyz").json()["restored"],
            true,
            "{operation}: still held"
        );
    };

    let (first, first_signer) = restore_as("first");
    let server = Server::start(&first, &first_signer.admin_sock, &ManualClock::new(T0));
    refused(&server, "never-verified");
    server.stop();

    let other = admin().public().to_string();
    let (ok, _) = f.verify(&first, &first_signer.admin_sock, &other);
    assert!(!ok, "verify-restore for another node fails");
    let (ok, _) = f.verify(&first, &f.work.path().join("no-such.sock"), &did);
    assert!(!ok, "verify-restore without the signer fails");
    let server = Server::start(&first, &first_signer.admin_sock, &ManualClock::new(T0 + 10));
    refused(&server, "only-failed-verifications");
    server.stop();

    let (ok, text) = f.verify(&first, &first_signer.admin_sock, &did);
    assert!(ok, "verify-restore: {text}");

    // The same backup, restored somewhere else, has not been verified.
    let (second, second_signer) = restore_as("second");
    let server = Server::start(
        &second,
        &second_signer.admin_sock,
        &ManualClock::new(T0 + 20),
    );
    refused(&server, "verified-elsewhere");
    server.stop();

    // The pass is in the store, so it is there after a restart.
    let server = Server::start(&first, &first_signer.admin_sock, &ManualClock::new(T0 + 30));
    let released = release_hold(&server, &did, "verified");
    assert_eq!(released.status, 200, "release: {}", released.text());
    assert_eq!(server.get("/readyz").json()["restored"], false, "released");
}

/// D08: a pass is earned only with the backup the node was restored from.
/// Another genuine backup of the same node fails `verify-restore` and leaves
/// the release refused; the right one is the control.
#[test]
fn d08_verify_restore_against_another_backup_of_the_node_is_no_pass() {
    let (f, earlier) = fixture_after(|server| take_backup(server, "earlier"));
    assert_ne!(earlier, f.backup, "two backups");
    let did = f.node.to_string();
    let dest = f.work.path().join("restored");
    let keys = f.work.path().join("restored-keys");
    let (ok, text) = Fixture::restore(&f.backup, &dest, &keys, &f.identity_file, &did);
    assert!(ok, "restore: {text}");
    let signer = crate::common::TestSigner::start(
        keys,
        f.work.path().join("admin.sock"),
        f.work.path().join("app.sock"),
    );

    let (ok, text) = Fixture::verify_against(&earlier, &dest, &signer.admin_sock, &did);
    assert!(!ok, "verified against another backup: {text}");
    assert!(text.contains("another backup"), "it says why: {text}");
    let server = Server::start(&dest, &signer.admin_sock, &ManualClock::new(T0 + 10));
    let refused = release_hold(&server, &did, "other-backup");
    assert_eq!(refused.status, 409, "release: {}", refused.text());
    assert_eq!(server.get("/readyz").json()["restored"], true, "held");
    server.stop();

    let (ok, text) = f.verify(&dest, &signer.admin_sock, &did);
    assert!(ok, "the restored backup: {text}");
    let server = Server::start(&dest, &signer.admin_sock, &ManualClock::new(T0 + 20));
    let released = release_hold(&server, &did, "right-backup");
    assert_eq!(released.status, 200, "release: {}", released.text());
}

/// E1.16: an empty existing destination is accepted.
#[test]
fn e1_16_empty_destination_is_accepted() {
    let f = fixture();
    let dest = f.work.path().join("empty");
    let keys = f.work.path().join("empty-keys");
    std::fs::create_dir(&dest).expect("empty dir");
    let (ok, text) = Fixture::restore(
        &f.backup,
        &dest,
        &keys,
        &f.identity_file,
        &f.node.to_string(),
    );
    assert!(ok, "restore into empty dir: {text}");
}

/// E1.16: a non-empty destination is refused and left untouched.
#[test]
fn e1_16_rejects_non_empty_destination() {
    let f = fixture();
    let dest = f.work.path().join("busy");
    let keys = f.work.path().join("busy-keys");
    std::fs::create_dir(&dest).expect("dir");
    std::fs::write(dest.join("keep.txt"), b"keep").expect("file");
    let (ok, text) = Fixture::restore(
        &f.backup,
        &dest,
        &keys,
        &f.identity_file,
        &f.node.to_string(),
    );
    assert!(
        !ok && text.contains("not an empty directory"),
        "refused: {text}"
    );
    assert_eq!(listing(&dest), ["keep.txt"], "destination untouched");
    assert_eq!(
        std::fs::read(dest.join("keep.txt")).expect("file"),
        b"keep",
        "content untouched"
    );
}

/// E1.16: an unknown file name is rejected.
#[test]
fn e1_16_rejects_unknown_file() {
    let f = fixture();
    let from = f.copy("unknown");
    std::fs::write(from.join("extra.txt"), b"x").expect("extra");
    f.refused(&from, &f.identity_file, &f.node.to_string(), "unknown file");
}

/// E1.16: a symlink is rejected.
#[test]
fn e1_16_rejects_symlink() {
    let f = fixture();
    let from = f.copy("symlink");
    let target = f.work.path().join("real-config.toml");
    std::fs::rename(from.join("stratum.toml.age"), &target).expect("move");
    std::os::unix::fs::symlink(&target, from.join("stratum.toml.age")).expect("symlink");
    f.refused(
        &from,
        &f.identity_file,
        &f.node.to_string(),
        "symbolic link",
    );
}

/// E1.16: a non-regular entry is rejected.
#[test]
fn e1_16_rejects_non_regular_file() {
    let f = fixture();
    let from = f.copy("dir-entry");
    std::fs::remove_file(from.join("stratum.toml.age")).expect("remove");
    std::fs::create_dir(from.join("stratum.toml.age")).expect("dir");
    f.refused(
        &from,
        &f.identity_file,
        &f.node.to_string(),
        "not a regular file",
    );
}

/// E1.16: a missing file is rejected.
#[test]
fn e1_16_rejects_missing_file() {
    let f = fixture();
    let from = f.copy("missing");
    std::fs::remove_file(from.join("node-key.age")).expect("remove");
    f.refused(
        &from,
        &f.identity_file,
        &f.node.to_string(),
        "missing node-key.age",
    );
}

/// E1.16: a hash mismatch is rejected.
#[test]
fn e1_16_rejects_hash_mismatch() {
    let f = fixture();
    let from = f.copy("hash");
    let path = from.join("stratum.toml.age");
    let mut bytes = std::fs::read(&path).expect("read");
    let last = bytes.len() - 2;
    bytes[last] ^= 0x01;
    std::fs::write(&path, bytes).expect("write");
    f.refused(
        &from,
        &f.identity_file,
        &f.node.to_string(),
        "hash of stratum.toml.age",
    );
}

/// E1.16: a size mismatch is rejected.
#[test]
fn e1_16_rejects_size_mismatch() {
    let f = fixture();
    let from = f.copy("size");
    let path = from.join("node-key.age");
    let mut bytes = std::fs::read(&path).expect("read");
    bytes.push(0);
    std::fs::write(&path, bytes).expect("write");
    f.refused(
        &from,
        &f.identity_file,
        &f.node.to_string(),
        "size of node-key.age",
    );
}

/// E1.16: a manifest whose signature no longer verifies is rejected.
#[test]
fn e1_16_rejects_bad_manifest_signature() {
    let f = fixture();
    let from = f.copy("badsig");
    let path = from.join("manifest.json");
    let text = std::fs::read_to_string(&path).expect("read");
    let tampered = text.replacen("\\\"config_revision\\\":2", "\\\"config_revision\\\":3", 1);
    assert_ne!(tampered, text, "manifest content altered");
    std::fs::write(&path, tampered).expect("write");
    f.refused(
        &from,
        &f.identity_file,
        &f.node.to_string(),
        "manifest signature is invalid",
    );
}

/// E1.16: a valid manifest signed by another key is rejected.
#[test]
fn e1_16_rejects_manifest_signed_by_another_did() {
    let f = fixture();
    let from = f.copy("resigned");
    let path = from.join("manifest.json");
    let original = stratum_node_core::SignedEvent::from_json(&std::fs::read(&path).expect("read"))
        .expect("event");
    let resigned = other()
        .sign_event(
            &UnsignedEvent::new(30_078, original.created_at())
                .with_tag(["d", "stratum/backup-manifest/v1"])
                .with_content(original.content()),
            &[7; 32],
        )
        .expect("sign");
    std::fs::write(&path, resigned.to_json()).expect("write");
    f.refused(
        &from,
        &f.identity_file,
        &f.node.to_string(),
        "manifest is signed by",
    );
}

/// E1.16: the wrong expected DID fails restore and verify-restore.
#[test]
fn e1_16_wrong_expected_did_fails() {
    let f = fixture();
    let wrong = other().public().to_string();
    f.refused(&f.backup, &f.identity_file, &wrong, "manifest is signed by");
    let dest = f.work.path().join("ok");
    let keys = f.work.path().join("ok-keys");
    let (ok, text) = Fixture::restore(
        &f.backup,
        &dest,
        &keys,
        &f.identity_file,
        &f.node.to_string(),
    );
    assert!(ok, "restore: {text}");
    let restored_signer = crate::common::TestSigner::start(
        keys,
        f.work.path().join("ok-admin.sock"),
        f.work.path().join("ok-app.sock"),
    );
    let (ok, text) = f.verify(&dest, &restored_signer.admin_sock, &wrong);
    assert!(!ok, "verify-restore with the wrong DID fails: {text}");
    assert!(text.contains("signer holds node"), "typed reason: {text}");
}

/// E1.16: the wrong identity cannot decrypt the key.
#[test]
fn e1_16_rejects_wrong_identity() {
    let f = fixture();
    let (identity, _) = pq_identity();
    let wrong = f.work.path().join("wrong-identity.txt");
    write_0600(&wrong, &identity);
    f.refused(
        &f.backup,
        &wrong,
        &f.node.to_string(),
        "keystore could not be decrypted",
    );
}

/// Review S43 and D1: the store snapshot and configuration of a format 3
/// backup decrypt only with the backup identity; the right signer identity
/// with a wrong backup identity is refused, and the destination untouched.
#[test]
fn s43_wrong_backup_identity_is_refused() {
    let f = fixture();
    let (identity, _) = pq_identity();
    let wrong = f.work.path().join("wrong-backup-identity.txt");
    write_0600(&wrong, &identity);
    let dest = f.work.path().join("s43-dest");
    let keys = f.work.path().join("s43-keys");
    let output = stratumd([
        "restore".as_ref(),
        "--from".as_ref(),
        f.backup.as_os_str(),
        "--state-dir".as_ref(),
        dest.as_os_str(),
        "--keys-dir".as_ref(),
        keys.as_os_str(),
        "--identity-file".as_ref(),
        wrong.as_os_str(),
        "--signer-identity-file".as_ref(),
        f.identity_file.as_os_str(),
        "--expect-node-did".as_ref(),
        std::ffi::OsStr::new(&f.node.to_string()),
    ]);
    let text = output_text(&output);
    assert!(!output.status.success(), "refused: {text}");
    assert!(
        text.contains("stratum.db.age could not be decrypted"),
        "reason in: {text}"
    );
    assert!(!dest.exists(), "destination untouched");
    assert!(!keys.exists(), "keys destination untouched");
}

/// Review D1: `stratumd restore` refuses to start without the signer's
/// identity file; nothing is written.
#[test]
fn d1_restore_requires_both_identities() {
    let f = fixture();
    let dest = f.work.path().join("d1-dest");
    let keys = f.work.path().join("d1-keys");
    let output = stratumd([
        "restore".as_ref(),
        "--from".as_ref(),
        f.backup.as_os_str(),
        "--state-dir".as_ref(),
        dest.as_os_str(),
        "--keys-dir".as_ref(),
        keys.as_os_str(),
        "--identity-file".as_ref(),
        f.identity_file.as_os_str(),
        "--expect-node-did".as_ref(),
        std::ffi::OsStr::new(&f.node.to_string()),
    ]);
    let text = output_text(&output);
    assert_eq!(output.status.code(), Some(2), "usage error: {text}");
    assert!(
        text.contains("--signer-identity-file"),
        "names the flag: {text}"
    );
    assert!(!dest.exists(), "destination untouched");
    assert!(!keys.exists(), "keys destination untouched");
}

/// E1.16: an identity file readable by others is refused.
#[test]
fn e1_16_rejects_insecure_identity_file() {
    use std::os::unix::fs::PermissionsExt as _;
    let f = fixture();
    std::fs::set_permissions(&f.identity_file, std::fs::Permissions::from_mode(0o644))
        .expect("chmod");
    f.refused(
        &f.backup,
        &f.identity_file,
        &f.node.to_string(),
        "identity file refused",
    );
}

/// E1.16: verify-restore fails when the signer is unreachable or the chain
/// does not extend the manifest checkpoint.
#[test]
fn e1_16_verify_restore_failures() {
    let f = fixture();
    let did = f.node.to_string();
    let dest = f.work.path().join("v");
    let keys = f.work.path().join("v-keys");
    let (ok, text) = Fixture::restore(&f.backup, &dest, &keys, &f.identity_file, &did);
    assert!(ok, "restore: {text}");
    let mut restored_signer = crate::common::TestSigner::start(
        keys,
        f.work.path().join("v-admin.sock"),
        f.work.path().join("v-app.sock"),
    );
    let conn = rusqlite::Connection::open(dest.join("stratum.db")).expect("sqlite");
    conn.execute_batch("DELETE FROM audit WHERE seq > 2")
        .expect("truncate");
    drop(conn);
    let (ok, text) = f.verify(&dest, &restored_signer.admin_sock, &did);
    assert!(!ok, "truncated chain fails: {text}");
    assert!(
        text.contains("does not extend the manifest checkpoint"),
        "typed reason: {text}"
    );
    restored_signer.stop();
    let (ok, text) = f.verify(&dest, &restored_signer.admin_sock, &did);
    assert!(!ok, "stopped signer fails: {text}");
}
