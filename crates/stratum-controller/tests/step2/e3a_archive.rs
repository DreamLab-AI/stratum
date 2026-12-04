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

/// Waits until `did`'s suspension is enforced: the archive may then go
/// ahead.
fn wait_archivable(node: &Node, did: &stratum_node_core::DidNostr) {
    wait_enforced(node, did);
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
    setup_with(GateMode::Drains { hold })
}

/// As [`setup`], with the stand-in gate in `mode`.
fn setup_with(mode: GateMode) -> Setup {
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
    let gate = GateSim::start(node.gate.clone(), mode);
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

/// Review R03: an archive is refused 409, saying when to retry, for
/// 310 s after the last answer sent to a gate that has since been
/// replaced, although the suspension is enforced and the new gate drains.
/// Then it goes ahead.
#[test]
fn r03_archive_waits_out_a_replaced_gates_lease() {
    let mut fx = setup(Duration::ZERO);
    let a = tenant_a().public();
    suspend(&fx.node, &tenant_a());
    wait_enforced(&fx.node, &a);

    // Gate A is answered after the clock moves, so its lease is fresh
    // when gate B takes over. Two more answers: the first may have been
    // recorded before the move.
    let answered = fx.gate.seen.lock().expect("log").len();
    fx.node.clock.advance(310);
    let deadline = Instant::now() + Duration::from_secs(20);
    while fx.gate.seen.lock().expect("log").len() < answered + 2 {
        assert!(Instant::now() < deadline, "gate A was not answered again");
        std::thread::sleep(Duration::from_millis(20));
    }
    fx.gate = GateSim::start_as(
        fx.node.gate.clone(),
        GateMode::Drains {
            hold: Duration::ZERO,
        },
        crate::common::gate_id(0xb2),
    );
    fx.gate.wait_connected();
    assert_eq!(enforcement(&fx.node, &a), "enforced", "acknowledged by A");
    let after_takeover = act(&fx.node, &tenant_a(), "archive");
    assert_eq!(
        after_takeover.status,
        409,
        "A's lease may still run: {}",
        after_takeover.text()
    );
    assert!(
        after_takeover.text().contains("retry in"),
        "says when: {}",
        after_takeover.text()
    );
    fx.node.clock.advance(310);
    let archived = act(&fx.node, &tenant_a(), "archive");
    assert_eq!(
        archived.status,
        200,
        "after the window: {}",
        archived.text()
    );
}

/// The archive directory an answer names.
fn archive_dir(answer: &Value) -> PathBuf {
    PathBuf::from(answer["directory"].as_str().expect("directory"))
}

/// E3a.16: archive is refused unless the member is suspended and enforced;
/// then it pauses writes and waits for the gate to drain: while the gate
/// holds the permit of tenant B's write, admitted before the pause, the
/// archive does not finish (review R44); once the write lands and the
/// permit is released it does, and writes resume. It writes one directory
/// holding the encrypted archive of that member's pod data alone and the
/// signed manifest. `verify-archive` accepts it; `remove` with an archive
/// required then succeeds and names it.
#[test]
fn e3a_16_archive_of_an_enforced_suspension() {
    let released = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let fx = setup_with(GateMode::HeldWrite {
        released: std::sync::Arc::clone(&released),
    });
    let node = &fx.node;
    let a = tenant_a().public();
    let refused = act(node, &tenant_a(), "archive");
    assert_eq!(refused.status, 409, "active: {}", refused.text());
    suspend(node, &tenant_a());
    wait_archivable(node, &a);

    let request = node.admin_post_req(
        &admin(),
        &member_path(&a, Some("archive")),
        &action_body(node, &op("archive")),
    );
    let addr = node.addr;
    let archiving =
        std::thread::spawn(move || crate::common::send_tcp(addr, &request.host(&addr.to_string())));
    wait_paused(&fx.gate, &archiving);
    std::thread::sleep(Duration::from_secs(1));
    assert!(
        !archiving.is_finished(),
        "the archive waits while B's write holds its permit"
    );
    assert!(
        listing(&fx.volume.backups)
            .iter()
            .all(|name| name.starts_with('.')),
        "nothing published while the write is held"
    );
    let b_dir = pod_dir(&fx.volume.pods, &tenant_b().public());
    std::fs::write(b_dir.join("held.txt"), b"B's held write").expect("B's write lands");
    released.store(true, std::sync::atomic::Ordering::SeqCst);
    let archived = archiving.join().expect("archive");
    assert_eq!(archived.status, 200, "archive: {}", archived.text());
    let deadline = Instant::now() + Duration::from_secs(20);
    while fx
        .gate
        .seen
        .lock()
        .expect("log")
        .last()
        .is_none_or(|w| w != "open")
    {
        assert!(
            Instant::now() < deadline,
            "writes never resumed after the archive"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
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
    wait_archivable(&node, &a);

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
    wait_archivable(node, &a);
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
    wait_archivable(node, &a);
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
    wait_archivable(node, &a);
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
    wait_archivable(node, &a);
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
        &scratch.join("keys"),
        None,
        &fx.identity_file,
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
        &scratch.join("keys-2"),
        Some(&empty_pods),
        &fx.identity_file,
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

/// A test of the inner error `verify-archive` must refuse with.
type ExpectedError = fn(&stratum_controller::PodArchiveError) -> bool;

/// What every forged archive of one test shares: where they go, the node
/// key that signs them, the member they claim and the recipient.
struct Forger<'a> {
    root: &'a Path,
    signer: &'a stratum_signer::NodeSigner,
    member: stratum_node_core::DidNostr,
    recipient: &'a stratum_signer::PqRecipient,
}

impl Forger<'_> {
    /// Builds an archive directory `name` under the root around
    /// `compressed` (a zstd stream of a tar stream): encrypted to the
    /// recipient, the ciphertext cut short by `cut` bytes, and a manifest
    /// stating `entries` and `bytes` with the true SHA-256 and size of the
    /// (cut) ciphertext, freshly signed by the node key. Hash and signature
    /// are valid, so only the stream, the extraction limits or the counts
    /// can refuse it.
    fn forge(
        &self,
        name: &str,
        compressed: &[u8],
        (entries, bytes): (u64, u64),
        cut: usize,
    ) -> PathBuf {
        use sha2::Digest as _;
        use std::io::Write as _;
        let (root, signer, member, recipient) =
            (self.root, self.signer, self.member, self.recipient);
        let dir = root.join(name);
        std::fs::create_dir(&dir).expect("archive directory");
        let mut writer =
            stratum_signer::ArchiveWriter::new(Vec::new(), std::slice::from_ref(recipient))
                .expect("encrypt");
        writer.write_all(compressed).expect("write");
        let mut cipher = writer.finish().expect("finish");
        cipher.truncate(cipher.len() - cut);
        std::fs::write(dir.join(ARCHIVE_POD_FILE), &cipher).expect("pod file");
        let manifest = stratum_controller::ArchiveManifest {
            format: stratum_controller::ARCHIVE_FORMAT_NAME.to_owned(),
            format_version: stratum_controller::ARCHIVE_FORMAT_VERSION,
            node_did: signer.node_did(),
            member,
            generation: 1,
            suspension: 1,
            created_at: stratum_node_core::UnixTime::from_secs(crate::common::T0),
            entries,
            bytes,
            archive: stratum_controller::ManifestFile {
                name: ARCHIVE_POD_FILE.to_owned(),
                sha256: stratum_node_core::Sha256Digest::from_bytes(
                    sha2::Sha256::digest(&cipher).into(),
                ),
                size: u64::try_from(cipher.len()).expect("size"),
            },
        };
        let event = signer
            .sign_archive_manifest(
                &serde_json::to_string(&manifest).expect("manifest"),
                stratum_node_core::UnixTime::from_secs(crate::common::T0),
            )
            .expect("sign");
        std::fs::write(dir.join(ARCHIVE_MANIFEST), event.to_json()).expect("manifest file");
        dir
    }
}

/// A tar stream of `entries`: (path, type, content). Paths are written
/// into the header as they are, unchecked.
fn raw_tar(entries: &[(&str, tar::EntryType, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (path, kind, content) in entries {
        let mut header = tar::Header::new_ustar();
        header.set_entry_type(*kind);
        header.set_size(u64::try_from(content.len()).expect("size"));
        header.set_mode(0o600);
        header.set_mtime(0);
        let name = &mut header.as_old_mut().name;
        name[..path.len()].copy_from_slice(path.as_bytes());
        header.set_cksum();
        out.extend_from_slice(header.as_bytes());
        out.extend_from_slice(content);
        out.resize(out.len().next_multiple_of(512), 0);
    }
    out.resize(out.len() + 1024, 0);
    out
}

/// `tar` compressed.
fn zst(tar: &[u8]) -> Vec<u8> {
    zstd::encode_all(tar, 3).expect("compress")
}

/// The plaintext size of one `age` STREAM chunk.
const AGE_CHUNK: usize = 64 * 1024;

/// `tar` compressed, followed by a zstd skippable frame sized so that the
/// encrypted stream's final chunk holds 100 bytes of that frame and
/// nothing of the tar stream. Returns the stream and the ciphertext length
/// of that final chunk (its 100 bytes and the 16-byte tag), so cutting it
/// off leaves every tar byte readable and only the stream's end missing.
fn zst_with_tail(tar: &[u8]) -> (Vec<u8>, usize) {
    let mut out = zst(tar);
    let target = (out.len() / AGE_CHUNK + 2) * AGE_CHUNK + 100;
    let payload = target - out.len() - 8;
    out.extend_from_slice(&0x184D_2A50_u32.to_le_bytes());
    out.extend_from_slice(&u32::try_from(payload).expect("small").to_le_bytes());
    out.resize(target, 0);
    (out, 100 + 16)
}

/// Bytes that do not compress, so the encrypted stream spans several
/// `age` chunks.
fn incompressible(len: usize) -> Vec<u8> {
    use sha2::Digest as _;
    let mut out = Vec::with_capacity(len + 32);
    let mut block = [7_u8; 32];
    while out.len() < len {
        block = sha2::Sha256::digest(block).into();
        out.extend_from_slice(&block);
    }
    out.truncate(len);
    out
}

/// Review R45: each check `verify-archive` makes after the signature and
/// hash refuses on its own. Every archive here has a valid, freshly signed
/// manifest whose hash and size match the file, so the refusal must come
/// from the stream, the extraction limits or the counts, and the test
/// requires the specific error.
#[test]
fn r45_verify_archive_checks_stream_limits_and_counts_on_their_own() {
    use stratum_controller::PodArchiveError as P;
    let dir = tempfile::tempdir().expect("temporary directory");
    let state = dir.path().join("state");
    std::fs::create_dir(&state).expect("state");
    let signer = stratum_signer::NodeSigner::create_or_load(&state).expect("signer");
    let node = signer.node_did();
    let (identity, recipient) = crate::common::pq_identity();
    let recipient: stratum_signer::PqRecipient = recipient.parse().expect("recipient");
    let identity_file = dir.path().join("identity");
    write_0600(&identity_file, &identity);
    let a = tenant_a().public();
    let pk = a.to_hex();
    let pod = format!("pods/{pk}");
    let file = format!("pods/{pk}/x.txt");
    let big = incompressible(200 * 1024);
    let dir_kind = tar::EntryType::Directory;
    let reg = tar::EntryType::Regular;
    let forger = Forger {
        root: dir.path(),
        signer: &signer,
        member: a,
        recipient: &recipient,
    };
    let good = raw_tar(&[
        ("pods", dir_kind, b""),
        (&pod, dir_kind, b""),
        (&file, reg, &big),
    ]);
    let facts = (3, u64::try_from(big.len()).expect("len"));

    let control = forger.forge("control", &zst(&good), facts, 0);
    let report = verify_archive(&control, &identity_file, &node, Some(&a));
    assert!(report.is_ok(), "the control is accepted: {report:?}");
    let (tailed, last_chunk) = zst_with_tail(&good);
    let whole = forger.forge("tailed", &tailed, facts, 0);
    let report = verify_archive(&whole, &identity_file, &node, Some(&a));
    assert!(report.is_ok(), "the tailed control is accepted: {report:?}");
    let cases: Vec<(&str, PathBuf, ExpectedError)> = vec![
        (
            "the final chunk cut off: the stream is not complete",
            forger.forge("cut", &tailed, facts, last_chunk),
            |e| matches!(e, P::Malformed),
        ),
        (
            "a symbolic link entry",
            forger.forge(
                "link",
                &zst(&raw_tar(&[
                    ("pods", dir_kind, b""),
                    (&pod, dir_kind, b""),
                    (&file, tar::EntryType::Symlink, b""),
                ])),
                (3, 0),
                0,
            ),
            |e| matches!(e, P::EntryType),
        ),
        (
            "a path with ..",
            forger.forge(
                "dotdot",
                &zst(&raw_tar(&[
                    ("pods", dir_kind, b""),
                    (&format!("{pod}/../escape"), reg, b"x"),
                ])),
                (2, 1),
                0,
            ),
            |e| matches!(e, P::EntryPath),
        ),
        (
            "a repeated entry",
            forger.forge(
                "repeated",
                &zst(&raw_tar(&[
                    ("pods", dir_kind, b""),
                    (&pod, dir_kind, b""),
                    (&pod, dir_kind, b""),
                ])),
                (3, 0),
                0,
            ),
            |e| matches!(e, P::DuplicateEntry),
        ),
        (
            "another member's entry",
            forger.forge(
                "other",
                &zst(&raw_tar(&[
                    ("pods", dir_kind, b""),
                    (
                        &format!("pods/{}", tenant_b().public().to_hex()),
                        dir_kind,
                        b"",
                    ),
                ])),
                (2, 0),
                0,
            ),
            |e| matches!(e, P::OutsideMember),
        ),
        (
            "one entry more than the manifest states",
            forger.forge("entries-low", &zst(&good), (facts.0 - 1, facts.1), 0),
            |e| matches!(e, P::TooManyEntries),
        ),
        (
            "one entry fewer than the manifest states",
            forger.forge("entries-high", &zst(&good), (facts.0 + 1, facts.1), 0),
            |e| matches!(e, P::FactsMismatch),
        ),
        (
            "one byte more than the manifest states",
            forger.forge("bytes-low", &zst(&good), (facts.0, facts.1 - 1), 0),
            |e| matches!(e, P::TooManyBytes),
        ),
        (
            "one byte fewer than the manifest states",
            forger.forge("bytes-high", &zst(&good), (facts.0, facts.1 + 1), 0),
            |e| matches!(e, P::FactsMismatch),
        ),
        (
            "a directory entry with a payload",
            forger.forge(
                "dir-payload",
                &zst(&raw_tar(&[
                    ("pods", dir_kind, b""),
                    (&pod, dir_kind, b"hidden payload"),
                ])),
                (2, 0),
                0,
            ),
            |e| matches!(e, P::DirectoryPayload),
        ),
    ];
    for (why, archive, expected) in cases {
        let result = verify_archive(&archive, &identity_file, &node, Some(&a));
        assert!(
            matches!(&result, Err(VerifyArchiveError::Content(inner)) if expected(inner)),
            "{why}: {result:?}"
        );
    }
}
