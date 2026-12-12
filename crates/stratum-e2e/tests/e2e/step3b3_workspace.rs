//! Step 3b-3 end to end: workspace slots against the real binaries, the
//! fake engine and `stratum-runner-fake-slots` (E3b.28, E3b.29): reserve,
//! assign, mount, quarantine and reinstate; wipe after purge with planted
//! entries; a wipe stopped part way and run again; re-admission refused
//! until the wipe is done.
//!
//! Every process is the real one: `stratumd`, `stratum-gate`,
//! `stratum-signer`, the pod server, `stratum-pod-proxy`, the runner
//! (`stratum-runner-fake-slots`, which is `stratum-runner serve` with file
//! backed slot facts) and `stratum-fake-docker`, which runs `stratum-probe`
//! as the job and `stratum-runner-fake-slots wipe-slot|check-slot` as the
//! one-off containers. Members and the administrator act through the real
//! `stratum` client.
//!
//! What this proves is routing, markers, quarantine, wipe, re-admission and
//! recovery. It does not prove ext4, a mount, `EROFS` or `ENOSPC`: a slot
//! here is a directory, a job runs as the test's own user, and "unmounted"
//! is a line in a facts file. The read-only mount is therefore shown in
//! the create the runner sent the engine, not by a refused write.
//!
//! - E3b.28: `e3b_28_end_to_end_reserve_assign_mount_quarantine_and_reinstate`,
//!   `e3b_28_consent_with_no_free_slot_is_409_and_stores_nothing`,
//!   `e3b_28_a_job_reads_back_what_an_earlier_job_wrote`.
//! - E3b.13 and E3b.16 (rerun with a slot, the recorded-create half):
//!   `e3b_13_e3b_16_the_slot_is_the_only_bind_added_and_each_job_gets_only_its_own`.
//!   What a job sees from inside (`/proc/self/mountinfo`, `EROFS`) is the
//!   host trial's half.
//! - E3b.38: `e3b_38_removed_member_slot_released_and_given_to_a_new_member`.
//! - E3b.29: `e3b_29_end_to_end_wipe_after_purge_with_planted_entries`,
//!   `e3b_29_rejoin_is_refused_until_the_wipe_is_done`,
//!   `e3b_29_a_wipe_is_refused_while_a_container_of_the_owner_exists`,
//!   `e3b_29_a_wipe_stopped_mid_way_completes_on_the_rerun`.
//!
//! Not reachable here: client exit 49 (`workspace_wipe_incomplete`). Every
//! reason a wipe blocks (`mount_point`, `mount_id_unavailable`,
//! `not_owned`, `changed`, `repair_unavailable`, `sync_failed`,
//! `io_error`) needs a second user, a mount or a failing disk, and no test
//! here has root. The walk's tests in `stratum-runner`, the controller's
//! `e3b_29_in_use_is_409_and_changes_nothing` and the client's own tests
//! cover it; the host trial plants a real mount.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use serde_json::{json, Value};

use crate::support::offline::{pod_entries, pod_files, purge};
use crate::support::work::{
    image_id, probe_manifest, JobImage, Part, WorkStack, SLOT_USABLE_BYTES,
};
use crate::support::{eventually, exit, wait_for_purge, Tenant, GRACE_ZERO};

/// How long a job, or a pass of the controller's 30 s slot tick, may take.
const JOB: Duration = Duration::from_secs(20);
const TICK: Duration = Duration::from_secs(60);

/// The size each slot must show: `limits.workspace_bytes_per_tenant`, just
/// under what a fake slot reports usable.
const MINIMUM: u64 = 1_073_741_824;

/// The node's settings: the minimum, and no wait before a purge.
const SETS: [&str; 2] = [GRACE_ZERO, "limits.workspace_bytes_per_tenant=1073741824"];

/// The client's exit codes of Step 3b-3 that these scenarios meet.
/// A refused consent. `workspace_unavailable` (exit 39) is what a create
/// answers when the node has no slot at all; at consent the client reports
/// the node's 409 under `consent_refused`.
const EXIT_CONSENT_REFUSED: i32 = 42;
const EXIT_RUNNER_UNAVAILABLE: i32 = 45;
const EXIT_WORKSPACE_PRESENT: i32 = 47;
const EXIT_WORKSPACE_IN_USE: i32 = 48;
const EXIT_WORKSPACE_MISMATCH: i32 = 50;

/// The entries `workspace-plant` makes in an empty slot, `planted` itself
/// included.
const PLANTED: u64 = 58;

/// A claimed node with the named slots, the probe as the job image, and
/// every slot listed `free` with the runner read: the first slot pass has
/// run, so a create with a workspace is no longer refused for want of slot
/// rows.
fn start(slots: &[&str]) -> WorkStack {
    start_with_clock(slots, None)
}

/// As [`start`], with `stratumd` on the file-backed test clock when given.
fn start_with_clock(slots: &[&str], clock: Option<&str>) -> WorkStack {
    let stack =
        WorkStack::fresh_with_slots(vec![JobImage::probe("probe", &[])], slots, &SETS, clock);
    eventually("every slot to be listed free", TICK, || {
        let list = slot_list(&stack);
        (list.len() == slots.len()
            && list
                .iter()
                .all(|slot| slot["state"] == "free" && !slot["runner"].is_null()))
        .then_some(())
    });
    stack
}

/// The probe's manifest with the most workspace a member may ask for.
fn workspace_manifest() -> Value {
    let mut manifest = probe_manifest("probe", &image_id("probe"));
    manifest["workspace"] = json!("write");
    manifest
}

/// `stratum workspace list`: every slot the node has recorded.
fn slot_list(stack: &WorkStack) -> Vec<Value> {
    stack.as_admin(&["--json", "workspace", "list"]).ok().json()["slots"]
        .as_array()
        .cloned()
        .unwrap_or_else(|| panic!("a slot list"))
}

/// The list entry of `slot`.
fn slot_entry(stack: &WorkStack, slot: &str) -> Value {
    slot_list(stack)
        .into_iter()
        .find(|entry| entry["slot"] == slot)
        .unwrap_or_else(|| panic!("slot {slot} is listed"))
}

/// Waits until `slot` is in `state` (the 30 s tick may be needed).
fn wait_state(stack: &WorkStack, slot: &str, state: &str) -> Value {
    eventually(&format!("{slot} to be {state}"), TICK, || {
        let entry = slot_entry(stack, slot);
        (entry["state"] == state).then_some(entry)
    })
}

/// The slot `owner` holds, from the list.
fn slot_of(stack: &WorkStack, owner: &Tenant) -> String {
    slot_list(stack)
        .into_iter()
        .find(|entry| entry["owner"] == owner.did.as_str())
        .unwrap_or_else(|| panic!("{} holds a slot", owner.name))["slot"]
        .as_str()
        .expect("a slot name")
        .to_owned()
}

/// Waits until the runner has been read since the controller started, so
/// an invitation is not answered 503 for want of marker evidence.
fn wait_runner_read(stack: &WorkStack) {
    eventually("the runner to be read", TICK, || {
        slot_list(stack)
            .iter()
            .all(|slot| !slot["runner"].is_null())
            .then_some(())
    });
}

/// `stratum app install --workspace <mode>`: the client's report.
fn install_with(stack: &WorkStack, tenant: &Tenant, app: &str, mode: &str) -> Value {
    stack.install(tenant, app, &["--workspace", mode])
}

/// The installation ID in an install report.
fn installation_of(report: &Value) -> String {
    report["installation"]
        .as_str()
        .unwrap_or_else(|| panic!("an installation ID: {report}"))
        .to_owned()
}

/// Runs the probe's `steps` as one job of `installation` for `period`: the
/// plan goes into the member's pod, the job runs it and ends its attempt
/// (a probe reports no result), and each step's outcome is read back from
/// the pod.
fn run_plan(
    stack: &WorkStack,
    tenant: &Tenant,
    installation: &str,
    period: u64,
    steps: &Value,
) -> Vec<Value> {
    stack
        .node
        .put(
            tenant,
            "reports-input/probe-plan.json",
            steps.to_string().as_bytes(),
        )
        .ok();
    stack.run_period(tenant, installation, period);
    let job = stack.wait_job(tenant, installation, period, JOB, |job| {
        job["state"] == "pending" && job["attempts"].as_u64().is_some_and(|n| n >= 1)
    });
    assert_eq!(job["exit_code"], 0, "the probe ran its plan: {job}");
    (0..steps.as_array().expect("steps").len())
        .map(|step| {
            let path = tenant.pod(&format!("probe/{installation}-{period}-{step}.json"));
            let bytes = stack
                .node
                .get(tenant, &path)
                .unwrap_or_else(|run| panic!("step {step}'s outcome: {run}"));
            serde_json::from_slice(&bytes).expect("an outcome is JSON")
        })
        .collect()
}

/// The names in `dir` (not following links), sorted.
fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap_or_else(|err| panic!("list {}: {err}", dir.display()))
        .flatten()
        .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
        .collect();
    names.sort();
    names
}

/// The creates of job containers (not the runner's wipe or check ones) that
/// mount a workspace, as `(slot directory, read-only)`.
fn job_workspace_mounts(stack: &WorkStack) -> Vec<(String, bool)> {
    stack
        .fake
        .creates()
        .iter()
        .filter(|create| create["Labels"]["org.stratum.role"].is_null())
        .flat_map(|create| {
            create["HostConfig"]["Mounts"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .filter(|mount| mount["Target"] == "/workspace")
        .map(|mount| {
            (
                mount["Source"].as_str().expect("a source").to_owned(),
                mount["ReadOnly"] == true,
            )
        })
        .collect()
}

/// E3b.28 end to end. Two members consent with a workspace. The size is
/// stated before consent (in the report and in the text the client
/// prints); each gets a different slot of the size the runner measured, and
/// a marker naming its own key and generation. A job of A writes into A's
/// slot, and a job of B lists B's: B sees none of A's file, and the engine
/// was told to mount each job's own slot only, B's read-only. The slot of A
/// is then "unmounted": it is quarantined with A's ownership kept, A's next
/// job fails `workspace_unavailable` and mounts nothing, `workspace
/// reinstate` is refused (exit 50) while it is still unmounted and accepted
/// once the mount is back, and the job after that runs.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario, read top to bottom: consent, mount, isolation, quarantine, reinstate"
)]
fn e3b_28_end_to_end_reserve_assign_mount_quarantine_and_reinstate() {
    let stack = start(&["slot0", "slot1"]);
    let app = stack.approve(&workspace_manifest());
    let a = stack.member("a", b"a's input");
    let b = stack.member("b", b"b's input");

    // The size before consent, and the slot after it.
    let report = install_with(&stack, &a, &app, "write");
    assert_eq!(report["workspace_min_usable_bytes"], MINIMUM, "{report}");
    assert!(
        report["workspace_statement"]
            .as_str()
            .is_some_and(|text| text.contains("not backed up")),
        "{report}"
    );
    assert_eq!(
        report["workspace"]["usable_bytes"], SLOT_USABLE_BYTES,
        "the measured size after consent: {report}"
    );
    let slot_a = report["workspace"]["slot"]
        .as_str()
        .expect("A's slot")
        .to_owned();
    let ia = installation_of(&report);

    let text = stack
        .as_member(
            &b,
            &["app", "install", &app, "--yes", "--workspace", "read"],
        )
        .ok();
    let said = text.text();
    let before = said
        .find(&format!("at least {MINIMUM} bytes usable"))
        .unwrap_or_else(|| panic!("the size is stated before consent: {said}"));
    let after = said
        .find("workspace slot")
        .unwrap_or_else(|| panic!("the slot is printed after consent: {said}"));
    assert!(before < after, "the size comes first: {said}");
    let slot_b = slot_of(&stack, &b);
    assert_ne!(slot_a, slot_b, "two members, two slots");
    let ib = {
        let listed = stack.as_member(&b, &["--json", "app", "list"]).ok().json();
        listed["installations"][0]["installation"]
            .as_str()
            .expect("B's installation")
            .to_owned()
    };

    // A marker for each, naming its holder.
    let workspace = stack.workspace();
    for (slot, tenant) in [(&slot_a, &a), (&slot_b, &b)] {
        let entry = slot_entry(&stack, slot);
        assert_eq!(entry["state"], "assigned", "{entry}");
        assert_eq!(entry["owner"], tenant.did.as_str(), "{entry}");
        assert_eq!(entry["usable_bytes"], SLOT_USABLE_BYTES, "{entry}");
        let marker = workspace
            .marker(slot)
            .unwrap_or_else(|| panic!("{slot} is marked"));
        assert_eq!(marker["owner"], tenant.pk.as_str(), "{marker}");
        assert_eq!(marker["generation"], entry["generation"], "{marker}");
        assert!(marker["wipe_begun_at"].is_null(), "{marker}");
    }
    let shown = stack.node.show(&a.did);
    assert_eq!(shown["workspace"]["slot"], slot_a.as_str(), "{shown}");
    assert_eq!(shown["workspace"]["state"], "assigned", "{shown}");

    // A writes; B lists: each sees its own slot only.
    let wrote = run_plan(
        &stack,
        &a,
        &ia,
        0,
        &json!([["workspace-write", "--name", "a.txt", "--body", "A's file"]]),
    );
    assert_eq!(wrote[0]["written"], true, "{}", wrote[0]);
    let listed_b = run_plan(&stack, &b, &ib, 0, &json!([["workspace-list"]]));
    assert_eq!(
        listed_b[0]["names"],
        json!([]),
        "B sees nothing of A's: {}",
        listed_b[0]
    );
    // A's first job waits for its retry (a probe reports no result), and
    // an installation takes no second job while one is in progress (Step
    // 4f), so A's later jobs are those of further installations of A's:
    // the slot is the member's, not the installation's.
    let ia_second = installation_of(&install_with(&stack, &a, &app, "write"));
    let ia_third = installation_of(&install_with(&stack, &a, &app, "write"));
    let listed_a = run_plan(&stack, &a, &ia_second, 0, &json!([["workspace-list"]]));
    assert_eq!(listed_a[0]["names"], json!(["a.txt"]), "{}", listed_a[0]);
    assert_eq!(names_in(&workspace.slot_dir(&slot_a)), ["a.txt"]);
    assert!(
        names_in(&workspace.slot_dir(&slot_b)).is_empty(),
        "B's slot is untouched"
    );

    // The engine was told to mount each job's own slot, B's read-only.
    let mounts = job_workspace_mounts(&stack);
    // (A job the probe's exit code sends back for a retry after 30 s may
    // have been created again under load, so this is "every", not a count.)
    let of = |slot: &str| -> Vec<bool> {
        mounts
            .iter()
            .filter(|(source, _)| source.ends_with(&format!("/{slot}")))
            .map(|(_, read_only)| *read_only)
            .collect()
    };
    let (mine, theirs) = (of(&slot_a), of(&slot_b));
    assert!(
        !mine.is_empty() && mine.iter().all(|read_only| !read_only),
        "A's jobs mount A's slot read-write: {mounts:?}"
    );
    assert!(
        !theirs.is_empty() && theirs.iter().all(|read_only| *read_only),
        "B's job mounts B's slot read-only: {mounts:?}"
    );
    assert_eq!(
        mine.len() + theirs.len(),
        mounts.len(),
        "no job mounted another slot: {mounts:?}"
    );

    // An unmounted slot is quarantined with its owner kept, and mounted
    // into nobody.
    workspace.set_fact(&slot_a, "mount_point", json!(false));
    let before_mounts = job_workspace_mounts(&stack).len();
    stack.run_period(&a, &ia_third, 0);
    let failed = stack.wait_job(&a, &ia_third, 0, JOB, |job| job["state"] == "failed");
    assert_eq!(failed["outcome"], "workspace_unavailable", "{failed}");
    assert_eq!(
        job_workspace_mounts(&stack).len(),
        before_mounts,
        "nothing was mounted"
    );
    let held = wait_state(&stack, &slot_a, "quarantined");
    assert_eq!(held["owner"], a.did.as_str(), "the owner is kept: {held}");
    assert_eq!(held["quarantine"]["cause"], "not_mounted", "{held}");
    assert_eq!(stack.node.show(&a.did)["workspace"]["state"], "quarantined");
    assert_eq!(
        workspace.marker(&slot_a).expect("the marker stays")["owner"],
        a.pk.as_str(),
        "nothing was deleted"
    );

    // Reinstate is refused while the fault stands, and accepted after.
    let refused = stack.as_admin(&["--json", "workspace", "reinstate", &slot_a, "--yes"]);
    assert_eq!(refused.code, EXIT_WORKSPACE_MISMATCH, "{refused}");
    assert_eq!(refused.error_code(), "workspace_mismatch", "{refused}");
    assert_eq!(slot_entry(&stack, &slot_a)["state"], "quarantined");
    workspace.set_fact(&slot_a, "mount_point", json!(true));
    let done = stack
        .as_admin(&["--json", "workspace", "reinstate", &slot_a, "--yes"])
        .ok()
        .json();
    assert_eq!(done["state"], "assigned", "{done}");
    assert_eq!(slot_entry(&stack, &slot_a)["state"], "assigned");
    let again = run_plan(&stack, &a, &ia_third, 1, &json!([["workspace-list"]]));
    assert_eq!(
        again[0]["names"],
        json!(["a.txt"]),
        "A's file is still there: {}",
        again[0]
    );
    assert_eq!(
        stack.audited("workspace.reinstated", &slot_a),
        1,
        "{:?}",
        stack.audit()
    );
}

/// E3b.28: with every slot taken, a second member's consent is 409
/// `workspace_unavailable` (exit 39) and stores nothing: the slot is still
/// the first member's, the second member's installation is still waiting
/// for consent, and neither a reservation nor a consent was audited for it.
#[test]
fn e3b_28_consent_with_no_free_slot_is_409_and_stores_nothing() {
    let stack = start(&["slot0"]);
    let app = stack.approve(&workspace_manifest());
    let a = stack.member("a", b"a's input");
    let b = stack.member("b", b"b's input");
    let report = install_with(&stack, &a, &app, "write");
    assert_eq!(report["workspace"]["slot"], "slot0", "{report}");
    let consents_before = stack
        .audit()
        .iter()
        .filter(|(name, _)| name == "consent.recorded")
        .count();
    let reserved_before = stack
        .audit()
        .iter()
        .filter(|(name, _)| name == "workspace.reserved")
        .count();

    let refused = stack.as_member(
        &b,
        &[
            "--json",
            "app",
            "install",
            &app,
            "--yes",
            "--workspace",
            "write",
        ],
    );
    assert_eq!(refused.code, EXIT_CONSENT_REFUSED, "{refused}");
    assert_eq!(refused.error_code(), "consent_refused", "{refused}");
    assert!(
        refused.text().contains("workspace_unavailable"),
        "the refusal names the node's reason: {refused}"
    );
    assert!(
        refused.text().contains("was removed"),
        "what the run wrote was removed: {refused}"
    );

    let entry = slot_entry(&stack, "slot0");
    assert_eq!(
        entry["owner"],
        a.did.as_str(),
        "the slot is still A's: {entry}"
    );
    assert_eq!(entry["state"], "assigned", "{entry}");
    assert_eq!(
        stack.workspace().marker("slot0").expect("A's marker")["owner"],
        a.pk.as_str()
    );
    assert!(stack.node.show(&b.did)["workspace"].is_null());
    let audit = stack.audit();
    assert_eq!(
        audit
            .iter()
            .filter(|(name, _)| name == "consent.recorded")
            .count(),
        consents_before,
        "no consent was recorded for B"
    );
    assert_eq!(
        audit
            .iter()
            .filter(|(name, _)| name == "workspace.reserved")
            .count(),
        reserved_before,
        "no slot was reserved for B"
    );
    let installations = stack.as_admin(&["--json", "installations"]).ok().json();
    let active = installations["installations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|entry| entry["owner"] == b.did.as_str() && entry["state"] == "active")
        .count();
    assert_eq!(active, 0, "B has no active installation: {installations}");
}

/// E3b.28: a job of an installation with a workspace reads back a file an
/// earlier job of the same installation wrote: the workspace outlives the
/// job.
#[test]
fn e3b_28_a_job_reads_back_what_an_earlier_job_wrote() {
    let stack = start(&["slot0"]);
    let app = stack.approve(&workspace_manifest());
    let a = stack.member("a", b"a's input");
    let ia = installation_of(&install_with(&stack, &a, &app, "write"));

    let first = run_plan(
        &stack,
        &a,
        &ia,
        0,
        &json!([
            ["workspace-read", "--name", "keep/note.txt"],
            [
                "workspace-write",
                "--name",
                "keep/note.txt",
                "--body",
                "written by period 0"
            ]
        ]),
    );
    assert_eq!(first[0]["read"], false, "nothing there yet: {}", first[0]);
    assert_eq!(first[1]["written"], true, "{}", first[1]);

    // The first job waits for its retry (a probe reports no result), and an
    // installation takes no second job while one is in progress (Step 4f):
    // the later job is that of a second installation of the same member,
    // which mounts the same slot.
    let later = installation_of(&install_with(&stack, &a, &app, "write"));
    let second = run_plan(
        &stack,
        &a,
        &later,
        0,
        &json!([["workspace-read", "--name", "keep/note.txt"]]),
    );
    assert_eq!(second[0]["read"], true, "{}", second[0]);
    assert_eq!(second[0]["body"], "written by period 0", "{}", second[0]);
}

/// E3b.13 and E3b.16 rerun with a slot, against the recorded creates (the
/// part that runs here; plan §7). Each create the runner sent the engine
/// holds the lease directory (read-only) and the slot as its only mounts,
/// the slot read-write for `write` and read-only for `read`, and the same
/// fixed profile as ever: no `Binds`, not privileged, no network, a
/// read-only root. A job of an installation with no workspace gets the
/// lease directory alone. Each job's lease directory is its own lease's,
/// and the slot is its installation's owner's slot: no create mounts
/// another job's lease directory or another member's slot.
#[test]
fn e3b_13_e3b_16_the_slot_is_the_only_bind_added_and_each_job_gets_only_its_own() {
    let stack = start(&["slot0", "slot1"]);
    let app = stack.approve(&workspace_manifest());
    let a = stack.member("a", b"a's input");
    let b = stack.member("b", b"b's input");
    let c = stack.member("c", b"c's input");
    let ia = installation_of(&install_with(&stack, &a, &app, "write"));
    let ib = installation_of(&install_with(&stack, &b, &app, "read"));
    let ic = installation_of(&stack.install(&c, &app, &[]));
    for (tenant, installation) in [(&a, &ia), (&b, &ib), (&c, &ic)] {
        run_plan(
            &stack,
            tenant,
            installation,
            0,
            &json!([["workspace-list"]]),
        );
    }

    let creates: Vec<Value> = stack
        .fake
        .creates()
        .into_iter()
        .filter(|create| create["Labels"]["org.stratum.role"].is_null())
        .collect();
    // What each installation's jobs were given: its slot's `ReadOnly`, or
    // nothing. (A job can be created again after its 30 s backoff when the
    // machine is slow, so this is per installation, not a count of jobs.)
    let owners_slot: BTreeMap<&str, Option<String>> = BTreeMap::from([
        (ia.as_str(), Some(slot_of(&stack, &a))),
        (ib.as_str(), Some(slot_of(&stack, &b))),
        (ic.as_str(), None),
    ]);
    let mut given: BTreeMap<String, Vec<Option<bool>>> = BTreeMap::default();
    for create in &creates {
        let host = &create["HostConfig"];
        let mounts = host["Mounts"].as_array().expect("mounts");
        let lease = mounts
            .iter()
            .filter(|mount| mount["Target"] == "/run/stratum")
            .collect::<Vec<_>>();
        assert_eq!(lease.len(), 1, "one lease directory: {create}");
        assert_eq!(lease[0]["ReadOnly"], true, "{create}");
        let own_lease = create["Labels"]["org.stratum.lease"]
            .as_str()
            .unwrap_or_else(|| panic!("a lease label: {create}"));
        assert!(
            lease[0]["Source"]
                .as_str()
                .is_some_and(|source| source.ends_with(&format!("/{own_lease}"))),
            "the job mounts its own lease directory: {create}"
        );
        let slot: Vec<&Value> = mounts
            .iter()
            .filter(|mount| mount["Target"] == "/workspace")
            .collect();
        assert_eq!(
            mounts.len(),
            1 + slot.len(),
            "the slot is the only mount added: {create}"
        );
        assert!(
            host["Binds"].as_array().is_none_or(Vec::is_empty),
            "no `Binds`: {create}"
        );
        assert_eq!(host["Privileged"], false, "{create}");
        assert_eq!(host["NetworkMode"], "none", "{create}");
        assert_eq!(host["ReadonlyRootfs"], true, "{create}");
        let installation = create["Labels"]["org.stratum.installation"]
            .as_str()
            .unwrap_or_else(|| panic!("an installation label: {create}"));
        given
            .entry(installation.to_owned())
            .or_default()
            .push(slot.first().map(|mount| mount["ReadOnly"] == true));
        let own_slot = owners_slot
            .get(installation)
            .unwrap_or_else(|| panic!("an installation of this test: {create}"));
        match (slot.first(), own_slot) {
            (None, None) => {}
            (Some(mount), Some(own)) => assert!(
                mount["Source"]
                    .as_str()
                    .is_some_and(|source| source.ends_with(&format!("/{own}"))),
                "the job mounts its owner's slot {own} and no other: {create}"
            ),
            (mounted, expected) => {
                panic!("mounted {mounted:?} where {expected:?} was expected: {create}")
            }
        }
    }
    assert_eq!(given.len(), 3, "a job for each installation: {given:?}");
    for (installation, expected) in [(&ia, Some(false)), (&ib, Some(true)), (&ic, None)] {
        let seen = given.get(installation.as_str()).expect("its jobs");
        assert!(
            seen.iter().all(|got| *got == expected),
            "{installation}: no workspace gets no slot, write is read-write, read is \
             read-only: {seen:?}"
        );
    }
}

/// What a scenario that wipes needs: a node with one slot, a member `b`
/// holding it in write mode with the probe's planted entries in it, and the
/// slot's name.
struct Planted {
    stack: WorkStack,
    app: String,
    b: Tenant,
    slot: String,
}

/// A node with `slot0`, B admitted, installed with a write workspace and
/// `workspace-plant` run into the empty slot: 58 entries, among them a
/// link to a file outside the slot, directories and a file with no
/// permissions at all, and a chain 50 deep.
fn planted() -> Planted {
    let stack = start_with_clock(&["slot0"], Some("real 0"));
    let app = stack.approve(&workspace_manifest());
    let b = stack.member("b", b"b's input");
    let report = install_with(&stack, &b, &app, "write");
    let slot = report["workspace"]["slot"]
        .as_str()
        .expect("B's slot")
        .to_owned();
    let planted = run_plan(
        &stack,
        &b,
        &installation_of(&report),
        0,
        &json!([["workspace-plant"]]),
    );
    assert_eq!(planted[0]["entries"], PLANTED, "{}", planted[0]);
    assert!(
        stack.workspace().slot_dir(&slot).join("planted").is_dir(),
        "the entries are in the slot"
    );
    Planted {
        stack,
        app,
        b,
        slot,
    }
}

impl Planted {
    /// Suspends, removes (no archive, no grace) and purges B, with the
    /// controller stopped for the purge and started again, and waits until
    /// the slot waits for its wipe.
    fn retire_and_purge(&mut self) {
        let not_before = self.retire();
        self.purge_removed(not_before);
    }

    /// Suspends B (waiting out the enforcement) and removes it without an
    /// archive; the time after which it may be purged.
    fn retire(&mut self) -> u64 {
        let did = self.b.did.clone();
        // B's jobs have run, so the suspension settles only once the test
        // clock has crossed the 310 s post-start fallback (as in 3b-2).
        self.stack
            .as_admin(&["--json", "member", "suspend", &did, "--yes"])
            .ok();
        self.stack.set_clock("real 315");
        eventually("B's suspension to be enforced", TICK, || {
            let view = self.stack.node.show(&did);
            (view["authorisation"] == "enforced" && view["keys"] == "disabled").then_some(())
        });
        let removed = self
            .stack
            .node
            .member_action("remove", &did, &["--no-archive"])
            .ok();
        removed.json()["purge_not_before"]
            .as_u64()
            .expect("purge_not_before")
    }

    /// Purges the removed B with the controller stopped, starts the
    /// controller again and waits until its slot waits for the wipe.
    fn purge_removed(&mut self, not_before: u64) {
        let did = self.b.did.clone();
        self.stack.stop(Part::Controller);
        wait_for_purge(not_before);
        purge(&self.stack.node.dirs, &did).ok();
        self.stack.set_clock("real 0");
        self.stack.start(Part::Controller);
        wait_runner_read(&self.stack);
        let entry = wait_state(&self.stack, &self.slot, "wipe_pending");
        assert_eq!(entry["owner"], did.as_str(), "{entry}");
    }

    /// `stratum member wipe-workspace <did> --yes`.
    fn wipe(&self) -> crate::support::stack::Run {
        self.stack
            .as_admin(&["--json", "member", "wipe-workspace", &self.b.did, "--yes"])
    }

    /// `stratum invite create <did>`.
    fn invite(&self) -> crate::support::stack::Run {
        self.stack
            .as_admin(&["--json", "invite", "create", &self.b.did])
    }
}

/// E3b.29 end to end. B's slot holds the probe's 58 planted entries. B is
/// suspended, removed and purged: the slot is `wipe_pending` and keeps its
/// marker, and an invitation for B's key is refused `workspace_present`
/// (exit 47). `member wipe-workspace` empties the slot and reports 58
/// entries; the slot is then `free` with no marker and nothing in it, the
/// planted link's target outside the slot is intact, and the key is
/// accepted again.
#[test]
fn e3b_29_end_to_end_wipe_after_purge_with_planted_entries() {
    let mut scene = planted();
    let workspace = scene.stack.workspace();
    let marker = workspace.marker(&scene.slot).expect("B's marker");
    assert_eq!(marker["owner"], scene.b.pk.as_str(), "{marker}");

    // Before the purge the pod data is what stops an invitation, not the slot.
    let not_before = scene.retire();
    let early = scene.invite().code(exit::POD_DATA_PRESENT);
    assert!(early.text().contains("pod_data_present"), "{early}");
    assert_eq!(
        slot_entry(&scene.stack, &scene.slot)["state"],
        "assigned",
        "removal alone leaves the slot assigned"
    );

    scene.purge_removed(not_before);
    let pending = slot_entry(&scene.stack, &scene.slot);
    assert_eq!(pending["state"], "wipe_pending", "{pending}");
    assert!(
        scene.stack.workspace().marker(&scene.slot).is_some(),
        "the marker waits for the wipe"
    );
    assert!(
        !names_in(&scene.stack.workspace().slot_dir(&scene.slot)).is_empty(),
        "a purge deletes nothing in a slot"
    );

    let refused = scene.invite();
    assert_eq!(refused.code, EXIT_WORKSPACE_PRESENT, "{refused}");
    assert_eq!(refused.error_code(), "workspace_present", "{refused}");

    let wiped = scene.wipe().ok().json();
    assert_eq!(wiped["slot"], scene.slot.as_str(), "{wiped}");
    assert_eq!(wiped["entries_removed"], PLANTED, "{wiped}");

    let workspace = scene.stack.workspace();
    let free = slot_entry(&scene.stack, &scene.slot);
    assert_eq!(free["state"], "free", "{free}");
    assert!(
        free["owner"].is_null() && !free["wipe_begun"].as_bool().unwrap_or(true),
        "{free}"
    );
    assert!(
        workspace.marker(&scene.slot).is_none(),
        "the marker is gone"
    );
    assert!(
        names_in(&workspace.slot_dir(&scene.slot)).is_empty(),
        "the slot is empty"
    );
    assert!(
        Path::new("/etc/hostname").exists(),
        "the link's target outside the slot is intact"
    );
    assert_eq!(scene.stack.audited("workspace.wipe.done", &scene.slot), 1);
    assert_eq!(scene.stack.audited("workspace.wipe.begun", &scene.slot), 1);

    // Nothing waits for a wipe now: a second request is refused, not run.
    let again = scene.wipe();
    assert_eq!(again.code, exit::CONFLICT, "{again}");
    assert_eq!(again.error_code(), "conflict", "{again}");

    scene.stack.node.admit(&scene.b);
}

/// E3b.38 end to end. B holds `slot0` with the probe's 58 planted entries,
/// is suspended and removed, and the administrator releases the slot while
/// the grace is still running. The release wipes in the same request (58
/// entries), the slot is `free` with no marker and nothing in it, the audit
/// has `workspace.released`, `workspace.wipe.begun` and `workspace.wipe.done`
/// for it and no purge record, and the public configuration hash is
/// unchanged. B's pod is byte for byte what it was, the member is still
/// `removed` with the same purge time, and B's key is still refused
/// `pod_data_present`. A new member C then installs with a workspace and is
/// given the same slot, empty, with a marker naming C. A purge of B later
/// moves no slot: C's stays `assigned`.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario from removal to the later purge, each step asserted"
)]
fn e3b_38_removed_member_slot_released_and_given_to_a_new_member() {
    let mut scene = planted();
    let pk = scene.b.pk.clone();
    let did = scene.b.did.clone();
    // `status` exits 4 when a part of the stack is not ready; the hash is
    // in its answer either way.
    let hash_of = |stack: &WorkStack| {
        stack.as_admin(&["--json", "status"]).json()["public_config_hash"].clone()
    };
    let hash_before = hash_of(&scene.stack);
    assert!(hash_before.is_string(), "the node states its hash");
    let pod_before = pod_files(&scene.stack.node.dirs.pods, &pk);
    assert!(!pod_before.is_empty(), "B's pod holds files");

    // A member that has not left is refused, and nothing is touched.
    let early = scene
        .stack
        .as_admin(&["--json", "member", "release-workspace", &did, "--yes"]);
    assert_ne!(early.code, 0, "an active member: {early}");
    assert_eq!(
        slot_entry(&scene.stack, &scene.slot)["state"],
        "assigned",
        "the slot is untouched"
    );
    let not_before = scene.retire();
    assert_eq!(
        slot_entry(&scene.stack, &scene.slot)["state"],
        "assigned",
        "removal alone leaves the slot assigned"
    );
    let removed_before = scene.stack.node.show(&did);
    assert_eq!(removed_before["state"], "removed", "{removed_before}");

    let released = scene
        .stack
        .as_admin(&[
            "--json",
            "member",
            "release-workspace",
            &did,
            "--yes",
            "--reason",
            "end to end",
        ])
        .ok()
        .json();
    assert_eq!(released["slot"], scene.slot.as_str(), "{released}");
    assert_eq!(released["entries_removed"], PLANTED, "{released}");

    let workspace = scene.stack.workspace();
    let free = slot_entry(&scene.stack, &scene.slot);
    assert_eq!(free["state"], "free", "{free}");
    assert!(free["owner"].is_null(), "{free}");
    assert!(workspace.marker(&scene.slot).is_none(), "no marker");
    assert!(
        names_in(&workspace.slot_dir(&scene.slot)).is_empty(),
        "the slot is empty"
    );
    for action in [
        "workspace.released",
        "workspace.wipe.begun",
        "workspace.wipe.done",
    ] {
        assert_eq!(scene.stack.audited(action, &scene.slot), 1, "{action}");
    }
    assert_eq!(
        scene.stack.audited("workspace.wipe_pending", &scene.slot),
        0,
        "no purge moved it"
    );
    assert_eq!(
        hash_of(&scene.stack),
        hash_before,
        "the public configuration"
    );

    // B's pod and membership are untouched, and the key is still refused.
    assert_eq!(
        pod_files(&scene.stack.node.dirs.pods, &pk),
        pod_before,
        "B's pod is byte for byte what it was"
    );
    let removed_after = scene.stack.node.show(&did);
    assert_eq!(removed_after["state"], "removed", "{removed_after}");
    assert_eq!(
        removed_after["purge_not_before"], removed_before["purge_not_before"],
        "the purge time"
    );
    let early = scene.invite().code(exit::POD_DATA_PRESENT);
    assert!(early.text().contains("pod_data_present"), "{early}");

    // The slot goes to a new member, empty.
    let c = scene.stack.member("c", b"c's input");
    let report = install_with(&scene.stack, &c, &scene.app, "write");
    assert_eq!(
        report["workspace"]["slot"],
        scene.slot.as_str(),
        "C is given the released slot: {report}"
    );
    let marker = scene
        .stack
        .workspace()
        .marker(&scene.slot)
        .expect("C's marker");
    assert_eq!(marker["owner"], c.pk.as_str(), "{marker}");
    assert!(
        names_in(&scene.stack.workspace().slot_dir(&scene.slot)).is_empty(),
        "C finds the slot empty"
    );
    assert_eq!(slot_of(&scene.stack, &c), scene.slot);

    // The purge comes later, as it always did, and moves no slot.
    scene.stack.stop(Part::Controller);
    wait_for_purge(not_before);
    purge(&scene.stack.node.dirs, &did).ok();
    assert!(
        pod_entries(&scene.stack.node.dirs.pods, &pk).is_empty(),
        "B's pod data is purged"
    );
    scene.stack.set_clock("real 0");
    scene.stack.start(Part::Controller);
    wait_runner_read(&scene.stack);
    let held = slot_entry(&scene.stack, &scene.slot);
    assert_eq!(held["state"], "assigned", "{held}");
    assert_eq!(held["owner"], c.did.as_str(), "{held}");
    assert_eq!(
        scene.stack.audited("workspace.wipe_pending", &scene.slot),
        0,
        "the purge moved nothing"
    );
}

/// E3b.29: a key whose slot has not been wiped cannot be admitted again,
/// at each point before the wipe is done: after the purge, and after the
/// wipe was begun (and refused in use). Once the wipe is done, an
/// invitation is issued and redeemed, and the new member holds a slot of
/// its own.
#[test]
fn e3b_29_rejoin_is_refused_until_the_wipe_is_done() {
    let mut scene = planted();
    scene.retire_and_purge();
    let first = scene.invite();
    assert_eq!(first.code, EXIT_WORKSPACE_PRESENT, "{first}");

    // A container of B's, in any state, stops the wipe at the runner.
    let create = scene
        .stack
        .fake
        .creates()
        .into_iter()
        .next()
        .expect("a job was created");
    let node_label = create["Labels"]["org.stratum.node"].clone();
    let (status, made) = scene
        .stack
        .fake
        .call(
            "POST",
            "/v1.47/containers/create?name=stratum-e2e-leftover&platform=",
            Some(&json!({
                "Image": image_id("probe"),
                "Labels": { "org.stratum.node": node_label, "org.stratum.owner": scene.b.pk },
                "HostConfig": {},
            })),
        )
        .expect("the engine answers");
    assert_eq!(status, 201, "{made}");
    let refused = scene.wipe();
    assert_eq!(refused.code, EXIT_WORKSPACE_IN_USE, "{refused}");
    let begun = slot_entry(&scene.stack, &scene.slot);
    assert_eq!(
        begun["wipe_begun"], true,
        "intent is recorded first: {begun}"
    );
    assert_eq!(begun["state"], "wipe_pending", "{begun}");
    let still = scene.invite();
    assert_eq!(still.code, EXIT_WORKSPACE_PRESENT, "{still}");

    let (status, _) = scene
        .stack
        .fake
        .call(
            "DELETE",
            "/v1.47/containers/stratum-e2e-leftover?force=true",
            None,
        )
        .expect("the engine answers");
    assert_eq!(status, 204);
    scene.wipe().ok();
    wait_state(&scene.stack, &scene.slot, "free");

    scene.stack.node.admit(&scene.b);
    let rejoined = scene.stack.node.show(&scene.b.did);
    assert_eq!(rejoined["state"], "active", "{rejoined}");
}

/// E3b.29: a wipe is refused `workspace_in_use` (exit 48) while any
/// container of the owner exists, even one that never started and is not a
/// job of any lease (so the controller does not reap it), and nothing in
/// the slot is touched; once it is gone the same request wipes.
#[test]
fn e3b_29_a_wipe_is_refused_while_a_container_of_the_owner_exists() {
    let mut scene = planted();
    scene.retire_and_purge();
    let create = scene
        .stack
        .fake
        .creates()
        .into_iter()
        .next()
        .expect("a job was created");
    let node_label = create["Labels"]["org.stratum.node"].clone();
    let before = names_in(&scene.stack.workspace().slot_dir(&scene.slot));
    scene
        .stack
        .fake
        .call(
            "POST",
            "/v1.47/containers/create?name=stratum-e2e-exited&platform=",
            Some(&json!({
                "Image": image_id("probe"),
                "Labels": { "org.stratum.node": node_label, "org.stratum.owner": scene.b.pk },
                "HostConfig": {},
            })),
        )
        .expect("the engine answers");

    let refused = scene.wipe();
    assert_eq!(refused.code, EXIT_WORKSPACE_IN_USE, "{refused}");
    assert_eq!(refused.error_code(), "workspace_in_use", "{refused}");
    assert_eq!(
        names_in(&scene.stack.workspace().slot_dir(&scene.slot)),
        before,
        "nothing was deleted"
    );
    assert!(
        scene
            .stack
            .fake
            .containers()
            .iter()
            .any(|container| container["name"] == "stratum-e2e-exited"),
        "the container was left alone"
    );
    assert_eq!(
        slot_entry(&scene.stack, &scene.slot)["state"],
        "wipe_pending"
    );

    scene
        .stack
        .fake
        .call(
            "DELETE",
            "/v1.47/containers/stratum-e2e-exited?force=true",
            None,
        )
        .expect("the engine answers");
    let wiped = scene.wipe().ok().json();
    assert_eq!(wiped["entries_removed"], PLANTED, "{wiped}");
}

/// E3b.29: a wipe whose container is killed part way (the fake's stop hook:
/// exit 137 after two removals, no report) is answered 503
/// `runner_unavailable` (exit 45), leaves the slot `wipe_pending` with the
/// wipe begun, some entries gone and some left, the marker in place, and an
/// invitation still refused. The same request again finishes: the slot is
/// `free`, empty and unmarked, and the entries it reports are only those
/// the finishing run removed.
#[test]
fn e3b_29_a_wipe_stopped_mid_way_completes_on_the_rerun() {
    let mut scene = planted();
    scene.retire_and_purge();
    scene
        .stack
        .fake
        .inject_env("-wipe-", &["STRATUM_WIPE_STOP_AFTER=2"]);

    let stopped = scene.wipe();
    assert_eq!(stopped.code, EXIT_RUNNER_UNAVAILABLE, "{stopped}");
    let entry = slot_entry(&scene.stack, &scene.slot);
    assert_eq!(entry["state"], "wipe_pending", "{entry}");
    assert_eq!(entry["wipe_begun"], true, "{entry}");
    let marker = scene
        .stack
        .workspace()
        .marker(&scene.slot)
        .expect("the marker stays");
    assert!(
        !marker["wipe_begun_at"].is_null(),
        "the marker records the wipe: {marker}"
    );
    assert!(
        !names_in(&scene.stack.workspace().slot_dir(&scene.slot)).is_empty(),
        "entries are left"
    );
    let invited = scene.invite();
    assert_eq!(invited.code, EXIT_WORKSPACE_PRESENT, "{invited}");

    let wiped = scene.wipe().ok().json();
    let removed = wiped["entries_removed"].as_u64().expect("a count");
    assert!(
        (1..PLANTED).contains(&removed),
        "only the finishing run's removals are counted: {wiped}"
    );
    assert_eq!(removed, PLANTED - 2, "the stopped run removed two: {wiped}");
    let free = slot_entry(&scene.stack, &scene.slot);
    assert_eq!(free["state"], "free", "{free}");
    assert!(scene.stack.workspace().marker(&scene.slot).is_none());
    assert!(
        names_in(&scene.stack.workspace().slot_dir(&scene.slot)).is_empty(),
        "the slot is empty"
    );
    scene.stack.node.admit(&scene.b);
}
