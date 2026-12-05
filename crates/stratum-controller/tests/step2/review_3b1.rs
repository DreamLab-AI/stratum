//! Tests for the Step 3b-1 code review findings on the controller (S01,
//! S02, S04, S05, S06, S17, S32, D2). Each names its finding. The relay of
//! [`crate::relay`] stands between the controller and the signer where a
//! test needs a failed or rewritten signer answer with the signer's boot
//! identifier unchanged.

use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use serde_json::{json, Value};
use stratum_controller::{restore_with_pods, verify_restore_with_pods, AppKeyFault, BootError};
use stratum_node_core::{DidNostr, UnixTime};
use stratum_signer::client::{AdminClient, AppClient};
use stratum_signer::wire::{CreateKeyRequest, KeyState, LeaseId};
use stratum_store::{AuditDetail, ConfirmedKeyState};

use crate::backup::run_backup;
use crate::common::{
    active, admin, bind, captured, listing, pq_identity, tenant_a, tenant_b, write_0600, GateMode,
    GateSim, Node, PodStandIn, Req, Start, Volume, ORIGIN, T0,
};
use crate::e3a::{
    audit_since, gate_a, gate_poll, member_path, remove_body, resume, suspend, Basis,
};
use crate::relay::Relay;

/// The key sync worker's first retry delay in these tests.
const RETRY: Duration = Duration::from_millis(50);

fn wall_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_secs()
}

/// Waits up to `limit` for `check`, polling every 20 ms.
fn eventually(limit: Duration, what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + limit;
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The signer's state for `pk`, read directly from its own socket.
fn signer_state(volume: &Volume, pk: &DidNostr) -> Option<(KeyState, u64)> {
    AdminClient::new(&volume.signer_admin)
        .list_keys()
        .expect("list keys")
        .keys
        .iter()
        .find(|k| k.pk == *pk)
        .map(|k| (k.state, k.rev))
}

/// A bound node whose signer calls go through a relay, with a short key
/// sync retry delay and the signer's recipients and the backup recipients
/// set to one fresh identity, whose secret is returned.
fn relayed() -> (Volume, PodStandIn, Relay, Node, String) {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let relay = Relay::start(
        volume.dir.path().join("relay.sock"),
        volume.signer_admin.clone(),
    );
    let node = Start::new(&volume, &pod)
        .via(&relay.path)
        .tune(|options| {
            options
                .with_signer_retry_base(RETRY)
                .with_drain_timeout(Duration::from_secs(10))
        })
        .run();
    let (identity, recipient) = pq_identity();
    volume.set_signer_recipients(std::slice::from_ref(&recipient));
    bind(
        &node,
        &volume,
        &[json!({"path": "backup.age_recipients", "value": [recipient]})],
    );
    (volume, pod, relay, node, identity)
}

/// The directory answer's revision and whether `pk` is in `app_keys`.
fn directory_lists(node: &Node, pk: &DidNostr) -> (u64, bool) {
    let answer = gate_poll(node, &gate_a(), None, 0).json();
    let listed = answer["app_keys"]
        .as_array()
        .expect("app_keys")
        .iter()
        .any(|k| k["pk"] == pk.to_hex());
    (answer["rev"].as_u64().expect("rev"), listed)
}

/// Review S01: a disable after a suspension and an enable after a resume
/// that fail at the signer (the connection drops; the signer's boot
/// identifier does not change) are retried by the key sync worker until
/// the signer confirms them, with no `/readyz` call and no signer restart.
#[test]
fn s01_failed_key_sync_is_retried_without_a_boot_change() {
    let (volume, _pod, relay, node, _identity) = relayed();
    active(&node, &tenant_a());
    let owner = tenant_a().public();
    let key = node
        .handle()
        .create_and_enable_app_key("inst-s01", owner, 1, ORIGIN)
        .expect("create and enable");
    let boot = AdminClient::new(&volume.signer_admin)
        .list_keys()
        .expect("list")
        .boot;

    relay.drop_next("/disable", 1);
    suspend(&node, &tenant_a());
    eventually(
        Duration::from_secs(10),
        "the signer disables the key",
        || signer_state(&volume, &key).is_some_and(|(state, _)| state == KeyState::Disabled),
    );
    assert!(
        relay.count("/disable") >= 2,
        "the disable was sent again after the dropped one"
    );
    let stored = node.store().app_key(key).expect("read").expect("row");
    eventually(
        Duration::from_secs(5),
        "the store records the confirmation",
        || {
            let stored = node.store().app_key(key).expect("read").expect("row");
            stored.confirmed().is_some_and(|c| {
                c.state == ConfirmedKeyState::Disabled && c.rev == stored.key_rev()
            })
        },
    );
    assert!(
        !stored.is_enabled(),
        "suspended key stays disabled in the store"
    );

    relay.drop_next("/enable", 1);
    resume(&node, &tenant_a());
    eventually(
        Duration::from_secs(10),
        "the signer enables the key",
        || signer_state(&volume, &key).is_some_and(|(state, _)| state == KeyState::Enabled),
    );
    eventually(
        Duration::from_secs(5),
        "the directory lists the key",
        || directory_lists(&node, &key).1,
    );
    assert_eq!(
        AdminClient::new(&volume.signer_admin)
            .list_keys()
            .expect("list")
            .boot,
        boot,
        "the signer never restarted"
    );
    node.stop();
}

/// Review S02 and E3b.35a: a controller whose store already names the node
/// starts while the signer is down. `/readyz` is 503 `degraded` with
/// `signer.reachable = false`, the gate's directory still answers, and a
/// backup is refused until the key reconcile has run; once the signer is
/// back, readiness recovers and the backup succeeds. A first start (no node
/// in the store) still needs the signer.
#[test]
fn s02_controller_starts_degraded_while_the_signer_is_down() {
    let first = Volume::new_empty();
    let first_pod = PodStandIn::start(first.pods.clone());
    let refused = Start::new(&first, &first_pod).try_run();
    assert!(
        matches!(refused, Err(BootError::Signer(_))),
        "a first start needs the signer: {:?}",
        refused.err()
    );

    let (mut volume, pod, relay, node, _identity) = relayed();
    active(&node, &tenant_a());
    let did = node.did;
    node.stop();
    volume.stop_signer();

    let node = Start::new(&volume, &pod)
        .via(&relay.path)
        .tune(|options| {
            options
                .with_signer_retry_base(RETRY)
                .with_drain_timeout(Duration::from_secs(10))
        })
        .run();
    assert_eq!(node.did, did, "the stored node");
    let ready = node.admin(Req::get("/readyz"));
    assert_eq!(ready.status, 503, "degraded: {}", ready.text());
    let body = ready.json();
    assert_eq!(body["status"], "degraded");
    assert_eq!(body["signer"]["reachable"], false);
    assert!(body["signer"]["boot"].is_null());

    let directory = gate_poll(&node, &gate_a(), None, 0);
    assert_eq!(directory.status, 200, "directory: {}", directory.text());
    assert!(
        directory.json()["members"]
            .as_array()
            .expect("members")
            .iter()
            .any(|m| m["pk"] == tenant_a().public().to_hex()),
        "members' pod traffic does not depend on the signer"
    );

    let gate = GateSim::start(
        node.gate.clone(),
        GateMode::Drains {
            hold: Duration::ZERO,
        },
    );
    gate.wait_connected();
    let early = run_backup(&node);
    assert_eq!(
        early.status,
        409,
        "no backup before reconcile: {}",
        early.text()
    );
    assert_eq!(early.code(), "keys_inconsistent");
    assert!(listing(&volume.backups).is_empty(), "nothing written");

    volume.start_signer();
    eventually(Duration::from_secs(10), "readiness recovers", || {
        node.admin(Req::get("/readyz")).status == 200
    });
    let made = run_backup(&node);
    assert_eq!(made.status, 200, "backup after recovery: {}", made.text());
    drop(gate);
    node.stop();
}

/// Review D2 and S04: after a signer restart, a window call is the first
/// call to see the new boot identifier. It leads to a reconcile before it
/// returns: a key planted at the restarted signer with no store row (as a
/// crash between creation and record leaves it) is destroyed, the other
/// remembered window is reopened, and the bridge counts as reconciled only
/// for the new boot.
#[test]
fn d2_a_window_call_that_sees_a_new_boot_leads_to_a_reconcile() {
    let (mut volume, _pod, _relay, node, _identity) = relayed();
    active(&node, &tenant_a());
    let owner = tenant_a().public();
    let key = node
        .handle()
        .create_and_enable_app_key("inst-d2", owner, 1, ORIGIN)
        .expect("create and enable");
    let until = wall_secs().max(T0) + 600;
    let first: LeaseId = "0123456789abcdef0123456789abcdef".parse().expect("lease");
    let second: LeaseId = "fedcba9876543210fedcba9876543210".parse().expect("lease");
    node.handle()
        .open_app_window(&key, first, until)
        .expect("open first window");
    assert!(node.handle().signer_reconciled(), "reconciled before");

    volume.stop_signer();
    volume.start_signer();
    let admin = AdminClient::new(&volume.signer_admin);
    let new_boot = admin.list_keys().expect("list").boot;
    let orphan = admin
        .create_key(&CreateKeyRequest {
            installation: "inst-orphan".to_owned(),
            owner,
            generation: 1,
            origin: ORIGIN.to_owned(),
        })
        .expect("plant orphan")
        .pk;

    node.handle()
        .open_app_window(&key, second, until)
        .expect("open second window");

    let keys = admin.list_keys().expect("list").keys;
    assert!(
        keys.iter().all(|k| k.pk != orphan),
        "the reconcile the window call led to destroyed the orphan"
    );
    assert!(
        node.handle().signer_reconciled(),
        "reconciled for the new boot"
    );
    let url = format!("{ORIGIN}/pods/{}/notes/", owner.to_hex());
    let signed = AppClient::new(&volume.signer_app).sign(&key, first, "GET", &url, None);
    assert!(signed.is_ok(), "the first window was reopened: {signed:?}");
    let stored = node.store().app_key(key).expect("read").expect("row");
    assert_eq!(
        stored.confirmed().expect("confirmed").boot,
        new_boot.to_hex(),
        "the confirmation names the boot it was made under"
    );
    node.stop();
}

/// Review S05: a reconcile that changes what the directory lists announces
/// a new directory revision. The enable after a resume is dropped; the key
/// sync worker's reconcile then confirms the key, and the gate sees it in
/// `app_keys` only at a revision above the one it held after the resume.
#[test]
fn s05_a_reconcile_that_lists_a_key_raises_the_directory_revision() {
    let (_volume, _pod, relay, node, _identity) = relayed();
    active(&node, &tenant_a());
    let owner = tenant_a().public();
    let key = node
        .handle()
        .create_and_enable_app_key("inst-s05", owner, 1, ORIGIN)
        .expect("create and enable");
    suspend(&node, &tenant_a());
    // Hold the worker off the enable until the revision after the resume is
    // read: every enable is dropped for now.
    relay.drop_next("/enable", usize::MAX);
    resume(&node, &tenant_a());
    let (after_resume, listed) = directory_lists(&node, &key);
    assert!(!listed, "not listed before the signer confirms it");
    relay.clear();
    eventually(
        Duration::from_secs(10),
        "the directory lists the key",
        || directory_lists(&node, &key).1,
    );
    let (rev, _) = directory_lists(&node, &key);
    assert!(
        rev > after_resume,
        "listed at revision {rev}, above {after_resume} held after the resume"
    );
    node.stop();
}

/// Review S06: an answer to a key change that names another state than the
/// one asked for is not recorded as a confirmation. The disable after a
/// suspension is answered `enabled` and the signer's listing is withheld,
/// so nothing else can confirm it; once the relay stops interfering, the
/// worker confirms the key disabled at its revision.
#[test]
fn s06_an_answer_in_another_state_is_not_recorded() {
    let (_volume, _pod, relay, node, _identity) = relayed();
    active(&node, &tenant_a());
    let owner = tenant_a().public();
    let key = node
        .handle()
        .create_and_enable_app_key("inst-s06", owner, 1, ORIGIN)
        .expect("create and enable");
    relay.rewrite_next("/disable", usize::MAX, |answer| {
        answer["state"] = Value::from("enabled");
    });
    relay.drop_next("GET /v1/keys", usize::MAX);
    suspend(&node, &tenant_a());
    let stored = node.store().app_key(key).expect("read").expect("row");
    assert!(
        stored.confirmed().is_none_or(|c| c.rev < stored.key_rev()),
        "nothing recorded at the key's revision from the mismatched answer: {:?}",
        stored.confirmed()
    );
    relay.clear();
    eventually(
        Duration::from_secs(10),
        "the worker confirms the key",
        || {
            let stored = node.store().app_key(key).expect("read").expect("row");
            stored.confirmed().is_some_and(|c| {
                c.state == ConfirmedKeyState::Disabled && c.rev == stored.key_rev()
            })
        },
    );
    node.stop();
}

/// Review S17: the controller refuses to start while the state directory
/// holds any key file or temporary secret, not only `node-key` and
/// `.node-key.tmp-*`: a hand copy named `node-key.old`, a file named like a
/// version 2 key, its temporary, and any file whose content is a keystore.
/// An unrelated file is listed in the log, not refused.
#[test]
fn s17_any_key_file_in_state_refuses_the_start() {
    let pk = "ab".repeat(32);
    let keystore = format!(
        "stratum-keystore v1 secp256k1-bip340\n{}\n",
        "11".repeat(32)
    );
    let cases: [(String, &[u8]); 5] = [
        ("node-key.old".to_owned(), b"copy"),
        (pk.clone(), b"anything"),
        (format!(".{pk}.tmp-1"), b"anything"),
        ("notes.txt".to_owned(), keystore.as_bytes()),
        ("node-key".to_owned(), b"legacy"),
    ];
    for (name, content) in cases {
        let volume = Volume::new();
        let pod = PodStandIn::start(volume.pods.clone());
        std::fs::create_dir_all(&volume.state).expect("state dir");
        std::fs::write(volume.state.join(&name), content).expect("plant");
        let refused = Start::new(&volume, &pod).try_run();
        assert!(
            matches!(refused, Err(BootError::LegacyKeyMaterial(ref names)) if names.contains(&name)),
            "{name}: refused: {:?}",
            refused.err()
        );
    }
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    std::fs::create_dir_all(&volume.state).expect("state dir");
    std::fs::write(volume.state.join("operator-notes.txt"), b"hello").expect("plant");
    let node = Start::new(&volume, &pod).run();
    assert_eq!(node.admin(Req::get("/readyz")).status, 200, "starts");
    assert!(
        crate::readiness::contains(&captured(), b"operator-notes.txt"),
        "the unknown name is logged"
    );
    node.stop();
}

/// Review S32 (E3b.4): a crash between the signer creating a key and the
/// store recording it, injected at that point of the key fixture. While the
/// controller runs, the backup refuses `keys_inconsistent`; after the
/// restart (the crash) the start's reconcile destroys the key, and the
/// backup succeeds.
#[test]
fn s32_crash_after_key_creation_then_backup() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod)
        .tune(|options| {
            options
                .with_app_key_fault(AppKeyFault::AfterSignerCreate)
                .with_drain_timeout(Duration::from_secs(10))
        })
        .run();
    let (_identity, recipient) = pq_identity();
    volume.set_signer_recipients(std::slice::from_ref(&recipient));
    bind(
        &node,
        &volume,
        &[json!({"path": "backup.age_recipients", "value": [recipient]})],
    );
    active(&node, &tenant_a());
    let crashed =
        node.handle()
            .create_and_enable_app_key("inst-crash", tenant_a().public(), 1, ORIGIN);
    assert!(
        matches!(
            crashed,
            Err(stratum_controller::SignerBridgeError::InjectedFault)
        ),
        "stopped after the signer created the key: {crashed:?}"
    );
    let at_signer = AdminClient::new(&volume.signer_admin)
        .list_keys()
        .expect("list")
        .keys;
    assert_eq!(at_signer.len(), 1, "the signer holds the unrecorded key");
    let orphan = at_signer[0].pk;
    assert!(
        node.store().app_key(orphan).expect("read").is_none(),
        "the store has no row for it"
    );
    {
        let gate = GateSim::start(
            node.gate.clone(),
            GateMode::Drains {
                hold: Duration::ZERO,
            },
        );
        gate.wait_connected();
        let refused = run_backup(&node);
        assert_eq!(refused.status, 409, "refused: {}", refused.text());
        assert_eq!(refused.code(), "keys_inconsistent");
    }
    node.stop();

    let node = Start::new(&volume, &pod)
        .tune(|options| options.with_drain_timeout(Duration::from_secs(10)))
        .run();
    assert!(
        AdminClient::new(&volume.signer_admin)
            .list_keys()
            .expect("list")
            .keys
            .is_empty(),
        "the start's reconcile destroyed the unrecorded key"
    );
    let gate = GateSim::start(
        node.gate.clone(),
        GateMode::Drains {
            hold: Duration::ZERO,
        },
    );
    gate.wait_connected();
    let made = run_backup(&node);
    assert_eq!(
        made.status,
        200,
        "backup after the restart: {}",
        made.text()
    );
    drop(gate);
    node.stop();
}

/// Every encoding of `secret` searched for: raw, lower and upper hex,
/// standard base64.
fn encodings(secret: &[u8]) -> Vec<Vec<u8>> {
    vec![
        secret.to_vec(),
        hex::encode(secret).into_bytes(),
        hex::encode_upper(secret).into_bytes(),
        base64::engine::general_purpose::STANDARD
            .encode(secret)
            .into_bytes(),
    ]
}

/// The 32 secret bytes of the key file `keys/<pk>` (the version 1 lines
/// come first: header, then the hex secret).
fn key_secret(keys: &Path, pk: &DidNostr) -> Vec<u8> {
    let text = std::fs::read_to_string(keys.join(pk.to_hex())).expect("key file");
    hex::decode(text.lines().nth(1).expect("secret line")).expect("secret hex")
}

/// Every regular file under `root`, recursively, except under `skip`.
fn files_under(root: &Path, skip: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.starts_with(skip) {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            files_under(&path, skip, out);
        } else if kind.is_file() {
            out.push(path);
        }
    }
}

fn holds(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Review S32 (E3b.4, E1.12 extended to the signer's files): with two
/// application keys, after a backup, a restore and `verify-restore`, no
/// file outside the signer's `keys` volumes holds any encoding of the node
/// key or an application key, the captured log holds none, and inside a
/// `keys` volume each secret is only in its own key file.
///
/// Also review S32: `verify-restore` fails when one application key's
/// challenge answer is corrupted (through a relay in front of the restored
/// signer); the node key's answer is left intact.
#[test]
fn s32_secret_search_and_corrupted_challenge() {
    let (volume, pod, _relay, node, identity) = relayed();
    active(&node, &tenant_a());
    let owner = tenant_a().public();
    let one = node
        .handle()
        .create_and_enable_app_key("inst-one", owner, 1, ORIGIN)
        .expect("key one");
    let two = node
        .handle()
        .create_and_enable_app_key("inst-two", owner, 1, ORIGIN)
        .expect("key two");
    let gate = GateSim::start(
        node.gate.clone(),
        GateMode::Drains {
            hold: Duration::ZERO,
        },
    );
    gate.wait_connected();
    let made = run_backup(&node);
    assert_eq!(made.status, 200, "backup: {}", made.text());
    drop(gate);
    let backup_dir = volume.backups.join(&listing(&volume.backups)[0]);
    let node_did = node.did;
    let secrets: Vec<(String, Vec<u8>)> = [(node_did, "node"), (one, "one"), (two, "two")]
        .iter()
        .map(|(pk, name)| ((*name).to_owned(), key_secret(&volume.keys, pk)))
        .collect();
    node.stop();
    drop(pod);

    let mut target = Volume::new_empty();
    let id_file = target.dir.path().join("identity");
    write_0600(&id_file, &identity);
    restore_with_pods(
        &backup_dir,
        &target.state,
        &target.keys,
        Some(&target.pods),
        &id_file,
        &id_file,
        &node_did,
        UnixTime::from_secs(T0 + 2000),
    )
    .expect("restore");
    target.start_signer();
    let relay = Relay::start(
        target.dir.path().join("restored-relay.sock"),
        target.signer_admin.clone(),
    );
    verify_restore_with_pods(
        &target.state,
        &relay.path,
        &node_did,
        &backup_dir,
        Some(&target.pods),
    )
    .expect("verify-restore through the relay, untouched");

    // The node's challenge is the first; corrupt the second (an
    // application key's) by changing one hex digit of its signature.
    relay.rewrite_nth("POST /v1/challenge", 2, |event| {
        let sig = event["sig"].as_str().expect("sig").to_owned();
        let mut bytes = sig.into_bytes();
        bytes[0] = if bytes[0] == b'0' { b'1' } else { b'0' };
        event["sig"] = Value::from(String::from_utf8(bytes).expect("hex"));
    });
    let failed = verify_restore_with_pods(
        &target.state,
        &relay.path,
        &node_did,
        &backup_dir,
        Some(&target.pods),
    );
    assert!(
        failed.is_err(),
        "a corrupted application key challenge fails verify-restore"
    );

    let mut outside = Vec::new();
    files_under(volume.dir.path(), &volume.keys, &mut outside);
    files_under(target.dir.path(), &target.keys, &mut outside);
    let logs = captured();
    for (name, secret) in &secrets {
        for needle in encodings(secret) {
            for file in &outside {
                let bytes = std::fs::read(file).unwrap_or_default();
                assert!(
                    !holds(&bytes, &needle),
                    "secret {name} found in {}",
                    file.display()
                );
            }
            assert!(!holds(&logs, &needle), "secret {name} found in the log");
        }
    }
    for keys in [&volume.keys, &target.keys] {
        let mut inside = Vec::new();
        files_under(keys, Path::new("/nonexistent"), &mut inside);
        for (pk, (name, secret)) in [node_did, one, two].iter().zip(&secrets) {
            let own = keys.join(pk.to_hex());
            let hex_secret = hex::encode(secret).into_bytes();
            for file in &inside {
                let bytes = std::fs::read(file).unwrap_or_default();
                if *file != own {
                    assert!(
                        !holds(&bytes, &hex_secret) && !holds(&bytes, secret),
                        "secret {name} also found in {}",
                        file.display()
                    );
                }
            }
        }
    }
}

/// Review S08: `verify-restore` reports every installation, including one
/// whose key was destroyed before the backup, with state `destroyed`, beside
/// the undestroyed one, which carries the reason `restore`.
#[test]
fn s08_verify_restore_lists_a_destroyed_key_installation() {
    let (volume, pod, _relay, node, identity) = relayed();
    active(&node, &tenant_a());
    active(&node, &crate::common::tenant_b());
    let kept = node
        .handle()
        .create_and_enable_app_key("inst-kept", tenant_a().public(), 1, ORIGIN)
        .expect("kept key");
    let gone = node
        .handle()
        .create_and_enable_app_key("inst-gone", crate::common::tenant_b().public(), 1, ORIGIN)
        .expect("destroyed key");
    suspend(&node, &crate::common::tenant_b());
    let removed = crate::e3a::remove(&node, &crate::common::tenant_b(), crate::e3a::Basis::Waive);
    assert_eq!(removed.status, 200, "remove: {}", removed.text());
    eventually(Duration::from_secs(10), "the key is destroyed", || {
        node.store()
            .app_key(gone)
            .expect("read")
            .is_some_and(|k| k.is_destroyed())
    });
    let gate = GateSim::start(
        node.gate.clone(),
        GateMode::Drains {
            hold: Duration::ZERO,
        },
    );
    gate.wait_connected();
    let made = run_backup(&node);
    assert_eq!(made.status, 200, "backup: {}", made.text());
    drop(gate);
    let backup_dir = volume.backups.join(&listing(&volume.backups)[0]);
    let node_did = node.did;
    node.stop();
    drop(pod);

    let mut target = Volume::new_empty();
    let id_file = target.dir.path().join("identity");
    write_0600(&id_file, &identity);
    restore_with_pods(
        &backup_dir,
        &target.state,
        &target.keys,
        Some(&target.pods),
        &id_file,
        &id_file,
        &node_did,
        UnixTime::from_secs(T0 + 2000),
    )
    .expect("restore");
    target.start_signer();
    let report = verify_restore_with_pods(
        &target.state,
        &target.signer_admin,
        &node_did,
        &backup_dir,
        Some(&target.pods),
    )
    .expect("verify-restore");
    let ids: Vec<&str> = report
        .installations
        .iter()
        .map(|i| i.installation_id.as_str())
        .collect();
    assert_eq!(ids, ["inst-gone", "inst-kept"], "every installation listed");
    let gone_line = report.installations[0].to_string();
    assert!(report.installations[0].destroyed, "destroyed: {gone_line}");
    assert!(gone_line.contains("state destroyed"), "line: {gone_line}");
    assert_eq!(report.installations[1].pk, kept);
    assert!(!report.installations[1].destroyed);
    assert_eq!(report.installations[1].reasons, vec!["restore".to_owned()]);

    // Review S22: each `key.disabled` record the restore writes names the
    // restore's own identifier, the manifest event its record names.
    let manifest = stratum_node_core::SignedEvent::from_json(
        &std::fs::read(backup_dir.join("manifest.json")).expect("manifest"),
    )
    .expect("signed manifest");
    let restore_id = manifest.id().to_hex();
    let store =
        stratum_store::Store::open(target.state.join("stratum.db")).expect("restored store");
    let records: Vec<AuditDetail> = store
        .audit_entries(0, 10_000)
        .expect("audit")
        .iter()
        .map(stratum_store::AuditEntry::record)
        .filter(|record| {
            record.action() == "key.disabled"
                && record.detail().get("reason").map(String::as_str) == Some("restore")
        })
        .map(|record| record.detail().clone())
        .collect();
    assert_eq!(records.len(), 1, "one restored key: {records:?}");
    assert_eq!(records[0].get("target"), Some(&kept.to_string()));
    assert_eq!(
        records[0].get("operation_id"),
        Some(&restore_id),
        "the restore's identifier: {records:?}"
    );
}

/// Review S43: a plaintext store snapshot an interrupted backup left in the
/// state directory (`.backup-snapshot-*`) is removed at the next start,
/// and the start succeeds.
#[test]
fn s43_a_leftover_plaintext_snapshot_is_removed_at_start() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    std::fs::create_dir_all(&volume.state).expect("state dir");
    let leftover = volume.state.join(".backup-snapshot-deadbeef");
    std::fs::write(&leftover, b"SQLite format 3\0").expect("plant");
    let node = Start::new(&volume, &pod).run();
    assert!(!leftover.exists(), "the leftover snapshot was removed");
    assert_eq!(node.admin(Req::get("/readyz")).status, 200, "starts");
    node.stop();
}

/// The removal of `owner` with operation ID `id`, waiving the archive.
fn remove_with(node: &Node, owner: &DidNostr, id: &str) {
    let resp = node.admin_post(
        &admin(),
        &member_path(owner, Some("remove")),
        &remove_body(node, id, Basis::Waive),
    );
    assert_eq!(resp.status, 200, "remove: {}", resp.text());
}

/// The `key.destroyed` records from audit sequence `from` on.
fn destroyed_records(node: &Node, from: u64) -> Vec<AuditDetail> {
    audit_since(node, from)
        .into_iter()
        .filter(|(action, _, _)| action == "key.destroyed")
        .map(|(_, _, detail)| detail)
        .collect()
}

/// A suspended member's key, created and enabled through the controller,
/// on a node whose signer calls go through a relay; the key's store
/// revision is returned with it.
fn suspended_key(installation: &str) -> (Volume, PodStandIn, Relay, Node, DidNostr, u64) {
    let (volume, pod, relay, node, _identity) = relayed();
    active(&node, &tenant_a());
    let key = node
        .handle()
        .create_and_enable_app_key(installation, tenant_a().public(), 1, ORIGIN)
        .expect("create and enable");
    suspend(&node, &tenant_a());
    let stored = node.store().app_key(key).expect("read").expect("row");
    assert_eq!(
        signer_state(&volume, &key),
        Some((KeyState::Disabled, stored.key_rev())),
        "the suspension's disable reached the signer"
    );
    (volume, pod, relay, node, key, stored.key_rev())
}

/// Signer S09 follow-up: the signer answers a destroy below the revision it
/// destroyed a key at with 409 `stale_revision` in state `destroyed`. For a
/// key the store holds as pending destruction, the removal's sync takes
/// that as final: the row is destroyed at once, under the removal's
/// operation, and the destroy is not asked again. The key sync worker
/// cannot list keys, so only the removal's own sync can settle it.
#[test]
fn s09_a_stale_answer_in_state_destroyed_confirms_the_destruction() {
    let (volume, _pod, relay, node, key, rev) = suspended_key("inst-s09-stale");
    let destroyed = AdminClient::new(&volume.signer_admin)
        .destroy(&key, rev + 5)
        .expect("destroyed at the signer, ahead of the store");
    assert_eq!(destroyed.state, KeyState::Destroyed);
    relay.drop_next("GET /v1/keys", usize::MAX);
    let destroys = relay.count("/destroy");
    let from = node.audit_len();

    remove_with(&node, &tenant_a().public(), "op-s09-stale");

    assert_eq!(
        relay.count("/destroy") - destroys,
        1,
        "one destroy, not retried"
    );
    let stored = node.store().app_key(key).expect("read").expect("row");
    assert!(stored.is_destroyed(), "the destruction is confirmed");
    let records = destroyed_records(&node, from);
    assert_eq!(records.len(), 1, "one destruction record: {records:?}");
    assert_eq!(
        records[0].get("operation_id").map(String::as_str),
        Some("op-s09-stale"),
        "the record names the removal"
    );
    node.stop();
}

/// Signer S09 follow-up: a signer that no longer knows a key answers 404
/// `unknown_key`. For a key the store holds as pending destruction that is
/// final too. The current signer answers a destroy after a restart by
/// acknowledging it, never with 404, so the relay answers in its place.
#[test]
fn s09_an_unknown_key_answer_confirms_the_destruction() {
    let (volume, _pod, relay, node, key, rev) = suspended_key("inst-s09-unknown");
    AdminClient::new(&volume.signer_admin)
        .destroy(&key, rev + 5)
        .expect("destroyed at the signer");
    relay.drop_next("GET /v1/keys", usize::MAX);
    relay.answer_next(
        "/destroy",
        usize::MAX,
        404,
        &json!({"error": {"code": "unknown_key", "message": "no such key"}}),
    );
    let destroys = relay.count("/destroy");
    let from = node.audit_len();

    remove_with(&node, &tenant_a().public(), "op-s09-unknown");

    assert_eq!(
        relay.count("/destroy") - destroys,
        1,
        "one destroy, not retried"
    );
    let stored = node.store().app_key(key).expect("read").expect("row");
    assert!(stored.is_destroyed(), "the destruction is confirmed");
    let records = destroyed_records(&node, from);
    assert_eq!(records.len(), 1, "one destruction record: {records:?}");
    assert_eq!(
        records[0].get("operation_id").map(String::as_str),
        Some("op-s09-unknown"),
        "the record names the removal"
    );
    node.stop();
}

/// Only those two answers are final. A 404 with another code (no route, as
/// a proxy in between could answer) leaves the key pending destruction;
/// the key sync worker settles it once it can list keys, and that record
/// names no operation, since the store does not keep the removal's (S22).
#[test]
fn s09_any_other_refusal_of_a_destroy_is_not_final() {
    let (volume, _pod, relay, node, key, rev) = suspended_key("inst-s09-other");
    AdminClient::new(&volume.signer_admin)
        .destroy(&key, rev + 5)
        .expect("destroyed at the signer");
    relay.drop_next("GET /v1/keys", usize::MAX);
    relay.answer_next(
        "/destroy",
        usize::MAX,
        404,
        &json!({"error": {"code": "not_found", "message": "no such route"}}),
    );
    let from = node.audit_len();

    remove_with(&node, &tenant_a().public(), "op-s09-other");

    let stored = node.store().app_key(key).expect("read").expect("row");
    assert!(
        stored.is_destroy_pending() && !stored.is_destroyed(),
        "still pending destruction"
    );
    assert!(
        destroyed_records(&node, from).is_empty(),
        "nothing recorded"
    );

    relay.clear();
    eventually(
        Duration::from_secs(10),
        "the worker settles the key",
        || {
            node.store()
                .app_key(key)
                .expect("read")
                .expect("row")
                .is_destroyed()
        },
    );
    let records = destroyed_records(&node, from);
    assert_eq!(records.len(), 1, "one destruction record: {records:?}");
    assert_eq!(
        records[0].get("operation_id"),
        None,
        "the reconcile after the fact names no operation"
    );
    node.stop();
}

/// A disable refused as stale in state `destroyed` is not retried at the
/// signer's revision plus one, which could only meet 404: no revision
/// brings a destroyed key back. The key is alive in the store, so the
/// refusal stays an error for the key sync worker; nothing is recorded.
#[test]
fn s09_a_disable_meeting_a_destroyed_key_is_not_retried() {
    let (volume, _pod, relay, node, _identity) = relayed();
    active(&node, &tenant_a());
    let key = node
        .handle()
        .create_and_enable_app_key("inst-s09-disable", tenant_a().public(), 1, ORIGIN)
        .expect("create and enable");
    let rev = node
        .store()
        .app_key(key)
        .expect("read")
        .expect("row")
        .key_rev();
    AdminClient::new(&volume.signer_admin)
        .destroy(&key, rev + 5)
        .expect("destroyed at the signer");
    relay.drop_next("GET /v1/keys", usize::MAX);
    let disables = relay.count("/disable");

    suspend(&node, &tenant_a());

    assert_eq!(
        relay.count("/disable") - disables,
        1,
        "one disable, not retried"
    );
    let stored = node.store().app_key(key).expect("read").expect("row");
    assert!(!stored.is_destroyed(), "a live row is not marked destroyed");
    assert!(
        stored.confirmed().is_none_or(|c| c.rev < stored.key_rev()),
        "nothing confirmed: {:?}",
        stored.confirmed()
    );
    node.stop();
}

/// How long the relay holds a signer call in the stalled-signer test:
/// under the controller's 10 s signer timeout, well over [`PROMPT`].
const STALL: Duration = Duration::from_secs(6);

/// The longest a request that must not wait on the signer may take.
const PROMPT: Duration = Duration::from_secs(2);

/// What must stay prompt while one member's signer call is stalled:
/// `/readyz`, a read of another member, and a suspension or resumption of
/// another member (which needs `Core` and the directory lock).
///
/// `ready_status` is what `/readyz` answers with: 200, or 503 while a key
/// waits to be destroyed and the writer lock is held, which readiness
/// reports as `degraded` whoever holds the lock.
fn others_answer_promptly(node: &Node, action: &str, ready_status: u16, why: &str) {
    let other = tenant_b().public();
    let began = Instant::now();
    let ready = node.admin(Req::get("/readyz"));
    let took = began.elapsed();
    assert_eq!(
        ready.status,
        ready_status,
        "{why}: readyz: {}",
        ready.text()
    );
    assert!(took < PROMPT, "{why}: /readyz waited {took:?}");
    let began = Instant::now();
    let shown = node.admin_get(&admin(), &member_path(&other, None));
    let took = began.elapsed();
    assert_eq!(shown.status, 200, "{why}: member show: {}", shown.text());
    assert!(
        took < PROMPT,
        "{why}: another member's view waited {took:?}"
    );
    let began = Instant::now();
    let acted = node.admin_post(
        &admin(),
        &member_path(&other, Some(action)),
        &crate::e3a::action_body(node, &format!("op-other-{action}")),
    );
    let took = began.elapsed();
    assert_eq!(acted.status, 200, "{why}: {action}: {}", acted.text());
    assert!(
        took < PROMPT,
        "{why}: another member's {action} waited {took:?}"
    );
}

/// Older finding (signer calls under `Core`): `suspend` and `resume` used
/// to call the signer while holding `Core`, and `resume` the directory
/// lock too, for up to 10 s per key. With the signer slow to answer one
/// member's key change, `/readyz` and every other member's request waited
/// behind it. Now each commits, publishes and releases before it asks the
/// signer. The contract's guarantees hold: the directory lists the key
/// again only once the signer has confirmed it enabled, and the
/// suspension's key part waits for the signer's confirmation.
#[test]
fn a_stalled_signer_during_suspend_and_resume_blocks_neither_readyz_nor_another_member() {
    let (volume, _pod, relay, node, _identity) = relayed();
    active(&node, &tenant_a());
    active(&node, &tenant_b());
    let owner = tenant_a().public();
    let key = node
        .handle()
        .create_and_enable_app_key("inst-stall", owner, 1, ORIGIN)
        .expect("create and enable");
    assert!(directory_lists(&node, &key).1, "listed while enabled");

    // Suspend A with the signer's disable held back.
    relay.stall_next("/disable", 1, STALL);
    let disables = relay.count("/disable");
    std::thread::scope(|scope| {
        let suspended = scope.spawn(|| {
            node.admin_post(
                &admin(),
                &member_path(&owner, Some("suspend")),
                &crate::e3a::action_body(&node, "op-stall-suspend"),
            )
        });
        eventually(
            Duration::from_secs(5),
            "the disable to reach the signer",
            || relay.count("/disable") > disables,
        );
        // The suspension is committed and published; only the signer's
        // confirmation is outstanding. The directory read needs `Core`.
        let began = Instant::now();
        let listed = directory_lists(&node, &key).1;
        let took = began.elapsed();
        assert!(took < PROMPT, "the directory waited {took:?}");
        assert!(!listed, "dropped from the directory");
        let stored = node.store().app_key(key).expect("read").expect("row");
        assert!(!stored.is_enabled(), "the store already wants it disabled");
        assert!(
            stored.confirmed().is_none_or(|c| c.rev < stored.key_rev()),
            "the signer has not confirmed the disable yet"
        );
        // `/readyz` may itself settle the key from here on: it starts a
        // key reconcile, which no longer waits behind the suspension.
        others_answer_promptly(&node, "suspend", 200, "during a stalled suspend");
        assert!(
            !suspended.is_finished(),
            "all of that was answered while the signer call was still held"
        );
        let resp = suspended.join().expect("suspend thread");
        assert_eq!(resp.status, 200, "suspend: {}", resp.text());
    });
    // Whoever settled it (this request, or the reconcile `/readyz` began),
    // the signer holds the key disabled at or above the store's revision
    // and the store holds that confirmation, which the keys part waits for.
    let stored = node.store().app_key(key).expect("read").expect("row");
    let at_signer = signer_state(&volume, &key).expect("the key");
    assert_eq!(at_signer.0, KeyState::Disabled, "disabled at the signer");
    assert!(at_signer.1 >= stored.key_rev(), "at the store's revision");
    assert!(
        stored
            .confirmed()
            .is_some_and(|c| c.state == ConfirmedKeyState::Disabled && c.rev >= stored.key_rev()),
        "the disable's confirmation is recorded"
    );

    // Resume A with the signer's enable held back.
    relay.stall_next("/enable", 1, STALL);
    let enables = relay.count("/enable");
    std::thread::scope(|scope| {
        let resumed = scope.spawn(|| {
            node.admin_post(
                &admin(),
                &member_path(&owner, Some("resume")),
                &crate::e3a::action_body(&node, "op-stall-resume"),
            )
        });
        eventually(
            Duration::from_secs(5),
            "the enable to reach the signer",
            || relay.count("/enable") > enables,
        );
        // Resumed in the store and published, the key not yet confirmed:
        // the directory does not list it.
        let began = Instant::now();
        let (rev_before, listed) = directory_lists(&node, &key);
        let took = began.elapsed();
        assert!(took < PROMPT, "the directory waited {took:?}");
        assert!(!listed, "not listed before the signer confirms the enable");
        assert_eq!(
            node.store()
                .member(owner)
                .expect("read")
                .expect("member")
                .state()
                .to_string(),
            "active",
            "the resumption is committed"
        );
        others_answer_promptly(&node, "resume", 200, "during a stalled resume");
        assert!(
            !resumed.is_finished(),
            "all of that was answered while the signer call was still held"
        );
        let resp = resumed.join().expect("resume thread");
        assert_eq!(resp.status, 200, "resume: {}", resp.text());
        let (rev_after, listed) = directory_lists(&node, &key);
        assert!(listed, "listed once the signer has confirmed it enabled");
        assert!(
            rev_after > rev_before,
            "a new revision announces the confirmed key: {rev_before} then {rev_after}"
        );
    });
    let at_signer = signer_state(&volume, &key).expect("the key");
    assert_eq!(at_signer.0, KeyState::Enabled, "enabled at the signer");
    assert!(
        directory_lists(&node, &key).1,
        "and still listed: a second settler's later answer did not unlist it"
    );
    node.stop();
}

/// The remaining signer call under `Core` on the administrator's side:
/// `remove` used to take `Core` again for the key destroy, holding it for
/// as long as the signer took. Now it commits, publishes and releases,
/// and destroys the member's keys holding the writer lock alone (keys are
/// destroyed only under it), taking `Core` only to record each answer.
/// With the signer slow to answer the destroy, `/readyz` and another
/// member's requests are answered at once; the removal is already
/// committed; and the key is destroyed in the store only once the signer
/// has answered.
#[test]
fn a_stalled_signer_during_remove_blocks_neither_readyz_nor_another_member() {
    let (volume, _pod, relay, node, _identity) = relayed();
    active(&node, &tenant_a());
    active(&node, &tenant_b());
    let owner = tenant_a().public();
    let key = node
        .handle()
        .create_and_enable_app_key("inst-stall-remove", owner, 1, ORIGIN)
        .expect("create and enable");
    suspend(&node, &tenant_a());
    eventually(
        Duration::from_secs(10),
        "the key disabled at the signer",
        || signer_state(&volume, &key).is_some_and(|(state, _)| state == KeyState::Disabled),
    );

    relay.stall_next("/destroy", 1, STALL);
    let destroys = relay.count("/destroy");
    std::thread::scope(|scope| {
        let removed = scope.spawn(|| {
            node.admin_post(
                &admin(),
                &member_path(&owner, Some("remove")),
                &remove_body(&node, "op-stall-remove", Basis::Waive),
            )
        });
        eventually(
            Duration::from_secs(5),
            "the destroy to reach the signer",
            || relay.count("/destroy") > destroys,
        );
        // The removal is committed; only the signer's destroy is
        // outstanding, and the store does not call the key destroyed
        // before the signer has answered.
        assert_eq!(
            node.store()
                .member(owner)
                .expect("read")
                .expect("member")
                .state()
                .to_string(),
            "removed",
            "the removal is committed"
        );
        let stored = node.store().app_key(key).expect("read").expect("row");
        assert!(stored.is_destroy_pending(), "the destroy is wanted");
        assert!(!stored.is_destroyed(), "and not yet recorded as done");
        // Readiness says `degraded` for as long as the key waits to be
        // destroyed and the writer lock is held, as it does beside a
        // backup; what matters is that it says so at once.
        others_answer_promptly(&node, "suspend", 503, "during a stalled remove");
        assert!(
            !removed.is_finished(),
            "all of that was answered while the signer call was still held"
        );
        let resp = removed.join().expect("remove thread");
        assert_eq!(resp.status, 200, "remove: {}", resp.text());
    });
    eventually(
        Duration::from_secs(10),
        "the key destroyed in the store",
        || {
            node.store()
                .app_key(key)
                .expect("read")
                .is_some_and(|k| k.is_destroyed())
        },
    );
    assert!(
        signer_state(&volume, &key).is_none_or(|(state, _)| state == KeyState::Destroyed),
        "destroyed at the signer"
    );
    node.stop();
}
