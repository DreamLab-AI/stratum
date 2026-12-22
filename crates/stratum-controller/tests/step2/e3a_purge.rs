//! Step 3a: `stratumd purge` and re-admission after it (E3a.18, E3a.19,
//! E3a.20).

use std::ops::ControlFlow;
use std::path::Path;
use std::time::Duration;

use serde_json::json;
use stratum_controller::{BootError, ManualClock, PurgeError, PurgeRun, PurgeStage, RestoreError};
use stratum_node_core::{DidNostr, UnixTime};
use stratum_store::Actor;

use crate::common::{
    active, admin, bind, invitation, invite, redeem_req, stranger, tenant_a, tenant_b,
    wait_for_state, Node, PodStandIn, Start, Volume, T0,
};
use crate::e3a::{act, pod_dir, remove, show, snapshot, suspend, Basis};

/// When the removal in [`removed`] makes purge allowed: the 120 s floor.
const PURGE_AT: u64 = T0 + 120;

/// A node whose member A was suspended and removed without an archive,
/// with B active; A has nested data and metadata siblings, and two
/// entries whose names start with A's key belong to nobody. Grace is
/// `grace_days`; the node is still running.
pub(crate) fn removed(grace_days: u64) -> (Volume, PodStandIn, Node) {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod).run();
    bind(
        &node,
        &volume,
        &[json!({"path": "membership.removal_grace_days", "value": grace_days})],
    );
    active(&node, &tenant_a());
    active(&node, &tenant_b());
    let a = tenant_a().public();
    let pk = a.to_hex();
    let pods = volume.pods.join("pods");
    let dir = pod_dir(&volume.pods, &a);
    std::fs::create_dir_all(dir.join("photos").join("2026")).expect("nested");
    std::fs::write(dir.join("photos").join("2026").join("a.jpg"), b"jpeg").expect("file");
    std::fs::write(dir.join("card"), b"card").expect("file");
    std::fs::write(pods.join(format!("{pk}.meta.json")), b"{}").expect("meta");
    // What the pod server leaves if it is killed while it writes `<pk>.acl`.
    std::fs::write(pods.join(leftover(&pk)), b"half an acl").expect("leftover");
    std::fs::create_dir(pods.join(format!("{pk}x"))).expect("neighbour dir");
    std::fs::write(pods.join(format!("{pk}x")).join("keep"), b"not a's").expect("neighbour");
    std::fs::write(pods.join(format!("{pk}0.acl")), b"not a's either").expect("neighbour file");
    std::fs::write(
        pod_dir(&volume.pods, &tenant_b().public()).join("b.txt"),
        b"b's",
    )
    .expect("b");
    suspend(&node, &tenant_a());
    let removed = remove(&node, &tenant_a(), Basis::Waive);
    assert_eq!(removed.status, 200, "remove: {}", removed.text());
    (volume, pod, node)
}

/// The temporary file of an interrupted write of `<pk>.acl`.
fn leftover(pk: &str) -> String {
    format!(".{pk}.acl.solid-pod-tmp-6f9619ff-8b86-4d01-b42d-00cf4fc964ff")
}

/// Everything under the pod data root except A's own entries.
fn others(volume: &Volume, a: &DidNostr) -> Vec<(String, String)> {
    let pk = a.to_hex();
    snapshot(&volume.pods)
        .into_iter()
        .filter(|(path, _)| {
            let rest = path
                .strip_prefix("pods/")
                .or_else(|| path.strip_prefix(".server/pod-owners/"))
                .unwrap_or(path);
            !(rest == pk
                || rest == leftover(&pk)
                || rest.starts_with(&format!("{pk}/"))
                || rest.starts_with(&format!("{pk}.")))
        })
        .collect()
}

/// Every path under A's pod data, with each file's SHA-256.
fn mine(volume: &Volume, a: &DidNostr) -> Vec<(String, String)> {
    let theirs = others(volume, a);
    snapshot(&volume.pods)
        .into_iter()
        .filter(|entry| !theirs.contains(entry))
        .collect()
}

/// A's entries in `pods/`.
fn entries_of(volume: &Volume, a: &DidNostr) -> Vec<String> {
    let pk = a.to_hex();
    crate::common::listing(&volume.pods.join("pods"))
        .into_iter()
        .filter(|name| name == &pk || name.starts_with(&format!("{pk}.")))
        .collect()
}

/// The purge records in the audit trail: action and outcome.
fn purge_records(state: &Path) -> Vec<(String, Actor)> {
    let store = stratum_store::Store::open(state.join("stratum.db")).expect("store");
    store
        .audit_entries(0, 100_000)
        .expect("entries")
        .iter()
        .map(|e| (e.record().action().to_owned(), e.record().actor()))
        .filter(|(action, _)| action.starts_with("purge."))
        .collect()
}

fn at(secs: u64) -> UnixTime {
    UnixTime::from_secs(secs)
}

/// E3a.18 and E3a.19: purge deletes exactly the removed key's pod data,
/// directory and metadata siblings, and nothing of B's or of entries whose
/// names merely start with the key; it audits `purge.begun` and
/// `purge.done` and says what it rests on first. Until it runs, the data
/// is intact after the grace has passed.
#[test]
fn e3a_18_purge_deletes_exactly_that_key() {
    let (volume, _pod, node) = removed(0);
    let a = tenant_a().public();
    let pk = a.to_hex();
    let a_before = mine(&volume, &a);
    assert!(
        a_before.iter().any(|(path, _)| path.ends_with("a.jpg")),
        "the snapshot reaches nested files: {a_before:?}"
    );
    node.clock.advance(400);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        mine(&volume, &a),
        a_before,
        "E3a.19 (review R52): every file of A's, nested ones included, is intact after the grace, no purge run"
    );
    node.stop();
    let before = others(&volume, &a);

    let run = PurgeRun::begin(&volume.state, &volume.pods, &a, at(PURGE_AT)).expect("begin");
    assert!(!run.is_resumed(), "a fresh purge");
    assert_eq!(run.generation(), 1, "generation");
    assert_eq!(
        run.basis().to_string(),
        format!("archive waived by {}", admin().public()),
        "basis"
    );
    let report = run.finish(at(PURGE_AT)).expect("finish");
    assert_eq!(
        report.deleted,
        [
            leftover(&pk),
            pk.clone(),
            format!("{pk}.acl"),
            format!("{pk}.meta.json")
        ],
        "deleted"
    );
    assert!(entries_of(&volume, &a).is_empty(), "nothing of A's remains");
    assert_eq!(mine(&volume, &a), [], "the owner record included");
    assert_eq!(others(&volume, &a), before, "everything else untouched");
    assert_eq!(
        purge_records(&volume.state),
        [
            ("purge.begun".to_owned(), Actor::Operator),
            ("purge.done".to_owned(), Actor::Operator)
        ],
        "audited"
    );
}

/// E3a.18: purge refuses an active member, an unknown one, one inside its
/// grace (also when the grace was changed to 0 after the removal), a clock
/// behind the last audit entry, and while `serve` holds the state lock;
/// while purge holds it, `serve` and `restore` are refused.
#[test]
fn e3a_18_purge_refusals_and_the_shared_lock() {
    let (volume, pod, node) = removed(30);
    let a = tenant_a().public();
    let locked = PurgeRun::begin(&volume.state, &volume.pods, &a, at(T0 + 31 * 86_400));
    assert!(
        matches!(locked, Err(PurgeError::StateLocked(_))),
        "serve holds the lock: {locked:?}"
    );
    let changed = crate::e3a::act(&node, &tenant_b(), "suspend");
    assert_eq!(changed.status, 200, "an audited act");
    let head = node.admin_get(&admin(), "/api/v1/config").json()["head_revision"]
        .as_u64()
        .expect("head");
    let body = json!({
        "node": node.did.to_string(),
        "operation_id": crate::common::op("apply"),
        "base_revision": head,
        "changes": [{"path": "membership.removal_grace_days", "value": 0}],
    });
    let applied = node.admin_post(
        &admin(),
        "/api/v1/config/apply",
        body.to_string().as_bytes(),
    );
    assert_eq!(applied.status, 200, "grace set to 0: {}", applied.text());
    node.stop();

    let audit = purge_records(&volume.state).len();
    for (who, now, what) in [
        (tenant_b().public(), T0 + 31 * 86_400, "a suspended member"),
        (stranger().public(), T0 + 31 * 86_400, "an unknown key"),
        (a, PURGE_AT + 10, "inside the grace fixed at removal"),
        (a, T0 + 30 * 86_400 - 1, "one second early"),
    ] {
        let refused = PurgeRun::begin(&volume.state, &volume.pods, &who, at(now));
        assert!(
            matches!(refused, Err(PurgeError::Refused(_))),
            "{what}: {refused:?}"
        );
    }
    assert_eq!(
        purge_records(&volume.state).len(),
        audit,
        "refusals record nothing"
    );
    assert!(pod_dir(&volume.pods, &a).is_dir(), "nothing deleted");

    let run =
        PurgeRun::begin(&volume.state, &volume.pods, &a, at(T0 + 30 * 86_400)).expect("begin");
    let serve = Start::new(&volume, &pod).try_run();
    assert!(
        matches!(serve, Err(BootError::StateLocked(_))),
        "purge holds the lock: serve"
    );
    let scratch = volume.dir.path().join("identity");
    let restore = stratum_controller::restore_with_pods(
        &volume.backups,
        &volume.state,
        &volume.dir.path().join("restore-keys"),
        None,
        &scratch,
        &scratch,
        &a,
        at(T0),
    );
    assert!(
        matches!(restore, Err(RestoreError::StateLocked(_))),
        "purge holds the lock: restore {restore:?}"
    );
    run.finish(at(T0 + 30 * 86_400)).expect("finish");
}

/// E3a.18: the clock behind the last audit entry is refused even when the
/// grace has passed.
#[test]
fn e3a_18_purge_refuses_a_clock_behind_the_audit_log() {
    let (volume, _pod, node) = removed(0);
    node.clock.advance(500);
    let later = act(&node, &tenant_b(), "suspend");
    assert_eq!(later.status, 200, "an audited act at T0 + 500");
    node.stop();
    let behind = PurgeRun::begin(
        &volume.state,
        &volume.pods,
        &tenant_a().public(),
        at(PURGE_AT + 100),
    );
    assert!(
        matches!(
            behind,
            Err(PurgeError::Refused(
                stratum_store::PurgeError::ClockBehindAudit { .. }
            ))
        ),
        "after the grace but behind the audit log: {behind:?}"
    );
}

/// E3a.18: a purge stopped between any two steps finishes when run again,
/// with one `purge.begun` and one `purge.done`.
#[test]
fn e3a_18_each_kill_point_finishes_when_run_again() {
    let pk = tenant_a().public().to_hex();
    let stages = [
        PurgeStage::Begun,
        PurgeStage::Listed,
        PurgeStage::Removed(pk),
        PurgeStage::Emptied,
        PurgeStage::Synced,
    ];
    for stage in stages {
        let (volume, _pod, node) = removed(0);
        let a = tenant_a().public();
        node.stop();
        let before = others(&volume, &a);
        let run = PurgeRun::begin(&volume.state, &volume.pods, &a, at(PURGE_AT)).expect("begin");
        let wanted = stage.clone();
        let stopped = run.finish_with(at(PURGE_AT), &mut |reached| {
            if *reached == wanted {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        assert!(
            matches!(&stopped, Err(PurgeError::Stopped(s)) if *s == stage),
            "{stage:?}: {stopped:?}"
        );
        let again = PurgeRun::begin(&volume.state, &volume.pods, &a, at(PURGE_AT + 1))
            .expect("begin again");
        assert!(again.is_resumed(), "{stage:?}: resumes");
        again.finish(at(PURGE_AT + 1)).expect("finish");
        assert!(entries_of(&volume, &a).is_empty(), "{stage:?}: all gone");
        assert_eq!(
            others(&volume, &a),
            before,
            "{stage:?}: nothing else touched"
        );
        let records: Vec<String> = purge_records(&volume.state)
            .into_iter()
            .map(|(a, _)| a)
            .collect();
        assert_eq!(
            records,
            ["purge.begun", "purge.done"],
            "{stage:?}: one of each"
        );
    }
}

/// E3a.18 and review R42: a purge process killed (`abort`: no unwinding,
/// no destructors, the lock released by the kernel) at each stage finishes
/// when run again, with one `purge.begun` and one `purge.done`, and nothing
/// else touched. The kill happens in a child process (this test, re-run).
#[test]
fn e3a_18_a_purge_killed_at_each_stage_finishes_when_run_again() {
    const CHILD: &str = "STRATUM_TEST_PURGE_KILL_AT";
    if let Some(stage) = std::env::var_os(CHILD) {
        let stage = stage.to_string_lossy().into_owned();
        let root = std::env::var_os("STRATUM_TEST_PURGE_ROOT").expect("root");
        let volume = crate::common::Volume::reopen(Path::new(&root));
        let a = tenant_a().public();
        let run = PurgeRun::begin(&volume.state, &volume.pods, &a, at(PURGE_AT)).expect("begin");
        let _ = run.finish_with(at(PURGE_AT), &mut |reached| {
            if format!("{reached:?}").starts_with(&stage) {
                std::process::abort();
            }
            ControlFlow::Continue(())
        });
        // Not reached for a stage the purge passes through.
        std::process::exit(3);
    }
    for stage in ["Begun", "Listed", "Removed", "Emptied", "Synced"] {
        let (volume, _pod, node) = removed(0);
        let a = tenant_a().public();
        node.stop();
        let before = others(&volume, &a);
        let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "e3a_purge::e3a_18_a_purge_killed_at_each_stage_finishes_when_run_again",
                "--test-threads=1",
            ])
            .env(CHILD, stage)
            .env("STRATUM_TEST_PURGE_ROOT", volume.dir.path())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("run the child");
        {
            use std::os::unix::process::ExitStatusExt as _;
            assert_eq!(
                status.signal(),
                Some(6),
                "{stage}: killed by SIGABRT: {status:?}"
            );
        }
        let records: Vec<String> = purge_records(&volume.state)
            .into_iter()
            .map(|(a, _)| a)
            .collect();
        assert_eq!(records, ["purge.begun"], "{stage}: begun, not done");
        let again = PurgeRun::begin(&volume.state, &volume.pods, &a, at(PURGE_AT + 1))
            .expect("begin again: the killed run's lock is gone");
        assert!(again.is_resumed(), "{stage}: resumes");
        again.finish(at(PURGE_AT + 1)).expect("finish");
        assert!(entries_of(&volume, &a).is_empty(), "{stage}: all gone");
        assert_eq!(mine(&volume, &a), [], "{stage}: the owner record included");
        assert_eq!(others(&volume, &a), before, "{stage}: nothing else touched");
        let records: Vec<String> = purge_records(&volume.state)
            .into_iter()
            .map(|(a, _)| a)
            .collect();
        assert_eq!(
            records,
            ["purge.begun", "purge.done"],
            "{stage}: one of each"
        );
    }
}

/// E3a.18: a symbolic link swapped in for the pod directory between the
/// listing and the deletion is removed, never followed; a link inside the
/// pod is removed, not its target.
#[test]
fn e3a_18_a_symlink_swapped_in_is_not_followed() {
    let (volume, _pod, node) = removed(0);
    let a = tenant_a().public();
    node.stop();
    let outside = volume.dir.path().join("outside");
    std::fs::create_dir(&outside).expect("outside");
    std::fs::write(outside.join("precious"), b"not pod data").expect("precious");
    std::os::unix::fs::symlink(&outside, pod_dir(&volume.pods, &a).join("escape"))
        .expect("inner link");
    let victim = volume.dir.path().join("victim");
    let before = others(&volume, &a);
    let run = PurgeRun::begin(&volume.state, &volume.pods, &a, at(PURGE_AT)).expect("begin");
    let dir = pod_dir(&volume.pods, &a);
    let swap_victim = victim.clone();
    let report = run
        .finish_with(at(PURGE_AT), &mut |stage| {
            if *stage == PurgeStage::Listed {
                std::fs::rename(&dir, &swap_victim).expect("move the pod away");
                std::os::unix::fs::symlink(&swap_victim, &dir).expect("swap in a link");
            }
            ControlFlow::Continue(())
        })
        .expect("purge");
    assert!(
        report.deleted.contains(&a.to_hex()),
        "the link's name was removed"
    );
    assert!(
        std::fs::symlink_metadata(pod_dir(&volume.pods, &a)).is_err(),
        "no link left"
    );
    assert!(
        victim.join("card").is_file(),
        "the link's target is untouched"
    );
    assert!(
        victim.join("photos").join("2026").join("a.jpg").is_file(),
        "untouched below too"
    );
    assert_eq!(
        std::fs::read(outside.join("precious")).expect("precious"),
        b"not pod data",
        "untouched"
    );
    assert_eq!(others(&volume, &a), before, "nothing else touched");

    let (volume, _pod, node) = removed(0);
    node.stop();
    let outside = volume.dir.path().join("outside");
    std::fs::create_dir(&outside).expect("outside");
    std::fs::write(outside.join("precious"), b"not pod data").expect("precious");
    std::os::unix::fs::symlink(&outside, pod_dir(&volume.pods, &a).join("escape"))
        .expect("inner link");
    PurgeRun::begin(&volume.state, &volume.pods, &a, at(PURGE_AT))
        .expect("begin")
        .finish(at(PURGE_AT))
        .expect("purge");
    assert_eq!(
        std::fs::read(outside.join("precious")).expect("precious"),
        b"not pod data",
        "a link inside the pod is removed, not followed"
    );
}

/// Whether this host lets an unprivileged user create a user and mount
/// namespace (`unshare -rm`).
fn can_unshare() -> bool {
    std::process::Command::new("unshare")
        .args(["-rm", "true"])
        .output()
        .is_ok_and(|out| out.status.success())
}

/// E3a.18: purge does not cross a mount point inside the pod. Runs the
/// `stratumd purge` binary in a private user and mount namespace with a
/// tmpfs mounted inside A's pod. Ignored by default because many hosts and
/// containers forbid unprivileged namespaces (the build container does);
/// run it with `--ignored` where they are allowed, and it fails rather
/// than passing if they are not. The refusal logic (another mount ID, and
/// no mount ID at all) is unit-tested in `poddata` with a test seam that
/// needs no privileges.
/// Afterwards a purge outside the namespace (the mount gone) resumes and
/// finishes.
#[test]
#[ignore = "needs `unshare -rm` (an unprivileged user and mount namespace), which the build container refuses with `unshare: unshare failed: Operation not permitted`; run on the target host with --ignored. The mount refusals themselves are covered on any host by the poddata unit tests r02_* and r42_purge_stops_at_a_nested_mount"]
fn e3a_18_a_nested_mount_is_not_crossed() {
    assert!(
        can_unshare(),
        "this host does not allow `unshare -rm`, so no mount can be made in a test"
    );
    let (volume, _pod, node) = removed(0);
    let a = tenant_a().public();
    node.stop();
    let mount = pod_dir(&volume.pods, &a).join("photos").join("mounted");
    std::fs::create_dir(&mount).expect("mount point");
    let script = format!(
        "mount -t tmpfs tmpfs '{m}' && echo kept > '{m}/keep' && '{bin}' purge --state-dir '{s}' --pod-data-dir '{p}' --member '{d}'; status=$?; test -f '{m}/keep' && echo MOUNT-UNTOUCHED; exit $status",
        m = mount.display(),
        bin = env!("CARGO_BIN_EXE_stratumd"),
        s = volume.state.display(),
        p = volume.pods.display(),
        d = a,
    );
    let output = std::process::Command::new("unshare")
        .args(["-rm", "sh", "-c", &script])
        .output()
        .expect("unshare");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "purge refused the mount: {stdout} {stderr}"
    );
    assert!(stderr.contains("mount point"), "says why: {stderr}");
    assert!(
        stdout.contains("MOUNT-UNTOUCHED"),
        "the mounted file survived: {stdout}"
    );
    assert!(
        stdout.contains("rests on archive waived by"),
        "printed the basis first: {stdout}"
    );

    // The namespace's run recorded purge.begun at the real time; finish it
    // with the system clock through the binary.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_stratumd"))
        .args(["purge", "--state-dir"])
        .arg(&volume.state)
        .arg("--pod-data-dir")
        .arg(&volume.pods)
        .arg("--member")
        .arg(a.to_string())
        .output()
        .expect("purge");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "resumed: {stdout} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains("resuming an interrupted purge"),
        "resumes: {stdout}"
    );
    assert!(entries_of(&volume, &a).is_empty(), "finished");
}

/// Review R24: when what a purge rests on cannot be printed (standard
/// output is a pipe nobody reads), `stratumd purge` stops before deleting
/// anything: the data and the missing `purge.done` show it, and a later
/// run resumes.
#[test]
fn r24_purge_deletes_nothing_when_it_cannot_say_what_it_rests_on() {
    let (volume, _pod, node) = removed(0);
    let a = tenant_a().public();
    node.stop();
    let before = snapshot(&volume.pods);
    let (reader, writer) = std::io::pipe().expect("pipe");
    drop(reader);
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_stratumd"))
        .args(["purge", "--state-dir"])
        .arg(&volume.state)
        .arg("--pod-data-dir")
        .arg(&volume.pods)
        .arg("--member")
        .arg(a.to_string())
        .stdout(writer)
        .stderr(std::process::Stdio::piped())
        .output()
        .expect("stratumd purge");
    assert!(
        !output.status.success(),
        "purge failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(snapshot(&volume.pods), before, "nothing deleted");
    assert_eq!(
        purge_records(&volume.state),
        [("purge.begun".to_owned(), Actor::Operator)],
        "begun, not done"
    );
    // The binary recorded `purge.begun` at the system clock's time.
    let now = stratum_controller::Clock::now(&stratum_controller::SystemClock);
    let resumed = PurgeRun::begin(&volume.state, &volume.pods, &a, now).expect("begin");
    assert!(resumed.is_resumed(), "a later run resumes");
}

/// E3a.18: `stratumd purge` prints the basis, the deleted entries and a
/// reminder that copies remain; it exits non-zero for a member it may not
/// purge.
#[test]
fn e3a_18_the_purge_command() {
    let (volume, _pod, node) = removed(0);
    let a = tenant_a().public();
    node.stop();
    let purge = |member: &DidNostr| {
        std::process::Command::new(env!("CARGO_BIN_EXE_stratumd"))
            .args(["purge", "--state-dir"])
            .arg(&volume.state)
            .arg("--pod-data-dir")
            .arg(&volume.pods)
            .arg("--member")
            .arg(member.to_string())
            .output()
            .expect("stratumd purge")
    };
    let refused = purge(&tenant_b().public());
    assert!(!refused.status.success(), "an active member is refused");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("purge refused"),
        "says so"
    );
    let done = purge(&a);
    let stdout = String::from_utf8_lossy(&done.stdout);
    assert!(
        done.status.success(),
        "purge: {stdout} {}",
        String::from_utf8_lossy(&done.stderr)
    );
    let pk = a.to_hex();
    for line in [
        format!("purge {a} generation 1"),
        format!("rests on archive waived by {}", admin().public()),
        format!("deleted pods/{pk}"),
        format!("deleted pods/{pk}.acl"),
        format!("deleted .server/pod-owners/{pk}"),
        "backups and archives still hold their copies".to_owned(),
    ] {
        assert!(stdout.contains(&line), "prints {line:?}: {stdout}");
    }
}

/// E3a.20: an invitation for a removed key is 409 `pod_data_present` while
/// its pod data exists; after purge the key is invited and admitted under
/// generation 2 with a new, empty pod. An invitation revoked at removal
/// stays refused, and an operation ID from generation 1 is 409 in
/// generation 2. A cancelled key that never had pod data is admitted
/// without a purge, but not while data appears between issue and
/// redemption.
#[test]
fn e3a_20_readmission_after_purge() {
    let (volume, pod, node) = removed(0);
    let a = tenant_a();
    let present = invite(&node, &a.public(), None);
    assert_eq!(present.status, 409, "before purge: {}", present.text());
    assert_eq!(present.code(), "pod_data_present", "code");
    // An operation ID used in generation 1.
    let gen1_op = crate::common::op("suspend-gen1");
    let path = crate::e3a::member_path(&tenant_b().public(), Some("suspend"));
    let used = node.admin_post(&admin(), &path, &crate::e3a::action_body(&node, &gen1_op));
    assert_eq!(used.status, 200, "an operation in generation 1");
    node.stop();
    PurgeRun::begin(&volume.state, &volume.pods, &a.public(), at(PURGE_AT))
        .expect("begin")
        .finish(at(PURGE_AT))
        .expect("purge");

    let mut start = Start::new(&volume, &pod);
    start.clock = ManualClock::new(T0 + 200);
    let node = start.run();
    let id = invitation(&node, &a.public());
    let admitted = node.tenant(&redeem_req(&node, &a, id));
    assert_eq!(admitted.status, 200, "re-admitted: {}", admitted.text());
    wait_for_state(&node, &a.public(), "provisioned");
    let view = show(&node, &a.public());
    assert_eq!(
        (view["generation"].as_u64(), view["suspension"].as_u64()),
        (Some(2), Some(0)),
        "generation 2: {view}"
    );
    // Review R50: the pod directory must be readable, not merely produce
    // no listing.
    let fresh_pod: Vec<_> = std::fs::read_dir(pod_dir(&volume.pods, &a.public()))
        .expect("the new pod directory is readable")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert!(fresh_pod.is_empty(), "an empty pod: {fresh_pod:?}");
    let reused = node.admin_post(
        &admin(),
        &crate::e3a::member_path(&a.public(), Some("suspend")),
        &crate::e3a::action_body(&node, &gen1_op),
    );
    assert_eq!(
        reused.status,
        409,
        "a generation 1 operation ID in generation 2: {}",
        reused.text()
    );

    // A cancelled key that never had pod data.
    pod.set(|b| b.fail_next = u32::MAX);
    let c = stranger();
    crate::common::admit(&node, &c);
    let cancelled = act(&node, &c, "cancel");
    assert_eq!(cancelled.status, 200, "cancel: {}", cancelled.text());
    assert!(
        entries_of_did(&volume, &c.public()).is_empty(),
        "no pod data ever"
    );
    let id = invitation(&node, &c.public());
    let acl = volume
        .pods
        .join("pods")
        .join(format!("{}.acl", c.public().to_hex()));
    std::fs::write(&acl, b"appeared").expect("data appears");
    let between = node.tenant(&redeem_req(&node, &c, id));
    assert_eq!(
        between.status,
        409,
        "data appeared after issue: {}",
        between.text()
    );
    assert_eq!(between.code(), "pod_data_present", "code");
    std::fs::remove_file(&acl).expect("gone again");
    let readmitted = node.tenant(&redeem_req(&node, &c, id));
    assert_eq!(
        readmitted.status,
        200,
        "no purge needed: {}",
        readmitted.text()
    );
    assert_eq!(show(&node, &c.public())["generation"], 2, "next generation");
}

/// E3a.20 and review R50: an operation ID used for a member in generation
/// 1 is 409 when the same member is sent the same action with the same
/// body in generation 2, so only the generation binding can refuse it.
/// The positive control: within generation 1 the same reuse, re-signed,
/// gets the stored answer.
#[test]
fn r50_an_operation_id_is_bound_to_the_generation() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod).run();
    bind(
        &node,
        &volume,
        &[json!({"path": "membership.removal_grace_days", "value": 0})],
    );
    let a = tenant_a();
    active(&node, &a);
    let id = crate::common::op("suspend-across-generations");
    let path = crate::e3a::member_path(&a.public(), Some("suspend"));
    let body = crate::e3a::action_body(&node, &id);
    let first = node.admin_post(&admin(), &path, &body);
    assert_eq!(
        first.status,
        200,
        "suspend in generation 1: {}",
        first.text()
    );
    node.clock.advance(1);
    let resent = node.admin_post(&admin(), &path, &body);
    assert_eq!(
        resent.status,
        200,
        "control, generation 1: {}",
        resent.text()
    );
    assert_eq!(resent.text(), first.text(), "control: the stored answer");
    let removed = remove(&node, &a, Basis::Waive);
    assert_eq!(removed.status, 200, "remove: {}", removed.text());
    node.stop();
    // The removal was a second after T0, so its grace ends a second later.
    PurgeRun::begin(&volume.state, &volume.pods, &a.public(), at(PURGE_AT + 10))
        .expect("begin")
        .finish(at(PURGE_AT + 10))
        .expect("purge");

    let mut start = Start::new(&volume, &pod);
    start.clock = ManualClock::new(T0 + 200);
    let node = start.run();
    let invited = invitation(&node, &a.public());
    let admitted = node.tenant(&redeem_req(&node, &a, invited));
    assert_eq!(admitted.status, 200, "re-admitted: {}", admitted.text());
    wait_for_state(&node, &a.public(), "provisioned");
    assert_eq!(show(&node, &a.public())["generation"], 2, "generation 2");
    assert_eq!(
        crate::e3a::action_body(&node, &id),
        body,
        "the same body as in generation 1"
    );
    let reused = node.admin_post(&admin(), &path, &body);
    assert_eq!(
        reused.status,
        409,
        "the generation 1 operation in generation 2: {}",
        reused.text()
    );
    assert_eq!(
        show(&node, &a.public())["state"],
        "provisioned",
        "nothing changed"
    );
}

fn entries_of_did(volume: &Volume, did: &DidNostr) -> Vec<String> {
    let pk = did.to_hex();
    crate::common::listing(&volume.pods.join("pods"))
        .into_iter()
        .filter(|name| name == &pk || name.starts_with(&format!("{pk}.")))
        .collect()
}

/// The owner record is found without following a link: a `.server` or
/// `pod-owners` that is a link, or a record that is not a directory, is
/// refused with nothing deleted, in the pod or behind the link.
#[test]
fn e3a_18_an_owner_record_behind_a_link_is_refused() {
    for linked in [".server", ".server/pod-owners", "record"] {
        let (volume, _pod, node) = removed(0);
        let a = tenant_a().public();
        node.stop();
        let linked = match linked {
            "record" => format!(".server/pod-owners/{}", a.to_hex()),
            other => other.to_owned(),
        };
        let at_path = volume.pods.join(&linked);
        let elsewhere = volume.dir.path().join("elsewhere");
        std::fs::rename(&at_path, &elsewhere).expect("move it away");
        std::os::unix::fs::symlink(&elsewhere, &at_path).expect("link");
        let before = (snapshot(&volume.pods), snapshot(&elsewhere));
        let run = PurgeRun::begin(&volume.state, &volume.pods, &a, at(PURGE_AT)).expect("begin");
        let refused = run.finish(at(PURGE_AT));
        assert!(
            matches!(refused, Err(PurgeError::NotPodData(_))),
            "{linked}: {refused:?}"
        );
        assert_eq!(
            (snapshot(&volume.pods), snapshot(&elsewhere)),
            before,
            "{linked}: nothing deleted"
        );
    }
}

/// A provisioning cut short after the owner record and before the pod
/// leaves only the record; purge removes it.
#[test]
fn e3a_18_an_owner_record_without_a_pod_is_purged() {
    let (volume, _pod, node) = removed(0);
    let a = tenant_a().public();
    node.stop();
    std::fs::remove_dir_all(volume.pods.join("pods")).expect("no pods at all");
    let run = PurgeRun::begin(&volume.state, &volume.pods, &a, at(PURGE_AT)).expect("begin");
    run.finish(at(PURGE_AT)).expect("finish");
    assert_eq!(mine(&volume, &a), [], "nothing of A's remains");
}

/// The owner record goes last: it is there when each entry of `pods/` has
/// just been removed, and gone when the deletion is done.
#[test]
fn e3a_18_the_owner_record_is_deleted_last() {
    let (volume, _pod, node) = removed(0);
    let a = tenant_a().public();
    node.stop();
    let record = volume.pods.join(".server/pod-owners").join(a.to_hex());
    let mut seen = Vec::new();
    let run = PurgeRun::begin(&volume.state, &volume.pods, &a, at(PURGE_AT)).expect("begin");
    run.finish_with(at(PURGE_AT), &mut |stage| {
        match stage {
            PurgeStage::Removed(name) => seen.push((name.clone(), record.is_dir())),
            PurgeStage::Emptied => seen.push(("emptied".to_owned(), record.is_dir())),
            _ => {}
        }
        ControlFlow::Continue(())
    })
    .expect("purge");
    let (last, entries) = seen.split_last().expect("stages");
    assert_eq!(last, &("emptied".to_owned(), false), "gone at the end");
    assert!(entries.len() > 1, "entries were removed: {seen:?}");
    assert!(
        entries.iter().all(|(_, there)| *there),
        "there until the pod is gone: {seen:?}"
    );
}

/// A directory with the name of an interrupted write is not one: it is
/// refused, and nothing is deleted.
#[test]
fn e3a_18_a_directory_is_not_an_interrupted_write() {
    let (volume, _pod, node) = removed(0);
    let a = tenant_a().public();
    node.stop();
    let path = volume.pods.join("pods").join(leftover(&a.to_hex()));
    std::fs::remove_file(&path).expect("the file");
    std::fs::create_dir(&path).expect("a directory");
    std::fs::write(path.join("keep"), b"whose?").expect("inside");
    let before = snapshot(&volume.pods);
    let run = PurgeRun::begin(&volume.state, &volume.pods, &a, at(PURGE_AT)).expect("begin");
    let refused = run.finish(at(PURGE_AT));
    assert!(
        matches!(refused, Err(PurgeError::NotPodData(_))),
        "{refused:?}"
    );
    assert_eq!(snapshot(&volume.pods), before, "nothing deleted");
}

/// What a pod server left running writes after purge listed the pod is not
/// passed over: the purge fails, naming it, and is not recorded as done.
/// Run again with the server stopped, it finishes.
#[test]
fn e3a_18_what_appears_during_a_purge_is_reported() {
    let pk = tenant_a().public().to_hex();
    for late in [
        format!("pods/{pk}.late"),
        format!("pods/{}", leftover(&pk)),
        format!("pods/{pk}/card"),
        format!(".server/pod-owners/{pk}/admin"),
    ] {
        let (volume, _pod, node) = removed(0);
        let a = tenant_a().public();
        node.stop();
        let path = volume.pods.join(&late);
        let run = PurgeRun::begin(&volume.state, &volume.pods, &a, at(PURGE_AT)).expect("begin");
        let failed = run
            .finish_with(at(PURGE_AT), &mut |stage| {
                if *stage == PurgeStage::Emptied {
                    std::fs::create_dir_all(path.parent().expect("parent")).expect("directory");
                    std::fs::write(&path, b"late").expect("a late write");
                }
                ControlFlow::Continue(())
            })
            .expect_err("something is left");
        let named = late.trim_end_matches("/card").trim_end_matches("/admin");
        let told = failed.to_string();
        assert!(
            told.starts_with("1 entry") && told.contains(named),
            "{late}: {told}"
        );
        let actions = |records: Vec<(String, Actor)>| -> Vec<String> {
            records.into_iter().map(|(action, _)| action).collect()
        };
        assert_eq!(
            actions(purge_records(&volume.state)),
            ["purge.begun"],
            "{late}: not done"
        );
        let again = PurgeRun::begin(&volume.state, &volume.pods, &a, at(PURGE_AT)).expect("again");
        assert!(again.is_resumed(), "{late}: resumes");
        again.finish(at(PURGE_AT)).expect("finishes");
        assert_eq!(mine(&volume, &a), [], "{late}: nothing of A's remains");
    }
}

/// Purging a finished member again removes what a purge before this one left:
/// an owner record, or an interrupted write.
#[test]
fn e3a_18_purging_again_removes_a_leftover() {
    let (volume, _pod, node) = removed(0);
    let a = tenant_a().public();
    node.stop();
    let purge = || {
        PurgeRun::begin(&volume.state, &volume.pods, &a, at(PURGE_AT))
            .expect("begin")
            .finish(at(PURGE_AT))
            .expect("finish")
    };
    purge();
    let record = volume.pods.join(".server/pod-owners").join(a.to_hex());
    std::fs::create_dir_all(&record).expect("record");
    std::fs::write(record.join("admin"), b"").expect("admin");
    let temporary = leftover(&a.to_hex());
    std::fs::write(volume.pods.join("pods").join(&temporary), b"half").expect("leftover");
    let report = purge();
    assert_eq!(report.deleted, [temporary], "the temporary file");
    assert!(report.owner_record.is_some(), "the record");
    assert_eq!(mine(&volume, &a), [], "nothing of A's remains");
}
