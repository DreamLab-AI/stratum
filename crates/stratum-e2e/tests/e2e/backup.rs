//! Scenario 6: backup and restore of a node with pods (E2.22, E2.23,
//! E2.24).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::support::stack::{Dirs, Run};
use crate::support::{random_bytes, tree, write_file, Stack, Tenant};

/// Exit status of `gate_unavailable`.
const GATE_UNAVAILABLE: i32 = 26;

/// A post-quantum `age` identity and its recipient.
fn pq_identity() -> (String, String) {
    use age::secrecy::ExposeSecret as _;
    let identity = age::pq::Identity::generate();
    let secret = identity.to_string().expose_secret().to_owned();
    let recipient = identity.to_public().to_string();
    (secret, recipient)
}

/// What one request of the traffic loop got.
#[derive(Debug, Clone)]
struct Outcome {
    write: bool,
    status: u16,
    retry_after: Option<String>,
    at: Instant,
}

/// Signed writes to fresh paths and signed reads of one resource (each
/// with its own query, so no two events are alike), as fast as the gate
/// answers, until `stop` is set.
fn traffic(stack: &Stack, tenant: &Tenant, stop: &AtomicBool, log: &Mutex<Vec<Outcome>>) {
    let mut n = 0u32;
    while !stop.load(Ordering::Relaxed) {
        n += 1;
        let write = n.is_multiple_of(2);
        let response = if write {
            let body = format!("write {n}");
            stack.signed(
                tenant,
                "PUT",
                &tenant.pod(&format!("loop/{n}.txt")),
                Some(body.as_bytes()),
            )
        } else {
            stack.signed(tenant, "GET", &tenant.pod(&format!("seed.txt?n={n}")), None)
        };
        log.lock().expect("log").push(Outcome {
            write,
            status: response.status,
            retry_after: response.header("retry-after").map(str::to_owned),
            at: Instant::now(),
        });
    }
}

/// Restores `backup` into fresh directories with `stratumd restore` and
/// checks it with `verify-restore`.
fn restore(backup: &std::path::Path, identity: &str, node: &str) -> Dirs {
    let dirs = Dirs::new();
    let identity_file = dirs.work.join("identity.txt");
    write_file(&identity_file, identity.as_bytes());
    let mut perms = std::fs::metadata(&identity_file)
        .expect("meta")
        .permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o600);
    std::fs::set_permissions(&identity_file, perms).expect("chmod");
    let stratumd = &crate::support::binaries::binaries().stratumd;
    let output = std::process::Command::new(stratumd)
        .arg("restore")
        .arg("--from")
        .arg(backup)
        .arg("--state-dir")
        .arg(&dirs.state)
        .arg("--identity-file")
        .arg(&identity_file)
        .args(["--expect-node-did", node])
        .arg("--pod-data-dir")
        .arg(&dirs.pods)
        .output()
        .expect("run stratumd restore");
    assert!(
        output.status.success(),
        "restore: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let output = std::process::Command::new(stratumd)
        .arg("verify-restore")
        .arg("--state-dir")
        .arg(&dirs.state)
        .args(["--expect-node-did", node])
        .arg("--backup")
        .arg(backup)
        .arg("--pod-data-dir")
        .arg(&dirs.pods)
        .output()
        .expect("run stratumd verify-restore");
    assert!(
        output.status.success(),
        "verify-restore: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    dirs
}

/// The one backup directory in `dir`.
fn only_backup(dir: &std::path::Path) -> std::path::PathBuf {
    let entries: Vec<_> = std::fs::read_dir(dir)
        .expect("backups")
        .map(|entry| entry.expect("entry").path())
        .collect();
    assert_eq!(entries.len(), 1, "one backup: {entries:?}");
    entries.into_iter().next().expect("one")
}

/// A backup taken while a tenant's write loop runs pauses writes (503 with
/// `Retry-After`) and never reads; writes succeed after it. The backup
/// restores into fresh directories, verifies, and the restored node serves
/// both tenants their own data under their own keys.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario, read top to bottom: traffic, backup, restore"
)]
fn backup_under_traffic_and_restore_with_pods() {
    let (identity, recipient) = pq_identity();
    let recipients = format!("backup.age_recipients={recipient}");
    let mut stack = Stack::fresh(&[&recipients]);
    let a = stack.new_tenant("a");
    let b = stack.new_tenant("b");
    stack.admit(&a);
    stack.admit(&b);
    let a_bytes = random_bytes(4096);
    let b_bytes = random_bytes(4096);
    stack.put(&a, "private/a.bin", &a_bytes).ok();
    stack.put(&b, "private/b.bin", &b_bytes).ok();
    stack.put(&a, "seed.txt", b"seed").ok();
    // Incompressible bulk, so archiving keeps writes paused long enough for
    // the loop to meet the pause.
    for n in 0..3 {
        stack
            .put(
                &b,
                &format!("bulk/{n}.bin"),
                &random_bytes(12 * 1024 * 1024),
            )
            .ok();
    }

    // A gate is tainted for 60 s after it starts, and a backup then fails
    // (E2.23); the setup above used part of that minute.
    stack.wait_gate_untainted();
    let stop = Arc::new(AtomicBool::new(false));
    let log = Arc::new(Mutex::new(Vec::new()));
    let started = Instant::now();
    let backup = thread::scope(|scope| {
        let looper = scope.spawn(|| traffic(&stack, &a, &stop, &log));
        thread::sleep(Duration::from_millis(300));
        let begun = Instant::now();
        let backup = stack.admin(&["--json", "backup"]);
        let ended = Instant::now();
        // Keep the loop going a little after the backup, so writes are seen
        // to succeed again.
        let after = Instant::now();
        while log
            .lock()
            .expect("log")
            .iter()
            .filter(|o| o.write && o.at > after && o.status == 201)
            .count()
            < 3
        {
            assert!(after.elapsed() < Duration::from_secs(30), "writes resume");
            thread::sleep(Duration::from_millis(20));
        }
        stop.store(true, Ordering::Relaxed);
        looper.join().expect("traffic loop");
        (backup, begun, ended)
    });
    let (backup, begun, ended): (Run, Instant, Instant) = backup;
    let backup = backup.ok();
    let outcomes = log.lock().expect("log").clone();
    let paused: Vec<&Outcome> = outcomes.iter().filter(|o| o.status == 503).collect();
    assert!(
        !paused.is_empty(),
        "the loop met the pause: backup took {:?}, {} requests in {:?}",
        ended - begun,
        outcomes.len(),
        started.elapsed()
    );
    for outcome in &outcomes {
        if outcome.write {
            assert!(
                outcome.status == 201 || outcome.status == 503,
                "a write is created or paused: {outcome:?}"
            );
            if outcome.status == 503 {
                assert!(outcome.retry_after.is_some(), "Retry-After: {outcome:?}");
                assert!(outcome.at >= begun && outcome.at <= ended, "{outcome:?}");
            }
        } else {
            assert_eq!(outcome.status, 200, "reads continue: {outcome:?}");
        }
    }
    let backup_json = backup.json();
    assert!(
        backup_json["pod_archive"]["entries"].as_u64() > Some(0),
        "the signed manifest covers the pod archive: {backup_json}"
    );
    let backup_dir = only_backup(&stack.dirs.backups);
    stack.put(&a, "loop/after-backup.txt", b"after").ok();

    // Restore into fresh directories with everything stopped.
    let node = stack.node_did.clone();
    stack.stop_all();
    let dirs = restore(&backup_dir, &identity, &node);
    let restored_tree = tree(&dirs.pods);
    assert!(
        restored_tree.contains_key(&format!("pods/{}.acl", a.pk))
            && restored_tree.contains_key(&format!("pods/{}.acl", b.pk)),
        "both root ACLs restored"
    );
    let admin_key = dirs.work.join("admin.nsec");
    std::fs::copy(&stack.admin_key, &admin_key).expect("keep the operator key");
    let mut restored = Stack::on(dirs, admin_key);
    restored.start_controller();
    assert_eq!(
        restored.node_did, node,
        "the restored node keeps its identity"
    );
    restored.start_pod();
    restored.start_gate();
    restored.wait_ready();
    let status = restored.admin(&["--json", "status"]).ok().json();
    assert_eq!(status["restored"], true, "{status}");
    assert_eq!(restored.members()["used"], 2);
    assert_eq!(restored.get(&a, "private/a.bin").expect("A reads"), a_bytes);
    assert_eq!(restored.get(&b, "private/b.bin").expect("B reads"), b_bytes);
    assert!(
        restored.get(&b, "private/a.bin").is_err(),
        "the restored node still isolates A from B"
    );
    let missing = restored.get(&a, "loop/after-backup.txt");
    assert!(missing.is_err(), "a write after the backup is not in it");
    restored
        .put(&a, "after-restore.txt", b"written after restore")
        .ok();
    assert_eq!(
        restored
            .get(&a, "after-restore.txt")
            .expect("A writes after restore"),
        b"written after restore"
    );
}

/// With the gate stopped a backup cannot quiesce tenant writes: after the
/// contract's 90 s it fails with `gate_unavailable`, writes nothing, and
/// leaves writes open for the next gate (E2.23).
#[test]
fn backup_without_a_gate_fails_and_leaves_writes_open() {
    let (_identity, recipient) = pq_identity();
    let recipients = format!("backup.age_recipients={recipient}");
    let mut stack = Stack::fresh(&[&recipients]);
    let a = stack.new_tenant("a");
    stack.admit(&a);
    stack.stop_gate();
    let refused = stack.admin(&["backup"]).code(GATE_UNAVAILABLE);
    assert!(refused.text().contains("gate_unavailable"), "{refused}");
    assert_eq!(
        std::fs::read_dir(&stack.dirs.backups)
            .expect("backups")
            .count(),
        0,
        "nothing written"
    );
    stack.start_gate();
    stack.wait_gate_ready();
    stack.put(&a, "after-refusal.txt", b"writes are open").ok();
    assert_eq!(
        stack.get(&a, "after-refusal.txt").expect("A reads"),
        b"writes are open"
    );
}
