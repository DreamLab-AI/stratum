//! Backups of a node with pods, quiesced through a stand-in gate (E2.22,
//! E2.23), and the admin key's absence from them (E2.18).

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use stratum_controller::{Manifest, BACKUP_FORMAT_VERSION_SEALED, BACKUP_POD_ARCHIVE};
use stratum_node_core::SignedEvent;
use stratum_signer::{ArchiveReader, PqIdentity};

use crate::common::{
    active, admin, bind, invitation, listing, op, poll, pq_identity, provisioned, redeem_req,
    stranger, tenant_a, tenant_b, unseal_into, wait_for_state, GateMode, GateSim, Node, PodStandIn,
    Poll, Start, Volume,
};
use crate::readiness::contains;

/// A bound node with pods, a backup recipient, and the drain timeout set
/// to `drain`.
pub(crate) fn node_with_recipient(drain: Duration) -> (Volume, PodStandIn, Node, String) {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod)
        .tune(move |options| options.with_drain_timeout(drain))
        .run();
    let (identity, recipient) = pq_identity();
    volume.set_signer_recipients(std::slice::from_ref(&recipient));
    bind(
        &node,
        &volume,
        &[json!({"path": "backup.age_recipients", "value": [recipient]})],
    );
    (volume, pod, node, identity)
}

pub(crate) fn backup_body(node: &Node) -> Vec<u8> {
    json!({"node": node.did.to_string(), "operation_id": op("backup")})
        .to_string()
        .into_bytes()
}

pub(crate) fn run_backup(node: &Node) -> crate::common::Resp {
    node.admin_post(&admin(), "/api/v1/backup", &backup_body(node))
}

fn backup_dirs(volume: &Volume) -> Vec<String> {
    listing(&volume.backups)
}

fn pod_writes(node: &Node, gate: &str) -> String {
    poll(
        &node.gate,
        &Poll {
            gate,
            applied: None,
            drained: false,
            tainted: false,
            wait: 0,
        },
    )
    .json()["pod_writes"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// The manifest content of a backup directory.
pub(crate) fn manifest(dir: &Path) -> Manifest {
    let event =
        SignedEvent::from_json(&std::fs::read(dir.join("manifest.json")).expect("manifest"))
            .expect("event");
    serde_json::from_str(event.content()).expect("manifest content")
}

/// Decrypts and decompresses a pod archive; returns its entry names and the
/// concatenated file bytes.
pub(crate) fn archive_contents(path: &Path, identity: &str) -> (Vec<String>, Vec<u8>) {
    let identity: PqIdentity = identity.parse().expect("identity");
    let file = std::fs::File::open(path).expect("archive");
    let reader = ArchiveReader::new(std::io::BufReader::new(file), &identity).expect("decrypt");
    let decoder = zstd::Decoder::new(reader).expect("zstd");
    let mut archive = tar::Archive::new(decoder);
    let mut names = Vec::new();
    let mut bytes = Vec::new();
    for entry in archive.entries().expect("entries") {
        let mut entry = entry.expect("entry");
        names.push(entry.path().expect("path").to_string_lossy().into_owned());
        entry.read_to_end(&mut bytes).expect("read");
    }
    (names, bytes)
}

fn only_backup(volume: &Volume) -> PathBuf {
    let dirs = backup_dirs(volume);
    assert_eq!(dirs.len(), 1, "one backup directory: {dirs:?}");
    volume.backups.join(&dirs[0])
}

/// E2.22: with a write held open across the pause and a redemption arriving
/// during it, the backup waits for the gate to drain, archives the whole pod
/// data directory encrypted to the recipients under a signed manifest, and
/// resumes writes. The admin key is in none of it (E2.18).
#[test]
fn e2_22_backup_with_pods() {
    let (volume, pod, node, identity) = node_with_recipient(Duration::from_secs(30));
    active(&node, &tenant_a());
    std::fs::write(
        volume
            .pods
            .join("pods")
            .join(tenant_a().public().to_hex())
            .join("note.txt"),
        b"tenant a's bytes",
    )
    .expect("pod data");
    let invited_b = invitation(&node, &tenant_b().public());
    let hold = Duration::from_millis(1500);
    let gate = GateSim::start(node.gate.clone(), GateMode::Drains { hold });
    gate.wait_connected();

    let sock = node.tenant.clone();
    let redeem = redeem_req(&node, &tenant_b(), invited_b);
    let calls_before = pod.provision_calls().len();
    let redemption = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        crate::common::send_unix(&sock, &redeem)
    });
    let started = Instant::now();
    let created = run_backup(&node);
    let took = started.elapsed();
    assert_eq!(created.status, 200, "backup: {}", created.text());
    assert!(took >= hold, "waited for the held write: {took:?}");
    let redeemed = redemption.join().expect("redemption");
    assert_eq!(
        redeemed.status,
        200,
        "a redemption during the pause succeeds: {}",
        redeemed.text()
    );
    assert!(
        gate.seen.lock().expect("log").iter().any(|w| w == "paused"),
        "the gate saw the pause"
    );
    assert_eq!(
        pod_writes(&node, &crate::common::gate_id(0xa1)),
        "open",
        "writes resumed"
    );
    wait_for_state(&node, &tenant_b().public(), "provisioned");
    assert!(
        pod.provision_calls().len() > calls_before,
        "provisioned after the backup"
    );

    let dir = only_backup(&volume);
    let mut names = listing(&dir);
    names.sort();
    assert_eq!(
        names,
        [
            "manifest.json",
            "node-key.age",
            BACKUP_POD_ARCHIVE,
            "stratum.db.age",
            "stratum.toml.age"
        ],
        "files"
    );
    let manifest = manifest(&dir);
    assert_eq!(
        manifest.format_version, BACKUP_FORMAT_VERSION_SEALED,
        "format 3"
    );
    assert!(manifest.pod_archive.is_some(), "format 3 with pods");
    // Review S07: the signed manifest records the signer's export
    // recipients, as the export answer named them.
    let signer_recipients: Vec<String> = stratum_signer::recipients(&volume.keys)
        .expect("signer recipients")
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(!signer_recipients.is_empty(), "the signer has recipients");
    assert_eq!(
        manifest.keystore_recipients, signer_recipients,
        "the manifest names the keystore's recipients"
    );
    let entry = manifest
        .files
        .iter()
        .find(|f| f.name == BACKUP_POD_ARCHIVE)
        .expect("the signed manifest covers the pod archive");
    let archive = std::fs::read(dir.join(BACKUP_POD_ARCHIVE)).expect("archive");
    assert_eq!(
        entry.size,
        u64::try_from(archive.len()).expect("fits"),
        "size"
    );
    assert_eq!(
        entry.sha256,
        stratum_node_core::Sha256Digest::of(&archive),
        "sha256"
    );
    let (entries, plaintext) = archive_contents(&dir.join(BACKUP_POD_ARCHIVE), &identity);
    let a = tenant_a().public().to_hex();
    for wanted in [
        format!("pods/{a}"),
        format!("pods/{a}.acl"),
        format!("pods/{a}/note.txt"),
    ] {
        assert!(
            entries.iter().any(|e| e.trim_end_matches('/') == wanted),
            "archive holds {wanted}: {entries:?}"
        );
    }
    let facts = manifest.pod_archive.expect("facts");
    assert_eq!(
        facts.entries,
        u64::try_from(entries.len()).expect("fits"),
        "entry count"
    );
    assert!(
        contains(&plaintext, b"tenant a's bytes"),
        "pod bytes archived"
    );
    assert!(
        !contains(&archive, b"tenant a's bytes"),
        "encrypted at rest"
    );

    let key = std::fs::read_to_string(volume.control.join("admin-key")).expect("admin key");
    for name in &names {
        let bytes = std::fs::read(dir.join(name)).expect("file");
        assert!(
            !contains(&bytes, key.as_bytes()),
            "admin key absent from {name}"
        );
    }
    assert!(
        !contains(&plaintext, key.as_bytes()),
        "admin key absent from the pod archive"
    );
}

/// E2.22: a provisioning call in flight finishes before the backup
/// snapshots: the backup's store says `provisioned` and its archive holds
/// the pod.
#[test]
fn e2_22_provisioning_in_flight_finishes_first() {
    let (volume, pod, node, identity) = node_with_recipient(Duration::from_secs(30));
    let gate = GateSim::start(
        node.gate.clone(),
        GateMode::Drains {
            hold: Duration::ZERO,
        },
    );
    gate.wait_connected();
    pod.set(|b| b.delay = Duration::from_millis(1500));
    let invited = invitation(&node, &tenant_a().public());
    assert_eq!(
        node.tenant(&redeem_req(&node, &tenant_a(), invited)).status,
        200,
        "redeem"
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while pod.provision_calls().is_empty() {
        assert!(Instant::now() < deadline, "provisioning started");
        std::thread::sleep(Duration::from_millis(10));
    }
    let created = run_backup(&node);
    assert_eq!(created.status, 200, "backup: {}", created.text());
    let dir = only_backup(&volume);
    let work = tempfile::tempdir().expect("work");
    let plain = work.path().join("stratum.db");
    unseal_into(&dir.join("stratum.db.age"), &identity, &plain);
    let snapshot = stratum_store::Store::open_read_only(&plain).expect("snapshot");
    let member = snapshot
        .member(tenant_a().public())
        .expect("read")
        .expect("member");
    assert_eq!(
        member.state().to_string(),
        "provisioned",
        "the call finished first"
    );
    let (entries, _) = archive_contents(&dir.join(BACKUP_POD_ARCHIVE), &identity);
    let acl = format!("pods/{}.acl", tenant_a().public().to_hex());
    assert!(
        entries.contains(&acl),
        "the archive holds the pod: {entries:?}"
    );
}

/// E2.23: each failed condition is 503 `gate_unavailable`, writes nothing
/// and resumes writes.
#[test]
fn e2_23_backup_fails_unless_the_same_gate_drains_cleanly() {
    let (volume, _pod, node, _identity) = node_with_recipient(Duration::from_millis(1200));
    provisioned(&node, &tenant_a());
    let cases = [
        ("never drained", Some(GateMode::NeverDrains)),
        ("tainted", Some(GateMode::Tainted)),
        // After this case gate A's boot identifier is replaced for good
        // (E3a.2), so it runs after every case that starts gate A.
        ("boot identifier changed", Some(GateMode::Restarts)),
        ("no gate at all", None),
    ];
    let mut current = crate::common::gate_id(0xa1);
    for (name, mode) in cases {
        let gate = mode.clone().map(|mode| {
            let gate = GateSim::start(node.gate.clone(), mode);
            gate.wait_connected();
            gate
        });
        let audit = node.audit_len();
        let refused = run_backup(&node);
        assert_eq!(refused.status, 503, "{name}: {}", refused.text());
        assert_eq!(refused.code(), "gate_unavailable", "{name}");
        assert!(backup_dirs(&volume).is_empty(), "{name}: nothing written");
        assert_eq!(node.audit_len(), audit, "{name}: nothing recorded");
        // Once the restarted gate has taken over, gate A is refused.
        if matches!(mode, Some(GateMode::Restarts)) {
            current = crate::common::gate_id(0xb2);
        }
        assert_eq!(
            pod_writes(&node, &current),
            "open",
            "{name}: writes resumed"
        );
        drop(gate);
    }
}

/// E2.22: one backup at a time; a second while the first waits is 409.
#[test]
fn e2_22_one_backup_at_a_time() {
    let (_volume, _pod, node, _identity) = node_with_recipient(Duration::from_secs(3));
    let gate = GateSim::start(
        node.gate.clone(),
        GateMode::Drains {
            hold: Duration::from_secs(2),
        },
    );
    gate.wait_connected();
    let first_body = backup_body(&node);
    let first_req = node.admin_post_req(&admin(), "/api/v1/backup", &first_body);
    let addr = node.addr;
    let first = std::thread::spawn(move || {
        crate::common::send_tcp(addr, &first_req.host(&addr.to_string()))
    });
    std::thread::sleep(Duration::from_millis(500));
    let second = run_backup(&node);
    assert_eq!(second.status, 409, "second refused: {}", second.text());
    assert_eq!(first.join().expect("first").status, 200, "first completes");
}

/// The backup refusal without a recipient is unchanged on a node with pods,
/// and stranger keys cannot back up.
#[test]
fn backup_refusals_are_unchanged_with_pods() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod).run();
    bind(&node, &volume, &[]);
    let refused = run_backup(&node);
    assert_eq!(
        (refused.status, refused.code()),
        (409, "backup_refused".to_owned()),
        "no recipient"
    );
    let stranger_backup = node.admin_post(&stranger(), "/api/v1/backup", &backup_body(&node));
    assert_eq!(stranger_backup.status, 403, "not the administrator");
    let _: Value = refused.json();
}

/// What a test's backup hook sends on `gate.sock` once every file is
/// staged: a gate report, as owned values.
#[derive(Debug, Clone)]
struct LateReport {
    gate: String,
    applied: Option<(String, u64)>,
    drained: bool,
    tainted: bool,
}

/// Builds the late report from the drained gate, the epoch and the paused
/// revision.
type LateReportFor = fn(&str, &str, u64) -> LateReport;

/// K01: the gate is checked again after the pod archive is built and
/// before the backup is published. Gate A drains; then, while the backup
/// is being written, A reports itself tainted, or no longer drained, or a
/// restarted gate takes over from A. Each is 503 `gate_unavailable`, leaves no backup or
/// staging directory, records nothing and resumes writes.
#[test]
fn k01_gate_change_after_the_drain_fails_the_backup() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let late: std::sync::Arc<std::sync::Mutex<Option<LateReport>>> = std::sync::Arc::default();
    let socket = volume.gate_sock();
    let hook_late = std::sync::Arc::clone(&late);
    let node = Start::new(&volume, &pod)
        .tune(move |options| {
            options
                .with_drain_timeout(Duration::from_secs(10))
                .with_backup_hook(move |stage| {
                    if stage != stratum_controller::BackupStage::Rename {
                        return;
                    }
                    let report = hook_late.lock().expect("late report").clone();
                    if let Some(report) = report {
                        let sent = poll(
                            &socket,
                            &Poll {
                                gate: &report.gate,
                                applied: report.applied.as_ref().map(|(e, r)| (e.as_str(), *r)),
                                drained: report.drained,
                                tainted: report.tainted,
                                wait: 0,
                            },
                        );
                        // A report from another boot identifier takes over
                        // at once (E3a.2) and fails the backup; A's own
                        // reports are answered too.
                        assert_eq!(sent.status, 200, "late report: {}", sent.text());
                    }
                })
        })
        .run();
    let (_identity, recipient) = pq_identity();
    volume.set_signer_recipients(std::slice::from_ref(&recipient));
    bind(
        &node,
        &volume,
        &[json!({"path": "backup.age_recipients", "value": [recipient]})],
    );
    provisioned(&node, &tenant_a());

    let gate_a = crate::common::gate_id(0xa1);
    let cases: [(&str, LateReportFor); 3] = [
        ("same gate tainted", |gate, epoch, rev| LateReport {
            gate: gate.to_owned(),
            applied: Some((epoch.to_owned(), rev)),
            drained: true,
            tainted: true,
        }),
        ("same gate no longer drained", |gate, epoch, rev| {
            LateReport {
                gate: gate.to_owned(),
                applied: Some((epoch.to_owned(), rev)),
                drained: false,
                tainted: false,
            }
        }),
        // Last: the restarted gate takes over, and gate A is refused from
        // then on (E3a.2).
        ("restarted tainted", |_, _, _| LateReport {
            gate: crate::common::gate_id(0xb2),
            applied: None,
            drained: false,
            tainted: true,
        }),
    ];
    for (name, late_report) in cases {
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
        let audit = node.audit_len();

        let body = backup_body(&node);
        let req = node.admin_post_req(&admin(), "/api/v1/backup", &body);
        let addr = node.addr;
        let backup =
            std::thread::spawn(move || crate::common::send_tcp(addr, &req.host(&addr.to_string())));
        let paused = poll(
            &node.gate,
            &Poll {
                gate: &gate_a,
                applied: Some((&epoch, rev)),
                drained: false,
                tainted: false,
                wait: 30,
            },
        )
        .json();
        assert_eq!(paused["pod_writes"], "paused", "{name}: paused");
        let paused_rev = paused["rev"].as_u64().expect("rev");
        *late.lock().expect("late report") = Some(late_report(&gate_a, &epoch, paused_rev));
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
        assert_eq!(drained.status, 200, "{name}: {}", drained.text());

        let refused = backup.join().expect("backup");
        assert_eq!(refused.status, 503, "{name}: {}", refused.text());
        assert_eq!(refused.code(), "gate_unavailable", "{name}");
        assert!(
            listing(&volume.backups).is_empty(),
            "{name}: nothing written: {:?}",
            listing(&volume.backups)
        );
        assert_eq!(node.audit_len(), audit, "{name}: nothing recorded");
        let reader = if name.starts_with("restarted") {
            crate::common::gate_id(0xb2)
        } else {
            gate_a.clone()
        };
        assert_eq!(pod_writes(&node, &reader), "open", "{name}: writes resumed");
        *late.lock().expect("late report") = None;
    }
}
