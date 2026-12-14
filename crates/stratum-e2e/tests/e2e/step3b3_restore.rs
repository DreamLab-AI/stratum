//! Step 3b-3 end to end: workspace slots across restore and faults (E3b.28),
//! with the real binaries, the fake engine and `stratum-runner-fake-slots`
//! ([`crate::support::work::WorkStack`]).
//!
//! - A restored store that calls a slot `free` while its marker names an
//!   owner: the slot is quarantined, names the marker's owner, is mounted
//!   into nobody, is reserved by no consent, and `wipe-workspace --slot …
//!   --quarantined` frees it.
//! - A restored store that calls a slot `assigned` whose marker is gone: the
//!   slot is quarantined with no owner and the member's job fails
//!   `workspace_unavailable`. The wipe that removed the marker is simulated
//!   by hand between the backup and the restore.
//! - A slot fault while assigned: quarantined with the owner kept, the job
//!   fails `workspace_unavailable`, and once the fault clears `stratum
//!   workspace reinstate` returns it, with the earlier file still there.
//! - A runner that is down at consent: the consent is recorded, the client
//!   exits 45, a controller restart and the runner's return finish the
//!   reservation, and the same operation ID completes.
//! - A slot smaller than `limits.workspace_bytes_per_tenant` is never
//!   offered.
//!
//! What this does not show: ext4, mounts, `ENOSPC` (Step 3b-3 wave 3). The
//! workspace half of "the backup holds no workspace data" is a search of
//! the restored tree for a canary the member wrote into the slot; the
//! contract's E3b.4a names no workspace half, so it is a check on top of it.
//!
//! The probe's `workspace-*` subcommands report no result, so their jobs
//! end `pending` with `attempts == 1` and `exit_code == 0` (as the flood
//! and `exit-with` probes do), and each job here uses a period of its own.

use std::path::Path;
use std::time::Duration;

use serde_json::{json, Value};

use crate::support::offline::{only_backup, pq_identity, restore};
use crate::support::work::{image_id, probe_manifest, JobImage, Part, WorkStack};
use crate::support::{eventually, Tenant};

/// The one setting a node with fake slots needs: a fake slot is a little
/// over 1 GiB usable, and the default minimum is 10 GiB.
const MIN_USABLE: &str = "limits.workspace_bytes_per_tenant=1073741824";

/// How long a job or a request may take.
const JOB: Duration = Duration::from_secs(30);

/// How long a job left waiting for its retry may take to come due and be
/// decided: the 30 s retry delay, and room for the scheduler's pass.
const RETRY_DUE: Duration = Duration::from_secs(60);

/// How long the slot reconcile (every 30 s) may take to act, with room for
/// a pass that misses.
const RECONCILE: Duration = Duration::from_secs(120);

/// The client's exit status for `runner_unavailable`.
const EXIT_RUNNER_UNAVAILABLE: i32 = 45;

/// The client's exit status for a consent the node refused (`app install`
/// removes what it wrote): what a `workspace_unavailable` at consent is.
const EXIT_CONSENT_REFUSED: i32 = 42;

/// The file the writer application leaves in its slot, and its body.
const KEPT_FILE: &str = "kept.txt";
const KEPT_BODY: &str = "earlier-body";

/// The writer image: puts [`KEPT_FILE`] in the workspace. Gated, like every
/// image here ([`wait_probe_ran`]).
fn writer() -> JobImage {
    JobImage::gated_probe(
        "ws-write",
        &["workspace-write", "--name", KEPT_FILE, "--body", KEPT_BODY],
    )
}

/// The reader image: reads [`KEPT_FILE`] back.
fn reader() -> JobImage {
    JobImage::gated_probe("ws-read", &["workspace-read", "--name", KEPT_FILE])
}

fn images() -> Vec<JobImage> {
    vec![writer(), reader()]
}

/// Approves `name`'s manifest with `"workspace": "write"`: the shipped
/// manifest asks for none, so this is a copy.
fn approve_with_workspace(stack: &WorkStack, name: &str) -> String {
    let mut manifest = probe_manifest(name, &image_id(name));
    manifest["workspace"] = json!("write");
    stack.approve(&manifest)
}

fn installation_of(report: &Value) -> String {
    report["installation"]
        .as_str()
        .unwrap_or_else(|| panic!("an installation ID: {report}"))
        .to_owned()
}

/// Every slot `stratum workspace list` shows, as the node answers.
fn slots_of(stack: &WorkStack) -> Vec<Value> {
    let run = stack.as_admin(&["--json", "workspace", "list"]).ok().json();
    run["slots"]
        .as_array()
        .cloned()
        .unwrap_or_else(|| panic!("a slot list: {run}"))
}

/// The list's entry for `slot`.
fn slot_entry(stack: &WorkStack, slot: &str) -> Value {
    slots_of(stack)
        .into_iter()
        .find(|entry| entry["slot"] == slot)
        .unwrap_or_else(|| panic!("slot {slot} in the list"))
}

/// Waits until the list's entry for `slot` satisfies `done`.
fn wait_slot(
    stack: &WorkStack,
    slot: &str,
    timeout: Duration,
    what: &str,
    done: impl Fn(&Value) -> bool,
) -> Value {
    eventually(&format!("{slot} {what}"), timeout, || {
        let entry = slot_entry(stack, slot);
        done(&entry).then_some(entry)
    })
}

/// Waits until the controller has read the runner since it started: every
/// slot in the list carries a runner view. Until then an invitation
/// answers 503 and a consent answers 503 with nothing committed.
fn wait_runner_read(stack: &WorkStack) {
    eventually("the controller's first runner read", RECONCILE, || {
        let slots = slots_of(stack);
        (!slots.is_empty() && slots.iter().all(|entry| !entry["runner"].is_null())).then_some(())
    });
}

/// A claimed node with `slots`, `extra` settings besides [`MIN_USABLE`], and
/// the controller's first read of the runner done: until the controller has
/// recorded the slots, an install is refused 409 `workspace_unavailable` at
/// create.
fn slot_stack(slots: &[&str], extra: &[&str]) -> WorkStack {
    let mut sets = vec![MIN_USABLE];
    sets.extend_from_slice(extra);
    let stack = WorkStack::fresh_with_slots(images(), slots, &sets, None);
    wait_runner_read(&stack);
    stack
}

/// `app install --workspace write` as `tenant`, which the node refuses at
/// consent with `workspace_unavailable`: no slot is on offer. The client
/// removes what it wrote and exits 42.
fn assert_install_finds_no_slot(stack: &WorkStack, tenant: &Tenant, application: &str) {
    let refused = stack.as_member(
        tenant,
        &[
            "--json",
            "app",
            "install",
            application,
            "--yes",
            "--workspace",
            "write",
        ],
    );
    assert_eq!(refused.code, EXIT_CONSENT_REFUSED, "{refused}");
    assert!(
        refused.text().contains("workspace_unavailable"),
        "the node's refusal is workspace_unavailable: {refused}"
    );
}

/// A job that ran its probe once and left it for a retry: `pending`, one
/// attempt, exit 0.
///
/// The probe is held until its lease is recorded `started`, which is after
/// the runner has read the container's limits, and released from here. A
/// probe that did its work and exited before that read would have no
/// cgroup scope left to read, and the runner fails that closed on purpose
/// (E3b.19): the attempt is counted `limits_not_applied` with no exit code
/// and the job waits 30 s for a retry that can lose the same race. The
/// fake engine starts the process at once, so how fast the probe runs
/// against the runner's read is a matter of the machine's load, and the
/// gate takes it out of the test.
fn wait_probe_ran(stack: &WorkStack, tenant: &Tenant, installation: &str, period: u64) -> Value {
    let created = stack.run_period(tenant, installation, period);
    let job_id = created["job"].as_str().expect("a job ID").to_owned();
    stack.release_gated_attempt(&job_id, 1, JOB);
    let job = stack.wait_job(tenant, installation, period, JOB, |job| {
        job["state"] == "pending" && job["attempts"] == 1
    });
    assert_eq!(job["exit_code"], 0, "the probe exited cleanly: {job}");
    job
}

/// A job the node refused to run for want of a workspace.
fn wait_workspace_unavailable(
    stack: &WorkStack,
    tenant: &Tenant,
    installation: &str,
    period: u64,
) -> Value {
    stack.run_period(tenant, installation, period);
    let job = stack.wait_job(tenant, installation, period, JOB, |job| {
        job["state"] == "failed"
    });
    assert_eq!(job["outcome"], "workspace_unavailable", "{job}");
    job
}

/// Every probe line the jobs have printed with `"probe": name`.
fn probe_lines(stack: &WorkStack, name: &str) -> Vec<Value> {
    stack
        .fake
        .job_output()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|value| value["probe"] == name)
        .collect()
}

/// How many job containers the engine was asked to create that mention
/// `path`: the number of jobs asked to mount it. The runner's own check and
/// wipe containers (labelled with a role) mount slots too and do not count.
fn creates_mentioning(stack: &WorkStack, path: &Path) -> usize {
    let path = path.to_str().expect("a UTF-8 path");
    stack
        .fake
        .creates()
        .iter()
        .map(ToString::to_string)
        .filter(|create| !create.contains("org.stratum.role") && create.contains(path))
        .count()
}

/// Whether any request the engine saw (creates included) names `needle`.
fn engine_saw(stack: &WorkStack, needle: &str) -> bool {
    stack
        .fake
        .requests()
        .iter()
        .any(|request| request.to_string().contains(needle))
}

/// The restored store's slot rows, read without the node: `(slot, state)`.
fn stored_slot_states(state_dir: &Path) -> Vec<(String, stratum_store::SlotState)> {
    let store = stratum_store::Store::open_read_only(state_dir.join("stratum.db"))
        .expect("open the restored store read-only");
    store
        .workspace_slots()
        .expect("the slot rows")
        .iter()
        .map(|row| (row.slot().to_owned(), row.state()))
        .collect()
}

/// Whether `needle` occurs in any file under `dir`.
fn tree_holds(dir: &Path, needle: &[u8]) -> bool {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            let path = entry.path();
            let kind = entry.file_type().expect("file type");
            if kind.is_dir() {
                tree_holds(&path, needle)
            } else if kind.is_file() {
                std::fs::read(&path)
                    .is_ok_and(|bytes| bytes.windows(needle.len()).any(|window| window == needle))
            } else {
                false
            }
        })
}

/// Empties a slot's directory by hand: what a wipe leaves.
fn empty_dir(dir: &Path) {
    for entry in std::fs::read_dir(dir).expect("slot directory").flatten() {
        let path = entry.path();
        if entry.file_type().expect("file type").is_dir() {
            std::fs::remove_dir_all(&path).expect("remove directory");
        } else {
            std::fs::remove_file(&path).expect("remove file");
        }
    }
}

/// E3b.28: a slot that fails its filesystem check while assigned is
/// quarantined with its owner kept (the data is shown to be hers); her next
/// job fails `workspace_unavailable` and nothing mounts the slot; once the
/// fault clears, `stratum workspace reinstate` returns the slot and the next
/// job runs and sees the file it wrote before.
#[test]
fn e3b_28_a_slot_fault_while_assigned_is_quarantined_and_reinstated_with_its_data() {
    let stack = slot_stack(&["slot0"], &[]);
    let write_app = approve_with_workspace(&stack, "ws-write");
    let read_app = approve_with_workspace(&stack, "ws-read");
    let a = stack.member("a", b"a's input");
    let writer_inst = installation_of(&stack.install(&a, &write_app, &["--workspace", "write"]));
    let reader_inst = installation_of(&stack.install(&a, &read_app, &["--workspace", "read"]));

    let assigned = wait_slot(&stack, "slot0", RECONCILE, "assigned", |entry| {
        entry["state"] == "assigned"
    });
    assert_eq!(assigned["owner"], a.did.as_str(), "{assigned}");
    wait_probe_ran(&stack, &a, &writer_inst, 0);
    let file = stack.workspace().slot_dir("slot0").join(KEPT_FILE);
    assert_eq!(
        std::fs::read_to_string(&file).expect("the writer's file"),
        KEPT_BODY,
        "the job wrote into its slot"
    );
    let mounted_before = creates_mentioning(&stack, &stack.workspace().slot_dir("slot0"));
    assert_eq!(mounted_before, 1, "the writer's job mounted the slot");

    // The fault: the slot is no longer a mount point.
    stack
        .workspace()
        .set_fact("slot0", "mount_point", json!(false));
    let quarantined = wait_slot(&stack, "slot0", RECONCILE, "quarantined", |entry| {
        entry["state"] == "quarantined"
    });
    assert_eq!(
        quarantined["owner"],
        a.did.as_str(),
        "a filesystem fault keeps the owner: {quarantined}"
    );
    assert_eq!(
        quarantined["quarantine"]["cause"], "not_mounted",
        "{quarantined}"
    );
    // The writer's first job waits for its retry, and an installation
    // takes no second job meanwhile (Step 4f). When the retry comes due it
    // is refused for want of a workspace, and so is the next run.
    let waiting = stack.wait_job(&a, &writer_inst, 0, RETRY_DUE, |job| {
        job["state"] == "failed"
    });
    assert_eq!(waiting["outcome"], "workspace_unavailable", "{waiting}");
    wait_workspace_unavailable(&stack, &a, &writer_inst, 1);
    assert_eq!(
        creates_mentioning(&stack, &stack.workspace().slot_dir("slot0")),
        mounted_before,
        "no job mounted the quarantined slot"
    );

    // The fault clears; the administrator reinstates the slot.
    stack
        .workspace()
        .set_fact("slot0", "mount_point", json!(true));
    stack
        .as_admin(&["--json", "workspace", "reinstate", "slot0", "--yes"])
        .ok();
    let back = slot_entry(&stack, "slot0");
    assert_eq!(back["state"], "assigned", "{back}");
    assert_eq!(back["owner"], a.did.as_str(), "{back}");

    assert_eq!(
        probe_lines(&stack, "workspace-write").len(),
        1,
        "the writer ran once: nothing rewrote the file after the fault"
    );
    wait_probe_ran(&stack, &a, &reader_inst, 0);
    let read = probe_lines(&stack, "workspace-read")
        .into_iter()
        .find(|line| line["read"] == true)
        .unwrap_or_else(|| panic!("a read line in:\n{}", stack.fake.job_output()));
    assert_eq!(
        read["body"], KEPT_BODY,
        "the reinstated slot still holds the earlier file: {read}"
    );
}

/// Takes a backup of a node that has `slots`, with one member `a` whose
/// writer installation holds `slot0` and has written [`KEPT_FILE`], and
/// returns what a restore needs.
struct Backed {
    backup: std::path::PathBuf,
    identity: String,
    node_did: String,
    admin_key: std::path::PathBuf,
}

fn back_up(stack: &mut WorkStack, identity: String) -> Backed {
    stack.node.wait_gate_untainted();
    stack.as_admin(&["--json", "backup"]).ok();
    Backed {
        backup: only_backup(&stack.node.dirs.backups),
        identity,
        node_did: stack.node.node_did.clone(),
        admin_key: stack.node.admin_key.clone(),
    }
}

/// Stops `stack` (which the caller keeps: the backup is in its directories),
/// restores `backed` into fresh directories, and starts the
/// restored node over the same slots and markers (which a backup never
/// holds). Returns the restored stack and, as read before it started, the
/// restored store's slot rows.
fn restored_over(
    stack: &mut WorkStack,
    backed: &Backed,
    between: impl FnOnce(&crate::support::work::Workspace),
) -> (
    WorkStack,
    Vec<(String, stratum_store::SlotState)>,
    std::path::PathBuf,
) {
    stack.stop_all();
    let workspace = stack.take_workspace();
    between(&workspace);
    let restored = restore(&backed.backup, &backed.identity, &backed.node_did);
    let new_admin_key = restored.dirs.work.join("admin.nsec");
    std::fs::copy(&backed.admin_key, &new_admin_key).expect("copy the admin key");
    let rows = stored_slot_states(&restored.dirs.state);
    let pods = restored.dirs.pods.clone();
    let stack = WorkStack::on_restored_with_workspace(
        restored.dirs,
        new_admin_key,
        images(),
        None,
        workspace,
    );
    (stack, rows, pods)
}

/// E3b.28: restore of an older backup. `slot1` was `free` at the backup,
/// then B was given it and wrote a file; the restored store says `free`
/// while the marker names B. After the restored node starts the slot is
/// `quarantined`, names B, is mounted into no job, and no consent takes it;
/// the administrator's `wipe-workspace --slot … --quarantined` frees it.
#[test]
fn e3b_28_restore_quarantines_a_free_slot_holding_a_marker() {
    let (identity, recipient) = pq_identity();
    let recipients = format!("backup.age_recipients={recipient}");
    let mut stack = slot_stack(&["slot0", "slot1"], &[&recipients]);
    stack.node.set_signer_recipients(&[&recipient]);
    let write_app = approve_with_workspace(&stack, "ws-write");
    let a = stack.member("a", b"a's input");
    let a_inst = installation_of(&stack.install(&a, &write_app, &["--workspace", "write"]));
    wait_slot(&stack, "slot0", RECONCILE, "assigned", |entry| {
        entry["state"] == "assigned"
    });
    assert_eq!(slot_entry(&stack, "slot1")["state"], "free");
    let backed = back_up(&mut stack, identity);

    // After the backup: B is given the free slot and writes into it.
    let b = stack.member("b", b"b's input");
    let b_inst = installation_of(&stack.install(&b, &write_app, &["--workspace", "write"]));
    let b_slot = wait_slot(&stack, "slot1", RECONCILE, "assigned", |entry| {
        entry["state"] == "assigned"
    });
    assert_eq!(b_slot["owner"], b.did.as_str(), "{b_slot}");
    wait_probe_ran(&stack, &b, &b_inst, 0);
    assert!(stack
        .workspace()
        .slot_dir("slot1")
        .join(KEPT_FILE)
        .is_file());

    let (stack, rows, _pods) = restored_over(&mut stack, &backed, |workspace| {
        assert!(
            workspace.marker("slot1").is_some(),
            "B's marker outlives the node"
        );
    });
    assert!(
        rows.contains(&("slot1".to_owned(), stratum_store::SlotState::Free)),
        "the restored store shows slot1 free: {rows:?}"
    );

    // The restored node quarantines it, and names whose it is.
    let quarantined = wait_slot(&stack, "slot1", RECONCILE, "quarantined", |entry| {
        entry["state"] == "quarantined"
    });
    assert!(quarantined["owner"].is_null(), "{quarantined}");
    assert_eq!(
        quarantined["quarantine"]["cause"], "marker_on_free_slot",
        "{quarantined}"
    );
    assert_eq!(
        quarantined["quarantine"]["marker"]["owner"],
        b.pk.as_str(),
        "the quarantine names the marker's owner: {quarantined}"
    );
    assert_eq!(
        slot_entry(&stack, "slot0")["state"],
        "assigned",
        "A's slot, whose marker matches, is kept"
    );

    // A, whose marker matches, resumes and runs; nothing mounts slot1.
    stack
        .as_member(&a, &["--json", "app", "resume", &a_inst, "--yes"])
        .ok();
    wait_probe_ran(&stack, &a, &a_inst, 0);
    assert_eq!(
        creates_mentioning(&stack, &stack.workspace().slot_dir("slot1")),
        0,
        "no job mounted the quarantined slot"
    );
    assert_eq!(
        creates_mentioning(&stack, &stack.workspace().slot_dir("slot0")),
        1,
        "A's job mounted A's slot"
    );

    // No consent reserves it: C finds no free slot.
    wait_runner_read(&stack);
    let c = stack.member("c", b"c's input");
    assert_install_finds_no_slot(&stack, &c, &write_app);
    assert_eq!(slot_entry(&stack, "slot1")["state"], "quarantined");

    // The administrator frees it; B is not in the restored store, so the
    // slot route is the one that works without a member.
    let wiped = stack
        .as_admin(&[
            "member",
            "wipe-workspace",
            "--slot",
            "slot1",
            "--quarantined",
            "--yes",
        ])
        .ok();
    assert!(wiped.stdout.contains("wiped slot1"), "{wiped}");
    let free = slot_entry(&stack, "slot1");
    assert_eq!(free["state"], "free", "{free}");
    assert!(
        stack.workspace().marker("slot1").is_none(),
        "the marker is gone"
    );
    assert!(
        !stack.workspace().slot_dir("slot1").join(KEPT_FILE).exists(),
        "B's file is gone"
    );
    let _ = b_inst;
}

/// E3b.28: the reverse. A's slot is `assigned` in the store that is
/// restored, but its marker is gone (the slot was wiped after the backup:
/// simulated by hand, since a purge and wipe take a membership's whole
/// life). The slot is quarantined with no owner, and A's job fails
/// `workspace_unavailable`.
#[test]
fn e3b_28_restore_quarantines_an_assigned_slot_whose_marker_is_gone() {
    let (identity, recipient) = pq_identity();
    let recipients = format!("backup.age_recipients={recipient}");
    let mut stack = slot_stack(&["slot0"], &[&recipients]);
    stack.node.set_signer_recipients(&[&recipient]);
    let write_app = approve_with_workspace(&stack, "ws-write");
    let a = stack.member("a", b"a's input");
    let a_inst = installation_of(&stack.install(&a, &write_app, &["--workspace", "write"]));
    // A second installation of A's, with no job yet: the first one's job
    // will still be waiting for a retry after the restore, and an
    // installation takes no second job while one is in progress (Step 4f).
    let spare = installation_of(&stack.install(&a, &write_app, &["--workspace", "write"]));
    wait_slot(&stack, "slot0", RECONCILE, "assigned", |entry| {
        entry["state"] == "assigned"
    });
    wait_probe_ran(&stack, &a, &a_inst, 0);
    let backed = back_up(&mut stack, identity);

    let (stack, rows, _pods) = restored_over(&mut stack, &backed, |workspace| {
        // The wipe that came after the backup.
        std::fs::remove_file(workspace.marker_path("slot0")).expect("remove the marker");
        empty_dir(&workspace.slot_dir("slot0"));
    });
    assert!(
        rows.contains(&("slot0".to_owned(), stratum_store::SlotState::Assigned)),
        "the restored store still shows slot0 assigned: {rows:?}"
    );

    let quarantined = wait_slot(&stack, "slot0", RECONCILE, "quarantined", |entry| {
        entry["state"] == "quarantined"
    });
    assert!(quarantined["owner"].is_null(), "{quarantined}");
    assert_eq!(
        quarantined["quarantine"]["cause"], "marker_missing",
        "{quarantined}"
    );

    stack
        .as_member(&a, &["--json", "app", "resume", &spare, "--yes"])
        .ok();
    wait_workspace_unavailable(&stack, &a, &spare, 0);
    assert_eq!(
        creates_mentioning(&stack, &stack.workspace().slot_dir("slot0")),
        0,
        "no job mounted the slot"
    );
}

/// E3b.28: a restored store that assigns a slot to A while the marker beside
/// it names someone else (the slot was wiped and given to another member
/// after the backup: simulated by rewriting the marker's owner by hand,
/// leaving everything else in it as the runner wrote it). The slot is
/// quarantined with no owner, names the marker's owner, and A's job fails
/// `workspace_unavailable`; no job mounts the slot.
#[test]
fn e3b_28_restore_quarantines_a_slot_assigned_to_another_owner() {
    let (identity, recipient) = pq_identity();
    let recipients = format!("backup.age_recipients={recipient}");
    let mut stack = slot_stack(&["slot0"], &[&recipients]);
    stack.node.set_signer_recipients(&[&recipient]);
    let write_app = approve_with_workspace(&stack, "ws-write");
    let a = stack.member("a", b"a's input");
    let a_inst = installation_of(&stack.install(&a, &write_app, &["--workspace", "write"]));
    wait_slot(&stack, "slot0", RECONCILE, "assigned", |entry| {
        entry["state"] == "assigned"
    });
    // Someone the restored store never heard of: a key is all that is needed.
    let other = stack.node.new_tenant("other");
    let backed = back_up(&mut stack, identity);

    let (stack, rows, _pods) = restored_over(&mut stack, &backed, |workspace| {
        let mut marker = workspace.marker("slot0").expect("A's marker");
        assert_eq!(marker["owner"], a.pk.as_str(), "{marker}");
        marker["owner"] = json!(other.pk);
        std::fs::write(workspace.marker_path("slot0"), marker.to_string())
            .expect("rewrite the marker");
    });
    assert!(
        rows.contains(&("slot0".to_owned(), stratum_store::SlotState::Assigned)),
        "the restored store still shows slot0 assigned to A: {rows:?}"
    );

    let quarantined = wait_slot(&stack, "slot0", RECONCILE, "quarantined", |entry| {
        entry["state"] == "quarantined"
    });
    assert!(quarantined["owner"].is_null(), "{quarantined}");
    assert_eq!(
        quarantined["quarantine"]["cause"], "marker_mismatch",
        "{quarantined}"
    );
    assert_eq!(
        quarantined["quarantine"]["marker"]["owner"],
        other.pk.as_str(),
        "the quarantine names the marker's owner, not A: {quarantined}"
    );

    stack
        .as_member(&a, &["--json", "app", "resume", &a_inst, "--yes"])
        .ok();
    wait_workspace_unavailable(&stack, &a, &a_inst, 1);
    assert_eq!(
        creates_mentioning(&stack, &stack.workspace().slot_dir("slot0")),
        0,
        "no job mounted the slot"
    );
}

/// E3b.4a, workspace half: the canary a member wrote into a slot is in no
/// file of the restored node (its state, keys or pods).
#[test]
fn e3b_4a_a_restored_node_holds_no_workspace_data() {
    let (identity, recipient) = pq_identity();
    let recipients = format!("backup.age_recipients={recipient}");
    let mut stack = slot_stack(&["slot0"], &[&recipients]);
    stack.node.set_signer_recipients(&[&recipient]);
    let write_app = approve_with_workspace(&stack, "ws-write");
    let a = stack.member("a", b"a's input");
    let a_inst = installation_of(&stack.install(&a, &write_app, &["--workspace", "write"]));
    wait_slot(&stack, "slot0", RECONCILE, "assigned", |entry| {
        entry["state"] == "assigned"
    });
    wait_probe_ran(&stack, &a, &a_inst, 0);
    let canary = format!("canary-{}", crate::support::random_hex16());
    std::fs::write(
        stack.workspace().slot_dir("slot0").join("canary.txt"),
        canary.as_bytes(),
    )
    .expect("plant a canary in the slot");
    assert!(
        tree_holds(&stack.workspace().root(), canary.as_bytes()),
        "the search finds a canary where it is"
    );
    let backed = back_up(&mut stack, identity);

    let (stack, _rows, pods) = restored_over(&mut stack, &backed, |_| {});
    for dir in [
        stack.node.dirs.state.as_path(),
        stack.node.dirs.keys.as_path(),
        pods.as_path(),
    ] {
        assert!(
            !tree_holds(dir, canary.as_bytes()),
            "the canary is not under {}",
            dir.display()
        );
        assert!(
            !tree_holds(dir, KEPT_BODY.as_bytes()),
            "nor the writer's file body, under {}",
            dir.display()
        );
    }
}

/// Starts a one-slot stack with `ws-write` approved, stops its runner once
/// the controller has read it (so the controller holds slots to offer and
/// the runner cannot answer), and returns the stack, the application and
/// the member.
fn stack_with_runner_down() -> (WorkStack, String, Tenant) {
    let mut stack = slot_stack(&["slot0"], &[]);
    let write_app = approve_with_workspace(&stack, "ws-write");
    let a = stack.member("a", b"a's input");
    stack.stop(Part::Runner);
    (stack, write_app, a)
}

/// The one installation in the node's store, whatever its state.
fn only_installation(stack: &WorkStack) -> String {
    let store = stratum_store::Store::open_read_only(stack.node.dirs.state.join("stratum.db"))
        .expect("open the store read-only");
    let all = store.installations().expect("installations");
    assert_eq!(all.len(), 1, "one installation");
    all[0].id().to_owned()
}

/// The arguments of the install the runner-down tests send and resend.
fn install_args<'a>(application: &'a str, operation: &'a str) -> Vec<&'a str> {
    vec![
        "--json",
        "app",
        "install",
        application,
        "--yes",
        "--workspace",
        "write",
        "--operation-id",
        operation,
    ]
}

/// E3b.28: the runner is down at consent. The consent is committed with the
/// slot `reserved`, the answer is 503 `runner_unavailable`, and the client
/// exits 45 saying the consent was recorded. Nothing is lost: with the
/// runner back the node finishes the reservation by itself.
#[test]
fn e3b_28_a_runner_down_at_consent_records_it_and_the_node_finishes_it_when_the_runner_returns() {
    let (mut stack, write_app, a) = stack_with_runner_down();
    let operation = format!("op-{}", crate::support::random_hex16());

    let down = stack.as_member(&a, &install_args(&write_app, &operation));
    assert_eq!(down.code, EXIT_RUNNER_UNAVAILABLE, "{down}");
    assert!(
        down.text().contains("consent recorded"),
        "the client says the consent was recorded: {down}"
    );
    let installation = only_installation(&stack);
    let shown = stack.show_installation(&a, &installation);
    assert_eq!(
        shown["state"], "active",
        "the consent is committed: {shown}"
    );
    let reserved = slot_entry(&stack, "slot0");
    assert_eq!(reserved["state"], "reserved", "{reserved}");
    assert_eq!(reserved["owner"], a.did.as_str(), "{reserved}");

    stack.start(Part::Runner);
    let assigned = wait_slot(&stack, "slot0", RECONCILE, "assigned", |entry| {
        entry["state"] == "assigned"
    });
    assert_eq!(assigned["owner"], a.did.as_str(), "{assigned}");
    assert_eq!(
        only_installation(&stack),
        installation,
        "still the one installation"
    );
}

/// E3b.28: after exit 45 the member sends the same command with the same
/// operation ID, as the client's message says, and it completes once the
/// runner is back: exit 0, the slot printed, no second installation.
///
/// PRODUCT DEFECT when this fails: the client's rerun posts the create
/// again, the node answers the replay with the installation's present state
/// (`active`, since the consent was recorded), and the client refuses it as
/// "not `pending_consent`" (exit 7), so the advice it printed cannot be
/// followed.
#[test]
fn e3b_28_the_same_operation_id_completes_the_install_after_a_runner_down_at_consent() {
    let (mut stack, write_app, a) = stack_with_runner_down();
    let operation = format!("op-{}", crate::support::random_hex16());
    let down = stack.as_member(&a, &install_args(&write_app, &operation));
    assert_eq!(down.code, EXIT_RUNNER_UNAVAILABLE, "{down}");
    let installation = only_installation(&stack);

    stack.start(Part::Runner);
    let again = stack
        .as_member(&a, &install_args(&write_app, &operation))
        .ok();
    assert!(
        again.text().contains("slot0"),
        "the rerun prints the slot: {again}"
    );
    let assigned = slot_entry(&stack, "slot0");
    assert_eq!(assigned["state"], "assigned", "{assigned}");
    assert_eq!(assigned["owner"], a.did.as_str(), "{assigned}");
    assert_eq!(
        only_installation(&stack),
        installation,
        "the same installation, not a second one"
    );
}

/// E3b.28: the controller restarts between the reservation and the marker.
/// The consent committed the reservation and the runner never saw it; the
/// controller is killed and started with the runner back, and its reconcile
/// finishes the reservation with no request from the member. A job then
/// mounts the slot.
#[test]
fn e3b_28_a_controller_restart_between_reservation_and_marker_is_finished_by_the_reconcile() {
    let (mut stack, write_app, a) = stack_with_runner_down();
    let down = stack.as_member(
        &a,
        &[
            "--json",
            "app",
            "install",
            &write_app,
            "--yes",
            "--workspace",
            "write",
        ],
    );
    assert_eq!(down.code, EXIT_RUNNER_UNAVAILABLE, "{down}");
    let installation = only_installation(&stack);
    assert_eq!(slot_entry(&stack, "slot0")["state"], "reserved");
    assert!(
        stack.workspace().marker("slot0").is_none(),
        "the runner never saw the reservation"
    );

    stack.kill(Part::Controller);
    stack.start(Part::Runner);
    stack.start(Part::Controller);

    let assigned = wait_slot(&stack, "slot0", RECONCILE, "assigned", |entry| {
        entry["state"] == "assigned"
    });
    assert_eq!(assigned["owner"], a.did.as_str(), "{assigned}");
    let marker = stack
        .workspace()
        .marker("slot0")
        .expect("the runner's marker");
    assert_eq!(marker["owner"], a.pk.as_str(), "{marker}");
    wait_probe_ran(&stack, &a, &installation, 0);
    assert_eq!(
        creates_mentioning(&stack, &stack.workspace().slot_dir("slot0")),
        1,
        "the job mounted the slot"
    );
    assert_eq!(
        std::fs::read_to_string(stack.workspace().slot_dir("slot0").join(KEPT_FILE))
            .expect("the job's file"),
        KEPT_BODY
    );
}

/// E3b.28: `limits.workspace_bytes_per_tenant` above a slot's usable size:
/// that slot is never offered. `slot1` is made smaller than the minimum
/// before the first consent; A is given `slot0`, B finds no slot, and
/// `slot1` stays free with no marker and no check container.
#[test]
fn e3b_28_a_slot_below_the_configured_minimum_is_never_offered() {
    let stack = slot_stack(&["slot0", "slot1"], &[]);
    let write_app = approve_with_workspace(&stack, "ws-write");
    let a = stack.member("a", b"a's input");
    let b = stack.member("b", b"b's input");
    wait_runner_read(&stack);
    stack
        .workspace()
        .set_fact("slot1", "avail_bytes", json!(1u64 << 29));

    // A's consent reads the runner after it reserves, so the controller
    // knows slot1's size by the time B asks.
    stack.install(&a, &write_app, &["--workspace", "write"]);
    assert_eq!(slot_entry(&stack, "slot0")["owner"], a.did.as_str());
    assert!(
        engine_saw(&stack, "check-slot0"),
        "the engine records one-off container names, so its silence about slot1 means something"
    );

    assert_install_finds_no_slot(&stack, &b, &write_app);

    let small = slot_entry(&stack, "slot1");
    assert_eq!(small["state"], "free", "never quarantined: {small}");
    assert!(
        stack.workspace().marker("slot1").is_none(),
        "no marker was written"
    );
    assert!(
        !engine_saw(&stack, "check-slot1"),
        "no check container ever ran on the small slot"
    );
    assert_eq!(
        creates_mentioning(&stack, &stack.workspace().slot_dir("slot1")),
        0
    );
}
