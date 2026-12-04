//! Step 3a: suspension across a controller restart, and membership across
//! backup and restore (E3a.8, E3a.9).

use std::collections::BTreeSet;
use std::time::Duration;

use crate::support::offline::{
    only_backup, pod_entries, pod_hash, pq_identity, purge, restore, Offline,
};
use crate::support::{eventually, wait_for_purge, Stack, Tenant, GRACE_ZERO};

/// The `(did, state, generation)` lines of a restore run, as a set.
fn printed(run: &Offline) -> BTreeSet<(String, String, u64)> {
    run.members().into_iter().collect()
}

/// The expected printed membership.
fn expected(members: &[(&Tenant, &str)]) -> BTreeSet<(String, String, u64)> {
    members
        .iter()
        .map(|(tenant, state)| (tenant.did.clone(), (*state).to_owned(), 1))
        .collect()
}

/// Asserts that `tenant`'s signed read of its own pod is 403 `suspended`.
#[track_caller]
fn assert_suspended(stack: &Stack, tenant: &Tenant) {
    let response = stack.signed_as(tenant, "GET", &tenant.pod(""), None);
    assert_eq!(response.status, 403, "{}: {}", tenant.name, response.text());
    assert_eq!(
        response.code().as_deref(),
        Some("suspended"),
        "{}",
        tenant.name
    );
}

/// A stack started over restored directories, with the operator key of
/// `from`.
fn restored_stack(from: &Stack, dirs: crate::support::stack::Dirs) -> Stack {
    let admin_key = dirs.work.join("admin.nsec");
    std::fs::copy(&from.admin_key, &admin_key).expect("keep the operator key");
    Stack::on(dirs, admin_key)
}

/// E3a.8: S suspended, P suspended and resumed to `provisioned`, R
/// suspended and resumed to `active` (and A, untouched) keep those states
/// across a controller restart and across a backup restored into fresh
/// directories: the printed membership, the first directory the gate
/// takes, each one's access and the pod data.
#[test]
fn e3a_8_suspension_and_resumption_survive_a_restart_and_backup_and_restore() {
    let (identity, recipient) = pq_identity();
    let recipients = format!("backup.age_recipients={recipient}");
    let mut stack = Stack::fresh(&[&recipients]);
    let a = stack.new_tenant("a");
    let s = stack.new_tenant("s");
    let p = stack.new_tenant("p");
    let r = stack.new_tenant("r");
    stack.admit(&a);
    stack.admit(&s);
    stack.admit_provisioned(&p);
    stack.admit(&r);
    for tenant in [&a, &s, &p, &r] {
        stack
            .put(
                tenant,
                &format!("{}.txt", tenant.name),
                tenant.name.as_bytes(),
            )
            .ok();
    }
    stack.suspend(&s.did);
    stack.suspend(&p.did);
    stack.suspend(&r.did);
    assert_eq!(stack.resume(&p.did), "provisioned");
    assert_eq!(stack.resume(&r.did), "active");

    // Restart the controller: a new epoch, the same gate process.
    let reconnections = stack.gate_reconnections();
    stack.stop_controller();
    stack.start_controller();
    eventually("the gate to reconnect", Duration::from_secs(30), || {
        (stack.gate_reconnections() > reconnections).then_some(())
    });
    // Enforced again only once the gate has polled in the new epoch.
    eventually(
        "the gate to poll in the new epoch",
        Duration::from_secs(60),
        || (stack.show(&s.did)["enforcement"] == "enforced").then_some(()),
    );
    assert_eq!(stack.show(&s.did)["state"], "suspended");
    assert_eq!(stack.show(&p.did)["state"], "provisioned");
    assert_eq!(stack.show(&r.did)["state"], "active");
    assert_suspended(&stack, &s);
    stack
        .put(&p, "after-restart.txt", b"P after the restart")
        .ok();
    assert_eq!(
        stack.get(&r, "r.txt").expect("R reads after the restart"),
        b"r"
    );
    assert_eq!(
        stack.get(&a, "a.txt").expect("A reads after the restart"),
        b"a"
    );

    stack.wait_gate_untainted();
    stack.admin(&["--json", "backup"]).ok();
    let backup = only_backup(&stack.dirs.backups);
    let hashes: Vec<(String, String)> = [&a, &s, &p, &r]
        .iter()
        .map(|tenant| (tenant.pk.clone(), pod_hash(&stack.dirs.pods, &tenant.pk)))
        .collect();

    let node = stack.node_did.clone();
    stack.stop_all();
    let restored = restore(&backup, &identity, &node);
    let want = expected(&[
        (&a, "active"),
        (&s, "suspended"),
        (&p, "provisioned"),
        (&r, "active"),
    ]);
    assert_eq!(printed(&restored.restore), want, "{}", restored.restore);
    assert_eq!(printed(&restored.verify), want, "{}", restored.verify);
    for (pk, hash) in &hashes {
        assert_eq!(
            &pod_hash(&restored.dirs.pods, pk),
            hash,
            "pod data of {pk} restored byte for byte"
        );
    }

    let mut node_again = restored_stack(&stack, restored.dirs);
    node_again.start_all();
    // The first directory the new gate takes.
    assert_suspended(&node_again, &s);
    let a_on_s = node_again.signed_as(&a, "GET", &s.pod("s.txt"), None);
    assert_eq!(a_on_s.status, 403, "{}", a_on_s.text());
    assert_eq!(a_on_s.code().as_deref(), Some("suspended"));
    node_again
        .put(&p, "after-restore.txt", b"P after the restore")
        .ok();
    assert_eq!(node_again.get(&p, "p.txt").expect("P reads"), b"p");
    assert_eq!(node_again.get(&r, "r.txt").expect("R reads"), b"r");
    assert_eq!(node_again.get(&a, "a.txt").expect("A reads"), b"a");
    assert_eq!(node_again.show(&s.did)["state"], "suspended");
    assert_eq!(node_again.show(&p.did)["state"], "provisioned");
    assert_eq!(node_again.show(&r.did)["state"], "active");
}

/// E3a.9: a backup taken before X's suspension, Y's removal and Z's removal
/// and purge restores all three as `active` in generation 1; `restore` and
/// `verify-restore` print that membership and say to re-apply later
/// changes. Following the guide (start the node, re-apply, then start the
/// gate), the gate's first directory already refuses them.
#[test]
fn e3a_9_restore_reinstates_the_membership_the_backup_held() {
    let (identity, recipient) = pq_identity();
    let recipients = format!("backup.age_recipients={recipient}");
    let mut stack = Stack::fresh(&[&recipients, GRACE_ZERO]);
    let x = stack.new_tenant("x");
    let y = stack.new_tenant("y");
    let z = stack.new_tenant("z");
    for tenant in [&x, &y, &z] {
        stack.admit(tenant);
        stack
            .put(
                tenant,
                &format!("{}.txt", tenant.name),
                tenant.name.as_bytes(),
            )
            .ok();
    }
    stack.wait_gate_untainted();
    stack.admin(&["--json", "backup"]).ok();
    let backup = only_backup(&stack.dirs.backups);

    stack.suspend(&x.did);
    stack.suspend(&y.did);
    stack
        .member_action("remove", &y.did, &["--no-archive"])
        .ok();
    stack.suspend(&z.did);
    let removed = stack
        .member_action("remove", &z.did, &["--no-archive"])
        .ok();
    let purge_not_before = removed.json()["purge_not_before"]
        .as_u64()
        .expect("purge_not_before");
    let node = stack.node_did.clone();
    stack.stop_all();
    wait_for_purge(purge_not_before);
    purge(&stack.dirs, &z.did).ok();
    assert!(pod_entries(&stack.dirs.pods, &z.pk).is_empty(), "Z purged");

    let restored = restore(&backup, &identity, &node);
    let want = expected(&[(&x, "active"), (&y, "active"), (&z, "active")]);
    assert_eq!(printed(&restored.restore), want, "{}", restored.restore);
    assert_eq!(printed(&restored.verify), want, "{}", restored.verify);
    for run in [&restored.restore, &restored.verify] {
        assert!(run.stdout.contains("members 3"), "{run}");
        assert!(
            run.stdout
                .contains("re-apply any later suspension or removal before starting the gate"),
            "{run}"
        );
    }
    assert!(
        !pod_entries(&restored.dirs.pods, &z.pk).is_empty(),
        "the purged member's data is back from the backup"
    );

    // The guide's order: the node first, re-apply, and only then the gate.
    let mut node_again = restored_stack(&stack, restored.dirs);
    node_again.start_signer();
    node_again.start_controller();
    node_again.start_pod();
    for tenant in [&x, &y, &z] {
        node_again.member_action("suspend", &tenant.did, &[]).ok();
    }
    for tenant in [&y, &z] {
        node_again
            .member_action("remove", &tenant.did, &["--no-archive"])
            .ok();
    }
    node_again.start_gate();
    node_again.wait_ready();
    assert_suspended(&node_again, &x);
    for tenant in [&y, &z] {
        let response = node_again.signed_as(tenant, "GET", &tenant.pod(""), None);
        assert_eq!(response.status, 403, "{}: {}", tenant.name, response.text());
        assert_eq!(
            response.code().as_deref(),
            Some("forbidden"),
            "{}",
            tenant.name
        );
    }
}
