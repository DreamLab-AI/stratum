//! Step 3a: suspension and resumption across backup and restore, and the
//! membership a restore prints (E3a.8, E3a.9).

use std::path::Path;
use std::time::Duration;

use serde_json::json;
use stratum_controller::{restore_with_pods, verify_restore_with_pods, MemberSummary, PurgeRun};
use stratum_node_core::{DidNostr, MemberState, UnixTime};

use crate::backup::{node_with_recipient, run_backup};
use crate::common::{
    active, listing, provisioned, tenant_a, tenant_b, write_0600, GateMode, GateSim, Node,
    PodStandIn, Start, Volume, T0,
};
use crate::e3a::{gate_a, gate_poll, listed, pod_dir, remove, resume, suspend, Basis};

/// Takes a backup through gate A; returns its directory.
fn backup(node: &Node, volume: &Volume) -> std::path::PathBuf {
    let gate = GateSim::start(
        node.gate.clone(),
        GateMode::Drains {
            hold: Duration::ZERO,
        },
    );
    gate.wait_connected();
    let before = listing(&volume.backups);
    let created = run_backup(node);
    assert_eq!(created.status, 200, "backup: {}", created.text());
    drop(gate);
    let name = listing(&volume.backups)
        .into_iter()
        .find(|name| !before.contains(name))
        .expect("a new backup");
    volume.backups.join(name)
}

/// Restores `backup` into a fresh volume; returns it with the members the
/// restore and `verify-restore` printed.
fn restore_into(
    backup: &Path,
    identity: &str,
    node: &DidNostr,
) -> (Volume, Vec<MemberSummary>, Vec<MemberSummary>) {
    let mut target = Volume::new_empty();
    let identity_file = target.dir.path().join("identity");
    write_0600(&identity_file, identity);
    let report = restore_with_pods(
        backup,
        &target.state,
        &target.keys,
        Some(&target.pods),
        &identity_file,
        &identity_file,
        node,
        UnixTime::from_secs(T0 + 1000),
    )
    .expect("restore");
    target.start_signer();
    let verified = verify_restore_with_pods(
        &target.state,
        &target.signer_admin,
        node,
        backup,
        Some(&target.pods),
    )
    .expect("verify-restore");
    (target, report.members, verified.members)
}

/// Runs `stratumd restore` and then `stratumd verify-restore` on `backup`
/// into a fresh volume; returns what each printed (review R51: the
/// commands' own output, not the library's returned struct).
fn restore_by_command(backup: &Path, identity: &str, node: &DidNostr) -> (String, String) {
    let mut target = Volume::new_empty();
    let identity_file = target.dir.path().join("identity");
    write_0600(&identity_file, identity);
    let run = |args: &[&std::ffi::OsStr]| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_stratumd"))
            .args(args)
            .output()
            .expect("run stratumd");
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let node = node.to_string();
    let restored = run(&[
        "restore".as_ref(),
        "--from".as_ref(),
        backup.as_os_str(),
        "--state-dir".as_ref(),
        target.state.as_os_str(),
        "--keys-dir".as_ref(),
        target.keys.as_os_str(),
        "--identity-file".as_ref(),
        identity_file.as_os_str(),
        "--signer-identity-file".as_ref(),
        identity_file.as_os_str(),
        "--expect-node-did".as_ref(),
        node.as_ref(),
        "--pod-data-dir".as_ref(),
        target.pods.as_os_str(),
    ]);
    target.start_signer();
    let verified = run(&[
        "verify-restore".as_ref(),
        "--state-dir".as_ref(),
        target.state.as_os_str(),
        "--signer-admin-socket".as_ref(),
        target.signer_admin.as_os_str(),
        "--expect-node-did".as_ref(),
        node.as_ref(),
        "--backup".as_ref(),
        backup.as_os_str(),
        "--pod-data-dir".as_ref(),
        target.pods.as_os_str(),
    ]);
    (restored, verified)
}

fn summary(did: DidNostr, state: MemberState) -> MemberSummary {
    MemberSummary {
        did,
        state,
        generation: 1,
    }
}

/// E3a.8: suspension and resumption survive a backup and restore, for the
/// three fixtures: suspended; suspended then resumed to `provisioned`;
/// suspended then resumed to `active`. Each restore prints the member with
/// its state and generation, and the restored node's first directory and
/// pod data show it as it was.
#[test]
fn e3a_8_suspension_and_resumption_survive_backup_and_restore() {
    for (name, remembered, resumed, expected) in [
        ("suspended", "active", false, MemberState::Suspended),
        (
            "resumed to provisioned",
            "provisioned",
            true,
            MemberState::Provisioned,
        ),
        ("resumed to active", "active", true, MemberState::Active),
    ] {
        let (volume, _pod, node, identity) = node_with_recipient(Duration::from_secs(10));
        if remembered == "active" {
            active(&node, &tenant_a());
        } else {
            provisioned(&node, &tenant_a());
        }
        let a = tenant_a().public();
        std::fs::write(pod_dir(&volume.pods, &a).join("x.txt"), b"a's data").expect("data");
        suspend(&node, &tenant_a());
        if resumed {
            resume(&node, &tenant_a());
        }
        let backup_dir = backup(&node, &volume);
        let node_did = node.did;
        node.stop();

        let (target, printed, verified) = restore_into(&backup_dir, &identity, &node_did);
        assert_eq!(
            printed,
            [summary(a, expected)],
            "{name}: restore prints the member"
        );
        assert_eq!(verified, printed, "{name}: verify-restore prints the same");
        let (restore_out, verify_out) = restore_by_command(&backup_dir, &identity, &node_did);
        for (command, out) in [("restore", &restore_out), ("verify-restore", &verify_out)] {
            for line in [
                "members 1".to_owned(),
                format!("member {}", summary(a, expected)),
                "re-apply any later suspension or removal before starting the gate".to_owned(),
            ] {
                assert!(
                    out.lines().any(|l| l.contains(&line)),
                    "{name}: stratumd {command} prints {line:?}: {out}"
                );
            }
        }
        assert_eq!(
            std::fs::read(pod_dir(&target.pods, &a).join("x.txt")).expect("pod data"),
            b"a's data",
            "{name}: pod data restored"
        );
        let pod = PodStandIn::start(target.pods.clone());
        let restored = Start::new(&target, &pod).run();
        let first = gate_poll(&restored, &gate_a(), None, 0).json();
        assert_eq!(
            listed(&first, &a),
            Some(json!({"pk": a.to_hex(), "state": expected.to_string(), "over_quota": false})),
            "{name}: the first directory"
        );
        if expected == MemberState::Suspended {
            let view = crate::e3a::show(&restored, &a);
            assert_eq!(
                view["enforcement"], "enforcing",
                "{name}: enforcing in the new epoch"
            );
            let back = resume(&restored, &tenant_a());
            assert_eq!(
                back["state"], remembered,
                "{name}: resumes to what it remembered"
            );
        }
    }
}

/// E3a.9: a restore reinstates exactly the membership the backup held:
/// from a backup taken before a suspension, a removal and a purge, the
/// member is back `active` in generation 1 with its pod data, and both the
/// restore and `stratumd verify-restore` print every member with state and
/// generation and the reminder to re-apply later changes.
#[test]
fn e3a_9_restore_reinstates_the_membership_the_backup_held() {
    let (volume, pod, node, identity) = node_with_recipient(Duration::from_secs(10));
    active(&node, &tenant_a());
    provisioned(&node, &tenant_b());
    let a = tenant_a().public();
    let b = tenant_b().public();
    std::fs::write(pod_dir(&volume.pods, &a).join("x.txt"), b"a's data").expect("data");
    let backup_dir = backup(&node, &volume);
    // After the backup: A suspended, removed and purged; B suspended.
    suspend(&node, &tenant_a());
    let removed = remove(&node, &tenant_a(), Basis::Waive);
    assert_eq!(removed.status, 200, "remove: {}", removed.text());
    suspend(&node, &tenant_b());
    let node_did = node.did;
    node.stop();
    let purge_at = UnixTime::from_secs(T0 + 30 * 86_400 + 1);
    PurgeRun::begin(&volume.state, &volume.pods, &a, purge_at)
        .expect("begin")
        .finish(purge_at)
        .expect("purge");
    assert!(!pod_dir(&volume.pods, &a).exists(), "purged");
    drop(pod);

    let (target, printed, verified) = restore_into(&backup_dir, &identity, &node_did);
    let mut expected = vec![
        summary(a, MemberState::Active),
        summary(b, MemberState::Provisioned),
    ];
    expected.sort_by_key(|m| m.did.to_hex());
    assert_eq!(
        printed, expected,
        "the membership the backup held, in key order"
    );
    assert_eq!(verified, expected, "verify-restore prints the same");
    assert_eq!(
        std::fs::read(pod_dir(&target.pods, &a).join("x.txt")).expect("pod data"),
        b"a's data",
        "the purged pod is back from the backup"
    );

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_stratumd"))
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
        .expect("stratumd verify-restore");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "verify-restore: {stdout} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    for line in [
        "members 2".to_owned(),
        format!("member {a} active generation 1"),
        format!("member {b} provisioned generation 1"),
        "re-apply any later suspension or removal before starting the gate".to_owned(),
    ] {
        assert!(stdout.contains(&line), "prints {line:?}: {stdout}");
    }
}
