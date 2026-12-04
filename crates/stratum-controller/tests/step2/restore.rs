//! Restore of a backup with pods (E2.24): staging, the empty pod
//! destination, `verify-restore`'s pod checks, and hostile archives.
//!
//! A hostile archive must be authentic to reach the archive parser: the
//! manifest is signed and covers the archive's hash. These tests therefore
//! build each hostile archive, encrypt it to the backup recipient, and
//! re-sign the manifest with the node's own key, as an attacker holding the
//! node key could.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use stratum_controller::{
    restore_with_pods, verify_restore_with_pods, Manifest, ManifestFile, PodArchiveError,
    PodArchiveFacts, RestoreError, VerifyRestoreError, BACKUP_FORMAT_VERSION, BACKUP_POD_ARCHIVE,
};
use stratum_node_core::{DidNostr, NostrSecretKey, Sha256Digest, UnixTime, UnsignedEvent};
use stratum_signer::{ArchiveWriter, PqIdentity};

use crate::backup::{manifest, node_with_recipient, run_backup};
use crate::common::{
    active, listing, provisioned, tenant_a, tenant_b, write_0600, GateMode, GateSim, T0,
};

/// A finished backup of a node with two members, and what restoring it
/// needs.
struct Fixture {
    volume: crate::common::Volume,
    backup: PathBuf,
    identity_file: PathBuf,
    identity: String,
    node_did: DidNostr,
    node_state: PathBuf,
    scratch: PathBuf,
}

fn fixture() -> Fixture {
    let (volume, _pod, node, identity) = node_with_recipient(Duration::from_secs(30));
    active(&node, &tenant_a());
    provisioned(&node, &tenant_b());
    std::fs::write(
        volume
            .pods
            .join("pods")
            .join(tenant_a().public().to_hex())
            .join("x.txt"),
        b"a's data",
    )
    .expect("pod data");
    let gate = GateSim::start(
        node.gate.clone(),
        GateMode::Drains {
            hold: Duration::ZERO,
        },
    );
    gate.wait_connected();
    let created = run_backup(&node);
    assert_eq!(created.status, 200, "backup: {}", created.text());
    drop(gate);
    let backup = volume.backups.join(&listing(&volume.backups)[0]);
    let node_did = node.did;
    let node_state = node.state.clone();
    node.stop();
    let scratch = volume.dir.path().join("scratch");
    std::fs::create_dir(&scratch).expect("scratch");
    let identity_file = scratch.join("identity");
    write_0600(&identity_file, &identity);
    Fixture {
        volume,
        backup,
        identity_file,
        identity,
        node_did,
        node_state,
        scratch,
    }
}

/// Fresh destinations: an absent state directory and an empty pod data
/// directory.
fn destinations(fx: &Fixture, name: &str) -> (PathBuf, PathBuf) {
    let root = fx.scratch.join(name);
    std::fs::create_dir(&root).expect("root");
    let pods = root.join("pods");
    std::fs::create_dir(&pods).expect("pod destination");
    (root.join("state"), pods)
}

fn restore(
    fx: &Fixture,
    backup: &Path,
    state: &Path,
    pods: Option<&Path>,
) -> Result<PathBuf, RestoreError> {
    let keys = state.parent().expect("parent").join("keys");
    restore_with_pods(
        backup,
        state,
        &keys,
        pods,
        &fx.identity_file,
        &fx.identity_file,
        &fx.node_did,
        UnixTime::from_secs(T0 + 100),
    )
    .map(|_| keys)
}

/// Every file under `dir`, relative, with its bytes, sorted.
fn tree(dir: &Path) -> Vec<(String, Option<Vec<u8>>)> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, Option<Vec<u8>>)>) {
        for entry in std::fs::read_dir(dir).expect("list") {
            let entry = entry.expect("entry");
            let path = entry.path();
            let rel = path
                .strip_prefix(base)
                .expect("prefix")
                .to_string_lossy()
                .into_owned();
            if entry.file_type().expect("type").is_dir() {
                out.push((rel, None));
                walk(base, &path, out);
            } else {
                out.push((rel, Some(std::fs::read(&path).expect("read"))));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

fn untouched(state: &Path, pods: &Path) {
    assert!(!state.exists(), "state destination untouched");
    assert!(
        listing(pods).is_empty(),
        "pod destination untouched: {:?}",
        listing(pods)
    );
    let parent = state.parent().expect("parent");
    assert!(
        listing(parent)
            .iter()
            .all(|n| !n.starts_with(".stratum-restore-")),
        "no staging left: {:?}",
        listing(parent)
    );
}

/// E2.24: a backup with pods restores both parts, the pod data matches the
/// source byte for byte, and `verify-restore` checks every member's pod;
/// removing a root ACL fails it.
#[test]
fn e2_24_restore_with_pods_and_verify() {
    let fx = fixture();
    let (state, pods) = destinations(&fx, "ok");
    let keys = restore(&fx, &fx.backup, &state, Some(&pods)).expect("restore");
    assert_eq!(
        tree(&pods),
        tree(&fx.volume.pods),
        "pod data restored exactly"
    );
    let restored_signer = crate::common::TestSigner::start(
        &keys,
        state.parent().expect("parent").join("signer-admin.sock"),
        &state.parent().expect("parent").join("signer-app.sock"),
    );
    let report = verify_restore_with_pods(
        &state,
        &restored_signer.admin_sock,
        &fx.node_did,
        &fx.backup,
        Some(&pods),
    )
    .expect("verify-restore");
    assert_eq!(report.node_did, fx.node_did, "node");
    let acl = pods
        .join("pods")
        .join(format!("{}.acl", tenant_b().public().to_hex()));
    std::fs::remove_file(&acl).expect("remove an acl");
    let missing = verify_restore_with_pods(
        &state,
        &restored_signer.admin_sock,
        &fx.node_did,
        &fx.backup,
        Some(&pods),
    );
    assert!(
        matches!(missing, Err(VerifyRestoreError::PodMissing { did }) if did == tenant_b().public()),
        "missing root acl detected: {missing:?}"
    );
    let _ = &fx.node_state;
}

/// K04: `verify-restore` of a backup with pods, given no pod data
/// directory, refuses instead of reporting the restore verified without
/// looking at the pods (here they have been deleted).
#[test]
fn k04_verify_restore_without_the_pod_data_dir_is_refused() {
    let fx = fixture();
    let (state, pods) = destinations(&fx, "nopods");
    let keys = restore(&fx, &fx.backup, &state, Some(&pods)).expect("restore");
    let restored_signer = crate::common::TestSigner::start(
        &keys,
        state.parent().expect("parent").join("signer-admin.sock"),
        &state.parent().expect("parent").join("signer-app.sock"),
    );
    std::fs::remove_dir_all(pods.join("pods")).expect("delete the pods");
    let refused = verify_restore_with_pods(
        &state,
        &restored_signer.admin_sock,
        &fx.node_did,
        &fx.backup,
        None,
    );
    assert!(
        matches!(refused, Err(VerifyRestoreError::PodDataDirRequired)),
        "refused without --pod-data-dir: {refused:?}"
    );
    let message = refused.err().map(|err| err.to_string()).unwrap_or_default();
    assert!(
        message.contains("--pod-data-dir"),
        "the message names the flag: {message}"
    );
    let missing = verify_restore_with_pods(
        &state,
        &restored_signer.admin_sock,
        &fx.node_did,
        &fx.backup,
        Some(&pods),
    );
    assert!(
        matches!(missing, Err(VerifyRestoreError::PodMissing { .. })),
        "with the flag the missing pods are found: {missing:?}"
    );
}

/// E2.24: the pod destination must be empty; a backup with pods needs one.
#[test]
fn e2_24_destination_rules() {
    let fx = fixture();
    let (state, pods) = destinations(&fx, "busy");
    std::fs::write(pods.join("existing"), b"keep").expect("occupy");
    assert!(
        matches!(
            restore(&fx, &fx.backup, &state, Some(&pods)),
            Err(RestoreError::PodDestinationNotEmpty)
        ),
        "non-empty pod destination refused"
    );
    assert!(!state.exists(), "state untouched");
    assert_eq!(listing(&pods), ["existing"], "pod destination untouched");

    let (state, pods) = destinations(&fx, "nopods");
    assert!(
        matches!(
            restore(&fx, &fx.backup, &state, None),
            Err(RestoreError::PodDestinationMissing)
        ),
        "a backup with pods needs a pod destination"
    );
    untouched(&state, &pods);
}

/// E2.24: the staging directory an interrupted restore left in the pod
/// data destination is removed, and the restore then succeeds.
#[test]
fn e2_24_stale_pod_staging_is_cleared() {
    let fx = fixture();
    let (state, pods) = destinations(&fx, "stale");
    let leftover = pods.join(".stratum-restore-0123456789abcdef");
    std::fs::create_dir_all(leftover.join("pods")).expect("stale staging");
    std::fs::write(leftover.join("pods").join("half"), b"partial").expect("partial file");
    restore(&fx, &fx.backup, &state, Some(&pods)).expect("restore after an interrupted one");
    assert!(!leftover.exists(), "stale staging removed");
    assert_eq!(
        tree(&pods),
        tree(&fx.volume.pods),
        "pod data restored exactly"
    );
}

/// Rewrites the backup in a copy: `archive` replaces the pod archive (or
/// removes it), the manifest is updated and re-signed with the node key.
fn forge(fx: &Fixture, name: &str, archive: Option<(&[u8], PodArchiveFacts)>) -> PathBuf {
    let copy = fx.scratch.join(format!("backup-{name}"));
    std::fs::create_dir(&copy).expect("copy");
    for file in listing(&fx.backup) {
        std::fs::copy(fx.backup.join(&file), copy.join(&file)).expect("copy file");
    }
    let mut content: Manifest = manifest(&copy);
    content.files.retain(|f| f.name != BACKUP_POD_ARCHIVE);
    if let Some((bytes, facts)) = archive {
        std::fs::write(copy.join(BACKUP_POD_ARCHIVE), bytes).expect("archive");
        content.files.push(ManifestFile {
            name: BACKUP_POD_ARCHIVE.to_owned(),
            sha256: Sha256Digest::of(bytes),
            size: u64::try_from(bytes.len()).expect("fits"),
        });
        content.pod_archive = Some(facts);
    } else {
        std::fs::remove_file(copy.join(BACKUP_POD_ARCHIVE)).expect("remove archive");
        content.pod_archive = None;
        content.format_version = BACKUP_FORMAT_VERSION;
    }
    let key_text =
        std::fs::read_to_string(fx.volume.keys.join(fx.node_did.to_hex())).expect("node key file");
    let secret = NostrSecretKey::from_hex(key_text.lines().nth(1).expect("secret hex"))
        .expect("parse secret");
    let event = secret
        .sign_event(
            &UnsignedEvent::new(30_078, UnixTime::from_secs(T0 + 50))
                .with_tag(["d", "stratum/backup-manifest/v1"])
                .with_content(serde_json::to_string(&content).expect("encode")),
            &[9; 32],
        )
        .expect("sign");
    std::fs::write(copy.join("manifest.json"), event.to_json()).expect("manifest");
    copy
}

/// Encrypts `tar` (an uncompressed tar stream) as a pod archive.
fn seal(fx: &Fixture, tar: &[u8]) -> Vec<u8> {
    let identity: PqIdentity = fx.identity.parse().expect("identity");
    let compressed = zstd::encode_all(tar, 3).expect("zstd");
    let mut writer = ArchiveWriter::new(Vec::new(), &[identity.recipient()]).expect("writer");
    writer.write_all(&compressed).expect("write");
    writer.finish().expect("finish")
}

fn header(kind: tar::EntryType, size: u64) -> tar::Header {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(kind);
    header.set_size(size);
    header.set_mode(0o600);
    header
}

/// A tar stream with one entry of `kind` at `path` holding `data`; the
/// path is written into the header raw, so it can be absolute or hold
/// `..`.
fn one_entry(kind: tar::EntryType, path: &str, data: &[u8], link: Option<&str>) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    let mut head = header(kind, u64::try_from(data.len()).expect("fits"));
    {
        let raw = head.as_old_mut();
        raw.name[..path.len()].copy_from_slice(path.as_bytes());
        if let Some(link) = link {
            raw.linkname[..link.len()].copy_from_slice(link.as_bytes());
        }
    }
    head.set_cksum();
    builder.append(&head, data).expect("append");
    builder.into_inner().expect("finish")
}

/// One hostile archive: its name, tar bytes, the facts the forged manifest
/// states, and the refusal expected.
type HostileCase = (
    &'static str,
    Vec<u8>,
    PodArchiveFacts,
    fn(&PodArchiveError) -> bool,
);

/// E2.24: hostile archives are refused in staging and both destinations
/// stay untouched.
#[test]
fn e2_24_hostile_archives() {
    let fx = fixture();
    let facts = |entries, bytes| PodArchiveFacts { entries, bytes };
    let mut duplicate = tar::Builder::new(Vec::new());
    for _ in 0..2 {
        let mut head = header(tar::EntryType::Regular, 1);
        duplicate
            .append_data(&mut head, "pods/x", &b"x"[..])
            .expect("append");
    }
    let duplicate = duplicate.into_inner().expect("finish");
    let mut many = tar::Builder::new(Vec::new());
    for i in 0..5 {
        let mut head = header(tar::EntryType::Regular, 1);
        many.append_data(&mut head, format!("f{i}"), &b"x"[..])
            .expect("append");
    }
    let many = many.into_inner().expect("finish");
    let big = one_entry(tar::EntryType::Regular, "big", &[7u8; 4096], None);

    let cases: Vec<HostileCase> = vec![
        (
            "symbolic link",
            one_entry(
                tar::EntryType::Symlink,
                "pods/link",
                b"",
                Some("/etc/passwd"),
            ),
            facts(1, 0),
            |e| matches!(e, PodArchiveError::EntryType),
        ),
        (
            "hard link",
            one_entry(tar::EntryType::Link, "pods/hard", b"", Some("pods/x")),
            facts(1, 0),
            |e| matches!(e, PodArchiveError::EntryType),
        ),
        (
            "fifo",
            one_entry(tar::EntryType::Fifo, "pods/fifo", b"", None),
            facts(1, 0),
            |e| matches!(e, PodArchiveError::EntryType),
        ),
        (
            "character device",
            one_entry(tar::EntryType::Char, "pods/dev", b"", None),
            facts(1, 0),
            |e| matches!(e, PodArchiveError::EntryType),
        ),
        (
            "absolute path",
            one_entry(tar::EntryType::Regular, "/tmp/stratum-escape", b"x", None),
            facts(1, 1),
            |e| matches!(e, PodArchiveError::EntryPath),
        ),
        (
            "parent component",
            one_entry(tar::EntryType::Regular, "pods/../../escape", b"x", None),
            facts(1, 1),
            |e| matches!(e, PodArchiveError::EntryPath),
        ),
        ("repeated name", duplicate, facts(2, 2), |e| {
            matches!(e, PodArchiveError::DuplicateEntry)
        }),
        ("more entries than stated", many, facts(4, 5), |e| {
            matches!(e, PodArchiveError::TooManyEntries)
        }),
        ("more bytes than stated", big, facts(1, 4095), |e| {
            matches!(e, PodArchiveError::TooManyBytes)
        }),
    ];
    for (name, tar_bytes, stated, expected) in cases {
        let sealed = seal(&fx, &tar_bytes);
        let forged = forge(&fx, &name.replace(' ', "-"), Some((&sealed, stated)));
        let (state, pods) = destinations(&fx, &name.replace(' ', "-"));
        let result = restore(&fx, &forged, &state, Some(&pods));
        match &result {
            Err(RestoreError::PodArchive(err)) if expected(err) => {}
            other => panic!("{name}: expected a typed archive refusal, got {other:?}"),
        }
        untouched(&state, &pods);
    }
    assert!(
        !Path::new("/tmp/stratum-escape").exists(),
        "nothing escaped"
    );
}

/// E2.24: a backup with no pod archive restores only if its store holds no
/// members.
#[test]
fn e2_24_no_pod_archive_with_members_is_refused() {
    let fx = fixture();
    let forged = forge(&fx, "nopods", None);
    let (state, pods) = destinations(&fx, "nopods");
    assert!(
        matches!(
            restore(&fx, &forged, &state, Some(&pods)),
            Err(RestoreError::PodArchiveMissing)
        ),
        "members without pods are refused"
    );
    untouched(&state, &pods);
}

/// E2.24: a backup whose archive does not decrypt for the identity, or was
/// altered after signing, is refused before anything is installed.
#[test]
fn e2_24_altered_archive_is_refused() {
    let fx = fixture();
    let copy = forge(&fx, "altered", None);
    // Put an archive back without re-signing: the manifest no longer lists it.
    std::fs::copy(
        fx.backup.join(BACKUP_POD_ARCHIVE),
        copy.join(BACKUP_POD_ARCHIVE),
    )
    .expect("copy");
    let (state, pods) = destinations(&fx, "altered");
    assert!(
        matches!(
            restore(&fx, &copy, &state, Some(&pods)),
            Err(RestoreError::ManifestFiles)
        ),
        "an unlisted archive is refused"
    );
    untouched(&state, &pods);
}
