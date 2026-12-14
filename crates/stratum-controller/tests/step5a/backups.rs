//! FR25 to FR32: the backups the node holds, listed and deleted by the
//! administrator (`GET /api/v1/backups`, `POST /api/v1/backups/delete`).
//! Each test is named after the contract row it evidences.

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};
use stratum_controller::{BackupDeleteStage, BackupStage, BACKUP_DELETING_PREFIX};

use crate::common::{
    admin, bind, key, listing, op, pq_identity, provisioned, stranger, tenant_a, GateMode, GateSim,
    Node, PodStandIn, Req, Resp, Start, Volume,
};
use crate::hold::{audited, Egress, Held, Restore};

/// The steward the rig's configuration names.
fn steward() -> stratum_node_core::NostrSecretKey {
    key(0x44)
}

const LIST: &str = "/api/v1/backups";
const DELETE: &str = "/api/v1/backups/delete";

/// Whether a rig's node runs with pods.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pods {
    With,
    Without,
}

/// A node (with pods unless it says otherwise), a backup recipient and a
/// backup directory.
struct Rig {
    volume: Volume,
    node: Node,
    pod: PodStandIn,
    _gate: Option<GateSim>,
}

impl Rig {
    fn start() -> Self {
        Self::start_with(|options| options)
    }

    fn start_with(
        tune: impl FnOnce(stratum_controller::ServeOptions) -> stratum_controller::ServeOptions,
    ) -> Self {
        Self::start_node(Pods::With, tune)
    }

    /// A node with no pods: no gate to drain, and a backup holds the core
    /// lock for its whole run.
    fn start_without_pods(
        tune: impl FnOnce(stratum_controller::ServeOptions) -> stratum_controller::ServeOptions,
    ) -> Self {
        Self::start_node(Pods::Without, tune)
    }

    /// Stops the node and starts it again on the same volume.
    fn restart(self) -> Self {
        let Self {
            volume, node, pod, ..
        } = self;
        node.stop();
        let node = Start::new(&volume, &pod).run();
        let gate = GateSim::start(
            node.gate.clone(),
            GateMode::Drains {
                hold: Duration::ZERO,
            },
        );
        gate.wait_connected();
        Self {
            volume,
            node,
            pod,
            _gate: Some(gate),
        }
    }

    fn start_node(
        pods: Pods,
        tune: impl FnOnce(stratum_controller::ServeOptions) -> stratum_controller::ServeOptions,
    ) -> Self {
        let volume = Volume::new();
        let pod = PodStandIn::start(volume.pods.clone());
        let with_pods = pods == Pods::With;
        let mut start = Start::new(&volume, &pod).tune(tune);
        start.with_pods = with_pods;
        let node = start.run();
        let (_identity, recipient) = pq_identity();
        volume.set_signer_recipients(std::slice::from_ref(&recipient));
        bind(
            &node,
            &volume,
            &[
                json!({"path": "backup.age_recipients", "value": [recipient]}),
                json!({"path": "membership.stewards", "value": [steward().public().to_hex()]}),
            ],
        );
        // A backup on a node with pods waits for the gate to report itself
        // drained.
        let gate = with_pods.then(|| {
            let gate = GateSim::start(
                node.gate.clone(),
                GateMode::Drains {
                    hold: Duration::ZERO,
                },
            );
            gate.wait_connected();
            gate
        });
        Self {
            volume,
            node,
            pod,
            _gate: gate,
        }
    }

    /// Makes a backup; returns its directory name and checkpoint.
    fn backup(&self) -> (String, String) {
        let resp = self.node.admin_post(
            &admin(),
            "/api/v1/backup",
            json!({"node": self.node.did.to_string(), "operation_id": op("backup")})
                .to_string()
                .as_bytes(),
        );
        assert_eq!(resp.status, 200, "backup: {}", resp.text());
        let body = resp.json();
        let directory = body["directory"].as_str().expect("directory");
        let name = Path::new(directory)
            .file_name()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        (
            name,
            body["checkpoint"].as_str().expect("checkpoint").to_owned(),
        )
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.volume.backups.join(name)
    }

    fn list(&self) -> Value {
        let resp = self.node.admin_get(&admin(), LIST);
        assert_eq!(resp.status, 200, "list: {}", resp.text());
        resp.json()
    }

    fn names(&self) -> Vec<String> {
        self.list()["backups"]
            .as_array()
            .expect("backups")
            .iter()
            .map(|b| b["name"].as_str().expect("name").to_owned())
            .collect()
    }
}

fn delete_as(
    node: &Node,
    key: &stratum_node_core::NostrSecretKey,
    name: &str,
    operation: &str,
) -> Resp {
    node.admin_post(
        key,
        DELETE,
        json!({"node": node.did.to_string(), "operation_id": operation, "name": name})
            .to_string()
            .as_bytes(),
    )
}

fn delete(node: &Node, name: &str, operation: &str) -> Resp {
    delete_as(node, &admin(), name, operation)
}

fn deleted_records(node: &Node) -> Vec<(u64, std::collections::BTreeMap<String, String>)> {
    audited(node, "backup.deleted")
}

fn size_of(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .expect("dir")
        .map(|e| e.expect("entry").metadata().expect("meta").len())
        .sum()
}

/// A directory outside the backup directory holding a canary file, which
/// no deletion may touch.
fn canary(volume: &Volume) -> (PathBuf, PathBuf) {
    let outside = volume.state.join("outside-canary-dir");
    std::fs::create_dir_all(&outside).expect("outside");
    let file = outside.join("canary");
    std::fs::write(&file, b"keep me").expect("canary");
    (outside, file)
}

/// FR25: the list names each finished backup, newest first, with its
/// creation time, format, audit checkpoint, size and whether its signed
/// manifest verifies; it carries no recipient and no key.
#[test]
fn fr25_the_list_shows_each_backup_without_secrets() {
    let rig = Rig::start();
    let (first, first_checkpoint) = rig.backup();
    rig.node.clock.advance(10);
    let (second, second_checkpoint) = rig.backup();
    // Names the listing must not show: a backup being written, a deletion
    // begun, an archive, a link, a file and a stray directory.
    let (outside, _) = canary(&rig.volume);
    for name in [
        ".staging-backup-1700000000-deadbeef",
        ".deleting-backup-1700000000-deadbeef",
        "archive-1700000000-deadbeef",
        "backup-1700000000-DEADBEEF",
        "notes",
    ] {
        std::fs::create_dir(rig.dir(name)).expect("stray");
    }
    symlink(&outside, rig.dir("backup-1700000001-deadbeef")).expect("link");
    std::fs::write(rig.dir("backup-1700000002-deadbeef"), b"a file").expect("file");

    let body = rig.node.admin_get(&admin(), LIST);
    assert_eq!(body.status, 200, "{}", body.text());
    let text = body.text();
    for secret in ["recipient", "age1", "node-key", "AGE-SECRET"] {
        assert!(!text.contains(secret), "no {secret} in the list: {text}");
    }
    let list = body.json();
    let backups = list["backups"].as_array().expect("backups");
    assert_eq!(backups.len(), 2, "only the two real backups: {text}");
    assert_eq!(backups[0]["name"], json!(second), "newest first");
    assert_eq!(backups[1]["name"], json!(first));
    assert!(
        backups[0]["created_at"].as_u64() > backups[1]["created_at"].as_u64(),
        "{text}"
    );
    for (entry, checkpoint, name) in [
        (&backups[0], &second_checkpoint, &second),
        (&backups[1], &first_checkpoint, &first),
    ] {
        assert_eq!(entry["manifest_verifies"], json!(true), "{text}");
        assert_eq!(entry["format_version"], json!(3));
        assert_eq!(entry["audit_checkpoint"], json!(checkpoint));
        assert_eq!(entry["size_bytes"].as_u64(), Some(size_of(&rig.dir(name))));
        assert!(entry["size_bytes"].as_u64() > Some(0));
    }
    let keys: Vec<&str> = backups[0]
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "audit_checkpoint",
            "created_at",
            "format_version",
            "manifest_verifies",
            "name",
            "size_bytes"
        ],
        "the fields the contract names, and no others"
    );
}

/// FR25: a backup whose manifest has been altered, or is missing, is listed
/// and says it does not verify; its format and checkpoint are then null.
#[test]
fn fr25_a_backup_whose_manifest_does_not_verify_says_so() {
    let rig = Rig::start();
    let (altered, _) = rig.backup();
    rig.node.clock.advance(10);
    let (missing, _) = rig.backup();
    rig.node.clock.advance(10);
    let (foreign_link, _) = rig.backup();
    let manifest = rig.dir(&altered).join("manifest.json");
    let text = std::fs::read_to_string(&manifest).expect("manifest");
    std::fs::write(
        &manifest,
        text.replacen("stratum-backup", "stratum-backuq", 1),
    )
    .expect("alter");
    std::fs::remove_file(rig.dir(&missing).join("manifest.json")).expect("remove");
    // A manifest that is a link is not followed.
    let real = rig.dir(&foreign_link).join("manifest.json");
    let copy = rig.volume.state.join("manifest-copy.json");
    std::fs::rename(&real, &copy).expect("move");
    symlink(&copy, &real).expect("link");

    for entry in rig.list()["backups"].as_array().expect("backups") {
        assert_eq!(entry["manifest_verifies"], json!(false), "{entry}");
        assert!(entry["format_version"].is_null(), "{entry}");
        assert!(entry["audit_checkpoint"].is_null(), "{entry}");
        assert!(entry["size_bytes"].as_u64() > Some(0), "{entry}");
    }
    assert_eq!(rig.names().len(), 3);
}

/// FR26, FR27: only the administrator lists or deletes; anyone else and an
/// unsigned caller is refused, and a refusal removes and records nothing.
#[test]
fn fr26_only_the_administrator_lists_and_deletes() {
    let rig = Rig::start();
    let (name, _) = rig.backup();
    // A member (admitted and provisioned) and a steward are not the
    // administrator either.
    provisioned(&rig.node, &tenant_a());
    for key in [stranger(), tenant_a(), steward()] {
        let resp = rig.node.admin_get(&key, LIST);
        assert_eq!(resp.status, 403, "list: {}", resp.text());
        let resp = delete_as(&rig.node, &key, &name, &op("delete"));
        assert_eq!(resp.status, 403, "delete: {}", resp.text());
    }
    let unsigned = rig.node.admin(Req::get(LIST));
    assert_eq!(unsigned.status, 401, "unsigned list: {}", unsigned.text());
    let unsigned = rig.node.admin(Req::post(
        DELETE,
        json!({"node": rig.node.did.to_string(), "operation_id": op("delete"), "name": name})
            .to_string()
            .as_bytes(),
    ));
    assert_eq!(unsigned.status, 401, "unsigned delete: {}", unsigned.text());
    let elsewhere = rig.node.admin_post(
        &admin(),
        DELETE,
        json!({"node": stranger().public().to_string(), "operation_id": op("delete"), "name": name})
            .to_string()
            .as_bytes(),
    );
    assert_eq!(elsewhere.status, 403, "another node: {}", elsewhere.text());
    assert!(rig.dir(&name).is_dir(), "refusals remove nothing");
    assert!(deleted_records(&rig.node).is_empty(), "and record nothing");
}

/// FR26: a delete removes the backup, writes one `backup.deleted` record
/// naming it and its checkpoint, and answers a resend from the store: the
/// same signed request, the same operation under a new signature, both
/// byte for byte, with nothing more deleted or recorded. The operation ID
/// cannot be reused for another backup.
#[test]
fn fr26_a_delete_is_audited_once_and_replayable() {
    let rig = Rig::start();
    let (name, checkpoint) = rig.backup();
    rig.node.clock.advance(10);
    let (other, _) = rig.backup();

    let operation = op("delete");
    let body = json!({"node": rig.node.did.to_string(), "operation_id": operation, "name": name})
        .to_string()
        .into_bytes();
    let req = rig.node.admin_post_req(&admin(), DELETE, &body);
    let first = rig.node.admin(req.clone());
    assert_eq!(first.status, 200, "delete: {}", first.text());
    assert_eq!(first.json()["deleted"], json!(true));
    assert_eq!(first.json()["name"], json!(name));
    assert!(!rig.dir(&name).exists(), "the backup is gone");
    assert!(rig.dir(&other).is_dir(), "another backup is untouched");
    assert_eq!(
        listing(&rig.volume.backups),
        vec![other.clone()],
        "no tombstone is left"
    );
    let records = deleted_records(&rig.node);
    assert_eq!(records.len(), 1, "exactly one audit record");
    assert_eq!(records[0].1.get("directory"), Some(&name));
    assert_eq!(records[0].1.get("checkpoint"), Some(&checkpoint));
    assert_eq!(first.json()["audit_sequence"], json!(records[0].0));
    assert_eq!(rig.names(), vec![other.clone()]);

    // The identical signed request again: the stored answer by event ID.
    let same = rig.node.admin(req);
    assert_eq!(same.status, 200);
    assert_eq!(same.body, first.body, "the stored answer, byte for byte");
    // The same operation under a new signature.
    rig.node.clock.advance(1);
    let resent = delete(&rig.node, &name, &operation);
    assert_eq!(resent.status, 200, "resend: {}", resent.text());
    assert_eq!(resent.body, first.body);
    assert_eq!(deleted_records(&rig.node).len(), 1, "nothing more recorded");
    assert!(rig.dir(&other).is_dir(), "nothing more deleted");

    // The operation ID is for that backup only.
    rig.node.clock.advance(1);
    let reused = delete(&rig.node, &other, &operation);
    assert_eq!(reused.status, 409, "reuse: {}", reused.text());
    assert!(rig.dir(&other).is_dir());
    assert_eq!(deleted_records(&rig.node).len(), 1);
}

/// FR27: a name no backup has is 404, a new operation for a backup already
/// deleted is 404, and neither writes a record.
#[test]
fn fr27_an_unknown_name_is_not_found() {
    let rig = Rig::start();
    let (name, _) = rig.backup();
    let unknown = delete(&rig.node, "backup-1700000000-deadbeef", &op("delete"));
    assert_eq!(unknown.status, 404, "unknown: {}", unknown.text());
    assert_eq!(delete(&rig.node, &name, &op("delete")).status, 200);
    rig.node.clock.advance(1);
    let again = delete(&rig.node, &name, &op("delete"));
    assert_eq!(again.status, 404, "already deleted: {}", again.text());
    assert_eq!(deleted_records(&rig.node).len(), 1);
}

/// FR28: a name that is not exactly one the node gives a published backup
/// is 400 before the filesystem is touched: nothing named by a traversal,
/// an absolute path, a staging or tombstone name, an archive or a name of
/// the wrong shape is removed, and nothing is recorded.
#[test]
fn fr28_a_name_that_is_not_a_backup_name_is_refused_before_the_filesystem() {
    let rig = Rig::start();
    let (real, _) = rig.backup();
    let (outside, canary_file) = canary(&rig.volume);
    // Directories a loose check would reach.
    for name in [
        ".staging-backup-1700000000-deadbeef",
        ".deleting-backup-1700000000-deadbeef",
        "archive-1700000000-deadbeef",
        "backup-01-deadbeef",
    ] {
        std::fs::create_dir(rig.dir(name)).expect("decoy");
    }
    let before = listing(&rig.volume.backups);
    let outside_name = outside.to_string_lossy().into_owned();
    let relative_out = format!(
        "../{}/canary",
        outside.file_name().expect("name").to_string_lossy()
    );
    let long_digits = format!("backup-{}-deadbeef", "1".repeat(21));
    let max_u64_plus = "backup-18446744073709551616-deadbeef".to_owned();
    let long = "a".repeat(300);
    let cases: Vec<String> = vec![
        String::new(),
        ".".to_owned(),
        "..".to_owned(),
        "/".to_owned(),
        outside_name,
        relative_out,
        "../backups".to_owned(),
        format!("{real}/"),
        format!("{real}/manifest.json"),
        format!("./{real}"),
        format!("{real}\0"),
        "backup-1\0-deadbeef".to_owned(),
        format!(" {real}"),
        real.to_uppercase(),
        ".staging-backup-1700000000-deadbeef".to_owned(),
        ".deleting-backup-1700000000-deadbeef".to_owned(),
        "archive-1700000000-deadbeef".to_owned(),
        "backup-01-deadbeef".to_owned(),
        "backup-1700000000-deadbee".to_owned(),
        "backup-1700000000-deadbeeff".to_owned(),
        long_digits,
        max_u64_plus,
        "backup-".to_owned(),
        long,
    ];
    for name in &cases {
        let resp = delete(&rig.node, name, &op("delete"));
        assert_eq!(resp.status, 400, "{name:?}: {}", resp.text());
    }
    assert!(canary_file.is_file(), "the canary outside is untouched");
    assert!(rig.dir(&real).is_dir(), "the real backup is untouched");
    assert_eq!(listing(&rig.volume.backups), before, "nothing changed");
    assert!(deleted_records(&rig.node).is_empty(), "nothing recorded");
}

/// FR29: a backup entry that is a symbolic link, or not a directory, is
/// refused with 409; the link is not followed, nothing it points at is
/// removed, and nothing is recorded.
#[test]
fn fr29_an_entry_that_is_a_link_or_a_file_is_refused() {
    let rig = Rig::start();
    let (outside, canary_file) = canary(&rig.volume);
    std::fs::create_dir_all(&rig.volume.backups).expect("backup directory");
    symlink(&outside, rig.dir("backup-1700000001-deadbeef")).expect("link");
    symlink(
        rig.volume.backups.join("nowhere"),
        rig.dir("backup-1700000002-deadbeef"),
    )
    .expect("dangling link");
    std::fs::write(rig.dir("backup-1700000003-deadbeef"), b"a file").expect("file");
    for name in [
        "backup-1700000001-deadbeef",
        "backup-1700000002-deadbeef",
        "backup-1700000003-deadbeef",
    ] {
        let resp = delete(&rig.node, name, &op("delete"));
        assert_eq!(resp.status, 409, "{name}: {}", resp.text());
        assert!(
            std::fs::symlink_metadata(rig.dir(name)).is_ok(),
            "{name} is still there"
        );
    }
    assert!(
        canary_file.is_file(),
        "what the link points at is untouched"
    );
    assert!(deleted_records(&rig.node).is_empty(), "nothing recorded");
}

/// FR29: a link inside a backup is unlinked, not followed: what it points
/// at, a directory and a file outside the backup directory, survives.
#[test]
fn fr29_a_link_inside_a_backup_is_removed_and_not_followed() {
    let rig = Rig::start();
    let (name, _) = rig.backup();
    let (outside, canary_file) = canary(&rig.volume);
    symlink(&outside, rig.dir(&name).join("dir-link")).expect("dir link");
    symlink(&canary_file, rig.dir(&name).join("file-link")).expect("file link");
    symlink(
        rig.volume.backups.join("nowhere"),
        rig.dir(&name).join("dangling"),
    )
    .expect("dangling");
    let nested = rig.dir(&name).join("nested");
    std::fs::create_dir(&nested).expect("nested");
    symlink(&outside, nested.join("deeper")).expect("deeper link");
    std::fs::write(nested.join("file"), b"x").expect("file");

    let resp = delete(&rig.node, &name, &op("delete"));
    assert_eq!(resp.status, 200, "delete: {}", resp.text());
    assert!(!rig.dir(&name).exists(), "the backup is gone");
    assert!(
        canary_file.is_file(),
        "the file the links point at survives"
    );
    assert_eq!(std::fs::read(&canary_file).expect("canary"), b"keep me");
    assert!(outside.is_dir(), "the directory they point at survives");
    assert_eq!(
        listing(&rig.volume.backups),
        Vec::<String>::new(),
        "nothing is left"
    );
}

/// FR30: a backup being written is not listed and cannot be deleted, and a
/// delete during a backup is refused with 409 while the backup runs; the
/// backup finishes whole and a delete afterwards succeeds.
#[test]
fn fr30_a_delete_and_a_running_backup_do_not_corrupt_each_other() {
    let (reached_tx, reached_rx) = mpsc::channel::<()>();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let reached_tx = Mutex::new(reached_tx);
    let go_rx = Mutex::new(go_rx);
    let rig = Rig::start_with(move |options| {
        options.with_backup_hook(move |stage| {
            if stage == BackupStage::Rename {
                reached_tx.lock().expect("tx").send(()).expect("reached");
                let _ = go_rx
                    .lock()
                    .expect("rx")
                    .recv_timeout(Duration::from_secs(30));
            }
        })
    });
    // The first backup is made while the hook waits for no one: let it
    // through.
    go_tx.send(()).expect("go");
    let (earlier, _) = rig.backup();
    reached_rx.recv().expect("first backup reached the rename");
    rig.node.clock.advance(10);

    std::thread::scope(|scope| {
        let running = scope.spawn(|| rig.backup());
        reached_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("the second backup reached the rename");
        let staging: Vec<String> = listing(&rig.volume.backups)
            .into_iter()
            .filter(|n| n.starts_with(".staging-"))
            .collect();
        assert_eq!(staging.len(), 1, "a backup is being written");
        // Listed: only the finished one. Deleted: refused while it runs.
        assert_eq!(rig.names(), vec![earlier.clone()], "staging is not listed");
        let refused = delete(&rig.node, &earlier, &op("delete"));
        assert_eq!(
            refused.status,
            409,
            "while a backup runs: {}",
            refused.text()
        );
        assert!(rig.dir(&earlier).is_dir(), "nothing was removed");
        assert!(deleted_records(&rig.node).is_empty(), "nothing recorded");
        let staging_name = &staging[0];
        assert_eq!(
            delete(&rig.node, staging_name, &op("delete")).status,
            400,
            "a staging name is not a backup name"
        );
        go_tx.send(()).expect("go");
        let (finished, _) = running.join().expect("backup thread");
        assert!(rig.dir(&finished).join("manifest.json").is_file(), "whole");
    });
    assert_eq!(rig.names().len(), 2, "both are listed once it has finished");
    assert_eq!(delete(&rig.node, &earlier, &op("delete")).status, 200);
    assert_eq!(rig.names().len(), 1);
}

/// FR31: a stop after the backup is renamed out of service and before the
/// audit record leaves the backup out of every listing and unrecorded; the
/// same operation, sent again, records the deletion and removes it.
#[test]
fn fr31_a_stop_before_the_record_is_completed_by_a_resend() {
    let rig =
        Rig::start_with(|options| options.with_backup_delete_fault(BackupDeleteStage::AfterRename));
    let (name, checkpoint) = rig.backup();
    let tomb = format!("{BACKUP_DELETING_PREFIX}{name}");
    let operation = op("delete");

    let stopped = delete(&rig.node, &name, &operation);
    assert_eq!(stopped.status, 500, "the injected stop: {}", stopped.text());
    assert!(deleted_records(&rig.node).is_empty(), "nothing recorded");
    assert!(rig.dir(&tomb).join("manifest.json").is_file(), "intact");
    assert!(!rig.dir(&name).exists());
    assert!(
        rig.names().is_empty(),
        "a backup out of service is not listed"
    );

    rig.node.clock.advance(1);
    let done = delete(&rig.node, &name, &operation);
    assert_eq!(done.status, 200, "resend: {}", done.text());
    let records = deleted_records(&rig.node);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].1.get("checkpoint"), Some(&checkpoint));
    assert_eq!(
        listing(&rig.volume.backups),
        Vec::<String>::new(),
        "nothing is left"
    );
}

/// FR31: a stop after the audit record and before the files are removed
/// leaves the record and an unlisted tombstone; a resend answers from the
/// store, removes the tombstone and writes nothing more.
#[test]
fn fr31_a_stop_after_the_record_is_completed_by_a_resend() {
    let rig =
        Rig::start_with(|options| options.with_backup_delete_fault(BackupDeleteStage::AfterRecord));
    let (name, _) = rig.backup();
    let tomb = format!("{BACKUP_DELETING_PREFIX}{name}");
    let operation = op("delete");

    let stopped = delete(&rig.node, &name, &operation);
    assert_eq!(stopped.status, 500, "the injected stop: {}", stopped.text());
    assert_eq!(
        deleted_records(&rig.node).len(),
        1,
        "the record is in place"
    );
    assert!(rig.dir(&tomb).is_dir(), "the files are still there");
    assert!(rig.names().is_empty(), "and no listing shows them");

    rig.node.clock.advance(1);
    let done = delete(&rig.node, &name, &operation);
    assert_eq!(done.status, 200, "resend: {}", done.text());
    assert_eq!(done.json()["name"], json!(name));
    assert_eq!(deleted_records(&rig.node).len(), 1, "nothing more recorded");
    assert_eq!(
        listing(&rig.volume.backups),
        Vec::<String>::new(),
        "nothing is left"
    );
}

/// FR31: a deletion half done on disk, a tombstone with some files gone, is
/// never listed, and a new operation for the same name finishes it.
#[test]
fn fr31_a_half_removed_backup_is_never_listed() {
    let rig = Rig::start();
    let (name, _) = rig.backup();
    let tomb = rig.dir(&format!("{BACKUP_DELETING_PREFIX}{name}"));
    std::fs::rename(rig.dir(&name), &tomb).expect("tombstone");
    std::fs::remove_file(tomb.join("manifest.json")).expect("half removed");
    assert!(rig.names().is_empty(), "a tombstone is not listed");
    let done = delete(&rig.node, &name, &op("delete"));
    assert_eq!(done.status, 200, "{}", done.text());
    assert!(!tomb.exists());
    let records = deleted_records(&rig.node);
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].1.get("checkpoint").map(String::as_str),
        Some("unknown"),
        "a manifest that is gone names no checkpoint"
    );
}

/// FR32: a node held after a restore still lists its backups and deletes
/// one; the hold stays in place.
#[test]
fn fr32_the_restore_hold_blocks_neither_list_nor_delete() {
    let s = Held::start(Egress::Off, None).restart_restored(Restore::Step5);
    let node = &s.node;
    let name = "backup-1700000000-deadbeef";
    std::fs::create_dir_all(s.volume.backups.join(name)).expect("backup");
    std::fs::write(s.volume.backups.join(name).join("manifest.json"), b"{}").expect("file");
    assert!(crate::hold::restored(node), "held");
    let listed = node.admin_get(&admin(), LIST);
    assert_eq!(listed.status, 200, "list: {}", listed.text());
    assert_eq!(listed.json()["backups"][0]["name"], json!(name));
    assert_eq!(
        listed.json()["backups"][0]["manifest_verifies"],
        json!(false)
    );
    let gone = delete(node, name, &op("delete"));
    assert_eq!(gone.status, 200, "delete: {}", gone.text());
    assert!(!s.volume.backups.join(name).exists());
    assert_eq!(deleted_records(node).len(), 1);
    assert!(crate::hold::restored(node), "still held");
}

/// FR27: a new operation for a backup whose deletion is already recorded
/// (an earlier one stopped after its record) finishes the removal, writes no
/// second record, and answers 404 naming the record that holds the deletion.
#[test]
fn fr27_a_new_operation_for_a_recorded_deletion_writes_no_second_record() {
    let rig =
        Rig::start_with(|options| options.with_backup_delete_fault(BackupDeleteStage::AfterRecord));
    let (name, _) = rig.backup();
    let tomb = rig.dir(&format!("{BACKUP_DELETING_PREFIX}{name}"));
    assert_eq!(delete(&rig.node, &name, &op("first")).status, 500);
    let records = deleted_records(&rig.node);
    assert_eq!(records.len(), 1);
    assert!(tomb.is_dir(), "the files are still there");

    rig.node.clock.advance(1);
    let second = delete(&rig.node, &name, &op("second"));
    assert_eq!(second.status, 404, "{}", second.text());
    assert!(
        second
            .text()
            .contains(&format!("audit record {}", records[0].0)),
        "names the record that holds it: {}",
        second.text()
    );
    assert!(!tomb.exists(), "the removal is finished");
    assert_eq!(deleted_records(&rig.node).len(), 1, "no second record");
    // And now there is nothing for any operation to find.
    rig.node.clock.advance(1);
    let third = delete(&rig.node, &name, &op("third"));
    assert_eq!(third.status, 404);
    assert!(
        third.text().contains("no backup of that name"),
        "a plain not found: {}",
        third.text()
    );
    assert_eq!(deleted_records(&rig.node).len(), 1);
}

/// FR27: two deletions of one backup never both write a record: while one
/// is between its record and the end of its removal, another under a new
/// operation ID is refused with 409 and writes nothing, on a node with pods
/// and on one without.
fn two_deletes_of_one_name(rig: &Rig, reached: &mpsc::Receiver<()>, go: &mpsc::Sender<()>) {
    let (name, _) = rig.backup();
    std::thread::scope(|scope| {
        let first = scope.spawn(|| delete(&rig.node, &name, &op("first")));
        reached
            .recv_timeout(Duration::from_secs(30))
            .expect("the first delete reached its record");
        let second = delete(&rig.node, &name, &op("second"));
        assert_eq!(second.status, 409, "while one runs: {}", second.text());
        assert_eq!(deleted_records(&rig.node).len(), 1, "only the first record");
        go.send(()).expect("go");
        let first = first.join().expect("first delete");
        assert_eq!(first.status, 200, "{}", first.text());
    });
    assert_eq!(deleted_records(&rig.node).len(), 1, "still one record");
    assert_eq!(
        listing(&rig.volume.backups),
        Vec::<String>::new(),
        "nothing is left"
    );
}

fn pausing_at_the_record() -> (
    impl FnOnce(stratum_controller::ServeOptions) -> stratum_controller::ServeOptions,
    mpsc::Receiver<()>,
    mpsc::Sender<()>,
) {
    let (reached_tx, reached_rx) = mpsc::channel::<()>();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let reached_tx = Mutex::new(reached_tx);
    let go_rx = Mutex::new(go_rx);
    let tune = move |options: stratum_controller::ServeOptions| {
        options.with_backup_delete_hook(move |stage| {
            if stage == BackupDeleteStage::AfterRecord {
                reached_tx.lock().expect("tx").send(()).expect("reached");
                let _ = go_rx
                    .lock()
                    .expect("rx")
                    .recv_timeout(Duration::from_secs(30));
            }
        })
    };
    (tune, reached_rx, go_tx)
}

#[test]
fn fr27_two_deletes_of_one_name_write_one_record_with_pods() {
    let (tune, reached, go) = pausing_at_the_record();
    let rig = Rig::start_with(tune);
    two_deletes_of_one_name(&rig, &reached, &go);
}

#[test]
fn fr27_two_deletes_of_one_name_write_one_record_without_pods() {
    let (tune, reached, go) = pausing_at_the_record();
    let rig = Rig::start_without_pods(tune);
    two_deletes_of_one_name(&rig, &reached, &go);
}

/// FR27: the same signed request sent again after a stop that followed the
/// record is answered by event ID from the store and still finishes the
/// removal.
#[test]
fn fr27_the_same_signed_request_again_finishes_the_removal() {
    let rig =
        Rig::start_with(|options| options.with_backup_delete_fault(BackupDeleteStage::AfterRecord));
    let (name, _) = rig.backup();
    let tomb = rig.dir(&format!("{BACKUP_DELETING_PREFIX}{name}"));
    let body =
        json!({"node": rig.node.did.to_string(), "operation_id": op("delete"), "name": name})
            .to_string()
            .into_bytes();
    let req = rig.node.admin_post_req(&admin(), DELETE, &body);
    assert_eq!(rig.node.admin(req.clone()).status, 500, "the injected stop");
    assert!(tomb.is_dir());
    let again = rig.node.admin(req);
    assert_eq!(again.status, 200, "{}", again.text());
    assert!(!tomb.exists(), "the removal is finished by the resend");
    assert_eq!(deleted_records(&rig.node).len(), 1);
}

/// FR27: a tree nested deeper than any limit is listed (with no size) and
/// deleted whole: the removal has no depth limit, so a deletion cannot
/// commit its record and then fail to remove the files.
#[test]
fn fr27_a_deeply_nested_backup_is_deleted_whole() {
    let rig = Rig::start();
    let (name, _) = rig.backup();
    let deep = "d/".repeat(300);
    let bottom = rig.dir(&name).join(&deep);
    std::fs::create_dir_all(&bottom).expect("deep tree");
    std::fs::write(bottom.join("file"), b"x").expect("file");
    let listed = rig.list();
    assert_eq!(listed["backups"][0]["name"], json!(name));
    assert!(listed["backups"][0]["size_bytes"].is_null(), "{listed}");
    let operation = op("delete");
    let done = delete(&rig.node, &name, &operation);
    assert_eq!(done.status, 200, "{}", done.text());
    assert_eq!(
        listing(&rig.volume.backups),
        Vec::<String>::new(),
        "nothing is left"
    );
    assert_eq!(deleted_records(&rig.node).len(), 1);
    rig.node.clock.advance(1);
    assert_eq!(delete(&rig.node, &name, &operation).status, 200, "resend");
}

/// FR31: a failure that is not a crash (here, the transaction failing after
/// the rename) puts the backup back where it was: listed, intact and
/// unrecorded; the same operation sent again succeeds.
#[test]
fn fr31_a_failure_after_the_rename_puts_the_backup_back() {
    let rig = Rig::start_with(|options| {
        options.with_backup_delete_fault(BackupDeleteStage::BeforeCommit)
    });
    let (name, _) = rig.backup();
    let operation = op("delete");
    let failed = delete(&rig.node, &name, &operation);
    assert_eq!(failed.status, 500, "{}", failed.text());
    assert!(rig.dir(&name).join("manifest.json").is_file(), "put back");
    assert!(
        !rig.dir(&format!("{BACKUP_DELETING_PREFIX}{name}")).exists(),
        "no tombstone"
    );
    assert_eq!(rig.names(), vec![name.clone()], "listed again");
    assert!(deleted_records(&rig.node).is_empty(), "nothing recorded");
    rig.node.clock.advance(1);
    let done = delete(&rig.node, &name, &operation);
    assert_eq!(done.status, 200, "{}", done.text());
    assert_eq!(deleted_records(&rig.node).len(), 1);
}

/// FR31: at start the node puts back a tombstone nothing recorded (it would
/// otherwise stay out of sight for ever) and finishes the removal of one
/// whose deletion is recorded.
#[test]
fn fr31_a_start_puts_back_an_unrecorded_tombstone_and_finishes_a_recorded_one() {
    let rig =
        Rig::start_with(|options| options.with_backup_delete_fault(BackupDeleteStage::AfterRecord));
    let (kept, _) = rig.backup();
    rig.node.clock.advance(10);
    let (deleted, _) = rig.backup();
    // `kept` is renamed by hand, as a stop before the record leaves it.
    let kept_tomb = rig.dir(&format!("{BACKUP_DELETING_PREFIX}{kept}"));
    std::fs::rename(rig.dir(&kept), &kept_tomb).expect("tombstone");
    // `deleted` stops after its record.
    assert_eq!(delete(&rig.node, &deleted, &op("delete")).status, 500);
    let deleted_tomb = rig.dir(&format!("{BACKUP_DELETING_PREFIX}{deleted}"));
    assert!(deleted_tomb.is_dir());
    assert_eq!(rig.names().len(), 0, "nothing is listed");

    let rig = rig.restart();
    assert!(!kept_tomb.exists(), "put back");
    assert!(rig.dir(&kept).join("manifest.json").is_file());
    assert!(!deleted_tomb.exists(), "the recorded deletion is finished");
    assert_eq!(rig.names(), vec![kept], "the unrecorded backup is listed");
    assert_eq!(deleted_records(&rig.node).len(), 1, "no new record");
}

/// FR31: a backup and a `.deleting-` directory of the same name together
/// are refused with a message that says how to go on, and nothing is
/// touched. The node's own steps cannot make this state; a copy put back by
/// hand can.
#[test]
fn fr31_a_backup_beside_its_own_tombstone_is_refused_with_a_way_out() {
    let rig = Rig::start();
    let (name, _) = rig.backup();
    let tomb = rig.dir(&format!("{BACKUP_DELETING_PREFIX}{name}"));
    std::fs::create_dir(&tomb).expect("stray tombstone");
    let refused = delete(&rig.node, &name, &op("delete"));
    assert_eq!(refused.status, 409, "{}", refused.text());
    assert!(
        refused.text().contains("remove the .deleting- directory"),
        "{}",
        refused.text()
    );
    assert!(rig.dir(&name).join("manifest.json").is_file());
    assert!(tomb.is_dir());
    assert_eq!(deleted_records(&rig.node).len(), 0, "nothing recorded");
    std::fs::remove_dir(&tomb).expect("the operator removes it");
    rig.node.clock.advance(1);
    assert_eq!(delete(&rig.node, &name, &op("delete")).status, 200);
}

/// FR26: a resend of a finished deletion under a new signature is answered
/// from the store even while a backup runs: it needs no backup claim.
#[test]
fn fr26_a_resend_of_a_finished_delete_is_answered_during_a_running_backup() {
    let (reached_tx, reached_rx) = mpsc::channel::<()>();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let reached_tx = Mutex::new(reached_tx);
    let go_rx = Mutex::new(go_rx);
    let rig = Rig::start_with(move |options| {
        options.with_backup_hook(move |stage| {
            if stage == BackupStage::Rename {
                reached_tx.lock().expect("tx").send(()).expect("reached");
                let _ = go_rx
                    .lock()
                    .expect("rx")
                    .recv_timeout(Duration::from_secs(30));
            }
        })
    });
    go_tx.send(()).expect("go");
    let (name, _) = rig.backup();
    reached_rx
        .recv()
        .expect("the first backup reached the rename");
    let operation = op("delete");
    let first = delete(&rig.node, &name, &operation);
    assert_eq!(first.status, 200, "{}", first.text());
    rig.node.clock.advance(10);
    std::thread::scope(|scope| {
        let running = scope.spawn(|| rig.backup());
        reached_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("the second backup reached the rename");
        rig.node.clock.advance(1);
        let resent = delete(&rig.node, &name, &operation);
        assert_eq!(resent.status, 200, "resend: {}", resent.text());
        assert_eq!(resent.body, first.body);
        go_tx.send(()).expect("go");
        running.join().expect("backup thread");
    });
}

/// FR30 on a node without pods: a backup holds the core lock for its whole
/// run, so a delete made meanwhile waits for it and then runs; the backup
/// finishes whole and the delete never sees its staging directory.
#[test]
fn fr30_without_pods_a_delete_waits_for_the_running_backup() {
    let (reached_tx, reached_rx) = mpsc::channel::<()>();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let reached_tx = Mutex::new(reached_tx);
    let go_rx = Mutex::new(go_rx);
    let rig = Rig::start_without_pods(move |options| {
        options.with_backup_hook(move |stage| {
            if stage == BackupStage::Rename {
                reached_tx.lock().expect("tx").send(()).expect("reached");
                let _ = go_rx
                    .lock()
                    .expect("rx")
                    .recv_timeout(Duration::from_secs(30));
            }
        })
    });
    go_tx.send(()).expect("go");
    let (earlier, _) = rig.backup();
    reached_rx.recv().expect("first backup reached the rename");
    rig.node.clock.advance(10);
    std::thread::scope(|scope| {
        let running = scope.spawn(|| rig.backup());
        reached_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("the second backup reached the rename");
        let deleting = scope.spawn(|| delete(&rig.node, &earlier, &op("delete")));
        std::thread::sleep(Duration::from_millis(500));
        assert!(!deleting.is_finished(), "the delete waits for the backup");
        assert!(rig.dir(&earlier).is_dir(), "and has removed nothing");
        go_tx.send(()).expect("go");
        let (finished, _) = running.join().expect("backup thread");
        assert!(rig.dir(&finished).join("manifest.json").is_file(), "whole");
        let done = deleting.join().expect("delete thread");
        assert_eq!(done.status, 200, "{}", done.text());
    });
    assert_eq!(rig.names().len(), 1, "the new backup is left");
    assert_eq!(deleted_records(&rig.node).len(), 1);
}
