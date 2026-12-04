//! Step 3a: the administrator's archive and `stratumd verify-archive`
//! (E3a.16, E3a.17, E3a.25).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;
use stratum_controller::{verify_archive, VerifyArchiveError, ARCHIVE_MANIFEST, ARCHIVE_POD_FILE};

use crate::backup::{archive_contents, node_with_recipient, run_backup};
use crate::common::{
    active, admin, listing, op, tenant_a, tenant_b, write_0600, GateMode, GateSim, Node, Volume,
};
use crate::e3a::{
    act, action_body, assert_audited, enforcement, member_path, pod_dir, remove, resume, show,
    suspend, Basis,
};

/// Waits until `did`'s suspension is enforced.
fn wait_enforced(node: &Node, did: &stratum_node_core::DidNostr) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while enforcement(node, did) != "enforced" {
        assert!(
            Instant::now() < deadline,
            "the suspension was never enforced"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A node with a backup recipient, A and B active with data, gate A
/// draining after `hold`, and the identity in a `0600` file.
struct Setup {
    volume: Volume,
    node: Node,
    gate: GateSim,
    identity: String,
    identity_file: PathBuf,
}

fn setup(hold: Duration) -> Setup {
    let (volume, _pod, node, identity) = node_with_recipient(Duration::from_secs(10));
    active(&node, &tenant_a());
    active(&node, &tenant_b());
    let a_dir = pod_dir(&volume.pods, &tenant_a().public());
    std::fs::write(a_dir.join("x.txt"), b"a's data").expect("a's data");
    std::fs::create_dir(a_dir.join("notes")).expect("notes");
    std::fs::write(a_dir.join("notes").join("y.txt"), b"more of a's data").expect("more");
    std::fs::write(
        pod_dir(&volume.pods, &tenant_b().public()).join("b.txt"),
        b"b's data",
    )
    .expect("b's data");
    let gate = GateSim::start(node.gate.clone(), GateMode::Drains { hold });
    gate.wait_connected();
    let identity_file = volume.dir.path().join("identity");
    write_0600(&identity_file, &identity);
    Setup {
        volume,
        node,
        gate,
        identity,
        identity_file,
    }
}

/// The archive directory an answer names.
fn archive_dir(answer: &Value) -> PathBuf {
    PathBuf::from(answer["directory"].as_str().expect("directory"))
}

/// E3a.16: archive is refused unless the member is suspended and enforced;
/// then it pauses writes, waits for the gate to drain (a write held open
/// across the pause delays it), and writes one directory holding the
/// encrypted archive of that member's pod data alone and the signed
/// manifest. `verify-archive` accepts it; `remove` with an archive required
/// then succeeds and names it.
#[test]
fn e3a_16_archive_of_an_enforced_suspension() {
    let fx = setup(Duration::from_millis(400));
    let node = &fx.node;
    let a = tenant_a().public();
    let refused = act(node, &tenant_a(), "archive");
    assert_eq!(refused.status, 409, "active: {}", refused.text());
    suspend(node, &tenant_a());
    wait_enforced(node, &a);

    let started = Instant::now();
    let archived = act(node, &tenant_a(), "archive");
    assert_eq!(archived.status, 200, "archive: {}", archived.text());
    assert!(
        started.elapsed() >= Duration::from_millis(400),
        "waited for the write held across the pause"
    );
    let answer = archived.json();
    let dir = archive_dir(&answer);
    assert_eq!(
        listing(&dir),
        [ARCHIVE_MANIFEST, ARCHIVE_POD_FILE],
        "exactly two files"
    );
    assert!(
        dir.starts_with(&fx.volume.backups),
        "in the backup directory"
    );
    let report =
        verify_archive(&dir, &fx.identity_file, &node.did, Some(&a)).expect("verify-archive");
    assert_eq!(report.reference.to_hex(), answer["manifest"], "reference");
    let manifest = &report.manifest;
    assert_eq!(manifest.member, a, "member");
    assert_eq!(
        (manifest.generation, manifest.suspension),
        (1, 1),
        "generation and suspension"
    );
    assert_eq!(manifest.node_did, node.did, "node");
    assert_eq!(answer["entries"], manifest.entries, "entries");
    assert_eq!(answer["bytes"], manifest.bytes, "bytes");

    let (names, bytes) = archive_contents(&dir.join(ARCHIVE_POD_FILE), &fx.identity);
    let pk = a.to_hex();
    let mut expected = vec![
        "pods".to_owned(),
        format!("pods/{pk}"),
        format!("pods/{pk}/notes"),
        format!("pods/{pk}/notes/y.txt"),
        format!("pods/{pk}/x.txt"),
        format!("pods/{pk}.acl"),
    ];
    let mut got: Vec<String> = names
        .iter()
        .map(|n| n.trim_end_matches('/').to_owned())
        .collect();
    got.sort();
    expected.sort();
    assert_eq!(got, expected, "that member's pod data and nothing else");
    let text = String::from_utf8_lossy(&bytes);
    assert!(
        text.contains("a's data") && text.contains("more of a's data"),
        "the bytes the tenant wrote"
    );
    assert!(!text.contains("b's data"), "not another tenant's");
    assert_eq!(
        u64::try_from(names.len()).ok(),
        Some(manifest.entries),
        "entry count"
    );

    assert_audited(node, "member.archived", &a, 1);
    assert_eq!(
        show(node, &a)["archive"],
        answer["manifest"],
        "the member read names it"
    );
    assert!(
        fx.gate
            .seen
            .lock()
            .expect("log")
            .last()
            .is_some_and(|w| w == "open"),
        "writes resumed"
    );
    let removed = remove(node, &tenant_a(), Basis::RequireArchive);
    assert_eq!(
        removed.status,
        200,
        "remove with the archive: {}",
        removed.text()
    );
    assert_eq!(
        removed.json()["archive"],
        answer["manifest"],
        "removal names the archive"
    );
}

/// Waits until the gate has seen writes paused since its log was cleared,
/// so the quiescing request in `running` holds the pause.
fn wait_paused<T>(gate: &GateSim, running: &std::thread::JoinHandle<T>) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if gate
            .seen
            .lock()
            .expect("log")
            .last()
            .is_some_and(|w| w == "paused")
        {
            return;
        }
        assert!(
            !running.is_finished(),
            "the request ended before the pause was seen"
        );
        assert!(Instant::now() < deadline, "writes were never paused");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// E3a.16: archive is 409 while the suspension is enforcing, while a backup
/// runs, and while another archive runs; a backup is 409 while an archive
/// runs.
#[test]
fn e3a_16_archive_is_refused_while_enforcing_or_quiescing() {
    let (volume, _pod, node, _identity) = node_with_recipient(Duration::from_secs(10));
    active(&node, &tenant_a());
    active(&node, &tenant_b());
    let a = tenant_a().public();
    suspend(&node, &tenant_a());
    let enforcing = act(&node, &tenant_a(), "archive");
    assert_eq!(enforcing.status, 409, "enforcing: {}", enforcing.text());
    assert!(
        enforcing.text().contains("not enforced"),
        "says why: {}",
        enforcing.text()
    );
    assert!(listing(&volume.backups).is_empty(), "nothing written");

    let gate = GateSim::start(
        node.gate.clone(),
        GateMode::Drains {
            hold: Duration::from_millis(1500),
        },
    );
    gate.wait_connected();
    wait_enforced(&node, &a);

    let backup_req = node.admin_post_req(
        &admin(),
        "/api/v1/backup",
        &crate::backup::backup_body(&node),
    );
    let addr = node.addr;
    let backup = std::thread::spawn(move || {
        crate::common::send_tcp(addr, &backup_req.host(&addr.to_string()))
    });
    wait_paused(&gate, &backup);
    let during_backup = act(&node, &tenant_a(), "archive");
    assert_eq!(
        during_backup.status,
        409,
        "during a backup: {}",
        during_backup.text()
    );
    assert_eq!(
        backup.join().expect("backup").status,
        200,
        "the backup finishes"
    );

    let deadline = Instant::now() + Duration::from_secs(20);
    while gate
        .seen
        .lock()
        .expect("log")
        .last()
        .is_none_or(|w| w != "open")
    {
        assert!(
            Instant::now() < deadline,
            "writes never reopened after the backup"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let archive_req = node.admin_post_req(
        &admin(),
        &member_path(&a, Some("archive")),
        &action_body(&node, &op("archive")),
    );
    let archive = std::thread::spawn(move || {
        crate::common::send_tcp(addr, &archive_req.host(&addr.to_string()))
    });
    wait_paused(&gate, &archive);
    let second = act(&node, &tenant_a(), "archive");
    assert_eq!(second.status, 409, "during an archive: {}", second.text());
    let backup_during = run_backup(&node);
    assert_eq!(
        backup_during.status,
        409,
        "a backup during an archive: {}",
        backup_during.text()
    );
    let first = archive.join().expect("archive");
    assert_eq!(first.status, 200, "the archive finishes: {}", first.text());
}

/// E3a.17 (review D26): archive, resume, write, suspend, remove is refused:
/// an archive counts only for the suspension it was taken in.
#[test]
fn e3a_17_an_archive_from_an_earlier_suspension_does_not_count() {
    let fx = setup(Duration::ZERO);
    let node = &fx.node;
    let a = tenant_a().public();
    suspend(node, &tenant_a());
    wait_enforced(node, &a);
    let archived = act(node, &tenant_a(), "archive");
    assert_eq!(archived.status, 200, "archive: {}", archived.text());
    resume(node, &tenant_a());
    assert_eq!(
        show(node, &a)["archive"],
        Value::Null,
        "resume discards the claim"
    );
    std::fs::write(
        pod_dir(&fx.volume.pods, &a).join("after.txt"),
        b"written after",
    )
    .expect("write");
    let second = suspend(node, &tenant_a());
    assert_eq!(second["suspension"], 2, "a second suspension");
    wait_enforced(node, &a);
    let refused = remove(node, &tenant_a(), Basis::RequireArchive);
    assert_eq!(refused.status, 409, "stale archive: {}", refused.text());
    assert_eq!(refused.code(), "archive_required", "code");
}

/// E3a.25: a resend of `archive` (same operation ID, re-signed) is answered
/// from the stored response before any precondition is tested again or any
/// work repeated, even after the member was resumed; the operation ID used
/// for another member is 409.
#[test]
fn e3a_25_an_archive_resend_is_answered_before_the_work() {
    let fx = setup(Duration::ZERO);
    let node = &fx.node;
    let a = tenant_a().public();
    suspend(node, &tenant_a());
    wait_enforced(node, &a);
    let id = op("archive");
    let path = member_path(&a, Some("archive"));
    let first = node.admin_post(&admin(), &path, &action_body(node, &id));
    assert_eq!(first.status, 200, "archive: {}", first.text());
    let dirs = listing(&fx.volume.backups);
    resume(node, &tenant_a());
    let audit = node.audit_len();
    let resent = node.admin_post(&admin(), &path, &action_body(node, &id));
    assert_eq!(resent.status, 200, "resend: {}", resent.text());
    assert_eq!(resent.body, first.body, "the stored response");
    assert_eq!(listing(&fx.volume.backups), dirs, "no second archive");
    assert_eq!(node.audit_len(), audit, "nothing recorded");
    let other = node.admin_post(
        &admin(),
        &member_path(&tenant_b().public(), Some("archive")),
        &action_body(node, &id),
    );
    assert_eq!(other.status, 409, "another member: {}", other.text());
}

/// Copies an archive directory to `name` beside it.
fn copy_archive(dir: &Path, name: &str) -> PathBuf {
    let copy = dir.with_file_name(name);
    std::fs::create_dir(&copy).expect("copy dir");
    for file in [ARCHIVE_MANIFEST, ARCHIVE_POD_FILE] {
        std::fs::copy(dir.join(file), copy.join(file)).expect("copy file");
    }
    copy
}

/// E3a.16: `verify-archive` refuses a changed ciphertext, a truncated one,
/// one with bytes appended after the stream, another signer, another
/// member, an extra file and a backup's manifest, and `stratumd
/// verify-archive` prints what it verified. A backup restore refuses an
/// archive directory, and a backup whose manifest is an archive's.
#[test]
fn e3a_16_verify_archive_refusals() {
    let fx = setup(Duration::ZERO);
    let node = &fx.node;
    let a = tenant_a().public();
    suspend(node, &tenant_a());
    wait_enforced(node, &a);
    let archived = act(node, &tenant_a(), "archive");
    assert_eq!(archived.status, 200, "archive: {}", archived.text());
    let dir = archive_dir(&archived.json());

    let flipped = copy_archive(&dir, "flipped");
    let mut bytes = std::fs::read(flipped.join(ARCHIVE_POD_FILE)).expect("read");
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0x01;
    std::fs::write(flipped.join(ARCHIVE_POD_FILE), &bytes).expect("write");
    let result = verify_archive(&flipped, &fx.identity_file, &node.did, None);
    assert!(
        matches!(
            result,
            Err(VerifyArchiveError::Content(_) | VerifyArchiveError::HashMismatch)
        ),
        "a changed byte: {result:?}"
    );

    let truncated = copy_archive(&dir, "truncated");
    let bytes = std::fs::read(truncated.join(ARCHIVE_POD_FILE)).expect("read");
    std::fs::write(
        truncated.join(ARCHIVE_POD_FILE),
        &bytes[..bytes.len() - 100],
    )
    .expect("write");
    let result = verify_archive(&truncated, &fx.identity_file, &node.did, None);
    assert!(
        matches!(
            result,
            Err(VerifyArchiveError::Content(_) | VerifyArchiveError::HashMismatch)
        ),
        "a truncated stream: {result:?}"
    );

    let appended = copy_archive(&dir, "appended");
    let mut bytes = std::fs::read(appended.join(ARCHIVE_POD_FILE)).expect("read");
    bytes.extend_from_slice(b"appended after the stream");
    std::fs::write(appended.join(ARCHIVE_POD_FILE), &bytes).expect("write");
    let result = verify_archive(&appended, &fx.identity_file, &node.did, None);
    assert!(
        matches!(
            result,
            Err(VerifyArchiveError::Content(_) | VerifyArchiveError::HashMismatch)
        ),
        "bytes after the stream: {result:?}"
    );

    let result = verify_archive(&dir, &fx.identity_file, &admin().public(), None);
    assert!(
        matches!(result, Err(VerifyArchiveError::ManifestSigner { .. })),
        "another signer: {result:?}"
    );
    let result = verify_archive(
        &dir,
        &fx.identity_file,
        &node.did,
        Some(&tenant_b().public()),
    );
    assert!(
        matches!(result, Err(VerifyArchiveError::MemberMismatch { .. })),
        "another member: {result:?}"
    );
    let extra = copy_archive(&dir, "extra");
    std::fs::write(extra.join("notes.txt"), b"x").expect("extra");
    let result = verify_archive(&extra, &fx.identity_file, &node.did, None);
    assert!(
        matches!(result, Err(VerifyArchiveError::UnknownFile { .. })),
        "an extra file: {result:?}"
    );

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_stratumd"))
        .arg("verify-archive")
        .arg("--archive")
        .arg(&dir)
        .arg("--identity-file")
        .arg(&fx.identity_file)
        .arg("--expect-node-did")
        .arg(node.did.to_string())
        .arg("--member")
        .arg(a.to_string())
        .output()
        .expect("run stratumd verify-archive");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "verify-archive: {stdout} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains(&format!("member {a} generation 1 suspension 1")),
        "prints the member: {stdout}"
    );

    let scratch = fx.volume.dir.path().join("restore-scratch");
    std::fs::create_dir(&scratch).expect("scratch");
    let restored = stratum_controller::restore_with_pods(
        &dir,
        &scratch.join("state"),
        None,
        &fx.identity_file,
        &node.did,
        stratum_node_core::UnixTime::from_secs(crate::common::T0),
    );
    assert!(
        restored.is_err(),
        "an archive is not a backup: {restored:?}"
    );

    // The two manifests carry different signing purposes: a backup's
    // manifest in an archive is refused by `verify-archive`, and an
    // archive's manifest in a backup is refused by restore, each before
    // its content is read.
    let backup = run_backup(node);
    assert_eq!(backup.status, 200, "backup: {}", backup.text());
    let backup_dir = PathBuf::from(
        backup.json()["directory"]
            .as_str()
            .expect("backup directory"),
    );
    let swapped = copy_archive(&dir, "backup-manifest");
    std::fs::copy(
        backup_dir.join("manifest.json"),
        swapped.join(ARCHIVE_MANIFEST),
    )
    .expect("backup manifest");
    let result = verify_archive(&swapped, &fx.identity_file, &node.did, None);
    assert!(
        matches!(result, Err(VerifyArchiveError::ManifestSignature)),
        "a backup manifest is not an archive manifest: {result:?}"
    );
    let relabelled = fx.volume.dir.path().join("archive-manifest-backup");
    std::fs::create_dir(&relabelled).expect("relabelled backup");
    for entry in std::fs::read_dir(&backup_dir).expect("backup listing") {
        let entry = entry.expect("entry");
        std::fs::copy(entry.path(), relabelled.join(entry.file_name())).expect("copy");
    }
    std::fs::copy(dir.join(ARCHIVE_MANIFEST), relabelled.join("manifest.json"))
        .expect("archive manifest");
    let empty_pods = scratch.join("pods-2");
    std::fs::create_dir(&empty_pods).expect("empty pod destination");
    let restored = stratum_controller::restore_with_pods(
        &relabelled,
        &scratch.join("state-2"),
        Some(&empty_pods),
        &fx.identity_file,
        &node.did,
        stratum_node_core::UnixTime::from_secs(crate::common::T0),
    );
    assert!(
        matches!(
            restored,
            Err(stratum_controller::RestoreError::ManifestPurpose)
        ),
        "restore refuses an archive manifest: {restored:?}"
    );
}
