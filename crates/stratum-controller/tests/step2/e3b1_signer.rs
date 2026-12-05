//! Step 3b-1 controller tests: signer isolation, boot-change window
//! reopening, legacy keystore refusal, orphan key reconcile, backup/restore
//! with application keys, directory `app_keys`, lifecycle key sync, and
//! `/readyz` signer status (E3b.2, E3b.3, E3b.4, E3b.30, E3b.35a).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::json;
use stratum_controller::{restore_with_pods, verify_restore_with_pods, BootError};
use stratum_node_core::UnixTime;
use stratum_signer::client::{AdminClient, AppClient, ClientError};
use stratum_signer::wire::{CreateKeyRequest, KeyState, LeaseId};

use crate::backup::{node_with_recipient, run_backup};
use crate::common::{
    active, bind, fresh, listing, pq_identity, tenant_a, tenant_b, write_0600, GateMode, GateSim,
    PodStandIn, Req, Start, Volume, ORIGIN, T0,
};
use crate::e3a::{gate_a, gate_poll, remove, resume, suspend, Basis};

fn wall_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_secs()
}

/// E3b.3: `stratumd` refuses to start while `node-key` or `.node-key.tmp-*`
/// remains in `state_dir`, and starts cleanly once legacy material is gone.
#[test]
fn e3b_3_controller_refuses_legacy_key_material_in_state_dir() {
    for legacy_name in ["node-key", ".node-key.tmp-deadbeef"] {
        let volume = Volume::new();
        let pod = PodStandIn::start(volume.pods.clone());
        std::fs::create_dir_all(&volume.state).expect("state dir");
        std::fs::write(volume.state.join(legacy_name), b"legacy").expect("write legacy");

        let refused = Start::new(&volume, &pod).try_run();
        assert!(
            matches!(refused, Err(BootError::LegacyKeyMaterial(ref names)) if names.iter().any(|n| n == legacy_name)),
            "{legacy_name}: refused with LegacyKeyMaterial: {:?}",
            refused.err()
        );

        std::fs::remove_file(volume.state.join(legacy_name)).expect("remove legacy");
        let node = Start::new(&volume, &pod).run();
        assert_eq!(node.admin(Req::get("/readyz")).status, 200, "boots cleanly");
        node.stop();
    }
}

/// E3b.35a: `/readyz` reports `signer: { reachable, boot }` and becomes 503
/// `degraded` when the signer stops, recovering when it restarts with a new
/// boot identifier.
#[test]
fn e3b_35a_readyz_reports_signer_status_and_degrades_when_stopped() {
    let (mut volume, _pod, node) = fresh();
    let ready = node.admin(Req::get("/readyz"));
    assert_eq!(ready.status, 200, "ready: {}", ready.text());
    let body = ready.json();
    assert_eq!(body["status"], "ready");
    assert_eq!(body["signer"]["reachable"], true);
    let boot1 = body["signer"]["boot"]
        .as_str()
        .expect("initial boot id")
        .to_owned();
    assert_eq!(boot1.len(), 32, "16-byte hex boot id");

    volume.stop_signer();
    let degraded = node.admin(Req::get("/readyz"));
    assert_eq!(degraded.status, 503, "degraded when signer stopped");
    let dbody = degraded.json();
    assert_eq!(dbody["status"], "degraded");
    assert_eq!(dbody["signer"]["reachable"], false);
    assert!(dbody["signer"]["boot"].is_null());

    volume.start_signer();
    // The key sync worker may hold the writer lock while it reconciles with
    // the new signer boot; readiness then answers `degraded` once more
    // instead of waiting for the lock, so recovery is awaited, not assumed
    // on the first read.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let recovered = loop {
        let answer = node.admin(Req::get("/readyz"));
        if answer.status == 200 || std::time::Instant::now() >= deadline {
            break answer;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert_eq!(recovered.status, 200, "recovered: {}", recovered.text());
    let rbody = recovered.json();
    assert_eq!(rbody["status"], "ready");
    assert_eq!(rbody["signer"]["reachable"], true);
    let boot2 = rbody["signer"]["boot"]
        .as_str()
        .expect("restarted boot id")
        .to_owned();
    assert_ne!(boot1, boot2, "signer restart changes boot id");
    node.stop();
}

/// E3b.2: restarting the signer closes in-memory signing windows and changes
/// its boot identifier; direct signing fails until the controller sees the
/// new boot identifier and reopens the live window, after which signing
/// succeeds again.
#[test]
fn e3b_2_signer_restart_boot_change_reopens_live_window() {
    let (mut volume, _pod, node) = fresh();
    active(&node, &tenant_a());
    let owner = tenant_a().public();
    let app_pk = node
        .handle()
        .create_and_enable_app_key("inst-window", owner, 1, ORIGIN)
        .expect("create and enable app key");

    // Signer uses wall-clock time for window expiry; set window well into
    // the future relative to both wall clock and test clock.
    let until = wall_secs().max(T0) + 600;
    let lease: LeaseId = "0123456789abcdef0123456789abcdef".parse().expect("lease");
    node.handle()
        .open_app_window(&app_pk, lease, until)
        .expect("open window");

    let app_client = AppClient::new(&volume.signer_app);
    let url = format!("{ORIGIN}/pods/{}/notes/", owner.to_hex());
    let ok = app_client.sign(&app_pk, lease, "GET", &url, None);
    assert!(ok.is_ok(), "signing works while window is open: {ok:?}");

    // Restart signer: in-memory windows are gone and boot id changes.
    volume.stop_signer();
    volume.start_signer();

    let closed = app_client.sign(&app_pk, lease, "GET", &url, None);
    assert!(
        matches!(closed, Err(ClientError::Refused { ref code, .. }) if code == stratum_signer::wire::codes::NO_WINDOW),
        "signing refused after signer restart: {closed:?}"
    );

    // Controller notices the new boot identifier on `/readyz` and reopens
    // every remembered live window.
    // Awaited: the key sync worker may hold the writer lock on the first
    // read, and readiness then answers `degraded` without waiting for it.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let ready = loop {
        let answer = node.admin(Req::get("/readyz"));
        if answer.status == 200 || std::time::Instant::now() >= deadline {
            break answer;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert_eq!(ready.status, 200, "readyz reconciles after restart");

    let reopened = app_client.sign(&app_pk, lease, "GET", &url, None);
    assert!(
        reopened.is_ok(),
        "signing succeeds again once controller reopens window: {reopened:?}"
    );
    node.stop();
}

/// E3b.4:
/// 1. An unrecorded orphan key left on the signer is destroyed by startup key
///    reconcile, after which backup succeeds.
/// 2. If the signer and store disagree on application keys at backup time,
///    `POST /api/v1/backup` aborts with 409 `keys_inconsistent` and writes
///    nothing.
/// 3. If the signer has no export recipients configured, `POST /api/v1/backup`
///    returns 409 `backup_refused` and writes nothing.
#[test]
fn e3b_4_orphan_reconcile_consistency_check_and_missing_signer_recipients() {
    // Part 1 & 2: orphan cleaned on boot; post-boot mismatch aborts backup.
    let (volume, pod, node, _identity) = node_with_recipient(Duration::from_secs(10));
    active(&node, &tenant_a());
    let owner = tenant_a().public();
    node.stop();

    // Create an orphan key directly on the signer while the controller is stopped.
    let admin_client = AdminClient::new(&volume.signer_admin);
    let orphan = admin_client
        .create_key(&CreateKeyRequest {
            installation: "orphan-inst".to_owned(),
            owner,
            generation: 1,
            origin: ORIGIN.to_owned(),
        })
        .expect("create orphan on signer");
    assert_eq!(
        admin_client.list_keys().expect("list").keys.len(),
        1,
        "orphan exists before controller boot"
    );

    // Controller starts and startup key reconcile destroys the orphan.
    let node = Start::new(&volume, &pod).run();
    assert!(
        admin_client.list_keys().expect("list").keys.is_empty(),
        "startup reconcile destroyed orphan key {}",
        orphan.pk
    );

    let gate = GateSim::start(
        node.gate.clone(),
        GateMode::Drains {
            hold: Duration::ZERO,
        },
    );
    gate.wait_connected();
    let ok = run_backup(&node);
    assert_eq!(
        ok.status,
        200,
        "backup succeeds after orphan cleanup: {}",
        ok.text()
    );
    assert_eq!(listing(&volume.backups).len(), 1, "one backup created");

    // Now inject an unexpected key directly at the signer while running.
    let _rogue = admin_client
        .create_key(&CreateKeyRequest {
            installation: "rogue-inst".to_owned(),
            owner,
            generation: 1,
            origin: ORIGIN.to_owned(),
        })
        .expect("create rogue key");
    let conflict = run_backup(&node);
    assert_eq!(
        conflict.status,
        409,
        "mismatch aborted: {}",
        conflict.text()
    );
    assert_eq!(conflict.code(), "keys_inconsistent", "typed error code");
    assert_eq!(
        listing(&volume.backups).len(),
        1,
        "no second backup created on mismatch"
    );
    drop(gate);
    node.stop();

    // Part 3: backup refused when signer has no recipients even though
    // `backup.age_recipients` is configured on the controller.
    let volume2 = Volume::new();
    let pod2 = PodStandIn::start(volume2.pods.clone());
    let node2 = Start::new(&volume2, &pod2).run();
    let (_id2, recipient2) = pq_identity();
    bind(
        &node2,
        &volume2,
        &[json!({"path": "backup.age_recipients", "value": [recipient2]})],
    );
    let gate2 = GateSim::start(
        node2.gate.clone(),
        GateMode::Drains {
            hold: Duration::ZERO,
        },
    );
    gate2.wait_connected();
    let refused = run_backup(&node2);
    assert_eq!(refused.status, 409, "refused without signer recipients");
    assert_eq!(refused.code(), "backup_refused");
    assert!(listing(&volume2.backups).is_empty(), "nothing written");
    drop(gate2);
    node2.stop();
}

/// E3b.4 & E3b.30: two application keys across suspend/resume, full backup,
/// restore, `verify-restore` challenging node + both application keys and
/// reporting installations, restored keys disabled with reason `restore` and
/// absent from `app_keys`, and member removal destroying the signer key.
#[test]
fn e3b_4_backup_restore_verify_and_lifecycle_with_two_app_keys() {
    let (volume, pod, node, identity) = node_with_recipient(Duration::from_secs(10));
    active(&node, &tenant_a());
    active(&node, &tenant_b());
    let a = tenant_a().public();
    let b = tenant_b().public();

    let key_a = node
        .handle()
        .create_and_enable_app_key("inst-alpha", a, 1, ORIGIN)
        .expect("create app key A");
    let key_b = node
        .handle()
        .create_and_enable_app_key("inst-beta", b, 1, ORIGIN)
        .expect("create app key B");

    // Directory lists both enabled application keys.
    let dir = gate_poll(&node, &gate_a(), None, 0).json();
    let app_keys = dir["app_keys"].as_array().expect("app_keys array");
    assert_eq!(app_keys.len(), 2, "both app keys listed: {app_keys:?}");

    // Suspending A disables key_a at the signer and drops it from `app_keys`.
    suspend(&node, &tenant_a());
    let signer_keys = AdminClient::new(&volume.signer_admin)
        .list_keys()
        .expect("list keys");
    let entry_a = signer_keys
        .keys
        .iter()
        .find(|k| k.pk == key_a)
        .expect("key A on signer");
    assert_eq!(
        entry_a.state,
        KeyState::Disabled,
        "key A disabled on suspend"
    );
    let dir = gate_poll(&node, &gate_a(), None, 0).json();
    let app_keys = dir["app_keys"].as_array().expect("app_keys");
    assert_eq!(app_keys.len(), 1, "only B listed while A suspended");
    assert_eq!(app_keys[0]["pk"], key_b.to_hex());

    // Resuming A re-enables key_a at the signer and returns it to `app_keys`.
    resume(&node, &tenant_a());
    let signer_keys = AdminClient::new(&volume.signer_admin)
        .list_keys()
        .expect("list keys");
    let entry_a = signer_keys
        .keys
        .iter()
        .find(|k| k.pk == key_a)
        .expect("key A on signer");
    assert_eq!(entry_a.state, KeyState::Enabled, "key A enabled on resume");
    let dir = gate_poll(&node, &gate_a(), None, 0).json();
    assert_eq!(
        dir["app_keys"].as_array().expect("app_keys").len(),
        2,
        "both listed again after resume"
    );

    // Take backup with both application keys enabled.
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
    let backup_dir = volume.backups.join(&listing(&volume.backups)[0]);
    let node_did = node.did;

    // Removing B destroys key_b on the signer and in the store.
    suspend(&node, &tenant_b());
    let removed = remove(&node, &tenant_b(), Basis::Waive);
    assert_eq!(removed.status, 200, "remove B: {}", removed.text());
    let after_remove = AdminClient::new(&volume.signer_admin)
        .list_keys()
        .expect("list keys");
    assert!(
        after_remove.keys.iter().all(|k| k.pk != key_b),
        "key B destroyed on signer after member removal"
    );
    let stored_b = node
        .store()
        .app_key(key_b)
        .expect("query store")
        .expect("row retained as destroyed");
    assert!(stored_b.is_destroyed(), "key B marked destroyed in store");
    node.stop();
    drop(pod);

    // Restore the backup into a fresh empty volume.
    let mut target = Volume::new_empty();
    let id_file = target.dir.path().join("identity");
    write_0600(&id_file, &identity);
    let _report = restore_with_pods(
        &backup_dir,
        &target.state,
        &target.keys,
        Some(&target.pods),
        &id_file,
        &id_file,
        &node_did,
        UnixTime::from_secs(T0 + 2000),
    )
    .expect("restore with two app keys");

    // Start signer on the restored keys dir and run verify-restore.
    target.start_signer();
    let verified = verify_restore_with_pods(
        &target.state,
        &target.signer_admin,
        &node_did,
        &backup_dir,
        Some(&target.pods),
    )
    .expect("verify-restore challenges node + both app keys");
    assert_eq!(
        verified.installations.len(),
        2,
        "both installations reported"
    );
    for summary in &verified.installations {
        assert!(!summary.enabled, "restored key must be disabled: {summary}");
        assert_eq!(
            summary.reasons,
            vec!["restore".to_owned()],
            "restored key carries reason restore: {summary}"
        );
    }

    // CLI `stratumd verify-restore` prints both installations.
    let cli = std::process::Command::new(env!("CARGO_BIN_EXE_stratumd"))
        .args(["verify-restore", "--state-dir"])
        .arg(&target.state)
        .arg("--signer-admin-socket")
        .arg(&target.signer_admin)
        .arg("--expect-node-did")
        .arg(node_did.to_string())
        .arg("--backup")
        .arg(&backup_dir)
        .arg("--pod-data-dir")
        .arg(&target.pods)
        .output()
        .expect("run verify-restore");
    let stdout = String::from_utf8_lossy(&cli.stdout);
    assert!(
        cli.status.success(),
        "cli verify-restore: {stdout} {}",
        String::from_utf8_lossy(&cli.stderr)
    );
    assert!(stdout.contains("installations 2"), "stdout: {stdout}");
    assert!(
        stdout.contains("installation inst-alpha"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("installation inst-beta"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("state disabled reasons restore"),
        "stdout: {stdout}"
    );

    // Starting the restored node: directory `app_keys` is empty because every
    // restored key carries reason `restore`!
    let restored_pod = PodStandIn::start(target.pods.clone());
    let restored_node = Start::new(&target, &restored_pod).run();
    let restored_dir = gate_poll(&restored_node, &gate_a(), None, 0).json();
    assert!(
        restored_dir["app_keys"]
            .as_array()
            .expect("app_keys")
            .is_empty(),
        "restored app keys are NOT listed in directory: {restored_dir}"
    );
    restored_node.stop();
}
